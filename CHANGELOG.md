# Changelog

Until 1.0, a minor version (0.2, 0.3, …) may change the APIs, the config or the Rust library; its
section here says what to do. Patch versions do not.

## Unreleased

The first start adds one migration, for suggested changes.

For Rust hosts:

- `Store` has the new method `comment_applied`, and `Comment` the new fields `suggestion` and `applied_at`.

### New and fixed

- **Suggested changes**: a comment on a passage can say what to write there instead, and who may edit applies it with one click, as a new version of the
  draft. Viewers can suggest, and AI agents in a review over MCP. [More](https://github.com/tiavision/hazel-cms/blob/main/docs/editing.md#suggested-changes).
- A comment on selected words where an entry is only read now includes the punctuation that was selected with them.

## 0.12.0

The first start adds three migrations (comments, notifications about them, and comments on a passage).

- **Everyone with a role can comment, viewers included, on every collection.** To leave one out, set `x-cms-comments: false` in its model file,
  or turn off "People can comment" on the Content types page.
- **If your app stores a collection encrypted**, turn comments off there, or set `x-cms-comments: { pattern: … }` so that only encrypted
  ones are taken. Otherwise comments on it are stored as readable text.

For Rust hosts:

- **Implement `Identity::person` and `Identity::people` if your app gives people their roles**, so that comments can mention them. Otherwise only
  members of a space can be mentioned. `Cms::subscribe_notifications`, `notifications`, `read_notifications` and `notifications_after` let
  your app show what is new among its own notifications.
- `Store` has new methods for comments (`comments`, `comment_thread`, `add_comments`, `edit_comment`, `resolve_comments`, `delete_comment`,
  `delete_comment_thread`) and notifications (`notifications`, `read_notifications`, `notifications_after`, `prune_notifications`), and `StoreError` the new case `TooManyComments`.
- `ModelMigration` has the new field `renamed`, the renamed fields, so that comments follow them. A `Store` of your own also has to move
  comments to the trash and back with their entry.
- `AuthConfig` has the new field `local_sign_in`. An app with an `Identity` of its own leaves it off.
- `this-computer` is no longer free as the id of a provider.
- `ListQuery` has the new field `content`. `Content::Whole` returns entries as before.
- `SearchHit` has the new fields `slug`, `path` and `status`.
- `Store` has the new method `tidy_search`, which does nothing by default. `Cms::run` calls it every 15 minutes.

### New and fixed

- **Comments on entries and their fields**, in threads that can be resolved, in the admin and the admin API. They are never public.
  [More](https://github.com/tiavision/hazel-cms/blob/main/docs/editing.md#comments).
- **Comments on a passage**: select words in a text and comment on them. They are highlighted, and the highlight follows them while the text is
  edited. [More](https://github.com/tiavision/hazel-cms/blob/main/docs/editing.md#comments-on-a-passage).
- **Mentions and notifications**: `@` in a comment mentions someone who can read it, and a list in the admin shows mentions, answers and comments on
  one's own entries. Webhooks can hear of new comments with the new op `comment`, when they name it.
  [More](https://github.com/tiavision/hazel-cms/blob/main/docs/editing.md#mentions-and-notifications).
- **AI agents read comments and review pages** over MCP, with the new tools `list_comments`, `add_review`, `reply_comment` and `resolve_comment`. They are there
  as soon as MCP is on, for callers who may comment. [More](https://github.com/tiavision/hazel-cms/blob/main/docs/mcp.md).
- **API keys that may only comment**: the new scopes `comment:<collection>` and `comment:*` read content with its drafts and comment on it, and change nothing.
  "Read and comment" on the API keys page. `POST …/review` takes several comments at once.
- A search no longer fails when it finds a single word of more than about 160 characters, such as a long address or encoded data.
- **A starter for websites with sinter**: [examples/starter](https://github.com/tiavision/hazel-cms/tree/main/examples/starter) is a small
  site to copy. One command starts hazel in Docker with a sign-in for your own computer and a few posts, and its guide goes from a
  content type clicked together in the admin to a page that is checked against its fields.
- **Sign in on your own computer without a provider**: with `local_sign_in = true` under `[cms.auth]`, the sign-in page has a button "This
  computer" that signs you in as an admin. It is off by default, hazel-cms starts with it only if `public_url` is at `localhost`, and it
  works only for requests sent there. [More](https://github.com/tiavision/hazel-cms/blob/main/docs/auth.md#on-your-own-computer).
- **Saving and publishing are faster**: about a quarter less time for a page that is saved and published in one request, and a sixth less for a
  page saved first and then published. Markdown is read once instead of twice, and a save takes half as many trips to the database.
  What is stored stays the same.
- **Lists are faster**: they read only what they show, not also the draft, the parsed Markdown and fields that `fields` leaves out. A list of 20
  pages with three fields takes about half the time.
- **Search is faster**, up to twice as fast after many saves. Every 15 minutes, the pieces that saves add to the index are merged, a few
  milliseconds at a time. Found pages are no longer read in full, and their texts only as far as the snippet goes. Finding the words
  for the snippet takes less time, too.

## 0.11.0

The first start adds two migrations (the event log takes changed content types, and an index for page trees); the config and the model files need no change.

- **A webhook without any op ticked hears every op, so it now hears changed content types, too** (`"op": "model"`, with an empty `id`).
  Other webhooks there are do not; tick "Content type" to let a site rebuild when a type changes.

For Rust hosts:

- `Cms::subscribe` also sends events with the op `model`: a content type was changed, `collection` is its name, and the entry's id is empty.
- `Store::put_model`, `Store::delete_model` and `ModelMigration` take whether the public API serves the model, for the event. `Store` has the
  new methods `release_model` and `count_entries`, and `FieldError` has the new field `entries`.
- `ModelMigration` has the new field `typed`, which rewrites what is typed and not saved yet (`TypedText`), and `Store::delete_model` also
  deletes what the trash holds of the type.
- `SortKey::Field` has the new field `by`: whether the values are in order as text, as they are, or as points in time.
- `Store` has the new method `index_fields`. A store of your own need not implement it.
- `NewEntry`, `EntryUpdate` and `SingletonPut` have the new field `publish`: with it, the save publishes, too (`PublishWith`). `None` is as
  before. A `Store` of your own has to do both or neither.
- `Store::delete_live_draft` answers `NotFound` when the row does not hold that language (any more), as `put_live_draft` does.
- `SearchMode` has the new case `Languages`, `name()` returns a `String`, and `query_terms()` a list of stems for each word.
- With a `Store` of your own: `SearchQuery` has `parts`, each with an `expr` and its `collections`, instead of one of both, and a
  `DeriveFn` takes the language of the version first. Its new field `fallback` names a second language, for entries that are missing in the first.

### New and fixed

- **Content types can be created and changed in the admin**, under Admin, Content types: a name, fields in everyday kinds, and their order.
  Before a change is saved, a review says what it does to the entries there are, and asks for values where a field becomes required. Forms, the
  API and both specs follow at once. [More](https://github.com/tiavision/hazel-cms#content-types-in-the-admin-api).
- **API keys can be made and revoked in the admin**, under Admin, API keys: a name, and what the key may read and change, such as only
  saving drafts of one collection. The list says when each key was last used. [More](https://github.com/tiavision/hazel-cms#sign-in-roles-and-api-keys).
- **A content type can move into a model file.** "Download as model file" (or `GET /admin/api/models/{name}/file`) gives the file; in the models
  directory it takes the type over at the next start, with all entries. Before, a file with the name of a stored type always stopped the start; now
  only one that says something else does.
- **Changed content types reach open admins and webhooks.** An open form takes in the new fields, and a webhook can hear `model`, which new webhooks do.
- For programs that change content types: `details` beside the sentences, `code` and `entries` in errors, `If-None-Match: *` and `If-Match`, and
  `?counts=true`. A type without entries can change everything but its kind, `personal` and turning `localized` off.
- **Search works in several languages at once**: `search.mode = ["german", "english"]`. Pages with a version per language are searched
  by the rules of each version's own language, all others by the rules of every language in the list, so in a mixed wiki "Haus" finds
  "Häuser" and "city" finds "cities". Changing the mode makes the search index anew at the next start, which takes a few minutes with
  many entries. Nothing changes for who keeps one mode. [More](https://github.com/tiavision/hazel-cms#wiki).
- **Search finds entries that are not translated**: with `fallback=true`, as on lists, those without a version in `?locale=` are found in
  the default language, by its rules. It was ignored before, so an English list could show a German entry that its search did not find.
  Each result has its `locale` now. Over MCP, a search in a language finds such entries, too, as the other tools do.
- What is typed into a new entry right after its page opens stays. Now and then it was lost when the content type finished loading.
- **An upload can have sizes of an image made ahead.** `POST /admin/api/media?prepare=480,1440x810` makes them in the background, so that
  the first visitor of a page with new images does not wait for them. [More](https://github.com/tiavision/hazel-cms#image-sizes).
- A size of an image that was deleted while the size was being made no longer stays in the media storage.
- **Times written with a time zone are listed in the right order.** `sort=` on a date with a time, and the order of `upcoming=` and
  `past=`, went by the text, so `09:00+02:00` came after `08:00Z`, which is an hour later. A time written with a small `t` or `z`
  was missing from `upcoming=`, `past=`, `filter[field][after]=` and `[before]=`.
- **Long lists are faster**: those sorted by a date about three times, and every page after the first where a list is sorted by text or
  a date. It shows from some thousand entries in a collection.
- **Pages are read about three times as fast**, and lists a little faster. SQLite planned every query again each time it
  ran, and the breadcrumbs took a query for each page above. A host that passes its own pool (`SqliteStore::from_pool`) does not get the
  first part.
- **Creating a page no longer takes longer the more pages there are.** Each new or moved page, and each changed address, read the addresses of
  all pages of the collection; now only those above and below it. In a wiki of 11,000 pages, creating and publishing one takes a fifth of the time.
- **A save can publish at once**: `?publish=true` on creating or changing an entry or a singleton. For scripts and apps that send finished
  content, it is one request instead of two, and nothing is left behind as a draft when the second one fails. It needs the right to
  publish, and is off unless asked for. [More](https://github.com/tiavision/hazel-cms#apis).
- **A field can have an index.** With `x-cms-index: true`, lists sorted, compared or filtered by the field take a few milliseconds
  however many entries there are: event archives, catalogues, imported data. Worth it from roughly 10,000 entries in a collection.
  [More](https://github.com/tiavision/hazel-cms#long-lists).
- **Deleting a language of a page no longer ends live editing of another one.** At an unlucky moment it did, and the last words typed there
  were lost. Text discarded or taken back at such a moment came back at the next edit, and an editor opened then lacked what was typed
  before.
- **The admin's previews of images are small copies.** The media library, the picker and media fields loaded every image at its full size.
- **Changing a content type while someone edits an entry of it loses nothing.** What they have typed and not saved follows a renamed
  field, in live editing and in forms without it. Before, the form showed the field empty, or could not be saved.
- **In Firefox, words typed with an accent key, or in Japanese, Chinese and the like, stay in text fields.** They vanished from every field of
  an entry but the Markdown editor. A page can also be dragged onto another by its title there.
- In browsers with the engine of Safari, a schedule can be set again after one was cancelled. "Save schedule" did nothing then, until the page was loaded again.
- **On a slow connection, the admin no longer shows names such as `say.today`** on the start page, in Recent changes, in the trash and under
  Webhooks until its texts have loaded.
- **Large files in S3 can be downloaded slowly.** A download that took longer than about three minutes was cut off. Media in an
  S3-compatible store also works without `path_style` now; the bucket was missing from the address.
- **The first sign-in after the OIDC provider changed its keys works.** It failed, and the second one worked. Who cancels at the provider,
  or whose sign-in fails, comes back to the sign-in page, which says so, instead of a page of JSON.
- An old address of one page no longer wins over another page that has the address now but is not translated into the language asked for:
  with `fallback=true`, that page comes in the default language.
- The trash of a deleted content type goes with it. It came back when a type with the same name was made.
- Restoring a page whose address is taken by now gives it an address that is not too long for its field, and so does saving a page with a
  long title that another page has.

## 0.10.0

The Markdown editor is a new one, search knows more word forms, and the addresses of moved pages stay right.

### Upgrading from 0.9.0

1. Take a backup of the data directory ([how](https://github.com/tiavision/hazel-cms/blob/main/docs/deploy.md#back-up)).
2. Replace the binary, the image or the crate, and restart. The database has no migration this time, and the config and the model
   files need no change. With a language as `search.mode`, the first start makes the search index anew, which takes a few minutes
   with many entries.
3. Where a page was renamed or moved while it was not published, and then published, publish it once more: the published pages below
   it then get their right addresses.
4. Look at what works differently now:
   - **In the Markdown editor**, the button for a table is in the menu of "+".
   - **Publishing two pages that changed places** has an order: first the one that is above now. The other way round is a 422
     (`published_below`).

For Rust hosts:

- `jiff` is now version 1 and `figment` 0.11. Where you pass their types to hazel-cms or get them from it, use the same versions.
- With a `Store` of your own, `delete_live_draft` has a new parameter, `locale`: delete the draft only if the row still holds that
  language. `LiveDraft` has the new field `locale`, and `StoreError` the new case `PublishedBelow`.

### New and fixed

- **The Markdown editor is the new one** (sinter-richtext 0.7.0).
  **What changes for you:** the button for a table is now in the menu of "+", with a quote, code and a divider. `/` typed at the
  start of a line or after a space opens the same menu where you write.
  - With the cursor in a link, or a picture selected, a card offers to open, edit, describe or remove it.
  - On a phone the buttons are one row above the keyboard.
  - There are buttons and keys to undo, redo and move lines (Alt+↑, Alt+↓), and undo goes on across the text and its Markdown.
  - Pasted Markdown, such as an answer copied from a chat, becomes formatted text. What you copy is Markdown where formats are not taken.
  - **Pictures and files can be pasted or dropped into the text.** They are uploaded to the media library (on a personal page or in a
    space, to the files there) and stand where you put them: a picture, or a link to any other file. What the CMS does not accept is named,
    with the reason. While a file is on its way, the entry cannot be saved without it.
  - "Link page" and "Insert file" are in the menu of "+" and `/`, too.
  - Typing in long texts is faster.
- **Search in a language knows more word forms**: in German, "Kartoffeln" also finds "Kartoffel", and "überredet" finds
  "Überredung". This changes `search.mode` for German, Romanian, and to a small degree English, French, Spanish, Finnish and
  Norwegian. With any language as the mode, the first start makes the search index anew, which takes a few minutes with many
  entries. Nothing changes for `default` and `trigram`.
- An entry's page loads less before it is shown.
- For Rust hosts: the types of `jiff` and `figment` in the API are now those of `jiff` 1 and `figment` 0.11.
- All other dependencies are at the latest versions that work with Rust 1.94.

Markdown editor: the card at a link to another page says the page's title, and its "Open" button opens the page in a new tab. The
titles come from the new `GET /admin/api/linked?ids=`.

Fixed:

- **Published subpages follow a page that comes back online.** When a page was renamed or moved while it was not published, and then
  published, those below it stayed at their old public address. To repair subpages this happened to, publish them, or the page they
  are under, once more. Their old addresses lead to the new ones.
- Deleting one language of an entry no longer puts what was typed there, but not saved, into another language, nor loses what was
  typed in that one.
- On a page with several languages, a new parent can be saved together with a field that all languages share, or with another page
  type. It was refused before.
- Slugs with umlauts or `_`, which a content type with its own `pattern` for them can have, no longer break the public addresses of
  subpages.
- After a page and the one above it changed places, publishing them in the wrong order made both unreachable. The CMS now says which
  one to publish first.
- Import: files whose names come from a Mac, where an `ö` can be two characters, get the right slug, and links to them are found.
- In a list of content blocks, a text that is moved with its item keeps what can be undone.
- On phones and tablets, the bar with "Save" no longer covers the text while you write in the Markdown editor.
- The address of an entry that was deleted says so, and no longer shows an empty form that would create another one.

## 0.9.0

AI agents can write in shared spaces and add files, large files can be uploaded in parts, and problems found in 0.8.0 are fixed.

### Upgrading from 0.8.0

1. Take a backup of the data directory ([how](https://github.com/tiavision/hazel-cms/blob/main/docs/deploy.md#back-up)). 0.8.0 does
   not start on a database that this version has opened, so the backup is the way back.
2. Replace the binary, the image or the crate, and restart. The database is migrated on start, and the first start reads all
   published entries once. The config and the model files need no change.
3. Look at what works differently now:
   - **Sorting by text** ignores case and accents, in the public API too: with `sort=title`, "apple" and "Äpfel" come before "Zebra".
   - **Keys with `draft:*` can upload files.** They cannot change or delete any. A key that should not upload needs
     `draft:<collection>` instead: make a new one and revoke the old one.
   - **Files that an entry in the trash uses** cannot be deleted by hand (409 `media_in_use`) until that entry is deleted for good.
4. For an AI agent that should work in spaces, make a key with `--user`. Keys that exist stay out of spaces.

For Rust hosts that use `Cms::builder()`, nothing has to change. Those that go deeper find the new fields and parameters at the
end of the list below.

### New and fixed

- **AI agents work in shared spaces, too.** Over MCP, `list_spaces` names the spaces an agent can get to, and every tool that reads or
  writes takes one as `space`. An agent with an API key needs one that acts for a person, new too:
  `hazel-cms api-key create --name agent --scope 'draft:*' --user ann@example.com`. It reaches the spaces that person is in, and does
  nothing they may not do. Other keys stay out of spaces, as before.
- **AI agents can add files** over MCP, with `upload_file`, once `write_drafts = true` is set.
  **What changes for you:** a key with `draft:*` can now upload files, which it could not before. It cannot change or delete any, and
  readers see a file only once a page with it is published. `draft:media` is the same for a key with `draft:<collection>`.
- For Rust hosts: `Cms::create_personal_api_key` makes such a key. `ApiKey` has a new field, `user_id`, and `issue_api_key` a new
  parameter, `user`.
- Large files can come in parts, in several requests: `/admin/api/media/uploads`. A connection that breaks costs only the part under
  way, and a proxy's limit for one request does not matter. For files that are stored without being looked into (`?opaque=true`
  for one request), so only where `allowed_types` names `application/octet-stream`; nothing changes elsewhere.
- An export keeps every page. Before, a page with the slug `index` below another one made the zip archive fail (500), and
  `hazel-cms export` wrote it over the page above it without a word. It now has a folder of its own, `guides/index/index.md`.
- Two people who type at the same place of a text no longer mix their letters (sinter-richtext 0.4.1).
- A file that an entry in the trash uses cannot be deleted by hand (409 `media_in_use`), so that the entry can be restored and saved. `usage`
  lists such entries with `trashed: true`; delete them for good, and the file can go.
- Lists and the media library find names in capitals and small letters beyond a to z, and so does `[[über uns]]`. Sorted by a text field,
  "apple" and "Äpfel" come before "Zebra". **What changes for you:** `sort=title` and the like have this order in the public API, too.
- A scheduled publish or unpublish that could not happen, such as when another entry has taken the slug, says so on the entry and in
  the list, under "Scheduled" as well. In the admin API: `schedule_failed`.
- A public file is served without looking through all published entries. After the update, the first start reads them once.
- For Rust hosts: `Entry` has the new field `schedule_failed`, and `MediaUse` has `trashed` and `title`. A `Store` of your own can keep why a schedule failed
  with the new method `schedule_failed`.

## 0.8.0

- Files are sent in pieces as they are read, not held in memory whole, and a `Range` request gets a part of one: a download that broke
  off can go on.
- Files uploaded with `?opaque=true` go to disk as they come. `opaque_max_size_mb` in `[cms.media]` lets them be larger than
  `max_size_mb`; without it nothing changes.
- An import takes files of any kind where `allowed_types` names `application/octet-stream`; before, it left out those it did not
  recognise. Pictures it cannot show are still left out. The size in `![[boat.png|300]]` is kept, as `![|300](…)`. An archive can have 2 GB (500 MB before).
- For Rust hosts: `MediaSettings` has a new field, `opaque_max_bytes`. A `BlobStore` of your own goes on working; with `put_file` and
  `read` it can take and give files without holding them in memory.

## 0.7.2

- Webhooks and the OIDC login use reqwest 0.13. **What changes for you:** secure connections are checked with the certificates of
  the system, no longer with a list inside the program. Nearly every system has them, and so does the container image. Where they
  are missing, install the package `ca-certificates`; `SSL_CERT_FILE` names a file of your own, such as one with your company's
  certificate.
- For Rust hosts: `http_client` and `deliver_due` in `hazel-cms-http` have the `Client` of reqwest 0.13.

## 0.7.1

- `@tiavision/hazel-cms-live`: `withdraw()` takes back what was typed in this session and leaves what others typed, for a Cancel
  button; `wrote` says whether there is anything, and `saved()` that someone else made the text a version.
  The option `resume` goes on from a closed session, so that what was typed there can be taken back, too.

## 0.7.0

- `@tiavision/hazel-cms-live`: the option `socket` opens the connection in an app's own way, as `request` sends the requests.

## 0.6.0

- Files of any kind can be stored without hazel-cms looking into them: name `application/octet-stream` in `allowed_types` and upload
  with `?opaque=true`. It is off unless you do so, and `*/*` does not turn it on.
- The admin speaks German, too. **What changes for you:** a browser set to German shows it in German, any other in English. There is
  no setting for it.
- In a 422, each of the `errors` has a `code` next to its English `message`, such as `required`, `maxLength` or `taken`, so that a
  client can say it in its own language.
- For Rust hosts that make a `FieldError` themselves: it has a new field, `code`. `FieldError::new` and `with_code` make one.

## 0.5.0

Deleted entries can be brought back, tables are edited as tables, renamed pages keep their old addresses, and AI agents can write
drafts for people to review.

### Upgrading from 0.4.0

1. Take a backup of the data directory ([how](https://github.com/tiavision/hazel-cms/blob/main/docs/deploy.md#back-up)). 0.4.0 does
   not start on a database that this version has opened, so the backup is the way back.
2. Replace the binary, the image or the crate, and restart. The database is migrated on start. The config and the model files
   need no change.
3. Look at what works differently now:
   - **Deleting is no longer final.** A deleted entry stays in the database for 30 days, and the files it uses are kept as well.
     `trash_days` in `[cms]` sets another number, 0 for keeping it until someone deletes it for good. Where content has to be gone at
     once, delete it in the trash, too. Entries deleted before the upgrade cannot be restored.
   - **Old addresses answer.** `by-path` and `by-slug` return a renamed or moved entry at the address it had before, with that
     address as `moved_from`, where they returned a 404. Your site works without a change, but shows the page at both addresses.
     To redirect instead, send a 301 to the current `path` or `slug` when `moved_from` is there
     ([Old addresses](https://github.com/tiavision/hazel-cms/blob/main/README.md#old-addresses)). Only what is renamed or moved after the
     upgrade is known.
   - **Answers are compressed.** A proxy that compresses them itself can leave that to hazel-cms, or keep doing it
     ([docs/deploy.md](https://github.com/tiavision/hazel-cms/blob/main/docs/deploy.md#behind-a-reverse-proxy)).
4. If an AI agent or a script should only write drafts, make it a new key with a `draft:` scope and delete its `write:` key, which can
   still publish and delete. Keys that exist keep their rights.

For Rust hosts that use `Cms::builder()`, nothing has to change. Those that go deeper:

- `StateConfig` has two new fields, `mcp_write_drafts` and `trash_days`.
- For a `Store` of your own: `delete_entry` takes an `EntryDelete`, and `list_trash`, `get_trashed`, `restore_entry`, `delete_trashed`
  and `prune_trash` are new, as is `StoreError::Exists`. `Lookup` has the new variant `OldAddress`, which may find nothing.

### New

- **Trash.** Deleted entries go to a trash, and come back from it with their history. Each collection has its trash in the admin,
  and `GET /admin/api/collections/{collection}/trash`, `POST …/trash/{id}/restore` and `DELETE …/trash/{id}` in the API. What is
  restored is a draft with its old id. In Rust: `CmsBuilder::trash_days`.
- **Tables** in Markdown fields are edited as tables, no longer as Markdown: type into the cells, add, move, align and delete
  columns and rows from the menus at their edges, and paste cells from a spreadsheet. A table nobody edits stays as it was written.
  When several people edit a page, a column or row someone else is writing in cannot be moved or deleted.
- **Page templates.** New pages can start from a template. Name a page in the model of a tree, `x-cms-templates: /templates`: the
  pages directly below it are offered under "Start from" when someone creates a page in the admin. See "Wiki" in the README.
- **Old addresses.** Entries are found at the addresses they were published at before they, or a page above them, were renamed or
  moved, so that your site can redirect. See "Old addresses" in the README.
- **Related entries.** An entry can come with the entries it points to, in one request: `?related=author,topics` names relation
  fields (or a blocks field, for the relations in its items), and the answer has their entries in `related`. It works wherever
  published entries come back, in lists too, and leaves out what the caller could not read on its own. See "Related entries" in the
  README.
- **AI agents can write drafts** over MCP, once `write_drafts = true` is set in `[cms.mcp]` (or `CmsBuilder::mcp_write_drafts`): the
  tools `create_page`, `update_page` and `start_translation`, for API keys with a `draft:` or `write:` scope and signed-in roles
  that may write. Agents cannot publish or delete with them, and a page that was changed since the agent read it is not overwritten.
- **API keys for drafts only.** The scopes `draft:<collection>` and `draft:*` read, create entries and save drafts, but cannot
  publish, schedule or delete, in the admin API as over MCP. See "Sign-in, roles and API keys" in the README.
- **Compression.** JSON and the admin are sent compressed (gzip) to clients that accept it. Files and event streams are not.
- `get_page` over MCP says which revision (`rev`) it returns, and errors name the field they are about.

### Fixed

- Admin: going from page to page keeps its fade, and logs no error, when the stylesheet arrives late.

## 0.4.0

- Files that nothing uses can be deleted on their own: `delete_unused_after_days` in `[cms.media]`, or
  `CmsBuilder::delete_unused_media_after`. A file goes once no entry has used it for that long, in its draft, its published copy,
  its history or a text being typed. Off by default: unused files stay in the library, as before. New for Rust hosts:
  `Store::delete_unused_media`, for storage backends of their own.
- Entries can be titled with emoji or in another script alone. Saving one failed, since no slug could be made from the title;
  now the slug spells it out: `👋` becomes `waving-hand`, `Привет` becomes `privet`, and a title of punctuation only `page` (or
  `entry` in a collection). A second one in the same place gets a number (`waving-hand-2`). Titles that gave a slug before give the
  same one. Imported files with such names are no longer skipped.
- A collection, or a shared or personal space, can be exported as a zip archive of Markdown files and imported from one:
  `GET /admin/api/collections/{collection}/export` and `POST …/import`, with `?space=` for a space. An import takes a zipped
  folder of notes (an Obsidian vault), too, and with `?dry_run=true` only says what it would do.
- An export has the place of each page among its siblings (`order` in the front matter), and an import into a new tree keeps it.
- Links to images and other files in an export are relative links between the files, so other programs show them.
- `hazel-cms import --collection` takes files in a folder called `media` like those of any other folder, and a dry run counts
  a file that is used more than once as one.
- A `<br>` in a table cell is a line break in the content's tree and in its plain text. It was shown as the letters `<br>`.
- For Rust hosts: `ImportReport` lists the imported `entries`. For a `Store` of your own: `find_media` is told the space.

## 0.3.1

- **Security:** a Markdown text with thousands of quotes, lists or emphasis inside each other, saved by someone who may write
  entries (or with an API key that may), used up the stack and ended the server. What is nested more than 50 levels deep now stays
  the text it was written as. Everyone should update; there is nothing else to do.
- **Security:** a Markdown text with thousands of identical headings kept the server busy for minutes. It is read in a moment
  now, with the same anchors.

## 0.3.0

- Resized photos take far less memory to make (a phone's photo at 2560 px about 70 MB instead of 270) and about half
  the time. Their AVIF files have 4:2:0 chroma and 8 bits now, as sinter's do, and are a little smaller.
- Resized photos have the right colours: those with a colour profile other than sRGB (Display P3 from a phone, Adobe RGB)
  came out pale. All sizes are made again when they are next asked for.
- `/img?…&quality=high` makes photos with hardly any visible loss, and widths go up to 3840.
- Uploaded pictures lose the GPS position they were taken at, and nothing else. Files uploaded before keep it: upload
  them again where that matters.
- The admin's lists show when something takes place: a model with a date field and no `list.columns` gets a column with
  its first date, next to the title, to sort by. Dates in lists are written like "31 Dec 2026, 20:00".
- Languages can be added while the CMS runs: `PUT /admin/api/locales` (admins, and API keys with `manage:models`).
  They are kept in the database, after those of `[cms] locales`.
- `localized` can be turned on for a content type that is stored in the database, through
  `PUT /admin/api/models/{name}`: its entries become the default language's versions. Fields can be shared
  (`x-cms-localized: false`) in the same change, and a shared field can become one per language later.
- Shared fields go online in every published language at once when one language is published, with a `publish` event
  for each. Before, a changed date stayed the old one in the other languages until each was published again.
- New for Rust hosts: `AppState::locales` and `default_locale` return owned values, and `Store` and `Publish` have more to
  implement and to fill in. `Cms` is used as before.
- Admin: adding an entry no longer makes the browser ask whether to leave the page, nor does deleting one with unsaved edits.

## 0.2.0

- Shared spaces: a collection with `spaces: true` has separate pages, files, search and history for every
  space that people create, and for each person. Members are owners, editors or viewers; nobody else sees
  anything of it, and the audit log names only its owners. Editors and admins may create spaces
  (`[cms.spaces] create` names another role), and their owners add people by email. See "Personal
  collections and shared spaces" in the README.
- Personal and shared spaces have drafts and a Publish step like everything else. Reading a page shows its published
  copy to everyone, owners and editors included; editing shows the draft. Viewers of a space get published copies
  only, also in search, history and files. **To do** for sites and apps that show personal pages: `by-path` now
  returns the published copy (404 before the first publish), so publish after a save where people should not have
  to, and use `tree?published=true` for the navigation. The first start publishes all personal pages once, as they
  are, so nothing disappears; they stay private.
- Public pages: with `x-cms-share-url: /s/{id}` in a model with `personal: true` or `spaces: true`, people can make
  single published pages readable by everyone, and stop it again. Visitors read them at
  `GET /api/v1/<collection>/<id>`; nothing lists them. Without the setting no page can be made public. See "Public
  pages" in the README. New for Rust hosts: `Cms::stop_sharing`.
- Live collaboration: people who edit an entry at the same time type into one text, and see each other's cursors. What is typed
  is kept as you go, and becomes a version only with Save or Publish; the history names everyone who typed in it. Entries with
  content blocks and singletons are merged when saving instead, and the admin asks only where both changed the same words
  or the same field. See "Editing together" in the README. **To do:** a reverse proxy has to pass WebSockets on
  (`docs/deploy.md` has the lines for nginx). `[cms] live_editing = false` turns it off.
- `@tiavision/hazel-cms-live` on npm: live editing for apps with an editor of their own, as the admin does it.
- `published=true` on the admin API's search and backlinks leaves drafts out.
- Deleting a user is refused (409 `owns_spaces`) while they are the only owner of a space with other members.
- A fourth role, `viewer`: reads drafts and published content, changes nothing outside of their personal
  collections and the spaces where they may. In the admin, viewers see entries as text instead of forms.
- Someone limited to some collections, and an API key with only `write:<collection>` scopes, now see only the
  files those collections use and their own uploads. Before, they saw the whole media library.
- `GET /admin/api/collections/{tree}/by-path` works for every tree the caller may read, not only personal
  ones, and `…/tree` takes `published=true`: enough to show an internal wiki to signed-in people.
- `/admin/api/openapi.json` needs a sign-in with a role, or an API key with a draft or write scope, since it
  names every model. **To do:** tools that fetch it need a key now, or use `hazel-cms openapi --admin`.
- Large wikis are fast: with 100,000 pages, a save took most of a second and a search up to several; now both take
  milliseconds. "Size" in `docs/deploy.md` says what one server carries. **To do:** the first start rebuilds the
  search index and answers only when that is done, about 5 minutes for 60,000 pages: a health check that restarts
  the server has to wait that long.
- The database is migrated at the first start. An older version does not open it afterwards, so back it up
  before you update.
- **To do for Rust hosts:** `Role` has the variant `Viewer`. `Media` and `MediaQuery` name a `space` instead of
  `personal` and `viewer`, and `MediaQuery` has the fields `scope` and `published_in`. `Entry` and `TreeNode` have
  the field `is_public`, and `TreeNode` also `changed`. `Revision` and `RevisionMeta` have the field `also_by`. `PersonalData` is `SpaceData`. The `Store` trait has the new methods
  `media_is_used`, `media_hash_is_used`, `set_public`, `live_draft`, `put_live_draft` and `delete_live_draft`; `list_revisions`, `recent_changes` and
  `media_is_published` take one more argument, and `upsert_user` takes whether the email address is verified. New:
  `Store::search_rebuilt`, which says that the search index is complete, `SearchDoc::title_field`,
  `Cms::delete_user`, which a host should call when it deletes an account, and `Identity::find_person`, which it
  needs so that people can be added to spaces by email. The specs are made with utoipa 6.

## 0.1.0

The first release: a self-hosted headless CMS in one binary, on SQLite, with its admin built in.

**Content**

- Content models in YAML or JSON Schema files: collections, singletons and page trees, with page
  types, blocks (lists of typed items) and relations. Admins can also create and change types
  through the admin API, with a dry run.
- Drafts, revisions with compare and restore, preview links, and scheduled publish and unpublish.
- Localization: each language of an entry has its own draft, history and publish.
- Wiki features: stable links between pages, `[[Page]]` while writing, backlinks, breadcrumbs,
  full-text search, and personal collections only their owner sees.
- Media on the filesystem or in S3, with image sizes and formats (AVIF, WebP) on request.
- Export to Markdown files, and import from them or from a folder of notes.

**Admin**

- Forms for every model, a visual Markdown editor, a page tree with drag and drop, a media library,
  recent changes, users and webhooks.
- Sign-in with any OpenID Connect provider; the roles admin, editor and author; API keys with
  scopes; an audit log.

**APIs**

- A public and an admin JSON API, each with an OpenAPI 3.1 spec made from your models.
- Live updates over server-sent events, signed webhooks with retries, and a read-only MCP endpoint
  for AI agents.

**Running it**

- Static Linux binaries and a container image, for x86_64 and ARM64.
- A Rust library, to embed the CMS in an axum app with that app's own sign-in.

Not included: rate limits (set them at your proxy, see `docs/deploy.md`), and storage other than
SQLite.
