# MCP for AI agents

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
- **Comments**: `list_comments` reads the [comments](editing.md#comments) on an entry, for callers who see drafts. `add_review` leaves a review, like one of code:
  several comments at once, each about a quoted passage, a field or the whole entry. About a passage it can [suggest what to write there](editing.md#suggested-changes),
  which a person applies with one click. If a quote is not in the text, or there more than once, the
  agent is told which, and nothing is saved. `reply_comment` answers, and `resolve_comment` resolves a thread the agent started; people resolve the others. With a
  `write:` key, or a role that may save the entry, it resolves all.
  - Give a reviewer a key with `comment:pages` (or `comment:*`). An agent that may save drafts comments, too, so that it can work on a review.
  - hazel starts no agent: ask yours for a review, or let a [webhook](events.md#webhooks) for the op `comment` start it.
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
  [made for them](auth.md).
- **Protocol**: stateless. Both the current revision (2026-07-28, per-request `_meta`, with the
  `Mcp-Method`/`Mcp-Name` header checks) and the `initialize`-based revisions 2025-03-26 to
  2025-11-25 are served on the same endpoint. No sessions, no GET stream, no server-to-client
  requests. CI runs the official TypeScript SDK client against it (`scripts/mcp-client`).
