# APIs

Both specs are generated at runtime from the models and served with an ETag:
`/api/v1/openapi.json` and `/admin/api/openapi.json`. `info.version` is the models' revision
hash. The admin spec names every model, internal ones included, so it needs a sign-in with a role, or
an API key with a draft or write scope (401 and 403 otherwise). `hazel-cms openapi --admin` prints it
without a server.

**Public API** (`/api/v1`, published content only)

| Route | Returns |
|---|---|
| `GET /api/v1/{collection}` | A page of published entries. `limit`, `cursor`, `sort=-published_at`, `fields=a,b`, `filter[field]=value` (array fields: contains), `filter[field][after]=…` / `[before]=…` on numbers, dates and times (`now`, `today` and dates in the configured `time_zone`), `upcoming=starts_at[,ends_at]` / `past=…` (an entry is upcoming until its end, or without one until the end of the day it starts; soonest / latest first). |
| `GET /api/v1/{collection}/{id}` | One entry. |
| `GET /api/v1/{collection}/by-slug/{slug}` | One entry of a flat collection, also by a slug it had before ([Old addresses](#old-addresses)). |
| `GET /api/v1/{tree}/by-path?path=guides/setup` | One entry of a tree, also by a path it had before ([Old addresses](#old-addresses)). |
| `GET /api/v1/{singleton}` | A singleton. |
| `GET /api/v1/{tree}/tree?root=&depth=` | Ids, titles, paths and positions of published pages, for navigation. |
| `GET /api/v1/{tree}/{id}/children` | A page's published children, in order. |
| `GET /api/v1/{collection}/{id}/backlinks` | Published entries that link here. |
| `GET /api/v1/search?q=&collections=&limit=&cursor=` | Full-text search over published entries, best first, with a highlighted snippet. With [languages](languages.md): `locale`, `fallback`. |
| `GET /api/v1/media/{id}` | A published file's details (alt text, size, type, `url`). |
| `GET /media/{id}/{filename}` | The file itself (also `/media/{id}`). See [Media](media.md). |
| `GET /img?url=…&w=…` | A resized image (`&h=…&fit=cover` to crop). See [Image sizes](media.md#image-sizes). |
| `GET /api/v1/events?collections=a,b` | Server-sent events: publish, unpublish and delete of public content ([Live updates](events.md#live-updates)). |

Lists return `{ "items": [...], "next": "<cursor>" | null }`. Responses carry an `ETag` and
honour `If-None-Match`. JSON and the admin are sent compressed (gzip) to clients that accept it.
Every route that returns entries takes `related=author,topics` ([Related entries](#related-entries)).

**Admin API** (`/admin/api`)

| Route | |
|---|---|
| `GET, POST /admin/api/collections/{c}/entries` | List (also `status=draft\|published`, and `q=` to search the title field), create. |
| `GET, PATCH, DELETE …/entries/{id}` | PATCH replaces the fields it names; `null` removes one. Trees also take `parent_id` to move. |
| `POST …/entries/{id}/publish`, `…/unpublish` | Copy the draft to the published copy, or remove it. |
| `POST …/entries/{id}/share`, `…/unshare` | Let everyone read the published copy of a page of a space, or stop it ([Public pages](spaces.md#public-pages)). |
| `GET, PUT /admin/api/singletons/{name}` and `…/publish`, `…/unpublish` | Singletons. |
| `GET /admin/api/collections/{tree}/tree`, `POST …/entries/{id}/move` | The whole tree with drafts, or with `published=true` the published pages only, for navigation; move a page (`{ "parent_id", "after" }`). |
| `GET /admin/api/collections/{tree}/by-path?path=` | One page, ready to show on a site to someone signed in ([Pages for signed-in people](#pages-for-signed-in-people)). |
| `GET /admin/api/changes?collections=a,b` (`limit`, `before`) | Recent changes, newest first: what was done to which entry, by whom, with the edit summary. Only collections the caller may read. |
| `GET …/entries/{id}/backlinks`, `GET /admin/api/search?q=` | Drafts that link here; search drafts. With `published=true`: published copies only. The list also takes `links=broken\|orphans`. |
| `GET /admin/api/linked?ids=` | The title, path and collection of the entries that `entry:` links lead to, by their ids (100 at most). |
| `GET /admin/api/models`, `/admin/api/models/{name}` | Models with their compiled schemas. |
| `POST /admin/api/media` (multipart `file`, `alt`) | Upload into the media library. `GET` lists it (`q`, `type=image`, `mine=true`, `cursor`). |
| `GET, PATCH, DELETE /admin/api/media/{id}`, `…/usage` | One file: alt text and filename, where it is used, delete (409 while entries use it). |
| `/admin/api/spaces…` | [Shared spaces](spaces.md#personal-collections-and-shared-spaces). |
| `GET /admin/api/events?collections=a,b` | Server-sent events of every change, drafts included, for the collections the caller may read. |
| `GET, POST /admin/api/webhooks`, `GET, PATCH, DELETE …/webhooks/{id}` | Webhooks (admins only). Create returns the signing secret once. |
| `POST …/webhooks/{id}/test`, `…/secret`, `GET …/deliveries`, `POST …/deliveries/{d}/retry` | Send a test, replace the secret, the delivery log, send a delivery again. |
| `GET …/entries/{id}/revisions` (`limit`, `before`) | The entry's history, newest first: who saved each revision and when, which one is the draft and which one is live. |
| `GET /admin/api/collections/{c}/trash` (`limit`, `before`), `POST …/trash/{id}/restore`, `DELETE …/trash/{id}` | [Deleted entries](editing.md#trash), last deleted first; bring one back, delete one for good. |
| `GET …/revisions/{rev}`, `POST …/revisions/{rev}/restore` | One revision with its data; restore it as a new draft revision. Singletons have the same under `/admin/api/singletons/{name}/revisions`. |

With `?publish=true`, creating or changing an entry (or a singleton) publishes it in the same step, for scripts and apps that
send finished content. It needs the right to publish. When publishing is refused, nothing is saved either. Without it, a save only
changes the draft.

Writes may carry an edit summary, `"message"`, stored with the revision. Deleting an entry
that others link to answers 409 `entry_linked` with the list, unless `?force=true`. It goes to the [trash](editing.md#trash).

Writes take `If-Match: <rev>` (entry responses send `ETag: "<rev>"`); a stale revision returns
409 with the current entry. Invalid bodies return 422 with
`errors: [{ "path": "/data/title", "message": "...", "code": "maxLength" }]`, paths as JSON Pointers into the body.
`code` says what is wrong in one word, for a client that says it in its own language: the keyword of the schema, or a word
of the CMS's own (`taken`, `not_found`). Not every error has one.

## Long lists

A list sorted, compared or filtered by a field of the model reads every entry of the collection. That takes a few milliseconds
with a thousand entries, and about half a second to three seconds with 200,000. For the fields that lists go by, such as the date
in an archive of events, or the price and the maker in a catalogue or in imported data, have an index:

```yaml
# models/events.yaml
fields:
  starts_at: { type: string, format: date-time, x-cms-index: true }
  ends_at: { type: string, format: date-time, x-cms-index: true }
  venue: { type: string, x-cms-index: true }
```

`sort=`, `filter[field]=`, `[after]` / `[before]`, `upcoming=` and `past=` on these fields then take a few milliseconds
however long the collection is, on every page, in the public API and the admin. What a list has and its order stay the same. For
`upcoming=starts_at,ends_at`, index both fields.

It is worth it from roughly 10,000 entries in a collection. Each field makes saves up to a tenth slower and the database
larger (27 MB for a date in 200,000 published entries, which are indexed as drafts and as published). So index what
lists go by, not every field, and no long texts.

- It works on texts, dates, numbers and yes/no fields of collections and trees, also in [spaces](spaces.md#personal-collections-and-shared-spaces)
  and with [languages](languages.md). Lists by what the CMS keeps for each entry (`published_at`, `updated_at`, `slug`, ...) do not use
  it, so a field of such a name cannot have it.
- The index is made at the next start, or when the content type is saved through the API, and dropped when the setting or the
  field goes. With 200,000 entries that takes up to two seconds for each copy (drafts and published); saves wait meanwhile, and a
  start is over when it is done. If it fails, the log says so and lists work as without it.
- One index serves a list. A filter that many entries match, together with an order that has no index, still reads all of those.

## Related entries

A relation field holds the id of another entry, or a list of ids. With `related=` and the names of such fields, the entries they
point to come along, so that a page and its author take one request:

`GET /api/v1/posts/by-path?path=hello&related=author,topics`

```json
{ "id": "01J…", "data": { "title": "Hello", "author": "01H…", "topics": ["01K…", "01M…"] },
  "related": { "author": { "id": "01H…", "collection": "people", "data": { "name": "Ada" } },
               "topics": [{ "id": "01K…", "…": "…" }, { "id": "01M…", "…": "…" }] } }
```

- It works on lists, single entries, singletons, a page's children, and
  [pages for signed-in people](#pages-for-signed-in-people). `data` keeps the ids.
- For a blocks field, name the field: `related.steps` is a list beside its items, for each an object
  with the entries of its relation fields, or null (`related.steps[2].page`).
- A related entry is what reading it alone returns, `md=tree` and `links=raw` included, but without `breadcrumbs`. Its own
  relations stay ids.
- **Nobody gets more than they could read one by one.** Drafts, entries of collections that are not public, and pages of a
  space that are not public are left out for visitors; for someone signed in, what they may not read. So a field can be
  missing in `related`, and a list can be shorter than the ids in `data`.
- It comes in the language of the entry, or else in the default one.
- With `fields=`, name the relation field there, too.
- The `ETag` changes when a related entry does. For [live updates](events.md#live-updates), listen to its collection as well.

## Old addresses

The CMS remembers where an entry was published before it was renamed, moved or taken offline, in each language. When nothing
is published at an address any more, `by-path` and `by-slug` return the entry that was there last, with its current `path` or
`slug` and the address you asked for as `moved_from`:

```json
{ "id": "01J…", "path": "docs/setup", "moved_from": "guides/setup", "data": { "…": "…" } }
```

The redirect itself is up to your site, which knows its URLs. Where a server renders the pages, answer with a 301 to the
current address when `moved_from` is there; in the browser, replace the address, as the
[example site](../examples/site/page.html) does. A site that ignores the field shows the page at both addresses.

- Pages below a renamed or moved page are found at their old addresses, too.
- What is published at an address now always comes first. An entry that is not published is a 404 at each of its addresses.
- An entry restored from the [trash](editing.md#trash) has its old addresses again once it is published. Deleted for good, it loses them.
- The same goes for [pages for signed-in people](#pages-for-signed-in-people), with the rights they have there.
- It starts with version 0.5.0: renames made before the upgrade are not known. Exports do not contain old addresses. Redirects between any other
  two URLs belong to your site or its proxy.

## Pages for signed-in people

A tree that is not public (no `public: true`), such as an internal handbook, can still be shown on a site
to people with a role, for example viewers. The site reads the admin API with the person's session cookie,
so it must share the CMS's host:

- `GET /admin/api/collections/{tree}/by-path?path=guides/setup` returns the published copy in the public
  API's shape: `breadcrumbs`, `links`, `?md=tree` for parsed Markdown, `?related=`, and `entry:` links as site URLs
  (`x-cms-url`). Links lead to published pages of every collection the person may read; any other link
  counts as missing, and says nothing about its target. Pages that are not published are a 404. People who may
  edit the page also get `changed`: whether its draft has unpublished changes.
- `GET /admin/api/collections/{tree}/tree?published=true` lists the published pages for the navigation. Without
  `published=true`, the tree has the drafts' addresses, which `by-path` does not know until they are published.
- `published=true` on search and on an entry's backlinks leaves drafts out of these, too.
- For a tree kept in spaces, all of them take the [space](spaces.md#personal-collections-and-shared-spaces).

The answers are `Cache-Control: private, no-store`.
