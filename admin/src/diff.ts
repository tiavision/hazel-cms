// Comparing two revisions: every field as text, then a line diff with the changed words marked.
import { m } from '@tiaforge-ui/sinter/messages';
import { diffLines, diffWordsWithSpace } from 'diff';
import { authorOf, fieldsOf, listOf, parentField, shortDate, typeField, hasTypes, type Draft, type Field, type ModelLike, type RevisionFull, type RevisionInfo, type Titles } from './model';

/** A piece of a line; `hit` marks what changed within it. */
export interface DiffPart {
  text: string;
  hit: boolean;
}

/** A line of a comparison: in both, only in the older (`del`) or newer (`add`) revision, or a
 *  `gap` for the unchanged lines left out. */
export interface DiffLine {
  key: number;
  kind: 'same' | 'del' | 'add' | 'gap';
  parts: DiffPart[];
}

/** A field that differs between two revisions. */
export interface DiffField {
  name: string;
  label: string;
  lines: DiffLine[];
}

/** Two revisions with the titles of what their fields point to. */
export interface Comparison {
  from: RevisionFull;
  to: RevisionFull;
  titles: Titles;
}

/** Unchanged lines shown around a change. */
const CONTEXT = 2;
/** After this long a comparison gives up on finding the smallest difference. */
const TIMEOUT = 500;

const isEmpty = (v: unknown) => v == null || v === '' || (Array.isArray(v) && !v.length);

/** A field's whole value as text to compare: a list has a line per value, a block one per field. */
export function compareText(field: Field, value: unknown, titles: Titles = {}): string {
  if (isEmpty(value)) return '';
  if (field.widget == 'blocks' && Array.isArray(value)) {
    return value
      .map((v) => {
        const item = (v && typeof v == 'object' ? v : {}) as Draft;
        const kind = field.blocks.find((b) => b.name == item['type']);
        if (!kind) return JSON.stringify(v, null, 2);
        const lines = kind.fields
          .filter((f) => !isEmpty(item[f.name]))
          .map((f) => {
            const text = compareText(f, item[f.name], titles);
            return `${f.label}:${text.includes('\n') ? '\n' : ' '}${text}`;
          });
        return [`[${kind.label}]`, ...lines].join('\n');
      })
      .join('\n\n');
  }
  if (field.widget == 'relation' || field.widget == 'media') return listOf(value).map((id) => titles[id] ?? id).join('\n');
  if (field.widget == 'select') return listOf(value).map((v) => field.choices.find((c) => c.value == v)?.label ?? v).join('\n');
  if (field.widget == 'datetime' && typeof value == 'string') return shortDate(value);
  if (typeof value == 'boolean') return value ? m.say.yes() : m.say.no();
  if (Array.isArray(value) && value.every((v) => typeof v != 'object')) return value.map(String).join('\n');
  if (typeof value == 'object') return JSON.stringify(value, null, 2);
  return String(value).replace(/\r\n?/g, '\n');
}

const plain = (text: string): DiffPart[] => (text ? [{ text, hit: false }] : []);

/** A changed line, before and after, with the words that differ marked; null when the two have
 *  so little in common that marks would only be noise. */
function changedWords(before: string, after: string): { before: DiffPart[]; after: DiffPart[] } | null {
  const parts = diffWordsWithSpace(before, after, { timeout: TIMEOUT });
  if (!parts) return null;
  const kept = parts.filter((p) => !p.added && !p.removed).reduce((n, p) => n + p.value.trim().length, 0);
  if (kept * 3 < Math.min(before.trim().length, after.trim().length)) return null;
  const side = (skip: 'added' | 'removed') =>
    parts.filter((p) => !p[skip]).map((p) => ({ text: p.value, hit: !!(p.added || p.removed) }));
  return { before: side('added'), after: side('removed') };
}

/** The lines of `before` and `after`, with long unchanged stretches folded into a `gap`. */
export function compareLines(before: string, after: string): DiffLine[] {
  const lines = (s: string) => (s == '' ? [] : s.split('\n'));
  // With a newline at the end of both, a last line equals the same line elsewhere.
  const closed = (s: string) => (s == '' ? '' : `${s}\n`);
  const changes = diffLines(closed(before), closed(after), { timeout: TIMEOUT }) ?? [
    { value: closed(before), removed: true, added: false },
    { value: closed(after), removed: false, added: true },
  ];
  const out: Omit<DiffLine, 'key'>[] = [];
  const add = (kind: DiffLine['kind'], parts: DiffPart[]) => out.push({ kind, parts });
  for (let i = 0; i < changes.length; i++) {
    const c = changes[i]!;
    const here = lines(c.value.replace(/\n$/, ''));
    // An empty line is a line, too: `''.split` above only drops an empty text.
    if (c.value == '\n') here.push('');
    if (!c.added && !c.removed) {
      const head = i == 0 ? 0 : CONTEXT;
      const tail = i == changes.length - 1 ? 0 : CONTEXT;
      const hidden = here.length - head - tail;
      if (hidden < 2) here.forEach((l) => add('same', plain(l)));
      else {
        here.slice(0, head).forEach((l) => add('same', plain(l)));
        add('gap', plain(`${hidden} unchanged lines`));
        here.slice(here.length - tail).forEach((l) => add('same', plain(l)));
      }
      continue;
    }
    const next = changes[i + 1];
    if (c.removed && next?.added) {
      const there = lines(next.value.replace(/\n$/, ''));
      if (next.value == '\n') there.push('');
      const words = here.map((l, n) => (n < there.length ? changedWords(l, there[n]!) : null));
      here.forEach((l, n) => add('del', words[n]?.before ?? plain(l)));
      there.forEach((l, n) => add('add', words[n]?.after ?? plain(l)));
      i++;
    } else here.forEach((l) => add(c.added ? 'add' : 'del', plain(l)));
  }
  return out.map((l, key) => ({ ...l, key }));
}

/** The fields that differ between two revisions, in the form's order. */
export function compareFields(model: ModelLike | null | undefined, c: Comparison | null | undefined): DiffField[] {
  if (!model || !c) return [];
  const rows: { field: Field; before: unknown; after: unknown }[] = [];
  if (model.kind == 'tree') rows.push({ field: parentField(model), before: c.from.parent_id, after: c.to.parent_id });
  if (hasTypes(model)) rows.push({ field: typeField(model, true), before: c.from.type, after: c.to.type });
  for (const field of fieldsOf(model)) rows.push({ field, before: c.from.data[field.name], after: c.to.data[field.name] });
  return rows
    .map(({ field, before, after }) => ({ field, before: compareText(field, before, c.titles), after: compareText(field, after, c.titles) }))
    .filter((r) => r.before != r.after)
    .map((r) => ({ name: r.field.name, label: r.field.label, lines: compareLines(r.before, r.after) }));
}

/** What to compare, from the URL's `compare`: `3..5`, or `5` for revision 5 and the one before it. */
export function comparePair(compare: string | null | undefined, revisions: readonly RevisionInfo[] | null | undefined): { from: number; to: number } | null {
  const range = /^(?:(\d{1,15})\.\.)?(\d{1,15})$/.exec(compare ?? '');
  if (!range || !revisions?.length) return null;
  const to = Number(range[2]);
  if (range[1]) return { from: Number(range[1]), to };
  const older = revisions.find((r) => r.rev < to);
  if (older) return { from: older.rev, to };
  // Older than the list goes back to: revisions count up by one, unless some were pruned.
  return revisions.length >= 100 && to > 1 ? { from: to - 1, to } : null;
}

/** The revision before `rev` in a list (newest first), if there is one. */
export function hasOlder(revisions: readonly RevisionInfo[] | null | undefined, rev: number): boolean {
  return !!revisions?.some((r) => r.rev < rev);
}

export const noComparison = (): Comparison | null => null;

/** A revision in the lists to compare: `5 · Ana · Jan 22, 2026, 7:30 AM`. */
export function revisionName(r: RevisionInfo): string {
  return `${r.rev} · ${authorOf(r)} · ${shortDate(r.created_at)}`;
}
