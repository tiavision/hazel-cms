# Working on hazel-cms

## Crates

| Crate | Holds |
|---|---|
| `hazel-cms` | The public library: `Cms::builder()`, `Config`, `Identity`, `router()`, `run()`. The only crate a host depends on. |
| `hazel-cms-core` | Models, schema compilation, validation, entry logic. No HTTP, no database. |
| `hazel-cms-store` | The `Store` trait and its SQLite implementation (sqlx), with the CMS's own migrations. |
| `hazel-cms-http` | axum routers, public and admin APIs, OpenAPI assembly. |
| `hazel-cms-images` | Image analysis and resizing with sinter's settings, in pure Rust. |
| `hazel-cms-server` | The standalone `hazel-cms` binary, a thin wrapper. |

All storage goes through the `Store` trait, with SQL kept portable to Postgres except for the
marked SQLite-only parts (JSON field filters, FTS5). The store test suite runs against the
trait, so a Postgres backend can reuse it.

## Development

```sh
cargo test --workspace               # unit, store, API, permissions, OIDC, embedded-host and binary tests
pip install "schemathesis>=4,<5" openapi-spec-validator
scripts/contract-tests.sh            # validates both specs and runs Schemathesis against them
```

CI runs formatting, clippy, all tests, docs and the Schemathesis contract tests, and for the
admin: `sinter check --strict`, `temper check`, type checks, unit tests, a check that the
committed build matches the source, and the browser tests. See [Admin UI](admin.md) for its
commands.

## Releasing

Write what changed under `## Unreleased` in `CHANGELOG.md` as you go. Then, on GitHub: Actions, Release, Run
workflow on `main`, with a version such as `0.3.0` (`0.3.0-rc.1` for a pre-release). "Dry run" builds and checks
everything and publishes nothing.

The workflow (`.github/workflows/release.yml`) sets the version, runs CI and builds the binaries on that commit.
When all of it passes, it tags the commit and publishes the crates, the npm package `@tiavision/hazel-cms-live`, the
container image and the GitHub release with the changelog's section as its notes. `main` then has the release commit: pull it. If a run fails after the
tag, use "Re-run failed jobs". A version on crates.io cannot be replaced or deleted. `hazel-cms-server` stays off
crates.io.

crates.io lets the workflow publish without a stored token (trusted publishing). Each crate needs that set up
once: on crates.io, the crate's Settings, Trusted Publishing, Add, GitHub, with owner `tiavision`, repository
`hazel-cms`, workflow `release.yml` and environment `release`. A new crate has to be published by hand once
before it has these settings.

The npm package needs the same once: publish the first version by hand (`cd admin/live && npm publish`, on the commit of the
release), then on npmjs.com in the package's Settings, Trusted publishing, GitHub Actions, with the same owner, repository, workflow
and environment. Until the package exists on npm, the release leaves it out and says so.
