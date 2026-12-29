//! The queue that copies files between the local computer and file servers.
//!
//! Every queued file is one [`TransferItem`]. A single scheduler task starts as
//! many items as the settings allow. Each running item uses its own connection,
//! independent of the one used for browsing, so the file lists stay responsive
//! during large transfers. Connections are kept in a small pool because logging
//! in again for each of many small files would be slow.
//!
//! The queue survives a restart of the program. It is saved to a file without
//! passwords; connections that need one are "locked" after a restart until the
//! password is supplied again, see [`TransferManager::unlock`].

use std::{
    collections::{HashMap, HashSet, VecDeque},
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
    store,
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
/// Shortest interval between two saves of a changed queue.
const SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// Password sent by [`ConnectParams::normalized`] for anonymous logins. It is no
/// secret, therefore such connections are never locked.
const ANONYMOUS_PASSWORD: &str = "anonymous@";

/// Direction of a transfer as seen from the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Download,
    Upload,
}

/// Life cycle of a queued file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
///
/// A folder that has not been read completely is represented by an item, too.
/// Resuming it reads the folder and adds the missing files.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Saved site whose password is in the credential store, if any.
    pub site_id: Option<String>,
}

/// A connection whose password is unknown since the program was restarted.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockedConnection {
    pub key: String,
    pub label: String,
    pub host: String,
    pub username: String,
}

/// A file or folder to be transferred.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// Complete path on the source side.
    pub path: String,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified: Option<i64>,
}

/// The task of turning files and folders into queue items.
#[derive(Clone)]
struct Scan {
    /// Items remember which scan has created them. A repeated scan can thereby
    /// tell which files are in the queue already.
    id: u64,
    connection: Connection,
    direction: Direction,
    sources: Vec<Source>,
    target: String,
    policy: ConflictPolicy,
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
    /// The scan that has created the item.
    scan_id: u64,
    /// The path on the source side, which never changes.
    source_path: String,
    /// Only for items that represent an unfinished scan.
    scan: Option<Scan>,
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
    /// Scans in progress. They are saved, so that folders are read completely
    /// even if the program ends in the meantime.
    scans: HashMap<u64, Scan>,
    next_scan: u64,
    /// Keys of connections without their password.
    locked: HashSet<String>,
    /// Something worth saving has changed.
    dirty: bool,
}

/// A connection as written to the disk. [`ConnectParams`] never serialises the
/// password; only the fact that there is one is recorded.
#[derive(Serialize, Deserialize)]
struct SavedConnection {
    key: String,
    label: String,
    params: ConnectParams,
    site_id: Option<String>,
    needs_password: bool,
}

/// An [`Entry`] as written to the disk. Connections are stored separately,
/// because thousands of items commonly share the same one.
#[derive(Serialize, Deserialize)]
struct SavedEntry {
    item: TransferItem,
    /// Index in [`SavedQueue::connections`].
    connection: usize,
    policy: ConflictPolicy,
    source_modified: Option<i64>,
    started: bool,
    scan_id: u64,
    source_path: String,
    /// Sources and target folder of an unfinished scan.
    scan: Option<(Vec<Source>, String)>,
}

/// Content of the queue file.
#[derive(Default, Serialize, Deserialize)]
struct SavedQueue {
    next_id: u64,
    next_scan: u64,
    connections: Vec<SavedConnection>,
    entries: Vec<SavedEntry>,
}

/// An idle connection waiting for its next use.
struct Pooled {
    key: String,
    client: RemoteClient,
    since: Instant,
}

struct Inner {
    path: PathBuf,
    /// Held while saving, so that an older state never replaces a newer one.
    saving: Mutex<()>,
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
    /// Loads the queue from `path` and starts its scheduler. Requires a Tokio
    /// runtime.
    pub fn new(
        path: PathBuf,
        settings: Arc<SharedSettings>,
        trust: Arc<TrustStore>,
        events: EventSink,
    ) -> Self {
        let queue = Queue::restore(store::load_json(&path));
        let inner = Arc::new(Inner {
            path,
            saving: Mutex::default(),
            queue: Mutex::new(queue),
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
            let mut next_save = Instant::now() + SAVE_INTERVAL;
            loop {
                let Some(inner) = weak.upgrade() else { break };
                inner.schedule();
                inner.report();
                inner.reap_idle_connections();
                if Instant::now() >= next_save && inner.lock().dirty {
                    let begin = Instant::now();
                    let saver = inner.clone();
                    // Writing to the disk would block other tasks.
                    let _ = tokio::task::spawn_blocking(move || saver.save()).await;
                    // Huge queues are saved less often, so that saving never
                    // takes more than a twentieth of the time.
                    next_save = Instant::now() + SAVE_INTERVAL.max(begin.elapsed() * 20);
                }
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
        let scan = {
            let mut queue = self.0.lock();
            queue.next_scan += 1;
            Scan {
                id: queue.next_scan,
                connection,
                direction,
                sources,
                target: target_folder,
                policy,
            }
        };
        self.0.start_scan(scan);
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

    /// Continues paused items and repeats failed ones. Items of locked
    /// connections stay as they are, see [`Self::locked`].
    pub fn resume(&self, ids: &[u64]) {
        let mut open = Vec::new();
        let mut scans = Vec::new();
        {
            let mut queue = self.0.lock();
            for id in ids {
                let Some(entry) = queue.entries.get(id) else { continue };
                if queue.locked.contains(&entry.connection.key) {
                    continue;
                }
                if let Some(scan) = &entry.scan {
                    scans.push((*id, scan.clone()));
                } else {
                    open.push(*id);
                }
            }
            // The items for the files take the place of the folder.
            let started: HashSet<_> = scans.iter().map(|(id, _)| *id).collect();
            if !started.is_empty() {
                queue.entries.retain(|id, _| !started.contains(id));
            }
        }
        if !scans.is_empty() {
            let ids = scans.iter().map(|(id, _)| *id).collect();
            self.0.events.send(CoreEvent::TransfersRemoved(ids));
            for (_, scan) in scans {
                self.0.start_scan(scan);
            }
        }
        self.0.update(&open, |entry| {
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
            queue.dirty = true;
        }
        self.0.events.send(CoreEvent::TransfersRemoved(ids.to_vec()));
    }

    /// Locked connections needed by the given items.
    pub fn locked(&self, ids: &[u64]) -> Vec<LockedConnection> {
        let queue = self.0.lock();
        let mut found = IndexMap::new();
        for id in ids {
            let Some(Entry { connection, .. }) = queue.entries.get(id) else { continue };
            if queue.locked.contains(&connection.key) && !found.contains_key(&connection.key) {
                let locked = LockedConnection {
                    key: connection.key.clone(),
                    label: connection.label.clone(),
                    host: connection.params.host.clone(),
                    username: connection.params.username.clone(),
                };
                found.insert(connection.key.clone(), locked);
            }
        }
        found.into_values().collect()
    }

    /// A locked connection by its key.
    pub fn locked_connection(&self, key: &str) -> Option<Connection> {
        let queue = self.0.lock();
        let entry = queue.entries.values().find(|entry| entry.connection.key == key);
        entry.filter(|_| queue.locked.contains(key)).map(|entry| entry.connection.clone())
    }

    /// Supplies the password for all locked connections to the same account.
    ///
    /// `params` must have been used for a successful connection. Otherwise a
    /// wrong password would let every single item fail and could even lock the
    /// account on the server.
    pub fn unlock(&self, params: &ConnectParams) {
        let mut queue = self.0.lock();
        let queue = &mut *queue;
        for entry in queue.entries.values_mut() {
            let known = &entry.connection.params;
            let same_account = known.protocol == params.protocol
                && known.host.eq_ignore_ascii_case(&params.host)
                && known.port == params.port
                && known.username == params.username
                && known.key_file == params.key_file;
            if !same_account || !queue.locked.contains(&entry.connection.key) {
                continue;
            }
            let mut unlocked = ConnectParams::clone(known);
            unlocked.password.clone_from(&params.password);
            entry.connection.params = Arc::new(unlocked);
            if let Some(scan) = &mut entry.scan {
                scan.connection = entry.connection.clone();
            }
        }
        // Done afterwards, because many entries share a key.
        let entries = &queue.entries;
        queue.locked.retain(|key| {
            let mut entries = entries.values().filter(|entry| entry.connection.key == *key);
            entries.any(|entry| entry.connection.params.password.is_empty())
        });
    }

    /// Saves the queue immediately. Called when the program ends.
    pub fn save(&self) {
        self.0.save();
    }
}

impl Queue {
    /// Converts the content of the queue file.
    fn restore(saved: SavedQueue) -> Self {
        let mut queue =
            Self { next_id: saved.next_id, next_scan: saved.next_scan, ..Self::default() };
        let connections: Vec<_> = saved
            .connections
            .into_iter()
            .map(|SavedConnection { key, label, mut params, site_id, needs_password }| {
                if needs_password {
                    queue.locked.insert(key.clone());
                } else if params.username == "anonymous" {
                    params.password = ANONYMOUS_PASSWORD.to_owned();
                }
                Connection { key, label, params: Arc::new(params), site_id }
            })
            .collect();
        for saved in saved.entries {
            // Only wrong if somebody has edited the file.
            let Some(connection) = connections.get(saved.connection) else { continue };
            let mut item = saved.item;
            // Like downloads, transfers do not start by themselves.
            if matches!(item.state, TransferState::Pending | TransferState::Running) {
                item.state = TransferState::Paused;
            }
            item.speed = 0;
            let scan = saved.scan.map(|(sources, target)| Scan {
                id: saved.scan_id,
                connection: connection.clone(),
                direction: item.direction,
                sources,
                target,
                policy: saved.policy,
            });
            let progress = Arc::new(AtomicU64::new(item.transferred));
            let entry = Entry {
                connection: connection.clone(),
                policy: saved.policy,
                source_modified: saved.source_modified,
                cancel: CancellationToken::new(),
                progress,
                meter: SpeedMeter::default(),
                busy: false,
                started: saved.started,
                attempts: 0,
                scan_id: saved.scan_id,
                source_path: saved.source_path,
                scan,
                item,
            };
            queue.next_id = queue.next_id.max(entry.item.id);
            queue.entries.insert(entry.item.id, entry);
        }
        queue
    }

    /// Creates the content of the queue file.
    fn snapshot(&self) -> SavedQueue {
        let mut saved = SavedQueue {
            next_id: self.next_id,
            next_scan: self.next_scan,
            ..SavedQueue::default()
        };
        let mut indices = HashMap::new();
        let mut connection_index = |connection: &Connection, saved: &mut SavedQueue| {
            *indices.entry(connection.key.clone()).or_insert_with(|| {
                let params = &connection.params;
                saved.connections.push(SavedConnection {
                    key: connection.key.clone(),
                    label: connection.label.clone(),
                    params: ConnectParams::clone(params),
                    site_id: connection.site_id.clone(),
                    needs_password: self.locked.contains(&connection.key)
                        || !matches!(params.password.as_str(), "" | ANONYMOUS_PASSWORD),
                });
                saved.connections.len() - 1
            })
        };
        // Completed items are only kept as long as their folder is not read
        // completely, because a repeated scan has to skip them.
        let waiting = self.entries.values().filter_map(|entry| entry.scan.as_ref());
        let open_scans: HashSet<_> =
            waiting.map(|scan| scan.id).chain(self.scans.keys().copied()).collect();
        for entry in self.entries.values() {
            let finished =
                matches!(entry.item.state, TransferState::Completed | TransferState::Skipped);
            if finished && !open_scans.contains(&entry.scan_id) {
                continue;
            }
            let mut item = entry.item.clone();
            item.transferred = entry.progress.load(Ordering::Relaxed);
            let connection = connection_index(&entry.connection, &mut saved);
            saved.entries.push(SavedEntry {
                item,
                connection,
                policy: entry.policy,
                source_modified: entry.source_modified,
                started: entry.started,
                scan_id: entry.scan_id,
                source_path: entry.source_path.clone(),
                scan: entry.scan.as_ref().map(|scan| (scan.sources.clone(), scan.target.clone())),
            });
        }
        // Folders being read right now have no item yet.
        for scan in self.scans.values() {
            saved.next_id += 1;
            let entry = scan.placeholder(saved.next_id, TransferState::Paused, None);
            let connection = connection_index(&scan.connection, &mut saved);
            saved.entries.push(SavedEntry {
                item: entry.item,
                connection,
                policy: scan.policy,
                source_modified: None,
                started: false,
                scan_id: scan.id,
                source_path: entry.source_path,
                scan: Some((scan.sources.clone(), scan.target.clone())),
            });
        }
        saved
    }
}

impl Scan {
    /// Creates the item that represents this scan until it can be repeated.
    fn placeholder(&self, id: u64, state: TransferState, error: Option<Error>) -> Entry {
        let is_folder = |source: &&Source| source.kind != EntryKind::File;
        let source = self.sources.iter().find(is_folder).or(self.sources.first());
        let (path, name) =
            source.map(|source| (source.path.clone(), source.name.as_str())).unwrap_or_default();
        let (local_path, remote_path) = match self.direction {
            Direction::Download => {
                let local = Path::new(&self.target).join(names::sanitize_component(name));
                (local, path.clone())
            }
            Direction::Upload => (PathBuf::from(&path), names::remote_join(&self.target, name)),
        };
        Entry {
            item: TransferItem {
                id,
                connection: self.connection.label.clone(),
                direction: self.direction,
                local_path,
                remote_path,
                size: None,
                transferred: 0,
                speed: 0,
                state,
                error,
            },
            connection: self.connection.clone(),
            policy: self.policy,
            source_modified: None,
            cancel: CancellationToken::new(),
            progress: Arc::default(),
            meter: SpeedMeter::default(),
            busy: false,
            started: false,
            attempts: 0,
            scan_id: self.id,
            source_path: path,
            scan: Some(self.clone()),
        }
    }
}

impl Inner {
    /// Writes the queue to the disk.
    fn save(&self) {
        let _guard = self.saving.lock().unwrap();
        let saved = {
            let mut queue = self.lock();
            queue.dirty = false;
            queue.snapshot()
        };
        if let Err(error) = store::save_json(&self.path, &saved) {
            log::error!("cannot save the transfer queue: {error}");
        }
    }

    /// Reads folders in the background.
    fn start_scan(self: &Arc<Self>, scan: Scan) {
        // Files that an earlier, interrupted attempt has added already.
        let known: HashSet<String> = {
            let mut queue = self.lock();
            queue.scans.insert(scan.id, scan.clone());
            queue.dirty = true;
            let entries = queue.entries.values().filter(|entry| entry.scan_id == scan.id);
            entries.map(|entry| entry.source_path.clone()).collect()
        };
        let inner = self.clone();
        tokio::spawn(async move {
            let result = match scan.direction {
                Direction::Download => inner.scan_remote(&scan, &known).await,
                Direction::Upload => inner.scan_local(&scan, &known).await,
            };
            let mut queue = inner.lock();
            queue.scans.remove(&scan.id);
            queue.dirty = true;
            if let Err(error) = result {
                let label = &scan.connection.label;
                inner.events.log(LogLevel::Error, label, "scanFailed", &[&error.detail]);
                // Keep an item, so that the user can repeat the attempt.
                queue.next_id += 1;
                let id = queue.next_id;
                let entry = scan.placeholder(id, TransferState::Failed, Some(error));
                queue.entries.insert(id, entry);
                queue.changed.insert(id);
            }
        });
    }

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
            queue.dirty = true;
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
        queue.dirty = true;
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
    ///
    /// `known` contains the source paths that are in the queue already.
    fn add_files(&self, scan: &Scan, known: &HashSet<String>, files: Vec<ScannedFile>) {
        let Scan { connection, direction, policy, .. } = scan;
        if files.is_empty() {
            return;
        }
        let mut queue = self.lock();
        for file in files {
            let source_path = match direction {
                Direction::Download => file.remote.clone(),
                Direction::Upload => file.local.to_string_lossy().into_owned(),
            };
            if known.contains(&source_path) {
                continue;
            }
            queue.next_id += 1;
            let id = queue.next_id;
            let entry = Entry {
                item: TransferItem {
                    id,
                    connection: connection.label.clone(),
                    direction: *direction,
                    local_path: file.local,
                    remote_path: file.remote,
                    size: file.facts.size,
                    transferred: 0,
                    speed: 0,
                    state: TransferState::Pending,
                    error: None,
                },
                connection: connection.clone(),
                policy: *policy,
                source_modified: file.facts.modified,
                cancel: CancellationToken::new(),
                progress: Arc::default(),
                meter: SpeedMeter::default(),
                busy: false,
                started: false,
                attempts: 0,
                scan_id: scan.id,
                source_path,
                scan: None,
            };
            queue.entries.insert(id, entry);
            queue.ready.push_back(id);
            queue.changed.insert(id);
        }
        queue.dirty = true;
        drop(queue);
        self.wake.notify_one();
    }

    /// Expands remote sources into files and creates the local folders.
    async fn scan_remote(&self, scan: &Scan, known: &HashSet<String>) -> Result<()> {
        let connection = &scan.connection;
        let mut files = Vec::new();
        let mut folders = Vec::new();
        for source in scan.sources.iter().cloned() {
            // Names come from the server, see the `names` module.
            let local = Path::new(&scan.target).join(names::sanitize_component(&source.name));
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
        self.add_files(scan, known, std::mem::take(&mut files));
        if folders.is_empty() {
            return Ok(());
        }

        let mut client = self.checkout(connection).await?;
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
                self.add_files(scan, known, batch);
            }
        }
        self.add_files(scan, known, files);
        self.checkin(connection.key.clone(), client);
        Ok(())
    }

    /// Expands local sources into files and creates the remote folders.
    async fn scan_local(&self, scan: &Scan, known: &HashSet<String>) -> Result<()> {
        let connection = &scan.connection;
        let mut files = Vec::new();
        let mut folders = Vec::new();
        for source in &scan.sources {
            let local = PathBuf::from(&source.path);
            let remote = names::remote_join(&scan.target, &source.name);
            // Drag and drop from the desktop only provides a path, so the kind
            // is always determined here.
            let metadata = fs::metadata(&local).await?;
            if metadata.is_dir() {
                folders.push((local, remote));
            } else if metadata.is_file() {
                files.push(ScannedFile { local, remote, facts: local_facts(&metadata) });
            }
        }
        self.add_files(scan, known, std::mem::take(&mut files));
        if folders.is_empty() {
            return Ok(());
        }

        let mut client = self.checkout(connection).await?;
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
                self.add_files(scan, known, batch);
            }
        }
        self.add_files(scan, known, files);
        self.checkin(connection.key.clone(), client);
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
            queue.dirty = true;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(username: &str, password: &str) -> Connection {
        let params = ConnectParams {
            host: "example.org".into(),
            username: username.into(),
            password: password.into(),
            ..Default::default()
        };
        let key = username.to_owned();
        Connection { key, label: "Test".into(), params: Arc::new(params), site_id: None }
    }

    fn scan(id: u64, connection: Connection) -> Scan {
        let source = Source {
            path: "/remote/folder".into(),
            name: "folder".into(),
            kind: EntryKind::Directory,
            size: None,
            modified: None,
        };
        Scan {
            id,
            connection,
            direction: Direction::Download,
            sources: vec![source],
            target: "/local".into(),
            policy: ConflictPolicy::Rename,
        }
    }

    /// Writes the queue as JSON and reads it again, like a restart does.
    fn restart(queue: &Queue) -> (String, Queue) {
        let json = serde_json::to_string(&queue.snapshot()).unwrap();
        let queue = Queue::restore(serde_json::from_str(&json).unwrap());
        (json, queue)
    }

    #[test]
    fn unfinished_scans_survive_a_restart() {
        let mut queue = Queue::default();
        queue.scans.insert(7, scan(7, connection("user", "top-secret")));
        // Finished items stay while their folder is being read, others do not.
        for (id, scan_id) in [(1, 7), (2, 8)] {
            let mut entry = scan(scan_id, connection("user", "top-secret")).placeholder(
                id,
                TransferState::Completed,
                None,
            );
            entry.scan = None;
            queue.entries.insert(id, entry);
        }
        queue.next_id = 2;

        let (json, queue) = restart(&queue);
        assert!(!json.contains("top-secret"));
        let items: Vec<_> = queue.entries.values().map(|e| (e.item.id, e.item.state)).collect();
        assert_eq!(items, [(1, TransferState::Completed), (3, TransferState::Paused)]);
        assert!(queue.locked.contains("user"));
        let restored = queue.entries[&3].scan.as_ref().unwrap();
        assert_eq!((restored.id, restored.sources.len()), (7, 1));
        // Another restart without unlocking must not forget the lock.
        assert!(restart(&queue).1.locked.contains("user"));
    }

    #[test]
    fn anonymous_connections_need_no_password() {
        let mut queue = Queue::default();
        queue.scans.insert(1, scan(1, connection("anonymous", ANONYMOUS_PASSWORD)));
        let (_, queue) = restart(&queue);
        assert!(queue.locked.is_empty());
        assert_eq!(queue.entries[0].connection.params.password, ANONYMOUS_PASSWORD);
    }
}
