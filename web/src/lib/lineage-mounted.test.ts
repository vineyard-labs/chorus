// Lineage where it moves: the wake when a dated remap starts while a screen is open, the remap list
// taking the keyboard to the remap a profile points at, and a mention's reading without a pointer
// (slice I3d). Mounted in a real browser: server rendering runs no effect, focus or style.
import { afterAll, beforeAll, expect, it } from 'vitest';
import { chromium, type Browser, type Page } from '@playwright/test';
import { rolldown } from 'rolldown';
import { compile } from 'svelte/compiler';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url)).replaceAll('\\', '/').replace(/\/$/, '');
const svelte = `${root}/node_modules/svelte/src`;
let browser: Browser;
let script: string;

const mocks: Record<string, string> = {
  // a remap reads as core would: the heir once it has started (the fold itself is core's tests')
  core: `export const core = { lineageResolveMany: (rows, items, at) => items.map(({ id }) => {
    const on = rows.remaps.some((r) => r.effective_at <= at);
    return { ids: [on ? 'ember' : id], recorded_as: on ? id : null, ended: false, why: [] };
  }) };`,
  client: `export const sync = { accountId: 'me', status: 'live', remaps: () => window.remaps };`,
  empty: `<script>let props = $props();</script>`,
  probe: `<script>
    import { authorText, lineageOf } from '${root}/src/lib/lineage.ts';
    let { projection } = $props();
    const lineage = $derived(lineageOf(projection));
  </script><p>{authorText(lineage, { authors: ['wren'], occurred_at: 1 }, (id) => id)}</p>`,
  entry: `import { flushSync, mount, unmount } from '${svelte}/index-client.js';
    import { lineageOf } from '${root}/src/lib/lineage.ts';
    import Probe from 'test:probe.svelte';
    import RemapList from '${root}/src/lib/ui/RemapList.svelte';
    import RichText from '${root}/src/lib/ui/RichText.svelte';
    const target = document.body.appendChild(document.createElement('main'));
    const components = { Probe, RemapList, RichText };
    window.show = (name, props) => {
      const state = window.reactive(props), app = mount(components[name], { target, props: state });
      flushSync();
      return { state, stop: () => unmount(app) };
    };
    window.lineageOf = lineageOf;`,
  'state.svelte.js': `export const reactive = (value) => { const state = $state(value); return state; }; window.reactive = reactive;`,
};

beforeAll(async () => {
  const bundle = await rolldown({ input: 'test:entry', platform: 'browser', resolve: { conditionNames: ['browser', 'import', 'default'] }, plugins: [{
    name: 'mounted-lineage',
    resolveId(source, importer) {
      importer = importer?.replaceAll('\\', '/');
      if (source.startsWith('test:')) return source;
      if (/\/core$/.test(source) && importer?.startsWith(root + '/src')) return 'test:core';
      if (source.endsWith('/sync/client')) return 'test:client';
      if (importer?.endsWith('/ui/RemapList.svelte') && source === './RemapSheet.svelte') return 'test:empty.svelte';
      if (source === 'svelte') return `${svelte}/index-client.js`;
      if (source === 'svelte/reactivity') return `${svelte}/reactivity/index-client.js`;
      if (source.startsWith('svelte/internal/')) return `${svelte}/internal/${source.slice('svelte/internal/'.length)}${source === 'svelte/internal/client' ? '/index.js' : '.js'}`;
    },
    load(id) {
      if (id === 'test:entry') return `import 'test:state.svelte.js';${mocks.entry}`;
      if (id.startsWith('test:')) return mocks[id.slice(5)] ?? mocks[id.slice(5).replace(/\.svelte$/, '')];
    },
    async transform(code, id) {
      if (id === 'test:state.svelte.js') return (await import('svelte/compiler')).compileModule(code, { filename: 'state.svelte.js', generate: 'client' }).js.code;
      if (id.endsWith('.svelte')) return compile(code, { filename: id.replace('test:', ''), generate: 'client', css: 'injected' }).js.code;
    },
  }] });
  try { script = (await bundle.generate({ format: 'iife' })).output[0].code; } finally { await bundle.close(); }
  const chrome = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
  browser = await chromium.launch({ headless: true, ...(existsSync(chrome) ? { executablePath: chrome } : {}) });
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

async function open(): Promise<Page> {
  const page = await browser.newPage();
  await page.setContent('<html><body></body></html>');
  await page.evaluate(() => {
    // every timer still waiting, so one left behind shows
    const w = window as any, set = window.setTimeout.bind(window), clear = window.clearTimeout.bind(window);
    w.waiting = new Set();
    w.setTimeout = (f: () => void, ms: number) => { const t = set(() => { w.waiting.delete(t); f(); }, ms); w.waiting.add(t); return t; };
    w.clearTimeout = (t: number) => { w.waiting.delete(t); clear(t); };
  });
  await page.addScriptTag({ content: script });
  return page;
}

it('a remap dated later changes an open screen when it starts, and leaves no timer behind', async () => {
  const page = await open();
  try {
    const projection = (starts: number) => ({ rows: {
      remap: { r: { exists: true, fields: { account_id: 'me', effective_at: starts, until_at: null } } },
      remap_entry: { e: { exists: true, fields: { remap_id: 'r', entry_id: 'e', mode: 'recreated' } } },
      remap_member: { m: { exists: true, fields: { remap_id: 'r', entry_id: 'e', side: 'from', member_id: 'wren', position: 0 } } },
    } });
    const text = () => page.locator('main').innerText();
    const waiting = () => page.evaluate(() => (window as any).waiting.size);
    const now = await page.evaluate(() => Date.now());

    // read outside any screen: an answer, and no timer
    await page.evaluate((p) => { (window as any).lineageOf(p); }, projection(now + 60_000));
    expect(await waiting()).toBe(0);

    // two screens share one timer; closing both clears it before it fires
    await page.evaluate((p) => { const w = window as any; w.one = w.show('Probe', { projection: p }); w.two = w.show('Probe', { projection: w.one.state.projection }); }, projection(now + 60_000));
    expect(await text()).toContain('wren');
    expect(await waiting()).toBe(1);
    await page.evaluate(() => (window as any).one.stop());
    expect(await waiting()).toBe(1);
    await page.evaluate(() => (window as any).two.stop());
    expect(await waiting()).toBe(0);

    // it starts while the screen is open: no reload, no new projection
    await page.evaluate((p) => { const w = window as any; p.rows.remap.r.fields.effective_at = Date.now() + 700; w.one = w.show('Probe', { projection: p }); }, projection(0));
    expect(await text()).toBe('wren');
    await expect.poll(text, { timeout: 5000 }).toBe('ember');
    expect(await waiting()).toBe(0);
    await page.evaluate(() => (window as any).one.stop());
    expect(await waiting()).toBe(0);
  } finally { await page.close(); }
});

it('the remap list puts the keyboard on the remap it was opened at, and follows another', async () => {
  const page = await open();
  try {
    const focused = () => page.evaluate(() => document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.tagName);
    await page.evaluate(() => {
      const w = window as any;
      w.remaps = ['r1', 'r2', 'r3'].map((id, i) => ({ id, effective_at: Date.UTC(2026, 11, 1 + i, 12), until_at: null, scope: 'partial', entries: [], companions: [], reversed: false }));
      w.list = w.show('RemapList', { projection: { rows: { member: {} } }, at: 'r2' });
    });
    expect(await focused()).toMatch(/^Remap, .*\b2\b/);
    await page.evaluate(() => { (window as any).list.state.at = 'r3'; });
    await expect.poll(focused).toMatch(/^Remap, .*\b3\b/);
    // a sync while the list is open does not take the keyboard back
    await page.evaluate(() => { const w = window as any; (document.activeElement as HTMLElement).blur(); w.remaps = [...w.remaps]; w.list.state.projection = { rows: { member: {} } }; });
    await page.waitForTimeout(50);
    expect(await focused()).toBe('BODY');
  } finally { await page.close(); }
});

it('a mention says who it reads as to a screen reader and beside the keyboard, with no tab stop and no change to the text', async () => {
  const page = await open();
  try {
    await page.evaluate(() => {
      document.querySelector('main')!.innerHTML = '<article class="post"></article>';
      const w = window as any;
      w.show('RichText', { text: 'hi @Wren', entities: [{ type: 'mention', offset: 3, length: 5, target_type: 'member', target_id: 'wren' }], reads: () => 'Reads as Ember' });
      const post = document.querySelector('article')!;
      post.append(document.querySelector('.rich')!, Object.assign(document.createElement('button'), { textContent: 'Actions' }));
    });
    expect(await page.locator('article').ariaSnapshot()).toContain('@Wren (Reads as Ember)');
    expect(await page.locator('.rich').evaluate((e) => e.textContent!.trim())).toBe('hi @Wren');
    const shown = () => page.locator('[data-reads]').evaluate((e) => getComputedStyle(e, '::after').position);
    expect(await shown()).toBe('absolute');
    await page.keyboard.press('Tab');
    expect(await page.evaluate(() => document.activeElement?.textContent)).toBe('Actions');
    expect(await shown()).toBe('static');
  } finally { await page.close(); }
});
