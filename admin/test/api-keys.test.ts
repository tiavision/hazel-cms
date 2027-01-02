import { describe, expect, test } from 'vitest';
import * as keys from '../src/api-keys';

const models = [
  { name: 'pages', label: 'Pages' },
  { name: 'settings', label: 'Settings', schema: { 'x-cms-comments': false } },
  { name: 'notes', label: 'Notes', personal: true },
  { name: 'wiki', label: 'Wiki', spaces: true },
];

describe('what a key may do', () => {
  test('a new one may do nothing until something is chosen', () => {
    expect(keys.scopesOf(keys.keyForm())).toEqual([]);
  });

  test('the form as scopes', () => {
    let form = keys.keyWith(keys.keyForm(), { published: true, drafts: true, types: true });
    form = keys.keyAt(keys.keyAt(form, 'pages', 'draft'), 'media', 'write');
    expect(keys.scopesOf(form)).toEqual(['read:public', 'read:drafts', 'draft:pages', 'write:media', 'manage:models']);
    expect(keys.scopesOf(keys.keyAt(form, 'pages', ''))).not.toContain('draft:pages');
  });

  test('what was chosen for one collection does not count beside all', () => {
    const form = keys.keyAt(keys.keyWith(keys.keyForm(), { all: 'draft' }), 'pages', 'write');
    expect(keys.scopesOf(form)).toEqual(['draft:*']);
  });

  test('what is kept in spaces cannot be chosen', () => {
    expect(keys.places(models).map((p) => p.name)).toEqual(['pages', 'settings', 'media']);
  });

  test('commenting can be chosen where there are comments', () => {
    const [pages, settings, media] = keys.places(models).map((p) => keys.levels(p.files, p.comments).map((l) => l.value));
    expect(pages).toEqual(['', 'comment', 'draft', 'write']);
    expect([settings, media]).toEqual([['', 'draft', 'write'], ['', 'draft', 'write']]);
    expect(keys.scopesOf(keys.keyAt(keys.keyForm(), 'pages', keys.levelOf('comment')))).toEqual(['comment:pages']);
  });

  test('every scope in words, also of a collection that is gone', () => {
    const labels = { pages: 'Pages' };
    expect(keys.scopeLines(['manage:models', 'write:gone', 'write:pages', 'draft:media', 'read:public'], labels)).toEqual([
      'Read what is published',
      'Add files',
      'Change and publish: gone, Pages',
      'Create and change content types',
    ]);
    expect(keys.scopeLines(['write:*'], labels)).toEqual(['Change and publish all content and files']);
    for (const s of ['read:drafts', 'comment:*', 'comment:pages', 'draft:*', 'draft:pages', 'write:media']) expect(keys.scopeLines([s], labels), s).toHaveLength(1);
  });
});

test('keys that work and revoked ones apart, the newest first', () => {
  const key = (id: string, revoked_at: string | null = null): keys.KeyLike => ({ id, name: id, prefix: 'hazel_x_', scopes: [], created_at: '', revoked_at });
  const all = [key('a'), key('b', '2027-01-01T00:00:00Z'), key('c')];
  expect(keys.keysInOrder(all, false).map((k) => k.id)).toEqual(['c', 'a']);
  expect(keys.keysInOrder(all, true).map((k) => k.id)).toEqual(['b']);
  expect(keys.keyFor({ ...key('a'), user_id: 'u' }, [{ id: 'u', subject: 's', name: 'Ann' }])).toBe('Acts for Ann');
  expect(keys.keyFor({ ...key('a'), user_id: 'u' }, null)).toBe('Acts for one person');
  expect(keys.keyFor(key('a'), null)).toBe('');
});
