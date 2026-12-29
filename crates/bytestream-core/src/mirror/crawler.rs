//! Fetches all files of a website copy and rewrites their links.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use encoding_rs::Encoding;
use futures_util::StreamExt;
use reqwest::{
    StatusCode,
    header::{
        CONTENT_TYPE, ETAG, HeaderMap, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, LOCATION,
        REFERER,
    },
};
use serde::{Deserialize, Serialize};
use texting_robots::Robot;
use tokio::{fs, io::AsyncWriteExt, sync::OnceCell, task::JoinSet, time::Instant};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{
    MirrorProgress, MirrorProject, MirrorState,
    content::{process_css, process_html, route_fragment, strip_section, visible_text},
    parse_start_urls,
    paths::{PathRegistry, relative_link, short_hash},
    render::{PageContent, PageRenderer, RenderMode},
    scope::{LinkKind, Rules},
};
use crate::{
    Error, ErrorCode, Result,
    download::{retry_delay, status_error},
    events::{CoreEvent, EventSink, LogLevel},
    rate::SpeedMeter,
    remote::with_timeout,
    settings::SharedSettings,
    store,
};

/// Folder for internal data inside of the copy.
const CACHE_FOLDER: &str = ".bytestream-mirror";
/// Interval of progress reports.
const TICK: Duration = Duration::from_millis(300);
/// Interval in which the manifest is saved during a run.
const SAVE_INTERVAL: Duration = Duration::from_secs(15);
/// Pages and style sheets are processed in memory, therefore they have a limit.
const MAX_TEXT_BYTES: u64 = 64 * 1024 * 1024;
/// A `robots.txt` is cut off after this size, as recommended by RFC 9309.
const MAX_ROBOTS_BYTES: usize = 512 * 1024;
/// Longest accepted chain of redirects.
const MAX_REDIRECTS: usize = 10;
/// Repetitions after connection problems. Deliberately independent of the
/// general setting, since a single file is not critical for a copy.
const RETRIES: u32 = 2;

/// How a file has to be treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Format {
    Html,
    Css,
    Other,
}

/// What is known about one address.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    /// Number of the run that checked this address last.
    run: u64,
    #[serde(flatten)]
    content: Content,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Content {
    /// The address leads to another one.
    Redirect(Url),
    File(FileRecord),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileRecord {
    /// Path relative to the project folder, separated by `/`.
    path: String,
    format: Format,
    charset: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
    /// The file contains the result of the scripts of the page.
    #[serde(default)]
    rendered: bool,
    /// The page contains no scripts, so its content only depends on this file.
    #[serde(default)]
    is_static: bool,
}

/// Memory of a project, saved in the cache folder.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    run: u64,
    /// Whether the run `run` was completed.
    complete: bool,
    records: HashMap<String, Record>,
}

/// An address waiting to be fetched.
struct Task {
    url: Url,
    kind: LinkKind,
    depth: u32,
    referer: Option<Url>,
    /// Number of redirects that led here.
    redirects: usize,
    /// The address was entered by the user (or is the target of such one).
    is_start: bool,
}

/// Result of fetching an address.
enum Fetched {
    Redirect(Url),
    /// The local file is still valid.
    Unchanged,
    /// New content in a temporary file.
    New {
        file: PathBuf,
        media_type: String,
        record: FileRecord,
    },
    /// `robots.txt` forbids access.
    Forbidden,
    /// Larger than allowed.
    TooLarge,
}

/// Links found in a page or style sheet.
type Links = Vec<(LinkKind, Url)>;

type RobotRules = Arc<OnceCell<Option<Robot>>>;

/// Shared, read-only environment of all requests of a run.
struct Context {
    client: reqwest::Client,
    settings: Arc<SharedSettings>,
    cache: PathBuf,
    robots: std::sync::Mutex<HashMap<String, RobotRules>>,
    respect_robots: bool,
    max_file_bytes: u64,
    /// Browser engine; `None` if scripts must not be executed.
    renderer: Option<Arc<dyn PageRenderer>>,
    render_mode: RenderMode,
    render_user_agent: String,
    events: EventSink,
    /// Name of the project for the message log.
    name: String,
    /// Bytes received in this run.
    received: AtomicU64,
    /// Numbers the temporary files.
    next_file: AtomicU64,
}

/// Performs a complete run and returns the final progress.
pub async fn run(
    project: &MirrorProject,
    settings: &Arc<SharedSettings>,
    events: &EventSink,
    renderer: Option<Arc<dyn PageRenderer>>,
    cancel: CancellationToken,
) -> Result<MirrorProgress> {
    let cache = project.folder.join(CACHE_FOLDER);
    let temporary = cache.join("tmp");
    // Remains of an earlier run that crashed.
    let _ = fs::remove_dir_all(&temporary).await;
    fs::create_dir_all(&temporary).await?;
    fs::create_dir_all(cache.join("raw")).await?;

    let manifest_path = cache.join("manifest.json");
    let mut manifest: Manifest = store::load_json(&manifest_path);
    // Records of an incomplete run stay current, so that it is continued.
    // After a complete run everything has to be checked again.
    if manifest.complete || manifest.run == 0 {
        manifest.run += 1;
        manifest.complete = false;
    }

    let user_agent = match project.user_agent.trim() {
        "" => crate::USER_AGENT,
        custom => custom,
    };
    let context = Arc::new(Context {
        client: reqwest::Client::builder()
            .user_agent(user_agent)
            .connect_timeout(settings.get().timeout())
            .cookie_store(true)
            // Redirects are followed by the crawler, which has to check every
            // target against the rules of the project.
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
        settings: settings.clone(),
        cache,
        robots: Default::default(),
        respect_robots: project.respect_robots,
        max_file_bytes: project.max_file_mib.map_or(u64::MAX, |mib| mib.saturating_mul(1 << 20)),
        renderer: renderer.filter(|_| project.render != RenderMode::Off),
        render_mode: project.render,
        render_user_agent: project.user_agent.trim().to_owned(),
        events: events.clone(),
        name: project.name.clone(),
        received: AtomicU64::new(0),
        next_file: AtomicU64::new(0),
    });

    let mut crawler = Crawler {
        project,
        events,
        context,
        rules: Rules::new(project.scope, project.external_assets, &project.filters),
        paths: PathRegistry::default(),
        manifest,
        manifest_path,
        queue: VecDeque::new(),
        seen: HashSet::new(),
        progress: MirrorProgress::new(&project.id),
    };
    for (url, record) in &crawler.manifest.records {
        if let Content::File(file) = &record.content {
            crawler.paths.reserve(url, &file.path);
        }
    }
    let starts = parse_start_urls(&project.start_urls)?;
    for url in &starts {
        crawler.rules.add_root(url);
        crawler.enqueue(Task {
            url: url.clone(),
            kind: LinkKind::Page,
            depth: 0,
            referer: None,
            redirects: 0,
            is_start: true,
        });
    }
    crawler.crawl(&cancel).await?;
    crawler.finish(&starts, cancel.is_cancelled()).await
}

/// State of a run. Only the main loop changes it, hence no locks are needed.
struct Crawler<'a> {
    project: &'a MirrorProject,
    events: &'a EventSink,
    context: Arc<Context>,
    rules: Rules,
    paths: PathRegistry,
    manifest: Manifest,
    manifest_path: PathBuf,
    queue: VecDeque<Task>,
    /// Every address that was ever added to the queue.
    seen: HashSet<String>,
    progress: MirrorProgress,
}

impl Crawler<'_> {
    /// Adds an address unless it is known already.
    fn enqueue(&mut self, mut task: Task) {
        strip_section(&mut task.url);
        if self.seen.insert(task.url.as_str().to_owned()) {
            self.queue.push_back(task);
        }
    }

    /// Whether a limit of the project has been reached.
    fn limit_reached(&self) -> bool {
        let bytes = self.context.received.load(Ordering::Relaxed);
        self.project.max_files.is_some_and(|limit| self.progress.files >= limit)
            || self.project.max_total_mib.is_some_and(|mib| bytes >= mib.saturating_mul(1 << 20))
    }

    /// Main loop: starts requests and processes their results.
    async fn crawl(&mut self, cancel: &CancellationToken) -> Result<()> {
        let mut requests: JoinSet<(Task, Result<(Fetched, Links)>)> = JoinSet::new();
        let mut active: Vec<String> = Vec::new();
        let mut meter = SpeedMeter::default();
        let mut ticker = tokio::time::interval(TICK);
        let mut next_start = Instant::now();
        let mut last_save = Instant::now();
        let delay = Duration::from_millis(self.project.delay_ms);

        loop {
            if self.limit_reached() {
                self.queue.clear();
            }
            let may_start = requests.len() < self.project.connections && !self.queue.is_empty();
            if requests.is_empty() && self.queue.is_empty() {
                return Ok(());
            }

            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    // Dropping the requests closes their connections.
                    requests.shutdown().await;
                    return Ok(());
                }
                Some(result) = requests.join_next(), if !requests.is_empty() => {
                    // Only fails if a task panicked, which would be a bug.
                    let (task, result) =
                        result.map_err(|error| Error::new(ErrorCode::Internal, error))?;
                    active.retain(|url| url != task.url.as_str());
                    self.process(task, result).await?;
                }
                _ = ticker.tick() => {
                    let bytes = self.context.received.load(Ordering::Relaxed);
                    self.progress.bytes = bytes;
                    self.progress.speed = meter.update(bytes);
                    self.progress.queued = self.queue.len();
                    self.progress.current = active.iter().take(5).cloned().collect();
                    self.events.send(CoreEvent::Mirror(self.progress.clone()));
                    if last_save.elapsed() >= SAVE_INTERVAL {
                        store::save_json(&self.manifest_path, &self.manifest)?;
                        last_save = Instant::now();
                    }
                }
                () = tokio::time::sleep_until(next_start), if may_start => {
                    let Some(task) = self.queue.pop_front() else { continue };
                    let record = self.manifest.records.get(task.url.as_str()).cloned();
                    let fresh = record.as_ref().is_some_and(|r| r.run == self.manifest.run);
                    // Answers from the cache do not burden the server.
                    if !fresh {
                        next_start = Instant::now() + delay;
                    }
                    active.push(task.url.to_string());
                    let context = self.context.clone();
                    let folder = self.project.folder.clone();
                    requests.spawn(async move {
                        let result = context.fetch(&task, record, fresh, &folder).await;
                        (task, result)
                    });
                }
            }
        }
    }

    /// Stores a result and queues the links it contains.
    async fn process(&mut self, task: Task, result: Result<(Fetched, Links)>) -> Result<()> {
        let key = task.url.as_str().to_owned();
        let name = &self.project.name;
        let (fetched, links) = match result {
            Ok(result) => result,
            Err(error) => {
                self.progress.errors += 1;
                self.events.log(LogLevel::Error, name, "mirrorFileFailed", &[&key, &error.detail]);
                return Ok(());
            }
        };
        match fetched {
            Fetched::Forbidden => {
                self.events.log(LogLevel::Info, name, "mirrorRobots", &[&key]);
            }
            Fetched::TooLarge => {
                self.events.log(LogLevel::Info, name, "mirrorTooLarge", &[&key]);
            }
            Fetched::Redirect(target) => {
                let record =
                    Record { run: self.manifest.run, content: Content::Redirect(target.clone()) };
                self.manifest.records.insert(key, record);
                if task.is_start {
                    self.rules.add_root(&target);
                }
                if self.rules.allows(&target, task.kind) && task.redirects < MAX_REDIRECTS {
                    self.enqueue(Task {
                        url: target,
                        kind: task.kind,
                        depth: task.depth,
                        referer: task.referer,
                        redirects: task.redirects + 1,
                        is_start: task.is_start,
                    });
                }
            }
            Fetched::Unchanged => {
                self.progress.files += 1;
                if let Some(record) = self.manifest.records.get_mut(&key) {
                    record.run = self.manifest.run;
                }
            }
            Fetched::New { file, media_type, mut record } => {
                self.progress.files += 1;
                // Keep the path of earlier runs to not leave old files behind.
                record.path = match self.manifest.records.get(&key).map(|r| &r.content) {
                    Some(Content::File(known)) if known.format == record.format => {
                        known.path.clone()
                    }
                    _ => self.paths.assign(&task.url, &media_type),
                };
                let destination = match record.format {
                    Format::Other => local_path(&self.project.folder, &record.path),
                    _ => self.context.raw_path(&key),
                };
                if let Some(folder) = destination.parent() {
                    fs::create_dir_all(folder).await?;
                }
                fs::rename(&file, &destination).await?;
                let record = Record { run: self.manifest.run, content: Content::File(record) };
                self.manifest.records.insert(key, record);
            }
        }

        for (kind, url) in links {
            // Assets belong to their page; only navigation increases the depth.
            let depth = task.depth + u32::from(kind == LinkKind::Page);
            let too_deep = self.project.max_depth.is_some_and(|limit| depth > limit);
            if !too_deep && self.rules.allows(&url, kind) {
                let referer = Some(task.url.clone());
                self.enqueue(Task { url, kind, depth, referer, redirects: 0, is_start: false });
            }
        }
        Ok(())
    }

    /// Second step: makes the copy usable offline. Also done after a stop, so
    /// that everything fetched so far can be viewed.
    async fn finish(mut self, starts: &[Url], stopped: bool) -> Result<MirrorProgress> {
        self.progress.state = MirrorState::Finishing;
        self.progress.current.clear();
        self.progress.queued = 0;
        self.progress.speed = 0;
        self.progress.bytes = self.context.received.load(Ordering::Relaxed);
        self.events.send(CoreEvent::Mirror(self.progress.clone()));

        self.manifest.complete = !stopped;
        store::save_json(&self.manifest_path, &self.manifest)?;
        let _ = fs::remove_dir_all(self.context.cache.join("tmp")).await;

        let folder = self.project.folder.clone();
        let index = start_page(&self.project.name, starts, &self.manifest);
        let (context, manifest) = (self.context.clone(), self.manifest);
        // Parsing many pages keeps the processor busy, which must not block the
        // tasks of other transfers.
        tokio::task::spawn_blocking(move || {
            rewrite_all(&folder, &context, &manifest)?;
            std::fs::write(folder.join("index.html"), index)?;
            Ok::<_, Error>(())
        })
        .await
        .map_err(|error| Error::new(ErrorCode::Internal, error))??;

        self.progress.state = if stopped { MirrorState::Stopped } else { MirrorState::Completed };
        // Nothing usable at all is a failure, e.g. if the server is down.
        if self.progress.files == 0 && self.progress.errors > 0 && !stopped {
            self.progress.state = MirrorState::Failed;
        }
        Ok(self.progress)
    }
}

impl Context {
    /// Cache path of an unmodified page or style sheet.
    fn raw_path(&self, url: &str) -> PathBuf {
        self.cache.join("raw").join(short_hash(url, 32))
    }

    /// Fetches an address, repeating the request after connection problems.
    async fn fetch(
        &self,
        task: &Task,
        record: Option<Record>,
        fresh: bool,
        folder: &Path,
    ) -> Result<(Fetched, Links)> {
        // Only files that still exist can be reported as unchanged.
        let known = match &record {
            Some(Record { content: Content::File(file), .. }) => {
                let path = match file.format {
                    Format::Other => local_path(folder, &file.path),
                    _ => self.raw_path(task.url.as_str()),
                };
                fs::try_exists(&path).await.unwrap_or(false).then_some(file)
            }
            Some(Record { content: Content::Redirect(target), .. }) if fresh => {
                return Ok((Fetched::Redirect(target.clone()), Links::new()));
            }
            _ => None,
        };

        let fetched = if fresh && known.is_some() {
            Fetched::Unchanged
        } else if self.respect_robots && !self.robots_allow(&task.url).await {
            Fetched::Forbidden
        } else {
            let mut attempt = 0;
            loop {
                match self.request(task, known).await {
                    Err(error) if error.is_transient() && attempt < RETRIES => {
                        attempt += 1;
                        tokio::time::sleep(retry_delay(attempt)).await;
                    }
                    result => break result?,
                }
            }
        };

        let fetched = match fetched {
            Fetched::New { file, media_type, record } => {
                let record = self.execute_scripts(&task.url, &file, &media_type, record).await?;
                Fetched::New { file, media_type, record }
            }
            other => other,
        };

        let links = match &fetched {
            Fetched::Unchanged => match known {
                Some(file) => {
                    self.links(&task.url, file, &self.raw_path(task.url.as_str())).await?
                }
                None => Links::new(),
            },
            Fetched::New { file, record, .. } => self.links(&task.url, record, file).await?,
            _ => Links::new(),
        };
        Ok((fetched, links))
    }

    /// Replaces a page by the result of its scripts if this is configured and
    /// worthwhile. Returns the updated record.
    async fn execute_scripts(
        &self,
        url: &Url,
        file: &Path,
        media_type: &str,
        mut record: FileRecord,
    ) -> Result<FileRecord> {
        // Browser engines always output HTML, never XHTML.
        let Some(renderer) = self.renderer.as_ref().filter(|_| media_type == "text/html") else {
            return Ok(record);
        };
        let original = fs::read(file).await?;
        if !contains_script(&original) {
            record.is_static = true;
            return Ok(record);
        }
        // The content depends on data these values know nothing about.
        record.etag = None;
        record.last_modified = None;

        let page = match renderer.render(url, &self.render_user_agent).await {
            Ok(page) => page,
            Err(error) => {
                // The original is better than nothing.
                let args = [url.as_str(), error.detail.as_str()];
                self.events.log(LogLevel::Error, &self.name, "mirrorRenderFailed", &args);
                return Ok(record);
            }
        };
        // The script has forwarded to a page that may be excluded.
        if page.url.origin() != url.origin() || page.html.len() as u64 > MAX_TEXT_BYTES {
            return Ok(record);
        }
        let mut rendered = record.clone();
        rendered.charset = Some("utf-8".to_owned());
        rendered.rendered = true;
        let is_better = self.render_mode == RenderMode::Always || {
            let before = page_content(&original, url, &record)?;
            page_content(page.html.as_bytes(), url, &rendered)?.adds_to(&before, url)
        };
        if !is_better {
            return Ok(record);
        }
        fs::write(file, page.html).await?;
        Ok(rendered)
    }

    /// Sends one request and saves the answer to a temporary file.
    async fn request(&self, task: &Task, known: Option<&FileRecord>) -> Result<Fetched> {
        let timeout = self.settings.get().timeout();
        let mut request = self.client.get(task.url.clone());
        // Like browsers do, but never tell an insecure server about addresses
        // on a secure one.
        if let Some(referer) = &task.referer
            && !(referer.scheme() == "https" && task.url.scheme() == "http")
        {
            let mut referer = referer.clone();
            referer.set_fragment(None);
            request = request.header(REFERER, referer.as_str());
        }
        // An unchanged page can still show new data if scripts load it.
        let known = known.filter(|known| {
            self.renderer.is_none() || known.format != Format::Html || known.is_static
        });
        if let Some(known) = known {
            if let Some(etag) = &known.etag {
                request = request.header(IF_NONE_MATCH, etag);
            }
            if let Some(date) = &known.last_modified {
                request = request.header(IF_MODIFIED_SINCE, date);
            }
        }
        let response = with_timeout(timeout, request.send()).await?;
        let status = response.status();
        let headers = response.headers();
        if status == StatusCode::NOT_MODIFIED && known.is_some() {
            return Ok(Fetched::Unchanged);
        }
        if status.is_redirection()
            && let Some(location) = headers.get(LOCATION)
        {
            // Some servers send raw UTF-8 here.
            let location = String::from_utf8_lossy(location.as_bytes());
            let mut target = task.url.join(&location)?;
            target.set_fragment(None);
            if !matches!(target.scheme(), "http" | "https") {
                return Err(Error::new(ErrorCode::Protocol, "unsupported redirect"));
            }
            return Ok(Fetched::Redirect(target));
        }
        if !status.is_success() {
            return Err(status_error(status));
        }

        let (media_type, charset) = content_type(headers);
        let format = match media_type.as_str() {
            "text/html" | "application/xhtml+xml" => Format::Html,
            "text/css" => Format::Css,
            _ => Format::Other,
        };
        let text = |name| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let record = FileRecord {
            path: String::new(),
            format,
            charset,
            etag: text(ETAG),
            last_modified: text(LAST_MODIFIED),
            rendered: false,
            is_static: false,
        };
        let limit = match format {
            Format::Other => self.max_file_bytes,
            _ => self.max_file_bytes.min(MAX_TEXT_BYTES),
        };
        if response.content_length().is_some_and(|length| length > limit) {
            return Ok(Fetched::TooLarge);
        }

        let number = self.next_file.fetch_add(1, Ordering::Relaxed);
        let path = self.cache.join("tmp").join(number.to_string());
        let mut file = fs::File::create(&path).await?;
        let mut size = 0;
        let mut body = response.bytes_stream();
        while let Some(chunk) =
            with_timeout(timeout, async { body.next().await.transpose() }).await?
        {
            size += chunk.len() as u64;
            // The announced length may be missing or wrong.
            if size > limit {
                drop(file);
                let _ = fs::remove_file(&path).await;
                return Ok(Fetched::TooLarge);
            }
            self.settings.download_limiter.acquire(chunk.len()).await;
            file.write_all(&chunk).await?;
            self.received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        file.flush().await?;
        Ok(Fetched::New { file: path, media_type, record })
    }

    /// Extracts the links of a stored page or style sheet.
    async fn links(&self, url: &Url, record: &FileRecord, file: &Path) -> Result<Links> {
        if record.format == Format::Other {
            return Ok(Links::new());
        }
        let bytes = fs::read(file).await?;
        let mut links = Links::new();
        transform(&bytes, url, record, &mut |kind, target| {
            let mut target = target.clone();
            // Without its scripts a page cannot show different routes.
            if !record.rendered {
                target.set_fragment(None);
            }
            links.push((kind, target));
            None
        })?;
        Ok(links)
    }

    /// Checks an address against the `robots.txt` of its server, which is
    /// fetched once per server and run.
    async fn robots_allow(&self, url: &Url) -> bool {
        let origin = url.origin().ascii_serialization();
        let cell = self.robots.lock().unwrap().entry(origin.clone()).or_default().clone();
        let rules = cell.get_or_init(|| async move {
            let timeout = self.settings.get().timeout();
            // Without a readable file everything is allowed.
            let load = async {
                let address = format!("{origin}/robots.txt");
                let mut response = self.client.get(address).send().await.ok()?;
                // Redirects within the same server are common here.
                if response.status().is_redirection() {
                    let location = response.headers().get(LOCATION)?.to_str().ok()?;
                    let target = response.url().join(location).ok()?;
                    response = self.client.get(target).send().await.ok()?;
                }
                if !response.status().is_success() {
                    return None;
                }
                let mut text = Vec::new();
                let mut body = response.bytes_stream();
                while let Some(Ok(chunk)) = body.next().await {
                    text.extend_from_slice(&chunk);
                    if text.len() >= MAX_ROBOTS_BYTES {
                        text.truncate(MAX_ROBOTS_BYTES);
                        break;
                    }
                }
                Robot::new("Bytestream", &text).ok()
            };
            tokio::time::timeout(timeout, load).await.ok().flatten()
        });
        rules.await.as_ref().is_none_or(|robot| robot.allowed(url.as_str()))
    }
}

/// Whether a page contains or loads scripts.
fn contains_script(html: &[u8]) -> bool {
    html.windows(7).any(|part| part.eq_ignore_ascii_case(b"<script"))
}

/// Measures the content of a page.
fn page_content(html: &[u8], url: &Url, record: &FileRecord) -> Result<PageContent> {
    let mut links = HashSet::new();
    transform(html, url, record, &mut |_, target| {
        links.insert(target.clone());
        None
    })?;
    Ok(PageContent { text: visible_text(html)?, links })
}

/// Joins a manifest path to the project folder.
///
/// The manifest is an ordinary file that could have been manipulated, for
/// example in a copy received from somebody else. Every part is therefore
/// checked again before it is used.
fn local_path(folder: &Path, path: &str) -> PathBuf {
    let mut result = folder.to_owned();
    result.extend(path.split('/').map(crate::names::sanitize_component));
    result
}

/// Splits `Content-Type` into media type and character set.
fn content_type(headers: &HeaderMap) -> (String, Option<String>) {
    let value = headers.get(CONTENT_TYPE).and_then(|value| value.to_str().ok()).unwrap_or("");
    let mut parts = value.split(';');
    let media_type = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let charset = parts.find_map(|part| {
        let (name, value) = part.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"').to_owned())
    });
    (media_type, charset)
}

/// Runs `resolver` on all links of a page or style sheet.
fn transform(
    bytes: &[u8],
    url: &Url,
    record: &FileRecord,
    resolver: &mut super::content::Resolver,
) -> Result<Vec<u8>> {
    let charset = record.charset.as_deref().and_then(|name| Encoding::for_label(name.as_bytes()));
    if record.format == Format::Html {
        return process_html(bytes, charset, url, resolver);
    }
    let (css, encoding, _) = charset.unwrap_or(encoding_rs::UTF_8).decode(bytes);
    let mut css = process_css(&css, url, resolver).into_owned();
    // The result is written as UTF-8. This only needs to be declared if the
    // original used something else.
    if encoding != encoding_rs::UTF_8 {
        css.insert_str(0, "@charset \"UTF-8\";\n");
    }
    Ok(css.into_bytes())
}

/// Finds the local file for an address, following redirects.
fn lookup<'a>(manifest: &'a Manifest, url: &Url) -> Option<&'a str> {
    let mut key = url.as_str();
    for _ in 0..=MAX_REDIRECTS {
        match &manifest.records.get(key)?.content {
            Content::File(file) => return Some(&file.path),
            Content::Redirect(target) => key = target.as_str(),
        }
    }
    None
}

/// Writes all pages and style sheets with rewritten links.
fn rewrite_all(folder: &Path, context: &Context, manifest: &Manifest) -> Result<()> {
    for (address, record) in &manifest.records {
        let Content::File(file) = &record.content else { continue };
        if file.format == Format::Other {
            continue;
        }
        let Ok(url) = Url::parse(address) else { continue };
        // The cache may have been cleaned up by the user.
        let Ok(bytes) = std::fs::read(context.raw_path(address)) else { continue };
        let output = transform(&bytes, &url, file, &mut |_, target| {
            if let Some(path) = lookup(manifest, target) {
                return Some(relative_link(&file.path, path));
            }
            // The route may not have been copied, but the page around it.
            if let Some(route) = route_fragment(target) {
                let mut page = target.clone();
                page.set_fragment(None);
                if let Some(path) = lookup(manifest, &page) {
                    return Some(format!("{}#{route}", relative_link(&file.path, path)));
                }
            }
            Some(target.to_string())
        })?;
        let destination = local_path(folder, &file.path);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(destination, output)?;
    }
    Ok(())
}

/// Creates the entry page of the copy, listing all start addresses.
fn start_page(name: &str, starts: &[Url], manifest: &Manifest) -> String {
    let escape = |text: &str| html_escape::encode_double_quoted_attribute(text).into_owned();
    let mut items = String::new();
    let mut only_target = None;
    for url in starts {
        let link = match lookup(manifest, url) {
            Some(path) => relative_link("index.html", path),
            None => url.to_string(),
        };
        items += &format!("<li><a href=\"{}\">{}</a></li>\n", escape(&link), escape(url.as_str()));
        only_target = Some(link);
    }
    // With a single start address the page forwards immediately.
    let refresh = only_target.filter(|_| starts.len() == 1).map(|link| {
        format!("<meta http-equiv=\"refresh\" content=\"0; url={}\">\n", escape(&link))
    });
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n{}<title>{name}</title>\n\
         </head>\n<body>\n<h1>{name}</h1>\n<ul>\n{items}</ul>\n</body>\n</html>\n",
        refresh.unwrap_or_default(),
        name = escape(name),
    )
}
