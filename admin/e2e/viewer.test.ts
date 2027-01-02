/**
 * The admin for someone who only reads: the pages, the values of an entry and its history, and nothing
 * to change any of it. Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 27_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

const PAGES = `label: Pages
kind: tree
title_field: title
slug_field: slug
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  steps:
    type: array
    items:
      oneOf:
        - type: object
          title: Step
          required: [type]
          properties:
            type: { const: step }
            what: { type: string, title: What }
`;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-viewer-'));
  mkdirSync(join(dir, 'models'));
  writeFileSync(join(dir, 'models', 'pages.yaml'), PAGES);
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

async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await (await browser.newContext()).newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

/** A request as the page's user: its status and body. */
const send = (page: Page, method: string, path: string, body?: unknown) =>
  page.evaluate(
    async ([method, path, body]) => {
      const headers = { 'content-type': 'application/json', 'x-cms-request': '1' };
      const r = await fetch(`/cms/admin/api${path}`, { method, headers, body: body ? JSON.stringify(body) : null });
      return { status: r.status, body: await r.json().catch(() => null) };
    },
    [method, path, body] as const,
  );

test('a viewer reads everything and is offered no change', async () => {
  const eli = await signedIn('eli');
  const data = { title: 'Handbook', slug: 'handbook', body: '## Start here\n\nRead **this**.', steps: [{ type: 'step', what: 'Open the door' }] };
  const made = await send(eli.page, 'POST', '/collections/pages/entries', { data });
  expect(made.status, JSON.stringify(made.body)).toBe(201);
  const again = await send(eli.page, 'PATCH', `/collections/pages/entries/${made.body.id}`, { data: { title: 'The handbook' } });
  expect(again.status, JSON.stringify(again.body)).toBe(200);
  await eli.page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await eli.page.getByRole('button', { name: 'Move The handbook' }).waitFor();
  eli.done();

  const { page, done } = await signedIn('vi');
  const main = page.getByRole('main');
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await main.getByRole('link', { name: 'The handbook' }).waitFor();
  expect(await main.getByRole('button', { name: /New|Move|Reorder/ }).count()).toBe(0);
  expect(await main.getByRole('button', { name: /^Add a page/ }).count()).toBe(0);

  await main.getByRole('link', { name: 'The handbook' }).click();
  await main.getByRole('heading', { name: 'Start here' }).waitFor();
  expect(await main.locator('strong', { hasText: /^this$/ }).count()).toBe(1);
  expect(await main.getByText('Open the door').isVisible()).toBe(true);
  await main.getByRole('button', { name: 'Changes in revision 2' }).waitFor();
  expect(await main.getByRole('button', { name: /Save|Publish|Schedule|Delete|Preview|Restore/ }).count()).toBe(0);
  // The one thing to write in is a comment.
  await main.getByRole('textbox', { name: 'Write a comment' }).waitFor();
  expect(await main.getByRole('textbox').count()).toBe(1);

  await page.goto(`${ORIGIN}/cms/admin/media`);
  await main.getByText('No files yet.').waitFor();
  expect(await main.locator('input[type=file]').count()).toBe(0);

  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await main.getByText('You can read here, but not add anything.').waitFor();
  expect((await send(page, 'POST', '/collections/pages/entries', { data })).status).toBe(403);
  done();
});
