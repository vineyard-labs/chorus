// Reactions where they move: a tap drawn before the server answers, the question asked before a name is
// shown, and a message's chips and palette (D-564). Mounted in a real browser, over a made-up store.
import { afterAll, beforeAll, expect, it } from 'vitest';
import { type Browser, type Page } from '@playwright/test';
import { bundleMounted, launchChrome, SVELTE_SRC as svelte, WEB_ROOT as root } from './testing/mounted';

let browser: Browser;
let script: string;
const mocks: Record<string, string> = {
  // with a remap, all of ours are Ember (the grouping itself is core's tests')
  core: `export const core = {
    adaptColor: () => ({ name: '#000', ring: '#000', avatar_ink: '#fff', tint: '#fff' }),
    lineageResolveMany: (rows, items) => items.map(({ id }) => ({ ids: ['ember'], recorded_as: id === 'ember' ? null : id, ended: false, why: [] })),
    countGroups: (rows, chips) => chips.map((votes) => [{ votes: votes.map((_, i) => i), heirs: ['ember'], taps: ['ember', 'kai', 'wren'] }]),
  };`,
  client: `let n = 0; export const sync = { accountId: 'me', accountScope: 'account:me', status: 'live', newId: () => 'op' + ++n, subscribe: () => () => {}, remaps: () => [], revisions: () => [],
    create: (kind, scope, target, p) => window.saved.push([kind.split('.')[1], p.emoji, p.member_id]),
    createUnit: (ops) => window.saved.push(ops.map((o) => [o.kind.split('.')[1], o.payload.emoji, o.payload.member_id])) };`,
  entry: `import { flushSync, mount, unmount } from '${svelte}/index-client.js';
    import { reactionChips } from '${root}/src/lib/reaction-count.ts';
    import { lineageOf } from '${root}/src/lib/lineage.ts';
    import RemotePostActions from '${root}/src/lib/ui/RemotePostActions.svelte';
    import Message from '${root}/src/lib/ui/Message.svelte';
    const target = document.body.appendChild(document.createElement('main'));
    window.show = (name, props) => {
      const state = window.reactive(props), app = mount({ RemotePostActions, Message }[name], { target, props: state });
      flushSync();
      window.state = state;
      window.close = () => unmount(app);
    };
    const noop = () => {};
    window.message = (p, props) => window.show('Message', { m: { id: 't', account_id: 'me', channel_id: 'c', authors: ['wren'], text: 'hi', entities: [], occurred_at: 1, segments: [], attachments: [] },
      cont: false, people: new Map(), dark: false, lookup: () => undefined, mine: true, onreply: noop, onreplyin: noop, onquote: noop, onedit: noop, ondelete: noop, onrestore: noop,
      onpin: noop, onforward: noop, onselect: noop, selecting: false, selected: false, onthread: noop, cwAutoExpand: false, emojiById: new Map(), speaker: 'wren',
      chips: window.chipsOf(p, 't'), onreact: (emoji, change, together) => window.saved.push([emoji, change, together]), ...props });
    window.chipsOf = (p, id) => reactionChips(p, lineageOf(p))(id);`,
  css: ' ',
  'state.svelte.js': `export const reactive = (value) => { const state = $state(value); return state; }; window.reactive = reactive;`,
};
beforeAll(async () => {
  script = await bundleMounted({
    name: 'mounted-reactions',
    resolveId(source, importer) {
      importer = importer?.replaceAll('\\', '/');
      if (source.startsWith('test:')) return source;
      if (source.endsWith('.css')) return 'test:css';
      if (/\/core$/.test(source) && importer?.startsWith(root + '/src')) return 'test:core';
      if (source.endsWith('/sync/client')) return 'test:client';
    },
    load(id) {
      if (id === 'test:entry') return `import 'test:state.svelte.js';${mocks.entry}`;
      if (id.startsWith('test:')) return mocks[id.slice(5)];
    },
  });
  browser = await launchChrome();
}, 60_000);
afterAll(async () => browser?.close(), 30_000);

const row = (fields: object) => ({ exists: true, fields });
/** `on`: each reaction decided here, by `emoji member`. */
const projection = (on: Record<string, boolean>, remap = false) => {
  const key = (x: string) => { const [emoji, member_id] = x.split(' '); return `t|${JSON.stringify({ emoji, member_id, target_id: 't', target_type: 'x' })}`; };
  return {
    rows: {
      member: Object.fromEntries(['wren', 'kai', 'ember'].map((id) => [id, row({ name: id[0].toUpperCase() + id.slice(1), account_id: 'me' })])),
      reaction_at: Object.fromEntries(Object.keys(on).map((x) => [key(x), row({ at: 1 })])),
      ...(remap ? { remap: { r: row({ account_id: 'me', effective_at: 0, until_at: null }) }, remap_entry: { e: row({ remap_id: 'r', entry_id: 'e', mode: 'replaced' }) },
        remap_member: { a: row({ remap_id: 'r', entry_id: 'e', side: 'from', member_id: 'wren', position: 0 }), b: row({ remap_id: 'r', entry_id: 'e', side: 'from', member_id: 'kai', position: 1 }) } } : {}),
    },
    sets: { reaction: Object.fromEntries(Object.entries(on).map(([x, v]) => [key(x), v])) }, fronts: {},
  };
};
async function open(told: boolean): Promise<Page> {
  const page = await browser.newPage();
  page.setDefaultTimeout(5_000);
  await page.setContent('<html><body></body></html>');
  await page.evaluate((yes) => {
    const store = new Map(yes ? [['chorus.journal.name-notice', '1']] : []);
    Object.defineProperty(window, 'localStorage', { value: { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => store.set(k, v) } });
    (window as any).saved = [];
  }, told);
  await page.addScriptTag({ content: script });
  return page;
}
const saved = (page: Page) => page.evaluate(() => (window as any).saved.splice(0));
const set = (page: Page, props: object) => page.evaluate((p) => { Object.assign((window as any).state, p); }, props);
const post = (...hearts: string[]) => ({ id: 't', text: 'x', occurred_at: 1, reactions: hearts.map((m) => ({ emoji: '💜', member_id: m, member_name: 'x' })) });

it('a heart on another account’s post answers from what is on this device, whatever the server last said', async () => {
  const page = await open(true);
  try {
    await page.evaluate((p) => (window as any).show('RemotePostActions', p), { post: post(), speaker: 'wren', speakerName: 'Wren', projection: projection({}) });
    const heart = page.locator('.heart');
    const label = () => heart.getAttribute('aria-label');
    await heart.click();
    expect(await saved(page)).toEqual([['react', '💜', 'wren']]);
    await set(page, { projection: projection({ '💜 wren': true }) }); // the op is here, the server's answer is still the old one
    expect(await label()).toBe('Remove heart as Wren (1)');
    await set(page, { post: post('wren') }); // now the server has it too: once
    expect(await label()).toBe('Remove heart as Wren (1)');
    await heart.click();
    expect(await saved(page)).toEqual([['unreact', '💜', 'wren']]);
    await set(page, { projection: projection({ '💜 wren': false }) });
    expect(await label()).toBe('Heart as Wren');
    await heart.click();
    expect(await saved(page)).toEqual([['react', '💜', 'wren']]);
  } finally { await page.close(); }
});

it('the question before a name is shown adds for whoever was asked about, or does nothing', async () => {
  const page = await open(false);
  try {
    await page.evaluate((p) => (window as any).show('RemotePostActions', p), { post: post(), speaker: 'wren', speakerName: 'Wren', projection: projection({}) });
    const yes = page.locator('dialog button', { hasText: 'Heart' });
    await page.locator('.heart').click();
    expect(await page.locator('dialog h2').innerText()).toBe('React as Wren?');
    await set(page, { projection: projection({ '💜 wren': true }), speaker: 'wren' }); // reacted on another device meanwhile
    await yes.click();
    expect(await saved(page)).toEqual([]);
    expect(await page.locator('dialog').evaluate((d) => (d as HTMLDialogElement).open)).toBe(false);
  } finally { await page.close(); }
  const other = await open(false);
  try {
    await other.evaluate((p) => (window as any).show('RemotePostActions', p), { post: post(), speaker: 'wren', speakerName: 'Wren', projection: projection({}) });
    await other.locator('.heart').click();
    await set(other, { speaker: 'kai', speakerName: 'Kai' }); // somebody else fronts now
    expect(await other.locator('dialog h2').innerText()).toBe('React as Wren?');
    await other.locator('dialog button', { hasText: 'Heart' }).click();
    expect(await saved(other)).toEqual([['react', '💜', 'wren']]);
  } finally { await other.close(); }
});

it('a sheet saves what was ticked in it, over whoever reacted elsewhere while it was open: on a post and on a message', async () => {
  const page = await open(true);
  try {
    const show = async (name: string, props: object, heart: string) => {
      await page.evaluate(([n, p]) => (window as any).show(n, p), [name, props] as const);
      await page.locator(heart).first().dispatchEvent('contextmenu');
      await page.locator('[role=checkbox]', { hasText: 'Wren' }).click();
    };
    const save = async () => { await page.locator('.fr-wide').click(); return saved(page); };
    const base = { post: post(), speaker: 'wren', speakerName: 'Wren' };
    await show('RemotePostActions', { ...base, projection: projection({}) }, '.heart');
    await set(page, { projection: projection({ '💜 kai': true }) }); // another tab
    expect(await page.locator('[role=checkbox][aria-checked=true]').count()).toBe(2);
    expect(await save()).toEqual([['react', '💜', 'wren']]);
    // and one taken back there does not come back
    await page.evaluate(() => (window as any).close());
    await show('RemotePostActions', { ...base, projection: projection({ '💜 kai': true }) }, '.heart');
    await set(page, { projection: projection({ '💜 kai': false }) });
    expect(await save()).toEqual([['react', '💜', 'wren']]);
    await page.evaluate(() => (window as any).close());
    // a message, with nobody picked to speak: a hold needs no speaker, a tap does
    await page.evaluate((p) => { const w = window as any; w.message(p, { speaker: null, reactors: ['ember', 'kai', 'wren'].map((id) => ({ id, name: id[0].toUpperCase() + id.slice(1), sigils: [] })) }); }, projection({ '👍 ember': true }));
    await page.locator('.react').click({ force: true });
    expect(await saved(page)).toEqual([]);
    await page.locator('.react').dispatchEvent('contextmenu');
    await page.locator('[role=checkbox]', { hasText: 'Wren' }).click();
    await page.evaluate((p) => { const w = window as any; w.state.chips = w.chipsOf(p, 't'); }, projection({ '👍 ember': true, '👍 kai': true }));
    expect(await save()).toEqual([['👍', { add: ['wren'], remove: [] }, false]]);
    // the palette opens too, for a hold
    await page.locator('.action-trigger').click();
    await page.locator('.actions button[title="React"]').click();
    await page.locator('.palette button:text-is("🔥")').dispatchEvent('contextmenu');
    expect(await page.locator('[role=checkbox]').count()).toBe(3);
  } finally { await page.close(); }
});

it('a message: a chip and the palette agree about a merged count, and nothing reacts while it is held or read only', async () => {
  const page = await open(true);
  try {
    const custom = { id: 'fox', name: 'fox', blob_hash: 'h', deleted: false };
    const both = { '👍 wren': true, '👍 kai': true, 'custom:fox wren': true, 'custom:fox kai': true, '👀 june': true };
    await page.evaluate(({ p, custom }) => (window as any).message(p, { emojiById: new Map([['fox', custom]]) }), { p: projection(both, true), custom });
    const palette = async (pick: string) => {
      await page.locator('.action-trigger').click();
      await page.locator('.actions button[title="React"]').click();
      await page.locator(`.palette button${pick}`).click();
    };
    const away = { add: [], remove: ['kai', 'wren'] };
    await page.locator('.react', { hasText: '👍' }).click();
    expect(await saved(page)).toEqual([['👍', away, true]]);
    await palette(':text-is("👍")');
    expect(await saved(page)).toEqual([['👍', away, true]]);
    await palette('[title=":fox:"]');
    expect(await saved(page)).toEqual([['custom:fox', away, true]]);
    await palette(':text-is("🔥")');
    await palette(':text-is("👀")'); // June isn't ours: theirs stays theirs
    expect(await saved(page)).toEqual([['🔥', { add: ['wren'], remove: [] }, true], ['👀', { add: ['wren'], remove: [] }, true]]);
    // without a remap the palette adds, as ever
    await page.evaluate((p) => { const w = window as any; w.state.chips = w.chipsOf(p, 't'); }, projection(both));
    await palette(':text-is("👍")');
    expect(await saved(page)).toEqual([['👍', { add: ['wren'], remove: [] }, true]]);
    for (const off of [{ heldUntil: Date.now() + 60_000 }, { heldUntil: undefined, reactable: false }, { reactable: true, readOnly: true }]) {
      await set(page, off);
      expect(await page.locator('.react:not([disabled])').count(), JSON.stringify(off)).toBe(0);
      expect(await page.locator('.palette').count()).toBe(0);
      expect(await page.locator('.react').count()).toBe(3);
      await page.locator('.react').first().dispatchEvent('contextmenu');
      expect(await page.locator('.react').first().isVisible()).toBe(true);
    }
    expect(await saved(page)).toEqual([]);
  } finally { await page.close(); }
});
