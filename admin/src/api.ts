// Requests that need more than an action attribute gives: an `If-Match` header with the revision the
// editor started from, and searches whose results go into a component's own state.
import { API } from './base';
import { createData, patchBody, putData, type Form, type Ref, type RevisionFull, type RevisionInfo, type Titles } from './model';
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
}

const enc = encodeURIComponent;
const csrf = { 'X-CMS-Request': '1' };
const ifMatch = (rev: number | null) => (rev == null ? csrf : { ...csrf, 'If-Match': `"${rev}"` });

/** Creates a draft. */
export async function createEntry(collection: string, data: object, parentId: string | null, ctx: Ctx): Promise<Saved> {
  const body = parentId ? { data, parent_id: parentId } : { data };
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries`, { method: 'POST', body, headers: csrf })) as Saved;
}

/** Saves the changed fields of a draft (`{ data, parent_id? }`); 409 when someone saved since `rev`. */
export async function updateEntry(collection: string, id: string, rev: number, body: object, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}`, {
    method: 'PATCH',
    body,
    headers: ifMatch(rev),
  })) as Saved;
}

/** Saves a singleton's whole draft. */
export async function putSingleton(name: string, rev: number | null, data: object, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${API}/singletons/${enc(name)}`, { method: 'PUT', body: { data }, headers: ifMatch(rev) })) as Saved;
}

/** Publishes the draft as it was at `rev`. `collection` is null for a singleton. */
export async function publish(collection: string | null, id: string, rev: number, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/publish` : `${API}/singletons/${enc(id)}/publish`;
  return (await ctx.request(url, { method: 'POST', headers: ifMatch(rev) })) as Saved;
}

export async function unpublish(collection: string | null, id: string, ctx: Ctx): Promise<Saved> {
  const url = collection ? `${API}/collections/${enc(collection)}/entries/${enc(id)}/unpublish` : `${API}/singletons/${enc(id)}/unpublish`;
  return (await ctx.request(url, { method: 'POST', headers: csrf })) as Saved;
}

export async function deleteEntry(collection: string, id: string, rev: number, ctx: Ctx): Promise<null> {
  await ctx.request(`${API}/collections/${enc(collection)}/entries/${enc(id)}`, { method: 'DELETE', headers: ifMatch(rev) });
  return null;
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
  ctx: Ctx,
): Promise<RevisionInfo[]> {
  void rev;
  void publishedAt;
  const body = (await ctx.request(`${historyUrl(model, id, singleton)}?limit=100`)) as { items: RevisionInfo[] };
  return body.items;
}

/** One revision, with its data. */
export async function revision(model: string, id: string, singleton: boolean, rev: number, ctx: Ctx): Promise<RevisionFull> {
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}`)) as RevisionFull;
}

/** Saves revision `rev` as the new draft; 409 when the draft is no longer at `current`. */
export async function restore(model: string, id: string, singleton: boolean, rev: number, current: number, ctx: Ctx): Promise<Saved> {
  return (await ctx.request(`${historyUrl(model, id, singleton)}/${rev}/restore`, { method: 'POST', headers: ifMatch(current) })) as Saved;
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
export async function save(model: string, id: string | null, singleton: boolean, form: Form, ctx: Ctx): Promise<Saved> {
  if (singleton) return putSingleton(model, form.entry?.rev ?? null, putData(form.draft), ctx);
  if (!id || !form.entry) return createEntry(model, createData(form.draft), form.parent || null, ctx);
  return updateEntry(model, id, form.entry.rev, patchBody(form.draft, form.base, form.parent, form.baseParent), ctx);
}
