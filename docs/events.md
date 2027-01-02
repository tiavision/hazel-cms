# Live updates and webhooks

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
  about its [comments](editing.md#comments) changed. These have no id and are not repeated, so read the comments you show again after a reconnect.
  `event: notifications` tells a person, and nobody else, that their [notifications](editing.md#mentions-and-notifications) changed.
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
User-Agent: hazel-cms/0.12.0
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
