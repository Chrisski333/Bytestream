/**
 * Data types exchanged with the Rust side.
 *
 * They mirror the structures in `crates/bytestream-core` and `src-tauri`; keep
 * both sides in sync when changing something.
 */

/** Categories of errors; every one has a translation `error.<code>`. */
export type ErrorCode =
  | 'io'
  | 'connection'
  | 'timeout'
  | 'auth'
  | 'notFound'
  | 'permissionDenied'
  | 'alreadyExists'
  | 'protocol'
  | 'tls'
  | 'untrustedCertificate'
  | 'unknownHostKey'
  | 'hostKeyChanged'
  | 'invalidInput'
  | 'http'
  | 'checksumMismatch'
  | 'remoteChanged'
  | 'cancelled'
  | 'notConnected'
  | 'keyring'
  | 'internal';

/** Server identity the user has to confirm. */
export interface TrustPrompt {
  kind: 'certificate' | 'hostKey';
  endpoint: string;
  fingerprint: string;
  previous: string | null;
  subject: string;
  issuer: string;
  validFrom: number | null;
  validUntil: number | null;
  reason: string;
}

export interface CoreError {
  code: ErrorCode;
  detail: string;
  trust?: TrustPrompt;
}

export type Protocol = 'ftp' | 'ftpsExplicit' | 'ftpsImplicit' | 'sftp';

export interface ConnectParams {
  protocol: Protocol;
  host: string;
  /** 0 selects the default port of the protocol. */
  port: number;
  username: string;
  /** Only ever sent to the Rust side, never received from it. */
  password?: string;
  keyFile: string;
  activeMode: boolean;
  encoding: 'utf8' | 'windows1252';
  listHidden: boolean;
}

export interface Site {
  id: string;
  name: string;
  group: string;
  params: ConnectParams;
  savePassword: boolean;
  localFolder: string;
  remoteFolder: string;
  notes: string;
}

export interface SessionInfo {
  id: string;
  label: string;
  home: string;
}

export type EntryKind = 'file' | 'directory' | 'directoryLink' | 'fileLink' | 'other';

export interface FileEntry {
  name: string;
  kind: EntryKind;
  size: number | null;
  /** Unix time in seconds. */
  modified: number | null;
  permissions: number | null;
}

export interface LocalListing {
  path: string;
  parent: string | null;
  separator: string;
  entries: FileEntry[];
}

export type Direction = 'download' | 'upload';

export type ConflictPolicy =
  'overwrite' | 'overwriteIfNewer' | 'overwriteIfDifferent' | 'resume' | 'rename' | 'skip';

export interface TransferSource {
  path: string;
  name: string;
  kind: EntryKind;
  size: number | null;
  modified: number | null;
}

export type TransferState = 'pending' | 'running' | 'paused' | 'completed' | 'skipped' | 'failed';

export interface TransferItem {
  id: number;
  connection: string;
  direction: Direction;
  localPath: string;
  remotePath: string;
  size: number | null;
  transferred: number;
  speed: number;
  state: TransferState;
  error: CoreError | null;
}

/** Server of queued transfers whose password is unknown after a restart. */
export interface LockedConnection {
  key: string;
  label: string;
  host: string;
  username: string;
}

export type DownloadState = 'pending' | 'running' | 'paused' | 'completed' | 'failed';

export interface DownloadItem {
  id: string;
  url: string;
  fileName: string;
  folder: string;
  size: number | null;
  downloaded: number;
  speed: number;
  state: DownloadState;
  connections: number;
  resumable: boolean | null;
  checksum: string | null;
  error: CoreError | null;
}

export interface NewDownload {
  url: string;
  folder: string;
  fileName: string;
  connections: number;
  checksum: string;
}

export interface MirrorProject {
  id: string;
  name: string;
  startUrls: string[];
  folder: string;
  scope: 'folder' | 'host' | 'domain' | 'everywhere';
  maxDepth: number | null;
  externalAssets: boolean;
  filters: string[];
  maxFileMib: number | null;
  maxTotalMib: number | null;
  maxFiles: number | null;
  connections: number;
  delayMs: number;
  respectRobots: boolean;
  /** Whether scripts are executed before a page is copied. */
  render: 'off' | 'auto' | 'always';
  userAgent: string;
  lastRun: {
    finishedAt: number;
    complete: boolean;
    files: number;
    bytes: number;
    errors: number;
  } | null;
}

export interface MirrorProgress {
  id: string;
  state: 'running' | 'finishing' | 'completed' | 'stopped' | 'failed';
  files: number;
  bytes: number;
  queued: number;
  errors: number;
  speed: number;
  current: string[];
  error: CoreError | null;
}

export interface Settings {
  language: string;
  theme: 'system' | 'light' | 'dark';
  maxTransfers: number;
  maxDownloads: number;
  downloadConnections: number;
  maxRetries: number;
  timeoutSeconds: number;
  downloadLimitKib: number;
  uploadLimitKib: number;
  preserveTimestamps: boolean;
  showHiddenFiles: boolean;
  downloadFolder: string;
}

export interface LogEntry {
  level: 'info' | 'success' | 'error';
  source: string;
  key: string;
  args: string[];
}

/** Events of the engine, see `CoreEvent` in `events.rs`. */
export type CoreEvent =
  | { type: 'log'; data: LogEntry }
  | { type: 'transfers'; data: TransferItem[] }
  | { type: 'transfersRemoved'; data: number[] }
  | { type: 'downloads'; data: DownloadItem[] }
  | { type: 'mirror'; data: MirrorProgress };
