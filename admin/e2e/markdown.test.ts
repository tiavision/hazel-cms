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
import { chromium, type Browser, type BrowserContextOptions, type Page } from 'playwright';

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
