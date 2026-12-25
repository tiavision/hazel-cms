/**
 * Personal collections in a browser: a private wiki per person in the "Personal" part of the rail,
 * whose pages and files nobody else sees, published or not.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts, with a models folder of its own
 * (a shared tree and a personal one). Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 21_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

const WIKI = `kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  cover: { type: string, x-cms-media: image/* }
  body: { type: string, x-cms-widget: markdown, x-cms-search: true }
`;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  mkdirSync(join(dir, 'models'));
  writeFileSync(join(dir, 'models', 'pages.yaml'), `label: Pages\n${WIKI}`);
  writeFileSync(join(dir, 'models', 'notes.yaml'), `label: My wiki\npersonal: true\n${WIKI}`);
  host = spawn(BIN, [`127.0.0.1:${PORT}`, join(dir, 'data'), join(dir, 'models')], { stdio: ['ignore', 'pipe', 'inherit'] });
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

/** A tab of a browser profile of its own, signed in as `user`; fails the test on any script error. */
async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await (await browser.newContext()).newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
);

test('an author writes in their own wiki; an admin finds nothing of it', async () => {
  const bo = await signedIn('bo');
  const { page } = bo;
  await page.getByRole('navigation', { name: 'Content' }).getByRole('link', { name: 'My wiki' }).click();
  await expect.poll(() => page.getByText('Only you see what is here.').isVisible()).toBe(true);

  await page.getByRole('button', { name: 'New', exact: true }).click();
  await page.getByLabel('Title').fill('Secret plan');
  await page.getByRole('button', { name: 'Create draft', exact: true }).click();
  await page.waitForURL(/\/c\/notes\/[0-9A-Z]{26}/);
  const id = page.url().split('/').pop()!;
  await expect.poll(() => page.getByRole('button', { name: 'Save draft', exact: true }).count()).toBe(1);
  await expect.poll(() => page.locator('main').getByText('Only you', { exact: true }).count()).toBe(1);
  for (const name of ['Schedule…', 'Preview', 'Make public']) expect(await page.getByRole('button', { name, exact: true }).count()).toBe(0);

  // A cover uploaded here is personal.
  await page.getByRole('button', { name: /^Choose/ }).first().click();
  await page.locator('#cms-media-picker input[type=file]').setInputFiles({ name: 'mine.png', mimeType: 'image/png', buffer: PNG });
  await expect.poll(() => page.locator('#cms-media-picker').isVisible()).toBe(false);
  await page.getByRole('button', { name: 'Save draft', exact: true }).click();
  await expect.poll(() => page.getByRole('button', { name: 'Save draft', exact: true }).isDisabled()).toBe(true);
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(() => page.getByText('Published', { exact: true }).isVisible()).toBe(true);
  await page.goto(`${ORIGIN}/cms/admin/media`);
  await expect.poll(() => page.locator('article').getByText('Only you').count()).toBe(1);

  // An author, who may not publish elsewhere, does here. A shared page's pickers offer neither the page nor the file.
  await page.goto(`${ORIGIN}/cms/admin/c/notes`);
  await expect.poll(() => page.getByRole('link', { name: 'Secret plan', exact: true }).count()).toBe(1);
  expect(await page.locator('.cms-tree').getByText('Published').count()).toBe(1);
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByRole('button', { name: /^Choose/ }).first().click();
  await expect.poll(() => page.getByText('No files yet. Upload one.').isVisible()).toBe(true);
  bo.done();

  // The admin has an empty wiki of their own, and gets nothing by search, address or media.
  const ana = await signedIn('ana');
  await ana.page.goto(`${ORIGIN}/cms/admin/c/notes`);
  await expect.poll(() => ana.page.getByText('Nothing here yet.').isVisible()).toBe(true);
  await ana.page.goto(`${ORIGIN}/cms/admin/search?q=secret`);
  await expect.poll(() => ana.page.getByText('Nothing matches.').isVisible()).toBe(true);
  await ana.page.goto(`${ORIGIN}/cms/admin/c/notes/${id}`);
  await expect.poll(() => ana.page.getByText('This entry does not exist, or was deleted.').isVisible()).toBe(true);
  await ana.page.goto(`${ORIGIN}/cms/admin/media`);
  await expect.poll(() => ana.page.getByText('No files yet.').isVisible()).toBe(true);
  ana.done();
});
