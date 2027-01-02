# Wiki

The `pages` model is a wiki: a tree with Markdown bodies that link to each other. With
`personal: true` it is a private wiki for each person, and with `spaces: true` also one for each team
([Personal collections and shared spaces](spaces.md#personal-collections-and-shared-spaces)).

- **Links.** In Markdown, a link to another entry is `[text](entry:<id>~slug)`. Only the id
  counts; the slug after `~` is a readable hint that the CMS refreshes on every save. Editors can
  type `[[Page title]]`, `[[guides/setup]]` or `[[Page|label]]`: on save it becomes an id link
  (a title that matches two pages is a 422; one that matches none stays as typed). So renaming
  or moving a page never breaks a link to it.
- **Templates.** With `x-cms-templates: /templates` in the model, the pages directly below the page at that path are
  templates: a new page in the admin offers them under "Start from" and begins with a copy of the chosen one's
  fields and page type, but not its title and slug. Later changes to the template do not reach the copies. Templates are ordinary
  pages, so you write them in the same editor, and each space and each language has its own. Leave them unpublished, or
  sites show them like any other page.
- **Public URLs.** The public API rewrites `entry:` links to site URLs with the model's
  `x-cms-url` (`/wiki/{path}`; also `{id}` and `{slug}`), and links to missing or unpublished
  entries to `x-cms-missing-url` (e.g. `#missing`, for red links). Each entry also carries
  `links`: `{ "<id>": { "url", "title", "exists" } }`. `?links=raw` keeps the stored links.
- **Parsed Markdown.** Publishing parses each Markdown field into the tree sinter-markdown's
  `md.parse` makes (parsed in Rust; a shared corpus in CI keeps the two the same). `?md=tree`
  adds it as `md`, with links rewritten, so a site renders `<md-doc>` without parsing in the
  browser.
- **Backlinks** come from a links table kept on every save and publish (draft and published
  rows): `GET …/{id}/backlinks`, "Linked from" in the admin.
- **Search** uses SQLite FTS5 over the title, `x-cms-search` fields (a weight, or `true`) and
  Markdown text, with every query word quoted (user input is never FTS5 syntax). Set the mode for
  your language; changing it rebuilds the index at the next start:

  ```toml
  [cms.search]
  mode = "german"   # "default" (prefix match, accents folded), "trigram" (substrings), or a
                    # Snowball stemmer: arabic, danish, dutch, english, finnish, french, german, …
  ```

  For content in several languages, list them: `mode = ["german", "english"]` (in an environment variable
  `german, english`). A version of an entry in one of the [languages](languages.md) of the content is then searched by
  the rules of its own language: `de` or `de-AT` by those for German. That also goes for a language that is not in the
  list, and where there are no rules for one, as for Polish, words match as with `default`. Entries without a language,
  as in a wiki where people write German and English side by side, are found by the rules of every language in the list:
  "Haus" finds "Häuser", and "city" finds "cities".

- **Events.** A page that moves sends `move` with `path` and `old_path`. Events also carry
  `affected`: other entries whose rendered output changed (the pages below a moved page, and the
  entries linking to it), or `"all"` above 500.
- **Export.** `hazel-cms export --out dir` writes each published entry as Markdown with YAML front
  matter: `pages/guides/index.md` for a page with children, `pages/guides/setup.md` for one
  without (one with the slug `index` has a folder, too), `entry:` links as relative file links, and the media they use under `media/`, linked the same way. The
  front matter has a page's place among its siblings as `order`.
- **Import.** `hazel-cms import --from dir` reads an export back (into another instance, or after
  editing the files with scripts); `--collection pages` reads any folder of Markdown notes, such as
  an Obsidian vault, into one collection. Folders become the page tree (a folder without
  `index.md` gets a page of its own), `id`s are kept, and a file without one updates the page at
  its path. Relative links to imported files and `[[Page]]` links become `entry:` links,
  `![[image.png]]` embeds and relative images are uploaded as media, and front matter that is not
  a field is ignored with a note. A file that fails validation is skipped and listed; the others
  are imported. `--publish` publishes what the export had published (all, for files without
  `published_at`), `--dry-run` writes nothing. Importing the same files again changes nothing.
  In Rust: `cms.import(dir, &ImportOptions { .. })`.

## Export and import as a zip archive

`GET /admin/api/collections/{collection}/export` and `POST …/import` do the same over the admin API, for one collection or,
with `?space=`, for one space: a zip archive of the same files.

- Whoever reads a collection or a space can export what is published there. Importing takes who may create, change and
  publish its entries: an editor, or in a space its editors and owners.
- `import` takes a form with a `file` (up to 2 GB, 10,000 files, 2 MB per Markdown file): an archive that `export` made, or
  any folder of notes, zipped. With `?dry_run=true` it says what it would do and writes nothing; `?publish=true` publishes
  every entry it imports.
- The answer lists each entry with what became of it (`created`, `updated`, `unchanged`), the files that were `skipped`, and why.
- An entry that is replaced gets a new revision, so the one before can be restored.
- In a space, entries and files get new ids unless the space has them already, and links between them follow. So a wiki can be
  copied from one space to another.
- The archive is kept beside the database while it is read or written.
