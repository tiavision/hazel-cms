// The "Content types" pages: a content type's definition (the shape of a model file) as a form, and back. What the
// form does not know (content blocks, page types, `x-cms-url`, limits, ...) is kept as it is. Only these pages use
// this file: what it imports must not reach the others. Pure functions, tested in test/content-types.test.ts.
import { getLocale, m } from '@tiaforge-ui/sinter/messages';
import { fieldsOf, type Field, type ModelLike, type Widget } from './model';
import { BASE } from './base';
import { saidError, saidField } from './errors';

/** What goes in a field, in everyday words. */
export type Kind =
  | 'short' | 'long' | 'rich' | 'number' | 'yesno' | 'date' | 'datetime' | 'choice' | 'tags' | 'media' | 'relation'
  | 'slug' | 'blocks' | 'other';

type Schema = { [k: string]: unknown };

/** One field in the form. */
export interface TypeField {
  /** What the form knows it by, whatever its names become. */
  key: string;
  /** Its name in the API as saved; null for a new field. */
  was: string | null;
  name: string;
  /** Whether `name` still follows `label`. */
  auto: boolean;
  label: string;
  help: string;
  kind: Kind;
  role: 'title' | 'slug' | null;
  required: boolean;
  many: boolean;
  search: boolean;
  /** One per line. */
  choices: string;
  target: string;
  /** Only pictures, not any file. */
  pictures: boolean;
  /** The same in every language, where entries have a version per language. */
  shared: boolean;
  /** As it is saved. */
  raw: Schema | null;
}

/** A model as `GET /admin/api/models?counts=true` lists it. */
export interface TypeInfo extends ModelLike {
  public?: boolean;
  stored?: boolean;
  definition?: unknown;
  version?: string | null;
  entries?: number | null;
}

export interface TypeList {
  items: TypeInfo[];
  locales: string[];
}

/** The form of one content type. */
export interface TypeForm {
  /** Whether what it is about has been read. */
  ready: boolean;
  /** Its name in the API as saved; null for a new one. */
  was: string | null;
  name: string;
  auto: boolean;
  label: string;
  savedLabel: string;
  kind: string;
  public: boolean;
  /** Whether entries take comments. */
  comments: boolean;
  localized: boolean;
  /** Entries have a version per language already, which stays. */
  wasLocalized: boolean;
  fields: TypeField[];
  saved: TypeField[];
  /** Changed here, not in a model file. */
  editable: boolean;
  entries: number | null;
  version: string | null;
  definition: Schema;
  /** What it was when loaded, to tell whether anything changed. */
  base: string;
  /** The page types, which are changed elsewhere. */
  pageTypes: string[];
  /** The names fields of page types have. */
  typeFields: string[];
}

const obj = (v: unknown): Schema => (v && typeof v == 'object' && !Array.isArray(v) ? (v as Schema) : {});
const copy = <T>(v: T): T => JSON.parse(JSON.stringify(v)) as T;
const text = (v: unknown): string => (typeof v == 'string' ? v : '');

// ---- Names in the API ----

const UMLAUTS: { [c: string]: string } = { ä: 'ae', ö: 'oe', ü: 'ue', ß: 'ss', æ: 'ae', ø: 'o', œ: 'oe' };

/** `Größe (cm)` → `groesse_cm`: what a name in the API is made of; '' when nothing of it can be used. */
export function apiName(label: string, between: '_' | '-'): string {
  return label
    .toLowerCase()
    .normalize('NFC')
    .replace(/[äöüßæøœ]/g, (c) => UMLAUTS[c]!)
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .replace(/[^a-z0-9]+/g, between)
    .replace(/^[^a-z]+/, '')
    .slice(0, 60)
    .replace(/[_-]+$/, '');
}

function unused(name: string, taken: readonly string[], between: '_' | '-'): string {
  if (!taken.includes(name)) return name;
  let n = 2;
  while (taken.includes(`${name}${between}${n}`)) n++;
  return `${name}${between}${n}`;
}

/** Names the API needs for itself (RESERVED_NAMES in crates/hazel-cms-core/src/model.rs). */
const RESERVED = ['admin', 'auth', 'changes', 'collections', 'events', 'media', 'models', 'search', 'singletons'];

/** The names no other field can have: those in use, and those whose content a save still has to remove. */
function takenBy(form: TypeForm, key: string): string[] {
  const others = [...form.fields, ...form.saved].filter((f) => f.key != key);
  return [...others.map((f) => f.name), ...others.flatMap((f) => (f.was ? [f.was] : [])), ...form.typeFields];
}

// ---- Reading ----

function kindOf(raw: Schema): Kind {
  const items = raw['type'] == 'array' ? obj(raw['items']) : null;
  const one = items ?? raw;
  const widget = raw['x-cms-widget'];
  if (raw['type'] == 'blocks' || widget == 'blocks') return 'blocks';
  if (one['x-cms-relation']) return 'relation';
  if (one['x-cms-media']) return 'media';
  if (Array.isArray(one['enum'])) return one['enum'].every((v) => typeof v == 'string') ? 'choice' : 'other';
  if (items) return items['type'] == 'string' && (!widget || widget == 'tags') ? 'tags' : 'other';
  switch (raw['type']) {
    case 'string':
      if (raw['format'] == 'date') return 'date';
      if (raw['format'] == 'date-time') return 'datetime';
      if (widget == 'markdown') return 'rich';
      return widget == 'textarea' ? 'long' : !widget || widget == 'text' ? 'short' : 'other';
    case 'integer':
    case 'number':
      return 'number';
    case 'boolean':
      return 'yesno';
    default:
      return 'other';
  }
}

/** The part of a field that one value is described by: the items of a list, else the field itself. */
const oneOf = (raw: Schema): Schema => (raw['type'] == 'array' ? obj(raw['items']) : raw);

function readField(name: string, raw: Schema, role: TypeField['role']): TypeField {
  const shown = fieldsOf({ name: '', label: '', kind: '', schema: { properties: { [name]: raw } } })[0]!;
  const one = oneOf(raw);
  const labels = obj(one['x-cms-labels']);
  const kind = role == 'slug' ? 'slug' : kindOf(raw);
  return {
    key: name, was: name, name, auto: false, label: shown.label, help: shown.help ?? '', kind, role,
    required: raw['required'] === true,
    many: raw['type'] == 'array',
    search: !!raw['x-cms-search'],
    choices: kind == 'choice' ? (one['enum'] as string[]).map((v) => text(labels[v]) || v).join('\n') : '',
    target: text(one['x-cms-relation']),
    pictures: text(one['x-cms-media']).split(',').every((t) => t.trim().startsWith('image/')),
    shared: raw['x-cms-localized'] === false,
    raw,
  };
}

/** The definition of a model; of one from a file, which the API doesn't return, as much as the form shows. */
function definitionOf(t: TypeInfo): Schema {
  if (t.definition) return copy(obj(t.definition));
  const required = Array.isArray(t.schema['required']) ? (t.schema['required'] as string[]) : [];
  const fields = Object.entries(obj(t.schema['properties'])).map(([name, p]) => [name, { ...obj(p), ...(required.includes(name) ? { required: true } : {}) }]);
  return { title_field: t.title_field, slug_field: t.slug_field, fields: Object.fromEntries(fields) as Schema, types: t.schema['x-cms-types'] };
}

/** The form of a content type that is there. */
export function typeForm(t: TypeInfo): TypeForm {
  const definition = definitionOf(t);
  const role = (name: string) => (name == definition['title_field'] ? 'title' : name == definition['slug_field'] ? 'slug' : null);
  const fields = Object.entries(obj(definition['fields'])).map(([name, raw]) => readField(name, obj(raw), role(name)));
  const types = Object.entries(obj(definition['types']));
  const form: TypeForm = {
    ready: true, was: t.name, name: t.name, auto: false, label: t.label, savedLabel: t.label, kind: t.kind,
    public: t.public !== false, comments: definition['x-cms-comments'] !== false, localized: !!t.localized, wasLocalized: !!t.localized, fields, saved: copy(fields),
    editable: !!t.stored && !t.personal && !t.spaces, entries: t.entries ?? null, version: t.version ?? null, definition, base: '',
    pageTypes: types.map(([name, d]) => text(obj(d)['label']) || name),
    typeFields: types.flatMap(([, d]) => (Array.isArray(obj(d)['fields']) ? [] : Object.keys(obj(obj(d)['fields'])))),
  };
  return { ...form, base: stateOf(form) };
}

let made = 0;

/** A field that isn't there yet. */
export function newField(kind: Kind, over: Partial<TypeField> = {}): TypeField {
  return {
    key: `new ${++made}`, was: null, name: '', auto: true, label: '', help: '', kind, role: null, required: false, many: false,
    search: ['short', 'long', 'rich', 'tags'].includes(kind), choices: '', target: '', pictures: true, shared: false, raw: null, ...over,
  };
}

const slugField = () => newField('slug', { role: 'slug', label: m.types.slug(), name: 'slug', auto: false, help: m.types.slugHelp(), search: false });

/** The form of a new content type: a list whose entries have a title and a web address. */
export function newTypeForm(): TypeForm {
  const form: TypeForm = {
    ready: true, was: null, name: '', auto: true, label: '', savedLabel: '', kind: 'collection', public: true, comments: true, localized: false, wasLocalized: false,
    fields: [newField('short', { role: 'title', label: m.types.title(), name: 'title', auto: false, required: true, search: false }), slugField()],
    saved: [], editable: true, entries: 0, version: null, definition: {}, base: '', pageTypes: [], typeFields: [],
  };
  return { ...form, base: stateOf(form) };
}

/** Before the content types are loaded. */
export const noTypeForm = (): TypeForm => ({ ...newTypeForm(), ready: false, editable: false, fields: [] });

/** The form once the list is there: as it was edited, unless nothing was. */
export function loadedType(form: TypeForm, list: TypeList | null | undefined, name: string | null): TypeForm {
  if (form.ready && isChanged(form)) return form;
  if (name == null) return form.ready ? form : newTypeForm();
  const t = list?.items.find((x) => x.name == name);
  return t ? typeForm(t) : noTypeForm();
}

// ---- Editing ----

/** What a new content type is. A single entry has no web address. */
export function withKind(form: TypeForm, kind: string): TypeForm {
  const slug = form.fields.some((f) => f.role == 'slug');
  let fields = form.fields;
  if (kind == 'singleton') fields = fields.filter((f) => f.role != 'slug');
  else if (!slug) fields = [...fields.slice(0, 1), slugField(), ...fields.slice(1)];
  return { ...form, kind, fields };
}

/** Another name. That of a new content type also makes its name in the API. */
export function withLabel(form: TypeForm, label: string, types: readonly { name: string }[]): TypeForm {
  const name = form.was == null && form.auto ? typeName(label, types) : form.name;
  return { ...form, label, name };
}

const typeName = (label: string, types: readonly { name: string }[]): string =>
  label.trim() ? unused(apiName(label, '-') || 'type', [...types.map((t) => t.name), ...RESERVED], '-') : '';

/** Another name of the field being edited, with the name in the API that follows. */
export function relabelled(form: TypeForm, field: TypeField, label: string): TypeField {
  if (!field.auto) return { ...field, label };
  return { ...field, label, name: label.trim() ? unused(apiName(label, '_') || 'field', takenBy(form, field.key), '_') : '' };
}

export const fieldWith = (field: TypeField, over: Partial<TypeField>): TypeField => ({ ...field, ...over });

/** What is missing in the field being edited, or ''. */
export function fieldProblem(form: TypeForm, field: TypeField): string {
  if (!field.label.trim()) return m.types.needsName();
  if (!/^[a-z_][a-z0-9_]{0,62}$/.test(field.name)) return m.types.badFieldName();
  if (takenBy(form, field.key).includes(field.name)) return m.types.nameTaken({ name: field.name });
  if (field.kind == 'choice' && !linesOf(field.choices).length) return m.types.needsChoices();
  if (field.kind == 'relation' && !field.target) return m.types.needsTarget();
  return '';
}

/** What is missing in the form, or ''. */
export function typeProblem(form: TypeForm, types: readonly { name: string }[]): string {
  if (!form.label.trim()) return m.types.needsName();
  if (form.was == null) {
    if (!/^[a-z][a-z0-9_-]{0,62}$/.test(form.name)) return m.types.badTypeName();
    if (types.some((t) => t.name == form.name) || RESERVED.includes(form.name)) return m.types.nameTaken({ name: form.name });
  }
  return form.fields.length ? '' : m.types.needsField();
}

/** The form with the field as it was edited, or with the new one at the end. */
export function withField(form: TypeForm, field: TypeField): TypeForm {
  const f = { ...field, label: field.label.trim(), help: field.help.trim() };
  const there = form.fields.some((x) => x.key == f.key);
  return { ...form, fields: there ? form.fields.map((x) => (x.key == f.key ? f : x)) : [...form.fields, f] };
}

export function withoutField(form: TypeForm, key: string | undefined): TypeForm {
  return { ...form, fields: form.fields.filter((f) => f.key != key) };
}

/** The saved fields that are no longer in the form. */
export const removedFields = (form: TypeForm): TypeField[] => form.saved.filter((s) => !form.fields.some((f) => f.key == s.key));

/** The removed fields back in, where no other has taken their names since. */
export function withRemovedBack(form: TypeForm): TypeForm {
  return { ...form, fields: [...form.fields, ...copy(removedFields(form))] };
}

/** `New` or `Changed`, for a field of a content type that is there. */
export function markOf(form: TypeForm, field: TypeField): string {
  if (form.was == null) return '';
  const saved = form.saved.find((s) => s.key == field.key);
  if (!saved) return m.types.markNew();
  return JSON.stringify(saved) == JSON.stringify(field) ? '' : m.types.markChanged();
}

/** Whether what the field holds can no longer change, as there are entries. */
export const isSettled = (form: TypeForm, field: TypeField): boolean => field.was != null && form.entries !== 0;

export const canBeMany = (f: TypeField): boolean => ['choice', 'media', 'relation'].includes(f.kind);
export const canBeFound = (f: TypeField): boolean => ['short', 'long', 'rich', 'tags'].includes(f.kind) && f.role != 'title';
/** Whether the field's own settings are changed here; of the others only the name, the help and whether it is required. */
export const canBeRequired = (f: TypeField): boolean => f.role == null;
/** A field can stop being the same in every language, but not become it once the languages have their own. */
export const canBeShared = (form: TypeForm, f: TypeField): boolean => form.localized && f.role == null;
export const sharedIsSettled = (form: TypeForm, f: TypeField): boolean =>
  f.was != null && form.wasLocalized && !form.saved.some((s) => s.key == f.key && s.shared);

// ---- The definition ----

const linesOf = (lines: string): string[] => [...new Set(lines.split('\n').map((l) => l.trim()).filter(Boolean))];

/** The values of a choice: what is typed, except that a choice keeps the value it is stored as. */
function withChoices(one: Schema, lines: string): Schema {
  const labels = obj(one['x-cms-labels']);
  const stored = Array.isArray(one['enum']) ? (one['enum'] as string[]) : [];
  const values = linesOf(lines).map((l) => stored.find((v) => (text(labels[v]) || v) == l) ?? l);
  const kept = Object.entries(labels).filter(([v]) => values.includes(v));
  const out: Schema = { ...one, enum: values };
  if (kept.length) out['x-cms-labels'] = Object.fromEntries(kept);
  else delete out['x-cms-labels'];
  return out;
}

/** What a value of a field is, without its name, help and so on. */
function valueOf(f: TypeField): Schema {
  const string = { type: 'string' };
  switch (f.kind) {
    case 'long':
      return { ...string, 'x-cms-widget': 'textarea' };
    case 'rich':
      return { ...string, 'x-cms-widget': 'markdown' };
    case 'number':
      return { type: 'number' };
    case 'yesno':
      return { type: 'boolean' };
    case 'date':
      return { ...string, format: 'date' };
    case 'datetime':
      return { ...string, format: 'date-time' };
    case 'choice':
      return withChoices(string, f.choices);
    case 'tags':
      return { type: 'array', items: { ...string, minLength: 1 }, uniqueItems: true };
    case 'media':
      return { ...string, 'x-cms-media': f.pictures ? 'image/*' : '*/*' };
    case 'relation':
      return { ...string, 'x-cms-relation': f.target };
    default:
      return string;
  }
}

const listed = (f: TypeField): Schema => (f.many && canBeMany(f) ? { type: 'array', items: valueOf(f), uniqueItems: true } : valueOf(f));

function set(out: Schema, key: string, value: unknown, on: boolean): void {
  if (on) out[key] = value;
  else delete out[key];
}

/** A field as the definition has it: what is saved, with what was changed in the form. */
function fieldSchema(form: TypeForm, f: TypeField): Schema {
  const before = form.saved.find((s) => s.key == f.key);
  if (!before || !f.raw) {
    const out = { ...listed(f), 'x-cms-label': f.label };
    set(out, 'x-cms-help', f.help, !!f.help);
    set(out, 'x-cms-search', true, f.search && canBeFound(f));
    set(out, 'x-cms-localized', false, f.shared && canBeShared(form, f));
    if (f.required) Object.assign(out, { required: true }, ['short', 'long', 'rich'].includes(f.kind) ? { minLength: 1 } : {});
    return out;
  }
  let out = copy(f.raw);
  if (f.many != before.many || f.target != before.target || f.pictures != before.pictures) {
    const value = listed(f);
    const rest = Object.entries(out).filter(([k]) => !['type', 'items', 'uniqueItems', 'minItems', 'maxItems', 'enum', 'x-cms-labels', 'x-cms-media', 'x-cms-relation', 'x-cms-widget'].includes(k));
    out = { ...value, ...Object.fromEntries(rest) };
  } else if (f.choices != before.choices) {
    out = out['type'] == 'array' ? { ...out, items: withChoices(obj(out['items']), f.choices) } : withChoices(out, f.choices);
  }
  if (f.label != before.label) out['x-cms-label'] = f.label;
  if (f.help != before.help) set(out, 'x-cms-help', f.help, !!f.help);
  if (f.search != before.search) set(out, 'x-cms-search', true, f.search);
  if (f.required != before.required) set(out, 'required', true, f.required);
  if (f.shared != before.shared) set(out, 'x-cms-localized', false, f.shared);
  return out;
}

export interface Migrate {
  rename: { [from: string]: string };
  remove: string[];
}

/** What happens to the content of the fields that were renamed or removed. */
export function migrateOf(form: TypeForm): Migrate {
  const renamed = form.fields.filter((f) => f.was && f.was != f.name);
  return { rename: Object.fromEntries(renamed.map((f) => [f.was!, f.name])), remove: removedFields(form).map((f) => f.name) };
}

/** The list's columns and order, with the fields' new names and without the removed ones. */
function listOf(list: Schema, { rename, remove }: Migrate): Schema {
  const out = { ...list };
  if (Array.isArray(out['columns'])) {
    const columns = (out['columns'] as string[]).filter((c) => !remove.includes(c)).map((c) => rename[c] ?? c);
    set(out, 'columns', columns, columns.length > 0);
  }
  const sort = text(out['sort']);
  if (sort) {
    const down = sort.startsWith('-') ? '-' : '';
    const by = sort.slice(down.length);
    set(out, 'sort', down + (rename[by] ?? by), !remove.includes(by));
  }
  return out;
}

/** The form as the definition it stands for. */
export function definitionFrom(form: TypeForm): Schema {
  const out: Schema = { label: form.label.trim(), ...copy(form.definition) };
  out['label'] = form.label.trim();
  if (form.was == null) out['kind'] = form.kind;
  for (const role of ['title', 'slug'] as const) {
    const f = form.fields.find((x) => x.role == role);
    if (f) out[`${role}_field`] = f.name;
  }
  if (!form.public || 'public' in out) out['public'] = form.public;
  // What it says besides yes and no (how comments look) stays.
  if (form.comments != (out['x-cms-comments'] !== false)) set(out, 'x-cms-comments', false, !form.comments);
  if (form.localized || 'localized' in out) out['localized'] = form.localized;
  if (out['list']) {
    const list = listOf(obj(out['list']), migrateOf(form));
    set(out, 'list', list, Object.keys(list).length > 0);
  }
  out['fields'] = Object.fromEntries(form.fields.map((f) => [f.name, fieldSchema(form, f)]));
  return out;
}

/** Everything a save would send. */
const stateOf = (form: TypeForm): string => JSON.stringify([form.name, definitionFrom(form), migrateOf(form)]);

export const isChanged = (form: TypeForm): boolean => form.ready && stateOf(form) != form.base;

/** The form once it is saved, so that leaving the page asks nothing. */
export const settledForm = (form: TypeForm): TypeForm => ({ ...form, base: stateOf(form) });

// ---- Saving ----

/** The form after an attempt to save it. */
export const savedForm = (form: TypeForm, review: Review): TypeForm => (review.saved ? settledForm(form) : form);

/** What the server says about a change (`ModelChangeDetail`). */
export interface Detail {
  code: string;
  name?: string;
  label?: string;
  from?: string;
  entries?: number;
}

interface FieldError {
  path: string;
  message: string;
  code?: string | null;
  entries?: number | null;
}

/** The widgets that need nothing but the field. */
type PlainWidget = Exclude<Widget, 'relation' | 'media' | 'blocks' | 'markdown'>;

/** A field that must be filled in, where entries have nothing: `field` is how to ask for the value. */
export interface Ask {
  name: string;
  head: string;
  field: Field & { widget: PlainWidget };
  value: unknown;
  error: string;
}

/** What the review shows before a change is saved. */
export interface Review {
  lines: string[];
  /** What is lost. */
  losses: string[];
  asks: Ask[];
  /** What stands in the way and can't be solved here. */
  stops: string[];
  /** What websites have to change too, or ''. */
  sites: string;
  /** Whether the change is saved. */
  saved: boolean;
}

export const noReview = (): Review => ({ lines: [], losses: [], asks: [], stops: [], sites: '', saved: false });

/** The body of a PUT. `asks` are the values for entries that have none. */
export function putBody(form: TypeForm, asks: readonly Ask[]): Schema {
  const fill = Object.fromEntries(asks.filter((a) => isFilled(a.value)).map((a) => [a.name, a.value]));
  const migrate = { ...migrateOf(form), fill };
  const moves = Object.keys(migrate.rename).length + migrate.remove.length + Object.keys(fill).length;
  return { ...definitionFrom(form), ...(form.was != null && moves ? { migrate } : {}) };
}

const isFilled = (v: unknown): boolean => v != null && v !== '' && !(Array.isArray(v) && !v.length) && !(typeof v == 'number' && Number.isNaN(v));

export const allFilled = (review: Review): boolean => !review.stops.length && review.asks.every((a) => isFilled(a.value));

export function answered(review: Review, name: string, value: unknown): Review {
  return { ...review, asks: review.asks.map((a) => (a.name == name ? { ...a, value, error: '' } : a)) };
}

const entries = (n: number): string => (n == 1 ? m.types.oneEntry() : m.types.entries({ n }));

/** What the page calls the field (or else) of a change: the server knows no label of a field without one. */
function labelIn(form: TypeForm, d: Detail): string {
  const field = d.code.startsWith('field_') ? (d.code == 'field_removed' ? form.saved : form.fields).find((f) => f.name == d.name) : null;
  return field?.label ?? d.label ?? d.name ?? '';
}

/** One change in a sentence, or null when another one says it. `said` are the server's own words. */
function line(form: TypeForm, d: Detail, said: string): string | null {
  const field = form.fields.find((f) => f.name == d.name);
  const label = labelIn(form, d);
  switch (d.code) {
    case 'label':
      return m.types.nowCalled({ from: d.from ?? '', label });
    case 'public':
      return m.types.nowPublic();
    case 'not_public':
      return m.types.notPublic();
    case 'localized':
      return d.entries ? m.types.nowLocalizedWith() : m.types.nowLocalized();
    case 'field_added':
      return m.types.fieldAdded({ label, kind: field ? kindLabel(field.kind) : '' });
    case 'field_label':
      return m.types.nowCalled({ from: form.saved.find((f) => f.key == field?.key)?.label ?? d.from ?? '', label });
    case 'field_renamed':
      return m.types.fieldRenamed({ label, name: d.name ?? '', from: d.from ?? '' });
    case 'field_changed':
      return m.types.fieldChanged({ label });
    case 'field_required':
      return m.types.fieldRequired({ label });
    case 'field_optional':
      return m.types.fieldOptional({ label });
    case 'field_removed':
      return d.entries ? null : m.types.fieldRemoved({ label });
    case 'field_filled':
      return null;
    case 'order':
      return m.types.newOrder();
    case 'history_dropped':
      return m.types.historyDropped();
    default:
      return said;
  }
}

/**
 * The review of a change from what the server says to it: a 200 of the dry run, or a 422 when the content there is stands
 * in the way. `before` is the review so far, whose answers stay. Null when the refusal is about something else.
 */
export function reviewOf(form: TypeForm, answer: unknown, before: Review | null = null): Review | null {
  const body = obj(answer);
  if (!Array.isArray(body['details'])) return null;
  const details = body['details'] as Detail[];
  const said = (body['changes'] ?? []) as string[];
  const errors = (body['errors'] ?? []) as FieldError[];
  const removed = details.filter((d) => d.code == 'field_removed');
  const out: Review = {
    lines: details.flatMap((d, i) => line(form, d, said[i] ?? '') ?? []),
    losses: removed.flatMap((d) => (d.entries ? [m.types.fieldLost({ label: labelIn(form, d), entries: entries(d.entries) })] : [])),
    asks: before?.asks.map((a) => ({ ...a, error: '' })) ?? [],
    stops: [],
    sites: sitesNote(form),
    saved: false,
  };
  for (const e of errors) {
    const name = e.path.startsWith('/fields/') ? e.path.split('/')[2]! : '';
    const f = form.fields.find((x) => x.name == name);
    const ask = out.asks.find((a) => a.name == name);
    const n = entries(e.entries ?? 0);
    if (ask) ask.error = saidField(e);
    else if (f && e.code == 'no_value' && CAN_ASK.includes(f.kind)) out.asks.push(askFor(form, f, n));
    else if (f && e.code == 'no_value') out.stops.push(m.types.fillFirst({ label: f.label, entries: n }));
    else if (f && e.code == 'fixed') out.stops.push(m.types.isFixed({ label: f.label }));
    else if (f && e.entries) out.stops.push(m.types.noLongerFits({ label: f.label, entries: n, why: saidField(e) }));
    else out.stops.push(e.message);
  }
  return out;
}

const CAN_ASK: readonly Kind[] = ['short', 'long', 'rich', 'number', 'yesno', 'date', 'datetime', 'choice', 'tags'];

function askFor(form: TypeForm, f: TypeField, n: string): Ask {
  const { required: _, ...schema } = fieldSchema(form, f);
  const field = fieldsOf({ name: '', label: '', kind: '', schema: { properties: { [f.name]: schema } } })[0]!;
  // Formatted text in a small box: it is the same for all of them, and edited in each entry afterwards.
  const widget = field.widget == 'markdown' ? 'textarea' : (field.widget as PlainWidget);
  return {
    name: f.name, head: m.types.emptyIn({ label: f.label, entries: n }), value: f.kind == 'yesno' ? false : null, error: '',
    field: { ...field, name: `fill-${f.name}`, label: m.types.fillLabel({ label: f.label }), widget, required: false },
  };
}

/** What a website read and no longer finds, where the public API serves the content type. */
function sitesNote(form: TypeForm): string {
  const { rename, remove } = migrateOf(form);
  const gone = [...Object.keys(rename), ...remove];
  return form.public && gone.length ? m.types.sitesRead({ names: gone.join(', ') }) : '';
}

/** Why a content type could not be saved, when it is not about the content there is. */
export function saidRefusal(error: Parameters<typeof saidError>[0]): string {
  const errors = (obj(error?.body)['errors'] ?? []) as FieldError[];
  return errors.length ? errors.map((e) => e.message).join(' ') : saidError(error);
}

// ---- What the pages say ----

/** The kinds a field can have, with what each is for. */
export const KINDS: { kind: Kind; label: string; help: string }[] = [
  { kind: 'short', get label() { return m.types.short(); }, get help() { return m.types.shortHelp(); } },
  { kind: 'long', get label() { return m.types.long(); }, get help() { return m.types.longHelp(); } },
  { kind: 'rich', get label() { return m.types.rich(); }, get help() { return m.types.richHelp(); } },
  { kind: 'number', get label() { return m.types.number(); }, get help() { return m.types.numberHelp(); } },
  { kind: 'yesno', get label() { return m.types.yesno(); }, get help() { return m.types.yesnoHelp(); } },
  { kind: 'date', get label() { return m.types.date(); }, get help() { return m.types.dateHelp(); } },
  { kind: 'datetime', get label() { return m.types.datetime(); }, get help() { return m.types.datetimeHelp(); } },
  { kind: 'choice', get label() { return m.types.choice(); }, get help() { return m.types.choiceHelp(); } },
  { kind: 'tags', get label() { return m.types.tags(); }, get help() { return m.types.tagsHelp(); } },
  { kind: 'media', get label() { return m.types.media(); }, get help() { return m.types.mediaHelp(); } },
  { kind: 'relation', get label() { return m.types.relation(); }, get help() { return m.types.relationHelp(); } },
];

export function kindLabel(kind: Kind): string {
  if (kind == 'slug') return m.types.webAddress();
  if (kind == 'blocks') return m.types.blocks();
  return KINDS.find((k) => k.kind == kind)?.label ?? m.types.other();
}

/** What a content type can be. */
export const SHAPES: { kind: string; short: string; label: string; help: string }[] = [
  { kind: 'collection', get short() { return m.types.listKind(); }, get label() { return m.types.list(); }, get help() { return m.types.listHelp(); } },
  { kind: 'tree', get short() { return m.types.treeKind(); }, get label() { return m.types.tree(); }, get help() { return m.types.treeHelp(); } },
  { kind: 'singleton', get short() { return m.types.singleKind(); }, get label() { return m.types.single(); }, get help() { return m.types.singleHelp(); } },
];

export const shapeLabel = (kind: string): string => SHAPES.find((s) => s.kind == kind)?.short ?? kind;

/** `Short text, must be filled in, used as the title`. */
export function about(f: TypeField): string {
  return [kindLabel(f.kind), f.required ? m.types.mustBeFilled() : '', f.role == 'title' ? m.types.usedAsTitle() : ''].filter(Boolean).join(', ');
}

/** `List, 24 entries`. */
export const summary = (form: TypeForm): string => [shapeLabel(form.kind), ...(form.entries == null ? [] : [entries(form.entries)])].join(', ');

/** Where entries can be linked to: collections and trees that everyone here shares, and what is linked already. */
export function targets(types: readonly TypeInfo[], now: string): { name: string; label: string }[] {
  return types.filter((t) => t.name == now || (t.kind != 'singleton' && !t.personal && !t.spaces)).map((t) => ({ name: t.name, label: t.label }));
}

export const fieldCount = (t: TypeInfo): number => Object.keys(obj(t.schema['properties'])).length;
export const typeCount = (t: TypeInfo): string => (t.entries == null ? '–' : t.entries.toLocaleString(getLocale()));

/** Where a website reads the entries, and what fetches the types for a site's code. */
export const readAt = (form: TypeForm): string => `GET ${publicUrl(form.name)}`;
/** The address a website reads, as the name's help says it. */
export const nameHelp = (form: TypeForm): string => (form.name ? m.types.nameHelp({ path: `${ROOT}/${form.name}` }) : m.types.nameHelpNew());
export const specLine = (): string => `curl -o specs/public.json ${publicUrl('openapi.json')}`;
const ROOT = `${BASE}/api/v1`;
const publicUrl = (path: string): string => `${typeof location == 'undefined' ? '' : location.origin}${ROOT}/${path}`;

/** The state of the page before anything is asked or said. */
export const noField = (): TypeField | null => null;
