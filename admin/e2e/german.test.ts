/**
 * The admin in a German browser: every page speaks German, at the same address as in English.
 *
 * Runs against the host example, as editor.test.ts does.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';
import { texts } from '../test/texts';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 26_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const ADMIN = `${ORIGIN}/cms/admin`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-german-'));
  host = spawn(BIN, [`127.0.0.1:${PORT}`, dir, 'models', 'en,de'], { cwd: join(import.meta.dirname, '../..'), stdio: ['ignore', 'pipe', 'inherit'] });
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

/** What the admin says in English and says differently in German, without the texts that have gaps. */
const [en, de] = [texts('en'), texts('de')];
const german = new Set(Object.values(de));
/** The example's models name their collections and fields in English: that is their content. */
const own = ['pages', 'settings'].flatMap((name) => [...readFileSync(join(import.meta.dirname, `../../models/${name}.yaml`), 'utf8').matchAll(/label: *"?([^",}\n]+)/g)].map((x) => x[1]!.trim()));
const ENGLISH = new Set(Object.entries(en).flatMap(([key, text]) => (text != de[key] && !own.includes(text) && !text.includes('{') && !german.has(text) ? [text] : [])));

/** Everything a page says, to eyes and to screen readers. */
async function said(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [document.title];
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    while (walk.nextNode()) {
      const parent = walk.currentNode.parentElement;
      if (!parent || !['SCRIPT', 'STYLE', 'TEMPLATE'].includes(parent.tagName)) out.push(walk.currentNode.textContent ?? '');
    }
    for (const el of document.querySelectorAll('*')) for (const name of ['aria-label', 'title', 'placeholder', 'alt', 'data-tm-tooltip']) out.push(el.getAttribute(name) ?? '');
    return [...new Set(out.map((s) => s.trim()).filter(Boolean))];
  });
}

async function speaksGerman(page: Page, where: string): Promise<void> {
  await page.waitForLoadState('load');
  // Until it has loaded what it shows (some pages keep a connection open, so the network is never idle).
  for (let before = '', now = '-'; before != now; ) {
    before = now;
    await page.waitForTimeout(300);
    now = (await said(page)).join();
  }
  expect(await page.locator('html').getAttribute('lang'), where).toBe('de');
  const all = await said(page);
  // SAID=<file>: what every page says, to read through.
  if (process.env.SAID) appendFileSync(process.env.SAID, `== ${where}\n${all.join('\n')}\n`);
  expect(all.filter((s) => ENGLISH.has(s)), where).toEqual([]);
}

test('every page in a German browser', async () => {
  const context = await browser.newContext({ locale: 'de-DE' });
  const page = await context.newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  await page.goto(`${ADMIN}/login`);
  await speaksGerman(page, 'signing in');
  await page.goto(`${ORIGIN}/login?as=ana`);
  await page.waitForURL(`${ADMIN}/`);
  await speaksGerman(page, 'the start');

  // With a template to start from.
  const add = async (data: object) => (await page.request.post(`${ADMIN}/api/collections/pages/entries`, { data, headers: { 'x-cms-request': '1' } }).then((r) => r.json())) as { id: string };
  const templates = await add({ data: { title: 'Templates' } });
  await add({ data: { title: 'Notes' }, parent_id: templates.id });

  // A page is written, saved with a mistake the server finds, and put right.
  await page.goto(`${ADMIN}/c/pages/new`);
  await page.getByLabel(de['startFrom']!).waitFor();
  await speaksGerman(page, 'a new page');
  await page.getByRole('button', { name: 'Entwurf anlegen' }).click();
  await expect.poll(() => page.getByRole('alert').allInnerTexts().then((all) => all.join(' '))).toContain(de['say.required']);
  await speaksGerman(page, 'a new page with a mistake');
  await page.locator('#cms-title').fill('Hallo');
  await page.getByRole('button', { name: 'Entwurf anlegen' }).click();
  await page.waitForURL(/\/c\/pages\/[0-9A-Z]{20,}/);
  await speaksGerman(page, 'a draft');
  const entry = page.url();
  await page.getByRole('button', { name: 'Veröffentlichen', exact: true }).first().click();
  await expect.poll(async () => (await said(page)).includes(de['say.published']!)).toBe(true);
  await speaksGerman(page, 'a published page');
  await page.goto(`${entry.split('?')[0]}?compare=1`);
  await speaksGerman(page, 'its history');

  for (const path of ['c/pages', 'c/pages?view=list', 'media', 'search?q=Hallo', 'search?q=nichts', 'changes', 'trash/pages', 'users', 'types', 'types/pages', 'new-type', 'keys', 'webhooks', 'spaces', 's/settings', 'c/nope']) {
    await page.goto(`${ADMIN}/${path}`);
    await speaksGerman(page, path);
  }
  expect(errors).toEqual([]);
  await context.close();
});

test('a browser that asks for neither language gets English', async () => {
  const context = await browser.newContext({ locale: 'fr-FR' });
  const page = await context.newPage();
  await page.goto(`${ADMIN}/login`);
  expect(await page.locator('html').getAttribute('lang')).toBe('en');
  await context.close();
});
