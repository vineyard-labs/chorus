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

// a push may have been sent before its chat was lost, or this browser signed out, and come after (D-453, D-569, SYNC §6.5 "A lost chat")
it('a push tells what it is about only while this browser is signed in, and of a chat only while it can say it is readable', async () => {
  const page = await browser.newPage();
  page.setDefaultTimeout(20_000);
  const at = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  await page.goto(`${at}/`);
  await page.waitForFunction(() => !!navigator.serviceWorker.controller);
  const worker = page.context().serviceWorkers()[0];
  const waits = ['Chorus', 'Something new is waiting in Chorus.', '/#/people'];
  const told = ['Robin in #den', 'the words', '/#/chat/den'];
  const push = (more: object = {}) => worker.evaluate(async (data) => {
    const shown: unknown[] = [];
    const sw = self as unknown as { registration: object };
    Object.defineProperty(sw.registration, 'showNotification', { configurable: true, value: async (title: string, o: { body: string; data: { url: string } }) => { shown.push(title, o.body, o.data.url); } });
    const e = new (self as any).PushEvent('push', { data: JSON.stringify(data) });
    let done: Promise<unknown> = Promise.resolve();
    Object.defineProperty(e, 'waitUntil', { value: (p: Promise<unknown>) => { done = p; } });
    self.dispatchEvent(e);
    await done;
    return shown;
  }, { t: 'message', kind: 'mention', id: 'n', title: 'Robin in #den', text: 'the words', channel_id: 'den', message_id: 'm', ...more });
  /** What the app saved last (`persist.ts` `save`), in the database it made. */
  const saved = (lost: object | null, device: object | null = { device_id: 'd1' }) => page.evaluate(([lost, device]) => new Promise<void>((ok, no) => {
    const open = indexedDB.open('chorus');
    open.onerror = () => no(open.error);
    open.onsuccess = () => {
      const tx = open.result.transaction('kv', 'readwrite');
      for (const [key, value] of [['lost', lost], ['device', device]] as const) {
        if (value) tx.objectStore('kv').put(value, key); else tx.objectStore('kv').delete(key);
      }
      tx.oncomplete = () => { open.result.close(); ok(); };
      tx.onerror = () => no(tx.error);
    };
  }), [lost, device] as const);

  /** One of each kind that is about no chat, and what it says while this browser is signed in. */
  const chatless: [object, string][] = [
    [{ t: 'switch', account_id: 'a' }, '/#/people'], [{ t: 'own_switch' }, '/#/people'], [{ t: 'alert', kind: 'alert_request' }, '/#/people'],
    [{ t: 'post', post_id: 'p' }, '/#/journal/post/p'], [{ t: 'poll', kind: 'poll_nudge', post_id: 'p' }, '/#/journal/post/p'], [{ t: 'test' }, '/#/people'],
  ];
  const others = async () => {
    const said: unknown[] = [];
    for (const [more] of chatless) said.push(await push({ kind: undefined, channel_id: undefined, message_id: undefined, ...more }));
    return said;
  };
  const othersTold = chatless.map(([, url]) => ['Robin in #den', 'the words', url]);
  const othersWait = chatless.map(() => waits);

  await saved(null); // a copy that doesn't say
  expect(await push()).toEqual(waits);
  expect(await others()).toEqual(othersTold); // they are about no chat
  await saved({ other: 5 });
  expect(await push()).toEqual(told);
  await saved({ den: 5 }); // gone, with the push still on its way
  expect(await push()).toEqual(waits);
  expect(await push({ t: 'poll', kind: 'poll_nudge' })).toEqual(waits);
  expect(await push({ channel_id: undefined, post_id: 'p' })).toEqual(['Robin in #den', 'the words', '/#/journal/post/p']);
  await saved({}); // and back
  expect(await push()).toEqual(told);

  // signed out from elsewhere: the copy waits for its wipe, and a save that was under way may land after
  const out = { device_id: 'd1', signed_out: { at: 1, wipe_at: null, offset: 0 } };
  for (const [lost, device] of [[null, out], [{}, out], [{}, null]]) {
    await saved(lost, device);
    expect(await push()).toEqual(waits);
    expect(await others()).toEqual(othersWait); // whatever its kind (D-569)
  }
  await saved({});
  expect(await push()).toEqual(told);
  expect(await others()).toEqual(othersTold);

  // a browser that refuses storage says so by throwing: there is a notification all the same
  await worker.evaluate(() => Object.defineProperty(self, 'indexedDB', { configurable: true, get() { throw new DOMException('denied', 'SecurityError'); } }));
  expect(await push()).toEqual(waits);
  expect(await others()).toEqual(othersWait);
  await worker.evaluate(() => { delete (self as { indexedDB?: unknown }).indexedDB; });
  expect(await push()).toEqual(told);

  // nothing kept here (never set up, or erased): the worker says so little, and leaves the making of it to the app
  await page.goto(`${at}/icon.svg`);
  await page.evaluate(() => new Promise<void>((ok, no) => { const r = indexedDB.deleteDatabase('chorus'); r.onsuccess = () => ok(); r.onerror = () => no(r.error); }));
  expect(await push()).toEqual(waits);
  expect(await others()).toEqual(othersWait);
  expect(await page.evaluate(async () => (await indexedDB.databases()).map((d) => d.name))).toEqual([]);
  await page.close();
}, 60_000);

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
