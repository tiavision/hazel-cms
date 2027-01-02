# Embedding in a host app

```rust
let cms = hazel_cms::Cms::builder()
    .base_path("/cms")
    .models_dir("models")
    .database(hazel_cms::Database::path("data/cms.db")) // or Database::pool(host_pool)
    .identity(HostIdentity::new(sessions))           // your sessions decide who is signed in
    .build()
    .await?;

let app = Router::new().nest("/cms", cms.router()).merge(host_routes);
cms.verify_mount(&app).await?;                          // base_path matches the nest prefix

let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));      // cancelling `shutdown` also
axum::serve(listener, app).with_graceful_shutdown(shutdown.cancelled_owned()).await?; // ends event streams
tasks.await??;
```

- **Identity.** Implement `hazel_cms::Identity` (given the request parts, return a `Principal`
  or `None`). Without a principal the admin API answers 401 with the host's `login_url`. A
  principal with `roles: None` takes its role from the CMS's users table, which admins edit
  (Admin, Users). With a `logout_url`, the admin shows a Sign out button that posts a plain
  form there, so the host ends its own session and redirects. With a `back_link`, its menu
  starts with a link back to the host's own pages.
  API keys work alongside the host identity; the built-in OIDC login is optional.
- **Database.** A separate SQLite file is recommended (SQLite has one writer at a time). A
  shared file works too: every CMS table is prefixed `hazel_`, and the CMS records its
  migrations in `hazel_migrations`, never in sqlx's `_sqlx_migrations`.
- **Background work** runs only in `cms.run(shutdown)`; `build()` spawns nothing. Use the
  same token for graceful shutdown: when it is cancelled, `run` ends the open event streams,
  which graceful shutdown would otherwise wait for, and keeps what people are typing. The library
  emits `tracing` events and never installs a subscriber.
- **Config.** `hazel_cms::Config` is a plain serde struct: read it from a `[cms]` section of your
  own config (`hazel_cms::config::load`) or set it in code.
- **Webhooks** are sent by `cms.run`. Their secret key defaults to `<database>.key` beside a
  `Database::path`; with a host pool, set `.secret_key(SecretKey::from_base64(..)?)` or
  `.secret_key_file(path)`, or webhooks answer 503.
- **Media.** `.media(Media::fs(dir))`, `Media::s3(S3Media { .. })` or `Media::Store(..)` (a
  `BlobStore` of your own); `.media_max_bytes()` and `.media_types()` set the upload limits.
- Cargo features (on by default): `oidc` for the built-in login, `admin-ui` for the embedded
  admin, `s3` for media in S3. A
  host with its own login can use `default-features = false, features = ["admin-ui"]`.
- [`crates/hazel-cms/examples/host.rs`](../crates/hazel-cms/examples/host.rs) is a complete small host
  (`cargo run -p hazel-cms --example host`), the one the admin's browser tests run against.
