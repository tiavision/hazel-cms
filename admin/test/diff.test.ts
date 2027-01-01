import { expect, test } from 'vitest';
import * as cms from '../src/model';
import { compareFields, compareLines } from '../src/diff';

/** Lines as text: `-`, `+`, a space or `…` before each, changed words in brackets. */
const show = (lines: cms.DiffLine[]) =>
  lines.map((l) => ({ del: '-', add: '+', same: ' ', gap: '…' })[l.kind] + l.parts.map((p) => (p.hit ? `[${p.text}]` : p.text)).join(''));

test('a changed line shows before and after with the changed words marked', () => {
  expect(show(compareLines('one\nthe quick fox jumps\nthree', 'one\nthe slow fox jumps\nthree'))).toEqual([
    ' one', '-the [quick] fox jumps', '+the [slow] fox jumps', ' three',
  ]);
  // Nothing in common: whole lines, no marks.
  expect(show(compareLines('alpha beta', 'something else entirely'))).toEqual(['-alpha beta', '+something else entirely']);
});

test('added and removed lines, empty lines and empty texts', () => {
  expect(show(compareLines('', 'a\n\nb'))).toEqual(['+a', '+', '+b']);
  expect(show(compareLines('a\nb', 'a'))).toEqual([' a', '-b']);
  expect(show(compareLines('a\nb', 'a\n\nb'))).toEqual([' a', '+', ' b']);
  expect(show(compareLines('same', 'same'))).toEqual([' same']);
});

test('long unchanged stretches fold into one line', () => {
  const many = Array.from({ length: 10 }, (_, i) => `l${i}`);
  expect(show(compareLines(many.join('\n'), [...many, 'new'].join('\n')))).toEqual(['…8 unchanged lines', ' l8', ' l9', '+new']);
  const middle = [`x`, ...many, 'y'];
  const after = ['X!', ...many, 'Y!'];
  expect(show(compareLines(middle.join('\n'), after.join('\n')))).toEqual([
    '-x', '+X!', ' l0', ' l1', '…6 unchanged lines', ' l8', ' l9', '-y', '+Y!',
  ]);
});

const model: cms.ModelLike = {
  name: 'pages', label: 'Pages', kind: 'tree', title_field: 'title',
  schema: {
    'x-cms-types': { page: { label: 'Page', fields: [] }, runbook: { label: 'Runbook', fields: ['steps'] } },
    properties: {
      title: { type: 'string', 'x-cms-label': 'Title' },
      done: { type: 'boolean' },
      tags: { type: 'array', items: { type: 'string' } },
      related: { type: 'string', 'x-cms-relation': 'pages' },
      steps: {
        type: 'array', 'x-cms-widget': 'blocks',
        items: { oneOf: [{ type: 'object', title: 'Step', properties: { type: { const: 'step' }, title: { type: 'string' } } }] },
      },
    },
  },
};
const rev = (n: number, data: cms.Draft, more = {}): cms.RevisionFull => ({
  rev: n, created_by: 'a', by_name: 'Ana', created_at: '2026-01-21T10:00:00Z', published: false, current: false, live: false, message: null, data, ...more,
});

test('compareFields lists only what differs, with titles for ids', () => {
  const c = {
    from: rev(1, { title: 'A', tags: ['x', 'y'], related: '1' }, { parent_id: null, type: 'page' }),
    to: rev(2, { title: 'A', tags: ['x', 'z'], related: '2', done: true, steps: [{ type: 'step', title: 'Go' }] }, { parent_id: '3', type: 'runbook' }),
    titles: { '1': 'First', '2': 'Second', '3': 'Guides' },
  };
  const got = Object.fromEntries(compareFields(model, c).map((f) => [f.name, show(f.lines)]));
  expect(got).toEqual({
    parent_id: ['+Guides'],
    type: ['-Page', '+Runbook'],
    done: ['+Yes'],
    tags: [' x', '-y', '+z'],
    related: ['-First', '+Second'],
    steps: ['+[Step]', '+Title: Go'],
  });
  expect(compareFields(model, { ...c, to: c.from })).toEqual([]);
});

test('comparePair reads the URL', () => {
  const list = [5, 4, 2].map((n) => rev(n, {}));
  expect(cms.comparePair('2..5', list)).toEqual({ from: 2, to: 5 });
  expect(cms.comparePair('4', list)).toEqual({ from: 2, to: 4 });
  expect(cms.comparePair('2', list)).toBe(null);
  for (const bad of ['', null, 'x', '1..', '-1', '1..2..3']) expect(cms.comparePair(bad, list)).toBe(null);
  expect(cms.comparePair('5', [])).toBe(null);
  expect(cms.hasOlder(list, 2)).toBe(false);
});

const change = (c: Partial<cms.Change>): cms.Change => ({
  seq: 1, at: '2026-01-21T10:00:00Z', op: 'update', collection: 'pages', id: 'ID', by: 'u1', exists: true, rev: 2, ...c,
});

test('changes read as sentences', () => {
  expect(cms.changeText(change({ by_name: 'Ana' }))).toBe('Ana edited this');
  expect(cms.changeText(change({ op: 'move', path: 'a/b', old_path: 'b', by: 'key:1' }))).toBe('An API key moved this from /b to /a/b');
  expect(cms.changeText(change({ op: 'move', path: 'b', old_path: 'b' }))).toBe('u1 changed its place among its siblings');
  const models = [model, { ...model, name: 'settings', label: 'Settings', kind: 'singleton' }];
  expect(cms.changeTitle(change({ title: 'T' }), models)).toBe('T');
  expect(cms.changeTitle(change({ path: 'a/b' }), models)).toBe('/a/b');
  expect(cms.changeTitle(change({ collection: 'settings' }), models)).toBe('Settings');
  expect(cms.isSingleton(change({ collection: 'settings' }), models)).toBe(true);
  expect(cms.isSingleton(change({}), models)).toBe(false);
  expect(cms.hasDiff(change({}))).toBe(true);
  for (const no of [{ rev: 1 }, { exists: false }, { op: 'publish' }, { op: 'move', path: 'b', old_path: 'b' }]) expect(cms.hasDiff(change(no))).toBe(false);
});

test('changes are grouped by day', () => {
  const now = new Date('2026-01-21T12:00:00');
  const at = (day: number, h: number) => new Date(2026, 0, day, h).toISOString();
  const days = cms.changeDays([change({ at: at(21, 11) }), change({ at: at(21, 1) }), change({ at: at(20, 23) }), change({ at: at(18, 9) })], now);
  expect(days.map((d) => [d.day, d.items.length])).toEqual([['Today', 2], ['Yesterday', 1], ['Sunday, January 18, 2026', 1]]);
});
