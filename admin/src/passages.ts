// Passages of a text that comments are about: where they stand while someone types, and in the text as it is read.
import { movePosition, textChanges, type RtMark, type TextChange } from '@tiavision/sinter-richtext';

/** From one place in a text to another, in UTF-16 units. */
export interface Span {
  from: number;
  to: number;
}

let last: { was: string; now: string; changes: TextChange[] }[] = [];

/** What changed between two texts; the last ones that were asked for are kept, as every keystroke asks for each field. */
function changesOf(was: string, now: string): TextChange[] {
  const known = last.find((x) => x.was == was && x.now == now);
  if (known) return known.changes;
  const changes = textChanges(was, now);
  last = [{ was, now, changes }, ...last].slice(0, 8);
  return changes;
}

/** Where `span` of the text `was` stands in `now`; null when nothing of it is left. */
export function movedSpan(was: string, now: string, span: Span): Span | null {
  if (was == now) return span;
  const changes = changesOf(was, now);
  let [from, to] = [movePosition(changes, span.from), movePosition(changes, span.to, true)];
  if (from >= to) return null;
  // Letters that are the same by chance can leave an end in the middle of a word: it takes in all of it.
  if (!inWord(was, span.from)) while (inWord(now, from)) from--;
  if (!inWord(was, span.to)) while (inWord(now, to)) to++;
  return { from, to };
}

/** Whether `at` is between two letters of one word. */
const inWord = (text: string, at: number): boolean => at > 0 && /^[\p{L}\p{N}]{2}$/u.test(text.slice(at - 1, at + 1));

/** The mark at `at`, and of several the shortest. */
export function markAt(marks: readonly RtMark[], at: number): RtMark | undefined {
  return marks.filter((m) => m.from <= at && at < m.to).sort((a, b) => a.to - a.from - (b.to - b.from))[0];
}

// --- A text as it is read: which word on the screen is which in its Markdown ---

/** A word on the screen: in which piece of the text there, where in it, and where in the Markdown. */
export interface Word {
  piece: number;
  at: number;
  length: number;
  source: number;
}

const WORD = /[\p{L}\p{N}]+/gu;

/** How many words of the Markdown may be on no screen in between, such as those of an image. */
const SKIP = 60;

const blank = (s: string) => ' '.repeat(s.length);

/** The Markdown without what nobody sees of it: where links lead to, images, the language of code. Every place stays. */
const seen = (source: string): string =>
  source
    .replace(/!\[[^\]\n]*\]\([^)\n]*\)/g, blank)
    .replace(/\]\((?:[^()\s]|\([^()\s]*\))*(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\)/g, (s) => `]${blank(s.slice(1))}`)
    .replace(/^ {0,3}\[[^\]\n]+\]:.*$/gm, blank)
    .replace(/^(\s*(?:`{3,}|~{3,}))(.*)$/gm, (_, fence: string, info: string) => fence + blank(info));

/** Finds the words of `pieces`, the text on the screen in its order, in its `source`. */
export function wordsIn(source: string, pieces: readonly string[], markdown: boolean): Word[] {
  const from = [...(markdown ? seen(source) : source).matchAll(WORD)];
  const out: Word[] = [];
  let next = 0;
  pieces.forEach((text, piece) => {
    for (const word of text.matchAll(WORD)) {
      const end = Math.min(from.length, next + SKIP);
      let i = next;
      while (i < end && from[i]![0] != word[0]) i++;
      // One that is not in the Markdown, such as the number of a note.
      if (i == end) continue;
      out.push({ piece, at: word.index, length: word[0].length, source: from[i]!.index });
      next = i + 1;
    }
  });
  return out;
}

/** A place on the screen: in which piece, and where in it. */
export interface Spot {
  piece: number;
  at: number;
}

/** Where `span` of the source is on the screen; null when none of its words is. */
export function shownAt(words: readonly Word[], span: Span): { start: Spot; end: Spot } | null {
  const inside = words.filter((w) => w.source < span.to && span.from < w.source + w.length);
  const [first, final] = [inside[0], inside.at(-1)];
  if (!first || !final) return null;
  return {
    start: { piece: first.piece, at: first.at + Math.max(0, span.from - first.source) },
    end: { piece: final.piece, at: final.at + Math.min(final.length, span.to - final.source) },
  };
}

/** What is selected from `start` to `end` on the screen (`pieces`), in the `source`; null when there is no word in it. Signs
 *  next to the words, such as a full stop, come along where the source has the same. */
export function sourceOf(words: readonly Word[], start: Spot, end: Spot, source: string, pieces: readonly string[]): Span | null {
  const before = (a: Spot, b: Spot) => a.piece < b.piece || (a.piece == b.piece && a.at < b.at);
  const inside = words.filter((w) => before({ piece: w.piece, at: w.at }, end) && before(start, { piece: w.piece, at: w.at + w.length }));
  const [first, final] = [inside[0], inside.at(-1)];
  if (!first || !final) return null;
  const from = start.piece == first.piece ? start.at - first.at : -first.at;
  const text = pieces[final.piece] ?? '';
  const to = (end.piece == final.piece ? end.at : text.length) - final.at;
  const span = { from: first.source + Math.max(0, from), to: final.source + Math.min(final.length, to) };
  // Not half of `\(`.
  for (let i = 1; i <= -from && source[first.source - i] == pieces[first.piece]?.[first.at - i] && source[first.source - i - 1] != '\\'; i++) span.from--;
  for (let i = final.length; i < to && source[final.source + i] == text[final.at + i]; i++) span.to++;
  return span;
}
