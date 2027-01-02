/**
 * Comments in the admin: on a field and on the page, by people who edit and who only read, as they come in.
 * Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 31_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-comments-'));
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
  const page = await (await browser.newContext()).newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  page.on('dialog', (d) => void d.accept());
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const create = async (page: Page, title: string, more: { [field: string]: string } = {}): Promise<string> => {
  const r = await page.request.post(`${ORIGIN}/cms/admin/api/collections/pages/entries`, { data: { data: { title, ...more } }, headers: { 'x-cms-request': '1' } });
  return `${ORIGIN}/cms/admin/c/pages/${((await r.json()) as { id: string }).id}`;
};

test('a viewer asks about a field, an editor answers and resolves it', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Plan');
  await eli.page.goto(url);
  await vi.page.goto(url);

  await vi.page.getByRole('button', { name: 'Comment on Title' }).click();
  await vi.page.getByRole('textbox', { name: 'Comment on Title' }).fill('Which plan?');
  await vi.page.locator('.cms-field-threads').getByRole('button', { name: 'Comment', exact: true }).click();

  // It comes to the editor's open page by itself. What they type meanwhile stays.
  await eli.page.getByLabel('Summary').fill('Not saved yet');
  const button = eli.page.getByRole('button', { name: '1 comment thread on Title' });
  await button.click();
  const panel = eli.page.locator('.cms-field-threads');
  await expect.poll(() => panel.getByRole('article').innerText()).toMatch(/Vi Viewer[\s\S]*Which plan\?/);
  await panel.getByRole('button', { name: 'Reply' }).click();
  const box = panel.getByRole('textbox', { name: 'Reply to Vi Viewer' });
  await expect.poll(() => box.evaluate((el) => el === document.activeElement)).toBe(true);
  await box.fill('The one for May.\nSee below.');
  await panel.getByRole('button', { name: 'Reply' }).click();
  await expect.poll(() => vi.page.locator('.cms-field-threads').getByRole('article').innerText()).toContain('The one for May.\nSee below.');
  await panel.getByRole('button', { name: 'Resolve' }).click();
  await expect.poll(() => panel.getByRole('article').count()).toBe(0);
  await expect.poll(() => vi.page.getByRole('button', { name: 'Comment on Title' }).count()).toBe(1);
  expect(await eli.page.getByLabel('Summary').inputValue()).toBe('Not saved yet');

  // The viewer finds it among the resolved ones and opens it again.
  const all = vi.page.getByRole('region', { name: 'Comments' });
  await all.getByRole('button', { name: 'Show resolved (1)' }).click();
  await expect.poll(() => all.getByText(/^Resolved by Eli Editor/).count()).toBe(1);
  await all.getByRole('button', { name: 'Reopen' }).click();
  await expect.poll(() => vi.page.getByRole('link', { name: '1 open comment thread' }).count()).toBe(1);
  eli.done();
  vi.done();
});

test('people change and delete what they wrote themselves', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Notes');
  await vi.page.goto(url);
  const mine = vi.page.getByRole('region', { name: 'Comments' });
  await expect.poll(() => mine.getByText('No comments yet.').count()).toBe(1);
  await mine.getByRole('textbox', { name: 'Write a comment' }).fill('Good');
  await mine.getByRole('button', { name: 'Comment', exact: true }).click();
  await mine.getByRole('button', { name: 'Edit the comment by Vi Viewer' }).click();
  await mine.getByRole('textbox', { name: 'The comment' }).fill('Very good');
  await mine.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => mine.getByRole('article').innerText()).toMatch(/edited[\s\S]*Very good/);

  await eli.page.goto(url);
  const theirs = eli.page.getByRole('region', { name: 'Comments' });
  await expect.poll(() => theirs.getByRole('article').count()).toBe(1);
  expect(await theirs.getByRole('button', { name: /^Edit the comment/ }).count()).toBe(0);
  await theirs.getByRole('button', { name: 'Reply' }).click();
  await theirs.getByRole('textbox', { name: 'Reply to Vi Viewer' }).fill('Thanks');
  await theirs.getByRole('button', { name: 'Reply' }).click();
  await expect.poll(() => mine.getByText('Thanks').count()).toBe(1);
  await mine.getByRole('button', { name: 'Delete the comment by Vi Viewer' }).click();
  await expect.poll(() => mine.getByText('Comment deleted').count()).toBe(1);
  await theirs.getByRole('button', { name: 'Delete the comment by Eli Editor' }).click();
  await expect.poll(() => theirs.getByRole('article').count()).toBe(0);
  eli.done();
  vi.done();
});

test('a mention: picked with the keyboard, told at once, read by looking at the thread', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Budget');
  await eli.page.goto(url);
  // In view only when they come to it: a page that is open does not say that it was read.
  await eli.page.setViewportSize({ width: 1000, height: 500 });
  await vi.page.goto(`${ORIGIN}/cms/admin/notifications`);
  await expect.poll(() => vi.page.getByRole('status').getByText('Nothing new.').count()).toBe(1);

  const box = eli.page.getByRole('textbox', { name: 'Write a comment' });
  await box.pressSequentially('Hi @vi');
  const list = eli.page.getByRole('listbox', { name: 'People' });
  await expect.poll(() => list.getByRole('option').allInnerTexts()).toEqual(['Vi Viewer']);
  await box.press('Enter');
  expect(await box.inputValue()).toBe('Hi @Vi Viewer ');
  await expect.poll(() => list.count()).toBe(0);
  await box.pressSequentially('is this right?');
  expect(await list.count()).toBe(0);
  const comments = eli.page.getByRole('region', { name: 'Comments' });
  await comments.getByRole('button', { name: 'Comment', exact: true }).click();
  await expect.poll(() => comments.getByRole('article').locator('strong', { hasText: '@Vi Viewer' }).count()).toBe(1);
  expect(await box.inputValue()).toBe('');

  // It comes to their open page by itself.
  const item = vi.page.getByRole('main').getByRole('listitem');
  await expect.poll(() => item.count()).toBe(1);
  expect(await item.innerText()).toMatch(/Budget[\s\S]*Eli Editor mentioned you[\s\S]*Hi @Vi Viewer is this right\?/);
  const rail = vi.page.getByRole('navigation').getByRole('link', { name: /^Notifications/ });
  await expect.poll(() => rail.innerText()).toMatch(/Notifications\s*1/);
  await item.getByRole('link', { name: 'Budget' }).click();
  const thread = vi.page.getByRole('region', { name: 'Comments' }).getByRole('article');
  await expect.poll(() => thread.evaluate((el) => el === document.activeElement)).toBe(true);
  await expect.poll(() => rail.innerText()).toBe('Notifications');

  // The answer is news for who started the thread; they look at it in the list and mark it there.
  await eli.page.goto(`${ORIGIN}/cms/admin/`);
  await thread.getByRole('button', { name: 'Reply' }).click();
  await thread.getByRole('textbox', { name: 'Reply to Eli Editor' }).fill('Yes');
  await thread.getByRole('button', { name: 'Reply' }).click();
  await expect.poll(() => thread.getByText('Yes', { exact: true }).count()).toBe(1);
  await eli.page.goto(`${ORIGIN}/cms/admin/notifications`);
  await eli.page.getByRole('main').getByText('Vi Viewer replied').waitFor();
  await eli.page.getByRole('button', { name: 'Mark all as read' }).click();
  await expect.poll(() => eli.page.getByText('Nothing new.').count()).toBe(1);
  await eli.page.getByRole('combobox', { name: 'Show' }).selectOption('all');
  await expect.poll(() => eli.page.getByRole('main').getByRole('listitem').filter({ hasText: 'Budget' }).count()).toBe(1);
  eli.done();
  vi.done();
});

/** The words that stand out in a text that is read. */
const shown = (page: Page, name = 'cms-passage') =>
  page.evaluate((n) => [...(CSS.highlights.get(n) ?? [])].map((r) => (r as Range).toString()), name);

/** Selects `words` in the first element that has them in one piece. */
const select = (page: Page, at: string, words: string) =>
  page.locator(at).evaluate((root, words) => {
    const all = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    while (all.nextNode()) {
      const from = all.currentNode.textContent!.indexOf(words);
      if (from >= 0) return getSelection()!.setBaseAndExtent(all.currentNode, from, all.currentNode, from + words.length);
    }
    throw new Error(`no ${words}`);
  }, words);

test('a comment on a passage: asked by a viewer, highlighted for the editor, and it follows the words', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const body = '# Plan\n\nWe **open** on Monday at nine.\n\nBring tea, or more tea.\n';
  const url = await create(eli.page, 'Opening', { body, summary: 'Who opens on Monday?' });
  await vi.page.goto(url);
  await vi.page.locator('#cms-body h1').waitFor();
  await select(vi.page, '#cms-body', 'more tea');
  await vi.page.getByRole('button', { name: 'Comment on the selected words' }).click();
  const box = vi.page.getByRole('textbox', { name: 'Comment on Body' });
  await expect.poll(() => box.evaluate((el) => el === document.activeElement)).toBe(true);
  expect(await vi.page.locator('.cms-field-threads blockquote').innerText()).toBe('more tea');
  await box.fill('Why more?');
  await vi.page.locator('.cms-field-threads').getByRole('button', { name: 'Comment', exact: true }).click();
  await expect.poll(() => shown(vi.page)).toEqual(['more tea']);
  expect(await vi.page.locator('.cms-field-threads blockquote').count()).toBe(0);

  // The editor sees it in the text, and a click on it opens the thread.
  await eli.page.goto(url);
  const text = eli.page.locator('#cms-body .ProseMirror');
  await text.locator('.rt-mark', { hasText: 'more tea' }).click();
  const thread = eli.page.locator('.cms-field-threads').getByRole('article');
  await expect.poll(() => thread.evaluate((el) => el === document.activeElement)).toBe(true);
  expect(await thread.innerText()).toContain('Why more?');
  await text.locator('.rt-mark.on').waitFor();

  // They ask about words themselves, those in bold among them.
  await select(eli.page, '#cms-body .ProseMirror', ' on Monday');
  await text.evaluate((el) => {
    const s = getSelection()!;
    s.setBaseAndExtent(el.querySelector('strong')!.firstChild!, 0, s.focusNode!, s.focusOffset);
  });
  await eli.page.locator('#cms-body [data-rt-command=comment][aria-disabled=false]').click();
  await eli.page.getByRole('textbox', { name: 'Comment on Body' }).fill('Or Tuesday?');
  await eli.page.locator('.cms-field-threads').getByRole('button', { name: 'Comment', exact: true }).click();
  await expect.poll(async () => (await text.locator('.rt-mark').allInnerTexts()).join('')).toBe('open on Mondaymore tea');
  await expect.poll(() => shown(vi.page)).toEqual(['open on Monday', 'more tea'].reverse());

  // Words that are not saved yet have to be first.
  await text.locator('h1').click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.type(' for us');
  expect((await text.locator('.rt-mark').allInnerTexts()).join('')).toBe('open on Mondaymore tea');
  await select(eli.page, '#cms-body .ProseMirror', 'for us');
  await eli.page.locator('#cms-body [data-rt-command=comment][aria-disabled=false]').click();
  const unsaved = eli.page.getByText('These words are not saved yet.');
  await unsaved.waitFor();
  await eli.page.getByRole('button', { name: 'Save draft' }).click();
  await expect.poll(() => unsaved.count()).toBe(0);
  await eli.page.getByRole('button', { name: 'Comment on the whole field instead' }).click();
  await expect.poll(async () => (await text.locator('.rt-mark').allInnerTexts()).join('')).toBe('open on Mondaymore tea');

  // The viewer's page follows. Gone with its words, the thread stays.
  await expect.poll(() => vi.page.locator('#cms-body h1').innerText()).toBe('Plan for us');
  await expect.poll(() => shown(vi.page)).toEqual(['more tea', 'open on Monday']);
  await text.locator('p', { hasText: 'Bring' }).click({ clickCount: 3 });
  await eli.page.keyboard.type('Bring cake.');
  await eli.page.getByRole('button', { name: 'Save draft' }).click();
  await expect.poll(() => shown(vi.page)).toEqual(['open on Monday']);
  const list = vi.page.getByRole('region', { name: 'Comments' });
  await expect.poll(() => list.getByRole('article').first().innerText()).toMatch(/more tea\s+This text has changed\./);

  // From a thread to its words.
  await list.getByRole('button', { name: 'Show these words in the text: open on Monday' }).click();
  await expect.poll(() => shown(vi.page, 'cms-passage-on')).toEqual(['open on Monday']);

  // Of a plain text: what is selected when its comments are opened.
  await eli.page.getByLabel('Summary').evaluate((el) => (el as HTMLInputElement).setSelectionRange(4, 9));
  await eli.page.getByRole('button', { name: 'Comment on Summary' }).click();
  await eli.page.getByRole('textbox', { name: 'Comment on Summary' }).fill('Me');
  await eli.page.locator('.cms-field-threads').filter({ hasText: 'opens' }).getByRole('button', { name: 'Comment', exact: true }).click();
  await expect.poll(async () => (await shown(vi.page)).includes('opens')).toBe(true);
  eli.done();
  vi.done();
});

test('a suggestion: written by a viewer, applied by the editor beside their own edits, for everyone at once', async () => {
  const [eli, vi] = [await signedIn('eli'), await signedIn('vi')];
  const url = await create(eli.page, 'Hours', { body: '# Hours\n\nWe open on Monday at nine.\n\nBring tea.\n', summary: 'When we open' });
  await vi.page.goto(url);
  await vi.page.locator('#cms-body h1').waitFor();
  const threads = (page: Page) => page.locator('.cms-field-threads');
  const instead = threads(vi.page).getByRole('textbox', { name: 'Text instead' });
  const ask = async (words: string) => {
    await select(vi.page, '#cms-body', words);
    await vi.page.getByRole('button', { name: 'Comment on the selected words' }).click();
    await threads(vi.page).getByRole('button', { name: 'Suggest a change' }).click();
    // Filled in, and focused.
    await expect.poll(() => instead.inputValue().catch(() => '')).toBe(words);
    await expect.poll(() => instead.evaluate((el) => el === document.activeElement)).toBe(true);
  };
  await ask('Monday at nine');
  const send = threads(vi.page).locator('.cms-new').getByRole('button', { name: /^(Comment|Suggest)$/ });
  expect(await send.isDisabled()).toBe(true);
  await instead.fill('Tuesday at nine');
  expect(await send.innerText()).toBe('Suggest');
  await send.click();
  const asked = threads(vi.page).getByRole('article').first();
  await expect.poll(() => asked.locator('del').innerText()).toContain('Monday');
  expect(await asked.locator('ins').innerText()).toContain('Tuesday');
  expect(await asked.getByRole('button', { name: 'Apply' }).count()).toBe(0);
  expect(await instead.count()).toBe(0);

  // A second one takes words out, and says why.
  await ask('Bring tea.');
  await instead.fill('');
  await threads(vi.page).getByRole('textbox', { name: 'Comment on Body' }).fill('We have some');
  await send.click();
  await expect.poll(() => threads(vi.page).getByRole('article').count()).toBe(2);

  // The editor is in the middle of something else, in the same field.
  await eli.page.goto(url);
  const text = eli.page.locator('#cms-body .ProseMirror');
  await text.locator('h1').click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.type(' of work');
  await text.locator('.rt-mark', { hasText: 'Monday' }).click();
  const first = threads(eli.page).getByRole('article').filter({ hasText: 'Tuesday' });
  await first.getByRole('button', { name: 'Apply' }).click();
  await expect.poll(() => text.innerText()).toMatch(/Hours of work\s+We open on Tuesday at nine\.\s+Bring tea\./);
  await expect.poll(() => first.count()).toBe(0);
  await expect.poll(() => vi.page.locator('#cms-body').innerText()).toContain('We open on Tuesday at nine.');

  // The other one no longer fits once its words have changed.
  const second = threads(eli.page).getByRole('article').filter({ hasText: 'We have some' });
  await second.getByRole('button', { name: 'Apply' }).waitFor();
  await text.locator('p', { hasText: 'Bring tea' }).click();
  await eli.page.keyboard.press('End');
  await eli.page.keyboard.press('ArrowLeft');
  await eli.page.keyboard.type('s');
  await eli.page.getByRole('button', { name: 'Save draft' }).click();
  await second.getByText('the suggestion cannot be applied any more').waitFor();
  expect(await second.getByRole('button', { name: 'Apply' }).count()).toBe(0);
  await threads(eli.page).getByRole('button', { name: 'Show resolved (1)' }).click();
  await threads(eli.page).getByText(/^Applied by Eli Editor/).waitFor();
  eli.done();
  vi.done();
});
