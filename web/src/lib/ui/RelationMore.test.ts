// A relationship's "More" on the screen (IDENTITY_STEP2 §6.4, slice R2d2b), mounted in a real browser
// with the real core. What it writes is made by a real replica, so a payload the server would refuse
// fails here.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from '@playwright/test';
import { rolldown } from 'rolldown';
import { compile, compileModule } from 'svelte/compiler';
import { afterAll, beforeAll, beforeEach, expect, it } from 'vitest';
import { core, loadCore } from '../core';
import { WebReplica } from '../core/pkg/chorus_wasm.js';
import type { Projection } from '../sync/client';
import { dualOps, dualRow, typeOps } from '../testing/dual-fixture';
import { accountOps, DAY, DEC1, ME, NOW, who, type Op, type RemapShape } from '../testing/lineage-fixture';
import { dateText } from '../lineage';

const { wren, ember, kai, ash } = who;
const uuid = (n: number) => `0192f8c2-0000-7000-a000-${n.toString(16).padStart(12, '0')}`;
const TYPE = uuid(1), ROW = uuid(2);
const wasm = readFileSync(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url));
const root = fileURLToPath(new URL('../../../', import.meta.url)).replaceAll('\\', '/').replace(/\/$/, '');
const svelte = `${root}/node_modules/svelte/src`;
let browser: Browser;
let script: string;
const mocks: Record<string, string> = {
  client: `let n = window.idBase; const heard = new Set();
    export const sync = { accountId: '${ME}', accountScope: 'account:${ME}', accountCaughtUp: true, status: 'live', device: { account_id: '${ME}' }, granted: true,
      mayWriteCapability: (c) => c === 'ident4' && sync.granted, subscribe: (f) => { heard.add(f); return () => heard.delete(f); }, tell: () => heard.forEach((f) => f()),
      newId: () => '0192f8c2-0000-7000-b000-' + (++n).toString(16).padStart(12, '0'), createBatch: (ops) => window.saved.push(ops),
      createUnit: (ops) => { if (window.unitError) throw new Error(window.unitError); window.units.push(ops.map((o) => o.id)); window.saved.push(ops); },
      create: (kind, scope, entity_id, payload) => window.saved.push([{ id: sync.newId(), kind, scope, entity_id, payload }]) };
    window.sync = sync;`,
  http: `export class ApiError extends Error {} export const apiFetch = () => Promise.resolve(new Response('{"items":[]}', { status: 200 }));`,
  lazy: `import RelationMore from '${root}/src/lib/ui/RelationMore.svelte';
    import DualSheet from '${root}/src/lib/ui/DualSheet.svelte';
    import ProfileRelationships from '${root}/src/lib/ui/ProfileRelationships.svelte';
    export const screens = { relationships: () => Promise.resolve({ default: ProfileRelationships }), relationMore: () => Promise.resolve({ default: RelationMore }), dual: () => Promise.resolve({ default: DualSheet }) };`,
  entry: `import { s } from 'test:state.svelte.js';
    import { flushSync, mount } from '${svelte}/index-client.js';
    import { WebReplica } from '${root}/src/lib/core/pkg/chorus_wasm.js';
    window.reviewReplica = () => new WebReplica('here', 1);
    import { loadCore } from '${root}/src/lib/core/index.ts';
    import ProfileRelationships from '${root}/src/lib/ui/ProfileRelationships.svelte';
    import MemberGroups from '${root}/src/lib/ui/MemberGroups.svelte';
    import Advanced from '${root}/src/lib/ui/settings/AdvancedPage.svelte';
    window.advanced = (projection) => { document.body.replaceChildren(); mount(Advanced, { target: document.body, props: { projection } }); flushSync(); };
    window.groups = (projection) => { document.body.replaceChildren(); mount(MemberGroups, { target: document.body, props: { projection, dark: false } }); flushSync(); };
    window.saved = [];
    window.units = [];
    window.start = (bytes) => loadCore(Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0)));
    window.profile = (projection, id) => { s.projection = projection; mount(ProfileRelationships, { target: document.body, props: { get projection() { return s.projection; }, id, own: true } }); flushSync(); };
    window.update = (projection) => { s.projection = projection; flushSync(); };`,
  'state.svelte.js': 'let projection = $state.raw(null); export const s = { get projection() { return projection; }, set projection(p) { projection = p; } };',
};
beforeAll(async () => {
  await loadCore(wasm);
  const bundle = await rolldown({ input: 'test:entry', platform: 'browser', resolve: { conditionNames: ['browser', 'import', 'default'] }, onLog: () => {}, plugins: [{
    name: 'mounted-relation-more',
    resolveId(source) {
      if (source.startsWith('test:')) return source;
      if (source.endsWith('/sync/client')) return 'test:client';
      if (source.endsWith('/http')) return 'test:http';
      if (source.endsWith('/lazy-screens')) return 'test:lazy';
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

/** The account as its own replica holds it; `make` writes what the screen saved. */
let replica: WebReplica;
const projection = () => JSON.parse(replica.projection()) as Projection;
const make = (ops: Saved) => replica.createBatch(JSON.stringify(ops), JSON.stringify({ now: NOW, tz_offset_min: 0 }));
/** As the screen's client writes a unit (SYNC §6.5): every op stored names the whole unit. */
const makeUnit = (ops: Saved) => {
  replica.createUnit(JSON.stringify(ops), JSON.stringify({ now: NOW, tz_offset_min: 0 }));
  const rows = JSON.parse(replica.takeChanges()) as { ops: { id: string; unit?: string[] }[] };
  return ops.map((o) => rows.ops.find((r) => r.id === o.id)?.unit);
};
const V2 = ['form', 'ends', 'arity', 'see', 'act', 'certain', 'condition', 'since_at', 'until_at', 'directional'];
function account(row: object = {}, more: Op[] = [], remaps: RemapShape[] = []) {
  const ops = JSON.parse(accountOps(remaps, [
    [DEC1 - DAY, 'reltype.set', TYPE, { name: 'Guide', inverse_name: 'Guided', is_symmetric: false }], [DEC1 - DAY + 1, 'reltype.set', TYPE, { see: 'forward' }],
    [DEC1, 'relationship.set', ROW, { from_member_id: wren, to_kind: 'member', to_id: ember, to_label: null, type_id: TYPE, note: null, visibility: { mode: 'private' } }],
    ...(Object.keys(row).length ? [[DEC1 + 1, 'relationship.set', ROW, row] as Op] : []), ...more,
  ])) as { kind: string; payload: object; v: number }[];
  for (const o of ops) if (o.kind !== 'remap.create' && Object.keys(o.payload).some((k) => V2.includes(k))) o.v = 2;
  replica = new WebReplica('fixture', 1);
  replica.absorb(JSON.stringify(ops), '[]');
}
beforeEach(() => account());

for (const mode of ['directional', 'symmetric', 'many', 'member']) it('adds and edits group ends ' + mode, async () => {
  const group = uuid(91), other = uuid(92);
  account({}, [
    [DEC1+2, 'group.create', group, {name:'Garden',kind:'group'}],
    [DEC1+3, 'group.create', other, {name:'Hill',kind:'group'}],
    [DEC1+4, 'reltype.set', TYPE, {is_symmetric: mode === 'symmetric'}],
    [DEC1+5, 'reltype.set', TYPE, {directional:mode !== 'symmetric', arity:mode === 'many'?'group':'pair'}],
  ]);
  const source = mode === 'member' ? wren : group;
  await open(async page => {
    await page.getByRole('button',{name:'Add relationship'}).first().click();
    if (source === wren) {
      await page.getByText('Relationship',{exact:true}).click();
      await page.getByText('Advanced',{exact:true}).click();
    }
    await page.getByLabel('Type',{exact:true}).selectOption(TYPE);
    if (mode === 'directional') await page.getByText('Swap direction').click();
    await page.getByLabel('Hill',{exact:true}).check();
    if (mode === 'many') await page.getByLabel('Wren',{exact:true}).check();
    if (mode === 'symmetric') {
      await page.getByRole('button',{name:/^New relationship:/}).click();
      await page.getByRole('menuitemradio',{name:/Friends/}).click();
    }
    await page.getByRole('dialog').getByRole('button',{name:'Add relationship'}).click();
    const [ops] = await saved(page);
    expect(ops[0].payload.form).toBe('v2');
    if (mode === 'directional') expect(ops[0].payload.ends).toMatchObject([{id:other,role:'from'},{id:group,role:'to'}]);
    expect(ops[0].payload.ends).toHaveLength(mode === 'many'?3:2);
    if (mode === 'symmetric') {
      expect(ops[0].payload.visibility).toEqual({mode:'friends'});
      await page.getByRole('button',{name:'Add relationship'}).first().click();
      await page.getByRole('button',{name:/^New relationship: Only us/}).waitFor();
    }
    make(ops);
  }, source, false);
  await open(async page => {
    await page.getByRole('button',{name:/Edit Hill/}).click();
    await page.getByLabel('Note',{exact:true}).fill('Nearby');
    await save(page).click();
    const [ops] = await saved(page);
    expect(ops[0].payload).toMatchObject({form:'v2',note:'Nearby'});
    make(ops);
    await page.getByRole('button',{name:/Edit Hill/}).click();
    await page.getByRole('button',{name:/^Relationship:/}).click();
    await page.getByRole('menuitemradio',{name:/Followers/}).click();
    const visibility = (await saved(page))[1];
    expect(visibility[0].payload).toEqual({form:'v2',visibility:{mode:'followers'}});
    make(visibility);
    await page.getByRole('button',{name:'More',exact:true}).click();
    await impact(page).waitFor();
  }, source, false);
});

it('opens the relationships of a group from its card, and another group can be picked there', async () => {
  const garden = uuid(91), hill = uuid(92);
  account({}, [
    [DEC1 + 2, 'group.create', garden, { name: 'Garden', kind: 'group' }],
    [DEC1 + 3, 'group.create', hill, { name: 'Hill', kind: 'group' }],
  ]);
  await open(async (page) => {
    await page.evaluate((p) => (window as any).groups(p), projection());
    await page.getByRole('button', { name: /^Garden/ }).click();
    await page.getByRole('button', { name: 'Relationships of Garden' }).click();
    const sheet = page.getByRole('dialog', { name: 'Garden' });
    // a group has no friends to list, and what opens from this sheet lies over it
    await sheet.getByText('No relationships yet').waitFor();
    expect(await sheet.getByRole('tab').count()).toBe(0);
    await sheet.getByRole('button', { name: 'Add relationship' }).click();
    const z = (name: string) => page.getByRole('dialog', { name }).evaluate((e) => Number(getComputedStyle(e).zIndex));
    expect(await z('Add relationship')).toBeGreaterThan(await z('Garden'));
    await page.getByLabel('Type', { exact: true }).selectOption(TYPE);
    await page.getByLabel('Hill', { exact: true }).check();
    await page.getByRole('dialog', { name: 'Add relationship' }).getByRole('button', { name: 'Add relationship' }).click();
    const [ops] = await saved(page);
    expect(ops[0].payload.ends).toEqual([{ role: 'from', kind: 'group', id: garden }, { role: 'to', kind: 'group', id: hill }]);
    make(ops);
  }, wren, false);
});

const GARDEN = uuid(91), HILL = uuid(92), PLAIN = uuid(93), LINK = uuid(94);
const OFFLINE = "This can't be changed right now. Connect to your server and try again.";
const HINT = 'Friends can see a group here only if they can see the group and everyone in it.';
type EndOf = [role: string, kind: 'member' | 'group', id: string];
const withEnds = (id: string, type: string, ends: EndOf[]): Op => [DEC1 + 9, 'relationship.set', id,
  { form: 'v2', type_id: type, note: null, visibility: { mode: 'private' }, ends: ends.map(([role, kind, end]) => ({ role, kind, id: end })) }];
/** Garden and Hill, a type with an effect (Guide) and one that only describes (Neighbour, any arity). */
const grouped = (more: Op[], remaps: RemapShape[] = []) => account({}, [
  [DEC1 + 2, 'group.create', GARDEN, { name: 'Garden', kind: 'group' }], [DEC1 + 3, 'group.create', HILL, { name: 'Hill', kind: 'group' }],
  [DEC1 + 4, 'reltype.set', PLAIN, { name: 'Oversees', inverse_name: 'Overseen by', is_symmetric: false }], [DEC1 + 5, 'reltype.set', PLAIN, { directional: true, arity: 'group' }],
  ...more,
], remaps);
const offlineNow = (page: Page) => page.evaluate(() => { const s = (window as any).sync; s.granted = false; s.tell(); });

it('names a row by its two sides, so someone beside you is not on the other side (H1)', async () => {
  grouped([withEnds(LINK, PLAIN, [['from', 'group', GARDEN], ['from', 'group', HILL], ['to', 'member', kai]])]);
  await open(async (page) => {
    const row = page.getByRole('listitem').filter({ hasText: 'Kai (with Hill)' });
    expect(await row.innerText()).toContain('Oversees');
    await page.getByRole('button', { name: 'Edit Kai (with Hill)' }).click();
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByRole('dialog', { name: 'Garden and Hill → Kai' }).waitFor();
    await page.getByText('Chats & speaking', { exact: true }).click();
    expect(await choices(page, 'Speak in private chats')).toContain('Garden and Hill → Kai');
  }, GARDEN, false);
  await open(async (page) => {
    const row = page.getByRole('listitem').filter({ hasText: 'Garden and Hill' });
    expect(await row.innerText()).toContain('Overseen by');
    expect(await page.getByText('(with').count()).toBe(0);
  }, kai, false);
});

it('a row reads as who its members are now, and an ended one keeps their name (M1)', async () => {
  const row = withEnds(LINK, PLAIN, [['from', 'group', GARDEN], ['to', 'member', wren]]);
  grouped([row], [{ changes: [{ from: ['wren'], to: ['kai'], mode: 'replaced' }] }]);
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit Kai' }).click();
    await page.getByRole('button', { name: 'More', exact: true }).click();
    await page.getByRole('dialog', { name: 'Garden and Kai' }).waitFor();
  }, GARDEN, false);
  await open(async (page) => { await page.getByRole('button', { name: 'Edit Garden' }).waitFor(); }, kai, false);
  await open(async (page) => { expect(await page.getByRole('button', { name: 'Edit Garden' }).count()).toBe(0); }, wren, false);
  grouped([row], [{ changes: [{ from: ['wren'], mode: 'ended' }] }]);
  await open(async (page) => { await page.getByRole('button', { name: 'Edit Wren' }).waitFor(); }, GARDEN, false);
});

it('two members picked under Advanced are an ordinary pair, with Message (M2)', async () => {
  grouped([]);
  await open(async (page) => {
    await page.getByRole('button', { name: 'Add relationship' }).first().click();
    await page.getByText('Relationship', { exact: true }).click();
    await page.getByText('Advanced', { exact: true }).click();
    await page.getByLabel('Type', { exact: true }).selectOption(PLAIN);
    await page.getByLabel('Kai', { exact: true }).check();
    await page.getByRole('dialog').getByRole('button', { name: 'Add relationship' }).click();
    const [ops] = await saved(page);
    expect(ops.map((o) => o.payload)).toEqual([{ from_member_id: wren, to_kind: 'member', to_id: kai, type_id: PLAIN, note: null, visibility: { mode: 'private' } }]);
    make(ops);
    await page.evaluate((p) => (window as any).update(p), projection());
    await page.getByRole('listitem').filter({ hasText: 'Kai' }).getByRole('button', { name: 'Message' }).waitFor();
  }, wren, false);
  // the same pair as another client may have stored it
  grouped([withEnds(LINK, PLAIN, [['from', 'member', wren], ['to', 'member', kai]])]);
  await open(async (page) => { await page.getByRole('listitem').filter({ hasText: 'Kai' }).getByRole('button', { name: 'Message' }).waitFor(); }, wren, false);
});

it('without the grant, only what needs it waits (M3)', async () => {
  const FUNCTIONAL = uuid(95);
  grouped([withEnds(LINK, PLAIN, [['from', 'group', GARDEN], ['to', 'member', kai]]), withEnds(FUNCTIONAL, TYPE, [['from', 'member', wren], ['to', 'group', GARDEN]])]);
  await open(async (page) => {
    await offlineNow(page);
    const edit = async (name: string, waits: boolean) => {
      await page.getByRole('button', { name: `Edit ${name}`, exact: true }).click();
      expect(await page.getByText(OFFLINE).count()).toBe(waits ? 1 : 0);
      expect(await save(page).isDisabled()).toBe(waits);
      expect(await page.getByRole('button', { name: 'Remove', exact: true }).isDisabled()).toBe(false);
    };
    await edit('Kai', false);
    await page.getByLabel('Note', { exact: true }).fill('Nearby');
    await save(page).click();
    await edit('Wren', true);
    await page.getByRole('button', { name: 'Remove', exact: true }).click();
    expect((await saved(page)).map(([o]) => [o.kind, o.entity_id, o.payload])).toEqual([
      ['relationship.set', LINK, { form: 'v2', note: 'Nearby' }], ['relationship.delete', FUNCTIONAL, {}]]);
    // adding: a descriptive type is ready, one with an effect says why it isn't
    await page.getByRole('button', { name: 'Add relationship' }).first().click();
    const add = page.getByRole('dialog').getByRole('button', { name: 'Add relationship' });
    await page.getByLabel('Type', { exact: true }).selectOption(PLAIN);
    await page.getByText(HINT).waitFor();
    await page.getByLabel('Hill', { exact: true }).check();
    expect(await add.isDisabled()).toBe(false);
    await page.getByLabel('Type', { exact: true }).selectOption(TYPE);
    await page.getByLabel('Hill', { exact: true }).check();
    await page.getByText(OFFLINE).waitFor();
    expect(await add.isDisabled()).toBe(true);
  }, GARDEN, false);
  // a pair in its first form is never held back
  account();
  await open(async (page) => {
    await offlineNow(page);
    await page.getByRole('button', { name: 'Edit Ember' }).click();
    await page.getByLabel('Note', { exact: true }).fill('Hi');
    await save(page).click();
    expect((await saved(page))[0][0].payload).toEqual({ note: 'Hi' });
  }, wren, false);
});

it('says who can see a group only where the type takes one (L1)', async () => {
  grouped([[DEC1 + 6, 'reltype.set', PLAIN, { ends: { from: ['member'], to: ['member'] } }]]);
  await open(async (page) => {
    await page.getByRole('button', { name: 'Add relationship' }).first().click();
    await page.getByText('Relationship', { exact: true }).click();
    await page.getByText('Advanced', { exact: true }).click();
    expect(await page.getByText(HINT).count()).toBe(0);
    await page.getByLabel('Type', { exact: true }).selectOption(PLAIN);
    await page.getByLabel('Kai', { exact: true }).waitFor();
    expect(await page.getByLabel('Hill', { exact: true }).count()).toBe(0);
    expect(await page.getByText(HINT).count()).toBe(0);
    await page.getByLabel('Type', { exact: true }).selectOption(TYPE);
    await page.getByText(HINT).waitFor();
  }, wren, false);
});

type Saved = { id: string; kind: string; entity_id: string | null; payload: Record<string, unknown> }[];
const saved = (page: Page) => page.evaluate(() => (window as any).saved as Saved[]);
// A second mount can write back to the same replica. Give each page its own op ids.
let idBase = 0;
async function open(use: (page: Page) => Promise<void>, id: string = wren, more = true) {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  try {
    await page.clock.setFixedTime(NOW);
    await page.setContent('<html><body></body></html>');
    await page.evaluate(base => { (window as any).idBase = base; }, idBase += 1000);
    await page.addScriptTag({ content: script });
    await page.evaluate((b) => (window as any).start(b), wasm.toString('base64'));
    await page.evaluate(([p, m]) => (window as any).profile(p, m), [projection(), id] as const);
    if (more) {
      await page.getByRole('button', { name: 'Edit Ember' }).click();
      await page.getByRole('button', { name: 'More', exact: true }).click();
      await page.getByRole('dialog', { name: 'Wren and Ember' }).waitFor();
    }
    await use(page);
    expect(errors).toEqual([]);
  } finally { await page.close(); }
}
const impact = (page: Page) => page.getByRole('region', { name: 'What this relationship does' });
const save = (page: Page) => page.getByRole('button', { name: 'Save', exact: true });
const choices = (page: Page, label: string) => page.getByLabel(label, { exact: true }).locator('option').allInnerTexts();

it('shows the device line on More before Save without blocking the edit', async () => {
  await open(async (page) => {
    await page.evaluate((account) => {
      const host = window as any;
      const replica = host.reviewReplica();
      host.sync.enabledCaps = ['ident4'];
      host.sync.relationshipDevices = async () => ({ account: { id: account }, needs: [],
        devices: [{ id: 'here', name: 'Here' }, { id: 'old', name: 'Phone', caps: [] }] });
      host.sync.relationshipWarnings = (me: unknown, ops: unknown[], snapshot: string) => JSON.parse(replica.relationshipWarnings(
        JSON.stringify({ me, ops, snapshot, device: 'here', now: Date.now(), enabled: ['ident4'] })));
    }, ME);
    await page.getByText('Chats & speaking', { exact: true }).click();
    await page.getByLabel('Speak in private chats', { exact: true }).selectOption({ label: 'Both ways' });
    await page.getByText('Phone will be read-only until it updates Chorus.', { exact: true }).waitFor();
    expect(await page.getByText(/Here will be read-only/).count()).toBe(0);
    await save(page).click();
    expect(await saved(page)).toHaveLength(1);
  });
});

it('web_row_more_conditions_v3_inherit_and_semantic_save', async () => {
  account({ act: 'both', certain: false });
  await open(async (page) => {
    // D-261: the warning is core's, whole
    await page.getByText("Marked uncertain, but it still changes who sees and speaks: Wren sees Ember's private chats while Wren is here.").waitFor();
    expect(await save(page).isDisabled()).toBe(true);
    await page.getByText('Chats & speaking', { exact: true }).click();
    expect(await choices(page, 'Speak in private chats')).toEqual(['Follows "Guide"', 'Clear (defer to lower priority)', 'Off', 'Wren → Ember', 'Ember → Wren', 'Both ways']);

    // back to following the type, and the preview says who loses what before anything is saved
    await page.getByLabel('Speak in private chats', { exact: true }).selectOption('inherit');
    await impact(page).getByText('Who loses access').waitFor();
    await page.getByLabel('See private chats', { exact: true }).selectOption('defer');

    // only while Kai is here, and at night
    await page.getByRole('button', { name: 'Add who is here' }).click();
    await save(page).click();
    expect(await page.getByRole('alert').innerText()).toBe('Choose who has to be here.');
    await page.getByLabel('Who', { exact: true }).selectOption({ label: 'Kai' });
    await page.getByRole('button', { name: 'Add a time' }).click();
    await page.getByLabel('Between', { exact: true }).fill('22:00');
    await page.getByLabel('And', { exact: true }).fill('06:00');
    for (const day of ['Mon', 'Tue', 'Wed', 'Thu', 'Sun']) await page.getByRole('checkbox', { name: day }).click();
    await impact(page).getByText(/weren't fully checked \(1 relationship\)/).waitFor(); // D-545, never hidden
    expect(await saved(page)).toEqual([]);
    await save(page).click();

    // the missing schedule first, then one batch with only what changed
    const [rules, ops] = await saved(page);
    expect(rules.map((o) => o.kind)).toEqual(['system.set']);
    expect(ops.map((o) => [o.kind, o.entity_id, o.payload])).toEqual([['relationship.set', ROW, {
      condition: { all: [{ present: { who: { member: kai } } }, { time: { from: '22:00', to: '06:00', days: [5, 6], zone: 'system' } }] },
      see: null, act: 'inherit',
    }]]);
    make(rules); make(ops);
    const p = projection();
    expect(p.rows.system[ME].fields.time_rules).toBeTruthy();
    expect(p.rows.relationship[ROW].fields).toMatchObject({ see: null, condition: ops[0].payload.condition });
    expect(await page.getByRole('dialog').count()).toBe(0);
  });

  // a change from now, told in the Journal: one batch
  account();
  await open(async (page) => {
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    const ways = page.getByRole('radiogroup', { name: 'How to save' });
    expect(await ways.getByRole('radio').allInnerTexts()).toEqual(['Update in place\nFixes a mistake. History reads as the updated relationship.',
      'Record a change from now\nEnds the current relationship now and starts a new one, keeping earlier history as it was.']);
    expect(await page.getByRole('switch', { name: 'Share a note to Journal' }).count()).toBe(0);
    await ways.getByRole('radio', { name: /Record a change/ }).click();
    const share = page.getByRole('switch', { name: 'Share a note to Journal' });
    expect(await share.getAttribute('aria-checked')).toBe('false');
    await share.click();
    await page.getByText('Only us').waitFor();
    await page.getByLabel('Note', { exact: true }).fill('Wren is less sure now.');
    await save(page).click();
    const [ops] = await saved(page);
    expect(ops.map((o) => o.kind)).toEqual(['relationship.set', 'relationship.set', 'relationship.set', 'post.create']);
    expect(ops[0]).toMatchObject({ entity_id: ROW, payload: { until_at: NOW } });
    expect(ops[2].payload).toEqual({ certain: false, since_at: NOW, supersedes: ROW });
    expect(ops[3].payload).toMatchObject({ text: 'Wren is less sure now.', visibility: { mode: 'private' }, authors: [wren] });
    // one unit (Astra High 1): the old row's end, the new row and the note go in one batch or none
    const ids = ops.map((o) => o.id);
    expect(await page.evaluate(() => (window as any).units)).toEqual([ids]);
    expect(makeUnit(ops)).toEqual(ids.map(() => ids));
    // the profile lists the new one and keeps the old one as the record
    await page.evaluate((p) => (window as any).update(p), projection());
    expect(await page.getByRole('button', { name: 'Edit Ember' }).count()).toBe(1);
    expect(await page.getByText('Uncertain', { exact: true }).count()).toBe(1);
    await page.getByText('Ended', { exact: true }).click();
    await page.getByText(`until ${dateText(NOW)}`).waitFor();
  });
}, 60_000);

it('each purpose and place has its own choice, and a map names every purpose', () => open(async (page) => {
  await page.getByText('Fronting & presence', { exact: true }).click();
  await page.getByLabel('Count as present for…', { exact: true }).and(page.locator('select')).selectOption('own');
  expect(await save(page).isDisabled()).toBe(true); // all five still follow the type
  await page.getByLabel('@front mentions', { exact: true }).selectOption('forward');
  await page.getByLabel('Read marks', { exact: true }).selectOption('off');
  await page.getByLabel('Show only one at a time', { exact: true }).and(page.locator('select')).selectOption('own');
  await page.getByRole('checkbox', { name: 'Our member lists' }).click();
  await impact(page).getByText('When Ember counts for @front, Wren counts too.').waitFor();
  await save(page).click();
  const [[op]] = await saved(page);
  expect(op.payload).toEqual({
    present: { access: 'inherit', mentions: 'forward', reading: 'off', chat_alerts: 'inherit', authorship: 'inherit' }, one_shown: { scopes: ['fronts'] } });
  make([op]);
}), 30_000);

it('a row changed elsewhere is not written over, and nothing is written without the grant', () => open(async (page) => {
  await page.getByRole('switch', { name: 'Uncertain' }).click();
  make([{ id: uuid(50), kind: 'relationship.set', scope: `account:${ME}`, entity_id: ROW, payload: { act: 'off' } } as never]);
  await page.evaluate((p) => (window as any).update(p), projection());
  await save(page).click();
  expect(await page.getByRole('alert').innerText()).toBe('This relationship changed on another device. Open it again.');
  await page.evaluate(() => { const s = (window as any).sync; s.granted = false; s.tell(); });
  expect(await save(page).isDisabled()).toBe(true);
  expect(await page.getByRole('switch', { name: 'Uncertain' }).isDisabled()).toBe(true);
  expect(await saved(page)).toEqual([]);
}), 30_000);

it('a row that starts or ends while the sheet is open is not saved another way than shown (R2d2b r2)', async () => {
  const MOVED = 'This relationship started or ended while this was open. Open it again.';
  // shown in force, "Record a change from now" picked; it ends before Save
  account({ until_at: NOW + 60_000 });
  await open(async (page) => {
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    await page.getByRole('radiogroup', { name: 'How to save' }).getByRole('radio', { name: /Record a change/ }).click();
    await page.clock.setFixedTime(NOW + 120_000);
    await save(page).click();
    expect(await page.getByRole('alert').innerText()).toBe(MOVED);
    expect(await saved(page)).toEqual([]);
  });
  // shown as not started yet (in place is the only way); it starts before Save
  account({ since_at: NOW + 60_000 });
  await open(async (page) => {
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    expect(await page.getByRole('radiogroup', { name: 'How to save' }).count()).toBe(0);
    await page.clock.setFixedTime(NOW + 120_000);
    await save(page).click();
    expect(await page.getByRole('alert').innerText()).toBe(MOVED);
    expect(await saved(page)).toEqual([]);
  });
  // a clock that moves without crossing either date saves as shown
  account({ until_at: NOW + 600_000 });
  await open(async (page) => {
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    await page.getByRole('radiogroup', { name: 'How to save' }).getByRole('radio', { name: /Record a change/ }).click();
    await page.clock.setFixedTime(NOW + 120_000);
    await save(page).click();
    const [ops] = await saved(page);
    expect(ops[0].payload).toEqual({ until_at: NOW + 120_000 });
    expect(ops.at(-1)!.payload).toMatchObject({ since_at: NOW + 120_000, until_at: NOW + 600_000, supersedes: ROW });
  });
}, 60_000);

it('a condition with parts the sheet has no control for is kept until it is removed', async () => {
  account({ condition: { not: { present: { who: { member: kai } } } } });
  await open(async (page) => {
    await page.getByText("This condition has parts that can't be changed here.", { exact: false }).waitFor();
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    await page.getByRole('button', { name: 'Remove condition' }).click();
    await page.getByText('Always active.').waitFor();
    await save(page).click();
    expect((await saved(page))[0][0].payload).toEqual({ certain: false, condition: null });
  });
});

it('only a relationship between our own members has More', async () => {
  account({}, [[DEC1 + 2, 'relationship.set', uuid(3), { from_member_id: wren, to_kind: 'external', to_id: null, to_label: 'Robin', type_id: TYPE, note: null, visibility: { mode: 'private' } }]]);
  await open(async (page) => {
    await page.getByRole('tab', { name: /Friends/ }).click();
    await page.getByRole('button', { name: 'Edit Robin' }).click();
    await page.getByRole('button', { name: 'Remove' }).waitFor();
    expect(await page.getByRole('button', { name: 'More', exact: true }).count()).toBe(0);
  }, wren, false);
});

it('a change too large to send in one piece is refused with a plain sentence (Astra d547 H3)', async () => {
  // the real core refuses a unit too heavy for one push before adding anything, in words
  const name = 'x'.repeat(220 * 1024);
  const heavy = Array.from({ length: 40 }, (_, n) => ({ id: uuid(100 + n), kind: 'member.set', scope: `account:${ME}`, entity_id: uuid(200 + n), payload: { name } }));
  let message = '';
  try { replica.createUnit(JSON.stringify(heavy), JSON.stringify({ now: NOW, tz_offset_min: 0 })); } catch (e) { message = (e as Error).message; }
  expect(message).toBe('This change is too large to send in one piece. Make the text in it shorter and try again.');
  // and the sheet shows that sentence as it is, keeping the sheet open
  await open(async (page) => {
    await page.evaluate((m) => { (window as any).unitError = m; }, message);
    await page.getByRole('switch', { name: 'Uncertain' }).click();
    await page.getByRole('radiogroup', { name: 'How to save' }).getByRole('radio', { name: /Record a change/ }).click();
    await save(page).click();
    expect(await page.getByRole('alert').innerText()).toBe(message);
    expect(await saved(page)).toEqual([]);
    expect(await page.getByRole('dialog').count()).toBe(1);
  });
}, 60_000);

it('a dual replacement is written as one unit (D-547)', async () => {
  replica = new WebReplica('fixture', 1);
  replica.absorb(dualOps([...typeOps(), dualRow(1, [wren, ember, ash], { since_at: DEC1 - DAY })]), '[]');
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit the dual with Ember and Ash' }).click();
    await page.getByRole('button', { name: 'Take Ash out of the dual' }).click();
    await save(page).click();
    const [ops] = await saved(page);
    expect(ops.map((o) => [o.kind, Object.keys(o.payload).includes('until_at') && !('form' in o.payload)])).toEqual([['relationship.set', true], ['relationship.set', false]]);
    // the old row's end and its successor go in one batch or none, never apart
    const ids = ops.map((o) => o.id);
    expect(await page.evaluate(() => (window as any).units)).toEqual([ids]);
    expect(makeUnit(ops)).toEqual(ids.map(() => ids));
  }, wren, false);
});

it('a dual replacement waits for the ident4 grant, as Android does (R2e2b parity)', async () => {
  replica = new WebReplica('fixture', 1);
  replica.absorb(dualOps([...typeOps(), dualRow(1, [wren, ember, ash], { since_at: DEC1 - DAY })]), '[]');
  await open(async (page) => {
    await page.evaluate(() => { const s = (window as any).sync; s.granted = false; s.tell(); });
    await page.getByRole('button', { name: 'Edit the dual with Ember and Ash' }).click();
    await page.getByRole('button', { name: 'Take Ash out of the dual' }).click();
    // a replacement carries the old row's condition and overrides: written only with the grant
    await page.getByText("This can't be changed right now. Connect to your server and try again.").waitFor();
    expect(await save(page).isDisabled()).toBe(true);
    expect(await saved(page)).toEqual([]);
    await page.evaluate(() => { const s = (window as any).sync; s.granted = true; s.tell(); });
    expect(await save(page).isDisabled()).toBe(false);
    await save(page).click();
    expect((await saved(page)).length).toBe(1);
  }, wren, false);
});

it("the dual sheet says what this account's Dual type does now, with or without one stored", async () => {
  const says = (page: Page) => page.getByRole('dialog').locator('details', { hasText: 'What this dual does' });
  const about = async (page: Page) => { await page.getByText('What this dual does').click(); await says(page).locator('li').first().waitFor(); return says(page).innerText(); };
  const dual = (ends: string[], more: object = {}) => {
    replica = new WebReplica('fixture', 1);
    replica.absorb(dualOps([...typeOps(), dualRow(1, ends, more)]), '[]');
  };
  dual([wren, ember]);
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit the dual with Ember' }).click();
    const text = await about(page);
    expect(text).toContain("Wren sees Ember's private chats while Wren is here.");
    expect(text).toContain("Ember can speak in private chats kept to Wren.");
    expect(text).toContain('Only one of them shows at a time');
    expect(text).not.toContain('fully checked');
    expect(await page.getByText('Coming in a later update').count()).toBe(0);
  }, wren, false);
  // its own override counts, and three read as three
  dual([wren, ember, ash], { see: 'off' });
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit the dual with Ember and Ash' }).click();
    const text = await about(page);
    expect(text).not.toContain('private chats while');
    // only what core says (D-443): no line of the sheet's own about who else it holds for
    expect(text).not.toContain('The same goes');
    const lines = await says(page).locator('li').allInnerTexts();
    expect(lines.length).toBeGreaterThan(0);
    expect(text.split('\n').filter((l) => l.trim()).slice(0, lines.length + 1)).toEqual(['What this dual does', ...lines]);
  }, wren, false);
  // nothing on: core's own "name only" words, and no claim beside them
  dual([wren, ember, ash], { see: 'off', act: 'off', one_shown: 'off', present: 'off', side: 'off' });
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit the dual with Ember and Ash' }).click();
    const text = await about(page);
    expect(await says(page).locator('li').allInnerTexts()).toEqual([expect.stringMatching(/^Name only\./)]);
    expect(text).not.toContain('The same goes');
    expect(await says(page).getByRole('status').count()).toBe(0);
  }, wren, false);
  // a condition core can't check every case of: its warning, as core words it
  dual([wren, ember, ash], { condition: { time: { from: '09:00', to: '17:00', zone: 'system' } } });
  await open(async (page) => {
    await page.getByRole('button', { name: 'Edit the dual with Ember and Ash' }).click();
    await about(page);
    expect((await says(page).getByRole('status').innerText()).length).toBeGreaterThan(0);
  }, wren, false);
  account(); // no Dual type yet: the template
  await open(async (page) => {
    await page.getByRole('button', { name: 'Add relationship' }).click();
    await page.getByRole('menuitem', { name: /Dual/ }).click();
    await page.getByRole('dialog').getByText('Kai', { exact: true }).click();
    await page.getByRole('button', { name: 'Next' }).click();
    expect(await about(page)).toContain("Wren sees Kai's private chats while Wren is here.");
  }, wren, false);
}, 60_000);

it('keeps the stable row and Contains out of both pickers, leaving the type editable', async () => {
  const g = uuid(91), type = core.relationTemplates(ME).contains;
  account({}, [
    [DEC1+2, 'group.create', g, { name: 'Garden', kind: 'subsystem' }],
    ...type.patches.map((patch, i): Op => [DEC1+3+i, 'reltype.set', type.id, patch]),
    [DEC1+5, 'relationship.set', core.containsRowId(ME, wren), { form: 'v2', type_id: type.id,
      ends: [{ role: 'from', kind: 'member', id: wren }, { role: 'to', kind: 'group', id: g }] }],
  ]);
  for (const id of [wren, g]) await open(async page => {
    expect(await page.getByText('Contains', { exact: true }).count()).toBe(0);
    await page.getByRole('button', { name: 'Add relationship' }).first().click();
    if (id === wren) await page.getByText('Relationship', { exact: true }).click();
    expect(await choices(page, 'Type')).toEqual(['Choose a type', 'Guide']);
    await page.getByText('Types', { exact: true }).click();
    await page.getByRole('dialog', { name: 'Types' }).getByText(/^Contains/).waitFor();
  }, id, false);
});

it('offers layers only with ident1, previews the actual preference and saves the default as null', async () => {
  await open(async page => {
    await page.evaluate(p => (window as any).advanced(p), projection());
    expect(await page.getByText('What counts as fronting').count()).toBe(0);
    await page.evaluate(p => {
      const host = window as any;
      host.sync.enabledCaps = ['ident1'];
      host.sync.mayWriteCapability = (c: string) => c === 'ident1' && host.sync.granted;
      host.sync.relationshipDevices = async () => ({});
      host.sync.relationshipWarnings = (_: unknown, ops: Saved) => [JSON.stringify(ops[0].payload.value)];
      host.advanced(p);
    }, projection());
    await page.getByRole('switch', { name: 'Co-conscious' }).click();
    await page.getByText('["front"]', { exact: true }).waitFor();
    await page.getByRole('switch', { name: 'Fronting', exact: true }).click();
    expect(await save(page).isDisabled()).toBe(true);
    await page.getByRole('switch', { name: 'Present' }).click();
    await save(page).click();
    expect((await saved(page))[0][0].payload).toEqual({ device: '', key: 'identity.fronting_layers', value: ['present'] });
    make((await saved(page))[0]);
    await page.evaluate(p => (window as any).advanced(p), projection());
    await page.getByText('Use default').click();
    await save(page).click();
    expect((await saved(page))[1][0].payload.value).toBeNull();
  }, wren, false);
});
