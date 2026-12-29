/** Formatting of sizes, times and permissions in the notation of a language. */

const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];

/** 1536 → "1.5 KiB" */
export function formatSize(bytes: number | null, language: string): string {
  if (bytes === null) return '';
  let unit = 0;
  let value = bytes;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit > 0 && value < 100 ? 1 : 0;
  const number = value.toLocaleString(language, {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });
  return `${number} ${UNITS[unit]}`;
}

/** Unix time in seconds → date and time */
export function formatTime(seconds: number | null, language: string): string {
  if (seconds === null) return '';
  return new Date(seconds * 1000).toLocaleString(language, {
    dateStyle: 'short',
    timeStyle: 'short',
  });
}

/** 3725 → "1:02:05" */
export function formatDuration(seconds: number): string {
  const total = Math.max(0, Math.round(seconds));
  const pad = (value: number) => String(value).padStart(2, '0');
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor(total / 60) % 60;
  return hours > 0
    ? `${hours}:${pad(minutes)}:${pad(total % 60)}`
    : `${minutes}:${pad(total % 60)}`;
}

/** 0o755 → "rwxr-xr-x" */
export function formatPermissions(mode: number | null): string {
  if (mode === null) return '';
  return Array.from('rwxrwxrwx', (letter, index) =>
    mode & (1 << (8 - index)) ? letter : '-',
  ).join('');
}

/** Progress between 0 and 1; `null` if the total size is unknown. */
export function fraction(done: number, total: number | null, complete: boolean): number | null {
  if (complete) return 1;
  if (total === null) return null;
  return total === 0 ? 0 : Math.min(1, done / total);
}
