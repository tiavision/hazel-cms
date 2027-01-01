import { afterAll, beforeAll, describe, expect, test } from 'vitest';
import * as cms from '../src/model';
import * as words from '../src/words';
import { speak, texts } from './texts';

const kinds = (text: string): string[] => [...text.matchAll(/\{(\w+)\}/g)].map((x) => x[1]!).sort();

test('both languages have the same texts, with the same gaps', () => {
  const [en, de] = [texts('en'), texts('de')];
  expect(Object.keys(de).sort()).toEqual(Object.keys(en).sort());
  for (const [key, text] of Object.entries(en)) expect(kinds(de[key]!), key).toEqual(kinds(text));
});

describe('in German', () => {
  beforeAll(() => speak('de'));
  afterAll(() => speak('en'));

  const failed = (body: object, status = 422) => ({ status, body, detail: 'in English', message: 'in English' });

  test('a field says what is wrong with it, by its code', () => {
    const errors = cms.formErrors(
      failed({
        errors: [
          { path: '/data/title', message: '"" is shorter than 1 character', code: 'minLength' },
          { path: '/data/body', message: '"long" is longer than 200 characters', code: 'maxLength' },
          { path: '/data', message: '"kind" is a required property', code: 'required' },
          { path: '/data/due', message: 'something new', code: 'neverHeardOf' },
          { path: '/data/on', message: 'said by an older server' },
        ],
      }),
      [],
    );
    expect(errors.fields).toEqual({
      title: 'Mindestens 1 Zeichen',
      body: 'Höchstens 200 Zeichen',
      kind: 'Muss ausgefüllt werden',
      due: 'something new',
      on: 'said by an older server',
    });
  });

  test('a failed request, by its code', () => {
    expect(cms.saidError(failed({ code: 'last_admin' }, 409))).toBe('Das CMS hätte dann keinen Administrator mehr.');
    expect(cms.saidError(failed({ code: 'never_heard_of' }, 500))).toBe('in English');
    expect(cms.saidError(null)).toBe('');
  });

  test('dates, sizes and names', () => {
    expect(cms.shortDate('2026-03-05T12:00:00Z')).toMatch(/März|Mär|05\.03/);
    expect(cms.fileSize(1.5 * 1024 * 1024)).toBe('1,5 MB');
    expect(cms.localeName('en')).toBe('Englisch (en)');
    expect(cms.roleName('editor')).toBe('Redakteur');
    expect(cms.roleLabel('viewer')).toBe('die Rolle Leser');
    expect(cms.kindName('tree')).not.toBe('tree');
  });

  test('what the libraries say', () => {
    expect(words.editorText().bold).toBe('Fett');
    expect(words.editorEntries().map((e) => e.label)).toEqual(['Seite verlinken', 'Datei einfügen']);
    const lead = words.leadOf({ '01ABC': { id: '01ABC', collection: 'pages', title: 'Küche', locale: 'de' }, '01GONE': null }, 'team');
    expect(lead('entry:01ABC~kueche#herd')).toEqual({ name: 'Küche', href: '/__hazel__/admin/c/pages/01ABC?locale=de&space=team' });
    expect(lead('entry:01NEW')).toEqual({ name: 'Eine Seite dieses CMS' });
    expect(lead('entry:01GONE')?.href).toBeUndefined();
    expect(lead('entry:01GONE')?.name).toContain('nicht mehr gibt');
    expect(lead('https://beispiel.de')).toBeNull();
    expect(words.sortableText((name) => `${name}!`).handle?.('A')).toBe('A!');
    expect(words.comboboxText('Seiten').count?.(2)).toBe('2 Vorschläge');
  });
});

test('in English, the words of the server and of the libraries', () => {
  expect(cms.saidError({ body: { code: 'last_admin' }, detail: 'its own words', message: '' })).toBe('its own words');
  expect(words.editorText()).toEqual({});
  expect(cms.roleLabel('editor')).toBe('an editor');
  expect(cms.roleLabel(null)).toBe('without a role');
  expect(cms.fileSize(1.5 * 1024 * 1024)).toBe('1.5 MB');
});
