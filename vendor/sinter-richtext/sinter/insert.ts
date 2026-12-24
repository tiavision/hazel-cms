/** What `insertMarkdown` sends an editor, as the `detail` of an `rt-insert` event on its root. */
export interface RtInsert {
  markdown: string;
  /** in a paragraph of its own, not within the line */
  block?: boolean;
}

/**
 * Puts `markdown` in at the cursor of the editor in `within` (the editor's element, or one around it), as typing would:
 * one undo step, and the editor sends its `change`. The same for <rt-editor> and <rt-visual>, whichever is shown.
 * False when there is no editor.
 */
export function insertMarkdown(within: Element | null | undefined, markdown: string, options: { block?: boolean } = {}): boolean {
  const all = within ? [...within.querySelectorAll('[data-rt-editor]')] : [];
  // <rt-visual> shows an <rt-editor> inside it while the markdown is edited
  const editor = all[all.length - 1] ?? within?.closest('[data-rt-editor]');
  return !!editor && !editor.dispatchEvent(new CustomEvent<RtInsert>('rt-insert', { detail: { markdown, ...options }, cancelable: true }));
}
