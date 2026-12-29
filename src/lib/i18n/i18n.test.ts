import { describe, expect, it } from 'vitest';

import { interpolate, languages, resolveLanguage } from './index.svelte';

const files = import.meta.glob<Record<string, string>>('./locales/*.json', {
  eager: true,
  import: 'default',
});
const locales = Object.entries(files).map(
  ([path, texts]) => [path.replace(/^.*\/|\.json$/g, ''), texts] as const,
);
const english = files['./locales/en.json'] ?? {};
const placeholders = (text: string) => (text.match(/\{\d+\}/g) ?? []).sort();

describe('translations', () => {
  it('exist for all six languages', () => {
    const codes = locales.map(([code]) => code).sort();
    expect(codes).toEqual(['de', 'en', 'es', 'fr', 'it', 'nl']);
    expect(languages.map(({ code }) => code)).toEqual(codes);
  });

  it.each(locales)('%s is complete', (_code, texts) => {
    expect(Object.keys(texts).sort()).toEqual(Object.keys(english).sort());
    for (const [key, text] of Object.entries(texts)) {
      expect(text.trim(), key).not.toBe('');
      expect(placeholders(text), key).toEqual(placeholders(english[key] ?? ''));
    }
  });
});

describe('language selection', () => {
  it('prefers the setting, then the system, then English', () => {
    expect(resolveLanguage('fr', ['de-DE'])).toBe('fr');
    expect(resolveLanguage('auto', ['ja', 'de-AT', 'fr'])).toBe('de');
    expect(resolveLanguage('auto', ['ja'])).toBe('en');
    expect(resolveLanguage('xx', [])).toBe('en');
  });

  it('inserts values', () => {
    expect(interpolate('{1} of {0}, {2}', ['a', 2])).toBe('2 of a, {2}');
  });
});
