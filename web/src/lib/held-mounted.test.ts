// The held-changes screens in a real Chrome: focus, keyboard, read-out, phone width and large text (IDENTITY §8.5).
import { readFileSync } from 'node:fs';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT as root } from './testing/mounted';

type Input = { view: { outcomes: Record<string, unknown> }; names: Record<string, string>; can_erase: string[] };
const cases = (file: string) => (JSON.parse(readFileSync(new URL(`../../../fixtures/identity/held/${file}.json`, import.meta.url), 'utf8')) as { cases: { name: string; input: Input }[] }).cases;
const input = (file: string, name: string) => cases(file).find((c) => c.name === name)!.input;

let browser: Browser;
let script: string;
beforeAll(async () => {
  [browser, script] = await Promise.all([launchChrome(), bundleMounted({
    name: 'held-screens',
    onLog: false,
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source.endsWith('/held-app')) return 'test:app';
      if (/\/(sync\/persist|sync\/uploads|remap-words|remap-input)$/.test(source)) return 'test:page';
      for (const m of ['data', 'front-view', 'fronting-subjects', 'chat-visible']) if (source.endsWith(`/${m}`)) return `test:${m}`;
    },
    load(id) {
      if (id === 'test:client') return "export const sync = { accountId: 'acct', status: 'live', isLeader: true, subscribe: () => () => {}, syncIssues: () => window.issues ?? [] }";
      if (id === 'test:app') return `
        const names = window.input.names;
        const name = (id) => names[id] ?? 'Someone';
        export const heldWords = () => ({ name, subject: (_, id) => name(id), layer: () => 'Fronting', front: () => null, devices: new Map([['phone', 'Phone']]), time: String, date: String });
        export const heldApp = (words) => ({ account: 'acct', words, reach: () => ({ live: !window.offline, leader: true }), remapTimes: () => [], view: () => window.view,
          canErase: (id) => window.input.can_erase.includes(id), configured: () => true, refused: () => [], taken: async () => false, newId: () => 'op-' + Math.random(),
          batch: (ops) => { window.batches.push(ops); window.answer(); }, unit: (ops) => { window.units.push(ops); if (!window.wait) window.answer(); } });`;
      if (id === 'test:page') return 'export const blockedBlobs = async () => []; export const retryUpload = async () => {}; export const remapPlans = () => []; export const memberNames = () => new Map(Object.entries(window.input.names));';
      if (id === 'test:data') return 'export const fuzzy = (q, t) => (t.toLowerCase().includes(q.toLowerCase()) ? 0 : null); export const channels = () => []; export const members = () => []; export const groups = () => []; export const trashItems = () => window.items ?? [];';
      if (id === 'test:front-view') return "export const frontLayers = () => [{ id: 'front', name: 'Fronting' }, { id: 'cocon', name: 'Co-conscious' }]; export const frontList = () => []";
      if (id === 'test:fronting-subjects') return "export const ownMembers = () => Object.entries(window.input.names).map(([id, name]) => ({ id, name })); export const whoMap = () => new Map(); export const whoKey = String;";
      if (id === 'test:chat-visible') return 'export const chatShown = () => () => true;';
      if (id === 'test:entry') return `
        import { mount } from 'svelte';
        import Trash from '${root}/src/lib/ui/Trash.svelte';
        import Waiting from '${root}/src/lib/ui/WaitingForYou.svelte';
        import Issues from '${root}/src/lib/ui/settings/SyncIssuesPage.svelte';
        import { held } from '${root}/src/lib/held-state.svelte.ts';
        Object.assign(window, { batches: [], units: [], view: window.input.view });
        // as core does: the answer shows at once
        window.answer = () => { window.view = { ...window.view, outcomes: {} }; held.view = window.view; };
        // the server's word on one of them, a while after the press or from another device
        window.became = (id, state) => { window.view = { ...window.view, outcomes: { ...window.view.outcomes, [id]: state && { state } } }; held.view = window.view; };
        mount(window.issues ? Issues : window.trash ? Trash : Waiting, { target: document.querySelector('main'), props: { projection: {}, deepLinked: window.linked } });
        setTimeout(() => (held.view = window.view), 10);`;
    },
  })]);
}, 60_000);
afterAll(() => browser?.close(), 30_000);

const css = (file: string) => readFileSync(new URL(`./design/${file}`, import.meta.url), 'utf8');
/** The app's own stylesheet; the page has no server to fetch the font from. */
const style = css('base.css').replace("@import './tokens.css';", () => css('tokens.css'))
  .replace('/fonts/hanken-grotesk.ttf', () => `data:font/ttf;base64,${readFileSync(`${root}/public/fonts/hanken-grotesk.ttf`, 'base64')}`);
const WIDTH = 160;

/** Nothing is cut off at the side, in the page or in an open sheet: neither scrolls sideways, and no words stand outside. */
async function fits(page: Page) {
  expect(await page.evaluate(() => [document.documentElement, ...document.querySelectorAll('[role=dialog]')].map((e) => e.scrollWidth - e.clientWidth))).toEqual(
    await page.evaluate(() => [document.documentElement, ...document.querySelectorAll('[role=dialog]')].map(() => 0)));
  expect(await page.evaluate(() => [...document.querySelectorAll('main *, [role=dialog] *')].filter((e) => {
    if (e.closest('[role=tablist]')) return false; // the tabs scroll by themselves
    const r = e.getBoundingClientRect();
    return [...e.childNodes].some((n) => n.nodeType === 3 && n.textContent!.trim()) && r.width > 0 && (r.left < 0 || r.right > innerWidth + 0.5 || (e as HTMLElement).scrollWidth > (e as HTMLElement).clientWidth + 1 && getComputedStyle(e).display !== 'inline');
  }).map((e) => `${e.tagName}.${e.className}: ${e.textContent!.trim().slice(0, 40)}`))).toEqual([]);
}

/** A phone 320 px wide at a zoom of 200 %: the app's sizes are in px, so that is how a browser makes its text larger. */
async function open(of: Input, linked: boolean, test: (page: Page) => Promise<void>, trash = false, issues?: unknown[], clock = false) {
  const page = await browser.newPage({ viewport: { width: WIDTH, height: 300 }, deviceScaleFactor: 2 });
  page.setDefaultTimeout(5000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  try {
    if (clock) await page.clock.install();
    await page.setContent(`<!doctype html><style>${style}\nbody{height:4000px} main{padding:var(--s-4)}</style><main></main>`);
    await page.evaluate(([input, linked, trash, issues]) => { Object.assign(window, { input, linked, trash, issues }); scrollTo(0, linked ? 2200 : 0); }, [of, linked, trash, issues] as const);
    await page.addScriptTag({ content: script });
    await page.waitForSelector(issues ? '.card' : '#held-heading');
    await test(page);
    expect(await page.evaluate(() => getComputedStyle(document.body).fontFamily)).toContain('Hanken Grotesk');
    await fits(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const focused = (page: Page) => page.evaluate(() => document.activeElement?.id || document.activeElement?.textContent);

it('Review leads to the heading, and the keyboard goes on from there', () => open(input('ui_cards', 'a remap beside another remap'), true, async (page) => {
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
  expect(await page.evaluate(() => scrollY)).toBeLessThan(100);
  await page.keyboard.press('Tab');
  expect(await focused(page)).toBe('Apply');
  expect(await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toMatch(/^Apply, Remap from /);
}));

it('a press is read out, and the last card gives the focus to the heading, which stays', () => open(input('ui_cards', 'a remap beside another remap'), false, async (page) => {
  // the box a screen reader listens to is there before the words
  expect(await page.locator('.held [role=status]').count()).toBe(1);
  expect(await page.evaluate(() => getComputedStyle(document.querySelector('.held [role=status]')!).display)).not.toBe('none');
  await page.getByRole('button', { name: /^Apply,/ }).focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
  expect(await page.locator('.held [role=status]').textContent()).toBe('Saving…');
  expect(await page.locator('.held').textContent()).toContain('Nothing waiting for you.');
  await page.getByRole('button', { name: 'Back to Front history' }).click();
  expect(await page.locator('.held').count()).toBe(0);
}));

it('a question is closed with Escape, and the focus is back on its card', () => open(input('ui_cards', 'a remap beside another remap'), false, async (page) => {
  await page.getByRole('button', { name: /^More,/ }).click();
  await fits(page);
  await page.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
  await fits(page);
  await page.getByText("This can't be undone. It was never part of your history.").waitFor();
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.activeElement?.tagName === 'ARTICLE');
  expect(await page.evaluate(() => (window as never as { units: unknown[] }).units)).toEqual([]);
}));

const became = (page: Page, id: string, state?: string) => page.evaluate(([id, state]) => (window as never as { became(id: string, state?: string): void }).became(id!, state), [id, state]);

it('a deleted card gives the focus to the next one when it goes, and takes it from nowhere else', () => open(input('ui_cards', 'two devices, one to place'), false, async (page) => {
  await page.evaluate(() => Object.assign(window, { wait: true }));
  const ids = await page.locator('article').evaluateAll((all) => all.map((a) => a.id));
  const at = await page.locator('article').evaluateAll((all) => all.findIndex((a) => /More/.test(a.textContent!)));
  expect(at).toBeLessThan(ids.length - 1);
  await page.locator('article').nth(at).getByRole('button', { name: /^More,/ }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
  await page.waitForFunction((id) => document.activeElement?.id === id, ids[at]);
  await became(page, ids[at].slice(5));
  await page.waitForFunction((id) => document.activeElement?.id === id, ids[at + 1]);
  await page.locator('article').last().getByRole('button').first().focus();
  const on = await focused(page);
  if (ids.length > 2) await became(page, ids[at ? 0 : 1].slice(5), 'applied');
  expect([await page.locator('article').count(), await focused(page)]).toEqual([ids.length - 2, on]);
}));

it('"Show all" gives the focus to the first line it brings', async () => {
  const of = structuredClone(input('ui_cards', 'a remap beside another remap'));
  const names = Object.fromEntries(['Ash', 'Bay', 'Cove', 'Dell', 'Elm', 'Fen'].map((n) => [n.toLowerCase(), n]));
  const entries = Object.keys(names).map((from) => ({ from: [from], to: ['kit'], kind: 'rename' }));
  const remap = Object.values((of.view as unknown as { ops: Record<string, { kind: string; payload: { entries: unknown } }> }).ops).filter((o) => o.kind === 'remap.create');
  for (const r of remap) r.payload.entries = entries;
  Object.assign(of.names, names);
  const press = async (page: Page) => {
    await page.getByRole('button', { name: /^Show all 6/ }).focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.activeElement?.textContent?.startsWith('Elm '));
    expect(await page.getByRole('button', { name: /^Show all/ }).count()).toBe(0);
  };
  await open(of, false, press);
  await open(of, false, press, false, [{ id: 'i', kind: 'remap.create', scope: 'account:acct', entity_id: 'r', payload: { entries }, code: 'made_before_update', message: '' }]);
});

it('a second answer with the same words is read out too, and stands its own ten seconds', () => open(input('ui_cards', 'two devices, one to place'), false, async (page) => {
  await page.evaluate(() => {
    const read: string[] = [];
    Object.assign(window, { offline: true, wait: true, answer: () => {}, read });
    new MutationObserver((all) => { for (const m of all) for (const n of m.type === 'characterData' ? [m.target] : m.addedNodes) if (n.textContent) read.push(n.textContent); })
      .observe(document.querySelector('.held [role=status]')!, { childList: true, characterData: true, subtree: true });
  });
  const box = page.locator('.held [role=status]');
  const says = "Saved on this device. Your server checks it when you're online.";
  const aside = async (n: number) => {
    const id = await page.locator('article').nth(n).getAttribute('id');
    await page.locator('article').nth(n).getByRole('button', { name: /^Set aside,/ }).click();
    await became(page, id!.slice(5), 'trash');
    await page.locator(`[id="${id}"]`).waitFor({ state: 'detached' });
  };
  expect((await box.boundingBox())?.height ?? 0).toBe(0);
  await aside(0);
  expect(await box.textContent()).toBe(says);
  await page.clock.runFor(9000);
  await aside(0);
  expect(await page.evaluate(() => (window as never as { read: string[] }).read)).toEqual([says, says]);
  await page.clock.runFor(2000);
  expect(await box.textContent()).toBe(says);
  await page.clock.runFor(9000);
  await expect.poll(async () => [await box.textContent(), (await box.boundingBox())?.height ?? 0], { timeout: 4000 }).toEqual(['', 0]);
}, false, undefined, true));

const units = (page: Page) => page.evaluate(() => (window as never as { units: { kind: string; payload: { entry?: unknown; entries?: { subject_id: string; layer_id: string }[] } }[][] }).units);

const withMoss = (i: Input): Input => ({ ...i, names: { ...i.names, moss: 'Moss' } });

it('placing a change with the keyboard: rows, a layer, someone else, and the reason why the button is off', () => open(withMoss(input('place_trash', 'a switch, both heirs, beside someone')), false, async (page) => {
  await page.getByRole('button', { name: /^Place this change,/ }).focus();
  await page.keyboard.press('Enter');
  const sheet = page.getByRole('dialog', { name: 'Place this change' });
  const go = sheet.getByRole('button', { name: 'Place this change' });
  const boxes = sheet.getByRole('checkbox');
  expect([await boxes.count(), await boxes.first().isChecked(), await go.isEnabled()]).toEqual([2, true, true]);
  for (const i of [0, 1]) { await boxes.nth(i).focus(); await page.keyboard.press('Space'); }
  expect([await sheet.getByRole('status').textContent(), await go.isDisabled()]).toEqual(['Pick who this was.', true]);
  // somebody else, over the sheet; the focus comes back into it
  await sheet.getByRole('button', { name: /^Someone else/ }).click();
  const over = page.getByRole('dialog', { name: 'Someone else' });
  expect(await over.getByRole('button', { name: 'Kb', exact: true }).count()).toBe(0); // has a row already
  await over.getByRole('button', { name: 'Moss', exact: true }).click();
  await page.waitForFunction(() => !!document.activeElement?.closest('[aria-label="Place this change"]'));
  expect([await boxes.count(), await boxes.nth(2).isChecked(), await sheet.getByRole('status').textContent()]).toEqual([3, true, '']);
  await sheet.getByRole('combobox', { name: /^Layer of / }).selectOption('cocon');
  await fits(page);
  await go.click();
  const [ops] = await units(page);
  expect(ops.map((o) => o.kind)).toEqual(['front.change', 'front.review_resolve']);
  expect(ops[0].payload.entries!.map((e) => [e.subject_id, e.layer_id])).toEqual([['moss', 'cocon'], ['fern', 'front']]); // in Kit's place
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
}));

it('Trash: set-aside changes first, restored with the keyboard, and the heading stays with a line under it', () => open(input('place_trash', 'a remap that can be deleted'), false, async (page) => {
  expect(await page.locator('.page-header p').textContent()).toBe('1 item');
  expect(await page.getByText('Trash is empty').count()).toBe(0);
  await page.getByRole('tab', { name: 'Posts' }).click();
  expect([await page.locator('.held').count(), await page.getByText('Nothing here').count()]).toEqual([0, 1]);
  await page.getByRole('tab', { name: 'All' }).click();
  await page.getByRole('button', { name: /^Restore, Remap from / }).focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.activeElement?.id === 'held-heading');
  expect(await page.locator('.held').textContent()).toContain('Nothing set aside.');
  expect(await page.getByText('Trash is empty').count()).toBe(0);
  expect(await page.locator('.held [role=status]').textContent()).toBe('Saving…');
}, true));
