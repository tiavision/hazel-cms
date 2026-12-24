// A markdown text as the editor's document, and back. What nobody touched is saved as it was written: each top-level
// block keeps its own markdown, and only an edited one is written anew. A block that would not come back the same is
// shown as its markdown.
import { tokenize } from '@tiaforge-ui/sinter-markdown/parser';
import type { Node, Schema } from 'prosemirror-model';
import { readBlocks, shape, Unsupported } from './read.js';
import { isList, styleOf, writeBlock, type Style } from './write.js';

/** A block of a text: its markdown, and the blank lines before it. */
interface Piece { gap: string; text: string; /** link definitions, which make no block */ definition: boolean }

/** An opened text's block, by its node's `origin`. */
interface Origin extends Piece { node: Node; /** the origin of the block before it, 0 for the first */ after: number }

const DEFAULT: Style = { bullet: '-', ordered: '.', italic: '*' };
/** Whether a block of quotes or lists has a definition in it, which its tokens do not show: a link to it, put before, is one. */
const defines = (text: string): boolean => [...text.matchAll(/\[([^\]]+)\]:/g)].some((m) => {
  const alone = `[${m[1]}]\n\n`;
  return shapes(alone)[0] !== shapes(alone + text)[0];
});

/** The top-level blocks of `source`, and what follows the last. */
export function split(source: string): { pieces: Piece[]; tail: string } {
  const lines = source.split('\n');
  const ranges: Array<[number, number, boolean]> = [];
  const own = tokenize(source);
  if (own.length && !own[0]!.lines) throw new Error('sinter-richtext: <rt-visual> needs a newer @tiaforge-ui/sinter-markdown, whose parser gives the lines of each block');
  const blank = (i: number) => !lines[i]!.trim();
  let at = 0;
  // lines no token is from: definitions
  const rest = (end: number) => {
    while (at < end) {
      if (blank(at)) { at++; continue; }
      const from = at;
      while (at < end && !blank(at)) at++;
      ranges.push([from, at, true]);
    }
  };
  for (const t of own) {
    if (!t.lines) continue;
    rest(t.lines[0]);
    let end = Math.min(t.lines[1], lines.length);
    while (end > t.lines[0] + 1 && blank(end - 1)) end--;
    ranges.push([t.lines[0], end, false]);
    at = end;
  }
  rest(lines.length);
  const pieces: Piece[] = [];
  let last = 0;
  for (const [from, to, definition] of ranges) {
    pieces.push({ gap: (pieces.length ? '\n' : '') + lines.slice(last, from).map((l) => l + '\n').join(''), text: lines.slice(from, to).join('\n'), definition });
    last = to;
  }
  const left = lines.slice(last);
  return { pieces, tail: pieces.length ? left.map((l) => '\n' + l).join('') : source };
}

/** The tokens of each top-level block, as they are in the whole text. */
function shapes(source: string): string[] {
  const out: string[] = [];
  const tokens = tokenize(source);
  for (let i = 0; i < tokens.length;) {
    let end = i + 1;
    while (end < tokens.length && !tokens[end]!.lines) end++;
    out.push(shape(tokens.slice(i, end)));
    i = end;
  }
  return out;
}

export class MarkdownText {
  readonly schema: Schema;
  #origins = new Map<number, Origin>();
  #next = 1;
  #tail = '';
  #crlf = false;
  #saved: { doc: Node; text: string } | null = null;

  constructor(schema: Schema) {
    this.schema = schema;
  }

  /** The document of `source`. */
  open(source: string): Node {
    this.#crlf = /\r\n/.test(source) && !/(?:^|[^\r])\n/.test(source);
    const { pieces, tail } = split(source.replace(/\r\n?/g, '\n'));
    this.#tail = tail;
    const whole = shapes(source);
    const nodes: Node[] = [];
    let k = 0, after = 0;
    for (const p of pieces) {
      const id = this.#next++;
      const n = this.#read(p, p.definition ? null : whole[k++]!);
      const node = n.type.create({ ...n.attrs, origin: id }, n.content);
      this.#origins.set(id, { ...p, node, after });
      nodes.push(node);
      after = id;
    }
    const doc = this.schema.nodes.doc!.create(null, nodes.length ? nodes : [this.schema.nodes.paragraph!.create()]);
    this.#saved = { doc, text: source };
    return doc;
  }

  /** A block as it looks, when it would come back as it is; else its markdown. */
  #read(p: Piece, whole: string | null): Node {
    const s = this.schema;
    if (whole !== null && !defines(p.text)) {
      try {
        // a link to a definition elsewhere in the text is one only there
        if (shape(tokenize(p.text)) === whole) {
          const [n, ...more] = readBlocks(s, p.text);
          if (n && !more.length && shape(tokenize(writeBlock(n, { style: styleOf(p.text) }))) === whole) return n;
        }
      } catch (e) {
        if (!(e instanceof Unsupported)) throw e;
      }
    }
    return s.nodes.markdown!.create(null, p.text ? [s.text(p.text)] : []);
  }

  /** The markdown of `doc`: this text's, edited. */
  save(doc: Node): string {
    if (this.#saved?.doc === doc) return this.#saved.text;
    const nodes: Node[] = [];
    doc.forEach((n) => { nodes.push(n); });
    const definitions = nodes.filter((n) => n.type.name === 'markdown').map((n) => n.textContent).filter((t) => /^ {0,3}\[[^\]]+\]:/m.test(t)).flatMap((t) => split(t).pieces.filter((x) => x.definition).map((x) => x.text)).join('\n\n');
    const from = (n: Node) => this.#origins.get(n.attrs.origin as number);
    interface Out { gap: string; text: string; node: Node; anew: boolean; style: Style }
    const out: Out[] = [];
    let before = 0;
    for (const n of nodes) {
      const o = from(n), style = o ? styleOf(o.text) : DEFAULT;
      const kept = !!o && n.eq(o.node);
      const text = kept ? o.text : writeBlock(n, { style, definitions });
      if (!text) continue;
      // the blank lines that were between the two, where both are still neighbors
      out.push({ gap: o && o.after === before ? o.gap : out.length ? '\n\n' : '', text, node: n, anew: !kept, style });
      before = (n.attrs.origin as number | null) ?? -1;
    }
    const write = (p: Out, style = p.style) => { p.text = writeBlock(p.node, { style, definitions }); p.anew = true; };
    // two lists of a kind in a row would be one: the second gets another marker
    const markOf = (p: Out | undefined, end: boolean): string => {
      if (!p || !(isList(p.node) || p.node.type.name === 'markdown')) return '';
      return /^ {0,3}(?:([-*+])|\d+([.)]))(?=\s|$)/.exec(split(p.text).pieces.at(end ? -1 : 0)?.text ?? '')?.slice(1).join('') ?? '';
    };
    const turned = (p: Out, taken: string[]) => {
      const free = (all: string[], own: string) => (taken.includes(own) ? all.find((m) => !taken.includes(m)) ?? own : own);
      write(p, { ...p.style, bullet: free(['-', '*', '+'], p.style.bullet) as Style['bullet'], ordered: free(['.', ')'], p.style.ordered) as Style['ordered'] });
    };
    for (let i = 1; i < out.length; i++) {
      const a = out[i - 1]!, b = out[i]!;
      const mark = markOf(a, true);
      if (!mark || mark !== markOf(b, false) || (from(b.node)?.after === a.node.attrs.origin && !a.anew && !b.anew)) continue;
      // what is shown as markdown stays as it is
      if (isList(b.node)) turned(b, [mark]);
      else if (isList(a.node)) turned(a, [mark, markOf(out[i - 2], true)]);
    }
    const join = () => out.map((p) => p.gap + p.text).join('');
    let text = join();
    // the blocks have to be the ones on the screen: where two would run together, they are written anew, a blank line between
    for (let tries = 0; tries <= out.length; tries++) {
      const want = out.flatMap((p, i) => split(p.text).pieces.map((x) => ({ text: x.text, i })));
      const got = split(text).pieces;
      const at = want.findIndex((w, k) => got[k]?.text !== w.text);
      if (at < 0 && got.length === want.length) break;
      const i = at < 0 ? out.length - 1 : want[at]!.i;
      const pair = [out[i - 1], out[i], out[i + 1]].filter((p): p is Out => !!p);
      let changed = false;
      for (const p of pair) {
        if (p !== out[0] && p.gap.length < 2) { p.gap = '\n\n'; changed = true; }
        if (!p.anew && p.node.type.name !== 'markdown') { write(p); changed = true; }
      }
      if (!changed) break;
      text = join();
    }
    text += out.length ? this.#tail || '' : '';
    if (this.#crlf) text = text.replace(/\n/g, '\r\n');
    this.#saved = { doc, text };
    return text;
  }

  /**
   * `value`, set from outside, as a change of `doc`: the blocks between `from` and `to` (positions in `doc`) are now
   * `nodes`. The blocks before and after stay as they are, and with them a cursor in them. null when nothing differs.
   */
  update(doc: Node, value: string): { from: number; to: number; nodes: Node[] } | null {
    const old: Node[] = [], texts: string[] = [];
    doc.forEach((n) => {
      const o = this.#origins.get(n.attrs.origin as number);
      old.push(n);
      texts.push(o && n.eq(o.node) ? o.text : '');
    });
    const next = this.open(value);
    const fresh: Node[] = [];
    next.forEach((n) => { fresh.push(n); });
    const text = (n: Node) => this.#origins.get(n.attrs.origin as number)?.text ?? '';
    // a block is the same when its markdown is, and it is shown the same way
    const same = (i: number, k: number) => {
      const a = old[i]!, b = fresh[k]!;
      return (texts[i] && texts[i] === text(b) && a.type === b.type) || (!texts[i] && a.type === b.type && a.type.create({ ...a.attrs, origin: null }, a.content).eq(b.type.create({ ...b.attrs, origin: null }, b.content)));
    };
    let head = 0;
    while (head < old.length && head < fresh.length && same(head, head)) head++;
    let foot = 0;
    while (foot < old.length - head && foot < fresh.length - head && same(old.length - 1 - foot, fresh.length - 1 - foot)) foot++;
    // the blocks that stay now stand for the new text's
    const adopt = (a: Node, b: Node) => {
      const o = this.#origins.get(b.attrs.origin as number)!;
      const id = a.attrs.origin as number | null;
      renamed.set(b.attrs.origin as number, id ?? -1);
      if (id !== null && o) this.#origins.set(id, { ...o, node: a });
    };
    const renamed = new Map<number, number>();
    for (let i = 0; i < head; i++) adopt(old[i]!, fresh[i]!);
    for (let i = 1; i <= foot; i++) adopt(old[old.length - i]!, fresh[fresh.length - i]!);
    for (const n of [...old, ...fresh]) {
      const o = this.#origins.get(n.attrs.origin as number);
      if (o && renamed.has(o.after)) o.after = renamed.get(o.after)!;
    }
    this.#saved = null;
    let from = 0;
    for (let i = 0; i < head; i++) from += old[i]!.nodeSize;
    let to = doc.content.size;
    for (let i = 1; i <= foot; i++) to -= old[old.length - i]!.nodeSize;
    const nodes = fresh.slice(head, fresh.length - foot);
    return from === to && !nodes.length ? null : { from, to, nodes };
  }

  /** Whether `doc` is `source` now (after update()). */
  is(doc: Node, source: string): void {
    this.#saved = { doc, text: source };
  }
}
