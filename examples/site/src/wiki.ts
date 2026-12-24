// Helpers the pages call as `wiki.…`.

/** The page path from the URL's segments: `/wiki/guides/setup` gives `guides/setup`. */
export function pathOf(...segments: (string | null | undefined)[]): string {
  return segments.filter((s): s is string => !!s).join('/');
}

/** How deep a page sits: `guides/setup` is 1. */
export function depth(path: string): number {
  return path.split('/').length - 1;
}

/** The site link of a page. */
export function href(path: string): string {
  return `/wiki/${path}`;
}

/** Breadcrumbs above a page: each ancestor's path, from the top. */
export function ancestors(path: string): string[] {
  const parts = path.split('/');
  return parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join('/'));
}

/** A page's title from the list by path, or the last segment of the path. */
export function titleAt(pages: { path: string; data: { title?: string } }[], path: string): string {
  return pages.find((p) => p.path == path)?.data.title ?? path.split('/').pop() ?? path;
}

/** Whether a link points at a page that does not exist or is not published (`x-cms-missing-url`). */
export function isMissing(url: string | null | undefined): boolean {
  return url == '#missing';
}

/** The address of one of the reader's own pages: `/my/ideas`, or `/my` for the list. */
export function myHref(path: string): string {
  return path ? `/my/${path}` : '/my';
}
