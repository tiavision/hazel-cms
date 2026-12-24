# Deploying sintera

sintera is one static binary with the admin built in. It keeps everything in a data directory:
the SQLite database, uploaded media (unless they go to S3) and the key that encrypts webhook
secrets. A small VPS or a container is enough.

## Get it

- **Binary.** Each [release](https://github.com/tiavision/sintera/releases) has
  `sintera-<version>-x86_64-unknown-linux-musl.tar.gz` and the `aarch64` one, each with a
  `.sha256`. They are statically linked and run on any Linux.
- **Container.** `ghcr.io/tiavision/sintera:<version>` (also `:latest`), for amd64 and arm64.
  It runs as a non-root user (65532) with the data directory at `/data` and the example wiki
  models at `/models`.
- **From source.** `cargo build --release -p sintera-server` (Rust 1.94 or newer). For the static
  builds: `pip install ziglang cargo-zigbuild`, then
  `cargo zigbuild --release -p sintera-server --target x86_64-unknown-linux-musl`.

## Configure

Settings come from an optional TOML file (`sintera serve --config sintera.toml`; every key is in
[`sintera.example.toml`](../sintera.example.toml)) and from environment variables, which win:
`SINTERA_LISTEN`, and `SINTERA_CMS__` plus the key, with `__` between levels
(`SINTERA_CMS__PUBLIC_URL`, `SINTERA_CMS__AUTH__SESSION_IDLE_MINUTES`).

The settings a production server needs:

| Setting | Why |
|---|---|
| `listen` | `0.0.0.0:8080` in a container (the image sets it), `127.0.0.1:8080` behind a proxy on the same host. |
| `cms.public_url` | The origin people use, e.g. `https://cms.example.com`. Needed for the OIDC login and absolute URLs in the specs. |
| `cms.data_dir` | Where the database, media and `sintera.key` live (`/data` in the image). |
| `cms.models_dir` | Your model files (`/models` in the image: mount yours over it). |
| `[[cms.auth.providers]]` and `cms.auth.bootstrap_admins` | Sign-in for people (see the README). Without a provider, only API keys reach the admin API. |
| `cms.secret_key` | Optional. The webhook secret key as base64, e.g. from a secret store (`SINTERA_CMS__SECRET_KEY`). Otherwise it is the file `sintera.key` in the data directory. |
| `cms.media.s3` | Optional. Media in S3 or an S3-compatible store instead of `data_dir/media`. |

Secrets such as the OIDC client secret are best passed by environment
(`client_secret_env = "POCKET_ID_CLIENT_SECRET"`).

### Container

```sh
docker run -d --name sintera -p 8080:8080 \
  -v sintera-data:/data -v "$PWD/models:/models:ro" \
  -e SINTERA_CMS__PUBLIC_URL=https://cms.example.com \
  -e POCKET_ID_CLIENT_SECRET=… \
  -v "$PWD/sintera.toml:/etc/sintera.toml:ro" \
  ghcr.io/tiavision/sintera serve --config /etc/sintera.toml
```

A bind-mounted data directory must be writable by user 65532
(`chown 65532:65532 ./data`). The image has no shell; run commands with the binary itself:

```sh
docker exec sintera sintera api-key create --name ci --scope 'write:*'
```

### systemd

```ini
# /etc/systemd/system/sintera.service
[Unit]
Description=sintera CMS
After=network-online.target

[Service]
User=sintera
WorkingDirectory=/srv/sintera
ExecStart=/usr/local/bin/sintera serve --config /srv/sintera/sintera.toml
EnvironmentFile=-/srv/sintera/env
Restart=on-failure
# SIGTERM ends open event streams and lets requests finish.
TimeoutStopSec=30
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/srv/sintera/data

[Install]
WantedBy=multi-user.target
```

## Behind a reverse proxy

Terminate TLS at the proxy and forward to `listen`. The live-update streams
(`/api/v1/events`, `/admin/api/events`) are long-lived server-sent events: the proxy must not
buffer them. Caddy needs nothing extra:

```
cms.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

nginx:

```nginx
location / {
    proxy_pass http://127.0.0.1:8080;
    proxy_set_header Host $host;
    proxy_http_version 1.1;
    proxy_buffering off;          # event streams
    proxy_read_timeout 1h;
    client_max_body_size 25m;     # cms.media.max_size_mb plus the form around it
}
```

With a mount point (`cms.base_path = "/cms"`), forward that prefix unchanged.

sintera has no rate limits of its own. On a public address, limit requests per client at the
proxy, above all to `/auth/login` (each request stores a short-lived sign-in) and `/img` (each new
size is encoded once).

## File permissions

The database holds sessions and drafts. sintera creates it, and `sintera.key`, readable by its own
user only. A database made by an older build keeps its mode: `chmod 600 data/sintera.db*`.

## Back up

Back up the data directory: the database, `media/` and `sintera.key`.

- **Database.** Copying a live SQLite file can catch it mid-write. Take a consistent copy with
  `sqlite3 data/sintera.db ".backup 'backup/sintera.db'"` (safe while the server runs), or stop
  the server first. For continuous backups to S3-compatible storage, run
  [Litestream](https://litestream.io) next to sintera against `data/sintera.db`.
- **Media.** Files are stored once each, by their SHA-256 (`media/ab/cd/<hash>`), and never
  changed, so an incremental copy (`rsync`, restic) is cheap. With S3 media, use the bucket's
  versioning or replication.
- **Secret key.** `sintera.key` decrypts the webhook signing secrets. Keep it with your backups,
  but not inside a copy of the database you hand to anyone: that separation is its purpose. If
  it is lost, replace each webhook's secret in the admin.

To restore, put the files back and start the server.

## Upgrade

Replace the binary (or pull the new image) and restart. Database migrations run on start, in
order, and are recorded in `sintera_migrations`; take a backup first. Downgrading after a
migration is not supported: restore the backup instead.

## Checks

- `GET /api/v1/openapi.json` answers 200 when the server is up (use it for a health check).
- `sintera check-models --config …` checks model files before you deploy them.
- Logs go to stderr; `RUST_LOG=info,sqlx=warn` is the default level.
