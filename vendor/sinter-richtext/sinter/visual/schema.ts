// The document <rt-visual> edits: ProseMirror's, which holds what markdown can say and write.ts can write back.
// Which formats it knows is the app's choice (`allow`): what is left out is shown as its markdown (read.ts), and
// a paste comes in without it.
import { Schema, type MarkSpec, type NodeSpec, type TagParseRule } from 'prosemirror-model';

/** What a text may be formatted with. */
export const FORMATS = ['heading', 'bold', 'italic', 'strikethrough', 'code', 'link', 'bulletList', 'orderedList', 'taskList', 'quote', 'codeBlock', 'divider', 'image'] as const;
export type RtFormat = (typeof FORMATS)[number];

// `origin`: the block of the opened text a top-level node was read from (document.ts); null for what is new
const origin = { origin: { default: null } };

const nodes: Record<string, NodeSpec> = {
  doc: { content: '(block | markdown)+' },
  paragraph: { group: 'block', content: 'inline*', attrs: origin, parseDOM: [{ tag: 'p' }], toDOM: () => ['p', 0] },
  heading: {
    group: 'block', content: '(text | image | raw)*', defining: true, attrs: { level: { default: 2 }, ...origin },
    parseDOM: [1, 2, 3, 4, 5, 6].map((level) => ({ tag: `h${level}`, attrs: { level } })),
    toDOM: (n) => [`h${n.attrs.level as number}`, 0],
  },
  quote: { group: 'block', content: 'block+', defining: true, attrs: origin, parseDOM: [{ tag: 'blockquote' }], toDOM: () => ['blockquote', 0] },
  code_block: {
    group: 'block', content: 'text*', marks: '', code: true, defining: true, attrs: { info: { default: '' }, ...origin },
    parseDOM: [{ tag: 'pre', preserveWhitespace: 'full' }],
    toDOM: () => ['pre', ['code', { spellcheck: 'false' }, 0]],
  },
  divider: { group: 'block', attrs: origin, parseDOM: [{ tag: 'hr' }], toDOM: () => ['hr'] },
  bullet_list: { group: 'block', content: 'list_item+', attrs: { tight: { default: true }, ...origin }, parseDOM: [{ tag: 'ul' }], toDOM: () => ['ul', 0] },
  ordered_list: {
    group: 'block', content: 'list_item+', attrs: { start: { default: 1 }, tight: { default: true }, ...origin },
    parseDOM: [{ tag: 'ol', getAttrs: (el) => ({ start: el.hasAttribute('start') ? Math.min(999999999, Math.max(0, +el.getAttribute('start')! || 0)) : 1 }) }],
    toDOM: (n) => ['ol', n.attrs.start === 1 ? {} : { start: String(n.attrs.start) }, 0],
  },
  // `checked`: a task's box; null for a plain item. The box itself is drawn by the item's view (rt-visual.ts)
  list_item: {
    content: 'block+', defining: true, attrs: { checked: { default: null } },
    parseDOM: [{ tag: 'li', getAttrs: (el) => ({ checked: el.dataset.checked === undefined ? null : el.dataset.checked === 'true' }) }],
    toDOM: (n) => ['li', n.attrs.checked === null ? {} : { 'data-checked': String(n.attrs.checked) }, 0],
  },
  // a block this editor does not show as it will look: its markdown, edited as text and saved as it is
  markdown: {
    content: 'text*', marks: '', code: true, defining: true, isolating: true, attrs: origin,
    parseDOM: [{ tag: 'pre[data-rt-markdown]', preserveWhitespace: 'full', priority: 60 }],
    toDOM: () => ['pre', { 'data-rt-markdown': '', spellcheck: 'false' }, 0],
  },
  text: { group: 'inline' },
  hard_break: { group: 'inline', inline: true, selectable: false, parseDOM: [{ tag: 'br' }], toDOM: () => ['br'], leafText: () => '\n' },
  image: {
    group: 'inline', inline: true, draggable: true, attrs: { src: {}, alt: { default: '' }, title: { default: null } },
    parseDOM: [{ tag: 'img[src]', getAttrs: (el) => {
      const src = el.getAttribute('src')!;
      return /^(?:data|blob|file|javascript):/i.test(src) ? false : { src, alt: el.getAttribute('alt') ?? '', title: el.getAttribute('title') };
    } }],
    toDOM: (n) => ['img', { src: n.attrs.src as string, alt: n.attrs.alt as string, ...(n.attrs.title ? { title: n.attrs.title as string } : {}) }],
  },
  // an HTML tag within a line, as it was written
  raw: { group: 'inline', inline: true, attrs: { value: {} }, parseDOM: [{ tag: 'code[data-rt-raw]', priority: 60, getAttrs: (el) => ({ value: el.textContent }) }], toDOM: (n) => ['code', { 'data-rt-raw': '' }, n.attrs.value as string], leafText: (n) => n.attrs.value as string },
};

/**
 * Pasted HTML with its `style` attributes under another name: a strict CSP (`style-src 'self'`) drops and reports
 * them, and Google Docs says what is bold in nothing else.
 */
export const pasted = (html: string): string => html.replace(/<[a-z][^<>]*>/gi, (tag) => tag.replace(/\sstyle\s*=/gi, ' data-rt-style='));
const styled = (what: RegExp): TagParseRule => ({ tag: '[data-rt-style]', consuming: false, getAttrs: (el) => (what.test(el.dataset.rtStyle!) ? null : false) });

const marks: Record<string, MarkSpec> = {
  // no `href` in the page's sense: a click puts the cursor in the link (the address is in `data-href`)
  link: {
    attrs: { href: {}, title: { default: null } }, inclusive: false,
    parseDOM: [
      { tag: 'a[data-href]', getAttrs: (el) => ({ href: el.dataset.href, title: el.getAttribute('title') }) },
      { tag: 'a[href]', getAttrs: (el) => (/^\s*(?:javascript|vbscript|data|file):/i.test(el.getAttribute('href')!) ? false : { href: el.getAttribute('href')!.trim(), title: el.getAttribute('title') }) },
    ],
    toDOM: (m) => ['a', { 'data-href': m.attrs.href as string, ...(m.attrs.title ? { title: m.attrs.title as string } : {}) }, 0],
  },
  bold: {
    parseDOM: [
      { tag: 'strong' },
      // Google Docs wraps what it copies in a <b> that isn't bold
      { tag: 'b', getAttrs: (el) => (/font-weight:\s*(?:normal|400)/.test(el.dataset.rtStyle ?? '') ? false : null) },
      styled(/font-weight:\s*(?:bold|[6-9]\d\d)/),
    ],
    toDOM: () => ['strong', 0],
  },
  italic: { parseDOM: [{ tag: 'em' }, { tag: 'i' }, styled(/font-style:\s*italic/)], toDOM: () => ['em', 0] },
  strikethrough: { parseDOM: [{ tag: 's' }, { tag: 'del' }, styled(/text-decoration[^;]*line-through/)], toDOM: () => ['s', 0] },
  code: { parseDOM: [{ tag: 'code' }], toDOM: () => ['code', { spellcheck: 'false' }, 0] },
  // a line that ends here in the source only: on the space that shows for it, so an edited paragraph keeps its lines
  wrap: { inclusive: false, toDOM: () => ['span', 0] },
};

const NEEDS: Record<string, RtFormat[]> = {
  heading: ['heading'], quote: ['quote'], code_block: ['codeBlock'], divider: ['divider'], bullet_list: ['bulletList', 'taskList'], ordered_list: ['orderedList'],
  list_item: ['bulletList', 'taskList', 'orderedList'], image: ['image'], link: ['link'], bold: ['bold'], italic: ['italic'], strikethrough: ['strikethrough'], code: ['code'],
};

/** The heading a new one of `level` becomes: the nearest of those the text may have. */
export const levelOf = (s: Schema, level: number): number => nearest((s.nodes.heading?.spec.levels as number[] | undefined) ?? [], level);
const nearest = (levels: readonly number[], n: number) => levels.reduce((a, b) => (Math.abs(b - n) < Math.abs(a - n) ? b : a), levels[0] ?? n);

const made = new Map<string, Schema>();
/** The schema with the formats of `allow` (all of them when it is not given), and headings made only of `levels`. */
export function schemaFor(allow?: readonly RtFormat[] | null, levels?: readonly number[] | null): Schema {
  const formats = FORMATS.filter((f) => !allow || allow.includes(f));
  const key = `${formats.join()} ${levels?.join() ?? ''}`;
  let s = made.get(key);
  if (!s) {
    const has = (name: string) => !NEEDS[name] || NEEDS[name].some((f) => formats.includes(f));
    const pick = <T>(all: Record<string, T>) => Object.fromEntries(Object.entries(all).filter(([name]) => has(name)));
    const kept = pick(nodes);
    if (kept.heading && levels?.length) {
      kept.heading = { ...kept.heading, levels, parseDOM: [1, 2, 3, 4, 5, 6].map((n) => ({ tag: `h${n}`, attrs: { level: nearest(levels, n) } })) };
    }
    if (kept.heading && !kept.image) kept.heading = { ...kept.heading, content: '(text | raw)*' };
    made.set(key, (s = new Schema({ nodes: kept, marks: pick(marks) })));
  }
  return s;
}
