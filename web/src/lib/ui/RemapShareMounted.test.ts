// Sharing a remap through the mounted Remap page, in a real browser (I3x R6/R7 review): what a write without
// an answer leaves behind, shares whose remap is not on this device, a server that switches sharing off, and
// the one new question after a change of a remap has arrived. The server here is a small one with revisions.
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import fixture from '../../../../fixtures/remap_share_copy.json';
import { bundleMounted, launchChrome, SVELTE_SRC, WEB_ROOT } from '../testing/mounted';

let browser: Browser;
let code: string;

const mocks: Record<string, string> = {
  client: `const heard = new Set();
    export const sync = window.sync = { accountId: 'me', status: 'live', device: { session: 'tok' }, subscribe: (f) => { heard.add(f); return () => heard.delete(f); },
      tell: () => heard.forEach((f) => f()), remaps: () => structuredClone(window.remaps), newId: () => 'op', createBatch() {} };`,
  empty: `<script>let props = $props();</script>`,
  'state.svelte.js': `window.reactive = (value) => { const state = $state(value); return state; };`,
  entry: `import 'test:state.svelte.js';
    import { flushSync, mount } from '${SVELTE_SRC}/index-client.js';
    import RemapList from '${WEB_ROOT}/src/lib/ui/RemapList.svelte';
    window.open = () => {
      window.list = window.reactive({ projection: { rows: { member: {} } }, shareApiDeps: { fetch: window.server, base: '', session: 'tok' } });
      mount(RemapList, { target: document.body, props: window.list });
      flushSync();
    };`,
};

beforeAll(async () => {
  code = await bundleMounted({
    name: 'remap-share', onLog: false,
    resolveId(source, importer) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (importer?.replaceAll('\\', '/').endsWith('/ui/RemapList.svelte') && source === './RemapSheet.svelte') return 'test:empty.svelte';
    },
    load: (id) => (id.startsWith('test:') ? (mocks[id.slice(5)] ?? mocks[id.slice(5).replace(/\.svelte$/, '')]) : undefined),
  });
  browser = await launchChrome();
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

const remap = (id: string, more: object = {}) => ({
  id, effective_at: 1_700_000_000_000, until_at: null, scope: 'partial', root: null, reversed: false, companions: [],
  entries: [{ id: 'e1', from: [`${id}-from`], to: [`${id}-to`], mode: 'replaced', past: 'heirs', counts: 'merged', handles: 'keep' }], ...more,
});
const off = (id: string) => ({ remap_id: id, state: 'off', expect: 'none:b', audience: null, from_name: null, to_name: null, readers: 'none', can_share: true, reason: null });
const on = (id: string, more: object = {}) => ({ ...off(id), state: 'on', expect: `rev-${id}`, audience: { mode: 'friends' }, readers: 'some', ...more });

/** The mounted page over a server that holds `items`. `lose`: how the next write goes without an answer. */
async function opened(remaps: object[], items: object[], body: (page: Page) => Promise<void>, status = 'live'): Promise<void> {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  try {
    await page.evaluate(([list, rows]) => {
      const w = window as any;
      const SWITCHED = 'Sharing is switched off on this server right now.';
      w.remaps = list;
      w.db = { mode: 'on', items: rows, lose: null, late: null, asked: [], rev: 0 };
      const answer = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
      const write = (method: string, id: string, sent: any) => {
        const item = w.db.items.find((x: any) => x.remap_id === id);
        if (method === 'PUT' && w.db.mode === 'off') return answer({ error: { code: 'not_on_this_server_yet', message: SWITCHED } }, 503);
        if (method === 'PUT' && sent.expect !== item.expect) return answer({ error: { code: 'sharing_changed', message: 'Changed.' }, item }, 409);
        Object.assign(item, { expect: `new-${++w.db.rev}` }, method === 'PUT' ? { state: 'on', audience: sent.audience, readers: 'some' } : { state: 'off', audience: null, readers: 'none' });
        return answer(item);
      };
      w.server = async (url: string, init: RequestInit) => {
        const method = init.method!;
        w.db.asked.push(method);
        if (method === 'GET') {
          const items = w.db.items.map((x: any) => (w.db.mode === 'off' ? { ...x, can_share: false, reason: SWITCHED } : x));
          const list = answer(structuredClone({ mode: w.db.mode, items }));
          // a list that was read already, and whose answer is slow
          if (w.db.hold) { w.db.hold = false; await new Promise<void>((done) => { w.db.release = done; }); }
          return list;
        }
        const run = () => write(method, decodeURIComponent(url.split('/')[2]), init.body ? JSON.parse(String(init.body)) : null);
        const lose = w.db.lose;
        w.db.lose = null;
        if (lose === 'answer') run();
        if (lose === 'late') w.db.late = run;
        if (lose) throw new TypeError('failed to fetch');
        return run();
      };
    }, [remaps, items] as const);
    await page.addScriptTag({ content: code });
    await page.evaluate((now) => { (window as any).sync.status = now; (window as any).open(); }, status);
    await body(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const db = (page: Page, more: object) => page.evaluate((x) => { Object.assign((window as any).db, x); }, more);
const stateOf = (page: Page, id: string) => page.evaluate((x) => (window as any).db.items.find((i: any) => i.remap_id === x).state, id);
const asked = (page: Page, method: string) => page.evaluate((m) => (window as any).db.asked.filter((x: string) => x === m).length, method);
const press = (page: Page, name: string, nth = 0) => page.getByRole('button', { name, exact: true }).nth(nth).click();
const count = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).count();
const text = (page: Page) => page.locator('body').innerText();
const sheet = (page: Page) => page.getByRole('dialog', { name: fixture.sheet.title });
const { share_button: SHARE, sharing_button: SHARING, stop_button: STOP, other_heading: OTHER } = fixture.list;
const { save_button: SAVE } = fixture.sheet;
const { no_answer: NO_ANSWER, still_unsure: STILL_UNSURE, check_again: CHECK } = fixture.errors;

async function closeSheet(page: Page) {
  await page.keyboard.press('Escape');
  await sheet(page).waitFor({ state: 'detached' });
}
/** Confirms the question on top. */
const confirmStop = async (page: Page) => {
  const ask = page.getByRole('dialog', { name: fixture.stop.title });
  await ask.getByRole('button', { name: STOP, exact: true }).click();
  await ask.waitFor({ state: 'detached' });
};

it('a Save whose answer was lost keeps Stop and Check again across closing the sheet', async () => {
  await opened([remap('r1')], [off('r1')], async (page) => {
    await press(page, SHARE);
    await db(page, { lose: 'answer' });
    await press(page, SAVE);
    await page.getByText(NO_ANSWER).waitFor();
    await closeSheet(page);
    expect(await count(page, SHARE)).toBe(0);
    await press(page, SHARING);
    await sheet(page).getByText(NO_ANSWER).waitFor();
    expect(await sheet(page).getByRole('button', { name: STOP, exact: true }).count()).toBe(1);
    // it was saved after all: another revision, so nothing is open any more
    await press(page, CHECK);
    await page.getByText(NO_ANSWER).waitFor({ state: 'detached' });
    await closeSheet(page);
    expect(await text(page)).toContain('Shared with Friends');
  });
}, 30_000);

it('an unchanged "off" says nothing about a write still on its way: only Stop ends it', async () => {
  await opened([remap('r1')], [off('r1')], async (page) => {
    await press(page, SHARE);
    await db(page, { lose: 'late' });
    await press(page, SAVE);
    await press(page, CHECK);
    await page.getByText(STILL_UNSURE).waitFor();
    expect([await asked(page, 'GET'), await page.getByText(NO_ANSWER).count(), await count(page, CHECK), await count(page, STOP)]).toEqual([2, 0, 1, 1]);
    await closeSheet(page);
    await press(page, SHARING);
    await sheet(page).getByText(STILL_UNSURE).waitFor(); // still so when it opens again
    await db(page, { lose: 'late' });
    await press(page, SAVE); // another one without an answer, and nothing was checked since
    await page.getByText(NO_ANSWER).waitFor();
    expect(await page.getByText(STILL_UNSURE).count()).toBe(0);
    await press(page, STOP);
    // neither member has a row here any more
    await page.getByText('They see Someone again.').waitFor();
    await confirmStop(page);
    await page.getByText(fixture.stop.stopped).waitFor();
    await page.evaluate(() => (window as any).db.late()); // the PUT arrives now, and is refused
    expect(await stateOf(page, 'r1')).toBe('off');
    expect([await count(page, SHARE), await count(page, SHARING)]).toEqual([1, 0]);
  });
}, 30_000);

it('an old list that arrives after Check again does not bring "off" back and take Stop away', async () => {
  await opened([remap('r1'), remap('r2')], [off('r1'), off('r2')], async (page) => {
    await press(page, SHARE);
    await db(page, { lose: 'late' });
    await press(page, SAVE);
    await page.getByText(NO_ANSWER).waitFor();
    // the page asks by itself, for another remap: read before the write arrives, answered after
    await page.evaluate((list) => {
      const w = window as any;
      w.db.hold = true;
      w.remaps = list;
      w.list.projection = { rows: { member: {} } };
    }, [remap('r1'), remap('r2', { reversed: true })]);
    await expect.poll(() => asked(page, 'GET')).toBe(2);
    await page.evaluate(() => (window as any).db.late());
    await press(page, CHECK);
    await page.getByText(NO_ANSWER).waitFor({ state: 'detached' });
    await page.evaluate(() => (window as any).db.release());
    await expect.poll(() => asked(page, 'GET')).toBe(4);
    await page.waitForTimeout(50);
    expect(await count(page, STOP)).toBe(1);
    await closeSheet(page);
    expect(await text(page)).toContain('Shared with Friends');
  });
}, 30_000);

it('other shared remaps are told apart, asked about, and recover from a Stop without an answer', async () => {
  const items = [on('x', { from_name: 'Wren', to_name: 'Ember' }), on('y', { from_name: 'Ash', to_name: 'Birch' })];
  await opened([], items, async (page) => {
    const row = page.getByRole('article', { name: `${OTHER}, Ash → Birch` });
    await row.waitFor();
    expect(await page.getByRole('article', { name: `${OTHER}, Wren → Ember` }).count()).toBe(1);
    await row.getByRole('button', { name: STOP }).click();
    await page.getByText(fixture.stop.body.replace('{from}', 'Ash').replace('{to}', 'Birch')).waitFor();
    expect(await asked(page, 'DELETE')).toBe(0);
    await db(page, { lose: 'answer' });
    await confirmStop(page);
    await row.getByText(NO_ANSWER).waitFor();
    expect(await row.getByRole('button', { name: STOP }).count()).toBe(1);
    await row.getByRole('button', { name: CHECK }).click();
    await row.waitFor({ state: 'detached' });
    // offline, the sentence names who they keep seeing
    await page.evaluate(() => { (window as any).sync.status = 'offline'; });
    await press(page, STOP);
    await confirmStop(page);
    await page.getByText(fixture.errors.offline_stop.replace('{to}', 'Ember')).waitFor();
    expect([await stateOf(page, 'x'), await stateOf(page, 'y')]).toEqual(['on', 'off']);
  });
}, 30_000);

it('sharing switched off on Save leaves no new sharing, and an open Stop stays in reach', async () => {
  await opened([remap('r1'), remap('r2')], [off('r1'), off('r2')], async (page) => {
    await press(page, SHARE, 0);
    await db(page, { lose: 'answer' });
    await press(page, SAVE);
    await page.getByText(NO_ANSWER).waitFor();
    await db(page, { mode: 'off' });
    await press(page, SAVE);
    await sheet(page).getByText('Sharing is switched off on this server right now.').waitFor();
    expect([await count(page, SAVE), await count(page, CHECK), await count(page, STOP)]).toEqual([0, 1, 1]);
    await closeSheet(page);
    expect([await count(page, SHARE), await count(page, SHARING)]).toEqual([0, 1]); // r2 offers nothing any more
    await press(page, SHARING);
    await press(page, STOP);
    await confirmStop(page);
    await sheet(page).waitFor({ state: 'detached' });
    expect([await stateOf(page, 'r1'), await count(page, SHARE), await count(page, SHARING)]).toEqual(['off', 0, 0]);
  });
}, 30_000);

it('sharing found switched off by Check again takes Save away too', async () => {
  await opened([remap('r1')], [off('r1')], async (page) => {
    await press(page, SHARE);
    await db(page, { lose: 'late' });
    await press(page, SAVE);
    await page.getByText(NO_ANSWER).waitFor();
    await db(page, { mode: 'off' });
    await press(page, CHECK);
    await page.getByRole('button', { name: SAVE, exact: true }).waitFor({ state: 'detached' });
    expect([await count(page, CHECK), await count(page, STOP)]).toEqual([1, 1]);
  });
}, 30_000);

it('a page opened before the connection is up (a reload) asks when it comes up, once', async () => {
  await opened([remap('r1')], [on('r1')], async (page) => {
    const status = (to: string) => page.evaluate((now) => { const w = window as any; w.sync.status = now; w.sync.tell(); }, to);
    await page.getByRole('button', { name: 'Reverse' }).waitFor();
    await status('connecting');
    expect([await asked(page, 'GET'), await count(page, SHARE), await count(page, SHARING)]).toEqual([0, 0, 0]);
    await status('live');
    await page.getByText('Shared with Friends').waitFor();
    await press(page, SHARING);
    await sheet(page).getByRole('button', { name: STOP, exact: true }).waitFor();
    // what is known is not asked for again at each reconnect (M6)
    await status('offline');
    await status('live');
    await page.waitForTimeout(50);
    expect(await asked(page, 'GET')).toBe(1);
  }, 'offline');
}, 30_000);

it('asks again once a made, reversed or reapplied remap has arrived, and not before', async () => {
  await opened([remap('r1')], [on('r1')], async (page) => {
    await page.getByText('Shared with Friends').waitFor();
    /** A change here: first on its way, then taken by the server. */
    const change = (remaps: object[]) => page.evaluate((list) => { const w = window as any; w.remaps = list; w.list.projection = { rows: { member: {} } }; }, remaps);
    const taken = (items: object[]) => page.evaluate((rows) => {
      const w = window as any;
      w.db.items = rows;
      for (const r of w.remaps) delete r.pending;
      w.sync.tell();
    }, items);
    await change([remap('r1', { reversed: true, pending: true })]);
    await page.getByRole('button', { name: 'Apply again' }).waitFor();
    await page.evaluate(() => (window as any).sync.tell());
    expect(await asked(page, 'GET')).toBe(1);
    const reversed = { ...off('r1'), can_share: false, reason: 'This remap is reversed. Apply it again first.' };
    await taken([reversed]);
    await page.getByText('Shared with Friends').waitFor({ state: 'detached' });
    expect(await asked(page, 'GET')).toBe(2);
    // applied again, and a new one beside it
    await change([remap('r1', { pending: true }), remap('r2', { pending: true })]);
    await taken([off('r1'), off('r2')]);
    await expect.poll(() => count(page, SHARE)).toBe(2);
    expect(await asked(page, 'GET')).toBe(3);
    // news that changes no remap asks nothing
    await change([remap('r1'), remap('r2')]);
    await page.evaluate(() => (window as any).sync.tell());
    await page.waitForTimeout(50);
    expect(await asked(page, 'GET')).toBe(3);
  });
}, 30_000);
