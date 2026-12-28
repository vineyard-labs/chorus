// The permissions form of a chat (D-454), mounted in a real browser: who counts as a guest while the member list is
// still on its way, and what a save then writes.
import { readFileSync } from 'node:fs';
import type { Browser, Page } from '@playwright/test';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { bundleMounted, launchChrome, WEB_ROOT as root } from '../testing/mounted';

const svelte = `${root}/node_modules/svelte/src`;
const mocks: Record<string, string> = {
  '../sync/client': `window.saved = []; export const sync = { accountId: 'me', device: { session: 's' }, create: (kind, scope, entity, payload) => window.saved.push(payload) };`,
  '../sync/device': `export const apiBase = () => '/api/v1';`,
  '../http': `const person = (id) => ({ status: 'active', account: { id, handle: id, display_name: id } });
    export const apiFetch = () => Promise.resolve({ ok: true, json: async () => ({ following: [person('mo'), person('gil')], followers: [] }) });`,
};
let browser: Browser;
let script: string;
beforeAll(async () => {
  [browser, script] = await Promise.all([launchChrome(), bundleMounted({
    name: 'mounted-channel-permissions',
    resolveId(source, importer) {
      if (source.startsWith('test:')) return source;
      if (importer?.replaceAll('\\', '/').endsWith('/ui/ChannelPermissions.svelte') && source in mocks) return `test:mock:${source}`;
    },
    load(id) {
      if (id.startsWith('test:mock:')) return mocks[id.slice('test:mock:'.length)];
      if (id === 'test:state.svelte.js') return 'let info = $state.raw(undefined); export const s = { get info() { return info; }, set info(v) { info = v; } };';
      if (id === 'test:entry') return `import { s } from 'test:state.svelte.js';
        import { flushSync, mount } from '${svelte}/index-client.js';
        import Form from '${root}/src/lib/ui/ChannelPermissions.svelte';
        window.show = (allow) => mount(Form, { target: document.body, props: { open: true, channelId: 'c', spaceId: 's', get info() { return s.info; },
          projection: { rows: { space: {}, channel_permission: Object.fromEntries(['mo', 'gil'].map((who) => ['c|account|' + who, { exists: true, fields: { allow, deny: [] } }])) } } } });
        window.info = (v) => { s.info = v; flushSync(); };`;
      if (id.endsWith('.svelte')) return readFileSync(id, 'utf8');
    },
  })]);
});
afterAll(async () => browser?.close());

const OLDER = 'Can see older messages';
const members = { id: 's', kind: 'shared', name: 'S', owner_account_id: 'me', accounts: [{ id: 'me' }, { id: 'mo' }] };

/** The form for `who`, whose saved rule allows `allow`, before the member list is here. */
async function form(who: string, allow: string[], test: (page: Page) => Promise<void>) {
  const page = await browser.newPage();
  try {
    await page.setContent('<html><body></body></html>');
    await page.addScriptTag({ content: script });
    await page.evaluate((a) => (window as any).show(a), allow);
    await page.locator(`option[value="account:${who}"]`).waitFor({ state: 'attached' });
    await page.getByLabel('Permission target').selectOption(`account:${who}`);
    await test(page);
  } finally { await page.close(); }
}
const arrives = (page: Page, info: object | undefined = members) => page.evaluate((v) => (window as any).info(v), info);
const pick = (page: Page, perm: string, choice: string) => page.getByLabel(`${perm} permission`).selectOption(choice);
async function save(page: Page) {
  await page.getByRole('button', { name: 'Save' }).click();
  const { allow, deny } = await page.evaluate(() => (window as any).saved.at(-1));
  return { allow: [...allow].sort(), deny: [...deny].sort() };
}

it('nobody is a guest before the member list is here, and what the form does not show stays', () =>
  form('mo', ['view', 'history'], async (page) => {
    expect(await page.getByText(OLDER).count()).toBe(0);
    expect(await page.getByText('not in this space').count()).toBe(0);
    await pick(page, 'See it', 'inherit');
    expect(await save(page)).toEqual({ allow: ['history'], deny: [] });
  }));

it('a list without members (we are a guest here ourselves) is no list', () =>
  form('gil', ['view', 'history'], async (page) => {
    await arrives(page, { ...members, guest: true, accounts: [] });
    expect(await page.getByText(OLDER).count()).toBe(0);
    await pick(page, 'Write', 'allow');
    expect(await save(page)).toEqual({ allow: ['history', 'send', 'view'], deny: [] });
  }));

it('a list that arrives during an edit keeps the edit and offers a guest the saved switch', () =>
  form('gil', ['view', 'history'], async (page) => {
    await pick(page, 'Write', 'allow');
    await arrives(page);
    expect(await page.getByLabel(OLDER).isChecked()).toBe(true);
    await page.getByLabel(OLDER).uncheck();
    expect(await save(page)).toEqual({ allow: ['send', 'view'], deny: [] });
  }));

it('a switch set for a guest is gone when a newer list has them in the space', () =>
  form('mo', ['view'], async (page) => {
    await arrives(page, { ...members, accounts: [{ id: 'me' }] });
    await page.getByLabel(OLDER).check();
    await arrives(page);
    expect(await page.getByText(OLDER).count()).toBe(0);
    expect(await save(page)).toEqual({ allow: ['view'], deny: [] });
    await arrives(page, { ...members, accounts: [{ id: 'me' }] });
    expect(await page.getByLabel(OLDER).isChecked()).toBe(false);
  }));

it('a save changes no hidden switch, unless it takes the chat itself away from a guest', async () => {
  await form('gil', ['send', 'history'], async (page) => {
    await arrives(page);
    await pick(page, 'React', 'allow');
    expect(await save(page)).toEqual({ allow: ['history', 'react', 'send'], deny: [] });
  });
  await form('gil', ['view', 'history'], async (page) => {
    await arrives(page);
    await pick(page, 'See it', 'inherit');
    expect(await save(page)).toEqual({ allow: [], deny: [] });
  });
});
