/**
 * The M3 promise, in a browser: an editor signs in, creates, edits and saves entries of the sample
 * models without touching JSON, sees validation errors, and resolves a conflict.
 *
 * Runs the admin as embedded in a host app at `/cms` (crates/hazel-cms/examples/host.rs), so the
 * base path is replaced and the host's sign-in is used. Build it first:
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

/** A tab signed in as `user`, failing the test on any script error. Without `live`, as behind a proxy that lets no
 *  WebSocket through: what others save is merged then (live editing itself is in live.test.ts). */
async function signedIn(user: string, live = true): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage();
  if (!live) await page.routeWebSocket(/\/live/, (ws) => ws.close());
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

test('signed out, the admin sends you to the host app\'s sign-in and back', async () => {
  const page = await browser.newPage();
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await page.waitForURL(/\/login\?next=/);
  expect(new URL(page.url()).searchParams.get('next')).toBe('/cms/admin/c/pages');
  await page.getByRole('link', { name: 'Sign in as Eli Editor' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/c/pages`);
  await expect.poll(() => page.getByRole('heading', { level: 1 }).textContent()).toBe('Pages');
  await page.close();
});

test('pages fade into each other without an error when the stylesheet is slow', async () => {
  const { page, done } = await signedIn('eli');
  await page.route(/\.css$/, async (r) => {
    await new Promise((go) => setTimeout(go, 200));
    await r.continue();
  });
  for (const to of ['c/pages', 'media', 'search', 'c/pages/new', 'c/pages', 'media', 'login', 'c/pages']) {
    await page.evaluate((url) => location.assign(url), `${ORIGIN}/cms/admin/${to}`);
    await page.waitForURL(`${ORIGIN}/cms/admin/${to}`);
  }
  done();
  await page.close();
});

test('a page shows no text before its words are there', async () => {
  const { page, done } = await signedIn('ana');
  const { id, rev } = await (await page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data: { title: 'Lunch' } }, headers: { 'x-cms-request': '1' } })).json();
  await page.request.delete(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`, { headers: { 'x-cms-request': '1', 'if-match': `"${rev}"` } });
  await page.request.post(`${ORIGIN}/cms/admin/api/webhooks`, { data: { name: 'Site', url: 'https://example.com/hook' }, headers: { 'x-cms-request': '1' } });
  // The texts that the helpers use are in a file of their own, here a slow one.
  await page.route(/\/en-m-/, async (r) => {
    await new Promise((go) => setTimeout(go, 400));
    await r.continue();
  });
  await page.addInitScript(() => {
    const names = ((window as unknown as { names: string[] }).names = []) as string[];
    const look = () => names.push(...(document.body?.innerText.match(/\b(say|types|error|field)\.[a-z]\w+/g) ?? []));
    new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true });
  });
  for (const [to, shows] of [['', 'tree'], ['changes', 'Ana Admin deleted this'], ['trash/pages', 'Lunch'], ['webhooks', 'Site']]) {
    await page.goto(`${ORIGIN}/cms/admin/${to}`);
    await page.getByRole('main').getByText(shows!).first().waitFor();
    expect(await page.evaluate(() => (window as unknown as { names: string[] }).names)).toEqual([]);
  }
  done();
  await page.close();
});

test('an editor creates, edits and saves a page, with validation errors and a conflict', async () => {
  const { page, done } = await signedIn('eli', false);
  await page.getByRole('navigation').getByRole('link', { name: 'Pages' }).click();
  await page.getByRole('button', { name: 'New' }).click();
  await page.waitForURL(/\/cms\/admin\/c\/pages\/new$/);

  // Nothing filled in: the required title is named, in the summary and at the field.
  await save(page);
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Title: Required');
  const title = page.getByLabel('Title');
  expect(await title.getAttribute('aria-invalid')).toBe('true');
  expect(await title.getAttribute('aria-describedby')).toBe('cms-title-error');
  // The summary links to the field.
  await page.getByRole('link', { name: 'Title: Required' }).click();
  await expect.poll(() => title.evaluate((el) => el === document.activeElement)).toBe(true);

  // Every widget of the page model, by keyboard and label only.
  await title.fill('Getting started');
  await page.getByLabel('Summary').fill('First steps.');
  // The text as it will look: bold is bold, and saved as Markdown.
  const text = page.getByRole('textbox', { name: 'Body' });
  await text.click();
  await page.keyboard.type('Hello ');
  await page.keyboard.press('Control+b');
  await page.keyboard.type('world');
  expect(await text.locator('strong').textContent()).toBe('world');
  await page.getByRole('textbox', { name: 'Tags' }).fill('intro');
  await page.keyboard.press('Enter');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const id = page.url().split('/').pop()!;
  let entry = await api(page, `/collections/pages/entries/${id}`);
  expect(entry.data).toEqual({ title: 'Getting started', slug: 'getting-started', summary: 'First steps.', body: 'Hello **world**', tags: ['intro'] });
  expect(entry.created_by).toBe('host|eli');

  // An edit, saved.
  await page.getByLabel('Summary').fill('First steps, edited.');
  await save(page);
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${id}`)).data.summary).toBe('First steps, edited.');
  entry = await api(page, `/collections/pages/entries/${id}`);

  // Someone else saves another field meanwhile: it comes into the form, and both are saved.
  const theirs = async (data: object) => {
    const { rev } = await api(page, `/collections/pages/entries/${id}`);
    const r = await page.request.patch(`${ORIGIN}/cms/admin/api/collections/pages/entries/${id}`, {
      headers: { 'If-Match': `"${rev}"`, 'X-CMS-Request': '1' },
      data: { data },
    });
    expect(r.status()).toBe(200);
  };
  const summary = page.getByLabel('Summary');
  await title.fill('Getting started, mine');
  await theirs({ summary: 'Theirs.' });
  await expect.poll(() => summary.inputValue()).toBe('Theirs.');
  expect(await title.inputValue()).toBe('Getting started, mine');
  await expect.poll(() => page.getByText('Their changes were added to the form.').count()).toBe(1);
  await save(page);
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${id}`)).data.title).toBe('Getting started, mine');
  expect((await api(page, `/collections/pages/entries/${id}`)).data.summary).toBe('Theirs.');

  // Both change the same field: asked once, with both ways out.
  const form = page.getByRole('alert').first();
  await title.fill('Mine again');
  await theirs({ title: 'Theirs again', summary: 'And this.' });
  await expect.poll(() => form.innerText()).toContain('Title: yours is in the form. Theirs: Theirs again');
  expect([await title.inputValue(), await summary.inputValue()]).toEqual(['Mine again', 'And this.']);
  await page.getByRole('button', { name: 'Use theirs there' }).click();
  await expect.poll(() => title.inputValue()).toBe('Theirs again');
  await title.fill('Mine at last');
  await theirs({ title: 'Theirs at last' });
  await page.getByRole('button', { name: 'Keep what the form shows' }).click();
  await save(page);
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${id}`)).data.title).toBe('Mine at last');

  // Published, it is on the public API.
  await page.getByRole('button', { name: 'Publish' }).click();
  await expect.poll(async () => (await page.request.get(`${ORIGIN}/cms/api/v1/pages/${id}`)).status()).toBe(200);

  // Publish takes unsaved changes along, with the note for the history.
  const live = async () => (await (await page.request.get(`${ORIGIN}/cms/api/v1/pages/${id}`)).json()).data.summary;
  await page.getByLabel('Summary').fill('Straight out.');
  await page.getByPlaceholder('What changed? (optional)').fill('Shorter');
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(live).toBe('Straight out.');
  await expect.poll(() => page.getByRole('region', { name: 'History' }).getByRole('listitem').first().innerText()).toContain('Shorter');
  await expect.poll(() => page.getByRole('button', { name: 'Save draft' }).isDisabled()).toBe(true);
  expect(await page.getByPlaceholder('What changed? (optional)').inputValue()).toBe('');

  // What is not valid is neither saved nor published.
  await title.fill('');
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Title: Required');
  await title.fill('Getting started, mine');

  // When only the publishing fails, the changes stay saved, and the next Publish takes them.
  await page.route('**/publish', (r) => r.fulfill({ status: 503, contentType: 'application/json', body: '{"code":"busy","message":"Try again."}' }));
  await page.getByLabel('Summary').fill('Second try.');
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Saved, but not published.');
  expect((await api(page, `/collections/pages/entries/${id}`)).data.summary).toBe('Second try.');
  expect(await live()).toBe('Straight out.');
  await page.unroute('**/publish');
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(live).toBe('Second try.');
  await expect.poll(() => page.getByRole('alert').first().innerText()).toBe('');

  // Where both changed the same words, nothing goes out until the person has chosen.
  await summary.fill('Mine, once more.');
  await theirs({ summary: 'Theirs, once more.' });
  await expect.poll(() => form.innerText()).toContain('Summary: you both changed the same words.');
  await page.getByRole('button', { name: 'Publish', exact: true }).click();
  await page.getByRole('button', { name: 'Use theirs there' }).click();
  await expect.poll(() => page.getByLabel('Summary').inputValue()).toBe('Theirs, once more.');
  expect(await live()).toBe('Second try.');

  // Another one, created and published in one step; what is missing is named as for a draft.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  const both = page.getByRole('button', { name: 'Create and publish' });
  await both.click();
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Title: Required');
  await page.getByLabel('Title').fill('At once');
  await both.click();
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const at = page.url().split('/').pop()!;
  expect((await page.request.get(`${ORIGIN}/cms/api/v1/pages/${at}`)).status()).toBe(200);
  expect(await both.count()).toBe(0);

  // When only the publishing fails, the draft stays and is not created twice.
  await page.route('**/publish', (r) => r.fulfill({ status: 503, contentType: 'application/json', body: '{"code":"busy","message":"Try again."}' }));
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('Half way');
  await both.click();
  await page.waitForURL(/\/c\/pages\/[A-Z0-9]+\?unpublished=1$/);
  const half = new URL(page.url()).pathname.split('/').pop()!;
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Saved, but not published.');
  expect((await api(page, `/collections/pages/entries/${half}`)).status).toBe('draft');
  await page.unroute('**/publish');
  await page.getByRole('button', { name: 'Publish' }).click();
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${half}`)).status).toBe('published');
  await expect.poll(() => page.getByRole('alert').first().innerText()).toBe('');
  for (const title of ['At once', 'Half way']) {
    const { items } = await api(page, `/collections/pages/entries?q=${encodeURIComponent(title)}`);
    expect(items.length, title).toBe(1);
    await page.request.delete(`${ORIGIN}/cms/admin/api/collections/pages/entries/${items[0].id}`, { headers: { 'If-Match': `"${items[0].rev}"`, 'X-CMS-Request': '1' } });
  }

  // A child page, its parent picked by keyboard.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('Install');
  await page.getByRole('combobox', { name: 'Parent' }).fill('getting');
  await page.getByRole('option', { name: 'Getting started, mine' }).waitFor();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const child = await api(page, `/collections/pages/entries/${page.url().split('/').pop()}`);
  expect([child.parent_id, child.path]).toEqual([id, 'getting-started/install']);

  // The list: both, then the one a search finds.
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await expect.poll(() => page.getByRole('list', { name: 'Pages' }).getByRole('listitem').count()).toBe(2);
  await page.getByRole('searchbox', { name: /search/i }).fill('inst');
  await expect.poll(() => page.locator('tbody tr').allInnerTexts()).toEqual([expect.stringContaining('Install')]);

  // The settings singleton, with a relation to a page.
  await page.getByRole('navigation').getByRole('link', { name: 'Settings' }).click();
  await page.getByLabel('Site title').fill('My wiki');
  // With the pointer, then again with the keyboard: a pick shows as a badge and empties the field.
  const home = page.getByRole('combobox', { name: 'Home page' });
  const picked = page.getByRole('button', { name: 'Remove Getting started, mine' });
  await home.fill('Getting');
  await page.getByRole('option', { name: 'Getting started, mine' }).click();
  await picked.click();
  await expect.poll(() => picked.count()).toBe(0);
  await home.fill('Getting');
  await page.getByRole('option', { name: 'Getting started, mine' }).waitFor();
  await home.press('ArrowDown');
  await home.press('Enter');
  await picked.waitFor();
  expect(await home.inputValue()).toBe('');
  await save(page);
  await expect.poll(async () => (await api(page, '/singletons/settings')).data).toEqual({ site_title: 'My wiki', home_page: id });
  done();
});

test('two people edit one page: what each saves reaches the other, and saves at the same time are merged', async () => {
  const eli = await signedIn('eli', false);
  const ana = await signedIn('ana', false);
  const made = await eli.page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, {
    headers: { 'X-CMS-Request': '1' },
    data: { data: { title: 'Shared', slug: 'shared-page', body: 'The first part.\n\nThe second part.' } },
  });
  expect(made.status()).toBe(201);
  const { id } = await made.json();
  const saved = async () => (await api(eli.page, `/collections/pages/entries/${id}`)).data;
  for (const { page } of [eli, ana]) await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);
  const text = (page: Page) => page.getByRole('textbox', { name: 'Body' });
  for (const { page } of [eli, ana]) await expect.poll(() => text(page).innerText()).toContain('The second part.');

  // Ana's save shows up in Eli's text, where Eli is writing.
  await text(eli.page).getByText('The second part.').click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.type(' By Eli');
  await text(ana.page).getByText('The first part.').click();
  await ana.page.keyboard.press('End');
  await ana.page.keyboard.type(' By Ana.');
  await save(ana.page);
  await expect.poll(() => text(eli.page).innerText()).toContain('The first part. By Ana.');
  await eli.page.keyboard.type(', still writing.');
  await save(eli.page);
  await expect.poll(async () => (await saved()).body).toBe('The first part. By Ana.\n\nThe second part. By Eli, still writing.');
  await expect.poll(() => text(ana.page).innerText()).toContain('By Eli, still writing.');

  // Saved at once, with no news of each other: the later save takes the earlier in.
  for (const { page } of [eli, ana]) await page.route(/\/collections\/pages\/entries\/[A-Z0-9]+$/, (r) => (r.request().method() == 'GET' ? r.abort() : r.continue()));
  await eli.page.getByLabel('Summary').fill('By Eli');
  await ana.page.getByLabel('Title').fill('Shared by Ana');
  await save(ana.page);
  await expect.poll(async () => (await saved()).title).toBe('Shared by Ana');
  await save(eli.page);
  await expect.poll(async () => (await saved()).summary).toBe('By Eli');
  expect((await saved()).title).toBe('Shared by Ana');
  await expect.poll(() => eli.page.getByLabel('Title').inputValue()).toBe('Shared by Ana');

  // Publish does not send out what Eli has not seen.
  await ana.page.unroute(/\/collections\/pages\/entries\/[A-Z0-9]+$/);
  await ana.page.reload();
  await expect.poll(() => ana.page.getByLabel('Summary').inputValue()).toBe('By Eli');
  await ana.page.getByLabel('Summary').fill('By Ana');
  await save(ana.page);
  await expect.poll(async () => (await saved()).summary).toBe('By Ana');
  await eli.page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(() => eli.page.getByText('Look at them, then try again.').count()).toBe(1);
  expect(await eli.page.getByLabel('Summary').inputValue()).toBe('By Ana');
  expect((await api(eli.page, `/collections/pages/entries/${id}`)).status).toBe('draft');
  await eli.page.getByRole('button', { name: 'Publish', exact: true }).click();
  await expect.poll(async () => (await api(eli.page, `/collections/pages/entries/${id}`)).status).toBe('published');
  eli.done();
  ana.done();
  await eli.page.close();
  await ana.page.close();
});

test('an author can save drafts but is not offered Publish', async () => {
  const { page, done } = await signedIn('bo');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('Draft by Bo');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  await page.getByRole('button', { name: 'Save draft' }).waitFor();
  expect(await page.getByRole('button', { name: 'Publish' }).count()).toBe(0);
  done();
});

test('leaving asks only while edits are not saved, not after adding, publishing or deleting', async () => {
  const { page, done } = await signedIn('ana', false);
  const asked: string[] = [];
  let leave = true;
  page.on('dialog', (d) => {
    if (d.type() == 'beforeunload') asked.push(d.type());
    void (d.type() == 'beforeunload' && !leave ? d.dismiss() : d.accept());
  });
  const entryPage = /\/c\/pages\/(?!new)[A-Z0-9]+(\?.*)?$/;
  const fresh = async (title: string) => {
    await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
    await page.getByLabel('Title').click();
    await page.keyboard.type(title);
  };
  const button = (name: string) => page.getByRole('button', { name, exact: true });

  // The form is saved, and the page goes on to the entry's own at once.
  for (const name of ['Create draft', 'Create and publish']) {
    await fresh(`Added with ${name}`);
    await button(name).click();
    await page.waitForURL(entryPage);
    await button('Publish').waitFor();
  }
  await page.getByLabel('Summary').fill('Edited.');
  await button('Publish').click();
  await expect.poll(() => button('Save draft').isDisabled()).toBe(true);
  await page.reload();
  expect(await page.getByLabel('Summary').inputValue()).toBe('Edited.');
  // Deleted: what was typed goes with it.
  await page.getByLabel('Summary').fill('Never saved.');
  await button('Delete').click();
  await page.waitForURL(/\/c\/pages$/);
  expect(asked).toEqual([]);

  // Saved, but not published: nothing is lost by going on.
  await page.route(/\/publish(\?|$)/, (r) => r.fulfill({ status: 500, contentType: 'application/problem+json', body: '{"detail":"No."}' }));
  await fresh('Only saved');
  await button('Create and publish').click();
  await page.waitForURL(entryPage);
  await page.getByText('Saved, but not published.').waitFor();
  expect(asked).toEqual([]);
  await page.unroute(/\/publish(\?|$)/);

  // Not saved: a refused entry, and an edit. Staying keeps what was typed.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Summary').click();
  await page.keyboard.type('No title');
  await button('Create and publish').click();
  await expect.poll(() => page.getByRole('alert').first().innerText()).toContain('Title: Required');
  leave = false;
  await page.evaluate(() => location.assign('./'));
  await expect.poll(() => asked.length).toBe(1);
  expect(await page.getByLabel('Summary').inputValue()).toBe('No title');
  await page.getByLabel('Title').fill('Now with one');
  await button('Create and publish').click();
  await page.waitForURL(entryPage);
  await button('Publish').waitFor();
  expect(asked.length).toBe(1);
  await page.getByLabel('Summary').click();
  await page.keyboard.type(', edited');
  await page.evaluate(() => location.assign('./'));
  await expect.poll(() => asked.length).toBe(2);
  done();
  leave = true;
  await page.close();
});

test('the history lists every save, shows an old revision and restores it as the draft', async () => {
  const { page, done } = await signedIn('ana');
  page.on('dialog', (d) => d.accept());
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('History');
  await page.getByLabel('Summary').fill('First.');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[A-Z0-9]+$/);
  const id = page.url().split('/').pop()!;
  const history = page.getByRole('region', { name: 'History' });
  await expect.poll(() => history.getByRole('listitem').count()).toBe(1);

  await page.getByLabel('Summary').fill('Second.');
  await save(page);
  await page.getByRole('button', { name: 'Publish' }).click();
  await expect.poll(async () => (await page.request.get(`${ORIGIN}/cms/api/v1/pages/${id}`)).status()).toBe(200);
  await page.getByLabel('Summary').fill('Third, not published.');
  await save(page);

  // Newest first, with the live one marked.
  await expect.poll(() => history.getByRole('listitem').count()).toBe(3);
  const items = await history.getByRole('listitem').allInnerTexts();
  expect(items[0]).toContain('Revision 3');
  expect(items[0]).toContain('Current draft');
  expect(items[0]).toContain('Ana Admin');
  expect(items[1]).toContain('Live');

  // An old revision's fields, as text.
  await history.getByRole('button', { name: 'Show revision 1' }).click();
  const shown = history.getByRole('article', { name: 'Revision 1' });
  await expect.poll(() => shown.innerText()).toContain('First.');
  await history.getByRole('button', { name: 'Hide revision 1' }).click();
  await expect.poll(() => shown.count()).toBe(0);

  // Edits that are not saved go with it: the question says so (and is answered with yes here).
  const asked: string[] = [];
  page.on('dialog', (d) => asked.push(d.message()));
  await page.getByLabel('Summary').fill('Unsaved.');
  await page.getByText('not saved as a version yet').waitFor();

  // Restored: a new draft revision; the public copy waits for Publish.
  await history.getByRole('button', { name: 'Restore revision 1' }).click();
  await expect.poll(() => page.getByLabel('Summary').inputValue()).toBe('First.');
  expect(asked).toEqual([expect.stringContaining('What was typed since the last save is lost')]);
  await expect.poll(() => history.getByRole('listitem').count()).toBe(4);
  const entry = await api(page, `/collections/pages/entries/${id}`);
  expect([entry.rev, entry.data.summary, entry.changed]).toEqual([4, 'First.', true]);
  const pub = await (await page.request.get(`${ORIGIN}/cms/api/v1/pages/${id}`)).json();
  expect(pub.data.summary).toBe('Second.');

  // Unpublish: the buttons and the badge follow.
  await page.getByRole('button', { name: 'Unpublish' }).click();
  await expect.poll(() => page.getByRole('button', { name: 'Unpublish' }).count()).toBe(0);
  await expect.poll(() => history.getByText('Live').count()).toBe(0);
  done();
});

test('the list follows changes made by someone else, without a reload', async () => {
  const ana = await signedIn('ana');
  const eli = await signedIn('eli');
  await ana.page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await expect.poll(() => ana.page.getByRole('heading', { level: 1 }).textContent()).toBe('Pages');
  // Pages are a tree: one list item per page.
  const rows = ana.page.getByRole('listitem').filter({ hasText: 'Made elsewhere' });
  expect(await rows.count()).toBe(0);

  const write = (method: 'post' | 'patch', path: string, data: unknown) =>
    eli.page.request[method](`${ORIGIN}/cms/admin/api${path}`, { data, headers: { 'x-cms-request': '1' } }).then((r) => r.json());
  const created = await write('post', '/collections/pages/entries', { data: { title: 'Made elsewhere' } });
  await expect.poll(() => rows.count(), { timeout: 10_000 }).toBe(1);
  expect(await rows.innerText()).toContain('Draft');

  await write('post', `/collections/pages/entries/${created.id}/publish`, null);
  await expect.poll(() => rows.innerText(), { timeout: 10_000 }).toContain('Published');
  ana.done();
  eli.done();
});

test('Markdown: as the text looks or as Markdown with a live preview, the way the person chose last', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  const body = page.getByRole('textbox', { name: 'Body' });
  await body.click();
  await page.keyboard.type('## Live');
  await page.keyboard.press('Enter');
  await page.keyboard.type('Some words');
  await expect.poll(() => body.getByRole('heading', { level: 2 }).textContent()).toBe('Live');

  await page.getByRole('button', { name: 'Markdown', exact: true }).click();
  await expect.poll(() => body.inputValue()).toBe('## Live\n\nSome words');
  await body.press('Control+End');
  await page.keyboard.type(', **bold** ones');
  const preview = page.getByRole('region', { name: 'Body: preview' });
  await expect.poll(() => preview.getByRole('heading', { level: 2 }).textContent()).toBe('Live');
  await expect.poll(() => preview.locator('strong').textContent()).toBe('bold');
  expect(await body.isVisible()).toBe(true);

  await page.getByRole('button', { name: 'Show as text' }).click();
  await expect.poll(() => body.locator('strong').textContent()).toBe('bold');

  // The next page opens the way the person left this one.
  const tag = () => body.evaluate((el) => el.tagName);
  await page.getByRole('button', { name: 'Markdown', exact: true }).click();
  page.on('dialog', (d) => void d.accept());
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await expect.poll(tag).toBe('TEXTAREA');
  await page.getByRole('button', { name: 'Show as text' }).click();
  await page.reload();
  await expect.poll(tag).toBe('DIV');
  done();
  await page.close();
});

test('a text is saved as it was written, but for the part that was edited', async () => {
  const { page, done } = await signedIn('eli');
  const body = 'Title\n=====\n\n* one\n* two\n\n| a | b |\n|---|:-:|\n| 1 | 2 |\n\nThe _end_ of it\\\nall.  \n';
  const made = await page.request
    .post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data: { title: 'As written', body } }, headers: { 'x-cms-request': '1' } })
    .then((r) => r.json());
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${made.id}`);
  const text = page.getByRole('textbox', { name: 'Body' });
  await text.getByText('two').click();
  await page.keyboard.press('End');
  await page.keyboard.type(' and more');
  await save(page);
  await expect.poll(async () => (await api(page, `/collections/pages/entries/${made.id}`)).data.body).toBe(body.replace('two', 'two and more'));
  done();
  await page.close();
});

test('a table is made, filled, changed by its menus and pasted from a spreadsheet, and saved as Markdown', async () => {
  const { page, done } = await signedIn('eli');
  await page.goto(`${ORIGIN}/cms/admin/c/pages/new`);
  await page.getByLabel('Title').fill('Prices');
  const text = page.getByRole('textbox', { name: 'Body' });
  await text.click();
  await page.keyboard.type('What it costs');
  await page.getByRole('button', { name: 'Insert', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Table', exact: true }).click();
  const sizes = page.getByRole('dialog', { name: 'Table' });
  const size = sizes.getByRole('button', { name: '2 columns, 2 rows', exact: true });
  await size.hover();
  await sizes.getByText('2 × 2', { exact: true }).waitFor();
  await size.click();
  await page.keyboard.type('Plan');
  await page.keyboard.press('Tab');
  await page.keyboard.type('Price');
  await page.keyboard.press('Tab');
  await page.keyboard.type('Small');
  await page.keyboard.press('Enter');
  await page.keyboard.type('team');
  await page.keyboard.press('Tab');
  await page.keyboard.type('5');
  // After the last cell comes a new row.
  await page.keyboard.press('Tab');
  await page.keyboard.type('Large');
  await save(page);
  await page.waitForURL(/\/c\/pages\/(?!new)[^/]+$/);
  const id = new URL(page.url()).pathname.split('/').pop()!;
  const body = async () => (await api(page, `/collections/pages/entries/${id}`)).data.body;
  const table = '| Plan | Price |\n| --- | --- |\n| Small<br>team | 5 |\n| Large |  |';
  expect((await body()).trimEnd()).toBe(`What it costs\n\n${table}`);

  // The page is opened anew: the menus of the second column, then cells from a spreadsheet, which make the table larger.
  await page.reload();
  const cell = (row: number, column: number) => text.locator(`tr:nth-child(${row}) > td:nth-child(${column})`);
  const inMenu = async (name: string) => {
    await cell(1, 2).locator('[data-rt-handle=column]').click();
    await page.locator('#cms-body .pop').getByText(name, { exact: true }).click();
  };
  await inMenu('Align right');
  await cell(3, 2).click();
  await text.evaluate((el) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData('text/plain', '20\tyearly\n50\tmonthly');
    el.dispatchEvent(new ClipboardEvent('paste', { clipboardData, bubbles: true, cancelable: true }));
  });
  await save(page);
  await expect.poll(async () => (await body()).trimEnd()).toBe(
    'What it costs\n\n| Plan | Price |  |\n| --- | ---: | --- |\n| Small<br>team | 5 |  |\n| Large | 20 | yearly |\n|  | 50 | monthly |',
  );
  await inMenu('Delete column');
  await save(page);
  await expect.poll(async () => (await body()).trimEnd()).toBe(
    'What it costs\n\n| Plan |  |\n| --- | --- |\n| Small<br>team |  |\n| Large | yearly |\n|  | monthly |',
  );
  done();
  await page.close();
});
