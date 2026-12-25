/**
 * Shared spaces in a browser: create one, add people by email, write in it together, and what those who are not
 * in it get to see.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts, with a models folder of its own
 * (a shared tree and one kept in spaces). Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 22_000 + Math.floor(Math.random() * 1000);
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
  writeFileSync(join(dir, 'models', 'wiki.yaml'), `label: Wiki\nspaces: true\nx-cms-share-url: /w/{id}\n${WIKI}`);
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

const rail = (page: Page) => page.getByRole('navigation', { name: 'Content' });

/** Creates a space as whoever is signed in and gives back its id. */
async function newSpace(page: Page, name: string): Promise<string> {
  await rail(page).getByRole('link', { name: 'All spaces' }).click();
  await page.getByLabel('Name').fill(name);
  await page.getByRole('button', { name: 'Create space' }).click();
  await page.waitForURL(/\/spaces\/[^/?]+$/);
  return page.url().split('/').pop()!;
}

async function add(page: Page, email: string, role: string): Promise<void> {
  await page.getByLabel('Email address').fill(email);
  await page.getByRole('combobox', { name: 'Role', exact: true }).selectOption(role);
  await page.getByRole('button', { name: 'Add', exact: true }).click();
}

test('a space is shared by its members, each with a role of their own', async () => {
  // An editor makes a space, and someone who only reads in the CMS an owner of it, who writes in it.
  const eli = await signedIn('eli');
  const space = await newSpace(eli.page, 'Garden club');
  await add(eli.page, 'vi@example.com', 'owner');
  await expect.poll(() => eli.page.getByText('Vi Viewer is now in the space.').isVisible()).toBe(true);
  eli.done();
  const vi = await signedIn('vi');
  const { page } = vi;
  await rail(page).getByRole('link', { name: 'All spaces' }).click();
  await page.locator('main').getByRole('link', { name: 'Garden club' }).click();
  await page.waitForURL(/\/spaces\/[^/?]+$/);
  await add(page, 'bo@example.com', 'viewer');
  await expect.poll(() => page.getByText('Bo Author is now in the space.').isVisible()).toBe(true);
  await add(page, 'nobody@example.com', 'viewer');
  await expect.poll(() => page.getByRole('alert').getByText(/sign/).isVisible()).toBe(true);

  await rail(page).getByRole('group', { name: 'Garden club' }).getByRole('link', { name: 'Wiki' }).click();
  await expect.poll(() => page.getByText('Its members see what is published here.').isVisible()).toBe(true);
  await page.getByRole('button', { name: 'New', exact: true }).click();
  await page.getByLabel('Title').fill('Compost');
  await page.getByRole('button', { name: /^Choose/ }).first().click();
  await page.locator('#cms-media-picker input[type=file]').setInputFiles({ name: 'heap.png', mimeType: 'image/png', buffer: PNG });
  await expect.poll(() => page.locator('#cms-media-picker').isVisible()).toBe(false);
  await page.getByRole('button', { name: 'Create draft', exact: true }).click();
  await page.waitForURL(/\/c\/wiki\/[0-9A-Z]{26}\?space=/);
  const entry = page.url();
  expect(await page.getByRole('button', { name: 'Schedule…', exact: true }).count()).toBe(0);
  await expect.poll(() => page.getByRole('button', { name: 'Save draft', exact: true }).count()).toBe(1);
  await page.getByLabel('Title').fill('Compost heap');
  await page.getByRole('button', { name: 'Save draft', exact: true }).click();
  await expect.poll(() => page.getByText('Revision 2').isVisible()).toBe(true);
  // Who only reads there finds nothing until it is published.
  const bo = await signedIn('bo');
  await bo.page.goto(`${ORIGIN}/cms/admin/c/wiki?space=${space}`);
  await expect.poll(() => bo.page.getByText('Nothing here yet.').isVisible()).toBe(true);
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(() => page.getByText('Published', { exact: true }).isVisible()).toBe(true);
  await page.getByLabel('Title').fill('Compost corner');
  await page.getByRole('button', { name: 'Save draft', exact: true }).click();
  await expect.poll(() => page.getByText('Changed', { exact: true }).isVisible()).toBe(true);

  // A page below it, through the tree: it stays in the space.
  await page.goto(`${ORIGIN}/cms/admin/c/wiki?space=${space}`);
  await page.getByRole('button', { name: 'Add a page under Compost corner' }).click();
  await page.getByLabel('Title').fill('Worms');
  await page.getByRole('button', { name: 'Create and publish', exact: true }).click();
  await page.waitForURL(/\/c\/wiki\/[0-9A-Z]{26}\?space=/);
  await expect.poll(() => page.locator('li').getByText('Compost corner').count()).toBeGreaterThan(0);

  // It is not in the personal wiki, and its file not in the library.
  await rail(page).getByRole('link', { name: 'Wiki' }).first().click();
  await expect.poll(() => page.getByText('Only you see what is here, except for pages that you make public.').isVisible()).toBe(true);
  await expect.poll(() => page.getByText('Nothing here yet.').isVisible()).toBe(true);
  await rail(page).getByRole('link', { name: 'Media' }).click();
  await expect.poll(() => page.getByText('No files yet.').isVisible()).toBe(true);
  await page.getByRole('combobox', { name: 'Space', exact: true }).selectOption('Garden club');
  await expect.poll(() => page.getByText('heap.png').isVisible()).toBe(true);
  vi.done();

  // A viewer of the space reads what is published, whatever they may do elsewhere.
  await rail(bo.page).getByRole('link', { name: 'Garden club' }).click();
  await expect.poll(() => bo.page.getByRole('link', { name: 'Compost heap', exact: true }).count()).toBe(1);
  await expect.poll(() => bo.page.getByText('You can read here, but not change anything.').isVisible()).toBe(true);
  expect(await bo.page.getByRole('button', { name: 'New', exact: true }).count()).toBe(0);
  expect(await bo.page.getByText('Compost corner').count()).toBe(0);
  await bo.page.getByRole('link', { name: 'Compost heap', exact: true }).click();
  await expect.poll(() => bo.page.getByRole('heading', { name: 'Compost heap' }).isVisible()).toBe(true);
  expect(await bo.page.getByRole('button', { name: 'Save draft', exact: true }).count()).toBe(0);
  await bo.page.goto(`${ORIGIN}/cms/admin/search?q=compost&space=${space}`);
  await expect.poll(() => bo.page.getByRole('link', { name: 'Compost heap' }).count()).toBe(1);
  await bo.page.goto(`${ORIGIN}/cms/admin/changes?space=${space}`);
  await expect.poll(() => bo.page.getByRole('link', { name: 'Worms' }).count()).toBeGreaterThan(0);

  // An owner makes them an editor.
  await page.goto(`${ORIGIN}/cms/admin/spaces/${space}`);
  await page.getByLabel('Role of Bo Author').selectOption('editor');
  await expect.poll(() => page.getByText('Bo Author is now an editor.').isVisible()).toBe(true);
  await bo.page.goto(entry);
  await expect.poll(() => bo.page.getByRole('button', { name: 'Save draft', exact: true }).count()).toBe(1);
  // The list of spaces has no form for someone who may not create one.
  await rail(bo.page).getByRole('link', { name: 'All spaces' }).click();
  await expect.poll(() => bo.page.locator('main').getByRole('link', { name: 'Garden club' }).isVisible()).toBe(true);
  expect(await bo.page.getByRole('button', { name: 'Create space' }).count()).toBe(0);
  bo.done();

  // Someone else finds nothing, not even an admin.
  const ana = await signedIn('ana');
  await ana.page.goto(entry);
  await expect.poll(() => ana.page.getByText('This entry does not exist, or was deleted.').isVisible()).toBe(true);
  await ana.page.goto(`${ORIGIN}/cms/admin/c/wiki?space=${space}`);
  await expect.poll(() => ana.page.getByText('There is no such space, or you are not in it.').isVisible()).toBe(true);
  ana.done();
});

test('an admin helps a space without reading it, and its owner deletes it', async () => {
  const eli = await signedIn('eli');
  const space = await newSpace(eli.page, 'Book club');
  await rail(eli.page).getByRole('group', { name: 'Book club' }).getByRole('link', { name: 'Wiki' }).click();
  await eli.page.getByRole('button', { name: 'New', exact: true }).click();
  await eli.page.getByLabel('Title').fill('Reading list');
  await eli.page.getByRole('button', { name: 'Create draft', exact: true }).click();
  await eli.page.waitForURL(/\/c\/wiki\/[0-9A-Z]{26}\?space=/);

  const ana = await signedIn('ana');
  await rail(ana.page).getByRole('link', { name: 'All spaces' }).click();
  const row = ana.page.getByRole('row', { name: /Book club/ });
  await expect.poll(() => row.textContent()).toMatch(/Eli Editor.*1 person · 1 page · 0 files/s);
  await row.getByRole('link', { name: 'Book club' }).click();
  await expect.poll(() => ana.page.getByText(/You are not in this space/).isVisible()).toBe(true);
  expect(await ana.page.getByRole('button', { name: 'Open Wiki' }).count()).toBe(0);
  await ana.page.getByLabel('Email address').fill('bo@example.com');
  await ana.page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect.poll(() => ana.page.locator('main li').getByText('Bo Author').isVisible()).toBe(true);
  ana.done();

  await eli.page.goto(`${ORIGIN}/cms/admin/spaces/${space}`);
  eli.page.on('dialog', (d) => void d.accept());
  await eli.page.getByRole('button', { name: 'Delete space' }).click();
  await expect.poll(() => eli.page.getByText('still has 1 page.').isVisible()).toBe(true);
  await eli.page.getByRole('button', { name: 'Delete it with everything' }).click();
  await eli.page.waitForURL(`${ORIGIN}/cms/admin/spaces`);
  await expect.poll(() => eli.page.getByRole('button', { name: 'Create space' }).isVisible()).toBe(true);
  await expect.poll(() => eli.page.getByRole('link', { name: 'Book club' }).count()).toBe(0);
  eli.done();
});

test('a page is made public, changed, published again and closed', async () => {
  const eli = await signedIn('eli');
  const { page } = eli;
  page.on('dialog', (d) => void d.accept());
  await newSpace(page, 'Bike club');
  await rail(page).getByRole('group', { name: 'Bike club' }).getByRole('link', { name: 'Wiki' }).click();
  await page.getByRole('button', { name: 'New', exact: true }).click();
  await page.getByLabel('Title').fill('Fix a flat');
  await page.getByRole('button', { name: 'Create draft', exact: true }).click();
  await page.waitForURL(/\/c\/wiki\/[0-9A-Z]{26}\?space=/);
  const id = new URL(page.url()).pathname.split('/').pop()!;

  // What someone without a session gets.
  const read = async () => {
    const res = await fetch(`${ORIGIN}/cms/api/v1/wiki/${id}`);
    return res.ok ? ((await res.json()) as { data: { title: string } }).data.title : res.status;
  };
  expect(await read()).toBe(404);
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const address = page.getByRole('link', { name: `${ORIGIN}/w/${id}` });
  expect(await address.count()).toBe(0);
  expect(await button('Stop sharing').count()).toBe(0);
  // Published is for the people in the space; only then can it be made public.
  expect(await button('Make public').isDisabled()).toBe(true);
  await button('Publish').click();
  await expect.poll(() => button('Make public').isEnabled()).toBe(true);
  expect(await read()).toBe(404);
  await button('Make public').click();
  await expect.poll(() => address.isVisible()).toBe(true);
  expect(await read()).toBe('Fix a flat');
  for (const name of ['Schedule…', 'Preview']) expect(await button(name).count()).toBe(0);

  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'], { origin: ORIGIN });
  await button('Copy link').click();
  await expect.poll(() => page.getByText('Copied.').isVisible()).toBe(true);
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(`${ORIGIN}/w/${id}`);

  // Saving changes nothing for visitors until it is published.
  await page.getByLabel('Title').fill('Fix a flat tyre');
  await button('Save draft').click();
  await expect.poll(() => page.getByText('Changed', { exact: true }).isVisible()).toBe(true);
  expect(await read()).toBe('Fix a flat');
  await button('Publish').click();
  await expect.poll(() => page.getByText('Published', { exact: true }).isVisible()).toBe(true);
  expect(await read()).toBe('Fix a flat tyre');

  await rail(page).getByRole('group', { name: 'Bike club' }).getByRole('link', { name: 'Wiki' }).click();
  await expect.poll(() => page.locator('main').getByText('Public', { exact: true }).isVisible()).toBe(true);
  await page.getByRole('link', { name: 'Fix a flat tyre', exact: true }).click();
  await button('Stop sharing').click();
  await expect.poll(() => button('Make public').isVisible()).toBe(true);
  expect(await address.count()).toBe(0);
  expect(await read()).toBe(404);
  // It stays published for the space.
  expect(await page.getByText('Published', { exact: true }).isVisible()).toBe(true);
  eli.done();
});
