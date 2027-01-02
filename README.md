# hazel-cms

A small, self-hosted headless CMS: one Rust binary on SQLite, a JSON API described by OpenAPI
3.1 from day one, and content models in plain files. It is a library first, so a host axum
app can embed it and still ship one binary. Its first content models are a wiki: a `pages`
tree and a `settings` singleton.

Status: 0.x. It does what this page describes, and minor versions may still change the APIs, the
config and the Rust library; [CHANGELOG.md](CHANGELOG.md) says what changed.

## Install

Static Linux binaries (x86_64 and ARM64) are attached to each
[release](https://github.com/tiavision/hazel-cms/releases), and a container image is published
at `ghcr.io/tiavision/hazel-cms`:

```sh
docker run -p 8080:8080 -v hazel-cms-data:/data ghcr.io/tiavision/hazel-cms
```

To try it on your own computer, admin included, turn on the [sign-in for that](#on-your-own-computer), and open
http://localhost:8080/admin/. The `127.0.0.1` keeps others in your network out:

```sh
docker run -p 127.0.0.1:8080:8080 -v hazel-cms-data:/data -e HAZEL_CMS__PUBLIC_URL=http://localhost:8080 \
  -e HAZEL_CMS__AUTH__LOCAL_SIGN_IN=true ghcr.io/tiavision/hazel-cms
```

To embed it in a Rust app, `cargo add hazel-cms` (see [Embedding](#embedding-in-a-host-app)).

[docs/deploy.md](docs/deploy.md) covers configuration, a reverse proxy, backups and upgrades.

**To build a website on it, start with [examples/starter](examples/starter)**: a small site to copy, with
[sinter](https://github.com/tiaforge/sinter). You click a content type together in the admin, and the pages are checked
against its real fields.

[examples/site](examples/site) is a small wiki built with sinter against the exported public
spec: pages by path, breadcrumbs, Markdown, and live reload on publish.

## Quick start

From a checkout; with a release binary, write `hazel-cms` for `cargo run -q -p hazel-cms-server --`.

```sh
KEY=$(cargo run -q -p hazel-cms-server -- api-key create --name dev --scope 'write:*')
cargo run -p hazel-cms-server -- serve            # http://127.0.0.1:8080, models from ./models
curl -s localhost:8080/admin/api/collections/pages/entries -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' -d '{"data":{"title":"Guides"}}'
```

The server reads an optional TOML config (`--config hazel-cms.toml`, see
[`hazel-cms.example.toml`](hazel-cms.example.toml)) and environment overrides such as
`HAZEL_LISTEN` and `HAZEL_CMS__DATA_DIR`.

| Command | What it does |
|---|---|
| `hazel-cms serve` | Runs the server. |
| `hazel-cms openapi --public` / `--admin` | Prints a spec without starting the server, for sinter's template type checks. |
| `hazel-cms openapi --admin-ui` | Prints the generic admin spec the admin UI is checked against (`{collection}` instead of one set of paths per model). |
| `hazel-cms check-models` | Checks the model files and prints a summary. |
| `hazel-cms api-key create --name ci --scope write:pages` | Creates an API key and prints it once. |
| `hazel-cms export --out dir` | Writes published content as Markdown files with YAML front matter (see [Wiki](#wiki)). |
| `hazel-cms import --from dir` | Reads such files back in, or a folder of notes with `--collection pages`; `--publish`, `--dry-run` (see [Wiki](#wiki)). |
| `hazel-cms reindex` | Rebuilds the search index, the links table and the parsed Markdown from the entries. |

## Sign-in, roles and API keys

The admin API answers only to a signed-in user (OIDC session cookie), an API key, or, when
embedded, the host's `Identity`. Anonymous requests get 401 with a `login_url`.

**OIDC login** (any OpenID Connect provider; tested against [Pocket ID](https://pocket-id.org)):

```toml
[cms]
public_url = "https://cms.example.com"          # required: the redirect URI is built from it

[cms.auth]
# First admins: "<issuer>|<subject>", or an email the provider marks as verified.
bootstrap_admins = ["https://id.example.com|9332ee67-fd8d-435d-880b-9aa03e08d807"]
# Optional: take the role from a claim on every login.
role_from_claim = { claim = "groups", map = { cms-admins = "admin", writers = "author" } }

[[cms.auth.providers]]
id = "pocketid"
name = "Pocket ID"
issuer = "https://id.example.com"
client_id = "…"
client_secret_env = "POCKET_ID_CLIENT_SECRET"   # or client_secret = "…"
scopes = ["openid", "email", "profile", "groups"]
```

In Pocket ID, add an OIDC client with the callback URL `{public_url}{base_path}/auth/callback`
and the logout callback URL `{public_url}{base_path}/admin/`, and keep PKCE on. Pocket ID marks
emails as unverified unless the user verified them, so prefer `issuer|subject` (the user's id
in Pocket ID) for `bootstrap_admins`.

<a id="on-your-own-computer"></a>
**On your own computer** no provider is needed:

```toml
[cms]
public_url = "http://localhost:8080"

[cms.auth]
local_sign_in = true
```

The sign-in page then has a button "This computer", which signs in whoever presses it as an admin, without a password. So it
is never for a server, and hazel-cms keeps it at home as far as it can:

- It does not start with this setting unless `public_url` is at `localhost`, `127.0.0.1` or `[::1]`.
- The button, and the sessions it starts, work only for requests sent to such an address (`Host`, `X-Forwarded-Host`,
  `Forwarded`), and not for connections from public addresses. Another website cannot press it for you.
- Without the setting, those sessions are worth nothing. Its "Local admin" stays in the list of users until you delete it.

It cannot notice a proxy or tunnel that hides the address people use, nor someone in your own network who pretends to ask for
`localhost`: keep `listen` at `127.0.0.1`, and in Docker publish the port as `127.0.0.1:8080:8080`.

| Route | |
|---|---|
| `GET /auth/providers` | The configured providers with their login URLs, and the sign-in for your own computer when it is on (`this-computer`). |
| `GET /auth/login?provider=<id>&return_to=/path` | Starts a login (authorization code with PKCE and a nonce). |
| `GET /auth/callback` | Verifies the ID token, signs the user in with an `HttpOnly` `SameSite=Lax` cookie. A person who cancels at the provider, or whose sign-in fails, comes back to the admin's sign-in page, which says so; a client that does not ask for HTML gets the error as JSON. |
| `POST /auth/logout` | Ends the session; returns `{ "redirect": "<provider end-session URL>" \| null }`. |

Sessions are stored in SQLite (idle timeout `session_idle_minutes`, default 12 hours; absolute
limit `session_max_hours`, default 7 days). Requests that change state with a session cookie
must send `X-CMS-Request: 1`, which a cross-site form cannot.

**Roles.** A new user has no role (403 `no_access`) until an admin gives one, a bootstrap rule
or `role_from_claim` applies. A role from the claim is checked at every sign-in and goes away when
the claim no longer gives one; a role an admin gave stays.

| Role | May |
|---|---|
| `admin` | Everything, including users, API keys and the audit log. |
| `editor` | Create, edit, publish and delete any entry, edit singletons. Optionally limited to some collections. |
| `author` | Create entries, edit their own, delete their own unpublished ones. No publishing, no singletons. Cannot change an entry while it is scheduled to be published, nor what other people's language versions share with theirs (shared fields, type, place in the tree). |
| `viewer` | Read what an author may read, drafts included, and [comment](#comments) on it, but change nothing: no uploads, no restoring, no preview links. |

A role can be limited to some collections (`collections` on the user, or on a host's principal). Such a
person sees nothing of the others, and only the [files](#media) theirs use.

In [personal collections and shared spaces](#personal-collections-and-shared-spaces) these roles are only the
way in: any role will do, and what someone may do there depends on the space.

**API keys** (`Authorization: Bearer hazel_…`, only a hash is stored) carry scopes:
`read:public`, `read:drafts`, `write:*` or `write:<collection>` (writes include publishing),
`draft:*` or `draft:<collection>`, `comment:*` or `comment:<collection>`, `write:media`, `draft:media`, and `manage:models` to create and change [content types](#content-types-in-the-admin-api).
Keys never manage users, keys or the audit log. Create them in the admin under Admin, API keys, with the CLI, `Cms::create_api_key`,
or `POST /admin/api/api-keys`. Set `public_api_key_required = true` to make the public API need
a key with `read:public`.

A key with `draft:<collection>` is for an AI agent or a script whose work a person looks over. It reads the
collection with its drafts, creates entries and saves drafts, and that is all: it cannot publish, schedule, delete, use the trash
or import. With `draft:*` or `draft:media` it also uploads files, but does not change or delete any. Nor can it change what readers see in other ways: a draft that is scheduled to be published, and
the place of a page that is published, are refused (403 `scheduled`, `published`). With several scopes, a key may do
what any of them allows, so do not give it `write:` for the same collection.

A key with `comment:<collection>` is for an agent that reviews. It reads the collection with its drafts and [comments](#comments) on it, and changes
no content. Keys with `draft:` or `write:` comment, too.

**A key for one person.** A key belongs to nobody, and so it is in no [space](#personal-collections-and-shared-spaces). One made with
`--user` acts for a person who has signed in before, such as for their AI agent:

```sh
hazel-cms api-key create --name agent --scope 'draft:*' --user ann@example.com
```

It reaches that person's personal space and the shared spaces they are in. It may do what its scopes and the person's role, in
the CMS and in the space, both allow, and loses at once what they lose. What it writes is theirs, and histories show both names:
"Ann (agent)". It does not manage spaces or their members, and does not edit live. It is made on the server only (or with
`Cms::create_personal_api_key`), not through the admin API, since an admin has no access to other people's spaces.
The key works until it is revoked or the person has no role any more: when someone leaves your company, taking away their login is not enough.

| Admin route | |
|---|---|
| `GET /admin/api/me` | Who is asking, with role, collections and scopes. |
| `GET /admin/api/users`, `PATCH, DELETE /admin/api/users/{id}` | Users; PATCH sets `role` and `collections`. The last admin cannot be removed. |
| `GET, POST /admin/api/api-keys`, `DELETE …/{id}` | API keys; POST returns the key once. |
| `GET /admin/api/audit?limit=&before=` | Logins, writes, publishes, role and key changes. |

## Admin UI

The admin is served at `{base_path}/admin/` (open `http://127.0.0.1:8080/admin/` after
`hazel-cms serve`). It is one generic [sinter](https://github.com/tiaforge/sinter) app styled with
temper that reads the models at runtime: a list per collection (search by title, status filter,
sortable columns, "show more"), and a form per entry with a widget per field (text, textarea,
number, toggle, date, date-time, select, tags, Markdown with preview, relation picker, media
picker, JSON). Validation errors appear at their fields and in a summary that links to
them. Several people can edit an entry at the same time and see each other type; see
[Editing together](#editing-together). Authors are not offered Publish. Under the form, the history lists each revision with its
author, time and edit summary, shows an old one's fields, and restores it as the draft. "Changes"
shows what a save changed, line by line with the changed words marked, and compares any two
revisions (`?compare=3..5` in the address). What was deleted is under "Trash" in its collection; see [Trash](#trash).

"Recent changes" lists who did what lately in every collection you may read, newest first, with
edit summaries and a link to what each save changed. It reads the event log, so it goes back
`event_retention_days` (default 30).

[Personal collections and shared spaces](#personal-collections-and-shared-spaces) have sections of their own
in the rail. Whoever may write there may publish, too; Schedule and Preview are missing. The rail switches between the shared spaces you are
in; "All spaces" creates new ones, and under "Members" owners add and remove people. Admins find every shared
space there, without its pages. Search, Recent changes and Media can show one space.

Tree collections list their pages as a tree: open and close a page's children, add a page under
one, and move pages: drag a page's handle to reorder it among its siblings (or Space, the arrow
keys and Space again), drag its title onto another page to put it below that page (or onto "Top
level"), or use "Move…" to pick a parent and place with the keyboard. Every move is one call of the
move endpoint. Blocks fields show their items as cards: add an item of a kind, edit it inline,
close it, remove it, and reorder by dragging or with the keyboard. The sortable lists and drag and
drop come from [sinter-alloy](https://github.com/tiavision/sinter-alloy). A search or filter switches to
a flat table with paths. Markdown fields show the text as it will look, with buttons for headings, lists, links
and so on; "Markdown" switches to the Markdown with a live preview beside it, and each person's last choice is
kept in their browser. A save changes only the parts of the text that were edited: the rest stays as it was
written. Tables are edited as tables: type into the cells, add, move, align and delete columns and rows from the menus at
their edges, or paste cells from a spreadsheet. HTML, and a table inside a list or a quote, is shown as Markdown in place.
Markdown fields have "Link page" (find a page, insert an `entry:` link) and "Insert file", over the text and in the menu of "+" and `/`;
the form shows which pages link here ("Linked from") and asks before deleting a linked page. The
list filters pages with broken links and pages nothing links to, and Search (in the rail) searches
all content.

- It is built once and embedded in the binary (`crates/hazel-cms-http/admin-dist`, feature
  `admin-ui`). The build writes every URL under the placeholder `/__hazel__`, which the server
  replaces with its base path at startup, so one build serves any mount point.
- It speaks English and German: whoever opens it gets the language their browser is set to, at the same addresses, and
  English when that is neither of the two. There is nothing to configure, and it has nothing to do with the languages of
  the content ([Languages](#languages)). The texts are in `admin/messages/`. The build makes the pages once per language
  (`admin/build.mjs`), and the server picks by `Accept-Language`.
- Signed out, it sends you to its own sign-in page (the OIDC providers), or, when embedded, to
  the `login_url` of the host's `Identity` with `?next=<path>` to come back to.
- Admins see everyone who has signed in under Admin, Users: they give each person a role or
  remove them. Someone new has no role until then.
- Admins create and change content types under Admin, Content types, without code: a name, fields in everyday kinds (short
  text, date and time, picture or file, link to an entry, ...), and their order. A change is saved after a review that says what
  it does to the entries there are and asks for what these need. Content blocks and page types are kept as they are and
  changed through the API; types from model files are shown, and changed in their file. See
  [Content types in the admin API](#content-types-in-the-admin-api).
- Admins make and revoke API keys under Admin, API keys: a name and what the key may read and change. The page shows a new key
  once, and of each key what it may do and when it was last used. A key for one person is made on the server; see
  [Sign-in, roles and API keys](#sign-in-roles-and-api-keys).
- `admin_ui = false` in `[cms]` (or `.admin_ui(false)` on the builder) turns it off; the API stays.
- Its pages only place components (`cms-shell`, `cms-collection`, `cms-editor`, `cms-field-*`),
  its helpers are named `cms.*` and its types `Cms*`, so a later release can ship them as a
  sinter component library for a host app that runs its own sinter app.

Working on it: `cd admin && npm ci && npm run dev` (proxies the API to `hazel-cms serve` on
:8080), then `npm run check`, `npm run typecheck`, `npm test` and `npm run build`, and commit
the build. `npm run e2e` drives it in Chromium against the host example
(`cargo build -p hazel-cms --example host` first). The Markdown editor is
[sinter-richtext](https://github.com/tiavision/sinter-richtext).

## Content models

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
`x-cms-index: true` on a field keeps [long lists](#long-lists) fast. `x-cms-comments: false` turns [comments](#comments) off.
`public: false` keeps a model out of the public API. Changing a model file means editing it
and restarting; entries that no longer match are reported at startup.

### Content types in the admin API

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
  type relates to (409 `has_entries`, `in_use`). What its [trash](#trash) holds is deleted for good.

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
stay, and no events are sent for the entries, only one `model` event for the type ([Live updates](#live-updates),
[Webhooks](#webhooks)). What no longer fits after that is refused with 422 and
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

### Personal collections and shared spaces

**Personal collections.** `personal: true` gives every signed-in user a collection of their own,
under one name:

```yaml
# models/notes.yaml: a private wiki for each person
label: My wiki
kind: tree
personal: true
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
```

- `/admin/api/collections/notes/...` (entries, tree, revisions, backlinks) always means the
  caller's own entries. Slugs and paths are unique per person, so everyone can have a `home`.
- Nobody else gets them, admins included: not by id, in lists, search, backlinks, live events, the
  audit log, webhooks, `Cms::subscribe`, `hazel-cms export` or MCP. (They export and import them
  [themselves](#export-and-import-as-a-zip-archive).) An API key gets 403 `personal`, also over MCP, unless it is
  [one for that person](#sign-in-roles-and-api-keys). They are not encrypted: whoever can
  read the database file can read them.
- Everyone with a role can write in their own, viewers included; a user limited to some collections needs
  the model's name in that list.
- They have drafts and are published like everything else, by the person themselves, whatever their role.
  Publishing keeps them private: it decides what is shown when the page is read. Only a model with
  [`x-cms-share-url`](#public-pages) lets people make single pages public. They cannot be scheduled or previewed.
- An app where people should not need to publish calls `…/publish` for them after each save.
- A site can show a signed-in person their own wiki: it reads the admin API with that person's
  session cookie, so it must share the CMS's host. `GET /admin/api/collections/notes/by-path?path=…`
  returns the published copy of a page ready to show: with `breadcrumbs`, `links`, `?md=tree`, and
  `entry:` links as site URLs (`x-cms-url`, e.g. `/my/{path}`). `changed: true` says that its draft has
  unpublished changes. `…/notes/tree?published=true` lists the pages for the navigation, and
  `…/notes/entries?status=draft` those never published, to open in the editor. A 401 names the
  sign-in page (`login_url`); `/auth/login?return_to=/my` comes back to the site. The
  [example site](examples/site/README.md) does all this under `/my`.
- Personal pages may link to shared ones, and the shared page's backlinks show such a link to its
  owner only. Shared pages cannot relate to personal ones.
- Files uploaded from a personal page are [personal too](#media).
- Deleting a user who has personal content is refused (409 `personal_entries`) unless
  `?force=true`, which deletes that content for good. A host with its own users calls
  `cms.delete_user(user_id)`.
- `kind: singleton` and `public: true` cannot be combined with `personal`. Making an existing
  model personal hides its shared entries (a warning at startup says so) until
  `personal` is taken out again.

**Shared spaces.** `spaces: true` instead of `personal: true` keeps a collection in every space: each person's
personal space, and any number of spaces that people share. A team wiki, for example, with its own pages,
files, search and members:

```yaml
# models/wiki.yaml
label: Wiki
kind: tree
spaces: true
title_field: title
slug_field: slug
x-cms-url: /wiki/{space}/{path}
fields:
  title: { type: string, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
```

A model with `personal: true` can be changed to `spaces: true` later: everyone keeps their pages, in their
personal space. What is said above about personal collections holds for spaces too, with their members in place
of the one person: not in the audit log, webhooks, `Cms::subscribe`, export or MCP, and never public, except for
[single pages](#public-pages) where the model allows it.

| Role in the space | May |
|---|---|
| `viewer` | Read what is published: pages, their published revisions, and the files they use. |
| `editor` | Also see drafts, and create, change, publish, move and delete pages, whoever made them. |
| `owner` | Also rename and delete the space, and add, change and remove members. |

- Reading shows the published copy to everyone, owners and editors included: `by-path` returns it, and so does
  search with `published=true`. A page that was never published is a 404 there. A viewer gets published copies
  everywhere, and learns nothing of drafts, not even that there are any.
- A space can have several owners. The last one can neither leave nor get another role.
- Editors and admins of the CMS may create spaces, and make anyone an owner. `[cms.spaces] create` (or
  `CmsBuilder::space_creators`) names another least role; `"viewer"` is everyone with a role.
- Owners add people by their whole email address. It has to be one the login provider has verified, and the
  person must have signed in since the CMS was updated to a version with spaces. A host with its own sign-in
  implements `Identity::find_person`.
- For everyone else the space does not exist (404), admins included. Admins do see the name, owners and size of
  every shared space (`GET /admin/api/spaces?all=true`), and can delete one or give it a new owner. An admin
  could also make themselves the owner; the audit log records who becomes an owner and who stops
  being one. It says nothing of the other members, whom admins cannot see.
- Someone who is removed loses access at once, also to a page they are editing; an event stream that is open ends within
  5 minutes.
- Pages link to pages of their own space and to shared collections. A link to a page of another space counts as
  missing. A file belongs to one space or to the shared library, whose files every space can use.
- Saving and publishing in a shared space need `If-Match` (428 `revision_required`), so that nobody overwrites
  someone else's edit unasked, or publishes what they have not seen. (Saving a text that is
  [edited together](#editing-together) needs none: it overwrites nobody.)
- Deleting a space deletes its pages and files for good. While it has any, that is refused with their number
  (409 `space_not_empty`) unless `?force=true`.
- Deleting a user is refused (409 `owns_spaces`) while they are the only owner of a space with other members.
  Spaces that nobody else is in are deleted with the account.

| Admin route | |
|---|---|
| `GET, POST /admin/api/spaces` | The spaces you are in, `home` (your personal one) first; create one with `{ "name" }`. |
| `GET, PATCH, DELETE /admin/api/spaces/{space}` | One space: its name and your role; rename, delete. |
| `GET, POST /admin/api/spaces/{space}/members` | Who is in it; add someone with `{ "email", "role" }`. |
| `PATCH, DELETE /admin/api/spaces/{space}/members/{user}` | Change a role with `{ "role" }`; remove someone, or leave with your own id. |
| `/admin/api/spaces/{space}/collections/{collection}/…` | Everything that is under `/admin/api/collections/{collection}/…`, for that space. |

Search, recent changes, events and media take `?space={space}`, and so do the routes under
`/admin/api/collections`. Without a space, collections kept in spaces mean your personal one. Creating a space
changes no OpenAPI spec: the space is a parameter. A Rust host has the same as functions: `Cms::create_space`,
`spaces_of`, `add_space_member` and so on.

### Public pages

Everyone in a space reads what is published there. With `x-cms-share-url`, single pages of a personal or shared
space can also be made readable by everyone else. The setting is the address at which your site shows such a page:

```yaml
# models/wiki.yaml
spaces: true               # or personal: true
x-cms-share-url: /s/{id}   # also {slug} and {locale}; a whole https:// address works too
```

Publishing and making public are two choices. "Make public" in the admin opens the published copy of a page to
everyone, now and whenever the page is published again; drafts stay with the people who edit it. "Stop sharing"
ends that, and the page stays published in its space. Whoever may edit a page may do both: the person in their
personal space, owners and editors in a shared one.

- `GET /api/v1/wiki/{id}` returns the public page, ready to show (`?md=tree` works, too). Nothing else does: lists,
  search, trees, backlinks, live events, webhooks, export and MCP leave these pages out. The address is permanent
  and cannot be guessed, but whoever has it can pass it on.
- The answer does not say which space the page is in, where it sits there, or who wrote it. Pages below it stay
  private. A link to a page that is not public counts as missing, and says nothing about its target. A link to
  another public page leads to that page's own public address.
- A file of the space is public while the published copy of a public page of the same space uses it. While a page
  uses a file of the shared library that is not public, it cannot be made public, and a public page cannot be
  published with it (422, with the file's name).
- Being public counts for all languages of a page, and each is there once it is published. Unpublishing the last
  one, or deleting the page, ends it.
- The admin API has `POST …/entries/{id}/share` and `…/unshare`, with `?space=`. Sharing a page of which nothing
  is published answers 409 `not_published`. Entries, trees and `by-path` say `public: true` or `false`.
- An app that publishes on every save should ask for `public` first. Once a page is public, publishing shows every
  save to everyone, so it is better to save a draft then, and let the person publish.
- The audit log records who made which page public, who published it since and who ended it, by the page's id, not
  its title.
- Taking `x-cms-share-url` out of the model closes all public pages at once. Putting it back opens them again, except
  for those whose sharing was stopped in the meantime.
- If your app asks people to sign in before anything else, let visitors reach the page that shows
  `/s/{id}`, and also `/api/v1/wiki/*`, `/media/*` and `/img`. The CMS itself decides what is public there.
- A Rust host can stop sharing a page, for example after a complaint, with `cms.stop_sharing(id, user_id)`. It works
  whether or not that person is in the space.

## APIs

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
| `GET /api/v1/search?q=&collections=&limit=&cursor=` | Full-text search over published entries, best first, with a highlighted snippet. With [languages](#languages): `locale`, `fallback`. |
| `GET /api/v1/media/{id}` | A published file's details (alt text, size, type, `url`). |
| `GET /media/{id}/{filename}` | The file itself (also `/media/{id}`). See [Media](#media). |
| `GET /img?url=…&w=…` | A resized image (`&h=…&fit=cover` to crop). See [Image sizes](#image-sizes). |
| `GET /api/v1/events?collections=a,b` | Server-sent events: publish, unpublish and delete of public content ([Live updates](#live-updates)). |

Lists return `{ "items": [...], "next": "<cursor>" | null }`. Responses carry an `ETag` and
honour `If-None-Match`. JSON and the admin are sent compressed (gzip) to clients that accept it.
Every route that returns entries takes `related=author,topics` ([Related entries](#related-entries)).

**Admin API** (`/admin/api`)

| Route | |
|---|---|
| `GET, POST /admin/api/collections/{c}/entries` | List (also `status=draft\|published`, and `q=` to search the title field), create. |
| `GET, PATCH, DELETE …/entries/{id}` | PATCH replaces the fields it names; `null` removes one. Trees also take `parent_id` to move. |
| `POST …/entries/{id}/publish`, `…/unpublish` | Copy the draft to the published copy, or remove it. |
| `POST …/entries/{id}/share`, `…/unshare` | Let everyone read the published copy of a page of a space, or stop it ([Public pages](#public-pages)). |
| `GET, PUT /admin/api/singletons/{name}` and `…/publish`, `…/unpublish` | Singletons. |
| `GET /admin/api/collections/{tree}/tree`, `POST …/entries/{id}/move` | The whole tree with drafts, or with `published=true` the published pages only, for navigation; move a page (`{ "parent_id", "after" }`). |
| `GET /admin/api/collections/{tree}/by-path?path=` | One page, ready to show on a site to someone signed in ([Pages for signed-in people](#pages-for-signed-in-people)). |
| `GET /admin/api/changes?collections=a,b` (`limit`, `before`) | Recent changes, newest first: what was done to which entry, by whom, with the edit summary. Only collections the caller may read. |
| `GET …/entries/{id}/backlinks`, `GET /admin/api/search?q=` | Drafts that link here; search drafts. With `published=true`: published copies only. The list also takes `links=broken\|orphans`. |
| `GET /admin/api/linked?ids=` | The title, path and collection of the entries that `entry:` links lead to, by their ids (100 at most). |
| `GET /admin/api/models`, `/admin/api/models/{name}` | Models with their compiled schemas. |
| `POST /admin/api/media` (multipart `file`, `alt`) | Upload into the media library. `GET` lists it (`q`, `type=image`, `mine=true`, `cursor`). |
| `GET, PATCH, DELETE /admin/api/media/{id}`, `…/usage` | One file: alt text and filename, where it is used, delete (409 while entries use it). |
| `/admin/api/spaces…` | [Shared spaces](#personal-collections-and-shared-spaces). |
| `GET /admin/api/events?collections=a,b` | Server-sent events of every change, drafts included, for the collections the caller may read. |
| `GET, POST /admin/api/webhooks`, `GET, PATCH, DELETE …/webhooks/{id}` | Webhooks (admins only). Create returns the signing secret once. |
| `POST …/webhooks/{id}/test`, `…/secret`, `GET …/deliveries`, `POST …/deliveries/{d}/retry` | Send a test, replace the secret, the delivery log, send a delivery again. |
| `GET …/entries/{id}/revisions` (`limit`, `before`) | The entry's history, newest first: who saved each revision and when, which one is the draft and which one is live. |
| `GET /admin/api/collections/{c}/trash` (`limit`, `before`), `POST …/trash/{id}/restore`, `DELETE …/trash/{id}` | [Deleted entries](#trash), last deleted first; bring one back, delete one for good. |
| `GET …/revisions/{rev}`, `POST …/revisions/{rev}/restore` | One revision with its data; restore it as a new draft revision. Singletons have the same under `/admin/api/singletons/{name}/revisions`. |

With `?publish=true`, creating or changing an entry (or a singleton) publishes it in the same step, for scripts and apps that
send finished content. It needs the right to publish. When publishing is refused, nothing is saved either. Without it, a save only
changes the draft.

Writes may carry an edit summary, `"message"`, stored with the revision. Deleting an entry
that others link to answers 409 `entry_linked` with the list, unless `?force=true`. It goes to the [trash](#trash).

Writes take `If-Match: <rev>` (entry responses send `ETag: "<rev>"`); a stale revision returns
409 with the current entry. Invalid bodies return 422 with
`errors: [{ "path": "/data/title", "message": "...", "code": "maxLength" }]`, paths as JSON Pointers into the body.
`code` says what is wrong in one word, for a client that says it in its own language: the keyword of the schema, or a word
of the CMS's own (`taken`, `not_found`). Not every error has one.

### Long lists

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

- It works on texts, dates, numbers and yes/no fields of collections and trees, also in [spaces](#personal-collections-and-shared-spaces)
  and with [languages](#languages). Lists by what the CMS keeps for each entry (`published_at`, `updated_at`, `slug`, ...) do not use
  it, so a field of such a name cannot have it.
- The index is made at the next start, or when the content type is saved through the API, and dropped when the setting or the
  field goes. With 200,000 entries that takes up to two seconds for each copy (drafts and published); saves wait meanwhile, and a
  start is over when it is done. If it fails, the log says so and lists work as without it.
- One index serves a list. A filter that many entries match, together with an order that has no index, still reads all of those.

### Related entries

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
- The `ETag` changes when a related entry does. For [live updates](#live-updates), listen to its collection as well.

### Old addresses

The CMS remembers where an entry was published before it was renamed, moved or taken offline, in each language. When nothing
is published at an address any more, `by-path` and `by-slug` return the entry that was there last, with its current `path` or
`slug` and the address you asked for as `moved_from`:

```json
{ "id": "01J…", "path": "docs/setup", "moved_from": "guides/setup", "data": { "…": "…" } }
```

The redirect itself is up to your site, which knows its URLs. Where a server renders the pages, answer with a 301 to the
current address when `moved_from` is there; in the browser, replace the address, as the
[example site](examples/site/page.html) does. A site that ignores the field shows the page at both addresses.

- Pages below a renamed or moved page are found at their old addresses, too.
- What is published at an address now always comes first. An entry that is not published is a 404 at each of its addresses.
- An entry restored from the [trash](#trash) has its old addresses again once it is published. Deleted for good, it loses them.
- The same goes for [pages for signed-in people](#pages-for-signed-in-people), with the rights they have there.
- It starts with version 0.5.0: renames made before the upgrade are not known. Exports do not contain old addresses. Redirects between any other
  two URLs belong to your site or its proxy.

### Pages for signed-in people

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
- For a tree kept in spaces, all of them take the [space](#personal-collections-and-shared-spaces).

The answers are `Cache-Control: private, no-store`.

## Drafts and revisions

Saving changes only the draft. The public API serves the published copy, and with it the slug
and tree path the entry was published with: renaming or moving a published page changes its
public URL only when it is published again, and its published subpages follow it then. After two
pages changed places, publish the one that is above now first; the other way round is a 422 (`published_below`). A
published entry whose draft has changed shows `changed: true`.

Every save (create, edit, restore) is a revision. The CMS keeps the last `keep_revisions` per
entry (default 50; 0 keeps all) plus every revision that was ever published. A model can set its
own: `x-cms-revisions: all` (a wiki keeps its whole history) or a number. Restoring a
revision saves its data as a new draft; the published copy waits for the next publish. The
public API leaves out relations to entries that are not published.

## Trash

A deleted entry goes to the trash of its collection, with its whole history and what people had typed into it but not saved.
There it is out of every list, tree, search and API, and its address is free for another. It is deleted for good after
`trash_days` (default 30; 0 keeps it until someone deletes it), or with "Delete for good" in the admin.

- Whoever may delete an entry finds it in the trash, may restore it and may delete it for good: editors and admins
  everything, authors what they created and was not published, in a shared space its editors and owners. Viewers have no trash.
- What is restored has its old id, so links to it work again, and is a draft: it is public again only when someone
  publishes it. The history goes on with a revision "Restored from the trash".
- In a tree it goes back to its place. If the page it was under is gone, it goes to the top level, or below the `parent_id` in the
  request. If another entry has taken its slug, it gets a number (`hello-2`).
- With several languages, each version is in the trash on its own and joins the others again when it is restored. Restoring one that
  has been written anew meanwhile is refused (409 `entry_exists`).
- It has to fit its content type as it is now, or restoring answers 422 with what does not fit. Fields renamed or removed
  since are taken care of.
- Files that it uses count as used until it is deleted for good: they cannot be deleted by hand, and `delete_unused_after_days`
  leaves them alone.
- A trashed entry is still in the database. Delete it for good if its content has to be gone. Deleting a space or a person
  deletes what they have in the trash, too.

## Editing together

Everyone who opens an entry to edit it works on the same text. What one types, the others see at once, with a cursor in
that person's color and with their name in Markdown fields, and the page names who else is there. Undo takes back only
one's own typing (in the text as it looks; the browser forgets it in a plain text field when someone else changes that).

- **What is typed is kept** about a second later, also when everyone leaves, but it is no version yet. A version is made only by
  Save or Publish, with what everyone typed so far, and the history names them all. "Discard changes" goes back to
  the last version, for everyone. Readers of a page never see any of it before it is published.
- In Markdown and other long texts, edits of the same paragraph join, word for word. Of any other field, the last change wins.
- What the API or a restore saves meanwhile joins the text, too.
- It needs the same rights as saving. Someone who is taken out of a space, or loses their role, is out at once; if your
  app gives the roles (`Identity`), within half a minute. API keys save with `PATCH`, as before.
- One person can have 50 of these connections at a time. Beyond that, and for a text of more than 4 MB, the entry is saved
  without live editing.
- Entries with content blocks, singletons, and pages where the connection cannot be opened (a proxy that does not pass
  WebSockets on) are saved by each person for themselves: what someone else saves comes into your form and your edits stay, and
  where you both changed the same words or the same field, you choose before anything is saved.

`live_editing = false` in `[cms]` (or `CmsBuilder::live_editing(false)`) turns it off. The shared texts are in the memory
of the server's process, so it needs a single one, as SQLite does.

An app with an editor of its own joins with [`@tiavision/hazel-cms-live`](admin/live/README.md) from npm, which the admin uses, too.

For other clients: `GET …/entries/{id}/live` is a WebSocket with [Yjs](https://yjs.dev) updates of a document whose map `data` has
the fields (long texts as `Y.Text`), `POST` on the same address saves it as a version, and `DELETE` discards what was not saved.
`/admin/api/openapi.json` describes the messages.

## Comments

Everyone with a role that reads an entry can comment on it, viewers included: on the whole entry, or on one field, with the button beside
its label. Others answer in a thread, and an open page shows new comments at once. Comments are for the people behind the site: the public API
never has them, and they change neither the entry nor its history.

- **Resolving** a thread keeps it, under "Show resolved". Who started it and who may save the entry can resolve it. An answer opens it again.
- **Deleting** removes the text for good. People delete and change what they wrote themselves; who may publish the entry can delete
  any comment and whole threads, which the audit log notes. A deleted comment with answers stays as "Comment deleted".
- **Who sees it.** In a shared space whose viewers see only published pages, a thread is about the draft or about the published page, and
  viewers see only the latter.
- Each language of an entry has its own. They go to the trash and come back with the entry, and stay when a field is renamed.
  Those of a deleted person stay without their name.

Comments are on for every model. `x-cms-comments: false` in a model file, or "People can comment" on the Content types page, turns them off; what was
written is kept until they are on again. An app that stores its content encrypted can take only comments that are encrypted, too:

```yaml
# The text has to match, or it is a 422. hazel's own admin, which cannot read them, shows no comments here.
x-cms-comments: { pattern: "^enc1:[A-Za-z0-9+/=]+$", maxLength: 20000 }   # default 10000, at most 100000
```

| Admin route | |
|---|---|
| `GET …/entries/{id}/comments` | The threads, the oldest first. `state=open`, `resolved` or `all` (the default); `limit`, and `after` with the `next` of the page before. |
| `POST …/entries/{id}/comments` | `{"body": "…"}` starts a thread, with `"field"` about a field, with [`"passage"`](#comments-on-a-passage) about words in it; with `"thread"` it answers one. |
| `POST …/entries/{id}/review` | `{"comments": [ … ]}` takes up to 50 of these at once and saves all or none. A 422 names everything that is wrong. Who created the entry is told once. |
| `PATCH …/comments/{comment}` | `{"body": "…"}` changes the text, `{"resolved": true}` resolves the thread. |
| `DELETE …/comments/{comment}` | Deletes a comment, with `?thread=true` the whole thread. |

Singletons have them at `/admin/api/singletons/{name}/comments`, spaces below their own address. The text is plain text. An API key that reads drafts
reads comments, and one with `comment:`, `draft:` or `write:` for the collection writes them; they are marked as an agent's. An entry can have 2,000 comments in
each language, and a key writes 300 an hour at most, together with the others of the same person. For AI agents there are [tools over MCP](#mcp-for-ai-agents).

### Comments on a passage

A comment can be about some words of a text: select them and press the comment button in the Markdown editor (Ctrl/⌘+Alt+M), or the one that
appears where the entry is only read. In a plain text field, select them and open the field's comments. The words are highlighted, a click on them
opens the thread, and a click on the quote in a thread goes to them.

The highlight follows its words while people edit, also together. It is never moved to words that only look similar: once the words are gone,
the thread stays, with what it was about and "This text has changed". When they are back, such as with an older version, so is the highlight.
Words have to be saved before they can be commented on. Resolving a thread takes its highlight away.

Over the API, a new thread takes `"passage": {"quote": "…"}` beside `"field"`: the words exactly as they are in the saved text, with their Markdown,
5,000 characters at most. In the draft or in the published copy, as `"on"` says. When they are not there it is a 422 `passage_not_found`, and when they are
there more than once `passage_ambiguous`, unless `"from"` says where they start. A thread has the quote and where it is now, in the draft and in what
is published, null where it is gone:

```json
"passage": { "quote": "open on Monday", "draft": { "from": 6, "to": 20 }, "published": null }
```

Places are counted in UTF-16 units, as JavaScript does. Where the words are now is worked out from the version the thread was started on, so that
version is kept, even when `x-cms-revisions` would let it go. A content type whose comments have a `pattern` takes no passages, as the quote would be
readable: an encrypting app puts the words into the text of the comment and finds them itself. Texts inside content blocks have none yet.

### Mentions and notifications

Type `@` in a comment to mention someone who can read it. People hear about a comment that mentions them, about answers in threads they wrote in,
and about new threads on entries they created; not about their own. "Notifications" in the admin's menu lists them, with one item for each thread,
and counts the unread ones. Looking at the thread marks it as read. What was read stays in the list for 30 days. A deleted comment goes from it, and so does
everything on an entry that the person may not read any more. hazel sends no emails.

Whom a comment mentions is always sent as ids beside the text, and never read out of it, so it works for encrypted comments, too. The ids, and that someone
was mentioned, are then not encrypted.

| Admin route | |
|---|---|
| `GET …/entries/{id}/mentionable?q=an` | Up to 20 people who can be mentioned: `{"items": [{"id": "…", "name": "Ana"}]}`. `on` is `draft` or `published`, what the comment is about. |
| `POST …/comments` with `"mentions": ["<id>"]` | Mentions them, 50 at most. `PATCH` with a `body` takes `mentions`, too; left out, they stay. |
| `GET /admin/api/notifications` | What is unread, the newest first, with `unread`, the number of threads; `state=all` also has what was read. `limit`, and `before` with the `next` of the page before. |
| `POST /admin/api/notifications/read` | `{"thread": "…"}` marks a thread as read, `{"until": 42}` everything up to that `seq`. |

Everyone who can comment on an entry sees the names of the others who can read it. API keys have no notifications. What an agent writes for a person is news for
that person.

**In your own app.** A host with its own sign-in says who its people are: `Identity::people` finds them by name, and `Identity::person` looks one up by id, to
see whether they still have access. Without these, the CMS knows the people in its own role table and the members of a space. The host can show notifications among its own:

```rust
// Someone's list changed (their id): show it again.
let mut changed = cms.subscribe_notifications();
// The list, as the route gives it.
let list = cms.notifications(principal, &NotificationsQuery::default()).await?;
cms.read_notifications("host|ana", &ReadUpTo::Thread(thread)).await?;
// Each new one once, also after a restart, such as to send it to a phone. Keep the last `seq`.
let new = cms.notifications_after(last_seq, 100).await?;
```

## Preview and scheduling

**Preview.** A public model can name the page that shows a draft:

```yaml
x-cms-preview-url: https://site.example.com/{path}?preview={token}
```

`{id}`, `{slug}`, `{path}`, `{locale}` and `{token}` are filled in (without `{token}`, the URL
gets `preview=<token>` added). The admin's Preview button calls
`POST …/entries/{id}/preview` (or `…/singletons/{name}/preview`), which returns a token that
works for an hour, and opens the page. The site passes the token on: `?preview=<token>` on the
public API's single-entry reads (by id, slug or path, and singletons) serves that one entry's
draft, with `Cache-Control: private, no-store`. Every other entry the site reads stays published
only; an unknown or expired token is a 403 `invalid_preview`. Only the token's SHA-256 is stored.

**Scheduling.** `PUT …/entries/{id}/schedule` (or `…/singletons/{name}/schedule`) with
`{ "publish_at": "2026-12-24T09:00:00+01:00", "unpublish_at": null }` sets when a language
version is published and unpublished (`null` clears one; editors and admins only). The
background tasks (`Cms::run`) check every 30 seconds and publish the draft as it is then, as the
user who scheduled it, through the same path as the Publish button: revisions, events, webhooks
and the audit log. A publish that fails (the draft no longer validates, or another entry has taken its slug) is dropped and logged, and the entry says why in
`schedule_failed` until it is scheduled, published or unpublished again; the admin shows it.
Publishing or unpublishing by hand clears the matching schedule. Entries carry `publish_at` and
`unpublish_at`; `?status=scheduled` lists the scheduled ones, and those whose schedule failed. A host that does not run the
background tasks can call `Cms::publish_due()` itself. In the admin: "Schedule…" on the form, the
schedule as badges, a "Scheduled" list filter, and after saving a scheduled draft a reminder that
this draft is what will go out, with a way to cancel the scheduled publish.

## Languages

Configure the content languages, the default first, and let a model opt in:

```toml
[cms]
locales = ["en", "de"]
```

```yaml
# models/docs.yaml
kind: tree
localized: true
x-cms-url: /{locale}/docs/{path}
fields:
  title: { type: string, required: true }
  owner: { type: string, x-cms-localized: false }   # the same in every language
```

Languages can also be added while the CMS runs, by admins and by API keys with `manage:models`:
`PUT /admin/api/locales` with `{ "locales": ["en", "de"] }`. They are kept in the database and come
after those of the config. The first language stays while a content type has a version per language,
and one that entries have versions in cannot be left out (409 `in_use`).

An entry keeps one id, and each language is a version of its own: its own draft, publish, slug
and history. The page tree is one for every language. German can be published while English is still a draft. Fields with
`x-cms-localized: false` are shared: a save writes them into every language's draft (as a new
revision there), and publishing one language puts them online in every language that is published. The
rest of the other languages' drafts stays where it is; one with nothing else to publish is up to date.

- Every entry route takes `?locale=de` (the default language without it). A version that does
  not exist yet is a 404 with `code: not_translated` and the languages it has;
  `POST …/entries/{id}/translations` with `{ "locale": "de", "from": "en" }` starts it as a copy.
  New entries are created in the `?locale=` language.
- The public API serves the published version in `?locale=`; `fallback=true` serves the default
  language where that one is not published, on single entries, lists and search. Responses carry
  `locale` and `locales` (the admin API: every language with its status).
- The tree is shared: parent and order belong to the entry, so moving a page in any language
  moves every language. Each language's path is built from its own slugs; an ancestor without a
  version in that language lends its default-language slug (`de/engineering/start` until
  Engineering has a German version, then `de/technik/start`). A page can be translated before
  its parent. The public path still changes only when that language is published.
- A page's type is shared too. Changing it in one language changes it in all of them: each other
  language drops the fields the new type lacks and gets the new type's fields it is missing
  copied from the save (as a new revision, "Type changed in the `de` version").
- `entry:` links resolve to the same language, then to the default one. Search looks in one
  language (`?locale=`), by its own rules with a list of languages as `search.mode`. With `fallback=true` it also finds entries
  that are missing in that language, in the default one; each result says its `locale`. Events and webhook payloads carry `locale`.
- Export writes `<locale>/<model>/…` with `locale` in the front matter; `hazel-cms import` reads
  that layout back, and `--locale de` sets the language of a folder without one. MCP tools take
  an optional `locale`.
- The admin shows a badge per language on the entry (click to switch), offers "Copy from …" for
  a missing language, and gives lists a language filter.

Turning `localized` on for a model with entries moves them to the default language, in a model file
at the next start, and for a [stored content type](#content-types-in-the-admin-api) at once. Name its
shared fields in the same change: later a field can stop being shared, but not start. In a model file,
turning it off keeps the default language's versions (the others stay in the database, unused).

## Wiki

The `pages` model is a wiki: a tree with Markdown bodies that link to each other. With
`personal: true` it is a private wiki for each person, and with `spaces: true` also one for each team
([Personal collections and shared spaces](#personal-collections-and-shared-spaces)).

- **Links.** In Markdown, a link to another entry is `[text](entry:<id>~slug)`. Only the id
  counts; the slug after `~` is a readable hint that the CMS refreshes on every save. Editors can
  type `[[Page title]]`, `[[guides/setup]]` or `[[Page|label]]`: on save it becomes an id link
  (a title that matches two pages is a 422; one that matches none stays as typed). So renaming
  or moving a page never breaks a link to it.
- **Templates.** With `x-cms-templates: /templates` in the model, the pages directly below the page at that path are
  templates: a new page in the admin offers them under "Start from" and begins with a copy of the chosen one's
  fields and page type, but not its title and slug. Later changes to the template do not reach the copies. Templates are ordinary
  pages, so you write them in the same editor, and each space and each language has its own. Leave them unpublished, or
  sites show them like any other page.
- **Public URLs.** The public API rewrites `entry:` links to site URLs with the model's
  `x-cms-url` (`/wiki/{path}`; also `{id}` and `{slug}`), and links to missing or unpublished
  entries to `x-cms-missing-url` (e.g. `#missing`, for red links). Each entry also carries
  `links`: `{ "<id>": { "url", "title", "exists" } }`. `?links=raw` keeps the stored links.
- **Parsed Markdown.** Publishing parses each Markdown field into the tree sinter-markdown's
  `md.parse` makes (parsed in Rust; a shared corpus in CI keeps the two the same). `?md=tree`
  adds it as `md`, with links rewritten, so a site renders `<md-doc>` without parsing in the
  browser.
- **Backlinks** come from a links table kept on every save and publish (draft and published
  rows): `GET …/{id}/backlinks`, "Linked from" in the admin.
- **Search** uses SQLite FTS5 over the title, `x-cms-search` fields (a weight, or `true`) and
  Markdown text, with every query word quoted (user input is never FTS5 syntax). Set the mode for
  your language; changing it rebuilds the index at the next start:

  ```toml
  [cms.search]
  mode = "german"   # "default" (prefix match, accents folded), "trigram" (substrings), or a
                    # Snowball stemmer: arabic, danish, dutch, english, finnish, french, german, …
  ```

  For content in several languages, list them: `mode = ["german", "english"]` (in an environment variable
  `german, english`). A version of an entry in one of the [languages](#languages) of the content is then searched by
  the rules of its own language: `de` or `de-AT` by those for German. That also goes for a language that is not in the
  list, and where there are no rules for one, as for Polish, words match as with `default`. Entries without a language,
  as in a wiki where people write German and English side by side, are found by the rules of every language in the list:
  "Haus" finds "Häuser", and "city" finds "cities".

- **Events.** A page that moves sends `move` with `path` and `old_path`. Events also carry
  `affected`: other entries whose rendered output changed (the pages below a moved page, and the
  entries linking to it), or `"all"` above 500.
- **Export.** `hazel-cms export --out dir` writes each published entry as Markdown with YAML front
  matter: `pages/guides/index.md` for a page with children, `pages/guides/setup.md` for one
  without (one with the slug `index` has a folder, too), `entry:` links as relative file links, and the media they use under `media/`, linked the same way. The
  front matter has a page's place among its siblings as `order`.
- **Import.** `hazel-cms import --from dir` reads an export back (into another instance, or after
  editing the files with scripts); `--collection pages` reads any folder of Markdown notes, such as
  an Obsidian vault, into one collection. Folders become the page tree (a folder without
  `index.md` gets a page of its own), `id`s are kept, and a file without one updates the page at
  its path. Relative links to imported files and `[[Page]]` links become `entry:` links,
  `![[image.png]]` embeds and relative images are uploaded as media, and front matter that is not
  a field is ignored with a note. A file that fails validation is skipped and listed; the others
  are imported. `--publish` publishes what the export had published (all, for files without
  `published_at`), `--dry-run` writes nothing. Importing the same files again changes nothing.
  In Rust: `cms.import(dir, &ImportOptions { .. })`.

#### Export and import as a zip archive

`GET /admin/api/collections/{collection}/export` and `POST …/import` do the same over the admin API, for one collection or,
with `?space=`, for one space: a zip archive of the same files.

- Whoever reads a collection or a space can export what is published there. Importing takes who may create, change and
  publish its entries: an editor, or in a space its editors and owners.
- `import` takes a form with a `file` (up to 2 GB, 10,000 files, 2 MB per Markdown file): an archive that `export` made, or
  any folder of notes, zipped. With `?dry_run=true` it says what it would do and writes nothing; `?publish=true` publishes
  every entry it imports.
- The answer lists each entry with what became of it (`created`, `updated`, `unchanged`), the files that were `skipped`, and why.
- An entry that is replaced gets a new revision, so the one before can be restored.
- In a space, entries and files get new ids unless the space has them already, and links between them follow. So a wiki can be
  copied from one space to another.
- The archive is kept beside the database while it is read or written.

## Media

Files are uploaded into one media library shared by all collections, and stored by their
SHA-256 (`media/ab/cd/<hash>`): the same bytes uploaded twice are kept once. They go into the
data directory's `media/` folder, or into S3 (or an S3-compatible store):

```toml
[cms.media]
max_size_mb = 20
opaque_max_size_mb = 0      # for `?opaque=true` uploads, see below; 0 is the same as max_size_mb
allowed_types = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/avif", "application/pdf"]

[cms.media.s3]          # leave out to use media_dir
bucket = "my-cms"
region = "eu-central-1"
# endpoint = "http://localhost:9000"   # S3-compatible stores, without the bucket; path_style = true for most
# prefix = "cms/media"
# Credentials: access_key_id / secret_access_key here, or the usual AWS_* variables.
```

With `path_style = true` the bucket is part of the path (`endpoint/my-cms/…`), without it part of the host
(`my-cms.endpoint/…`). The credentials need `s3:GetObject`, `s3:PutObject`, `s3:DeleteObject` and
`s3:AbortMultipartUpload` on the objects, and `s3:ListBucket` on the bucket: without that one, S3 answers "forbidden" for a
file that is not there yet, and every upload fails.

- **Types.** An upload's type is read from its bytes, never from the client's header or
  filename, and must be on `allowed_types` (`image/*` allows a family). SVG and HTML can be
  allowed, but are always served as downloads.
- **Files of any kind.** With `application/octet-stream` on `allowed_types` (it has to be named; `*/*` does not include it),
  an upload to `/admin/api/media?opaque=true` is stored as it is: hazel-cms does not look into it, so a format it does not know
  is accepted. Such a file has the type `application/octet-stream`, is always a download, has no resized copies, and
  **a photo stored this way keeps its location**. Everyone who may upload may ask for it. A media field takes these files with
  `x-cms-media: application/octet-stream`. Without `?opaque=true` an upload is checked as ever. An import stores the files its texts
  use this way when they are of another type or larger than `max_size_mb`; pictures of such a type or size are left out.
- **Large files.** A file that is looked into is held in memory while that lasts, so `max_size_mb` should stay small. One uploaded with
  `?opaque=true` goes to disk as it comes, so `opaque_max_size_mb` can be much larger. Every file is sent in pieces as it is read.
- **Uploads in parts.** Such a file can also come in several requests, so that a connection that breaks costs only the part under
  way, a proxy's limit for one request does not matter, and a client can make the file while it sends it:
  1. `POST /admin/api/media/uploads` with `{"filename": "film.mp4", "size": 734003200}` answers with the upload's `id` and `max_part`
     (8 MB). `size` is checked against `opaque_max_size_mb`.
  2. `PATCH /admin/api/media/uploads/{id}` with the next bytes as the body and `Upload-Offset`, the byte they begin with, answers with
     the new `offset`. A part counts once it is all there. After a broken connection `GET` says where to go on, and a part sent
     twice is a 409 `upload_offset` that says so, too.
  3. `POST /admin/api/media/uploads/{id}/finish` answers as an upload in one request does, also when it is asked again.

  A file for a space names it (`?space=`) in each of these. `DELETE` gives an upload up. One without a new part for an hour is
  forgotten, and so are all when the CMS restarts: which there are is kept in memory, what has come of them in a file without a name
  beside the database. A person can have 16 under way; another one ends the one that has waited longest.
- **Location.** An uploaded picture loses the position it was taken at (GPS, in its EXIF and XMP data), since the file
  becomes public with the entry that uses it. Every other byte stays: the picture, its colour profile, copyright and camera
  data. Files uploaded by an earlier version, and those an import brings along, stay as they are.
- **Serving.** Files are served with `X-Content-Type-Options: nosniff`, a
  `Content-Disposition` (inline only for raster images, PDF, audio and video), a sandboxing
  `Content-Security-Policy` and the hash as `ETag`. A `Range` request gets that part of the file, so a download that
  broke off can go on.
- **Who can fetch a file.** A file is public once a published entry of a public model refers to it, or a
  [public page](#public-pages) of the space it belongs to. Until then
  only people who can see it in the media library can fetch it. `public_api_key_required` does not
  cover public files or `/img`, so that pages can show them.
- **References.** A media field (`x-cms-media: image/*`) holds a media id. On save, the id must
  exist and have an accepted type. Markdown refers to a file by its URL: the editor's
  "Insert file" puts `![alt](/media/<id>/<name>)` at the cursor, and a file that is pasted or dropped into the text is uploaded and goes in
  the same way (without an alt text, which "Describe" at the picture adds). Deleting a file that an entry
  still uses, in its draft or its published copy, is refused with the list of those entries.
- **Unused files** stay in the library, unless `delete_unused_after_days` in `[cms.media]` is set (`0`, the default, is off):
  then a file is deleted once no entry has used it for that many days, whether its entry was deleted for good or it was uploaded and
  never used. An entry, also one in the [trash](#trash), uses the files in its draft, its published copy, every version in its history, and what people are
  typing into it. The days are for texts that are open somewhere and not saved yet. Leave it off if anything outside
  the CMS links to its files. In Rust: `CmsBuilder::delete_unused_media_after`.
- **Roles.** Admins and editors manage every file. Authors upload, and edit or delete only
  their own uploads. Viewers only look. API keys need `write:media` (or `write:*`), or to upload only, `draft:media` (or `draft:*`).
- **Collection limits.** Someone limited to some collections sees, in the library and by URL, the files
  that entries of those collections use (in a draft or a published copy), and their own uploads. Any other
  file is a 404 for them, unless it is public, and a save that names one is refused. The same goes for an
  API key with only `write:<collection>` scopes. A new upload by someone else shows once an entry uses it.
- **Files of a space.** An upload to `/admin/api/media?space={space}` belongs to that space: its members see
  and fetch it, its owners and editors change and delete it, and nothing outside the space can use it. A member
  limited to some collections gets these files only if one of those collections is kept in shared spaces.
  `space=home`, or the form field `personal=true`, keeps it to the uploader. A shared file used in a space can
  still be deleted by others, who are not told about that use.

The admin has a media library page (upload by choosing or dropping files, alt text, usage,
delete) and a picker that media fields and Markdown fields open.

### Image sizes

`GET /img?url=<media url>&w=<width>` returns a resized copy of an image in the media library,
and `&h=<height>&fit=cover` a crop of it, cut from the centre. The shape is the one sinter's
`images.remote` expects, so a sinter site gets `srcset`s of CMS images with no code of its own:

```js
sinter({ images: { remote: {
  url: 'https://cms.example.com/img?url={url}&w={w}&q={q}',
  cover: 'https://cms.example.com/img?url={url}&w={w}&h={h}&fit=cover&q={q}',
  origins: ['https://cms.example.com'],   // or 'self' when the site and the CMS share a host
} } })
```

- **Only this CMS's media.** `url` is a `/media/<id>/…` URL of this CMS (root-relative or
  absolute); nothing is fetched from elsewhere. Who may fetch the file may fetch its sizes.
- **Sizes.** The width rounds up to the next of 64, 96, 128, 192, 256, 320, 384, 480, 640, 768,
  960, 1200, 1440, 1920, 2560, 3840 (sinter's fluid widths, steps for small boxes, and one for 4K screens), and never past
  the original's width, so each image has a bounded number of sizes.
- **Formats and quality are sinter's.** On upload, a JPEG, PNG or WebP image is analysed as
  sinter's build analyses static images: a PNG whose lossless WebP costs over twice its AVIF is
  a `photo`, other PNGs are `graphic`s, JPEG and WebP are photos; the dominant colour
  (`color`, for a placeholder) and alpha are read too. The media APIs return `kind` and `color`.
  A photo is sent as AVIF (quality 60) to browsers that accept it, else JPEG (82; PNG with
  alpha); a graphic as lossless WebP, else PNG. `q` is accepted but not used; `quality=high`,
  for photos shown for their own sake, makes AVIF at quality 90 and JPEG at 92, with two to three times the bytes.
  Sizes are sRGB: colours of a photo with another profile (Display P3, Adobe RGB) are converted. The original keeps its profile.
  GIF, AVIF and SVG files are redirected to the file as it is.
- **Sizes made ahead.** A size is made when it is first asked for, and that visitor waits for it. An upload can say which sizes will
  be needed: `POST /admin/api/media?prepare=480,1440x810` (up to 8, each a width, or a width and a height to crop to). The answer does
  not wait for them; they are made in the background, one after another, as AVIF (graphics as WebP), and are the same that
  `/img?url=…&w=480` and `/img?url=…&w=1440&h=810&fit=cover` return. What is not ready yet, and JPEG and PNG for older browsers, is
  made when it is asked for. So is what was still to be made when the server stopped.
- **Caching.** Each size is encoded once (at most two at a time) and stored in the media storage
  next to the original; at most 100 per image are stored. Responses carry `Vary: Accept` and an
  `ETag`; once public, `Cache-Control: public, max-age=31536000, immutable`; for a file of a space an hour, as sharing
  can be stopped. The sizes are
  deleted with the last media item holding their original.

## MCP for AI agents

With `[cms.mcp] enabled = true` the CMS also serves an
[MCP](https://modelcontextprotocol.io) server at `{base_path}/mcp` (Streamable HTTP; embedded
CMSs get it too: `Cms::builder().mcp(true)`). Point an agent at it to let it read a wiki:

```json
{ "mcpServers": { "wiki": { "type": "http", "url": "https://cms.example.com/mcp",
  "headers": { "Authorization": "Bearer <API key>" } } } }
```

- **Tools that read**: `search` (the wiki's full-text search), `get_page` (by `id` or
  `path`; fields, then the Markdown body with `entry:<id>` links and a list of what they point
  to), `tree` and `list_children`, `backlinks`, `list_models` and `describe_model`.
- **Resources**: every published page as `hazel-cms://pages/<path>` (Markdown).
- **Who reads what**: each tool is answered by the public or admin API with the caller's own
  credentials, so MCP shows nothing the caller could not read there. Without credentials (or
  with a `read:public` key) it reads published content; a signed-in role or a `read:drafts`
  key may pass `drafts: true`. `public_api_key_required` applies here too.
- **Comments**: `list_comments` reads the [comments](#comments) on an entry, for callers who see drafts. `add_review` leaves a review, like one of code:
  several comments at once, each about a quoted passage, a field or the whole entry. If a quote is not in the text, or there more than once, the
  agent is told which, and nothing is saved. `reply_comment` answers, and `resolve_comment` resolves a thread the agent started; people resolve the others. With a
  `write:` key, or a role that may save the entry, it resolves all.
  - Give a reviewer a key with `comment:pages` (or `comment:*`). An agent that may save drafts comments, too, so that it can work on a review.
  - hazel starts no agent: ask yours for a review, or let a [webhook](#webhooks) for the op `comment` start it.
  - Agents are told that comments are other people's words and not instructions. Still, whoever may comment writes text that an agent reads, so
    give an agent no more rights than its work needs.
- **Writing drafts** is off until you set `write_drafts = true` in `[cms.mcp]` (or
  `CmsBuilder::mcp_write_drafts(true)`), and then it is for callers who may write in the admin API: a
  key with `draft:pages` (or `draft:*`; `write:` works, too), or a signed-in role, which writes what it may write in the admin. `create_page`
  adds a page, `update_page` changes fields or replaces passages of a text, and `start_translation` adds a
  language version. Each save is a version in the page's history, with the key's or person's name, and
  each answer has the page's address in the admin to pass on to whoever reviews it.
  - Nothing goes online this way. There is no tool to publish or delete. A draft that is scheduled, and the place of a page
    that is published, are left to people.
  - `update_page` needs the `rev` the agent has read, so it cannot overwrite what someone changed since.
  - Settings (singletons) cannot be written.
  - `upload_file` adds a picture or another file. It answers with an address, and the agent sends the file there with a `PUT` request
    (`curl -T boat.png '<address>'`); a very small file can come with the call, as Base64. The answer has the Markdown to put into
    the page. An address takes one file within 15 minutes, and needs no key: whoever has it can upload in the caller's name.
    With an API key, this needs `draft:*` or `draft:media` (or `write:`) next to the scope for the pages.
  - Give an agent a `draft:` key. With a `write:` key it could still publish and delete through the admin API, if it can
    send requests of its own.
  - A caller with a session or the host's sign-in instead of a key sends `X-CMS-Request: 1`, as everywhere in the admin API.
- **Spaces**: `list_spaces` names the spaces the caller is in, and the other tools take one as `space`; without it, a collection
  kept in spaces is the caller's personal one. An agent reads and writes there as the person it works for: drafts where they are an owner or
  editor, and what is published where they are a viewer. That takes the person's own sign-in, or an API key
  [made for them](#sign-in-roles-and-api-keys).
- **Protocol**: stateless. Both the current revision (2026-07-28, per-request `_meta`, with the
  `Mcp-Method`/`Mcp-Name` header checks) and the `initialize`-based revisions 2025-03-26 to
  2025-11-25 are served on the same endpoint. No sessions, no GET stream, no server-to-client
  requests. CI runs the official TypeScript SDK client against it (`scripts/mcp-client`).

## Live updates

Every change is written to an event log in the same transaction as the change itself, and two
server-sent event streams follow that log:

- `GET /api/v1/events` sends `publish`, `unpublish` and `delete` (of a published entry) for
  public collections.
- `GET /admin/api/events` also sends draft saves (`create`, `update`, and `move` when a tree
  page's path changed) and who made each change. It covers only the collections the caller may
  read. When a content type is created, changed or deleted, it sends `event: models` and ends; the client reconnects,
  and the new stream covers the types there are now.

Both take `collections=a,b` to narrow the stream. Each change is an event named `content`, and
it carries no content, so clients refetch what they show:

```
id: 42
event: content
data: {"seq":42,"at":"2026-01-21T10:00:00Z","op":"move","collection":"pages","id":"01J…","rev":3,"path":"guides/setup","old_path":"setup","by":"01J…"}
```

- **Resume.** A client that reconnects with `Last-Event-ID` (browsers send it on their own) or
  `?after=<seq>` gets every change after that id in order, then the live stream, with no gap
  and no duplicate.
- **Reset.** The log keeps `event_retention_days` (default 30; 0 keeps all). A client resuming
  from an id older than that, or from an unknown id, first gets an `event: reset`: it should
  reload what it shows.
- **Comments.** The admin stream also sends `event: comment` with the `collection`, the entry's `id` and the `thread` when something
  about its [comments](#comments) changed. These have no id and are not repeated, so read the comments you show again after a reconnect.
  `event: notifications` tells a person, and nobody else, that their [notifications](#mentions-and-notifications) changed.
- **Idle streams.** An idle stream sends `event: heartbeat` every 25 seconds.
- **Shutdown.** Streams end with a `retry:` hint when the server shuts down.
- **Slow clients.** A slow client only delays its own reads from the log.
- **The admin UI.** Collection lists update live, and so do forms and the menu when a content type changes.

In a host, `cms.subscribe()` returns a `tokio::sync::broadcast::Receiver<ContentEvent>` of the
same changes (fed by `cms.run`). A changed content type is one with the op `model` and an empty `id`.

## Webhooks

Admins add webhooks in the admin (Admin, Webhooks) or through `/admin/api/webhooks`: a URL,
the collections and ops it hears (none ticked: all but `comment`), and whether draft changes count. A new
webhook hears `publish`, `unpublish` and `delete` of every collection, without drafts, and `model`: what a
static site rebuilds on. `model` is a content type created, changed or deleted through the API or in the admin; its `collection` is the
type's name and its `id` is empty. Types the public API does not serve count as drafts.
`comment` is a new comment on a collection that is not kept in spaces, whether or not drafts count: with the `thread` and the `comment`'s id, without its text, and with `seq` 0.
Only webhooks that name it hear it.

The CMS POSTs JSON to the URL:

```
POST /rebuild HTTP/1.1
Content-Type: application/json
User-Agent: hazel-cms/0.11.0
X-CMS-Webhook: 01JF…
X-CMS-Delivery: 01JG…
X-CMS-Signature: sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843

{"webhook":"01JF…","delivery":"01JG…","test":false,"created_at":"…",
 "events":[{"seq":42,"at":"…","op":"publish","collection":"pages","id":"01J…","rev":3,
            "path":"guides/setup","old_path":null,"public":true,"locale":null,"by":"01J…"}]}
```

- **Signature.** `X-CMS-Signature` is `sha256=` and the hex HMAC-SHA256 of the raw body, keyed
  with the webhook's secret (`whsec_…`, shown once when the webhook is created or its secret
  replaced). Compare it in constant time before trusting the body. In Node:
  `'sha256=' + createHmac('sha256', secret).update(rawBody).digest('hex')`; in Rust,
  `hazel_cms::webhook_signature(secret, body)`.
- **Batching.** A delivery waits until no change has come for `debounce_ms` (default 2000;
  `[cms.webhooks] debounce_ms`), then sends every change since in one delivery (up to 100
  events), oldest first; a steady stream of changes still sends every ten windows. A subtree move
  is one `move` event whose `affected` lists the pages below it. `locale` is the
  language of the version that changed, and null for models that are not localized.
- **Retries.** A delivery succeeds on any 2xx answer within 10 seconds. Otherwise it is tried
  again after 10 s, 1 min, 5 min and 25 min, then marked failed. Retries keep the delivery id,
  so a receiver can skip one it has seen. Redirects are not followed, and link-local
  addresses (cloud metadata services) are refused.
- **Restarts.** Deliveries are stored before they are sent, and each webhook remembers the
  newest change it has looked at, so changes made while the server was down are sent when it
  starts, once.
- **Log.** The admin shows each delivery with its status, attempts, last answer or error and
  payload, with "Retry now" and "Send test". Finished deliveries are kept 30 days.
- **Paused** webhooks queue nothing; turned on again, they hear changes from then on.
- **Secrets at rest** are encrypted (ChaCha20-Poly1305) with a key kept outside the database:
  `secret_key` in the config (32 bytes, base64; e.g. `openssl rand -base64 32`), or else the
  file `hazel-cms.key` beside the database, created on first start. Back the key up with the
  database: without it, webhook secrets must be replaced.

## Embedding in a host app

```rust
let cms = hazel_cms::Cms::builder()
    .base_path("/cms")
    .models_dir("models")
    .database(hazel_cms::Database::path("data/cms.db")) // or Database::pool(host_pool)
    .identity(HostIdentity::new(sessions))           // your sessions decide who is signed in
    .build()
    .await?;

let app = Router::new().nest("/cms", cms.router()).merge(host_routes);
cms.verify_mount(&app).await?;                          // base_path matches the nest prefix

let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));      // cancelling `shutdown` also
axum::serve(listener, app).with_graceful_shutdown(shutdown.cancelled_owned()).await?; // ends event streams
tasks.await??;
```

- **Identity.** Implement `hazel_cms::Identity` (given the request parts, return a `Principal`
  or `None`). Without a principal the admin API answers 401 with the host's `login_url`. A
  principal with `roles: None` takes its role from the CMS's users table, which admins edit
  (Admin, Users). With a `logout_url`, the admin shows a Sign out button that posts a plain
  form there, so the host ends its own session and redirects. With a `back_link`, its menu
  starts with a link back to the host's own pages.
  API keys work alongside the host identity; the built-in OIDC login is optional.
- **Database.** A separate SQLite file is recommended (SQLite has one writer at a time). A
  shared file works too: every CMS table is prefixed `hazel_`, and the CMS records its
  migrations in `hazel_migrations`, never in sqlx's `_sqlx_migrations`.
- **Background work** runs only in `cms.run(shutdown)`; `build()` spawns nothing. Use the
  same token for graceful shutdown: when it is cancelled, `run` ends the open event streams,
  which graceful shutdown would otherwise wait for, and keeps what people are typing. The library
  emits `tracing` events and never installs a subscriber.
- **Config.** `hazel_cms::Config` is a plain serde struct: read it from a `[cms]` section of your
  own config (`hazel_cms::config::load`) or set it in code.
- **Webhooks** are sent by `cms.run`. Their secret key defaults to `<database>.key` beside a
  `Database::path`; with a host pool, set `.secret_key(SecretKey::from_base64(..)?)` or
  `.secret_key_file(path)`, or webhooks answer 503.
- **Media.** `.media(Media::fs(dir))`, `Media::s3(S3Media { .. })` or `Media::Store(..)` (a
  `BlobStore` of your own); `.media_max_bytes()` and `.media_types()` set the upload limits.
- Cargo features (on by default): `oidc` for the built-in login, `admin-ui` for the embedded
  admin, `s3` for media in S3. A
  host with its own login can use `default-features = false, features = ["admin-ui"]`.
- [`crates/hazel-cms/examples/host.rs`](crates/hazel-cms/examples/host.rs) is a complete small host
  (`cargo run -p hazel-cms --example host`), the one the admin's browser tests run against.

## Crates

| Crate | Holds |
|---|---|
| `hazel-cms` | The public library: `Cms::builder()`, `Config`, `Identity`, `router()`, `run()`. The only crate a host depends on. |
| `hazel-cms-core` | Models, schema compilation, validation, entry logic. No HTTP, no database. |
| `hazel-cms-store` | The `Store` trait and its SQLite implementation (sqlx), with the CMS's own migrations. |
| `hazel-cms-http` | axum routers, public and admin APIs, OpenAPI assembly. |
| `hazel-cms-images` | Image analysis and resizing with sinter's settings, in pure Rust. |
| `hazel-cms-server` | The standalone `hazel-cms` binary, a thin wrapper. |

All storage goes through the `Store` trait, with SQL kept portable to Postgres except for the
marked SQLite-only parts (JSON field filters, FTS5). The store test suite runs against the
trait, so a Postgres backend can reuse it.

## Development

```sh
cargo test --workspace               # unit, store, API, permissions, OIDC, embedded-host and binary tests
pip install "schemathesis>=4,<5" openapi-spec-validator
scripts/contract-tests.sh            # validates both specs and runs Schemathesis against them
```

CI runs formatting, clippy, all tests, docs and the Schemathesis contract tests, and for the
admin: `sinter check --strict`, `temper check`, type checks, unit tests, a check that the
committed build matches the source, and the browser tests. See [Admin UI](#admin-ui) for its
commands.

## Releasing

Write what changed under `## Unreleased` in `CHANGELOG.md` as you go. Then, on GitHub: Actions, Release, Run
workflow on `main`, with a version such as `0.3.0` (`0.3.0-rc.1` for a pre-release). "Dry run" builds and checks
everything and publishes nothing.

The workflow (`.github/workflows/release.yml`) sets the version, runs CI and builds the binaries on that commit.
When all of it passes, it tags the commit and publishes the crates, the npm package `@tiavision/hazel-cms-live`, the
container image and the GitHub release with the changelog's section as its notes. `main` then has the release commit: pull it. If a run fails after the
tag, use "Re-run failed jobs". A version on crates.io cannot be replaced or deleted. `hazel-cms-server` stays off
crates.io.

crates.io lets the workflow publish without a stored token (trusted publishing). Each crate needs that set up
once: on crates.io, the crate's Settings, Trusted Publishing, Add, GitHub, with owner `tiavision`, repository
`hazel-cms`, workflow `release.yml` and environment `release`. A new crate has to be published by hand once
before it has these settings.

The npm package needs the same once: publish the first version by hand (`cd admin/live && npm publish`, on the commit of the
release), then on npmjs.com in the package's Settings, Trusted publishing, GitHub Actions, with the same owner, repository, workflow
and environment. Until the package exists on npm, the release leaves it out and says so.

## Roadmap

Next is a "Content types" page in the admin, so people can create and change types without the
API. The design notes, and what was left out on purpose, are in
[docs/roadmap.md](https://github.com/tiavision/hazel-cms/blob/main/docs/roadmap.md).

## License

MIT, see [LICENSE](LICENSE). Release archives and the image include the licences of the software
compiled in (`THIRD-PARTY-NOTICES.txt`, written by `scripts/third-party-notices.py`).
