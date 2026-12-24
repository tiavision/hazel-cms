// The types the library's components name.
export type { RtFormat } from './visual/schema.js';

/** A place a link can lead to, picked from a list: the address that is saved, and what the list says. */
export interface RtLink {
  value: string;
  label: string;
}
