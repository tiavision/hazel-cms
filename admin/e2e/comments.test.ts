/**
 * Comments in the admin: on a field and on the page, by people who edit and who only read, as they come in.
 * Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 31_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-comments-'));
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

async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await (await browser.newContext()).newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  page.on('dialog', (d) => void d.accept());
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const create = async (page: Page, title: string): Promise<string> => {
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data: { title } }, headers: { 'x-cms-request': '1' } });
  return `${ORIGIN}/cms/admin/c/pages/${((await r.json()) as { id: string }).id}`;
};

test('a viewer asks about a field, an editor answers and resolves it', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Plan');
  await eli.page.goto(url);
  await vi.page.goto(url);

  await vi.page.getByRole('button', { name: 'Comment on Title' }).click();
  await vi.page.getByRole('textbox', { name: 'Comment on Title' }).fill('Which plan?');
  await vi.page.locator('.cms-field-threads').getByRole('button', { name: 'Comment', exact: true }).click();

  // It comes to the editor's open page by itself. What they type meanwhile stays.
  await eli.page.getByLabel('Summary').fill('Not saved yet');
  const button = eli.page.getByRole('button', { name: '1 comment thread on Title' });
  await button.click();
  const panel = eli.page.locator('.cms-field-threads');
  await expect.poll(() => panel.getByRole('article').innerText()).toMatch(/Vi Viewer[\s\S]*Which plan\?/);
  await panel.getByRole('button', { name: 'Reply' }).click();
  const box = panel.getByRole('textbox', { name: 'Reply to Vi Viewer' });
  await expect.poll(() => box.evaluate((el) => el === document.activeElement)).toBe(true);
  await box.fill('The one for May.\nSee below.');
  await panel.getByRole('button', { name: 'Reply' }).click();
  await expect.poll(() => vi.page.locator('.cms-field-threads').getByRole('article').innerText()).toContain('The one for May.\nSee below.');
  await panel.getByRole('button', { name: 'Resolve' }).click();
  await expect.poll(() => panel.getByRole('article').count()).toBe(0);
  await expect.poll(() => vi.page.getByRole('button', { name: 'Comment on Title' }).count()).toBe(1);
  expect(await eli.page.getByLabel('Summary').inputValue()).toBe('Not saved yet');

  // The viewer finds it among the resolved ones and opens it again.
  const all = vi.page.getByRole('region', { name: 'Comments' });
  await all.getByRole('button', { name: 'Show resolved (1)' }).click();
  await expect.poll(() => all.getByText(/^Resolved by Eli Editor/).count()).toBe(1);
  await all.getByRole('button', { name: 'Reopen' }).click();
  await expect.poll(() => vi.page.getByRole('link', { name: '1 open comment thread' }).count()).toBe(1);
  eli.done();
  vi.done();
});

test('people change and delete what they wrote themselves', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Notes');
  await vi.page.goto(url);
  const mine = vi.page.getByRole('region', { name: 'Comments' });
  await expect.poll(() => mine.getByText('No comments yet.').count()).toBe(1);
  await mine.getByRole('textbox', { name: 'Write a comment' }).fill('Good');
  await mine.getByRole('button', { name: 'Comment', exact: true }).click();
  await mine.getByRole('button', { name: 'Edit the comment by Vi Viewer' }).click();
  await mine.getByRole('textbox', { name: 'The comment' }).fill('Very good');
  await mine.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => mine.getByRole('article').innerText()).toMatch(/edited[\s\S]*Very good/);

  await eli.page.goto(url);
  const theirs = eli.page.getByRole('region', { name: 'Comments' });
  await expect.poll(() => theirs.getByRole('article').count()).toBe(1);
  expect(await theirs.getByRole('button', { name: /^Edit the comment/ }).count()).toBe(0);
  await theirs.getByRole('button', { name: 'Reply' }).click();
  await theirs.getByRole('textbox', { name: 'Reply to Vi Viewer' }).fill('Thanks');
  await theirs.getByRole('button', { name: 'Reply' }).click();
  await expect.poll(() => mine.getByText('Thanks').count()).toBe(1);
  await mine.getByRole('button', { name: 'Delete the comment by Vi Viewer' }).click();
  await expect.poll(() => mine.getByText('Comment deleted').count()).toBe(1);
  await theirs.getByRole('button', { name: 'Delete the comment by Eli Editor' }).click();
  await expect.poll(() => theirs.getByRole('article').count()).toBe(0);
  eli.done();
  vi.done();
});
