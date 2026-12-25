import { movePosition, textChanges } from '@tiavision/sinter-richtext';

/**
 * Shows `value` in a text field. The cursor and the selection stay at their words, as someone else may have changed the
 * text while this person writes in it.
 */
export function showText(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  if (el.value === value) return;
  const { selectionStart: from, selectionEnd: to, selectionDirection } = el;
  if (el.getRootNode() instanceof Document && document.activeElement != el) {
    el.value = value;
    return;
  }
  const changes = textChanges(el.value, value);
  el.value = value;
  if (from != null && to != null) el.setSelectionRange(movePosition(changes, from, true), movePosition(changes, to, from == to), selectionDirection ?? undefined);
}

/** Keeps a text field at what its form says. A word that is being composed is finished first. */
export class ShownText {
  #composing = false;
  #end = () => {
    this.#composing = false;
    // after the field's own `input`, which hands the word on
    queueMicrotask(() => this.show());
  };
  #start = () => (this.#composing = true);

  constructor(private el: HTMLInputElement | HTMLTextAreaElement, private value: () => string) {
    el.addEventListener('compositionstart', this.#start);
    el.addEventListener('compositionend', this.#end);
    this.show();
  }

  show(): void {
    if (!this.#composing) showText(this.el, this.value());
  }
}
