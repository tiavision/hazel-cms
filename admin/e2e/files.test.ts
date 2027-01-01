/**
 * Files and links that go into a text from the editor itself: pasted, dropped, and from the menu of "+" and "/".
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Locator, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const MODELS = join(import.meta.dirname, '../../models');
const PORT = 30_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const NOTES = `label: My wiki
personal: true
title_field: title
fields:
  title: { type: string, required: true }
  body: { type: string, x-cms-widget: markdown }
`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  // The repository's models, and a personal wiki.
  mkdirSync(join(dir, 'models'));
  for (const f of readdirSync(MODELS)) copyFileSync(join(MODELS, f), join(dir, 'models', f));
  writeFileSync(join(dir, 'models', 'notes.yaml'), NOTES);
  host = spawn(BIN, [`127.0.0.1:${PORT}`, dir, join(dir, 'models')], { stdio: ['ignore', 'pipe', 'inherit'] });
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
  page.setDefaultTimeout(10_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

/** A page with this Markdown, open in the editor; gives its id and its text field. */
async function opened(page: Page, title: string, body: string, collection = 'pages') {
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/collections/${collection}/entries`, { data: { data: { title, body } }, headers: { 'x-cms-request': '1' } });
  const { id } = (await r.json()) as { id: string };
  await page.goto(`${ORIGIN}/cms/admin/c/${collection}/${id}`);
  const text = page.getByRole('textbox', { name: 'Body' });
  await text.waitFor();
  return { id, text };
}

/** The Markdown that is saved, after "Save draft". */
async function saved(page: Page, id: string): Promise<string> {
  const answer = page.waitForResponse((r) => r.request().method() != 'GET' && r.url().includes(`/entries/${id}`) && r.ok());
  await page.getByRole('button', { name: 'Save draft' }).click();
  await answer;
  const r = await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`);
  return ((await r.json()) as { data: { body: string } }).data.body;
}

const DOT = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
const png = (name: string) => ({ name, type: 'image/png', base64: DOT });
const pdf = (name: string) => ({ name, type: 'application/pdf', base64: Buffer.from('%PDF-1.4\n%%EOF\n').toString('base64') });

/** Pastes files where the cursor is, or drops them at the end of the element. */
const bring = (into: Locator, how: 'paste' | 'drop', files: { name: string; type: string; base64: string }[]) =>
  into.evaluate(
    (el, { how, files }) => {
      const data = new DataTransfer();
      for (const f of files) data.items.add(new File([Uint8Array.from(atob(f.base64), (c) => c.charCodeAt(0))], f.name, { type: f.type }));
      const { right, bottom } = el.getBoundingClientRect();
      const at = { clientX: right - 2, clientY: bottom - 2 };
      const options = { bubbles: true, cancelable: true };
      el.dispatchEvent(how == 'paste' ? new ClipboardEvent('paste', { ...options, clipboardData: data }) : new DragEvent('drop', { ...options, ...at, dataTransfer: data }));
    },
    { how, files },
  );

/** Holds uploads back until the returned function is called. */
async function heldUploads(page: Page): Promise<() => void> {
  let go = () => {};
  const held = new Promise<void>((resolve) => (go = resolve));
  await page.route(/\/admin\/api\/media(\?|$)/, async (route) => {
    if (route.request().method() == 'POST') await held;
    await route.continue();
  });
  return go;
}

const pictures = (text: Locator) => text.locator('img:not(.ProseMirror-separator)');

test('a pasted picture is uploaded and stands where it was pasted, also when one goes on writing', async () => {
  const { page, done } = await signedIn('eli');
  const { id, text } = await opened(page, 'Pasted', 'Before\n\nAfter');
  const go = await heldUploads(page);
  await text.getByText('Before').click();
  await page.keyboard.press('End');
  await bring(text, 'paste', [png('image.png')]);
  await page.getByText('Uploading image.png').waitFor();
  await text.getByText('After').click();
  await page.keyboard.press('End');
  await page.keyboard.type(' that');

  // What is saved now would be without the picture: it is said, and nothing is saved.
  await page.getByRole('button', { name: 'Save draft' }).click();
  await page.getByText('A file is still being uploaded.').waitFor();
  const before = await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`);
  expect(((await before.json()) as { data: { body: string } }).data.body).toBe('Before\n\nAfter');

  // Nor is the page left without asking.
  const asks = () => page.evaluate(() => !window.dispatchEvent(new Event('beforeunload', { cancelable: true })));
  expect(await asks()).toBe(true);

  go();
  await expect.poll(() => pictures(text).evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(1);
  expect(await saved(page, id)).toMatch(/^Before\n\n!\[\]\(\/cms\/media\/[A-Z0-9]+\/image\.png\)\n\nAfter that$/);
  expect(await page.getByText('A file is still being uploaded.').count()).toBe(0);
  expect(await asks()).toBe(false);
  done();
});

test('of several dropped files each goes in, and one that is refused is named', async () => {
  const { page, done } = await signedIn('eli');
  const { id, text } = await opened(page, 'Dropped', 'Here');
  const fake = { name: 'notes.txt', type: 'text/plain', base64: Buffer.from('just text').toString('base64') };
  await bring(text, 'drop', [png('one.png'), fake, pdf('plan.pdf')]);
  await page.getByText(/^notes\.txt was not uploaded: this file type is not accepted/).waitFor();
  await text.locator('a', { hasText: 'plan.pdf' }).waitFor();
  expect(await pictures(text).count()).toBe(1);
  expect(await page.getByText(/^Uploading/).count()).toBe(0);
  const body = await saved(page, id);
  expect(body).toMatch(/^Here\n\n!\[\]\(\/cms\/media\/[A-Z0-9]+\/one\.png\)\n\n\[plan\.pdf\]\(\/cms\/media\/[A-Z0-9]+\/plan\.pdf\)$/);

  // The next one that works takes the message away.
  await text.click();
  await bring(text, 'paste', [png('two.png')]);
  await expect.poll(() => pictures(text).count()).toBe(2);
  expect(await page.getByText(/was not uploaded/).count()).toBe(0);
  done();
});

test('a picture pasted into the Markdown is its Markdown', async () => {
  const { page, done } = await signedIn('eli');
  const { text } = await opened(page, 'As Markdown', 'Look');
  await page.getByRole('button', { name: 'Markdown', exact: true }).click();
  const source = page.locator('#cms-body textarea');
  await source.click();
  await page.keyboard.press('Control+End');
  await bring(source, 'paste', [png('source.png')]);
  await expect.poll(() => source.inputValue()).toMatch(/^Look\n\n!\[\]\(\/cms\/media\/[A-Z0-9]+\/source\.png\)\n*$/);
  await page.getByRole('button', { name: 'Show as text' }).click();
  await expect.poll(() => pictures(text).count()).toBe(1);
  done();
});

test('"Link page" and "Insert file" are in the menu of "+" and of "/"', async () => {
  const { page, done } = await signedIn('eli');
  const target = await opened(page, 'Opening hours', 'Nine to five');
  const { id, text } = await opened(page, 'By the menu', 'See');
  await text.click();
  await page.keyboard.press('Control+End');
  await page.keyboard.type(' ');
  await page.getByRole('button', { name: 'Insert', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Link page' }).click();
  const pages = page.getByRole('dialog', { name: 'Link to a page' });
  await pages.getByRole('searchbox').fill('Opening');
  await pages.getByRole('button', { name: 'Link to Opening hours' }).click();
  await text.locator('a', { hasText: 'Opening hours' }).waitFor();

  await text.click();
  await page.keyboard.press('Control+End');
  await page.keyboard.press('Enter');
  await page.keyboard.type('/insert');
  await page.getByRole('option', { name: 'Insert file' }).waitFor();
  await page.keyboard.press('Enter');
  const files = page.getByRole('dialog', { name: 'Choose a file' });
  await files.getByLabel('Upload').setInputFiles([{ name: 'map.png', mimeType: 'image/png', buffer: Buffer.from(DOT, 'base64') }]);
  await expect.poll(() => pictures(text).count()).toBe(1);
  // Nothing of what was typed to find it stays.
  expect(await saved(page, id)).toMatch(new RegExp(`^See \\[Opening hours\\]\\(entry:${target.id}[^)]*\\)\n\n!\\[\\]\\(/cms/media/[A-Z0-9]+/map\\.png\\)$`));
  done();
});

test('a picture goes into the item of a list it was pasted into, also when the item is moved meanwhile', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new?type=runbook`);
  const steps = page.getByRole('group', { name: 'Steps' });
  for (let i = 0; i < 2; i++) await steps.getByRole('button', { name: 'Add Step to Steps' }).click();
  const details = page.getByRole('textbox', { name: 'Details' });
  await details.nth(0).click();
  await page.keyboard.type('first');
  await details.nth(1).click();
  await page.keyboard.type('second');
  const go = await heldUploads(page);
  await bring(details.nth(1), 'paste', [png('step.png')]);
  await page.getByText('Uploading step.png').waitFor();
  await page.getByRole('button', { name: 'Move Step 2', exact: true }).focus();
  for (const key of ['Space', 'ArrowUp', 'Space']) await page.keyboard.press(key);
  await expect.poll(() => details.nth(0).innerText()).toContain('second');
  go();
  await expect.poll(() => pictures(details.nth(0)).count()).toBe(1);
  expect(await pictures(details.nth(1)).count()).toBe(0);
  // What was done before the move can still be undone.
  await details.nth(0).click();
  for (let i = 0; i < 5; i++) await page.keyboard.press('Control+z');
  await expect.poll(() => details.nth(0).innerText()).not.toContain('second');
  done();
});

test('a picture pasted into a personal page is personal, and one person pastes what the other sees', async () => {
  const eli = await signedIn('eli');
  const note = await opened(eli.page, 'Mine', 'Look', 'notes');
  await note.text.click();
  await bring(note.text, 'paste', [png('mine.png')]);
  await expect.poll(() => pictures(note.text).count()).toBe(1);
  const url = (await pictures(note.text).getAttribute('src'))!;
  expect((await eli.page.request.get(ORIGIN + url)).status()).toBe(200);

  const ana = await signedIn('ana');
  expect((await ana.page.request.get(ORIGIN + url)).status()).toBe(404);

  const shared = await opened(eli.page, 'Ours', 'Look');
  await ana.page.goto(eli.page.url());
  await eli.page.getByText('Ana Admin is editing too').waitFor();
  await shared.text.click();
  await bring(shared.text, 'paste', [png('ours.png')]);
  const theirs = ana.page.getByRole('textbox', { name: 'Body' });
  await expect.poll(() => pictures(theirs).evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(1);
  eli.done();
  ana.done();
});
