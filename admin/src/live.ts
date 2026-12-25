// The editor's part in an entry's shared text (`admin/live`, the package other apps edit live with), by its address: the
// form that saves is not the one that opened it.
import { LiveSession, type LiveContent } from '../live/src/index';
import { NOBODY, type Here, type LiveNews, type Marks } from './model';

const open = new Map<string, LiveSession>();

/** The connection of the form at `url`, while it has a shared text. */
export const sessionOf = (url: string): LiveSession | null => {
  const s = open.get(url);
  return s?.joined ? s : null;
};

/** `base` is the entry as saved, `form` what the form makes of it. */
export function join(url: string, base: LiveContent, form: LiveContent, tell: { news(n: LiveNews): void; here(h: Here): void; marks(m: Marks): void }): LiveSession {
  const session = new LiveSession({
    url,
    base,
    content: form,
    onChange: (change) => tell.news({ url, ...change }),
    onState: ({ status, people }) => tell.here(status == 'ended' ? NOBODY : { live: status == 'live' ? 'here' : 'away', people }),
    onCursors: (cursors) => tell.marks(cursors),
  });
  open.set(url, session);
  return session;
}

export function leave(session: LiveSession | null): void {
  if (session && open.get(session.url) == session) open.delete(session.url);
  session?.close();
}
