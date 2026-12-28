import type { Root } from '@tiaforge-ui/sinter-markdown';

/** A page of `GET /admin/api/collections/notes/tree`: the reader's own published pages in tree order. */
export interface MyTreePage {
  id: string;
  title: string | null;
  path: string;
  depth: number;
  /** Its draft has changes that are not published. */
  changed: boolean;
}

/** An item of `GET /admin/api/collections/notes/entries?status=draft`: a page never published. */
export interface MyDraft {
  id: string;
  data: { title?: string };
}

/** `GET /api/v1/notes/{id}`: a page somebody made public, ready to show. */
export interface SharedPage {
  id: string;
  data: { title: string; body?: string };
  /** With `md=tree`: the Markdown as parsed trees, links as site URLs. */
  md?: { body?: Root };
}

/** `GET /admin/api/collections/notes/by-path`: one of the reader's own pages as published, ready to show. */
export interface MyPage {
  id: string;
  path: string;
  /** The address asked for, when the page is at `path` now. */
  moved_from?: string;
  /** Its draft has changes that are not published. */
  changed: boolean;
  /** Everyone can read it, at `/s/{id}`. */
  public: boolean;
  data: { title: string; slug?: string; body?: string };
  breadcrumbs: { id: string; title: string | null; path: string }[];
  /** With `md=tree`: the Markdown as parsed trees, links as site URLs. */
  md?: { body?: Root };
}
