// "Remove from list" (D-568), pressed in the real list and the opened chat in a real browser, over a made-up store.
import { afterAll, beforeAll, expect, it } from 'vitest';
import { type Browser, type Page } from '@playwright/test';
import { chatTime } from './chat-list';
import { bundleMounted, launchChrome, SVELTE_SRC as svelte, WEB_ROOT as root } from './testing/mounted';

let browser: Browser;
let script: string;
const mocks: Record<string, string> = {
  core: `export const core = { adaptColor: () => ({ name: '#000', ring: '#000', avatar_ink: '#fff', tint: '#fff' }) };`,
  // the client's part of it: one answer, told to whoever listens
  client: `const told = new Set(); let view = { since: {}, last: {}, rows: { channel: {}, space: {} }, removed: {} };
    export const sync = { accountId: 'me', accountScope: 'account:me', status: 'live', receiptsVersion: 0, subscribe: (f) => { told.add(f); return () => told.delete(f); },
      receipts: () => [], lostChats: () => view, create: (...a) => window.made.push(a),
      removeLostChats: async (ids) => { window.made.push(['removed', ids]); say({ ...view, removed: Object.fromEntries(ids.map((i) => [i, view.since[i]])) }); } };
    const say = window.say = (next) => { view = next; for (const f of told) f(); };`,
  entry: `import { flushSync, mount } from '${svelte}/index-client.js';
    import ChatList from '${root}/src/lib/ui/ChatList.svelte';
    import LostChat from '${root}/src/lib/ui/LostChat.svelte';
    import Notifications from '${root}/src/lib/ui/Notifications.svelte';
    import { inbox } from '${root}/src/lib/inbox-state.svelte.ts';
    window.notes = (items) => { Object.assign(inbox, { account: 'me', items, loaded: true });
      mount(Notifications, { target: document.body, props: { projection: { rows: {}, sets: {}, fronts: {}, opaque: 0 }, dark: false } }); flushSync(); };
    const noop = () => {};
    window.list = (projection, currentId) => { const state = window.reactive({ projection, currentId, dark: false, folder: 'all', directory: new Map(), person: false, onswitch: noop, onnewchat: noop, onfolders: noop,
      folders: { builtin: [], custom: [], order: [], hidden: [], showHere: false, compact: false } });
      mount(ChatList, { target: document.body, props: state }); flushSync(); window.state = state; };
    window.chat = (props) => { mount(LostChat, { target: document.body, props: { ...props, onremove: () => window.made.push('remove') } }); flushSync(); };`,
  css: ' ',
  'state.svelte.js': `window.reactive = (value) => { const state = $state(value); return state; };`,
};
beforeAll(async () => {
  script = await bundleMounted({
    name: 'mounted-lost',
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

async function open(): Promise<Page> {
  const page = await browser.newPage();
  page.setDefaultTimeout(5_000);
  await page.setContent('<html><body></body></html>');
  await page.evaluate(() => { (window as any).made = []; });
  await page.addScriptTag({ content: script });
  return page;
}
const row = (fields: object) => ({ exists: true, fields });
const chat = (name: string, space_id = 'home') => row({ space_id, kind: 'text', name });
const projection = (channel: object) => ({ rows: { space: { home: row({ kind: 'internal', name: 'Home' }), club: row({ kind: 'shared', name: 'Club' }) }, channel }, sets: {}, fronts: {}, opaque: 0 });
const gone = (...ids: string[]) => ({ since: Object.fromEntries(ids.map((i) => [i, 5])), last: {}, rows: { channel: Object.fromEntries(ids.map((i) => [i, chat(i, i === 'den' ? 'home' : 'club')])), space: {} }, removed: {} });
// A menu over a mention, as its chat is lost: it goes with the row, and doesn't come back with it
it('the options of a mention close with its row', async () => {
  const page = await open();
  try {
    const item = (id: string, channelId: string) => ({ id, kind: 'mention', category: 'mentions', shows: 'mentions', at: Date.now(), actor: 'Robin', title: `Robin mentioned you in ${channelId}`, channelId });
    await page.evaluate((items) => (window as any).notes(items), [item('1', 'den'), item('2', 'hall')]);
    const rows = page.locator('li.row'), menu = page.getByRole('menu');
    await rows.first().click({ button: 'right' });
    expect(await menu.innerText()).toContain('Open chat');
    await page.evaluate((v) => (window as any).say(v), gone('hall'));
    expect(await menu.count()).toBe(1); // another chat's
    await page.evaluate((v) => (window as any).say(v), gone('den'));
    await menu.waitFor({ state: 'detached' });
    expect(await page.locator('body').innerText()).not.toContain('mentioned you in den');
    await page.evaluate((v) => (window as any).say(v), { ...gone(), rows: { channel: {}, space: {} } });
    expect([await rows.count(), await menu.count()]).toEqual([2, 0]);
  } finally { await page.close(); }
});

const titles = (page: Page) => page.locator('.row .title').allInnerTexts();
const made = (page: Page) => page.evaluate(() => (window as any).made.splice(0));

it('from the row: the only thing its menu offers, and the row goes until the chat is back', async () => {
  const page = await open();
  try {
    await page.evaluate(([p, v]) => { (window as any).say(v); (window as any).list(p, 'den'); }, [projection({ hall: chat('hall') }), gone('den')] as const);
    expect(await titles(page)).toEqual(['den', 'hall']);
    await page.locator('.row.lost').click({ button: 'right' });
    expect(await page.getByRole('menuitem').allInnerTexts()).toEqual(['Remove from list']);
    await page.getByRole('menuitem').click();
    expect(await titles(page)).toEqual(['hall']);
    // nothing written for it, and nobody left on its page
    expect(await made(page)).toEqual([['removed', ['den']]]);
    expect(await page.evaluate(() => location.hash)).toBe('#/chat');
    await page.evaluate(([p, v]) => { (window as any).say(v); (window as any).state.projection = p; }, [projection({ hall: chat('hall'), den: chat('den') }), { ...gone(), removed: { den: 5 } }] as const);
    expect(await titles(page)).toEqual(['den', 'hall']);
    expect(await page.locator('.row.lost').count()).toBe(0);
    await page.locator('.row', { hasText: 'den' }).click({ button: 'right' });
    expect(await page.getByRole('menuitem').allInnerTexts()).toEqual(expect.arrayContaining(['Mute', 'Pin to top', 'Delete chat']));
  } finally { await page.close(); }
});

it('from a space that is lost whole, all at once; one with a chat left reads as that chat', async () => {
  const page = await open();
  try {
    await page.evaluate(([p, v]) => { (window as any).say(v); (window as any).list(p); }, [projection({ hall: chat('hall') }), gone('one', 'two')] as const);
    const club = page.locator('.space-entry');
    expect(await club.getAttribute('class')).toMatch(/\blost\b/);
    await club.click({ button: 'right' });
    expect(await page.getByRole('menuitem').allInnerTexts()).toEqual(['Show channels', 'Remove from list']);
    await page.getByRole('menuitem', { name: 'Remove from list' }).click();
    expect((await made(page))[0][1].sort()).toEqual(['one', 'two']);
    expect(await titles(page)).toEqual(['hall']);
    // the time beside its words is theirs, never a lost chat's newer one; that one keeps its place above `hall`
    const DAY = 86_400_000, now = Date.now();
    const at = { one: now - DAY, two: now - 2 * DAY };
    const words = { m3: row({ channel_id: 'three', account_id: 'them', authors: [], text: 'still here', entities: [], segments: [], attachments: [], occurred_at: now - 300 * DAY }),
      mh: row({ channel_id: 'hall', account_id: 'them', authors: [], text: 'x', entities: [], segments: [], attachments: [], occurred_at: now - 100 * DAY }) };
    const mixed = projection({ hall: chat('hall'), three: chat('three', 'club') });
    await page.evaluate(([p, v]) => { (window as any).say(v); (window as any).state.projection = p; },
      [{ ...mixed, rows: { ...mixed.rows, message: words } }, { ...gone('one', 'two'), last: at }] as const);
    expect(await club.getAttribute('class')).not.toMatch(/\blost\b/);
    expect(await club.innerText()).toContain('# three');
    expect(await club.innerText()).toContain('still here');
    expect(await titles(page)).toEqual(['Club', 'hall']);
    expect(await club.locator('time').innerText()).toBe(chatTime(now - 300 * DAY));
    // all of it lost: no time of a message that isn't shown
    await page.evaluate(([p, v]) => { (window as any).say(v); (window as any).state.projection = p; }, [projection({ hall: chat('hall') }), { ...gone('one', 'two'), last: at }] as const);
    expect(await club.getAttribute('class')).toMatch(/\blost\b/);
    expect(await club.locator('time').count()).toBe(0);
  } finally { await page.close(); }
});

it('from the opened chat: in its menu, and nothing there takes words', async () => {
  const page = await open();
  try {
    await page.evaluate(() => (window as any).chat({ title: '# den', since: 5 }));
    expect(await page.locator('textarea, input, [contenteditable]').count()).toBe(0);
    expect(await page.getByText('Remove from list').isVisible()).toBe(false); // in the menu, not a button of its own
    await page.getByLabel('Channel menu').click();
    await page.getByRole('button', { name: 'Remove from list' }).click();
    expect(await made(page)).toEqual(['remove']);
  } finally { await page.close(); }
});
