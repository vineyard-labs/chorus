// The connection lifecycle (D-148, D-152, D-153): the heartbeat, the signed-out state and the
// erasure of the copy it keeps, through SyncClient with a fake socket, replica and storage, and
// the pure schedule behind them.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '../http';
import { heartbeat, PING_AFTER_MS, PONG_GRACE_MS, signedOutBy, wipeIn } from './lifecycle';
import type { DeviceRecord } from './persist';

const renew = vi.fn();
let base = 'http://chorus.test/api/v1';
let generation = 0;
vi.mock('./device', () => ({ renew: (...a: unknown[]) => renew(...a), apiBase: () => base }));
const device = { device_id: 'd1', short_id: '0a', account_id: 'a1', is_admin: false, session: 's1', expires_at: 0, keys: {} } as unknown as DeviceRecord;
/** what IndexedDB holds */
const disk: { device: DeviceRecord | null } = { device };
const erase = vi.fn(async () => { disk.device = null; });
vi.mock('./erase', () => ({ eraseKeptCopy: () => erase(), erasedHere: () => false, forgetErased() {}, forgetTab() {} }));
// the real pure helpers (the packet reader, the row checks); every IndexedDB function is faked below
vi.mock('./persist', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./persist')>()),
  loadHead: async () => ({ device: disk.device, meta: null, hlc: '', snapshot: null, commit: 0 }),
  loadCommit: async () => 0,
  onBehalf: () => ({ owner: 'device', store: '' }),
  saveDevice: async (d: DeviceRecord) => { disk.device = d; },
  loadOps: async () => [],
  save: async () => {},
  saveSnapshot: async () => {},
  mergeJournal: () => [],
  claimGeneration: async () => ({ gen: ++generation, token: `t${generation}` }),
  fenceHolds: async () => true,
  FenceLost: class FenceLost extends Error {},
  onStorageWait: () => () => {},
}));
vi.mock('./uploads', () => ({ flushUploads: async () => {}, stageBlob: async () => {} }));
vi.mock('./blobs', () => ({ keepStorage: async () => {}, loadBlob: async () => null }));
vi.mock('./keep', () => ({ keepEverything: async () => false, fillFiles: async () => {} }));
vi.mock('./snapshot', () => ({ readSnapshot: () => null }));
const sessions: string[] = [];
/** what the replica had been told when each hello was made */
const caps: string[] = [];
let stated = '';
vi.mock('../core/pkg/chorus_wasm.js', () => ({
  newId: () => 'id',
  frameKind: (text: string) => String((JSON.parse(text) as { t: unknown }).t),
  WebReplica: {
    begin: () => ({
      addRecords() {}, indexStep: () => true, adopt: () => true, setWindow() {}, setFence() {}, setCaps: (caps: string) => { stated = caps; }, disconnect() {},
      connect: (_clock: string, session: string) => { sessions.push(session); caps.push(stated); return '{"t":"hello"}'; },
      onFrameRecords: (text: string) => {
        // Same typed-frame refusal the real core has for malformed enabled_caps (D-536).
        const f = JSON.parse(text) as { t?: string; enabled_caps?: unknown };
        if (f.t === 'welcome' && 'enabled_caps' in f) {
          const value = f.enabled_caps;
          if (!Array.isArray(value) || !value.every((c) => typeof c === 'string')) throw new Error('malformed enabled_caps');
        }
        return '[]';
      }, held: () => '[]', restoringBlobs: () => '[]', takeRecordChanges: () => '{"v":2,"ops":[],"removed":[],"hlc_last":"","local_ids":[]}',
      projection: () => '{"rows":{},"sets":{},"fronts":{},"opaque":0}', projectionDelta: () => '{"full":true}', projectionDigest: () => '', shownKey: () => '', lostChats: () => '{}',
    }),
  },
}));

class FakeSocket {
  static OPEN = 1;
  static all: FakeSocket[] = [];
  readyState = 0;
  sent: { t: string }[] = [];
  closed = false;
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() { FakeSocket.all.push(this); }
  send(s: string) { this.sent.push(JSON.parse(s)); }
  close() { this.closed = true; this.readyState = 3; }
  /** the server's side */
  accept() { this.readyState = 1; this.onopen?.(); }
  frame(f: object) { this.onmessage?.({ data: JSON.stringify(f) }); }
  drop() { this.readyState = 3; this.onclose?.(); }
  pings() { return this.sent.filter((f) => f.t === 'ping').length; }
}

class FakeChannel {
  static all: FakeChannel[] = [];
  onmessage: ((e: { data: unknown }) => void) | null = null;
  sent: Record<string, unknown>[] = [];
  constructor() { FakeChannel.all.push(this); }
  postMessage(data: unknown) { this.sent.push(data as Record<string, unknown>); }
  close() {}
  /** Test-driven delivery: BroadcastChannel has no cross-sender order, so tests deliver explicitly. */
  receive(data: unknown) { this.onmessage?.({ data }); }
}
/** A Web Locks stand-in: an open slot grants ifAvailable requests; queued requests stay pending. */
function fakeLocks(open: boolean) {
  return {
    request(_name: string, optsOrCb: unknown, maybeCb?: unknown) {
      const callback = (typeof optsOrCb === 'function' ? optsOrCb : maybeCb) as (lock: object | null) => unknown;
      const ifAvailable = typeof optsOrCb === 'object' && optsOrCb !== null && 'ifAvailable' in optsOrCb;
      if (!ifAvailable) return new Promise(() => {});
      if (!open) return Promise.resolve().then(() => callback(null));
      return Promise.resolve().then(() => callback({ name: 'chorus-sync' }));
    },
  };
}
function busOf(c: unknown): FakeChannel { return (c as { bus: FakeChannel }).bus; }

const listeners: Record<string, () => void> = {};
let reloads = 0;
const { SyncClient } = await import('./client');
const last = () => FakeSocket.all[FakeSocket.all.length - 1];
const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);

async function live(serverAhead = 0, welcome: Record<string, unknown> = {}) {
  const c = new SyncClient();
  await c.start();
  await tick(0);
  last().accept();
  last().frame({ t: 'welcome', server_time: Date.now() + serverAhead, account_id: 'a1', reconcile: false, ...welcome });
  expect(c.status).toBe('live');
  return c;
}

it('says in its hello which screens this build has (IDENTITY §11.2)', async () => {
  await live();
  expect(caps.at(-1)).toBe('["ident1","ident2","ident3","ident4","ident4m","access1"]');
});

describe('welcome capability acknowledgement (D-536, SYNC §6.2)', () => {
  const modern = { enabled_caps: ['ident2', 'ident4', 'seal1'] };

  it('leaves gated writers off for an older writable welcome without enabled_caps', async () => {
    const c = await live();
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.acknowledges('ident2')).toBe(false);
    expect(c.capabilityState.writable).toBe(true);
    expect(c.mayWriteCapability('ident2')).toBe(false);
  });

  it('enables only exact acknowledged names for this account and server', async () => {
    const c = await live(0, modern);
    expect(c.enabledCaps).toEqual(['ident2', 'ident4', 'seal1']);
    expect(c.acknowledges('ident4')).toBe(true);
    expect(c.acknowledges('ident2')).toBe(true);
    expect(c.acknowledges('ident4m')).toBe(false);
    expect(c.acknowledges('Ident4')).toBe(false);
    expect(c.mayWriteCapability('ident4')).toBe(true);
    expect(c.mayWriteCapability('ident2')).toBe(true);
  });

  it('does not infer ident4 from another capability set or a writable welcome', async () => {
    const c = await live(0, { enabled_caps: ['ident2', 'seal1'] });
    expect(c.enabledCaps).toEqual(['ident2', 'seal1']);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.mayWriteCapability('ident4')).toBe(false);
  });

  it('drops the previous grant when the current socket presents a welcome the core refuses', async () => {
    const c = await live(0, modern);
    expect(c.acknowledges('ident4')).toBe(true);
    last().drop();
    expect(c.status).toBe('offline');
    expect(c.acknowledges('ident4')).toBe(true); // documented offline retention for the same account/server
    await tick(1500);
    last().accept();
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false, enabled_caps: ['ident4', 4] });
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.mayWriteCapability('ident4')).toBe(false);
    expect(c.status).toBe('offline');
  });

  it('fails closed on a non-array enabled_caps and on a malformed welcome', async () => {
    const c = await live(0, modern);
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false, enabled_caps: 'ident4' });
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.status).toBe('offline');
  });

  it('separates the server acknowledgement from writable state for suspended and upgrade_required', async () => {
    for (const reason of ['suspended', 'upgrade_required']) {
      const c = await live(0, { enabled_caps: ['ident2', 'ident4'], read_only: reason });
      expect(c.enabledCaps).toEqual(['ident2', 'ident4']);
      expect(c.acknowledges('ident4')).toBe(true);
      expect(c.capabilityState.writable).toBe(false);
      expect(c.capabilityState.readOnly).toBe(reason);
      expect(c.mayWriteCapability('ident2')).toBe(false);
      expect(c.mayWriteCapability('ident4')).toBe(false);
    }
    const c = await live(0, modern);
    expect(c.capabilityState.readOnly).toBeNull();
    expect(c.mayWriteCapability('ident2')).toBe(true);
    expect(c.mayWriteCapability('ident4')).toBe(true);
    let changes = 0;
    c.subscribe(() => changes++);
    last().frame({
      t: 'welcome',
      server_time: Date.now(),
      account_id: 'a1',
      reconcile: false,
      enabled_caps: ['ident2', 'ident4', 'seal1'],
      read_only: 'suspended',
    });
    expect(c.acknowledges('ident4')).toBe(true);
    expect(c.capabilityState.readOnly).toBe('suspended');
    expect(c.mayWriteCapability('ident2')).toBe(false);
    expect(changes).toBeGreaterThan(0);
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false, enabled_caps: ['ident2', 'ident4', 'seal1'] });
    expect(c.capabilityState.readOnly).toBeNull();
    expect(c.mayWriteCapability('ident2')).toBe(true);
  });

  it('does not grant from a welcome naming another account', async () => {
    const c = await live(0, { account_id: 'a2', enabled_caps: ['ident2', 'ident4', 'seal1'] });
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.capabilityState.writable).toBe(false);
  });

  it('keeps the grant offline for the same account and server; a later welcome without it clears it', async () => {
    const c = await live(0, modern);
    expect(c.acknowledges('ident4')).toBe(true);
    expect(c.mayWriteCapability('ident2')).toBe(true);
    last().drop();
    expect(c.status).toBe('offline');
    expect(c.acknowledges('ident4')).toBe(true);
    expect(c.mayWriteCapability('ident2')).toBe(true);
    await tick(1500);
    last().accept();
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false });
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.mayWriteCapability('ident2')).toBe(false);
  });

  it('never carries a grant across an account or server change', async () => {
    const c = await live(0, modern);
    expect(c.acknowledges('ident4')).toBe(true);
    const first = c.device!;
    c.device = { ...first, account_id: 'a2' } as DeviceRecord;
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.mayWriteCapability('ident2')).toBe(false);
    base = 'http://other.test/api/v1';
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
  });

  it('clears the grant on sign-out', async () => {
    renew.mockRejectedValue(new ApiError(403, 'forbidden', 'unknown or revoked device'));
    const c = await live(0, modern);
    expect(c.acknowledges('ident4')).toBe(true);
    last().frame({ t: 'error', code: 'unauthenticated', message: 'this device was signed out' });
    await tick(0);
    expect(c.status).toBe('signed-out');
    expect(c.enabledCaps).toEqual([]);
    expect(c.acknowledges('ident4')).toBe(false);
    expect(c.mayWriteCapability('ident2')).toBe(false);
  });

  it('copies capabilityState in subscribe for reactive editor gating', async () => {
    const c = await live();
    let snapshot = c.capabilityState;
    const stop = c.subscribe(() => { snapshot = c.capabilityState; });
    expect(snapshot.mayWrite('ident2')).toBe(false);
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false, enabled_caps: ['ident2', 'ident4'] });
    expect(snapshot.acknowledges('ident4')).toBe(true);
    expect(snapshot.mayWrite('ident2')).toBe(true);
    expect(snapshot.mayWrite('ident4')).toBe(true);
    expect(snapshot.statedCaps).toEqual(['ident1', 'ident2', 'ident3', 'ident4', 'ident4m', 'access1']);
    stop();
  });

  it('clears the grant when a former leader follows a new empty welcome (leader handoff)', async () => {
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    FakeChannel.all = [];
    // Follower B holds a stale grant from old leader A (generation 1).
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(false) });
    const b = new SyncClient();
    await b.start();
    await tick(0);
    const bBus = busOf(b);
    bBus.receive({ t: 'caps', gen: 1, server: 'http://chorus.test/api/v1', account: 'a1', caps: ['ident2', 'ident4'], readOnly: null });
    expect(b.acknowledges('ident4')).toBe(true);
    // New leader C starts with no local grant and accepts an old-server welcome without enabled_caps.
    generation = 1; // C's lock claim raises generation 2
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(true) });
    FakeSocket.all = [];
    const c = await live();
    expect(c.acknowledges('ident4')).toBe(false);
    const lastCaps = busOf(c).sent.filter((m) => m.t === 'caps').at(-1);
    expect(lastCaps).toMatchObject({ gen: 2, server: 'http://chorus.test/api/v1', account: 'a1', caps: [], readOnly: null });
    bBus.receive(lastCaps);
    expect(b.acknowledges('ident4')).toBe(false);
    expect(b.enabledCaps).toEqual([]);
  });

  // D-556 (f): the server names ident3 to every connection, but takes a plan only after the turn-on, which the tab
  // that syncs writes, and only if it stated ident3 itself.
  it('makes no plan while an older version syncs for this tab', async () => {
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    FakeChannel.all = [];
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(false) });
    const b = new SyncClient();
    await b.start();
    await tick(0);
    let changes = 0;
    b.subscribe(() => changes++);
    const older = { t: 'caps', gen: 1, server: 'http://chorus.test/api/v1', account: 'a1', caps: ['ident2', 'ident3', 'ident4'], readOnly: null };
    busOf(b).receive(older);
    expect(b.acknowledges('ident3')).toBe(true);
    expect(['ident2', 'ident3', 'ident4'].map((c) => b.mayWriteCapability(c))).toEqual([true, false, true]);
    // this version takes over the syncing, in another tab
    generation = 1;
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(true) });
    FakeSocket.all = [];
    const c = await live(0, { ...modern, enabled_caps: older.caps });
    expect(c.mayWriteCapability('ident3')).toBe(true);
    changes = 0;
    busOf(b).receive(busOf(c).sent.filter((m) => m.t === 'caps').at(-1));
    expect(b.mayWriteCapability('ident3')).toBe(true);
    expect(changes, 'the screens hear of it').toBe(1);
  });

  it('ignores a delayed old-leader grant after a newer empty generation', async () => {
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    FakeChannel.all = [];
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(false) });
    const b = new SyncClient();
    await b.start();
    await tick(0);
    const bBus = busOf(b);
    const oldGrant = { t: 'caps', gen: 1, server: 'http://chorus.test/api/v1', account: 'a1', caps: ['ident2', 'ident4'], readOnly: null };
    bBus.receive(oldGrant);
    expect(b.acknowledges('ident4')).toBe(true);
    bBus.receive({ t: 'caps', gen: 2, server: '', account: '', caps: [], readOnly: null });
    expect(b.acknowledges('ident4')).toBe(false);
    bBus.receive(oldGrant); // delayed old leader frame must not overwrite the higher generation
    expect(b.acknowledges('ident4')).toBe(false);
    expect(b.enabledCaps).toEqual([]);
  });

  it('notifies a follower subscriber on a capability bus message and ignores repeats', async () => {
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    FakeChannel.all = [];
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(false) });
    const b = new SyncClient();
    await b.start();
    await tick(0);
    let changes = 0;
    b.subscribe(() => changes++);
    const bBus = busOf(b);
    const msg = { t: 'caps', gen: 3, server: 'http://chorus.test/api/v1', account: 'a1', caps: ['ident2'], readOnly: null };
    bBus.receive(msg);
    expect(b.acknowledges('ident2')).toBe(true);
    expect(changes).toBe(1);
    bBus.receive(msg);
    expect(changes).toBe(1);
  });

  it('broadcasts invalidation to followers before core validation of a malformed welcome', async () => {
    vi.stubGlobal('BroadcastChannel', FakeChannel);
    FakeChannel.all = [];
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(false) });
    const b = new SyncClient();
    await b.start();
    await tick(0);
    const bBus = busOf(b);
    bBus.receive({ t: 'caps', gen: 1, server: 'http://chorus.test/api/v1', account: 'a1', caps: ['ident2', 'ident4'], readOnly: null });
    expect(b.acknowledges('ident4')).toBe(true);
    generation = 1;
    vi.stubGlobal('navigator', { onLine: true, locks: fakeLocks(true) });
    FakeSocket.all = [];
    const c = await live(0, modern);
    for (const m of busOf(c).sent.filter((x) => x.t === 'caps')) bBus.receive(m);
    expect(b.acknowledges('ident2')).toBe(true);
    const sentBefore = busOf(c).sent.length;
    last().frame({ t: 'welcome', server_time: Date.now(), account_id: 'a1', reconcile: false, enabled_caps: ['ident4', 4] });
    const invalidation = busOf(c).sent.slice(sentBefore).filter((m) => m.t === 'caps');
    expect(invalidation.length).toBeGreaterThan(0);
    expect(invalidation[0]).toMatchObject({ gen: 2, server: '', account: '', caps: [] });
    for (const m of invalidation) bBus.receive(m);
    expect(b.acknowledges('ident2')).toBe(false);
    expect(c.acknowledges('ident4')).toBe(false);
  });
});

beforeEach(() => {
  vi.useFakeTimers();
  base = 'http://chorus.test/api/v1';
  generation = 0;
  FakeChannel.all = [];
  FakeSocket.all = [];
  sessions.length = 0;
  renew.mockReset();
  erase.mockClear();
  disk.device = device;
  reloads = 0;
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('BroadcastChannel', undefined);
  vi.stubGlobal('navigator', { onLine: true });
  vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', reload: () => { reloads++; } });
  vi.stubGlobal('localStorage', { getItem: () => null, setItem() {}, removeItem() {} });
  vi.stubGlobal('addEventListener', (type: string, fn: () => void) => { listeners[type] = fn; });
  vi.stubGlobal('document', { hidden: false, addEventListener: (type: string, fn: () => void) => { listeners[`doc:${type}`] = fn; } });
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('the heartbeat', () => {
  it('pings a silent live socket, then gives it up and reconnects', async () => {
    const c = await live();
    const ws = last();
    await tick(PING_AFTER_MS);
    expect(ws.sent.at(-1)).toMatchObject({ t: 'ping', clock: { wall: expect.any(Number), mono: null, boot_id: null } });
    expect(c.status).toBe('live');
    await tick(PONG_GRACE_MS);
    expect(c.status).toBe('offline');
    expect(ws.closed).toBe(true);
    await tick(1500); // the first backoff
    expect(FakeSocket.all).toHaveLength(2);
    expect(c.status).toBe('connecting');
  });

  it('keeps a socket that answers in time, and a busy one never pings', async () => {
    const c = await live();
    const ws = last();
    for (let i = 0; i < 6; i++) { await tick(10_000); ws.frame({ t: 'ops', scope: 's', ops: [], to: 0 }); }
    expect(ws.pings()).toBe(0);
    await tick(PING_AFTER_MS);
    expect(ws.pings()).toBe(1);
    await tick(PONG_GRACE_MS - 1000);
    ws.frame({ t: 'pong', server_time: Date.now() });
    await tick(PONG_GRACE_MS);
    expect(c.status).toBe('live');
    expect(ws.closed).toBe(false);
    await tick(PING_AFTER_MS);
    expect(ws.pings()).toBe(2);
  });

  it('gives up a socket that never welcomes', async () => {
    const c = new SyncClient();
    await c.start();
    await tick(0);
    last().accept();
    await tick(35_000);
    expect(c.status).toBe('offline');
    expect(last().closed).toBe(true);
  });

  it('is a schedule of silence', () => {
    expect(heartbeat(1000, 1000, null)).toEqual({ act: 'wait', next: 1000 + PING_AFTER_MS });
    expect(heartbeat(PING_AFTER_MS, 0, null)).toEqual({ act: 'ping', next: PING_AFTER_MS + PONG_GRACE_MS });
    expect(heartbeat(PING_AFTER_MS + 5, 0, PING_AFTER_MS)).toEqual({ act: 'wait', next: PING_AFTER_MS + PONG_GRACE_MS });
    expect(heartbeat(PING_AFTER_MS + PONG_GRACE_MS, 0, PING_AFTER_MS).act).toBe('close');
    // heard after the ping: alive again
    expect(heartbeat(PING_AFTER_MS + PONG_GRACE_MS, PING_AFTER_MS + 1, PING_AFTER_MS).act).toBe('wait');
  });
});

describe('renewing a session', () => {
  const unauthenticated = { t: 'error', code: 'unauthenticated', message: 'this device was signed out' };

  const DAY = 86_400_000;
  const signedOut = (at: number, wipe_at: number) =>
    new ApiError(403, 'signed_out', 'this device was signed out', { error: { code: 'signed_out', retry: false }, signed_out: { at, wipe_at } });

  it('ends signed out when the server no longer knows the device, stops connecting, and erases nothing', async () => {
    renew.mockRejectedValue(new ApiError(403, 'forbidden', 'unknown or revoked device'));
    const c = await live();
    last().frame(unauthenticated);
    expect(c.status).toBe('renewing');
    await tick(0);
    expect(c.status).toBe('signed-out');
    expect(c.projection()).toBeNull(); // the kept copy isn't shown
    listeners.online();
    listeners['doc:visibilitychange']();
    await tick(30 * DAY);
    expect(FakeSocket.all).toHaveLength(1);
    expect(renew).toHaveBeenCalledTimes(1);
    expect(erase).not.toHaveBeenCalled(); // no wipe_at: never on a timer
    expect(disk.device).toMatchObject({ device_id: 'd1', signed_out: { at: null, wipe_at: null } });
  });

  it('remembers when the copy goes, and erases it then, by the server clock', async () => {
    const c = await live(60_000); // the server's clock is a minute ahead
    const at = Date.now() + 60_000;
    renew.mockRejectedValue(signedOut(at, at + 2 * DAY));
    last().frame(unauthenticated);
    await tick(0);
    expect(c.status).toBe('signed-out');
    expect(disk.device?.signed_out).toEqual({ at, wipe_at: at + 2 * DAY, offset: 60_000 });
    // `at` is the server's now: two days from here by this clock, not a minute sooner
    await tick(2 * DAY - 1);
    expect(erase).not.toHaveBeenCalled();
    await tick(1);
    expect(erase).toHaveBeenCalledTimes(1);
    expect(c.status).toBe('no-device');
    expect(c.device).toBeNull();
    expect(c.wasErased).toBe(true);
  });

  it('erases at once when that was asked, and on the next start once the time has passed', async () => {
    const c = await live();
    renew.mockRejectedValue(signedOut(Date.now(), Date.now()));
    last().frame(unauthenticated);
    await tick(0);
    expect(erase).toHaveBeenCalledTimes(1);
    expect(c.status).toBe('no-device');

    disk.device = { ...device, signed_out: { at: 0, wipe_at: Date.now() - 1, offset: 0 } };
    const later = new SyncClient();
    await later.start();
    await tick(0);
    expect(erase).toHaveBeenCalledTimes(2);
    expect(later.status).toBe('no-device');
  });

  it('starts signed out without a socket or the copy, until the time comes', async () => {
    disk.device = { ...device, signed_out: { at: Date.now(), wipe_at: Date.now() + DAY, offset: 0 } };
    const c = new SyncClient();
    await c.start();
    await tick(DAY - 1);
    expect(c.status).toBe('signed-out');
    expect(c.projection()).toBeNull();
    expect(FakeSocket.all).toHaveLength(0);
    expect(erase).not.toHaveBeenCalled();
    await tick(1);
    expect(erase).toHaveBeenCalledTimes(1);
  });

  it('erases nothing when another tab linked this browser again meanwhile', async () => {
    disk.device = { ...device, signed_out: { at: Date.now(), wipe_at: Date.now() + DAY, offset: 0 } };
    const c = new SyncClient();
    await c.start();
    disk.device = { ...device, device_id: 'd2' }; // enrolled in another tab
    await tick(DAY);
    expect(erase).not.toHaveBeenCalled();
    expect(reloads).toBe(1);
  });

  it('is signed out by a key that no longer matches, and keeps trying after a stale nonce', async () => {
    renew.mockRejectedValue(new ApiError(401, 'bad_key', 'that key is not this device'));
    const c = await live();
    last().frame(unauthenticated);
    await tick(0);
    expect(c.status).toBe('signed-out');
    renew.mockRejectedValue(new ApiError(401, 'unauthenticated', 'nonce expired'));
    disk.device = device;
    const d = await live();
    last().frame(unauthenticated);
    await tick(0);
    expect(d.status).toBe('offline');
  });

  it('keeps trying after a network error', async () => {
    renew.mockRejectedValue(new TypeError('Failed to fetch'));
    const c = await live();
    last().frame(unauthenticated);
    await tick(0);
    expect(c.status).toBe('offline');
    await tick(1500);
    expect(FakeSocket.all).toHaveLength(2);
    expect(c.status).toBe('connecting');
  });

  it('renews once at a time, and connects only after, with the new session', async () => {
    let done!: (d: typeof device) => void;
    renew.mockReturnValue(new Promise((r) => (done = r)));
    const c = await live();
    const ws = last();
    ws.frame(unauthenticated);
    ws.frame(unauthenticated);
    ws.drop(); // the server closes the socket after its error
    listeners.online();
    await tick(10_000);
    expect(renew).toHaveBeenCalledTimes(1);
    expect(FakeSocket.all).toHaveLength(1);
    expect(c.status).toBe('renewing');
    done({ ...device, session: 's2' });
    await tick(0);
    expect(c.status).toBe('connecting');
    last().accept();
    expect(sessions).toEqual(['s1', 's2']);
    // refused again before a welcome: the next try waits out the backoff
    renew.mockResolvedValue({ ...device, session: 's3' });
    last().frame(unauthenticated);
    await tick(0);
    expect(c.status).toBe('offline');
  });

  it('tells a refusal from a passing failure', () => {
    expect(signedOutBy(signedOut(10, 20))).toEqual({ at: 10, wipe_at: 20 });
    expect(signedOutBy(new ApiError(403, 'signed_out', 'x', {}))).toEqual({ at: null, wipe_at: null });
    expect(signedOutBy(new ApiError(403, 'forbidden', 'x'))).toEqual({ at: null, wipe_at: null });
    expect(signedOutBy(new ApiError(401, 'bad_key', 'x'))).toEqual({ at: null, wipe_at: null });
    expect(signedOutBy(new ApiError(401, 'unauthenticated', 'x'))).toBeNull();
    expect(signedOutBy(new ApiError(503, 'internal', 'x'))).toBeNull();
    expect(signedOutBy(new ApiError(429, 'rate_limited', 'x'))).toBeNull();
    expect(signedOutBy(new TypeError('Failed to fetch'))).toBeNull();
    expect(wipeIn({ wipe_at: null, offset: 0 }, 5)).toBeNull();
    expect(wipeIn({ wipe_at: 100, offset: 30 }, 50)).toBe(20);
  });
});
