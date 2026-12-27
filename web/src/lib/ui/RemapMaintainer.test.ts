// The temporary maintainer in the remap sheet (IDENTITY §4.5, I3m), in a real browser with the real core and a
// real replica behind the client.
import { readFileSync } from 'node:fs';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT } from '../testing/mounted';

const fixture = JSON.parse(readFileSync(new URL('../../../../fixtures/subsystem_switches/switches.json', import.meta.url), 'utf8'));
const ME: string = fixture.account_id;
const id = (name: string) => Object.entries(fixture.names).find(([, n]) => n === name)![0];
const wasm = readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url)).toString('base64');
let browser: Browser;
let code: string;

const mocks: Record<string, string> = {
  client: `const heard = new Set(); let n = 0;
    export const sync = window.sync = { accountId: '${ME}', accountScope: 'account:${ME}', status: 'offline', device: { account_id: '${ME}' },
      caps: window.caps, get enabledCaps() { return sync.caps; }, mayWriteCapability: (c) => sync.caps.includes(c),
      subscribe: (f) => { heard.add(f); return () => heard.delete(f); }, tell: () => heard.forEach((f) => f()),
      newId: () => '0190a000-0000-7000-9000-' + (++n).toString(16).padStart(12, '0'), batches: [],
      heldView: () => null, frontHistory: () => null, remaps: () => JSON.parse(window.replica.remaps('${ME}')).remaps,
      createBatch(ops) { window.replica.createBatch(JSON.stringify(ops), JSON.stringify({ now: Date.now(), tz_offset_min: 0 })); sync.batches.push(ops); },
      asked: 0, relationshipDevices: () => { sync.asked++; return Promise.resolve(window.devices); },
      relationshipWarnings: (me, ops, snapshot) => ops.length ? JSON.parse(window.replica.relationshipWarnings(JSON.stringify({ me, ops, snapshot, device: 'here', enabled: sync.caps, now: Date.now() }))) : [] };`,
  entry: `import { flushSync, mount } from 'svelte';
    import { sync } from 'test:client';
    import { WebReplica } from '${WEB_ROOT}/src/lib/core/pkg/chorus_wasm.js';
    import { loadCore } from '${WEB_ROOT}/src/lib/core/index.ts';
    import RemapSheet from '${WEB_ROOT}/src/lib/ui/RemapSheet.svelte';
    window.start = async (bytes, ops) => {
      await loadCore(Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0)));
      window.replica = new WebReplica('here', 1);
      window.replica.absorb(JSON.stringify(ops), '[]');
      mount(RemapSheet, { target: document.body, props: { projection: JSON.parse(window.replica.projection()), onclose: () => {}, onrecorded: () => { document.body.dataset.recorded = 'yes'; } } });
      flushSync();
    };
    window.tell = (caps) => { sync.caps = caps; sync.tell(); flushSync(); };`,
};

beforeAll(async () => {
  code = await bundleMounted({
    name: 'remap-maintainer', onLog: false,
    resolveId(s) {
      if (s.startsWith('test:')) return s;
      if (s.endsWith('/sync/client')) return 'test:client';
    },
    load: (x) => (x.startsWith('test:') ? mocks[x.slice(5)] : undefined),
  });
  browser = await launchChrome();
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

const WITH = ['ident1', 'ident4', 'ident4m'];
const LAGGING = { account: { id: ME }, needs: ['ident1', 'ident4'], devices: [{ id: 'here', name: 'This one', caps: WITH }, { id: 'old', name: 'Old phone', caps: ['ident1', 'ident4'] }] };
const LINE = 'Old phone will be read-only until it updates Chorus.';
const TITLE = 'Temporary maintainer (optional)';
const HELP = "Keeps private chats open instead of closing them. Doesn't take over relationships.";
async function sheet(body: (page: Page) => Promise<void>, caps: string[] = WITH) {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  try {
    await page.evaluate((x) => Object.assign(window, x), { caps, devices: LAGGING });
    await page.addScriptTag({ content: code });
    await page.evaluate(([bytes, ops]) => (window as any).start(bytes, ops), [wasm, fixture.base] as const);
    await body(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const press = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' }).click();
const tick = (page: Page, name: string) => page.getByRole('checkbox', { name });
/** One change: who, and what happened to them. */
async function change(page: Page, who: string, mode: RegExp) {
  await tick(page, who).click();
  await press(page, 'Next');
  await page.getByRole('radio', { name: mode }).click();
  await press(page, 'Done');
}
const ENDED = /^Lineage ended/;
async function toConfirm(page: Page) {
  await press(page, 'Next');
  await press(page, 'Preview');
  await press(page, 'Next');
  await press(page, 'Continue without');
}
const written = (page: Page) => page.evaluate(() => ((window as any).sync.batches as { kind: string; payload: Record<string, unknown> }[][]).map((b) => b.find((o) => o.kind === 'remap.create')!.payload));
const offered = async (page: Page) => (await page.getByRole('checkbox').allTextContents()).map((x) => x.replace(/^.{1,2}(?=[A-Z])/u, '').trim());

it('is asked beside an ended change only, with the settled words, and is written', async () => {
  await sheet(async (page) => {
    await press(page, 'Next');
    await change(page, 'Kai', /^Goes dormant/);
    await page.getByText('Kai · Goes dormant').waitFor();
    expect(await page.getByText(TITLE).count()).toBe(0);
    await press(page, 'Add a change');
    await change(page, 'Fern', ENDED);
    await page.getByText(TITLE).waitFor();
    expect(await page.getByText(HELP).count()).toBe(1);
    expect(await offered(page)).toEqual(['Garden', 'Moss']);
    // one at a time, and pressing it again takes it back
    await tick(page, 'Garden').click();
    await tick(page, 'Moss').click();
    expect([await tick(page, 'Garden').getAttribute('aria-checked'), await tick(page, 'Moss').getAttribute('aria-checked')]).toEqual(['false', 'true']);
    await tick(page, 'Moss').click();
    expect(await tick(page, 'Moss').getAttribute('aria-checked')).toBe('false');
    await tick(page, 'Moss').click();
    await toConfirm(page);
    await page.getByText(LINE).waitFor();
    expect(await written(page)).toEqual([]);
    await press(page, 'Record remap');
    await page.waitForSelector('body[data-recorded]');
    expect((await written(page))[0].maintainer).toBe(id('Moss'));
  });
}, 30_000);

it('forgets the choice with the last ended change, and when that member is moved', async () => {
  await sheet(async (page) => {
    await press(page, 'Next');
    await change(page, 'Fern', ENDED);
    await tick(page, 'Moss').click();
    await press(page, "Edit Fern's change");
    await press(page, 'Next');
    await page.getByRole('radio', { name: /^Goes dormant/ }).click();
    await press(page, 'Done');
    expect(await page.getByText(TITLE).count()).toBe(0);
    await press(page, "Edit Fern's change");
    await press(page, 'Next');
    await page.getByRole('radio', { name: ENDED }).click();
    await press(page, 'Done');
    expect(await tick(page, 'Moss').getAttribute('aria-checked')).toBe('false');
    // the same when the change goes, and another ended one comes
    await tick(page, 'Moss').click();
    await press(page, "Remove Fern's change");
    expect(await page.getByText(TITLE).count()).toBe(0);
    await press(page, 'Add a change');
    await change(page, 'Fern', ENDED);
    expect(await tick(page, 'Moss').getAttribute('aria-checked')).toBe('false');
    await tick(page, 'Moss').click();
    await press(page, 'Add a change');
    await change(page, 'Moss', /^Goes dormant/);
    expect(await offered(page)).toEqual(['Garden', 'Kai']);
    await toConfirm(page);
    await press(page, 'Record remap');
    await page.waitForSelector('body[data-recorded]');
    expect((await written(page))[0]).not.toHaveProperty('maintainer');
  });
}, 30_000);

it('is not there without the capability, asks no device, and is not written once the capability goes', async () => {
  await Promise.all([
    sheet(async (page) => {
      await press(page, 'Next');
      await change(page, 'Fern', ENDED);
      await page.getByText('Fern · Lineage ended').waitFor();
      expect(await page.getByText(TITLE).count()).toBe(0);
      expect(await page.getByRole('checkbox').count()).toBe(0);
      await toConfirm(page);
      await press(page, 'Record remap');
      await page.waitForSelector('body[data-recorded]');
      expect((await written(page))[0]).not.toHaveProperty('maintainer');
      expect(await page.evaluate(() => (window as any).sync.asked)).toBe(0);
    }, ['ident1', 'ident4']),
    sheet(async (page) => {
      await press(page, 'Next');
      await change(page, 'Fern', ENDED);
      await tick(page, 'Moss').click();
      await toConfirm(page);
      await page.getByText(LINE).waitFor();
      await page.evaluate(() => (window as any).tell(['ident1', 'ident4']));
      await press(page, 'Record remap');
      await page.waitForSelector('body[data-recorded]');
      expect((await written(page))[0]).not.toHaveProperty('maintainer');
    }),
  ]);
}, 40_000);
