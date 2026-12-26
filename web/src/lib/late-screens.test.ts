// The held-changes list of Front history is a file of its own (lazy-screens.ts, SPEC §9), in a real Chrome: shown in the
// same turn once it was fetched; until then the count stands in its place, and the focus stays with whoever uses the page.
import { readFileSync } from 'node:fs';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { heldFrontBanner, speaks } from './held-badge';
import { appears, section, type HeldWords } from './held-ui';
import type { HeldView } from './sync/client';
import { bundleMounted, launchChrome, WEB_ROOT as root } from './testing/mounted';

type Case = { name: string; input: { view: HeldView; names: Record<string, string> } };
const cases = (file: string) => (JSON.parse(readFileSync(new URL(`../../../fixtures/identity/held/${file}.json`, import.meta.url), 'utf8')) as { cases: Case[] }).cases;
const held = cases('ui_cards').find((c) => c.name === 'a remap beside another remap')!.input;
const nothing = { ...held, view: { ...held.view, items: [], outcomes: {}, ops: {} } };

it('the list is asked for exactly when it has something to say by itself', () => {
  const words: HeldWords = { name: String, subject: (_, id) => id, layer: String, front: () => null, devices: new Map(), me: undefined, date: String, time: String };
  const seen = new Set<boolean>();
  for (const { name, input } of [...cases('ui_cards'), ...cases('place_trash')])
    for (const more of [{}, { quarantined: true }, { on: false }, { on: false, quarantined: true }, { checking: true }, { paused: true }, { items: [], outcomes: {}, ops: {} }]) {
      const view = { ...input.view, ...more };
      seen.add(speaks(view));
      expect(speaks(view), `${name} ${JSON.stringify(more)}`).toBe(appears(section(view, words), false));
    }
  expect([seen.size, speaks(null)]).toEqual([2, false]);
});

it('what opens the app takes the count alone, never the list', () => {
  for (const file of ['../App.svelte', 'held-badge.ts', 'held-watch.ts', 'inbox-state.svelte.ts', 'ui/Fronting.svelte', 'ui/History.svelte', 'ui/Notifications.svelte'])
    expect(readFileSync(new URL(`./${file}`, import.meta.url), 'utf8'), file).not.toMatch(/^\s*import (?!type ).*['/](held-(ui|desk|place|app)|remap|sync-issues|WaitingForYou\.svelte)'/m);
});

let browser: Browser;
let script: string;
beforeAll(async () => {
  [browser, script] = await Promise.all([launchChrome(), bundleMounted({
    name: 'late-screens',
    onLog: false,
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source.endsWith('/held-app')) return 'test:app';
      if (source.endsWith('/lazy-screens')) return 'test:lazy';
    },
    load(id) {
      if (id === 'test:client') return "export const sync = { accountId: 'acct', status: 'live', isLeader: true, subscribe: () => () => {}, projection: () => null, syncIssues: () => [], frontHistory: () => null }";
      if (id === 'test:app') return `
        const name = (id) => window.input.names[id] ?? 'Someone';
        export const heldWords = () => ({ name, subject: (_, id) => name(id), layer: () => 'Fronting', front: () => null, devices: new Map(), time: String, date: String });
        export const heldApp = (words) => ({ account: 'acct', words, reach: () => ({ live: true, leader: true }), remapTimes: () => [], view: () => window.input.view, canErase: () => false,
          configured: () => false, refused: () => [], taken: async () => false, newId: () => 'op', batch: () => {}, unit: () => {} });`;
      if (id === 'test:lazy') return `
        import Waiting from '${root}/src/lib/ui/WaitingForYou.svelte';
        window.asked = 0;
        export const screens = { waiting: () => { window.asked++; return new Promise((ok, no) => { window.arrive = () => ok({ default: Waiting }); window.fail = () => no(new TypeError('Failed to fetch dynamically imported module')); }); } };`;
      if (id === 'test:entry') return `
        import { flushSync, mount } from 'svelte';
        import History from '${root}/src/lib/ui/History.svelte';
        import { held } from '${root}/src/lib/held-state.svelte.ts';
        import { fetchScreen } from '${root}/src/lib/fetched-screens.ts';
        import { screens } from 'test:lazy';
        held.view = window.input.view;
        window.fetched = async () => { const p = fetchScreen(screens.waiting); window.arrive(); await p; window.asked = 0; };
        window.show = () => { mount(History, { target: document.querySelector('main'), props: { projection: { rows: {}, sets: {}, fronts: {}, opaque: 0 }, dark: false } }); flushSync(); };`;
    },
  })]);
}, 60_000);
afterAll(() => browser?.close(), 30_000);

type Win = { asked: number; arrive(): void; fail(): void; show(): void; fetched(): Promise<void> };
async function open(input: unknown, linked: boolean, test: (page: Page) => Promise<void>) {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  try {
    // a page of its own address, for the ?waiting=1 a link carries
    await page.route('http://late.test/**', (r) => r.fulfill({ contentType: 'text/html', body: '<!doctype html><main id="main-content" tabindex="-1"></main>' }));
    await page.goto(`http://late.test/#/history${linked ? '?waiting=1' : ''}`);
    await page.evaluate((input) => { Object.assign(window, { input }); }, input);
    await page.addScriptTag({ content: script });
    await test(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const call = (page: Page, what: 'arrive' | 'fail' | 'show') => page.evaluate((w) => (window as never as Win)[w](), what);
const asked = (page: Page) => page.evaluate(() => (window as never as Win).asked);
const focusedId = (page: Page) => page.evaluate(() => document.activeElement?.id);
const log = (page: Page) => page.locator('button.log');

it('once fetched it is there in the same turn, without a stand-in, and a link leads the focus to it', () => open(held, true, async (page) => {
  const first = await page.evaluate(async () => {
    const w = window as never as Win;
    await w.fetched();
    w.show();
    return { list: !!document.querySelector('#held-heading'), standIn: !!document.querySelector('.waiting') };
  });
  expect([first, await asked(page)]).toEqual([{ list: true, standIn: false }, 0]);
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
}));

it('until it is here the count stands in its place, and then a link leads the focus to it', () => open(held, true, async (page) => {
  await call(page, 'show');
  expect(await page.locator('.waiting').innerText()).toMatch(new RegExp(`^Waiting for you\\s+${heldFrontBanner(held.view)}$`));
  expect([await log(page).count(), await asked(page)]).toEqual([1, 1]);
  await call(page, 'arrive');
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
  expect([await page.locator('.waiting').count(), await page.getByRole('heading', { name: 'Waiting for you' }).count()]).toEqual([0, 1]);
}));

it('someone who went on in the meantime keeps the focus', () => open(held, true, async (page) => {
  await call(page, 'show');
  await page.getByRole('tab', { name: 'Week' }).focus();
  await call(page, 'arrive');
  await page.locator('#held-heading').waitFor();
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  expect(await page.evaluate(() => document.activeElement?.textContent)).toBe('Week');
  // a link followed after that leads there again
  await page.evaluate(() => { location.hash = '#/history'; });
  await page.evaluate(() => { location.hash = '#/history?waiting=1'; });
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
}));

it('when it cannot be fetched the rest of the history stands, and Reload is offered', () => open(held, false, async (page) => {
  await call(page, 'show');
  await call(page, 'fail');
  await page.getByText("Couldn't open this").waitFor();
  expect([await page.getByRole('button', { name: 'Reload' }).count(), await log(page).count(), await page.locator('.waiting').count()]).toEqual([1, 1, 0]);
}));

it('with nothing waiting it is not asked for, so no failure can show', () => open(nothing, false, async (page) => {
  await call(page, 'show');
  await log(page).waitFor();
  expect([await asked(page), await page.locator('.waiting, .empty-state').count(), await focusedId(page)]).toEqual([0, 0, '']);
}));
