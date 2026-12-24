// The script of <rt-visual>: a ProseMirror editor in the field. sinter renders the buttons, the link's fields and the
// markdown's <rt-editor>; the editor owns the text, and each edit is sent as markdown (../visual/document.ts).
import { baseKeymap, chainCommands, exitCode } from 'prosemirror-commands';
import { gapCursor } from 'prosemirror-gapcursor';
import { history, redo, undo } from 'prosemirror-history';
import { keymap } from 'prosemirror-keymap';
import type { Node, Schema } from 'prosemirror-model';
import { liftListItem, sinkListItem, splitListItem } from 'prosemirror-schema-list';
import { EditorState, type Command } from 'prosemirror-state';
import { EditorView, type NodeView } from 'prosemirror-view';
import type { RtInsert } from '../insert.js';
import { address } from '../visual/address.js';
import { formats, insertDivider, insertNodes, leaveCode, linkAt, listAt, mark, plainAtStart, replaceBlocks, rules, setLink, setStyle, styleAt, toggleList, toggleQuote, tidy, unlink } from '../visual/commands.js';
import { MarkdownText } from '../visual/document.js';
import { readBlocks, Unsupported } from '../visual/read.js';
import { levelOf, pasted, schemaFor } from '../visual/schema.js';
import { RtVisualComponent } from './rt-visual.html';

export class RtVisual extends RtVisualComponent {
  #view!: EditorView;
  #text!: MarkdownText;
  #stop = new AbortController();
  /** the markdown on the screen: the value last taken or sent */
  #value = '';
  #allow = '';
  /** a value that came while a word was being composed, or while the markdown was shown */
  #late = false;

  get #mode(): 'visual' | 'markdown' {
    return ((this.state.chosen || this.props.mode) === 'markdown' ? 'markdown' : 'visual');
  }

  connected() {
    const signal = this.#stop.signal;
    const { host, panel, check } = this.refs;
    this.#allow = JSON.stringify([this.props.allow, this.props.levels]);
    this.#view = new EditorView(host, {
      state: this.#fresh(this.props.value),
      editable: () => !this.props.disabled,
      attributes: () => {
        const { label, describedby, invalid, required, disabled } = this.props;
        return {
          role: 'textbox', 'aria-multiline': 'true', 'aria-label': label,
          ...(describedby ? { 'aria-describedby': describedby } : {}), ...(invalid ? { 'aria-invalid': 'true' } : {}),
          ...(required ? { 'aria-required': 'true' } : {}), ...(disabled ? { 'aria-disabled': 'true' } : {}),
        };
      },
      nodeViews: { list_item: (node, view, pos) => new Item(node, view, pos as () => number | undefined) },
      dispatchTransaction: (tr) => {
        this.#view.updateState(this.#view.state.apply(tr));
        if (tr.docChanged && !tr.getMeta('value')) this.#send();
        this.#follow();
      },
      transformPastedHTML: pasted,
      handlePaste: (_, event) => this.#pasteAddress(event.clipboardData?.getData('text/plain') ?? ''),
    });
    this.#follow();
    this.#count();

    this.root.addEventListener('mousedown', (e) => {
      // a button leaves the selection in the text
      if ((e.target as Element).closest('button[data-rt-command]')) e.preventDefault();
    }, { signal });
    this.root.addEventListener('click', (e) => {
      const el = (e.target as Element).closest<HTMLElement>('[data-rt-command], [data-rt-link], [data-rt-mode]');
      if (!el || !this.root.contains(el) || (el as HTMLButtonElement).disabled) return;
      if (el.dataset.rtMode) this.#show(el.dataset.rtMode as 'visual' | 'markdown');
      else if (this.refs.toolbar.contains(el) && el.tagName !== 'SELECT') this.#press(el.dataset.rtCommand!);
      else if (el.dataset.rtLink === 'set') this.#setLink();
      else if (el.dataset.rtLink === 'remove') { this.#run(unlink); this.#closeLink(); }
      else if (el.dataset.rtLink === 'cancel') this.#closeLink();
    }, { signal });
    this.root.addEventListener('change', (e) => {
      // only the text is a `change` of this component: not its fields', and the markdown's is sent on as its own
      if (e.target === this.root) return;
      e.stopPropagation();
      const text = (e as CustomEvent<unknown>).detail;
      if (typeof text === 'string') { this.emit('change', text); return; }
      const el = e.target as HTMLSelectElement;
      if (el.dataset.rtCommand === 'style') this.#run(setStyle(this.#schema, el.value));
    }, { signal });
    panel.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') this.#closeLink();
      else if (e.key === 'Enter' && !(e.target as Element).closest('button')) this.#setLink();
      else return;
      e.preventDefault();
    }, { signal });
    check.addEventListener('focus', () => this.#view.focus(), { signal });
    host.addEventListener('compositionend', () => setTimeout(() => this.#late && this.#take()), { signal });
    this.root.addEventListener('rt-insert', (e) => {
      if (e.target !== this.root || this.#mode === 'markdown') return;
      const { markdown, block } = (e as CustomEvent<RtInsert>).detail;
      if (this.#insert(markdown, !!block)) e.preventDefault();
    }, { signal });
  }

  propsChanged() {
    const allow = JSON.stringify([this.props.allow, this.props.levels]);
    if (allow !== this.#allow) {
      this.#allow = allow;
      this.#view.updateState(this.#fresh(this.props.value));
      this.#follow();
    } else if (this.props.value !== this.#value) this.#take();
    // the label, whether it can be edited
    this.#view.setProps({});
    this.#count();
  }

  disconnected() {
    this.#stop.abort();
    this.#view.destroy();
  }

  get #schema(): Schema {
    return this.#text.schema;
  }

  /** The editor's state for `value`, with nothing to undo. */
  #fresh(value: string): EditorState {
    this.#text = new MarkdownText(schemaFor(this.props.allow, this.props.levels));
    this.#value = value;
    const s = this.#schema;
    const li = s.nodes.list_item;
    const newLine: Command = (state, dispatch) => {
      if (state.selection.$from.parent.type !== s.nodes.paragraph) return false;
      dispatch?.(state.tr.replaceSelectionWith(s.nodes.hard_break!.create()).scrollIntoView());
      return true;
    };
    const split: Command = (state, dispatch) => {
      const at = listAt(state.selection.$from);
      return !!at && splitListItem(li!, { checked: at.item.attrs.checked === null ? null : false })(state, dispatch);
    };
    return EditorState.create({
      doc: this.#text.open(value),
      plugins: [
        rules(s, !!this.props.complete),
        history(),
        keymap({
          'Mod-z': undo, 'Mod-y': redo, 'Shift-Mod-z': redo,
          'Mod-b': mark(s, 'bold'), 'Mod-i': mark(s, 'italic'), 'Mod-e': mark(s, 'code'),
          'Mod-k': () => !!s.marks.link && (this.#openLink(), true),
          Enter: chainCommands(replaceBlocks, leaveCode, ...(li ? [split] : [])),
          'Shift-Enter': chainCommands(exitCode, newLine),
          Backspace: plainAtStart,
          ...(li ? { Tab: sinkListItem(li), 'Shift-Tab': liftListItem(li) } : {}),
        }),
        keymap(baseKeymap),
        gapCursor(),
        tidy(),
      ],
    });
  }

  /** The value set from outside, into the text on the screen: the blocks that differ, and nothing to undo. */
  #take() {
    if (this.#mode === 'markdown' || this.#view.composing) { this.#late = true; return; }
    this.#late = false;
    const { value } = this.props;
    if (value === this.#value) return;
    this.#value = value;
    const { state } = this.#view;
    const change = this.#text.update(state.doc, value);
    if (change) this.#view.dispatch(state.tr.replaceWith(change.from, change.to, change.nodes).setMeta('value', true).setMeta('addToHistory', false));
    this.#text.is(this.#view.state.doc, value);
    this.#follow();
  }

  #send() {
    const text = this.#text.save(this.#view.state.doc);
    if (text === this.#value) return;
    this.#value = text;
    this.emit('change', text);
    this.#count();
  }

  #count() {
    const over = this.props.maxlength === undefined ? 0 : Math.max(0, this.#value.length - this.props.maxlength);
    if (over !== this.state.over) this.state.over = over;
  }

  #show(mode: 'visual' | 'markdown') {
    this.state.chosen = mode;
    this.state.linking = false;
    this.emit('mode', mode);
    if (mode === 'visual') {
      this.#take();
      requestAnimationFrame(() => this.#view.focus());
    } else requestAnimationFrame(() => this.root.querySelector('textarea')?.focus());
  }

  #run(command: Command): boolean {
    if (this.props.disabled) return false;
    const done = command(this.#view.state, this.#view.dispatch, this.#view);
    this.#view.focus();
    return done;
  }

  /** The buttons, as the formats are where the cursor is. */
  #follow() {
    const { state } = this.#view;
    const on = formats(state);
    const style = styleAt(state);
    for (const el of this.refs.toolbar.querySelectorAll<HTMLElement>('[data-rt-command]')) {
      const name = el.dataset.rtCommand!;
      if (name === 'style') (el as HTMLSelectElement).value = style;
      else if (name !== 'divider') el.setAttribute('aria-pressed', String(on.has(name) || name === `h${style}`));
    }
    if (this.state.inLink !== on.has('link')) this.state.inLink = on.has('link');
    const { doc } = state;
    this.refs.host.toggleAttribute('data-empty', doc.childCount === 1 && doc.firstChild!.type.name === 'paragraph' && !doc.firstChild!.content.size);
  }

  #press(name: string) {
    const s = this.#schema;
    const wanted = /^h([1-6])$/.exec(name)?.[1] ?? (name === 'heading' ? '2' : undefined);
    const level = wanted && String(levelOf(s, Number(wanted)));
    if (level) this.#run(setStyle(s, styleAt(this.#view.state) === level ? 'p' : level));
    else if (name === 'bold' || name === 'italic' || name === 'strikethrough' || name === 'code') this.#run(mark(s, name));
    else if (name === 'bulletList' || name === 'orderedList' || name === 'taskList') this.#run(toggleList(s, name));
    else if (name === 'quote') this.#run(toggleQuote(s));
    else if (name === 'codeBlock') this.#run(setStyle(s, styleAt(this.#view.state) === 'code' ? 'p' : 'code'));
    else if (name === 'divider') this.#run(insertDivider(s));
    else if (name === 'undo' || name === 'redo') this.#run(name === 'undo' ? undo : redo);
    else if (name === 'link') this.#openLink();
  }

  /** `markdown` in at the cursor, wherever the focus is. */
  #insert(markdown: string, block: boolean): boolean {
    if (this.props.disabled) return false;
    const { state } = this.#view;
    const s = this.#schema;
    let nodes: Node[];
    try {
      nodes = readBlocks(s, markdown);
    } catch (e) {
      if (!(e instanceof Unsupported)) throw e;
      nodes = [s.nodes.markdown!.create(null, s.text(markdown))];
    }
    if (!nodes.length) return true;
    if (state.selection.$from.parent.type.spec.code && !block) {
      this.#view.dispatch(state.tr.insertText(markdown));
      return true;
    }
    return insertNodes(nodes, block)(state, this.#view.dispatch, this.#view);
  }

  // Links ----------------------------------------------------------------------------------------------------------

  #openLink() {
    if (this.state.linking) return this.#closeLink();
    if (this.props.disabled) return;
    const { state } = this.#view;
    if (state.selection.$from.parent.type.spec.code) return;
    const link = linkAt(state);
    const known = link && this.props.links?.some((l) => l.value === link.href);
    const selected = state.doc.textBetween(state.selection.from, state.selection.to, ' ').trim();
    this.state.to = known ? link.href : '';
    // an address that is selected is where the link leads
    this.state.href = link && !known ? link.href.replace(/^(mailto|tel):/, '') : !link && address(selected, true) ? selected : '';
    this.state.wrong = false;
    this.state.linking = true;
    requestAnimationFrame(() => this.refs.panel.querySelector<HTMLElement>(this.props.links?.length && !this.state.href ? 'select' : 'input')?.focus());
  }

  #closeLink() {
    this.state.linking = false;
    this.state.wrong = false;
    this.#view.focus();
  }

  #setLink() {
    const { to, href } = this.state;
    const target = to || address(href, this.props.complete);
    if (!target) {
      this.state.wrong = true;
      this.refs.panel.querySelector('input')?.focus();
      return;
    }
    // nothing selected: the link says where it leads
    const name = to ? (this.props.links?.find((l) => l.value === to)?.label.replace(/^.* › /, '') ?? to) : href.trim();
    this.#run(setLink(target, name));
    this.#closeLink();
  }

  /** An address pasted over selected words links them. */
  #pasteAddress(text: string): boolean {
    const { selection } = this.#view.state;
    const target = /\s/.test(text.trim()) ? undefined : address(text, true);
    if (!target || selection.empty || !selection.$from.sameParent(selection.$to)) return false;
    return this.#run(setLink(target, ''));
  }
}

/** An item of a list, with a box to tick when it is a task. */
class Item implements NodeView {
  dom: HTMLLIElement;
  contentDOM: HTMLElement;
  #node: Node;
  #box: HTMLInputElement | null = null;

  constructor(node: Node, view: EditorView, pos: () => number | undefined) {
    this.#node = node;
    this.dom = document.createElement('li');
    this.contentDOM = this.dom;
    if (node.attrs.checked === null) return;
    this.dom.className = 'task';
    const box = this.#box = document.createElement('input');
    box.type = 'checkbox';
    box.className = 'box';
    box.contentEditable = 'false';
    box.checked = node.attrs.checked as boolean;
    box.setAttribute('aria-label', 'Done');
    box.addEventListener('mousedown', (e) => e.preventDefault());
    box.addEventListener('change', (e) => {
      e.stopPropagation();
      const at = pos();
      if (at === undefined || !view.editable) { box.checked = this.#node.attrs.checked as boolean; return; }
      view.dispatch(view.state.tr.setNodeMarkup(at, null, { ...this.#node.attrs, checked: box.checked }));
    });
    this.contentDOM = document.createElement('div');
    this.contentDOM.className = 'item';
    this.dom.append(box, this.contentDOM);
  }
  update(node: Node): boolean {
    if (node.type !== this.#node.type || (node.attrs.checked === null) !== (this.#node.attrs.checked === null)) return false;
    this.#node = node;
    if (this.#box) this.#box.checked = node.attrs.checked as boolean;
    return true;
  }
  stopEvent(e: Event): boolean {
    return e.target === this.#box;
  }
  ignoreMutation(m: { target: globalThis.Node; type: string }): boolean {
    return m.type !== 'selection' && !this.contentDOM.contains(m.target);
  }
}
