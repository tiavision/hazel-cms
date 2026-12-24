import { expect, test } from 'vitest';
import * as wiki from '../src/wiki';

test('paths from URL segments', () => {
  expect(wiki.pathOf('guides', 'setup', undefined, null)).toBe('guides/setup');
  expect(wiki.depth('guides/setup')).toBe(1);
  expect(wiki.ancestors('a/b/c')).toEqual(['a', 'a/b']);
  expect(wiki.titleAt([{ path: 'a', data: { title: 'A' } }], 'a')).toBe('A');
  expect(wiki.titleAt([], 'a/b')).toBe('b');
  expect([wiki.myHref('a/b'), wiki.myHref('')]).toEqual(['/my/a/b', '/my']);
});
