// Live editing: the connection between an entry's form and its shared text on the server (crates/hazel-cms-http/
// src/live.rs). The form hands over every edit, and gets every change of the others back as "from this content to that
// one", which it puts beside what was typed meanwhile (`cms.livedForm`).
import type { CallContext as Ctx } from '@tiaforge-ui/sinter';
import type { Saved } from './api';
import { colorsOf, mergeContent, NOBODY, same, type Content, type Here, type LiveNews, type Marks, type Person, type Place } from './model';
import type { SharedText } from './shared';

const b64 = (bytes: Uint8Array) => {
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
};

/** The closes after which there is no coming back: the right to edit is gone, the entry is, it has content blocks now, or it became too large. */
const FINAL = [4403, 4404, 4406, 4413];
/** The server ends a connection now and then on purpose, and expects it back. */
const AGAIN = [4000, 4009];
/** Where no connection ever came about (a proxy that lets no WebSocket through), the form saves without. */
const TRIES = 5;
/** A loss shorter than this is not worth a word. */
const QUIET = 2000;
/** How often the others hear where this person writes, at most. */
const CURSOR = 60;

const open = new Map<string, LiveSession>();
/** The connection of the form at `url`, while it has a shared text. */
export const sessionOf = (url: string): LiveSession | null => {
  const s = open.get(url);
  return s?.joined ? s : null;
};

export class LiveSession {
  #text: SharedText | null = null;
  /** Names the shared text. */
  #doc = '';
  /** What the form says, as far as it was handed over or given to it. */
  #form: Content;
  /** What the text said when the server last had everything, and what this copy knew then. What the form says
   *  beyond it is edits that may not have arrived. */
  #settled: Content;
  #known: Uint8Array | null = null;
  #unheard = 0;
  #socket: WebSocket | null = null;
  #ready = false;
  #ended = false;
  #tries = 0;
  #timer = 0;
  #quiet = 0;
  #people: Person[] = [];
  #me = 0;
  #waiting: (() => void)[] = [];
  #place: Place | null = null;
  #pointed = 'null';
  #pointer = 0;
  #marks: Marks = {};

  /** `base` is the entry as saved, `form` what the form makes of it. */
  constructor(
    readonly url: string,
    base: Content,
    form: Content,
    private tell: { news(n: LiveNews): void; here(h: Here): void; marks(m: Marks): void },
  ) {
    this.#settled = base;
    this.#form = form;
    open.set(url, this);
    this.#connect();
  }

  get joined(): boolean {
    return !!this.#text && !this.#ended;
  }

  /** An edit in the form, whose entry was last saved as `base`. */
  edit(form: Content, base: Content): void {
    if (!this.#text) {
      this.#settled = base;
      this.#form = form;
      return;
    }
    if (same(form, this.#form)) return;
    const was = this.#form;
    this.#form = form;
    this.#text.write(was, form);
    this.#mark();
  }

  /** Where this person writes now. */
  point(place: Place | null): void {
    this.#place = place;
    this.#pointer ||= window.setTimeout(() => {
      this.#pointer = 0;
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
    const marks: Marks = {};
    const colors = colorsOf(this.#people);
    for (const p of this.#ready ? this.#people : []) {
      const c = p.cursor;
      if (p.connection == this.#me || typeof c?.field != 'string') continue;
      const from = text.offsetOf(c.field, c.from), to = text.offsetOf(c.field, c.to);
      if (from == null || to == null) continue;
      marks[c.field] ??= { text: String(this.#form.data[c.field] ?? ''), cursors: [] };
      marks[c.field]!.cursors.push({ id: String(p.connection), name: p.name || p.id, color: colors.get(p.connection)!, from, to });
    }
    if (same(marks, this.#marks)) return;
    this.#marks = marks;
    this.tell.marks(marks);
  }

  close(): void {
    this.#ended = true;
    if (open.get(this.url) == this) open.delete(this.url);
    clearTimeout(this.#timer);
    clearTimeout(this.#quiet);
    clearTimeout(this.#pointer);
    this.#socket?.close();
    this.#waiting.splice(0).forEach((f) => f());
  }

  /** Saves what everyone typed as a version. */
  async save(form: Content, message: string, ctx: Ctx): Promise<Saved> {
    this.edit(form, this.#settled);
    for (let i = 1; ; i++) {
      const text = this.#text;
      if (!text) throw new Error('The connection for live editing is lost. Try again in a moment.');
      const update = b64(text.since(this.#known ?? new Uint8Array([0])));
      try {
        return (await ctx.request(this.url, {
          method: 'POST',
          body: { doc: this.#doc, update, ...(message.trim() ? { message: message.trim() } : {}) },
          headers: { 'X-CMS-Request': '1' },
        })) as Saved;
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
    const socket = new WebSocket(new URL(this.url, location.href.replace(/^http/, 'ws')));
    socket.binaryType = 'arraybuffer';
    this.#socket = socket;
    let doc = '';
    // One message after the other, as the first ones wait for Yjs to load.
    let queue = Promise.resolve();
    socket.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
      queue = queue.then(async () => {
        if (this.#socket != socket || this.#ended) return;
        if (typeof data == 'string') {
          const m = JSON.parse(data) as { type: string; doc: string; connection: number; people: Person[]; cursor: Person['cursor'] };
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
        this.#end();
      });
    };
    socket.onclose = ({ code }) => this.#socket == socket && this.#lost(code);
  }

  /** The whole text, after connecting. */
  async #join(socket: WebSocket, doc: string, state: Uint8Array): Promise<void> {
    const { SharedText } = await import('./shared');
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
    this.#quiet = 0;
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
    this.#text!.apply(update);
    this.#settle();
    this.#show(this.#text!.content());
    this.#mark();
  }

  /** Gives the form what the text says now. */
  #show(now: Content): void {
    if (same(now, this.#form)) return;
    const from = this.#form;
    this.#form = now;
    this.tell.news({ url: this.url, from, to: now });
  }

  #lost(code: number): void {
    this.#socket = null;
    this.#ready = false;
    this.#unheard = 0;
    if (this.#ended) return;
    if (FINAL.includes(code) || (!this.#text && ++this.#tries >= TRIES)) return this.#end();
    if (this.#text) this.#tries++;
    if (this.#text && !this.#quiet) this.#quiet = window.setTimeout(() => {
      this.#say(true);
      this.#mark();
    }, QUIET);
    const wait = AGAIN.includes(code) ? 0 : Math.min(15_000, 500 * 2 ** this.#tries) * (0.75 + Math.random() / 2);
    this.#timer = window.setTimeout(() => this.#connect(), wait);
  }

  #end(): void {
    this.close();
    this.tell.here(NOBODY);
    this.tell.marks({});
  }

  #say(away = false): void {
    if (!this.#text) return;
    const others = new Map(this.#people.filter((p) => p.connection != this.#me).map((p) => [p.id, p]));
    this.tell.here({ live: away ? 'away' : 'here', people: away ? [] : [...others.values()] });
  }
}
