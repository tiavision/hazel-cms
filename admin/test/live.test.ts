import { expect, test } from 'vitest';
import { colorsOf, mergeContent } from '../live/src/index';
import { SharedText } from '../live/src/text';
import { cursorsIn, hereText, livedForm, liveUrl, loadedForm, savedForm, type Content, type ModelLike } from '../src/model';

const model: ModelLike = {
  name: 'pages', label: 'Pages', kind: 'tree', live: true,
  schema: { properties: { title: { type: 'string' }, body: { type: 'string', 'x-cms-widget': 'markdown' }, tags: { type: 'array', items: { type: 'string' } } } },
};
const content = (data: Content['data'], parent = ''): Content => ({ data, parent, type: '' });
const long = (k: string) => k == 'body';
const entry = { id: 'A', rev: 1, status: 'draft', changed: false, updated_at: '', data: { title: 'T', body: 'One two.' } };

/** Two copies of a text that starts as the server makes it: `body` a shared text from the start. */
function pair() {
  const sent: Uint8Array[][] = [[], []];
  const a = new SharedText((u) => sent[0]!.push(u));
  a.write(content({}), content({ title: 'T', tags: ['x'] }));
  const b = new SharedText((u) => sent[1]!.push(u));
  b.apply(a.since(new Uint8Array([0])));
  return { a, b, sync: () => { sent[0]!.splice(0).forEach((u) => b.apply(u)); sent[1]!.splice(0).forEach((u) => a.apply(u)); } };
}

test('copies of a shared text tell each other every edit', () => {
  const { a, b, sync } = pair();
  sync();
  const was = a.content();
  expect(b.content()).toEqual(was);
  a.write(was, content({ title: 'T2', tags: ['x', 'y'] }, 'P'));
  b.write(was, content({ title: 'T', tags: ['x'], size: 5 }));
  sync();
  expect(a.content()).toEqual(content({ title: 'T2', tags: ['x', 'y'], size: 5 }, 'P'));
  expect(b.content()).toEqual(a.content());
  a.write(a.content(), content({ title: 'T2' }));
  sync();
  expect(b.content()).toEqual(content({ title: 'T2' }));
});

test('what was typed while others typed stays, with theirs', () => {
  const merge = (b: string, m: string, t: string) => mergeContent(content({ body: b }), content({ body: m }), content({ body: t }), long).data.body;
  expect(merge('One two.', '1 two.', 'One two. Three.')).toBe('1 two. Three.');
  // one value, changed by both: the one that goes out next
  expect(mergeContent(content({ title: 'T' }), content({ title: 'Mine' }), content({ title: 'Theirs' }), long).data).toEqual({ title: 'Mine' });
  expect(mergeContent(content({ title: 'T' }), content({ title: 'T' }), content({}), long).data).toEqual({});

  const form = { ...savedForm(entry), live: 'here' as const };
  form.draft = { title: 'T', body: 'One two. Me.', summary: '' };
  const url = liveUrl(model, form, 'S');
  expect(url).toBe('/__hazel__/admin/api/collections/pages/entries/A/live?space=S');
  const news = { url, long: ['body'], from: content({ title: 'T', body: 'One two.' }), to: content({ title: 'T2', body: '1 two.' }, 'P') };
  const now = livedForm(form, news, url);
  expect(now.draft).toEqual({ title: 'T2', body: '1 two. Me.', summary: '' });
  expect([now.parent, now.base]).toEqual(['P', form.base]);
  // news of a page that is no longer shown
  expect(livedForm(form, news, 'other')).toBe(form);
});

test('a shared form takes a save as the new base and keeps its draft', () => {
  const form = { ...savedForm(entry), live: 'here' as const };
  form.draft = { title: 'Typed', body: 'One two.' };
  const now = loadedForm(form, { ...entry, rev: 2, data: { title: 'Saved', body: '1 two.' } }, model);
  expect([now.draft, now.base, now.entry?.rev, now.live, now.conflicts]).toEqual([form.draft, { title: 'Saved', body: '1 two.' }, 2, 'here', []]);
});

test('a shared form takes the entry as it is after a change of its content type', () => {
  const form = { ...savedForm({ ...entry, data: { title: 'T', text: 'One.' } }), live: 'here' as const };
  const now = loadedForm(form, { ...entry, rev: form.entry!.rev, data: { title: 'T', body: 'One.' } }, model);
  expect(now.base).toEqual({ title: 'T', body: 'One.' });
});

test('a cursor stays at its words, also when the text is a letter ahead of it', () => {
  const marks = { body: { text: 'One two.', cursors: [{ id: '1', name: 'Ana', color: '#000', from: 4, to: 7 }] } };
  expect(cursorsIn(marks, 'body', 'One two.')).toBe(marks.body.cursors);
  expect(cursorsIn(marks, 'body', 'One and two.')[0]).toMatchObject({ from: 8, to: 11 });
  expect(cursorsIn(marks, 'summary', 'One')).toEqual([]);
});

test('everyone has a color of their own, in every tab', () => {
  const people = Array.from({ length: 8 }, (_, i) => ({ connection: i + 1, id: `u${i % 7}`, name: null }));
  const colors = colorsOf(people);
  expect(new Set(colors.values()).size).toBe(7);
  expect(colors.get(1)).toBe(colors.get(8));
  expect(colorsOf([...people].reverse())).toEqual(new Map([...colors].sort((a, b) => a[0] - b[0])));
});

test('names who else is there', () => {
  const p = (n: number, name: string | null) => ({ connection: n, id: `u${n}`, name });
  expect(hereText({ live: 'here', people: [] })).toBe('');
  expect(hereText({ live: 'here', people: [p(1, 'Ana')] })).toBe('Ana is editing too');
  expect(hereText({ live: 'here', people: [p(1, 'Ana'), p(2, null), p(3, 'Eli')] })).toBe('Ana, u2 and Eli are editing too');
});
