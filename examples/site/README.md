# Example site: a wiki on hazel-cms

A small wiki built with [sinter](https://github.com/tiaforge/sinter) against hazel-cms's public
API. Its pages are checked at build time against the exported spec in `specs/public.json`, so a
model change that breaks a page fails `sinter check` instead of the live site.

- `/` shows the home page chosen in the `settings` singleton, or the top pages.
- `/wiki/<path>` shows a page of the `pages` tree by its path, up to four levels deep, with the
  breadcrumbs the API sends and a "Linked from" list (`/api/v1/pages/{id}/backlinks`).
- The body arrives already parsed (`?md=tree`): the CMS parses Markdown on publish, so the browser
  only renders the tree with sinter-markdown's `<md-doc>`. Links between pages arrive as site URLs
  (`x-cms-url: /wiki/{path}` in `models/pages.yaml`); links to pages that do not exist or are not
  published point at `#missing` (`x-cms-missing-url`) and show red.
- An address a page had before it was renamed or moved leads to its current one: the CMS returns the page with
  `moved_from`, and the site then goes to `/wiki/<current path>`. The same holds under `/my`.
- `/search?q=` searches published pages (`/api/v1/search`) and marks the matching words.
- `/my` and `/my/<path>` show the signed-in person their own private wiki, if the CMS has the
  personal collection in `models/notes.yaml` here (below).
- `/s/<id>` shows a page that somebody made public from their own wiki, to everyone.
- The page tree (`/api/v1/pages/tree`) and the open page reload when something is published,
  unpublished or deleted (server-sent events from `/api/v1/events`).

## Run it

```sh
# in the repository root: the CMS on :8080 with the repository's models
cargo run -p hazel-cms-server -- serve
# here
npm install
npm run dev                 # http://localhost:5173, with the CMS's paths forwarded to it
HAZEL_URL=http://127.0.0.1:9000 npm run dev   # another CMS
```

`npm run build` writes the site to `dist/`, with `_redirects` for the `/wiki/...` patterns. Serve
it behind the same host as the CMS, with its paths forwarded to it, e.g. with Caddy:

```
wiki.example.com {
    handle /api/* { reverse_proxy 127.0.0.1:8080 }
    handle /media/* { reverse_proxy 127.0.0.1:8080 }
    handle /img { reverse_proxy 127.0.0.1:8080 }       # image sizes
    handle /admin/* { reverse_proxy 127.0.0.1:8080 }   # the admin, and people's own wikis
    handle /auth/* { reverse_proxy 127.0.0.1:8080 }    # sign-in
    handle {
        root * /srv/wiki/dist
        @my path /my /my/*
        rewrite @my /my.html
        @shared path /s/*
        rewrite @shared /shared.html
        try_files {path} {path}.html /page.html
        file_server
    }
}
```

## Your own wiki

Copy `models/notes.yaml` from here into the CMS's models folder and restart it. Everyone who signs
in then has a private wiki, written in the admin ("Personal" in the rail) and shown by this site
under `/my` once a page is published; that keeps it private. Pages that were never published are listed
apart, with links to the editor, and a page whose draft has unpublished changes says so. The site asks the admin API with the reader's session cookie
(`/admin/api/collections/notes/by-path`), so it must be on the same host as the CMS. Signed out, the
page links to `/auth/login?return_to=…`, which comes back to it; with several login providers, add
`provider=<id>` to that link.

The model's `x-cms-share-url: /s/{id}` lets a person make single pages public with "Make public" in the admin.
The page then has a permanent address on this site, `/s/<id>`, which is listed nowhere. Visitors see the copy
that was last published, like the person themselves. Take the line out if people should not be able to do that.

These pages depend on a model that is not in the public spec, so the four requests are typed by hand
in `src/sinter.types.ts`.

## When the models change

```sh
cargo run -p hazel-cms-server -- openapi --public > examples/site/specs/public.json
npm run check
```

A test in the repository fails while the committed spec differs from the models.
