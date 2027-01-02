/**
 * M7 in a browser: an admin adds a webhook, copies its secret, and sees deliveries in the log.
 * Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createServer, type Server } from 'node:http';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 19_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-webhooks-'));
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


/** A webhook receiver: records each POST and answers 200. */
function receiver(): Promise<{ url: string; got: { headers: Record<string, unknown>; body: string }[]; close: () => void }> {
  const got: { headers: Record<string, unknown>; body: string }[] = [];
  const server: Server = createServer((req, res) => {
    let body = '';
    req.on('data', (c: Buffer) => (body += c.toString()));
    req.on('end', () => {
      got.push({ headers: req.headers, body });
      res.writeHead(200).end('ok');
    });
  });
  return new Promise((resolve) =>
    server.listen(0, '127.0.0.1', () => {
      const a = server.address();
      const port = typeof a == 'object' && a ? a.port : 0;
      resolve({ url: `http://127.0.0.1:${port}/hook`, got, close: () => server.close() });
    }),
  );
}

test('an admin adds a webhook, sees its secret once, and a publish is delivered and logged', async () => {
  const rx = await receiver();
  const { page, done } = await signedIn('ana');
  await page.getByRole('navigation').getByRole('link', { name: 'Webhooks' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/webhooks`);
  await expect.poll(() => page.getByText('No webhooks yet.').count()).toBe(1);

  await page.getByRole('button', { name: 'New webhook' }).click();
  const dialog = page.getByRole('dialog', { name: 'New webhook' });
  await dialog.getByLabel('Name').fill('Rebuild site');
  await dialog.getByLabel('URL').fill(rx.url);
  // The defaults: publish, unpublish and delete; no collection ticked means all.
  expect(await dialog.getByLabel('Publish', { exact: true }).isChecked()).toBe(true);
  expect(await dialog.getByLabel('Save draft').isChecked()).toBe(false);
  await dialog.getByLabel('Pages', { exact: true }).check();
  await dialog.getByRole('button', { name: 'Add webhook' }).click();

  const secret = page.getByLabel('Signing secret');
  await expect.poll(() => secret.count()).toBe(1);
  expect(await secret.inputValue()).toMatch(/^whsec_/);
  await page.getByRole('button', { name: 'Done' }).click();
  await expect.poll(() => secret.count()).toBe(0);
  const row = page.getByRole('row', { name: /Rebuild site/ });
  expect(await row.innerText()).toContain('Publish, unpublish, delete, content type · Pages');
  expect(await row.innerText()).toContain('Active');

  // A publish through the API reaches the receiver, signed.
  const api = `${ORIGIN}/cms/admin/api`;
  const headers = { 'x-cms-request': '1' };
  const created = await page.request.post(`${api}/collections/pages/entries`, { data: { data: { title: 'Hooked' } }, headers });
  expect(created.status()).toBe(201);
  const id = (await created.json()).id;
  expect((await page.request.post(`${api}/collections/pages/entries/${id}/publish`, { headers })).status()).toBe(200);
  await expect.poll(() => rx.got.length, { timeout: 10_000 }).toBe(1);
  expect(String(rx.got[0].headers['x-cms-signature'])).toMatch(/^sha256=[0-9a-f]{64}$/);
  expect(JSON.parse(rx.got[0].body).events[0]).toMatchObject({ op: 'publish', id, collection: 'pages' });

  // The log shows it; a test delivery is added and delivered too.
  await row.getByRole('button', { name: 'Details of Rebuild site' }).click();
  const details = page.getByRole('dialog', { name: 'Rebuild site' });
  const log = details.getByRole('list', { name: 'Deliveries' }).getByRole('listitem');
  await expect.poll(() => log.count()).toBe(1);
  expect(await log.first().innerText()).toContain('Delivered');
  expect(await log.first().innerText()).toContain('1 event');
  await details.getByRole('button', { name: 'Send test' }).click();
  await expect.poll(() => rx.got.length, { timeout: 10_000 }).toBe(2);
  await details.getByRole('button', { name: 'Refresh' }).click();
  await expect.poll(() => log.count()).toBe(2);
  await expect.poll(async () => (await log.first().innerText()).includes('Delivered')).toBe(true);
  expect(await log.first().innerText()).toContain('Test');

  // Pause it.
  await details.getByRole('switch', { name: 'Active' }).uncheck();
  await details.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => details.getByText('Saved.').count()).toBe(1);
  await details.getByRole('button', { name: 'Close' }).click();
  await expect.poll(async () => (await row.innerText()).includes('Paused')).toBe(true);

  rx.close();
  done();
});

test('webhooks are for admins only', async () => {
  const { page, done } = await signedIn('eli');
  await expect.poll(() => page.getByRole('navigation').getByRole('link', { name: 'Media' }).count()).toBe(1);
  expect(await page.getByRole('navigation').getByRole('link', { name: 'Webhooks' }).count()).toBe(0);
  done();
});
