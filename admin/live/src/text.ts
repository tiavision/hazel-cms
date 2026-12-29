// The browser's copy of an entry's shared text (crates/hazel-cms-http/src/shared_text.rs has the server's): the map
// `data` with the fields, long texts as Y.Text and every other as one value, and `place` with the page's parent and
// type. Loaded only when an entry is edited live, as Yjs is large.
import { textChanges } from '@tiavision/sinter-richtext';
import * as Y from 'yjs';
import { filled, same, type LiveContent } from './content.js';

const SERVER = 'server', HERE = 'here';

export class SharedText {
  #doc = new Y.Doc();
  #data = this.#doc.getMap<unknown>('data');
  #place = this.#doc.getMap<unknown>('place');
  /** What was written here, as one step. */
  #mine = new Y.UndoManager([this.#data, this.#place], { trackedOrigins: new Set([HERE]), captureTimeout: Infinity });

  /** Gets every change made here, to send it. */
  onEdit: (update: Uint8Array) => void;

  constructor(onEdit: (update: Uint8Array) => void) {
    this.onEdit = onEdit;
    this.#doc.on('update', (update: Uint8Array, origin: unknown) => origin !== SERVER && this.onEdit(update));
  }

  /** Takes in a change from the server. */
  apply(update: Uint8Array): void {
    Y.applyUpdate(this.#doc, update, SERVER);
  }

  /** Whether anything was written here since the last `forget`. */
  get wrote(): boolean {
    return this.#mine.canUndo();
  }

  /** Takes out what was written here, and puts back what was deleted here. What others wrote stays. */
  withdraw(): void {
    this.#mine.undo();
    this.#mine.clear();
  }

  /** What was written here so far is not to be withdrawn any more. */
  forget(): void {
    this.#mine.clear();
  }

  /** What this copy knows, for `since`. */
  known(): Uint8Array {
    return Y.encodeStateVector(this.#doc);
  }

  /** The changes a copy that knows `known` lacks. */
  since(known: Uint8Array): Uint8Array {
    return Y.encodeStateAsUpdate(this.#doc, known);
  }

  /** What a whole text as the server sends it knows. */
  static knownIn(state: Uint8Array): Uint8Array {
    return Y.encodeStateVectorFromUpdate(state);
  }

  /** Whether a field is a long text here. */
  isLong(field: string): boolean {
    return this.#data.get(field) instanceof Y.Text;
  }

  /** The place after so many letters of a long text, as one that stays there while the text changes. */
  mark(field: string, offset: number): unknown {
    const text = this.#data.get(field);
    return text instanceof Y.Text ? Y.relativePositionToJSON(Y.createRelativePositionFromTypeIndex(text, Math.min(offset, text.length), -1)) : null;
  }

  /** How many letters are before a `mark` now; null when it is none of this text. */
  offsetOf(field: string, mark: unknown): number | null {
    try {
      const at = Y.createAbsolutePositionFromRelativePosition(Y.createRelativePositionFromJSON(mark), this.#doc);
      return at && at.type === this.#data.get(field) ? at.index : null;
    } catch {
      return null; // sent by another person's page: anything
    }
  }

  /** The fields that are long texts here. */
  long(): string[] {
    return [...this.#data.keys()].filter((k) => this.isLong(k));
  }

  content(): LiveContent {
    const data: Record<string, unknown> = {};
    for (const [k, v] of this.#data) data[k] = v instanceof Y.Text ? v.toString() : v;
    const place = (k: string) => String(this.#place.get(k) ?? '');
    return { data: filled(data), parent: place('parent_id'), type: place('type') };
  }

  /** Makes the edits that lead from `from` to `to`. Of a long text, only the characters that differ change. */
  write(from: LiveContent, to: LiveContent): void {
    this.#doc.transact(() => {
      for (const k of new Set([...Object.keys(from.data), ...Object.keys(to.data)])) {
        const v = to.data[k];
        if (same(from.data[k], v)) continue;
        const now = this.#data.get(k);
        if (now instanceof Y.Text && (v === undefined || typeof v == 'string')) rewrite(now, v ?? '');
        else if (v === undefined) this.#data.delete(k);
        else this.#data.set(k, structuredClone(v));
      }
      if (from.parent != to.parent) this.#place.set('parent_id', to.parent);
      if (from.type != to.type) this.#place.set('type', to.type);
    }, HERE);
  }
}

function rewrite(text: Y.Text, to: string): void {
  let by = 0;
  for (const c of textChanges(text.toString(), to)) {
    // The new in front of the old, so that what someone else writes after the old at this moment stays after the new.
    if (c.insert) text.insert(c.from + by, c.insert);
    by += c.insert.length;
    if (c.to > c.from) text.delete(c.from + by, c.to - c.from);
    by -= c.to - c.from;
  }
}
