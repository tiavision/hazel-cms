/**
 * The sign-in for hazel on your own computer, in a browser. Runs against the server itself, as the host example has a
 * sign-in of its own: `cargo build -p hazel-cms-server` first.
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser } from 'playwright';

const ROOT = join(import.meta.dirname, '../..');
const PORT = 33_000 + Math.floor(Math.random() * 1000);
let server: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-sign-in-'));
  server = spawn(join(ROOT, 'target/debug/hazel-cms'), ['serve'], {
    stdio: ['ignore', 'pipe', 'inherit'],
    env: {
      ...process.env,
      HAZEL_LISTEN: `127.0.0.1:${PORT}`,
      HAZEL_CMS__DATA_DIR: dir,
      HAZEL_CMS__MODELS_DIR: join(ROOT, 'models'),
      HAZEL_CMS__PUBLIC_URL: `http://localhost:${PORT}`,
      HAZEL_CMS__AUTH__LOCAL_SIGN_IN: 'true',
    },
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.once('exit', (code) => reject(new Error(`hazel-cms exited with ${code}`)));
    server.stdout!.on('data', (d: Buffer) => d.toString().includes('listening') && resolve());
  });
  // A name that leads here but is not this computer's own, as behind a proxy or a tunnel.
  browser = await chromium.launch({ args: ['--host-resolver-rules=MAP cms.example.test 127.0.0.1'] });
});

afterAll(async () => {
  await browser?.close();
  server?.kill();
  rmSync(dir, { recursive: true, force: true });
});

test('one press signs in, and signing out leads back to the button', async () => {
  const origin = `http://localhost:${PORT}`;
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${origin}/admin/media`);
  await page.waitForURL(`${origin}/admin/login?**`);
  await page.getByRole('button', { name: 'This computer', exact: true }).click();
  await page.waitForURL(`${origin}/admin/media`);
  await page.getByRole('link', { name: 'API keys' }).waitFor(); // for admins only
  await page.getByText('Sign out').click();
  await page.waitForURL(`${origin}/admin/login**`);
  await page.getByRole('button', { name: 'This computer', exact: true }).waitFor();
  expect(errors).toEqual([]);
});

test('at another address the button signs nobody in and says why', async () => {
  const origin = `http://cms.example.test:${PORT}`;
  const page = await browser.newPage({ locale: 'de-DE' });
  page.setDefaultTimeout(8000);
  await page.goto(`${origin}/admin/login`);
  await page.getByRole('button', { name: 'Dieser Computer', exact: true }).click();
  await page.waitForURL(`${origin}/admin/login?problem=elsewhere**`);
  await expect.poll(() => page.getByRole('alert').innerText()).toContain('http://localhost');
  expect(await page.context().cookies()).toEqual([]);
});
