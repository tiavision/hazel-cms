# Editing: drafts, trash, comments and scheduling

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

An app with an editor of its own joins with [`@tiavision/hazel-cms-live`](../admin/live/README.md) from npm, which the admin uses, too.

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
| `POST …/entries/{id}/comments` | `{"body": "…"}` starts a thread, with `"field"` about a field, with [`"passage"`](#comments-on-a-passage) about words in it, and a [`"suggestion"`](#suggested-changes) for them; with `"thread"` it answers one. |
| `POST …/entries/{id}/review` | `{"comments": [ … ]}` takes up to 50 of these at once and saves all or none. A 422 names everything that is wrong. Who created the entry is told once. |
| `PATCH …/comments/{comment}` | `{"body": "…"}` changes the text, `{"resolved": true}` resolves the thread. |
| `POST …/comments/{comment}/apply` | Puts what the thread [suggests](#suggested-changes) into the draft, and resolves the thread. |
| `DELETE …/comments/{comment}` | Deletes a comment, with `?thread=true` the whole thread. |

Singletons have them at `/admin/api/singletons/{name}/comments`, spaces below their own address. The text is plain text. An API key that reads drafts
reads comments, and one with `comment:`, `draft:` or `write:` for the collection writes them; they are marked as an agent's. An entry can have 2,000 comments in
each language, and a key writes 300 an hour at most, together with the others of the same person. For AI agents there are [tools over MCP](mcp.md).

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

### Suggested changes

A comment on a passage can say what to write there instead: press "Suggest a change" and change the words, or empty the box to suggest taking them out.
Saying why is optional. Everyone who can comment can suggest; the thread shows what goes and what comes.

Whoever may edit the entry gets a button "Apply". It saves the change as a new version of the draft, in the name of the person who pressed it "with" the one who suggested it,
and resolves the thread. What is published stays as it is until someone publishes. Open editors take the change in beside what is being typed there. When the
words have changed since, the suggestion no longer fits and cannot be applied; when they are back, it can. To turn one down, resolve the thread.

Over the API, `"suggestion"` goes beside `"passage"`: the new text with its Markdown, 10,000 characters at most, empty to take the words out. It stays as
it was written; to change it, delete the comment and write a new one. A thread has it with whether it `fits` the draft, and whether the caller `can_apply` it:

```json
"suggestion": { "text": "open on Tuesday", "applied_at": null, "fits": true, "can_apply": true }
```

`POST …/comments/{comment}/apply` answers with the thread. It is a 409 `passage_changed` when the words are no longer there as quoted, `resolved` when
the thread is, and `no_suggestion` when it suggests nothing. An API key needs `draft:` or `write:` for it.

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
