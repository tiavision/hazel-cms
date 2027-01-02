# Personal collections, shared spaces and public pages

## Personal collections and shared spaces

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
  [themselves](wiki.md#export-and-import-as-a-zip-archive).) An API key gets 403 `personal`, also over MCP, unless it is
  [one for that person](auth.md). They are not encrypted: whoever can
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
  [example site](../examples/site/README.md) does all this under `/my`.
- Personal pages may link to shared ones, and the shared page's backlinks show such a link to its
  owner only. Shared pages cannot relate to personal ones.
- Files uploaded from a personal page are [personal too](media.md).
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
  [edited together](editing.md#editing-together) needs none: it overwrites nobody.)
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

## Public pages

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
