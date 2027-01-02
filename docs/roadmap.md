# Roadmap

What may come next. There are no dates, and the order can change. What is already there is in the
[documentation](../README.md#documentation), what changed is in the [changelog](../CHANGELOG.md), and why things are built the way
they are is in the [design notes](design-notes.md).

Is something missing that you need? [Open an issue](https://github.com/tiavision/hazel-cms/issues) and say what you would use it for.

## Next

- **Reviews by AI agents.** [MCP](mcp.md) tools that read [comments](editing.md#comments) and leave some.
- **Suggested changes**, which a person accepts or turns down.
- **Comments in exports**, when asked for.

## Later

- **[Live editing](editing.md#editing-together) for the rest.** It is there for ordinary entries, but not yet for singletons and for entries with
  [content blocks](content-models.md). There, what others save is merged into the open form.
- **[Comments on a passage](editing.md#comments-on-a-passage) inside content blocks.** They work in all other texts.
- **Content blocks and page types on the Content types page** of the admin. Today they are changed through the API or in files.
- **Spaces:** public spaces, invitation links, public links that expire, links between spaces, webhooks for spaces.
- **Trash:** deleting a page together with its subpages, emptying the trash at once, a trash for files.
- **Templates** with the pages below them, and for collections that are not trees.

## Not planned

- **A page builder.** Content blocks are lists of typed items; how they look is up to your site.
- **Automation flows, dashboards and GraphQL.** Webhooks, events and the JSON API are there to build on.
- **HTML from the API.** It gives Markdown, or the parsed tree with `?md=tree`, and the site renders it.
- **Redirects between any two addresses.** hazel-cms remembers the [addresses a page had](api.md#old-addresses); the redirect is the site's job.
- **Postgres, until someone needs it.** SQLite keeps it at one binary and one file.
