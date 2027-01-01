/**
 * M8 in a browser: the page tree (open and close, add a child page, move), the link picker, the
 * "Linked from" list, the warning before deleting a linked page, search, and a list that fits a phone.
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

/** A tab signed in as `user`, failing the test on any script error. */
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

const save = (page: Page) => page.getByRole('button', { name: /^(Save|Create) draft$/ }).click();
const api = (page: Page, path: string) => page.request.get(`${ORIGIN}/cms/admin/api${path}`).then((r) => r.json());


const write = (page: Page, method: 'post' | 'patch', path: string, data: unknown) =>
  page.request[method](`${ORIGIN}/cms/admin/api${path}`, { data, headers: { 'x-cms-request': '1' } }).then((r) => r.json());

test('the page tree: open and close, add a child page, move a page', async () => {
  const { page, done } = await signedIn('eli');
  const guides = await write(page, 'post', '/collections/pages/entries', { data: { title: 'Guides' } });
  await write(page, 'post', '/collections/pages/entries', { data: { title: 'Setup' }, parent_id: guides.id });
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  const item = (name: string) => page.locator('.cms-tree-row').filter({ has: page.getByRole('link', { name, exact: true }) });
  await expect.poll(() => item('Setup').count()).toBe(1);
  expect(await item('Setup').innerText()).toContain('/guides/setup');

  // Closing Guides hides Setup; opening shows it again.
  await page.getByRole('button', { name: 'Close Guides' }).click();
  await expect.poll(() => item('Setup').count()).toBe(0);
  await page.getByRole('button', { name: 'Open Guides' }).click();
  await expect.poll(() => item('Setup').count()).toBe(1);

  // A new page under Guides.
  await page.getByRole('button', { name: 'Add a page under Guides' }).click();
  await page.waitForURL(/\/c\/pages\/new\?parent=/);
  await page.getByLabel('Title').fill('Linux');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const linux = await api(page, `/collections/pages/entries/${page.url().split('/').pop()}`);
  expect(linux.path).toBe('guides/linux');

  // Move Setup to the top level, after Guides.
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await page.getByRole('button', { name: 'Move Setup' }).click();
  const dialog = page.getByRole('dialog', { name: 'Move “Setup”' });
  await dialog.getByLabel('Parent page').selectOption({ label: 'Top level' });
  await dialog.getByLabel('Place').selectOption({ label: 'After “Guides”' });
  await dialog.getByRole('button', { name: 'Move', exact: true }).click();
  await expect.poll(async () => (await item('Setup').innerText()).includes('/guides/setup')).toBe(false);
  const tree = await api(page, '/collections/pages/tree');
  const paths = tree.items.map((n: { path: string }) => n.path);
  expect(paths.indexOf('setup')).toBe(paths.indexOf('guides/linux') + 1);

  // A search shows a flat list with paths instead.
  await page.getByRole('searchbox', { name: 'Search titles' }).fill('Linux');
  await expect.poll(() => page.getByRole('row').filter({ hasText: 'guides/linux' }).count()).toBe(1);
  done();
});

test('the page tree by drag and drop: reorder a group, drop a page onto another or to the top', async () => {
  const { page, done } = await signedIn('eli');
  const add = (title: string, parent?: string) =>
    write(page, 'post', '/collections/pages/entries', { data: { title }, parent_id: parent ?? null });
  const shelf = await add('Shelf');
  const alpha = await add('Alpha', shelf.id);
  await add('Alpha one', alpha.id);
  await add('Beta', shelf.id);
  await add('Gamma', shelf.id);
  await page.setViewportSize({ width: 1100, height: 1200 });
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  const row = (name: string) => page.locator('.cms-tree-row').filter({ has: page.getByRole('link', { name, exact: true }) });
  await expect.poll(() => row('Alpha one').count()).toBe(1);
  const under = async (id: string) =>
    ((await api(page, '/collections/pages/tree')).items as { parent_id: string | null; title: string }[])
      .filter((n) => (n.parent_id ?? '') == id)
      .map((n) => n.title);

  // A pointer on Gamma's handle, between Alpha (whose own page is open below it) and Beta.
  const drag = async (from: { x: number; y: number }, to: { x: number; y: number }) => {
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(from.x + 10, from.y + 10, { steps: 3 });
    await page.mouse.move(to.x, to.y, { steps: 12 });
    await page.mouse.up();
  };
  const centre = async (l: ReturnType<Page['locator']>) => {
    const b = (await l.boundingBox())!;
    return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
  };
  await row('Gamma').hover();
  const gamma = await centre(page.getByRole('button', { name: 'Reorder Gamma', exact: true }));
  const betaBox = (await row('Beta').boundingBox())!;
  await drag(gamma, { x: gamma.x, y: betaBox.y + 3 });
  await expect.poll(() => under(shelf.id)).toEqual(['Alpha', 'Gamma', 'Beta']);

  // The tree follows once the move is saved.
  const shown = () => page.locator('.cms-tree-row a').allInnerTexts();
  const order = async () => (await shown()).filter((t) => ['Alpha', 'Beta', 'Gamma'].includes(t));
  await expect.poll(order).toEqual(['Alpha', 'Gamma', 'Beta']);

  // The keyboard: Beta up one place.
  await page.getByRole('button', { name: 'Reorder Beta', exact: true }).focus();
  for (const key of ['Space', 'ArrowUp', 'Space']) await page.keyboard.press(key);
  await expect.poll(() => under(shelf.id)).toEqual(['Alpha', 'Beta', 'Gamma']);
  await expect.poll(order).toEqual(['Alpha', 'Beta', 'Gamma']);

  // A title dropped onto a page goes last below it; a page cannot go below itself.
  await drag(await centre(row('Gamma').locator('.cms-tree-title')), await centre(row('Alpha')));
  await expect.poll(() => under(alpha.id)).toEqual(['Alpha one', 'Gamma']);
  const alphaTitle = await centre(row('Alpha').locator('.cms-tree-title'));
  await page.mouse.move(alphaTitle.x, alphaTitle.y);
  await page.mouse.down();
  await page.mouse.move(alphaTitle.x + 10, alphaTitle.y + 10, { steps: 3 });
  const one = await centre(row('Alpha one'));
  await page.mouse.move(one.x, one.y, { steps: 12 });
  expect(await row('Alpha one').getAttribute('aria-disabled')).toBe('true');
  await page.mouse.up();
  await page.waitForTimeout(300);
  expect(await under(alpha.id)).toEqual(['Alpha one', 'Gamma']);

  // Onto "Top level", which shows while a page is dragged.
  const from = await centre(row('Alpha one').locator('.cms-tree-title'));
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x + 10, from.y + 10, { steps: 3 });
  const top = page.getByText('Top level', { exact: true });
  await top.waitFor();
  const t = await centre(top);
  await page.mouse.move(t.x, t.y, { steps: 12 });
  await page.mouse.up();
  await expect.poll(async () => (await under('')).includes('Alpha one')).toBe(true);
  expect(await top.count()).toBe(0);
  done();
});

test('links: the picker, "Linked from", and the warning before deleting a linked page', async () => {
  const { page, done } = await signedIn('eli');
  page.on('dialog', (d) => void d.accept());
  const target = await write(page, 'post', '/collections/pages/entries', { data: { title: 'Glossary' } });
  const home = await write(page, 'post', '/collections/pages/entries', { data: { title: 'Welcome', body: 'Read this:' } });

  // Insert a link with the picker.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${home.id}`);
  const body = page.getByRole('textbox', { name: 'Body' });
  await expect.poll(() => body.innerText()).toBe('Read this:');
  await body.click();
  await page.keyboard.press('End');
  await page.keyboard.type(' ');
  await page.getByRole('button', { name: 'Link to a page from Body' }).click();
  const picker = page.getByRole('dialog', { name: 'Link to a page' });
  await picker.getByLabel('Find a page').fill('Glossary');
  await picker.getByRole('button', { name: 'Link to Glossary' }).click();
  await expect.poll(() => body.locator('a', { hasText: 'Glossary' }).getAttribute('data-href')).toBe(`entry:${target.id}`);
  await page.getByPlaceholder('What changed? (optional)').fill('Linked the glossary');
  await save(page);
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${home.id}`)).data.body).toBe(
    `Read this: [Glossary](entry:${target.id}~glossary)`,
  );
  const revs = await api(page, `/collections/pages/entries/${home.id}/revisions`);
  expect(revs.items[0].message).toBe('Linked the glossary');

  // The card at the link names the page, and opens it.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${home.id}`);
  await body.locator('a', { hasText: 'Glossary' }).click();
  const open = body.page().getByRole('link', { name: /^Open/ });
  await expect.poll(() => open.getAttribute('href')).toBe(`/cms/admin/c/pages/${target.id}`);

  // The target lists it under "Linked from".
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${target.id}`);
  const linkedFrom = page.getByRole('region', { name: 'Linked from' });
  await expect.poll(() => linkedFrom.getByRole('link', { name: 'Welcome' }).count()).toBe(1);

  // Deleting it warns first; "Delete anyway" deletes.
  await page.getByRole('button', { name: 'Delete' }).click();
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('One page links here.');
  await page.getByRole('button', { name: 'Delete anyway' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/c/pages`);
  const r = await page.request.get(`${ORIGIN}/cms/admin/api/collections/pages/entries/${target.id}`);
  expect(r.status()).toBe(404);
  // Its address says so, and offers no form to fill in. A new page has one again.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${target.id}`);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('does not exist, or was deleted');
  expect(await page.locator('#cms-save').isVisible()).toBe(false);
  expect(await page.getByRole('heading', { level: 1 }).innerText()).toBe('Pages');
  await page.getByRole('link', { name: 'Pages' }).first().click();
  await page.getByRole('button', { name: 'New', exact: true }).click();
  await expect.poll(() => page.locator('#cms-save').isVisible()).toBe(true);

  // The list filter finds the page whose link broke.
  await page.goto(`${ORIGIN}/cms/admin/c/pages?links=broken`);
  await expect.poll(() => page.getByRole('row').filter({ hasText: 'Welcome' }).count()).toBe(1);
  done();
});

test('search finds words in page bodies', async () => {
  const { page, done } = await signedIn('eli');
  await write(page, 'post', '/collections/pages/entries', { data: { title: 'Kitchen', body: 'The **espresso** machine lives here.' } });
  await page.getByRole('navigation').getByRole('link', { name: 'Search' }).click();
  await page.getByRole('searchbox', { name: 'Search all content' }).fill('espresso');
  const hit = page.getByRole('listitem').filter({ has: page.getByRole('link', { name: 'Kitchen' }) });
  await expect.poll(() => hit.count()).toBe(1);
  expect(await hit.locator('mark').innerText()).toBe('espresso');
  done();
});

test('on a phone, the list scrolls inside itself and the page does not widen', async () => {
  const { page, done } = await signedIn('eli');
  await page.setViewportSize({ width: 360, height: 740 });
  await write(page, 'post', '/collections/pages/entries', { data: { title: 'A page with a rather long title that goes on' } });
  await page.goto(`${ORIGIN}/cms/admin/c/pages?q=rather`);
  await expect.poll(() => page.getByRole('row').count()).toBeGreaterThan(1);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360);
  done();
});

test('page types: pick a type, its own fields, children get an allowed type', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  const type = page.getByLabel('Page type');
  await expect.poll(() => type.inputValue()).toBe('page');
  await expect.poll(() => page.getByLabel('Owner').count()).toBe(0);

  // A runbook shows (and needs) its owner.
  await type.selectOption('runbook');
  await page.getByLabel('Title').fill('Deploys');
  await save(page);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Owner');
  await page.getByLabel('Owner').fill('platform');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const deploys = await api(page, `/collections/pages/entries/${page.url().split('/').pop()}`);
  expect(deploys.type).toBe('runbook');
  expect(deploys.data.owner).toBe('platform');

  // The tree shows the type; a page added under a runbook starts as a runbook.
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  const item = page.locator('.cms-tree-row').filter({ has: page.getByRole('link', { name: 'Deploys', exact: true }) });
  await expect.poll(() => item.innerText()).toContain('Runbook');
  await page.getByRole('button', { name: 'Add a page under Deploys' }).click();
  await page.waitForURL(/\/c\/pages\/new\?parent=.*type=runbook/);
  await expect.poll(() => page.getByLabel('Page type').inputValue()).toBe('runbook');

  // A plain page cannot go there: the server says why, on the type.
  await page.getByLabel('Page type').selectOption('page');
  await page.getByLabel('Title').fill('Notes');
  await save(page);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('cannot go under a Runbook');
  done();
});
