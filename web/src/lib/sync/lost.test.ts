// What the app says of a lost chat (D-453, SYNC §6.5 "A lost chat"), and taking one off this device's list (D-568):
// the real client, core and storage of a browser with two tabs, over the fakes of browser.test.kit.ts.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { LostChats } from './client';
import { browser, CHANNEL, FakeIdb, FakeSocket, opOf, persistOf, seededBrowser, settle, SPACE, tab, wasmBytes, welcome, type Client, type Op } from './browser.test.kit';
import { offList } from '../lost-chats';

beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  browser();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

type Lost = Client & { lostChats(): LostChats; removeLostChats(ids: string[]): Promise<void> };
const open = async (name: string, idb: FakeIdb) => {
  const t = await tab(name, idb) as Lost;
  await t.start();
  await settle();
  return t;
};
const messages = (c: Client) => Object.keys(c.projection()?.rows.message ?? {}).length;
/** What is saved for the service worker. */
const kv = (idb: FakeIdb) => idb.stores.get('kv')!.data.get('lost');
const LOSS = 1_799_999_000_000;
const access = (state: 'gone' | 'back', since: number) => ({ t: 'access', channel: CHANNEL, space: SPACE.slice(6), state, since });

/** The seeded browser with the chat its messages are in, called "den". */
async function denBrowser(): Promise<FakeIdb> {
  const { idb } = await seededBrowser();
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { WebReplica } = await import('../core/pkg/chorus_wasm.js');
  const r = WebReplica.begin('d2', 12, '', '');
  const { op } = JSON.parse(r.create(
    JSON.stringify({ kind: 'channel.create', scope: SPACE, entity_id: CHANNEL, payload: { space_id: SPACE.slice(6), kind: 'text', name: 'den' }, member_id: null, user_time: null }),
    JSON.stringify({ now: Date.now() - 2000, tz_offset_min: 0 }), new Uint8Array(10).fill(9))) as { op: Op };
  r.free();
  idb.seed('ops', { ...op, seq: 4, account_id: 'a2', device_id: 'd2', received_at: Date.now(), occurred_at: Date.now() - 2000 });
  return idb;
}
/** The server gives the chat back, and goes through the space again with the device: `ops` is all of it. */
async function back(s: FakeSocket, ops: Op[], since: number) {
  s.frame(access('back', since));
  await settle();
  for (let i = 0; i < 4; i++) {
    s.frame({ t: 'ops', scope: SPACE, ops, to: 4 });
    s.frame({ t: 'caught', scope: SPACE, to: 4, digest: { count: ops.length, xor: '0'.repeat(32) } });
    await settle();
  }
}
/** A tab of it, live, that just lost the chat. */
async function losing(idb: FakeIdb) {
  const ops = idb.keys('ops').map((id) => opOf(idb, id)!).sort((x, y) => x.seq! - y.seq!);
  const a = await open('A', idb);
  const s = FakeSocket.all.at(-1)!;
  s.frame(welcome('e1', false));
  await settle();
  expect([messages(a), a.lostChats().since]).toEqual([3, {}]);
  s.frame(access('gone', LOSS));
  await settle();
  return { a, s, ops };
}

it('a lost chat is named with its time, and its words are out of the app', async () => {
  const { a, s, ops } = await losing(await denBrowser());
  const lost = a.lostChats();
  expect(lost.since).toEqual({ [CHANNEL]: LOSS });
  expect(lost.rows.channel[CHANNEL].fields.name).toBe('den');
  expect(messages(a)).toBe(0);
  // the same object while it says the same: screens compare it
  a.create('message.send', SPACE, '0190a000-0000-7000-8000-0000000000f1', { channel_id: 'elsewhere', text: 'x', authors: [] });
  expect(a.lostChats()).toBe(lost);
  await back(s, ops, LOSS + 1000);
  expect([a.lostChats().since, messages(a)]).toEqual([{}, 4]); // and the one written just now
});

it('taken off the list it stays off in every tab and after a restart, and is back with the chat', async () => {
  const idb = await denBrowser();
  const { a, s, ops } = await losing(idb);
  const b = await open('B', idb);
  expect(offList(b.lostChats(), CHANNEL)).toBe(false);
  const rows = idb.keys('ops');
  const sent = s.sent.length;
  await a.removeLostChats([CHANNEL]);
  await settle();
  // here alone: no op is made or sent, and all that is held of it stays
  expect([idb.keys('ops'), s.sent.length]).toEqual([rows, sent]);
  for (const t of [a, b, await open('C', idb)]) expect([offList(t.lostChats(), CHANNEL), t.lostChats().since]).toEqual([true, { [CHANNEL]: LOSS }]);
  await back(s, ops, LOSS + 1000);
  expect([a.lostChats().since, messages(a)]).toEqual([{}, 3]);
  // lost again later: that is news, and it is listed
  s.frame(access('gone', LOSS + 2000));
  await settle();
  expect([a.lostChats().since[CHANNEL], offList(a.lostChats(), CHANNEL)]).toEqual([LOSS + 2000, false]);
  // and it goes with everything else when the browser is wiped
  await (await persistOf('last', idb)).wipe();
  expect(idb.keys('kv')).toEqual(['commit', 'lock_grant']);
});

it('a start says so from what it showed last, before the ops are read', async () => {
  const idb = await denBrowser();
  const { a } = await losing(idb);
  await vi.advanceTimersByTimeAsync(11_000);
  await settle();
  expect(a.lostChats().since).toEqual({ [CHANNEL]: LOSS });
  const release = idb.gate((r) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
  const b = await open('B', idb);
  expect(b.projection()).not.toBeNull();
  expect(b.lostChats().rows.channel[CHANNEL].fields.name).toBe('den');
  release();
  await settle(20);
  expect(b.lostChats()).toEqual(a.lostChats());
});

// what the service worker asks before it shows a push, which may have been sent before the loss (plugins/service-worker.ts)
it('which chats are lost is saved with the metadata that says so, for the service worker', async () => {
  const idb = await denBrowser();
  const { s, ops } = await losing(idb);
  const saved = () => idb.commits.filter((c) => c.puts.some((p) => p.store === 'kv' && p.key === 'meta'));
  expect(kv(idb)).toEqual({ [CHANNEL]: LOSS });
  expect(saved().at(-1)!.puts).toContainEqual({ store: 'kv', key: 'lost' });
  // a tab that opens on it says the same, and one that doesn't sync never writes it
  const b = await open('B', idb);
  b.create('message.send', SPACE, '0190a000-0000-7000-8000-0000000000f2', { channel_id: 'elsewhere', text: 'x', authors: [] });
  await settle();
  expect(kv(idb)).toEqual({ [CHANNEL]: LOSS });
  expect(idb.commits.filter((c) => c.tab === 'B' && c.puts.some((p) => p.key === 'lost'))).toEqual([]);
  await back(s, ops, LOSS + 1000);
  expect(kv(idb)).toEqual({});
  await (await persistOf('last', idb)).wipe();
  expect(kv(idb)).toBeUndefined();
});

it('a sign-out takes that record with it, and one linked again says it anew', async () => {
  const idb = await denBrowser();
  await losing(idb);
  const p = await persistOf('out', idb);
  const { device: dev } = await p.loadHead();
  const mine = p.onBehalf('device', { device: dev!.device_id });
  await p.saveDevice({ ...dev!, session: 's2' }, mine); // a renewal is no sign-out
  expect(kv(idb)).toEqual({ [CHANNEL]: LOSS });
  const before = idb.commits.length;
  await p.saveDevice({ ...dev!, signed_out: { at: 1, wipe_at: null, offset: 0 } }, mine);
  expect(kv(idb)).toBeUndefined();
  expect(idb.commits.length).toBe(before + 1); // both or neither
  expect(idb.keys('ops').length).toBeGreaterThan(0); // the kept copy stays until its wipe
  await p.saveDevice(dev!, mine);
  browser();
  await open('B', idb);
  FakeSocket.all.at(-1)!.frame({ ...welcome('e1', false), access: [{ channel: CHANNEL, space: SPACE.slice(6), state: 'gone', since: LOSS }] });
  await settle();
  expect(kv(idb)).toEqual({ [CHANNEL]: LOSS });
});

it('a loss whose save failed is there with the next one that lands', async () => {
  const idb = await denBrowser();
  const a = await open('A', idb);
  const s = FakeSocket.all.at(-1)!;
  s.frame(welcome('e1', false));
  await settle();
  expect(kv(idb)).toEqual({});
  const mend = idb.fail((r) => r.key === 'meta');
  s.frame(access('gone', LOSS));
  await settle();
  expect(a.lostChats().since).toEqual({ [CHANNEL]: LOSS });
  expect(kv(idb)).toEqual({}); // never ahead of what is kept
  mend();
  await vi.advanceTimersByTimeAsync(16_000);
  await settle();
  expect(kv(idb)).toEqual({ [CHANNEL]: LOSS });
});

// SYNC §6.5: part of the fence. A Chorus that knows these rows keeps them over a server that was restored
it('a browser with a lost chat opens again under a new epoch with all of it', async () => {
  const idb = await denBrowser();
  await losing(idb);
  const kept = () => idb.keys('ops').filter((id) => (opOf(idb, id)!.seq ?? 1) <= 0);
  expect(kept()).toHaveLength(4);
  expect(idb.version).toBe(4);
  browser();
  const b = await open('B', idb);
  const held = kept();
  FakeSocket.all.at(-1)!.frame({ ...welcome('e2', true), access: [{ channel: CHANNEL, space: SPACE.slice(6), state: 'gone', since: LOSS }] });
  await settle();
  expect(kept()).toEqual(held);
  expect([messages(b), b.lostChats().since]).toEqual([0, { [CHANNEL]: LOSS }]);
});
