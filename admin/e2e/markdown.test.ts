/**
 * The Markdown editor as it stands in the admin's form: on a phone, and what of it reaches the page that is saved.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type BrowserContextOptions, type Locator, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 20_000 + Math.floor(Math.random() * 1000);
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
async function signedIn(user: string, options: BrowserContextOptions = {}): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage(options);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

/** A page with this Markdown, open in the editor; gives its id and its text field. */
async function opened(page: Page, title: string, body: string) {
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data: { title, body } }, headers: { 'x-cms-request': '1' } });
  const { id } = (await r.json()) as { id: string };
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  const text = page.getByRole('textbox', { name: 'Body' });
  await text.waitFor();
  return { id, text };
}

test('on a phone, the bar with "Save" leaves the text free while one writes, and comes back after', async () => {
  const { page, done } = await signedIn('eli', { viewport: { width: 390, height: 460 }, hasTouch: true, isMobile: true });
  const { text } = await opened(page, 'On the go', `start\n\n${'line\n\n'.repeat(30)}end`);
  const bar = page.locator('#cms-save > [data-tm-sticky]');
  const top = async () => (await bar.boundingBox())!.y;
  await expect.poll(top).toBeLessThan(460);

  await text.getByText('start', { exact: true }).tap();
  await page.keyboard.type('x');
  await expect.poll(top).toBeGreaterThan(460);
  // Scrolled to, all of it is above the editor's buttons.
  await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
  const tools = page.getByRole('toolbar').first();
  const save = page.getByRole('button', { name: 'Save draft' });
  await save.scrollIntoViewIfNeeded();
  const [a, b] = [(await save.boundingBox())!, (await tools.boundingBox())!];
  expect(a.y + a.height).toBeLessThanOrEqual(b.y);

  await page.getByPlaceholder('What changed? (optional)').tap();
  await page.evaluate(() => window.scrollTo(0, 0));
  await expect.poll(top).toBeLessThan(460);
  done();
});

/** The Markdown that is saved, after "Save draft". */
async function saved(page: Page, id: string): Promise<string> {
  const answer = page.waitForResponse((r) => r.request().method() != 'GET' && r.url().includes(`/entries/${id}`) && r.ok());
  await page.getByRole('button', { name: 'Save draft' }).click();
  await answer;
  const r = await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`);
  return ((await r.json()) as { data: { body: string } }).data.body;
}

/** Pastes into `text`, where the cursor is. */
const paste = (text: Locator, data: { [type: string]: string }) =>
  text.evaluate((el, given) => {
    const clipboardData = new DataTransfer();
    for (const [type, value] of Object.entries(given)) clipboardData.setData(type, value);
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
  }, data);

test('the menu that "/" opens puts things into the page', async () => {
  const { page, done } = await signedIn('eli');
  const { id, text } = await opened(page, 'By the menu', 'Before');
  await text.click();
  await page.keyboard.press('Control+End');
  await page.keyboard.press('Enter');
  await page.keyboard.type('/quo');
  await page.getByRole('option', { name: /Quote/ }).or(page.getByRole('menuitem', { name: /Quote/ })).first().waitFor();
  await page.keyboard.press('Enter');
  await page.keyboard.type('said');
  // Nothing of what was typed to find it stays.
  await expect.poll(() => text.locator('blockquote').innerText()).toBe('said');
  expect(await saved(page, id)).toBe('Before\n\n> said');
  done();
});

test('pasted Markdown is what it says, and stays so when the page is opened again', async () => {
  const { page, done } = await signedIn('eli');
  const { id, text } = await opened(page, 'From a chat', '');
  await text.click();
  const markdown = '## Steps\n\n1. First\n2. **Second**\n\n| Key | Value |\n| --- | --- |\n| a | 1 |\n\n```js\nrun()\n```';
  await paste(text, { 'text/plain': markdown });
  await expect.poll(() => text.locator('h2').innerText()).toBe('Steps');
  expect(await text.locator('ol > li').count()).toBe(2);
  expect(await text.locator('td, th').count()).toBe(4);
  const body = await saved(page, id);
  for (const part of ['## Steps', '**Second**', 'run()']) expect(body).toContain(part);
  await page.reload();
  await expect.poll(() => text.locator('h2').innerText()).toBe('Steps');
  expect(await text.locator('ol > li strong').innerText()).toBe('Second');
  expect(await text.locator('pre').innerText()).toContain('run()');
  // Opened and looked at, it is not changed.
  expect(await page.getByRole('button', { name: 'Save draft' }).isDisabled()).toBe(true);
  done();
});

test('a paste from elsewhere brings no script', async () => {
  const { page, done } = await signedIn('eli');
  const { id, text } = await opened(page, 'From elsewhere', '');
  await text.click();
  await paste(text, { 'text/html': '<p>Hi <b>you</b> <a href="javascript:alert(1)">there</a><script>alert(2)</script><img src=x onerror="alert(3)"></p>', 'text/plain': 'Hi you there' });
  await expect.poll(() => text.innerText()).toContain('there');
  const body = await saved(page, id);
  expect(body).toContain('**you**');
  expect(body).not.toMatch(/javascript|script|onerror|alert/);
  done();
});

test('the card at a picture describes it, and the text and its Markdown are one', async () => {
  const { page, done } = await signedIn('eli');
  const dot = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/media`, {
    multipart: { file: { name: 'dot.png', mimeType: 'image/png', buffer: dot } },
    headers: { 'x-cms-request': '1' },
  });
  const { url } = (await r.json()) as { url: string };
  const { id, text } = await opened(page, 'With a picture', `Look\n\n![|200](${url})`);
  await text.locator(`img[src*="${url}"]`).click();
  await page.getByRole('button', { name: /Describe|Description/ }).click();
  await page.getByRole('textbox', { name: 'Description' }).fill('A red dot');
  await page.keyboard.press('Enter');
  expect(await saved(page, id)).toBe(`Look\n\n![A red dot|200](${url})`);

  await page.getByRole('button', { name: 'Markdown', exact: true }).click();
  const source = page.locator('#cms-body textarea');
  await source.fill((await source.inputValue()).replace('Look', 'Look *here*'));
  await page.getByRole('button', { name: 'Show as text' }).click();
  await expect.poll(() => text.locator('em').innerText()).toBe('here');
  // The editor remembers how a person likes it: left as it was for the tests after this one.
  expect(await saved(page, id)).toBe(`Look *here*\n\n![A red dot|200](${url})`);
  done();
});

test('on a phone, the card at a link stands above the buttons and opens the page', async () => {
  const { page, done } = await signedIn('eli', { viewport: { width: 390, height: 700 }, hasTouch: true, isMobile: true });
  const target = await opened(page, 'Opening hours', 'Nine to five');
  const { text } = await opened(page, 'Visit us', `See [the hours](entry:${target.id}) first.`);
  await text.locator('a').tap();
  const open = page.getByRole('link', { name: /^Open/ });
  await expect.poll(() => open.getAttribute('href')).toBe(`/cms/admin/c/pages/${target.id}`);
  const card = (await open.boundingBox())!;
  const tools = (await page.getByRole('toolbar').first().boundingBox())!;
  expect(card.y + card.height).toBeLessThanOrEqual(tools.y + 1);
  await expect.poll(() => page.getByText('Opening hours').isVisible()).toBe(true);
  done();
});
