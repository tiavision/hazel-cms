// The connection between an editor and an entry's shared text on the server (crates/hazel-cms-http/src/live.rs). The
// editor hands over every edit, and gets every change of the others back as "from this content to that one", which it
// puts beside what was typed meanwhile (`applied`).
import { filled, mergeContent, same, type LiveChange, type LiveContent } from './content.js';
import { colorsOf, type LiveCursors, type LivePerson, type LivePlace } from './people.js';
import type { SharedText } from './text.js';

/** Why there is no shared text (any more). `unavailable`: no connection ever came about, as with a proxy that lets no
 *  WebSocket through, or while the server has live editing turned off. `unreadable`: the server sent what this version of
 *  the package does not know. */
export type LiveEnd = 'forbidden' | 'gone' | 'blocks' | 'too_large' | 'unavailable' | 'unreadable';

export interface LiveState {
  /** `connecting` until the first text has arrived; `away` while the connection is lost, and tried again; `ended` for good. */
  status: 'connecting' | 'live' | 'away' | 'ended';
  /** The others who edit the entry now, each once. */
  people: LivePerson[];
  /** Why it `ended`; none after `close`. */
  reason?: LiveEnd;
}

/** Sends a request and gives back the answer's JSON (`null` without one). It throws an error with `status` and `body` for a refusal. */
export type LiveRequest = (url: string, init: { method: string; body?: unknown; headers: Record<string, string> }) => Promise<unknown>;

/** The connection to the server, as far as a session uses it: what a `WebSocket` is. */
export interface LiveSocket {
  binaryType: BinaryType;
  onmessage: ((message: { data: string | ArrayBuffer }) => void) | null;
  /** `code` as the server gives it; after 4403, 4404, 4406 and 4413 the session does not come back. */
  onclose: ((why: { code: number }) => void) | null;
  send(data: string | Uint8Array<ArrayBuffer>): void;
  close(): void;
}

export interface LiveOptions {
  /** The entry's address for live editing (`liveUrl`). */
  url: string;
  /** The entry as last saved. */
  base: LiveContent;
  /** What the editor says. Without it, what was saved. */
  content?: LiveContent;
  /** A closed session of the same entry that this one goes on from, as when an app was away for a while: `withdraw` then
   *  takes back what was typed there, too. Not when the entry was saved in between. */
  resume?: LiveSession;
  /** The shared text changed by someone else: put it into the editor with `applied`. */
  onChange(change: LiveChange): void;
  onState?(state: LiveState): void;
  /** The others' cursors moved: show them with `cursorsIn`. */
  onCursors?(cursors: LiveCursors): void;
  /** Sends the requests of `save` and `discard`; `fetch` with this page's cookies otherwise. */
  request?: LiveRequest;
  /** Opens the connection, each time anew; a `WebSocket` to `url` otherwise. */
  socket?: (url: URL) => LiveSocket;
}

/** A refused request, or `not_connected`: there is no shared text to save now. `code` is the server's (`{ code, message }`). */
export class LiveError extends Error {
  readonly code: string;
  readonly status: number;
  readonly body: unknown;
  constructor(code: string, status = 0, body: unknown = null) {
    super(`live editing: ${code}`);
    this.name = 'LiveError';
    this.code = code;
    this.status = status;
    this.body = body;
  }
}

/** The address of an entry's shared text. `api` is where the admin API is, such as `/cms/admin/api`. */
export function liveUrl(api: string, entry: { collection: string; id: string; locale?: string | null; space?: string | null }): string {
  const q = new URLSearchParams();
  if (entry.locale) q.set('locale', entry.locale);
  if (entry.space) q.set('space', entry.space);
  return `${api}/collections/${encodeURIComponent(entry.collection)}/entries/${encodeURIComponent(entry.id)}/live${q.size ? `?${q}` : ''}`;
}

/** The server takes a change only with this header, which no other site can send. */
const HEADERS = { 'X-CMS-Request': '1' };

const byFetch: LiveRequest = async (url, { method, body, headers }) => {
  const r = await fetch(url, {
    method,
    headers: body === undefined ? headers : { ...headers, 'Content-Type': 'application/json' },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  const answer: unknown = await r.json().catch(() => null);
  if (!r.ok) throw new LiveError((answer as { code?: string } | null)?.code ?? 'failed', r.status, answer);
  return answer;
};

/** Throws away what was typed into an entry's shared text since the last version, for everyone. */
export async function discardLive(url: string, request: LiveRequest = byFetch): Promise<void> {
  await request(url, { method: 'DELETE', headers: HEADERS });
}

const b64 = (bytes: Uint8Array) => {
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
};

/** The closes after which there is no coming back: the right to edit is gone, the entry is, it has content blocks now, or it became too large. */
const FINAL: { [code: number]: LiveEnd } = { 4403: 'forbidden', 4404: 'gone', 4406: 'blocks', 4413: 'too_large' };
/** The server ends a connection now and then on purpose, and expects it back. */
const AGAIN = [4000, 4009];
/** Where no connection ever came about (a proxy that lets no WebSocket through), the form saves without. */
const TRIES = 5;
/** A loss shorter than this is not worth a word. */
const QUIET = 2000;
/** How often the others hear where this person writes, at most. */
const CURSOR = 60;

const sameEntry = (a: LiveContent, b: LiveContent) => same({ ...a, data: filled(a.data) }, { ...b, data: filled(b.data) });

type Timer = ReturnType<typeof setTimeout> | undefined;

/** One editor's part in an entry's shared text. It connects at once, and lasts until `close`. */
export class LiveSession {
  #text: SharedText | null = null;
  /** Names the shared text. */
  #doc = '';
  /** What the editor says, as far as it was handed over or given to it. */
  #form: LiveContent;
  /** The entry as last saved, as far as is known here. */
  #saved: LiveContent;
  /** What the text said when the server last had everything, and what this copy knew then. What the editor says
   *  beyond it is edits that may not have arrived. */
  #settled: LiveContent;
  #known: Uint8Array | null = null;
  #unheard = 0;
  #socket: LiveSocket | null = null;
  #ready = false;
  #ended = false;
  #tries = 0;
  #timer: Timer;
  #quiet: Timer;
  #people: LivePerson[] = [];
  #me = 0;
  #waiting: (() => void)[] = [];
  #place: LivePlace | null = null;
  #pointed = 'null';
  #pointer: Timer;
  #cursors: LiveCursors = {};
  #state: LiveState = { status: 'connecting', people: [] };
  #on: LiveOptions;

  constructor(options: LiveOptions) {
    this.#on = options;
    this.#settled = this.#saved = options.base;
    this.#form = options.content ?? options.base;
    const before = options.resume, text = before ? before.#text : null;
    if (before && text) {
      [this.#text, this.#doc, this.#form, this.#settled, this.#known] = [text, before.#doc, before.#form, before.#settled, before.#known];
      before.#text = null;
      text.onEdit = (u) => this.#ready && this.#send(u);
      this.edit(options.content ?? options.base);
    }
    this.#connect();
  }

  get url(): string {
    return this.#on.url;
  }

  get state(): LiveState {
    return this.#state;
  }

  /** Whether there is a shared text to type into and to save, also while the connection is lost. */
  get joined(): boolean {
    return !!this.#text && !this.#ended;
  }

  /** What the editor says now. `base` is the entry as last saved, if that changed before the text was shared. */
  edit(form: LiveContent, base?: LiveContent): void {
    if (!this.#text) {
      if (base) this.#settled = this.#saved = base;
      this.#form = form;
      return;
    }
    if (same(form, this.#form)) return;
    const was = this.#form;
    this.#form = form;
    this.#text.write(was, form);
    this.#mark();
  }

  /** Where this person writes now; null when nowhere. */
  point(place: LivePlace | null): void {
    this.#place = place;
    this.#pointer ||= setTimeout(() => {
      this.#pointer = undefined;
      this.#point();
    }, CURSOR);
  }

  #point(): void {
    if (!this.#ready || !this.#text) return;
    const at = this.#place, text = this.#text;
    const cursor = at && { field: at.field, from: text.mark(at.field, at.from), to: text.mark(at.field, at.to) };
    const said = JSON.stringify(cursor);
    if (said == this.#pointed) return;
    this.#pointed = said;
    this.#socket?.send(JSON.stringify({ type: 'cursor', cursor }));
  }

  /** Works out where the others write, in the text as it is now. */
  #mark(): void {
    const text = this.#text;
    if (!text) return;
    const marks: LiveCursors = {};
    const colors = colorsOf(this.#people);
    for (const p of this.#ready ? this.#people : []) {
      const c = p.cursor;
      if (p.connection == this.#me || typeof c?.field != 'string') continue;
      const from = text.offsetOf(c.field, c.from), to = text.offsetOf(c.field, c.to);
      if (from == null || to == null) continue;
      marks[c.field] ??= { text: String(this.#form.data[c.field] ?? ''), cursors: [] };
      marks[c.field]!.cursors.push({ id: String(p.connection), name: p.name || p.id, color: colors.get(p.connection)!, from, to });
    }
    if (same(marks, this.#cursors)) return;
    this.#cursors = marks;
    this.#on.onCursors?.(marks);
  }

  /** Leaves, and tells nothing any more. What was typed stays with the server and the others. */
  close(): void {
    this.#ended = true;
    clearTimeout(this.#timer);
    clearTimeout(this.#quiet);
    clearTimeout(this.#pointer);
    this.#socket?.close();
    this.#waiting.splice(0).forEach((f) => f());
    this.#state = { status: 'ended', people: [] };
  }

  #end(reason: LiveEnd): void {
    if (this.#ended) return;
    this.close();
    this.#tell({ status: 'ended', people: [], reason });
    if (!same(this.#cursors, {})) this.#on.onCursors?.((this.#cursors = {}));
  }

  /** Whether anything was typed here that `withdraw` would take back. */
  get wrote(): boolean {
    return !!this.#text?.wrote;
  }

  /**
   * Takes back what was typed here since the session began, or since the last version: what the others typed stays, for
   * them and in the shared text. The change comes back through `onChange` before this returns.
   */
  withdraw(): void {
    if (!this.#text || !this.#ready) throw new LiveError('not_connected');
    this.#text.withdraw();
    this.#show(this.#text.content());
    this.#mark();
  }

  /** The shared text became a version, `base`: what was typed here is part of it, and no longer to be withdrawn. */
  saved(base: LiveContent): void {
    this.#saved = base;
    this.#text?.forget();
  }

  /** Throws away what everyone typed since the last version. The change comes back through `onChange`. */
  discard(request = this.#on.request): Promise<void> {
    return discardLive(this.url, request);
  }

  /**
   * Saves what everyone typed as a version, with what the editor says now (`content`). Gives back the entry as saved;
   * publishing it is a request of its own, with its `rev`.
   */
  async save<Entry = Record<string, unknown> & { id: string; rev: number }>(content: LiveContent, { message = '', request = this.#on.request ?? byFetch }: { message?: string; request?: LiveRequest } = {}): Promise<Entry> {
    this.edit(content);
    for (let i = 1; ; i++) {
      const text = this.#text;
      if (!text || this.#ended) throw new LiveError('not_connected');
      const says = text.content();
      const update = b64(text.since(this.#known ?? new Uint8Array([0])));
      try {
        const saved = (await request(this.url, {
          method: 'POST',
          body: { doc: this.#doc, update, ...(message.trim() ? { message: message.trim() } : {}) },
          headers: HEADERS,
        })) as Entry;
        this.saved(says);
        return saved;
      } catch (e) {
        // The text was started anew: join that one first, with what was typed here.
        const { status, body } = e as { status?: number; body?: { code?: string } };
        if (status != 409 || body?.code != 'live_restarted' || i == 3) throw e;
        await this.#rejoin();
      }
    }
  }

  async #rejoin(): Promise<void> {
    const joined = new Promise<void>((resolve) => {
      this.#waiting.push(resolve);
      setTimeout(resolve, 10_000);
    });
    this.#socket?.close();
    this.#lost(4000);
    await joined;
  }

  #connect(): void {
    const url = new URL(this.url, location.href.replace(/^http/, 'ws'));
    const socket = this.#on.socket?.(url) ?? (new WebSocket(url) as LiveSocket);
    socket.binaryType = 'arraybuffer';
    this.#socket = socket;
    let doc = '';
    // One message after the other, as the first ones wait for Yjs to load.
    let queue = Promise.resolve();
    socket.onmessage = ({ data }) => {
      queue = queue.then(async () => {
        if (this.#socket != socket || this.#ended) return;
        if (typeof data == 'string') {
          const m = JSON.parse(data) as { type: string; doc: string; connection: number; people: LivePerson[]; cursor: LivePerson['cursor'] };
          if (m.type == 'hello') [doc, this.#me] = [m.doc, m.connection];
          if (m.type == 'hello' || m.type == 'people') this.#people = m.people;
          if (m.type == 'people') this.#say();
          if (m.type == 'cursor') this.#people = this.#people.map((p) => (p.connection == m.connection ? { ...p, cursor: m.cursor } : p));
          if (m.type != 'got') this.#mark();
          if (m.type == 'got') this.#heard();
        } else if (!this.#ready) await this.#join(socket, doc, new Uint8Array(data));
        else this.#take(new Uint8Array(data));
      }).catch((e: unknown) => {
        // A text this page cannot read is none it should write into.
        console.error(e);
        this.#end('unreadable');
      });
    };
    socket.onclose = ({ code }) => this.#socket == socket && this.#lost(code);
  }

  /** The whole text, after connecting. */
  async #join(socket: LiveSocket, doc: string, state: Uint8Array): Promise<void> {
    const { SharedText } = await import('./text.js');
    if (this.#socket != socket || this.#ended) return;
    const known = SharedText.knownIn(state);
    if (this.#text && this.#doc == doc) {
      this.#text.apply(state);
      this.#ready = true;
      this.#send(this.#text.since(known));
      this.#show(this.#text.content());
    } else {
      const text = new SharedText((u) => this.#ready && this.#send(u));
      text.apply(state);
      const theirs = text.content();
      const all = mergeContent(this.#settled, this.#form, theirs, (k) => text.isLong(k));
      [this.#text, this.#doc, this.#ready, this.#unheard] = [text, doc, true, 0];
      [this.#settled, this.#known] = [theirs, text.known()];
      text.write(theirs, all);
      this.#show(all);
    }
    this.#tries = 0;
    clearTimeout(this.#quiet);
    this.#quiet = undefined;
    this.#pointed = 'null';
    this.#point();
    this.#mark();
    this.#say();
    this.#waiting.splice(0).forEach((f) => f());
  }

  #send(update: Uint8Array): void {
    this.#unheard++;
    this.#socket?.send(update as Uint8Array<ArrayBuffer>);
  }

  #heard(): void {
    this.#unheard = Math.max(0, this.#unheard - 1);
    this.#settle();
  }

  #settle(): void {
    if (this.#unheard || !this.#text) return;
    this.#settled = this.#text.content();
    this.#known = this.#text.known();
  }

  #take(update: Uint8Array): void {
    const text = this.#text!;
    text.apply(update);
    // Someone threw everything away: what was deleted here is back already.
    if (text.wrote && sameEntry(text.content(), this.#saved)) text.forget();
    this.#settle();
    this.#show(this.#text!.content());
    this.#mark();
  }

  /** Gives the editor what the text says now. */
  #show(now: LiveContent): void {
    if (same(now, this.#form)) return;
    const from = this.#form;
    this.#form = now;
    this.#on.onChange({ from, to: now, long: this.#text!.long() });
  }

  #lost(code: number): void {
    this.#socket = null;
    this.#ready = false;
    this.#unheard = 0;
    if (this.#ended) return;
    if (FINAL[code]) return this.#end(FINAL[code]);
    if (!this.#text && ++this.#tries >= TRIES) return this.#end('unavailable');
    if (this.#text && ++this.#tries > 1) void this.#ask();
    if (this.#text && !this.#quiet) this.#quiet = setTimeout(() => {
      this.#say(true);
      this.#mark();
    }, QUIET);
    const wait = AGAIN.includes(code) ? 0 : Math.min(15_000, 500 * 2 ** this.#tries) * (0.75 + Math.random() / 2);
    this.#timer = setTimeout(() => this.#connect(), wait);
  }

  /** A WebSocket that is refused does not say why. Whether this person may still edit, a plain request tells. */
  async #ask(): Promise<void> {
    try {
      const r = await fetch(this.url);
      const { code } = (await r.json()) as { code?: unknown };
      // `code`: it is the CMS that says so, and not a proxy before it
      if (typeof code != 'string' || this.#ready) return;
      if (r.status == 401 || r.status == 403) this.#end('forbidden');
      if (r.status == 404) this.#end('gone');
    } catch {
      // the network is away, too
    }
  }

  #say(away = false): void {
    if (!this.#text) return;
    const others = new Map(this.#people.filter((p) => p.connection != this.#me).map((p) => [p.id, p]));
    this.#tell({ status: away ? 'away' : 'live', people: away ? [] : [...others.values()] });
  }

  #tell(state: LiveState): void {
    this.#state = state;
    this.#on.onState?.(state);
  }
}
