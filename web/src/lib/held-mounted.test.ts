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
    },
    load(id) {
      if (id === 'test:client') return "export const sync = { accountId: 'acct', status: 'live', isLeader: true, subscribe: () => () => {} }";
      if (id === 'test:app') return `
        const names = window.input.names;
        const name = (id) => names[id] ?? 'Someone';
        export const heldWords = () => ({ name, subject: (_, id) => name(id), layer: () => 'Fronting', front: () => null, devices: new Map([['phone', 'Phone']]), time: String, date: String });
        export const heldApp = (words) => ({ account: 'acct', words, reach: () => ({ live: true, leader: true }), remapTimes: () => [], view: () => window.view,
          canErase: (id) => window.input.can_erase.includes(id), configured: () => true, refused: () => [], taken: async () => false, newId: () => 'op-' + Math.random(),
          batch: (ops) => { window.batches.push(ops); window.answer(); }, unit: (ops) => { window.units.push(ops); window.answer(); } });`;
      if (id === 'test:entry') return `
        import { mount } from 'svelte';
        import Waiting from '${root}/src/lib/ui/WaitingForYou.svelte';
        import { held } from '${root}/src/lib/held-state.svelte.ts';
        Object.assign(window, { batches: [], units: [], view: window.input.view });
        // as core does: the answer shows at once
        window.answer = () => { window.view = { ...window.view, outcomes: {} }; held.view = window.view; };
        mount(Waiting, { target: document.querySelector('main'), props: { projection: {}, deepLinked: window.linked } });
        setTimeout(() => (held.view = window.view), 10);`;
    },
  })]);
}, 60_000);
afterAll(() => browser?.close(), 30_000);

/** 320 px wide with text twice as large, as somebody has it who can't read the small one. */
async function open(of: Input, linked: boolean, test: (page: Page) => Promise<void>) {
  const page = await browser.newPage({ viewport: { width: 320, height: 600 } });
  page.setDefaultTimeout(5000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  try {
    await page.setContent('<!doctype html><style>html{font-size:200%}body{height:4000px;margin:8px}</style><main></main>');
    await page.evaluate(([input, linked]) => { Object.assign(window, { input, linked }); scrollTo(0, linked ? 2200 : 0); }, [of, linked] as const);
    await page.addScriptTag({ content: script });
    await page.waitForSelector('#held-heading');
    await test(page);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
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
  await page.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
  await page.getByText("This can't be undone. It was never part of your history.").waitFor();
  await page.keyboard.press('Escape');
  await page.waitForFunction(() => document.activeElement?.tagName === 'ARTICLE');
  expect(await page.evaluate(() => (window as never as { units: unknown[] }).units)).toEqual([]);
}));
