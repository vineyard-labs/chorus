// One browser for tests: several tabs of Chorus, each its own module instance (so each tab's
// writes are its own), with the real `persist.ts` over a fake IndexedDB the tabs share, a fake Web
// Locks manager (with the browser taking the lock from a tab that is still open), BroadcastChannel
// and server socket, and the real core (wasm). The fake IndexedDB keeps what the fencing relies on:
// transactions run one after another in the order they were made, each sees what the ones before
// it committed, and one that aborts commits nothing. A request can be held back (`gate`).
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { vi } from 'vitest';

/** A real turn of the event loop, whatever the test does with fake timers: IndexedDB commits a
 * transaction once a turn passes with no request left on it. */
const realImmediate: (f: () => void) => void = globalThis.setImmediate.bind(globalThis);
const turn = (f: () => void) => realImmediate(f);

export const wasmBytes = readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url)));

export type Op = { id: string; entity_id?: string | null; seq?: number | null; [k: string]: unknown };

/** One request, as a gate sees it. */
export type Req = { tab: string; kind: 'get' | 'getAll' | 'put' | 'delete' | 'clear'; store: string; key?: unknown };

/** A committed transaction: who made it and what it changed. */
export type Commit = { tab: string; puts: { store: string; key: string }[]; deletes: { store: string; key: string }[] };

type Tx = {
  tab: string;
  stores: string[];
  staged: Map<string, Map<string, unknown | typeof GONE>>;
  pending: number;
  active: boolean;
  finished: boolean;
  waiting: (() => void)[];
  done: Promise<void>;
  resolve: () => void;
  reject: (e: unknown) => void;
  commit: Commit;
};
const GONE = Symbol('gone');

/** One open connection to the database. */
export type Conn = { tab: string; version: number; closed: boolean; blocking?: (current: number, next: number) => void };
type OpenOpts = {
  upgrade?: (d: unknown, old: number, next: number, tx: { abort(): void }) => void;
  blocked?: (current: number, next: number) => void;
  blocking?: (current: number, next: number) => void;
};
type FakeDb = ReturnType<FakeIdb['connect']>;

/** One origin's IndexedDB: every tab of the browser opens it. */
export class FakeIdb {
  version = 0;
  stores = new Map<string, { keyPath?: string; data: Map<string, unknown> }>();
  commits: Commit[] = [];
  private queue: Tx[] = [];
  private gates: { when: (r: Req) => boolean; open: Promise<void> }[] = [];
  private failing: ((r: Req) => boolean)[] = [];

  /** Every write `when` matches fails as a full disk does: the transaction aborts, nothing of it is
   * committed. Until the returned function is called. */
  fail(when: (r: Req) => boolean): () => void {
    this.failing.push(when);
    return () => { this.failing = this.failing.filter((x) => x !== when); };
  }

  /** Hold back every request `when` matches until the returned function is called. */
  gate(when: (r: Req) => boolean): () => void {
    let release!: () => void;
    const g = { when, open: new Promise<void>((r) => { release = r; }) };
    this.gates.push(g);
    return () => { this.gates = this.gates.filter((x) => x !== g); release(); };
  }

  /** Open connections, by tab, with the version each opened at (what blocks an upgrade). */
  connections: Conn[] = [];
  /** Upgrades waiting for older connections to close. */
  private upgrades: { ready: () => boolean; go: () => void }[] = [];
  /** The next upgrade fails part-way (the tab closed mid-upgrade): nothing of it lands. */
  interruptNextUpgrade = false;

  /**
   * The `idb` library's `openDB`, for the tab `tab`, with IndexedDB's version rules: a lower version
   * than the database's fails (`VersionError`); a higher one first tells every older connection
   * (`blocking`), then waits while any stays open (`blocked`), then upgrades in one versionchange
   * transaction that lands whole or not at all. Without anything to wait for, the upgrade runs at
   * once (tests seed right after it).
   */
  open(tab: string, _name: string, version: number, opts?: OpenOpts): Promise<FakeDb> {
    if (version < this.version) {
      return Promise.reject(Object.assign(new Error(`version ${version} is below ${this.version}`), { name: 'VersionError' }));
    }
    const conn: Conn = { tab, version, closed: false, blocking: opts?.blocking };
    if (version === this.version) return Promise.resolve(this.connect(conn));
    const older = () => this.connections.filter((c) => !c.closed && c.version < version);
    for (const c of older()) c.blocking?.(c.version, version);
    if (!older().length) return this.upgrade(conn, opts);
    opts?.blocked?.(this.version, version);
    return new Promise((resolve, reject) => {
      this.upgrades.push({ ready: () => !older().length, go: () => this.upgrade(conn, opts).then(resolve, reject) });
    });
  }

  private upgrade(conn: Conn, opts?: OpenOpts): Promise<FakeDb> {
    if (conn.version < this.version) {
      return Promise.reject(Object.assign(new Error(`version ${conn.version} is below ${this.version}`), { name: 'VersionError' }));
    }
    const old = this.version;
    const before = new Map([...this.stores].map(([n, s]) => [n, { keyPath: s.keyPath, data: new Map([...s.data].map(([k, v]) => [k, structuredClone(v)])) }]));
    let aborted = false;
    try {
      this.version = conn.version;
      opts?.upgrade?.({ createObjectStore: (n: string, o?: { keyPath?: string }) => this.stores.set(n, { keyPath: o?.keyPath, data: new Map() }) }, old, conn.version, { abort: () => { aborted = true; } });
      if (this.interruptNextUpgrade) {
        this.interruptNextUpgrade = false;
        aborted = true;
      }
    } catch {
      aborted = true;
    }
    if (aborted) {
      this.version = old;
      this.stores = before;
      return Promise.reject(Object.assign(new Error('the upgrade was aborted'), { name: 'AbortError' }));
    }
    return Promise.resolve(this.connect(conn));
  }

  connect(conn: Conn) {
    const { tab } = conn;
    this.connections.push(conn);
    const closed = () => { if (conn.closed) throw Object.assign(new Error('the connection is closed'), { name: 'InvalidStateError' }); };
    const db = {
      close: () => {
        if (conn.closed) return;
        conn.closed = true;
        const ready = this.upgrades.filter((u) => u.ready());
        this.upgrades = this.upgrades.filter((u) => !ready.includes(u));
        for (const u of ready) u.go();
      },
      transaction: (stores: string | string[], _mode?: string) => { closed(); return this.tx(tab, typeof stores === 'string' ? [stores] : stores); },
      get: async (s: string, key: string) => { const t = db.transaction(s); const v = await t.objectStore(s).get(key); await t.done; return v; },
      getAll: async (s: string, range?: { lower?: string; lowerOpen?: boolean }, n?: number) => { const t = db.transaction(s); const v = await t.objectStore(s).getAll(range, n); await t.done; return v; },
      put: async (s: string, value: unknown, key?: string) => { const t = db.transaction(s, 'readwrite'); await t.objectStore(s).put(value, key); await t.done; },
      delete: async (s: string, key: string) => { const t = db.transaction(s, 'readwrite'); await t.objectStore(s).delete(key); await t.done; },
    };
    return db;
  }

  /** The schema persist.ts made at `version`, with no connection left open (a browser that used an
   * older Chorus, closed since). */
  schema(version: number) {
    void this.open('setup', 'chorus', version, {
      upgrade: (d: unknown, old: number) => {
        const db = d as { createObjectStore(n: string, o?: { keyPath?: string }): void };
        if (old < 1) {
          db.createObjectStore('ops', { keyPath: 'id' });
          db.createObjectStore('kv');
        }
        if (old < 2) db.createObjectStore('blob_uploads', { keyPath: 'hash' });
      },
    }).then((d) => d.close());
  }

  /** Put a value straight in (seeding a browser before any tab opens). */
  seed(store: string, value: unknown, key?: string) {
    const s = this.stores.get(store)!;
    const k = key ?? String((value as Record<string, unknown>)[s.keyPath!]);
    s.data.set(k, structuredClone(value));
  }

  read(store: string, key: string): unknown {
    const v = this.stores.get(store)?.data.get(key);
    return v === undefined ? undefined : structuredClone(v);
  }

  keys(store: string): string[] {
    return [...(this.stores.get(store)?.data.keys() ?? [])].sort();
  }

  private tx(tab: string, stores: string[]) {
    let resolve!: () => void;
    let reject!: (e: unknown) => void;
    const done = new Promise<void>((a, b) => { resolve = a; reject = b; });
    done.catch(() => {});
    const t: Tx = { tab, stores, staged: new Map(), pending: 0, active: false, finished: false, waiting: [], done, resolve, reject, commit: { tab, puts: [], deletes: [] } };
    this.queue.push(t);
    this.advance();
    // nothing asked of it: it commits empty, as IndexedDB does
    turn(() => this.maybeCommit(t));
    const self = this;
    const store = (name: string) => ({
      get: (key: string) => self.request(t, { tab, kind: 'get', store: name, key }, () => self.view(t, name).get(key)),
      getAll: (range?: { lower?: string; lowerOpen?: boolean }, n?: number) =>
        self.request(t, { tab, kind: 'getAll', store: name }, () => {
          const all = [...self.view(t, name).entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
          const kept = all.filter(([k]) => !range || range.lower === undefined || (range.lowerOpen ? k > range.lower : k >= range.lower));
          return kept.slice(0, n ?? kept.length).map(([, v]) => v);
        }),
      put: (value: unknown, key?: string) => {
        const k = key ?? String((value as Record<string, unknown>)[self.stores.get(name)!.keyPath!]);
        return self.request(t, { tab, kind: 'put', store: name, key: k }, () => {
          self.stage(t, name).set(k, structuredClone(value));
          t.commit.puts.push({ store: name, key: k });
          return k;
        });
      },
      delete: (key: string) =>
        self.request(t, { tab, kind: 'delete', store: name, key }, () => {
          self.stage(t, name).set(key, GONE);
          t.commit.deletes.push({ store: name, key });
        }),
      clear: () =>
        self.request(t, { tab, kind: 'clear', store: name }, () => {
          for (const k of self.view(t, name).keys()) { self.stage(t, name).set(k, GONE); t.commit.deletes.push({ store: name, key: k }); }
        }),
    });
    return {
      objectStore: store,
      store: store(stores[0]),
      done,
      abort: () => {
        if (t.finished) return;
        t.finished = true;
        reject(Object.assign(new Error('aborted'), { name: 'AbortError' }));
        this.finish(t);
      },
    };
  }

  /** A transaction's view of a store: what is committed, then what it changed itself. */
  private view(t: Tx, name: string): Map<string, unknown> {
    const out = new Map([...(this.stores.get(name)?.data ?? new Map())].map(([k, v]) => [k, structuredClone(v)]));
    for (const [k, v] of t.staged.get(name) ?? []) {
      if (v === GONE) out.delete(k);
      else out.set(k, structuredClone(v));
    }
    return out;
  }

  private stage(t: Tx, name: string) {
    if (!t.staged.has(name)) t.staged.set(name, new Map());
    return t.staged.get(name)!;
  }

  private request<T>(t: Tx, r: Req, run: () => T): Promise<T> {
    if (t.finished) return Promise.reject(Object.assign(new Error('the transaction is over'), { name: 'TransactionInactiveError' }));
    t.pending++;
    // a failed write is seen through the transaction (`done`), as in IndexedDB; a caller that
    // doesn't await the request itself (`void store.put(…)`) leaves no unhandled rejection
    const out = new Promise<T>((resolve, reject) => {
      // a held-back read is a slow page (the result comes late, the transaction is over); a
      // held-back write is a slow commit (the transaction stays open, and the ones after it wait)
      const held = this.gates.filter((g) => g.when(r)).map((g) => g.open);
      const reading = r.kind === 'get' || r.kind === 'getAll';
      const go = async () => {
        if (!reading) for (const g of held) await g;
        await Promise.resolve();
        if (t.finished) {
          t.pending--;
          reject(Object.assign(new Error('aborted'), { name: 'AbortError' }));
          return;
        }
        if (!reading && this.failing.some((f) => f(r))) {
          t.pending--;
          const full = Object.assign(new Error('the disk is full'), { name: 'QuotaExceededError' });
          t.finished = true;
          t.reject(full);
          this.finish(t);
          reject(full);
          return;
        }
        let v: T;
        try { v = run(); } catch (e) { t.pending--; reject(e); return; }
        t.pending--;
        // more requests may follow in this turn; it commits only after a turn with none
        turn(() => this.maybeCommit(t));
        if (reading && held.length) void Promise.all(held).then(() => resolve(v));
        else resolve(v);
      };
      if (t.active) void go();
      else t.waiting.push(() => void go());
    });
    out.catch(() => {});
    return out;
  }

  private maybeCommit(t: Tx) {
    if (!t.active || t.finished || t.pending > 0) return;
    t.finished = true;
    for (const [name, changes] of t.staged) {
      const data = this.stores.get(name)!.data;
      for (const [k, v] of changes) {
        if (v === GONE) data.delete(k);
        else data.set(k, v);
      }
    }
    if (t.commit.puts.length || t.commit.deletes.length) this.commits.push(t.commit);
    t.resolve();
    this.finish(t);
  }

  private finish(t: Tx) {
    this.queue = this.queue.filter((x) => x !== t);
    this.advance();
  }

  /** One transaction at a time, in the order they were made (overlapping scopes serialise). */
  private advance() {
    const head = this.queue[0];
    if (!head || head.active) return;
    head.active = true;
    for (const w of head.waiting.splice(0)) w();
    turn(() => this.maybeCommit(head));
  }
}

/** A server socket: what the tab sends, and frames the test hands it. */
export class FakeSocket {
  static OPEN = 1;
  static all: FakeSocket[] = [];
  readyState = 0;
  sent: { t: string; [k: string]: unknown }[] = [];
  /** what was sent, as the text that went on the wire */
  raw: string[] = [];
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  constructor() {
    FakeSocket.all.push(this);
    setTimeout(() => { if (this.readyState === 0) { this.readyState = FakeSocket.OPEN; this.onopen?.(); } }, 0);
  }
  send(f: string) { this.raw.push(f); this.sent.push(JSON.parse(f)); }
  close() { this.readyState = 3; }
  frame(f: object) { this.onmessage?.({ data: JSON.stringify(f) }); }
  pushed(): string[] { return this.sent.filter((f) => f.t === 'push').flatMap((f) => (f.ops as Op[]).map((o) => o.id)); }
}

/** The tabs' channel: what one posts, every other one hears (asynchronously). */
export class FakeBus {
  static all: FakeBus[] = [];
  onmessage: ((e: { data: unknown }) => void) | null = null;
  constructor() { FakeBus.all.push(this); }
  postMessage(data: unknown) {
    const c = JSON.parse(JSON.stringify(data));
    for (const b of FakeBus.all) if (b !== this) setTimeout(() => b.onmessage?.({ data: c }), 0);
  }
  close() { FakeBus.all = FakeBus.all.filter((b) => b !== this); }
}

/** Web Locks for one name: a holder, a queue, `ifAvailable`, and the browser taking the lock from
 * a tab that is still open (`steal`: its request's promise rejects with AbortError). */
export class FakeLocks {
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
  steal() {
    const h = this.holder;
    this.holder = 'other';
    if (h && h !== 'other') h.fail(Object.assign(new Error('stolen'), { name: 'AbortError' }));
  }
  /** The browser takes the lock, but the tab that held it hears so only when `tell` is called (its
   * request's promise rejects then): until then it still believes it holds it. */
  stealQuietly(): () => void {
    const h = this.holder;
    this.holder = 'other';
    return () => { if (h && h !== 'other') h.fail(Object.assign(new Error('stolen'), { name: 'AbortError' })); };
  }
  letGo() { this.holder = null; this.next(); }
  private next() { this.queue.shift()?.(); }
}

export type Client = {
  readonly capabilityState: import('./caps').CapabilitySnapshot;
  start(): Promise<void>;
  subscribe(fn: () => void): () => void;
  subscribeProjection(fn: () => void): () => void;
  projection(): { rows: Record<string, Record<string, unknown>> } | null;
  syncIssues(): { id: string; payload: Record<string, unknown> }[];
  revisions(id: string): unknown[];
  heldUntil: Record<string, { op: string; until: number }>;
  cancelHeld(messageId: string): Promise<boolean>;
  dismissIssue(id: string): Promise<boolean>;
  create(kind: string, scope: string, entityId: string | null, payload: unknown): string;
  status: string;
};

export const device = { device_id: 'd1', short_id: '0a', account_id: 'a1', is_admin: false, session: 's1', expires_at: 0, keys: {} };

/** What a test may do around a tab's saves: `afterSave` runs once a save of the tab committed,
 * before the tab's own code goes on (a continuation paused after `tx.done`). */
export type Hooks = { afterSave?: (ch: { ops: { id: string }[] }) => Promise<void> | void };

/** One tab of the browser that `idb` is the storage of. */
export async function tab(name: string, idb: FakeIdb, hooks: Hooks = {}): Promise<Client> {
  vi.resetModules();
  vi.doMock('idb', () => ({ openDB: (n: string, v: number, o: never) => idb.open(name, n, v, o) }));
  vi.doMock('./persist', async (original: () => Promise<Record<string, unknown>>) => {
    const real = (await original()) as { save: (ch: { ops: { id: string }[] }, fence: unknown) => Promise<unknown> };
    return { ...real, save: async (ch: { ops: { id: string }[] }, fence: unknown) => { const r = await real.save(ch, fence); await hooks.afterSave?.(ch); return r; } };
  });
  vi.doMock('./device', () => ({ renew: async (d: unknown) => d, apiBase: () => 'http://chorus.test/api/v1' }));
  vi.doMock('./erase', () => ({ eraseKeptCopy: async () => {}, erasedHere: () => false, forgetErased() {}, forgetTab() {} }));
  vi.doMock('./uploads', () => ({ flushUploads: async () => {}, stageBlob: async () => {} }));
  vi.doMock('./blobs', () => ({ keepStorage: async () => {}, loadBlob: async () => null }));
  vi.doMock('./keep', () => ({ keepEverything: async () => true, fillFiles: async () => {} }));
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { SyncClient } = await import('./client');
  return new SyncClient() as unknown as Client;
}

/** The real `persist.ts` as the tab `name` of `idb`'s browser has it (a tab's own writes). */
export async function persistOf(name: string, idb: FakeIdb): Promise<typeof import('./persist')> {
  vi.resetModules();
  vi.doMock('idb', () => ({ openDB: (n: string, v: number, o: never) => idb.open(name, n, v, o) }));
  vi.doUnmock('./persist');
  return import('./persist');
}

/** What the one builder (D-468) makes from what is saved in `idb` now: the messages shown and the
 * Sync issues, as a cold start would show them. */
export async function fromDisk(idb: FakeIdb): Promise<{ messages: string[]; issues: string[]; revisions: (entity: string) => unknown[] }> {
  vi.resetModules();
  const { loadCore } = await import('../core/index');
  await loadCore(wasmBytes);
  const { WebReplica } = await import('../core/pkg/chorus_wasm.js');
  const r = WebReplica.begin('d1', 10, metaJson(idb), (idb.read('kv', 'hlc') as string | undefined) ?? '');
  r.addRecords(JSON.stringify(idb.keys('ops').map((k) => idb.read('ops', k))));
  while (!r.indexStep(1_000_000)) { /* all of it */ }
  r.adopt('');
  const p = JSON.parse(r.projection()) as { rows: Record<string, Record<string, unknown>> };
  return {
    messages: Object.keys(p.rows.message ?? {}).sort(),
    issues: (JSON.parse(r.syncIssues()) as { id: string }[]).map((i) => i.id).sort(),
    revisions: (entity: string) => JSON.parse(r.revisions(entity)) as unknown[],
  };
}

/** The saved metadata as the core reads it: the text it saved, or an older saved object serialised. */
export function metaJson(idb: FakeIdb): string {
  const m = idb.read('kv', 'meta');
  return typeof m === 'string' ? m : m === undefined || m === null ? '' : JSON.stringify(m);
}

/** The saved metadata, read to look at in a test (never how the app reads it). */
export function metaOf<T = Record<string, unknown>>(idb: FakeIdb): T {
  const text = metaJson(idb);
  return (text ? JSON.parse(text) : undefined) as T;
}

/** The op a saved row holds, read to look at in a test: a record row's `json`, or an older row. */
export function opOf(idb: FakeIdb, id: string): Op | undefined {
  const r = idb.read('ops', id) as { record_format?: number; json?: string } | undefined;
  if (r === undefined) return undefined;
  return (r.record_format === 1 ? JSON.parse(r.json!) : r) as Op;
}

export const SPACE = 'space:0190a000-0000-7000-8000-00000000000a';
export const CHANNEL = '0190a000-0000-7000-8000-00000000000c';

/** A browser enrolled as device d1 of account a1, holding M1, M2 (this account) and M3 (another
 * account, a2), all confirmed under epoch e1. Made with the real core, stamped as the server would. */
export async function seededBrowser(): Promise<{ idb: FakeIdb; m: Op[] }> {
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
  const idb = new FakeIdb();
  // the schema an older Chorus (version 2) made: every tab opening it upgrades it first
  idb.schema(2);
  for (const o of m) idb.seed('ops', o);
  idb.seed('kv', device, 'device');
  idb.seed('kv', { epoch: 'e1', cursors: { [SPACE]: 3 }, scopes: [SPACE], local_order: [], rejected: {}, restoring: [], account: 'a1' }, 'meta');
  return { idb, m };
}

export const welcome = (epoch: string, reconcile: boolean, scopes = [SPACE]) => ({
  t: 'welcome', server_time: Date.now(), epoch, account_id: 'a1', offset_ms: 0, scopes, max_seq: {}, reconcile, core_min: '',
});

/** Every browser global a tab uses, fresh; returns the lock manager. */
export function browser(): FakeLocks {
  FakeSocket.all = [];
  FakeBus.all = [];
  const locks = new FakeLocks();
  vi.stubGlobal('WebSocket', FakeSocket);
  vi.stubGlobal('BroadcastChannel', FakeBus);
  vi.stubGlobal('navigator', { onLine: true, locks });
  vi.stubGlobal('location', { protocol: 'http:', host: 'chorus.test', reload() {} });
  vi.stubGlobal('localStorage', { getItem: () => null, setItem() {}, removeItem() {} });
  vi.stubGlobal('addEventListener', () => {});
  vi.stubGlobal('document', { hidden: false, addEventListener() {} });
  vi.stubGlobal('IDBKeyRange', { lowerBound: (lower: string, lowerOpen = false) => ({ lower, lowerOpen }) });
  return locks;
}

/** Let `n` turns pass. Each moves the fake clock by 1 ms: a 0 ms timer set while timers run (a
 * message on the tabs' channel posted from a socket frame) is due 1 ms later under fake timers. */
export const settle = async (n = 8) => {
  for (let i = 0; i < n; i++) {
    await vi.advanceTimersByTimeAsync(1);
    await new Promise<void>((r) => realImmediate(r));
  }
};

/** What `tab` wrote to the shared state (not only its own new ops): metadata, the clock, the
 * snapshot, or a removal. */
export const sharedWrites = (idb: FakeIdb, tab: string) =>
  idb.commits.filter((c) => c.tab === tab && (c.deletes.length > 0 || c.puts.some((p) => p.store === 'kv' && ['meta', 'hlc', 'snapshot'].includes(p.key))));
