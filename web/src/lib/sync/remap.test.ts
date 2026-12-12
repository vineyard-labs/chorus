// A remap is one batch (IDENTITY §4.11): recorded on this device with no connection, sent when there
// is one, and all or nothing. The real core and client over the fake browser of browser.test.kit.ts.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { BatchInput } from '../remap';
import type { SyncClient } from './client';
import { browser, device, FakeSocket, seededBrowser, settle, SPACE, tab, welcome } from './browser.test.kit';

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

const id = (n: number) => `0190a000-0000-7000-8000-000000000${n.toString(16).padStart(3, '0')}`;
const [WREN, EMBER, REMAP, ENTRY] = [id(0xa01), id(0xa02), id(0xa03), id(0xa04)];

/** This browser, signed in to an account with a real id, with its one tab open and not welcomed yet. */
async function opened() {
  const { idb } = await seededBrowser();
  idb.seed('kv', { ...device, account_id: id(0xacc) }, 'device');
  const a = (await tab('A', idb)) as unknown as SyncClient;
  await a.start();
  await settle();
  return { idb, a };
}

/** "Wren, created again as Ember", as the sheet hands it over. */
const input = (account_id: string): BatchInput => ({
  account_id, remap_id: REMAP, op_ids: Array.from({ length: 12 }, (_, n) => id(0xb00 + n)),
  members: { [WREN]: { name: 'Wren', active: true } }, inside: null, handles: {}, switches: {},
  draft: {
    scope: 'partial', root: null, effective_at: Date.now() - 86_400_000, until_at: null, new_members: [{ id: EMBER, name: 'Ember' }],
    entries: [{ id: ENTRY, from: [WREN], to: [EMBER], mode: 'recreated', past: 'heirs', counts: 'merged', handles: 'keep' }],
  },
  preview: { members: [{ member: WREN, create: [EMBER], archive: [{ member: WREN, ticked: true, beyond_us: false }] }], past_switches: [] },
  answers: { archive: {}, trash: [], groups: [] },
} as unknown as BatchInput);

it('is recorded offline as one save, and goes out when the connection is back', async () => {
  const { idb, a } = await opened();
  a.create('member.create', a.accountScope, WREN, { name: 'Wren' });
  await settle();
  const saves = idb.commits.length;
  const { recordBatch } = await import('../remap');
  const b = recordBatch(input(a.accountId));
  if ('error' in b) throw new Error(b.error);
  expect(b.ops.map((o) => o.kind)).toEqual(['member.create', 'member.archive', 'remap.create']);

  // no welcome yet: this device is on its own
  a.createBatch(b.ops);
  await settle();
  const wrote = idb.commits.slice(saves).filter((c) => c.puts.some((p) => p.store === 'ops'));
  expect(wrote.map((c) => c.puts.filter((p) => p.store === 'ops').map((p) => p.key).sort()), 'one save').toEqual([b.ops.map((o) => o.id).sort()]);
  expect(a.remaps().map((r) => [r.id, r.companions.map((c) => c.kind)])).toEqual([[REMAP, ['member.create', 'member.archive']]]);

  const s = FakeSocket.all.at(-1)!;
  s.frame(welcome('e1', false, [SPACE, a.accountScope]));
  await settle(20);
  for (const op of b.ops) expect(s.raw.some((f) => f.includes(op.id)), op.kind).toBe(true);
});

it('leaves nothing behind when the core refuses one op of it', async () => {
  const { idb, a } = await opened();
  const before = idb.keys('ops');
  const { recordBatch } = await import('../remap');
  const b = recordBatch(input(a.accountId));
  if ('error' in b) throw new Error(b.error);
  // a remap that ends before it starts
  Object.assign(b.ops[2].payload, { until_at: 1 });
  expect(() => a.createBatch(b.ops)).toThrow(/until/);
  await settle();
  expect(idb.keys('ops')).toEqual(before);
  expect(a.remaps()).toEqual([]);
});
