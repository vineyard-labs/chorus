// Every socket write goes through one fenced send (SYNC §6.5, CLIENTS §4.1, D-481): nothing is sent
// after a failed save, and the generation is checked again immediately before each write, so a tab
// that lost the lock after its save committed does not push what the new syncing tab has since
// cancelled (Kimi r11 finding 2). The server refuses an older generation too (sync_e2e). The real
// core, the real persist.ts over a fake IndexedDB, two tabs of one browser (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, CHANNEL, FakeSocket, seededBrowser, settle, SPACE, tab, welcome, type FakeLocks } from './browser.test.kit';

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

describe('a send after its save committed, checked again just before the socket (r11 finding 2)', () => {
  it('lock_steal_after_commit_before_send_does_not_push_cancelled_op', async () => {
    const { idb } = await seededBrowser();
    // A's continuation after a committed save can be held back (`afterSave`): the gap between
    // `tx.done` and the socket write
    let pause: Promise<void> | null = null;
    let resume = () => {};
    let armed = false;
    const a = await tab('A', idb, { afterSave: () => { if (armed) { armed = false; pause = new Promise((r) => { resume = r; }); return pause; } } });
    await a.start();
    await settle();
    const b = await tab('B', idb);
    await b.start();
    await settle();
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e1', false));
    await settle();
    // the person writes M in A; slow mode holds it for 20 s
    const mEntity = '0190a000-0000-7000-8000-0000000000f1';
    const m = a.create('message.send', SPACE, mEntity, { channel_id: CHANNEL, text: 'held', authors: [] });
    await settle();
    const pushes = (s: FakeSocket) => s.sent.filter((f) => f.t === 'push' && (f.ops as { id: string }[]).some((o) => o.id === m));
    const first = pushes(sa)[0] as unknown as { batch: string } | undefined;
    expect(first).toBeDefined();
    sa.frame({ t: 'ack', batch: first!.batch, results: [{ id: m, error: { code: 'slow_mode', message: 'wait', retry: true, retry_after_ms: 20_000 } }] });
    await settle();
    expect(Object.keys(a.heldUntil)).toEqual([mEntity]);
    // the wait is over: A saves the push of M, the save commits, and A is held right after it
    armed = true;
    await vi.advanceTimersByTimeAsync(20_100);
    await settle();
    expect(pause).not.toBeNull();
    // meanwhile the browser gives the lock to B, which A does not hear of yet
    const tell = locks.stealQuietly();
    locks.letGo();
    await settle(20);
    const sb = FakeSocket.all.at(-1)!;
    expect(sb).not.toBe(sa);
    sb.frame(welcome('e1', false));
    await settle();
    // B, syncing now, sends M; the server holds it; the person cancels it in B
    const again = pushes(sb)[0] as unknown as { batch: string } | undefined;
    expect(again).toBeDefined();
    sb.frame({ t: 'ack', batch: again!.batch, results: [{ id: m, error: { code: 'slow_mode', message: 'wait', retry: true, retry_after_ms: 20_000 } }] });
    await settle();
    expect(await b.cancelHeld(mEntity)).toBe(true);
    await settle();
    // A goes on from where its save committed: it must not put M on its socket
    resume();
    await settle(20);
    expect(pushes(sa)).toHaveLength(1); // only the first, before the server held it
    tell();
    await settle();
    expect(pushes(sa)).toHaveLength(1);
  });

  it('a save that fails sends nothing: no frame without a committed save', async () => {
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e1', false));
    await settle();
    const full = idb.fail((r) => r.tab === 'A' && r.kind === 'put' && r.store === 'ops');
    const m = a.create('message.send', SPACE, '0190a000-0000-7000-8000-0000000000f3', { channel_id: CHANNEL, text: 'full disk', authors: [] });
    await settle(20);
    expect(idb.read('ops', m)).toBeUndefined();
    expect(sa.pushed()).not.toContain(m);
    // the disk has room again: the retry saves M, then sends it
    full();
    await vi.advanceTimersByTimeAsync(15_100);
    await settle(20);
    expect(idb.read('ops', m)).toBeDefined();
    expect(sa.pushed()).toContain(m);
  });
});
