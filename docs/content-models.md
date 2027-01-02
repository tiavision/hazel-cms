# Content models

One file per model in the models directory: YAML (`*.yaml`), or a ready JSON Schema
(`*.schema.json`). A model compiles to JSON Schema draft 2020-12, which drives validation, both
OpenAPI specs and the admin forms.

```yaml
# models/pages.yaml
label: Pages
kind: tree            # collection | singleton | tree
title_field: title
slug_field: slug      # filled in from the title when left empty
list: { columns: [title, path, updated_at], sort: path }
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  tags: { type: array, items: { type: string } }
```

Fields are JSON Schema plus one shorthand, `required: true`. Keywords starting with `x-cms-`
(`x-cms-widget`, `x-cms-relation`, `x-cms-label`, `x-cms-help`, ...) pass through to the specs.
`list` names the columns of the admin's list and its order. Without columns it shows the title, the first
date field of the model (such as `starts_at` of an event) and the last update.
`x-cms-index: true` on a field keeps [long lists](api.md#long-lists) fast. `x-cms-comments: false` turns [comments](editing.md#comments) off.
`public: false` keeps a model out of the public API. Changing a model file means editing it
and restarting; entries that no longer match are reported at startup.

## Content types in the admin API

Models can also be created and changed while the CMS runs, without files, by admins and by API
keys with `manage:models`. They are stored in the database (`hazel_models`) and come back on
every start, beside the model files. A name lives in one place: a model file cannot be changed
through the API (409 `defined_in_file`), and a file that defines a stored model differently stops the
CMS at startup. A file that says the same takes the model over, with all its entries; from then on the
model is changed in that file. A CMS may start with an empty models directory and get all its types this way.

- `PUT /admin/api/models/{name}` takes the definition, the same shape as a model file in JSON
  (`label`, `kind`, `title_field`, `slug_field`, `fields`, `types`, ...), and creates (201) or
  changes (200) the type. The answer lists what changed, one sentence each, and how many entries
  the type has. `?dry_run=true` checks the change and answers the same, without saving. `details` has the same changes
  for a program, each with a `code` (`field_added`, `field_removed`, ...), the field and how many entries it is about.
  `If-None-Match: *` only creates (409 `exists`); `If-Match: "<version>"` only changes the version you read (409 `changed`).
- `GET /admin/api/models[/{name}]` marks these types `stored: true` and returns their
  `definition` and its `version`; with `?counts=true` each model says how many `entries` it has.
- `GET /admin/api/models/{name}/file` is a stored type as a model file (YAML). Put it into the models directory and restart,
  and the file takes the type over.
- `DELETE /admin/api/models/{name}` deletes a stored type that has no entries and that no other
  type relates to (409 `has_entries`, `in_use`). What its [trash](editing.md#trash) holds is deleted for good.

A change is checked against every entry first (drafts and published copies, every language). It
is made only if all of them still fit, so a new optional field, labels and help, a looser limit,
or removing a field nobody filled in need nothing more. When content has to change too, `migrate`
beside the definition says how:

```json
{
  "label": "Shows",
  "fields": { "…": "the definition as it should be" },
  "migrate": {
    "rename": { "venue": "place" },
    "remove": ["seats"],
    "fill": { "price": 0 }
  }
}
```

- **`rename`** (old name to new) moves a field's content along: in drafts, published copies and
  the history. The title and slug fields can be renamed too, and two fields can swap names.
- **`remove`** removes a field together with what entries hold in it. Older versions in the
  history keep the content, so it comes back if the field does and such a version is restored.
  (Renaming another field to that name later drops it from the history; the dry run says so.)
- **`fill`** puts a value where a field is empty, for a field that becomes required. The slug,
  relations and media cannot be filled in.

The content, what is built from it (links, search, parsed Markdown) and the definition change in
one transaction; saves, scheduled publishing and imports wait for it. Revision numbers and dates
stay, and no events are sent for the entries, only one `model` event for the type ([Live updates](events.md#live-updates),
[Webhooks](events.md#webhooks)). What no longer fits after that is refused with 422 and
a sentence per field (`"1 entry would no longer fit `price`: …"`, with a `code` such as `no_value` and the number of `entries`), as
are, for now, changes to what a field links to, its media types, Markdown or search settings, the kind,
`personal`, turning `localized` off, and the page type rules of a tree. While a type has no entries, in the trash neither, all of
it can change except the kind, `personal` and turning `localized` off. Types kept in spaces (`personal`, `spaces`) are defined in files only.

Restoring an older version leaves out fields the model no longer has.

Once saved, the new models are served at once: the APIs, the admin, MCP and both OpenAPI specs,
whose `info.version` and ETag change with them, so a site built against the spec (a sinter site's
types) sees the change on its next fetch. `hazel-cms openapi` reads model files only; fetch
`/api/v1/openapi.json` from a running CMS to include stored types.

A **tree** keeps `parent_id`, a sibling `position` and a `path` (slugs joined by `/`) per entry.
A title in emoji or another script gives a slug that spells it out (`👋` is `waving-hand`, `Привет`
is `privet`), with a number when that is taken. Slugs are unique among siblings; renaming or moving a page rewrites the paths of its whole
subtree in one transaction, and a move below its own descendant is refused.

**Page types** give one tree several forms. The fields above are shared by every page; each type
adds its own, and may limit which types go below it:

```yaml
types:
  page: { label: Page }
  runbook:
    label: Runbook
    fields:
      owner: { type: string, required: true }
      last_tested: { type: string, format: date }
    children: [runbook]         # only runbooks below a runbook (default: any type)
root_types: [page, runbook]     # optional: types allowed at the top level
default_type: page              # optional: else the first type
```

Entries carry `type` beside `data` (`"type": "runbook"` in a create or PATCH; left out, a new
page gets the default type). Creates, saves, moves and restores check the type's fields and the
parent's `children` rule (422 at `/type` or `/parent_id`). Changing a page's type is a save that
drops the fields the new type lacks; the revision before keeps them. Pages saved before the model
had types count as the default type. In both OpenAPI specs a typed entry is a `oneOf` per type,
so in a sinter site `doc.type == 'runbook'` narrows `doc.data` to the runbook's fields. Tree
nodes and events carry `type`, lists filter by `?type=runbook,page`, and export writes `type` into
the front matter.

**Blocks** are a field holding a list of items, each of one kind with its own fields (no page
builder, no nesting: items hold no blocks):

```yaml
steps:
  type: blocks
  maxItems: 50
  blocks:
    step:    { label: Step, fields: { title: { type: string, required: true }, body: { type: string, x-cms-widget: markdown } } }
    command: { label: Command, fields: { command: { type: string, required: true } } }
```

The API stores and serves the list as plain JSON, each item naming its kind:
`[{ "type": "step", "title": "Prepare" }, { "type": "command", "command": "make deploy" }]`.
Each item is checked against its own kind (errors such as `/data/steps/1/command`). Markdown,
`entry:` links, media and relations inside items work like top-level fields (backlinks, search,
link rewriting in public responses, unpublished relations left out); with `?md=tree`,
`md.steps` is a list beside the items, the trees of each item's Markdown fields or null. Both
OpenAPI specs have a schema per kind (`PagesStepsCommandBlock`) and a union with a discriminator
on `type` (`PagesStepsBlock`), so in a sinter site `item.type == 'command'` narrows the item.
A `*.schema.json` model writes the same shape directly: an array whose `items` are a `oneOf` of
objects, each with a `type` constant.
