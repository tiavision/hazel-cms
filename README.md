# sintera CMS

A small, self-hosted headless CMS: one Rust binary on SQLite, a JSON API described by OpenAPI
3.1 from day one, and content models in plain files. It is a library first, so a host axum
app can embed it and still ship one binary. Its first content models are a wiki: a `pages`
tree and a `settings` singleton.

Status: **milestone M1** (library shape, models, CRUD, OpenAPI). Auth, the admin UI, revisions,
live updates, media, webhooks and the wiki features follow in M2 to M8; see [Roadmap](#roadmap).

## Quick start

```sh
cargo run -p sintera-server -- serve            # http://127.0.0.1:8080, models from ./models
curl -s localhost:8080/admin/api/collections/pages/entries \
  -H 'content-type: application/json' -d '{"data":{"title":"Guides"}}'
```

The server reads an optional TOML config (`--config sintera.toml`, see
[`sintera.example.toml`](sintera.example.toml)) and environment overrides such as
`SINTERA_LISTEN` and `SINTERA_CMS__DATA_DIR`.

| Command | What it does |
|---|---|
| `sintera serve` | Runs the server. |
| `sintera openapi --public` / `--admin` | Prints a spec without starting the server, for sinter's template type checks. |
| `sintera check-models` | Checks the model files and prints a summary. |

> Until OIDC login lands in M2, the standalone admin API has **no authentication**. Keep it on
> a private address.

## Content models

One file per model in the models directory: YAML (`*.yaml`), or a ready JSON Schema
(`*.schema.json`). A model compiles to JSON Schema draft 2020-12, which drives validation, both
OpenAPI specs and, from M3, the admin forms.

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
`public: false` keeps a model out of the public API. Changing a model means editing its file
and restarting; entries that no longer match are reported at startup.

A **tree** keeps `parent_id`, a sibling `position` and a `path` (slugs joined by `/`) per entry.
Slugs are unique among siblings; renaming or moving a page rewrites the paths of its whole
subtree in one transaction, and a move below its own descendant is refused.

## APIs

Both specs are generated at runtime from the models and served with an ETag:
`/api/v1/openapi.json` and `/admin/api/openapi.json`. `info.version` is the models' revision
hash.

**Public API** (`/api/v1`, published content only)

| Route | Returns |
|---|---|
| `GET /api/v1/{collection}` | A page of published entries. `limit`, `cursor`, `sort=-published_at`, `fields=a,b`, `filter[field]=value` (array fields: contains). |
| `GET /api/v1/{collection}/{id}` | One entry. |
| `GET /api/v1/{collection}/by-slug/{slug}` | One entry of a flat collection. |
| `GET /api/v1/{tree}/by-path?path=guides/setup` | One entry of a tree. |
| `GET /api/v1/{singleton}` | A singleton. |

Lists return `{ "items": [...], "next": "<cursor>" | null }`. Responses carry an `ETag` and
honour `If-None-Match`.

**Admin API** (`/admin/api`)

| Route | |
|---|---|
| `GET, POST /admin/api/collections/{c}/entries` | List (also `status=draft\|published`), create. |
| `GET, PATCH, DELETE …/entries/{id}` | PATCH replaces the fields it names; `null` removes one. Trees also take `parent_id` to move. |
| `POST …/entries/{id}/publish`, `…/unpublish` | Copy the draft to the published copy, or remove it. |
| `GET, PUT /admin/api/singletons/{name}` and `…/publish`, `…/unpublish` | Singletons. |
| `GET /admin/api/models`, `/admin/api/models/{name}` | Models with their compiled schemas. |

Writes take `If-Match: <rev>` (entry responses send `ETag: "<rev>"`); a stale revision returns
409 with the current entry. Invalid bodies return 422 with
`errors: [{ "path": "/data/title", "message": "..." }]`, paths as JSON Pointers into the body.

## Embedding in a host app

```rust
let cms = sintera::Cms::builder()
    .base_path("/cms")
    .models_dir("models")
    .database(sintera::Database::path("data/cms.db")) // or Database::pool(host_pool)
    .identity(HostIdentity::new(sessions))           // your sessions decide who is signed in
    .build()
    .await?;

let app = Router::new().nest("/cms", cms.router()).merge(host_routes);
cms.verify_mount(&app).await?;                          // base_path matches the nest prefix

let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));
axum::serve(listener, app).with_graceful_shutdown(shutdown.cancelled_owned()).await?;
tasks.await??;
```

- **Identity.** Implement `sintera::Identity` (given the request parts, return a `Principal`
  or `None`). Without a principal the admin API answers 401 with the host's `login_url`.
- **Database.** A separate SQLite file is recommended (SQLite has one writer at a time). A
  shared file works too: every CMS table is prefixed `sintera_`, and the CMS records its
  migrations in `sintera_migrations`, never in sqlx's `_sqlx_migrations`.
- **Background work** runs only in `cms.run(shutdown)`; `build()` spawns nothing. The library
  emits `tracing` events and never installs a subscriber.
- **Config.** `sintera::Config` is a plain serde struct: read it from a `[cms]` section of your
  own config (`sintera::config::load`) or set it in code.
- Cargo features `oidc`, `s3` and `admin-ui` (on by default) are reserved now and gain their
  code in M2, M6 and M3, so host `Cargo.toml` files stay stable.

## Crates

| Crate | Holds |
|---|---|
| `sintera` | The public library: `Cms::builder()`, `Config`, `Identity`, `router()`, `run()`. The only crate a host depends on. |
| `sintera-core` | Models, schema compilation, validation, entry logic. No HTTP, no database. |
| `sintera-store` | The `Store` trait and its SQLite implementation (sqlx), with the CMS's own migrations. |
| `sintera-http` | axum routers, public and admin APIs, OpenAPI assembly. |
| `sintera-server` | The standalone `sintera` binary, a thin wrapper. |

All storage goes through the `Store` trait, with SQL kept portable to Postgres except for the
marked SQLite-only parts (JSON field filters, FTS5). The store test suite runs against the
trait, so a Postgres backend can reuse it.

## Development

```sh
cargo test --workspace               # unit, store, API, embedded-host and binary tests
pip install "schemathesis>=4,<5" openapi-spec-validator
scripts/contract-tests.sh            # validates both specs and runs Schemathesis against them
```

CI runs formatting, clippy, all tests, docs and the Schemathesis contract tests.

## Roadmap

| | Milestone |
|---|---|
| ✅ M1 | Library shape, models, CRUD, both OpenAPI specs, `sintera openapi`. |
| M2 | OIDC login (tested against Pocket ID), sessions, roles admin/editor/author, API keys. |
| M3 | Admin UI built with sinter and temper, first usable version. |
| M4 | Drafts and revisions: history, restore. |
| M5 | Live updates over SSE with resume. |
| M6 | Media on the filesystem or S3. |
| M7 | Webhooks, container image and static binaries. |
| M8 | Wiki: tree navigation and breadcrumbs, `entry:` links and backlinks, FTS5 search, diffs, move events. |

## License

MIT, see [LICENSE](LICENSE).
