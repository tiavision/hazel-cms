// Requests that need more than an action attribute gives: an `If-Match` header with the revision the
// editor started from, and searches whose results go into a component's own state.
import { API } from './base';
import { createData, fieldsOf, formDirty, fromLocalInput, mediaIdsOf, patchBody, putData, refTargets, type Comparison, type Form, type ModelLike, type PublishResult, type SavedLike, type Variant, type MediaItem, type Ref, type RevisionFull, type RevisionInfo, type Titles } from './model';
export type { Ref, Titles };

import type { CallContext as Ctx } from '@tiaforge-ui/sinter';

/** An entry as the admin API returns it (the spec's `Entry`). */
export interface Saved {
  id: string;
  collection: string;
  slug?: string | null;
  status: string;
  changed: boolean;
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
}

const enc = encodeURIComponent;
const csrf = { 'X-CMS-Request': '1' };
/** `?locale=…` (or `&locale=…` after `sep`), or nothing for the default language. */
const lq = (locale: string, sep = '?') => (locale ? `${sep}locale=${enc(locale)}` : '');
const ifMatch = (rev: number | null) => (rev == null ? csrf : { ...csrf, 'If-Match': `"${rev}"` });

/** Creates a draft. */
export async function createEntry(collection: string, data: object, parentId: string | null, message: string, type: string, locale: string, ctx: Ctx): Promise<Saved> {
  const body = { data, ...(parentId ? { parent_id: parentId } : {}), ...(type ? { type } : {}), ...withMessage(message) };
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries${lq(locale)}`, { method: 'POST', body, headers: csrf })) as Saved;
}

/** Saves the changed fields of a draft (`{ data, parent_id? }`); 409 when someone saved since `rev`. */
export async function updateEntry(collection: string, id: string, rev: number, body: object, locale: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}${lq(locale)}`, {
    method: 'PATCH',
    body,
    headers: ifMatch(rev),
  })) as Saved;
}

/** Saves a singleton's whole draft. */
export async function putSingleton(name: string, rev: number | null, data: object, message: string, locale: string, ctx: Ctx): Promise<Saved> {
  const body = { data, ...withMessage(message) };
  return (await ctx.request(`${API}/singletons/${enc(name)}${lq(locale)}`, { method: 'PUT', body, headers: ifMatch(rev) })) as Saved;
}

/** An edit summary, when one was typed. */
const withMessage = (message: string) => (message.trim() ? { message: message.trim() } : {});

/** Publishes the draft as it was at `rev`. `collection` is null for a singleton. */
export async function publish(collection: string | null, id: string, rev: number, locale: string, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/publish` : `${API}/singletons/${enc(id)}/publish`;
  return (await ctx.request(url + lq(locale), { method: 'POST', headers: ifMatch(rev) })) as Saved;
}

export async function unpublish(collection: string | null, id: string, locale: string, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/unpublish` : `${API}/singletons/${enc(id)}/unpublish`;
  return (await ctx.request(url + lq(locale), { method: 'POST', headers: csrf })) as Saved;
}

/**
 * Deletes an entry's version in `locale` (the whole entry when it is not localized); 409
 * `entry_linked` while other entries link to it, unless `force`.
 */
export async function deleteEntry(collection: string, id: string, rev: number, force: boolean, locale: string, ctx: Ctx): Promise<null> {
  const q = (force ? '?force=true' : '') + lq(locale, force ? '&' : '?');
  await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}${q}`, { method: 'DELETE', headers: ifMatch(rev) });
  return null;
}

/** Moves a tree page under `parent` (`''` for the top level), after the sibling `after` (`''` for first). */
export async function move(collection: string, id: string, parent: string, after: string, locale: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}/move${lq(locale)}`, {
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
  ctx: Ctx,
): Promise<RevisionInfo[]> {
  void rev;
  void publishedAt;
  const body = (await ctx.request(`${historyUrl(model, id, singleton)}?limit=100${lq(locale, '&')}`)) as { items: RevisionInfo[] };
  return body.items;
}

/** One revision, with its data. */
export async function revision(model: string, id: string, singleton: boolean, rev: number, locale: string, ctx: Ctx): Promise<RevisionFull> {
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}${lq(locale)}`)) as RevisionFull;
}

/**
 * Two revisions to compare, with the titles of the entries and the names of the files their fields
 * hold. `model` is the entry's model, `models` all of them (for the title fields).
 */
export async function compare(
  model: ModelLike,
  models: ModelLike[],
  id: string,
  from: number,
  to: number,
  locale: string,
  ctx: Ctx,
): Promise<Comparison> {
  const get = (rev: number) => revision(model.name, id, model.kind == 'singleton', rev, locale, ctx);
  const [a, b] = await Promise.all([get(from), get(to)]);
  const fields = fieldsOf(model);
  const files = [...new Set([a, b].flatMap((r) => mediaIdsOf(fields, r.data)))];
  const [ta, tb, media] = await Promise.all([
    refTitles(refTargets(model, models, a.data, a.parent_id), ctx),
    refTitles(refTargets(model, models, b.data, b.parent_id), ctx),
    mediaByIds(files, ctx),
  ]);
  return { from: a, to: b, titles: { ...ta, ...tb, ...Object.fromEntries(media.map((m) => [m.id, m.filename])) } };
}

/** Scrolls to the element `#id` and focuses its heading, unless the focus is already in there. */
export async function reveal(id: string, _ctx: Ctx): Promise<null> {
  const el = document.getElementById(id);
  if (!el || el.contains(document.activeElement)) return null;
  el.scrollIntoView({ block: 'start' });
  el.querySelector<HTMLElement>('[tabindex="-1"]')?.focus({ preventScroll: true });
  return null;
}

/** Saves revision `rev` as the new draft; 409 when the draft is no longer at `current`. */
export async function restore(model: string, id: string, singleton: boolean, rev: number, current: number, locale: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}/restore${lq(locale)}`, { method: 'POST', headers: ifMatch(current) })) as Saved;
}

interface ListBody {
  items: { id: string; slug?: string | null; path?: string | null; data: { [k: string]: unknown } }[];
}

const refOf = (titleField: string | null) => (e: ListBody['items'][number]): Ref => {
  const t = titleField ? e.data[titleField] : null;
  return { id: e.id, title: typeof t == 'string' && t ? t : (e.path ?? e.slug ?? e.id) };
};

/** Entries of a collection whose title contains `q` (the first ten when `q` is empty). */
export async function searchEntries(collection: string, titleField: string | null, q: string, ctx: Ctx): Promise<Ref[]> {
  const params = new URLSearchParams({ limit: '10' });
  if (q.trim() && titleField) params.set('q', q.trim());
  if (titleField) params.set('fields', titleField);
  const body = (await ctx.request(`${API}/collections/${enc(collection)}/entries?${params}`)) as ListBody;
  return body.items.map(refOf(titleField));
}

/** The titles of the entries a form's relation fields point to, by id. */
export async function refTitles(
  targets: { collection: string; titleField: string | null; ids: string[] }[],
  ctx: Ctx,
): Promise<Titles> {
  const out: Titles = {};
  await Promise.all(
    targets.flatMap((t) =>
      t.ids.map(async (id) => {
        try {
          const e = (await ctx.request(`${API}/collections/${enc(t.collection)}/entries/${enc(id)}`)) as ListBody['items'][number];
          out[id] = refOf(t.titleField)(e).title;
        } catch {
          out[id] = id;
        }
      }),
    ),
  );
  return out;
}

/**
 * Saves an entry form: creates a new entry (`id` null), saves a draft's changes with the revision it
 * was loaded at, or (`singleton`) puts a singleton's whole data.
 */
export async function save(model: string, id: string | null, singleton: boolean, form: Form, message: string, locale: string, ctx: Ctx): Promise<Saved> {
  if (singleton) return putSingleton(model, form.entry?.rev ?? null, putData(form.draft), message, locale, ctx);
  if (!id || !form.entry) return createEntry(model, createData(form.draft), form.parent || null, message, form.type, locale, ctx);
  const body = { ...patchBody(form.draft, form.base, form.parent, form.baseParent, form.type, form.baseType), ...withMessage(message) };
  return updateEntry(model, id, form.entry.rev, body, locale, ctx);
}

/**
 * Creates an entry (or a singleton's record) and publishes it. When only the publishing fails, the draft is
 * there: it comes back with `unpublished`, so that the editor goes on with it instead of creating another.
 */
export async function createAndPublish(model: string, singleton: boolean, form: Form, message: string, locale: string, ctx: Ctx): Promise<Saved & { unpublished?: boolean }> {
  const saved = await save(model, null, singleton, form, message, locale, ctx);
  try {
    return await publish(singleton ? null : model, singleton ? model : saved.id, saved.rev, saved.locale ?? '', ctx);
  } catch {
    return { ...saved, unpublished: true };
  }
}

/**
 * Publishes an entry (or a singleton's record), saving the form's edits first. When only the publishing
 * fails after a save, the draft is kept: it comes back as not published.
 */
export async function saveAndPublish(model: string, singleton: boolean, form: Form, message: string, locale: string, ctx: Ctx): Promise<PublishResult> {
  const loaded = form.entry;
  if (!loaded) throw new Error('nothing to publish yet');
  const publishIt = (e: SavedLike) => publish(singleton ? null : model, singleton ? model : e.id, e.rev, e.locale ?? '', ctx);
  if (!formDirty(form)) return { entry: await publishIt(loaded), saved: false, published: true };
  const entry = await save(model, loaded.id, singleton, form, message, locale, ctx);
  try {
    return { entry: await publishIt(entry), saved: true, published: true };
  } catch {
    return { entry, saved: true, published: false };
  }
}

/** Starts the `locale` version of an entry as a copy of its `from` version (or the default language's). */
export async function translate(collection: string, id: string, locale: string, from: string, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}/translations`, { method: 'POST', body: { locale, ...(from ? { from } : {}) }, headers: csrf })) as Saved;
}

/** Uploads a file into the media library; a `personal` one is seen by its uploader only. */
export async function uploadMedia(file: File, alt: string, personal: boolean, ctx: Ctx): Promise<MediaItem> {
  const form = new FormData();
  form.append('file', file);
  if (alt.trim()) form.append('alt', alt.trim());
  if (personal) form.append('personal', 'true');
  return (await ctx.request(`${API}/media`, { method: 'POST', body: form, headers: csrf })) as MediaItem;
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
  return found.filter((m): m is MediaItem => m != null);
}

/**
 * Inserts `text` at the cursor of the textarea inside the element `#targetId` (a Markdown field),
 * as typing would: one undo step, and the editor hears its `input` event.
 */
export async function insertText(targetId: string, text: string, _ctx: Ctx): Promise<null> {
  const el = document.getElementById(targetId)?.querySelector('textarea');
  if (!el) return null;
  const { selectionStart: start, selectionEnd: end, value } = el;
  // In a paragraph of its own: a blank line before and after, unless at the start or the end.
  const newlines = (s: string) => s.length - s.replace(/^\n{0,2}/, '').length;
  const before = start == 0 ? '' : '\n'.repeat(2 - newlines([...value.slice(Math.max(0, start - 2), start)].reverse().join('')));
  const after = end == value.length ? '' : '\n'.repeat(2 - newlines(value.slice(end, end + 2)));
  const insert = before + text + after;
  if (el.offsetParent != null) el.focus();
  // Only typed into the textarea when it has the focus (not while a dialog holds it).
  if (document.activeElement !== el || !document.execCommand('insertText', false, insert)) {
    el.setRangeText(insert, start, end, 'end');
    el.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: insert }));
  }
  return null;
}

/**
 * Inserts `text` at the cursor of the textarea inside `#targetId`, within the line (a link), as
 * typing would.
 */
export async function insertInline(targetId: string, text: string, _ctx: Ctx): Promise<null> {
  const el = document.getElementById(targetId)?.querySelector('textarea');
  if (!el) return null;
  const { selectionStart: start, selectionEnd: end } = el;
  if (el.offsetParent != null) el.focus();
  // Only typed into the textarea when it has the focus (not while a dialog holds it).
  if (document.activeElement !== el || !document.execCommand('insertText', false, text)) {
    el.setRangeText(text, start, end, 'end');
    el.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: text }));
  }
  return null;
}

/** Uploads files one after the other; stops at the first that fails. */
export async function uploadAll(files: File[], personal: boolean, ctx: Ctx): Promise<MediaItem[]> {
  const out: MediaItem[] = [];
  for (const f of files) out.push(await uploadMedia(f, '', personal, ctx));
  return out;
}

/** Where a version's schedule and preview are: `…/entries/{id}/<what>` or `…/singletons/{name}/<what>`. */
const versionUrl = (collection: string | null, id: string, what: string, locale: string) =>
  (collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/${what}` : `${API}/singletons/${enc(id)}/${what}`) + lq(locale);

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
