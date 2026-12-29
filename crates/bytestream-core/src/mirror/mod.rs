//! The website copier ("offline browser").
//!
//! A copy is made in two steps:
//!
//! 1. The [`crawler`] follows links starting at the start addresses and stores
//!    everything it is allowed to fetch. Pages and style sheets are kept
//!    unmodified in a cache folder.
//! 2. Once it is known which files exist, the links in all pages and style
//!    sheets are rewritten: links to copied files become relative, all others
//!    absolute.
//!
//! The cache makes updates cheap: servers are only asked whether something has
//! changed, and an interrupted copy continues where it stopped.

mod content;
mod crawler;
mod paths;
mod render;
mod scope;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use url::Url;

pub use render::{PageRenderer, RenderMode, RenderedPage};
pub use scope::Scope;

use crate::{
    Error, Result,
    events::{CoreEvent, EventSink, LogLevel},
    settings::SharedSettings,
    store,
};

/// A website copy as configured by the user.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MirrorProject {
    /// Empty for projects that have not been saved yet.
    pub id: String,
    pub name: String,
    pub start_urls: Vec<String>,
    /// Folder receiving the copy.
    pub folder: PathBuf,
    pub scope: Scope,
    /// Maximum number of links between a start page and a copied page.
    pub max_depth: Option<u32>,
    /// Also fetch images, styles and scripts from other servers.
    pub external_assets: bool,
    /// Filter lines like `+*.pdf` or `-*/forum/*`; the last match wins.
    pub filters: Vec<String>,
    /// Limits; `None` = unlimited.
    pub max_file_mib: Option<u64>,
    pub max_total_mib: Option<u64>,
    pub max_files: Option<u64>,
    /// Simultaneous requests.
    pub connections: usize,
    /// Pause between the start of two requests in milliseconds.
    pub delay_ms: u64,
    /// Follow the rules in `robots.txt`.
    pub respect_robots: bool,
    /// Whether the scripts of pages are executed before copying them.
    pub render: RenderMode,
    /// Empty = [`crate::USER_AGENT`].
    pub user_agent: String,
    /// Result of the last run.
    pub last_run: Option<LastRun>,
}

impl Default for MirrorProject {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            start_urls: Vec::new(),
            folder: PathBuf::new(),
            scope: Scope::default(),
            max_depth: None,
            external_assets: true,
            filters: Vec::new(),
            max_file_mib: None,
            max_total_mib: None,
            max_files: None,
            connections: 4,
            delay_ms: 100,
            respect_robots: true,
            render: RenderMode::default(),
            user_agent: String::new(),
            last_run: None,
        }
    }
}

/// Summary of a finished run.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    /// Unix time.
    pub finished_at: i64,
    /// `false` if the run was stopped and can be continued.
    pub complete: bool,
    pub files: u64,
    pub bytes: u64,
    pub errors: u64,
}

/// Phase of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MirrorState {
    Running,
    /// All files are fetched, links are being rewritten.
    Finishing,
    Completed,
    Stopped,
    Failed,
}

/// Progress report of a run.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorProgress {
    /// Identifier of the project.
    pub id: String,
    pub state: MirrorState,
    /// Files that are up to date, whether fetched or unchanged.
    pub files: u64,
    /// Bytes received in this run.
    pub bytes: u64,
    pub queued: usize,
    pub errors: u64,
    pub speed: u64,
    /// Addresses being fetched right now.
    pub current: Vec<String>,
    pub error: Option<Error>,
}

impl MirrorProgress {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            state: MirrorState::Running,
            files: 0,
            bytes: 0,
            queued: 0,
            errors: 0,
            speed: 0,
            current: Vec::new(),
            error: None,
        }
    }
}

struct Inner {
    path: PathBuf,
    projects: Mutex<Vec<MirrorProject>>,
    /// Projects being copied right now.
    running: Mutex<HashMap<String, CancellationToken>>,
    settings: Arc<SharedSettings>,
    events: EventSink,
    renderer: Option<Arc<dyn PageRenderer>>,
}

/// Manages all website copies; clones refer to the same instance.
#[derive(Clone)]
pub struct MirrorManager(Arc<Inner>);

impl MirrorManager {
    /// Loads the projects from `path`. Without a `renderer` scripts are never
    /// executed, whatever the projects say.
    pub fn new(
        path: PathBuf,
        settings: Arc<SharedSettings>,
        events: EventSink,
        renderer: Option<Arc<dyn PageRenderer>>,
    ) -> Self {
        Self(Arc::new(Inner {
            projects: Mutex::new(store::load_json(&path)),
            running: Mutex::default(),
            path,
            settings,
            events,
            renderer,
        }))
    }

    /// All projects.
    pub fn list(&self) -> Vec<MirrorProject> {
        self.0.projects.lock().unwrap().clone()
    }

    /// Validates and stores a project. Returns it with its identifier.
    pub fn save(&self, mut project: MirrorProject) -> Result<MirrorProject> {
        self.check_not_running(&project.id)?;
        parse_start_urls(&project.start_urls)?;
        if project.folder.as_os_str().is_empty() || !project.folder.is_absolute() {
            return Err(Error::invalid("folder"));
        }
        project.name = project.name.trim().to_owned();
        if project.name.is_empty() {
            return Err(Error::invalid("name"));
        }
        project.connections = project.connections.clamp(1, 16);
        project.delay_ms = project.delay_ms.min(60_000);

        let mut projects = self.0.projects.lock().unwrap();
        // Two projects in one folder would overwrite each other's files.
        if projects.iter().any(|p| p.id != project.id && p.folder == project.folder) {
            return Err(Error::new(crate::ErrorCode::AlreadyExists, project.folder.display()));
        }
        match projects.iter_mut().find(|p| !project.id.is_empty() && p.id == project.id) {
            Some(existing) => {
                // Not editable, so the stored value is authoritative.
                project.last_run = existing.last_run.take();
                *existing = project.clone();
            }
            None => {
                project.id = uuid::Uuid::new_v4().to_string();
                project.last_run = None;
                projects.push(project.clone());
            }
        }
        store::save_json(&self.0.path, &*projects)?;
        Ok(project)
    }

    /// Removes a project. The copied files stay on the disk.
    pub fn delete(&self, id: &str) -> Result<()> {
        self.check_not_running(id)?;
        let mut projects = self.0.projects.lock().unwrap();
        projects.retain(|project| project.id != id);
        store::save_json(&self.0.path, &*projects)
    }

    /// Starts, continues or updates a copy in the background.
    pub fn start(&self, id: &str) -> Result<()> {
        let project = self.0.projects.lock().unwrap().iter().find(|p| p.id == id).cloned();
        let project = project.ok_or_else(|| Error::new(crate::ErrorCode::NotFound, id))?;
        let cancel = CancellationToken::new();
        {
            let mut running = self.0.running.lock().unwrap();
            if running.contains_key(id) {
                return Ok(());
            }
            running.insert(id.to_owned(), cancel.clone());
        }
        let inner = self.0.clone();
        tokio::spawn(async move { inner.run(project, cancel).await });
        Ok(())
    }

    /// Stops a copy. It can be continued later.
    pub fn stop(&self, id: &str) {
        if let Some(cancel) = self.0.running.lock().unwrap().get(id) {
            cancel.cancel();
        }
    }

    fn check_not_running(&self, id: &str) -> Result<()> {
        if self.0.running.lock().unwrap().contains_key(id) {
            return Err(Error::invalid("running"));
        }
        Ok(())
    }
}

impl Inner {
    async fn run(&self, project: MirrorProject, cancel: CancellationToken) {
        let (id, name) = (project.id.clone(), project.name.clone());
        self.events.log(LogLevel::Info, &name, "mirrorStarted", &[]);
        let result =
            crawler::run(&project, &self.settings, &self.events, self.renderer.clone(), cancel)
                .await;
        let progress = result.unwrap_or_else(|error| {
            let mut progress = MirrorProgress::new(&id);
            progress.state = MirrorState::Failed;
            progress.error = Some(error);
            progress
        });

        let (level, key) = match progress.state {
            MirrorState::Failed => (LogLevel::Error, "mirrorFailed"),
            MirrorState::Stopped => (LogLevel::Info, "mirrorStopped"),
            _ => (LogLevel::Success, "mirrorCompleted"),
        };
        let detail = progress.error.as_ref().map(|error| error.detail.clone());
        let detail = detail.unwrap_or_else(|| progress.files.to_string());
        self.events.log(level, &name, key, &[&detail]);

        if progress.state != MirrorState::Failed {
            let mut projects = self.projects.lock().unwrap();
            if let Some(project) = projects.iter_mut().find(|project| project.id == id) {
                project.last_run = Some(LastRun {
                    finished_at: jiff::Timestamp::now().as_second(),
                    complete: progress.state == MirrorState::Completed,
                    files: progress.files,
                    bytes: progress.bytes,
                    errors: progress.errors,
                });
            }
            if let Err(error) = store::save_json(&self.path, &*projects) {
                log::error!("cannot save the mirror projects: {error}");
            }
        }
        // The project must be free before the user interface learns that the
        // run has ended, otherwise an immediate restart would be ignored.
        self.running.lock().unwrap().remove(&id);
        self.events.send(CoreEvent::Mirror(progress));
    }
}

/// Parses the start addresses. A missing scheme is completed with `https://`.
fn parse_start_urls(lines: &[String]) -> Result<Vec<Url>> {
    let mut urls = Vec::new();
    for line in lines.iter().map(|line| line.trim()).filter(|line| !line.is_empty()) {
        let url = if line.contains("://") {
            Url::parse(line)?
        } else {
            Url::parse(&format!("https://{line}"))?
        };
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::invalid(format!("{}://", url.scheme())));
        }
        // Projects are saved in plain text, which is no place for passwords.
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::invalid("user:password@"));
        }
        urls.push(url);
    }
    if urls.is_empty() { Err(Error::invalid("url")) } else { Ok(urls) }
}
