# Milestones after the wiki (M9 to M14)

Added after M6 and trimmed since (see M12 and the note at the end). Order: M9 page
types (with `hazel-cms import`), M10 read-only MCP endpoint, M11 localization, M12 list widget, M13 image sizes, M14 preview
and scheduling. Each ends, like the earlier ones, in something that runs and is tested.

## M9: Page types for tree collections

Added at Tia's request. Today a tree collection has one form for every page, so the
`engineering` branch of a wiki cannot use a runbook form while `onboarding` uses a plain page. Page
types give one tree several forms, and sinter sites pick a template per type.

**Model.** A tree model keeps its shared fields (title, slug, summary: what every page has, what
navigation, search and links rely on) and adds `types`, each with a label and its own fields:

```yaml
kind: tree
title_field: title
slug_field: slug
fields: { title: ..., slug: ..., summary: ... }   # shared by every type
types:
  page:    { label: Page, fields: { body: { type: string, x-cms-widget: markdown } } }
  runbook: { label: Runbook, fields: { owner: ..., steps: ... }, children: [runbook] }
  section: { label: Section, fields: { intro: ... }, children: [page, runbook, section] }
root_types: [section, page]       # optional; default: every type
default_type: page                # optional; default: the first type
```

`children` lists the types allowed directly under a page of that type (default: every type), so
"everything under engineering is a runbook" is `engineering` being a section whose type allows
only runbooks, or a `runbook-folder` type with `children: [runbook]`. A model without `types` works
as today (one implicit type), so existing models and data need no change.

**Storage.** A `type` column on entries and revisions (a migration; existing rows get the default
type). The data stays one JSON object. Changing a page's type is a save, kept in its revisions;
fields the new type lacks are dropped on save (the old revision keeps them).

**Validation.** Each type compiles to its own JSON Schema (shared fields plus the type's fields,
`additionalProperties: false`). Create, save, restore and move check the type and the parent's
`children` rule (422 with the field `/type` or `/parent_id`).

**APIs.** Entries carry `type` beside `data`. In both OpenAPI specs a typed model's entry schema is
a `oneOf` of one schema per type, each with `type: { const: "runbook" }` and its own data schema,
so sinter narrows `doc.data` by `doc.type`; a site picks a template with `<sn-component
use="{ page: 'wiki-page', runbook: 'wiki-runbook' }[doc.type]">`. List items stay a union of all
fields, none required. Tree nodes (`/tree`, admin tree) and events carry `type`; lists filter by
`?type=`.

**Fits with M8.** Links, backlinks and search work over the fields of every type (`x-cms-search`
per field, wherever it is defined). Relation and media fields of every type are checked as today.
Moves check the `children` rule of the new parent. Export writes `type` into the front matter.

**Admin.** "New page" and "add child page" ask for the type when more than one is allowed there;
the form renders the type's fields; a "Change type" action shows which fields would be dropped.
The tree view shows each page's type.

**Done when:** the example wiki has a `runbook` type with its own fields and template, a runbook
cannot be created under a page whose type forbids it, and `sinter check` narrows `doc.data` by
`doc.type` against the exported spec.

**Built**. Differences from the plan above: the admin shows a "Page type" select on
every page of a typed tree (not only where several types are allowed), and changing it is a normal
save whose help text says that fields are dropped, rather than a separate dialog. The example
site shows a runbook's owner with `data-sn-if="doc.type == 'runbook'"`, which narrows `doc.data`
the same way an `sn-component` per type would.

### M9, second part: `hazel-cms import`

Added at Tia's request, next to M8's export. One-way like export, no two-way sync,
but export and import together round-trip: a wiki can start from an existing folder of Markdown
(an Obsidian vault, a docs folder, a GitHub wiki), move between instances (staging to production,
standalone to embedded), or be edited in bulk with scripts and imported again. It comes with page
types because an imported page may name its `type`.

**Command.** `hazel-cms import --from <dir> [--collection pages] [--publish] [--dry-run]`, the same
as `Cms::import(dir, options) -> ImportReport` in the library. `--dry-run` prints what would be
created, updated and skipped, and every problem, without writing.

**Reads the export layout** (M8): `<collection>/<path>.md`, `<collection>/<path>/index.md` for a
page with children, `<singleton>.md`, and `media/<id>/<file>`. A folder of plain Markdown with no
collection folder goes into `--collection`.

- **Front matter.** `id`, `path` or `slug`, `type` and `published_at` are system fields; the rest are
  the model's fields, validated as usual (problems listed per file, the file skipped). The body
  goes into the model's main Markdown field (`body`, else its first Markdown field).
- **Ids.** A file with an `id` that exists updates that entry's draft (one revision, edit summary
  "Imported"); an `id` that does not exist creates the entry with that id, so links into it keep
  working across instances; a file without one is a new page. Export already writes `id`.
- **Tree.** Folders become the page tree: `guides/index.md` is the `guides` page, `guides/setup.md`
  its child. A folder without `index.md` gets a page titled from the folder name. A file's slug is
  its file name unless the front matter says otherwise; the title is `title`, else the first `#`
  heading, else the file name.
- **Links,** in two passes (create every page first, then save the bodies): relative links to
  imported `.md` files become `entry:` links; `[[Page]]`, `[[folder/page]]` and `[[Page|label]]`
  resolve as on save (unknown ones stay as text, ambiguous ones are reported); everything else is
  kept.
- **Media.** `media/<id>/<file>` is uploaded with that id unless it exists (files are stored by
  hash, so nothing is stored twice). Obsidian embeds `![[diagram.png]]` and relative image paths
  are uploaded from beside the file and become Markdown images of the new media.
- **Publishing.** `--publish` publishes the imported pages that have `published_at` (all of them
  when the files carry none). Without it everything stays a draft.
- **Events and webhooks** fire as for any save; a large import arrives in few deliveries thanks
  to M8's debounce.

**Built**. Differences from the plan above: a file without an `id` updates the page
already at its path (trees) or slug, so re-importing a folder of notes changes nothing instead of
failing on taken slugs; `[[target]]` also matches a file name; embedded media are matched to
earlier imports by content and file name; `--dry-run` does not check media fields (the media are
not uploaded yet). Front matter keys that are not fields are ignored with a note instead of
failing the file, since Obsidian notes carry `aliases`, `cssclasses` and the like.

**Done when:** exporting a wiki and importing it into an empty instance gives the same pages,
paths, types, links, backlinks and media (a test compares the two), importing the export again
changes nothing, and an Obsidian-style folder imports as a tree with its `[[links]]` and embedded
images resolved.

## M10: Read-only MCP endpoint

Added at Tia's request. Internal wikis on hazel-cms need no crawler SEO, but AI agents
should be able to read the content. It comes right after M8 and page types because it is built on M8's search,
tree and links.

- **Transport.** An MCP server in the CMS router at `{base_path}/mcp`, over streamable HTTP, so an
  embedded CMS gets it too. Read-only: it has no tool that writes.
- **Who may read what.** The same callers and rules as the APIs: an API key (`read:public` sees
  published content, `read:drafts` also drafts), the built-in session, or the host's `Identity`.
  Roles and collection limits apply; nothing is visible through MCP that the caller could not read
  through the admin or public API. Off by default (`[cms.mcp] enabled = true`).
- **Tools.**
  - `search(query, collections?, limit?)`: M8's full-text search (language-aware, see M8), with
    snippets.
  - `get_page(path | id, collection?)`: one entry, its fields as data and Markdown bodies as
    Markdown, with `entry:` links written as site paths.
  - `list_children(path | id)` and `tree(collection, depth?)`: the page hierarchy.
  - `backlinks(path | id)`: the pages that link to a page.
  - `list_models()` and `describe_model(name)`: what collections exist and their fields.
- **Resources.** Each published page also as an MCP resource (`hazel-cms://pages/guides/setup`),
  so clients that browse resources see the tree.
- **Output.** Markdown for content (the stored Markdown, not HTML), JSON for structured results;
  large results are paged with a cursor.
- **Tests.** The permission matrix covers every tool, and a contract test runs an MCP client
  against it.

**Built**. Differences from the plan above: MCP moved to a stateless revision
(2026-07-28) in the meantime, so the endpoint serves it and the `initialize`-based revisions
before it, without sessions. Tools answer through in-process GET requests to the public or admin
API with the caller's headers, which is what keeps permissions identical. `get_page` keeps links
as `entry:<id>~slug` (an id an agent can pass back to `get_page`) and lists what each points to,
instead of rewriting them to site paths; drafts are read only when a tool is called with
`drafts: true`. Resources cover published tree pages only. Later, tools that write drafts were added, off by
default (`[cms.mcp] write_drafts`, see [MCP for AI agents](mcp.md)).

## M11: Localization

Content in several languages per entry. Locales are configured (`[cms] locales = ["en", "de"]`, the
first is the default); a model opts in with `localized: true`, and a field can opt out with
`x-cms-localized: false` (shared by every language, e.g. a date or a cover image).

**Decided (Tia): one variant per locale; each language publishes alone.** An entry
keeps one id; each locale is its own variant with its own draft, published copy, revisions, slug
and tree path, so German can be published while English is still a draft. Shared fields are
written to every variant in the same transaction.

- Storage: `locale` column on entries, revisions, events, links and the search index; unique slug and
  path per (collection, locale). Existing rows get the default locale in a migration.
- Public API: `?locale=de` (default: the default locale), `fallback=true` to serve the default
  locale where a translation is missing; responses carry `locale` and `locales` (the published ones).
- Admin: a locale switcher on the form, "translate from …" to start a variant from another, list
  filter and a per-locale status badge.
- Events, webhooks and `entry:` links carry the locale; a link resolves to the same locale, then
  to the default.

**Built**. Differences from the plan above:
- Each language's version is a row of its own (`id` is the row, `entry_id` the shared id, the
  first version's row id equals the entry id). Revisions and links are keyed by the row.
- The tree is shared by every language (changed at Tia's request after the first version, which
  kept a tree per language): parent and position belong to the entry, and a move or a new parent
  applies to every version, each recording a revision. A version's path is built from the slugs
  of its ancestors in its language, falling back to the default language's slug (else the first
  version's) where an ancestor has none; paths are recomputed after every tree change and at
  startup. Deleting one language of a page with subpages is allowed while another remains.
- The page type is shared as well (Tia's call): a type change rewrites every other version's draft
  in the same save (foreign fields dropped, missing fields of the new type copied from the saved
  version, a revision each); a new version takes the entry's type; an import that gives a new
  version another type is refused. Migration 0013 aligns existing versions with the
  first one.
- "Translate from …" is `POST …/entries/{id}/translations` (`{ locale, from? }`), a copy that
  stays a draft. A missing version is a 404 `not_translated` naming the languages it has.
- A shared field written into another language records a revision there ("Shared fields changed
  in the `de` version") and an `update` event; that version's links and search rows are not
  recomputed (shared fields are meant for dates, owners, media).
- The admin's list falls back to the default language for entries missing in the chosen one and
  shows a badge per language; relation pickers and titles stay in the default language.
- Search covers one language at a time. Export writes `<locale>/<model>/…`; import reads it back
  (`--locale` for loose files). MCP tools take `locale`; MCP resources stay default-language only.
- Startup moves rows when `localized` is switched on (to the default language) or off.
- Added later, for Bindery's sites in several languages (approved by Tia): languages are added while the CMS runs
  (`PUT /admin/api/locales`, kept in `hazel_meta`, after the config's); `localized` is turned on for a stored content
  type with its entries moved at once; and publishing one language puts the shared fields online in every published
  one, so a moved date is never right in one language only.

**What the milestones before M11 leave room for:** webhook payloads, the links table and the search index get a
`locale` field or column from the start (always the default until M11), so M11 changes no public
shape and needs no table rebuild beyond the entries' unique indexes.

## M12: List widget for typed objects (built: content blocks)

Scope trimmed by Tia: no page builder. JSON Schema already allows arrays of typed
objects (`type: array` whose items are `oneOf` objects told apart by a `type` const), and Markdown
covers most prose layouts. M12 adds only an admin widget for such arrays: add an item of a chosen
type, edit its fields with the usual widgets, reorder by drag and keyboard, collapse, remove.
Media usage and `entry:` links already read the whole entry JSON, so they work inside items. The
public API serves the array as data; a site maps each `type` to a component.

## M13: Image sizes and formats

Resized, responsive images on request, cached by hash.

- Endpoint shaped for sinter's `images.remote`:
  `/img?url={url}&w={w}&q={q}` and `&h={h}&fit=cover`. A site sets
  `sinter({ images: { remote: { url: 'https://cms.example.com/img?url={url}&w={w}&q={q}', cover: '…&h={h}&fit=cover…' } } })`
  and sinter's compiler, which already measures the layout and picks `srcset` widths and `sizes`,
  gets responsive CMS images with no sinter change. Only the CMS's own media URLs are accepted (no
  open proxy); widths are rounded to an allowed ladder to bound the cache.
- Format by `Accept` (AVIF, then WebP, else the original type), `Vary: Accept`, immutable caching.
- Reused from sinter (as settings, not code: sinter's pipeline is Node and sharp, the CMS is Rust):
  the width ladder (480, 960, 1440, 1920, 2560), the photo/graphic split (a PNG whose lossless WebP
  is over twice its AVIF is a photo), the encoder settings (AVIF quality 60 for photos with 4:2:0,
  70 with 4:4:4 for graphics; JPEG 82), the dominant color as a placeholder, and alpha detection.
  The CMS also stores dominant color and kind on upload, and the media API returns them.
- Encoder choice is part of M13: pure Rust (`image`, `fast_image_resize`, `ravif`) keeps the static
  musl build; libvips is faster but adds a C dependency. Variants are encoded once and kept in the
  blob store under the original's hash plus the settings.

**Built**, in pure Rust (new crate `hazel-cms-images`: `image`, `fast_image_resize`,
`ravif`, `jpeg-encoder`), so the static musl build stays. Differences from the plan above:

- Widths round up to a finer ladder than sinter's five fluid widths (64 … 2560, each step at most
  1.5× the one before), since sinter also asks for 1x/2x/3x of small fixed boxes such as avatars.
- Formats follow sinter's `<picture>` per kind rather than "AVIF, then WebP": a photo is AVIF,
  else JPEG (PNG with alpha); a graphic is lossless WebP, else PNG.
- `q` is accepted and checked (1–100) but not used: the qualities are sinter's fixed settings.
- Photos are encoded by `rav1e` itself, since `ravif` only does 4:4:4 chroma with 10 bits: sinter's 4:2:0 with 8 bits
  takes a third of the memory and half the time. JPEG is progressive with optimised Huffman tables, not mozjpeg. AVIF speed 6
  without assembly (no `nasm` needed to build): about 2 s for a 2560 px photo on 4 cores, once.
- The photo/graphic test samples the PNG with nearest-neighbour instead of Lanczos: the pure-Rust
  lossless WebP encoder pays far more than libwebp for the colours smoothing adds to a graphic.
- Upload stores `kind`, `color` and `alpha` (and the size after EXIF orientation); media uploaded
  before are analysed on their first resize. Variants are recorded in `hazel_media_variants`
  (at most 100 stored per original) and deleted with the original's bytes. GIF, AVIF and SVG
  are redirected to the file unchanged (no pure-Rust AVIF decoder).

## M14: Preview and scheduling

- Preview: a model sets `x-cms-preview-url: https://site.example.com/{path}?preview={token}`; the
  editor's Preview button opens it with a short-lived signed token that lets the public API serve
  that entry's draft (`?preview=<token>`, never cached, `Cache-Control: private, no-store`).
- Scheduling: "Publish at" and "Unpublish at" on the form; stored per entry (and locale); `cms.run()`
  publishes when due, as the scheduling user, with the usual events, webhooks and revisions. The
  list shows scheduled entries; changing the draft after scheduling asks whether to keep the
  schedule.

**Built**. Differences from the plan above: preview tokens are random (32 bytes,
stored as SHA-256) rather than signed, so they need no key and expire in the database (an hour);
a token serves only its own entry's draft, on single-entry reads, also by the draft's slug or path.
Without `{token}` in `x-cms-preview-url` the URL gets `preview=` added. Scheduling stores
`publish_at`/`unpublish_at`/`schedule_by` per language version; a scheduled publish takes the
draft as it is when due (not as it was when scheduled), so after a save the admin reminds the
editor and offers to cancel; the API does not ask. Due schedules are taken off the entry before
they run, so two processes never run one twice; a failed one is logged and dropped. The check
runs every 30 seconds (`Cms::publish_due()` for hosts without the background tasks).

## Wiki extras

**Built**, at Tia's request:

- Compare two revisions in an entry's history. The admin computes the difference (jsdiff) from the
  revisions API; the server has no diff endpoint.
- Recent changes (`GET /admin/api/changes`, `/admin/changes`), from the event log rather than the
  revisions: it also knows publishes, moves and deletes, and the audit log is for admins only. The
  log now keeps 30 days by default instead of 7. Deleting an entry writes its title on its events,
  so the list can still name it.
- Someone's own wiki on a site: `by-path` for personal trees in the admin API, read with that
  person's session, and `/my` in the example site. The public API serves only those made public.
- The same `by-path` for shared trees, published copies only, so that a site can show an internal wiki to
  signed-in people, and the role `viewer` for those who only read.

## Spaces

**Built**, at Tia's request: `spaces: true` keeps a collection in every person's personal space and in any
number of shared ones, with owners, editors and viewers ([Personal collections and shared spaces](spaces.md#personal-collections-and-shared-spaces)).
Entries of a space are stored under `<collection>~<scope>`, as those of personal collections were before:
the scope is a person's id, or a random one for a shared space, which no API shows.

Two rules, decided by Tia: reading shows the published copy to everyone, and only editing shows the draft; and what
is published is for the people of the space or, page by page, for everyone (`x-cms-share-url`, [Public pages](spaces.md#public-pages)). An app that does not want to bother people with publishing does it for them.

Left for later: public spaces, public links that expire or can be replaced, publishing a page with those below it, links between spaces, moving pages to another space (exporting and
importing copies them), webhooks for spaces, invitation links.

## Trash

**Built**: a deleted entry goes to the trash with its history and can be restored as a draft ([Trash](editing.md#trash)). Trashed
entries are in tables of their own, so nothing that reads entries has to leave them out.

Left for later: choosing another parent when restoring in the admin (the API takes `parent_id`), deleting a page together with its
subpages, emptying the trash at once, a trash for files.

## Old addresses

**Built**, at Tia's request: `by-path` and `by-slug` find an entry at the addresses it was published at before ([Old addresses](api.md#old-addresses)). The CMS keeps the addresses, since only it knows them; the redirect is the site's, which knows its URLs. The API does
not answer with a redirect of its own: hosts call the router in-process, where nothing follows one. Redirects from and to any
URL are not a job for the CMS.

## Page templates

**Built**: the pages below the one a model names (`x-cms-templates`) are offered as templates for a new page ([Wiki](wiki.md)). They are ordinary pages, so history, files, links and changes of the model reach them like any other, and the server
needs nothing new. Left for later: a template with the pages below it, templates for collections that are not trees.

## Live collaboration

Built: people who edit an entry at the same time share one text and see each other's cursors (Yjs in the browser, yrs in the
server, over a WebSocket). The text is kept in a table of its own; a version is made only by Save or Publish. Where that is not
possible, what others save is merged into the open form.

Left for later, at Tia's request: live editing inside content blocks. A field of content blocks is merged as one
value, so two people who both change it are asked which one to keep.

## Comments

Asked for by Tia. **Step 1, built**: threads on entries and their fields ([Comments](editing.md#comments)).
**Step 2, built**: mentions and notifications, which a host app can show as its own.
**Step 3, built**: comments on a passage of a text, outside content blocks.

Next, each on its own: tools for AI agents over MCP that read comments and leave a review; suggested changes that a person accepts; comments in exports when asked for.

## Left out on purpose

Trimmed by Tia as not core CMS features:

- HTML rendered on request for sites that don't use sinter. hazel-cms is built around sinter, whose
  sites render the stored Markdown tree themselves. Add it only if someone asks.
- Revision diffs and a recent-changes feed in M8. Tia brought both back, as pages of
  the admin (see "Wiki extras").
- Page building (block layouts, sections). See M12.

## M15: Content types without code

Added at Tia's request, so people without a technical background can create and
change content types such as "Shows" or "Team members", in hazel-cms's admin or in a builder on
top of it (Bindery).

**Step 1, built**: content types created and changed while the CMS runs, through
`PUT` and `DELETE /admin/api/models/{name}` (admins, keys with `manage:models`), stored in the
database beside the model files, with a dry run. Only changes that leave every existing entry
valid and need nothing rebuilt; everything else is refused with a sentence. The model set is
swapped at once, with both specs and their ETag.

**Step 2, built**: changes with a data step in one transaction, given as `migrate`
beside the definition: renaming fields (content and history move along), removing fields that
hold content (the history keeps it), and filling in values for fields that become required.
Safe type changes (whole number to number, short to long text) need no data step and worked
before. Left for later: changing relation, media, Markdown and search settings of a field in use,
and removing a page type or a whole type that has entries.

**Step 3, built**: a "Content types" page in the admin: a form with field kinds in everyday
words, and a review before saving that says what a change does to the entries there are and asks
for values where they need some. Open admins take in changed types at once, webhooks hear of them (`model`),
and a downloaded model file takes a type over at the next start. Content blocks and page types
stay with the API and the files. Left for later: editing those two on the page.
