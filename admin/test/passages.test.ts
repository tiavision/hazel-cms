import { expect, test } from 'vitest';
import { askAbout, askedIn, marksOf, passageFor, placed, quoteText, type About, type Thread } from '../src/comments';
import { markAt, movedSpan, shownAt, sourceOf, wordsIn } from '../src/passages';

const at = (text: string, words: string) => ({ from: text.indexOf(words), to: text.indexOf(words) + words.length });
const about = (more: Partial<About> = {}): About => ({ model: 'pages', id: '1', singleton: false, locale: '', space: '', readers: false, reads: 'draft', on: 'draft', ...more });
const thread = (id: string, text: string, words: string, more: Partial<Thread> = {}): Thread => ({
  id, field: 'body', passage: { quote: words, draft: at(text, words), published: null }, on: 'draft', rev: 1,
  resolved_at: null, resolved_by: null, resolved_by_name: null, can_resolve: true, can_delete: true, comments: [], ...more,
});

test('a passage stays at its words while someone types', () => {
  const was = 'We open on Monday at nine.';
  const moved = (now: string) => {
    const span = movedSpan(was, now, at(was, 'open on Monday'));
    return span && now.slice(span.from, span.to);
  };
  expect(moved('Hello! We open on Monday at nine.')).toBe('open on Monday');
  expect(moved('We open late on Monday at nine.')).toBe('open late on Monday');
  expect(moved('We do open on Monday, yes, at nine.')).toBe('do open on Monday');
  expect(moved('We at nine.')).toBe(null);
});

test('open threads are highlighted, and a resolved one only when it is asked for', () => {
  const saved = 'One two three.';
  const all = placed([thread('a', saved, 'two'), thread('b', saved, 'three', { resolved_at: '2030-01-01T00:00:00Z' }), thread('c', saved, 'One', { passage: null })], about(), { body: saved });
  expect(marksOf(all, 'body', 'Zero one. One two three.', null)).toEqual([{ id: 'a', from: 14, to: 17, on: false }]);
  expect(marksOf(all, 'body', saved, { id: 'b', n: 1, to: 'text' }).map((m) => [m.id, m.on])).toEqual([['a', false], ['b', true]]);
  expect(marksOf(all, 'title', saved, null)).toEqual([]);
  // Who sees no drafts gets the places in what is published.
  expect(marksOf(placed([thread('a', saved, 'two')], about({ reads: 'published' }), { body: saved }), 'body', saved, null)).toEqual([]);
});

test('words can be commented on once they are saved', () => {
  const now = 'New words here. Bring tea, or more tea.';
  const second = { from: now.lastIndexOf('tea') - 1, to: now.lastIndexOf('tea') + 3 };
  const asked = askAbout('body', now, second);
  expect(askedIn(asked, 'Bring tea, or more tea.')).toEqual({ quote: 'tea', from: 19 });
  expect(askedIn(askAbout('body', now, at(now, 'New words')), 'Bring tea, or more tea.')).toBe(null);
  expect(askedIn(askAbout('body', now, { from: 3, to: 4 }), now)).toBe(null);
  // On what is published, of which the page shows another version, the words alone have to do.
  expect(passageFor(asked, now, about(), 'draft')?.from).toBe(now.lastIndexOf('tea'));
  expect(passageFor(asked, now, about(), 'published')?.from).toBe(null);
  expect(passageFor(asked, now, about({ on: 'published' }), 'published')?.from).toBe(now.lastIndexOf('tea'));
  expect(passageFor(null, now, about(), 'draft')).toBe(null);
});

test('a quote is shown as words', () => {
  expect(quoteText('# Plan\n\n- [x] **Bring** [cake](https://example.com) and `tea`')).toBe('Plan Bring cake and tea');
  expect(quoteText('a snake_case *word*')).toBe('a snake_case word');
  expect(quoteText('---')).toBe('---');
  expect(quoteText('word '.repeat(100))).toHaveLength(200);
});

const SOURCE = '# Plan\n\nWe [open](https://example.com/open-on "on") on **Mon**day.\n\n![on Monday](a.png)\n\n```js\non()\n```\n\n- tea\n- tea & cake\n';
const PIECES = ['Plan', 'We ', 'open', ' on ', 'Mon', 'day', '.', 'on()', 'tea', 'tea & cake'];

test('words on the screen are found in the Markdown', () => {
  const words = wordsIn(SOURCE, PIECES, true);
  expect(words.map((w) => SOURCE.slice(w.source, w.source + w.length))).toEqual(['Plan', 'We', 'open', 'on', 'Mon', 'day', 'on', 'tea', 'tea', 'cake']);
  expect(words[3]!.source).toBe(SOURCE.indexOf(' on **') + 1);
  expect(words[6]!.source).toBe(SOURCE.indexOf('on()'));
  expect(words[8]!.source).toBe(SOURCE.lastIndexOf('tea'));
  // What the screen adds is left out.
  expect(wordsIn('One two', ['One', '1', ' two'], true).map((w) => w.piece)).toEqual([0, 2]);
});

test('a selection becomes a place in the Markdown, and back', () => {
  const words = wordsIn(SOURCE, PIECES, true);
  const span = sourceOf(words, { piece: 2, at: 0 }, { piece: 5, at: 3 })!;
  expect(SOURCE.slice(span.from, span.to)).toBe('open](https://example.com/open-on "on") on **Mon**day');
  expect(shownAt(words, span)).toEqual({ start: { piece: 2, at: 0 }, end: { piece: 5, at: 3 } });
  // From the end of one piece to the start of another: nothing of either.
  expect(sourceOf(words, { piece: 1, at: 3 }, { piece: 4, at: 0 })).toEqual({ from: SOURCE.indexOf('open'), to: SOURCE.indexOf(' **Mon') });
  expect(sourceOf(words, { piece: 6, at: 0 }, { piece: 6, at: 1 })).toBe(null);
  expect(shownAt(words, at(SOURCE, 'a.png'))).toBe(null);
});

test('of several at one place the shortest is chosen', () => {
  const marks = [{ id: 'long', from: 0, to: 10 }, { id: 'short', from: 2, to: 5 }];
  expect([1, 3, 5, 10].map((i) => markAt(marks, i)?.id)).toEqual(['long', 'short', 'long', undefined]);
});
