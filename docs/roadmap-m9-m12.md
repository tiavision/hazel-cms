# Milestones after the wiki (M9 to M12)

Added after M6. Order: M9 localization, M10 content blocks, M11 image sizes, M12 preview
and scheduling. Each ends, like the earlier ones, in something that runs and is tested.

## M9: Localization

Content in several languages per entry. Locales are configured (`[cms] locales = ["en", "de"]`, the
first is the default); a model opts in with `localized: true`, and a field can opt out with
`x-cms-localized: false` (shared by every language, e.g. a date or a cover image).

**Recommended shape: one variant per locale.** An entry keeps one id; each locale is its own variant
with its own draft, published copy, revisions, slug and tree path, so German can be published while
English is still a draft. Shared fields are written to every variant in the same transaction.
(The alternative, every localized field holding `{ "en": …, "de": … }` inside one record, is simpler
but publishes all languages together; it is the choice to make before M9 starts.)

- Storage: `locale` column on entries, revisions, events, links and the search index; unique slug and
  path per (collection, locale). Existing rows get the default locale in a migration.
- Public API: `?locale=de` (default: the default locale), `fallback=true` to serve the default
  locale where a translation is missing; responses carry `locale` and `locales` (the published ones).
- Admin: a locale switcher on the form, "translate from …" to start a variant from another, list
  filter and a per-locale status badge.
- Events, webhooks and `entry:` links carry the locale; a link resolves to the same locale, then
  to the default.

**What M7 and M8 leave room for now:** webhook payloads, the links table and the search index get a
`locale` field or column from the start (always the default until M9), so M9 changes no public
shape and needs no table rebuild beyond the entries' unique indexes.

## M10: Content blocks

Repeaters and page sections. A model declares block types; a field `type: array` with
`x-cms-blocks: [hero, text, gallery]` holds `[{ "type": "hero", … }, …]`, validated per type by
JSON Schema (`oneOf` on `type`). Blocks may hold every v1 widget (Markdown, media, relations), so
media usage, `entry:` links and search read inside blocks. Admin: add, reorder by drag and keyboard,
collapse, remove. Public API serves blocks as data; a site maps each `type` to a component
(sinter's `<sn-component use="…">`).

## M11: Image sizes and formats

Resized, responsive images on request, cached by hash.

- Endpoint shaped for sinter's `images.remote`:
  `/img?url={url}&w={w}&q={q}` and `&h={h}&fit=cover`. A site sets
  `sinter({ images: { remote: { url: 'https://cms.example.com/img?url={url}&w={w}&q={q}', cover: '…&h={h}&fit=cover…' } } })`
  and sinter's compiler, which already measures the layout and picks `srcset` widths and `sizes`,
  gets responsive CMS images with no sinter change. Only the CMS's own media URLs are accepted (no
  open proxy); widths are rounded to an allowed ladder to bound the cache.
- Format by `Accept` (AVIF, then WebP, else the original type), `Vary: Accept`, immutable caching.
- Reused from sinter (as settings, not code: sinter's pipeline is Node and sharp, the CMS is Rust):
  the width ladder (480, 960, 1440, 1920, 2560), the photo/graphic split (a PNG whose lossless WebP
  is over twice its AVIF is a photo), the encoder settings (AVIF quality 60 for photos with 4:2:0,
  70 with 4:4:4 for graphics; JPEG 82), the dominant color as a placeholder, and alpha detection.
  The CMS also stores dominant color and kind on upload, and the media API returns them.
- Encoder choice is part of M11: pure Rust (`image`, `fast_image_resize`, `ravif`) keeps the static
  musl build; libvips is faster but adds a C dependency. Variants are encoded once and kept in the
  blob store under the original's hash plus the settings.

## M12: Preview and scheduling

- Preview: a model sets `x-cms-preview-url: https://site.example.com/{path}?preview={token}`; the
  editor's Preview button opens it with a short-lived signed token that lets the public API serve
  that entry's draft (`?preview=<token>`, never cached, `Cache-Control: private, no-store`).
- Scheduling: "Publish at" and "Unpublish at" on the form; stored per entry (and locale); `cms.run()`
  publishes when due, as the scheduling user, with the usual events, webhooks and revisions. The
  list shows scheduled entries; changing the draft after scheduling asks whether to keep the
  schedule.
