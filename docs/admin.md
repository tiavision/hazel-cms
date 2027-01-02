# Admin UI

The admin is served at `{base_path}/admin/` (open `http://127.0.0.1:8080/admin/` after
`hazel-cms serve`). It is one generic [sinter](https://github.com/tiaforge/sinter) app styled with
temper that reads the models at runtime: a list per collection (search by title, status filter,
sortable columns, "show more"), and a form per entry with a widget per field (text, textarea,
number, toggle, date, date-time, select, tags, Markdown with preview, relation picker, media
picker, JSON). Validation errors appear at their fields and in a summary that links to
them. Several people can edit an entry at the same time and see each other type; see
[Editing together](editing.md#editing-together). Authors are not offered Publish. Under the form, the history lists each revision with its
author, time and edit summary, shows an old one's fields, and restores it as the draft. "Changes"
shows what a save changed, line by line with the changed words marked, and compares any two
revisions (`?compare=3..5` in the address). What was deleted is under "Trash" in its collection; see [Trash](editing.md#trash).

"Recent changes" lists who did what lately in every collection you may read, newest first, with
edit summaries and a link to what each save changed. It reads the event log, so it goes back
`event_retention_days` (default 30).

[Personal collections and shared spaces](spaces.md#personal-collections-and-shared-spaces) have sections of their own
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
  the content ([Languages](languages.md)). The texts are in `admin/messages/`. The build makes the pages once per language
  (`admin/build.mjs`), and the server picks by `Accept-Language`.
- Signed out, it sends you to its own sign-in page (the OIDC providers), or, when embedded, to
  the `login_url` of the host's `Identity` with `?next=<path>` to come back to.
- Admins see everyone who has signed in under Admin, Users: they give each person a role or
  remove them. Someone new has no role until then.
- Admins create and change content types under Admin, Content types, without code: a name, fields in everyday kinds (short
  text, date and time, picture or file, link to an entry, ...), and their order. A change is saved after a review that says what
  it does to the entries there are and asks for what these need. Content blocks and page types are kept as they are and
  changed through the API; types from model files are shown, and changed in their file. See
  [Content types in the admin API](content-models.md#content-types-in-the-admin-api).
- Admins make and revoke API keys under Admin, API keys: a name and what the key may read and change. The page shows a new key
  once, and of each key what it may do and when it was last used. A key for one person is made on the server; see
  [Sign-in, roles and API keys](auth.md).
- `admin_ui = false` in `[cms]` (or `.admin_ui(false)` on the builder) turns it off; the API stays.
- Its pages only place components (`cms-shell`, `cms-collection`, `cms-editor`, `cms-field-*`),
  its helpers are named `cms.*` and its types `Cms*`, so a later release can ship them as a
  sinter component library for a host app that runs its own sinter app.

Working on it: `cd admin && npm ci && npm run dev` (proxies the API to `hazel-cms serve` on
:8080), then `npm run check`, `npm run typecheck`, `npm test` and `npm run build`, and commit
the build. `npm run e2e` drives it in Chromium against the host example
(`cargo build -p hazel-cms --example host` first). The Markdown editor is
[sinter-richtext](https://github.com/tiavision/sinter-richtext).
