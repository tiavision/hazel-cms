# Milestones after the wiki (M9 to M14)

Added after M6 and trimmed since (see M12 and the note at the end). Order: M9 page
types, M10 read-only MCP endpoint, M11 localization, M12 list widget, M13 image sizes, M14 preview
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

## M10: Read-only MCP endpoint

Added at Tia's request. Internal wikis on sintera need no crawler SEO, but AI agents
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
- **Resources.** Each published page also as an MCP resource (`sintera://pages/guides/setup`),
  so clients that browse resources see the tree.
- **Output.** Markdown for content (the stored Markdown, not HTML), JSON for structured results;
  large results are paged with a cursor.
- **Tests.** The permission matrix covers every tool, and a contract test runs an MCP client
  against it.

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

**What the milestones before M11 leave room for:** webhook payloads, the links table and the search index get a
`locale` field or column from the start (always the default until M11), so M11 changes no public
shape and needs no table rebuild beyond the entries' unique indexes.

## M12: List widget for typed objects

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

## M14: Preview and scheduling

- Preview: a model sets `x-cms-preview-url: https://site.example.com/{path}?preview={token}`; the
  editor's Preview button opens it with a short-lived signed token that lets the public API serve
  that entry's draft (`?preview=<token>`, never cached, `Cache-Control: private, no-store`).
- Scheduling: "Publish at" and "Unpublish at" on the form; stored per entry (and locale); `cms.run()`
  publishes when due, as the scheduling user, with the usual events, webhooks and revisions. The
  list shows scheduled entries; changing the draft after scheduling asks whether to keep the
  schedule.

## Left out on purpose

Trimmed by Tia as not core CMS features:

- HTML rendered on request for sites that don't use sinter. sintera is built around sinter, whose
  sites render the stored Markdown tree themselves. Add it only if someone asks.
- Revision diffs and a recent-changes feed in M8. Keeping revisions is enough for the core; a wiki
  site or a small add-on can build both on the revisions API.
- Page building (block layouts, sections). See M12.
