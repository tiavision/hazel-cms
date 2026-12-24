# Example site: a wiki on sintera

A small wiki built with [sinter](https://github.com/tiaforge/sinter) against sintera's public
API. Its pages are checked at build time against the exported spec in `specs/public.json`, so a
model change that breaks a page fails `sinter check` instead of the live site.

- `/` shows the home page chosen in the `settings` singleton, or the top pages.
- `/wiki/<path>` shows a page of the `pages` tree by its path, up to four levels deep, with
  breadcrumbs and the Markdown body rendered by sinter-markdown.
- The page tree and the open page reload when something is published, unpublished or deleted
  (server-sent events from `/api/v1/events`).

## Run it

```sh
# in the repository root: the CMS on :8080 with the repository's models
cargo run -p sintera-server -- serve
# here
npm install
npm run dev                 # http://localhost:5173, /api and /media forwarded to the CMS
SINTERA_URL=http://127.0.0.1:9000 npm run dev   # another CMS
```

`npm run build` writes the site to `dist/`, with `_redirects` for the `/wiki/...` patterns. Serve
it behind the same host as the CMS, with `/api` and `/media` forwarded to it, e.g. with Caddy:

```
wiki.example.com {
    handle /api/* { reverse_proxy 127.0.0.1:8080 }
    handle /media/* { reverse_proxy 127.0.0.1:8080 }
    handle {
        root * /srv/wiki/dist
        try_files {path} {path}.html /page.html
        file_server
    }
}
```

## When the models change

```sh
cargo run -p sintera-server -- openapi --public > examples/site/specs/public.json
npm run check
```

A test in the repository fails while the committed spec differs from the models.
