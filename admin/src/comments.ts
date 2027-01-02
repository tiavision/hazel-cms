// Comments on an entry and its fields: what the panel (cms-comments) shows, and which requests go where.
import { m } from '@tiaforge-ui/sinter/messages';
import { API } from './base';
import { fieldsOf, shortDate, type ModelLike } from './model';
import { movedSpan, type Span } from './passages';
import type { RtMark } from '@tiavision/sinter-richtext';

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
  /** The words in the field that it is about, and where they stand in what is saved; null for all of it. */
  passage: { quote: string; draft: Span | null; published: Span | null } | null;
  /** Where that is in the text that this page had when it read the comments. */
  place?: { text: string; span: Span | null };
  /** What to put there instead (the spec's `CommentSuggestion`). */
  suggestion?: { text: string; applied_at: string | null; fits: boolean; can_apply: boolean } | null;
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
  /** Which of the two this page shows. */
  reads: Thread['on'];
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
export function aboutEntry(model: ModelLike | null | undefined, entry: EntryLike | null | undefined, space: string | null | undefined, edits = true): About | null {
  if (!model || !entry?.id || !takesComments(model)) return null;
  const published = entry.status == 'published';
  const shared = !!space && space != 'home';
  return {
    model: model.name, id: entry.id, singleton: model.kind == 'singleton', locale: entry.locale ?? '', space: space ?? '',
    readers: published && !!model.spaces && shared, reads: shared && !edits ? 'published' : 'draft', on: published && !entry.changed ? 'published' : 'draft',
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
  return (t.suggestion?.applied_at ? m.talk.appliedBy : m.talk.resolvedBy)({ name: t.resolved_by_name ?? by ?? m.talk.deletedPerson(), date: shortDate(t.resolved_at) });
}

/** What is asked before a comment goes. */
export const deleteQuestion = (t: Thread, c: Comment): string => (t.comments.at(-1)?.id == c.id ? m.talk.deleteIt() : m.talk.deleteAnswered());

/** Whether there is something to send. */
export const isText = (typed: Typed): boolean => typed.body.trim() != '';

// --- Passages ---

/** What someone selected to comment on: the text as it was then, and where in it. */
export interface Asked extends Span {
  field: string;
  text: string;
}

/** The thread whose passage stands out. `n` counts, so that the same one can be asked for again. */
export interface Marked {
  id: string;
  n: number;
  /** Where to go: to the comments, or to the words that they are about. */
  to: 'thread' | 'text';
}

export const noAsked = (): Asked | null => null;
export const noMarked = (): Marked | null => null;
export const askAbout = (field: string, text: unknown, span: Span): Asked => ({ field, text: String(text ?? ''), from: span.from, to: span.to });
export const markThread = (id: string, was: Marked | null, to: Marked['to']): Marked => ({ id, n: (was?.n ?? 0) + 1, to });

/** The threads, each with where its words stand in `data`, which the page showed as saved when it asked for them. */
export const placed = (threads: readonly Thread[], about: About, data: { readonly [name: string]: unknown }): Thread[] =>
  threads.map((t) => (t.passage && t.field != null ? { ...t, place: { text: String(data[t.field] ?? ''), span: t.passage[about.reads] } } : t));

/** The passages to highlight in `field`, which says `value` by now: those of open threads, and the one that was asked for. */
export function marksOf(threads: readonly Thread[] | null | undefined, field: string, value: unknown, marked: Marked | null): RtMark[] {
  return (threads ?? []).flatMap((t) => {
    if (t.field != field || !t.place?.span || (t.resolved_at && t.id != marked?.id)) return [];
    const span = movedSpan(t.place.text, String(value ?? ''), t.place.span);
    return span ? [{ id: t.id, ...span, on: t.id == marked?.id }] : [];
  });
}

/** The words that were selected, as they are saved (`saved`); null while they are not. */
export function askedIn(asked: Asked, saved: unknown): { quote: string; from: number } | null {
  const words = asked.text.slice(asked.from, asked.to);
  const from = asked.from + words.length - words.trimStart().length;
  const quote = words.trim();
  const span = quote ? movedSpan(asked.text, String(saved ?? ''), { from, to: from + quote.length }) : null;
  return span && String(saved).slice(span.from, span.to) == quote ? { quote, from: span.from } : null;
}

/** Whether words in `field` can have a comment of their own. */
export const hasPassages = (field: { widget: string }): boolean => ['markdown', 'text', 'textarea'].includes(field.widget);

/** `marked`, when its thread is about `field`. */
export const markedIn = (threads: readonly Thread[] | null | undefined, field: string, marked: Marked | null): Marked | null =>
  marked && (threads ?? []).some((t) => t.id == marked.id && t.field == field) ? marked : null;

/** Where the words of the thread `id` stand in the form (`data`) by now, and in which field, for `showPassage`. */
export const fieldOf = (threads: readonly Thread[] | null | undefined, id: string): string => (threads ?? []).find((t) => t.id == id)?.field ?? '';
export const spanIn = (threads: readonly Thread[] | null | undefined, marked: Marked | null, data: { readonly [name: string]: unknown }): Span | null =>
  (marked && marksOf(threads, fieldOf(threads, marked.id), data[fieldOf(threads, marked.id)], marked).find((x) => x.on)) || null;

/** What goes with a new thread. Of a text that the page does not show, where the words are in it is not known. */
export function passageFor(asked: Asked | null, saved: unknown, about: About, on: string): { quote: string; from: number | null } | null {
  const found = asked && askedIn(asked, saved);
  return found && { quote: found.quote, from: on == about.reads || about.on == 'published' ? found.from : null };
}

// --- Suggestions ---

/** What someone suggests to put in the place of the words `of`. */
export interface Instead {
  of: string;
  text: string;
}

export const noInstead = (): Instead | null => null;
export const suggestFor = (of: string, text: string): Instead => ({ of, text });

/** The words that were asked about, with their Markdown; `''` while they are not saved. */
export const askedWords = (asked: Asked | null | undefined, saved: unknown): string => (asked && askedIn(asked, saved)?.quote) || '';

/** What is suggested for the words that are asked about now; null for nothing. */
export const insteadOf = (instead: Instead | null, asked: Asked | null | undefined, saved: unknown): string | null =>
  asked && instead && instead.of == askedWords(asked, saved) ? instead.text : null;

/** Whether the suggestion changes anything. */
export const suggests = (instead: Instead | null, asked: Asked | null | undefined, saved: unknown): boolean =>
  (insteadOf(instead, asked, saved) ?? instead?.of) !== instead?.of;

/** What a thread says: a suggestion needs no words of its own. */
export const typedWith = (typed: Typed, suggests: boolean): Typed => (suggests && !isText(typed) ? { ...typed, body: m.talk.suggested() } : typed);

/** A suggestion in one text, the words that go and those that come marked. What is the same at both ends is shown once. */
export function suggestedParts(before: string, after: string): { kind: 'same' | 'del' | 'add'; text: string }[] {
  const words = (s: string) => s.match(/\s+|[\p{L}\p{N}\p{M}_]+|[^]/gu) ?? [];
  const [a, b] = [words(before), words(after)];
  let head = 0;
  while (head < a.length && head < b.length && a[head] == b[head]) head++;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a.at(-1 - tail) == b.at(-1 - tail)) tail++;
  const part = (kind: 'same' | 'del' | 'add', from: string[]) => (from.length ? [{ kind, text: from.join('') }] : []);
  return [
    ...part('same', a.slice(0, head)),
    ...part('del', a.slice(head, a.length - tail)),
    ...part('add', b.slice(head, b.length - tail)),
    ...part('same', a.slice(a.length - tail)),
  ];
}

/** What stands in the way of a thread's words: `''` while they are in the text, or when its suggestion was applied. */
export function awayText(t: Thread, reads: About['reads']): string {
  if (!t.passage || t.suggestion?.applied_at) return '';
  if (t.suggestion && !t.suggestion.fits && !t.resolved_at && reads == 'draft') return m.talk.noLongerFits();
  return t.place?.span ? '' : m.talk.passageChanged();
}

/** Words from the Markdown, without its marks: one line of 200 characters at most. */
export function quoteText(quote: string): string {
  const text = quote
    .replace(/!?\[([^\]\n]*)\]\([^)\n]*\)/g, '$1')
    .replace(/^\s*(?:#{1,6}|>|[-*+]|\d+[.)])\s+(?:\[[ xX]\]\s+)?/gm, '')
    .replace(/\*\*|__|~~|`/g, '')
    .replace(/(?<![\p{L}\p{N}])[*_]+|[*_]+(?![\p{L}\p{N}])/gu, '')
    .replace(/\s+/g, ' ')
    .trim();
  const letters = Array.from(text || quote.trim());
  return letters.length > 200 ? `${letters.slice(0, 199).join('')}…` : letters.join('');
}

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
