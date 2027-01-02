// The "API keys" page: the scopes of a key as a form, and in words. Only that page uses this file: what it imports
// must not reach the others. Pure functions, tested in test/api-keys.test.ts.
import { m } from '@tiaforge-ui/sinter/messages';
import { isKept, userName, type UserLike } from './model';

/** What a key may do with a collection or the files: nothing, `comment:`, `draft:` or `write:`. */
export type Level = '' | 'comment' | 'draft' | 'write';

/** A key as `GET /admin/api/api-keys` lists it. */
export interface KeyLike {
  id: string;
  name: string;
  prefix: string;
  scopes: string[];
  /** The user it acts for. */
  user_id?: string | null;
  created_at: string;
  last_used_at?: string | null;
  revoked_at?: string | null;
}

/** The form of a new key. Nothing is ticked at first, so that nobody gives more than they meant to. */
export interface KeyForm {
  name: string;
  /** `read:public` */
  published: boolean;
  /** `read:drafts` */
  drafts: boolean;
  /** `manage:models` */
  types: boolean;
  /** All content and files; the single ones below count only without it. */
  all: Level;
  /** By collection, and `media` for the files. */
  each: { [name: string]: Level };
}

export function keyForm(): KeyForm {
  return { name: '', published: false, drafts: false, types: false, all: '', each: {} };
}

export function keyWith(form: KeyForm, change: Partial<KeyForm>): KeyForm {
  return { ...form, ...change };
}

/** The form with what the key may do in one place. */
export function keyAt(form: KeyForm, name: string, level: Level): KeyForm {
  return { ...form, each: { ...form.each, [name]: level } };
}

/** The level a select's value stands for. */
export function levelOf(value: string): Level {
  return value == 'comment' || value == 'draft' || value == 'write' ? value : '';
}

/** What the page has to tell after a change: a new key, once, or what happened. A key still shown stays when another
 *  is revoked. */
export function keyNews(secret = '', saved = ''): { secret: string; copied: string; saved: string } {
  return { secret, copied: '', saved };
}

/** One choice of a level: for `files` in other words, as a file has no draft; `comments` is whether there can be any. */
export function levels(files = false, comments = !files): { value: Level; label: string }[] {
  return [
    { value: '', label: m.keys.nothing() },
    ...(comments ? [{ value: 'comment' as const, label: m.keys.comment() }] : []),
    { value: 'draft', label: files ? m.keys.addFiles() : m.keys.saveDrafts() },
    { value: 'write', label: files ? m.keys.changeFiles() : m.keys.publish() },
  ];
}

interface PlaceModel {
  name: string;
  label: string;
  personal?: boolean;
  spaces?: boolean;
  schema?: { [key: string]: unknown };
}

export interface KeyPlace {
  name: string;
  label: string;
  files: boolean;
  /** Whether it takes comments. */
  comments: boolean;
}

/** What a level can be given for: every model that is not kept in people's spaces, and the files. */
export function places(models: readonly PlaceModel[] | null | undefined): KeyPlace[] {
  const own = (models ?? []).filter((x) => !isKept(x) && x.name != 'media');
  return [
    ...own.map((x) => ({ name: x.name, label: x.label, files: false, comments: x.schema?.['x-cms-comments'] !== false })),
    { name: 'media', label: m.files(), files: true, comments: false },
  ];
}

/** The scopes the form stands for. */
export function scopesOf(form: KeyForm): string[] {
  const out: string[] = [];
  if (form.published) out.push('read:public');
  if (form.drafts) out.push('read:drafts');
  if (form.all) out.push(`${form.all}:*`);
  else for (const [name, level] of Object.entries(form.each)) if (level) out.push(`${level}:${name}`);
  if (form.types) out.push('manage:models');
  return out;
}

/** What a key may do, a line for each thing. `labels` names the collections; one that is gone keeps its name. */
export function scopeLines(scopes: readonly string[], labels: { [name: string]: string }): string[] {
  const at = (level: string) =>
    scopes.filter((s) => s.startsWith(level) && !s.endsWith(':*') && s != `${level}media`).map((s) => labels[s.slice(level.length)] ?? s.slice(level.length)).join(', ');
  const [comments, drafts, writes] = [at('comment:'), at('draft:'), at('write:')];
  const has = (s: string) => scopes.includes(s);
  return [
    has('read:public') && m.keys.readsPublished(),
    has('read:drafts') && m.keys.readsDrafts(),
    has('comment:*') && m.keys.commentsAll(),
    comments && m.keys.commentsIn({ where: comments }),
    has('draft:*') && m.keys.draftsAll(),
    drafts && m.keys.draftsIn({ where: drafts }),
    has('draft:media') && m.keys.addsFiles(),
    has('write:*') && m.keys.writesAll(),
    writes && m.keys.writesIn({ where: writes }),
    has('write:media') && m.keys.managesFiles(),
    has('manage:models') && m.keys.managesTypes(),
  ].filter((line) => typeof line == 'string' && line != '') as string[];
}

/** The keys that work, or those that were revoked; the newest first. */
export function keysInOrder<T extends KeyLike>(keys: readonly T[] | null | undefined, revoked: boolean): T[] {
  return (keys ?? []).filter((k) => !!k.revoked_at == revoked).reverse();
}

/** Whom a key acts for, in words; '' for a key of nobody's. */
export function keyFor(key: KeyLike, users: readonly (UserLike & { id: string })[] | null | undefined): string {
  if (!key.user_id) return '';
  const name = userName(users?.find((u) => u.id == key.user_id));
  return name ? m.keys.actsFor({ name }) : m.keys.actsForSomeone();
}
