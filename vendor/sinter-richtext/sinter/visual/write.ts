// The editor's document back to markdown. What is written is read again and compared: a line of text is tried in
// its plainest form first, then with more of it escaped, until it reads back as what is on the screen.
import type { Mark, Node, Schema } from 'prosemirror-model';
import { readBlocks, Unsupported } from './read.js';

/** How a text is written, taken from the block as it was. */
export interface Style {
  /** the marker of bullet lists */
  bullet: '-' | '*' | '+';
  /** the delimiter after a number */
  ordered: '.' | ')';
  /** around italics */
  italic: '*' | '_';
}
export const styleOf = (source: string): Style => ({
  bullet: (/^[ >\t]*([-*+])[ \t]/m.exec(source)?.[1] ?? '-') as Style['bullet'],
  ordered: (/^[ >\t]*\d{1,9}([.)])[ \t]/m.exec(source)?.[1] ?? '.') as Style['ordered'],
  italic: /(?:^|[\s(*~])_[^\s_]/.test(source) && !/(?:^|[\s(_~])\*[^\s*]/.test(source) ? '_' : '*',
});

export interface WriteOptions { style: Style; /** the text's link definitions, which could make a link of `[words]` */ definitions?: string }

/** The markdown of one top-level block; '' for an empty paragraph. */
export function writeBlock(node: Node, options: WriteOptions): string {
  return block(node, options, false);
}

function block(n: Node, o: WriteOptions, nested: boolean): string {
  switch (n.type.name) {
    case 'markdown': return n.textContent.replace(/^(?:[ \t]*\n)+/, '').trimEnd();
    case 'paragraph': return inline(n, o);
    case 'heading': return `${'#'.repeat(n.attrs.level as number)} ${inline(n, o)}`.trimEnd();
    // `---` first in an item would be a divider with its marker
    case 'divider': return nested ? '___' : '---';
    case 'code_block': {
      const text = n.textContent, info = (n.attrs.info as string).replace(/\\(?=[!-/:-@[-`{-~])|&(?=#|\w)/g, '\\$&');
      const mark = info.includes('`') ? '~' : '`';
      const longest = Math.max(2, ...[...text.matchAll(mark === '`' ? /^[ \t]*(`{3,})/gm : /^[ \t]*(~{3,})/gm)].map((m) => m[1]!.length));
      const fence = mark.repeat(longest + 1);
      return `${fence}${info}\n${text ? text + '\n' : ''}${fence}`;
    }
    case 'quote': return children(n, o, false).split('\n').map((l) => (l ? '> ' + l : '>')).join('\n');
    default: return list(n, o, o.style);
  }
}

/** The blocks in a quote or an item, separated by a blank line, or by none where a tight list needs none. */
function children(n: Node, o: WriteOptions, tight: boolean): string {
  let out = '', before: Node | null = null, style = o.style;
  n.forEach((c) => {
    if (c.type.name === 'paragraph' && n.childCount > 1 && !inline(c, o)) return;
    // two lists in a row are one, unless their markers differ
    style = before && before.type === c.type ? other(style) : o.style;
    const text = isList(c) ? list(c, o, style) : block(c, o, true);
    if (before) out += tight && interrupts(before, c) ? '\n' : '\n\n';
    out += text;
    before = c;
  });
  return out;
}

export const isList = (n: Node): boolean => n.type.name === 'bullet_list' || n.type.name === 'ordered_list';
export const other = (s: Style): Style => ({ ...s, bullet: s.bullet === '-' ? '*' : '-', ordered: s.ordered === '.' ? ')' : '.' });

/** The first block of an item that is saved: empty paragraphs aren't. */
export const firstOf = (item: Node): Node | undefined => item.children.find((c) => c.type.name !== 'paragraph' || c.textContent.trim() || c.content.content.some((k) => !k.isText && k.type.name !== 'hard_break'));

/** whether `b` starts a block of its own on the line after `a` */
const interrupts = (a: Node, b: Node) =>
  b.type.name !== 'paragraph' && !isList(a) && a.type.name !== 'quote'
  && !(isList(b) && a.type.name === 'paragraph' && ((b.type.name === 'ordered_list' && b.attrs.start !== 1) || !b.firstChild!.textContent.trim()));

function list(n: Node, o: WriteOptions, style: Style): string {
  const items: string[] = [];
  n.forEach((item, _, i) => {
    const marker = n.type.name === 'bullet_list' ? style.bullet : `${Math.min(999999999, (n.attrs.start as number) + i)}${style.ordered}`;
    const pad = ' '.repeat(marker.length + 1);
    // a box needs text after it
    const box = item.attrs.checked === null || firstOf(item)?.type.name !== 'paragraph' ? '' : item.attrs.checked ? '[x] ' : '[ ] ';
    const text = box + children(item, { ...o, style }, n.attrs.tight as boolean);
    items.push(`${marker} ${text.split('\n').map((l, k) => (k && l ? pad + l : l)).join('\n')}`.trimEnd());
  });
  return items.join(n.attrs.tight ? '\n' : '\n\n');
}

// Text -------------------------------------------------------------------------------------------------------------

/** How much is escaped, and how marks are written. */
interface Way { full: boolean; /** letters beside a mark as entities */ guard: boolean; italic: '*' | '_' }

/** The text of a paragraph or a heading. */
function inline(n: Node, o: WriteOptions): string {
  const kept = cache.get(n);
  const key = o.style.italic + (o.definitions ?? '');
  if (kept?.key === key) return kept.text;
  const own = o.style.italic, swap = own === '*' ? '_' : '*';
  const want = JSON.stringify(canon(n));
  const heading = n.type.name === 'heading';
  let text: string | undefined;
  for (const way of [
    { full: false, guard: false, italic: own }, { full: false, guard: false, italic: swap }, { full: false, guard: true, italic: own }, { full: true, guard: false, italic: own },
    { full: true, guard: false, italic: swap }, { full: true, guard: true, italic: own }, { full: true, guard: true, italic: swap },
  ] satisfies Way[]) {
    const t = spans(n, way);
    if (reads(n.type.schema, heading ? `# ${t}` : t, o.definitions) === want) { text = t; break; }
  }
  // nothing says it exactly (marks that begin and end in each other's middle): every word, with fewer marks
  for (const without of [['strikethrough'], ['italic'], ['italic', 'strikethrough'], ['bold', 'italic', 'strikethrough']]) {
    if (text !== undefined) break;
    const fewer = JSON.stringify(canon(n, without));
    for (const italic of [own, swap] as const) {
      const t = spans(n, { full: true, guard: true, italic }, without);
      if (reads(n.type.schema, heading ? `# ${t}` : t, o.definitions) === fewer) { text = t; break; }
    }
  }
  text ??= spans(n, { full: true, guard: true, italic: own }, ['bold', 'italic', 'strikethrough']);
  cache.set(n, { key, text });
  return text;
}
const cache = new WeakMap<Node, { key: string; text: string }>();

function reads(s: Schema, text: string, definitions = ''): string {
  if (!text || text === '# ') return '[]';
  try {
    const [n, ...more] = readBlocks(s, definitions ? `${text}\n\n${definitions}` : text);
    return !n || more.length || !n.isTextblock || (n.type.name === 'heading') !== text.startsWith('# ') ? '' : JSON.stringify(canon(n));
  } catch (e) {
    if (e instanceof Unsupported) return '';
    throw e;
  }
}

const isSpace = (c: string | undefined) => c === undefined || /\s/.test(c);

/**
 * The text and marks of a line as markdown can say them, to compare: no spaces at the ends or around a line's end,
 * no marks on a space (`**a** **b**` and `**a b**` look the same), and no link on an address that makes its own.
 */
export function canon(n: Node, without: readonly string[] = []): unknown[] {
  type Piece = { v: string; m: string };
  const out: Piece[] = [];
  const kids: Node[] = [];
  n.forEach((c) => { kids.push(c); });
  /** the whole text a link is on */
  const linked = (i: number, m: Mark) => {
    let a = i, b = i;
    while (a > 0 && m.isInSet(kids[a - 1]!.marks)) a--;
    while (b < kids.length - 1 && m.isInSet(kids[b + 1]!.marks)) b++;
    return kids.slice(a, b + 1).map((c) => (c.isText && !c.marks.some((x) => x.type.name === 'code') ? c.text! : ' ')).join('');
  };
  kids.forEach((c, i) => {
    const names = c.marks.filter((m) => m.type.name !== 'wrap' && !without.includes(m.type.name) && !(m.type.name === 'link' && isBare(m, linked(i, m)))).map((m) => (m.type.name === 'link' ? `link ${m.attrs.href} ${m.attrs.title ?? ''}` : m.type.name)).sort();
    const code = names.includes('code');
    const wrap = !code && n.type.name !== 'heading' && c.marks.some((m) => m.type.name === 'wrap');
    if (c.isText) for (const ch of c.text!) out.push(!code && /[ \t\n]/.test(ch) ? { v: wrap ? '\n' : ' ', m: '' } : { v: ch, m: names.join() });
    else out.push({ v: c.type.name === 'hard_break' ? '\r' : JSON.stringify([c.type.name, c.attrs]), m: c.type.name === 'hard_break' ? '' : names.join() });
  });
  const line = (p: Piece | undefined) => !p || (!p.m && (p.v === '\n' || p.v === '\r'));
  const trimmed = out.filter((p, i) => {
    if (p.m || p.v !== ' ') return true;
    let a = i, b = i;
    while (!out[a]?.m && out[a]?.v === ' ') a--;
    while (!out[b]?.m && out[b]?.v === ' ') b++;
    return !line(out[a]) && !line(out[b]);
  });
  // a line's end where there is nothing before or after it is none
  while (trimmed.length && line(trimmed[0])) trimmed.shift();
  while (trimmed.length && line(trimmed[trimmed.length - 1])) trimmed.pop();
  const runs: Piece[] = [];
  for (const [i, p] of trimmed.entries()) {
    // beside a break, or another line's end, a line's end is no more
    if (!p.m && p.v === '\n' && (line(trimmed[i - 1]) || (!trimmed[i + 1]?.m && trimmed[i + 1]?.v === '\r'))) continue;
    const last = runs[runs.length - 1];
    if (last && last.m === p.m) last.v += p.v; else runs.push({ ...p });
  }
  return runs.map((r) => [r.v, r.m]);
}

interface Leaf { text: string; node: Node | null; marks: Mark[]; code: boolean }

/** The leaves of a line, with no marks on the spaces at their ends, and no spaces around a line's end. */
function leavesOf(n: Node, without: readonly string[]): Leaf[] {
  const out: Leaf[] = [];
  n.forEach((c) => {
    // a heading is one line
    const wrap = n.type.name !== 'heading' && c.marks.some((m) => m.type.name === 'wrap');
    const code = c.marks.some((m) => m.type.name === 'code');
    const marks = c.marks.filter((m) => m.type.name !== 'wrap' && m.type.name !== 'code' && !without.includes(m.type.name));
    if (!c.isText) out.push({ text: c.type.name === 'hard_break' ? '\r' : '', node: c.type.name === 'hard_break' ? null : c, marks: c.type.name === 'hard_break' ? [] : marks, code: false });
    else if (code) {
      const last = out[out.length - 1];
      if (last?.code && last.marks.length === marks.length && marks.every((m) => m.isInSet(last.marks))) last.text += c.text!.replace(/\n/g, ' ');
      else out.push({ text: c.text!.replace(/\n/g, ' '), node: null, marks, code: true });
    }
    else for (const t of c.text!.replace(/[\t\n]/g, ' ').split(/( +)/)) if (t) out.push({ text: wrap && t[0] === ' ' ? '\n' : t, node: null, marks, code: false });
  });
  // a line's end takes the spaces around it; those at the ends go
  const blank = (l: Leaf | undefined) => !!l && !l.code && !l.node && /^[ \n\r]+$/.test(l.text);
  const lines: Leaf[] = [];
  for (const l of out) {
    const last = lines[lines.length - 1];
    if (blank(l) && l.text !== '\r' && (!last || last.text === '\r' && !last.code || last.text === '\n' && !last.code)) continue;
    if (blank(l) && l.text !== '\r' && l.text !== '\n' && blank(last)) { last!.text += l.text; continue; }
    while ((l.text === '\n' || l.text === '\r') && !l.code && lines.length && blank(lines[lines.length - 1]) && lines[lines.length - 1]!.text !== '\r') lines.pop();
    if (l.text === '\r' && !l.code && !lines.length) continue;
    lines.push({ ...l });
  }
  while (blank(lines[lines.length - 1])) lines.pop();
  // a space keeps only the marks that go on after it
  lines.forEach((l, i) => {
    if (!blank(l)) return;
    let b = i + 1;
    while (blank(lines[b])) b++;
    let a = i - 1;
    while (blank(lines[a])) a--;
    const next = lines[b], prev = lines[a];
    l.marks = prev && next ? prev.marks.filter((m) => m.isInSet(next.marks)) : [];
  });
  return lines;
}

const TIE: Record<string, number> = { link: 0, bold: 1, italic: 2, strikethrough: 3 };

function spans(n: Node, way: Way, without: readonly string[] = []): string {
  const leaves = leavesOf(n, without);
  let out = '';
  /** the marks that are open, outermost first */
  let open: Mark[] = [];
  const delim = (m: Mark) => (m.type.name === 'bold' ? '**' : m.type.name === 'italic' ? way.italic : '~~');
  /** the plain text just written, whose last letter a mark may have to be guarded from */
  let plain = false;
  const guardLast = () => {
    const c = [...out].pop();
    if (way.guard && plain && c && /[\p{L}\p{N}]/u.test(c)) out = out.slice(0, -c.length) + `&#${c.codePointAt(0)};`;
  };
  let guardNext = false;
  const close = (m: Mark) => {
    out += m.type.name === 'link' ? `](${destination(m.attrs.href as string)}${title(m.attrs.title as string | null)})` : delim(m);
    if (m.type.name !== 'link') guardNext = true;
    plain = false;
  };
  const inLink = () => open.some((m) => m.type.name === 'link');
  for (let i = 0; i < leaves.length; i++) {
    const l = leaves[i]!;
    // close what does not go on, and what was opened inside it
    let keep = 0;
    while (keep < open.length && open[keep]!.isInSet(l.marks)) keep++;
    while (open.length > keep) close(open.pop()!);
    // open the rest: the one that lasts longest first
    const lasts = (m: Mark) => { let k = i; while (k < leaves.length && m.isInSet(leaves[k]!.marks)) k++; return k; };
    const add = l.marks.filter((m) => !m.isInSet(open)).sort((a, b) => lasts(b) - lasts(a) || TIE[a.type.name]! - TIE[b.type.name]!);
    // a link inside a mark cannot hold one that is open around it: links are closed and opened again by the loop above
    // (an address that makes its own link needs none)
    const own = way.full ? undefined : add.find((m) => m.type.name === 'link');
    const auto = own ? bareLink(own, leaves, i) : 0;
    if (auto) {
      for (let k = i; k < i + auto; k++) leaves[k]!.marks = leaves[k]!.marks.filter((m) => m !== own);
      add.splice(add.indexOf(own!), 1);
    }
    for (const m of add) {
      if (m.type.name !== 'link') guardLast();
      out += m.type.name === 'link' ? '[' : delim(m);
      plain = false;
      guardNext = false;
      open.push(m);
    }
    if (l.node) {
      const a = l.node.attrs;
      if (l.node.type.name === 'raw') out += a.value as string;
      else {
        out += `![${escape(a.alt as string, { ...way, full: true }, '', '', true).replace(/\n/g, ' ')}](${destination(a.src as string)}${title(a.title as string | null)})`;
      }
      plain = false;
    } else if (l.code) {
      const longest = Math.max(0, ...[...l.text.matchAll(/`+/g)].map((m) => m[0].length));
      const ticks = [1, 2, 3].find((k) => ![...l.text.matchAll(/`+/g)].some((m) => m[0].length === k)) ?? longest + 1;
      const pad = /^`|`$/.test(l.text) || /^ .+ $/s.test(l.text) ? ' ' : '';
      const mark = '`'.repeat(ticks);
      out += mark + pad + l.text + pad + mark;
      plain = false;
    } else if (l.text === '\r') {
      out += '\\\n';
      plain = false;
    } else {
      let text = l.text;
      let head = '';
      if (guardNext && way.guard) {
        const c = [...text][0]!;
        if (/[\p{L}\p{N}]/u.test(c)) { head = `&#${c.codePointAt(0)};`; text = text.slice(c.length); }
      }
      const next = leaves[i + 1];
      // what follows, as far as an escape depends on it
      const after = !next ? '' : next.marks.some((m) => m.type.name === 'link' && !m.isInSet(l.marks)) ? '[' : next.code ? '`' : next.node ? (next.node.type.name === 'image' ? '!' : '<') : next.text;
      out += head + escape(text, way, head ? ';' : out, after, inLink());
      plain = true;
    }
    guardNext = false;
  }
  while (open.length) close(open.pop()!);
  return out;
}

/** How many leaves from `i` on are a link that its own text makes (`https://example.com`), which needs no marks; 0 for none. */
function bareLink(m: Mark, leaves: Leaf[], i: number): number {
  let k = i, text = '';
  for (; k < leaves.length && m.isInSet(leaves[k]!.marks); k++) {
    const l = leaves[k]!;
    if (l.node || l.code || l.marks.length !== leaves[i]!.marks.length) return 0;
    text += l.text;
  }
  return isBare(m, text) ? k - i : 0;
}
const isBare = (m: Mark, text: string) => {
  const href = m.attrs.href as string;
  return !m.attrs.title && !/\s/.test(text) && (/^(?:https?|ftp):\/\/./.test(text) ? href === text : (/^www\../i.test(text) && href === `http://${text}`) || (text.includes('@') && href === `mailto:${text}`));
};

/** A link's address: as it is where that is one word with its parentheses in pairs, else in `<…>`. */
function destination(href: string): string {
  const v = href.replace(/\n/g, '%0A').replace(/\\(?=[!-/:-@[-`{-~])|&(?=#\w+;|\w+;)/g, '\\$&');
  let depth = 0, pairs = true;
  for (const c of v) { if (c === '(') depth++; else if (c === ')' && --depth < 0) pairs = false; }
  return v && pairs && !depth && !/[\s<>\x00-\x1f\x7f]/.test(v) ? v : `<${v.replace(/[<>]/g, '\\$&')}>`;
}
const title = (t: string | null) => (t ? ` "${t.replace(/[\\"]|&(?=#\w+;|\w+;)/g, '\\$&').replace(/\n\s*\n/g, '\n')}"` : '');

/** `text` with a `\` before what would be more than text there; `before` and `after` are what stands around it. */
function escape(text: string, way: Way, before: string, after: string, link: boolean): string {
  let out = '';
  const all = text + after;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    const prev = i ? text[i - 1] : before.at(-1), next = all[i + 1];
    const line = (before + out).slice((before + out).lastIndexOf('\n') + 1);
    let esc = false;
    switch (c) {
      case '\\': case '`': esc = true; break;
      case '*': esc = way.full || !isSpace(prev) || !isSpace(next) || !line.trim(); break;
      case '_': esc = way.full || !((isSpace(prev) && isSpace(next)) || (/[\p{L}\p{N}]/u.test(prev ?? '') && /[\p{L}\p{N}]/u.test(next ?? ''))); break;
      case '~': esc = way.full || prev === '~' || next === '~'; break;
      case '[': {
        // [[A page]] is a link by title where an app has them, and text everywhere else
        const title = !link && !way.full ? /^\[\[[^[\]\n]+\]\](?![([])/.exec(text.slice(i)) : null;
        if (title) { out += title[0]; i += title[0].length - 1; continue; }
        esc = way.full || link || !line.trim() || /^\[[^\]]*\](?:[([:]|$)/.test(all.slice(i)) || prev === '!';
        break;
      }
      case ']': esc = way.full || link; break;
      case '<': esc = way.full || /[A-Za-z/!?]/.test(next ?? ''); break;
      case '&': esc = way.full || /^&(?:#\d+|#[xX][\da-fA-F]+|\w+);/.test(all.slice(i)); break;
      case '!': esc = (next === '[' && (way.full || !/^!\[\[[^[\]\n]+\]\](?![([])/.test(all.slice(i)))) || (i === text.length - 1 && after === '['); break;
      case '|': case ':': case '@': case '.': esc = way.full; break;
    }
    if (!line.trim()) {
      // what starts a block at the start of a line
      const rest = all.slice(i);
      if (/^(?:#{1,6}(?:\s|$)|[-+](?:\s|$)|>|~~~|=+[ \t]*(?:\n|$)|-[-\s]*(?:\n|$))/.test(rest)) esc = true;
      const number = /^(\d{1,9})([.)])(?=\s|$)/.exec(rest);
      if (number && i + number[1]!.length < text.length) { out += `${number[1]}\\${number[2]}`; i += number[0].length - 1; continue; }
    }
    // a closing `#` of a heading
    if (c === '#' && way.full) esc = true;
    out += esc ? `\\${c}` : c;
  }
  return out;
}
