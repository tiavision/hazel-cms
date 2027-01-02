# A website with hazel and sinter

Start here to build a website whose content people write in [hazel](https://github.com/tiavision/hazel-cms) and whose pages
are plain HTML, built with [sinter](https://github.com/tiaforge/sinter). It is a small site with a list of posts and a page for
each, made to be changed.

You click a content type together in hazel's admin. hazel describes its API itself (OpenAPI), and sinter reads that
description, so your pages are checked against your real fields. There is no client library to learn and no code to generate.

## Start

You need [Node.js](https://nodejs.org) 22 or newer and [Docker](https://docs.docker.com/get-docker/).

```sh
npx giget@latest gh:tiavision/hazel-cms/examples/starter my-site
cd my-site
npm install
npm run setup     # starts hazel in Docker and puts in three posts
npm run dev
```

- **http://localhost:5173** is your site.
- **http://localhost:5173/admin/** is hazel's admin. Press "This computer" to sign in; there is no password on your own computer.

Open both side by side, change a post and press "Publish": the site follows without a reload.

## Add your own content type

This takes a few minutes and shows how the two work together. Leave `npm run dev` running.

**1. Click it together.** In the admin, open *Content types* and press *New content type*. Name it `Projects`, add a field *Long text*
named `Summary` and a field *Date* named `Started on`, and press *Create content type*. Then choose *Projects* in the menu, and
create and publish an entry or two.

The terminal says `the content types changed: updated specs/hazel.json`. That file is hazel's description of its API, and it
knows your projects now.

**2. Make a page.** Save this as `projects.html`, beside `index.html`:

```html
<site-layout data-sn-path="/projects" data-sn-with="{ title: 'Projects' }">
  <sn-resource name="projects" src="/api/v1/projects?sort=-started_on" select="items" key="id"></sn-resource>

  <h1>Projects</h1>
  <ul data-tm-list>
    <template data-sn-for="p in projects">
      <li data-tm-layout="stack" data-tm-gap="xs">
        <strong data-sn-text="p.data.title"></strong>
        <span data-sn-text="p.data.summary"></span>
        <small data-tm-muted data-sn-text="date(p.data.started_on)"></small>
      </li>
    </template>
  </ul>
</site-layout>
```

Open http://localhost:5173/projects. For a link in the header, add `<a href="/projects">Projects</a>` in
`src/layouts/site-layout.html`.

**3. Get it wrong.** Write `p.data.titel` and run `npm run check`:

```
projects.html:8:38 error SN208 type-error: Property 'titel' does not exist on type 'ProjectsFields'. Did you mean 'title'?
```

The same happens when somebody removes or renames a field in the admin: the next check or build names every place that used it.
With [sinter's editor support](https://github.com/tiaforge/sinter/blob/main/docs/editors.md) you see it while you type.

## What is where

| | |
|---|---|
| `index.html`, `post.html` | The pages: the list of posts, and one post |
| `src/layouts/site-layout.html` | The header and footer of every page |
| `src/style.css` | The colours. [temper](https://github.com/tiaforge/temper) styles the HTML itself |
| `specs/hazel.json` | hazel's description of its API. `npm run dev` keeps it up to date; commit it, as builds read it |
| `vite.config.ts` | Connects the parts: the API, the picture sizes, the way to hazel during development |
| `content/` | The first posts and their content type, for `npm run setup`. Delete it, and `dev/setup.mjs`, when you no longer need them |
| `compose.yaml`, `dev/` | hazel on your own computer, with its sign-in |
| `models/` | Content types as files, if you want them in git ([more](models/README.md)) |

| | |
|---|---|
| `npm run check` | Checks the pages, the fields they use and the TypeScript |
| `npm run build` | Checks, and writes the finished site to `dist/` |
| `npm run cms:stop` | Stops hazel. `npm run setup` starts it again, with your content |
| `npm run cms:delete` | Deletes the local hazel **and everything written in it** |

## Put it online

The site is the files in `dist/`. Serve them and hazel under one address, for example with [Caddy](https://caddyserver.com):

```
example.com {
    @hazel path /api/* /media/* /img /admin /admin/* /auth/*
    handle @hazel {
        reverse_proxy 127.0.0.1:8080
    }
    handle {
        root * /srv/my-site/dist
        @post path /posts/*
        rewrite @post /post.html
        try_files {path} {path}.html
        file_server
    }
}
```

`dist/_redirects` lists the pages that need a line like `@post`, which are those with a `:name` in their `data-sn-path`.

1. **Run hazel** as its [deployment guide](https://github.com/tiavision/hazel-cms/blob/main/docs/deploy.md) says, with
   `public_url = "https://example.com"` and a real sign-in provider. Do not take `compose.yaml` and `dev/` along: they let
   everybody in.
2. **Bring your content types.** Choose "Download as model file" for each in the admin, and put the files into the models folder
   of the server.

The pages load their content in the visitor's browser, so a change shows at once and nothing has to be built again. A program that
runs no JavaScript, such as the preview of a link in a chat, sees the page without its content. If that matters to you, look at
[sinter's server layer](https://github.com/tiaforge/sinter/blob/main/docs/server.md), which puts the content into the page as it is sent.

## When something does not work

- **"port is already allocated"**: something else uses port 8080 or 8090. Stop it. Another port for hazel also works: change the first
  8080 in `compose.yaml` and the address in `dev/setup.mjs` and `vite.config.ts`. The ports 5173 and 8090 are part of the sign-in and
  stand in `dev/` as well.
- **"no answer from hazel"**: start it with `npm run setup`. `docker compose logs cms` shows what it says.
- **The admin signs you in at the wrong address**: open it at `http://localhost:5173/admin/`, not at `127.0.0.1` or port 8080.

## Read on

- [hazel's documentation](https://github.com/tiavision/hazel-cms#documentation): content types, languages, pictures, search, webhooks
- `npx sinter docs`: sinter's own reference, in the version you have installed
- [A wiki with both](https://github.com/tiavision/hazel-cms/tree/main/examples/site): nested pages, search and private pages
