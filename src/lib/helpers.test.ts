import { describe, expect, it } from 'vitest';

import { formatDuration, formatPermissions, formatSize, fraction } from './format';
import { baseName, folderOf, joinPath, remoteParent, safeFolderName, sortEntries } from './paths';
import type { EntryKind, FileEntry } from './types';

describe('format', () => {
  it('sizes', () => {
    expect(formatSize(0, 'en')).toBe('0 B');
    expect(formatSize(1536, 'en')).toBe('1.5 KiB');
    expect(formatSize(1536, 'de')).toBe('1,5 KiB');
    expect(formatSize(null, 'en')).toBe('');
  });
  it('durations, permissions and progress', () => {
    expect(formatDuration(65)).toBe('1:05');
    expect(formatDuration(3725)).toBe('1:02:05');
    expect(formatPermissions(0o755)).toBe('rwxr-xr-x');
    expect(fraction(5, 10, false)).toBe(0.5);
    expect(fraction(5, null, false)).toBeNull();
    expect(fraction(0, 0, true)).toBe(1);
  });
});

describe('paths', () => {
  it('join and split', () => {
    expect(joinPath('/', 'a')).toBe('/a');
    expect(joinPath('C:\\', 'a', '\\')).toBe('C:\\a');
    expect(remoteParent('/a/b')).toBe('/a');
    expect(remoteParent('/a')).toBe('/');
    expect(remoteParent('/')).toBeNull();
    expect(baseName('C:\\x\\y.txt')).toBe('y.txt');
    expect(folderOf('/a/b.txt')).toBe('/a');
    expect(folderOf('/b.txt')).toBe('/');
    expect(safeFolderName('a/b: c. ')).toBe('a_b_ c');
  });

  it('sorting', () => {
    const entry = (name: string, kind: EntryKind, size: number | null = null): FileEntry => ({
      name,
      kind,
      size,
      modified: null,
      permissions: null,
    });
    const entries = [entry('10', 'file', 1), entry('2', 'file', 5), entry('z', 'directory')];
    const names = (key: 'name' | 'size', ascending: boolean) =>
      sortEntries(entries, key, ascending, 'en').map(({ name }) => name);
    expect(names('name', true)).toEqual(['z', '2', '10']);
    expect(names('size', false)).toEqual(['z', '2', '10']);
    expect(names('size', true)).toEqual(['z', '10', '2']);
  });
});
