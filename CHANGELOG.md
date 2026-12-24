# Changelog

Until 1.0, a minor version (0.2, 0.3, …) may change the APIs, the config or the Rust library; its
section here says what to do. Patch versions do not.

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
