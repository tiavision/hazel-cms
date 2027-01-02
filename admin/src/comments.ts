// Comments on an entry and its fields: what the panel (cms-comments) shows, and which requests go where.
import { m } from '@tiaforge-ui/sinter/messages';
import { API } from './base';
import { fieldsOf, shortDate, type ModelLike } from './model';

/** A comment: the one that starts a thread, or an answer (the spec's `CommentItem`). */
export interface Comment {
  id: string;
  /** Null when it was deleted, and is there only because of the answers to it. */
  body: string | null;
  created_by: string | null;
  by_name: string | null;
  agent: boolean;
  created_at: string;
  edited_at: string | null;
  deleted: boolean;
  can_edit: boolean;
  can_delete: boolean;
  mentions: Person[];
}

/** Someone whom a comment mentions, or can mention. */
export interface Person {
  id: string;
  name: string;
}

/** What is in a box for a comment: the text, and who was picked for the names in it. */
export interface Typed {
  body: string;
  people: Person[];
}

/** The spec's `CommentThread`. */
export interface Thread {
  id: string;
  field: string | null;
  on: 'draft' | 'published';
  rev: number | null;
  resolved_at: string | null;
  resolved_by: string | null;
  resolved_by_name: string | null;
  can_resolve: boolean;
  can_delete: boolean;
  comments: Comment[];
}

/** The version of an entry that comments are on. */
export interface About {
  model: string;
  id: string;
  singleton: boolean;
  locale: string;
  space: string;
  /** Whether some who read it see only what is published, so that it matters which of the two a comment is about. */
  readers: boolean;
  /** What a new thread is about, unless said otherwise. */
  on: Thread['on'];
}

/** Whether entries take comments here. Encrypted ones are for the app that has the keys: here they could be neither read
 *  nor written. */
export function takesComments(model: ModelLike | null | undefined): boolean {
  const setting = model?.schema['x-cms-comments'];
  return !!model && setting !== false && !(setting && typeof setting == 'object' && 'pattern' in setting);
}

interface EntryLike {
  id?: string;
  locale?: string;
  status: string;
  changed: boolean;
}

/** What the comments of the page are about; null where there are none: a new entry, or a content type without them. */
export function aboutEntry(model: ModelLike | null | undefined, entry: EntryLike | null | undefined, space: string | null | undefined): About | null {
  if (!model || !entry?.id || !takesComments(model)) return null;
  const published = entry.status == 'published';
  return {
    model: model.name, id: entry.id, singleton: model.kind == 'singleton', locale: entry.locale ?? '', space: space ?? '',
    readers: published && !!model.spaces && !!space && space != 'home', on: published && !entry.changed ? 'published' : 'draft',
  };
}

export const noThreads = (): Thread[] => [];

/** The threads of `field` (all for null), the open ones or the resolved ones. */
export function threadsOf(threads: readonly Thread[] | null | undefined, field: string | null, resolved: boolean): Thread[] {
  return (threads ?? []).filter((t) => (field == null || t.field == field) && !!t.resolved_at == resolved);
}

/** How many open threads `field` has (the page for null), for its button: `''` for none. */
export function openOn(threads: readonly Thread[] | null | undefined, field: string | null): string {
  return String(threadsOf(threads, field, false).length || '');
}

/** What the link at the top of the page to its comments says; `''` while none is open. */
export function openText(threads: readonly Thread[] | null | undefined): string {
  const n = threadsOf(threads, null, false).length;
  return n == 0 ? '' : n == 1 ? m.talk.oneOpen() : m.talk.manyOpen({ n });
}

/** What the button of a field is called for a screen reader. */
export function buttonName(threads: readonly Thread[] | null | undefined, field: string, label: string): string {
  const n = threadsOf(threads, field, false).length;
  return n == 0 ? m.talk.commentOn({ label }) : n == 1 ? m.talk.oneOn({ label }) : m.talk.manyOn({ label, n });
}

/** The name of the field that a thread is about, also of one the content type no longer has; `''` for the whole entry. */
export function fieldLabel(model: ModelLike | null | undefined, field: string | null): string {
  return field == null ? '' : (fieldsOf(model).find((f) => f.name == field)?.label ?? field);
}

/** Who wrote a comment. */
export function writerOf(c: Pick<Comment, 'by_name' | 'created_by'>): string {
  if (c.by_name) return c.by_name;
  if (!c.created_by) return m.talk.deletedPerson();
  return c.created_by.startsWith('key:') ? m.say.apiKey() : c.created_by;
}

/** `1 Mar 2030, 09:00 · edited` */
export function whenOf(c: Comment): string {
  return shortDate(c.created_at) + (c.edited_at ? ` · ${m.talk.edited()}` : '');
}

/** `Resolved by Ana, 1 Mar 2030, 09:00` */
export function resolvedText(t: Thread): string {
  if (!t.resolved_at) return '';
  const by = t.resolved_by?.startsWith('key:') ? m.say.apiKey() : t.resolved_by;
  return m.talk.resolvedBy({ name: t.resolved_by_name ?? by ?? m.talk.deletedPerson(), date: shortDate(t.resolved_at) });
}

/** What is asked before a comment goes. */
export const deleteQuestion = (t: Thread, c: Comment): string => (t.comments.at(-1)?.id == c.id ? m.talk.deleteIt() : m.talk.deleteAnswered());

/** Whether there is something to send. */
export const isText = (typed: Typed): boolean => typed.body.trim() != '';

// --- Mentions ---

export const nobody = (): Person[] => [];
export const nothing = (): Typed => ({ body: '', people: [] });

/** What changing a comment starts with. */
export const typedOf = (c: Comment): Typed => ({ body: c.body ?? '', people: c.mentions });

const MORE = '[\\p{L}\\p{N}_]';

/** Finds `@Name` for each of `people`, the longest name first: `@Ana Li` is not about Ana. */
function names(people: readonly Person[]): RegExp | null {
  const all = [...new Set(people.map((p) => p.name))].sort((a, b) => b.length - a.length);
  const quoted = all.map((n) => n.replace(/[\\^$.*+?()[\]{}|/-]/g, '\\$&'));
  return all.length ? new RegExp(`(@(?:${quoted.join('|')})(?!${MORE}))`, 'u') : null;
}

/** A text in pieces, those that name one of `people` marked. */
export function partsOf(text: string | null, people: readonly Person[] | null | undefined): { text: string; name: boolean }[] {
  const find = names(people ?? []);
  const all = find ? (text ?? '').split(find).map((t, i) => ({ text: t, name: i % 2 == 1 })) : [{ text: text ?? '', name: false }];
  return all.filter((p) => p.text);
}

/** The ids of those of the picked `people` whose name is still in the text. */
export function mentionedIn(text: string, people: readonly Person[]): string[] {
  const named = new Set(partsOf(text, people).filter((p) => p.name).map((p) => p.text.slice(1)));
  return people.filter((p) => named.has(p.name)).map((p) => p.id);
}

/** The name that is being written before the cursor, after an `@`; null when none is, or when one was picked already. */
export function beingNamed(text: string, cursor: number, people: readonly Person[]): { from: number; q: string } | null {
  const before = text.slice(0, cursor);
  const q = new RegExp(`(?<!${MORE})@([^\\s@][^@\\n]{0,59})?$`, 'u').exec(before);
  if (!q || (q[1] && partsOf(q[0], people)[0]?.name)) return null;
  return { from: q.index, q: q[1] ?? '' };
}

/** The text with the name from `from` to the cursor written out, and where the cursor goes. */
export function withName(text: string, from: number, cursor: number, name: string): { body: string; cursor: number } {
  const rest = text.slice(cursor);
  const head = `${text.slice(0, from)}@${name} `;
  return { body: head + rest.replace(/^ /, ''), cursor: head.length };
}

/** `people` with `p`. */
export const withPerson = (people: readonly Person[], p: Person): Person[] => [...people.filter((x) => x.id != p.id), p];

/** Where to look for people to mention in a comment on `on`. */
export function peopleUrl(a: About, on: string, q: string): string {
  const entry = a.singleton ? `${API}/singletons/${encodeURIComponent(a.model)}` : `${API}/collections/${encodeURIComponent(a.model)}/entries/${encodeURIComponent(a.id)}`;
  const params = Object.entries({ q, on, locale: a.locale, space: a.space }).filter(([, v]) => v);
  return `${entry}/mentionable?${new URLSearchParams(params)}`;
}

/** What a screen reader hears when the list of people opens. */
export const offered = (n: number): string => (n == 0 ? '' : n == 1 ? m.talk.onePerson() : m.talk.manyPeople({ n }));

// --- What is new for the person ---

/** A thread with something new (the spec's `Notification`). */
export interface Notice {
  seq: number;
  thread: string;
  collection: string;
  space: { id: string; name: string } | null;
  id: string;
  locale?: string;
  title: string | null;
  field: string | null;
  reason: 'mention' | 'reply' | 'thread';
  count: number;
  read: boolean;
  comment: { body: string; created_by: string | null; by_name: string | null; agent: boolean; created_at: string };
}

/** Whether `thread` has something that the person has not read. */
export function isNew(unread: { items: readonly { thread: string }[] } | null | undefined, thread: string): boolean {
  return !!unread?.items.some((n) => n.thread == thread);
}

/** How many threads have something new, for the rail: `''` for none. */
export const unreadCount = (unread: { unread: number } | null | undefined): string => (unread?.unread ? (unread.unread > 99 ? '99+' : String(unread.unread)) : '');

const modelOf = (n: Notice, models: readonly ModelLike[] | null | undefined) => (models ?? []).find((x) => x.name == n.collection);

export const isSingle = (n: Notice, models: readonly ModelLike[] | null | undefined): boolean => modelOf(n, models)?.kind == 'singleton';

/** The title of the entry, else what it is. */
export function noticeTitle(n: Notice, models: readonly ModelLike[] | null | undefined): string {
  return n.title ?? modelOf(n, models)?.label ?? n.id;
}

/** `Ana mentioned you · Text · 2 more comments` */
export function noticeText(n: Notice, models: readonly ModelLike[] | null | undefined): string {
  const what = { name: writerOf(n.comment), field: n.field == null ? '' : fieldLabel(modelOf(n, models), n.field) };
  const said = n.reason == 'mention' ? m.talk.mentionedYou(what) : n.reason == 'reply' ? m.talk.replied(what) : m.talk.startedThread(what);
  const more = n.count - 1;
  return (said + (what.field ? ` · ${what.field}` : '')) + (more < 1 ? '' : ` · ${more == 1 ? m.talk.oneMore() : m.talk.manyMore({ n: more })}`);
}

/** What was written. Encrypted text is for the app that has the keys. */
export function noticeBody(n: Notice, models: readonly ModelLike[] | null | undefined): string {
  const model = modelOf(n, models);
  return model && !takesComments(model) ? m.talk.readInApp() : n.comment.body;
}

export const noticeTime = (n: Notice): string => shortDate(n.comment.created_at);
