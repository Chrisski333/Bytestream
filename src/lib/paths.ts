/** Helpers for paths. Servers always use `/`, local paths depend on the system. */
import type { EntryKind, FileEntry } from './types';

export function joinPath(folder: string, name: string, separator = '/'): string {
  return folder.endsWith(separator) ? folder + name : folder + separator + name;
}

/** Parent folder on a server; `null` for the root. */
export function remoteParent(path: string): string | null {
  const trimmed = path.replace(/\/+$/, '');
  if (trimmed === '') return null;
  return trimmed.slice(0, trimmed.lastIndexOf('/')) || '/';
}

/** Last part of a path with either kind of separator. */
export function baseName(path: string): string {
  return path.split(/[/\\]/).findLast((part) => part !== '') ?? path;
}

/** Everything before the last part. */
export function folderOf(path: string): string {
  const end = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return end <= 0 ? path.slice(0, 1) : path.slice(0, end);
}

/** Removes characters that are not allowed in folder names. */
export function safeFolderName(name: string): string {
  return (
    name
      .replace(/[\\/:*?"<>|\p{Cc}]/gu, '_')
      .replace(/[. ]+$/, '')
      .trim() || '_'
  );
}

export const isFolder = (kind: EntryKind) => kind === 'directory' || kind === 'directoryLink';

export type SortKey = 'name' | 'size' | 'modified' | 'permissions';

/** Sorts a listing: folders first, names like a human would ("2" before "10"). */
export function sortEntries(
  entries: readonly FileEntry[],
  key: SortKey,
  ascending: boolean,
  language: string,
): FileEntry[] {
  const collator = new Intl.Collator(language, { numeric: true, sensitivity: 'base' });
  const direction = ascending ? 1 : -1;
  return entries.toSorted((a, b) => {
    const folders = Number(isFolder(b.kind)) - Number(isFolder(a.kind));
    if (folders !== 0) return folders;
    const byName = collator.compare(a.name, b.name);
    if (key === 'name') return direction * byName;
    return direction * ((a[key] ?? -1) - (b[key] ?? -1)) || byName;
  });
}
