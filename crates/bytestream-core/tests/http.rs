//! Tests of the download manager and the website copier against a small web
//! server running inside of the test process.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use bytestream_core::{
    ErrorCode,
    download::{DownloadItem, DownloadManager, DownloadState, NewDownload},
    events::{CoreEvent, EventSink},
    mirror::{
        MirrorManager, MirrorProject, MirrorState, PageRenderer, RenderMode, RenderedPage, Scope,
    },
    settings::{Settings, SharedSettings},
};
use sha2::{Digest, Sha256};

/// Behaviour and statistics of the test server.
#[derive(Default)]
struct Site {
    /// Path (with query) to media type and content.
    files: Mutex<HashMap<String, (&'static str, Vec<u8>)>>,
    /// All requests as `METHOD path [status]`.
    requests: Mutex<Vec<String>>,
    /// Ignore range requests.
    no_ranges: bool,
    /// Cut the connection after this many bytes, for the first n requests.
    truncate: usize,
    truncations_left: AtomicUsize,
}

impl Site {
    fn add(&self, path: &str, media_type: &'static str, content: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(path.to_owned(), (media_type, content.into()));
    }

    fn count(&self, needle: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|line| line.contains(needle)).count()
    }
}

/// Answers a request with support for ranges and entity tags.
async fn serve(State(site): State<Arc<Site>>, request: Request) -> Response {
    let path = request.uri().path_and_query().unwrap().to_string();
    let headers = request.headers().clone();
    let response = respond(&site, &path, &headers);
    let line = format!("GET {path} [{}]", response.status().as_u16());
    site.requests.lock().unwrap().push(line);
    response
}

fn respond(site: &Site, path: &str, headers: &HeaderMap) -> Response {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    if let Some(target) = path.strip_prefix("/redirect/") {
        let location = format!("/{target}");
        return (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    }
    if path.starts_with("/secret") && text(header::AUTHORIZATION) != Some("Basic dTpw") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some((media_type, content)) = site.files.lock().unwrap().get(path).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag = format!("\"{}\"", hex::encode(&Sha256::digest(&content)[..8]));
    if text(header::IF_NONE_MATCH) == Some(etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }

    let mut status = StatusCode::OK;
    let mut body = content.clone();
    let mut response =
        Response::builder().header(header::CONTENT_TYPE, media_type).header(header::ETAG, &etag);
    let range = text(header::RANGE)
        .filter(|_| !site.no_ranges)
        .filter(|_| text(header::IF_RANGE).is_none_or(|validator| validator == etag))
        .and_then(|range| range.strip_prefix("bytes="))
        .and_then(|range| range.split_once('-'));
    if let Some((start, end)) = range {
        let start: usize = start.parse().unwrap();
        let end: usize = end.parse().unwrap();
        if start >= content.len() {
            return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
        }
        let end = end.min(content.len() - 1);
        body = content[start..=end].to_vec();
        status = StatusCode::PARTIAL_CONTENT;
        response = response
            .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{}", content.len()));
    }
    response = response.header(header::CONTENT_LENGTH, body.len());

    // Simulate a lost connection by announcing more than is delivered.
    let left = &site.truncations_left;
    if site.truncate > 0
        && body.len() > site.truncate
        && left.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok()
    {
        body.truncate(site.truncate);
        let chunks = [Ok(body), Err(std::io::Error::other("connection lost"))];
        let stream = futures_util::stream::iter(chunks);
        return response.status(status).body(Body::from_stream(stream)).unwrap();
    }
    response.status(status).body(Body::from(body)).unwrap()
}

/// Starts the server and returns its address without trailing slash.
async fn start(site: Site) -> (Arc<Site>, String) {
    bytestream_core::init_crypto();
    let site = Arc::new(site);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(serve).with_state(site.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (site, address)
}

fn settings() -> Arc<SharedSettings> {
    Arc::new(SharedSettings::new(Settings::default()))
}

/// Reproducible pseudo random data.
fn test_data(length: usize) -> Vec<u8> {
    let mut state = 1u32;
    std::iter::repeat_with(|| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    })
    .take(length)
    .collect()
}

fn new_download(url: String, folder: &Path) -> NewDownload {
    NewDownload {
        url,
        folder: folder.to_owned(),
        file_name: String::new(),
        connections: 4,
        checksum: String::new(),
    }
}

/// Waits until a download is neither pending nor running.
async fn wait(manager: &DownloadManager, id: &str) -> DownloadItem {
    for _ in 0..600 {
        let item = manager.get(id).unwrap();
        if !matches!(item.state, DownloadState::Pending | DownloadState::Running) {
            return item;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the download did not finish in time");
}

#[tokio::test]
async fn segmented_download_with_checksum() {
    let data = test_data(5_000_000);
    let site = Site::default();
    site.add("/big.bin", "application/octet-stream", data.clone());
    let (site, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let manager =
        DownloadManager::new(folder.path().join("state.json"), settings(), EventSink::null())
            .unwrap();

    let mut new = new_download(format!("{address}/big.bin"), folder.path());
    new.checksum = hex::encode(Sha256::digest(&data)).to_uppercase();
    let first = manager.add(new).unwrap();
    let item = wait(&manager, &first).await;
    assert_eq!(item.state, DownloadState::Completed, "{:?}", item.error);
    assert_eq!(item.file_name, "big.bin");
    assert_eq!(std::fs::read(folder.path().join("big.bin")).unwrap(), data);
    assert!(!folder.path().join("big.bin.part").exists());
    // One probe and four segments.
    assert_eq!(site.count("[206]"), 5);

    // The same file again must not replace the first one.
    let mut new = new_download(format!("{address}/big.bin"), folder.path());
    new.checksum = "0".repeat(64);
    let second = manager.add(new).unwrap();
    let item = wait(&manager, &second).await;
    assert_eq!(item.file_name, "big (1).bin");
    assert_eq!(item.error.unwrap().code, ErrorCode::ChecksumMismatch);
}

#[tokio::test]
async fn interrupted_connections_are_continued() {
    let data = test_data(3_000_000);
    let site =
        Site { truncate: 300_000, truncations_left: AtomicUsize::new(2), ..Default::default() };
    site.add("/f", "application/octet-stream", data.clone());
    let (_, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let manager =
        DownloadManager::new(folder.path().join("s.json"), settings(), EventSink::null()).unwrap();
    let id = manager.add(new_download(format!("{address}/f"), folder.path())).unwrap();
    assert_eq!(wait(&manager, &id).await.state, DownloadState::Completed);
    assert_eq!(std::fs::read(folder.path().join("f")).unwrap(), data);
}

#[tokio::test]
async fn servers_without_ranges_empty_files_and_logins() {
    let data = test_data(200_000);
    let site = Site { no_ranges: true, ..Default::default() };
    site.add("/plain", "text/plain", data.clone());
    site.add("/empty", "text/plain", "");
    site.add("/secret", "text/plain", "x");
    let (_, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("s.json");
    let manager = DownloadManager::new(state.clone(), settings(), EventSink::null()).unwrap();
    let add = |url: String| manager.add(new_download(url, folder.path())).unwrap();

    let plain = wait(&manager, &add(format!("{address}/plain"))).await;
    assert_eq!((plain.state, plain.resumable), (DownloadState::Completed, Some(false)));
    assert_eq!(std::fs::read(folder.path().join("plain")).unwrap(), data);
    let empty = wait(&manager, &add(format!("{address}/empty"))).await;
    assert_eq!((empty.state, empty.size), (DownloadState::Completed, Some(0)));

    let denied = wait(&manager, &add(format!("{address}/secret"))).await;
    assert_eq!(denied.error.unwrap().code, ErrorCode::Auth);
    let login = add(format!("{address}/secret").replace("://", "://u:p@"));
    assert_eq!(wait(&manager, &login).await.state, DownloadState::Completed);
    // The password must not be written to disk.
    manager.save();
    assert!(!std::fs::read_to_string(state).unwrap().contains("u:p"));

    let missing = wait(&manager, &add(format!("{address}/missing"))).await;
    assert_eq!(missing.error.unwrap().code, ErrorCode::NotFound);
    assert!(manager.add(new_download("file:///etc/passwd".into(), folder.path())).is_err());
}

#[tokio::test]
async fn pause_restart_and_changed_file() {
    let data = test_data(4_000_000);
    let site = Site::default();
    site.add("/f.bin", "application/octet-stream", data.clone());
    let (site, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("s.json");

    // Slow enough to be interrupted in the middle.
    let slow =
        Arc::new(SharedSettings::new(Settings { download_limit_kib: 1500, ..Default::default() }));
    let manager = DownloadManager::new(state.clone(), slow, EventSink::null()).unwrap();
    let id = manager.add(new_download(format!("{address}/f.bin"), folder.path())).unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    manager.pause(std::slice::from_ref(&id));
    tokio::time::sleep(Duration::from_millis(400)).await;
    let paused = manager.get(&id).unwrap();
    assert_eq!(paused.state, DownloadState::Paused);
    assert!(paused.downloaded > 0 && paused.downloaded < data.len() as u64);
    manager.save();
    drop(manager);

    // A new instance, as after a restart of the program, continues the file.
    let manager = DownloadManager::new(state.clone(), settings(), EventSink::null()).unwrap();
    assert_eq!(manager.get(&id).unwrap().downloaded, paused.downloaded);
    // Meanwhile the file changed, so the old parts must be discarded.
    let changed: Vec<u8> = data.iter().map(|byte| !byte).collect();
    site.add("/f.bin", "application/octet-stream", changed.clone());
    manager.resume(std::slice::from_ref(&id));
    assert_eq!(wait(&manager, &id).await.state, DownloadState::Completed);
    assert_eq!(std::fs::read(folder.path().join("f.bin")).unwrap(), changed);
}

#[tokio::test]
async fn resume_requests_only_missing_data() {
    let data = test_data(4_000_000);
    let site = Site::default();
    site.add("/f.bin", "application/octet-stream", data.clone());
    let (_, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let shared =
        Arc::new(SharedSettings::new(Settings { download_limit_kib: 1500, ..Default::default() }));
    let manager =
        DownloadManager::new(folder.path().join("s.json"), shared.clone(), EventSink::null())
            .unwrap();
    let id = manager.add(new_download(format!("{address}/f.bin"), folder.path())).unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let ids = std::slice::from_ref(&id);
    manager.pause(ids);
    // Resuming immediately must not start a second worker for the same file.
    manager.resume(ids);
    shared.set(Settings::default());
    let item = wait(&manager, &id).await;
    assert_eq!(item.state, DownloadState::Completed);
    assert_eq!(std::fs::read(folder.path().join("f.bin")).unwrap(), data);

    // Removing a running download deletes its partial file.
    shared.set(Settings { download_limit_kib: 500, ..Default::default() });
    let id = manager.add(new_download(format!("{address}/f.bin"), folder.path())).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let part = folder.path().join("f (1).bin.part");
    assert!(part.exists());
    manager.remove(&[id]);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!part.exists());
}

/// Runs a mirror project until it ends and returns the final state.
async fn mirror(manager: &MirrorManager, events: &Events, id: &str) -> MirrorState {
    events.lock().unwrap().clear();
    manager.start(id).unwrap();
    for _ in 0..400 {
        let last = events.lock().unwrap().last().copied();
        if let Some(state) = last
            && !matches!(state, MirrorState::Running | MirrorState::Finishing)
        {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the copy did not finish in time");
}

type Events = Arc<Mutex<Vec<MirrorState>>>;

fn mirror_manager(folder: &Path) -> (MirrorManager, Events) {
    let events = Events::default();
    let sender = events.clone();
    let sink = EventSink::new(move |event| {
        if let CoreEvent::Mirror(progress) = event {
            sender.lock().unwrap().push(progress.state);
        }
    });
    (MirrorManager::new(folder.join("mirrors.json"), settings(), sink, None), events)
}

fn project(address: &str, folder: PathBuf) -> MirrorProject {
    MirrorProject {
        name: "Test <1>".into(),
        start_urls: vec![format!("{address}/")],
        folder,
        delay_ms: 0,
        ..Default::default()
    }
}

#[tokio::test]
async fn website_copy_update_and_filters() {
    let site = Site::default();
    site.add("/robots.txt", "text/plain", "User-agent: *\nDisallow: /private/");
    site.add(
        "/",
        "text/html; charset=utf-8",
        "<html><head><link rel=stylesheet href='/css/main.css?v=2'></head><body>\
         <a href='/about?lang=de&amp;x=1#team'>a</a><a href='/redirect/docs/'>d</a>\
         <a href='/private/x'>p</a><a href='/file.zip'>z</a><a href='/gone'>g</a>\
         <img src='img/logo'><a href='https://example.invalid/x'>e</a></body></html>",
    );
    site.add("/css/main.css?v=2", "text/css", "body{background:url(../img/bg.png)}");
    site.add("/img/logo", "image/png", "logo");
    site.add("/img/bg.png", "image/png", "bg");
    site.add("/about?lang=de&x=1", "text/html", "<a href='/'>home</a>");
    site.add("/docs/", "text/html", "<a href='deep'>deep</a>");
    site.add("/docs/deep", "text/html", "<a href='/docs/'>up</a>");
    site.add("/private/x", "text/html", "secret");
    site.add("/file.zip", "application/zip", "zip");
    let (site, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let (manager, events) = mirror_manager(folder.path());
    let target = folder.path().join("copy");
    let mut project = project(&address, target.clone());
    project.filters = vec!["-*.zip".into()];
    let project = manager.save(project).unwrap();

    assert_eq!(mirror(&manager, &events, &project.id).await, MirrorState::Completed);
    let run = manager.list()[0].last_run.clone().unwrap();
    // The link to "/gone" is the only error.
    assert_eq!((run.files, run.errors, run.complete), (7, 1, true));

    let host = target.join(address.trim_start_matches("http://").replace(':', "_"));
    let index = std::fs::read_to_string(host.join("index.html")).unwrap();
    assert!(index.contains("<meta charset=\"UTF-8\">"), "{index}");
    assert!(index.contains("src=\"img/logo.png\""), "{index}");
    assert!(index.contains("href=\"docs/index.html\""), "{index}");
    assert!(index.contains("href=\"https://example.invalid/x\""), "{index}");
    assert!(index.contains(&format!("href=\"{address}/file.zip\"")), "{index}");
    let about = index.split("href=\"").find(|part| part.starts_with("about")).unwrap();
    let (about, _) = about.split_once('"').unwrap();
    let (about, fragment) = about.split_once('#').unwrap();
    assert_eq!(fragment, "team");
    assert_eq!(
        std::fs::read_to_string(host.join(about)).unwrap(),
        "<a href=\"index.html\">home</a>"
    );
    let css = std::fs::read_dir(host.join("css")).unwrap().next().unwrap().unwrap().path();
    assert!(std::fs::read_to_string(css).unwrap().contains("url(\"../img/bg.png\")"));
    assert_eq!(std::fs::read(host.join("img/logo.png")).unwrap(), b"logo");
    assert!(!host.join("private").exists() && !host.join("file.zip").exists());
    assert_eq!(site.count("/private/x"), 0);
    // The entry page forwards to the copy and escapes the project name.
    let start_page = std::fs::read_to_string(target.join("index.html")).unwrap();
    assert!(start_page.contains("Test &lt;1&gt;") && start_page.contains("url=127.0.0.1"));

    // An update asks for changes only.
    site.requests.lock().unwrap().clear();
    site.add("/img/logo", "image/png", "new logo");
    assert_eq!(mirror(&manager, &events, &project.id).await, MirrorState::Completed);
    assert_eq!(site.count("[304]"), 6);
    assert_eq!(std::fs::read(host.join("img/logo.png")).unwrap(), b"new logo");
}

#[tokio::test]
async fn stopped_copy_is_continued() {
    let site = Site::default();
    let links: String = (0..40).map(|n| format!("<a href='/p{n}'>x</a>")).collect();
    site.add("/", "text/html", links);
    for n in 0..40 {
        site.add(&format!("/p{n}"), "text/html", "page");
    }
    let (site, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let (manager, events) = mirror_manager(folder.path());
    let mut project = project(&address, folder.path().join("copy"));
    project.delay_ms = 50;
    project.scope = Scope::Folder;
    let project = manager.save(project).unwrap();

    manager.start(&project.id).unwrap();
    // Projects cannot be changed while they are running.
    assert!(manager.save(project.clone()).is_err());
    tokio::time::sleep(Duration::from_millis(900)).await;
    manager.stop(&project.id);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let run = manager.list()[0].last_run.clone().unwrap();
    assert!(!run.complete && run.files > 1 && run.files < 41, "{run:?}");

    assert_eq!(mirror(&manager, &events, &project.id).await, MirrorState::Completed);
    assert_eq!(manager.list()[0].last_run.as_ref().unwrap().files, 41);
    // Nothing that had been fetched before the stop is requested again. A few
    // requests were cancelled half way and are therefore repeated.
    let repeated = site.requests.lock().unwrap().len() - 42;
    assert!(repeated <= project.connections + 1, "{repeated} requests were repeated");
}

#[tokio::test]
async fn depth_and_file_limits() {
    let site = Site::default();
    for n in 0..10 {
        site.add(
            &if n == 0 { "/".to_owned() } else { format!("/{n}") },
            "text/html",
            format!("<a href='/{}'>next</a>", n + 1),
        );
    }
    let (_, address) = start(site).await;
    let folder = tempfile::tempdir().unwrap();
    let (manager, events) = mirror_manager(folder.path());
    let mut by_depth = project(&address, folder.path().join("depth"));
    by_depth.max_depth = Some(3);
    let by_depth = manager.save(by_depth).unwrap();
    mirror(&manager, &events, &by_depth.id).await;
    let mut by_count = project(&address, folder.path().join("count"));
    by_count.max_files = Some(5);
    let by_count = manager.save(by_count).unwrap();
    mirror(&manager, &events, &by_count.id).await;
    let files: Vec<_> = manager.list().iter().map(|p| p.last_run.as_ref().unwrap().files).collect();
    assert_eq!(files, [4, 5]);

    // Two projects must not share a folder.
    let duplicate = project(&address, folder.path().join("count"));
    assert_eq!(manager.save(duplicate).unwrap_err().code, ErrorCode::AlreadyExists);
}

/// Stands in for a browser engine. Knows the results of the scripts in advance.
struct FakeBrowser {
    pages: Vec<(&'static str, &'static str)>,
    opened: Mutex<Vec<String>>,
}

impl PageRenderer for FakeBrowser {
    fn render<'a>(
        &'a self,
        url: &'a url::Url,
        _user_agent: &'a str,
    ) -> futures_util::future::BoxFuture<'a, bytestream_core::Result<RenderedPage>> {
        let route = url.fragment().map(|f| format!("#{f}")).unwrap_or_default();
        let address = format!("{}{route}", url.path());
        self.opened.lock().unwrap().push(address.clone());
        let page = self.pages.iter().find(|(known, _)| *known == address);
        let result = match page {
            Some((_, html)) => Ok(RenderedPage { url: url.clone(), html: (*html).to_owned() }),
            None => Err(bytestream_core::Error::new(ErrorCode::Internal, "crashed")),
        };
        Box::pin(async { result })
    }
}

#[tokio::test]
async fn pages_created_by_scripts() {
    let site = Site::default();
    site.add("/", "text/html", "<div id=app></div><script src=/app.js></script>");
    site.add("/app.js", "text/javascript", "");
    // Shows the same with and without scripts and must stay untouched.
    site.add("/classic", "text/html", "<p>Text</p><script>menu()</script>");
    site.add("/static", "text/html", "<p>No code at all</p>");
    // Cannot be opened by the browser; the original is stored.
    site.add("/broken", "text/html", "<p>Fallback</p><script>x</script>");
    let (site, address) = start(site).await;
    let browser = Arc::new(FakeBrowser {
        pages: vec![
            (
                "/",
                "<a href=/classic>c</a><a href=/static>s</a><a href='/broken'>b</a>\
                 <a href='#/shop'>shop</a><a href='#top'>top</a>",
            ),
            ("/#/shop", "<h1>All products of the shop</h1><a href='#/'>home</a>"),
            ("/#/", "<h1>Welcome</h1><a href='#/shop'>shop</a>"),
            ("/classic", "<p>Text</p>"),
        ],
        opened: Mutex::default(),
    });
    let folder = tempfile::tempdir().unwrap();
    let events = Events::default();
    let sender = events.clone();
    let sink = EventSink::new(move |event| {
        if let CoreEvent::Mirror(progress) = event {
            sender.lock().unwrap().push(progress.state);
        }
    });
    let path = folder.path().join("mirrors.json");
    let manager = MirrorManager::new(path, settings(), sink, Some(browser.clone()));
    let target = folder.path().join("copy");
    let project = manager.save(project(&address, target.clone())).unwrap();
    assert_eq!(project.render, RenderMode::Auto);
    assert_eq!(mirror(&manager, &events, &project.id).await, MirrorState::Completed);

    let host = target.join(address.trim_start_matches("http://").replace(':', "_"));
    let read = |name: &str| std::fs::read_to_string(host.join(name)).unwrap();
    let index = read("index.html");
    assert!(index.contains("href=\"classic.html\"") && index.contains("'#top'"), "{index}");
    assert!(read("classic.html").contains("menu()"));
    assert!(read("static.html").contains("No code"));
    assert!(read("broken.html").contains("Fallback"));
    // Every route has become a file of its own, and they link to each other.
    let (_, shop) = index.split_once("<a href=\"index_").unwrap();
    let shop = read(&format!("index_{}", shop.split_once('"').unwrap().0));
    assert!(shop.contains("All products"), "{shop}");
    let (_, home) = shop.split_once("<a href=\"").unwrap();
    assert!(read(home.split_once('"').unwrap().0).contains("Welcome"), "{shop}");
    let opened = browser.opened.lock().unwrap().clone();
    assert!(!opened.contains(&"/static".to_owned()), "{opened:?}");

    // Pages with scripts are opened again by an update, static ones are not
    // even transferred.
    site.requests.lock().unwrap().clear();
    assert_eq!(mirror(&manager, &events, &project.id).await, MirrorState::Completed);
    assert_eq!(browser.opened.lock().unwrap().len(), 2 * opened.len());
    assert_eq!(site.count("[304]"), 1);
}
