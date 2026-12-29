/**
 * Typed access to the commands in `src-tauri/src/commands.rs`.
 *
 * All functions reject with a `CoreError` if something goes wrong.
 */
import { invoke } from '@tauri-apps/api/core';

import type {
  ConflictPolicy,
  ConnectParams,
  Direction,
  DownloadItem,
  EntryKind,
  FileEntry,
  LocalListing,
  LockedConnection,
  MirrorProject,
  NewDownload,
  SessionInfo,
  Settings,
  Site,
  TransferItem,
  TransferSource,
} from './types';

export const api = {
  appVersion: () => invoke<string>('app_version'),
  settingsGet: () => invoke<Settings>('settings_get'),
  settingsSet: (settings: Settings) => invoke<Settings>('settings_set', { settings }),
  trustIdentity: (endpoint: string, fingerprint: string) =>
    invoke<void>('trust_identity', { endpoint, fingerprint }),

  sitesList: () => invoke<Site[]>('sites_list'),
  siteSave: (site: Site) => invoke<Site>('site_save', { site }),
  siteDelete: (id: string) => invoke<void>('site_delete', { id }),

  sessionConnect: (params: ConnectParams, label: string, siteId: string | null) =>
    invoke<SessionInfo>('session_connect', { params, label, siteId }),
  sessionDisconnect: (session: string) => invoke<void>('session_disconnect', { session }),

  remoteList: (session: string, path: string) =>
    invoke<FileEntry[]>('remote_list', { session, path }),
  remoteCreateDir: (session: string, path: string) =>
    invoke<void>('remote_create_dir', { session, path }),
  remoteRename: (session: string, from: string, to: string) =>
    invoke<void>('remote_rename', { session, from, to }),
  remoteDelete: (session: string, targets: { path: string; kind: EntryKind }[]) =>
    invoke<void>('remote_delete', { session, targets }),
  remoteChmod: (session: string, paths: string[], mode: number) =>
    invoke<void>('remote_chmod', { session, paths, mode }),

  localList: (path: string | null) => invoke<LocalListing>('local_list', { path }),
  localPlaces: () => invoke<string[]>('local_places'),
  localCreateDir: (folder: string, name: string) =>
    invoke<void>('local_create_dir', { folder, name }),
  localRename: (folder: string, from: string, to: string) =>
    invoke<void>('local_rename', { folder, from, to }),
  localDelete: (paths: string[]) => invoke<void>('local_delete', { paths }),
  localOpen: (path: string) => invoke<void>('local_open', { path }),

  transferList: () => invoke<TransferItem[]>('transfer_list'),
  transferEnqueue: (
    session: string,
    direction: Direction,
    sources: TransferSource[],
    targetFolder: string,
    policy: ConflictPolicy,
  ) => invoke<void>('transfer_enqueue', { session, direction, sources, targetFolder, policy }),
  transferPause: (ids: number[]) => invoke<void>('transfer_pause', { ids }),
  transferResume: (ids: number[]) => invoke<void>('transfer_resume', { ids }),
  transferLocked: (ids: number[]) => invoke<LockedConnection[]>('transfer_locked', { ids }),
  /** Resolves to `false` if the user has to enter the password. */
  transferUnlock: (key: string, password: string | null) =>
    invoke<boolean>('transfer_unlock', { key, password }),
  transferRemove: (ids: number[]) => invoke<void>('transfer_remove', { ids }),

  downloadList: () => invoke<DownloadItem[]>('download_list'),
  downloadAdd: (download: NewDownload) => invoke<string>('download_add', { download }),
  downloadPause: (ids: string[]) => invoke<void>('download_pause', { ids }),
  downloadResume: (ids: string[]) => invoke<void>('download_resume', { ids }),
  downloadRemove: (ids: string[]) => invoke<void>('download_remove', { ids }),
  downloadOpen: (id: string, reveal: boolean) => invoke<void>('download_open', { id, reveal }),

  mirrorList: () => invoke<MirrorProject[]>('mirror_list'),
  mirrorSave: (project: MirrorProject) => invoke<MirrorProject>('mirror_save', { project }),
  mirrorDelete: (id: string) => invoke<void>('mirror_delete', { id }),
  mirrorStart: (id: string) => invoke<void>('mirror_start', { id }),
  mirrorStop: (id: string) => invoke<void>('mirror_stop', { id }),
  mirrorOpen: (id: string, folder: boolean) => invoke<void>('mirror_open', { id, folder }),
};
