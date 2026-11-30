// Fencing (SYNC §6.5, CLIENTS §4.1): the syncing tab is whoever holds the CURRENT lock generation,
// a counter in IndexedDB. A tab granted the Web Lock raises it before it reads anything; every write
// it makes to the shared state checks it first and aborts if it moved; the socket opens and pushes
// leave only after such a check. A tab the lock was taken from therefore cannot write or send,
// whatever its awaits were doing when it lost the lock (Kimi r8–r10 findings 1 and 2). The real core,
// the real persist.ts over a fake IndexedDB, two tabs of one browser (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, CHANNEL, device, FakeSocket, persistOf, seededBrowser, settle, sharedWrites, SPACE, tab, welcome, type FakeLocks, type Req } from './browser.test.kit';
import { ONE_TAB_TEXT } from '../notices';

let locks: FakeLocks;
beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  locks = browser();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

describe('a tab whose lock is taken while it opens never syncs (finding 1)', () => {
  it.each([
    ['the head read', (r: Req) => r.tab === 'A' && r.kind === 'get' && r.store === 'kv' && r.key === 'meta'],
    ['an op slice', (r: Req) => r.tab === 'A' && r.kind === 'getAll' && r.store === 'ops'],
  ])('startup_lock_steal_before_open_completes_never_leads: paused in %s', async (_what, paused) => {
    const { idb } = await seededBrowser();
    const release = idb.gate(paused);
    const a = await tab('A', idb);
    void a.start(); // the lock comes at once; the read is held back
    await settle();
    // B opens meanwhile and waits for the lock
    const b = await tab('B', idb);
    await b.start();
    await settle();
    expect(FakeSocket.all).toHaveLength(0);
    // the browser takes the lock from A while A is still opening; then it comes to B
    locks.steal();
    await settle();
    locks.letGo();
    await settle();
    expect(FakeSocket.all).toHaveLength(1); // B's
    const sb = FakeSocket.all[0];
    expect(sb.sent[0]?.t).toBe('hello');
    // A's read comes back now, and A finishes opening
    release();
    await settle(20);
    await vi.advanceTimersByTimeAsync(30_000); // its reconnect timer, had it one
    await settle();
    expect(FakeSocket.all).toHaveLength(1); // A opened no socket
    expect(sharedWrites(idb, 'A')).toEqual([]); // and wrote no metadata, clock, snapshot or removal
    expect(FakeSocket.all.flatMap((s) => s.sent.filter((f) => f.t === 'hello'))).toHaveLength(1); // only B's hello
    expect(b.status).not.toBe('signed-out');
  });
});

describe('a cancellation asked of a tab that loses the lock mid-save (finding 2)', () => {
  it('lock_steal_during_cancel_save_does_not_ack_or_resend', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const b = await tab('B', idb);
    await b.start();
    await settle();
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e1', false));
    await settle();
    // the person writes M in A; the server asks for it again in 30 s (slow mode): it is held
    const mEntity = '0190a000-0000-7000-8000-0000000000f1';
    const m = a.create('message.send', SPACE, mEntity, { channel_id: CHANNEL, text: 'held', authors: [] });
    await settle();
    const push = sa.sent.find((f) => f.t === 'push' && (f.ops as { id: string }[]).some((o) => o.id === m)) as { batch: string } | undefined;
    expect(push).toBeDefined();
    sa.frame({ t: 'ack', batch: push!.batch, results: [{ id: m, error: { code: 'slow_mode', message: 'wait', retry: true, retry_after_ms: 30_000 } }] });
    await settle();
    expect(Object.keys(a.heldUntil)).toEqual([mEntity]);
    // A's next save is slow: it holds the disk
    const n = '0190a000-0000-7000-8000-0000000000f2';
    const release = idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops' && typeof r.key === 'string' && r.key !== m && idb.read('ops', r.key) === undefined);
    a.create('message.send', SPACE, n, { channel_id: CHANNEL, text: 'slow', authors: [] });
    await settle();
    // B asks A to cancel M; A does it in memory and queues the save behind the slow one
    let answer: 'ok' | 'no' | Error | null = null;
    b.cancelHeld(mEntity).then((ok) => { answer = ok ? 'ok' : 'no'; }, (e: Error) => { answer = e; });
    await settle();
    // the browser takes A's lock and gives it to B; then A's slow save lands
    locks.steal();
    await settle();
    locks.letGo();
    await settle();
    release();
    await settle(30);
    await vi.advanceTimersByTimeAsync(6_000); // past the time a follower waits for an answer
    await settle();
    // not acknowledged: B was refused with the one-tab text
    expect(answer).toBeInstanceOf(Error);
    expect((answer as unknown as Error).message).toBe(ONE_TAB_TEXT);
    // nothing of the cancellation reached the disk, so M is still presented as held, not cancelled
    const meta = idb.read('kv', 'meta') as { dropped?: string[] };
    expect(meta.dropped ?? []).not.toContain(m);
    expect(idb.read('ops', m)).toBeDefined();
    expect(Object.keys(b.heldUntil)).toEqual([mEntity]);
    // and B, syncing now, never sends a cancellation it acknowledged: there was none
    const sb = FakeSocket.all.at(-1)!;
    expect(sb).not.toBe(sa);
  });
});

describe('a fence that survives a wipe (r11 finding 4)', () => {
  it('wipe_then_reenrol_does_not_admit_old_fenced_save', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    FakeSocket.all[0].frame(welcome('e1', false));
    await settle();
    // A's save of X is slow (its transaction stays open); A's save of Y waits behind it
    const x = '0190a000-0000-7000-8000-0000000000f4';
    const release = idb.gate((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops' && idb.read('ops', r.key as string) === undefined);
    a.create('message.send', SPACE, x, { channel_id: CHANNEL, text: 'x', authors: [] });
    await settle();
    const y = a.create('message.send', SPACE, '0190a000-0000-7000-8000-0000000000f5', { channel_id: CHANNEL, text: 'old account', authors: [] });
    await settle();
    // the lock goes; another tab erases the signed-out copy; a new account enrols and its first
    // tab claims the lock — all of it queued behind A's slow save
    locks.stealQuietly();
    locks.letGo();
    const w = await persistOf('W', idb);
    void w.wipe();
    await settle();
    void w.enrolling().then((fence) => w.saveDevice({ ...device, device_id: 'd9', short_id: '0b', account_id: 'a9', session: 's9', keys: {} as CryptoKeyPair }, fence));
    await settle();
    const c = await tab('C', idb);
    void c.start();
    await settle();
    // A's slow save lands, then its queued one runs
    release();
    await settle(40);
    expect(idb.keys('ops')).not.toContain(y); // nothing of the old account in the new store
    const meta = idb.read('kv', 'meta') as { account?: string; local_order?: string[] } | undefined;
    expect(meta?.account).not.toBe('a1');
    expect(meta?.local_order ?? []).not.toContain(y);
    expect((idb.read('kv', 'device') as { account_id: string }).account_id).toBe('a9');
  });
});
