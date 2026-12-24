import type { Root } from '@tiaforge-ui/sinter-markdown';

/** A page of `GET /admin/api/collections/notes/tree`: the reader's own pages in tree order. */
export interface MyTreePage {
  id: string;
  title: string | null;
  path: string;
  depth: number;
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
