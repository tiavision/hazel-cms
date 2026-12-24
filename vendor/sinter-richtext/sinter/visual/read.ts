// Markdown to the editor's document, from the tokens of sinter-markdown's parser: the ones a page's md.parse reads,
// so the editor and the page see the same text.
import { tokenize, type Token } from '@tiaforge-ui/sinter-markdown/parser';
import type { Mark, Node, Schema } from 'prosemirror-model';

/** thrown for what the document cannot hold: the block is then shown as its markdown */
export class Unsupported extends Error {}
const no = (what: string): never => { throw new Unsupported(what); };

const TASK = /^\[([ xX])\][ \t]+/;
/** what a text-like token adds to its run of text; null for any other (sinter-markdown's parse.ts) */
const textOf = (t: Token): string | null => (t.type === 'text' || t.type === 'text_special' ? t.content : t.type === 'softbreak' ? '\n' : null);

/** The blocks of `source`, as nodes of `s`. Throws Unsupported. */
export function readBlocks(s: Schema, source: string): Node[] {
  return blocks(s, tokenize(source));
}

function blocks(s: Schema, tokens: readonly Token[]): Node[] {
  type Box = { type: string; attrs: Record<string, unknown>; out: Node[] };
  const root: Box = { type: 'doc', attrs: {}, out: [] }, open = [root];
  const node = (type: string, attrs: Record<string, unknown> | null, content?: Node[]) => {
    const t = s.nodes[type] ?? no(type);
    const n = t.create(attrs, content);
    if (!t.validContent(n.content)) no(type);
    return n;
  };
  const add = (n: Node) => { open[open.length - 1]!.out.push(n); };
  const enter = (type: string, attrs: Record<string, unknown> = {}) => { open.push({ type, attrs, out: [] }); };
  const leave = () => {
    const b = open.pop()!;
    // an empty item, an empty quote: a paragraph to write in
    if (!b.out.length) b.out.push(node('paragraph', null));
    add(node(b.type, b.attrs, b.out));
  };
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i]!;
    switch (t.type) {
      case 'paragraph_open': {
        let kids = tokens[i + 1]!.children ?? [];
        const item = open[open.length - 1]!;
        if (!t.hidden && item.type === 'list_item') open[open.length - 2]!.attrs.tight = false;
        if (item.type === 'list_item' && !item.out.length) {
          let lead = '';
          for (const k of kids) { const v = textOf(k); if (v == null) break; lead += v; }
          const m = TASK.exec(lead);
          if (m) {
            item.attrs.checked = m[1] !== ' ';
            kids = without(kids, m[0].length);
          }
        }
        add(node('paragraph', null, inline(s, kids)));
        i += 2;
        break;
      }
      // a heading is one line: a line end in an underlined one is a space
      case 'heading_open': add(node('heading', { level: +t.tag.slice(1) }, inline(s, tokens[i + 1]!.children ?? [], true))); i += 2; break;
      case 'blockquote_open': enter('quote'); break;
      case 'bullet_list_open': enter('bullet_list', { tight: true }); break;
      case 'ordered_list_open': enter('ordered_list', { tight: true, start: +(t.attrGet('start') ?? 1) }); break;
      case 'list_item_open': enter('list_item', { checked: null }); break;
      case 'blockquote_close': case 'bullet_list_close': case 'ordered_list_close': case 'list_item_close': leave(); break;
      case 'hr': add(node('divider', null)); break;
      case 'code_block': add(code(s, node, t.content, '')); break;
      case 'fence': add(code(s, node, t.content, t.info.trim())); break;
      default: no(t.type);
    }
  }
  return root.out;
}

const code = (s: Schema, node: (type: string, attrs: Record<string, unknown>, content: Node[]) => Node, text: string, info: string) => {
  const v = text.replace(/\n$/, '');
  return node('code_block', { info }, v ? [s.text(v)] : []);
};

/** `tokens` without the first `n` characters of the text they start with */
function without(tokens: readonly Token[], n: number): Token[] {
  const out: Token[] = [];
  for (const t of tokens) {
    const v = n > 0 ? textOf(t) : null;
    if (v == null) { out.push(t); continue; }
    if (v.length > n) out.push(Object.assign(Object.create(Object.getPrototypeOf(t)), t, { type: 'text', content: v.slice(n) }));
    n -= v.length;
  }
  return out;
}

function inline(s: Schema, tokens: readonly Token[], oneLine = false): Node[] {
  const out: Node[] = [];
  let marks: readonly Mark[] = [];
  const mark = (name: string, attrs?: Record<string, unknown>) => (s.marks[name] ?? no(name)).create(attrs);
  const text = (v: string, m = marks) => { if (v) out.push(s.text(v, m)); };
  const open = (m: Mark) => { marks = m.addToSet(marks); };
  const close = (name: string) => { marks = marks.filter((m) => m.type.name !== name); };
  for (const t of tokens) {
    switch (t.type) {
      case 'text': case 'text_special': text(t.content); break;
      case 'softbreak': text(' ', oneLine ? marks : mark('wrap').addToSet(marks)); break;
      case 'hardbreak': out.push((oneLine ? no('a line break in a heading') : s.nodes.hard_break!).create(null, null, marks)); break;
      case 'strong_open': open(mark('bold')); break;
      case 'strong_close': close('bold'); break;
      case 'em_open': open(mark('italic')); break;
      case 'em_close': close('italic'); break;
      case 's_open': open(mark('strikethrough')); break;
      case 's_close': close('strikethrough'); break;
      case 'link_open': open(mark('link', { href: t.attrGet('href') ?? '', title: t.attrGet('title') || null })); break;
      case 'link_close': close('link'); break;
      case 'code_inline': text(t.content, mark('code').addToSet(marks)); break;
      case 'image': out.push((s.nodes.image ?? no('image')).create({ src: t.attrGet('src') ?? '', alt: plain(t.children), title: t.attrGet('title') || null }, null, marks)); break;
      case 'html_inline': out.push(s.nodes.raw!.create({ value: t.content }, null, marks)); break;
      default: no(t.type);
    }
  }
  return out;
}

const plain = (tokens: readonly Token[] | null): string => (tokens ?? []).map((t) => (t.type === 'image' ? plain(t.children) : t.type === 'softbreak' || t.type === 'hardbreak' ? '\n' : t.content)).join('');

/**
 * What tokens say, for comparing two sources: the same shape is the same page. A line's text is what is on each run
 * of it, in whatever order its marks were put around it (`**[a](b)**`, `[**a**](b)`).
 */
export function shape(tokens: readonly Token[]): string {
  const attrs = (t: Token) => ['href', 'src', 'title', 'start', 'style'].map((a) => t.attrGet(a));
  const line = (ts: readonly Token[]): unknown[] => {
    const out: Array<[string, string]> = [], open: string[] = [];
    const add = (v: string, what = '') => {
      const on = [what, ...[...open].sort()].join(), last = out[out.length - 1];
      if (last?.[1] === on && !what) last[0] += v; else out.push([v, on]);
    };
    for (const t of ts) {
      const v = textOf(t);
      if (v != null) { if (v) add(v); }
      else if (/_open$/.test(t.type)) open.push(JSON.stringify([t.type.slice(0, -5), attrs(t)]));
      else if (/_close$/.test(t.type)) open.pop();
      else add(t.type === 'image' ? JSON.stringify([plain(t.children), attrs(t)]) : t.content, t.type);
    }
    return out;
  };
  return JSON.stringify(tokens.map((t) => {
    // an indented code block and a fenced one are the same, closed or not
    const code = t.type === 'code_block' || t.type === 'fence';
    return [code ? 'code' : t.type, code ? '' : t.tag, code ? t.content.replace(/\n$/, '') : t.type === 'inline' ? '' : t.content, t.info.trim(), t.hidden, attrs(t), t.children && line(t.children)];
  }));
}
