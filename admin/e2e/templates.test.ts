/**
 * Templates in a browser: a new page starts from one of the pages below `x-cms-templates`.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 18_000 + Math.floor(Math.random() * 1000);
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

const add = (page: Page, data: object, more: object = {}) =>
  page.request
    .post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data, ...more }, headers: { 'x-cms-request': '1' } })
    .then((r) => r.json());

test('a new page starts from a template and keeps what was typed', async () => {
  const page = await browser.newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(`${ORIGIN}/login?as=bo`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);

  // Without a page at /templates there is nothing to choose.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').waitFor();
  await page.waitForLoadState('networkidle');
  expect(await page.getByLabel('Start from').count()).toBe(0);

  const templates = await add(page, { title: 'Templates' });
  await add(page, { title: 'Meeting notes', summary: 'Who met, and why', body: '## Decisions\n\n## Next steps', tags: ['meeting'] }, { parent_id: templates.id });
  await add(page, { title: 'Service runbook', owner: 'ops', steps: [{ type: 'step', title: 'Look at the logs' }] }, { parent_id: templates.id, type: 'runbook' });
  const team = await add(page, { title: 'Team' });

  await page.goto(`${ORIGIN}/cms/admin/c/pages/new?parent=${team.id}`);
  const from = page.getByLabel('Start from');
  await from.waitFor();
  expect(await from.locator('option').allInnerTexts()).toEqual(['Blank page', 'Meeting notes', 'Service runbook']);
  await page.getByLabel('Title').fill('Monday');

  await from.selectOption({ label: 'Service runbook' });
  await expect.poll(() => page.getByLabel('Owner').inputValue()).toBe('ops');
  expect(await page.getByLabel('Page type').inputValue()).toBe('runbook');

  await from.selectOption({ label: 'Meeting notes' });
  await expect.poll(() => page.getByLabel('Summary').inputValue()).toBe('Who met, and why');
  expect(await page.getByLabel('Owner').count()).toBe(0);
  expect(await page.getByLabel('Title').inputValue()).toBe('Monday');
  await expect.poll(() => page.getByRole('heading', { name: 'Decisions' }).count()).toBe(1);

  await page.getByRole('button', { name: 'Create draft' }).click();
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const saved = await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${page.url().split('/').pop()}`).then((r) => r.json());
  expect(saved).toMatchObject({
    path: 'team/monday', type: 'page', status: 'draft',
    data: { title: 'Monday', summary: 'Who met, and why', body: '## Decisions\n\n## Next steps', tags: ['meeting'] },
  });
  expect(saved.data.steps ?? null).toBeNull();
  expect(await from.count()).toBe(0);
  expect(errors).toEqual([]);
});
