// The storage version is the fence between Chorus versions (D-488 phase 2C, relay design §3): version
// 3 may hold the core's record rows and metadata text, which version 2 code cannot read. The upgrade
// changes no saved data (older rows stay readable until a save rewrites them), waits while a tab of an
// older Chorus holds the database open, and lands whole or not at all. The real persist.ts and client
// over the fake IndexedDB of browser.test.kit.ts, which keeps IndexedDB's version rules.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, FakeIdb, FakeSocket, persistOf, seededBrowser, settle, tab, type Client } from './browser.test.kit';
import { STORAGE_NEWER_TEXT } from '../notices';

beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  browser();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

const messages = (c: Client) => Object.keys(c.projection()?.rows.message ?? {}).sort();
const waitOf = (c: Client) => (c as unknown as { storageWait: string | null }).storageWait;
/** Everything in the database, as a value to compare. */
const everything = (idb: FakeIdb) => Object.fromEntries([...idb.stores].map(([n, s]) => [n, Object.fromEntries([...s.data].map(([k, v]) => [k, structuredClone(v)]))]));

describe('the storage upgrade from version 2', () => {
  it('a_fresh_browser_gets_every_store_at_this_version', async () => {
    const idb = new FakeIdb();
    const p = await persistOf('A', idb);
    expect(p.DB_VERSION).toBe(4);
    await p.loadHead();
    expect(idb.version).toBe(4);
    expect([...idb.stores.keys()].sort()).toEqual(['blob_uploads', 'kv', 'ops']);
  });

  it('a_version_2_database_keeps_every_row_and_value_as_it_was', async () => {
    const { idb, m } = await seededBrowser();
    const before = everything(idb);
    const p = await persistOf('A', idb);
    const head = await p.loadHead();
    expect(idb.version).toBe(4);
    // the upgrade itself rewrote nothing: the older rows and metadata are read as they are
    expect(everything(idb)).toEqual(before);
    expect(idb.commits).toEqual([]);
    expect(JSON.parse(head.meta)).toEqual(before.kv.meta); // the older object, as the text the core reads
    expect((await p.loadOps(undefined, 10)).map((o) => o.id)).toEqual(m.map((o) => o.id).sort());
    // and the app opens them
    const a = await tab('A2', idb);
    await a.start();
    await settle();
    expect(messages(a)).toEqual(m.map((o) => o.entity_id).sort());
  });

  it('a_tab_of_an_older_chorus_blocks_the_upgrade_until_it_closes', async () => {
    const { idb, m } = await seededBrowser();
    const old = await idb.open('old', 'chorus', 2); // the older code has no `blocking` handler
    const before = everything(idb);
    const a = await tab('A', idb);
    let started = false;
    void a.start().then(() => { started = true; });
    await settle(20);
    // waiting, and saying so: nothing read, written, deleted or sent, no replica
    expect(waitOf(a)).toBe('blocked');
    expect(started).toBe(false);
    expect(idb.version).toBe(2);
    expect(everything(idb)).toEqual(before);
    expect(a.projection()).toBeNull();
    expect(FakeSocket.all).toEqual([]);
    // the older tab still works on its version meanwhile
    const t = old.transaction('ops');
    expect((await t.objectStore('ops').getAll()).length).toBe(m.length);
    // it closes: the upgrade goes on, and the app opens with every row
    old.close();
    await settle(20);
    expect(started).toBe(true);
    expect(waitOf(a)).toBeNull();
    expect(idb.version).toBe(4);
    expect(messages(a)).toEqual(m.map((o) => o.entity_id).sort());
    // an older Chorus opening now is refused by the version, never handed the newer rows
    await expect(idb.open('stale', 'chorus', 2)).rejects.toMatchObject({ name: 'VersionError' });
  });

  it('an_interrupted_upgrade_leaves_version_2_and_its_data_and_is_tried_again', async () => {
    const { idb, m } = await seededBrowser();
    const before = everything(idb);
    const p = await persistOf('A', idb);
    idb.interruptNextUpgrade = true;
    await expect(p.loadHead()).rejects.toMatchObject({ name: 'AbortError' });
    expect(idb.version).toBe(2);
    expect(everything(idb)).toEqual(before);
    // the next read opens again (nothing cached from the failed open)
    await p.loadHead();
    expect(idb.version).toBe(4);
    expect(everything(idb)).toEqual(before);
    const a = await tab('A2', idb);
    await a.start();
    await settle();
    expect(messages(a)).toEqual(m.map((o) => o.entity_id).sort());
  });

  // version 4 is the fence for the rows of a lost chat (D-453): a Chorus from before it would show them again,
  // offer them to a restored server or let go of them
  it('a_version_3_browser_is_taken_over_and_its_chorus_is_refused_from_then_on', async () => {
    const { idb, m } = await seededBrowser();
    (await idb.open('old', 'chorus', 3)).close();
    const before = everything(idb);
    await (await persistOf('A', idb)).loadHead();
    expect(everything(idb)).toEqual(before);
    await expect(idb.open('stale', 'chorus', 3)).rejects.toMatchObject({ name: 'VersionError' });
    const a = await tab('A2', idb);
    await a.start();
    await settle();
    expect(messages(a)).toEqual(m.map((o) => o.entity_id).sort());
  });

  it('a_newer_chorus_upgrading_in_another_tab_stops_this_one', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    expect(s.readyState).toBe(FakeSocket.OPEN);
    // a later Chorus asks for version 5: this tab lets go of its handle, its lock and its socket
    const later = idb.open('later', 'chorus', 5);
    await settle();
    expect(waitOf(a)).toBe('newer');
    expect(s.readyState).toBe(3);
    await later;
    expect(idb.version).toBe(5);
    const sent = s.sent.length;
    const commits = idb.commits.length;
    // an edit now could never be saved (r19): with localStorage full it was reported made, then the
    // app said to keep the tab open for a save that can't happen. It is refused before anything is
    // made, with the words that say to reload
    vi.stubGlobal('localStorage', { getItem: () => null, setItem() { throw Object.assign(new Error('full'), { name: 'QuotaExceededError' }); }, removeItem() {} });
    const shown = a.projection();
    expect(() => a.create('message.send', 'space:0190a000-0000-7000-8000-00000000000a', '0190a000-0000-7000-8000-0000000000f1', { channel_id: '0190a000-0000-7000-8000-00000000000c', text: 'later', authors: [] })).toThrow(STORAGE_NEWER_TEXT);
    expect(() => (a as unknown as { importPluralkit(j: string): number }).importPluralkit('{"id":"sysab","members":[]}')).toThrow(STORAGE_NEWER_TEXT);
    expect((a as unknown as { atRisk: boolean }).atRisk).toBe(false);
    expect(a.projection()).toBe(shown);
    await settle(40);
    expect(idb.commits.length).toBe(commits); // nothing written through the old handle
    expect(s.sent.length).toBe(sent);
    expect(FakeSocket.all.length).toBe(1); // and no new socket
  });
});
