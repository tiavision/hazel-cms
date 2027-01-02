import { describe, expect, test } from 'vitest';
import * as ct from '../src/content-types';

/** As an API client wrote it, with much that the form does not know. */
const definition = {
  label: 'Shows',
  kind: 'collection',
  description: 'What is on',
  title_field: 'title',
  slug_field: 'slug',
  'x-cms-url': '/shows/{slug}',
  list: { columns: ['title', 'venue', 'updated_at'], sort: '-venue' },
  fields: {
    title: { type: 'string', maxLength: 200, required: true, 'x-cms-label': 'Title' },
    slug: { type: 'string' },
    venue: { type: 'string', 'x-cms-search': 3, 'x-cms-index': true },
    state: { type: 'string', enum: ['open', 'sold_out'], 'x-cms-labels': { open: 'Open', sold_out: 'Sold out' } },
    cast: { type: 'array', items: { type: 'string', 'x-cms-relation': 'people' }, maxItems: 9 },
    poster: { type: 'string', 'x-cms-media': 'image/*' },
    parts: { type: 'blocks', blocks: { act: { fields: { name: { type: 'string' } } } } },
    extra: { type: 'object', properties: { a: { type: 'string' } }, required: ['a'] },
  },
};

const info = (def: object = definition, over: Partial<ct.TypeInfo> = {}): ct.TypeInfo =>
  ({ name: 'shows', label: 'Shows', kind: 'collection', public: true, stored: true, definition: def, version: 'v1', entries: 2, schema: {}, ...over });
const field = (form: ct.TypeForm, name: string): ct.TypeField => form.fields.find((f) => f.name == name)!;
const change = (form: ct.TypeForm, name: string, over: Partial<ct.TypeField>): ct.TypeForm => ct.withField(form, { ...field(form, name), ...over });

describe('a content type that is there', () => {
  test('is read in everyday words, and written back as it was', () => {
    const form = ct.typeForm(info());
    expect(form.fields.map((f) => [f.label, f.kind, f.many])).toEqual([
      ['Title', 'short', false], ['Slug', 'slug', false], ['Venue', 'short', false], ['State', 'choice', false], ['Cast', 'relation', true],
      ['Poster', 'media', false], ['Parts', 'blocks', false], ['Extra', 'other', false],
    ]);
    expect(field(form, 'state').choices).toBe('Open\nSold out');
    expect(ct.definitionFrom(form)).toEqual(definition);
    expect(ct.isChanged(form)).toBe(false);
    expect(ct.putBody(form, [])).not.toHaveProperty('migrate');
  });

  test('another label leaves the name in the API', () => {
    const form = change(ct.typeForm(info()), 'venue', { label: 'Place' });
    expect(ct.putBody(form, [])).toEqual({ ...definition, fields: { ...definition.fields, venue: { ...definition.fields.venue, 'x-cms-label': 'Place' } } });
    expect(ct.markOf(form, field(form, 'venue'))).toBe('Changed');
  });

  test('another name in the API takes the content, the title and the list along', () => {
    let form = change(ct.typeForm(info()), 'venue', { name: 'place' });
    form = change(form, 'title', { name: 'name' });
    const body = ct.putBody(form, []);
    expect(body).toMatchObject({ title_field: 'name', list: { columns: ['name', 'place', 'updated_at'], sort: '-place' }, migrate: { rename: { venue: 'place', title: 'name' }, remove: [] } });
    expect(Object.keys(body['fields'] as object).slice(0, 3)).toEqual(['name', 'slug', 'place']);
  });

  test('a removed field goes from the list too, and can come back', () => {
    const form = ct.withoutField(ct.typeForm(info()), 'venue');
    expect(ct.putBody(form, [])).toMatchObject({ list: { columns: ['title', 'updated_at'] }, migrate: { remove: ['venue'] } });
    expect((ct.definitionFrom(form)['list'] as object)).not.toHaveProperty('sort');
    // Its name is not free before it is gone.
    expect(ct.relabelled(form, ct.newField('short'), 'Venue').name).toBe('venue_2');
    expect(ct.markOf(form, ct.withRemovedBack(form).fields.at(-1)!)).toBe('');
  });

  test('choices keep the values they are stored as', () => {
    const form = change(ct.typeForm(info()), 'state', { choices: 'Sold out\nCancelled\nSold out\n' });
    expect(ct.definitionFrom(form)['fields']).toMatchObject({ state: { enum: ['sold_out', 'Cancelled'], 'x-cms-labels': { sold_out: 'Sold out' } } });
  });

  test('of a model file is shown as its schema says', () => {
    const schema = { properties: { title: { type: 'string', 'x-cms-widget': 'text' }, body: { type: 'string', 'x-cms-widget': 'markdown' } }, required: ['title'], 'x-cms-types': { page: { label: 'Page', fields: [] } } };
    const form = ct.typeForm(info(undefined, { definition: null, stored: false, title_field: 'title', schema }));
    expect(form).toMatchObject({ editable: false, pageTypes: ['Page'] });
    expect(form.fields.map(ct.about)).toEqual(['Short text, must be filled in, used as the title', 'Formatted text']);
  });
});

describe('a new content type', () => {
  test('gets names for the API from its labels', () => {
    expect(ct.apiName('Größe (cm)', '_')).toBe('groesse_cm');
    expect(ct.apiName('3. Café & Bar!', '-')).toBe('cafe-bar');
    const form = ct.withLabel(ct.newTypeForm(), 'Média', [{ name: 'media-2' }]);
    expect(form.name).toBe('media-3');
    expect(ct.withLabel(ct.newTypeForm(), '日本', []).name).toBe('type');
    expect(ct.relabelled(form, ct.newField('short'), 'Title').name).toBe('title_2');
  });

  test('a single entry has no web address', () => {
    const one = ct.withKind(ct.newTypeForm(), 'singleton');
    expect(ct.definitionFrom(one)).not.toHaveProperty('slug_field');
    expect(ct.withKind(one, 'tree').fields.map((f) => f.role)).toEqual(['title', 'slug']);
  });

  test('a field says what it misses', () => {
    const form = ct.newTypeForm();
    const named = (kind: ct.Kind) => ct.relabelled(form, ct.newField(kind), 'Kind');
    expect(ct.fieldProblem(form, ct.newField('short'))).toBe('Give it a name.');
    expect(ct.fieldProblem(form, named('choice'))).toBe('Write at least one choice.');
    expect(ct.fieldProblem(form, named('relation'))).toBe('Choose what it links to.');
    expect(ct.fieldProblem(form, { ...named('short'), name: 'A b' })).toContain('starts with a small letter');
    expect(ct.fieldProblem(form, named('short'))).toBe('');
  });
});

describe('the review', () => {
  const details = [{ code: 'field_required', name: 'venue', label: 'venue' }, { code: 'field_removed', name: 'extra', label: 'extra', entries: 2 }, { code: 'news', name: 'x' }, { code: 'field_label', name: 'venue', label: 'venue', from: 'venue' }];
  const body = (errors: object[]) => ({ details, changes: ['', '', 'Something new'], errors });
  const form = ct.withoutField(change(ct.typeForm(info()), 'venue', { required: true }), 'extra');

  test('asks for values, and says what can only be solved elsewhere', () => {
    const r = ct.reviewOf(form, body([
      { path: '/fields/venue', message: '', code: 'no_value', entries: 1 },
      { path: '/fields/poster', message: '', code: 'no_value', entries: 2 },
      { path: '/fields/state', message: 'not one of', code: 'enum', entries: 1 },
    ]))!;
    expect(r.lines).toEqual(['“Venue” must now be filled in', 'Something new', '“Venue” is now called “Venue”']);
    expect(r.losses).toEqual(['“Extra” is removed, with what it holds (2 entries)']);
    expect(r.asks.map((a) => [a.head, a.field.widget])).toEqual([['“Venue” is empty (1 entry)', 'text']]);
    expect(r.stops).toHaveLength(2);
    expect(r.sites).toContain('extra');
    expect(ct.allFilled(r)).toBe(false);
  });

  test('an answer that does not fit stays, with what is wrong', () => {
    const first = ct.answered(ct.reviewOf(form, body([{ path: '/fields/venue', message: '', code: 'no_value', entries: 1 }]))!, 'venue', 'Hall');
    expect(ct.allFilled(first)).toBe(true);
    expect(ct.putBody(form, first.asks)).toMatchObject({ migrate: { remove: ['extra'], fill: { venue: 'Hall' } } });
    const again = ct.reviewOf(form, body([{ path: '/fields/venue', message: 'too short', code: 'minLength', entries: 1 }]), first)!;
    expect(again.asks[0]).toMatchObject({ value: 'Hall', error: 'too short' });
    expect(again.stops).toEqual([]);
  });

  test('a refusal about something else is no review', () => {
    expect(ct.reviewOf(form, { code: 'validation_failed', errors: [{ path: '', message: 'no' }] })).toBeNull();
  });
});
