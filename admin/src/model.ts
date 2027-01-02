// What the admin reads out of a model's compiled JSON Schema: the fields and how to edit them, the
// list's columns, and the shapes the API's errors take. Pure functions, tested in test/model.test.ts.
import { API } from './base';
import { saidError, saidField } from './errors';
export { saidError };
import { getLocale, m } from '@tiaforge-ui/sinter/messages';
import { mergeText, type RtPlace } from '@tiavision/sinter-richtext';
import { applied, liveUrl as addressOf, same, type LiveChange, type LiveContent, type LiveCursors, type LivePerson, type LivePlace } from '../live/src/index';

export { cursorsIn } from '../live/src/index';

export type Widget =
  | 'text'
  | 'textarea'
  | 'number'
  | 'toggle'
  | 'date'
  | 'datetime'
  | 'select'
  | 'markdown'
  | 'relation'
  | 'tags'
  | 'media'
  | 'blocks'
  | 'json';

export const WIDGETS: readonly Widget[] = [
  'text', 'textarea', 'number', 'toggle', 'date', 'datetime', 'select', 'markdown', 'relation', 'tags', 'media', 'blocks', 'json',
];

export interface Choice {
  value: string;
  label: string;
}

/** One field of a model, as a form shows it. */
export interface Field {
  name: string;
  label: string;
  help: string | null;
  widget: Widget;
  required: boolean;
  /** The JSON type: `string`, `integer`, `number`, `boolean`, `array` or `object`. */
  type: string;
  /** An array of values: several choices, several relations, a list of tags. */
  multiple: boolean;
  minLength: number | null;
  maxLength: number | null;
  pattern: string | null;
  min: number | null;
  max: number | null;
  step: number | null;
  choices: Choice[];
  /** The collection a relation points to. */
  relation: string | null;
  /** The media types a media field accepts (`x-cms-media`, e.g. `image/*`). */
  media: string | null;
  /** A blocks field's kinds of item (empty for other fields). */
  blocks: BlockKind[];
}

/** One kind of item of a blocks field: its name (the item's `type`), label and fields. */
export interface BlockKind {
  name: string;
  label: string;
  fields: Field[];
}

/** The parts of a model (`GET /admin/api/models`) the helpers read. */
export interface ModelLike {
  name: string;
  label: string;
  kind: string;
  title_field?: string | null;
  slug_field?: string | null;
  /** Whether entries have a version per language, and which languages (the default first). */
  localized?: boolean;
  locales?: string[];
  /** Whether the model has a preview page for drafts. */
  preview?: boolean;
  /** Whether everyone has entries of their own here, which nobody else sees unless they make one public. */
  personal?: boolean;
  /** Whether people who edit an entry at the same time share one text, where it has no content blocks. */
  live?: boolean;
  /** Whether every space has entries of its own here: everyone's personal one, and the shared ones. */
  spaces?: boolean;
  schema: { [k: string]: unknown };
}

/** How dates and numbers are written: as in the page's language. */
const writing = (english = 'en'): string => (getLocale() == 'de' ? 'de-DE' : english);

type Schema = { [k: string]: unknown };

const str = (v: unknown): string | null => (typeof v == 'string' ? v : null);
const num = (v: unknown): number | null => (typeof v == 'number' && Number.isFinite(v) ? v : null);

function humanize(name: string): string {
  const s = name.replace(/[_-]+/g, ' ').trim();
  return s.charAt(0).toUpperCase() + s.slice(1);
}

function widgetOf(p: Schema, items: Schema | null): Widget {
  const w = str(p['x-cms-widget']);
  if (w && (WIDGETS as readonly string[]).includes(w)) return w as Widget;
  if (p['x-cms-relation'] || items?.['x-cms-relation']) return 'relation';
  if (p['x-cms-media'] || items?.['x-cms-media']) return 'media';
  if (p['enum'] || items?.['enum']) return 'select';
  switch (p['type']) {
    case 'string':
      return p['format'] == 'date' ? 'date' : p['format'] == 'date-time' ? 'datetime' : 'text';
    case 'integer':
    case 'number':
      return 'number';
    case 'boolean':
      return 'toggle';
    case 'array':
      return items?.['type'] == 'string' ? 'tags' : 'json';
    default:
      return 'json';
  }
}

/** The fields of a model in the order the model file lists them. */
export function fieldsOf(model: ModelLike | null | undefined): Field[] {
  const schema = model?.schema ?? {};
  const props = (schema['properties'] ?? {}) as { [name: string]: Schema };
  const required = Array.isArray(schema['required']) ? (schema['required'] as string[]) : [];
  return Object.entries(props).map(([name, p]) => {
    const f = fieldOf(name, p, required.includes(name));
    // A field shared by every language of a localized model says so, as a save changes them all.
    if (!model?.localized || p['x-cms-localized'] !== false) return f;
    return { ...f, help: [f.help, m.say.sameInEveryLanguage()].filter(Boolean).join(' ') };
  });
}

/** One field from its schema. */
function fieldOf(name: string, p: Schema, isRequired: boolean): Field {
  const items = p['type'] == 'array' && p['items'] && typeof p['items'] == 'object' ? (p['items'] as Schema) : null;
  const src = items ?? p;
  const values = Array.isArray(src['enum']) ? (src['enum'] as unknown[]) : [];
  const labels = (src['x-cms-labels'] ?? {}) as { [v: string]: string };
  const widget = widgetOf(p, items);
  return {
    name,
    label: str(p['x-cms-label']) ?? humanize(name),
    help: str(p['x-cms-help']),
    widget,
    required: isRequired,
    type: str(p['type']) ?? 'string',
    multiple: p['type'] == 'array',
    minLength: num(src['minLength']),
    maxLength: num(src['maxLength']),
    pattern: str(src['pattern']),
    min: num(p['minimum']) ?? num(p['exclusiveMinimum']),
    max: num(p['maximum']) ?? num(p['exclusiveMaximum']),
    step: num(p['multipleOf']) ?? (p['type'] == 'integer' ? 1 : null),
    choices: values.map((v) => ({ value: String(v), label: labels[String(v)] ?? String(v) })),
    relation: str(p['x-cms-relation']) ?? str(items?.['x-cms-relation']),
    media: str(p['x-cms-media']) ?? str(items?.['x-cms-media']),
    blocks: widget == 'blocks' ? blockKindsOf(items) : [],
  };
}

/** The kinds of a blocks field, from its items' `oneOf` (each with a `type` constant). */
function blockKindsOf(items: Schema | null): BlockKind[] {
  const variants = Array.isArray(items?.['oneOf']) ? (items['oneOf'] as Schema[]) : [];
  return variants.flatMap((v) => {
    const props = (v['properties'] ?? {}) as { [name: string]: Schema };
    const name = str(props['type']?.['const']);
    if (!name) return [];
    const required = Array.isArray(v['required']) ? (v['required'] as string[]) : [];
    const fields = Object.entries(props)
      .filter(([n]) => n != 'type')
      .map(([n, p]) => fieldOf(n, p, required.includes(n)));
    return [{ name, label: str(v['title']) ?? humanize(name), fields }];
  });
}

/** A page type of a tree model (`x-cms-types`). */
export interface PageType {
  name: string;
  label: string;
  /** The type's own fields; the model's other fields are shared. */
  fields: string[];
  required: string[];
  /** The types allowed below a page of this type; null for any. */
  children: string[] | null;
}

/** The model's page types, in model order; empty for a model without types. */
export function typesOf(model: ModelLike | null | undefined): PageType[] {
  const t = (model?.schema['x-cms-types'] ?? {}) as { [name: string]: Schema };
  const names = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x == 'string') : []);
  return Object.entries(t).map(([name, d]) => ({
    name,
    label: str(d['label']) ?? humanize(name),
    fields: names(d['fields']),
    required: names(d['required']),
    children: Array.isArray(d['children']) ? names(d['children']) : null,
  }));
}

export function hasTypes(model: ModelLike | null | undefined): boolean {
  return typesOf(model).length > 0;
}

/** The type a new page gets: `wanted` if the model has it, else the model's default type ('' without types). */
export function newType(model: ModelLike | null | undefined, wanted?: string | null): string {
  const types = typesOf(model);
  if (wanted && types.some((t) => t.name == wanted)) return wanted;
  return str(model?.schema['x-cms-default-type']) ?? types[0]?.name ?? '';
}

/** The type to offer for a new page under a page of type `parent`: the first allowed one. */
export function childType(types: readonly PageType[], parent: string | null | undefined): string {
  const allowed = types.find((t) => t.name == parent)?.children;
  return allowed?.[0] ?? '';
}

export function typeLabel(types: readonly PageType[], name: string | null | undefined): string {
  return types.find((t) => t.name == name)?.label ?? name ?? '';
}

/** The fields a page of type `type` has: the shared ones and the type's own (all, without types). */
export function fieldsFor(model: ModelLike | null | undefined, type: string | null | undefined): Field[] {
  const types = typesOf(model);
  if (!types.length) return fieldsOf(model);
  const own = types.find((t) => t.name == type);
  const owned = new Set(types.flatMap((t) => t.fields));
  return fieldsOf(model)
    .filter((f) => !owned.has(f.name) || own?.fields.includes(f.name))
    .map((f) => (own?.required.includes(f.name) ? { ...f, required: true } : f));
}

/** The page type as a select field of the form. */
export function typeField(model: ModelLike, saved: boolean): Field {
  return {
    name: 'type', label: m.say.pageType(),
    help: [
      saved ? m.say.changingDrops() : null,
      model.localized ? m.say.sameType() : null,
    ].filter(Boolean).join(' ') || null,
    widget: 'select', required: true, type: 'string', multiple: false, minLength: null, maxLength: null, pattern: null,
    min: null, max: null, step: null, choices: typesOf(model).map((t) => ({ value: t.name, label: t.label })), relation: null, media: null, blocks: [],
  };
}

/** The form's fields for the error summary: parent and type (where shown), then the data fields. */
export function formFields(model: ModelLike | null | undefined, type: string | null | undefined): Field[] {
  if (!model) return [];
  const head = model.kind == 'tree' ? [parentField(model)] : [];
  if (hasTypes(model)) head.push(typeField(model, false));
  return [...head, ...fieldsFor(model, type)];
}

/** The form with only the fields its type has, for saving. */
export function typedForm(form: Form, model: ModelLike | null | undefined): Form {
  if (!model) return form;
  const keep = new Set(fieldsFor(model, form.type).map((f) => f.name));
  const draft: Draft = {};
  for (const [k, v] of Object.entries(form.draft)) if (keep.has(k)) draft[k] = v;
  return { ...form, draft };
}

/** The fields a list shows, from the model's `x-cms-list.columns`. */
export interface Column {
  key: string;
  label: string;
  /** A field of the data, or one of the entry's own properties (`path`, `updated_at`, …). */
  system: boolean;
  /** Whether the list can be sorted by it. */
  sortable: boolean;
  /** How a date is written: with its time, or the day alone. Null for other values. */
  date: 'datetime' | 'date' | null;
}

const SYSTEM: { [k: string]: () => string } = {
  slug: () => m.say.address(),
  path: () => m.say.path(),
  status: () => m.say.status(),
  created_at: () => m.say.created(),
  updated_at: () => m.say.updated(),
  published_at: () => m.say.publishedAt(),
};

const dateOf = (f: Field): Column['date'] => (f.multiple || (f.widget != 'date' && f.widget != 'datetime') ? null : f.widget);

/** The columns the model names; without any the title, its first date (when an event starts) and the last update. */
export function columnsOf(model: ModelLike | null | undefined): Column[] {
  if (!model) return [];
  const list = (model.schema['x-cms-list'] ?? {}) as { columns?: string[] };
  const fields = fieldsOf(model);
  const title = model.title_field ?? fields[0]?.name ?? 'slug';
  const date = fields.find((f) => f.name != title && dateOf(f))?.name;
  const names = list.columns?.length ? list.columns : [title, ...(date ? [date] : []), 'updated_at'];
  const sortableTypes = ['string', 'integer', 'number'];
  return names.map((key) => {
    const f = fields.find((x) => x.name == key);
    if (f) return { key, label: f.label, system: false, sortable: !f.multiple && sortableTypes.includes(f.type), date: dateOf(f) };
    const tree = model.kind == 'tree';
    const sortable = key != 'status' && (key != 'path' || tree) && (key != 'slug' || !tree);
    return { key, label: SYSTEM[key]?.() ?? humanize(key), system: true, sortable, date: key.endsWith('_at') ? 'datetime' : null };
  });
}

/** An entry as the helpers read it. */
export interface EntryLike {
  id: string;
  status: string;
  changed: boolean;
  /** Models with `x-cms-share-url`: whether everyone can read what is published. */
  public?: boolean;
  data: { [k: string]: unknown };
  path?: string | null;
  slug?: string | null;
  created_at?: string;
  updated_at?: string;
  published_at?: string | null;
  /** The language of this version; `''` for models that are not localized. */
  locale?: string;
  /** Localized models: every language the entry has. */
  locales?: Variant[];
  /** A scheduled publish and unpublish of this version. */
  publish_at?: string | null;
  unpublish_at?: string | null;
  /** Why the last one did not happen. */
  schedule_failed?: ScheduleFailed | null;
}

/** A scheduled publish or unpublish that did not happen. */
export interface ScheduleFailed {
  op: 'publish' | 'unpublish';
  /** When it was due. */
  at: string;
  message: string;
  errors: FieldErrorBody[];
}

/** The text of one cell. Dates are written like `31 Dec 2026, 20:00`. */
export function cellText(entry: EntryLike, column: Column, locale = writing('en-GB')): string {
  const v = column.system ? (entry as unknown as { [k: string]: unknown })[column.key] : entry.data[column.key];
  if (v == null || v === '') return '—';
  if (column.date && typeof v == 'string') return column.date == 'date' ? shortDay(v, locale) : shortDate(v, locale);
  if (Array.isArray(v)) return v.join(', ');
  if (typeof v == 'boolean') return v ? m.say.yes() : m.say.no();
  if (typeof v == 'object') return JSON.stringify(v);
  return String(v);
}

export function shortDate(iso: string, locale = writing()): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' });
}

/** A day without a time, the same in every time zone. */
function shortDay(day: string, locale: string): string {
  const d = new Date(`${day}T00:00:00Z`);
  if (Number.isNaN(d.getTime())) return day;
  return d.toLocaleDateString(locale, { dateStyle: 'medium', timeZone: 'UTC' });
}

/** The title of an entry: its title field, else its slug or id. */
export function titleOf(entry: EntryLike | null | undefined, model: ModelLike | null | undefined): string {
  if (!entry) return '';
  const t = model?.title_field ? entry.data[model.title_field] : null;
  return typeof t == 'string' && t ? t : (entry.slug ?? entry.id);
}

export interface Status {
  label: string;
  tone: 'neutral' | 'success' | 'warning';
}

/** The badge of an entry: draft, published, or published with unpublished changes. */
export function statusOf(entry: { status: string; changed: boolean }): Status {
  if (entry.status != 'published') return { label: m.say.draft(), tone: 'neutral' };
  return entry.changed ? { label: m.say.changed(), tone: 'warning' } : { label: m.say.published(), tone: 'success' };
}

/** The sort to send for a click on a column: ascending first, then descending. */
export function nextSort(current: string | null | undefined, key: string): string {
  return current == key ? `-${key}` : key;
}

/** `ascending`, `descending` or `none`, for `aria-sort`. */
export function ariaSort(current: string | null | undefined, key: string): 'ascending' | 'descending' | 'none' {
  return current == key ? 'ascending' : current == `-${key}` ? 'descending' : 'none';
}

/** The `fields` parameter of a list: only what its columns show. Null when a column needs more. */
export function listFields(model: ModelLike | null | undefined): string | null {
  const keys = columnsOf(model).filter((c) => !c.system).map((c) => c.key);
  if (model?.title_field && !keys.includes(model.title_field)) keys.push(model.title_field);
  return keys.length ? keys.join(',') : null;
}

// ---- Drafts ----

export type Draft = { [k: string]: unknown };

/** A copy of an entry's data to edit. */
export function draftOf(entry: { data: Draft } | null | undefined): Draft {
  return entry ? structuredClone(entry.data) : {};
}

/** Whether the draft differs from what was loaded. Empty values count as absent. */
export function isDirty(draft: Draft, original: Draft | null | undefined): boolean {
  const keys = new Set([...Object.keys(draft), ...Object.keys(original ?? {})]);
  for (const k of keys) if (!same(clean(draft[k]), clean(original?.[k]))) return true;
  return false;
}

/** `''` and `[]` are no value: the field is left out. */
function clean(v: unknown): unknown {
  if (v === '' || v === undefined || (Array.isArray(v) && v.length == 0)) return null;
  return v;
}

/** The data to create an entry with: the fields that have a value. */
export function createData(draft: Draft): Draft {
  const out: Draft = {};
  for (const [k, v] of Object.entries(draft)) {
    const c = clean(v);
    if (c !== null) out[k] = c;
  }
  return out;
}

/** The PATCH data: the fields that changed, `null` for those emptied. */
export function patchData(draft: Draft, original: Draft | null | undefined): Draft {
  const out: Draft = {};
  const keys = new Set([...Object.keys(draft), ...Object.keys(original ?? {})]);
  for (const k of keys) {
    const now = clean(draft[k]);
    if (!same(now, clean(original?.[k]))) out[k] = now;
  }
  return out;
}

/** The whole data for a singleton's PUT: every field with a value. */
export const putData = createData;

// ---- Values of the widgets ----

/** `2026-01-21T10:00:00Z` → `2026-01-21T11:00` in the browser's time zone, for `datetime-local`. */
export function toLocalInput(iso: unknown): string {
  if (typeof iso != 'string' || !iso) return '';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** The reverse: a `datetime-local` value to RFC 3339 in UTC; `''` stays empty. */
export function fromLocalInput(local: string): string {
  if (!local) return '';
  const d = new Date(local);
  return Number.isNaN(d.getTime()) ? '' : d.toISOString().replace(/\.000Z$/, 'Z');
}

/** A number input's value: a number, or `''` while empty or not a number yet. */
export function numberValue(text: string, integer: boolean): number | '' {
  if (text.trim() == '') return '';
  const n = integer ? Number.parseInt(text, 10) : Number(text);
  return Number.isFinite(n) ? n : '';
}

/** The values of a multiple field as a list of strings. */
export function listOf(v: unknown): string[] {
  return Array.isArray(v) ? v.map(String) : v == null || v === '' ? [] : [String(v)];
}

/** Toggles one value in a list. */
export function toggled(list: unknown, value: string, on: boolean): string[] {
  const l = listOf(list).filter((x) => x != value);
  return on ? [...l, value] : l;
}

/** Adds a tag that is not there yet; ignores empty text. */
export function withTag(list: unknown, text: string): string[] {
  const t = text.trim();
  const l = listOf(list);
  return !t || l.includes(t) ? l : [...l, t];
}

export function withoutTag(list: unknown, tag: string): string[] {
  return listOf(list).filter((x) => x != tag);
}

/** JSON text of a value for the fallback editor. */
export function jsonText(v: unknown): string {
  return v === undefined || v === null || v === '' ? '' : JSON.stringify(v, null, 2);
}

/** Parses the fallback editor's text; invalid JSON keeps the text, which the server then refuses. */
export function parseJson(text: string): unknown {
  if (!text.trim()) return '';
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

// ---- Errors ----

/** The API's 422 body: `errors: [{ path: "/data/title", message }]`. */
interface FieldErrorBody {
  path?: string;
  message?: string;
  /** What is wrong: the schema's keyword, or a word such as `taken`. */
  code?: string | null;
}

export interface FormErrors {
  /** By field name. */
  fields: { [name: string]: string };
  /** Messages that belong to no field. */
  general: string[];
}

export const NO_ERRORS: FormErrors = { fields: {}, general: [] };

/** Where "Create and publish" goes on: the entry's own page, told when only its draft is there. `query` is its `pageQuery`. */
export function createdUrl(model: string, singleton: boolean, result: { entry: { id: string }; published: boolean }, query: string): string {
  const to = singleton ? `/s/${model}` : `/c/${model}/${result.entry.id}`;
  return to + query + (!result.published ? `${query ? '&' : '?'}unpublished=1` : '');
}

/** The messages of a failed save, by field, from `$error`. */
export function formErrors(
  error: { status: number | null; body: unknown; detail?: string | null; message: string } | null,
  blockFields: readonly string[] = [],
): FormErrors {
  if (!error) return { fields: {}, general: [] };
  const body = (error.body ?? {}) as { errors?: FieldErrorBody[] };
  const out: FormErrors = { fields: {}, general: [] };
  const add = (name: string, msg: string) => (out.fields[name] = out.fields[name] ? `${out.fields[name]}; ${msg}` : msg);
  if (error.status == 422 && Array.isArray(body.errors)) {
    for (const e of body.errors) {
      const found = /^\/data\/([^/]+)/.exec(e.path ?? '');
      const msg = saidField(e);
      // An item of a blocks field: `steps.2.title`, or `steps.2` for the item itself.
      const b = /^\/data\/([^/]+)\/(\d+)(?:\/([^/]+))?/.exec(e.path ?? '');
      if (b && blockFields.includes(b[1]!)) {
        const req = /"([^"]+)" is a required property/.exec(e.message ?? '');
        if (b[3]) add(`${b[1]}.${b[2]}.${b[3]}`, msg);
        else if (req) add(`${b[1]}.${b[2]}.${req[1]}`, m.say.required());
        else add(`${b[1]}.${b[2]}`, msg);
      } else if (found) {
        const name = found[1]!.replace(/~1/g, '/').replace(/~0/g, '~');
        out.fields[name] = out.fields[name] ? `${out.fields[name]}; ${msg}` : msg;
      } else if (e.path == '/data' || e.path == '' || !e.path) {
        const req = /"([^"]+)" is a required property/.exec(e.message ?? '');
        if (req) out.fields[req[1]!] = m.say.required();
        else out.general.push(msg);
      } else if (e.path == '/type' || e.path == '/parent_id') {
        out.fields[e.path.slice(1)] = msg;
      } else out.general.push(`${e.path}: ${msg}`);
    }
    return out;
  }
  if (error.status != 409) out.general.push(saidError(error));
  return out;
}

/** One line for a failed request: its field messages when it has some, else its detail. */
export function errorText(error: { body: unknown; detail?: string | null; message: string } | null): string {
  if (!error) return '';
  const errs = (error.body as { errors?: FieldErrorBody[] } | null)?.errors;
  const msgs = Array.isArray(errs) ? errs.filter((e) => e.message).map(saidField) : [];
  return msgs.length ? msgs.join('; ') : saidError(error);
}

/** What a failed request says. */
export interface Failure {
  status: number | null;
  body: unknown;
}

/** The entry as the server has it now, from a 409. */
export function conflictOf(error: Failure | null): SavedLike | null {
  if (!error || error.status != 409) return null;
  const current = (error.body as { current?: SavedLike | null } | null)?.current;
  return current ?? null;
}

/** Each field's message, for the field components. */
export function errorFor(errors: FormErrors, name: string): string | null {
  return errors.fields[name] ?? null;
}

/** The fields whose messages were shown, in form order, for the summary's links (block items' fields as
 *  `Steps 2 › Title`). */
export function errorList(errors: FormErrors, fields: Field[]): { name: string; label: string; message: string }[] {
  return fields.flatMap((f) => {
    const own = errors.fields[f.name] ? [{ name: f.name, label: f.label, message: errors.fields[f.name]! }] : [];
    if (f.widget != 'blocks') return own;
    const nested = Object.keys(errors.fields)
      .filter((k) => k.startsWith(`${f.name}.`))
      .sort((a, b) => a.localeCompare(b, 'en', { numeric: true }))
      .map((k) => {
        const [, i, sub] = k.split('.');
        const label = f.blocks.flatMap((b) => b.fields).find((x) => x.name == sub)?.label ?? sub;
        return { name: k, label: `${f.label} ${Number(i) + 1}${sub ? ` › ${label}` : ''}`, message: errors.fields[k]! };
      });
    return [...own, ...nested];
  });
}

/** The blocks fields of a model, for [`formErrors`]. */
export function blockNames(model: ModelLike | null | undefined): string[] {
  return fieldsOf(model).filter((f) => f.widget == 'blocks').map((f) => f.name);
}

/** A field's input id, for labels and error links (markup writes it as `'cms-' + name`). */
export function inputId(name: string): string {
  return `cms-${name}`;
}

/** The relation fields' target collections. */
export function relationTargets(fields: Field[]): string[] {
  return [...new Set(fields.filter((f) => f.relation).map((f) => f.relation!))];
}

/** `aria-describedby` of a field's control: its help and its error. */
export function describedBy(field: Field, error: string | null): string | null {
  const ids = [field.help ? `${inputId(field.name)}-help` : null, error ? `${inputId(field.name)}-error` : null].filter(Boolean);
  return ids.length ? ids.join(' ') : null;
}

/** A tree's parent picker: a relation to the same collection. */
export function parentField(model: ModelLike): Field {
  return {
    name: 'parent_id', label: m.say.parent(), help: m.say.parentHelp(), widget: 'relation',
    required: false, type: 'string', multiple: false, minLength: null, maxLength: null, pattern: null, min: null, max: null,
    step: null, choices: [], relation: model.name, media: null, blocks: [],
  };
}

/** The body of a PATCH: changed data, and `parent_id` when it moved. Null when nothing changed. */
export function patchBody(
  draft: Draft,
  base: Draft | null | undefined,
  parent: string,
  baseParent: string,
  type = '',
  baseType = '',
): { data: Draft; parent_id?: string | null; type?: string } {
  const body: { data: Draft; parent_id?: string | null; type?: string } = { data: patchData(draft, base) };
  if (parent != baseParent) body.parent_id = parent || null;
  if (type && type != baseType) body.type = type;
  return body;
}

/** The relation values of an entry, per target collection, for their titles. */
export function refTargets(model: ModelLike | null | undefined, models: readonly ModelLike[], data: Draft | null | undefined, parentId: string | null | undefined) {
  if (!model) return [];
  const byTarget = new Map<string, Set<string>>();
  const add = (c: string, id: unknown) => {
    if (typeof id != 'string' || !id) return;
    if (!byTarget.has(c)) byTarget.set(c, new Set());
    byTarget.get(c)!.add(id);
  };
  for (const f of fieldsOf(model)) {
    if (f.relation) for (const id of listOf(data?.[f.name])) add(f.relation, id);
    for (const item of f.widget == 'blocks' ? blockList(data?.[f.name]) : []) {
      const kind = f.blocks.find((b) => b.name == item['type']);
      for (const sub of kind?.fields ?? []) if (sub.relation) for (const id of listOf(item[sub.name])) add(sub.relation, id);
    }
  }
  if (parentId) add(model.name, parentId);
  return [...byTarget].map(([collection, ids]) => {
    const target = models.find((model) => model.name == collection);
    return { collection, titleField: target?.title_field ?? null, ids: [...ids], inSpace: target?.spaces };
  });
}

/** Whether a model's entries are kept in spaces (a personal one, or also shared ones). */
export function isKept(model: { personal?: boolean; spaces?: boolean } | null | undefined): boolean {
  return !!(model?.personal || model?.spaces);
}

/** Whether single entries kept in spaces can be made readable by everyone (`x-cms-share-url`). */
export function isShareable(model: ModelLike | null | undefined): boolean {
  return isKept(model) && typeof model?.schema['x-cms-share-url'] == 'string';
}

/** The whole address at which everyone can read a public entry; '' while it is not public. */
export function shareLink(entry: EntryLike | null | undefined, model: ModelLike | null | undefined, origin: string = globalThis.location?.origin ?? ''): string {
  const pattern = model?.schema['x-cms-share-url'];
  if (!entry?.public || typeof pattern != 'string') return '';
  const path = pattern
    .replaceAll('{id}', entry.id)
    .replaceAll('{slug}', entry.slug ?? entry.id)
    .replaceAll('{locale}', entry.locale ?? '');
  return /^[a-z]+:\/\//.test(path) ? path : origin + path.replace(/\/{2,}/g, '/');
}

/** The shared collections, as the search's `collections`; null when there is none. */
export function openCollections(models: readonly ModelLike[]): string | null {
  return models.filter((model) => model.kind != 'singleton' && !isKept(model)).map((model) => model.name).join(',') || null;
}

/** The collections a page of `model` may link to, as the search's `collections`: null (any) for a page kept
 *  in a space; for a shared page only shared ones, as other people cannot open the rest. */
export function linkCollections(model: ModelLike | null | undefined, models: readonly ModelLike[]): string | null {
  return !model || isKept(model) || !models.some(isKept) ? null : openCollections(models);
}

/** The title field of a model by name. */
export function titleFieldOf(models: readonly ModelLike[], name: string | null): string | null {
  return models.find((model) => model.name == name)?.title_field ?? null;
}

// ---- The form's state ----

/** What an entry form holds: the draft being edited, what it was loaded as, and the revision. */
export interface Form {
  /** The entry as last loaded or saved; null for a new one. */
  entry: SavedLike | null;
  draft: Draft;
  base: Draft;
  /** A tree's parent: the id, or `''` for the top level. */
  parent: string;
  baseParent: string;
  /** The page type, `''` for models without types. */
  type: string;
  baseType: string;
  /** "Publish" saved the edits, but could not publish them. */
  unpublished?: boolean;
  /** What both this person and someone else changed, until this person has chosen. */
  conflicts: Clash[];
  /** Someone else's changes were put into the form: `again` when what this person asked for has to be asked again. */
  arrived: '' | 'added' | 'again';
  /** A draft with a scheduled publish was saved: ask whether the schedule stands. */
  ask?: boolean;
  /** Everyone who edits the entry shares the draft: `away` while the connection is lost, '' without one. */
  live?: Here['live'];
}

export type Content = LiveContent;

/** The shared text at `url` changed. */
export interface LiveNews extends LiveChange {
  url: string;
}

export type Person = LivePerson;
export type Place = LivePlace;
export type Marks = LiveCursors;

export const noPlace = (): Place | null => null;
export const noMarks = (): Marks => ({});

/** Where the person writes, from an editor's `cursor` event. */
export const placeIn = (field: string, at: RtPlace | null): Place | null => at && { field, from: at.from, to: at.to };

/** Whether the form is shared, and who else is there. */
export interface Here {
  live: '' | 'here' | 'away';
  people: Person[];
}

export const NOBODY: Here = { live: '', people: [] };
export const nobody = (): Here => NOBODY;

/** A field two people changed. `both`: a long text, which now has both versions of the words in question. */
export interface Clash {
  name: string;
  both: boolean;
}

/** The parts of a saved entry the form reads. */
export interface SavedLike extends EntryLike {
  rev: number;
  parent_id?: string | null;
  type?: string | null;
}

/** A new entry's form; `parent` places a new tree page under that page. */
export function newForm(parent?: string | null, type?: string | null): Form {
  const p = parent ?? '';
  const t = type ?? '';
  return { entry: null, draft: {}, base: {}, parent: p, baseParent: p, type: t, baseType: t, conflicts: [], arrived: '' };
}

/** The form of a new entry once its model is there, with the type it starts as. The model may come again while someone
 *  types: what is filled in stays. */
export function typedNew(form: Form, model: ModelLike | null | undefined, type?: string | null): Form {
  return form.entry || form.type || formDirty(form) ? form : newForm(form.parent, newType(model, type));
}

/** Where the templates for new pages are: the path of the page they are below (`x-cms-templates`); '' without any. */
export function templatesPath(model: ModelLike | null | undefined): string {
  return model?.kind == 'tree' ? (str(model.schema['x-cms-templates']) ?? '').replace(/^\/+|\/+$/g, '') : '';
}

/** The form of a new page, started from `template`, or from nothing (null: a page of type `type`). What the person has
 *  filled in stays. The title, slug and parent are the new page's own. */
export function startedForm(form: Form, template: SavedLike | null, model: ModelLike | null | undefined, type?: string | null): Form {
  const base = draftOf(template);
  for (const own of [model?.title_field, model?.slug_field]) if (own) delete base[own];
  const draft = structuredClone(base);
  for (const [k, v] of Object.entries(form.draft)) if (!same(clean(v), clean(form.base[k]))) draft[k] = v;
  const baseType = newType(model, template ? template.type : type);
  return { ...form, base, draft, baseType, type: form.type == form.baseType ? baseType : form.type };
}

/** The form for an entry as saved. */
export function savedForm(entry: SavedLike): Form {
  const parent = entry.parent_id ?? '';
  const type = entry.type ?? '';
  return { entry, draft: draftOf(entry), base: draftOf(entry), parent, baseParent: parent, type, baseType: type, conflicts: [], arrived: '' };
}

/** Which fields are long texts, whose words two people can change at the same time. */
function isLong(model: ModelLike | null | undefined): (field: string) => boolean {
  const long = new Set(fieldsOf(model).filter((f) => f.widget == 'markdown' || f.widget == 'textarea').map((f) => f.name));
  return (name) => long.has(name);
}

/**
 * The form after its content type changed, which changes what an entry says without a new revision: the edits in a
 * field that has another name now go there, and those in a field that is gone go with it.
 */
function movedForm(form: Form, current: SavedLike, model: ModelLike | null | undefined): Form {
  const now = draftOf(current);
  const fields = new Set(fieldsOf(model).map((f) => f.name));
  const gone = Object.keys(form.base).filter((k) => !(k in now) && (current.rev == form.entry?.rev || (model && !fields.has(k))));
  if (!gone.length) return form;
  const [draft, base] = [{ ...form.draft }, { ...form.base }];
  for (const k of gone) {
    const to = Object.keys(now).find((n) => !(n in base) && same(clean(now[n]), clean(base[k])));
    if (to) {
      base[to] = base[k];
      draft[to] = draft[k];
    }
    delete base[k];
    delete draft[k];
  }
  return { ...form, draft, base, conflicts: form.conflicts.filter((c) => !gone.includes(c.name)) };
}

/** Whether the content type changed since the form was loaded: another content in the same revision. */
const isMoved = (form: Form, entry: SavedLike): boolean => entry.rev == form.entry?.rev && isDirty(draftOf(entry), form.entry.data);

/**
 * The form after someone else saved `current`: their changes and the edits here together. A long text is merged by
 * its words, any other field is one value. What both changed differently is a clash, for the person to settle.
 */
export function mergeForm(before: Form, current: SavedLike, model: ModelLike | null | undefined): Form {
  const form = movedForm(before, current, model);
  const long = isLong(model);
  const theirs = savedForm(current);
  const draft: Draft = {};
  const conflicts: Clash[] = [];
  let added = false;
  const merge = (name: string, base: unknown, mine: unknown, other: unknown): unknown => {
    const [b, own, t] = [clean(base), clean(mine), clean(other)];
    const open = form.conflicts.find((c) => c.name == name);
    if (same(own, t)) return mine;
    if (same(b, t)) {
      if (open) conflicts.push(open);
      return mine;
    }
    added = true;
    if (same(b, own)) return other;
    if (long(name) && [b, own, t].every((v) => v === null || typeof v == 'string')) {
      const { text, conflict } = mergeText(String(b ?? ''), String(own ?? ''), String(t ?? ''));
      if (conflict || open) conflicts.push({ name, both: true });
      return text;
    }
    conflicts.push({ name, both: false });
    return mine;
  };
  for (const k of new Set([...Object.keys(form.draft), ...Object.keys(theirs.draft)])) {
    const v = merge(k, form.base[k], form.draft[k], theirs.draft[k]);
    if (v !== undefined) draft[k] = v;
  }
  const parent = String(merge('parent_id', form.baseParent, form.parent, theirs.parent) ?? '');
  const type = String(merge('type', form.baseType, form.type, theirs.type) ?? '');
  return { ...theirs, draft, parent, type, unpublished: form.unpublished, ask: form.ask, conflicts, arrived: added ? 'added' : form.arrived };
}

/**
 * The form after the entry (re)loads: a fresh one, unless the form already holds this entry. Then the edits stay and
 * what someone else saved meanwhile comes in. An answer no newer than the form is passed over: it can be older in
 * what a revision does not count, such as whether it is published. Only a change of the content type changes an entry
 * within its revision.
 */
export function loadedForm(form: Form, entry: SavedLike, model: ModelLike | null | undefined): Form {
  if (!sameEntry(form.entry, entry)) return savedForm(entry);
  if (entry.rev <= form.entry!.rev && !isMoved(form, entry)) return form;
  return form.live ? sharedForm(form, entry, model) : mergeForm(form, entry, model);
}

const sameEntry = (a: SavedLike | null, b: SavedLike) => a?.id == b.id && (a.locale ?? '') == (b.locale ?? '');

/** A shared form after its entry was saved: what others typed or saved is in the draft by way of the shared text. */
function sharedForm(form: Form, entry: SavedLike, model: ModelLike | null | undefined): Form {
  const live = isLive(model, entry.type ?? '') ? form.live : '';
  return { ...form, ...savedForm(entry), live, draft: form.draft, parent: form.parent, type: form.type };
}

const isLive = (model: ModelLike | null | undefined, type: string): model is ModelLike =>
  !!model?.live && !fieldsFor(model, type).some((f) => f.widget == 'blocks');

/** Where the form's entry is edited live; '' where it is not. `space` is the page's. */
export function liveUrl(model: ModelLike | null | undefined, form: Form, space: string | null | undefined): string {
  if (!form.entry || !isLive(model, form.baseType)) return '';
  return addressOf(API, { collection: model.name, id: form.entry.id, locale: form.entry.locale, space });
}

/** What the form says, for the others. */
export const contentOf = (form: Form): Content => ({ data: createData(form.draft), parent: form.parent, type: form.type });
/** What the entry says that the form was loaded from. */
export const baseContent = (form: Form): Content => ({ data: createData(form.base), parent: form.baseParent, type: form.baseType });

/** The form after the shared text changed: what was typed since it was handed over stays. `url` is the form's. */
export function livedForm(form: Form, news: LiveNews, url: string): Form {
  if (news.url != url) return form;
  const now = applied(contentOf(form), news);
  const draft: Draft = structuredClone(now.data);
  // A value that is as good as empty stays as the field has it.
  for (const [k, v] of Object.entries(form.draft)) if (!(k in draft) && clean(v) === null) draft[k] = v;
  return { ...form, draft, parent: now.parent, type: now.type, conflicts: [], arrived: '' };
}

/** The form when it begins or ceases to be shared. What it says stays. */
export function hereForm(form: Form, here: Here): Form {
  return form.live == here.live ? form : { ...form, live: here.live, conflicts: [], arrived: '' };
}

/** Whether leaving the page would lose edits: not while the server has them. */
export const losesEdits = (form: Form): boolean => formDirty(form) && form.live != 'here';

/** Who else is editing, in words. */
export function hereText(here: Here): string {
  const names = here.people.map((p) => p.name || p.id);
  if (!names.length) return '';
  return names.length == 1 ? m.say.oneEditing({ name: names[0]! }) : m.say.severalEditing({ names: names.slice(0, -1).join(', '), name: names.at(-1)! });
}

/** What becomes of what is typed, in a form that is shared. */
export function liveText(form: Form): string {
  if (form.live == 'away') return m.say.liveAway();
  if (form.live != 'here') return '';
  return formDirty(form) ? m.say.liveDirty() : m.say.liveClean();
}

/** The form after a publish, unpublish, share or schedule, which change the entry's state and not its draft. */
export function restatedForm(form: Form, entry: SavedLike, model: ModelLike | null | undefined): Form {
  if (entry.rev < (form.entry?.rev ?? 0)) return form;
  return form.live ? sharedForm(form, entry, model) : mergeForm(form, entry, model);
}

/** The form after a save: the entry as the server has it now, and what was typed since it was sent. */
export function sentForm(form: Form, { entry, sent, merged }: SaveResult, model: ModelLike | null | undefined): Form {
  if (form.live) return { ...sharedForm(typedForm(form, model), entry, model), unpublished: false, ask: !!entry.publish_at };
  const since = typedForm({ ...form, base: sent.draft, baseParent: sent.parent, baseType: sent.type, conflicts: [] }, model);
  return { ...mergeForm(since, entry, model), unpublished: false, ask: !!entry.publish_at, conflicts: [], arrived: merged ? 'added' : '' };
}

/** The form after a 409 (someone else saved first): their version merged in, to look at before trying again. */
export function refusedForm(form: Form, error: Failure | null, model: ModelLike | null | undefined): Form {
  const current = conflictOf(error);
  if (current && form.live) return { ...sharedForm(form, current, model), arrived: 'again' };
  return current ? { ...mergeForm(form, current, model), arrived: 'again' } : form;
}

/** Settles the clashes with what the form shows. */
export function keptForm(form: Form): Form {
  return { ...form, conflicts: [], arrived: '' };
}

/** Settles the clashes with the other person's values; the other edits stay. */
export function yieldedForm(form: Form): Form {
  const out = { ...keptForm(form), draft: { ...form.draft } };
  for (const { name } of form.conflicts) {
    if (name == 'parent_id') out.parent = form.baseParent;
    else if (name == 'type') out.type = form.baseType;
    else if (form.base[name] === undefined) delete out.draft[name];
    else out.draft[name] = JSON.parse(JSON.stringify(form.base[name])) as unknown;
  }
  return out;
}

/** The clashes in words: the field, and what the form shows of it. */
export function clashLines(form: Form, model: ModelLike | null | undefined, titles: Titles = {}): { name: string; label: string; text: string }[] {
  const fields = formFields(model, form.type);
  return form.conflicts.map(({ name, both }) => {
    const field = fields.find((f) => f.name == name);
    const theirs = name == 'parent_id' ? form.baseParent : name == 'type' ? form.baseType : form.base[name];
    return {
      name,
      label: field?.label ?? name,
      text: both
        ? m.say.sameWords()
        : m.say.theirs({ value: field && field.widget != 'blocks' && field.widget != 'json' ? valueText(field, theirs, titles, 120) : m.say.anotherValue() }),
    };
  });
}

export function formDirty(form: Form): boolean {
  return isDirty(form.draft, form.base) || form.parent != form.baseParent || form.type != form.baseType;
}

/** A copy of the form that later edits leave alone. */
export const copyOf = (form: Form): Form => JSON.parse(JSON.stringify(form)) as Form;

/** Has the browser check a form's dates again. Safari's engine takes one that the page has emptied for invalid, and then sends
 *  the form no more, without a word. */
export function checkAnew(form: HTMLFormElement | null): void {
  for (const el of form?.querySelectorAll('input') ?? []) {
    el.setCustomValidity('-');
    el.setCustomValidity('');
  }
}

let saves = 0;
/** Whether a save is out: what the server tells of the entry meanwhile may be this very save. */
export const isSaving = () => saves > 0;
export async function whileSaving<T>(run: () => Promise<T>): Promise<T> {
  saves++;
  try {
    return await run();
  } finally {
    saves--;
  }
}

let uploads = 0;
/** Whether a file is on its way into a text: what is saved meanwhile would be without it. */
export const isUploading = () => uploads > 0;
export async function whileUploading<T>(run: () => Promise<T>): Promise<T> {
  uploads++;
  try {
    return await run();
  } finally {
    uploads--;
  }
}

/** What a save did. */
export interface SaveResult {
  entry: SavedLike;
  /** The form when it was sent. */
  sent: Form;
  /** Someone else had saved first, and the entry has their changes too. */
  merged: boolean;
}

/** What a save and publish did; the entry is a draft when only the publishing failed. */
export interface PublishResult extends SaveResult {
  /** Whether edits were saved first. */
  saved: boolean;
  published: boolean;
}

/** The form after "Publish". Edits that were saved but not published are marked, to say so. */
export function publishedForm(form: Form, r: PublishResult, model: ModelLike | null | undefined): Form {
  return { ...sentForm(form, r, model), unpublished: !r.published, ask: false };
}

/** The errors without one field's, once it is edited. */
export function withoutError(errors: FormErrors, name: string): FormErrors {
  if (Object.keys(errors.fields).some((k) => k.startsWith(`${name}.`))) {
    const fields = Object.fromEntries(Object.entries(errors.fields).filter(([k]) => k != name && !k.startsWith(`${name}.`)));
    return { ...errors, fields };
  }
  if (!errors.fields[name]) return errors;
  const fields = { ...errors.fields };
  delete fields[name];
  return { ...errors, fields };
}

export function hasErrors(errors: FormErrors): boolean {
  return errors.general.length > 0 || Object.keys(errors.fields).length > 0;
}

/** One option of a relation picker. */
export interface Ref {
  id: string;
  title: string;
}

/** Titles of entries by id. */
export type Titles = { [id: string]: string };

// Typed empty values for `data-sn-state`, which takes expressions, not type assertions.
export const noRefs = (): Ref[] => [];
export const noTitles = (): Titles => ({});

// ---- History ----

/** One revision in an entry's history (`GET …/revisions`). */
export interface RevisionInfo {
  rev: number;
  created_by: string;
  by_name: string | null;
  /** Others who typed in it, when it was edited live. */
  also_by?: string[];
  created_at: string;
  /** Ever published. */
  published: boolean;
  /** The current draft. */
  current: boolean;
  /** What the public API serves now. */
  live: boolean;
  message: string | null;
}

/** A revision with its data (`GET …/revisions/{rev}`). */
export interface RevisionFull extends RevisionInfo {
  /** Trees: the parent at this revision, and the page type. */
  parent_id?: string | null;
  type?: string | null;
  slug?: string | null;
  data: Draft;
}

export const noRevisions = (): RevisionInfo[] => [];
export const noRevision = (): RevisionFull | null => null;

/** Who saved a revision, for the history list. */
export function authorOf(r: RevisionInfo): string {
  const by = r.by_name || (r.created_by.startsWith('key:') ? m.say.apiKey() : r.created_by);
  return r.also_by?.length ? m.say.byWith({ name: by, others: r.also_by.join(', ') }) : by;
}

/** The tags after a revision's number: current, live, once published. */
export function revisionTags(r: RevisionInfo): string[] {
  const tags: string[] = [];
  if (r.current) tags.push(m.say.currentDraft());
  if (r.live) tags.push(m.say.live());
  else if (r.published) tags.push(m.say.wasPublished());
  return tags;
}

/** A field's value as text, for showing an old revision. Long text is cut. */
export function valueText(field: Field, value: unknown, titles: Titles = {}, max = 300): string {
  if (value == null || value === '' || (Array.isArray(value) && value.length == 0)) return '—';
  const cut = (s: string) => (s.length > max ? `${s.slice(0, max)}…` : s);
  if (field.widget == 'relation') return listOf(value).map((id) => titles[id] ?? id).join(', ');
  if (field.widget == 'select') return listOf(value).map((v) => field.choices.find((c) => c.value == v)?.label ?? v).join(', ');
  if (field.widget == 'datetime' && typeof value == 'string') return shortDate(value);
  if (Array.isArray(value)) return cut(value.map(String).join(', '));
  if (typeof value == 'boolean') return value ? m.say.yes() : m.say.no();
  if (typeof value == 'object') return cut(JSON.stringify(value));
  return cut(String(value));
}

/** Which `cms-view-…` component shows a field's value to someone who only reads; an empty one is text ("—"). */
export function viewOf(field: Field, value: unknown): 'markdown' | 'media' | 'text' {
  return listOf(value).length && (field.widget == 'markdown' || field.widget == 'media') ? field.widget : 'text';
}

/** A media item, as the admin API returns it (the spec's `MediaBody`). */
export interface MediaItem {
  id: string;
  filename: string;
  mime_type: string;
  size: number;
  width?: number | null;
  height?: number | null;
  /** `photo` or `graphic`; none for a file that is no image the server could read. */
  kind?: string | null;
  alt: string;
  url: string;
  created_by?: string | null;
  /** Only the uploader sees it; shared entries cannot use it. */
  personal?: boolean | null;
  /** The space it belongs to (`home`: the personal one); none for the shared library. */
  space?: string | null;
  created_at: string;
}

/** What the media picker is choosing for: a media field, or an image in a Markdown field. */
export interface Pick {
  field: string;
  /** `field`: the media field's value; `markdown`: an image inserted at the cursor. */
  into: 'field' | 'markdown';
  accept: string;
  multiple: boolean;
}

/** How a Markdown field opens before the person has chosen: as the text will look. */
export const textMode = (): 'visual' | 'markdown' => 'visual';
export const noPick = (): Pick | null => null;
export const noMedia = (): MediaItem | null => null;
export const noFile = (): File | null => null;

/** The `type` filter of the media list for an `x-cms-media` value: `image/*` lists images. */
export function mediaType(accept: string | null | undefined): string | null {
  const a = (accept ?? '').trim();
  if (!a || a.includes(',') || a == '*/*' || a == '*') return null;
  return a.endsWith('/*') ? a.slice(0, -2) : a;
}

/** Whether `mime` is one `accept` names (`image/*`, `application/pdf`, a comma-separated list). */
export function accepts(accept: string | null | undefined, mime: string): boolean {
  if (!accept) return true;
  return accept.split(',').some((p) => {
    const t = p.trim();
    if (t == '*' || t == '*/*') return true;
    return t.endsWith('/*') ? mime.startsWith(t.slice(0, -1)) : t == mime;
  });
}

export function isImage(file: { mime_type: string } | null | undefined): boolean {
  return !!file && /^image\/(png|jpeg|gif|webp|avif)$/.test(file.mime_type);
}

/** `12 KB`, `3.4 MB`. */
export function fileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / 1024 / 1024).toLocaleString(writing(), { minimumFractionDigits: 1, maximumFractionDigits: 1 })} MB`;
}

/** The Markdown of an image (or, for other files, a link) to a media item. */
export function mediaMarkdown(file: MediaItem): string {
  const text = (isImage(file) ? file.alt : file.alt || file.filename).replace(/[[\]\\]/g, '\\$&');
  const url = file.url.includes(' ') || file.url.includes(')') ? `<${file.url}>` : file.url;
  return isImage(file) ? `![${text}](${url})` : `[${text}](${url})`;
}

/** Where the files go that are uploaded from an entry's page: into its space (`home` for the personal one), or with `''`
 *  into the shared library. `space` is the page's. */
export const uploadSpace = (model: ModelLike | null | undefined, space: string | null | undefined): string => (isKept(model) ? space || 'home' : '');

/** A media field's value after choosing `id`: the id, or the list with it added. */
export function withMedia(value: unknown, id: string, multiple: boolean): string | string[] {
  return multiple ? toggled(value, id, true) : id;
}

/** The value after removing `id`. */
export function withoutMedia(value: unknown, id: string, multiple: boolean): string | string[] | null {
  return multiple ? listOf(value).filter((x) => x != id) : null;
}

export const noFiles = (): File[] => [];

/** The files of a file input or a drop, as a list. */
export function filesOf(list: FileList | null | undefined): File[] {
  return list ? Array.from(list) : [];
}

/** The URL of the file itself (the admin may see files no published entry uses yet). */
export function mediaSrc(file: MediaItem): string {
  return file.url;
}

/** Wide enough for a preview's box on a screen with two pixels per point. */
const PREVIEW_WIDTH = 480;

/** The URL a preview loads: a small copy, or the file itself where that is small, or the server makes no copies of it (GIF,
 *  AVIF, and an image it could not read, which has no `kind`). */
export function previewSrc(file: MediaItem): string {
  const at = file.url.lastIndexOf(`/media/${file.id}/`);
  const copies = /^image\/(png|jpeg|webp)$/.test(file.mime_type) && !!file.kind && (file.width ?? 0) > PREVIEW_WIDTH;
  return copies && at >= 0 ? `${file.url.slice(0, at)}/img?url=${encodeURIComponent(file.url)}&w=${PREVIEW_WIDTH}` : file.url;
}

/** A short name for a file's type: `PDF`, `SVG`, `MP4`. */
export function fileKind(file: { mime_type: string; filename: string }): string {
  const sub = file.mime_type.split('/')[1] ?? '';
  const name = sub.replace(/\+.*$/, '').replace(/^x-/, '');
  return (name || file.filename.split('.').pop() || 'file').toUpperCase();
}

/** The media ids a form's media fields hold, for loading their previews. */
export function mediaIdsOf(fields: Field[], draft: Draft | null | undefined): string[] {
  const ids = fields.filter((f) => f.widget == 'media').flatMap((f) => listOf(draft?.[f.name]));
  for (const f of fields.filter((f) => f.widget == 'blocks')) {
    for (const item of blockList(draft?.[f.name])) {
      const kind = f.blocks.find((b) => b.name == item['type']);
      for (const sub of kind?.fields ?? []) if (sub.widget == 'media') ids.push(...listOf(item[sub.name]));
    }
  }
  return [...new Set(ids)];
}

/** What `entry:` links lead to, by id; null for an entry that is gone, or that this person may not read. */
export type Links = { [id: string]: { id: string; collection: string; title?: string | null; path?: string | null; locale?: string } | null };

/** The id in the address of a link to an entry (`entry:<id>`, with its `~slug` or `#heading`); '' for another address. */
export const entryOf = (href: string): string => /^entry:([0-9A-Za-z]+)/.exec(href)?.[1] ?? '';

/** The ids of the entries that the Markdown of these fields links to, with commas between them. */
export function linkedIdsOf(fields: Field[], draft: Draft | null | undefined): string {
  const texts = fields.filter((f) => f.widget == 'markdown').map((f) => draft?.[f.name]);
  for (const f of fields.filter((f) => f.widget == 'blocks')) {
    for (const item of blockList(draft?.[f.name])) {
      const kind = f.blocks.find((b) => b.name == item['type']);
      for (const sub of kind?.fields ?? []) if (sub.widget == 'markdown') texts.push(item[sub.name]);
    }
  }
  const ids = texts.flatMap((t) => [...String(t ?? '').matchAll(/\bentry:([0-9A-Za-z]+)/g)].map((found) => found[1]!));
  return [...new Set(ids)].sort().join();
}

/** The draft after the media picker chose `id` for a media field (unchanged for a Markdown insert). */
export function draftWithMedia(draft: Draft, pick: Pick | null, id: string): Draft {
  if (!pick || pick.into != 'field') return draft;
  const [field, index, sub] = pick.field.split('.');
  if (sub != null) {
    const item = blockList(draft[field!])[Number(index)];
    return { ...draft, [field!]: blockSet(draft[field!], pick.field, withMedia(item?.[sub], id, pick.multiple)) };
  }
  return { ...draft, [pick.field]: withMedia(draft[pick.field], id, pick.multiple) };
}

/** An entry that uses a media item (`GET /admin/api/media/{id}/usage`, and a refused delete). */
export interface MediaUse {
  collection: string;
  id: string;
  title?: string | null;
  published: boolean;
  /** The entry is in the trash. */
  trashed?: boolean;
}

export const noUses = (): MediaUse[] => [];

/** The entries a refused delete names (409 `media_in_use`). */
export function usesOf(body: unknown): MediaUse[] {
  const uses = body && typeof body == 'object' && 'uses' in body ? (body as { uses: unknown }).uses : null;
  return Array.isArray(uses) ? (uses as MediaUse[]) : [];
}

/** The details form of a media item. */
export interface MediaEdit {
  alt: string;
  filename: string;
  saved: boolean;
}

export function mediaEdit(file: MediaItem | null): MediaEdit {
  return { alt: file?.alt ?? '', filename: file?.filename ?? '', saved: false };
}

// --- Webhooks ---

/** The ops a webhook can hear, with how the admin names them. */
export const WEBHOOK_OPS: { op: string; label: string }[] = [
  { op: 'publish', get label() { return m.say.opPublish(); } },
  { op: 'unpublish', get label() { return m.say.opUnpublish(); } },
  { op: 'delete', get label() { return m.say.opDelete(); } },
  { op: 'model', get label() { return m.say.opModel(); } },
  { op: 'create', get label() { return m.say.opCreate(); } },
  { op: 'update', get label() { return m.say.opUpdate(); } },
  { op: 'move', get label() { return m.say.opMove(); } },
  { op: 'comment', get label() { return m.say.opComment(); } },
];

export const WEBHOOK_OP_NAMES: string[] = WEBHOOK_OPS.map((o) => o.op);

/** A webhook's settings, as the admin shows them. */
export interface WebhookLike {
  name: string;
  url: string;
  collections: string[];
  ops: string[];
  drafts: boolean;
  active: boolean;
}

/** The webhook form. A new webhook hears publish, unpublish and delete of every collection, and changed content types. */
export interface WebhookForm extends WebhookLike {
  saved: boolean;
}

export function webhookForm(w: WebhookLike | null): WebhookForm {
  return w
    ? { name: w.name, url: w.url, collections: [...w.collections], ops: [...w.ops], drafts: w.drafts, active: w.active, saved: false }
    : { name: '', url: '', collections: [], ops: ['publish', 'unpublish', 'delete', 'model'], drafts: false, active: true, saved: false };
}

/** The body of a create or update: the form without its own flags. */
export function webhookBody(f: WebhookForm): WebhookLike {
  return { name: f.name, url: f.url, collections: f.collections, ops: f.ops, drafts: f.drafts, active: f.active };
}

/** `list` with `item` in it (`on`) or out of it, in the order of `order`. */
export function toggledIn(list: string[], item: string, on: boolean, order: string[]): string[] {
  const next = toggled(list, item, on);
  return order.filter((x) => next.includes(x));
}

/** "Publish, unpublish, delete · all collections". */
export function webhookSummary(w: WebhookLike, labels: Titles = {}): string {
  const ops = w.ops.length
    ? WEBHOOK_OPS.filter((o) => w.ops.includes(o.op))
        .map((o, i) => (i == 0 ? o.label : o.label.charAt(0).toLowerCase() + o.label.slice(1)))
        .join(', ')
    : m.say.everyChange();
  const where = w.collections.length ? w.collections.map((c) => labels[c] ?? c).join(', ') : m.say.allCollections();
  return `${ops} · ${where}${w.drafts ? m.say.draftsToo() : ''}`;
}

/** A delivery's status as a badge. */
export function deliveryStatus(d: { status: string; attempts: number }): { label: string; tone: string } {
  if (d.status == 'delivered') return { label: m.say.delivered(), tone: 'success' };
  if (d.status == 'failed') return { label: m.say.failed(), tone: 'danger' };
  return d.attempts ? { label: m.say.retrying({ n: d.attempts }), tone: 'warning' } : { label: m.say.waiting(), tone: 'neutral' };
}

/** "12 events", "1 event", or "Test". */
export function deliveryWhat(d: { event_count: number; payload: unknown }): string {
  const test = d.payload && typeof d.payload == 'object' && (d.payload as { test?: unknown }).test === true;
  if (test) return m.say.test();
  return d.event_count == 1 ? m.say.oneEvent() : m.say.events({ n: d.event_count });
}

export function prettyJson(v: unknown): string {
  return JSON.stringify(v, null, 2);
}

/** A webhook as the admin API returns it. */
export interface Webhook extends WebhookLike {
  id: string;
  created_by: string;
  created_at: string;
  updated_at: string;
}

/** No webhook selected (typed for state). */
export function noWebhook(): Webhook | null {
  return null;
}

/** The form with some fields changed (and not saved yet). */
export function webhookWith(f: WebhookForm, change: Partial<WebhookLike>): WebhookForm {
  return { ...f, ...change, saved: false };
}

/** Models by name, for showing a collection's label. */
export function modelLabels(models: { name: string; label: string }[] | null): Titles {
  return Object.fromEntries((models ?? []).map((model) => [model.name, model.label]));
}

/** The names of all models, in the order the rail shows them. */
export function modelNames(models: { name: string }[] | null): string[] {
  return (models ?? []).map((model) => model.name);
}

/** A model as a choice in a list of checkboxes. */
export interface ModelChoice {
  name: string;
  label: string;
}

// Wiki: the page tree, moves, links and search -------------------------------------------------

/** A page in the admin tree (`GET …/tree`), in tree order. */
export interface TreeNode {
  id: string;
  parent_id?: string | null;
  title?: string | null;
  slug: string;
  path: string;
  position: string;
  depth: number;
  children: number;
  status: string;
  published: boolean;
  type?: string | null;
  /** Localized models: the language shown (the default one where the page has no version in the one asked for). */
  locale?: string | null;
}

/** A row of the tree view: the node, whether it is open, and the label to show. */
export interface TreeRow {
  node: TreeNode;
  open: boolean;
  label: string;
}

/** The rows to show: every page whose ancestors are all open (`closed` lists the closed ones). */
export function treeRows(items: readonly TreeNode[] | null | undefined, closed: readonly string[]): TreeRow[] {
  const shut = new Set(closed);
  const out: TreeRow[] = [];
  // Depth of the closed page whose subtree is being skipped, or 0.
  let skipBelow = 0;
  for (const node of items ?? []) {
    if (skipBelow && node.depth > skipBelow) continue;
    skipBelow = 0;
    const open = !shut.has(node.id);
    out.push({ node, open, label: node.title || node.slug || node.id });
    if (!open && node.children > 0) skipBelow = node.depth;
  }
  return out;
}

export function noIds(): string[] {
  return [];
}

/** `closed` with `id` opened or closed. */
export function flipped(closed: readonly string[], id: string): string[] {
  return closed.includes(id) ? closed.filter((x) => x != id) : [...closed, id];
}

/** Every page with children closed, or none. */
export function allClosed(items: readonly TreeNode[] | null | undefined): string[] {
  return (items ?? []).filter((n) => n.children > 0).map((n) => n.id);
}

/** The ids of a page and every page below it. */
function subtree(items: readonly TreeNode[], id: string): Set<string> {
  const out = new Set<string>([id]);
  for (const n of items) if (n.parent_id && out.has(n.parent_id)) out.add(n.id);
  return out;
}

/** Where a page can move: the top level, or any page that is not the page itself or below it. */
export function moveParents(items: readonly TreeNode[] | null | undefined, id: string): Choice[] {
  const all = items ?? [];
  const below = subtree(all, id);
  return [
    { value: '', label: m.say.topLevel() },
    ...all.filter((n) => !below.has(n.id)).map((n) => ({ value: n.id, label: `${'\u2003'.repeat(n.depth - 1)}${n.title || n.slug}` })),
  ];
}

/** The places among the new parent's children: first, or after one of them (not the page itself). */
export function movePlaces(items: readonly TreeNode[] | null | undefined, id: string, parent: string): Choice[] {
  const siblings = (items ?? []).filter((n) => (n.parent_id ?? '') == parent && n.id != id);
  return [{ value: '', label: m.say.first() }, ...siblings.map((n) => ({ value: n.id, label: m.say.after({ title: n.title || n.slug }) }))];
}

/** Where a page is now: its parent and the sibling before it, as the move dialog starts. */
export interface MovePlan {
  id: string;
  title: string;
  parent: string;
  after: string;
}

export function noMove(): MovePlan | null {
  return null;
}

export function movePlan(items: readonly TreeNode[] | null | undefined, node: TreeNode): MovePlan {
  const parent = node.parent_id ?? '';
  const siblings = (items ?? []).filter((n) => (n.parent_id ?? '') == parent);
  const i = siblings.findIndex((n) => n.id == node.id);
  return { id: node.id, title: node.title || node.slug, parent, after: i > 0 ? siblings[i - 1]!.id : '' };
}

/** The plan with another parent: placed first among its new siblings. */
export function moveTo(plan: MovePlan, parent: string): MovePlan {
  return { ...plan, parent, after: '' };
}

/** A page that links to another (`GET …/backlinks`). */
export interface Backlink {
  id: string;
  collection: string;
  title?: string | null;
  path?: string | null;
  fields: string[];
  status: string;
}

/** The entries that still link here, from a refused delete (409 `entry_linked`); else null. */
export function linkedOf(error: { status: number | null; body: unknown } | null): Backlink[] | null {
  if (!error || error.status != 409) return null;
  const body = error.body as { code?: string; backlinks?: Backlink[] } | null;
  return body?.code == 'entry_linked' ? (body.backlinks ?? []) : null;
}

export function noLinked(): Backlink[] | null {
  return null;
}

/** A Markdown link to an entry, as the link picker inserts it. */
export function entryLink(ref: { id: string; title: string }): string {
  const label = ref.title.replace(/([\\[\]])/g, '\\$1');
  return `[${label}](entry:${ref.id})`;
}

/** Which Markdown field asked for a link, or null. */
export function noLinkPick(): string | null {
  return null;
}

/** A search result's snippet, cut at the matches. */
export interface SnippetPart {
  text: string;
  hit: boolean;
}

/** Whether a model has a Markdown field (and so links between entries). */
export function hasMarkdown(model: ModelLike | null | undefined): boolean {
  return fieldsOf(model).some((f) => f.widget == 'markdown' || f.blocks.some((b) => b.fields.some((x) => x.widget == 'markdown')));
}

/** Whether a collection's list shows the page tree: a tree, with no search or filter set. */
export function showTree(model: { kind: string } | null | undefined, url: { q?: string | null; status?: string | null; links?: string | null }): boolean {
  return model?.kind == 'tree' && !url.q && !url.status && !url.links;
}
export const noRef = (): Ref | null => null;

// ---- Languages ----

/** One language version of an entry (the spec's `VariantStatus`). */
export interface Variant {
  locale: string;
  status: string;
  changed: boolean;
}

/** The languages of a localized model, the default first; none for other models. */
export function localesOf(model: ModelLike | null | undefined): string[] {
  return model?.localized ? (model.locales ?? []) : [];
}

/** The language a page works in: `wanted` when the model has it, else the default (`''` when not localized). */
export function localeOf(model: ModelLike | null | undefined, wanted: string | null | undefined): string {
  const all = localesOf(model);
  return wanted && all.includes(wanted) ? wanted : (all[0] ?? '');
}

/** The name of a language in the page's, e.g. `German (de)`; the code alone when the browser does not know it. */
export function localeName(code: string): string {
  try {
    const name = new Intl.DisplayNames([writing()], { type: 'language' }).of(code);
    return name && name != code ? `${name} (${code})` : code;
  } catch {
    return code;
  }
}

/** One language in a language switcher: its badge, and whether it is the one shown. */
export interface LocaleChip {
  locale: string;
  label: string;
  tone: 'neutral' | 'success' | 'warning' | 'danger';
  /** No version in this language yet. */
  missing: boolean;
  current: boolean;
}

/** Every language of the model with the status of the entry's version in it. */
export function localeChips(model: ModelLike | null | undefined, variants: readonly Variant[] | null | undefined, current: string): LocaleChip[] {
  return localesOf(model).map((locale) => {
    const v = variants?.find((x) => x.locale == locale);
    const s = v ? statusOf(v) : null;
    return {
      locale,
      label: s ? `${locale.toUpperCase()} · ${s.label}` : `${locale.toUpperCase()} · ${m.say.missing()}`,
      tone: s?.tone ?? 'danger',
      missing: !v,
      current: locale == current,
    };
  });
}

/** The languages an entry has when a load failed with 404 `not_translated`, else null. */
export function notTranslated(error: { status: number | null; body: unknown } | null | undefined): string[] | null {
  if (error?.status != 404 || !error.body || typeof error.body != 'object') return null;
  const b = error.body as { code?: unknown; locales?: unknown };
  return b.code == 'not_translated' && Array.isArray(b.locales) ? b.locales.filter((l): l is string => typeof l == 'string') : null;
}

/** Whether an entry's page has nothing to edit: the entry is not there, or not in this language. An entry that was
 *  there when the page opened (`form.entry`) keeps its form, with what was typed. */
export function nothingToEdit(form: Form, error: { status: number | null; body: unknown } | null | undefined): boolean {
  return !!notTranslated(error) || (!!error && !form.entry);
}

/** `?locale=…&space=…` for links that keep the page's language and space, without what is the default. */
export function pageQuery(model: ModelLike | null | undefined, locale: string | null | undefined, space?: string | null): string {
  const all = localesOf(model);
  const params = new URLSearchParams();
  if (locale && all.length && locale != all[0]) params.set('locale', locale);
  if (space) params.set('space', space);
  return params.size ? `?${params}` : '';
}

export const noLocales = (): string[] => [];

// Blocks: a field holding a list of items, each of a kind with its own fields --------------------

type Item = { [k: string]: unknown };

/** A blocks value as a list of items (anything else as none). */
function blockList(value: unknown): Item[] {
  return Array.isArray(value) ? value.filter((x): x is Item => !!x && typeof x == 'object' && !Array.isArray(x)) : [];
}

// Items carry no id of their own, and the form's state holds copies of what it is given, so the
// widget keeps its own list of row keys beside the items (state `keys`) and changes it with every add,
// remove and move. A row (its open state, its editor and its focus, the sortable's focus) then stays
// with its item. Missing keys are the index (`i3`): a list loaded or restored starts that way.
let nextKey = 0;

/** The row keys for a list of `count` items: `keys`, filled up with index keys or cut. */
export function blockKeys(keys: readonly string[], count: number): string[] {
  return Array.from({ length: count }, (_, i) => keys[i] ?? `i${i}`);
}

/** The keys after adding an item at the end. */
export function keysAdded(keys: readonly string[], count: number): string[] {
  return [...blockKeys(keys, count), `n${++nextKey}`];
}

/** The keys after removing item `index`. */
export function keysRemoved(keys: readonly string[], count: number, index: number): string[] {
  return blockKeys(keys, count).filter((_, i) => i != index);
}

/** The keys after a move (`from` to `to`). */
export function keysMoved(keys: readonly string[], count: number, move: { from: number; to: number }): string[] {
  const list = blockKeys(keys, count);
  const [k] = list.splice(move.from, 1);
  if (k) list.splice(move.to, 0, k);
  return list;
}

/** The number of items of a blocks value. */
export function blockCount(value: unknown): number {
  return blockList(value).length;
}

/** An item as the blocks widget shows it. */
export interface BlockRow {
  key: string;
  index: number;
  item: Item;
  /** Null for an item of a kind the model no longer has. */
  kind: BlockKind | null;
  /** `Command 2`, for the handle and the announcements. */
  name: string;
  /** The item's first text, for a closed item. */
  summary: string;
}

/** The rows of a blocks field. */
export function blockRows(field: Field, value: unknown, keys: readonly string[]): BlockRow[] {
  const ks = blockKeys(keys, blockList(value).length);
  return blockList(value).map((item, index) => {
    const kind = field.blocks.find((b) => b.name == item['type']) ?? null;
    const first = kind?.fields.find((f) => typeof item[f.name] == 'string' && item[f.name] && f.widget != 'media' && f.widget != 'relation');
    const text = first ? String(item[first.name]).replace(/\s+/g, ' ').trim() : '';
    return {
      key: ks[index]!,
      index,
      item,
      kind,
      name: `${kind?.label ?? String(item['type'] ?? m.say.item())} ${index + 1}`,
      summary: text.length > 80 ? `${text.slice(0, 79)}…` : text,
    };
  });
}

/** The fields of an item, named by their place (`steps.2.title`) for ids, errors and pickers. */
export function blockFields(field: Field, row: BlockRow): Field[] {
  return (row.kind?.fields ?? []).map((f) => ({ ...f, name: `${field.name}.${row.index}.${f.name}` }));
}

/** The value with a new item of `kind` at the end. */
export function blockAdded(value: unknown, kind: string): Item[] {
  return [...blockList(value), { type: kind }];
}

/** The value without item `index`. */
export function blockRemoved(value: unknown, index: number): Item[] {
  return blockList(value).filter((_, i) => i != index);
}

/** The value after a drop or a keyboard move of the sortable (`from` to `to`). */
export function blockMoved(value: unknown, move: { from: number; to: number }): Item[] {
  const list = [...blockList(value)];
  const [it] = list.splice(move.from, 1);
  if (it) list.splice(move.to, 0, it);
  return list;
}

/** The value with one field of an item set (`name` as [`blockFields`] names it); empty values are left out. */
export function blockSet(value: unknown, name: string, v: unknown): Item[] {
  const [, index, sub] = name.split('.');
  return blockList(value).map((item, i) => {
    if (i != Number(index) || !sub) return item;
    const next: Item = { ...item };
    if (clean(v) === null) delete next[sub];
    else next[sub] = v;
    return next;
  });
}

/** The keys of the items closed by hand: none at first. */
export function noKeys(): string[] {
  return [];
}

// The page tree by drag and drop: one sortable per sibling group, and pages dropped onto a page ----

/** The pages directly under `parent` (`''`: the top level), in order. */
export function treeChildren(items: readonly TreeNode[] | null | undefined, parent: string): TreeNode[] {
  return (items ?? []).filter((n) => (n.parent_id ?? '') == parent);
}

/** A page's name in the tree. */
export function nodeLabel(n: TreeNode): string {
  return n.title || n.slug || n.id;
}

/** The move a sortable's drop makes in the group under `parent`: after its new previous sibling. */
export function reorderPlan(items: readonly TreeNode[] | null | undefined, parent: string, move: { key: string; after: string | null }): MovePlan {
  const n = (items ?? []).find((x) => x.id == move.key);
  return { id: move.key, title: n ? nodeLabel(n) : move.key, parent, after: move.after ?? '' };
}

/** The move of page `id` dropped onto page `target` (`''`: the top level): last below it. */
export function dropPlan(items: readonly TreeNode[] | null | undefined, id: string, target: string): MovePlan {
  const n = (items ?? []).find((x) => x.id == id);
  const after = treeChildren(items, target).filter((x) => x.id != id).pop()?.id ?? '';
  return { id, title: n ? nodeLabel(n) : id, parent: target, after };
}

/** Whether page `id` may not be dropped onto `target` (`''`: the top level): itself, a page below it, its own
 *  parent (nothing would change), or a page whose type does not take it. */
export function dropRefused(items: readonly TreeNode[] | null | undefined, id: string, target: string, types: readonly PageType[], rootTypes: readonly string[] | null = null): boolean {
  if (!id) return false;
  const all = items ?? [];
  const n = all.find((x) => x.id == id);
  if (!n || (n.parent_id ?? '') == target) return true;
  if (target && subtree(all, id).has(target)) return true;
  if (!types.length || !n.type) return false;
  const allowed = target ? types.find((t) => t.name == all.find((x) => x.id == target)?.type)?.children : rootTypes;
  return !!allowed && !allowed.includes(n.type);
}

/** The model's `root_types`, or null when every type may be at the top. */
export function rootTypes(model: ModelLike | null | undefined): string[] | null {
  const r = model?.schema['x-cms-root-types'];
  return Array.isArray(r) ? r.filter((x): x is string => typeof x == 'string') : null;
}

/** The label that follows a dragged page. */
export function dragLabel(items: readonly TreeNode[] | null | undefined, id: string): string {
  const n = (items ?? []).find((x) => x.id == id);
  return n ? nodeLabel(n) : '';
}

export const noDrag = (): string => '';
export const noPlan = (): MovePlan | null => null;

// ---- Scheduling ----

/** What a version has scheduled, as short lines (`Publishes 24 Jan 2026, 09:00`). */
export function scheduleLines(entry: EntryLike | null | undefined, locale = writing()): string[] {
  if (!entry) return [];
  const out: string[] = [];
  if (entry.publish_at) out.push(m.say.publishes({ date: shortDate(entry.publish_at, locale) }));
  if (entry.unpublish_at) out.push(m.say.unpublishes({ date: shortDate(entry.unpublish_at, locale) }));
  return out;
}

/** That a scheduled publish or unpublish did not happen, and why; '' when none failed. */
export function scheduleFailure(entry: EntryLike | null | undefined, locale = writing()): string {
  const failed = entry?.schedule_failed;
  if (!failed) return '';
  const say = { date: shortDate(failed.at, locale), why: errorText({ body: failed, message: failed.message }) };
  return failed.op == 'publish' ? m.say.publishFailed(say) : m.say.unpublishFailed(say);
}

/** The schedule dialog's fields: `datetime-local` values. */
export interface ScheduleForm {
  publishAt: string;
  unpublishAt: string;
}

export function scheduleForm(entry: EntryLike | null | undefined): ScheduleForm {
  return { publishAt: toLocalInput(entry?.publish_at), unpublishAt: toLocalInput(entry?.unpublish_at) };
}

/** The local `datetime-local` value of now, the earliest a schedule can pick. */
export function nowLocal(): string {
  return toLocalInput(new Date().toISOString());
}

// ---- Recent changes ----

/** A change, as `GET /admin/api/changes` returns it. */
export interface Change {
  seq: number;
  at: string;
  op: string;
  collection: string;
  id: string;
  title?: string | null;
  path?: string | null;
  old_path?: string | null;
  rev?: number | null;
  by: string;
  by_name?: string | null;
  message?: string | null;
  exists: boolean;
  locale?: string | null;
}

/** The changes of one day. */
export interface ChangeDay {
  day: string;
  items: Change[];
}

/** Changes (newest first) by day, in the reader's time zone. */
export function changeDays(changes: readonly Change[] | null | undefined, now = new Date(), locale = writing()): ChangeDay[] {
  const nameOf = (d: Date) => d.toLocaleDateString(locale, { dateStyle: 'full' });
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const names: { [day: string]: string } = { [nameOf(now)]: m.say.today(), [nameOf(yesterday)]: m.say.yesterday() };
  const out: ChangeDay[] = [];
  for (const c of changes ?? []) {
    const name = nameOf(new Date(c.at));
    const day = names[name] ?? name;
    if (out.at(-1)?.day != day) out.push({ day, items: [] });
    out.at(-1)!.items.push(c);
  }
  return out;
}

export function changeTime(at: string, locale = writing()): string {
  return new Date(at).toLocaleTimeString(locale, { timeStyle: 'short' });
}

/** What the change was about: the title, else the path, else the model (a singleton) or the id. */
export function changeTitle(c: Change, models: readonly ModelLike[]): string {
  const model = models.find((x) => x.name == c.collection);
  return c.title || (c.path ? `/${c.path}` : model?.kind == 'singleton' ? model.label : c.id);
}

/** Whether a change saved something to compare with the revision before it. */
export function hasDiff(c: Change): boolean {
  return c.exists && (c.rev ?? 0) > 1 && (c.op == 'update' || (c.op == 'move' && c.path != c.old_path));
}

/** Who did what: `Ana edited this`, `Ana moved this from /a to /b`. */
export function changeText(c: Change): string {
  const who = c.by_name || (c.by.startsWith('key:') ? m.say.anApiKey() : c.by);
  switch (c.op) {
    case 'create': return m.say.didCreate({ who });
    case 'update': return m.say.didUpdate({ who });
    case 'publish': return m.say.didPublish({ who });
    case 'unpublish': return m.say.didUnpublish({ who });
    case 'delete': return m.say.didDelete({ who });
    case 'move': return c.path == c.old_path ? m.say.didReorder({ who }) : m.say.didMove({ who, from: c.old_path ?? '', to: c.path ?? '' });
    default: return `${who} ${c.op}`;
  }
}

/** Whether a change was to a singleton, whose page is `/admin/s/<name>`. */
export function isSingleton(c: Change, models: readonly ModelLike[]): boolean {
  return models.some((model) => model.name == c.collection && model.kind == 'singleton');
}

// --- The trash -------------------------------------------------------------------------------------

/** A deleted entry (or language version of one), as `GET …/trash` lists it. */
export interface Trashed {
  id: string;
  entry_id: string;
  title?: string | null;
  slug?: string | null;
  path?: string | null;
  locale?: string | null;
  deleted_by: string;
  deleted_by_name?: string | null;
  deleted_at: string;
  purge_at?: string | null;
}

export function trashTitle(t: Trashed): string {
  return t.title || t.slug || t.entry_id;
}

/** Who deleted it and when, and how long it is kept: `Deleted by Ana, Mar 1, 2030, 9:00 AM · kept for 29 more days`. */
export function trashText(t: Trashed, now = new Date(), locale = writing()): string {
  const who = t.deleted_by_name || (t.deleted_by.startsWith('key:') ? m.say.byApiKey() : t.deleted_by);
  const deleted = m.say.deletedBy({ who, date: shortDate(t.deleted_at, locale) });
  if (!t.purge_at) return deleted;
  const left = (new Date(t.purge_at).getTime() - now.getTime()) / 86_400_000;
  const days = Math.round(left);
  return left < 1 ? m.say.keptHours({ deleted }) : days == 1 ? m.say.keptDay({ deleted }) : m.say.keptDays({ deleted, n: days });
}

/** What the trash page links to once something is back. */
export interface Restored {
  id: string;
  locale: string;
  title: string;
}

export function notRestored(): Restored | null {
  return null;
}

export function restoredFrom(t: Trashed): Restored {
  return { id: t.entry_id, locale: t.locale ?? '', title: trashTitle(t) };
}

/** Why something could not be restored; for a content type that changed since, with the fields that do not fit it. */
export function restoreError(t: Trashed, error: Failure & { detail?: string | null; message: string }): string {
  const errors = formErrors(error);
  const fields = Object.entries(errors.fields).map(([name, message]) => `${name}: ${message}`);
  return m.say.notRestored({ title: trashTitle(t), why: [...errors.general, ...fields].join('; ') || saidError(error) });
}

// --- Users ---------------------------------------------------------------------------------------

export interface UserLike {
  id: string;
  subject: string;
  name?: string | null;
  email?: string | null;
  role?: string | null;
  collections?: string[] | null;
  last_seen_at?: string | null;
}

/** The roles an admin can give, and "no role", in the order the Users page offers them. */
export const ROLES: readonly { value: '' | 'admin' | 'editor' | 'author' | 'viewer'; label: string }[] = [
  { value: '', get label() { return m.say.noRole(); } },
  { value: 'admin', get label() { return m.say.admin(); } },
  { value: 'editor', get label() { return m.say.editor(); } },
  { value: 'author', get label() { return m.say.author(); } },
  { value: 'viewer', get label() { return m.say.viewer(); } },
];

export function noUser(): UserLike | null {
  return null;
}

/** The role a select's value stands for: `''` is no role. */
export function roleOrNull(value: string): 'admin' | 'editor' | 'author' | 'viewer' | null {
  return value == 'admin' || value == 'editor' || value == 'author' || value == 'viewer' ? value : null;
}

/** A role by itself, beside a name: "editor". */
export function roleName(role: string | null | undefined): string {
  if (getLocale() == 'en') return role ?? '';
  return [...ROLES, ...SPACE_ROLES].find((r) => r.value == role)?.label ?? role ?? '';
}

/** A role in words, for a sentence: "an editor", or "without a role". */
export function roleLabel(role: string | null | undefined): string {
  if (!role) return m.say.withoutRole();
  return m.say.withRole({ role: getLocale() == 'en' ? (/^[aeiou]/.test(role) ? 'an ' : 'a ') + role : roleName(role) });
}

/** Whether someone may change anything: a viewer only reads. The server decides; this hides what it would refuse. */
export function canWrite(me: { role?: string | null } | null | undefined): boolean {
  return me?.role != 'viewer';
}

// Spaces ------------------------------------------------------------------------------------------

/** A space as the server lists it; `home` is the personal one. `role` is null for an admin who is not in it. */
export interface Space {
  id: string;
  name: string;
  personal: boolean;
  role?: string | null;
  created_at?: string | null;
  size?: { owners: { id: string; name?: string | null }[]; members: number; entries: number; media: number } | null;
}

/** The shared spaces of a list, by name. */
export function sharedSpaces<T extends Space>(spaces: readonly T[] | null | undefined): T[] {
  return (spaces ?? []).filter((s) => !s.personal).sort((a, b) => a.name.localeCompare(b.name));
}

/** The space with this id among those someone is in. */
export function spaceOf(spaces: readonly Space[] | null | undefined, id: string | null | undefined): Space | null {
  return (spaces ?? []).find((s) => s.id == id) ?? null;
}

/** The space to look in for the entries of the collection `name`: `space`, when it is kept in spaces. */
export function spaceFor(models: readonly ModelLike[], name: string | null, space: string | null | undefined): string {
  return space && models.find((model) => model.name == name)?.spaces ? space : '';
}

/** The collections every space has, for the rail. */
export function spaceModels<T extends ModelLike>(models: readonly T[]): T[] {
  return models.filter((model) => model.spaces);
}

/** Whether someone may change the entries of `model`: in a shared space its role decides, in their own space
 *  everyone may who has a role at all, elsewhere their role in the CMS. */
export function canEdit(
  me: { role?: string | null } | null | undefined,
  model: ModelLike | null | undefined,
  spaces: readonly Space[] | null | undefined,
  space: string | null | undefined,
): boolean {
  if (space && space != 'home') return canWriteIn(spaceOf(spaces, space));
  return isKept(model) ? !me || !!me.role : canWrite(me);
}

/** Whether someone may publish the entries of `model`: in a space everyone who writes there, elsewhere by their
 *  role in the CMS. */
export function canPublishIn(
  me: { role?: string | null } | null | undefined,
  model: ModelLike | null | undefined,
  spaces: readonly Space[] | null | undefined,
  space: string | null | undefined,
): boolean {
  return isKept(model) ? canEdit(me, model, spaces, space) : canPublish(me);
}

/** Whether someone may change what is in a space they are in. */
export function canWriteIn(space: Space | null | undefined): boolean {
  return space?.role == 'owner' || space?.role == 'editor';
}

/** Whether someone may change a file: their own space's always, a shared space's with a role there that may. */
export function canEditMedia(
  me: { role?: string | null } | null | undefined,
  media: MediaItem | null,
  spaces: readonly Space[] | null | undefined,
): boolean {
  if (!media?.space) return canWrite(me);
  return media.space == 'home' || canWriteIn(spaceOf(spaces, media.space));
}

export const SPACE_ROLES = [
  { value: 'viewer', get label() { return m.say.viewer(); } },
  { value: 'editor', get label() { return m.say.editor(); } },
  { value: 'owner', get label() { return m.say.owner(); } },
];

/** The role in a space a select's value stands for. */
export function spaceRole(value: string): 'viewer' | 'editor' | 'owner' {
  return value == 'owner' || value == 'editor' ? value : 'viewer';
}

const people = (n: number): string => (n == 1 ? m.say.person() : m.say.people({ n }));
const pages = (n: number): string => (n == 1 ? m.say.page() : m.say.pages({ n }));
const files = (n: number): string => (n == 1 ? m.say.file() : m.say.files({ n }));

/** How much a space holds, for admins: "3 people · 12 pages · 1 file". */
export function spaceSize(space: Space | null | undefined): string {
  const s = space?.size;
  return s ? [people(s.members), pages(s.entries), files(s.media)].join(' · ') : '';
}

/** What a refused delete of a space says it would take along, from a 409 `space_not_empty`; else null. */
export function spaceContents(body: unknown): string | null {
  const b = (body ?? {}) as { code?: unknown; entries?: unknown; media?: unknown };
  if (b.code != 'space_not_empty') return null;
  const parts: string[] = [];
  if (Number(b.entries)) parts.push(pages(Number(b.entries)));
  if (Number(b.media)) parts.push(files(Number(b.media)));
  return parts.length == 2 ? m.say.and({ a: parts[0]!, b: parts[1]! }) : (parts[0] ?? '');
}

export const noContents = (): string | null => null;

/** What the page of a space is about to add and has to tell: empty, or with the outcome of the last change. */
export function memberForm(saved = ''): { email: string; error: string; saved: string } {
  return { email: '', error: '', saved };
}

/** What to call a member. */
export function memberName(member: { id: string; name?: string | null }): string {
  return member.name || member.id;
}

/** Whether someone may publish. */
export function canPublish(me: { role?: string | null } | null | undefined): boolean {
  return canWrite(me) && me?.role != 'author';
}

/** What to call someone: their name, else their email, else the id their sign-in knows them by. */
export function userName(u: UserLike | null | undefined): string {
  return u ? (u.name || u.email || u.subject) : '';
}

/** People without a role first (they are waiting for one), then by name. */
export function usersInOrder<T extends UserLike>(users: readonly T[] | null | undefined): T[] {
  const key = (u: T) => userName(u).toLowerCase();
  return [...(users ?? [])].sort((a, b) => Number(a.role != null) - Number(b.role != null) || key(a).localeCompare(key(b)));
}

export * from './revisions';
export type { Comparison, DiffField, DiffLine, DiffPart } from './diff';
