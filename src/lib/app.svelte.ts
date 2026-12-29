/** Central state of the user interface and its synchronisation with the engine. */
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { SvelteMap } from 'svelte/reactivity';

import { api } from './api';
import { setLanguage } from './i18n/index.svelte';
import { folderOf, joinPath, remoteParent } from './paths';
import type {
  ConnectParams,
  CoreEvent,
  DownloadItem,
  FileEntry,
  LocalListing,
  LockedConnection,
  LogEntry,
  MirrorProgress,
  MirrorProject,
  SessionInfo,
  Settings,
  Site,
  TransferItem,
  TransferSource,
} from './types';
import { toCoreError, ui } from './ui.svelte';

export type View = 'files' | 'downloads' | 'websites' | 'settings';

/** Older log lines are dropped to limit the memory consumption. */
const MAX_LOG_LINES = 2000;

/** One open connection, shown as a tab. */
export class Session {
  readonly id: string;
  readonly label: string;
  path = $state('/');
  entries = $state.raw<FileEntry[]>([]);
  loading = $state(false);
  /** Counts requests, so that a late answer cannot replace a newer one. */
  private request = 0;

  constructor(info: SessionInfo) {
    this.id = info.id;
    this.label = info.label;
    this.path = info.home;
  }

  /** Lists a folder and makes it the current one if this succeeds. */
  async open(path: string): Promise<void> {
    const request = ++this.request;
    this.loading = true;
    try {
      const entries = await api.remoteList(this.id, path);
      if (request === this.request) {
        this.entries = entries;
        this.path = path;
      }
    } finally {
      if (request === this.request) this.loading = false;
    }
  }
}

class AppState {
  view = $state<View>('files');
  version = $state('');
  settings = $state<Settings | null>(null);
  sites = $state.raw<Site[]>([]);
  sessions = $state<Session[]>([]);
  activeSession = $state<Session | null>(null);
  connecting = $state(false);

  local = $state.raw<LocalListing | null>(null);
  localLoading = $state(false);
  places = $state.raw<string[]>([]);

  transfers = new SvelteMap<number, TransferItem>();
  downloads = new SvelteMap<string, DownloadItem>();
  mirrors = $state.raw<MirrorProject[]>([]);
  mirrorProgress = new SvelteMap<string, MirrorProgress>();
  log = $state.raw<(LogEntry & { id: number; time: Date })[]>([]);

  private nextLogId = 0;
  private refreshTimer: ReturnType<typeof setTimeout> | undefined;

  /** Loads everything and subscribes to events. Called once at start. */
  async start(): Promise<void> {
    const settings = await api.settingsGet();
    this.applySettings(settings);
    // Subscribe first, so that no change is lost while loading the lists.
    await listen<CoreEvent>('core-event', ({ payload }) => this.handle(payload));
    const [version, sites, transfers, downloads, mirrors, places] = await Promise.all([
      api.appVersion(),
      api.sitesList(),
      api.transferList(),
      api.downloadList(),
      api.mirrorList(),
      api.localPlaces(),
    ]);
    this.version = version;
    this.sites = sites;
    this.places = places;
    this.mirrors = mirrors;
    for (const item of transfers) this.transfers.set(item.id, item);
    for (const item of downloads) this.downloads.set(item.id, item);
    await ui.attempt(() => this.openLocal(null));
  }

  private handle(event: CoreEvent): void {
    switch (event.type) {
      case 'log':
        this.log = [
          ...this.log.slice(-MAX_LOG_LINES + 1),
          { ...event.data, id: this.nextLogId++, time: new Date() },
        ];
        break;
      case 'transfers':
        for (const item of event.data) {
          const finished =
            item.state === 'completed' && this.transfers.get(item.id)?.state !== 'completed';
          this.transfers.set(item.id, item);
          if (finished) this.refreshAfter(item);
        }
        break;
      case 'transfersRemoved':
        for (const id of event.data) this.transfers.delete(id);
        break;
      case 'downloads':
        for (const item of event.data) this.downloads.set(item.id, item);
        break;
      case 'mirror':
        this.mirrorProgress.set(event.data.id, event.data);
        if (['completed', 'stopped', 'failed'].includes(event.data.state)) {
          // The project now contains the summary of the run.
          void ui.attempt(async () => (this.mirrors = await api.mirrorList()));
        }
        break;
    }
  }

  /** Updates the visible lists after a transfer into (or below) their folder. */
  private refreshAfter(item: TransferItem): void {
    const below = (path: string, folder: string) =>
      folderOf(path) === folder || path.startsWith(folder.replace(/[/\\]$/, '') + '/');
    const affected =
      item.direction === 'download'
        ? this.local !== null && item.localPath.startsWith(this.local.path.replace(/[/\\]$/, ''))
        : this.activeSession !== null && below(item.remotePath, this.activeSession.path);
    if (!affected || this.refreshTimer !== undefined) return;
    // Many small files finish within a second; one update is enough for all.
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = undefined;
      // A failure is not worth a message, nobody asked for this update.
      if (this.local) void this.openLocal(this.local.path).catch(() => {});
      const session = this.activeSession;
      if (session) void session.open(session.path).catch(() => {});
    }, 1000);
  }

  // --- Settings ------------------------------------------------------------------

  private applySettings(settings: Settings): void {
    this.settings = settings;
    setLanguage(settings.language);
    // Without this attribute the style sheet follows the operating system.
    if (settings.theme === 'system') delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = settings.theme;
    // Also adapts the title bar; not supported on every desktop.
    const theme = settings.theme === 'system' ? null : settings.theme;
    void getCurrentWindow()
      .setTheme(theme)
      .catch(() => {});
  }

  async changeSettings(change: Partial<Settings>): Promise<void> {
    if (!this.settings) return;
    const showHidden = this.settings.showHiddenFiles;
    const settings = $state.snapshot(this.settings);
    this.applySettings(await api.settingsSet({ ...settings, ...change }));
    if (this.settings.showHiddenFiles !== showHidden) await this.refreshLocal();
  }

  // --- Connections ---------------------------------------------------------------

  /** Connects to a server, asking the user to confirm unknown identities. */
  async connect(params: ConnectParams, site: Site | null): Promise<boolean> {
    if (this.connecting) return false;
    this.connecting = true;
    try {
      const info = await this.connectConfirmed(params, site);
      if (!info) return false;
      this.sessions.push(new Session(info));
      // Read it back, because `$state` arrays wrap their elements.
      const session = this.sessions.at(-1) ?? null;
      this.activeSession = session;
      this.view = 'files';
      if (site?.localFolder) {
        await ui.attempt(() => this.openLocal(site.localFolder));
      }
      // Fall back to the home folder if the start folder does not exist.
      const start = site?.remoteFolder || info.home;
      const opened = await ui.attempt(async () => session?.open(start));
      if (!opened && start !== info.home) await ui.attempt(async () => session?.open(info.home));
      return true;
    } catch (error) {
      ui.showError(error);
      return false;
    } finally {
      this.connecting = false;
    }
  }

  private async connectConfirmed(
    params: ConnectParams,
    site: Site | null,
  ): Promise<SessionInfo | null> {
    for (;;) {
      try {
        return await api.sessionConnect(params, site?.name ?? '', site?.id ?? null);
      } catch (error) {
        const { trust } = toCoreError(error);
        if (!trust) throw error;
        if (!(await ui.trust(trust))) return null;
        await api.trustIdentity(trust.endpoint, trust.fingerprint);
      }
    }
  }

  async disconnect(session: Session): Promise<void> {
    await api.sessionDisconnect(session.id);
    this.sessions = this.sessions.filter(({ id }) => id !== session.id);
    if (this.activeSession?.id === session.id) this.activeSession = this.sessions.at(-1) ?? null;
  }

  // --- File lists ----------------------------------------------------------------

  async openLocal(path: string | null): Promise<void> {
    this.localLoading = true;
    try {
      this.local = await api.localList(path);
    } finally {
      this.localLoading = false;
    }
  }

  async refreshLocal(): Promise<void> {
    await ui.attempt(() => this.openLocal(this.local?.path ?? null));
  }

  async refreshRemote(): Promise<void> {
    const session = this.activeSession;
    if (session) await ui.attempt(() => session.open(session.path));
  }

  remoteParent(): string | null {
    return this.activeSession ? remoteParent(this.activeSession.path) : null;
  }

  // --- Transfers -----------------------------------------------------------------

  /** Queues entries of the local list for upload. */
  async upload(entries: readonly FileEntry[]): Promise<void> {
    const local = this.local;
    if (!local) return;
    await this.uploadSources(
      entries.map((entry) => ({
        ...entry,
        path: joinPath(local.path, entry.name, local.separator),
      })),
    );
  }

  async uploadSources(sources: TransferSource[]): Promise<void> {
    const session = this.activeSession;
    if (!session || sources.length === 0) return;
    const existing = new Set(session.entries.map(({ name }) => name));
    const conflicts = sources.filter(({ name }) => existing.has(name)).length;
    await this.enqueue(session, 'upload', sources, session.path, conflicts);
  }

  /** Queues entries of the remote list for download. */
  async download(entries: readonly FileEntry[]): Promise<void> {
    const { activeSession: session, local } = this;
    if (!session || !local || entries.length === 0) return;
    const sources = entries
      .filter(({ kind }) => kind !== 'other')
      .map((entry) => ({ ...entry, path: joinPath(session.path, entry.name) }));
    // Windows and macOS ignore the case of names. Asking once too often on
    // Linux does no harm.
    const existing = new Set(local.entries.map(({ name }) => name.toLowerCase()));
    const conflicts = sources.filter(({ name }) => existing.has(name.toLowerCase())).length;
    await this.enqueue(session, 'download', sources, local.path, conflicts);
  }

  private async enqueue(
    session: Session,
    direction: 'upload' | 'download',
    sources: TransferSource[],
    target: string,
    conflicts: number,
  ): Promise<void> {
    // Without visible conflicts "rename" is used: if the list is outdated and a
    // file has appeared meanwhile, nothing gets lost.
    const policy = conflicts > 0 ? await ui.conflict(conflicts) : 'rename';
    if (!policy) return;
    await ui.attempt(() => api.transferEnqueue(session.id, direction, sources, target, policy));
  }

  /**
   * Continues transfers. After a restart of the program, passwords that are not
   * in the credential store have to be entered once more.
   */
  async resumeTransfers(ids: number[]): Promise<void> {
    await ui.attempt(async () => {
      for (const connection of await api.transferLocked(ids)) await this.unlock(connection);
      // Ignores the items of connections that are still locked.
      await api.transferResume(ids);
    });
  }

  private async unlock({ key, label, host, username }: LockedConnection): Promise<void> {
    let password: string | null = null;
    for (;;) {
      try {
        if (await api.transferUnlock(key, password)) return;
      } catch (error) {
        const { code, trust } = toCoreError(error);
        if (trust) {
          if (!(await ui.trust(trust))) return;
          await api.trustIdentity(trust.endpoint, trust.fingerprint);
          continue;
        }
        ui.showError(error);
        // Only a wrong password can be corrected here.
        if (code !== 'auth') return;
      }
      const account = `${username}@${host}`;
      password = await ui.password(label === host ? account : `${label}: ${account}`);
      if (password === null) return;
    }
  }

  /** Whether quitting now would interrupt something. */
  isBusy(): boolean {
    const active = ({ state }: { state: string }) => state === 'running' || state === 'pending';
    return (
      [...this.transfers.values()].some(active) ||
      [...this.downloads.values()].some(active) ||
      [...this.mirrorProgress.values()].some(
        ({ state }) => state === 'running' || state === 'finishing',
      )
    );
  }
}

export const app = new AppState();
