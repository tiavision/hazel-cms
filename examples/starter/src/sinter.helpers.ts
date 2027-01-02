// What the pages can call in their expressions, besides sinter's own helpers.
export * as md from '@tiaforge-ui/sinter-markdown';

/** The address of a file in hazel, from what a picture field holds: its id. */
export const media = (id?: string): string | null => (id ? `/media/${id}` : null);
