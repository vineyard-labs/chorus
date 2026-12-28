// The subsystem sheet's switches on the screen (IDENTITY §5.6), in a real browser with the real core and a
// real replica behind the client.
import { readFileSync } from 'node:fs';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT } from '../testing/mounted';

const fixture = JSON.parse(readFileSync(new URL('../../../../fixtures/subsystem_switches/switches.json', import.meta.url), 'utf8'));
const ME: string = fixture.account_id;
const id = (name: string) => Object.entries(fixture.names).find(([, n]) => n === name)![0];
const garden = id('Garden');
const historyOf = (name: string) => fixture.cases.find((c: { name: string }) => c.name.startsWith(name)).input.history;
const wasm = readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url)).toString('base64');
let browser: Browser;
let code: string;

const mocks: Record<string, string> = {
  client: `import { s } from 'test:state.svelte.js';
    const heard = new Set(); let n = 0;
    export const sync = window.sync = { accountId: '${ME}', accountScope: 'account:${ME}', status: 'live', device: { account_id: '${ME}' },
      caps: window.caps, get enabledCaps() { return sync.caps; }, mayWriteCapability: (c) => sync.caps.includes(c),
      subscribe: (f) => { heard.add(f); return () => heard.delete(f); }, tell: () => heard.forEach((f) => f()),
      newId: () => '0190a000-0000-7000-9000-' + (++n).toString(16).padStart(12, '0'), units: [], made: [],
      projection: () => JSON.parse(window.replica.projection()),
      write(ops) { window.replica.createUnit(JSON.stringify(ops), JSON.stringify({ now: Date.now(), tz_offset_min: 0 })); if (!window.still) s.projection = sync.projection(); },
      createUnit(ops) { if (window.unitError) throw new Error(window.unitError); sync.write(ops); sync.units.push(ops); },
      create(kind, scope, entity_id, payload) { sync.write([{ id: sync.newId(), kind, scope, entity_id, payload }]); sync.made.push([kind, entity_id]); },
      asked: 0, held: [], relationshipDevices: () => { sync.asked++; if (window.hold) return new Promise((yes, no) => sync.held.push({ yes, no })); return window.devices ? Promise.resolve(window.devices) : Promise.reject(new Error('offline')); },
      relationshipWarnings: (me, ops, snapshot) => ops.length ? JSON.parse(window.replica.relationshipWarnings(JSON.stringify({ me, ops, snapshot, device: 'here', enabled: sync.caps, now: Date.now() }))) : [] };`,
  'state.svelte.js': 'let p = $state.raw(null); export const s = { get projection() { return p; }, set projection(v) { p = v; } };',
  lazy: `import SubsystemSwitches from '${WEB_ROOT}/src/lib/ui/SubsystemSwitches.svelte';
    export const screens = { subsystemSwitches: () => Promise.resolve({ default: SubsystemSwitches }) };`,
  entry: `import { flushSync, mount } from 'svelte';
    import { s } from 'test:state.svelte.js';
    import { sync } from 'test:client';
    import { WebReplica } from '${WEB_ROOT}/src/lib/core/pkg/chorus_wasm.js';
    import { loadCore } from '${WEB_ROOT}/src/lib/core/index.ts';
    import SubsystemSheet from '${WEB_ROOT}/src/lib/ui/SubsystemSheet.svelte';
    window.start = async (bytes, ops) => {
      await loadCore(Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0)));
      window.replica = new WebReplica('here', 1);
      window.replica.absorb(JSON.stringify(ops), '[]');
      s.projection = sync.projection();
      mount(SubsystemSheet, { target: document.body, props: { get projection() { return s.projection; }, member: { id: '${garden}', name: 'Garden', color: null }, dark: false, onclose: () => { document.body.dataset.closed = 'yes'; } } });
      flushSync();
    };
    window.tell = () => { sync.tell(); flushSync(); };`,
};

beforeAll(async () => {
  code = await bundleMounted({
    name: 'subsystem-switches', onLog: false,
    resolveId(s) {
      if (s.startsWith('test:')) return s;
      if (s.endsWith('/sync/client')) return 'test:client';
      if (s.endsWith('/lazy-screens')) return 'test:lazy';
    },
    load: (x) => (x.startsWith('test:') ? mocks[x.slice(5)] : undefined),
  });
  browser = await launchChrome();
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

const LAGGING = { account: { id: ME }, needs: [], devices: [{ id: 'here', name: 'This one', caps: ['ident1', 'ident4'] }, { id: 'old', name: 'Old phone', caps: ['ident4'] }] };
const LINE = 'Old phone will be read-only and keep showing these chats until it updates Chorus.';
async function sheet(history: string, body: (page: Page) => Promise<void>, set: { caps?: string[]; devices?: object | null; unitError?: string; still?: boolean; hold?: boolean } = {}) {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  try {
    await page.evaluate((x) => Object.assign(window, x), { caps: ['ident1', 'ident4'], devices: null, ...set });
    await page.addScriptTag({ content: code });
    await page.evaluate(([bytes, ops]) => (window as any).start(bytes, ops), [wasm, [...fixture.base, ...historyOf(history)]] as const);
    await body(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const advanced = (page: Page) => page.getByText('Advanced', { exact: true }).click();
const flip = (page: Page, name: string | RegExp) => page.getByRole('switch', { name });
const units = (page: Page) => page.evaluate(() => (window as any).sync.units as { kind: string; payload: Record<string, any> }[][]);
const NEW = 'see: on, the first';

it('shows nothing of it without both capabilities, and writes nothing by opening', async () => {
  await Promise.all([[], ['ident1'], ['ident4']].map((caps) => sheet(NEW, async (page) => {
    await page.getByRole('dialog').getByText('Stop being a subsystem').waitFor();
    expect(await page.getByText('Advanced').count()).toBe(0);
    await page.evaluate(() => { (window as any).sync.caps = ['ident1', 'ident4']; (window as any).tell(); });
    await advanced(page);
    await flip(page, 'Chats of everyone inside come with Garden').waitFor();
    expect(await units(page)).toEqual([]);
    expect(await page.evaluate(() => (window as any).sync.made)).toEqual([]);
  }, { caps })));
}, 30_000);

it('names every switch and purpose with its state', async () => {
  await sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, /^Default speaker/).waitFor();
    const said = await page.getByRole('switch').evaluateAll((all) => all.map((x) => [x.textContent!.trim(), x.getAttribute('aria-checked')]));
    expect(said).toEqual([
      ...fixture.switches.slice(0, 6).map((s: { label: string; default: boolean }) => [s.label.replace('{member}', 'Garden'), String(s.default)]),
      ...['Private chats', '@front mentions', 'Read marks', 'Chat alerts', 'Default speaker'].map((p) => [p, 'false']),
    ]);
    const group = page.getByRole('group', { name: "Everyone inside counts for Garden's speakers, @front, reads, alerts" });
    expect(await group.getByRole('switch').count()).toBe(5);
    for (const box of await page.getByRole('switch').all()) expect((await box.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  });
});

it('asks with the device line before the first save, once, and loses no quick press', async () => {
  await sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, /^Chats of everyone/).click();
    await flip(page, 'Read marks').click();
    await flip(page, 'Chat alerts').click();
    await page.getByText(LINE).waitFor();
    expect(await units(page)).toEqual([]);
    expect(await flip(page, 'Read marks').getAttribute('aria-checked')).toBe('true');
    await page.getByRole('button', { name: 'Save' }).click();
    expect(await units(page)).toHaveLength(3);
    expect((await units(page))[2].at(-1)!.payload).toMatchObject({ see: { forward: true, back: 'inherit' }, present: { reading: { back: true }, chat_alerts: { back: true }, access: 'inherit' } });
    // agreed: the next ones are written at once
    await flip(page, /^Messages by anyone/).click();
    expect(await units(page)).toHaveLength(4);
    expect(await page.getByText(LINE).count()).toBe(0);
    expect(await flip(page, /^Messages by anyone/).getAttribute('aria-checked')).toBe('false');
  }, { devices: LAGGING });
});

it('writes nothing after Cancel or a press taken back', async () => {
  await sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, /^Chats of everyone/).click();
    await page.getByText(LINE).waitFor();
    await page.getByRole('button', { name: 'Cancel' }).click();
    expect(await flip(page, /^Chats of everyone/).getAttribute('aria-checked')).toBe('false');
    await flip(page, /^Chats of everyone/).click();
    await page.getByText(LINE).waitFor();
    await flip(page, /^Chats of everyone/).click();
    expect(await page.getByRole('button', { name: 'Save' }).count()).toBe(0);
    expect(await units(page)).toEqual([]);
  }, { devices: LAGGING });
});

it('writes without asking when no device is behind or none can be asked about, and says when a save fails', async () => {
  const none = { ...LAGGING, devices: LAGGING.devices.slice(0, 1) };
  await Promise.all([none, null].map((devices) => sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, /^Garden may speak/).click();
    await page.waitForFunction(() => (window as any).sync.units.length === 1);
    expect(await page.getByRole('button', { name: 'Save' }).count()).toBe(0);
  }, { devices })));
  await sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, /^Garden may speak/).click();
    await page.getByRole('alert').getByText('Storage is full').waitFor();
    await page.evaluate(() => { (window as any).unitError = ''; });
    await page.getByRole('button', { name: 'Save' }).click();
    expect(await units(page)).toHaveLength(1);
  }, { unitError: 'Storage is full' });
}, 30_000);

it('disables them with the line, and opens the row that decides, hidden or not, to remove it', async () => {
  const line = (group: string) => `Garden's relationship with ${group} decides this. Remove it to use these switches.`;
  await Promise.all([['another Contains row of theirs', 'The hill'], ['moved to another group', 'The hill'], ['a switch turned offline meets', 'The hill'], ['the row itself is over', 'The garden'], ['the row itself is yet to begin', 'The garden'], ['linked to the same group', 'The garden'], ["a switch turned offline meets another member's", 'The hill'], ['another relationship sits', 'Kai and Moss']].map(([history, group]) =>
    sheet(history, async (page) => {
      await advanced(page);
      await page.getByText(line(group)).waitFor();
      for (const s of await page.getByRole('switch').all()) expect(await s.isDisabled(), history).toBe(true);
      await page.getByRole('button', { name: 'Open relationship' }).click();
      // the link's own row can only be removed: its fields are the switches'
      const own = history !== 'another Contains row of theirs' && group !== 'Kai and Moss';
      expect(await page.getByRole('dialog', { name: group }).getByLabel('Note').count(), history).toBe(own ? 0 : 1);
      await page.getByRole('dialog', { name: group }).getByRole('button', { name: 'Remove' }).click();
      const c = fixture.cases.find((x: { name: string }) => x.name.startsWith(history));
      expect(await page.evaluate(() => (window as any).sync.made)).toEqual([['relationship.delete', c.expect.blocked.relationship]]);
      expect(await page.getByRole('dialog').count(), history).toBe(1);
      expect(await units(page)).toEqual([]);
    })));
  await sheet('unlinked by a newer delete', async (page) => {
    await advanced(page);
    await page.getByText("Garden isn't linked to The garden right now. Choose the subsystem again to use these switches.").waitFor();
    expect(await flip(page, 'Read marks').isDisabled()).toBe(true);
    expect(await page.getByRole('button', { name: 'Open relationship' }).count()).toBe(0);
  });
}, 60_000);

it('writes nothing when the store has moved on since the sheet last looked', async () => {
  await sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, 'Read marks').waitFor();
    await page.evaluate(([entity_id, payload]) => {
      (window as any).still = true; // the sheet's copy stays behind
      (window as any).sync.write([{ id: (window as any).sync.newId(), kind: 'pref.set', scope: (window as any).sync.accountScope, entity_id, payload }]);
    }, [null, { device: '', key: `member_subsystem:${garden}`, value: id('The hill') }] as const);
    await flip(page, 'Read marks').click();
    await expect.poll(() => page.getByRole('button', { name: 'Save' }).count()).toBe(0);
    expect(await flip(page, 'Read marks').getAttribute('aria-checked')).toBe('false');
    expect(await units(page)).toEqual([]);
  });
});

/** The subsystem link chosen elsewhere, and synced here. */
const choose = (page: Page, group: string | null) => page.evaluate((payload) => {
  const { sync } = window as any;
  sync.write([{ id: sync.newId(), kind: 'pref.set', scope: sync.accountScope, entity_id: null, payload }]);
}, { device: '', key: `member_subsystem:${garden}`, value: group && id(group) });

it('forgets a press that waits when the link goes to another group and back, or is gone for a while', async () => {
  for (const away of ['The hill', null]) {
    // asked already, and still being asked
    await Promise.all([{ devices: LAGGING }, { hold: true }].map((set) => sheet(NEW, async (page) => {
      await advanced(page);
      await flip(page, 'Read marks').click();
      if (!set.hold) await page.getByText(LINE).waitFor();
      await page.getByRole('button', { name: 'Save' }).waitFor();
      await choose(page, away);
      await expect.poll(() => page.getByRole('button', { name: 'Save' }).count()).toBe(0);
      if (away) {
        // one of its own, for the other group: gone with it
        await flip(page, /^Chats of everyone/).click();
        await page.getByRole('button', { name: 'Save' }).waitFor();
      }
      await choose(page, 'The garden');
      await flip(page, 'Read marks').waitFor();
      await expect.poll(() => page.getByRole('button', { name: 'Save' }).count()).toBe(0);
      await page.evaluate((none) => { for (const x of (window as any).sync.held) x.yes(none); }, { ...LAGGING, devices: [] });
      await page.waitForTimeout(300);
      expect(await flip(page, 'Read marks').getAttribute('aria-checked')).toBe('false');
      expect(await units(page)).toEqual([]);
    }, set)));
  }
}, 60_000);

it('a device request that was cancelled says nothing about the next press', async () => {
  await Promise.all(['yes', 'no'].map((end) => sheet(NEW, async (page) => {
    await advanced(page);
    await flip(page, 'Read marks').click();
    await page.getByRole('button', { name: 'Cancel' }).click();
    await flip(page, 'Chat alerts').click();
    await page.waitForFunction(() => (window as any).sync.held.length === 2);
    await page.evaluate((way) => (window as any).sync.held[0][way](null), end);
    await page.waitForTimeout(300);
    expect(await units(page), end).toEqual([]);
    await page.evaluate((devices) => (window as any).sync.held[1].yes(devices), LAGGING);
    await page.getByText(LINE).waitFor();
    expect(await units(page), end).toEqual([]);
  }, { hold: true })));
}, 30_000);

it('a switch that was half on, turned on and off again, writes nothing', async () => {
  const chat = /^A chat with Garden/;
  await Promise.all([{ devices: LAGGING }, { hold: true }].map((set) => sheet('edited type: a chat they see', async (page) => {
    await advanced(page);
    expect(await flip(page, chat).getAttribute('aria-checked')).toBe('false');
    await flip(page, chat).click();
    await page.getByRole('button', { name: 'Save' }).waitFor();
    await flip(page, chat).click();
    expect(await page.getByRole('button', { name: 'Save' }).count()).toBe(0);
    await page.evaluate(() => { for (const x of (window as any).sync.held) x.yes(null); });
    await page.waitForTimeout(300);
    expect(await units(page)).toEqual([]);
  }, set)));
}, 30_000);

it('and writes nothing of it when another switch waits for the same Save', async () => {
  const chat = /^A chat with Garden/;
  await Promise.all([{ devices: LAGGING }, { hold: true }].map((set) => sheet('edited type: a chat they see', async (page) => {
    await advanced(page);
    await flip(page, /profile lists posts/).click();
    if (!set.hold) await page.getByText(LINE).waitFor();
    await flip(page, chat).click();
    await flip(page, chat).click();
    await page.evaluate((devices) => { for (const x of (window as any).sync.held) x.yes(devices); }, LAGGING);
    await page.getByText(LINE).waitFor();
    await page.getByRole('button', { name: 'Save' }).click();
    const written = await units(page);
    expect(written).toHaveLength(1);
    expect(written[0].at(-1)!.payload).toMatchObject({ see: 'inherit', act: 'inherit' });
  }, set)));
}, 30_000);
