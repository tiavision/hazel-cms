import type { Root } from '@tiaforge-ui/sinter-markdown';

/** A page of `GET /admin/api/collections/notes/tree`: the reader's own pages in tree order. */
export interface MyTreePage {
  id: string;
  title: string | null;
  path: string;
  depth: number;
}

/** `GET /api/v1/notes/{id}`: a page somebody made public, ready to show. */
export interface SharedPage {
  id: string;
  data: { title: string; body?: string };
  /** With `md=tree`: the Markdown as parsed trees, links as site URLs. */
  md?: { body?: Root };
}

/** `GET /admin/api/collections/notes/by-path`: one of the reader's own pages, ready to show. */
export interface MyPage {
  id: string;
  path: string;
  data: { title: string; slug?: string; body?: string };
  breadcrumbs: { id: string; title: string | null; path: string }[];
  /** With `md=tree`: the Markdown as parsed trees, links as site URLs. */
  md?: { body?: Root };
}
