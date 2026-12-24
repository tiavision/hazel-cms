# Vendored packages

- `sinter-richtext/`: `@tiaforge-ui/sinter-richtext` (the admin's Markdown editor) at commit b05eb9c, copied from
  [tiavision/sinter-richtext](https://github.com/tiavision/sinter-richtext) because it is not on
  npm yet. Only the published files (`sinter/`, `README.md`, `LICENSE`) and a trimmed
  `package.json`. Once it is published, depend on the npm version in `admin/package.json` and
  delete this copy.
