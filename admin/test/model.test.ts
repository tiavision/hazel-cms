import { describe, expect, test } from 'vitest';
import * as cms from '../src/model';

const pages: cms.ModelLike = {
  name: 'pages',
  label: 'Pages',
  kind: 'tree',
  title_field: 'title',
  schema: {
    type: 'object',
    required: ['title'],
    properties: {
      title: { type: 'string', minLength: 1, maxLength: 200, 'x-cms-label': 'Title' },
      body: { type: 'string', 'x-cms-widget': 'markdown' },
      tags: { type: 'array', items: { type: 'string', maxLength: 50 } },
      kind: { type: 'string', enum: ['a', 'b'], 'x-cms-labels': { a: 'Article' } },
      count: { type: 'integer', minimum: 0 },
      due: { type: 'string', format: 'date' },
      at: { type: 'string', format: 'date-time' },
      on: { type: 'boolean' },
      home: { type: 'string', 'x-cms-relation': 'pages' },
      extra: { type: 'object' },
    },
  },
};

describe('fields', () => {
  const fields = cms.fieldsOf(pages);
  const byName = Object.fromEntries(fields.map((f) => [f.name, f]));

  test('in model order, with a widget for each type', () => {
    expect(fields.map((f) => [f.name, f.widget])).toEqual([
      ['title', 'text'], ['body', 'markdown'], ['tags', 'tags'], ['kind', 'select'], ['count', 'number'],
      ['due', 'date'], ['at', 'datetime'], ['on', 'toggle'], ['home', 'relation'], ['extra', 'json'],
    ]);
  });

  test('labels, limits and choices from the schema', () => {
    expect(byName.title).toMatchObject({ label: 'Title', required: true, minLength: 1, maxLength: 200 });
    expect(byName.body!.label).toBe('Body');
    expect(byName.tags).toMatchObject({ multiple: true, maxLength: 50 });
    expect(byName.kind!.choices).toEqual([{ value: 'a', label: 'Article' }, { value: 'b', label: 'b' }]);
    expect(byName.count).toMatchObject({ min: 0, step: 1 });
    expect(byName.home!.relation).toBe('pages');
  });

  test('aria-describedby names the help and the error that are shown', () => {
    const f = { ...byName.title!, help: 'Shown in lists' };
    expect(cms.describedBy(f, null)).toBe('cms-title-help');
    expect(cms.describedBy(f, 'Required')).toBe('cms-title-help cms-title-error');
    expect(cms.describedBy(byName.body!, null)).toBeNull();
  });
});

describe('drafts', () => {
  const original = { title: 'A', tags: ['x'], body: 'text' };

  test('empty values count as absent', () => {
    expect(cms.isDirty({ title: 'A', tags: ['x'], body: 'text', summary: '' }, original)).toBe(false);
    expect(cms.isDirty({ ...original, title: 'B' }, original)).toBe(true);
  });

  test('create sends the fields that have a value', () => {
    expect(cms.createData({ title: 'A', summary: '', tags: [] })).toEqual({ title: 'A' });
  });

  test('a patch sends what changed, and null for what was emptied', () => {
    expect(cms.patchData({ title: 'B', tags: ['x'], body: '' }, original)).toEqual({ title: 'B', body: null });
    expect(cms.patchBody({ ...original }, original, 'p1', '')).toEqual({ data: {}, parent_id: 'p1' });
    expect(cms.patchBody({ ...original }, original, '', 'p1')).toEqual({ data: {}, parent_id: null });
  });

  test('tags', () => {
    expect(cms.withTag(['a'], ' b ')).toEqual(['a', 'b']);
    expect(cms.withTag(['a'], 'a')).toEqual(['a']);
    expect(cms.withTag(undefined, '  ')).toEqual([]);
    expect(cms.withoutTag(['a', 'b'], 'a')).toEqual(['b']);
    expect(cms.toggled(['a'], 'b', true)).toEqual(['a', 'b']);
    expect(cms.toggled(['a', 'b'], 'a', false)).toEqual(['b']);
  });

  test('widget values', () => {
    expect(cms.numberValue('', true)).toBe('');
    expect(cms.numberValue('12', true)).toBe(12);
    expect(cms.numberValue('1.5', false)).toBe(1.5);
    expect(cms.parseJson('{"a":1}')).toEqual({ a: 1 });
    expect(cms.parseJson('{oops')).toBe('{oops');
    expect(cms.jsonText(null)).toBe('');
    const local = cms.toLocalInput('2026-01-21T10:30:00Z');
    expect(cms.fromLocalInput(local)).toBe('2026-01-21T10:30:00Z');
    expect(cms.toLocalInput('not a date')).toBe('');
  });
});

describe('sorting', () => {
  test('a column sorts ascending first, then descending', () => {
    expect(cms.nextSort('path', 'title')).toBe('title');
    expect(cms.nextSort('title', 'title')).toBe('-title');
    expect(cms.ariaSort('-title', 'title')).toBe('descending');
    expect(cms.ariaSort('path', 'title')).toBe('none');
  });
});

describe('columns', () => {
  const events = (more: object = {}): cms.ModelLike => ({
    name: 'events', label: 'Events', kind: 'collection', title_field: 'title',
    schema: {
      properties: {
        title: { type: 'string' },
        starts_at: { type: 'string', format: 'date-time', 'x-cms-label': 'Starts at' },
        ends_at: { type: 'string', format: 'date-time' },
        day: { type: 'string', format: 'date' },
      },
      ...more,
    },
  });
  const entry = (data: object): cms.EntryLike => ({ id: 'e1', status: 'draft', changed: false, data: { ...data } });
  const local = (s: string) => cms.fromLocalInput(s);

  test('without columns of its own, a list shows the first date next to the title', () => {
    expect(cms.columnsOf(events()).map((c) => [c.key, c.label, c.sortable])).toEqual([
      ['title', 'Title', true], ['starts_at', 'Starts at', true], ['updated_at', 'Updated', true],
    ]);
    expect(cms.listFields(events())).toBe('title,starts_at');
    const plain = { ...events(), schema: { properties: { title: { type: 'string' } } } };
    expect(cms.columnsOf(plain).map((c) => c.key)).toEqual(['title', 'updated_at']);
    // A date that is the title already is not repeated.
    const log = { ...plain, title_field: null, schema: { properties: { day: { type: 'string', format: 'date' } } } };
    expect(cms.columnsOf(log).map((c) => c.key)).toEqual(['day', 'updated_at']);
  });

  test('columns the model names are kept', () => {
    const own = events({ 'x-cms-list': { columns: ['title', 'day'] } });
    expect(cms.columnsOf(own).map((c) => c.key)).toEqual(['title', 'day']);
  });

  test('dates are written for reading', () => {
    const [, starts, updated] = cms.columnsOf(events());
    const [day] = cms.columnsOf(events({ 'x-cms-list': { columns: ['day'] } }));
    const at = local('2026-12-31T20:00') as string;
    expect(cms.cellText(entry({ starts_at: at }), starts!)).toBe('31 Dec 2026, 20:00');
    expect(cms.cellText({ ...entry({}), updated_at: at }, updated!)).toBe('31 Dec 2026, 20:00');
    expect(cms.cellText(entry({ day: '2026-12-31' }), day!)).toBe('31 Dec 2026');
    expect(cms.cellText(entry({}), starts!)).toBe('—');
    expect(cms.cellText(entry({ starts_at: 'soon' }), starts!)).toBe('soon');
    expect(cms.cellText(entry({ day: 'soon' }), day!)).toBe('soon');
  });
});

describe('errors', () => {
  test('a 422 goes to its fields, a missing required field included', () => {
    const errors = cms.formErrors({
      status: 422,
      message: 'Unprocessable',
      body: {
        errors: [
          { path: '/data', message: '"title" is a required property' },
          { path: '/data/tags/0', message: 'too long' },
          { path: '/data/tags/1', message: 'too long' },
          { path: '/data', message: 'something else' },
          { path: '/parent_id', message: 'no such page' },
        ],
      },
    });
    expect(errors.fields).toEqual({ title: 'Required', tags: 'too long; too long', parent_id: 'no such page' });
    expect(errors.general).toEqual(['something else']);
    expect(cms.errorList(errors, cms.fieldsOf(pages)).map((e) => e.name)).toEqual(['title', 'tags']);
    expect(cms.withoutError(errors, 'title').fields).toEqual({ tags: 'too long; too long', parent_id: 'no such page' });
  });

  test('a 409 is a conflict, not a message', () => {
    const current = { id: 'e1', rev: 3, status: 'draft', changed: false, data: { title: 'Theirs' } };
    const error = { status: 409, message: 'Conflict', body: { code: 'conflict', current } };
    expect(cms.formErrors(error)).toEqual({ fields: {}, general: [] });
    expect(cms.conflictOf(error)).toEqual(current);
    expect(cms.conflictOf({ status: 500, body: null })).toBeNull();
  });

  test('other failures show the server reason', () => {
    expect(cms.formErrors({ status: 403, message: 'Forbidden', detail: 'authors may not publish', body: null }).general).toEqual([
      'authors may not publish',
    ]);
  });
});

describe('the form', () => {
  const saved = { id: 'e1', rev: 2, status: 'draft', changed: false, parent_id: null, data: { title: 'Mine' } };

  /** The form of `saved`, edited. */
  const edited = (data: cms.Draft, from: cms.SavedLike = saved) => ({ ...cms.savedForm(from), draft: { ...cms.draftOf(from), ...data } });
  const names = (f: cms.Form) => f.conflicts.map((c) => c.name);

  test('what someone else saved comes in, and the edits stay', () => {
    const form = edited({ title: 'Edited' });
    const both = cms.loadedForm(form, { ...saved, rev: 3, data: { title: 'Mine', kind: 'a' } }, pages);
    expect([both.draft, names(both), both.entry!.rev, both.arrived]).toEqual([{ title: 'Edited', kind: 'a' }, [], 3, 'added']);
    expect(cms.patchData(both.draft, both.base)).toEqual({ title: 'Edited' });
    // another entry is another form, and an answer older than the form is passed over
    expect(cms.loadedForm(form, { ...saved, id: 'e2' }, pages).draft.title).toBe('Mine');
    expect(cms.loadedForm(both, saved, pages)).toBe(both);
  });

  test('the content type changed: edits follow a renamed field, and go with a removed one', () => {
    const from = { ...saved, data: { title: 'T', text: 'Hello', note: 'n', kind: 'a' } };
    // `text` is `body` now and `note` is gone, in the same revision
    const now = { ...from, data: { title: 'T', body: 'Hello', kind: 'a' } };
    const form = cms.loadedForm(edited({ text: 'Hello you', note: 'mine', kind: 'b' }, from), now, pages);
    expect([form.draft, form.base, names(form)]).toEqual([{ title: 'T', body: 'Hello you', kind: 'b' }, now.data, []]);
    expect(cms.loadedForm(form, now, pages)).toBe(form);
    // also when someone else has saved since
    const later = cms.loadedForm(edited({ text: 'Hello you', note: 'mine' }, from), { ...now, rev: 3 }, pages);
    expect([later.draft, names(later)]).toEqual([{ title: 'T', body: 'Hello you', kind: 'a' }, []]);
    // what was typed into an empty field that is gone is not sent
    expect(cms.typedForm(edited({ nowhere: 'x' }), pages).draft).toEqual({ title: 'Mine' });
  });

  test('a field someone else emptied goes, and one they left stays emptied', () => {
    const from = { ...saved, data: { title: 'T', kind: 'a', tags: ['x'] } };
    const form = cms.loadedForm(edited({ kind: '' }, from), { ...from, rev: 3, data: { title: 'T', kind: 'a' } }, pages);
    expect(cms.createData(form.draft)).toEqual({ title: 'T' });
    expect(names(form)).toEqual([]);
  });

  test('a long text is merged by its words', () => {
    const from = { ...saved, data: { title: 'T', body: 'One two.\n\nThree four.' } };
    const form = cms.loadedForm(edited({ body: 'One 2.\n\nThree four.' }, from), { ...from, rev: 3, data: { title: 'T', body: 'One two.\n\nThree 4.' } }, pages);
    expect([form.draft['body'], names(form)]).toEqual(['One 2.\n\nThree 4.', []]);
  });

  test('what both changed differently is for the person to settle', () => {
    const form = cms.loadedForm(edited({ title: 'Ours', kind: 'b' }), { ...saved, rev: 5, data: { title: 'Theirs' } }, pages);
    expect([names(form), form.draft.title]).toEqual([['title'], 'Ours']);
    expect(cms.clashLines(form, pages)).toEqual([{ name: 'title', label: 'Title', text: 'yours is in the form. Theirs: Theirs' }]);
    // it stays open over a later save by someone else, unless that settles it
    expect(names(cms.loadedForm(form, { ...saved, rev: 6, data: { title: 'Theirs', tags: ['x'] } }, pages))).toEqual(['title']);
    expect(names(cms.loadedForm(form, { ...saved, rev: 6, data: { title: 'Ours' } }, pages))).toEqual([]);
    expect(cms.patchData(cms.keptForm(form).draft, form.base)).toEqual({ title: 'Ours', kind: 'b' });
    expect(cms.yieldedForm(form).draft).toEqual({ title: 'Theirs', kind: 'b' });
  });

  test('a refused request brings their version in', () => {
    const body = { current: { ...saved, rev: 5, parent_id: 'p2', data: { title: 'Mine' } } };
    const form = cms.refusedForm({ ...edited({}), parent: 'p1' }, { status: 409, body }, pages);
    expect([names(form), form.arrived, form.parent]).toEqual([['parent_id'], 'again', 'p1']);
    expect(cms.yieldedForm(form).parent).toBe('p2');
    expect(cms.refusedForm(form, { status: 500, body: null }, pages)).toBe(form);
  });

  test('after a save, what was typed meanwhile is still an edit', () => {
    const sent = edited({ title: 'Sent', body: '[[Page]]' });
    const form = { ...sent, draft: { ...sent.draft, title: 'Sent, typing' } };
    // the server made a link of the title in brackets
    const after = cms.sentForm(form, { sent, merged: false, entry: { ...saved, rev: 3, data: { title: 'Sent', body: '[Page](entry:X)' } } }, pages);
    expect(cms.patchData(after.draft, after.base)).toEqual({ title: 'Sent, typing' });
    expect([after.draft['body'], after.arrived]).toEqual(['[Page](entry:X)', '']);
    // what someone else had saved first is in the entry, and not an edit here
    const joined = cms.sentForm(sent, { sent, merged: true, entry: { ...saved, rev: 4, data: { ...sent.draft, title: 'Sent', kind: 'a' } } }, pages);
    expect([joined.draft['kind'], cms.formDirty(joined), joined.arrived]).toEqual(['a', false, 'added']);
  });

  test('moving a page is a change', () => {
    const form = { ...cms.savedForm(saved), parent: 'p1' };
    expect(cms.formDirty(form)).toBe(true);
  });
});

describe('history', () => {
  const r = { rev: 2, created_by: 'key:01ABC', by_name: null, created_at: '2026-01-21T10:00:00Z', published: true, current: false, live: false, message: null };

  test('who and which', () => {
    expect(cms.authorOf(r)).toBe('API key');
    expect(cms.authorOf({ ...r, by_name: 'Ana' })).toBe('Ana');
    expect(cms.revisionTags(r)).toEqual(['Was published']);
    expect(cms.revisionTags({ ...r, current: true, live: true })).toEqual(['Current draft', 'Live']);
  });

  test('old values as text', () => {
    const [title, , tags, kind, , , , on, home] = cms.fieldsOf(pages);
    expect(cms.valueText(title!, 'x'.repeat(400)).length).toBe(301);
    expect(cms.valueText(tags!, ['a', 'b'])).toBe('a, b');
    expect(cms.valueText(kind!, 'a')).toBe('Article');
    expect(cms.valueText(on!, false)).toBe('No');
    expect(cms.valueText(home!, 'e1', { e1: 'Home' })).toBe('Home');
    expect(cms.valueText(title!, undefined)).toBe('—');
  });

  test('a publish keeps what was typed meanwhile', () => {
    const form = cms.savedForm({ id: 'e1', rev: 2, status: 'draft', changed: false, data: { title: 'A' } });
    form.draft = { title: 'A, typing' };
    const after = cms.restatedForm(form, { id: 'e1', rev: 2, status: 'published', changed: false, data: { title: 'A' } }, pages);
    expect([after.entry!.status, after.draft.title, cms.formDirty(after)]).toEqual(['published', 'A, typing', true]);
  });

  test('after Publish: saved edits are the new base, and a failed publish is marked until the next save', () => {
    const form = cms.savedForm({ id: 'e1', rev: 2, status: 'draft', changed: false, data: { title: 'A' } });
    form.draft = { title: 'B' };
    const entry = { id: 'e1', rev: 3, status: 'draft', changed: false, data: { title: 'B' } };
    const half = cms.publishedForm(form, { entry, sent: form, merged: false, saved: true, published: false }, pages);
    expect([cms.formDirty(half), half.entry!.rev, half.unpublished]).toEqual([false, 3, true]);
    expect(cms.savedForm(entry).unpublished).toBeUndefined();
    const sent = cms.copyOf(half);
    half.draft = { title: 'B, typing' };
    const done = cms.publishedForm(half, { entry: { ...entry, status: 'published' }, sent, merged: false, saved: false, published: true }, pages);
    expect([done.entry!.status, done.draft.title, done.unpublished]).toEqual(['published', 'B, typing', false]);
  });
});

describe('media', () => {
  const img = { id: 'M1', filename: 'a b.png', mime_type: 'image/png', size: 2048, alt: 'A [dot]', url: '/cms/media/M1/a%20b.png', created_at: '' };
  const pdf = { ...img, id: 'M2', filename: 'Spec.pdf', mime_type: 'application/pdf', alt: '', url: '/media/M2/Spec.pdf' };

  test('fields with x-cms-media use the media widget', () => {
    const [cover, files] = cms.fieldsOf({
      name: 'posts', label: 'Posts', kind: 'collection',
      schema: { properties: { cover: { type: 'string', 'x-cms-media': 'image/*' }, files: { type: 'array', items: { type: 'string', 'x-cms-media': 'application/pdf' } } } },
    });
    expect([cover.widget, cover.media, cover.multiple]).toEqual(['media', 'image/*', false]);
    expect([files.widget, files.media, files.multiple]).toEqual(['media', 'application/pdf', true]);
  });

  test('accept patterns', () => {
    expect(cms.mediaType('image/*')).toBe('image');
    expect(cms.mediaType('application/pdf')).toBe('application/pdf');
    expect(cms.mediaType('image/*, application/pdf')).toBeNull();
    expect(cms.accepts('image/*, application/pdf', 'application/pdf')).toBe(true);
    expect(cms.accepts('image/*', 'application/pdf')).toBe(false);
    expect(cms.accepts('', 'text/plain')).toBe(true);
  });

  test('markdown for an image or a file', () => {
    expect(cms.mediaMarkdown(img)).toBe('![A \\[dot\\]](/cms/media/M1/a%20b.png)');
    expect(cms.mediaMarkdown(pdf)).toBe('[Spec.pdf](/media/M2/Spec.pdf)');
    expect(cms.fileKind(pdf)).toBe('PDF');
    expect(cms.fileKind({ mime_type: 'image/svg+xml', filename: 'x.svg' })).toBe('SVG');
    expect(cms.fileSize(2048)).toBe('2 KB');
  });

  test('choosing media for a field', () => {
    const one = { field: 'cover', into: 'field' as const, accept: 'image/*', multiple: false };
    const many = { ...one, field: 'files', multiple: true };
    expect(cms.draftWithMedia({ cover: 'M0' }, one, 'M1')).toEqual({ cover: 'M1' });
    expect(cms.draftWithMedia({ files: ['M0'] }, many, 'M1')).toEqual({ files: ['M0', 'M1'] });
    expect(cms.draftWithMedia({ cover: 'M0' }, { ...one, into: 'markdown' }, 'M1')).toEqual({ cover: 'M0' });
    expect(cms.withoutMedia(['M0', 'M1'], 'M0', true)).toEqual(['M1']);
    expect(cms.withoutMedia('M0', 'M0', false)).toBeNull();
    expect(cms.usesOf({ code: 'media_in_use', uses: [{ collection: 'posts', id: 'E', published: true }] })).toHaveLength(1);
  });
});

describe('webhooks', () => {
  test('a new webhook hears what a static site rebuilds on', () => {
    const f = cms.webhookForm(null);
    expect(f.ops).toEqual(['publish', 'unpublish', 'delete', 'model']);
    expect(f.collections).toEqual([]);
    expect(cms.webhookBody(f)).toEqual({ name: '', url: '', collections: [], ops: ['publish', 'unpublish', 'delete', 'model'], drafts: false, active: true });
  });

  test('ticking keeps the listed order', () => {
    expect(cms.toggledIn(['delete'], 'publish', true, cms.WEBHOOK_OP_NAMES)).toEqual(['publish', 'delete']);
    expect(cms.toggledIn(['publish', 'delete'], 'publish', false, cms.WEBHOOK_OP_NAMES)).toEqual(['delete']);
  });

  test('summary and delivery status', () => {
    const w = { name: 'n', url: 'u', collections: ['pages'], ops: ['unpublish', 'publish'], drafts: true, active: true };
    expect(cms.webhookSummary(w, { pages: 'Pages' })).toBe('Publish, unpublish · Pages · drafts too');
    expect(cms.webhookSummary({ ...w, ops: [], collections: [], drafts: false })).toBe('Every change · all collections');
    expect(cms.deliveryStatus({ status: 'pending', attempts: 2 })).toEqual({ label: 'Retrying (2 of 5 failed)', tone: 'warning' });
    expect(cms.deliveryStatus({ status: 'failed', attempts: 5 }).tone).toBe('danger');
    expect(cms.deliveryWhat({ event_count: 0, payload: { test: true } })).toBe('Test');
    expect(cms.deliveryWhat({ event_count: 3, payload: {} })).toBe('3 events');
  });
});

describe('page tree', () => {
  const node = (id: string, parent: string | null, depth: number, children = 0) =>
    ({ id, parent_id: parent, title: id.toUpperCase(), slug: id, path: id, position: 'a', depth, children, status: 'draft', published: false });
  const items = [node('a', null, 1, 2), node('b', 'a', 2, 1), node('c', 'b', 3), node('d', 'a', 2), node('e', null, 1)];

  test('hides the pages below a closed one', () => {
    expect(cms.treeRows(items, []).map((r) => r.node.id)).toEqual(['a', 'b', 'c', 'd', 'e']);
    expect(cms.treeRows(items, ['b']).map((r) => r.node.id)).toEqual(['a', 'b', 'd', 'e']);
    expect(cms.treeRows(items, ['a']).map((r) => r.node.id)).toEqual(['a', 'e']);
    expect(cms.flipped(cms.flipped([], 'a'), 'a')).toEqual([]);
    expect(cms.allClosed(items)).toEqual(['a', 'b']);
  });

  test('offers every parent but the page and those below it', () => {
    expect(cms.moveParents(items, 'b').map((c) => c.value)).toEqual(['', 'a', 'd', 'e']);
    expect(cms.movePlaces(items, 'd', 'a').map((c) => c.value)).toEqual(['', 'b']);
    expect(cms.movePlan(items, items[3]!)).toEqual({ id: 'd', title: 'D', parent: 'a', after: 'b' });
  });

  test('writes link labels safely', () => {
    expect(cms.entryLink({ id: 'X', title: 'A [b]' })).toBe('[A \\[b\\]](entry:X)');
  });
});

describe('page types', () => {
  const typed: cms.ModelLike = {
    name: 'docs',
    label: 'Docs',
    kind: 'tree',
    title_field: 'title',
    schema: {
      type: 'object',
      required: ['title'],
      properties: { title: { type: 'string' }, body: { type: 'string' }, owner: { type: 'string' } },
      'x-cms-types': {
        page: { label: 'Page', fields: [] },
        runbook: { label: 'Runbook', fields: ['owner'], required: ['owner'], children: ['runbook'] },
      },
      'x-cms-default-type': 'page',
    },
  };

  test('types and their fields', () => {
    expect(cms.typesOf(typed).map((t) => t.name)).toEqual(['page', 'runbook']);
    expect(cms.hasTypes(pages)).toBe(false);
    expect(cms.newType(typed)).toBe('page');
    expect(cms.newType(typed, 'runbook')).toBe('runbook');
    expect(cms.newType(typed, 'nope')).toBe('page');
    expect(cms.fieldsFor(typed, 'page').map((f) => f.name)).toEqual(['title', 'body']);
    const rb = cms.fieldsFor(typed, 'runbook');
    expect(rb.map((f) => f.name)).toEqual(['title', 'body', 'owner']);
    expect(rb.find((f) => f.name == 'owner')?.required).toBe(true);
    expect(cms.childType(cms.typesOf(typed), 'runbook')).toBe('runbook');
    expect(cms.childType(cms.typesOf(typed), 'page')).toBe('');
  });

  test('saving sends the type and only its fields', () => {
    const form = { ...cms.newForm(null, 'page'), draft: { title: 'A', owner: 'ops' } };
    expect(cms.typedForm(form, typed).draft).toEqual({ title: 'A' });
    const saved = cms.savedForm({ id: '1', rev: 1, status: 'draft', changed: false, type: 'page', data: { title: 'A' } });
    expect(cms.formDirty(saved)).toBe(false);
    const changed = { ...saved, type: 'runbook' };
    expect(cms.formDirty(changed)).toBe(true);
    expect(cms.patchBody(changed.draft, changed.base, '', '', changed.type, changed.baseType)).toEqual({ data: {}, type: 'runbook' });
  });

  test('a new page starts from a template, and keeps what was typed', () => {
    const model = { ...typed, slug_field: 'slug' };
    const template = (type: string, data: object) =>
      ({ id: 't', rev: 1, status: 'draft', changed: false, type, parent_id: 'templates', data: { title: 'T', slug: 't', ...data } }) as cms.SavedLike;
    const blank = { ...cms.newForm('p', 'page'), draft: { title: 'Mine' } };
    const a = cms.startedForm(blank, template('runbook', { owner: 'ops', body: 'Steps' }), model);
    expect(a).toMatchObject({ entry: null, parent: 'p', type: 'runbook', draft: { title: 'Mine', owner: 'ops', body: 'Steps' } });
    expect(a.draft).not.toHaveProperty('slug');
    // Another template replaces the first one's values, not the person's.
    const edited = { ...a, draft: { ...a.draft, body: 'My steps' } };
    const b = cms.startedForm(edited, template('page', { body: 'Notes' }), model);
    expect(b.type).toBe('page');
    expect(b.draft).toEqual({ title: 'Mine', body: 'My steps' });
    // Back to a blank page.
    expect(cms.startedForm(a, null, model, 'page')).toMatchObject({ type: 'page', draft: { title: 'Mine' }, base: {} });
    // Nothing typed yet: nothing to lose by leaving.
    expect(cms.formDirty(cms.startedForm(cms.newForm('p', 'page'), template('page', { body: 'Notes' }), model))).toBe(false);
  });

  test('templates are named by path, in trees only', () => {
    const at = (kind: string, schema: object) => cms.templatesPath({ name: 'm', label: 'M', kind, schema: { ...schema } });
    expect(at('tree', { 'x-cms-templates': '/team/templates/' })).toBe('team/templates');
    expect(at('tree', {})).toBe('');
    expect(at('collection', { 'x-cms-templates': '/templates' })).toBe('');
  });

  test('type and parent errors land on their fields', () => {
    const e = cms.formErrors({ status: 422, body: { errors: [{ path: '/type', message: 'no' }, { path: '/parent_id', message: 'not here' }] }, message: '' });
    expect(e.fields).toEqual({ type: 'no', parent_id: 'not here' });
    expect(cms.errorText({ body: { errors: [{ message: 'a' }, { message: 'b' }] }, message: 'x' })).toBe('a; b');
  });
});

describe('languages', () => {
  const docs = { name: 'docs', label: 'Docs', kind: 'tree', localized: true, locales: ['en', 'de'], schema: {} };
  const notes = { name: 'notes', label: 'Notes', kind: 'collection', locales: [], schema: {} };

  test('a page works in the wanted language when the model has it, else the default', () => {
    expect(cms.localeOf(docs, 'de')).toBe('de');
    expect(cms.localeOf(docs, 'fr')).toBe('en');
    expect(cms.localeOf(docs, null)).toBe('en');
    expect(cms.localeOf(notes, 'de')).toBe('');
    expect(cms.pageQuery(docs, 'de')).toBe('?locale=de');
    expect(cms.pageQuery(docs, 'en')).toBe('');
  });

  test('a badge per language, missing ones too', () => {
    const chips = cms.localeChips(docs, [{ locale: 'en', status: 'published', changed: true }], 'de');
    expect(chips.map((c) => [c.label, c.tone, c.missing, c.current])).toEqual([
      ['EN · Changed', 'warning', false, false],
      ['DE · Missing', 'danger', true, true],
    ]);
  });

  test('a 404 not_translated names the languages the entry has', () => {
    expect(cms.notTranslated({ status: 404, body: { code: 'not_translated', locales: ['en'] } })).toEqual(['en']);
    expect(cms.notTranslated({ status: 404, body: { code: 'not_found' } })).toBeNull();
    expect(cms.notTranslated(null)).toBeNull();
  });

  test('a shared field says that it is the same in every language', () => {
    const schema = { type: 'object', properties: { title: { type: 'string' }, owner: { type: 'string', 'x-cms-localized': false } } };
    const [title, owner] = cms.fieldsOf({ ...docs, schema });
    expect(title.help).toBeNull();
    expect(owner.help).toMatch(/same in every language/);
    expect(cms.fieldsOf({ ...notes, schema })[1].help).toBeNull();
  });
});

describe('blocks', () => {
  const model: cms.ModelLike = {
    name: 'pages', label: 'Pages', kind: 'collection',
    schema: {
      properties: {
        steps: {
          type: 'array', 'x-cms-widget': 'blocks', 'x-cms-label': 'Steps',
          items: { oneOf: [
            { title: 'Command', type: 'object', required: ['type', 'command'], properties: { type: { const: 'command' }, command: { type: 'string', 'x-cms-widget': 'textarea' }, shot: { type: 'string', 'x-cms-media': 'image/*' } } },
            { title: 'Note', type: 'object', required: ['type'], properties: { type: { const: 'note' }, body: { type: 'string', 'x-cms-widget': 'markdown' }, page: { type: 'string', 'x-cms-relation': 'pages' } } },
          ] },
        },
      },
    },
  };
  const field = cms.fieldsOf(model)[0]!;

  test('reads the kinds and their fields', () => {
    expect(field.widget).toBe('blocks');
    expect(field.blocks.map((b) => [b.name, b.label, b.fields.map((f) => [f.name, f.widget, f.required])])).toEqual([
      ['command', 'Command', [['command', 'textarea', true], ['shot', 'media', false]]],
      ['note', 'Note', [['body', 'markdown', false], ['page', 'relation', false]]],
    ]);
    expect(cms.hasMarkdown(model)).toBe(true);
  });

  test('edits, adds, removes and moves items, and keeps row keys with them', () => {
    const v = [{ type: 'command', command: 'ls' }, { type: 'note', body: 'Hi' }];
    expect(cms.blockSet(v, 'steps.0.command', 'pwd')[0]).toEqual({ type: 'command', command: 'pwd' });
    expect(cms.blockSet(v, 'steps.1.body', '')[1]).toEqual({ type: 'note' });
    expect(cms.blockAdded(v, 'note')[2]).toEqual({ type: 'note' });
    expect(cms.blockRemoved(v, 0)).toEqual([v[1]]);
    expect(cms.blockMoved(v, { from: 1, to: 0 })).toEqual([v[1], v[0]]);
    expect(cms.keysMoved([], 2, { from: 1, to: 0 })).toEqual(['i1', 'i0']);
    expect(cms.keysRemoved(['a', 'b', 'c'], 3, 1)).toEqual(['a', 'c']);
    const rows = cms.blockRows(field, v, ['x']);
    expect(rows.map((r) => [r.key, r.name, r.summary])).toEqual([['x', 'Command 1', 'ls'], ['i1', 'Note 2', 'Hi']]);
    expect(cms.blockFields(field, rows[1]!).map((f) => f.name)).toEqual(['steps.1.body', 'steps.1.page']);
  });

  test('places errors on item fields and lists them in the summary', () => {
    const errors = cms.formErrors({ status: 422, message: '', body: { errors: [
      { path: '/data/steps/0/command', message: 'too long' },
      { path: '/data/steps/1', message: '"command" is a required property' },
      { path: '/data/steps/2/type', message: 'not one of' },
    ] } }, ['steps']);
    expect(errors.fields).toEqual({ 'steps.0.command': 'too long', 'steps.1.command': 'Required', 'steps.2.type': 'not one of' });
    expect(cms.errorList(errors, [field]).map((e) => e.label)).toEqual(['Steps 1 › Command', 'Steps 2 › Command', 'Steps 3 › type']);
    expect(cms.withoutError(errors, 'steps').fields).toEqual({});
  });

  test('finds media and relations in items', () => {
    const draft = { steps: [{ type: 'command', command: 'x', shot: 'm1' }, { type: 'note', page: 'p1' }] };
    expect(cms.mediaIdsOf([field], draft)).toEqual(['m1']);
    const body = { name: 'body', widget: 'markdown' } as (typeof field);
    expect(cms.linkedIdsOf([field, body], draft)).toBe('');
    expect(cms.linkedIdsOf([field, body], { body: '[b](entry:01B~b) [a](entry:01A#x) [b](entry:01B) [c](https://c.test)' })).toBe('01A,01B');
    expect(cms.refTargets(model, [model], draft, null)).toEqual([{ collection: 'pages', titleField: null, ids: ['p1'] }]);
    const pick = { field: 'steps.0.shot', into: 'field' as const, accept: 'image/*', multiple: false };
    expect((cms.draftWithMedia(draft, pick, 'm2')['steps'] as { shot: string }[])[0]!.shot).toBe('m2');
  });
});

describe('page tree drag and drop', () => {
  const node = (id: string, parent: string | null, type = 'page') =>
    ({ id, parent_id: parent, title: id.toUpperCase(), slug: id, path: id, position: '', depth: 1, children: 0, status: 'draft', published: false, type });
  const items = [node('a', null, 'section'), node('a1', 'a'), node('a2', 'a', 'runbook'), node('b', null), node('r', null, 'runbook')];
  const types = [
    { name: 'section', label: 'Section', fields: [], required: [], children: ['page'] },
    { name: 'page', label: 'Page', fields: [], required: [], children: null },
    { name: 'runbook', label: 'Runbook', fields: [], required: [], children: ['runbook'] },
  ];

  test('groups, reorders and drops', () => {
    expect(cms.treeChildren(items, 'a').map((n) => n.id)).toEqual(['a1', 'a2']);
    expect(cms.reorderPlan(items, 'a', { key: 'a2', after: null })).toEqual({ id: 'a2', title: 'A2', parent: 'a', after: '' });
    expect(cms.dropPlan(items, 'b', 'a')).toEqual({ id: 'b', title: 'B', parent: 'a', after: 'a2' });
    expect(cms.dropPlan(items, 'a1', '')).toEqual({ id: 'a1', title: 'A1', parent: '', after: 'r' });
  });

  test('refuses itself, its own subtree, its parent and types the target does not take', () => {
    expect(cms.dropRefused(items, 'a', 'a1', types)).toBe(true);
    expect(cms.dropRefused(items, 'a1', 'a', types)).toBe(true);
    expect(cms.dropRefused(items, 'b', 'a', types)).toBe(false);
    expect(cms.dropRefused(items, 'r', 'a', types)).toBe(true);
    expect(cms.dropRefused(items, 'b', 'r', types)).toBe(true);
    expect(cms.dropRefused(items, 'a2', 'r', types)).toBe(false);
    expect(cms.dropRefused(items, 'a1', '', types, ['section'])).toBe(true);
    expect(cms.dropRefused(items, 'a1', '', types)).toBe(false);
  });
});

describe('scheduling', () => {
  test('what a version has scheduled, as lines', () => {
    const e = { id: 'a', status: 'draft', changed: false, data: {}, publish_at: '2030-01-01T09:00:00.000Z', unpublish_at: null };
    const lines = cms.scheduleLines(e);
    expect(lines).toHaveLength(1);
    expect(lines[0]).toMatch(/^Publishes /);
    expect(cms.scheduleLines(null)).toEqual([]);
    expect(cms.scheduleForm(e).unpublishAt).toBe('');
    expect(cms.scheduleForm(e).publishAt).toBe(cms.toLocalInput('2030-01-01T09:00:00.000Z'));
  });
});

describe('personal collections', () => {
  const m = (name: string, personal: boolean, kind = 'tree') => ({ name, label: name, kind, personal, schema: {} });
  const all = [m('pages', false), m('notes', true), m('settings', false, 'singleton')];

  test('a shared page links to shared collections only', () => {
    expect(cms.linkCollections(all[0], all)).toBe('pages');
    expect(cms.linkCollections(all[1], all)).toBeNull();
    expect(cms.linkCollections(all[0], [all[0]!])).toBeNull();
  });
});

describe('users', () => {
  const u = (id: string, name: string | null, role: string | null, email: string | null = null) => ({ id, subject: `s-${id}`, name, email, role });

  test('people without a role come first, then by name', () => {
    const list = [u('1', 'Zoe', 'admin'), u('2', 'bea', 'editor'), u('3', 'Max', null), u('4', null, null, 'al@example.com')];
    expect(cms.usersInOrder(list).map((x) => x.id)).toEqual(['4', '3', '2', '1']);
    expect(cms.usersInOrder(null)).toEqual([]);
  });

  test('names, roles and the select', () => {
    expect(cms.userName(u('1', null, null, 'al@example.com'))).toBe('al@example.com');
    expect(cms.userName(u('1', null, null))).toBe('s-1');
    expect(cms.roleLabel('editor')).toBe('an editor');
    expect(cms.roleLabel('viewer')).toBe('a viewer');
    expect(cms.roleLabel(null)).toBe('without a role');
    expect(cms.roleOrNull('')).toBeNull();
    expect(cms.roleOrNull('author')).toBe('author');
    expect(cms.roleOrNull('viewer')).toBe('viewer');
    expect(cms.roleOrNull('owner')).toBeNull();
  });

  test('who may write and publish', () => {
    const can = (role: string | null) => [cms.canWrite({ role }), cms.canPublish({ role })];
    expect(['admin', 'editor', 'author', 'viewer'].map(can)).toEqual([[true, true], [true, true], [true, false], [false, false]]);
  });
});

test('after "Create and publish", the entry\'s own page', () => {
  expect(cms.createdUrl('pages', false, { entry: { id: 'X' }, published: true }, '')).toBe('/c/pages/X');
  expect(cms.createdUrl('pages', false, { entry: { id: 'X' }, published: false }, '?locale=de')).toBe('/c/pages/X?locale=de&unpublished=1');
  expect(cms.createdUrl('settings', true, { entry: { id: 'X' }, published: false }, '')).toBe('/s/settings?unpublished=1');
});

test('collections kept in spaces', () => {
  const pages = { name: 'pages', label: 'Pages', kind: 'tree', schema: {} };
  const wiki = { ...pages, name: 'wiki', spaces: true };
  const notes = { ...pages, name: 'notes', personal: true };
  const all = [pages, wiki, notes];
  expect(all.map((m: cms.ModelLike) => cms.isKept(m))).toEqual([false, true, true]);
  expect(cms.spaceModels(all)).toEqual([wiki]);
  expect(cms.linkCollections(pages, all)).toBe('pages');
  expect(cms.linkCollections(wiki, all)).toBeNull();
  expect(cms.openCollections([wiki])).toBeNull();
  expect([cms.spaceFor(all, 'wiki', 's1'), cms.spaceFor(all, 'pages', 's1'), cms.spaceFor(all, 'wiki', null)]).toEqual(['s1', '', '']);
  expect(cms.pageQuery(wiki, null, 's1')).toBe('?space=s1');
  expect(cms.createdUrl('wiki', false, { entry: { id: 'X' }, published: true }, cms.pageQuery(wiki, null, 's1'))).toBe('/c/wiki/X?space=s1');
});

test('who may change what in a space', () => {
  const wiki = { name: 'wiki', label: 'Wiki', kind: 'tree', spaces: true, schema: {} };
  const spaces = ['owner', 'editor', 'viewer'].map((role) => ({ id: role, name: role, personal: false, role }));
  const viewer = { role: 'viewer' };
  const may = (space: string | null, me: { role: string | null } = viewer) => cms.canEdit(me, wiki, spaces, space);
  expect(['owner', 'editor', 'viewer', 'other'].map((s) => may(s))).toEqual([true, true, false, false]);
  expect(may('viewer', { role: 'admin' })).toBe(false);
  expect(may(null)).toBe(true);
  expect(may(null, { role: null })).toBe(false);
  expect(cms.canEdit(viewer, { ...wiki, spaces: false }, spaces, null)).toBe(false);
  const file = { id: 'm', filename: 'a.png', mime_type: 'image/png', size: 1, alt: '', url: '', created_at: '' };
  expect([null, 'home', 'editor', 'viewer'].map((space) => cms.canEditMedia(viewer, { ...file, space }, spaces))).toEqual([false, true, true, false]);
});

test('what a space is said to hold', () => {
  const size = { owners: [], members: 1, entries: 12, media: 0 };
  expect(cms.spaceSize({ id: 's', name: 'S', personal: false, size })).toBe('1 person · 12 pages · 0 files');
  expect(cms.spaceContents({ code: 'space_not_empty', entries: 1, media: 2 })).toBe('1 page and 2 files');
  expect(cms.spaceContents({ code: 'space_not_empty', entries: 0, media: 1 })).toBe('1 file');
  expect(cms.spaceContents({ code: 'forbidden' })).toBeNull();
});

test('pages of a space that everyone can read', () => {
  const wiki = { name: 'wiki', label: 'Wiki', kind: 'tree', spaces: true, schema: {} };
  const open = { ...wiki, schema: { 'x-cms-share-url': '/{locale}/s/{id}' } };
  expect([wiki, open, { ...open, spaces: false }].map((m) => cms.isShareable(m))).toEqual([false, true, false]);
  const entry = { id: 'X', status: 'published', changed: false, public: true, data: {} };
  expect(cms.shareLink({ ...entry, locale: 'de' }, open, 'https://x.org')).toBe('https://x.org/de/s/X');
  expect(cms.shareLink(entry, open, 'https://x.org')).toBe('https://x.org/s/X');
  expect(cms.shareLink({ ...entry, public: false }, open, 'https://x.org')).toBe('');
  const away = { ...open, schema: { 'x-cms-share-url': 'https://wiki.example.com/s/{id}' } };
  expect(cms.shareLink(entry, away, 'https://x.org')).toBe('https://wiki.example.com/s/X');
  // Who writes in a space publishes there, also an author, who does not elsewhere.
  const spaces = [{ id: 's', name: 'S', role: 'viewer' }] as unknown as cms.Space[];
  const author = { role: 'author' };
  expect(cms.canPublishIn(author, open, spaces, '')).toBe(true);
  expect(cms.canPublishIn(author, { ...open, spaces: false }, spaces, '')).toBe(false);
  expect(cms.canPublishIn({ role: 'admin' }, open, spaces, 's')).toBe(false);
});

describe('the trash', () => {
  const item: cms.Trashed = {
    id: 't1', entry_id: 'e1', title: 'Release', slug: 'release', deleted_by: 'u1', deleted_by_name: 'Ana',
    deleted_at: '2030-03-01T09:00:00Z', purge_at: '2030-03-31T09:00:00Z',
  };

  test('names what was deleted by its title, else its slug, else its id', () => {
    expect(cms.trashTitle(item)).toBe('Release');
    expect(cms.trashTitle({ ...item, title: null })).toBe('release');
    expect(cms.trashTitle({ ...item, title: null, slug: null })).toBe('e1');
  });

  test('says who deleted it and how long it is kept', () => {
    const at = (now: string, t = item) => cms.trashText(t, new Date(now));
    expect(at('2030-03-02T08:00:00Z')).toBe(`Deleted by Ana, ${cms.shortDate(item.deleted_at)} · kept for 29 more days`);
    expect(at('2030-03-30T08:00:00Z')).toMatch(/kept for 1 more day$/);
    expect(at('2030-03-31T08:00:00Z')).toMatch(/kept for less than a day$/);
    expect(at('2030-03-31T09:10:00Z')).toMatch(/kept for less than a day$/);
    expect(at('2030-03-02T08:00:00Z', { ...item, purge_at: null })).not.toContain('kept');
    expect(at('2030-03-02T08:00:00Z', { ...item, deleted_by: 'key:k1', deleted_by_name: null })).toMatch(/^Deleted by an API key,/);
  });

  test('says why something could not be restored', () => {
    const errors = [{ path: '/data/title', message: 'too long' }, { path: '/locale', message: '`fr` is not one of the languages any more' }];
    expect(cms.restoreError(item, { status: 422, body: { errors }, message: 'x' })).toBe(
      '“Release” was not restored. /locale: `fr` is not one of the languages any more; title: too long',
    );
    expect(cms.restoreError(item, { status: 409, body: {}, detail: 'it exists again', message: 'x' })).toBe('“Release” was not restored. it exists again');
  });
});

test('files uploaded from a page go where the page is', () => {
  expect(cms.uploadSpace(pages, 'team')).toBe('');
  expect(cms.uploadSpace({ ...pages, personal: true }, null)).toBe('home');
  expect(cms.uploadSpace({ ...pages, personal: true }, 'team')).toBe('team');
});

test('a model that comes again leaves what is typed into a new entry', () => {
  const typed = { ...cms.newForm('p1'), draft: { title: 'Secret plan' } };
  expect(cms.typedNew(typed, pages)).toBe(typed);
  expect(cms.typedNew(cms.newForm('p1'), pages)).toEqual(cms.newForm('p1', cms.newType(pages)));
});
