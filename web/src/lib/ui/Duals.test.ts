// Duals on the screens (IDENTITY §5.4.1, slice D1b), against the real core: one of them in a list and
// on a front, everyone where people are picked, and who it really was in what is kept.
import { existsSync, readFileSync } from 'node:fs';
import { type Browser, type Page } from '@playwright/test';
import { render } from 'svelte/server';
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { bundleMounted, launchChrome, SVELTE_SRC as svelte, WEB_ROOT as root } from '../testing/mounted';
import { loadCore } from '../core';
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import { sync, type Projection } from '../sync/client';
import { DAY0, dualOps, dualRow, front, rowId, typeOps } from '../testing/dual-fixture';
import { dateText } from '../lineage';
import { DAY, DEC1, ME, NOW, who, type Op, type RemapShape } from '../testing/lineage-fixture';
import DualSwap from './DualSwap.svelte';
import Fronting from './Fronting.svelte';
import History from './History.svelte';
import HomeDashboard from './HomeDashboard.svelte';
import Members from './Members.svelte';
import ProfileRelationships from './ProfileRelationships.svelte';
import Switcher from './Switcher.svelte';

vi.hoisted(() => Object.assign(globalThis, { location: { hash: '' }, addEventListener: () => {} }));
const { wren, ember, ash, kai } = who;
const KAI_IS_WREN: RemapShape[] = [{ at: DEC1, changes: [{ from: ['wren'], to: ['kai'], mode: 'replaced' }] }];
const wasm = readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url));
beforeAll(async () => loadCore(wasm));
beforeEach(() => {
  vi.stubEnv('TZ', 'UTC'); vi.useFakeTimers({ toFake: ['Date'] }); vi.setSystemTime(NOW);
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} });
  Object.assign(sync, { opening: false, device: { account_id: ME } });
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllEnvs(); vi.unstubAllGlobals(); Object.assign(sync, { replica: null, cached: null, device: null }); });

const projected = (more: Op[], remaps: RemapShape[] = []) => { const r = new WebReplica('fixture', 1); r.absorb(dualOps([...typeOps(), ...more], remaps), '[]'); return JSON.parse(r.projection()) as Projection; };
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
    expect(text).toContain(`Ended Kai Dual ${dateText(DAY0)} to ${dateText(NOW - DAY)}`);
    expect(text).not.toContain('No relationships yet');
    expect(words(html(ProfileRelationships, { projection: p, id: ember, own: true }))).toMatch(/Wren and Ash Dual/);
    expect(words(html(ProfileRelationships, { projection: p, id: wren, own: false }))).not.toContain('Dual');
  });

  it('the profile dates each alternate by their own rows; whoever was taken out is under Ended, without a button', () => {
    const D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY;
    const rows = [dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }), dualRow(2, [wren, ember, kai], { since_at: D8, supersedes: rowId(1) })];
    const page = (more: Op[], id: string) => words(html(ProfileRelationships, { projection: projected(more), id, own: true }));
    expect(page(rows, wren)).toContain(`Ember and Kai Dual Ember, since ${dateText(DEC1)} Kai, since ${dateText(D8)}`);
    expect(page(rows, kai)).toContain(`Wren and Ember Dual since ${dateText(D8)}`);
    const out = [dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }), dualRow(2, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }), dualRow(3, [wren, ember], { since_at: D10, supersedes: rowId(2) })];
    expect(page(out, kai)).toContain(`Ended Wren and Ember Dual ${dateText(D8)} to ${dateText(D10)}`);
    expect(page(out, wren)).toContain(`Ember Dual since ${dateText(DEC1)} Ended Kai Dual ${dateText(D8)} to ${dateText(D10)}`);
    expect(html(ProfileRelationships, { projection: projected(out), id: kai, own: true })).not.toContain('Edit the ended dual');
    const outEnded = [dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }), dualRow(2, [wren, ember, kai], { since_at: D8, until_at: D10, supersedes: rowId(1) }), dualRow(3, [wren, ember], { since_at: D10, until_at: NOW, supersedes: rowId(2) })];
    expect(html(ProfileRelationships, { projection: projected(outEnded), id: kai, own: true })).toContain('Edit the ended dual with Wren and Ember');
  });

  it('the profile renders joined Ended history across staggered and separate-end combined rows without exposing unrelated row actions', () => {
    const D2 = DEC1 + DAY, D4 = DEC1 + 3 * DAY, D5 = DEC1 + 4 * DAY, D8 = DEC1 + 7 * DAY, D10 = DEC1 + 9 * DAY, D12 = DEC1 + 11 * DAY;
    const page = (more: Op[], id: string) => words(html(ProfileRelationships, { projection: projected(more), id, own: true }));
    const raw = (more: Op[], id: string) => html(ProfileRelationships, { projection: projected(more), id, own: true });

    const staggered = [
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D5 }),
      dualRow(2, [wren, kai], { since_at: D2, until_at: D10 }),
      dualRow(3, [ember, kai], { since_at: D4, until_at: D8 }),
    ];
    expect(page(staggered, wren)).toContain(`Ended Kai Dual ${dateText(D2)} to ${dateText(D10)} Ember Dual ${dateText(DEC1)} to ${dateText(D8)}`);
    expect(raw(staggered, wren)).toContain('Edit the ended dual with Kai');
    expect(raw(staggered, wren)).not.toContain('Edit the ended dual with Ember');
    expect(page(staggered, ember)).toContain(`Ended Wren and Kai Dual Wren, ${dateText(DEC1)} to ${dateText(D8)} Kai, ${dateText(D2)} to ${dateText(D8)}`);
    expect(raw(staggered, ember)).toContain('Edit the ended dual with Wren and Kai');

    const forked = [
      dualRow(1, [wren, ember], { since_at: DEC1, until_at: D8 }),
      dualRow(2, [wren, ember, ash], { since_at: D8, until_at: D10, supersedes: rowId(1) }),
      dualRow(3, [wren, ember, kai], { since_at: D8, until_at: D12, supersedes: rowId(1) }),
    ];
    expect(page(forked, ash)).toContain(`Ended Wren, Ember and Kai Dual ${dateText(D8)} to ${dateText(D10)}`);
    expect(raw(forked, ash)).toContain('Edit the ended dual with Wren, Ember and Kai');
    expect(page(forked, kai)).toContain(`Ended Wren and Ember Dual ${dateText(D8)} to ${dateText(D12)} Ash Dual ${dateText(D8)} to ${dateText(D10)}`);
    expect(raw(forked, kai)).toContain('Edit the ended dual with Wren and Ember');
    expect(raw(forked, kai)).not.toContain('Edit the ended dual with Ash');
  });

  it('the profile names an alternate who reads as them now by who was recorded, never nobody', () => {
    const text = words(html(ProfileRelationships, { projection: projected([dualRow(1, [wren, kai], { since_at: DAY0 })], KAI_IS_WREN), id: kai, own: true }));
    expect(text).toContain(`Wren Dual since ${dateText(DAY0)} Wren reads as Kai now`);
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
let browser: Browser;
let script: string;
const mocks: Record<string, string> = {
  client: `export const sync = { accountId: '${ME}', status: 'live', mayWriteCapability: (c) => c === 'ident4', subscribe: () => () => {}, newId: () => 'new-' + window.saved.length, createBatch: (ops) => window.saved.push(ops), createUnit: (ops) => { (window.units ??= []).push(ops.map((o) => o.id)); window.saved.push(ops); }, create: (...a) => window.saved.push(a) };`,
  http: `export class ApiError extends Error {} export const apiFetch = () => Promise.resolve(new Response('{"items":[]}', { status: 200 }));`,
  lazy: `import DualSheet from '${root}/src/lib/ui/DualSheet.svelte';
    import DualEnded from '${root}/src/lib/ui/DualEnded.svelte';
    export const screens = { dual: () => Promise.resolve({ default: DualSheet }), dualEnded: () => Promise.resolve({ default: DualEnded }) };`,
  entry: `import { s } from 'test:state.svelte.js';
    import { flushSync, mount, unmount } from '${svelte}/index-client.js';
    import { loadCore } from '${root}/src/lib/core/index.ts';
    import { dualsOf } from '${root}/src/lib/duals.ts';
    import ChatFolders from '${root}/src/lib/ui/ChatFolders.svelte';
    import DualSheet from '${root}/src/lib/ui/DualSheet.svelte';
    import DualSwap from '${root}/src/lib/ui/DualSwap.svelte';
    import ProfileRelationships from '${root}/src/lib/ui/ProfileRelationships.svelte';
    ${existsSync(`${root}/src/lib/ui/DualEnded.svelte`) ? `import DualEnded from '${root}/src/lib/ui/DualEnded.svelte';` : 'const DualEnded = null;'}
    window.saved = []; window.closes = 0;
    window.start = (bytes) => loadCore(Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0)));
    const name = (m) => s.projection.rows.member[m]?.fields.name ?? 'Someone';
    window.sheet = (projection, id, change) => {
      s.projection = projection;
      mount(DualSheet, { target: document.body, props: { get projection() { return s.projection; }, id, dual: change ? dualsOf(projection).of(id)[0] : null, onclose: () => window.closes++ } });
      flushSync();
    };
    window.ended = (projection, id) => {
      s.projection = projection;
      mount(DualEnded, { target: document.body, props: { get projection() { return s.projection; }, past: dualsOf(projection).past(id)[0], title: 'Dual', name, onclose: () => window.closes++ } });
      flushSync();
    };
    window.profile = (projection, id) => {
      s.projection = projection;
      mount(ProfileRelationships, { target: document.body, props: { get projection() { return s.projection; }, id, own: true } });
      flushSync();
    };
    window.folders = (settings, chats) => {
      const btn = Object.assign(document.createElement('button'), { textContent: 'Manage folders' });
      let app = null;
      const openFolders = () => {
        if (app) return;
        app = mount(ChatFolders, { target: document.body, props: { settings, chats, person: true, onclose: () => { const cur = app; app = null; if (cur) unmount(cur); } } });
      };
      btn.onclick = openFolders;
      document.body.append(btn);
      flushSync();
    };
    /** Another device's change reaches the open page. */
    window.update = (projection) => { s.projection = projection; flushSync(); };
    window.swap = (props) => { mount(DualSwap, { target: document.body, props: { ...props, dark: false, onpick: (w) => (window.picked = w.id) } }); flushSync(); };`,
  'state.svelte.js': 'let projection = $state.raw(null); let foldersOpen = $state(false); export const s = { get projection() { return projection; }, set projection(p) { projection = p; }, get foldersOpen() { return foldersOpen; }, set foldersOpen(v) { foldersOpen = v; } };',
};
beforeAll(async () => {
  script = await bundleMounted({
    name: 'mounted-duals',
    onLog: false,
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source.endsWith('/http')) return 'test:http';
      if (source.endsWith('/lazy-screens')) return 'test:lazy';
    },
    load(id) { if (id.startsWith('test:')) return mocks[id.slice(5)]; },
  });
  browser = await launchChrome();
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
const ended = (page: Page, p: Projection, id: string) => page.evaluate(([a, b]) => (window as any).ended(a, b), [p, id] as const);
const update = (page: Page, p: Projection) => page.evaluate((a) => (window as any).update(a), p);
const radios = (page: Page) => page.getByRole('radiogroup', { name: 'Usually shown' }).getByRole('radio').evaluateAll((all) => all.map((r) => r.querySelector('.name')?.textContent));
/** The name of the dialog that holds focus, or why none does. */
const focusIn = (page: Page) => page.evaluate(() => { const a = document.activeElement; return !a || a === document.body ? 'body' : a.closest('[role=dialog]')?.getAttribute('aria-label') ?? `outside: ${a.textContent}`; });
const writes = (page: Page) => saved(page).then((all) => all.map((b) => b.map((o) => [o.kind, o.entity_id, o.payload.until_at ?? o.payload.ends?.map((e: { id: string }) => e.id) ?? null])));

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
    expect(await focusIn(page)).toBe("Wren's alternates"); // focus went into the menu
    await page.keyboard.press('Escape');
    expect(await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toBe('Ember and Ash, alternates of Wren'); // and back
    await page.keyboard.press('Enter');
    await menu.getByText('Ash', { exact: true }).click();
    expect(await page.evaluate(() => (window as any).picked)).toBe(ash);
    expect(await menu.count()).toBe(0);
  }), 30_000);
});

// The steps of each finding of the review of round 1 (identity-d1b-astra.md), by mouse and keyboard.
describe('round 2', () => {
  const T = NOW - 5 * DAY;
  it('Remove takes only the dual on screen; the ones it joined come back as ticked', () => open(async (page) => {
    await sheet(page, projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: T }), dualRow(2, [ash, kai], { since_at: DAY0, until_at: T }),
      dualRow(3, [wren, ember, ash, kai], { since_at: T, supersedes: rowId(1) })]), wren, true);
    await page.getByRole('button', { name: 'Remove it, it was a mistake' }).click();
    const ask = page.getByRole('dialog', { name: 'Remove this dual?' });
    const ticks = ask.getByRole('switch');
    expect(await ticks.evaluateAll((all) => all.map((t) => [t.textContent?.trim(), t.getAttribute('aria-checked')]))).toEqual([
      ['Bring back the dual of Wren and Ember', 'true'], ['Bring back the dual of Ash and Kai', 'true']]);
    await ask.getByRole('switch', { name: 'Bring back the dual of Ash and Kai' }).click();
    await ask.getByRole('button', { name: 'Remove' }).click();
    expect(await writes(page)).toEqual([[['relationship.delete', rowId(3), null], ['relationship.set', rowId(1), null]]]);
  }), 30_000);

  it('a dual changed on another device is not written over: save, end and bring back say so', () => open(async (page) => {
    const before = projected([together()]);
    const elsewhere = projected([dualRow(1, [wren, ember], { until_at: NOW - DAY })]);
    await sheet(page, before, wren, true);
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByText('Kai', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    await update(page, elsewhere);
    await page.getByRole('button', { name: 'Save' }).click();
    expect(await page.getByRole('alert').innerText()).toBe('This dual changed on another device. Open it again.');
    await page.getByRole('button', { name: 'End this dual' }).click();
    await page.getByRole('dialog', { name: 'End this dual?' }).getByRole('button', { name: 'End dual' }).click();
    expect(await page.getByRole('dialog', { name: 'End this dual?' }).getByRole('alert').innerText()).toBe('This dual changed on another device. Open it again.');
    expect([await saved(page), await page.evaluate(() => (window as any).closes)]).toEqual([[], 0]);
  }), 30_000);

  it('bringing back checks the latest rows, and what is in the way', () => open(async (page) => {
    await ended(page, projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: NOW - DAY })]), wren);
    await update(page, projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: NOW - 2 * DAY })]));
    await page.getByRole('menuitem', { name: /Bring it back/ }).click();
    expect(await page.getByRole('alert').innerText()).toBe('This dual changed on another device. Open it again.');
    expect(await saved(page)).toEqual([]);
  }).then(() => open(async (page) => {
    await ended(page, projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: DEC1 }), dualRow(2, [wren, ash], { since_at: DEC1 + DAY })]), ember);
    await page.getByRole('menuitem', { name: /Bring it back/ }).click();
    expect(await page.getByRole('alert').innerText()).toBe('Wren already has a dual with Ash. End that one first.');
    expect(await saved(page)).toEqual([]);
  })), 30_000);

  it('rows that ended together come back together, from any of their pages', () => open(async (page) => {
    await ended(page, projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: DEC1 }), dualRow(2, [wren, ember, ash], { since_at: DEC1, until_at: T, supersedes: rowId(1) }),
      dualRow(3, [wren, ember, kai], { since_at: DEC1, until_at: T, supersedes: rowId(1) })]), ash);
    await page.getByRole('menuitem', { name: /Bring it back/ }).click();
    expect(await writes(page)).toEqual([[['relationship.set', rowId(2), null], ['relationship.set', rowId(3), null]]]);
  }), 30_000);

  it('an end that reads as someone already there keeps its own row, and the edit keeps it', () => open(async (page) => {
    await sheet(page, projected([dualRow(1, [wren, kai], { since_at: DAY0 })], KAI_IS_WREN), kai, true);
    expect(await radios(page)).toEqual(['Wren', 'Kai']);
    expect(await page.getByRole('radio', { name: 'Kai', exact: true }).getAttribute('aria-checked')).toBe('true');
    const wrenRow = page.getByRole('radio', { name: /Wren/ });
    expect([await wrenRow.locator('.text').innerText(), await wrenRow.isDisabled()]).toEqual(['Wren\nReads as Kai', true]);
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByText('Ash', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    await page.getByRole('button', { name: 'Save' }).click();
    expect((await writes(page))[0].at(-1)).toEqual(['relationship.set', 'new-0', [kai, wren, ash]]);
  }), 30_000);

  it('making one: whoever came along with a pick can be taken out, the member whose page it is cannot', () => open(async (page) => {
    await sheet(page, projected([dualRow(2, [ash, kai], { since_at: DAY0 })]), wren);
    await page.getByText('Ash', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    expect(await radios(page)).toEqual(['Wren', 'Ash', 'Kai']);
    expect(await page.getByRole('button', { name: /^Take .* out of the dual$/ }).evaluateAll((all) => all.map((b) => b.getAttribute('aria-label')))).toEqual(['Take Ash out of the dual', 'Take Kai out of the dual']);
    await page.getByRole('button', { name: 'Take Kai out of the dual' }).click();
    expect([await radios(page), await page.getByRole('button', { name: /^Take / }).count()]).toEqual([['Wren', 'Ash'], 0]); // never fewer than two
    await page.getByRole('button', { name: 'Save' }).click();
    expect(await writes(page)).toEqual([[['relationship.set', rowId(2), NOW], ['relationship.set', 'new-0', [wren, ash]]]]);
  }), 30_000);

  it('Back from the picker leaves the draft as it was, picks and taking out included', () => open(async (page) => {
    await sheet(page, projected([together(), dualRow(2, [ash, kai], { since_at: DAY0 })]), wren, true);
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByText('Ash', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    expect(await radios(page)).toEqual(['Wren', 'Ember', 'Ash', 'Kai']);
    await page.getByRole('button', { name: 'Take Wren out of the dual' }).click();
    await page.getByRole('button', { name: 'Take Ember out of the dual' }).click();
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByRole('button', { name: 'Back' }).click();
    expect(await radios(page)).toEqual(['Ash', 'Kai']);
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByText('Wren', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    await page.getByRole('button', { name: 'Add an alternate' }).click();
    await page.getByRole('button', { name: 'Back' }).click();
    expect(await radios(page)).toEqual(['Ash', 'Kai', 'Wren']); // a pick confirmed with Next stays
  }), 30_000);

  it('Escape belongs to the input method, a control that handled it or a different modal first', () => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    const opener = page.getByRole('button', { name: 'End this dual' });
    await opener.click();
    const ask = page.getByRole('dialog', { name: 'End this dual?' });
    await ask.dispatchEvent('keydown', { key: 'Escape', isComposing: true });
    expect(await focusIn(page)).toBe('End this dual?');
    await ask.evaluate((el) => el.addEventListener('keydown', (e) => e.preventDefault(), { once: true }));
    await page.keyboard.press('Escape');
    expect(await focusIn(page)).toBe('End this dual?');
    await page.evaluate(() => {
      const dialog = document.body.appendChild(document.createElement('dialog'));
      dialog.append(document.createElement('button'), document.createElement('button'));
      dialog.showModal();
    });
    await page.keyboard.press('Tab');
    expect(await page.locator('dialog button:last-child').evaluate((el) => document.activeElement === el)).toBe(true);
    await page.keyboard.press('Escape');
    await page.locator('dialog').waitFor({ state: 'hidden' });
    expect(await focusIn(page)).toBe('End this dual?');
    await page.keyboard.press('Escape');
    expect(await focusIn(page)).toBe('Dual of Wren and Ember');
  }), 30_000);

  it('Tab skips controls outside the tab order and a disabled opener returns focus to the parent sheet', () => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    const opener = page.getByRole('button', { name: 'End this dual' });
    await opener.click();
    const ask = page.getByRole('dialog', { name: 'End this dual?' });
    const cancel = ask.getByRole('button', { name: 'Cancel' });
    await cancel.focus();
    await ask.evaluate((el) => {
      el.appendChild(document.createElement('button')).tabIndex = -1;
      el.appendChild(document.createElement('button')).style.visibility = 'hidden';
    });
    await page.keyboard.press('Tab');
    expect(await focusIn(page)).toBe('End this dual?');
    await page.keyboard.press('Shift+Tab');
    expect(await cancel.evaluate((el) => document.activeElement === el)).toBe(true);
    await opener.evaluate((el) => el.setAttribute('disabled', ''));
    await page.keyboard.press('Escape');
    expect(await focusIn(page)).toBe('Dual of Wren and Ember');
  }), 30_000);

  it('focus goes into the sheet on top, Tab keeps it there, and it comes back on close', () => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    expect(await focusIn(page)).toBe('Dual of Wren and Ember');
    await page.getByRole('button', { name: 'End this dual' }).focus();
    await page.keyboard.press('Enter');
    expect(await focusIn(page)).toBe('End this dual?');
    for (const key of [...Array(8).fill('Tab'), ...Array(5).fill('Shift+Tab')]) {
      await page.keyboard.press(key);
      expect(await focusIn(page), key).toBe('End this dual?');
    }
    await page.keyboard.press('Enter'); // on whatever Tab reached in the question: never Save underneath
    expect((await saved(page)).flat().every((o) => o.payload.until_at !== undefined && !o.payload.ends)).toBe(true);
  }).then(() => open(async (page) => {
    await sheet(page, projected([together()]), wren, true);
    await page.getByRole('button', { name: 'End this dual' }).focus();
    await page.keyboard.press('Enter');
    await page.keyboard.press('Escape');
    expect(await page.evaluate(() => document.activeElement?.textContent)).toBe('End this dual');
    expect(await page.evaluate(() => (window as any).closes)).toBe(0);
    await page.keyboard.press('Escape');
    expect(await page.evaluate(() => (window as any).closes)).toBe(1);
  })), 60_000);
});

describe('round 3', () => {
  const T = NOW - 5 * DAY;
  it('a synced predecessor edit does not re-tick Bring back or bypass the stale-write check', () => open(async (page) => {
    const start = [dualRow(1, [wren, ember], { since_at: DAY0, until_at: T }), dualRow(2, [wren, ember, ash], { since_at: T, supersedes: rowId(1) })];
    const synced = [dualRow(1, [ember, wren], { since_at: DAY0, until_at: T }), dualRow(2, [wren, ember, ash], { since_at: T, supersedes: rowId(1) })];
    // unticked predecessor stays unticked after a synced edit to it, and is not brought back
    await sheet(page, projected(start), wren, true);
    await page.getByRole('button', { name: 'Remove it, it was a mistake' }).click();
    const ask = page.getByRole('dialog', { name: 'Remove this dual?' });
    const sw = ask.getByRole('switch').first();
    await sw.click();
    expect(await sw.getAttribute('aria-checked')).toBe('false');
    await update(page, projected(synced));
    expect([(await sw.textContent())?.trim(), await sw.getAttribute('aria-checked')]).toEqual(['Bring back the dual of Wren and Ember', 'false']);
    await ask.getByRole('button', { name: 'Remove' }).click();
    expect(await writes(page)).toEqual([[['relationship.delete', rowId(2), null]]]);
  }).then(() => open(async (page) => {
    // ticked predecessor keeps its offered snapshot and refuses when a synced edit changed it
    const start = [dualRow(1, [wren, ember], { since_at: DAY0, until_at: T }), dualRow(2, [wren, ember, ash], { since_at: T, supersedes: rowId(1) })];
    const synced = [dualRow(1, [ember, wren], { since_at: DAY0 + DAY, until_at: T }), dualRow(2, [wren, ember, ash], { since_at: T, supersedes: rowId(1) })];
    await sheet(page, projected(start), wren, true);
    await page.getByRole('button', { name: 'Remove it, it was a mistake' }).click();
    const ask = page.getByRole('dialog', { name: 'Remove this dual?' });
    await update(page, projected(synced));
    await ask.getByRole('button', { name: 'Remove' }).click();
    expect(await ask.getByRole('alert').innerText()).toBe('This dual changed on another device. Open it again.');
    expect([await saved(page), await page.evaluate(() => (window as any).closes)]).toEqual([[], 0]);
  })), 60_000);

  it('replacing a menu with a confirmation keeps the chain that returns focus to the profile button', () => open(async (page) => {
    await page.evaluate(([p, id]) => (window as any).profile(p, id), [projected([dualRow(1, [wren, ember], { since_at: DAY0, until_at: T })]), wren] as const);
    await page.getByText('Ended', { exact: true }).click();
    const trigger = page.getByRole('button', { name: 'Edit the ended dual with Ember' });
    await trigger.focus();
    await page.keyboard.press('Enter');
    const menu = page.getByRole('dialog', { name: 'Dual with Ember' });
    await menu.waitFor();
    expect(await focusIn(page)).toBe('Dual with Ember');
    await menu.getByRole('menuitem', { name: /Remove it, it was a mistake/ }).focus();
    await page.keyboard.press('Enter');
    const ask = page.getByRole('dialog', { name: 'Remove this dual?' });
    await ask.waitFor();
    expect(await focusIn(page)).toBe('Remove this dual?');
    await page.keyboard.press('Escape');
    expect(await ask.count()).toBe(0);
    expect(await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toBe('Edit the ended dual with Ember');
    // also Cancel
    await page.keyboard.press('Enter');
    await menu.waitFor();
    await menu.getByRole('menuitem', { name: /Remove it, it was a mistake/ }).click();
    await ask.waitFor();
    await ask.getByRole('button', { name: 'Cancel' }).click();
    expect(await page.evaluate(() => document.activeElement?.getAttribute('aria-label'))).toBe('Edit the ended dual with Ember');
  }), 30_000);

  it('a non-dual sheet replacement (Chat folders) keeps the focus-return chain across swap and back', () => open(async (page) => {
    await page.evaluate(() => (window as any).folders({ order: ['all'], hidden: [], custom: [], showHere: true, compact: false }, []));
    const trigger = page.getByRole('button', { name: 'Manage folders' });
    await trigger.focus();
    await page.keyboard.press('Enter');
    const list = page.getByRole('dialog', { name: 'Chat folders' });
    await list.waitFor();
    expect(await focusIn(page)).toBe('Chat folders');
    await list.getByRole('button', { name: 'Create a folder' }).focus();
    await page.keyboard.press('Enter');
    const editor = page.getByRole('dialog', { name: 'New folder' });
    await editor.waitFor();
    expect(await focusIn(page)).toBe('New folder');
    await editor.getByRole('button', { name: 'Cancel' }).click();
    await list.waitFor();
    expect(await focusIn(page)).toBe('Chat folders');
    await page.keyboard.press('Escape');
    expect(await list.count()).toBe(0);
    expect(await page.evaluate(() => [document.activeElement?.tagName, document.activeElement?.textContent])).toEqual(['BUTTON', 'Manage folders']);
  }), 30_000);
});
