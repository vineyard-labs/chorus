// Duals on the screens (IDENTITY §5.4.1, slice D1b), against the real core: one of them in a list and
// on a front, everyone where people are picked, and who it really was in what is kept.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from '@playwright/test';
import { rolldown } from 'rolldown';
import { render } from 'svelte/server';
import { compile, compileModule } from 'svelte/compiler';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { loadCore } from '../core';
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import { sync, type Projection } from '../sync/client';
import { DAY0, dualOps, dualRow, front, rowId, typeOps } from '../testing/dual-fixture';
import { dateText } from '../lineage';
import { DAY, ME, NOW, who, type Op } from '../testing/lineage-fixture';
import DualSwap from './DualSwap.svelte';
import Fronting from './Fronting.svelte';
import History from './History.svelte';
import HomeDashboard from './HomeDashboard.svelte';
import Members from './Members.svelte';
import ProfileRelationships from './ProfileRelationships.svelte';
import Switcher from './Switcher.svelte';

vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
const { wren, ember, ash, kai } = who;
const wasm = readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url));
beforeAll(async () => loadCore(wasm));
beforeEach(() => {
  vi.stubEnv('TZ', 'UTC'); vi.useFakeTimers({ toFake: ['Date'] }); vi.setSystemTime(NOW);
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  Object.assign(sync, { opening: false, device: { account_id: ME } });
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllEnvs(); vi.unstubAllGlobals(); Object.assign(sync, { replica: null, cached: null, device: null }); });

const projected = (more: Op[]) => { const r = new WebReplica('fixture', 1); r.absorb(dualOps([...typeOps(), ...more]), '[]'); return JSON.parse(r.projection()) as Projection; };
const html = (c: unknown, props: Record<string, unknown>) => render(c as never, { props: { dark: false, onswitch: () => {}, onclose: () => {}, ...props } } as never).body;
const words = (body: string) => body.replace(/<!--.*?-->/gs, '').replace(/<[^>]+>/g, '\u0001').replace(/\s*\u0001[\s\u0001]*/g, ' ').replace(/\s+/g, ' ').trim();
const together = () => dualRow(1, [wren, ember]);

describe('what each screen shows', () => {
  it('Members: one row for the dual, named for both, and a count that matches the list', () => {
    const body = html(Members, { projection: projected([together()]) });
    expect(body).toContain(`href="#/members/${wren}"`);
    expect(body).not.toContain(`href="#/members/${ember}"`);
    expect(body).toContain('aria-label="Ember, alternate of Wren"');
    expect(words(body)).toMatch(/All\s+5\b/);
    const plain = html(Members, { projection: projected([]) });
    expect(plain).toContain(`href="#/members/${ember}"`);
    expect(plain).not.toContain('alternate of');
    expect(words(plain)).toMatch(/All\s+6\b/);
  });

  it('the front card and Home: one of them, with the other beside; alone, no control', () => {
    const both = projected([together(), front(ember, wren, kai)]);
    for (const screen of [Fronting, HomeDashboard]) {
      const body = html(screen, { projection: both });
      expect(body).toContain('aria-label="Wren, alternate of Ember"');
      expect(body).not.toContain('alternate of Kai');
      expect(html(screen, { projection: projected([together(), front(ember, kai)]) })).not.toContain('alternate of');
    }
  });

  it('the switcher and the switch log name everyone who is really there', () => {
    const p = projected([together(), front(ember, wren, kai)]);
    const pick = words(html(Switcher, { projection: p }));
    for (const name of ['Wren', 'Ember', 'Kai']) expect(pick).toContain(name);
    const log = html(History, { projection: p });
    for (const name of ['Wren', 'Ember', 'Kai']) expect(log).toContain(name);
    expect(log).not.toContain('alternate of');
  });

  it('the profile: one line naming the others, and the ended ones folded under it', () => {
    const p = projected([dualRow(1, [wren, ember, ash], { since_at: DAY0 }), dualRow(2, [wren, kai], { since_at: DAY0, until_at: NOW - DAY })]);
    const text = words(html(ProfileRelationships, { projection: p, id: wren, own: true }));
    expect(text).toMatch(/Inside 1/);
    expect(text).toContain(`Ember and Ash Dual since ${dateText(DAY0)}`);
    expect(text).toContain(`Ended Kai Dual until ${dateText(NOW - DAY)}`);
    expect(text).not.toContain('No relationships yet');
    expect(words(html(ProfileRelationships, { projection: p, id: ember, own: true }))).toMatch(/Wren and Ash Dual/);
    expect(words(html(ProfileRelationships, { projection: p, id: wren, own: false }))).not.toContain('Dual');
  });

  it('the control: a name for each number of alternates, and nothing for none', () => {
    const w = (id: string, name: string) => ({ type: 'member', id, name, color: '#C0694E', glyph: name[0] });
    expect(html(DualSwap, { name: 'Wren', others: [w(ember, 'Ember'), w(ash, 'Ash')] })).toContain('aria-label="Ember and Ash, alternates of Wren"');
    expect(words(html(DualSwap, { name: 'Wren', others: [w(ember, 'Ember'), w(ash, 'Ash')] }))).toBe('Ember +1');
    expect(words(html(DualSwap, { name: 'Wren', others: [] }))).toBe('');
  });
});

it('every icon these screens name exists', () => {
  for (const file of ['DualSheet', 'DualSwap', 'ProfileRelationships'])
    for (const [, name] of readFileSync(new URL(`./${file}.svelte`, import.meta.url), 'utf8').matchAll(/(?:icon|<Icon name)="([a-z-]+)"/g))
      expect(existsSync(new URL(`../../../public/icons/${name}.svg`, import.meta.url)), `${file}: ${name}`).toBe(true);
});

// ── the sheet and the lists, mounted in a real browser with the real core ──
const root = fileURLToPath(new URL('../../../', import.meta.url)).replaceAll('\\', '/').replace(/\/$/, '');
const svelte = `${root}/node_modules/svelte/src`;
let browser: Browser;
let script: string;
const mocks: Record<string, string> = {
  client: `export const sync = { accountId: '${ME}', status: 'live', subscribe: () => () => {}, newId: () => 'new-' + window.saved.length, createBatch: (ops) => window.saved.push(ops) };`,
  entry: `import 'test:state.svelte.js';
    import { flushSync, mount } from '${svelte}/index-client.js';
    import { loadCore } from '${root}/src/lib/core/index.ts';
    import { dualsOf } from '${root}/src/lib/duals.ts';
    import DualSheet from '${root}/src/lib/ui/DualSheet.svelte';
    import DualSwap from '${root}/src/lib/ui/DualSwap.svelte';
    window.saved = []; window.closes = 0;
    window.start = (bytes) => loadCore(Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0)));
    window.sheet = (projection, id, change) => {
      mount(DualSheet, { target: document.body, props: { projection, id, dual: change ? dualsOf(projection).of(id)[0] : null, onclose: () => window.closes++ } });
      flushSync();
    };
    window.swap = (props) => { mount(DualSwap, { target: document.body, props: { ...props, dark: false, onpick: (w) => (window.picked = w.id) } }); flushSync(); };`,
  'state.svelte.js': 'export {};',
};
beforeAll(async () => {
  const bundle = await rolldown({ input: 'test:entry', platform: 'browser', resolve: { conditionNames: ['browser', 'import', 'default'] }, onLog: () => {}, plugins: [{
    name: 'mounted-duals',
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source === 'svelte') return `${svelte}/index-client.js`;
      if (source === 'svelte/reactivity') return `${svelte}/reactivity/index-client.js`;
      if (source.startsWith('svelte/internal/')) return `${svelte}/internal/${source.slice('svelte/internal/'.length)}${source === 'svelte/internal/client' ? '/index.js' : '.js'}`;
    },
    load(id) { if (id.startsWith('test:')) return mocks[id.slice(5)]; },
    async transform(code, id) {
      if (id.endsWith('.svelte.js')) return compileModule(code, { filename: id, generate: 'client' }).js.code;
      if (id.endsWith('.svelte')) return compile(code, { filename: id, generate: 'client', css: 'injected' }).js.code;
    },
  }] });
  try { script = (await bundle.generate({ format: 'iife' })).output[0].code; } finally { await bundle.close(); }
  const chrome = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
  browser = await chromium.launch({ headless: true, ...(existsSync(chrome) ? { executablePath: chrome } : {}) });
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

async function open(use: (page: Page) => Promise<void>) {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  try {
    await page.clock.setFixedTime(NOW);
    await page.setContent('<html><body></body></html>');
    await page.addScriptTag({ content: script });
    await page.evaluate((b) => (window as any).start(b), wasm.toString('base64'));
    await use(page);
  } finally { await page.close(); }
}
const saved = (page: Page) => page.evaluate(() => (window as any).saved as { kind: string; entity_id: string | null; payload: any }[][]);
const sheet = (page: Page, p: Projection, id: string, change = false) => page.evaluate(([a, b, c]) => (window as any).sheet(a, b, c), [p, id, change] as const);

describe('the sheet', () => {
  it('makes a dual with the keyboard alone: pick, who is usually shown, one save', () => open(async (page) => {
    await sheet(page, projected([]), wren);
    const dialog = page.getByRole('dialog', { name: "Wren's dual" });
    await page.getByRole('button', { name: 'Next' }).press('Enter');
    expect(await page.getByRole('alert').innerText()).toBe('Pick at least one alternate.');
    expect(await dialog.getByText('Wren', { exact: true }).count()).toBe(0); // not their own alternate
    await dialog.getByText('Ember', { exact: true }).locator('xpath=ancestor-or-self::*[self::button or self::label][1]').press('Space');
    await page.getByRole('button', { name: 'Next' }).press('Enter');
    const usual = page.getByRole('radiogroup', { name: 'Usually shown' });
    expect(await usual.getByRole('radio', { name: 'Wren' }).getAttribute('aria-checked')).toBe('true');
    await usual.getByRole('radio', { name: 'Ember' }).press('Space');
    await page.getByRole('button', { name: 'Save' }).press('Enter');
    const [ops] = await saved(page);
    expect(ops.map((o) => o.kind)).toEqual(['relationship.set']);
    expect(ops[0].payload.ends.map((e: { id: string }) => e.id)).toEqual([ember, wren]);
    expect('since_at' in ops[0].payload).toBe(false);
    expect(await page.evaluate(() => (window as any).closes)).toBe(1);
  }), 30_000);

  it('a change says what ends before it is saved; Cancel writes nothing', () => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    expect(await page.getByRole('status').count()).toBe(0);
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByText('Kai', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    expect(await page.getByRole('status').innerText()).toBe('The dual as it was ends now, and one with Wren, Ember and Kai starts. The old one stays in their records.');
    expect(await page.getByRole('button', { name: 'Take Ember out of the dual' }).count()).toBe(1);
    expect(await saved(page)).toEqual([]);
    await page.getByRole('button', { name: 'Save' }).click();
    expect((await saved(page))[0].map((o) => Object.keys(o.payload).includes('until_at'))).toEqual([true, false]);
  }), 30_000);

  it('End asks first; Escape closes the question, not the sheet; then it is one dated end', () => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    await page.getByRole('button', { name: 'End this dual' }).click();
    const ask = page.getByRole('dialog', { name: 'End this dual?' });
    expect(await ask.innerText()).toContain('Wren and Ember are listed separately again.');
    await page.keyboard.press('Escape');
    expect([await ask.count(), await page.evaluate(() => (window as any).closes)]).toEqual([0, 0]);
    await page.getByRole('button', { name: 'End this dual' }).click();
    await ask.getByRole('button', { name: 'End dual' }).click();
    expect((await saved(page)).map((b) => b.map((o) => [o.entity_id, o.payload]))).toEqual([[[rowId(1), { until_at: NOW }]]]);
  }), 30_000);

  it('the control opens the alternates from the keyboard', () => open(async (page) => {
    const w = (id: string, name: string) => ({ type: 'member', id, name, color: '#C0694E', glyph: name[0] });
    await page.evaluate((others) => (window as any).swap({ name: 'Wren', others }), [w(ember, 'Ember'), w(ash, 'Ash')]);
    await page.keyboard.press('Tab');
    expect(await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toBe('Ember and Ash, alternates of Wren');
    await page.keyboard.press('Enter');
    const menu = page.getByRole('dialog', { name: "Wren's alternates" });
    await menu.getByText('Ash', { exact: true }).click();
    expect(await page.evaluate(() => (window as any).picked)).toBe(ash);
    expect(await menu.count()).toBe(0);
  }), 30_000);
});
