// The package other apps edit live with (admin/live), against a server that is only a WebSocket here. The admin's use of
// it is tested in the browser (e2e/live.test.ts).
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import * as Y from 'yjs';
import { applied, LiveError, LiveSession, liveUrl, type LiveChange, type LiveContent, type LiveCursors, type LiveSocket, type LiveState } from '../live/src/index';

const LIVE = join(import.meta.dirname, '../live');
const content = (data: LiveContent['data']): LiveContent => ({ data, parent: '', type: '' });
const base = content({ title: 'T', body: 'One two.' });

class Socket {
  static all: Socket[] = [];
  binaryType = '';
  sent: (string | Uint8Array)[] = [];
  closed = false;
  onmessage: ((e: { data: unknown }) => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  constructor(readonly url: URL) {
    Socket.all.push(this);
  }
  send(m: string | Uint8Array) { this.sent.push(m); }
  close() { this.closed = true; }
  /** As the server: greets, and sends the whole text. */
  greet(doc: Y.Doc, name = 'd1') {
    this.onmessage!({ data: JSON.stringify({ type: 'hello', doc: name, connection: 1, people: [me, ana] }) });
    this.push(Y.encodeStateAsUpdate(doc));
  }
  push(update: Uint8Array) { this.onmessage!({ data: update.slice().buffer }); }
  tell(m: object) { this.onmessage!({ data: JSON.stringify(m) }); }
}
const me = { connection: 1, id: 'me', name: 'Me' }, ana = { connection: 2, id: 'ana', name: 'Ana' };

function server(body = 'One two.') {
  const doc = new Y.Doc();
  doc.getMap('data').set('title', 'T');
  doc.getMap('data').set('body', new Y.Text(body));
  return { doc, body: () => doc.getMap('data').get('body') as Y.Text };
}

function editor(more: Partial<ConstructorParameters<typeof LiveSession>[0]> = {}) {
  const e = { says: base, states: [] as LiveState[], cursors: {} as LiveCursors, changes: [] as LiveChange[] };
  const live = new LiveSession({
    url: '/wiki-api/admin/api/collections/wiki/entries/A/live', base,
    onChange: (c) => { e.changes.push(c); e.says = applied(e.says, c); },
    onState: (s) => e.states.push(s),
    onCursors: (c) => (e.cursors = c),
    ...more,
  });
  return { e, live, last: () => e.states.at(-1), socket: Socket.all.at(-1)! };
}

beforeEach(() => {
  Socket.all = [];
  vi.stubGlobal('WebSocket', Socket);
  vi.stubGlobal('location', { href: 'https://app.example/wiki/a' });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('addresses an entry below any mount point', () => {
  expect(liveUrl('/wiki-api/admin/api', { collection: 'wiki', id: 'A' })).toBe('/wiki-api/admin/api/collections/wiki/entries/A/live');
  expect(liveUrl('/admin/api', { collection: 'wiki', id: 'A', locale: 'de', space: 'S' })).toBe('/admin/api/collections/wiki/entries/A/live?locale=de&space=S');
});

test('shares what is typed, and takes in what others type', async () => {
  const s = server();
  const { e, live, last, socket } = editor();
  expect(socket.url.href).toBe('wss://app.example/wiki-api/admin/api/collections/wiki/entries/A/live');
  expect([live.joined, live.state.status]).toEqual([false, 'connecting']);
  // typed before the text arrived
  live.edit((e.says = content({ title: 'T', body: 'One two. Mine.' })));
  socket.greet(s.doc);
  await vi.waitFor(() => expect(last()).toEqual({ status: 'live', people: [ana] }));
  for (const u of socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u);
  expect(s.body().toString()).toBe('One two. Mine.');

  // Someone else types while this editor has words it did not hand over yet.
  const before = Y.encodeStateVector(s.doc);
  s.body().insert(0, 'Zero ');
  e.says = content({ title: 'T', body: 'One two. Mine. More.' });
  socket.push(Y.encodeStateAsUpdate(s.doc, before));
  await vi.waitFor(() => expect(e.says.data.body).toBe('Zero One two. Mine. More.'));
  expect(e.changes.at(-1)!.long).toEqual(['body']);

  const at = JSON.parse(JSON.stringify(Y.createRelativePositionFromTypeIndex(s.body(), 5, -1)));
  socket.tell({ type: 'cursor', connection: 2, cursor: { field: 'body', from: at, to: at } });
  await vi.waitFor(() => expect(e.cursors.body?.cursors).toMatchObject([{ name: 'Ana', from: 5, to: 5 }]));

  const told = e.states.length;
  live.close();
  expect([socket.closed, live.joined, e.states.length]).toEqual([true, false, told]);
});

test('says why it ends, and that it is away while it tries again', async () => {
  for (const [code, reason] of [[4403, 'forbidden'], [4404, 'gone'], [4406, 'blocks'], [4413, 'too_large']] as const) {
    const { last, socket } = editor();
    socket.onclose!({ code });
    expect(last()).toEqual({ status: 'ended', people: [], reason });
  }
  const { last, socket, live, e } = editor();
  socket.greet(server().doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  vi.useFakeTimers();
  socket.onclose!({ code: 1006 });
  expect([last()?.status, live.joined]).toEqual(['live', true]);
  await vi.advanceTimersByTimeAsync(2500);
  expect(last()).toEqual({ status: 'away', people: [] });
  expect(Socket.all.at(-1)).not.toBe(socket);
  live.edit(content({ title: 'T2', body: 'One two.' }));
  // It is the same text: what was typed meanwhile goes out.
  vi.useRealTimers();
  Socket.all.at(-1)!.greet(server().doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  expect(Socket.all.at(-1)!.sent.some((m) => typeof m != 'string')).toBe(true);
  expect(e.states.length).toBeGreaterThan(2);
  live.close();
});

test('ends when the right to edit went while the connection was lost', async () => {
  let status = 426;
  vi.stubGlobal('fetch', async () => new Response(JSON.stringify({ code: 'x' }), { status }));
  const { last, socket } = editor();
  socket.greet(server().doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  vi.useFakeTimers();
  for (const s of [426, 426, 403]) {
    status = s;
    Socket.all.at(-1)!.onclose!({ code: 1006 });
    expect(last()?.reason).toBeUndefined();
    await vi.advanceTimersByTimeAsync(10_000);
  }
  expect(last()).toEqual({ status: 'ended', people: [], reason: 'forbidden' });
});

test('gives up when no connection ever comes about', async () => {
  vi.useFakeTimers();
  const { last } = editor();
  for (let i = 0; i < 5; i++) {
    Socket.all.at(-1)!.onclose!({ code: 1006 });
    await vi.advanceTimersByTimeAsync(20_000);
  }
  expect([last(), Socket.all.length]).toEqual([{ status: 'ended', people: [], reason: 'unavailable' }, 5]);
});

test('saves a version and discards through the page’s cookies', async () => {
  const calls: [string, RequestInit][] = [];
  let answer = () => new Response(JSON.stringify({ id: 'A', rev: 2 }));
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => (calls.push([url, init]), answer()));
  const { live, last, socket, e } = editor();
  await expect(live.save(e.says)).rejects.toMatchObject({ code: 'not_connected' });
  socket.greet(server().doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));

  expect(await live.save(content({ title: 'New', body: 'One two.' }), { message: ' why ' })).toEqual({ id: 'A', rev: 2 });
  const [url, init] = calls[0]!;
  expect([url, init.method, new Headers(init.headers).get('X-CMS-Request')]).toEqual([live.url, 'POST', '1']);
  const body = JSON.parse(String(init.body)) as { doc: string; update: string; message: string };
  expect([body.doc, body.message]).toEqual(['d1', 'why']);
  expect(atob(body.update)).toContain('New');

  answer = () => new Response(JSON.stringify({ code: 'validation_failed', message: 'no' }), { status: 422 });
  const refused = await live.save(e.says).catch((x: unknown) => x);
  expect(refused).toBeInstanceOf(LiveError);
  expect(refused).toMatchObject({ code: 'validation_failed', status: 422 });

  answer = () => new Response(null, { status: 204 });
  await live.discard();
  expect(calls.at(-1)![1].method).toBe('DELETE');
  live.close();
});

test('takes back what was typed here and leaves what others typed', async () => {
  const s = server();
  const { e, live, last, socket } = editor();
  expect(() => live.withdraw()).toThrow(LiveError);
  const type = (body: string, title = 'T') => live.edit((e.says = content({ title, body })));
  const heard = () => { for (const u of socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u); };
  const other = (at: number, text: string, length = 0) => {
    heard();
    const before = Y.encodeStateVector(s.doc);
    s.doc.transact(() => { s.body().delete(at, length); s.body().insert(at, text); });
    socket.push(Y.encodeStateAsUpdate(s.doc, before));
  };
  // typed before the text arrived: that, too, is this editor's
  type('One two. Mine.');
  socket.greet(s.doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  expect(live.wrote).toBe(true);
  other(0, 'Zero ');
  await vi.waitFor(() => expect(e.says.data.body).toBe('Zero One two. Mine.'));
  type('Zero One. Mine.', 'My title');   // (deletes a word of the version)
  other(s.body().length, ' Theirs.');
  await vi.waitFor(() => expect(e.says.data.body).toBe('Zero One. Mine. Theirs.'));

  live.withdraw();
  expect(e.says.data).toEqual({ title: 'T', body: 'Zero One two. Theirs.' });
  expect(live.wrote).toBe(false);
  heard();
  expect(s.body().toString()).toBe('Zero One two. Theirs.');
  expect(s.doc.getMap('data').get('title')).toBe('T');

  // what became a version is not taken back
  type('Zero One two. Theirs. Saved.');
  live.saved(e.says);
  type('Zero One two. Theirs. Saved. Not.');
  live.withdraw();
  expect(e.says.data.body).toBe('Zero One two. Theirs. Saved.');
});

test('goes on from a closed session, and takes back what was typed there', async () => {
  const s = server();
  const { e, live, last, socket } = editor();
  socket.greet(s.doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  live.edit((e.says = content({ title: 'T', body: 'One two. Mine.' })));
  for (const u of socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u);
  live.close();
  s.body().insert(0, 'Zero ');
  // typed before the new connection
  const next = editor({ resume: live, content: content({ title: 'T', body: 'One two. Mine. More.' }) });
  next.e.says = content({ title: 'T', body: 'One two. Mine. More.' });
  next.socket.greet(s.doc);
  await vi.waitFor(() => expect(next.e.says.data.body).toBe('Zero One two. Mine. More.'));
  for (const u of next.socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u);
  expect(s.body().toString()).toBe('Zero One two. Mine. More.');
  next.live.withdraw();
  for (const u of next.socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u);
  expect([next.e.says.data.body, s.body().toString()]).toEqual(['Zero One two.', 'Zero One two.']);
});

test('has nothing to take back once someone threw everything away', async () => {
  const s = server();
  const { e, live, last, socket } = editor();
  socket.greet(s.doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  live.edit((e.says = content({ title: 'T', body: 'One.' })));
  for (const u of socket.sent.splice(0)) if (typeof u != 'string') Y.applyUpdate(s.doc, u);
  const before = Y.encodeStateVector(s.doc);
  s.body().insert(3, ' two');
  socket.push(Y.encodeStateAsUpdate(s.doc, before));
  await vi.waitFor(() => expect(e.says.data.body).toBe('One two.'));
  expect(live.wrote).toBe(false);
  live.withdraw();
  expect(e.says.data.body).toBe('One two.');
});

test('an app may open the connection itself', async () => {
  vi.stubGlobal('WebSocket', undefined);
  const { live, last, e } = editor({ socket: (url) => new Socket(url) as unknown as LiveSocket });
  const socket = Socket.all.at(-1)!;
  expect(socket.url.href).toBe('wss://app.example/wiki-api/admin/api/collections/wiki/entries/A/live');
  const { doc, body } = server();
  socket.greet(doc);
  await vi.waitFor(() => expect(last()?.status).toBe('live'));
  body().insert(0, 'Zero. ');
  socket.push(Y.encodeStateAsUpdate(doc));
  await vi.waitFor(() => expect(e.says.data.body).toBe('Zero. One two.'));

  socket.onclose!({ code: 4000 });
  await vi.waitFor(() => expect(Socket.all).toHaveLength(2));
  live.close();
});

test('the package names all it needs, and loads Yjs late', () => {
  const { dependencies, peerDependencies } = JSON.parse(readFileSync(join(LIVE, 'package.json'), 'utf8')) as Record<string, Record<string, string>>;
  const known = Object.keys({ ...dependencies, ...peerDependencies });
  for (const f of readdirSync(join(LIVE, 'src'))) {
    const from = [...readFileSync(join(LIVE, 'src', f), 'utf8').matchAll(/(?:from|import\() ?'([^']+)'/g)].map((m) => m[1]!);
    for (const m of from) expect(m.startsWith('./') ? '' : m, f).toSatisfy((x: string) => !x || known.includes(x));
    if (f != 'text.ts') expect(from, f).not.toContain('yjs');
  }
});
