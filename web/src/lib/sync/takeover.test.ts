// One syncing tab per browser (D-467, SYNC §6.5); any tab may take over, a restore included (D-469).
// SyncClient with a fake Web Locks manager, socket, replica and storage. Astra r7 #2: a tab that
// read the disk while another tab synced must not send from that memory — not when the lock is
// free at once, not while its takeover is still reading the disk (an `online` or focus event, a
// local write). r9 A: a takeover builds its replica again from what is saved (a second `begin`), as
// a reload does, with restore copies listed or not (D-469; the real core: restore-takeover.test.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DeviceRecord } from './persist';

vi.mock('./device', () => ({ renew: async (d: unknown) => d, apiBase: () => 'http://chorus.test/api/v1' }));
const device = { device_id: 'd1', short_id: '0a', account_id: 'a1', is_admin: false, session: 's1', expires_at: 0, keys: {} } as unknown as DeviceRecord;
/** What IndexedDB holds: the saved metadata, and a gate that holds a read of it back. */
const disk: { meta: object | null; gate: Promise<void> | null } = { meta: null, gate: null };
/** Everything the tab did that could reach the server or the shared metadata, in order. */
const log: string[] = [];
// the real pure helpers (the packet reader, the row checks); every IndexedDB function is faked below
vi.mock('./persist', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./persist')>()),
  loadHead: async () => {
    if (disk.gate) await disk.gate;
    log.push('read-head');
    return { device, meta: disk.meta, hlc: '', snapshot: null, commit: 0 };
  },
  loadCommit: async () => 0,
  onBehalf: () => ({ owner: 'device', store: '' }),
  saveDevice: async () => {},
  loadOps: async () => [],
  save: async (_c: unknown, fence: { open?: string }) => { log.push(fence.open === 'own-ops' ? 'save-ops' : 'save-meta'); },
  saveSnapshot: async () => {},
  mergeJournal: () => [],
  claimGeneration: async () => ({ gen: 1, token: 't1' }),
  fenceHolds: async () => true,
  FenceLost: class FenceLost extends Error {},
  onStorageWait: () => () => {},
}));
vi.mock('./erase', () => ({ eraseKeptCopy: async () => {}, erasedHere: () => false, forgetErased() {}, forgetTab() {} }));
vi.mock('./uploads', () => ({ flushUploads: async () => {}, stageBlob: async () => {} }));
vi.mock('./blobs', () => ({ keepStorage: async () => {}, loadBlob: async () => null }));
vi.mock('./keep', () => ({ keepEverything: async () => false, fillFiles: async () => {} }));
vi.mock('./snapshot', () => ({ readSnapshot: () => null }));
vi.mock('../core/pkg/chorus_wasm.js', () => ({
  newId: () => 'id',
  frameKind: (text: string) => String((JSON.parse(text) as { t: unknown }).t),
  WebReplica: {
    begin: () => ({
      ...(log.push('begin'), {}),
      addRecords() {}, indexStep: () => true, adopt: () => true, setWindow() {}, setFence() {}, setCaps() {}, disconnect() {}, free() {},
      connect: () => { log.push('hello'); return '{"t":"hello"}'; },
      onFrameRecords: () => '[]', held: () => '[]', tickRecords: () => '[]',
      takeRecordChanges: () => '{"v":2,"ops":[],"removed":[],"hlc_last":"","meta_json":"{}","local_ids":[]}',
      projection: () => '{"rows":{},"sets":{},"fronts":{},"opaque":0}', projectionDelta: () => '{"full":true}', projectionDigest: () => '', shownKey: () => '', lostChats: () => '{}',
      absorb: () => { log.push('absorb'); },
      adoptLocalRecords: () => '[]',
    }),
  },
}));

class FakeSocket {
  static OPEN = 1;
  static all: FakeSocket[] = [];
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    FakeSocket.all.push(this);
    log.push('socket');
    setTimeout(() => { this.readyState = FakeSocket.OPEN; this.onopen?.(); }, 0);
  }
  send() {}
  close() { this.readyState = 3; }
}

/** The `chorus-sync` lock as Web Locks grants it: one holder, a queue, `ifAvailable`. */
class FakeLocks {
  holder: string | null = null;
  queue: { who: string; grant: () => void }[] = [];
  /** another tab, syncing now */
  hold(who: string) { this.holder = who; }
  /** that tab goes: the next one in the queue gets the lock */
  leave() { this.holder = null; this.next(); }
  request(_name: string, a: unknown, b?: unknown): Promise<unknown> {
    const opts = (typeof a === 'function' ? {} : a) as { ifAvailable?: boolean };
    const cb = (typeof a === 'function' ? a : b) as (lock: object | null) => unknown;
    if (opts.ifAvailable && this.holder) return Promise.resolve(cb(null));
    // as Web Locks: the request's promise settles when the holder lets go
    return new Promise((done) => {
      const grant = () => {
        this.holder = 'this tab';
        const held = cb({ name: 'chorus-sync' });
        void Promise.resolve(held).then((v) => { if (this.holder === 'this tab') { this.holder = null; done(v); this.next(); } });
      };
      if (this.holder) this.queue.push({ who: 'this tab', grant });
      else grant();
    });
  }
  private next() { const n = this.queue.shift(); n?.grant(); }
}

const listeners: Record<string, () => void> = {};
const { SyncClient } = await import('./client');
const settle = () => vi.advanceTimersByTimeAsync(0);
let locks: FakeLocks;

beforeEach(() => {
  vi.useFakeTimers();
  FakeSocket.all = [];
  log.length = 0;
  disk.meta = null;
  disk.gate = null;
  locks = new FakeLocks();
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('BroadcastChannel', undefined);
  vi.stubGlobal('navigator', { onLine: true, locks });
  vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', reload() {} });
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

/** Open a tab while another one syncs, then let that one go when `leaves` says. */
async function followerTakingOver(leaves: 'before-claim' | 'after-claim') {
  locks.hold('other tab');
  const c = new SyncClient();
  const started = c.start();
  if (leaves === 'before-claim') {
    // the other tab cancels something, saves and goes while this one is still reading its ops
    locks.holder = null;
  }
  await started;
  await settle();
  if (leaves === 'after-claim') locks.leave();
  await settle();
  return c;
}

describe('a tab that read the disk while another synced (Astra r7 #2)', () => {
  it('reads the saved outbox again before it says hello, even when the lock is free at once', async () => {
    disk.meta = { dropped: ['m'] };
    await followerTakingOver('before-claim');
    const hello = log.indexOf('hello');
    expect(hello).toBeGreaterThan(-1);
    expect(log.filter((l) => l === 'begin')).toHaveLength(2); // the cold start, then the takeover's build
    expect(log.lastIndexOf('begin')).toBeLessThan(log.indexOf('socket'));
  });

  it('opens no socket and saves no metadata while its takeover is still reading the disk', async () => {
    disk.meta = { dropped: ['m'] };
    let open!: () => void;
    const c = await (async () => {
      locks.hold('other tab');
      const c = new SyncClient();
      await c.start();
      await settle();
      disk.gate = new Promise<void>((r) => { open = r; });
      locks.leave();
      await settle();
      return c;
    })();
    // the takeover waits on the disk: a network or focus event and a local save come meanwhile
    listeners.online?.();
    listeners['doc:visibilitychange']?.();
    c.reconnectNow();
    await settle();
    expect(log).not.toContain('socket');
    expect(log).not.toContain('save-meta');
    open();
    await settle();
    expect(log.filter((l) => l === 'begin')).toHaveLength(2);
    expect(log.lastIndexOf('begin')).toBeLessThan(log.indexOf('socket'));
  });
});

describe('a restore is handed over like anything else (D-469)', () => {
  it('a tab whose lock comes while a restore copy is listed builds again from what is saved, then syncs', async () => {
    disk.meta = { restoring: ['m'] };
    await followerTakingOver('after-claim');
    expect(log.filter((l) => l === 'begin')).toHaveLength(2); // the cold start, then the takeover's build
    expect(log.lastIndexOf('begin')).toBeLessThan(log.indexOf('socket'));
    expect(log).not.toContain('absorb');
    expect(locks.holder).toBe('this tab');
  });

  it('a tab that got the lock before reading syncs as a fresh start, a restore included', async () => {
    disk.meta = { restoring: ['m'] };
    const c = new SyncClient();
    await c.start();
    await settle();
    expect(log).toContain('socket');
    expect(log.filter((l) => l === 'begin')).toHaveLength(1);
  });
});
