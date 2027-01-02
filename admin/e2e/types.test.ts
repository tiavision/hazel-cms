/**
 * Content types in a browser: an admin makes one, changes its fields with entries there, and deletes it.
 * Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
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

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-types-'));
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

async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const API = `${ORIGIN}/cms/admin/api`;
const headers = { 'x-cms-request': '1' };

/** Adds a field of a kind by its dialogs; `set` fills in what the kind needs besides the name. */
async function addField(page: Page, kind: string, name: string, set?: (dialog: ReturnType<Page['getByRole']>) => Promise<void>): Promise<void> {
  await page.getByRole('button', { name: 'Add field' }).click();
  await page.getByRole('dialog', { name: 'What goes in the field?' }).getByRole('button', { name: kind }).click();
  const dialog = page.getByRole('dialog', { name: 'New field' });
  await dialog.getByLabel('Name', { exact: true }).fill(name);
  await set?.(dialog);
  await dialog.getByRole('button', { name: 'Add field' }).click();
  await expect.poll(() => dialog.count()).toBe(0);
}

test('an admin makes a content type, and it is there at once', async () => {
  const { page, done } = await signedIn('ana');
  await page.getByRole('navigation').getByRole('link', { name: 'Content types' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/types`);
  const pages = page.getByRole('row', { name: /^Pages/ });
  await expect.poll(() => pages.count()).toBe(1);
  expect(await pages.innerText()).toMatch(/Page tree\s+\d+\s+\d+\s+Model file/);

  await page.getByRole('button', { name: 'New content type' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/new-type`);
  await page.getByRole('button', { name: 'Create content type' }).click();
  await expect.poll(() => page.getByRole('alert').allInnerTexts().then((t) => t.join())).toContain('Give it a name.');
  await page.getByLabel('Name', { exact: true }).fill('Führungen');
  await expect.poll(() => page.getByText('Websites read it at').innerText()).toContain('/cms/api/v1/fuehrungen');
  await addField(page, 'Date and time', 'Starts at');
  await addField(page, 'Short text', 'Guide');
  await addField(page, 'Choice', 'Language', async (d) => {
    await d.getByRole('button', { name: 'Add field' }).click();
    await expect.poll(() => d.getByRole('alert').innerText()).toBe('Write at least one choice.');
    await d.getByLabel('Choices, one per line').fill('German\nEnglish');
    await d.getByLabel('More than one').check();
  });
  await addField(page, 'Number', 'Seats');
  // With the keyboard: the last one up by two.
  const handle = page.getByRole('button', { name: 'Move Seats' });
  await handle.focus();
  for (const key of ['Space', 'ArrowUp', 'ArrowUp', 'Space']) await page.keyboard.press(key);
  const names = () => page.getByRole('list', { name: 'Fields, in the order of the form' }).locator('li strong').allInnerTexts();
  await expect.poll(names).toEqual(['Title', 'Slug', 'Starts at', 'Seats', 'Guide', 'Language']);
  await page.getByRole('button', { name: 'Create content type' }).click();
  await page.waitForURL(/\/types\/fuehrungen/);
  await expect.poll(() => page.getByText('“Führungen” is ready.').count()).toBe(1);
  await expect.poll(() => page.getByRole('navigation').getByRole('link', { name: 'Führungen' }).count()).toBe(1);

  const made = await (await page.request.get(`${API}/models/fuehrungen`)).json();
  expect(made.definition).toEqual({
    label: 'Führungen', kind: 'collection', title_field: 'title', slug_field: 'slug',
    fields: {
      title: { type: 'string', 'x-cms-label': 'Title', required: true, minLength: 1 },
      slug: { type: 'string', 'x-cms-label': 'Slug', 'x-cms-help': 'Part of the web address. Filled in from the title when left empty.' },
      starts_at: { type: 'string', format: 'date-time', 'x-cms-label': 'Starts at' },
      seats: { type: 'number', 'x-cms-label': 'Seats' },
      guide: { type: 'string', 'x-cms-label': 'Guide', 'x-cms-search': true },
      language: { type: 'array', items: { type: 'string', enum: ['German', 'English'] }, uniqueItems: true, 'x-cms-label': 'Language' },
    },
  });
  await page.getByRole('link', { name: 'Add the first entry' }).click();
  await page.waitForURL(/\/c\/fuehrungen\/new/);
  await page.locator('#cms-title').fill('Nachts im Museum');
  await page.locator('#cms-guide').fill('Ada');
  await page.getByRole('button', { name: 'Create draft' }).click();
  await page.waitForURL(/\/c\/fuehrungen\/[0-9A-Z]{20,}/);
  done();
  await page.close();
});

test('a change says what it does to the entries, and asks for what they need', async () => {
  const { page, done } = await signedIn('ana');
  const second = await page.request.post(`${API}/collections/fuehrungen/entries`, { data: { data: { title: 'Im Keller', seats: 12 } }, headers });
  expect(second.status()).toBe(201);
  await page.goto(`${ORIGIN}/cms/admin/types/fuehrungen`);
  await expect.poll(() => page.getByText('List, 2 entries').count()).toBe(1);
  const review = page.getByRole('button', { name: 'Review and save' });
  expect(await review.isDisabled()).toBe(true);

  await page.getByRole('button', { name: 'Edit Guide' }).click();
  const field = page.getByRole('dialog', { name: 'Edit field' });
  await field.getByLabel('Name', { exact: true }).fill('Led by');
  await field.getByLabel('Must be filled in').check();
  expect(await field.getByLabel('Found by search').isDisabled()).toBe(true);
  await field.getByText('Name in the API').first().click();
  await field.getByLabel('Name in the API').fill('title');
  await field.getByRole('button', { name: 'Done' }).click();
  await expect.poll(() => field.getByRole('alert').innerText()).toContain('The name title is taken');
  await field.getByLabel('Name in the API').fill('led_by');
  await field.getByRole('button', { name: 'Done' }).click();
  await page.getByRole('button', { name: 'Edit Seats' }).click();
  await field.getByRole('button', { name: 'Remove field' }).click();
  await expect.poll(() => page.getByText('Removed: Seats').count()).toBe(1);

  await review.click();
  const dialog = page.getByRole('dialog', { name: 'Save these changes to Führungen?' });
  await expect.poll(() => dialog.getByRole('listitem').allInnerTexts()).toEqual([
    '“Led by” is read as led_by instead of guide, with its content',
    '“Led by” must now be filled in',
  ]);
  const says = await dialog.innerText();
  expect(says).toContain('“Seats” is removed, with what it holds (1 entry)');
  expect(says).toContain('“Led by” is empty (1 entry)');
  expect(says).toContain('Websites that read guide, seats need a change too.');
  const save = dialog.getByRole('button', { name: 'Save changes' });
  expect(await save.isDisabled()).toBe(true);
  await dialog.getByLabel('“Led by” for these entries').fill('Grace');
  await save.click();
  await expect.poll(() => page.getByText('Saved. Forms and websites use the new fields now.').count()).toBe(1);
  expect(await review.isDisabled()).toBe(true);

  const entries = (await (await page.request.get(`${API}/collections/fuehrungen/entries`)).json()).items as { data: object }[];
  expect(entries.map((e) => e.data)).toEqual(expect.arrayContaining([
    expect.objectContaining({ title: 'Nachts im Museum', led_by: 'Ada' }),
    { title: 'Im Keller', slug: 'im-keller', led_by: 'Grace' },
  ]));
  done();
  await page.close();
});

test('someone else changing it meanwhile is not overwritten', async () => {
  const { page, done } = await signedIn('ana');
  await page.goto(`${ORIGIN}/cms/admin/types/fuehrungen`);
  await page.getByLabel('Name', { exact: true }).fill('Rundgänge');
  const { definition } = await (await page.request.get(`${API}/models/fuehrungen`)).json();
  definition.fields.led_by['x-cms-help'] = 'First and last name';
  expect((await page.request.put(`${API}/models/fuehrungen`, { data: definition, headers })).status()).toBe(200);
  await page.getByRole('button', { name: 'Review and save' }).click();
  await expect.poll(() => page.getByRole('alert').allInnerTexts().then((t) => t.join())).toContain('changed by someone else');
  await page.getByRole('button', { name: 'Load it again' }).click();
  await expect.poll(() => page.getByLabel('Name', { exact: true }).inputValue()).toBe('Führungen');

  // Leaving with changes asks.
  await page.getByLabel('Name', { exact: true }).fill('Rundgänge');
  let asked = 0;
  page.once('dialog', (d) => { asked++; void d.accept(); });
  await page.getByRole('link', { name: 'Content types' }).first().click();
  await page.waitForURL(`${ORIGIN}/cms/admin/types`);
  expect(asked).toBe(1);
  done();
  await page.close();
});

test('a field renamed while its form is open keeps what is typed', async () => {
  const { page, done } = await signedIn('ana');
  const fields = { title: { type: 'string' }, hours: { type: 'string' }, note: { type: 'string' } };
  const renamed = { title: fields.title, opening_hours: fields.hours };
  const migrate = { rename: { hours: 'opening_hours' }, remove: ['note'] };
  const data = { title: 'Museum', hours: '9 to 5', note: 'x' };
  // One by one, and shared with everyone who has it open.
  for (const kind of ['singleton', 'collection']) {
    const model = `house-${kind}`;
    const definition = { label: 'House', kind, title_field: 'title' };
    expect((await page.request.put(`${API}/models/${model}`, { data: { ...definition, fields }, headers: { ...headers, 'if-none-match': '*' } })).ok()).toBe(true);
    const entry = kind == 'singleton'
      ? await page.request.put(`${API}/singletons/${model}`, { data: { data }, headers })
      : await page.request.post(`${API}/collections/${model}/entries`, { data: { data }, headers });
    const { id } = await entry.json();
    await page.goto(`${ORIGIN}/cms/admin/${kind == 'singleton' ? `s/${model}` : `c/${model}/${id}`}`);
    await expect.poll(() => page.locator('#cms-hours').inputValue()).toBe('9 to 5');
    if (kind == 'collection') await page.getByText('What you type is kept, and shown to others who edit this.').waitFor();
    await page.locator('#cms-hours').fill('9 to 6');
    await page.locator('#cms-note').fill('y');
    // What is typed has to reach the server first.
    if (kind == 'collection') await page.waitForTimeout(1000);
    expect((await page.request.put(`${API}/models/${model}`, { data: { ...definition, fields: renamed, migrate }, headers })).status()).toBe(200);
    await expect.poll(() => page.locator('#cms-opening_hours').inputValue().catch(() => '')).toBe('9 to 6');
    expect(await page.locator('#cms-note').count()).toBe(0);
    await page.getByRole('button', { name: 'Save draft' }).click();
    const url = kind == 'singleton' ? `singletons/${model}` : `collections/${model}/entries/${id}`;
    await expect.poll(async () => (await (await page.request.get(`${API}/${url}`)).json()).data).toMatchObject({ title: 'Museum', opening_hours: '9 to 6' });
  }
  done();
  await page.close();
});

test('a type from a model file is shown, and an empty one is deleted', async () => {
  const { page, done } = await signedIn('ana');
  await page.goto(`${ORIGIN}/cms/admin/types/pages`);
  await expect.poll(() => page.getByText('Changed in its model file.').count()).toBe(1);
  expect(await page.getByText('pages.yaml').count()).toBe(1);
  expect(await page.getByRole('button', { name: /^(Edit|Add field|Review)/ }).count()).toBe(0);

  await page.goto(`${ORIGIN}/cms/admin/types/fuehrungen`);
  const remove = page.getByRole('button', { name: 'Delete content type' });
  await remove.waitFor();
  expect(await remove.isDisabled()).toBe(true);
  for (const e of (await (await page.request.get(`${API}/collections/fuehrungen/entries`)).json()).items as { id: string; rev: number }[]) {
    await page.request.delete(`${API}/collections/fuehrungen/entries/${e.id}`, { headers: { ...headers, 'if-match': `"${e.rev}"` } });
  }
  await page.reload();
  await expect.poll(() => remove.isEnabled()).toBe(true);
  page.once('dialog', (d) => void d.accept());
  await remove.click();
  await page.waitForURL(`${ORIGIN}/cms/admin/types`);
  await expect.poll(() => page.getByRole('link', { name: 'Führungen' }).count()).toBe(0);
  done();
  await page.close();
});

test('only admins see the page', async () => {
  const { page, done } = await signedIn('eli');
  await expect.poll(() => page.getByRole('navigation').getByRole('link', { name: 'Pages' }).count()).toBeGreaterThan(0);
  expect(await page.getByRole('link', { name: 'Content types' }).count()).toBe(0);
  done();
  await page.close();
});
