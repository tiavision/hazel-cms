/**
 * A list shows when its entries take place: a content type with dates and no columns of its own,
 * made over the API as apps such as Bindery do.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 17_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  mkdirSync(join(dir, 'models'));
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

test('the first date is a column, written for reading and sortable', async () => {
  const page = await browser.newPage({ timezoneId: 'Europe/Berlin' });
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(`${ORIGIN}/login?as=ana`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  const send = async (method: string, path: string, data: unknown) => {
    const r = await page.request.fetch(`${ORIGIN}/cms/admin/api${path}`, { method, data, headers: { 'x-cms-request': '1' } });
    expect(r.ok(), await r.text()).toBe(true);
  };
  await send('PUT', '/models/shows', {
    label: 'Shows', kind: 'collection', title_field: 'title',
    fields: {
      title: { type: 'string', required: true },
      starts_at: { type: 'string', format: 'date-time', 'x-cms-label': 'Starts at' },
      ends_at: { type: 'string', format: 'date-time', 'x-cms-label': 'Ends at' },
    },
  });
  const add = (title: string, starts_at?: string) => send('POST', '/collections/shows/entries', { data: { title, starts_at } });
  await add('Party', '2026-12-31T19:00:00Z');
  await add('Course', '2026-06-01T08:30:00Z');
  await add('Concert', '2027-02-05T18:00:00Z');

  await page.goto(`${ORIGIN}/cms/admin/c/shows`);
  const heads = () => page.getByRole('columnheader').allInnerTexts();
  await expect.poll(heads).toEqual(['Title', 'Starts at', 'Updated', 'Status']);
  const dates = () => page.locator('tbody tr td:nth-child(2)').allInnerTexts();
  await expect.poll(async () => (await dates()).sort()).toEqual(['1 Jun 2026, 10:30', '31 Dec 2026, 20:00', '5 Feb 2027, 19:00']);

  await page.getByRole('button', { name: 'Starts at' }).click();
  await expect.poll(dates).toEqual(['1 Jun 2026, 10:30', '31 Dec 2026, 20:00', '5 Feb 2027, 19:00']);
  await page.getByRole('button', { name: 'Starts at' }).click();
  await expect.poll(dates).toEqual(['5 Feb 2027, 19:00', '31 Dec 2026, 20:00', '1 Jun 2026, 10:30']);
  expect(errors).toEqual([]);
});
