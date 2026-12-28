// The admin's texts for tests, as a built page has them: one language at a time.
import { readFileSync } from 'node:fs';
import { state } from '@tiaforge-ui/sinter/messages';

type Nested = { [key: string]: string | Nested };

function flat(texts: Nested, path = ''): Record<string, string> {
  return Object.assign({}, ...Object.entries(texts).map(([k, v]) => (typeof v === 'string' ? { [path + k]: v } : flat(v, `${path}${k}.`))));
}

/** The texts of a language, by their names (`say.notYet`). */
export function texts(language: string): Record<string, string> {
  const { $schema: _, ...own } = JSON.parse(readFileSync(new URL(`../messages/${language}.json`, import.meta.url), 'utf8')) as Nested;
  return flat(own);
}

/** From now on the admin speaks this language. */
export function speak(language: string): void {
  Object.assign(state(), { locale: language, base: language, locales: [language], dicts: { [language]: texts(language) } });
}

speak('en');
