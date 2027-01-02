import { expect, test } from 'vitest';
import { askAbout, askedIn, awayText, insteadOf, marksOf, passageFor, placed, quoteText, suggestFor, suggestedParts, suggests, typedWith, type About, type Thread } from '../src/comments';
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
  const span = sourceOf(words, { piece: 2, at: 0 }, { piece: 5, at: 3 }, SOURCE, PIECES)!;
  expect(SOURCE.slice(span.from, span.to)).toBe('open](https://example.com/open-on "on") on **Mon**day');
  expect(shownAt(words, span)).toEqual({ start: { piece: 2, at: 0 }, end: { piece: 5, at: 3 } });
  // From the end of one piece to the start of another: nothing of either.
  expect(sourceOf(words, { piece: 1, at: 3 }, { piece: 4, at: 0 }, SOURCE, PIECES)).toEqual({ from: SOURCE.indexOf('open'), to: SOURCE.indexOf('**Mon') });
  expect(sourceOf(words, { piece: 6, at: 0 }, { piece: 6, at: 1 }, SOURCE, PIECES)).toBe(null);
  expect(shownAt(words, at(SOURCE, 'a.png'))).toBe(null);
  // Signs beside the words, where the Markdown has the same.
  const pieces = ['Go (now).', 'Really', '!'];
  const said = (source: string, start: number, piece: number, end: number) => {
    const span = sourceOf(wordsIn(source, pieces, true), { piece: 0, at: start }, { piece, at: end }, source, pieces)!;
    return source.slice(span.from, span.to);
  };
  expect(said('Go (now).\n\n**Really**!', 3, 0, 9)).toBe('(now).');
  expect(said('Go (now).\n\n**Really**!', 4, 0, 8)).toBe('now)');
  expect(said('Go (now).\n\n**Really**!', 2, 2, 1)).toBe(' (now).\n\n**Really');
  expect(said('Go \\(now\\).\n\nReally!', 3, 0, 9)).toBe('now');
});

test('of several at one place the shortest is chosen', () => {
  const marks = [{ id: 'long', from: 0, to: 10 }, { id: 'short', from: 2, to: 5 }];
  expect([1, 3, 5, 10].map((i) => markAt(marks, i)?.id)).toEqual(['long', 'short', 'long', undefined]);
});

test('a suggestion belongs to the words that were selected for it', () => {
  const text = 'We open on Monday.';
  const asked = askAbout('body', text, { from: 11, to: 18 });
  const same = suggestFor('Monday.', 'Monday.');
  expect(insteadOf(null, asked, text)).toBeNull();
  expect([insteadOf(same, asked, text), suggests(same, asked, text)]).toEqual(['Monday.', false]);
  const other = suggestFor('Monday.', '');
  expect([insteadOf(other, asked, text), suggests(other, asked, text)]).toEqual(['', true]);
  expect([insteadOf(other, null, text), suggests(other, null, text)]).toEqual([null, false]);
  expect(suggests(other, askAbout('body', text, { from: 0, to: 2 }), text)).toBe(false);
  expect(typedWith({ body: ' ', people: [] }, true).body).toBe('Suggested change');
  expect(typedWith({ body: 'Why?', people: [] }, true).body).toBe('Why?');
});

test('a suggestion shows what goes and what comes', () => {
  const said = (a: string, b: string) => suggestedParts(a, b).map((p) => (p.kind == 'same' ? p.text : `${p.kind == 'del' ? '-' : '+'}[${p.text}]`)).join('');
  expect(said('open on Monday at nine', 'open on Tuesday at nine')).toBe('open on -[Monday]+[Tuesday] at nine');
  expect(said('very very good', 'very good')).toBe('very -[very ]good');
  expect(said('Größe 1', 'Großer 1')).toBe('-[Größe]+[Großer] 1');
  expect(said('tea', '')).toBe('-[tea]');
  expect(said('tea', '**tea**')).toBe('-[tea]+[**tea**]');
  expect(said('a 👩‍💻', 'a 👩')).not.toContain('\uFFFD');
});

test('whether a suggestion still fits is said where it can be applied', () => {
  const change = { text: 'x', applied_at: null, fits: false, can_apply: false };
  const t = { ...thread('a', 'tea and cake', 'tea'), place: { text: 'tea', span: { from: 0, to: 3 } } };
  expect(awayText(t, 'draft')).toBe('');
  expect(awayText({ ...t, suggestion: change }, 'draft')).toContain('cannot be applied');
  expect(awayText({ ...t, suggestion: change }, 'published')).toBe('');
  expect(awayText({ ...t, place: undefined, suggestion: { ...change, applied_at: '2030-03-01T09:00:00Z' } }, 'draft')).toBe('');
  expect(awayText({ ...t, place: undefined }, 'draft')).toBe('This text has changed.');
});
