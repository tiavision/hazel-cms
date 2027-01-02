// Comments on an entry and its fields: what the panel (cms-comments) shows, and which requests go where.
import { m } from '@tiaforge-ui/sinter/messages';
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
export function writerOf(c: Comment): string {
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
export const isText = (text: string): boolean => text.trim() != '';
