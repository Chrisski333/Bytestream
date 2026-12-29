//! The queue that copies files between the local computer and file servers.
//!
//! Every queued file is one [`TransferItem`]. A single scheduler task starts as
//! many items as the settings allow. Each running item uses its own connection,
//! independent of the one used for browsing, so the file lists stay responsive
//! during large transfers. Connections are kept in a small pool because logging
//! in again for each of many small files would be slow.

use std::{
    collections::{HashSet, VecDeque},
    io::SeekFrom,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use tokio::{
    fs,
    io::{AsyncSeekExt, AsyncWriteExt},
    sync::Notify,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Error, ErrorCode, Result,
    download::retry_delay,
    events::{CoreEvent, EventSink, LogLevel},
    names,
    policy::{ConflictPolicy, Decision, FileFacts, decide},
    rate::SpeedMeter,
    remote::{ConnectParams, EntryKind, RemoteClient, TransferControl},
    settings::SharedSettings,
    trust::TrustStore,
};

/// Interval of progress reports to the user interface.
const TICK: Duration = Duration::from_millis(250);
/// Idle pooled connections are closed after this time.
const POOL_IDLE: Duration = Duration::from_secs(30);
/// Pooled connections older than this are tested before they are reused.
const POOL_TEST_AFTER: Duration = Duration::from_secs(5);
/// Number of files announced at once while folders are being scanned.
const SCAN_BATCH: usize = 200;

/// Direction of a transfer as seen from the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Download,
    Upload,
}

/// Life cycle of a queued file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransferState {
    Pending,
    Running,
    Paused,
    Completed,
    /// The conflict policy decided against copying the file.
    Skipped,
    Failed,
}

/// One file in the queue, in the form shown to the user.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferItem {
    pub id: u64,
    /// Name of the connection.
    pub connection: String,
    pub direction: Direction,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub size: Option<u64>,
    pub transferred: u64,
    /// Bytes per second.
    pub speed: u64,
    pub state: TransferState,
    pub error: Option<Error>,
}

/// Identifies the server a transfer belongs to.
#[derive(Clone)]
pub struct Connection {
    /// Transfers with the same key may share pooled connections.
    pub key: String,
    /// Name shown to the user.
    pub label: String,
    pub params: Arc<ConnectParams>,
}

/// A file or folder to be transferred.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// Complete path on the source side.
    pub path: String,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

/// Internal bookkeeping for one queued file.
struct Entry {
    item: TransferItem,
    connection: Connection,
    policy: ConflictPolicy,
    source_modified: Option<i64>,
    cancel: CancellationToken,
    /// Live byte counter, copied to `item.transferred` before each report.
    progress: Arc<AtomicU64>,
    meter: SpeedMeter,
    /// A worker task is active. It may outlive the state `Running` for a moment
    /// after the user paused the item.
    busy: bool,
    /// This item has already written to the target. The partial file therefore
    /// is our own and may be continued regardless of the conflict policy.
    started: bool,
    attempts: u32,
}

#[derive(Default)]
struct Queue {
    entries: IndexMap<u64, Entry>,
    next_id: u64,
    /// Items ready to start, in order. May contain outdated identifiers.
    ready: VecDeque<u64>,
    /// Items waiting for a repeated attempt.
    delayed: Vec<(Instant, u64)>,
    /// Number of active worker tasks.
    busy: usize,
    /// Items changed since the last report.
    changed: HashSet<u64>,
}

/// An idle connection waiting for its next use.
struct Pooled {
    key: String,
    client: RemoteClient,
    since: Instant,
}

struct Inner {
    queue: Mutex<Queue>,
    pool: Mutex<Vec<Pooled>>,
    wake: Notify,
    settings: Arc<SharedSettings>,
    trust: Arc<TrustStore>,
    events: EventSink,
}

/// Handle to the transfer queue; clones refer to the same queue.
#[derive(Clone)]
pub struct TransferManager(Arc<Inner>);

/// Successful results of a worker.
enum Outcome {
    Completed,
    Skipped,
}

impl TransferManager {
    /// Creates the queue and starts its scheduler. Requires a Tokio runtime.
    pub fn new(settings: Arc<SharedSettings>, trust: Arc<TrustStore>, events: EventSink) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::default(),
            pool: Mutex::default(),
            wake: Notify::new(),
            settings,
            trust,
            events,
        });
        // The scheduler only holds a weak reference, so it ends together with
        // the last handle.
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            loop {
                let Some(inner) = weak.upgrade() else { break };
                inner.schedule();
                inner.report();
                inner.reap_idle_connections();
                // Wake up early if there is something new to do.
                let _ = tokio::time::timeout(TICK, inner.wake.notified()).await;
            }
        });
        Self(inner)
    }

    /// All items in queue order.
    pub fn list(&self) -> Vec<TransferItem> {
        self.0.lock().entries.values().map(|entry| entry.item.clone()).collect()
    }

    /// Adds files and folders to the queue.
    ///
    /// Folders are scanned in the background; their files appear in the queue
    /// while the scan is still running.
    pub fn enqueue(
        &self,
        connection: Connection,
        direction: Direction,
        sources: Vec<Source>,
        target_folder: String,
        policy: ConflictPolicy,
    ) {
        let inner = self.0.clone();
        tokio::spawn(async move {
            let label = connection.label.clone();
            let result = match direction {
                Direction::Download => {
                    inner.scan_remote(connection, sources, target_folder.into(), policy).await
                }
                Direction::Upload => {
                    inner.scan_local(connection, sources, target_folder, policy).await
                }
            };
            if let Err(error) = result {
                inner.events.log(LogLevel::Error, &label, "scanFailed", &[&error.detail]);
            }
        });
    }

    /// Stops the given items; their partial files are kept.
    pub fn pause(&self, ids: &[u64]) {
        self.0.update(ids, |entry| {
            if matches!(entry.item.state, TransferState::Pending | TransferState::Running) {
                entry.cancel.cancel();
                entry.item.state = TransferState::Paused;
                entry.item.speed = 0;
            }
            false
        });
    }

    /// Continues paused items and repeats failed ones.
    pub fn resume(&self, ids: &[u64]) {
        self.0.update(ids, |entry| {
            let stopped = matches!(entry.item.state, TransferState::Paused | TransferState::Failed);
            if stopped {
                entry.item.state = TransferState::Pending;
                entry.item.error = None;
                entry.attempts = 0;
            }
            stopped
        });
        self.0.wake.notify_one();
    }

    /// Cancels the given items and removes them from the queue.
    pub fn remove(&self, ids: &[u64]) {
        {
            let mut queue = self.0.lock();
            let ids: HashSet<_> = ids.iter().copied().collect();
            // One pass over all entries is faster than many single removals.
            queue.entries.retain(|id, entry| {
                let keep = !ids.contains(id);
                if !keep {
                    entry.cancel.cancel();
                }
                keep
            });
        }
        self.0.events.send(CoreEvent::TransfersRemoved(ids.to_vec()));
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap()
    }

    /// Applies `change` to several entries. If it returns `true` the entry is
    /// put into the start queue.
    fn update(&self, ids: &[u64], change: impl Fn(&mut Entry) -> bool) {
        let mut queue = self.lock();
        for id in ids {
            let Some(entry) = queue.entries.get_mut(id) else { continue };
            if change(entry) {
                queue.ready.push_back(*id);
            }
            queue.changed.insert(*id);
        }
    }

    /// Starts waiting items while there are free slots.
    fn schedule(self: &Arc<Self>) {
        let limit = self.settings.get().max_transfers;
        let now = Instant::now();
        let mut queue = self.lock();

        let (due, waiting): (Vec<_>, Vec<_>) =
            queue.delayed.drain(..).partition(|(time, _)| *time <= now);
        queue.delayed = waiting;
        queue.ready.extend(due.into_iter().map(|(_, id)| id));

        while queue.busy < limit {
            let Some(id) = queue.ready.pop_front() else { break };
            let Some(entry) = queue.entries.get_mut(&id) else { continue };
            if entry.item.state != TransferState::Pending {
                continue;
            }
            if entry.busy {
                // Paused and resumed so quickly that the old worker has not
                // finished yet. Two workers must never write the same file.
                queue.delayed.push((now + Duration::from_millis(100), id));
                continue;
            }
            entry.busy = true;
            entry.cancel = CancellationToken::new();
            entry.item.state = TransferState::Running;
            entry.meter.reset();
            queue.busy += 1;
            queue.changed.insert(id);
            let inner = self.clone();
            tokio::spawn(async move { inner.work(id).await });
        }
    }

    /// Sends all changed items to the user interface.
    fn report(&self) {
        let items: Vec<_> = {
            let mut queue = self.lock();
            let queue = &mut *queue;
            // Running items change constantly.
            if queue.busy > 0 {
                let running = queue.entries.values().filter(|entry| entry.busy);
                queue.changed.extend(running.map(|entry| entry.item.id));
            }
            let mut changed: Vec<_> = queue.changed.drain().collect();
            changed.sort_unstable();
            changed
                .into_iter()
                .filter_map(|id| {
                    let entry = queue.entries.get_mut(&id)?;
                    entry.item.transferred = entry.progress.load(Ordering::Relaxed);
                    entry.item.speed = match entry.item.state {
                        TransferState::Running => entry.meter.update(entry.item.transferred),
                        _ => 0,
                    };
                    Some(entry.item.clone())
                })
                .collect()
        };
        if !items.is_empty() {
            self.events.send(CoreEvent::Transfers(items));
        }
    }

    /// Runs one item and records the result.
    async fn work(self: Arc<Self>, id: u64) {
        let result = self.transfer(id).await;
        let settings = self.settings.get();
        let mut queue = self.lock();
        queue.busy -= 1;
        queue.changed.insert(id);
        if let Some(entry) = queue.entries.get_mut(&id) {
            entry.busy = false;
            let label = entry.connection.label.clone();
            let name = entry.item.remote_path.clone();
            match result {
                // The user paused the item meanwhile; keep the new state. A file
                // that was completed nevertheless is reported as such.
                Err(_) if entry.item.state != TransferState::Running => {}
                Ok(Outcome::Completed) => {
                    entry.item.state = TransferState::Completed;
                    self.events.log(LogLevel::Success, &label, "transferCompleted", &[&name]);
                }
                Ok(Outcome::Skipped) => {
                    entry.item.state = TransferState::Skipped;
                    self.events.log(LogLevel::Info, &label, "transferSkipped", &[&name]);
                }
                Err(error) if error.is_transient() && entry.attempts < settings.max_retries => {
                    entry.attempts += 1;
                    entry.item.state = TransferState::Pending;
                    let delay = retry_delay(entry.attempts);
                    self.events.log(
                        LogLevel::Error,
                        &label,
                        "transferRetry",
                        &[&name, &error.detail],
                    );
                    queue.delayed.push((Instant::now() + delay, id));
                }
                Err(error) => {
                    entry.item.state = TransferState::Failed;
                    self.events.log(
                        LogLevel::Error,
                        &label,
                        "transferFailed",
                        &[&name, &error.detail],
                    );
                    entry.item.error = Some(error);
                }
            }
        }
        drop(queue);
        self.wake.notify_one();
    }

    /// Performs the transfer of one item.
    async fn transfer(&self, id: u64) -> Result<Outcome> {
        let (item, connection, policy, modified, started, cancel, progress) = {
            let queue = self.lock();
            let entry = queue.entries.get(&id).ok_or_else(Error::cancelled)?;
            (
                entry.item.clone(),
                entry.connection.clone(),
                entry.policy,
                entry.source_modified,
                entry.started,
                entry.cancel.clone(),
                entry.progress.clone(),
            )
        };
        let mut client = tokio::select! {
            client = self.checkout(&connection) => client?,
            () = cancel.cancelled() => return Err(Error::cancelled()),
        };

        let settings = self.settings.get();
        let limiter = match item.direction {
            Direction::Download => &self.settings.download_limiter,
            Direction::Upload => &self.settings.upload_limiter,
        };
        let mut job = Job {
            inner: self,
            source: FileFacts { size: item.size, modified },
            item,
            policy,
            started,
            preserve_time: settings.preserve_timestamps,
            control: TransferControl {
                cancel: cancel.clone(),
                limiter,
                progress,
                idle_timeout: settings.timeout(),
            },
        };
        let result = match job.item.direction {
            Direction::Download => job.download(&mut client).await,
            Direction::Upload => job.upload(&mut client).await,
        };
        self.checkin(connection.key, client);
        result
    }

    /// Takes a connection from the pool or opens a new one.
    async fn checkout(&self, connection: &Connection) -> Result<RemoteClient> {
        loop {
            let pooled = {
                let mut pool = self.pool.lock().unwrap();
                let position = pool.iter().position(|pooled| pooled.key == connection.key);
                position.map(|index| pool.swap_remove(index))
            };
            let Some(mut pooled) = pooled else { break };
            if pooled.since.elapsed() < POOL_TEST_AFTER || pooled.client.keep_alive().await.is_ok()
            {
                return Ok(pooled.client);
            }
        }
        let timeout = self.settings.get().timeout();
        RemoteClient::connect(&connection.params, &self.trust, timeout).await
    }

    /// Returns a connection to the pool if it is still in a defined state.
    fn checkin(&self, key: String, client: RemoteClient) {
        if client.is_usable() {
            self.pool.lock().unwrap().push(Pooled { key, client, since: Instant::now() });
        }
    }

    /// Closes connections that have not been used for a while.
    fn reap_idle_connections(&self) {
        let expired: Vec<_> = {
            let mut pool = self.pool.lock().unwrap();
            pool.extract_if(.., |pooled| pooled.since.elapsed() > POOL_IDLE).collect()
        };
        for pooled in expired {
            tokio::spawn(pooled.client.disconnect());
        }
    }

    /// Appends scanned files to the queue.
    fn add_files(
        &self,
        connection: &Connection,
        direction: Direction,
        policy: ConflictPolicy,
        files: Vec<ScannedFile>,
    ) {
        if files.is_empty() {
            return;
        }
        let mut queue = self.lock();
        for file in files {
            queue.next_id += 1;
            let id = queue.next_id;
            let entry = Entry {
                item: TransferItem {
                    id,
                    connection: connection.label.clone(),
                    direction,
                    local_path: file.local,
                    remote_path: file.remote,
                    size: file.facts.size,
                    transferred: 0,
                    speed: 0,
                    state: TransferState::Pending,
                    error: None,
                },
                connection: connection.clone(),
                policy,
                source_modified: file.facts.modified,
                cancel: CancellationToken::new(),
                progress: Arc::default(),
                meter: SpeedMeter::default(),
                busy: false,
                started: false,
                attempts: 0,
            };
            queue.entries.insert(id, entry);
            queue.ready.push_back(id);
            queue.changed.insert(id);
        }
        drop(queue);
        self.wake.notify_one();
    }

    /// Expands remote sources into files and creates the local folders.
    async fn scan_remote(
        &self,
        connection: Connection,
        sources: Vec<Source>,
        target: PathBuf,
        policy: ConflictPolicy,
    ) -> Result<()> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        for source in sources {
            // Names come from the server, see the `names` module.
            let local = target.join(names::sanitize_component(&source.name));
            match source.kind {
                EntryKind::Directory | EntryKind::DirectoryLink => {
                    folders.push((source.path, local));
                }
                EntryKind::File | EntryKind::FileLink => files.push(ScannedFile {
                    local,
                    remote: source.path,
                    facts: FileFacts { size: source.size, modified: source.modified },
                }),
                EntryKind::Other => {}
            }
        }
        self.add_files(&connection, Direction::Download, policy, std::mem::take(&mut files));
        if folders.is_empty() {
            return Ok(());
        }

        let mut client = self.checkout(&connection).await?;
        while let Some((remote, local)) = folders.pop() {
            fs::create_dir_all(&local).await?;
            let entries = match client.list(&remote).await {
                Ok(entries) => entries,
                // One forbidden folder should not stop the whole transfer.
                Err(error) if client.is_usable() => {
                    let label = &connection.label;
                    let args = [remote.as_str(), error.detail.as_str()];
                    self.events.log(LogLevel::Error, label, "listFailed", &args);
                    continue;
                }
                Err(error) => return Err(error),
            };
            for entry in entries {
                let remote = names::remote_join(&remote, &entry.name);
                let local = local.join(names::sanitize_component(&entry.name));
                match entry.kind {
                    EntryKind::Directory => folders.push((remote, local)),
                    EntryKind::File | EntryKind::FileLink => files.push(ScannedFile {
                        local,
                        remote,
                        facts: FileFacts { size: entry.size, modified: entry.modified },
                    }),
                    // Links to folders could form endless loops.
                    EntryKind::DirectoryLink | EntryKind::Other => {}
                }
            }
            if files.len() >= SCAN_BATCH {
                let batch = std::mem::take(&mut files);
                self.add_files(&connection, Direction::Download, policy, batch);
            }
        }
        self.add_files(&connection, Direction::Download, policy, files);
        self.checkin(connection.key, client);
        Ok(())
    }

    /// Expands local sources into files and creates the remote folders.
    async fn scan_local(
        &self,
        connection: Connection,
        sources: Vec<Source>,
        target: String,
        policy: ConflictPolicy,
    ) -> Result<()> {
        let mut files = Vec::new();
        let mut folders = Vec::new();
        for source in sources {
            let local = PathBuf::from(&source.path);
            let remote = names::remote_join(&target, &source.name);
            // Drag and drop from the desktop only provides a path, so the kind
            // is always determined here.
            let metadata = fs::metadata(&local).await?;
            if metadata.is_dir() {
                folders.push((local, remote));
            } else if metadata.is_file() {
                files.push(ScannedFile { local, remote, facts: local_facts(&metadata) });
            }
        }
        self.add_files(&connection, Direction::Upload, policy, std::mem::take(&mut files));
        if folders.is_empty() {
            return Ok(());
        }

        let mut client = self.checkout(&connection).await?;
        while let Some((local, remote)) = folders.pop() {
            client.create_dir_all(&remote).await?;
            let mut entries = fs::read_dir(&local).await?;
            while let Some(entry) = entries.next_entry().await? {
                let path = entry.path();
                let Ok(name) = entry.file_name().into_string() else {
                    // Protocols transport text; such a name cannot be expressed.
                    let shown = path.to_string_lossy();
                    self.events.log(LogLevel::Error, &connection.label, "invalidName", &[&shown]);
                    continue;
                };
                let is_link = entry.file_type().await?.is_symlink();
                // Broken links have no metadata and are left out.
                let Ok(metadata) = fs::metadata(&path).await else { continue };
                let remote = names::remote_join(&remote, &name);
                if metadata.is_file() {
                    let facts = local_facts(&metadata);
                    files.push(ScannedFile { local: path, remote, facts });
                } else if metadata.is_dir() && !is_link {
                    folders.push((path, remote));
                }
            }
            if files.len() >= SCAN_BATCH {
                let batch = std::mem::take(&mut files);
                self.add_files(&connection, Direction::Upload, policy, batch);
            }
        }
        self.add_files(&connection, Direction::Upload, policy, files);
        self.checkin(connection.key, client);
        Ok(())
    }

    /// Records that the target of an item is being written from now on.
    fn mark_started(&self, item: &TransferItem) {
        let mut queue = self.lock();
        if let Some(entry) = queue.entries.get_mut(&item.id) {
            entry.started = true;
            // The name may have been changed by `ConflictPolicy::Rename`.
            entry.item.local_path.clone_from(&item.local_path);
            entry.item.remote_path.clone_from(&item.remote_path);
            entry.item.size = item.size;
        }
    }
}

/// A file found while scanning.
struct ScannedFile {
    local: PathBuf,
    remote: String,
    facts: FileFacts,
}

/// Size and modification time of a local file.
fn local_facts(metadata: &std::fs::Metadata) -> FileFacts {
    let modified = metadata.modified().ok().and_then(|time| {
        time.duration_since(UNIX_EPOCH).ok().map(|duration| duration.as_secs() as i64)
    });
    FileFacts { size: Some(metadata.len()), modified }
}

/// Like [`local_facts`], but `None` if the file does not exist.
async fn local_file(path: &Path) -> Result<Option<FileFacts>> {
    match fs::metadata(path).await {
        Ok(metadata) => Ok(Some(local_facts(&metadata))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Everything a worker needs to copy one file.
struct Job<'a> {
    inner: &'a Inner,
    item: TransferItem,
    policy: ConflictPolicy,
    started: bool,
    source: FileFacts,
    preserve_time: bool,
    control: TransferControl<'a>,
}

impl Job<'_> {
    /// Decides how to treat the target; see [`decide`].
    fn decision(&self, target: Option<FileFacts>) -> Decision {
        let Some(target) = target else { return Decision::Write };
        // Our own partial file is always continued, never asked about.
        let policy = if self.started { ConflictPolicy::Resume } else { self.policy };
        decide(policy, self.source, target)
    }

    /// The outcome when nothing needs to be copied.
    fn nothing_to_do(&self) -> Outcome {
        if let Some(size) = self.source.size {
            self.control.progress.store(size, Ordering::Relaxed);
        }
        // An own file that is already complete was finished before a pause.
        if self.started { Outcome::Completed } else { Outcome::Skipped }
    }

    async fn download(&mut self, client: &mut RemoteClient) -> Result<Outcome> {
        // The size may be unknown, e.g. for links on FTP servers.
        if self.source.size.is_none()
            && let Some(facts) = client.stat_file(&self.item.remote_path).await?
        {
            self.source.size = facts.size;
            self.source.modified = self.source.modified.or(facts.modified);
            self.item.size = facts.size;
        }

        let offset = match self.decision(local_file(&self.item.local_path).await?) {
            Decision::Skip => return Ok(self.nothing_to_do()),
            Decision::Write => 0,
            Decision::ResumeAt(offset) => offset,
            Decision::Rename => {
                self.item.local_path = names::unique_path(&self.item.local_path, |_| false);
                0
            }
        };
        self.inner.mark_started(&self.item);
        self.control.progress.store(offset, Ordering::Relaxed);

        if let Some(folder) = self.item.local_path.parent() {
            fs::create_dir_all(folder).await?;
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(offset == 0)
            .open(&self.item.local_path)
            .await?;
        file.seek(SeekFrom::Start(offset)).await?;
        let copied =
            client.download(&self.item.remote_path, offset, &mut file, &self.control).await;
        // Flush in any case: partial data is needed for resuming.
        file.flush().await?;
        let total = offset + copied?;

        if let Some(expected) = self.source.size
            && total != expected
        {
            // Treated as connection problem, so the rest is fetched by the
            // next attempt.
            return Err(Error::new(ErrorCode::Connection, format!("{total} / {expected} bytes")));
        }
        if self.preserve_time
            && let Some(seconds) = self.source.modified.and_then(|time| u64::try_from(time).ok())
        {
            let file = file.into_std().await;
            let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds));
        }
        Ok(Outcome::Completed)
    }

    async fn upload(&mut self, client: &mut RemoteClient) -> Result<Outcome> {
        // The local file may have changed since it was queued.
        let mut file = fs::File::open(&self.item.local_path).await?;
        self.source = local_facts(&file.metadata().await?);
        self.item.size = self.source.size;

        // Asking the server costs time and is pointless when overwriting.
        let target = if self.policy == ConflictPolicy::Overwrite && !self.started {
            None
        } else {
            client.stat_file(&self.item.remote_path).await?
        };
        let offset = match self.decision(target) {
            Decision::Skip => return Ok(self.nothing_to_do()),
            Decision::Write => 0,
            Decision::ResumeAt(offset) => offset,
            Decision::Rename => {
                self.item.remote_path = self.unused_remote_name(client).await?;
                0
            }
        };
        self.inner.mark_started(&self.item);
        self.control.progress.store(offset, Ordering::Relaxed);

        file.seek(SeekFrom::Start(offset)).await?;
        client.upload(&self.item.remote_path, offset, &mut file, &self.control).await?;
        if self.preserve_time
            && let Some(modified) = self.source.modified
        {
            client.set_modified(&self.item.remote_path, modified).await;
        }
        Ok(Outcome::Completed)
    }

    /// Finds a free name on the server.
    async fn unused_remote_name(&self, client: &mut RemoteClient) -> Result<String> {
        let folder = names::remote_parent(&self.item.remote_path);
        let name = self.item.remote_path.rsplit('/').next().unwrap_or_default();
        // The limit protects against servers that claim every file exists.
        for candidate in names::numbered_names(name).skip(1).take(1000) {
            let path = names::remote_join(&folder, &candidate);
            if client.stat_file(&path).await?.is_none() {
                return Ok(path);
            }
        }
        Err(Error::new(ErrorCode::AlreadyExists, name))
    }
}
