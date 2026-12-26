// Every screen that is loaded late (lazy-screens.ts) opens without a network after the first visit: the built app, with its
// own service worker, in a real Chrome (docs/CLIENTS.md §4.1).
import { execFile } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import type { Browser } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { launchChrome, WEB_ROOT } from './testing/mounted';

let dist: string;
let browser: Browser;
let server: Server;
const TYPES: Record<string, string> = { html: 'text/html', js: 'text/javascript', css: 'text/css', wasm: 'application/wasm', svg: 'image/svg+xml' };
beforeAll(async () => {
  dist = mkdtempSync(join(tmpdir(), 'chorus-offline-'));
  // as `npm run build` does: a process of its own, for vitest's NODE_ENV would leave the worker out
  [browser] = await Promise.all([launchChrome(), promisify(execFile)(process.execPath, ['node_modules/vite/bin/vite.js', 'build', '--outDir', dist, '--emptyOutDir', '--logLevel', 'error'],
    { cwd: WEB_ROOT, env: { ...process.env, NODE_ENV: 'production' } })]);
  server = createServer((req, res) => {
    const path = new URL(req.url!, 'http://x').pathname;
    const file = join(dist, path === '/' ? 'index.html' : path);
    if (path.startsWith('/api/') || !existsSync(file)) { res.writeHead(404).end(); return; }
    res.writeHead(200, { 'content-type': TYPES[file.split('.').pop()!] ?? 'application/octet-stream' }).end(readFileSync(file));
  });
  await new Promise<void>((ok) => server.listen(0, '127.0.0.1', ok));
}, 120_000);
afterAll(async () => {
  server?.closeAllConnections();
  server?.close();
  if (dist) rmSync(dist, { recursive: true, force: true });
  // on a busy machine Chrome has taken over 30 s to go after a page with a worker; it dies with this process anyway
  await Promise.race([browser?.close(), new Promise((r) => setTimeout(r, 15_000))]);
}, 30_000);

it('after the first visit every late screen comes from the service worker', async () => {
  const names = [...readFileSync(new URL('./lazy-screens.ts', import.meta.url), 'utf8').matchAll(/import\('\.\/ui\/(?:\w+\/)*(\w+)\.svelte'\)/g)].map((m) => m[1]);
  expect(names).toEqual(expect.arrayContaining(['WaitingForYou', 'Trash', 'RemapList', 'FriendSharing', 'FriendNotify', 'BucketPage', 'AdvancedSharing']));
  const files = readdirSync(join(dist, 'assets'));
  const late = names.map((n) => files.filter((f) => f.startsWith(`${n}-`) && f.endsWith('.js')));
  expect(names.filter((_, i) => !late[i].length)).toEqual([]); // each is a file of its own

  const page = await browser.newPage();
  page.setDefaultTimeout(20_000);
  await page.goto(`http://127.0.0.1:${(server.address() as AddressInfo).port}/`);
  // the first visit ends when the worker has stored what it names and has the page
  await page.waitForFunction(() => !!navigator.serviceWorker.controller);
  server.closeAllConnections();
  await new Promise((ok) => server.close(ok));
  await page.reload(); // nothing answers any more; what the first page had fetched is gone with it
  await page.locator('#app > *').first().waitFor({ state: 'attached' });
  // the last one no build writes: it shows that nothing but the worker answers. In words: vitest would rewrite `import()`
  const urls = [...late.flat(), 'none.js'].map((f) => `/assets/${f}`);
  const opened = await page.evaluate<boolean[]>(`Promise.all(${JSON.stringify(urls)}.map((u) => import(u).then(() => true, () => false)))`);
  expect(urls.filter((_, i) => !opened[i])).toEqual(['/assets/none.js']);
  await page.close();
}, 60_000);
