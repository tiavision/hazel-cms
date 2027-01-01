// Which two revisions to compare, and how the lists name them.
import { authorOf, shortDate, type RevisionInfo } from './model';

/** What to compare, from the URL's `compare`: `3..5`, or `5` for revision 5 and the one before it. */
export function comparePair(compare: string | null | undefined, revisions: readonly RevisionInfo[] | null | undefined): { from: number; to: number } | null {
  const range = /^(?:(\d{1,15})\.\.)?(\d{1,15})$/.exec(compare ?? '');
  if (!range || !revisions?.length) return null;
  const to = Number(range[2]);
  if (range[1]) return { from: Number(range[1]), to };
  const older = revisions.find((r) => r.rev < to);
  if (older) return { from: older.rev, to };
  // Older than the list goes back to: revisions count up by one, unless some were pruned.
  return revisions.length >= 100 && to > 1 ? { from: to - 1, to } : null;
}

/** The revision before `rev` in a list (newest first), if there is one. */
export function hasOlder(revisions: readonly RevisionInfo[] | null | undefined, rev: number): boolean {
  return !!revisions?.some((r) => r.rev < rev);
}

/** A revision in the lists to compare: `5 · Ana · Jan 22, 2026, 7:30 AM`. */
export function revisionName(r: RevisionInfo): string {
  return `${r.rev} · ${authorOf(r)} · ${shortDate(r.created_at)}`;
}
