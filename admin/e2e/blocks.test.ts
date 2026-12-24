/**
 * Content blocks (M12) in a browser: a runbook's `steps`, items of several kinds added, edited inline,
 * checked, closed, removed and reordered with the keyboard and a pointer (sinter-alloy's sortable).
 *   cargo build -p hazel-cms --example host && npm run e2e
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

async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage({ viewport: { width: 1200, height: 1000 } });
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
const kinds = (page: Page) => page.locator('.cms-block strong').allInnerTexts();

test('an editor builds a list of steps of several kinds and reorders it', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new?type=runbook`);
  await page.getByLabel('Title', { exact: true }).fill('Deploy');
  await page.getByLabel('Owner').fill('ops');
  const steps = page.getByRole('group', { name: 'Steps' });
  for (const k of ['Step', 'Command', 'Check']) await steps.getByRole('button', { name: `Add ${k} to Steps` }).click();
  expect(await kinds(page)).toEqual(['Step', 'Command', 'Check']);

  // Each item's required fields are named, in the summary and at the field.
  await save(page);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Steps 2 › Command: Required');
  const command = page.getByRole('textbox', { name: 'Command' });
  expect(await command.getAttribute('aria-invalid')).toBe('true');

  // Typed key by key: the field keeps the focus.
  await page.getByRole('textbox', { name: 'Title' }).nth(1).fill('Prepare the release');
  await command.click();
  await page.keyboard.type('make deploy');
  expect(await command.inputValue()).toBe('make deploy');
  await page.getByRole('textbox', { name: 'What to check' }).fill('Health page is green');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const id = page.url().split('/').pop()!;
  const types = async () => ((await api(page, `/collections/pages/entries/${id}`)).data.steps as { type: string }[]).map((s) => s.type);
  expect(await types()).toEqual(['step', 'command', 'check']);

  // The keyboard: pick the command up, move it to the top, drop it; the handle keeps the focus.
  await page.getByRole('button', { name: 'Move Command 2', exact: true }).focus();
  for (const key of ['Space', 'ArrowUp', 'Space']) await page.keyboard.press(key);
  await expect.poll(() => kinds(page)).toEqual(['Command', 'Step', 'Check']);
  await expect.poll(() => page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toBe('Move Command 1');

  // A pointer: with the items closed, drag the check above everything.
  for (const name of ['Command 1', 'Step 2', 'Check 3']) await page.getByRole('button', { name: `Close ${name}` }).click();
  const handle = page.getByRole('button', { name: 'Move Check 3', exact: true });
  await handle.evaluate((el) => el.scrollIntoView({ block: 'center' }));
  const from = (await handle.boundingBox())!;
  const top = (await page.locator('.cms-block').first().boundingBox())!;
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(from.x + 5, top.y + 5, { steps: 12 });
  await page.mouse.up();
  await expect.poll(() => kinds(page)).toEqual(['Check', 'Command', 'Step']);
  await save(page);
  await expect.poll(types).toEqual(['check', 'command', 'step']);

  // Closed, an item shows its first text; removed, it is gone on save.
  await expect.poll(() => page.locator('.cms-block').nth(1).innerText()).toContain('make deploy');
  expect(await page.getByRole('textbox', { name: 'Command' }).count()).toBe(0);
  await page.getByRole('button', { name: 'Remove Check 1' }).click();
  await save(page);
  await expect.poll(types).toEqual(['command', 'step']);
  done();
});
