# Deploying hazel-cms

hazel-cms is one static binary with the admin built in. It keeps everything in a data directory:
the SQLite database, uploaded media (unless they go to S3) and the key that encrypts webhook
secrets. A small VPS or a container is enough.

## Get it

- **Binary.** Each [release](https://github.com/tiavision/hazel-cms/releases) has
  `hazel-cms-<version>-x86_64-unknown-linux-musl.tar.gz` and the `aarch64` one, each with a
  `.sha256`. They are statically linked and run on any Linux.
- **Container.** `ghcr.io/tiavision/hazel-cms:<version>` (also `:latest`), for amd64 and arm64.
  It runs as a non-root user (65532) with the data directory at `/data` and the example wiki
  models at `/models`.
- **From source.** `cargo build --release -p hazel-cms-server` (Rust 1.94 or newer). For the static
  builds: `pip install ziglang cargo-zigbuild`, then
  `cargo zigbuild --release -p hazel-cms-server --target x86_64-unknown-linux-musl`.

## Commands

| Command | What it does |
|---|---|
| `hazel-cms serve` | Runs the server. |
| `hazel-cms openapi --public` / `--admin` | Prints a spec without starting the server, for sinter's template type checks. |
| `hazel-cms openapi --admin-ui` | Prints the generic admin spec the admin UI is checked against (`{collection}` instead of one set of paths per model). |
| `hazel-cms check-models` | Checks the model files and prints a summary. |
| `hazel-cms api-key create --name ci --scope write:pages` | Creates an API key and prints it once. |
| `hazel-cms export --out dir` | Writes published content as Markdown files with YAML front matter (see [Wiki](wiki.md)). |
| `hazel-cms import --from dir` | Reads such files back in, or a folder of notes with `--collection pages`; `--publish`, `--dry-run` (see [Wiki](wiki.md)). |
| `hazel-cms reindex` | Rebuilds the search index, the links table and the parsed Markdown from the entries. |

## Configure

Settings come from an optional TOML file (`hazel-cms serve --config hazel-cms.toml`; every key is in
[`hazel-cms.example.toml`](../hazel-cms.example.toml)) and from environment variables, which win:
`HAZEL_LISTEN`, and `HAZEL_CMS__` plus the key, with `__` between levels
(`HAZEL_CMS__PUBLIC_URL`, `HAZEL_CMS__AUTH__SESSION_IDLE_MINUTES`).

The settings a production server needs:

| Setting | Why |
|---|---|
| `listen` | `0.0.0.0:8080` in a container (the image sets it), `127.0.0.1:8080` behind a proxy on the same host. |
| `cms.public_url` | The origin people use, e.g. `https://cms.example.com`. Needed for the OIDC login and absolute URLs in the specs. |
| `cms.data_dir` | Where the database, media and `hazel-cms.key` live (`/data` in the image). |
| `cms.models_dir` | Your model files (`/models` in the image: mount yours over it). |
| `[[cms.auth.providers]]` and `cms.auth.bootstrap_admins` | Sign-in for people ([Sign-in, roles and API keys](auth.md)). Without a provider, only API keys reach the admin API. Never `local_sign_in`, which lets everyone in. |
| `cms.secret_key` | Optional. The webhook secret key as base64, e.g. from a secret store (`HAZEL_CMS__SECRET_KEY`). Otherwise it is the file `hazel-cms.key` in the data directory. |
| `cms.media.s3` | Optional. Media in S3 or an S3-compatible store instead of `data_dir/media`. |

Secrets such as the OIDC client secret are best passed by environment
(`client_secret_env = "POCKET_ID_CLIENT_SECRET"`).

### Container

```sh
docker run -d --name hazel-cms -p 8080:8080 \
  -v hazel-cms-data:/data -v "$PWD/models:/models:ro" \
  -e HAZEL_CMS__PUBLIC_URL=https://cms.example.com \
  -e POCKET_ID_CLIENT_SECRET=… \
  -v "$PWD/hazel-cms.toml:/etc/hazel-cms.toml:ro" \
  ghcr.io/tiavision/hazel-cms serve --config /etc/hazel-cms.toml
```

A bind-mounted data directory must be writable by user 65532
(`chown 65532:65532 ./data`). The image has no shell; run commands with the binary itself:

```sh
docker exec hazel-cms hazel-cms api-key create --name ci --scope 'write:*'
```

### systemd

```ini
# /etc/systemd/system/hazel-cms.service
[Unit]
Description=hazel-cms
After=network-online.target

[Service]
User=hazel-cms
WorkingDirectory=/srv/hazel-cms
ExecStart=/usr/local/bin/hazel-cms serve --config /srv/hazel-cms/hazel-cms.toml
EnvironmentFile=-/srv/hazel-cms/env
Restart=on-failure
# SIGTERM ends open event streams and lets requests finish.
TimeoutStopSec=30
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/srv/hazel-cms/data

[Install]
WantedBy=multi-user.target
```

## Behind a reverse proxy

Terminate TLS at the proxy and forward to `listen`. The live-update streams
(`/api/v1/events`, `/admin/api/events`) are long-lived server-sent events: the proxy must not
buffer them. Editing an entry together uses a WebSocket
(`/admin/api/collections/…/live`): the proxy has to pass it on, and the host people use as `Host` or `X-Forwarded-Host`
(or set `cms.public_url`), as the CMS accepts WebSockets only from its own pages. Without it people can still edit, but not see
each other type. Caddy needs nothing extra:

```
cms.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

nginx:

```nginx
map $http_upgrade $connection_upgrade {  # in the http block
    default upgrade;
    ''      close;
}

location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_set_header Host $host;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;        # editing together
    proxy_set_header Connection $connection_upgrade;
    proxy_buffering off;          # event streams
    proxy_read_timeout 1h;
    client_max_body_size 25m;     # cms.media.max_size_mb (or opaque_max_size_mb) plus the form around it
}
```

hazel-cms compresses JSON and the admin itself (gzip), so the proxy need not. To leave it to the proxy, do not pass
the browser's `Accept-Encoding` on (nginx: `proxy_set_header Accept-Encoding "";`), and keep `text/event-stream` out of it.

With a mount point (`cms.base_path = "/cms"`), forward that prefix unchanged.

hazel-cms has no rate limits of its own. On a public address, limit requests per client at the
proxy, above all to `/auth/login` (each request stores a short-lived sign-in) and `/img` (each new
size is encoded once).

## File permissions

The database holds sessions and drafts. hazel-cms creates it, and `hazel-cms.key`, readable by its own
user only.

## Back up

Back up the data directory: the database, `media/` and `hazel-cms.key`.

- **Database.** Copying a live SQLite file can catch it mid-write. Take a consistent copy with
  `sqlite3 data/hazel-cms.db ".backup 'backup/hazel-cms.db'"` (safe while the server runs), or stop
  the server first. For continuous backups to S3-compatible storage, run
  [Litestream](https://litestream.io) next to hazel-cms against `data/hazel-cms.db`.
- **Media.** Files are stored once each, by their SHA-256 (`media/ab/cd/<hash>`), and never
  changed, so an incremental copy (`rsync`, restic) is cheap. With S3 media, use the bucket's
  versioning or replication.
- **Secret key.** `hazel-cms.key` decrypts the webhook signing secrets. Keep it with your backups,
  but not inside a copy of the database you hand to anyone: that separation is its purpose. If
  it is lost, replace each webhook's secret in the admin.

To restore, put the files back and start the server.

## Size

Two CPU cores and 1 GB of memory were enough, in a test with synthetic pages, for a company wiki of 100,000 pages in
1,000 spaces: 300 requests a second (views, searches, saves), 1,000 open browser windows and 200 people typing in 100
pages at once. Plan about 100 KB of fast local disk per page with five versions, and more for uploaded files.

- **One server.** SQLite has one writer, and people who edit a page together meet in the memory of one process. A
  bigger wiki needs a bigger server; a second one next to it does not work.
- **No failover.** A restart is a short interruption: browsers connect again by themselves. If the server is lost,
  restore the backup or the Litestream replica on another one.

## Upgrade

Replace the binary (or pull the new image) and restart. Database migrations run on start, in
order, and are recorded in `hazel_migrations`; take a backup first. Downgrading after a
migration is not supported: restore the backup instead.

Some updates rebuild the search index (the changelog says so). The server answers only once that is done, which takes
a few minutes with many pages: give a health check that restarts the server enough time.

## Checks

- `GET /api/v1/openapi.json` answers 200 when the server is up (use it for a health check).
- `hazel-cms check-models --config …` checks model files before you deploy them.
- Logs go to stderr; `RUST_LOG=info,sqlx=warn` is the default level.
