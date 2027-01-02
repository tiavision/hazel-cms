import { expect, test } from 'vitest';
import { aboutEntry, buttonName, deleteQuestion, fieldLabel, openOn, openText, takesComments, threadsOf, writerOf, type Comment, type Thread } from '../src/comments';
import type { ModelLike } from '../src/model';
import { definitionFrom, isChanged, typeForm } from '../src/content-types';
import './texts';

const model = (over: Partial<ModelLike> = {}, schema: object = {}): ModelLike => ({
  name: 'pages', label: 'Pages', kind: 'tree', schema: { properties: { body: { type: 'string', 'x-cms-label': 'Text' } }, ...schema }, ...over,
});
const comment = (over: Partial<Comment> = {}): Comment => ({
  id: 'a', body: 'x', created_by: 'ann', by_name: 'Ann', agent: false, created_at: '2030-03-01T09:00:00Z', edited_at: null, deleted: false, can_edit: false, can_delete: false, ...over,
});
const thread = (over: Partial<Thread> = {}): Thread => ({
  id: 'a', field: null, on: 'draft', rev: 1, resolved_at: null, resolved_by: null, resolved_by_name: null, can_resolve: true, can_delete: true, comments: [comment()], ...over,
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
