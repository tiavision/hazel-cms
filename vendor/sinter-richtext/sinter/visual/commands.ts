// What the buttons and keys of <rt-visual> do, as ProseMirror commands over the document of schema.ts.
import { lift, setBlockType, toggleMark, wrapIn } from 'prosemirror-commands';
import { InputRule, inputRules, textblockTypeInputRule, wrappingInputRule } from 'prosemirror-inputrules';
import { Fragment, Slice, type Mark, type Node, type NodeType, type ResolvedPos, type Schema } from 'prosemirror-model';
import { liftListItem, wrapInList } from 'prosemirror-schema-list';
import { NodeSelection, Selection, TextSelection, Plugin, type Command, type EditorState } from 'prosemirror-state';
import { address } from './address.js';
import { levelOf } from './schema.js';
import { firstOf } from './write.js';

/** The innermost list a position is in, and its item. */
export function listAt(at: ResolvedPos): { list: Node; pos: number; item: Node; itemPos: number } | undefined {
  for (let d = at.depth; d > 0; d--) if (at.node(d).type.name === 'list_item') return { list: at.node(d - 1), pos: at.before(d - 1), item: at.node(d), itemPos: at.before(d) };
  return undefined;
}

/** Runs `steps` one after the other, as one change; false (and nothing done) when none applies. */
const chain = (...steps: Command[]): Command => (state, dispatch, view) => {
  const tr = state.tr;
  let now: EditorState = state, any = false;
  for (const step of steps) {
    any = step(now, (t) => {
      for (const s of t.steps) tr.step(s);
      tr.setSelection(Selection.fromJSON(tr.doc, t.selection.toJSON()));
      now = now.apply(t);
    }, view) || any;
  }
  if (any) dispatch?.(tr.scrollIntoView());
  return any;
};
const repeat = (step: Command): Command => (state, dispatch, view) => {
  const steps = [];
  let now = state;
  for (let i = 0; i < 50 && step(now, (t) => { now = now.apply(t); }); i++) steps.push(step);
  return steps.length ? chain(...steps)(state, dispatch, view) : false;
};

/** line breaks in the lines selected are spaces */
const oneLine: Command = (state, dispatch) => {
  const { from, to } = state.selection;
  const tr = state.tr;
  state.doc.nodesBetween(state.doc.resolve(from).start(), state.doc.resolve(to).end(), (n, pos) => {
    if (n.type.name === 'hard_break') tr.replaceWith(pos, pos + 1, state.schema.text(' '));
  });
  if (!tr.docChanged) return false;
  dispatch?.(tr);
  return true;
};

/** `p`, `1`–`6` (a heading) or `code`, for the lines selected. */
export function setStyle(s: Schema, value: string): Command {
  const type = value === 'p' ? s.nodes.paragraph! : value === 'code' ? s.nodes.code_block : s.nodes.heading;
  if (!type) return () => false;
  const set = setBlockType(type, type.name === 'heading' ? { level: levelOf(s, Number(value)) } : null);
  // a heading stands on its own: out of the list first
  return type.name === 'heading' ? chain(oneLine, repeat(liftListItem(s.nodes.list_item ?? s.nodes.paragraph!)), set) : set;
}

export function toggleList(s: Schema, kind: 'bulletList' | 'orderedList' | 'taskList'): Command {
  const type: NodeType | undefined = s.nodes[kind === 'orderedList' ? 'ordered_list' : 'bullet_list'];
  const task = kind === 'taskList';
  if (!type) return () => false;
  const boxes: Command = (state, dispatch) => {
    const at = listAt(state.selection.$from);
    if (!at) return false;
    const tr = state.tr;
    at.list.forEach((item, offset) => {
      if ((item.attrs.checked === null) === task) tr.setNodeMarkup(at.pos + 1 + offset, null, { ...item.attrs, checked: task ? false : null });
    });
    if (!tr.docChanged) return false;
    dispatch?.(tr);
    return true;
  };
  return (state, dispatch, view) => {
    const at = listAt(state.selection.$from);
    if (!at) return chain(setBlockType(s.nodes.paragraph!), wrapInList(type), boxes)(state, dispatch, view);
    if (at.list.type === type && (at.item.attrs.checked !== null) === task) return liftListItem(s.nodes.list_item!)(state, dispatch, view);
    const convert: Command = (st, d) => {
      if (at.list.type === type) return false;
      d?.(st.tr.setNodeMarkup(at.pos, type, { tight: at.list.attrs.tight, origin: at.list.attrs.origin }));
      return true;
    };
    return chain(convert, boxes)(state, dispatch, view);
  };
}

export function toggleQuote(s: Schema): Command {
  if (!s.nodes.quote) return () => false;
  return (state, dispatch, view) => {
    const { $from } = state.selection;
    for (let d = $from.depth; d > 0; d--) if ($from.node(d).type === s.nodes.quote) return lift(state, dispatch, view);
    return wrapIn(s.nodes.quote!)(state, dispatch, view);
  };
}

export function insertDivider(s: Schema): Command {
  return (state, dispatch) => {
    if (!s.nodes.divider) return false;
    const { $from } = state.selection;
    const here = $from.parent;
    if (here.type.spec.code) return false;
    const empty = here.type.name === 'paragraph' && !here.content.size;
    const at = empty ? $from.before() : $from.after();
    const line = s.nodes.divider.create();
    const tr = empty ? state.tr.replaceWith(at, $from.after(), line) : state.tr.insert(at, line);
    const after = tr.doc.resolve(at + 1);
    if (!after.nodeAfter?.isTextblock) tr.insert(at + 1, s.nodes.paragraph!.create());
    dispatch?.(tr.setSelection(TextSelection.near(tr.doc.resolve(at + 2))).scrollIntoView());
    return true;
  };
}

export const mark = (s: Schema, name: string): Command => (s.marks[name] ? toggleMark(s.marks[name]) : () => false);

/** Enter over a selection of whole blocks: an empty paragraph in their place (ProseMirror's own Enter throws there). */
export const replaceBlocks: Command = (state, dispatch) => {
  if (!(state.selection instanceof TextSelection) || state.selection.empty) return false;
  const tr = state.tr.deleteSelection();
  if (tr.selection.$from.depth) return false;
  const at = tr.selection.from;
  tr.insert(at, state.schema.nodes.paragraph!.create());
  dispatch?.(tr.setSelection(TextSelection.create(tr.doc, at + 1)).scrollIntoView());
  return true;
};

/** Enter at the end of a code block whose last line is empty: a paragraph after it. */
export const leaveCode: Command = (state, dispatch) => {
  const { $from, empty } = state.selection;
  if (!empty || $from.parent.type.name !== 'code_block' || $from.parentOffset !== $from.parent.content.size || !$from.parent.textContent.endsWith('\n')) return false;
  const after = $from.after() - 1;
  const tr = state.tr.delete($from.pos - 1, $from.pos).insert(after, state.schema.nodes.paragraph!.create());
  dispatch?.(tr.setSelection(TextSelection.create(tr.doc, after + 1)).scrollIntoView());
  return true;
};

/** Backspace at the start: a heading or a code block is text again, an item leaves its list. */
export const plainAtStart: Command = (state, dispatch, view) => {
  const { $from, empty } = state.selection;
  if (!empty || $from.parentOffset) return false;
  const s = state.schema, type = $from.parent.type.name;
  if (type === 'heading' || (type === 'code_block' && !$from.parent.textContent.includes('\n'))) return setBlockType(s.nodes.paragraph!)(state, dispatch, view);
  const at = listAt($from);
  if (!at || at.item.firstChild !== $from.parent) return false;
  if (at.item.attrs.checked !== null) {
    dispatch?.(state.tr.setNodeMarkup(at.itemPos, null, { ...at.item.attrs, checked: null }));
    return true;
  }
  return at.list.firstChild === at.item ? liftListItem(s.nodes.list_item!)(state, dispatch, view) : false;
};

/** The link the selection is in, all of it. */
export function linkAt(state: EditorState): { from: number; to: number; href: string; title: string | null } | undefined {
  const type = state.schema.marks.link;
  const { selection } = state;
  const { $from, empty } = selection;
  const parent = $from.parent;
  if (!type || !parent.isTextblock || !parent.childCount) return undefined;
  // the text the selection starts in; for a cursor at the end of a link, the link before it
  let index = $from.index();
  if (index >= parent.childCount || (empty && $from.textOffset === 0 && index > 0 && !type.isInSet(parent.child(index).marks))) index--;
  const m = type.isInSet(parent.child(index).marks);
  if (!m) return undefined;
  let start = index, end = index + 1;
  while (start > 0 && m.isInSet(parent.child(start - 1).marks)) start--;
  while (end < parent.childCount && m.isInSet(parent.child(end).marks)) end++;
  let from = $from.start();
  for (let i = 0; i < start; i++) from += parent.child(i).nodeSize;
  let to = from;
  for (let i = start; i < end; i++) to += parent.child(i).nodeSize;
  return selection.to <= to ? { from, to, href: m.attrs.href as string, title: m.attrs.title as string | null } : undefined;
}

/** Links the link the selection is in, or what is selected, or `name` put in at the cursor. */
export function setLink(href: string, name: string): Command {
  return (state, dispatch) => {
    const type = state.schema.marks.link;
    const { selection } = state;
    if (!type || !selection.$from.parent.inlineContent || selection.$from.parent.type.spec.code) return false;
    const link = linkAt(state);
    const m = type.create({ href, title: link?.title ?? null });
    const tr = state.tr;
    if (link) tr.removeMark(link.from, link.to, type).addMark(link.from, link.to, m);
    else if (!selection.empty) tr.removeMark(selection.from, selection.to, type).addMark(selection.from, selection.to, m);
    else {
      tr.insert(selection.from, state.schema.text(name, m.addToSet(selection.$from.marks())));
      tr.setSelection(TextSelection.create(tr.doc, selection.from + name.length));
    }
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

export const unlink: Command = (state, dispatch) => {
  const link = linkAt(state);
  if (!link) return false;
  dispatch?.(state.tr.removeMark(link.from, link.to, state.schema.marks.link!));
  return true;
};

/** Puts `nodes` (read from markdown) in at the cursor: within the line where they are one, else as blocks of their own. */
export function insertNodes(nodes: Node[], block: boolean): Command {
  return (state, dispatch) => {
    const { selection } = state;
    const { $from } = selection;
    const tr = state.tr;
    const only = nodes.length === 1 && nodes[0]!.type.name === 'paragraph' ? nodes[0]! : null;
    if (only && !block && $from.parent.inlineContent) {
      // a link over selected words links them
      const link = only.childCount === 1 ? only.firstChild!.marks.find((m) => m.type.name === 'link') : undefined;
      if (link && !selection.empty) return setLink(link.attrs.href as string, '')(state, dispatch);
      tr.replaceWith(selection.from, selection.to, only.content);
      tr.setSelection(TextSelection.near(tr.doc.resolve(selection.from + only.content.size), -1));
      dispatch?.(tr.scrollIntoView());
      return true;
    }
    // where a block may stand: instead of an empty line, before or after the line the cursor is in, or between its halves
    if (!selection.empty) tr.deleteSelection();
    const at = tr.selection.$from;
    let from = tr.selection.from, to = from;
    if (at.parent.isTextblock) {
      if (!at.parent.content.size && at.parent.type.name === 'paragraph') { from = at.before(); to = at.after(); }
      else if (at.parentOffset === at.parent.content.size || at.parent.type.spec.code) from = to = at.after();
      else if (!at.parentOffset) from = to = at.before();
      else { tr.split(from); from = to = from + 1; }
    }
    tr.replace(from, to, new Slice(Fragment.from(nodes), 0, 0));
    let end = from;
    for (const n of nodes) end += n.nodeSize;
    if (end >= tr.doc.content.size && !nodes[nodes.length - 1]!.isTextblock) tr.insert(end, state.schema.nodes.paragraph!.create());
    tr.setSelection(Selection.near(tr.doc.resolve(Math.min(end, tr.doc.content.size)), nodes[nodes.length - 1]!.isTextblock ? -1 : 1));
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** What typing does by itself: a list from `- `, a heading from `# `, a link from an address. */
export function rules(s: Schema, complete: boolean): Plugin {
  const { bullet_list: ul, ordered_list: ol, quote, heading, code_block: pre, list_item: li, divider } = s.nodes;
  const list: InputRule[] = [];
  if (ul) list.push(wrappingInputRule(/^\s*[-•*+]\s$/, ul));
  if (ol) list.push(wrappingInputRule(/^(\d{1,9})[.)]\s$/, ol, (m) => ({ start: +m[1]! }), (m, n) => n.childCount + (n.attrs.start as number) === +m[1]!));
  if (li) {
    // `[ ] ` at the start of an item: a task
    list.push(new InputRule(/^\[([ xX]?)\]\s$/, (state, m, from, to) => {
      const at = listAt(state.selection.$from);
      return at && at.item.firstChild === state.selection.$from.parent ? state.tr.delete(from, to).setNodeMarkup(at.itemPos, null, { ...at.item.attrs, checked: /x/i.test(m[1]!) }) : null;
    }));
  }
  if (quote) list.push(wrappingInputRule(/^\s*>\s$/, quote));
  if (heading) list.push(textblockTypeInputRule(/^(#{1,6})\s$/, heading, (m) => ({ level: levelOf(s, m[1]!.length) })));
  if (pre) list.push(textblockTypeInputRule(/^```$/, pre));
  if (divider) list.push(new InputRule(/^---$/, (state, _, from) => {
    const $at = state.doc.resolve(from);
    const tr = state.tr.replaceWith($at.before(), $at.after(), [divider.create(), s.nodes.paragraph!.create()]);
    return tr.setSelection(TextSelection.near(tr.doc.resolve($at.before() + 2)));
  }));
  const link = s.marks.link;
  if (link) list.push(new InputRule(/(?:^|\s)((?:https?:\/\/|www\.)\S+|[^\s@:/]+@[\w-]+(?:\.[\w-]+)+)\s$/, (state, m, start, end) => {
    const text = m[1]!.replace(/[.,;:!?)]+$/, '');
    // as the page makes it: http:// for a bare www.
    const href = /^www\./i.test(text) ? `http://${text}` : address(text, complete);
    const from = start + m[0].indexOf(m[1]!);
    if (!href || state.doc.rangeHasMark(from, end, link)) return null;
    return state.tr.addMark(from, from + text.length, link.create({ href })).insertText(' ', end);
  }));
  return inputRules({ rules: list });
}

/** Keeps the document to what markdown has: a task's box stands before a line of text, not before a quote or a list. */
export const tidy = (): Plugin => new Plugin({
  appendTransaction: (all, _, state) => {
    if (!all.some((t) => t.docChanged)) return null;
    const tr = state.tr;
    state.doc.descendants((n, pos) => {
      if (n.type.name === 'list_item' && n.attrs.checked !== null && (firstOf(n) ?? n.firstChild!).type.name !== 'paragraph') tr.setNodeMarkup(pos, null, { ...n.attrs, checked: null });
      return !n.isTextblock;
    });
    return tr.docChanged ? tr : null;
  },
});

/** The state of the formats where the selection is: what the buttons show as pressed. */
export function formats(state: EditorState): Set<string> {
  const { selection, storedMarks, schema, doc } = state;
  const { $from, from, to, empty } = selection;
  const on = new Set<string>();
  for (const name of ['bold', 'italic', 'strikethrough', 'code']) {
    const type = schema.marks[name];
    const marks: readonly Mark[] = storedMarks ?? $from.marks();
    if (type && (empty ? type.isInSet(marks) : doc.rangeHasMark(from, to, type))) on.add(name);
  }
  if (linkAt(state)) on.add('link');
  const at = listAt($from);
  if (at) on.add(at.list.type.name === 'ordered_list' ? 'orderedList' : at.item.attrs.checked === null ? 'bulletList' : 'taskList');
  for (let d = $from.depth; d > 0; d--) if ($from.node(d).type.name === 'quote') on.add('quote');
  if ($from.parent.type.name === 'code_block') on.add('codeBlock');
  if (selection instanceof NodeSelection && selection.node.type.name === 'divider') on.add('divider');
  return on;
}
/** `p`, `1`–`6` or `code`; '' in a block of markdown */
export function styleAt(state: EditorState): string {
  const n = state.selection.$from.parent;
  return n.type.name === 'heading' ? String(n.attrs.level) : n.type.name === 'code_block' ? 'code' : n.type.name === 'markdown' ? '' : 'p';
}
