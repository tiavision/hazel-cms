<div align="center">

<img src="https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/logo.svg" width="112" alt="">

# hazel-cms

**A small, self-hosted headless CMS and wiki. One Rust binary, one SQLite file.**

[![CI](https://github.com/tiavision/hazel-cms/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/tiavision/hazel-cms/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/tiavision/hazel-cms)](https://github.com/tiavision/hazel-cms/releases)
[![crates.io](https://img.shields.io/crates/v/hazel-cms)](https://crates.io/crates/hazel-cms)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Try it](#try-it) · [Features](#features) · [Is it for you?](#is-it-for-you) · [Documentation](#documentation)

</div>

![Two people edit the same page: text, a checklist and a table, with the other person's cursor in the text](https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/editor.png)

Write in a friendly editor, together and at the same time. Read it back through a JSON API that is typed from your own content
types, and build whatever site you like on it. There is no database server to run, no Node on the server and no build step: the
admin is inside the binary.

## Try it

```sh
docker run --rm -p 127.0.0.1:8080:8080 -v hazel-cms-data:/data \
  -e HAZEL_CMS__PUBLIC_URL=http://localhost:8080 \
  -e HAZEL_CMS__AUTH__LOCAL_SIGN_IN=true \
  ghcr.io/tiavision/hazel-cms
```

Open http://localhost:8080/admin/ and press "This computer". You are in, without an account. (That button works on your own
computer only; on a server, people sign in through [your OpenID Connect provider](docs/auth.md).)

Write a page, publish it, and it is in the API:

```sh
curl 'http://localhost:8080/api/v1/pages'
```

No Docker? Each [release](https://github.com/tiavision/hazel-cms/releases) has static Linux binaries for x86_64 and ARM64: unpack one, set the same two
variables and run `./hazel-cms serve`.
Ready for a server? [docs/deploy.md](docs/deploy.md) has the reverse proxy, backups and upgrades. Building a website? Copy the
[starter](examples/starter).

## Features

**Writing**

- A visual editor that stores plain Markdown, with tables, checklists, pasted pictures and a Markdown view
- [Live editing](docs/editing.md#editing-together): several people in one text, each with a cursor
- [Comments](docs/editing.md#comments) on a page, a field or [a few words](docs/editing.md#comments-on-a-passage), with mentions and notifications
- Drafts, [scheduled publishing, preview links](docs/editing.md#preview-and-scheduling), full history with a word-by-word compare, and a [trash](docs/editing.md#trash)
- Content in [several languages](docs/languages.md), each published on its own. The admin speaks English and German.

**A wiki, too**

- Pages in a tree that you rearrange by dragging. Links and backlinks survive renames and moves.
- [Full-text search](docs/wiki.md) that knows word forms in 18 languages ("Haus" finds "Häuser")
- [Shared spaces](docs/spaces.md) for teams with their own members, and a private wiki for each person
- Import a folder of Markdown such as an Obsidian vault, and export everything as Markdown again

**Building on it**

- Content types as [YAML files](docs/content-models.md) in git, or clicked together in the admin
- A public and an admin [API](docs/api.md), each with an OpenAPI 3.1 spec made from your content types
- [Webhooks and live events](docs/events.md), [image resizing](docs/media.md#image-sizes), media on disk or in S3
- An [MCP server](docs/mcp.md), off by default: agents can read your content, review it in comments and, if you allow it, write drafts. They cannot publish.
- In Rust, hazel is [a library first](docs/embedding.md): mount it in your axum app and still ship one binary

**Running it**

- One static binary of about 50 MB, and one folder to back up
- Around 45 MB of memory when idle with 1,000 pages. Reading one page through the API, it answered about 10,000 requests a second on two cloud cores.
- Sign-in with any OpenID Connect provider (tested with [Pocket ID](https://pocket-id.org)), roles, scoped API keys and an audit log
- No telemetry

| | |
|---|---|
| ![Pages in a tree with their status](https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/tree.png) | ![A comment thread below a text](https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/comments.png) |
| ![The media library](https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/media.png) | ![Two versions compared word by word](https://raw.githubusercontent.com/tiavision/hazel-cms/main/docs/images/changes.png) |

## A content type is a file

```yaml
# models/concerts.yaml
label: Concerts
kind: collection
title_field: title
slug_field: slug
fields:
  title: { type: string, required: true }
  slug: { type: string }
  starts_at: { type: string, format: date-time, required: true }
  body: { type: string, x-cms-widget: markdown }
```

Restart, and the admin has a form for it and the API a route, here with the concerts still to come:

```sh
curl 'http://localhost:8080/api/v1/concerts?upcoming=starts_at'
```

Or skip the file and make the type in the admin. It can change later, too: hazel shows what a change does to the entries you have
before it touches them.

## Is it for you?

It fits a blog, a company site, documentation or a team wiki on a small server, and Rust apps that need a CMS inside.

Look elsewhere if you need:

- **Several servers at once, or Postgres.** hazel is one process with one SQLite file.
- **Themes or a page builder.** It is headless: the website is yours to build.
- **Plugins, GraphQL or automation flows.** They are left out on purpose.
- **Accounts with passwords.** People sign in through your OpenID Connect provider.
- **A frozen API.** This is 0.x: minor versions may change the API, the config and the Rust library. The
  [changelog](CHANGELOG.md) says what to do each time.

## Documentation

| | |
|---|---|
| [Deploying](docs/deploy.md) | Configuration, commands, reverse proxy, backups, upgrades |
| [Sign-in, roles and API keys](docs/auth.md)<a id="sign-in-roles-and-api-keys"></a><a id="on-your-own-computer"></a> | OpenID Connect, your own computer, who may do what, keys for scripts and agents |
| [Admin UI](docs/admin.md)<a id="admin-ui"></a> | What the admin can do, and how to work on it |
| [Content models](docs/content-models.md)<a id="content-models"></a><a id="content-types-in-the-admin-api"></a> | Fields, trees, page types, blocks, changing types while the CMS runs |
| [API](docs/api.md)<a id="apis"></a><a id="long-lists"></a><a id="related-entries"></a><a id="old-addresses"></a><a id="pages-for-signed-in-people"></a> | Routes, filters, related entries, addresses a page had before |
| [Editing](docs/editing.md)<a id="drafts-and-revisions"></a><a id="trash"></a><a id="editing-together"></a><a id="comments"></a><a id="comments-on-a-passage"></a><a id="mentions-and-notifications"></a><a id="preview-and-scheduling"></a> | Drafts, trash, live editing, comments, preview and scheduling |
| [Languages](docs/languages.md)<a id="languages"></a> | Content in several languages |
| [Wiki](docs/wiki.md)<a id="wiki"></a><a id="export-and-import-as-a-zip-archive"></a> | Links, search, templates, import and export |
| [Spaces and public pages](docs/spaces.md)<a id="personal-collections-and-shared-spaces"></a><a id="public-pages"></a> | Private wikis, team wikis, single pages for everyone |
| [Media](docs/media.md)<a id="media"></a><a id="image-sizes"></a> | Uploads, S3, image sizes |
| [MCP for AI agents](docs/mcp.md)<a id="mcp-for-ai-agents"></a> | Connecting an agent, and what it may do |
| [Live updates and webhooks](docs/events.md)<a id="live-updates"></a><a id="webhooks"></a> | Event streams, signed webhooks |
| [Embedding in a Rust app](docs/embedding.md)<a id="embedding-in-a-host-app"></a> | The library, your own sign-in, features |
| [Working on hazel-cms](docs/development.md)<a id="crates"></a><a id="development"></a><a id="releasing"></a> | Crates, tests, releasing |
| [Roadmap](docs/roadmap.md)<a id="roadmap"></a> | What may come next, and what is not planned |
| [Design notes](docs/design-notes.md) | How the larger features were planned, and why |

Examples: [starter](examples/starter), a small website to copy, and [site](examples/site), a wiki. Both use
[sinter](https://github.com/tiaforge/sinter), the web framework that hazel's own admin is built with. The API works with any other, too.

I build hazel-cms with Claude, an AI. It writes most of the code, and I decide what gets built and how it should work.

Found a bug, or missing something? [Open an issue](https://github.com/tiavision/hazel-cms/issues).

## License

[MIT](LICENSE). Release archives and the image include the licences of the software compiled in.
