// Any tab may take over while restore copies are pending (D-469, SYNC §6.5): the takeover builds
// its replica from what is saved exactly as a reload does (D-468 A). The real core (wasm), two tabs
// of one browser and a cold start, with a fake IndexedDB, Web Locks manager, BroadcastChannel and
// server socket. Tab A syncs and reconciles with a restored server: M1, M2 (its own) and M3 (another
// account's) go out as restore copies; the server holds them; the person cancels M2 in A. Tab B
// opened before that and heard none of it. Then B takes over, and:
//   (a) never sends M2, (b) deletes nothing local, (c) shows exactly what a cold start from the same
//   saved state shows, (d) A, still open, stops syncing and writes no shared metadata, and what is
//   saved stays what A saved.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const wasmBytes = readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url)));

type Op = { id: string; entity_id?: string | null; seq?: number | null; [k: string]: unknown };
type Meta = { restoring?: string[]; dropped?: string[]; epoch?: string; [k: string]: unknown } | null;
/** One browser's IndexedDB: the ops store (older rows and record rows, as stored), the shared
 * metadata (read here to look at; the tabs get and give its text) and the lock generation. */
type Row = Op | { id: string; record_format: 1; json: string };
type Disk = { ops: Map<string, Row>; meta: Meta; hlc: string; gen?: number };

const device = { device_id: 'd1', short_id: '0a', account_id: 'a1', is_admin: false, session: 's1', expires_at: 0, keys: {} };
/** What reached a disk, tagged by the tab that wrote it. */
const writes: { tab: string; meta: boolean; removed: string[]; ops: string[] }[] = [];
/** Read by a tab's takeover (its third `loadHead`: a start reads the head twice, SYNC §6.5): a copy,
 * for the cold start to open. */
let takenOverFrom: Disk | null = null;
/** The files this browser has a copy of, and those it queued to upload again. */
const cached = new Set<string>();
const staged: string[] = [];

const copy = (d: Disk): Disk => ({ ops: new Map([...d.ops].map(([k, v]) => [k, structuredClone(v)])), meta: structuredClone(d.meta), hlc: d.hlc, gen: d.gen });

class FenceLost extends Error {}

/** `persist.ts` for one tab: every tab of a browser shares `disk`. */
function persistFor(tab: string, disk: Disk) {
  let heads = 0;
  return {
    loadHead: async () => {
      if (++heads === 3 && tab === 'B') takenOverFrom = copy(disk);
      return { device, meta: disk.meta ? JSON.stringify(disk.meta) : '', hlc: disk.hlc, snapshot: null, commit: 0 };
    },
    loadCommit: async () => 0,
    onBehalf: () => ({ owner: 'device', store: '' }),
    saveDevice: async () => {},
    loadOps: async (after: string | undefined, n: number) =>
      [...disk.ops.keys()].sort().filter((id) => after === undefined || id > after).slice(0, n).map((id) => structuredClone(disk.ops.get(id)!)),
    // as persist.ts: a fenced save aborts unless its generation is the stored one; a tab that
    // doesn't sync adds the ops it made, never over a stored copy
    save: async (ch: { ops: Row[]; removed?: string[]; meta_json?: string; hlc_last: string }, fence: { gen?: number; open?: string }) => {
      const opsOnly = fence.open === 'own-ops';
      if (fence.gen !== undefined && fence.gen !== disk.gen) throw new FenceLost();
      for (const o of ch.ops) if (!opsOnly || !disk.ops.has(o.id)) disk.ops.set(o.id, structuredClone(o));
      if (!opsOnly) {
        for (const id of ch.removed ?? []) disk.ops.delete(id);
        if (ch.meta_json !== undefined) disk.meta = JSON.parse(ch.meta_json) as Meta;
        if (ch.hlc_last) disk.hlc = ch.hlc_last;
      }
      writes.push({ tab, meta: !opsOnly && ch.meta_json !== undefined, removed: opsOnly ? [] : [...(ch.removed ?? [])], ops: ch.ops.map((o) => o.id) });
    },
    saveSnapshot: async () => {},
    mergeJournal: () => [],
    claimGeneration: async () => ({ gen: (disk.gen = (disk.gen ?? 0) + 1), token: `t${disk.gen}` }),
    fenceHolds: async (fence: { gen?: number }) => fence.gen === undefined || fence.gen === disk.gen,
    FenceLost,
    onStorageWait: () => () => {},
  };
}

/** A server socket: what the tab sends, and frames the test hands it. */
class FakeSocket {
  static OPEN = 1;
  static all: FakeSocket[] = [];
  readyState = 0;
  sent: { t: string; [k: string]: unknown }[] = [];
  /** sent after the tab that owns it stopped syncing */
  late: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    FakeSocket.all.push(this);
    setTimeout(() => { if (this.readyState === 0) { this.readyState = FakeSocket.OPEN; this.onopen?.(); } }, 0);
  }
  send(f: string) {
    if (this.readyState !== FakeSocket.OPEN) this.late.push(f);
    this.sent.push(JSON.parse(f));
  }
  close() { this.readyState = 3; }
  frame(f: object) { this.onmessage?.({ data: JSON.stringify(f) }); }
  pushed(): string[] { return this.sent.filter((f) => f.t === 'push').flatMap((f) => (f.ops as Op[]).map((o) => o.id)); }
}

/** The tabs' channel; `deaf` tabs hear nothing (B, while A restores and closes before it hears). */
class FakeBus {
  static all: FakeBus[] = [];
  static deaf = new Set<FakeBus>();
  onmessage: ((e: { data: unknown }) => void) | null = null;
  constructor() { FakeBus.all.push(this); }
  postMessage(data: unknown) {
    const c = JSON.parse(JSON.stringify(data));
    for (const b of FakeBus.all) if (b !== this && !FakeBus.deaf.has(b)) setTimeout(() => b.onmessage?.({ data: c }), 0);
  }
  close() { FakeBus.all = FakeBus.all.filter((b) => b !== this); }
}

/** Web Locks for one lock name: a holder, a queue, `ifAvailable`, and the browser taking the lock
 * from a tab that is still open (`steal`: its request's promise rejects with AbortError). */
class FakeLocks {
  holder: { done: (v: unknown) => void; fail: (e: unknown) => void } | 'other' | null = null;
  queue: (() => void)[] = [];
  request(_name: string, a: unknown, b?: unknown): Promise<unknown> {
    const opts = (typeof a === 'function' ? {} : a) as { ifAvailable?: boolean };
    const cb = (typeof a === 'function' ? a : b) as (lock: object | null) => unknown;
    if (opts.ifAvailable && this.holder) return Promise.resolve(cb(null));
    return new Promise((done, fail) => {
      const grant = () => {
        const me = { done, fail };
        this.holder = me;
        void Promise.resolve(cb({ name: 'chorus-sync' })).then(
          (v) => { if (this.holder === me) { this.holder = null; done(v); this.next(); } },
          (e) => { if (this.holder === me) { this.holder = null; fail(e); this.next(); } },
        );
      };
      if (this.holder) this.queue.push(grant);
      else grant();
    });
  }
  /** someone else takes the lock from its holder, who is still open */
  steal() {
    const h = this.holder;
    this.holder = 'other';
    if (h && h !== 'other') h.fail(Object.assign(new Error('stolen'), { name: 'AbortError' }));
  }
  /** that someone lets it go */
  letGo() { this.holder = null; this.next(); }
  private next() { this.queue.shift()?.(); }
}

const settle = async () => { for (let i = 0; i < 5; i++) await vi.advanceTimersByTimeAsync(0); };

type Client = {
  start(): Promise<void>;
  projection(): unknown;
  syncIssues(): unknown[];
  heldUntil: Record<string, unknown>;
  cancelHeld(messageId: string): Promise<boolean>;
  create(kind: string, scope: string, entityId: string | null, payload: unknown): string;
  replica: { state(): string; rejected(): string } | null;
};

/** One tab: its own module instance (so its writes are its own), the browser's shared globals. */
async function tab(name: string, disk: Disk): Promise<Client> {
  vi.resetModules();
  // the real pure helpers (the packet reader, the row checks) under this tab's fake disk
  vi.doMock('./persist', async (importOriginal) => ({ ...(await importOriginal<typeof import('./persist')>()), ...persistFor(name, disk) }));
  vi.doMock('./device', () => ({ renew: async (d: unknown) => d, apiBase: () => 'http://chorus.test/api/v1' }));
  vi.doMock('./erase', () => ({ eraseKeptCopy: async () => {}, erasedHere: () => false, forgetErased() {}, forgetTab() {} }));
  vi.doMock('./uploads', () => ({ flushUploads: async () => {}, stageBlob: async (b: Blob) => { staged.push(await b.text()); } }));
  vi.doMock('./blobs', () => ({ keepStorage: async () => {}, loadBlob: async (hash: string) => (cached.has(hash) ? new Blob([hash]) : null) }));
  vi.doMock('./keep', () => ({ keepEverything: async () => false, fillFiles: async () => {} }));
  vi.doMock('./snapshot', () => ({ readSnapshot: () => null }));
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { SyncClient } = await import('./client');
  return new SyncClient() as unknown as Client;
}

const SPACE = 'space:0190a000-0000-7000-8000-00000000000a';
const CHANNEL = '0190a000-0000-7000-8000-00000000000c';
/** What a tab shows and would do next: everything a person or the server could tell apart. */
const seen = (c: Client) => ({
  projection: c.projection(),
  issues: c.syncIssues(),
  held: Object.keys(c.heldUntil).sort(),
  state: c.replica!.state(),
  rejected: JSON.parse(c.replica!.rejected()),
});

/** The browser before the restore: M1, M2 by this account (device d1), M3 by another (a2), all
 * confirmed under epoch e1. Made with the real core, stamped as the server would. */
async function seededDisk(): Promise<{ disk: Disk; m: Op[] }> {
  vi.resetModules();
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { WebReplica } = await import('../core/pkg/chorus_wasm.js');
  const make = (dev: string, node: number, n: number, account: string, seq: number): Op => {
    const r = WebReplica.begin(dev, node, '', '');
    const out = JSON.parse(r.create(
      JSON.stringify({ kind: 'message.send', scope: SPACE, entity_id: `0190a000-0000-7000-8000-0000000000e${n}`, payload: { channel_id: CHANNEL, text: `m${n}`, authors: [] }, member_id: null, user_time: null }),
      JSON.stringify({ now: Date.now() - 1000 + n, tz_offset_min: 0 }),
      new Uint8Array(10).fill(n),
    )) as { op: Op };
    r.free();
    const t = Date.now() - 1000 + n;
    return { ...out.op, seq, account_id: account, device_id: dev, received_at: t, occurred_at: t };
  };
  const m = [make('d1', 10, 1, 'a1', 1), make('d1', 10, 2, 'a1', 2), make('d2', 11, 3, 'a2', 3)];
  const disk: Disk = {
    ops: new Map(m.map((o) => [o.id, o])),
    meta: { epoch: 'e1', cursors: { [SPACE]: 3 }, scopes: [SPACE], local_order: [], rejected: {}, restoring: [], account: 'a1' },
    hlc: '',
  };
  return { disk, m };
}

const welcome = (epoch: string, reconcile: boolean) => ({
  t: 'welcome', server_time: Date.now(), epoch, account_id: 'a1', offset_ms: 0, scopes: [SPACE], max_seq: {}, reconcile, core_min: '',
});
const later = (id: string) => ({ id, error: { code: 'suspended', message: 'wait', retry: true, retry_after_ms: 30_000 } });

let locks: FakeLocks;
beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  FakeSocket.all = [];
  FakeBus.all = [];
  FakeBus.deaf = new Set();
  writes.length = 0;
  cached.clear();
  staged.length = 0;
  takenOverFrom = null;
  locks = new FakeLocks();
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('BroadcastChannel', FakeBus);
  vi.stubGlobal('navigator', { onLine: true, locks });
  vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', reload() {} });
  vi.stubGlobal('localStorage', { getItem: () => null, setItem() {}, removeItem() {} });
  vi.stubGlobal('addEventListener', () => {});
  vi.stubGlobal('document', { hidden: false, addEventListener() {} });
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

/**
 * Up to the takeover: A syncs and restores, B follows and hears nothing of it, the person cancels
 * M2 in A, and the browser takes the lock from A while A is still open; `then` the lock comes to B.
 */
async function takeoverDuringRestore() {
  const { disk, m } = await seededDisk();
  const [m1, m2, m3] = m;
  const a = await tab('A', disk);
  await a.start();
  await settle();
  const b = await tab('B', disk);
  await b.start();
  await settle();
  expect(b.projection()).toEqual(a.projection()); // both opened from the same saved state
  FakeBus.deaf.add(FakeBus.all[1]); // B hears nothing from here on
  // A reconciles with a restored server: its copies go out flagged restore, and are held there
  const sa = FakeSocket.all[0];
  sa.frame(welcome('e2', true));
  await settle();
  const push = sa.sent.find((f) => f.t === 'push' && f.restore) as { batch: string; ops: Op[] } | undefined;
  expect(push?.ops.map((o) => o.id).sort()).toEqual([m1.id, m2.id, m3.id].sort());
  sa.frame({ t: 'ack', batch: push!.batch, results: [later(m1.id), later(m2.id), later(m3.id)] });
  await settle();
  // the person cancels M2 in A
  expect(await a.cancelHeld(m2.entity_id!)).toBe(true);
  await settle();
  expect(disk.meta?.restoring).toEqual(expect.arrayContaining([m1.id]));
  expect(disk.ops.has(m2.id)).toBe(false);
  // the browser takes the lock from A, which is still open; then A tries to do things
  const before = { sockets: FakeSocket.all.length, writes: writes.length, meta: structuredClone(disk.meta) };
  locks.steal();
  await settle();
  a.create('message.send', SPACE, '0190a000-0000-7000-8000-0000000000f4', { channel_id: CHANNEL, text: 'from A after', authors: [] });
  await vi.advanceTimersByTimeAsync(60_000); // A's held-op timer and reconnect timer come due
  await settle();
  const fromA = { sockets: FakeSocket.all.length - before.sockets, writes: writes.slice(before.writes).filter((w) => w.tab === 'A') };
  const savedWhileNobodySynced = structuredClone(disk.meta);
  // the lock comes to B (A queued behind it)
  const takeoverAt = writes.length;
  const socketsBefore = FakeSocket.all.length;
  locks.letGo();
  await settle();
  // B syncs now: one socket, its own, and it said hello
  expect(FakeSocket.all.length - socketsBefore).toBe(1);
  const sb = FakeSocket.all[socketsBefore];
  expect(sb.sent[0]?.t).toBe('hello');
  return { disk, m1, m2, m3, a, b, sa, sb, before, fromA, savedWhileNobodySynced, takeoverAt };
}

describe('a takeover during a restore (D-469)', () => {
  it('(a) never sends the cancelled restore copy', async () => {
    const { m1, m2, sb } = await takeoverDuringRestore();
    sb.frame(welcome('e2', false));
    await settle();
    await vi.advanceTimersByTimeAsync(60_000); // past every retry deadline
    await settle();
    sb.frame(welcome('e2', false)); // and a reconnect
    await settle();
    expect(sb.pushed()).not.toContain(m2.id);
    expect(sb.pushed()).toContain(m1.id); // what is still on its way goes, once its time comes
  });

  it('(b) deletes nothing local while the restore is pending', async () => {
    const { disk, m1, m3, sb, takeoverAt } = await takeoverDuringRestore();
    sb.frame(welcome('e2', false));
    await settle();
    // the restored server's digest knows none of it: a repair that would sweep, during the window
    sb.frame({ t: 'caught', scope: SPACE, to: 0, digest: { count: 0, xor: '00000000000000000000000000000000' } });
    await settle();
    expect(writes.slice(takeoverAt).flatMap((w) => w.removed)).toEqual([]);
    expect(disk.ops.has(m1.id)).toBe(true);
    expect(disk.ops.has(m3.id)).toBe(true); // another account's copy: hidden, not deleted (D-468)
  });

  it('(c) shows exactly what a cold start from the same saved state shows', async () => {
    const { b, sb } = await takeoverDuringRestore();
    expect(takenOverFrom).not.toBeNull();
    // the reload: the same saved state, a tab that gets the lock first (its own browser here)
    vi.stubGlobal('navigator', { onLine: true, locks: new FakeLocks() });
    const cold = await tab('C', takenOverFrom!);
    await cold.start();
    await settle();
    const sc = FakeSocket.all.at(-1)!;
    expect(sc).not.toBe(sb);
    expect(seen(b)).toEqual(seen(cold));
    // and it would say the same to the server: cursors, epoch, digests, outbox, window (the lock
    // generation is each tab's own, not the saved state's)
    const hello = (s: FakeSocket) => { const { clock: _, fence: __, ...rest } = s.sent[0] as Record<string, unknown>; return rest; };
    expect(hello(sb)).toEqual(hello(sc));
  });

  it('(d) the first tab, still open, stops syncing and writes no shared metadata; what it saved stays', async () => {
    const { disk, m1, m2, sa, sb, before, fromA, savedWhileNobodySynced, takeoverAt } = await takeoverDuringRestore();
    // A, after the lock was taken: no socket, nothing sent, ops only
    expect(sa.readyState).toBe(3);
    expect(sa.late).toEqual([]);
    expect(fromA.sockets).toBe(0);
    expect(fromA.writes.filter((w) => w.meta || w.removed.length)).toEqual([]);
    expect(savedWhileNobodySynced).toEqual(before.meta);
    // B is now the one writer, and its metadata is built from what A saved: M2's tombstone and M1's
    // restoring entry stay
    sb.frame(welcome('e2', false));
    await settle();
    const after = writes.slice(takeoverAt);
    expect(after.filter((w) => w.meta).map((w) => w.tab)).not.toContain('A');
    expect(after.some((w) => w.tab === 'B' && w.meta)).toBe(true);
    expect(disk.meta?.dropped).toEqual(expect.arrayContaining([m2.id]));
    expect(disk.meta?.restoring).toEqual(expect.arrayContaining([m1.id]));
  });
});

describe('files a restored server may lack (SYNC §7.3)', () => {
  it('are asked for when a chat that was lost at the restore is back (D-453)', async () => {
    const { disk, m } = await seededDisk();
    const file = '0190a000-0000-7000-8000-0000000000f1';
    const hash = 'ab'.repeat(32);
    const [m1] = m;
    disk.ops.clear();
    disk.ops.set(m1.id, { ...m1, payload: { channel_id: CHANNEL, text: 'm1', authors: [], attachments: [file] } });
    const id = `${m1.id.slice(0, -1)}${m1.id.endsWith('0') ? '1' : '0'}`;
    disk.ops.set(id, { ...m1, id, kind: 'attachment.create', entity_id: file, seq: 2, payload: { blob_hash: hash } });
    cached.add(hash);
    const a = await tab('A', disk);
    await a.start();
    await settle();
    const s = FakeSocket.all[0];
    // the restored server has none of it, and the account can't view the chat
    const notice = (state: string, since: number) => ({ channel: CHANNEL, space: SPACE.slice(6), state, since });
    const nothing = { t: 'caught', scope: SPACE, to: 0, digest: { count: 0, xor: '0'.repeat(32) } };
    s.frame({ ...welcome('e2', true), access: [notice('gone', 1_000)] });
    s.frame(nothing);
    await settle();
    expect(s.pushed()).toEqual([]);
    expect(staged).toEqual([]);
    s.frame({ t: 'access', ...notice('back', 2_000) });
    for (let i = 0; i < 4 && !s.pushed().length; i++) {
      s.frame(nothing); // the check after the `back`, and the pull it asks for
      await settle();
    }
    expect(s.pushed()).toEqual([id]); // the message waits for the answer to its file's record
    expect(staged).toEqual([hash]);
    s.frame(nothing);
    await settle();
    expect(staged).toEqual([hash]); // once
  });
});
