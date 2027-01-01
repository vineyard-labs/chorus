// One writer of the shared metadata, the syncing tab (D-468 B, SYNC §6.5), and a cancelled hold that
// releases what waited on it (Astra r7 #8, #10). Two SyncClients of one browser with a fake Web
// Locks manager, BroadcastChannel, socket, replica and storage.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DeviceRecord } from './persist';
import { ONE_TAB_TEXT } from '../notices';

vi.mock('./device', () => ({ renew: async (d: unknown) => d, apiBase: () => 'http://chorus.test/api/v1' }));
const device = { device_id: 'd1', short_id: '0a', account_id: 'a1', is_admin: false, session: 's1', expires_at: 0, keys: {} } as unknown as DeviceRecord;
/** Everything that reached the disk, the replica or the socket, tagged by replica (#1, #2, ...). */
const log: string[] = [];
let held: { id: string; entity_id: string; until: number }[] = [];
let replicas = 0;
// the real pure helpers (the packet reader, the row checks); every IndexedDB function is faked below
vi.mock('./persist', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./persist')>()),
  loadHead: async () => ({ device, meta: null, hlc: '', snapshot: null, commit: 0 }),
  loadCommit: async () => 0,
  onBehalf: () => ({ owner: 'device', store: '' }),
  saveDevice: async () => {},
  loadOps: async () => [],
  save: async (c: { removed?: string[] }, fence: { open?: string }) => {
    log.push(`${fence.open === 'own-ops' ? 'save-ops' : 'save-meta'}${c.removed?.length ? `:-${c.removed.join(',')}` : ''}`);
  },
  saveSnapshot: async () => {},
  mergeJournal: () => [],
  claimGeneration: async () => ({ gen: 1, token: 't1' }),
  fenceHolds: async () => true,
  FenceLost: class FenceLost extends Error {},
  onStorageWait: () => () => {},
}));
vi.mock('./erase', () => ({ eraseKeptCopy: async () => {}, erasedHere: () => false, forgetErased() {}, forgetTab() {} }));
vi.mock('./uploads', () => ({ flushUploads: async (_: unknown, mayWrite?: boolean) => { if (mayWrite === undefined) log.push('flush'); }, stageBlob: async () => {} }));
vi.mock('./blobs', () => ({ keepStorage: async () => {}, loadBlob: async () => null }));
vi.mock('./keep', () => ({ keepEverything: async () => false, fillFiles: async () => {} }));
vi.mock('./snapshot', () => ({ readSnapshot: () => null }));
vi.mock('../core/pkg/chorus_wasm.js', () => ({
  newId: () => 'id',
  frameKind: (text: string) => String((JSON.parse(text) as { t: unknown }).t),
  WebReplica: {
    begin: () => {
      const n = ++replicas;
      let removed: string[] = [];
      let refused = true;
      return {
        addRecords() {}, indexStep: () => true, adopt: () => true, setWindow() {}, setFence() {}, setCaps() {}, disconnect() {}, free() {},
        connect: () => '{"t":"hello"}',
        onFrameRecords: () => '[]', held: () => JSON.stringify(held),
        tickRecords: () => { log.push(`tick#${n}`); return JSON.stringify([JSON.stringify({ t: 'push', batch: 'b2' })]); },
        takeRecordChanges: () => { const r = removed; removed = []; return JSON.stringify({ v: 2, ops: [], removed: r, hlc_last: '', meta_json: '{}', local_ids: [] }); },
        projection: () => '{"rows":{},"sets":{},"fronts":{},"opaque":0}', projectionDelta: () => '{"full":true}', projectionDigest: () => '', shownKey: () => '', lostChats: () => '{}',
        absorb() {},
        adoptLocalRecords: () => '[]',
        heldView: () => JSON.stringify({ on: true, waiting_remaps: Number(refused) }),
        dismissIssue: (id: string) => { refused = false; log.push(`dismiss#${n}:${id}`); removed = [id]; return true; },
        cancelHeld: (id: string) => { log.push(`cancel#${n}:${id}`); held = []; removed = [id]; return true; },
      };
    },
  },
}));

class FakeSocket {
  static OPEN = 1;
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() { setTimeout(() => { this.readyState = FakeSocket.OPEN; this.onopen?.(); }, 0); }
  send(f: string) { if (JSON.parse(f).t === 'push') log.push(`sent:${JSON.parse(f).batch}`); }
  close() { this.readyState = 3; }
}

/** The tabs' channel: what one posts, every other one hears (asynchronously, as browsers do). */
class FakeBus {
  static all: FakeBus[] = [];
  onmessage: ((e: { data: unknown }) => void) | null = null;
  constructor() { FakeBus.all.push(this); }
  postMessage(data: unknown) {
    const copy = JSON.parse(JSON.stringify(data));
    for (const b of FakeBus.all) if (b !== this) setTimeout(() => b.onmessage?.({ data: copy }), 0);
  }
  close() { FakeBus.all = FakeBus.all.filter((b) => b !== this); }
}

/** One holder of the `chorus-sync` lock, a queue, `ifAvailable`. */
class FakeLocks {
  holder: object | null = null;
  queue: (() => void)[] = [];
  request(_name: string, a: unknown, b?: unknown): Promise<unknown> {
    const opts = (typeof a === 'function' ? {} : a) as { ifAvailable?: boolean };
    const cb = (typeof a === 'function' ? a : b) as (lock: object | null) => unknown;
    if (opts.ifAvailable && this.holder) return Promise.resolve(cb(null));
    // as Web Locks: the request's promise settles when the holder lets go
    return new Promise((done) => {
      const grant = () => {
        const me = {};
        this.holder = me;
        void Promise.resolve(cb({ name: 'chorus-sync' })).then((v) => { if (this.holder === me) { this.holder = null; done(v); this.queue.shift()?.(); } });
      };
      if (this.holder) this.queue.push(grant);
      else grant();
    });
  }
}

const { SyncClient } = await import('./client');
const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
  log.length = 0;
  held = [];
  replicas = 0;
  FakeBus.all = [];
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('BroadcastChannel', FakeBus);
  vi.stubGlobal('navigator', { onLine: true, locks: new FakeLocks() });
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
});

// Only the syncing tab is welcomed, so only it sends files: Retry in another tab asks it to.
it('a file retried in another tab is sent by the syncing tab', async () => {
  const { leader, follower } = await twoTabs();
  log.length = 0;
  follower.flushFiles();
  expect(log).toEqual([]);
  await settle();
  expect(log).toEqual(['flush']);
  leader.flushFiles();
  expect(log).toEqual(['flush', 'flush']);
});

async function twoTabs() {
  const leader = new SyncClient();
  await leader.start();
  await settle();
  const follower = new SyncClient();
  await follower.start();
  await settle();
  return { leader, follower };
}

describe('the syncing tab is the one writer of the shared metadata (r9 B)', () => {
  it("a follower's dismissal is made and saved by the syncing tab (Astra r7 #8)", async () => {
    const { leader, follower } = await twoTabs();
    const { heldWatch } = await import('../held-watch');
    const counts: number[] = [];
    const stop = heldWatch(leader, (view) => counts.push(view.waiting_remaps));
    log.length = 0;
    const done = follower.dismissIssue('x');
    await vi.advanceTimersByTimeAsync(100); // over the channel, the leader's save, and back
    await expect(done).resolves.toBe(true);
    expect(log).toContain('dismiss#1:x');
    expect(log).not.toContain('dismiss#2:x');
    expect(log).toContain('save-meta:-x');
    stop();
    expect(counts).toEqual([1, 0]);
  });

  it('with no syncing tab to reach, a follower refuses with the one-tab text and changes nothing', async () => {
    const { leader, follower } = await twoTabs();
    FakeBus.all = FakeBus.all.filter((b) => b !== (leader as unknown as { bus: FakeBus }).bus); // the leader is gone
    log.length = 0;
    const done = follower.dismissIssue('x');
    const refused = expect(done).rejects.toThrow(ONE_TAB_TEXT);
    await vi.advanceTimersByTimeAsync(10_000);
    await refused;
    expect(log.filter((l) => l.startsWith('dismiss') || l.startsWith('save-meta'))).toEqual([]);
  });
});

it('a due hold sleeps offline and goes when the syncing tab is live again', async () => {
  const { leader, follower } = await twoTabs();
  const timer = (c: InstanceType<typeof SyncClient>) => c as unknown as { status: string; watchHeld(): void };
  held = [{ id: 'h', entity_id: 'm', until: Date.now() + 10 }];
  timer(leader).status = 'live';
  timer(leader).watchHeld();
  timer(leader).status = 'offline';
  timer(follower).status = 'live';
  timer(follower).watchHeld();
  await vi.advanceTimersByTimeAsync(300);
  expect(log.filter(x => x.startsWith('tick'))).toEqual([]);
  timer(leader).status = 'live';
  timer(leader).watchHeld();
  await vi.advanceTimersByTimeAsync(50);
  expect(log.filter(x => x.startsWith('tick'))).toEqual(['tick#1']);
  expect(log).toContain('sent:b2');
});

describe('a cancelled hold releases what waited on it (Astra r7 #10)', () => {
  it('cancelling the last held op pumps at once: a waiting dependent goes without another event', async () => {
    held = [{ id: 'h', entity_id: 'm', until: Date.now() + 30_000 }];
    const c = new SyncClient();
    await c.start();
    await settle();
    await settle();
    log.length = 0;
    await c.cancelHeld('m');
    await settle();
    expect(log).toContain('cancel#1:h');
    expect(log).toContain('sent:b2');
  });
});
