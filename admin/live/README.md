# @tiavision/hazel-cms-live

Live editing of [hazel-cms](https://github.com/tiavision/hazel-cms) entries in an app's own editor: people who edit an
entry at the same time type into one text and see each other's cursors. The admin of hazel-cms is built on it. It has no
interface and no words of its own, only states and events.

```sh
npm install @tiavision/hazel-cms-live @tiavision/sinter-richtext
```

Use the version of your hazel-cms server: both are released together, from 0.2.0 on. The package is TypeScript source,
for an app with a bundler such as Vite. [Yjs](https://yjs.dev) is loaded only when the first text arrives, so a page that
is only read does not carry it.

## Use

```ts
import { applied, cursorsIn, LiveSession, liveUrl, type LiveContent, type LiveCursors } from '@tiavision/hazel-cms-live';

const saved = (e: Entry): LiveContent => ({ data: e.data, parent: e.parent_id ?? '', type: e.type ?? '' });
let says = saved(entry);          // what the editor says
let cursors: LiveCursors = {};

const live = new LiveSession({
  // where the app has mounted the CMS, and the entry
  url: liveUrl('/wiki-api/admin/api', { collection: 'wiki', id: entry.id, space }),
  base: says,
  onChange: (change) => { says = applied(says, change); show(says); },
  onState: ({ status, people, reason }) => { /* who is there, whether the connection holds */ },
  onCursors: (all) => { cursors = all; },
});

says = { ...says, data: { ...says.data, body } };
live.edit(says);                                       // after every edit
live.point({ field: 'body', from: 12, to: 12 });       // where this person writes; null when they leave the text

const version = await live.save(says, { message: 'Typos' });   // a version, with what everyone typed
live.withdraw();                                       // takes back what was typed here, and nothing of the others'
await live.discard();                                  // back to the last version, for everyone
live.close();                                          // when the editor closes
```

- **`edit(content)`** takes all of the entry's fields, not only the changed ones. What is typed is kept by the server about a second later, and is no version
  yet. It may be called before the text has arrived: what was typed by then goes in.
- **`onChange`** brings what others typed, saved or discarded, as `{ from, to, long }`. `applied(says, change)` puts it beside
  what was typed here meanwhile. Fields without a value are left out of `data`.
- **`save`** gives back the entry as saved. It fails with a `LiveError` whose `code` is the server's (`validation_failed`, with the
  errors in `body`), or `not_connected` before the first text has arrived and after the end. It works while the connection is
  `away`, too.
- **`withdraw`** is what a Cancel button wants: it takes back what was typed in this session since the last version, and leaves what
  the others typed, in the text and unsaved. Text from an earlier session counts as the others', unless the
  option `resume` hands that session over (closed, and the entry not saved since). `wrote` says whether there is anything
  to take back. It fails with `not_connected` while there is no connection. `discard` throws away everybody's changes.
- **`saved(content)`** tells the session that someone else saved the text as a version, so that `withdraw` leaves what is in it.
- **Publishing** is a request of its own: `POST …/entries/{id}/publish` with `If-Match: <version.rev>` and `X-CMS-Request: 1`. For one button
  that does both, send it after `save`.
- **`request`**, an option of the session and of `save`, sends the requests instead of `fetch`, for an app that has its own way.
- **`socket`**, an option of the session, opens the connection instead of `new WebSocket(url)`, for the same reason. What it gives back
  is used as a `WebSocket` is (`LiveSocket`), and it is asked again after each loss.

### States

| `status` | |
|---|---|
| `connecting` | The text has not arrived yet. |
| `live` | Shared. `people` are the others who edit now, each once, with `id` and `name`. |
| `away` | The connection has been lost for 2 seconds. It is tried again; typing goes on, and goes out once it is back. |
| `ended` | No shared text any more. `reason` says why. |

| `reason` | |
|---|---|
| `forbidden` | This person may not edit the entry (any more), or is signed out. |
| `gone` | The entry was deleted. |
| `blocks` | It has content blocks now, which are not edited live. |
| `too_large` | The text became too large. |
| `unavailable` | No connection came about in five tries: a proxy that passes no WebSockets, live editing turned off, no right to edit, too many open connections. |
| `unreadable` | The server sent what this version does not know. |

After `ended`, save as without live editing: `PATCH …/entries/{id}` with `If-Match`. Whether a collection is edited live at all
is `live` in `GET /admin/api/models/{name}`; page types with content blocks and singletons never are.

### With sinter-richtext

Its editors take the others' cursors and say where this person writes:

```html
<rt-visual data-sn-with="{ label: 'Text', value: says.data.body, cursors: cursorsIn(cursors, 'body', says.data.body) }"
           data-sn-on-cursor="live.point($event.detail && { field: 'body', from: $event.detail.from, to: $event.detail.to })"></rt-visual>
```

They keep the writer's cursor at its words when the text changes, and an undo takes back only the writer's own typing. In a
plain `<textarea>` the browser forgets what can be undone when someone else's change is shown.

`cursorsIn` moves the cursors along when the text is a few letters further than they are. Offsets count as in a JavaScript
string.

## License

MIT
