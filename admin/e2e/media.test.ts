/**
 * The M6 promise, in a browser: files go into the media library (by upload or drop), get alt text,
 * fill a media field and go into Markdown through the picker, and cannot be deleted while used.
 * Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 19_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-media-'));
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
  const page = await browser.newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

/** A real PNG of `w`×`h` pixels, drawn by the browser. */
async function pngOf(page: Page, w: number, h: number, color: string): Promise<Buffer> {
  const b64 = await page.evaluate(
    ([w, h, color]) => {
      const c = document.createElement('canvas');
      c.width = Number(w);
      c.height = Number(h);
      const g = c.getContext('2d')!;
      g.fillStyle = String(color);
      g.fillRect(0, 0, c.width, c.height);
      return c.toDataURL('image/png').split(',')[1];
    },
    [w, h, color],
  );
  return Buffer.from(b64, 'base64');
}

test('a preview is a small copy of a large image, and the file itself where that is small', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/media`);
  await page.getByLabel('Upload').setInputFiles([
    { name: 'large.png', mimeType: 'image/png', buffer: await pngOf(page, 1600, 1200, 'green') },
    { name: 'small.png', mimeType: 'image/png', buffer: await pngOf(page, 40, 30, 'green') },
  ]);
  const shown = (name: string) =>
    page
      .getByRole('list', { name: 'Files' })
      .getByRole('listitem')
      .filter({ hasText: name })
      .locator('img')
      .evaluate((img: HTMLImageElement) => [img.naturalWidth, new URL(img.currentSrc).pathname.split('/')[2]]);
  await expect.poll(() => shown('large.png')).toEqual([480, 'img']);
  await expect.poll(() => shown('small.png')).toEqual([40, 'media']);
  // the link still opens the file as it is
  const files = page.getByRole('list', { name: 'Files' }).getByRole('listitem');
  await files.filter({ hasText: 'large.png' }).getByRole('button', { name: 'Details' }).click();
  expect(await page.locator('#cms-media-item').getByRole('link', { name: 'Open' }).getAttribute('href')).toMatch(/\/media\/[^/]+\/large\.png$/);
  // (the next test begins with an empty library)
  const ids: string[] = await page.evaluate(async () => {
    const { items } = (await (await fetch('/cms/admin/api/media')).json()) as { items: { id: string }[] };
    return items.map((i) => i.id);
  });
  for (const id of ids) {
    const r = await page.request.delete(`${ORIGIN}/cms/admin/api/media/${id}`, { headers: { 'x-cms-request': '1' } });
    expect(r.ok()).toBe(true);
  }
  done();
});

test('the library uploads, describes and deletes files', async () => {
  const { page, done } = await signedIn('eli');
  await page.getByRole('navigation').getByRole('link', { name: 'Media' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/media`);
  await expect.poll(() => page.getByText('No files yet.').count()).toBe(1);

  const red = await pngOf(page, 40, 30, 'red');
  const blue = await pngOf(page, 20, 20, 'blue');
  await page.getByLabel('Upload').setInputFiles([
    { name: 'red.png', mimeType: 'image/png', buffer: red },
    { name: 'blue.png', mimeType: 'image/png', buffer: blue },
  ]);
  const files = page.getByRole('list', { name: 'Files' }).getByRole('listitem');
  await expect.poll(() => files.count()).toBe(2);
  expect(await files.first().innerText()).toContain('blue.png');
  expect(await files.nth(1).innerText()).toContain('40×30');

  // Not an allowed type: said so, nothing added.
  await page.getByLabel('Upload').setInputFiles([{ name: 'notes.png', mimeType: 'image/png', buffer: Buffer.from('just text') }]);
  await expect.poll(() => page.getByRole('alert').innerText()).toContain('not accepted');
  expect(await files.count()).toBe(2);

  // Details: alt text and filename.
  await page.getByRole('button', { name: 'Details of red.png' }).click();
  const dialog = page.locator('#cms-media-item');
  await dialog.getByLabel('Alt text').fill('A red rectangle');
  await dialog.getByLabel('Filename').fill('red-box.png');
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => dialog.getByRole('status').innerText()).toBe('Saved.');
  expect(await dialog.innerText()).toContain('No entry uses this file.');
  await dialog.getByRole('button', { name: 'Close' }).click();
  await expect.poll(() => files.nth(1).innerText()).toContain('red-box.png');

  // Search, then delete.
  await page.getByLabel('Search files').fill('red box');
  await expect.poll(() => files.count()).toBe(0);
  await page.getByLabel('Search files').fill('rectangle');
  await expect.poll(() => files.count()).toBe(1);
  await page.getByLabel('Search files').fill('');
  await expect.poll(() => files.count()).toBe(2);
  page.once('dialog', (d) => d.accept());
  await page.getByRole('button', { name: 'Details of blue.png' }).click();
  await page.locator('#cms-media-item').getByRole('button', { name: 'Delete' }).click();
  await expect.poll(() => files.count()).toBe(1);
  done();
});

test('a page gets a cover and an inline image through the picker, and a used file stays', async () => {
  const { page, done } = await signedIn('ana');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('With pictures');

  // The cover: upload inside the picker, which chooses the new file.
  await page.getByRole('button', { name: 'Choose Cover image' }).click();
  const picker = page.getByRole('dialog', { name: 'Choose a file' });
  await picker.getByLabel('Upload').setInputFiles([{ name: 'cover.png', mimeType: 'image/png', buffer: await pngOf(page, 64, 32, 'green') }]);
  await expect.poll(() => picker.isVisible()).toBe(false);
  const cover = page.getByRole('list', { name: 'Cover image' });
  await expect.poll(() => cover.innerText()).toContain('cover.png');
  await expect.poll(() => cover.locator('img').evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(64);

  // An image in the body, at the cursor: chosen from the library.
  const body = page.getByRole('textbox', { name: 'Body' });
  await body.click();
  await page.keyboard.type('Before.');
  await page.keyboard.press('Enter');
  await page.keyboard.type('After.');
  await body.getByText('Before.').click();
  await page.keyboard.press('End');
  await page.getByRole('button', { name: 'Insert an image or file into Body' }).click();
  await picker.getByRole('button', { name: 'Choose cover.png' }).click();
  await expect.poll(() => body.locator('img:not(.ProseMirror-separator)').evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(64);

  await page.getByRole('button', { name: 'Create draft' }).click();
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const id = page.url().split('/').pop()!;
  const entry = await (await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`)).json();
  const mediaId = entry.data.cover as string;
  expect(entry.data.body).toBe(`Before.\n\n![](/cms/media/${mediaId}/cover.png)\n\nAfter.`);

  // Not public until published.
  const anon = await browser.newContext();
  const url = `${ORIGIN}/cms/media/${mediaId}/cover.png`;
  expect((await anon.request.get(url)).status()).toBe(404);
  await page.getByRole('button', { name: 'Publish' }).click();
  await expect.poll(async () => (await anon.request.get(url)).status()).toBe(200);
  await anon.close();

  // The library refuses to delete it, and says where it is used.
  await page.goto(`${ORIGIN}/cms/admin/media`);
  await page.getByRole('button', { name: 'Details of cover.png' }).click();
  const dialog = page.locator('#cms-media-item');
  await expect.poll(() => dialog.getByRole('link', { name: 'With pictures' }).count()).toBe(1);
  page.once('dialog', (d) => d.accept());
  await dialog.getByRole('button', { name: 'Delete' }).click();
  await expect.poll(() => dialog.getByRole('alert').innerText()).toContain('Entries still use this file');
  done();
});
