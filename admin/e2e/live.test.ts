/**
 * Live editing, in two browsers: people who have one page open type into one text.
 *
 * Runs against the host example, as editor.test.ts does.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 26_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  host = spawn(BIN, [`127.0.0.1:${PORT}`, dir], { stdio: ['ignore', 'pipe', 'inherit'] });
  await new Promise<void>((resolve, reject) => {
    host.once('error', reject);
    host.once('exit', (code) => reject(new Error(`host exited with ${code}`)));
    host.stdout!.on('data', (d: Buffer) => d.toString().includes('listening') && resolve());
  });
  browser = await chromium.launch();
});

afterAll(async () => {
  await browser?.close();
  host?.kill();
  rmSync(dir, { recursive: true, force: true });
});

/** A tab signed in as `user`, failing the test on any script error. */
async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage();
  page.setDefaultTimeout(15_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const save = (page: Page) => page.getByRole('button', { name: /^(Save|Create) draft$/ }).click();
const api = (page: Page, path: string) => page.request.get(`${ORIGIN}/cms/admin/api${path}`).then((r) => r.json());

const text = (page: Page) => page.getByRole('textbox', { name: 'Body' });
const status = (page: Page, s: string) => page.getByText(s).waitFor();
const KEPT = 'What you type is kept, and shown';
const UNSAVED = 'not saved as a version yet';

async function newPage(page: Page, data: object): Promise<string> {
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { headers: { 'X-CMS-Request': '1' }, data: { data } });
  expect(r.status()).toBe(201);
  return ((await r.json()) as { id: string }).id;
}

/** Both have the page open, and see each other there. */
async function together(id: string) {
  const eli = await signedIn('eli');
  const ana = await signedIn('ana');
  for (const { page } of [eli, ana]) await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await status(eli.page, 'Ana Admin is editing too');
  await status(ana.page, 'Eli Editor is editing too');
  return { eli, ana, close: async () => {
    for (const x of [eli, ana]) { x.done(); await x.page.close(); }
  } };
}

test('two people who write at the same place do not mix their letters', async () => {
  const setup = await signedIn('eli');
  const id = await newPage(setup.page, { title: 'One place', slug: 'one-place', body: 'Start' });
  const { eli, ana, close } = await together(id);
  for (const { page } of [eli, ana]) {
    await text(page).getByText('Start').click();
    await page.keyboard.press('End');
  }
  // In turns, each after the other's letter has arrived.
  for (let i = 1; i <= 3; i++) {
    for (const [mine, other, letter] of [[eli, ana, 'a'], [ana, eli, 'b']] as const) {
      await mine.page.keyboard.type(letter);
      await expect.poll(async () => (await text(other.page).innerText()).split(letter).length - 1).toBe('Start'.split(letter).length - 1 + i);
    }
  }
  for (const { page } of [eli, ana]) await expect.poll(() => text(page).innerText()).toMatch(/Start(aaabbb|bbbaaa)/);
  await close();
  await setup.page.close();
}, 60_000);

test('two people type into one page and see each other do it; one save has it all', async () => {
  const setup = await signedIn('eli');
  const id = await newPage(setup.page, { title: 'Shared', slug: 'shared', body: 'The first part.\n\nThe second part.' });
  const saved = () => api(setup.page, `/collections/pages/entries/${id}`);
  const { eli, ana, close } = await together(id);

  await text(eli.page).getByText('The second part.').click();
  await eli.page.keyboard.press('End');
  await text(ana.page).getByText('The first part.').click();
  await ana.page.keyboard.press('End');
  // At the same time, letter by letter.
  await Promise.all([eli.page.keyboard.type(' By Eli, at length.', { delay: 15 }), ana.page.keyboard.type(' By Ana, at length.', { delay: 15 })]);
  const both = 'The first part. By Ana, at length.\n\nThe second part. By Eli, at length.';
  for (const { page } of [eli, ana]) await expect.poll(() => text(page).innerText()).toMatch(/By Ana, at length\.\n+The second part\. By Eli, at length\./);

  // A plain text field, both in it: Eli's cursor stays at his words.
  await eli.page.getByLabel('Summary').fill('One two');
  await expect.poll(() => ana.page.getByLabel('Summary').inputValue()).toBe('One two');
  await ana.page.getByLabel('Summary').press('Home');
  await ana.page.keyboard.type('Zero ');
  await expect.poll(() => eli.page.getByLabel('Summary').inputValue()).toBe('Zero One two');
  await eli.page.keyboard.type(' three');
  await expect.poll(() => ana.page.getByLabel('Summary').inputValue()).toBe('Zero One two three');

  // Undo takes back one's own typing only (what was typed within half a second is one step).
  await ana.page.waitForTimeout(700);
  await text(ana.page).getByText('The first part.').click();
  await ana.page.keyboard.press('End');
  await ana.page.keyboard.type(' Oops');
  await expect.poll(() => text(eli.page).innerText()).toContain('Oops');
  await text(eli.page).getByText('The second part.').click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.type(' More.');
  await expect.poll(() => text(ana.page).innerText()).toContain('More.');
  await text(ana.page).press('Control+z');
  await expect.poll(() => text(eli.page).innerText()).not.toContain('Oops');
  expect(await text(ana.page).innerText()).toContain('More.');

  // No version came of all that, until one of them saves: then it is one, by both.
  await status(ana.page, UNSAVED);
  expect((await saved()).rev).toBe(1);
  await save(eli.page);
  await expect.poll(async () => (await saved()).rev).toBe(2);
  expect((await saved()).data).toMatchObject({ summary: 'Zero One two three', body: `${both} More.` });
  for (const { page } of [eli, ana]) {
    await status(page, KEPT);
    await expect.poll(() => page.getByRole('region', { name: 'History' }).getByRole('listitem').first().innerText()).toContain('Eli Editor with Ana Admin');
  }

  // Publish takes what the other typed, too.
  await ana.page.getByLabel('Title').fill('Shared by Ana');
  await expect.poll(() => eli.page.getByLabel('Title').inputValue()).toBe('Shared by Ana');
  await eli.page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(async () => (await setup.page.request.get(`${ORIGIN}/cms/api/v1/pages/${id}`).then((r) => r.json())).data?.title).toBe('Shared by Ana');
  expect((await saved()).rev).toBe(3);

  // A save from elsewhere comes in.
  await setup.page.request.patch(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`, { headers: { 'If-Match': '"3"', 'X-CMS-Request': '1' }, data: { data: { tags: ['api'] } } });
  await ana.page.getByText('api', { exact: true }).waitFor();
  await status(ana.page, KEPT);
  await close();
  await setup.page.close();
});

test('each sees where the other writes, by name, as text and as Markdown', async () => {
  const setup = await signedIn('eli');
  const id = await newPage(setup.page, { title: 'Cursors', slug: 'cursors', body: 'First **bold** part.\n\nSecond part.' });
  const { eli, ana, close } = await together(id);
  /** The text up to each cursor in it, with the name. */
  const cursors = (page: Page, root: string) => page.locator(root).evaluateAll((all) => all.flatMap((el) => [...el.querySelectorAll('.rt-cursor')].map((c) => {
    const r = document.createRange();
    r.setStart(el, 0);
    r.setEndBefore(c);
    return `${r.toString()}|${c.querySelector<HTMLElement>('.rt-name')!.dataset.name}`;
  })));
  const visual = '#cms-body .ProseMirror', source = '#cms-body .others > div';
  await text(ana.page).getByText('Second part.').click();
  await ana.page.keyboard.press('End');
  await expect.poll(() => cursors(eli.page, visual)).toEqual([expect.stringMatching(/Second part\.\|Ana Admin$/)]);
  await ana.page.keyboard.type(' More.');
  await expect.poll(() => cursors(eli.page, visual)).toEqual([expect.stringMatching(/Second part\. More\.\|Ana Admin$/)]);

  // Eli writes before it: it stays at Ana's words. And Ana sees Eli.
  await text(eli.page).getByText('First').click();
  // ProseMirror takes a jump to the start this soon after a click for the browser's own doing, and undoes it.
  await eli.page.waitForTimeout(300);
  await eli.page.keyboard.press('Home');
  await eli.page.keyboard.type('The ');
  await expect.poll(() => cursors(ana.page, visual)).toEqual(['The |Eli Editor']);
  expect(await cursors(eli.page, visual)).toEqual([expect.stringMatching(/The First bold part\..*Second part\. More\.\|Ana Admin$/)]);

  // In the Markdown it is at the same word, and a selection is shown.
  await ana.page.getByRole('button', { name: 'Markdown', exact: true }).click();
  await expect.poll(() => cursors(ana.page, source)).toEqual(['The |Eli Editor']);
  await text(eli.page).getByText('bold').dblclick();
  await expect.poll(() => cursors(ana.page, source)).toEqual([expect.stringMatching(/^The First \*\*bold(\*\*)?\|Eli Editor$/)]);
  expect(await ana.page.locator('#cms-body .rt-selected').first().innerText()).toContain('bold');

  // Gone with the focus.
  await eli.page.getByLabel('Title').focus();
  await expect.poll(() => cursors(ana.page, source)).toEqual([]);
  await close();
  await setup.page.close();
});

test('two people write in one table: a column someone is in stays, and both cells are saved', async () => {
  const setup = await signedIn('eli');
  const id = await newPage(setup.page, { title: 'Table', slug: 'table', body: '| Day | Who |\n| --- | --- |\n| Mon | Mia |\n| Tue | Ben |' });
  const { eli, ana, close } = await together(id);
  const cell = (page: Page, row: number, column: number) => text(page).locator(`tr:nth-child(${row}) > td:nth-child(${column})`);
  await cell(ana.page, 2, 2).click();
  await ana.page.keyboard.press('End');
  await cell(eli.page, 2, 2).locator('.rt-cursor').waitFor();
  await cell(eli.page, 1, 2).locator('[data-rt-handle=column]').click();
  const menu = eli.page.locator('#cms-body .pop');
  await menu.getByText('Ana Admin is writing in this column').waitFor();
  expect(await menu.getByText('Delete column', { exact: true }).getAttribute('aria-disabled')).toBe('true');
  await eli.page.keyboard.press('Escape');

  await cell(eli.page, 3, 2).click();
  await eli.page.keyboard.press('End');
  await Promise.all([eli.page.keyboard.type(' and Zoe', { delay: 15 }), ana.page.keyboard.type(' and Tom', { delay: 15 })]);
  for (const { page } of [eli, ana]) await expect.poll(() => text(page).innerText()).toMatch(/Mia and Tom[^]*Ben and Zoe/);

  // A new column by one while the other goes on writing.
  await cell(eli.page, 1, 1).locator('[data-rt-handle=column]').click();
  await Promise.all([menu.getByText('Add column right', { exact: true }).click(), ana.page.keyboard.type(' too', { delay: 15 })]);
  await expect.poll(() => text(ana.page).locator('tr').first().locator('td').count()).toBe(3);
  await expect.poll(() => text(eli.page).innerText()).toContain('Mia and Tom too');
  await save(eli.page);
  await expect.poll(async () => (await api(setup.page, `/collections/pages/entries/${id}`)).data.body).toBe(
    '| Day |  | Who |\n| --- | --- | --- |\n| Mon |  | Mia and Tom too |\n| Tue |  | Ben and Zoe |',
  );
  await close();
  await setup.page.close();
});

test('what is typed stays without a save, can be discarded, and an invalid draft is not saved', async () => {
  const { page, done } = await signedIn('eli');
  page.on('dialog', (d) => d.accept());
  const id = await newPage(page, { title: 'Kept', slug: 'kept', body: 'Before.' });
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await status(page, KEPT);
  await text(page).click();
  await page.keyboard.press('End');
  await page.keyboard.type(' After.');
  await status(page, UNSAVED);
  await page.goto(`${ORIGIN}/cms/admin/`);
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await expect.poll(() => text(page).innerText()).toContain('Before. After.');
  await status(page, UNSAVED);
  expect((await api(page, `/collections/pages/entries/${id}`)).data.body).toBe('Before.');

  await page.getByLabel('Title').fill('');
  await save(page);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Title: Required');
  expect((await api(page, `/collections/pages/entries/${id}`)).rev).toBe(1);

  await page.getByRole('button', { name: 'Discard changes' }).click();
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Kept');
  expect((await text(page).innerText()).trim()).toBe('Before.');
  await status(page, KEPT);
  await page.close();
  done();
});

test('typing goes on while the connection is lost, and joins once it is back', async () => {
  const setup = await signedIn('ana');
  const id = await newPage(setup.page, { title: 'Lost', slug: 'lost', body: 'One.\n\nTwo.' });
  const eli = await signedIn('eli');
  // Everything passes through here until it is cut.
  let cut = false;
  const open = new Set<{ close: () => void }>();
  await eli.page.routeWebSocket(/\/live/, (ws) => {
    if (cut) return void ws.close();
    ws.connectToServer();
    open.add(ws);
  });
  await eli.page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await setup.page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await status(setup.page, 'Eli Editor is editing too');
  await status(eli.page, 'Ana Admin is editing too');
  cut = true;
  for (const ws of open) ws.close();
  await status(eli.page, 'The connection is lost.');
  await text(eli.page).getByText('Two.').click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.type(' Offline.');
  await text(setup.page).getByText('One.').click();
  await setup.page.keyboard.press('End');
  await setup.page.keyboard.type(' Online.');
  cut = false;
  for (const p of [eli.page, setup.page]) await expect.poll(() => text(p).innerText(), { timeout: 20_000 }).toMatch(/One\. Online\.\n+Two\. Offline\./);
  eli.done();
  setup.done();
  await eli.page.close();
  await setup.page.close();
});
