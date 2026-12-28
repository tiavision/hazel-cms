// What the components of the libraries say (sinter-richtext, sinter-alloy), in the page's language. They speak English
// by themselves and take the words of another language as their `text`.
import { getLocale } from '@tiaforge-ui/sinter/messages';
import type { ComboboxText, SortableText } from '@tiavision/sinter-alloy';
import type { RtText } from '@tiavision/sinter-richtext';

const EDITOR: RtText = {
  write: 'Schreiben',
  preview: 'Vorschau',
  previewOf: (label) => `${label}: Vorschau`,
  empty: 'Noch nichts zu sehen.',
  formatting: 'Formatierung',
  formattingOf: (label) => `${label}: Formatierung`,
  heading: 'Überschrift',
  bold: 'Fett',
  italic: 'Kursiv',
  strikethrough: 'Durchgestrichen',
  quote: 'Zitat',
  code: 'Code',
  link: 'Link',
  bulletList: 'Aufzählung',
  orderedList: 'Nummerierte Liste',
  taskList: 'Aufgabenliste',
  divider: 'Trennlinie',
  ctrl: 'Strg',
  kind: 'Art des Textes',
  paragraph: 'Text',
  headingOf: (level) => `Überschrift ${level}`,
  codeBlock: 'Code',
  markdown: 'Markdown',
  visual: 'Als Text zeigen',
  leadsTo: 'Führt zu',
  anAddress: 'Einer Adresse',
  address: 'Adresse',
  addressExample: 'https://beispiel.de',
  noAddress: 'Das ist keine Adresse.',
  setLink: 'Link setzen',
  changeLink: 'Link ändern',
  removeLink: 'Link entfernen',
  cancel: 'Abbrechen',
  tooLong: (over) => `${over} Zeichen zu lang, als Markdown gezählt.`,
  done: 'Erledigt',
  table: 'Tabelle',
  tableSize: (columns, rows) => `${columns} × ${rows}`,
  tableSizeOf: (columns, rows) => `${columns} ${columns == 1 ? 'Spalte' : 'Spalten'}, ${rows} ${rows == 1 ? 'Zeile' : 'Zeilen'}`,
  column: 'Spalte',
  row: 'Zeile',
  columnBefore: 'Spalte links einfügen',
  columnAfter: 'Spalte rechts einfügen',
  columnLeft: 'Nach links verschieben',
  columnRight: 'Nach rechts verschieben',
  alignLeft: 'Linksbündig',
  alignCenter: 'Zentriert',
  alignRight: 'Rechtsbündig',
  rowBefore: 'Zeile darüber einfügen',
  rowAfter: 'Zeile darunter einfügen',
  rowUp: 'Nach oben verschieben',
  rowDown: 'Nach unten verschieben',
  deleteColumn: 'Spalte löschen',
  deleteRow: 'Zeile löschen',
  deleteTable: 'Tabelle löschen',
  addColumn: 'Spalte hinzufügen',
  addRow: 'Zeile hinzufügen',
  previousCell: 'Vorige Zelle',
  nextCell: 'Nächste Zelle',
  writingInColumn: (name) => `${name} schreibt gerade in dieser Spalte`,
  writingInRow: (name) => `${name} schreibt gerade in dieser Zeile`,
  writingInTable: (name) => `${name} schreibt gerade in dieser Tabelle`,
  mergedCell: 'Eine verbundene Zelle wurde geteilt. Ihr Text steht in der ersten der Zellen.',
};

const SORTABLE: SortableText = {
  handle: (name) => `${name} verschieben`,
  instructions: 'Mit der Leertaste aufnehmen, mit den Pfeiltasten verschieben, mit der Leertaste ablegen, mit Escape abbrechen.',
  lifted: (name, position, total) => `${name} aufgenommen. Position ${position} von ${total}.`,
  moved: (name, position, total) => `${name}: Position ${position} von ${total}.`,
  dropped: (name, position, total) => `${name} an Position ${position} von ${total} abgelegt.`,
  cancelled: (name, position) => `Verschieben abgebrochen. ${name} ist wieder an Position ${position}.`,
};

/** English is what they say by themselves. One object, so that nothing seems to change. */
const OWN = {};

/** The Markdown editor's words. */
export const editorText = (): Partial<RtText> => (getLocale() == 'de' ? EDITOR : OWN);

/** A sortable list's words; the handle's name, where the list has one of its own. */
export const sortableText = (handle?: (name: string) => string): Partial<SortableText> => ({
  ...(getLocale() == 'de' ? SORTABLE : {}),
  ...(handle ? { handle } : {}),
});

/** The words of a field with suggestions. */
export const comboboxText = (list: string): Partial<ComboboxText> => ({
  list,
  ...(getLocale() == 'de' ? { count: (n: number) => (n == 1 ? '1 Vorschlag' : `${n} Vorschläge`) } : {}),
});
