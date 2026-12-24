# Vendored packages

Copied from their repositories, because what the admin needs of them is not on npm yet. `admin/package.json` names
the folders (`file:../vendor/…`), and `admin/.npmrc` has npm install them as it would the published packages: after a
change here, run `npm install` in `admin/` again.

- `sinter-richtext/`: `@tiaforge-ui/sinter-richtext` (the admin's Markdown editor) at commit 87616cd of
  [tiavision/sinter-richtext](https://github.com/tiavision/sinter-richtext), which is not on npm. Only the published
  files (`sinter/`, `README.md`, `LICENSE`) and a trimmed `package.json`. Once it is published, depend on the npm
  version in `admin/package.json` and delete this copy.
- `sinter-markdown/`: `@tiaforge-ui/sinter-markdown` at commit 8995aa5 of
  [sinter](https://github.com/tiaforge/sinter) (`packages/sinter-markdown`), one change after 0.25.0: the parser gives
  the lines of each block, which the editor needs. Once a sinter release has it, depend on that version and delete
  this copy.
