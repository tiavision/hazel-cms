# Languages

Configure the content languages, the default first, and let a model opt in:

```toml
[cms]
locales = ["en", "de"]
```

```yaml
# models/docs.yaml
kind: tree
localized: true
x-cms-url: /{locale}/docs/{path}
fields:
  title: { type: string, required: true }
  owner: { type: string, x-cms-localized: false }   # the same in every language
```

Languages can also be added while the CMS runs, by admins and by API keys with `manage:models`:
`PUT /admin/api/locales` with `{ "locales": ["en", "de"] }`. They are kept in the database and come
after those of the config. The first language stays while a content type has a version per language,
and one that entries have versions in cannot be left out (409 `in_use`).

An entry keeps one id, and each language is a version of its own: its own draft, publish, slug
and history. The page tree is one for every language. German can be published while English is still a draft. Fields with
`x-cms-localized: false` are shared: a save writes them into every language's draft (as a new
revision there), and publishing one language puts them online in every language that is published. The
rest of the other languages' drafts stays where it is; one with nothing else to publish is up to date.

- Every entry route takes `?locale=de` (the default language without it). A version that does
  not exist yet is a 404 with `code: not_translated` and the languages it has;
  `POST …/entries/{id}/translations` with `{ "locale": "de", "from": "en" }` starts it as a copy.
  New entries are created in the `?locale=` language.
- The public API serves the published version in `?locale=`; `fallback=true` serves the default
  language where that one is not published, on single entries, lists and search. Responses carry
  `locale` and `locales` (the admin API: every language with its status).
- The tree is shared: parent and order belong to the entry, so moving a page in any language
  moves every language. Each language's path is built from its own slugs; an ancestor without a
  version in that language lends its default-language slug (`de/engineering/start` until
  Engineering has a German version, then `de/technik/start`). A page can be translated before
  its parent. The public path still changes only when that language is published.
- A page's type is shared too. Changing it in one language changes it in all of them: each other
  language drops the fields the new type lacks and gets the new type's fields it is missing
  copied from the save (as a new revision, "Type changed in the `de` version").
- `entry:` links resolve to the same language, then to the default one. Search looks in one
  language (`?locale=`), by its own rules with a list of languages as `search.mode`. With `fallback=true` it also finds entries
  that are missing in that language, in the default one; each result says its `locale`. Events and webhook payloads carry `locale`.
- Export writes `<locale>/<model>/…` with `locale` in the front matter; `hazel-cms import` reads
  that layout back, and `--locale de` sets the language of a folder without one. MCP tools take
  an optional `locale`.
- The admin shows a badge per language on the entry (click to switch), offers "Copy from …" for
  a missing language, and gives lists a language filter.

Turning `localized` on for a model with entries moves them to the default language, in a model file
at the next start, and for a [stored content type](content-models.md#content-types-in-the-admin-api) at once. Name its
shared fields in the same change: later a field can stop being shared, but not start. In a model file,
turning it off keeps the default language's versions (the others stay in the database, unused).
