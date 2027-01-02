import { expect, test } from 'vitest';
import { aboutEntry, beingNamed, buttonName, deleteQuestion, fieldLabel, mentionedIn, noticeBody, noticeText, noticeTitle, openOn, openText, partsOf, takesComments, threadsOf, unreadCount, withName, writerOf, type Comment, type Notice, type Person, type Thread } from '../src/comments';
import type { ModelLike } from '../src/model';
import { definitionFrom, isChanged, typeForm } from '../src/content-types';
import './texts';

const model = (over: Partial<ModelLike> = {}, schema: object = {}): ModelLike => ({
  name: 'pages', label: 'Pages', kind: 'tree', schema: { properties: { body: { type: 'string', 'x-cms-label': 'Text' } }, ...schema }, ...over,
});
const comment = (over: Partial<Comment> = {}): Comment => ({
  id: 'a', body: 'x', created_by: 'ann', by_name: 'Ann', agent: false, created_at: '2030-03-01T09:00:00Z', edited_at: null, deleted: false, can_edit: false, can_delete: false, mentions: [], ...over,
});
const thread = (over: Partial<Thread> = {}): Thread => ({
  id: 'a', field: null, passage: null, on: 'draft', rev: 1, resolved_at: null, resolved_by: null, resolved_by_name: null, can_resolve: true, can_delete: true, comments: [comment()], ...over,
});
const entry = { id: 'e', locale: 'de', status: 'published', changed: false };

test('only what people can read and write here has comments', () => {
  expect(takesComments(model())).toBe(true);
  expect(takesComments(model({}, { 'x-cms-comments': true }))).toBe(true);
  expect(takesComments(model({}, { 'x-cms-comments': { maxLength: 500 } }))).toBe(true);
  expect(takesComments(model({}, { 'x-cms-comments': false }))).toBe(false);
  expect(takesComments(model({}, { 'x-cms-comments': { pattern: '^1\\.' } }))).toBe(false);
  expect(takesComments(null)).toBe(false);
});

test('a new entry has none; in a shared space it matters who sees one', () => {
  expect(aboutEntry(model(), null, null)).toBeNull();
  expect(aboutEntry(model(), entry, null)).toMatchObject({ model: 'pages', id: 'e', locale: 'de', singleton: false, readers: false, on: 'published' });
  const wiki = model({ spaces: true });
  expect(aboutEntry(wiki, entry, 'team')).toMatchObject({ space: 'team', readers: true, on: 'published' });
  expect(aboutEntry(wiki, { ...entry, changed: true }, 'team')).toMatchObject({ readers: true, on: 'draft' });
  expect(aboutEntry(wiki, { ...entry, status: 'draft' }, 'team')).toMatchObject({ readers: false, on: 'draft' });
  expect(aboutEntry(wiki, entry, 'home')).toMatchObject({ readers: false });
});

test('the threads of a field, and of the page', () => {
  const all = [thread(), thread({ id: 'b', field: 'body' }), thread({ id: 'c', field: 'body', resolved_at: '2030-03-02T09:00:00Z' })];
  expect(threadsOf(all, null, false).map((t) => t.id)).toEqual(['a', 'b']);
  expect(threadsOf(all, 'body', true).map((t) => t.id)).toEqual(['c']);
  expect([openOn(all, 'body'), openOn(all, 'title'), openOn(null, 'body')]).toEqual(['1', '', '']);
  expect([openText([]), openText(all)]).toEqual(['', '2 open comment threads']);
  expect(buttonName(all, 'body', 'Text')).toBe('1 comment thread on Text');
  expect(buttonName(all, 'title', 'Title')).toBe('Comment on Title');
  expect([fieldLabel(model(), 'body'), fieldLabel(model(), 'gone'), fieldLabel(model(), null)]).toEqual(['Text', 'gone', '']);
});

test('who wrote it', () => {
  expect(writerOf(comment())).toBe('Ann');
  expect(writerOf(comment({ by_name: null }))).toBe('ann');
  expect(writerOf(comment({ by_name: null, created_by: 'key:1' }))).toBe('API key');
  expect(writerOf(comment({ by_name: null, created_by: null }))).toBe('Deleted person');
});

test('deleting says what stays', () => {
  const answered = thread({ comments: [comment(), comment({ id: 'b' })] });
  expect(deleteQuestion(answered, answered.comments[0]!)).toContain('The replies stay');
  expect(deleteQuestion(answered, answered.comments[1]!)).not.toContain('replies');
});

test('the switch of a content type keeps how comments look', () => {
  const type = (extra: object) => typeForm({ ...model({ kind: 'collection' }), stored: true, definition: { label: 'Pages', fields: {}, ...extra } });
  const on = type({});
  expect(on.comments).toBe(true);
  expect(definitionFrom(on)).not.toHaveProperty('x-cms-comments');
  const off = { ...on, comments: false };
  expect(isChanged(off)).toBe(true);
  expect(definitionFrom(off)['x-cms-comments']).toBe(false);
  expect(definitionFrom({ ...type({ 'x-cms-comments': false }), comments: true })).not.toHaveProperty('x-cms-comments');
  const sealed = type({ 'x-cms-comments': { pattern: '^1' } });
  expect(definitionFrom(sealed)['x-cms-comments']).toEqual({ pattern: '^1' });
});

test('names in a text', () => {
  const [ana, li] = [{ id: '1', name: 'Ana' }, { id: '2', name: 'Ana Li (HR)' }];
  const named = (text: string, people: Person[]) => partsOf(text, people).filter((p) => p.name).map((p) => p.text);
  expect(partsOf('Hi @Ana, see\nbelow', [ana])).toEqual([{ text: 'Hi ', name: false }, { text: '@Ana', name: true }, { text: ', see\nbelow', name: false }]);
  expect(named('@Ana Li (HR) and @Ana', [ana, li])).toEqual(['@Ana Li (HR)', '@Ana']);
  expect(named('@Anabel @Bob', [ana])).toEqual([]);
  expect([partsOf(null, [ana]), partsOf('@Ana', null)]).toEqual([[], [{ text: '@Ana', name: false }]]);
  // Who was picked and then deleted from the text is not told.
  expect(mentionedIn('@Ana Li (HR)?', [ana, li])).toEqual(['2']);
});

test('which name is being written', () => {
  const at = (text: string, people: Person[] = []) => beingNamed(text, text.length, people);
  expect(at('Hi @')).toEqual({ from: 3, q: '' });
  expect(at('Hi @an')).toEqual({ from: 3, q: 'an' });
  expect(at('(@Ana L')).toEqual({ from: 1, q: 'Ana L' });
  expect([at('ana@example'), at('Hi @ you'), at('@ana\n')]).toEqual([null, null, null]);
  expect(at('@Ana and more', [{ id: '1', name: 'Ana' }])).toBeNull();
  expect(beingNamed('@an you', 3, [])).toEqual({ from: 0, q: 'an' });
  expect(withName('Ask @an now', 4, 7, 'Ana Li')).toEqual({ body: 'Ask @Ana Li now', cursor: 12 });
});

test('what a notification says', () => {
  const n = (over: Partial<Notice> = {}): Notice => ({
    seq: 3, thread: 't', collection: 'pages', space: null, id: 'e', title: 'Plan', field: null, reason: 'mention', count: 1, read: false,
    comment: { body: 'Look', created_by: 'ann', by_name: 'Ann', agent: false, created_at: '2030-03-01T09:00:00Z' }, ...over,
  });
  expect(noticeText(n(), [model()])).toBe('Ann mentioned you');
  expect(noticeText(n({ reason: 'reply', field: 'body', count: 3 }), [model()])).toBe('Ann replied · Text · 2 more comments');
  expect(noticeTitle(n({ title: null }), [model()])).toBe('Pages');
  expect(noticeBody(n(), [model()])).toBe('Look');
  expect(noticeBody(n(), [model({}, { 'x-cms-comments': { pattern: '^1' } })])).toContain('Encrypted');
  expect([unreadCount(null), unreadCount({ unread: 0 }), unreadCount({ unread: 2 }), unreadCount({ unread: 120 })]).toEqual(['', '', '2', '99+']);
});
