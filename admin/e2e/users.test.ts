/**
 * The Users page and Sign out, in a browser: someone new signs in without a role, an admin gives
 * them one, and everyone signs out with the host's own sign-out. Runs against the host example like
 * editor.test.ts (build it first).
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
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-users-'));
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

async function signedIn(user: string): Promise<{ page: Page; done: () => void; ignore: (r: RegExp) => void }> {
  const page = await browser.newPage();
  let errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return {
    page,
    done: () => expect(errors).toEqual([]),
    ignore: (r: RegExp) => void (errors = errors.filter((e) => !r.test(e))),
  };
}

test('someone new waits for a role, an admin gives them one', async () => {
  const cy = await signedIn('cy');
  await expect.poll(() => cy.page.getByText('No access yet').isVisible()).toBe(true);
  // Only admins see the Users page in the rail.
  expect(await cy.page.getByRole('link', { name: 'Users' }).count()).toBe(0);

  const ana = await signedIn('ana');
  await ana.page.getByRole('link', { name: 'Users' }).click();
  await ana.page.waitForURL(`${ORIGIN}/cms/admin/users`);
  const role = ana.page.getByLabel('Role of Cy Newcomer');
  await expect.poll(() => role.inputValue()).toBe('');
  await role.selectOption('editor');
  await expect.poll(() => ana.page.getByRole('status').filter({ hasText: 'Cy Newcomer is now an editor.' }).count()).toBe(1);

  await cy.page.reload();
  await expect.poll(() => cy.page.getByText('No access yet').count()).toBe(0);
  const me = await cy.page.evaluate(async () => (await fetch('/cms/admin/api/me')).json());
  expect(me.role).toBe('editor');

  // Removing them takes the role away again; signing in again starts without one.
  await ana.page.reload();
  ana.page.once('dialog', (d) => void d.accept());
  await ana.page.getByRole('button', { name: 'Remove Cy Newcomer' }).click();
  await expect.poll(() => ana.page.getByRole('status').filter({ hasText: 'Cy Newcomer was removed.' }).count()).toBe(1);
  await cy.page.reload();
  await expect.poll(() => cy.page.getByText('No access yet').isVisible()).toBe(true);

  ana.done();
  cy.done();
  await ana.page.close();
  await cy.page.close();
});

test('the menu leads back to the host, for those it is for', async () => {
  const eli = await signedIn('eli');
  await eli.page.getByRole('navigation').getByRole('link', { name: 'Back to the host' }).click();
  await eli.page.waitForURL(`${ORIGIN}/login`);
  eli.done();
  await eli.page.close();
  const bo = await signedIn('bo');
  await bo.page.getByRole('button', { name: 'Sign out' }).waitFor();
  expect(await bo.page.getByRole('link', { name: 'Back to the host' }).count()).toBe(0);
  bo.done();
  await bo.page.close();
});

test('Sign out goes through the host', async () => {
  const eli = await signedIn('eli');
  await eli.page.getByRole('button', { name: 'Sign out' }).click();
  await eli.page.waitForURL(`${ORIGIN}/login`);
  const r = await eli.page.evaluate(async () => (await fetch('/cms/admin/api/me')).status);
  expect(r).toBe(401);
  // temper's cross-document view transition (`@view-transition`) has nothing to go to on the host's plain
  // page, and Chromium reports that as an error; it is not the admin's.
  eli.ignore(/^Transition was aborted/);
  eli.done();
  await eli.page.close();
});
