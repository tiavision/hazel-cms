// Requests that need more than an action attribute gives: an `If-Match` header with the revision the
// editor started from, and searches whose results go into a component's own state.
import { m } from '@tiaforge-ui/sinter/messages';
import { API } from './base';
import { insertMarkdown, placeFile, type RtFiles } from '@tiavision/sinter-richtext';
import { discardLive as discard, LiveError, type LiveSession } from '../live/src/index';
import { sessionOf } from './live';
import { compareFields, type DiffField } from './diff';
import { conflictOf, contentOf, copyOf, createData, fieldsOf, formDirty, fromLocalInput, isUploading, liveUrl, mediaIdsOf, mediaMarkdown, mergeForm, patchBody, putData, refTargets, saidError, typedForm, whileSaving, whileUploading, type Failure, type Form, type Links, type ModelLike, type PublishResult, type SavedLike, type SaveResult, type Variant, type MediaItem, type Ref, type RevisionFull, type RevisionInfo, type ScheduleFailed, type Titles, type TreeNode } from './model';
import { noReview, putBody, reviewOf, settledForm, typeProblem, type Review, type TypeForm } from './content-types';
import { insteadOf, mentionedIn, passageFor, placed, suggests, typedWith, type About, type Asked, type Instead, type Thread, type Typed } from './comments';
import { scopesOf, type KeyForm, type KeyLike } from './api-keys';
export type { Ref, Titles };

import type { CallContext as Ctx } from '@tiaforge-ui/sinter';

/** An entry as the admin API returns it (the spec's `Entry`). */
export interface Saved {
  id: string;
  collection: string;
  slug?: string | null;
  status: string;
  changed: boolean;
  /** Models with `x-cms-share-url`: whether everyone can read what is published. */
  public?: boolean;
  rev: number;
  parent_id?: string | null;
  path?: string | null;
  data: { [k: string]: unknown };
  created_by: string;
  updated_by: string;
  created_at: string;
  updated_at: string;
  published_at: string | null;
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

const enc = encodeURIComponent;
const csrf = { 'X-CMS-Request': '1' };
/** The parameters that are set, as `?a=…&b=…`, or nothing. `space` is that of a collection kept in spaces; without
 *  it, such a collection means the personal space. */
const query = (params: { [name: string]: string }) => {
  const set = Object.entries(params).filter(([, v]) => v);
  return set.length ? '?' + set.map(([k, v]) => `${k}=${enc(v)}`).join('&') : '';
};
const ifMatch = (rev: number | null) => (rev == null ? csrf : { ...csrf, 'If-Match': `"${rev}"` });

/** Creates a draft. */
export async function createEntry(collection: string, data: object, parentId: string | null, message: string, type: string, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  const body = { data, ...(parentId ? { parent_id: parentId } : {}), ...(type ? { type } : {}), ...withMessage(message) };
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries${query({ locale, space })}`, { method: 'POST', body, headers: csrf })) as Saved;
}

/** The pages offered as templates: those directly below the page at `path`; none where there is no such page. */
export async function templates(collection: string, path: string, locale: string, space: string, ctx: Ctx): Promise<TreeNode[]> {
  try {
    const url = `${API}/collections/${enc(collection)}/tree${query({ root: path, depth: '1', locale, space })}`;
    return ((await ctx.request(url)) as { items: TreeNode[] }).items;
  } catch (e) {
    if ((e as Failure).status == 404) return [];
    throw e;
  }
}

/** The template `id` of `list`, in the language it is listed in; null for a blank page. */
export async function template(collection: string, list: readonly TreeNode[], id: string, space: string, ctx: Ctx): Promise<Saved | null> {
  if (!id) return null;
  const locale = list.find((n) => n.id == id)?.locale ?? '';
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}${query({ locale, space })}`)) as Saved;
}

/** Saves the changed fields of a draft (`{ data, parent_id? }`); 409 when someone saved since `rev`. */
export async function updateEntry(collection: string, id: string, rev: number, body: object, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}${query({ locale, space })}`, {
    method: 'PATCH',
    body,
    headers: ifMatch(rev),
  })) as Saved;
}

/** Saves a singleton's whole draft. */
export async function putSingleton(name: string, rev: number | null, data: object, message: string, locale: string, ctx: Ctx): Promise<Saved> {
  const body = { data, ...withMessage(message) };
  return (await ctx.request(`${API}/singletons/${enc(name)}${query({ locale })}`, { method: 'PUT', body, headers: ifMatch(rev) })) as Saved;
}

/** An edit summary, when one was typed. */
const withMessage = (message: string) => (message.trim() ? { message: message.trim() } : {});

/** Publishes the draft as it was at `rev`. `collection` is null for a singleton. */
export async function publish(collection: string | null, id: string, rev: number, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/publish` : `${API}/singletons/${enc(id)}/publish`;
  return (await ctx.request(url + query({ locale, space }), { method: 'POST', headers: ifMatch(rev) })) as Saved;
}

export async function unpublish(collection: string | null, id: string, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/unpublish` : `${API}/singletons/${enc(id)}/unpublish`;
  return (await ctx.request(url + query({ locale, space }), { method: 'POST', headers: csrf })) as Saved;
}

/** Lets everyone read what is published of an entry in a space, or (`open` false) only the people in the space. */
export async function share(collection: string, id: string, open: boolean, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  const url = `${API}/collections/${enc(collection)}/entries/${enc(id)}/${open ? 'share' : 'unshare'}`;
  return (await ctx.request(url + query({ locale, space }), { method: 'POST', headers: csrf })) as Saved;
}

/**
 * Deletes an entry's version in `locale` (the whole entry when it is not localized); 409
 * `entry_linked` while other entries link to it, unless `force`.
 */
export async function deleteEntry(collection: string, id: string, rev: number, force: boolean, locale: string, space: string, ctx: Ctx): Promise<null> {
  const q = query({ force: force ? 'true' : '', locale, space });
  await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}${q}`, { method: 'DELETE', headers: ifMatch(rev) });
  return null;
}

/** Moves a tree page under `parent` (`''` for the top level), after the sibling `after` (`''` for first). */
export async function move(collection: string, id: string, parent: string, after: string, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}/move${query({ locale, space })}`, {
    method: 'POST',
    body: { parent_id: parent || null, after: after || null },
    headers: csrf,
  })) as Saved;
}

/** Where an entry's history is: `…/entries/{id}/revisions` or `…/singletons/{name}/revisions`. */
const historyUrl = (model: string, id: string, singleton: boolean) =>
  singleton ? `${API}/singletons/${enc(model)}/revisions` : `${API}/collections/${enc(model)}/entries/${enc(id)}/revisions`;

/**
 * The latest revisions of an entry, newest first. `rev` and `publishedAt` are the entry's: a save, a
 * publish or an unpublish changes one of them and so reloads the list.
 */
export async function revisions(
  model: string,
  id: string,
  singleton: boolean,
  rev: number,
  publishedAt: string | null,
  locale: string,
  space: string,
  ctx: Ctx,
): Promise<RevisionInfo[]> {
  void rev;
  void publishedAt;
  const body = (await ctx.request(`${historyUrl(model, id, singleton)}${query({ limit: '100', locale, space })}`)) as { items: RevisionInfo[] };
  return body.items;
}

/** Where the comments of an entry are; `of` is one of them. */
const commentsUrl = (a: About, of = '', params: { [name: string]: string } = {}, act = '') =>
  (a.singleton ? `${API}/singletons/${enc(a.model)}` : `${API}/collections/${enc(a.model)}/entries/${enc(a.id)}`) +
  `/comments${of && `/${enc(of)}`}${act}${query({ ...params, locale: a.locale, space: a.space })}`;

/** Every thread on an entry, resolved ones too, the oldest first. `data` is what the page shows as saved. */
export async function comments(about: About | null, data: { [name: string]: unknown }, ctx: Ctx): Promise<Thread[]> {
  const all: Thread[] = [];
  for (let after = ''; about; ) {
    const page = (await ctx.request(commentsUrl(about, '', { limit: '100', after }))) as { items: Thread[]; next: string | null };
    all.push(...page.items);
    if (!page.next) break;
    after = page.next;
  }
  return about ? placed(all, about, data) : all;
}

/** A comment as it is sent: whom it mentions goes as ids, as names say nothing for sure. */
const sent = ({ body, people }: Typed) => ({ body: body.trim(), mentions: mentionedIn(body, people) });

/** Starts a thread about `field` or the words `asked` for in it, which is saved as `saved`; about the whole entry for null.
 *  `instead` is what it suggests to write there. */
export async function startThread(about: About, field: string | null, on: string, typed: Typed, asked: Asked | null, saved: unknown, instead: Instead | null, ctx: Ctx): Promise<Thread> {
  const passage = passageFor(asked, saved, about, on || about.on);
  const suggestion = passage && suggests(instead, asked, saved) ? insteadOf(instead, asked, saved) : null;
  const body = { ...sent(typedWith(typed, suggestion != null)), field, passage, suggestion, on: on || null };
  return (await ctx.request(commentsUrl(about), { method: 'POST', body, headers: csrf })) as Thread;
}

export async function answerThread(about: About, thread: string, typed: Typed, ctx: Ctx): Promise<Thread> {
  return (await ctx.request(commentsUrl(about), { method: 'POST', body: { ...sent(typed), thread }, headers: csrf })) as Thread;
}

/** Changes the text of a comment and whom it mentions, or resolves its thread and opens it again (`{ resolved }`). */
export async function changeComment(about: About, comment: string, change: Typed | { resolved: boolean }, ctx: Ctx): Promise<Thread> {
  return (await ctx.request(commentsUrl(about, comment), { method: 'PATCH', body: 'body' in change ? sent(change) : change, headers: csrf })) as Thread;
}

/** Puts what a thread suggests into the draft, and resolves it. */
export async function applySuggestion(about: About, thread: string, ctx: Ctx): Promise<Thread> {
  return (await ctx.request(commentsUrl(about, thread, {}, '/apply'), { method: 'POST', headers: csrf })) as Thread;
}

/** Marks a thread as read, or everything up to the notification `until`. */
export async function markRead(what: { thread: string } | { until: number }, ctx: Ctx): Promise<null> {
  await ctx.request(`${API}/notifications/read`, { method: 'POST', body: what, headers: csrf });
  return null;
}

/** Deletes a comment, or (`whole`) the thread that it is in. */
export async function deleteComment(about: About, comment: string, whole: boolean, ctx: Ctx): Promise<null> {
  await ctx.request(commentsUrl(about, comment, { thread: whole ? 'true' : '' }), { method: 'DELETE', headers: csrf });
  return null;
}

/** One revision, with its data. */
export async function revision(model: string, id: string, singleton: boolean, rev: number, locale: string, space: string, ctx: Ctx): Promise<RevisionFull> {
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}${query({ locale, space })}`)) as RevisionFull;
}

/**
 * The fields that differ between two revisions, with the titles of the entries and the names of the files they
 * hold. Compared here, not in the page: the comparison would be in the script that runs before the first paint. `model` is the entry's model, `models` all of them (for the title fields).
 */
export async function compare(
  model: ModelLike,
  models: ModelLike[],
  id: string,
  from: number,
  to: number,
  locale: string,
  space: string,
  ctx: Ctx,
): Promise<DiffField[]> {
  const get = (rev: number) => revision(model.name, id, model.kind == 'singleton', rev, locale, space, ctx);
  const [a, b] = await Promise.all([get(from), get(to)]);
  const fields = fieldsOf(model);
  const files = [...new Set([a, b].flatMap((r) => mediaIdsOf(fields, r.data)))];
  const [ta, tb, media] = await Promise.all([
    refTitles(refTargets(model, models, a.data, a.parent_id), space, ctx),
    refTitles(refTargets(model, models, b.data, b.parent_id), space, ctx),
    mediaByIds(files, ctx),
  ]);
  return compareFields(model, { from: a, to: b, titles: { ...ta, ...tb, ...Object.fromEntries(media.map((file) => [file.id, file.filename])) } });
}

/** Scrolls to the element `#id` and focuses its heading, unless the focus is already in there. */
export async function reveal(id: string, _ctx: Ctx): Promise<null> {
  const el = document.getElementById(id);
  if (!el || el.contains(document.activeElement)) return null;
  el.scrollIntoView({ block: 'start' });
  el.querySelector<HTMLElement>('[tabindex="-1"]')?.focus({ preventScroll: true });
  return null;
}

let revealed = '';

/** Scrolls to a thread and focuses it, when someone comes from a notification. Only once: its comments are read again and again. */
export async function revealThread(thread: string, _ctx: Ctx): Promise<null> {
  if (revealed == thread) return null;
  revealed = thread;
  // The comments are here, but drawn a moment later.
  let el = document.getElementById(`cms-thread-${thread}`);
  for (let frames = 0; !el && frames < 60; frames++) {
    await new Promise(requestAnimationFrame);
    el = document.getElementById(`cms-thread-${thread}`);
  }
  if (!el) return null;
  el.scrollIntoView({ block: 'center' });
  el.focus({ preventScroll: true });
  return null;
}

/** Scrolls to the passage that stands out in `field`. In a plain text it is selected. */
export async function showPassage(field: string, span: { from: number; to: number } | null, _ctx: Ctx): Promise<null> {
  const root = document.getElementById(`cms-${field}`);
  const find = () => root?.querySelector('.ProseMirror .rt-mark.on');
  for (let frames = 0; root && !find() && frames < 5; frames++) await new Promise(requestAnimationFrame);
  const mark = find();
  if (mark?.checkVisibility()) mark.scrollIntoView({ block: 'center' });
  else {
    const box = root?.matches('textarea, input') ? root : root?.querySelector('textarea');
    if (!span || !(box instanceof HTMLTextAreaElement || box instanceof HTMLInputElement)) return null;
    // A browser scrolls to the selection when the field takes the focus.
    box.setSelectionRange(span.from, span.from);
    box.blur();
    box.focus();
    box.setSelectionRange(span.from, span.to);
  }
  return null;
}

/** Saves revision `rev` as the new draft; 409 when the draft is no longer at `current`. `live` is the address of the
 *  shared text, whose changes since the last save go. */
export async function restore(model: string, id: string, singleton: boolean, rev: number, current: number, locale: string, space: string, live: string, ctx: Ctx): Promise<Saved> {
  if (live) await discardLive(live, ctx);
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}/restore${query({ locale, space })}`, { method: 'POST', headers: ifMatch(current) })) as Saved;
}

interface ListBody {
  items: { id: string; slug?: string | null; path?: string | null; data: { [k: string]: unknown } }[];
}

const refOf = (titleField: string | null) => (e: ListBody['items'][number]): Ref => {
  const t = titleField ? e.data[titleField] : null;
  return { id: e.id, title: typeof t == 'string' && t ? t : (e.path ?? e.slug ?? e.id) };
};

/** Entries of a collection whose title contains `q` (the first ten when `q` is empty). */
export async function searchEntries(collection: string, titleField: string | null, q: string, space: string, ctx: Ctx): Promise<Ref[]> {
  const params = new URLSearchParams({ limit: '10' });
  if (q.trim() && titleField) params.set('q', q.trim());
  if (titleField) params.set('fields', titleField);
  if (space) params.set('space', space);
  const body = (await ctx.request(`${API}/collections/${enc(collection)}/entries?${params}`)) as ListBody;
  return body.items.map(refOf(titleField));
}

/** The titles of the entries a form's relation fields point to, by id. `space` is where the targets kept in
 *  spaces (`inSpace`) are. */
export async function refTitles(
  targets: { collection: string; titleField: string | null; ids: string[]; inSpace?: boolean }[],
  space: string,
  ctx: Ctx,
): Promise<Titles> {
  const out: Titles = {};
  await Promise.all(
    targets.flatMap((t) =>
      t.ids.map(async (id) => {
        try {
          const e = (await ctx.request(`${API}/collections/${enc(t.collection)}/entries/${enc(id)}${query({ space: t.inSpace ? space : '' })}`)) as ListBody['items'][number];
          out[id] = refOf(t.titleField)(e).title;
        } catch {
          out[id] = id;
        }
      }),
    ),
  );
  return out;
}

/** What the links to the entries `ids` (with commas between them) lead to. `space` is the page's. */
export async function linked(ids: string, locale: string, space: string, ctx: Ctx): Promise<Links> {
  const all = ids.split(',').filter(Boolean);
  const out: Links = Object.fromEntries(all.map((id) => [id, null]));
  for (let i = 0; i < all.length; i += 100) {
    const url = `${API}/linked${query({ ids: all.slice(i, i + 100).join(), locale, space })}`;
    for (const to of ((await ctx.request(url)) as { items: NonNullable<Links[string]>[] }).items) out[to.id] = to;
  }
  return out;
}

/** How often a save starts again because someone else saved first. */
const TRIES = 5;

async function send(model: string, id: string | null, singleton: boolean, form: Form, message: string, locale: string, space: string, ctx: Ctx): Promise<Saved> {
  if (singleton) return putSingleton(model, form.entry?.rev ?? null, putData(form.draft), message, locale, ctx);
  if (!id || !form.entry) return createEntry(model, createData(form.draft), form.parent || null, message, form.type, locale, space, ctx);
  const body = { ...patchBody(form.draft, form.base, form.parent, form.baseParent, form.type, form.baseType), ...withMessage(message) };
  return updateEntry(model, id, form.entry.rev, body, locale, space, ctx);
}

/**
 * Saves an entry form: creates a new entry (`id` null), saves a draft's changes with the revision it
 * was loaded at, or (`singleton`) puts a singleton's whole data. When someone else saved first, their
 * changes are merged in and it is saved again; it fails with the 409 when both changed the same.
 */
export async function save(model: ModelLike | null | undefined, id: string | null, singleton: boolean, form: Form, message: string, locale: string, space: string, ctx: Ctx): Promise<SaveResult> {
  // a copy: the form goes on changing while the request is out
  if (!model) throw new Error(m.say.modelNotLoaded());
  if (isUploading()) throw new Error(m.say.stillUploading());
  const sent = typedForm(copyOf(form), model);
  let now = sent;
  const live = sessionOf(liveUrl(model, sent, space));
  return whileSaving(async () => {
    if (sent.live && live) return { entry: await saveLive(live, sent, message, ctx), sent, merged: false };
    for (let i = 1; ; i++) {
      try {
        return { entry: await send(model.name, id, singleton, now, message, locale, space, ctx), sent, merged: now != sent };
      } catch (e) {
        const current = conflictOf(e as Failure);
        if (!current || i == TRIES) throw e;
        const merged = typedForm(mergeForm(now, current, model), model);
        if (merged.conflicts.length) throw e;
        now = merged;
      }
    }
  });
}

/** Saves a shared text as a version, by the page's own requests. */
async function saveLive(live: LiveSession, sent: Form, message: string, ctx: Ctx): Promise<Saved> {
  try {
    return await live.save<Saved>(contentOf(sent), { message, request: (url, init) => ctx.request(url, init) });
  } catch (e) {
    if (e instanceof LiveError && e.code == 'not_connected') throw new Error(m.say.liveLost());
    throw e;
  }
}

/** Throws away what was typed into an entry's shared text since the last save, for everyone. */
export async function discardLive(url: string, ctx: Ctx): Promise<null> {
  await discard(url, (to, init) => ctx.request(to, init));
  return null;
}

/**
 * Creates an entry (or a singleton's record) and publishes it. When only the publishing fails, the draft is
 * there: the editor goes on with it instead of creating another.
 */
export async function createAndPublish(model: ModelLike | null | undefined, singleton: boolean, form: Form, message: string, locale: string, space: string, ctx: Ctx): Promise<PublishResult> {
  if (!model) throw new Error(m.say.modelNotLoaded());
  if (isUploading()) throw new Error(m.say.stillUploading());
  const sent = typedForm(copyOf(form), model);
  const entry = await send(model.name, null, singleton, sent, message, locale, space, ctx);
  return publishSaved(model.name, singleton, entry, sent, space, ctx);
}

async function publishSaved(model: string, singleton: boolean, entry: SavedLike, sent: Form, space: string, ctx: Ctx): Promise<PublishResult> {
  try {
    return { entry: await publishRev(model, singleton, entry, space, ctx), sent, merged: false, saved: true, published: true };
  } catch {
    return { entry, sent, merged: false, saved: true, published: false };
  }
}

const publishRev = (model: string, singleton: boolean, e: SavedLike, space: string, ctx: Ctx) =>
  publish(singleton ? null : model, singleton ? model : e.id, e.rev, e.locale ?? '', space, ctx);

/**
 * Publishes an entry (or a singleton's record), saving the form's edits first. When only the publishing
 * fails after a save, the draft is kept: it comes back as not published. It fails with a 409 when someone
 * else saved first, as nobody publishes what they have not seen.
 */
export async function saveAndPublish(model: ModelLike | null | undefined, singleton: boolean, form: Form, message: string, locale: string, space: string, ctx: Ctx): Promise<PublishResult> {
  if (!model) throw new Error(m.say.modelNotLoaded());
  if (isUploading()) throw new Error(m.say.stillUploading());
  const sent = typedForm(copyOf(form), model);
  const loaded = sent.entry;
  if (!loaded) throw new Error('nothing to publish yet');
  const live = sent.live ? sessionOf(liveUrl(model, sent, space)) : null;
  return whileSaving(async () => {
    if (live && formDirty(sent)) return publishSaved(model.name, singleton, await saveLive(live, sent, message, ctx), sent, space, ctx);
    if (!formDirty(sent)) return { entry: await publishRev(model.name, singleton, loaded, space, ctx), sent, merged: false, saved: false, published: true };
    const entry = await send(model.name, loaded.id, singleton, sent, message, locale, space, ctx);
    return publishSaved(model.name, singleton, entry, sent, space, ctx);
  });
}

/** Starts the `locale` version of an entry as a copy of its `from` version (or the default language's). */
export async function translate(collection: string, id: string, locale: string, from: string, space: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}/translations${query({ space })}`, { method: 'POST', body: { locale, ...(from ? { from } : {}) }, headers: csrf })) as Saved;
}

/** Uploads a file into a space (`home`: only the uploader sees it), or with `''` into the shared library. */
export async function uploadMedia(file: File, alt: string, space: string, ctx: Ctx): Promise<MediaItem> {
  const form = new FormData();
  form.append('file', file);
  if (alt.trim()) form.append('alt', alt.trim());
  return (await ctx.request(`${API}/media${query({ space })}`, { method: 'POST', body: form, headers: csrf })) as MediaItem;
}

export async function updateMedia(id: string, alt: string, filename: string, ctx: Ctx): Promise<MediaItem> {
  return (await ctx.request(`${API}/media/${enc(id)}`, { method: 'PATCH', body: { alt, filename }, headers: csrf })) as MediaItem;
}

export async function deleteMedia(id: string, ctx: Ctx): Promise<null> {
  await ctx.request(`${API}/media/${enc(id)}`, { method: 'DELETE', headers: csrf });
  return null;
}

/** The media items a field holds, by id (missing ones left out). */
export async function mediaByIds(ids: string[], ctx: Ctx): Promise<MediaItem[]> {
  const found = await Promise.all(
    ids.map(async (id) => {
      try {
        return (await ctx.request(`${API}/media/${enc(id)}`)) as MediaItem;
      } catch {
        return null;
      }
    }),
  );
  return found.filter((file): file is MediaItem => file != null);
}

/** Puts `text` in at the cursor of the Markdown field `#targetId`, in a paragraph of its own (a file). */
export async function insertText(targetId: string, text: string, _ctx: Ctx): Promise<null> {
  insertMarkdown(document.getElementById(targetId), text, { block: true });
  return null;
}

/** Puts `text` in at the cursor of the Markdown field `#targetId`, within the line (a link). */
export async function insertInline(targetId: string, text: string, _ctx: Ctx): Promise<null> {
  insertMarkdown(document.getElementById(targetId), text);
  return null;
}

/**
 * Uploads the files that were pasted or dropped into the Markdown editor `field` (or chosen there), one after the
 * other, and puts each where the editor keeps its place: a picture, or a link to another file. Says which could not be
 * uploaded, and why, or nothing.
 */
export async function putFiles(field: Element, { files }: RtFiles, space: string, ctx: Ctx): Promise<string> {
  const failed: string[] = [];
  await whileUploading(async () => {
    for (const { id, file } of files) {
      try {
        placeFile(field, id, mediaMarkdown(await uploadMedia(file, '', space, ctx)), { block: true });
      } catch (e) {
        placeFile(field, id, null);
        failed.push(m.say.notUploaded({ name: file.name, why: saidError(e as Error) }));
      }
    }
  });
  return failed.join(' ');
}

/** Uploads files one after the other; stops at the first that fails. */
export async function uploadAll(files: File[], space: string, ctx: Ctx): Promise<MediaItem[]> {
  const out: MediaItem[] = [];
  for (const f of files) out.push(await uploadMedia(f, '', space, ctx));
  return out;
}

/** Where a version's schedule and preview are: `…/entries/{id}/<what>` or `…/singletons/{name}/<what>`. */
const versionUrl = (collection: string | null, id: string, what: string, locale: string) =>
  (collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/${what}` : `${API}/singletons/${enc(id)}/${what}`) + query({ locale });

/**
 * Sets when a version is published and unpublished (`datetime-local` values; `''` for none).
 * `collection` is null for a singleton, whose name is then `id`.
 */
export async function schedule(collection: string | null, id: string, locale: string, publishAt: string, unpublishAt: string, ctx: Ctx): Promise<Saved> {
  const at = (local: string) => fromLocalInput(local) || null;
  return (await ctx.request(versionUrl(collection, id, 'schedule', locale), {
    method: 'PUT',
    body: { publish_at: at(publishAt), unpublish_at: at(unpublishAt) },
    headers: csrf,
  })) as Saved;
}

/** Clears a version's scheduled publish, keeping a scheduled unpublish. */
export async function cancelPublish(collection: string | null, id: string, locale: string, unpublishAt: string | null, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(versionUrl(collection, id, 'schedule', locale), {
    method: 'PUT',
    body: { publish_at: null, unpublish_at: unpublishAt },
    headers: csrf,
  })) as Saved;
}

/**
 * Opens the model's preview page for a version's saved draft in a new tab, with a link that works
 * for an hour. The tab opens at once (a browser allows that only during the click), then loads.
 */
export async function preview(collection: string | null, id: string, locale: string, ctx: Ctx): Promise<string> {
  const tab = window.open('about:blank', '_blank');
  try {
    const body = (await ctx.request(versionUrl(collection, id, 'preview', locale), { method: 'POST', headers: csrf })) as {
      url: string | null;
    };
    if (tab && body.url) {
      tab.opener = null;
      tab.location.href = body.url;
    } else tab?.close();
    return body.url ?? '';
  } catch (e) {
    tab?.close();
    throw e;
  }
}

/** Puts `text` on the clipboard. Browsers refuse that without HTTPS (other than on this computer). */
export async function copy(text: string): Promise<void> {
  if (!navigator.clipboard) throw new Error(m.say.noCopy());
  await navigator.clipboard.writeText(text);
}

/** Makes an API key. `key` is the key itself, which is in this answer only. */
export async function createKey(form: KeyForm, ctx: Ctx): Promise<{ key: string; api_key: KeyLike }> {
  const scopes = scopesOf(form);
  if (!scopes.length) throw new Error(m.keys.nothingChosen());
  return (await ctx.request(`${API}/api-keys`, { method: 'POST', body: { name: form.name, scopes }, headers: csrf })) as { key: string; api_key: KeyLike };
}

const typeUrl = (form: TypeForm, dryRun: boolean) => `${API}/models/${enc(form.name)}${dryRun ? '?dry_run=true' : ''}`;

/** What saving a changed content type would do: nothing is saved yet. */
export async function reviewType(form: TypeForm, ctx: Ctx): Promise<Review> {
  return putType(form, noReview(), true, ctx);
}

/** Saves a changed content type, or (`saved` false) says in the review what is wrong, where the content stands in the way. */
export async function saveType(form: TypeForm, review: Review, ctx: Ctx): Promise<Review> {
  return putType(form, review, false, ctx);
}

async function putType(form: TypeForm, review: Review, dryRun: boolean, ctx: Ctx): Promise<Review> {
  const problem = typeProblem(form, []);
  if (problem) throw new Error(problem);
  const headers = { ...csrf, ...(form.version ? { 'If-Match': `"${form.version}"` } : {}) };
  try {
    const done = await ctx.request(typeUrl(form, dryRun), { method: 'PUT', body: putBody(form, review.asks), headers });
    return { ...(reviewOf(form, done) ?? review), saved: !dryRun };
  } catch (e) {
    const again = (e as Failure).status == 422 ? reviewOf(form, (e as Failure).body, review) : null;
    if (!again) throw e;
    return again;
  }
}

/** Creates a content type; returns the form as it is now saved. `types` are those there are. */
export async function createType(form: TypeForm, types: readonly { name: string }[], ctx: Ctx): Promise<TypeForm> {
  const problem = typeProblem(form, types);
  if (problem) throw new Error(problem);
  await ctx.request(typeUrl(form, false), { method: 'PUT', body: putBody(form, []), headers: { ...csrf, 'If-None-Match': '*' } });
  return settledForm(form);
}
