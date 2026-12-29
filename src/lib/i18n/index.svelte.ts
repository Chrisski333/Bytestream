/**
 * Translations.
 *
 * The texts live in `locales/<language>.json`. English is the reference: its
 * keys define the type `TranslationKey`, so a misspelt key is a compile error.
 * A unit test makes sure that all languages contain the same keys.
 */
import de from './locales/de.json';
import en from './locales/en.json';
import es from './locales/es.json';
import fr from './locales/fr.json';
import it from './locales/it.json';
import nl from './locales/nl.json';

export type TranslationKey = keyof typeof en;

const translations = { de, en, es, fr, it, nl } satisfies Record<
  string,
  Record<TranslationKey, string>
>;

export type Language = keyof typeof translations;

/** Languages with their own names, in alphabetical order. */
export const languages: { code: Language; name: string }[] = [
  { code: 'de', name: 'Deutsch' },
  { code: 'en', name: 'English' },
  { code: 'es', name: 'Español' },
  { code: 'fr', name: 'Français' },
  { code: 'it', name: 'Italiano' },
  { code: 'nl', name: 'Nederlands' },
];

/** Reactive, so that all texts change immediately with the language. */
const current = $state<{ language: Language }>({ language: 'en' });

/**
 * Determines the language for a setting.
 *
 * @param setting   language code or `auto`
 * @param preferred languages of the operating system, most important first
 */
export function resolveLanguage(setting: string, preferred: readonly string[]): Language {
  const known = (code: string): code is Language => code in translations;
  if (known(setting)) return setting;
  // "de-AT" and "de-CH" are both served by "de".
  const codes = preferred.map((tag) => tag.toLowerCase().split('-')[0] ?? '');
  return codes.find(known) ?? 'en';
}

export function setLanguage(setting: string): void {
  current.language = resolveLanguage(setting, navigator.languages);
  // Important for screen readers and hyphenation.
  document.documentElement.lang = current.language;
}

/** The active language code, e.g. for formatting dates. */
export function language(): Language {
  return current.language;
}

/** Replaces `{0}`, `{1}`, … by the given values. */
export function interpolate(text: string, values: readonly (string | number)[]): string {
  return text.replace(/\{(\d+)\}/g, (match, index) => String(values[Number(index)] ?? match));
}

/** Translates a key. */
export function t(key: TranslationKey, ...values: (string | number)[]): string {
  return interpolate(translations[current.language][key], values);
}

/** Translates a key supplied by the Rust side, which is unknown to the compiler. */
export function translateDynamic(key: string, values: readonly string[]): string {
  const texts: Record<string, string> = translations[current.language];
  return interpolate(texts[key] ?? key, values);
}
