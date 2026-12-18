// One consistent head read (SYNC §6.5, CLIENTS §4.3): a tab opening reads the device, the metadata,
// the clock and the snapshot in ONE IndexedDB transaction, and the snapshot it shows at once is
// checked against the commit and metadata read in the same transaction, right before display. What the
// syncing tab commits while the tab opens is heard (never dropped) and applied once it has opened:
// a snapshot the commit made stale is taken off the screen at once (Kimi r11 finding 3). The real
// core, the real persist.ts over a fake IndexedDB, two tabs of one browser (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, CHANNEL, FakeBus, FakeSocket, fromDisk, seededBrowser, settle, SPACE, tab, welcome, type Client, type FakeIdb, type Op, type Req, metaJson, metaOf } from './browser.test.kit';
import type { Snapshot } from './persist';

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

/** Every projection notification, including the message contents visible at that instant. */
function watch(c: Client): string[] {
  const frames: string[] = [];
  const look = () => frames.push(JSON.stringify(c.projection()));
  c.subscribe(look);
  c.subscribeProjection(look);
  return frames;
}

function expectHidden(frames: string[], op: Op): void {
  const { text } = op.payload as { text: string };
  expect(frames.filter((f) => f.includes(op.entity_id!) || f.includes(JSON.stringify(text)))).toEqual([]);
}

const changes = [
  ['a restore demotes another account’s message', () => welcome('e2', true)],
  ['the account loses the space', () => welcome('e1', false, [])],
] as const;

/** A syncing tab A with a snapshot saved that shows M3 (another account's). */
async function syncingWithSnapshot(): Promise<{ idb: FakeIdb; m3: Op; sa: FakeSocket; snapshot: Snapshot & { commit: number } }> {
  const { idb, m } = await seededBrowser();
  const a = await tab('A', idb);
  await a.start();
  await settle();
  const sa = FakeSocket.all[0];
  sa.frame(welcome('e1', false));
  await settle();
  await vi.advanceTimersByTimeAsync(11_000); // the snapshot is written
  await settle();
  const snapshot = idb.read('kv', 'snapshot') as Snapshot & { commit: number };
  expect(snapshot).toBeDefined();
  expect(snapshot.commit).toBe(idb.read('kv', 'commit'));
  expect(messages(a)).toContain(m[2].entity_id);
  return { idb, m3: m[2], sa, snapshot };
}

/** A same-space re-pull whose digest includes M1 and M2, but whose visible history now omits M3. */
async function repairHistory(idb: FakeIdb, sa: FakeSocket, m3: Op): Promise<void> {
  const { WebReplica } = await import('../core/pkg/chorus_wasm.js');
  const kept = idb.keys('ops').filter((id) => id !== m3.id).map((id) => idb.read('ops', id));
  const server = WebReplica.restoreRecords('repair-test', 1, metaJson(idb), JSON.stringify(kept), '');
  const hello = JSON.parse(server.connect(JSON.stringify({ wall: Date.now() }), ''));
  server.free();
  const caught = { t: 'caught', scope: SPACE, to: m3.seq, digest: hello.digests[SPACE] };
  sa.frame(caught);
  await settle();
  expect(sa.sent).toContainEqual({ t: 'pull', scope: SPACE, after: 0 });
  sa.frame({ t: 'ops', scope: SPACE, to: m3.seq, ops: kept });
  sa.frame(caught);
  await settle();
}

describe('a tab opening while the syncing tab commits (finding 3)', () => {
  it.each(changes)('a syncing tab publishes its new grant only with refreshed messages: %s', async (_what, change) => {
    const { idb, m } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const socket = FakeSocket.all[0];
    socket.frame(welcome('e1', false));
    await settle();
    expect(messages(a)).toContain(m[2].entity_id);
    const frames: string[] = [];
    a.subscribe(() => {
      if (a.capabilityState.writable) frames.push(JSON.stringify(a.projection()));
    });
    frames.length = 0;
    socket.frame(change());
    await settle(20);
    expect(frames.length).toBeGreaterThan(0);
    expectHidden(frames, m[2]);
  });

  it.each(changes)('cold_start_does_not_show_snapshot_when_restore_or_scope_changes_after_head_read: %s', async (_what, change) => {
    const { idb, m3, sa } = await syncingWithSnapshot();
    // B opens; its head read is slow (the result comes late), and A commits the change meanwhile
    let first = true;
    const release = idb.gate((r: Req) => r.tab === 'B' && r.kind === 'get' && r.key === 'device' && first && !(first = false));
    const b = await tab('B', idb);
    const frames = watch(b);
    void b.start();
    await settle();
    sa.frame(change());
    await settle(20);
    release();
    await settle(30);
    expectHidden(frames, m3);
    expect(frames.length).toBeGreaterThan(0);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });

  it.each(changes)('a snapshot shown while the ops load is taken back when a commit makes it stale: %s', async (_what, change) => {
    const { idb, m3, sa } = await syncingWithSnapshot();
    // B opens from the snapshot (still right when it is shown); its op slices load slowly
    const release = idb.gate((r: Req) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
    const b = await tab('B', idb);
    const frames = watch(b);
    void b.start();
    await settle();
    expect(messages(b)).toContain(m3.entity_id);
    // A commits the change while B reads its ops
    frames.length = 0;
    sa.frame(change());
    await settle(20);
    expect(messages(b)).not.toContain(m3.entity_id);
    release();
    await settle(30);
    // no frame after the commit shows M3: not while the ops load, nor once they are in and adopted
    expectHidden(frames, m3);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });

  it('a cold start skips a snapshot from before a same-space history repair', async () => {
    const { idb, m3, sa, snapshot } = await syncingWithSnapshot();
    await repairHistory(idb, sa, m3);
    expect(idb.read('ops', m3.id)).toBeUndefined();
    expect(idb.read('kv', 'commit')).toBeGreaterThan(snapshot.commit);
    expect(idb.read('kv', 'snapshot')).toEqual(snapshot);
    expect(metaOf(idb)).toMatchObject({ scopes: [SPACE] });

    const release = idb.gate((r) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
    const b = await tab('B', idb);
    const frames = watch(b);
    const opened = b.start();
    await settle();
    expect(b.projection()).toBeNull();
    expectHidden(frames, m3);
    release();
    await opened;
    await settle();
    expect(frames.length).toBeGreaterThan(0);
    expectHidden(frames, m3);
    expect(messages(b)).toHaveLength(2);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });

  it('unlocked tabs read durable ops and never publish a snapshot of a stale replica', async () => {
    const { idb, m3, snapshot } = await syncingWithSnapshot();
    vi.stubGlobal('navigator', { onLine: true });

    const release = idb.gate((r) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
    const b = await tab('B', idb);
    const opened = b.start();
    await settle();
    expect(idb.read('kv', 'commit')).toBe(snapshot.commit);
    expect(b.projection()).toBeNull(); // even a matching cache needs single-writer mode
    release();
    await opened;
    await settle();
    const sb = FakeSocket.all.at(-1)!;
    sb.frame(welcome('e1', false));
    await settle();
    expect(messages(b)).toContain(m3.entity_id);

    const c = await tab('C', idb);
    await c.start();
    await settle();
    const sc = FakeSocket.all.at(-1)!;
    expect(sc).not.toBe(sb);
    sc.frame(welcome('e1', false));
    await settle();
    await repairHistory(idb, sc, m3);
    expect(idb.read('ops', m3.id)).toBeUndefined();
    expect(messages(b)).toContain(m3.entity_id); // the unlocked tab still has its own replica

    const before = idb.read('kv', 'commit') as number;
    const newMessage = '0190a000-0000-7000-8000-0000000000e8';
    b.create('message.send', SPACE, newMessage, { channel_id: CHANNEL, text: 'new', authors: [] });
    await settle();
    expect(idb.read('kv', 'commit')).toBeGreaterThan(before);
    await vi.advanceTimersByTimeAsync(11_000);
    await settle();
    expect(idb.read('kv', 'snapshot')).toEqual(snapshot);

    const d = await tab('D', idb);
    const frames = watch(d);
    await d.start();
    await settle();
    expectHidden(frames, m3);
    expect(messages(d)).toContain(newMessage);
    expect(messages(d)).toEqual((await fromDisk(idb)).messages);
  });

  it('keeps the previous snapshot when the repair save fails', async () => {
    const { idb, m3, sa, snapshot } = await syncingWithSnapshot();
    const allowSave = idb.fail((r) => r.tab === 'A' && r.kind === 'delete' && r.store === 'ops' && r.key === m3.id);
    await repairHistory(idb, sa, m3);
    expect(idb.read('ops', m3.id)).toBeDefined();
    const commit = idb.read('kv', 'commit');

    await vi.advanceTimersByTimeAsync(11_000);
    await settle();
    expect(idb.read('kv', 'commit')).toBe(commit);
    expect(idb.read('kv', 'snapshot')).toEqual(snapshot);
    allowSave();
  });

  it('withdraws the snapshot on screen when a repair notification arrives after cache replacement', async () => {
    const { idb, m3, sa, snapshot } = await syncingWithSnapshot();
    const release = idb.gate((r) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
    const b = await tab('B', idb);
    const frames = watch(b);
    await b.start();
    expect(messages(b)).toContain(m3.entity_id);
    expect(frames.some((f) => f.includes(m3.entity_id!))).toBe(true);

    // Deliver the real commit notifications only after A has installed a newer snapshot.
    const bus = FakeBus.all.at(-1)!;
    const receive = bus.onmessage!;
    const delayed: { data: unknown }[] = [];
    bus.onmessage = (event) => {
      if ((event.data as { t: string }).t === 'changed') delayed.push(event);
      else receive(event);
    };
    await repairHistory(idb, sa, m3);
    expect(idb.read('ops', m3.id)).toBeUndefined();
    await vi.advanceTimersByTimeAsync(11_000);
    await settle();
    const replacement = idb.read('kv', 'snapshot') as Snapshot;
    expect(replacement.commit).toBeGreaterThan(snapshot.commit);
    expect(replacement.commit).toBe(idb.read('kv', 'commit'));
    expect(replacement.shown).toBe(snapshot.shown);
    expectHidden([replacement.projection], m3);
    expect(messages(b)).toContain(m3.entity_id);

    frames.length = 0;
    expect(delayed.map((event) => event.data)).toContainEqual({ t: 'changed', commit: replacement.commit });
    bus.onmessage = receive;
    for (const event of delayed) receive(event);
    // The notification already proves this snapshot is stale. Withdrawal must be synchronous.
    expect(b.projection()).toBeNull();
    expect(frames.length).toBeGreaterThan(0);
    expectHidden(frames, m3);
    release();
    await settle(30);
    expectHidden(frames, m3);
    expect(messages(b)).toHaveLength(2);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });
});
