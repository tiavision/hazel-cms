// Who else is there, and where they write.
import { movePosition, textChanges, type RtCursor } from '@tiavision/sinter-richtext';

/** Someone who edits the entry now. */
export interface LivePerson {
  connection: number;
  id: string;
  name: string | null;
  /** Where they write; the marks are the shared text's (text.ts). */
  cursor?: { field: string; from: unknown; to: unknown } | null;
}

/** Where someone writes: a long text, and places in it, counted in UTF-16 units as in a JavaScript string. */
export interface LivePlace {
  field: string;
  from: number;
  to: number;
}

/** Someone else's cursor, or selection, in one text. It is what sinter-richtext's editors take as `cursors`. */
export type LiveCursor = RtCursor;

/** The others' cursors by field, and what the field said then. */
export type LiveCursors = { [field: string]: { text: string; cursors: LiveCursor[] } };

/** The others' cursors in a field that says `value` now, which may be a letter further than when they were told. */
export function cursorsIn(all: LiveCursors, field: string, value: unknown): LiveCursor[] {
  const { text, cursors } = all[field] ?? { text: '', cursors: [] };
  const now = String(value ?? '');
  if (!cursors.length || text === now) return cursors;
  const changes = textChanges(text, now);
  // a selection does not grow by what comes in front of it
  return cursors.map((c) => ({ ...c, from: movePosition(changes, c.from, c.from >= c.to), to: movePosition(changes, c.to, c.from <= c.to) }));
}

/** Dark enough for white letters. */
const COLORS = ['#b3261e', '#0b57d0', '#146c2e', '#8430ce', '#9a5b00', '#00677d', '#b80672', '#4b5563'];

/** A color for each connection. A person has the same one everywhere, unless someone who came earlier has it. */
export function colorsOf(people: readonly LivePerson[]): Map<number, string> {
  const out = new Map<number, string>(), of = new Map<string, string>();
  for (const p of [...people].sort((a, b) => a.connection - b.connection)) {
    let i = [...p.id].reduce((n, c) => (n * 31 + c.codePointAt(0)!) >>> 0, 7) % COLORS.length;
    const taken = new Set(of.values());
    if (!of.has(p.id)) {
      for (let tries = 0; tries < COLORS.length && taken.has(COLORS[i]!); tries++) i = (i + 1) % COLORS.length;
      of.set(p.id, COLORS[i]!);
    }
    out.set(p.connection, of.get(p.id)!);
  }
  return out;
}
