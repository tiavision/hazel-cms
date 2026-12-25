// What an entry says while it is edited, and how two edits of it come together.
import { mergeText } from '@tiavision/sinter-richtext';

/** What an entry says: its fields, and for a tree or a model with page types also the page's parent and type ('' for none). */
export interface LiveContent {
  data: Record<string, unknown>;
  parent: string;
  type: string;
}

/** The shared text changed: what it said, what it says, and which of its fields are long texts. */
export interface LiveChange {
  from: LiveContent;
  to: LiveContent;
  long: string[];
}

/** Whether two values say the same; the keys of an object have no order. */
export const same = (a: unknown, b: unknown): boolean => a === b || JSON.stringify(a ?? null, inOrder) == JSON.stringify(b ?? null, inOrder);
const inOrder = (_: string, v: unknown) =>
  v && typeof v == 'object' && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1))) : v;

/** The fields that say something: `''`, `[]`, `null` and `undefined` are no value, and left out. */
export function filled(data: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(data).filter(([, v]) => v !== '' && v != null && !(Array.isArray(v) && !v.length)));
}

/**
 * Two edits of `base` together. Of a `long` text, the words of both are kept; of another value `mine` wins, as it is
 * the one that goes out next.
 */
export function mergeContent(base: LiveContent, mine: LiveContent, theirs: LiveContent, long: (field: string) => boolean): LiveContent {
  const pick = (k: string, b: unknown, m: unknown, t: unknown): unknown => {
    if (same(b, t) || same(m, t)) return m;
    if (same(b, m)) return t;
    return long(k) ? mergeText(String(b ?? ''), String(m ?? ''), String(t ?? '')).text : m;
  };
  const data: Record<string, unknown> = {};
  for (const k of new Set([...Object.keys(mine.data), ...Object.keys(theirs.data)])) {
    const v = pick(k, base.data[k], mine.data[k], theirs.data[k]);
    if (v !== undefined && v !== '') data[k] = v;
  }
  return { data, parent: String(pick('', base.parent, mine.parent, theirs.parent)), type: String(pick('', base.type, mine.type, theirs.type)) };
}

/** What an editor that says `content` says after `change`. What was typed since it was last handed over stays. */
export const applied = (content: LiveContent, change: LiveChange): LiveContent =>
  mergeContent(change.from, content, change.to, (k) => change.long.includes(k));
