# @tiavision/sinter-richtext

Two markdown editors for [sinter](https://github.com/tiaforge/sinter):

- **`<rt-visual>`** shows the finished text, for writers who should not have to know markdown. Bold is bold, a
  heading is large, a picture is there. A button switches to the markdown.
- **`<rt-editor>`** is the markdown in a `<textarea>`, with a toolbar, keys and a preview, for writers who know it.

The value of both is markdown, and what nobody touched is saved as it was written, to the character. The preview is
drawn by [sinter-markdown](https://github.com/tiaforge/sinter/tree/main/packages/sinter-markdown)'s `<md-doc>` with
the app's own fills, so it shows what the page will.

```html
<main data-sn-state="{ draft: '' }">
  <rt-visual data-sn-model="draft" data-sn-with="{ label: 'Text' }">
    <md-doc slot="preview" data-sn-with="{ doc: md.parse(draft) }"></md-doc>
  </rt-visual>
</main>
```

## Using it

```sh
npm install @tiavision/sinter-richtext @tiaforge-ui/sinter-markdown
```

```js
// vite.config.js: both packages are component libraries
sinter({ libraries: ['@tiaforge-ui/sinter-markdown', '@tiavision/sinter-richtext'] })
```

```ts
// src/sinter.helpers.ts: md.parse for the preview
export * as md from '@tiaforge-ui/sinter-markdown';
```

The editors need no helpers of their own. For `<rt-editor>` alone `sinter-markdown` is an optional peer: the preview is
a slot, so any display can fill it. `<rt-visual>` reads the text with sinter-markdown's parser and needs the version
that gives each block's lines (the first after 0.25.0).

A page that uses only `<rt-editor>` needs nothing of the visual one. But in an app where several pages use `<rt-visual>`,
sinter's build puts it in the `vendor` chunk that every page loads. A chunk of its own keeps it from the others:

```js
// vite.config.js, in `plugins` after sinter()
{
  name: 'editor-chunk',
  config: () => ({ build: { rollupOptions: { output: { codeSplitting: { groups: [{
    name: 'editor', priority: 5, includeDependenciesRecursively: false,
    test: /[\\/]node_modules[\\/](?:prosemirror-|orderedmap|w3c-keyname|rope-sequence|@tiaforge-ui[\\/]sinter-(?:markdown|richtext[\\/]sinter[\\/](?:components|visual)))/,
  }] } } } } }),
}
```

## `<rt-visual>`

| | |
| --- | --- |
| `value` / `change` | The markdown, bound with `data-sn-model`. A value set by the page replaces only the blocks that differ, so a cursor elsewhere in the text stays. |
| `label` | The accessible name of the text. Required. |
| `mode` / `mode` | `'visual'` (the default) or `'markdown'`: what it starts with. The event of the same name says what the writer switched to, for an app that remembers it. |
| `fixed` | No button for the markdown. |
| `allow` | The formats a text may have, of `heading`, `bold`, `italic`, `strikethrough`, `code`, `link`, `bulletList`, `orderedList`, `taskList`, `quote`, `codeBlock`, `divider`, `image` (the type `RtFormat`). Buttons, keys and pastes know no others. All of them without it. |
| `levels` | The headings a writer can make, such as `[2, 3]`: the ones offered, and what `# ` and a paste become. A text that has others keeps them. Without it 1 to 4 are offered. |
| `links` | Places a link can lead to (`{ value, label }[]`, the type `RtLink`), offered beside an address of one's own. |
| `complete` | Links lead to complete addresses only (`https:`, `mailto:`, `tel:`; `example.com` becomes `https://example.com`) or to one of `links`. |
| `layout`, `rows` | `<rt-editor>`'s, for the markdown. |
| `placeholder`, `required`, `disabled`, `maxlength`, `describedby`, `invalid` | As `<rt-editor>`'s. `maxlength` counts the markdown; past it a message says by how much, and nothing is cut. |
| slot `preview` | `<rt-editor>`'s, for the markdown. |
| slot `toolbar` | Replaces the buttons. An element with `data-rt-command="…"` runs that command and gets `aria-pressed`. A `<select data-rt-command="style">` with the values `p`, `1` to `6` and `code` says what the line is, and changes it. |

The commands are `bold`, `italic`, `strikethrough`, `code`, `link`, `bulletList`, `orderedList`, `taskList`, `quote`,
`codeBlock`, `divider` and `style`. The keys are Ctrl/⌘ with B, I, E (code), K (link), Z and Shift+Z or Y; Enter and Tab work in lists as
in `<rt-editor>`. Typing `# `, `- `, `1. `, `[ ] `, `> ` or three backticks at the start of a line makes what it says, and Backspace
at the start of the line takes it back. An address pasted over selected words links them.

Its look follows the page's font and colors. `--rt-link`, set on the page or around the editor, is the color of links in the
text (the browser's without it). The library's styles are in the layer `sinter-lib`: with a stylesheet that styles bare
elements in a layer of its own (temper), put that layer first (`@layer tm, sinter-lib;` before any other CSS).

### What is saved

- Each block of the text (a paragraph, a list, a table) keeps the markdown it came from. Only an edited one is written
  anew, in the markers it had; every other stays as it is, with the blank lines between them. Opening a text and
  leaving it changes nothing.
- A block is shown as it looks only when writing it and reading it back gives the same. One that would not come
  back (a table, HTML, a link to a definition elsewhere in the text) is shown as its markdown in a box, and edited there.
- `[[Page]]` and `![[file]]` are saved as they are typed, for apps that give them a meaning.
- Marks that overlap in a way markdown cannot say lose one of them, never a letter.

### Inserting from outside

A picker of the app's own (a page to link to, a file) puts markdown in at the cursor, in either editor:

```ts
import { insertMarkdown } from '@tiavision/sinter-richtext';
insertMarkdown(field, '![A boat](/media/boat.jpg)', { block: true }); // field: the editor, or an element around it
```

It returns `false` when there is no editor in `field`.

## `<rt-editor>`

```html
<rt-editor data-sn-model="draft" data-sn-with="{ label: 'Comment' }">
  <md-doc slot="preview" data-sn-with="{ doc: md.parse(draft) }"></md-doc>
</rt-editor>
```

### Props, events, slots

| | |
| --- | --- |
| `value` / `change` | The source. `data-sn-model="draft"` binds it, and every edit sends a `change`: typing, a button, a key, an undo. When the page sets the state (to clear it after sending, say), the textarea follows. |
| `label` | The accessible name of the textarea and the tabs. Required: the editor has no visible label of its own. |
| `layout` | `'tabs'` (the default): Write and Preview in one place. `'split'`: side by side, stacked when narrow, the preview live. The source grows with its text from `rows` lines up to most of the window's height; the preview scrolls in its own pane and follows the source. |
| `placeholder`, `rows` (default 8), `required`, `disabled`, `maxlength` | The textarea's own attributes. |
| `describedby`, `invalid` | The textarea's `aria-describedby` (the ids of the page's help and error text, space-separated) and `aria-invalid`, for a form field whose help and errors the page draws itself. |
| slot `preview` | What Preview shows. It is rendered only while it is shown, so with tabs the markdown is parsed when Preview opens, not on every keystroke. |
| slot `toolbar` | Replaces the buttons. Any element in it with `data-rt-command="…"` runs that command (below), with the same focus handling and undo as the built-in buttons. |

The source is a plain field with no `name`: a sinter form posts state (`data-sn-body="{ body: draft }"`),
not field names.

### Commands and keys

| Command (`data-rt-command`) | Button | Key | What it does |
| --- | --- | --- | --- |
| `bold`, `italic`, `strikethrough` | B, I, S | Ctrl/⌘+B, Ctrl/⌘+I | Toggles `**`, `_`, `~~` around the selection, without the spaces at its ends. With no selection it wraps the word under the cursor, or inserts an empty pair. Over several lines, each line is wrapped after its list marker or quote. |
| `code` | `</>` | Ctrl/⌘+E | Inline `` ` `` on one line of text. A fenced block over several lines or on a blank line, its fence longer than any backticks inside. |
| `link` | Link | Ctrl/⌘+K | `[selection](url)` with `url` selected to type over. A selected URL becomes the destination, with `text` selected. |
| `heading` (`h1`, `h2`, `h3`) | H | | Toggles `## ` (or that level) on the lines. |
| `quote` | “ | | Toggles `> ` on the lines. |
| `bulletList`, `orderedList`, `taskList` | •, 1., ☐ | | Toggles `- `, `1. ` (numbered per indentation), `- [ ] ` on the lines. A list of another kind is converted. |
| `codeBlock` | | | Fences the lines, or unfences them. |
| | | Enter | In a list item, starts the next one: the next number, or an unchecked box for a task. In an empty item, ends the list. In a quote, continues it; on an empty quoted line, ends it. |
| | | Tab, Shift+Tab | On list items: nests the item under the one before it, or moves it back out. Anywhere else Tab moves the focus as in any field. |
| | | Paste | A URL pasted over selected text links that text. |

Each command reaches the textarea as one edit through the browser's own `insertText`, so a single
Ctrl/⌘+Z undoes it, and the undo history mixes typing and commands correctly. The keys leave IME
composition alone. The commands are pure functions of `{ text, start, end }`, exported from the package
for an app's own scripts:

```ts
import { bold, type TextState } from '@tiavision/sinter-richtext';
bold({ text: 'a b c', start: 2, end: 3 }); // { text: 'a **b** c', start: 4, end: 5 }
```

### A comment form

```html
<form data-sn-state="{ body: '' }" data-sn-post="/api/comments" data-sn-body="{ body }" data-sn-then="body = ''">
  <rt-editor data-sn-model="body" data-sn-with="{ label: 'Comment', required: true, rows: 4 }">
    <span slot="toolbar">
      <button type="button" data-rt-command="bold" aria-label="Bold">B</button>
      <button type="button" data-rt-command="link" aria-label="Link">Link</button>
    </span>
    <md-doc slot="preview" data-sn-with="{ doc: md.parse(body, { headings: 'strong', images: 'link', html: 'text' }) }">
      <a slot="link" rel="nofollow ugc" data-sn-attr="{ href: $slot.node.url }"><slot></slot></a>
    </md-doc>
  </rt-editor>
  <button>Send</button>
</form>
```

The preview uses the same `md.parse` options and fills as the page that shows the comments, so the
preview and the published comment match.

## Which one

`<rt-editor>` is small and exact: the value is the text that was typed, and the browser handles the cursor, IME,
spellcheck, undo and accessibility as for any textarea. It suits comments, and people who write markdown.

`<rt-visual>` suits everyone else. It is built on [ProseMirror](https://prosemirror.net) and costs a page about
85 KB (gzip) more. Such an editor usually rewrites a whole text on the way back to markdown; this one keeps
the source of every block it did not change (above).

## The package

```
sinter/
  components/
    rt-editor.html/.ts   the textarea: markup, contract (props, events, slots), styles; keys, toolbar and pastes as commands
    rt-visual.html/.ts   the visual editor: its toolbar and link panel, around a ProseMirror view
  commands.ts            the commands on the markdown source: pure functions of the text and selection
  insert.ts              insertMarkdown, for either editor
  visual/
    schema.ts            what a text can hold, by the formats allowed
    document.ts          a markdown text as a document and back, each block with its source
    read.ts, write.ts    a block from markdown, and to markdown
    commands.ts          the buttons, keys and typing rules
    address.ts           the addresses a link takes
  index.ts               the entry: the commands and insertMarkdown
  sinter.types.ts        the components' types
fixtures/                pages using the editors: tabs, split, a form with its own toolbar, the visual editor
test/
  commands.test.ts       every command, on text written with its selection («»)
  visual.test.ts         reading, writing and saving, also with random texts and random edits
  check.test.ts          `sinter check` over the fixture pages: no error, no warning
  browser.test.ts        the fixtures built as an app, in Chromium under a strict CSP and Trusted Types
vendor/                  sinter-markdown ahead of its release, for development (vendor/README.md)
```

## Developing

```sh
npm ci
npx sinter check     # the fixture pages; also writes sinter/sinter.components.d.ts
npm run typecheck
npx playwright install chromium   # once, for the browser tests
npm test
```

`rolldown` is pinned to the version sinter's Vite uses, so that the two copies of Vite's types match
(`plugins: [sinter()]` in the browser test). To try an unreleased sinter, `npm install ../sinter` (a checkout
beside this folder, built) and put the version back before committing.

## Releasing

From GitHub: Actions → Release → Run workflow on `main`, with a version such as `0.2.0` (`0.2.0-rc.1` is a
pre-release, published under npm's `next` tag). The workflow (`.github/workflows/release.yml`) runs CI, commits
"Release v<version>" on `main` with the version in `package.json` and its lockfile, tags it, publishes to npm (with a
provenance statement only while the repository is public: npm makes none for a private one) and makes the GitHub
release. Pull `main` afterwards. When the publish fails after the tag was pushed
(npm refused it), run it again with the same version: it publishes the tagged commit.

It publishes through npm's trusted publishing (OIDC, no token stored in GitHub), which npm lets a package set up only
once the package exists. So the first version (`0.1.0`, already in `package.json`) is published by hand, once, by an
npm account that may publish to the `@tiavision` scope (the npm user tiavision, which publishes sinter-alloy):

```sh
git checkout main && git pull && npm ci && npx sinter check && npm test
npm login
npm publish --access public
git tag v0.1.0 && git push origin v0.1.0
```

then on npmjs.com, the package's Settings → Trusted publishing → GitHub Actions: organization `tiavision`, repository
`sinter-richtext`, workflow `release.yml`, environment `release`. Every later version goes through the workflow.

## License

MIT
