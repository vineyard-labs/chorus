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

  // D-482 (answers Q58): the fenced-out tab's push of held M left before the new tab's hello and
  // reached the server; the new syncing tab cancelled M meanwhile. Once the server's copy reaches it,
  // the cancel is an ordinary delete of M: pushed once, M shown deleted in every tab, and never a
  // second delete — not when the copy comes again, not after a takeover between the cancel and the
  // copy (the intent is saved with the cancel, under the fence).
  for (const takeover of [false, true]) {
    it(`a_cancel_that_raced_a_fenced_out_send_deletes_it_once${takeover ? ' (a takeover between the cancel and the copy)' : ''}`, async () => {
      const { idb } = await seededBrowser();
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
      const mEntity = '0190a000-0000-7000-8000-0000000000f2';
      const m = a.create('message.send', SPACE, mEntity, { channel_id: CHANNEL, text: 'held', authors: [] });
      await settle();
      const pushesOf = (s: FakeSocket, id: string) => s.sent.filter((f) => f.t === 'push' && (f.ops as { id: string }[]).some((o) => o.id === id));
      const first = pushesOf(sa, m)[0] as unknown as { batch: string } | undefined;
      expect(first).toBeDefined();
      sa.frame({ t: 'ack', batch: first!.batch, results: [{ id: m, error: { code: 'slow_mode', message: 'wait', retry: true, retry_after_ms: 20_000 } }] });
      await settle();
      armed = true;
      await vi.advanceTimersByTimeAsync(20_100);
      await settle();
      expect(pause).not.toBeNull();
      const tell = locks.stealQuietly();
      locks.letGo();
      await settle(20);
      const sb = FakeSocket.all.at(-1)!;
      sb.frame(welcome('e1', false));
      await settle();
      const again = pushesOf(sb, m)[0] as unknown as { batch: string } | undefined;
      expect(again).toBeDefined();
      sb.frame({ t: 'ack', batch: again!.batch, results: [{ id: m, error: { code: 'slow_mode', message: 'wait', retry: true, retry_after_ms: 20_000 } }] });
      await settle();
      const copy = { ...(idb.read('ops', m) as Record<string, unknown>), seq: 4, account_id: 'a1', device_id: 'd1', received_at: Date.now(), occurred_at: Date.now() };
      expect(await b.cancelHeld(mEntity)).toBe(true);
      await settle();
      resume();
      tell();
      await settle(20);
      // every socket of this browser from here on: the delete must be on exactly one push, once
      const deletes = () => FakeSocket.all.flatMap((s) => s.sent.filter((f) => f.t === 'push').flatMap((f) => (f.ops as { id: string; kind: string; entity_id: string }[]).filter((o) => o.kind === 'message.delete')));
      let live = sb;
      let syncing = b;
      if (takeover) {
        // B goes (its lock is taken), and A takes over from what is saved: the cancel, with its intent
        locks.steal();
        await settle(20);
        locks.letGo();
        await settle(40);
        live = FakeSocket.all.at(-1)!;
        expect(live).not.toBe(sb);
        expect(live).not.toBe(sa);
        live.frame(welcome('e1', false));
        await settle();
        syncing = a;
      }
      expect(deletes()).toHaveLength(0); // nothing to delete until the server's copy is here
      // the server's copy of M: the fenced-out tab's push got there
      live.frame({ t: 'ops', scope: SPACE, ops: [copy], to: 4 });
      await settle(20);
      const made = deletes();
      expect(made.map((o) => o.entity_id)).toEqual([mEntity]);
      const del = made[0];
      const batch = live.sent.find((f) => f.t === 'push' && (f.ops as { id: string }[]).some((o) => o.id === del.id)) as unknown as { batch: string };
      live.frame({ t: 'ack', batch: batch.batch, results: [{ id: del.id, seq: 5, received_at: Date.now(), occurred_at: Date.now(), account_id: 'a1', device_id: 'd1' }] });
      await settle(20);
      // M shown deleted, in the syncing tab and in the other one
      for (const t of [a, b]) {
        const row = t.projection()?.rows.message?.[mEntity] as { fields?: Record<string, unknown> } | undefined;
        expect(row?.fields?.deleted_at ?? null).not.toBeNull();
      }
      // the copy again, time passing: no second delete
      live.frame({ t: 'ops', scope: SPACE, ops: [copy], to: 5 });
      await settle(20);
      await vi.advanceTimersByTimeAsync(60_000);
      await settle(20);
      expect(new Set(deletes().map((o) => o.id)).size).toBe(1);
      expect(deletes()).toHaveLength(1);
      expect(syncing.syncIssues()).toEqual([]);
    });
  }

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
