//! The HTTP(S) download manager.
//!
//! A download is split into several segments that are fetched simultaneously, if
//! the server supports range requests. Finished parts are remembered on disk,
//! so downloads can be continued after a pause, a crash or a restart.
//!
//! While a download is incomplete its data lives in `<name>.part`. The final
//! name only appears once everything has been received and verified.

use std::{
    collections::{HashMap, HashSet},
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt, future::try_join_all};
use indexmap::IndexMap;
use reqwest::{
    Response, StatusCode,
    header::{
        ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, ETAG, HeaderMap, IF_RANGE,
        LAST_MODIFIED, RANGE,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::Notify,
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    Error, ErrorCode, Result,
    events::{CoreEvent, EventSink, LogLevel},
    names,
    rate::SpeedMeter,
    remote::with_timeout,
    settings::SharedSettings,
    store,
};

/// Interval of progress reports.
const TICK: Duration = Duration::from_millis(250);
/// Interval in which the state of running downloads is saved.
const SAVE_INTERVAL: Duration = Duration::from_secs(3);
/// Segments smaller than this are not worth an additional connection.
const MIN_SEGMENT: u64 = 1024 * 1024;
/// Source name used in the message log.
const LOG_SOURCE: &str = "HTTP";

/// Life cycle of a download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadState {
    Pending,
    Running,
    Paused,
    Completed,
    Failed,
}

/// One download in the form shown to the user and saved to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub id: String,
    pub url: String,
    pub file_name: String,
    pub folder: PathBuf,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub speed: u64,
    pub state: DownloadState,
    /// Maximum number of simultaneous connections.
    pub connections: usize,
    /// Whether the server allows continuing; unknown before the first contact.
    pub resumable: Option<bool>,
    /// Expected SHA-256 or SHA-512 value in lower case hexadecimal notation.
    pub checksum: Option<String>,
    /// Not saved: an old error is of no use after a restart.
    #[serde(skip_deserializing)]
    pub error: Option<Error>,
}

/// Request to add downloads.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDownload {
    pub url: String,
    pub folder: PathBuf,
    /// Empty = determined by the server.
    #[serde(default)]
    pub file_name: String,
    pub connections: usize,
    #[serde(default)]
    pub checksum: String,
}

/// A contiguous byte range of the file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Segment {
    start: u64,
    /// First byte after the segment.
    end: u64,
    /// Number of bytes already written.
    done: Arc<AtomicU64>,
}

/// Login data taken from a URL. Kept in memory only, never saved.
type Login = Option<(String, String)>;

/// Internal, persistent state of a download.
#[derive(Serialize, Deserialize)]
struct Job {
    item: DownloadItem,
    /// Empty until the server confirmed support for ranges.
    segments: Vec<Segment>,
    /// `ETag` or `Last-Modified`; proves that the file is still the same.
    validator: Option<String>,
    /// The final file name is known and reserved.
    named: bool,
    #[serde(skip)]
    login: Login,
    #[serde(skip)]
    cancel: CancellationToken,
    /// Counts the bytes of downloads without segments.
    #[serde(skip)]
    stream_progress: Arc<AtomicU64>,
    #[serde(skip)]
    meter: SpeedMeter,
    /// A worker is active, see [`crate::transfer`].
    #[serde(skip)]
    busy: bool,
}

impl Job {
    /// Number of bytes received so far.
    fn downloaded(&self) -> u64 {
        if self.segments.is_empty() {
            self.stream_progress.load(Ordering::Relaxed)
        } else {
            self.segments.iter().map(|segment| segment.done.load(Ordering::Relaxed)).sum()
        }
    }

    /// Path of the finished file.
    fn target(&self) -> PathBuf {
        self.item.folder.join(&self.item.file_name)
    }

    /// Forgets all received data.
    fn restart(&mut self) {
        self.segments.clear();
        self.validator = None;
        self.stream_progress.store(0, Ordering::Relaxed);
    }
}

/// Path of the incomplete file belonging to `target`.
fn part_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

#[derive(Default)]
struct State {
    jobs: IndexMap<String, Job>,
    changed: HashSet<String>,
    busy: usize,
    /// Something changed that is worth saving.
    dirty: bool,
    /// Partial files of removed downloads whose worker has not ended yet.
    orphans: HashMap<String, PathBuf>,
}

struct Inner {
    state: Mutex<State>,
    wake: Notify,
    client: reqwest::Client,
    settings: Arc<SharedSettings>,
    events: EventSink,
    path: PathBuf,
}

/// Handle to the download manager; clones refer to the same instance.
#[derive(Clone)]
pub struct DownloadManager(Arc<Inner>);

/// Builds the HTTP client for downloads.
fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(crate::USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        // Files have to be stored exactly as they are. Transparent
        // decompression would also make byte ranges meaningless.
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .build()?)
}

impl DownloadManager {
    /// Loads saved downloads from `path` and starts the scheduler.
    pub fn new(path: PathBuf, settings: Arc<SharedSettings>, events: EventSink) -> Result<Self> {
        let mut state = State::default();
        for mut job in store::load_json::<Vec<Job>>(&path) {
            // Nothing starts by itself after a restart; the user may be on an
            // expensive mobile connection now.
            if matches!(job.item.state, DownloadState::Pending | DownloadState::Running) {
                job.item.state = DownloadState::Paused;
            }
            job.item.speed = 0;
            state.jobs.insert(job.item.id.clone(), job);
        }
        let inner = Arc::new(Inner {
            state: Mutex::new(state),
            wake: Notify::new(),
            client: http_client()?,
            settings,
            events,
            path,
        });
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            let mut last_save = Instant::now();
            loop {
                let Some(inner) = weak.upgrade() else { break };
                inner.schedule();
                inner.report();
                if last_save.elapsed() >= SAVE_INTERVAL {
                    inner.save();
                    last_save = Instant::now();
                }
                let _ = tokio::time::timeout(TICK, inner.wake.notified()).await;
            }
        });
        Ok(Self(inner))
    }

    /// All downloads in the order they were added.
    pub fn list(&self) -> Vec<DownloadItem> {
        self.0.lock().jobs.values().map(|job| job.item.clone()).collect()
    }

    /// Adds a download and returns its identifier.
    pub fn add(&self, new: NewDownload) -> Result<String> {
        let mut url = Url::parse(new.url.trim())?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::invalid(format!("{}://", url.scheme())));
        }
        if new.folder.as_os_str().is_empty() || !new.folder.is_absolute() {
            return Err(Error::invalid("folder"));
        }
        let checksum = new.checksum.trim().to_ascii_lowercase();
        if !checksum.is_empty()
            && !(matches!(checksum.len(), 64 | 128)
                && checksum.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(Error::invalid("checksum"));
        }
        // Move login data out of the URL: the URL is saved and displayed.
        let login = take_login(&mut url);

        let requested = new.file_name.trim();
        let id = uuid::Uuid::new_v4().to_string();
        let item = DownloadItem {
            id: id.clone(),
            file_name: if requested.is_empty() {
                name_from_url(&url)
            } else {
                names::sanitize_component(requested)
            },
            url: url.into(),
            folder: new.folder,
            size: None,
            downloaded: 0,
            speed: 0,
            state: DownloadState::Pending,
            connections: new.connections.clamp(1, 16),
            resumable: None,
            checksum: (!checksum.is_empty()).then_some(checksum),
            error: None,
        };
        let mut state = self.0.lock();
        let mut job = Job {
            item,
            segments: Vec::new(),
            validator: None,
            named: false,
            login,
            cancel: CancellationToken::new(),
            stream_progress: Arc::default(),
            meter: SpeedMeter::default(),
            busy: false,
        };
        // A name chosen by the user is final; otherwise the server may still
        // suggest a better one.
        if !requested.is_empty() {
            job.item.file_name = state.free_name(&job.item.folder, &job.item.file_name);
            job.named = true;
        }
        state.jobs.insert(id.clone(), job);
        state.changed.insert(id.clone());
        state.dirty = true;
        drop(state);
        self.0.wake.notify_one();
        Ok(id)
    }

    /// Stops downloads; received data is kept.
    pub fn pause(&self, ids: &[String]) {
        self.0.update(ids, |job| {
            if matches!(job.item.state, DownloadState::Pending | DownloadState::Running) {
                job.cancel.cancel();
                job.item.state = DownloadState::Paused;
            }
        });
    }

    /// Continues paused and repeats failed downloads.
    pub fn resume(&self, ids: &[String]) {
        self.0.update(ids, |job| {
            if matches!(job.item.state, DownloadState::Paused | DownloadState::Failed) {
                job.item.state = DownloadState::Pending;
                job.item.error = None;
            }
        });
        self.0.wake.notify_one();
    }

    /// Removes downloads from the list. Partial files are deleted, completed
    /// files always stay on the disk.
    pub fn remove(&self, ids: &[String]) {
        let mut state = self.0.lock();
        for id in ids {
            let Some(job) = state.jobs.shift_remove(id) else { continue };
            job.cancel.cancel();
            if !job.named || job.item.state == DownloadState::Completed {
                continue;
            }
            let part = part_path(&job.target());
            if job.busy {
                // The worker still has the file open, which prevents deleting
                // it on Windows. It takes care of the file when it ends.
                state.orphans.insert(id.clone(), part);
            } else {
                let _ = std::fs::remove_file(part);
            }
        }
        state.dirty = true;
        drop(state);
        self.0.save();
    }

    /// Looks up a single download.
    pub fn get(&self, id: &str) -> Option<DownloadItem> {
        self.0.lock().jobs.get(id).map(|job| job.item.clone())
    }

    /// Saves the current state immediately, e.g. before the program ends.
    pub fn save(&self) {
        self.0.lock().dirty = true;
        self.0.save();
    }
}

impl State {
    /// Finds a file name that is neither used on the disk nor reserved.
    fn free_name(&self, folder: &Path, name: &str) -> String {
        let reserved: HashSet<PathBuf> = self
            .jobs
            .values()
            .filter(|job| job.named && job.item.state != DownloadState::Completed)
            .map(Job::target)
            .collect();
        names::unique_path(&folder.join(name), |path| {
            reserved.contains(path) || part_path(path).exists()
        })
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(name)
        .to_owned()
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn update(&self, ids: &[String], change: impl Fn(&mut Job)) {
        let mut state = self.lock();
        for id in ids {
            if let Some(job) = state.jobs.get_mut(id) {
                change(job);
                state.changed.insert(id.clone());
            }
        }
        state.dirty = true;
    }

    /// Runs `access` on a job; fails if the job has been removed.
    fn with_job<T>(&self, id: &str, access: impl FnOnce(&mut Job) -> T) -> Result<T> {
        self.lock().jobs.get_mut(id).map(access).ok_or_else(Error::cancelled)
    }

    fn schedule(self: &Arc<Self>) {
        let limit = self.settings.get().max_downloads;
        let mut state = self.lock();
        let state = &mut *state;
        for (id, job) in &mut state.jobs {
            if state.busy >= limit {
                break;
            }
            if job.item.state != DownloadState::Pending || job.busy {
                continue;
            }
            job.busy = true;
            job.cancel = CancellationToken::new();
            job.item.state = DownloadState::Running;
            job.meter.reset();
            state.busy += 1;
            state.changed.insert(id.clone());
            let (inner, id) = (self.clone(), id.clone());
            tokio::spawn(async move { inner.work(id).await });
        }
    }

    fn report(&self) {
        let items: Vec<_> = {
            let mut state = self.lock();
            let state = &mut *state;
            let mut items = Vec::new();
            for (id, job) in &mut state.jobs {
                if !job.busy && !state.changed.contains(id) {
                    continue;
                }
                state.dirty |= job.busy;
                if job.item.state != DownloadState::Completed {
                    job.item.downloaded = job.downloaded();
                }
                job.item.speed = match job.item.state {
                    DownloadState::Running => job.meter.update(job.item.downloaded),
                    _ => 0,
                };
                items.push(job.item.clone());
            }
            state.changed.clear();
            items
        };
        if !items.is_empty() {
            self.events.send(CoreEvent::Downloads(items));
        }
    }

    fn save(&self) {
        let mut state = self.lock();
        if !std::mem::take(&mut state.dirty) {
            return;
        }
        let jobs: Vec<_> = state.jobs.values().collect();
        if let Err(error) = store::save_json(&self.path, &jobs) {
            log::error!("cannot save the download list: {error}");
        }
    }

    /// Runs one download and records the result.
    async fn work(self: Arc<Self>, id: String) {
        let Ok(cancel) = self.with_job(&id, |job| job.cancel.clone()) else {
            self.lock().busy -= 1;
            return;
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Error::cancelled()),
            result = self.download(&id) => result,
        };

        let mut state = self.lock();
        state.busy -= 1;
        state.dirty = true;
        state.changed.insert(id.clone());
        if let Some(job) = state.jobs.get_mut(&id) {
            job.busy = false;
            let name = job.item.file_name.clone();
            match result {
                Err(_) if job.item.state != DownloadState::Running => {}
                Ok(size) => {
                    job.item.state = DownloadState::Completed;
                    job.item.size = Some(size);
                    job.item.downloaded = size;
                    self.events.log(LogLevel::Success, LOG_SOURCE, "transferCompleted", &[&name]);
                }
                Err(error) => {
                    job.item.state = DownloadState::Failed;
                    let args = [name.as_str(), error.detail.as_str()];
                    self.events.log(LogLevel::Error, LOG_SOURCE, "transferFailed", &args);
                    job.item.error = Some(error);
                }
            }
        }
        if let Some(part) = state.orphans.remove(&id) {
            let _ = std::fs::remove_file(part);
        }
        drop(state);
        self.wake.notify_one();
    }

    /// Downloads a file completely and returns its size.
    async fn download(&self, id: &str) -> Result<u64> {
        let (mut attempts, mut restarted) = (0, false);
        loop {
            match self.attempt(id).await {
                // The file on the server is a different one now. The old parts
                // are useless; start again, but only once.
                Err(error) if error.code == ErrorCode::RemoteChanged && !restarted => {
                    restarted = true;
                    self.with_job(id, Job::restart)?;
                }
                // Segments repeat failed requests themselves, so only problems
                // outside of them are left to be handled here.
                Err(error)
                    if error.is_transient()
                        && attempts < self.settings.get().max_retries
                        && self.with_job(id, |job| job.segments.is_empty())? =>
                {
                    attempts += 1;
                    log::info!("repeating a download: {error}");
                    tokio::time::sleep(retry_delay(attempts)).await;
                }
                result => return result,
            }
        }
    }

    async fn attempt(&self, id: &str) -> Result<u64> {
        let (url, login, has_segments) = self.with_job(id, |job| {
            (job.item.url.clone(), job.login.clone(), !job.segments.is_empty())
        })?;
        let request = Request { inner: self, url, login };

        // The partial file may have been deleted while the download was paused.
        let part = part_path(&self.with_job(id, |job| job.target())?);
        let resume = has_segments && fs::try_exists(&part).await.unwrap_or(false);
        if !resume {
            self.with_job(id, Job::restart)?;
            if let Some(response) = self.prepare(id, &request).await? {
                self.receive_stream(id, response).await?;
                return self.finish(id).await;
            }
        }
        self.receive_segments(id, &request).await?;
        self.finish(id).await
    }

    /// First contact with the server: determines name, size and capabilities.
    ///
    /// Returns the open response if the server does not support ranges, so that
    /// the content does not have to be requested a second time.
    async fn prepare(&self, id: &str, request: &Request<'_>) -> Result<Option<Response>> {
        // Requesting a single byte reveals more reliably than a HEAD request
        // whether ranges are really supported.
        let mut response = request.send(Some("bytes=0-0".into()), None).await?;
        if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            // An empty file does not even have a first byte.
            response = request.send(None, None).await?;
        }
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }

        let total = match response.status() {
            StatusCode::PARTIAL_CONTENT => {
                content_range(response.headers()).and_then(|(_, total)| total)
            }
            _ => None,
        };
        let name =
            name_from_headers(response.headers()).unwrap_or_else(|| name_from_url(response.url()));

        let (part, segments) = {
            let mut state = self.lock();
            let job = state.jobs.get(id).ok_or_else(Error::cancelled)?;
            let named = (!job.named).then(|| state.free_name(&job.item.folder, &name));
            let job = state.jobs.get_mut(id).ok_or_else(Error::cancelled)?;
            if let Some(name) = named {
                job.item.file_name = name;
                job.named = true;
            }
            job.item.resumable = Some(total.is_some());
            job.item.size = total.or_else(|| match response.status() {
                StatusCode::OK => response.content_length(),
                _ => None,
            });
            if let Some(total) = total {
                job.validator = validator(response.headers());
                job.segments = split(total, job.item.connections);
            }
            state.dirty = true;
            let job = &state.jobs[id];
            (part_path(&job.target()), job.segments.clone())
        };

        if let Some(folder) = part.parent() {
            fs::create_dir_all(folder).await?;
        }
        let file = fs::File::create(&part).await?;
        if total.is_none() {
            // A partial answer without total size cannot be used at all.
            if response.status() == StatusCode::PARTIAL_CONTENT {
                response = request.send(None, None).await?;
            }
            return Ok(Some(response));
        }
        // Reserve the final size, so that a full disk is noticed early where
        // the file system supports it and segments can write anywhere.
        file.set_len(segments.last().map_or(0, |segment| segment.end)).await?;
        Ok(None)
    }

    /// Receives a response of a server without support for ranges.
    async fn receive_stream(&self, id: &str, response: Response) -> Result<()> {
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }
        let expected = response.content_length();
        let (part, progress) =
            self.with_job(id, |job| (part_path(&job.target()), job.stream_progress.clone()))?;
        let mut file = fs::OpenOptions::new().write(true).open(part).await?;
        let timeout = self.settings.get().timeout();
        let mut body = response.bytes_stream();
        while let Some(chunk) =
            with_timeout(timeout, async { body.next().await.transpose() }).await?
        {
            self.settings.download_limiter.acquire(chunk.len()).await;
            file.write_all(&chunk).await?;
            progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        file.flush().await?;
        let received = progress.load(Ordering::Relaxed);
        match expected {
            Some(expected) if expected != received => {
                Err(Error::new(ErrorCode::Connection, format!("{received} / {expected} bytes")))
            }
            _ => Ok(()),
        }
    }

    /// Fetches all missing segments simultaneously.
    async fn receive_segments(&self, id: &str, request: &Request<'_>) -> Result<()> {
        let (part, segments, validator) = self.with_job(id, |job| {
            (part_path(&job.target()), job.segments.clone(), job.validator.clone())
        })?;
        let total = segments.last().map_or(0, |segment| segment.end);
        try_join_all(segments.iter().map(|segment| {
            self.receive_segment(request, &part, segment, total, validator.as_deref())
        }))
        .await?;
        Ok(())
    }

    /// Fetches one segment, repeating the request after connection problems.
    async fn receive_segment(
        &self,
        request: &Request<'_>,
        part: &Path,
        segment: &Segment,
        total: u64,
        validator: Option<&str>,
    ) -> Result<()> {
        let mut attempts = 0;
        loop {
            let before = segment.done.load(Ordering::Relaxed);
            if segment.start + before >= segment.end {
                return Ok(());
            }
            let result = self.receive_range(request, part, segment, total, validator).await;
            // As long as data keeps arriving the connection is good enough.
            if segment.done.load(Ordering::Relaxed) > before {
                attempts = 0;
            }
            match result {
                Ok(()) => {}
                Err(error)
                    if error.is_transient() && attempts < self.settings.get().max_retries =>
                {
                    attempts += 1;
                    log::info!("repeating a download segment: {error}");
                    tokio::time::sleep(retry_delay(attempts)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Sends one range request and writes the answer to the partial file.
    async fn receive_range(
        &self,
        request: &Request<'_>,
        part: &Path,
        segment: &Segment,
        total: u64,
        validator: Option<&str>,
    ) -> Result<()> {
        let mut position = segment.start + segment.done.load(Ordering::Relaxed);
        let range = format!("bytes={position}-{}", segment.end - 1);
        let response = request.send(Some(range), validator).await?;
        match response.status() {
            StatusCode::PARTIAL_CONTENT => {}
            // `If-Range` makes the server send the whole file if it changed.
            StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE => {
                return Err(Error::new(ErrorCode::RemoteChanged, ""));
            }
            status => return Err(status_error(status)),
        }
        match content_range(response.headers()) {
            Some((start, size)) if start == position && size.is_none_or(|size| size == total) => {}
            _ => return Err(Error::new(ErrorCode::RemoteChanged, "")),
        }

        let mut file = fs::OpenOptions::new().write(true).open(part).await?;
        file.seek(SeekFrom::Start(position)).await?;
        let timeout = self.settings.get().timeout();
        let mut body = response.bytes_stream();
        while position < segment.end {
            let next = with_timeout(timeout, async { body.next().await.transpose() }).await?;
            let Some(chunk) = next else {
                return Err(Error::new(ErrorCode::Connection, "unexpected end of data"));
            };
            // Never write into the neighbouring segment, whatever is received.
            let length = chunk.len().min((segment.end - position) as usize);
            self.settings.download_limiter.acquire(length).await;
            file.write_all(&chunk[..length]).await?;
            // Bytes may only be counted once they have reached the operating
            // system; otherwise a resumed file could contain gaps.
            file.flush().await?;
            position += length as u64;
            segment.done.fetch_add(length as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Verifies the complete file and gives it its final name.
    async fn finish(&self, id: &str) -> Result<u64> {
        let (target, checksum) =
            self.with_job(id, |job| (job.target(), job.item.checksum.clone()))?;
        let part = part_path(&target);
        if let Some(expected) = checksum {
            let actual = file_checksum(&part, expected.len()).await?;
            if actual != expected {
                // Repeating the download has to start from scratch.
                self.with_job(id, Job::restart)?;
                return Err(Error::new(ErrorCode::ChecksumMismatch, actual));
            }
        }
        // Another program may have created the target in the meantime.
        let target = names::unique_path(&target, |_| false);
        fs::rename(&part, &target).await?;
        let size = fs::metadata(&target).await?.len();
        if let Some(name) = target.file_name().and_then(|name| name.to_str()) {
            self.with_job(id, |job| job.item.file_name = name.to_owned())?;
        }
        Ok(size)
    }
}

/// Sends requests for one download.
struct Request<'a> {
    inner: &'a Inner,
    url: String,
    login: Login,
}

impl Request<'_> {
    async fn send(&self, range: Option<String>, validator: Option<&str>) -> Result<Response> {
        let mut request = self.inner.client.get(&self.url).header(ACCEPT_ENCODING, "identity");
        if let Some((user, password)) = &self.login {
            request = request.basic_auth(user, Some(password));
        }
        if let Some(range) = range {
            request = request.header(RANGE, range);
            if let Some(validator) = validator {
                request = request.header(IF_RANGE, validator);
            }
        }
        with_timeout(self.inner.settings.get().timeout(), request.send()).await
    }
}

/// Waiting time before attempt number `attempt`: 2, 4, 8, … at most 30 seconds.
pub(crate) fn retry_delay(attempt: u32) -> Duration {
    Duration::from_secs((1 << attempt.min(5)).min(30))
}

/// Converts an HTTP status into an error.
pub(crate) fn status_error(status: StatusCode) -> Error {
    let code = match status {
        StatusCode::UNAUTHORIZED | StatusCode::PROXY_AUTHENTICATION_REQUIRED => ErrorCode::Auth,
        StatusCode::FORBIDDEN => ErrorCode::PermissionDenied,
        StatusCode::NOT_FOUND | StatusCode::GONE => ErrorCode::NotFound,
        // Overload and gateway problems usually disappear by themselves.
        StatusCode::REQUEST_TIMEOUT
        | StatusCode::TOO_MANY_REQUESTS
        | StatusCode::INTERNAL_SERVER_ERROR
        | StatusCode::BAD_GATEWAY
        | StatusCode::SERVICE_UNAVAILABLE
        | StatusCode::GATEWAY_TIMEOUT => ErrorCode::Connection,
        _ => ErrorCode::Http,
    };
    Error::new(code, format!("HTTP {status}"))
}

/// Divides a file into at most `connections` segments of similar size.
fn split(total: u64, connections: usize) -> Vec<Segment> {
    let count = (total / MIN_SEGMENT).clamp(1, connections.max(1) as u64);
    (0..count)
        .map(|index| Segment {
            start: total * index / count,
            end: total * (index + 1) / count,
            done: Arc::default(),
        })
        .collect()
}

/// Parses `Content-Range: bytes 0-99/1234` into start and total size.
fn content_range(headers: &HeaderMap) -> Option<(u64, Option<u64>)> {
    let value = headers.get(CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (range, total) = value.split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()))
}

/// Selects the value for later `If-Range` headers.
fn validator(headers: &HeaderMap) -> Option<String> {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    text(ETAG)
        // Weak tags only promise similar content, which is not sufficient.
        .filter(|tag| !tag.starts_with("W/"))
        .or_else(|| text(LAST_MODIFIED))
        .map(str::to_owned)
}

/// Removes and returns user name and password of a URL.
pub(crate) fn take_login(url: &mut Url) -> Login {
    if url.username().is_empty() && url.password().is_none() {
        return None;
    }
    let decode =
        |text: &str| percent_encoding::percent_decode_str(text).decode_utf8_lossy().into_owned();
    let login = (decode(url.username()), decode(url.password().unwrap_or_default()));
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Some(login)
}

/// Uses the last part of the URL path as file name.
fn name_from_url(url: &Url) -> String {
    let segment = url
        .path_segments()
        .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
        .unwrap_or_default();
    if segment.is_empty() {
        return "index.html".to_owned();
    }
    let name = percent_encoding::percent_decode_str(segment).decode_utf8_lossy();
    names::sanitize_component(&name)
}

/// Reads the file name from `Content-Disposition` (RFC 6266).
fn name_from_headers(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(CONTENT_DISPOSITION)?;
    // Many servers send raw UTF-8 although only ASCII is allowed.
    let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
    let mut plain = None;
    for (name, content) in disposition_parameters(&value) {
        match name.as_str() {
            // Extended notation: filename*=UTF-8''na%C3%AFve.txt
            "filename*" => {
                let mut fields = content.splitn(3, '\'');
                let charset = fields.next()?.to_ascii_lowercase();
                let encoded = fields.nth(1)?;
                let bytes: Vec<u8> = percent_encoding::percent_decode_str(encoded).collect();
                let encoding = encoding_rs::Encoding::for_label(charset.as_bytes())?;
                let decoded = encoding.decode(&bytes).0;
                return Some(names::sanitize_component(&decoded));
            }
            "filename" => plain = Some(content),
            _ => {}
        }
    }
    plain.filter(|name| !name.is_empty()).map(|name| names::sanitize_component(&name))
}

/// Splits header parameters, respecting quoted strings with `;` inside.
fn disposition_parameters(value: &str) -> Vec<(String, String)> {
    let mut parameters = Vec::new();
    let mut parts = Vec::new();
    let (mut current, mut quoted, mut escaped) = (String::new(), false, false);
    for c in value.chars() {
        match c {
            _ if escaped => {
                current.push(c);
                escaped = false;
            }
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    parts.push(current);
    for part in parts {
        if let Some((name, content)) = part.split_once('=') {
            parameters.push((name.trim().to_ascii_lowercase(), content.trim().to_owned()));
        }
    }
    parameters
}

/// Calculates SHA-256 (64 digits) or SHA-512 (128 digits) of a file.
async fn file_checksum(path: &Path, digits: usize) -> Result<String> {
    async fn digest<D: Digest>(mut file: fs::File) -> Result<String> {
        let mut digest = D::new();
        let mut buffer = vec![0; 1024 * 1024];
        loop {
            let count = file.read(&mut buffer).await?;
            if count == 0 {
                return Ok(hex::encode(digest.finalize()));
            }
            digest.update(&buffer[..count]);
        }
    }
    let file = fs::File::open(path).await?;
    if digits == 128 { digest::<Sha512>(file).await } else { digest::<Sha256>(file).await }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disposition(value: &str) -> Option<String> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_DISPOSITION, reqwest::header::HeaderValue::from_str(value).unwrap());
        name_from_headers(&headers)
    }

    #[test]
    fn file_names_from_headers() {
        assert_eq!(disposition("attachment; filename=a.zip").unwrap(), "a.zip");
        assert_eq!(disposition(r#"attachment; filename="a;b \"c\".zip""#).unwrap(), "a;b _c_.zip");
        assert_eq!(
            disposition("attachment; filename=x; filename*=UTF-8''gr%C3%BC%C3%9Fe.txt").unwrap(),
            "grüße.txt"
        );
        assert_eq!(disposition(r#"attachment; filename="../../x""#).unwrap(), ".._.._x");
        assert_eq!(disposition("inline"), None);
    }

    #[test]
    fn file_names_from_urls() {
        let name = |url| name_from_url(&Url::parse(url).unwrap());
        assert_eq!(name("https://example.org/a/b%20c.zip?x=1"), "b c.zip");
        assert_eq!(name("https://example.org/a/"), "a");
        assert_eq!(name("https://example.org"), "index.html");
        assert_eq!(name("https://example.org/..%2F..%2Fevil"), ".._.._evil");
    }

    #[test]
    fn segments_cover_the_whole_file() {
        for (total, connections) in [(0, 4), (10, 4), (5 * MIN_SEGMENT + 3, 4), (1 << 40, 16)] {
            let segments = split(total, connections);
            assert_eq!(segments[0].start, 0);
            assert_eq!(segments.last().unwrap().end, total);
            assert!(segments.windows(2).all(|pair| pair[0].end == pair[1].start));
        }
        assert_eq!(split(100, 8).len(), 1);
    }

    #[test]
    fn login_is_removed_from_urls() {
        let mut url = Url::parse("https://us%40er:p%3Aw@example.org/x").unwrap();
        assert_eq!(take_login(&mut url), Some(("us@er".into(), "p:w".into())));
        assert_eq!(url.as_str(), "https://example.org/x");
        assert_eq!(take_login(&mut url), None);
    }
}
