// IndexedDB persistence for the replica (write-behind; docs/CLIENTS.md §4).
import { openDB, type IDBPDatabase, type IDBPTransaction } from 'idb';

export interface DeviceRecord {
  device_id: string;
  short_id: string;
  account_id: string;
  is_admin?: boolean;
  session: string;
  expires_at: number;
  /** Non-extractable CryptoKeyPair (structured-clonable into IndexedDB). */
  keys: CryptoKeyPair;
  /** The server signed this device out (D-152, D-153): the browser shows onboarding, and keeps
   * this copy until `wipe_at` (server time; `offset` = server − this clock when it was learned). */
  signed_out?: SignedOut;
}

export interface SignedOut {
  at: number | null;
  /** null: nothing is erased on a timer (an older server, or a key that no longer matches) */
  wipe_at: number | null;
  offset: number;
}

/**
 * A saved row as the core writes it (D-488 phase 2C): the record's id (the key), the format, and the
 * whole record as Rust serialised it. `json` is stored and handed back as the string it is, never
 * parsed here: a receipt's bytes and numbers no JavaScript number can hold survive only that way.
 */
export interface SavedRow {
  id: string;
  record_format: 1;
  json: string;
}

/** A row an older Chorus saved: the op as a plain object. Read as it is (the core serialises it once,
 * as before) until a save rewrites it; never converted here. */
export type LegacyRow = { id: string; [k: string]: unknown };

/** What the `ops` store holds: either form, side by side, until every row has been rewritten. */
export type StoredRow = SavedRow | LegacyRow;

/** The key a receipt sits under in a record (`server_auth::EVIDENCE_FIELD`). */
export const EVIDENCE_FIELD = 'server_auth';

export const isSavedRow = (r: unknown): r is SavedRow => {
  if (!r || typeof r !== 'object' || Array.isArray(r)) return false;
  const o = r as Record<string, unknown>;
  return typeof o.id === 'string' && o.record_format === 1 && typeof o.json === 'string' && Object.keys(o).length === 3;
};

/** A row in the older form the core may read as an unsigned op: an object with an id, not a record
 * row, and claiming no receipt. An older Chorus could never save a receipt, so an old object that
 * claims one is damaged: it is kept where it is and never handed to the core as evidence (relay
 * design §3, "never infer evidence from an old object"). */
export const isLegacyRow = (r: unknown): r is LegacyRow => {
  if (!r || typeof r !== 'object' || Array.isArray(r)) return false;
  const o = r as Record<string, unknown>;
  return typeof o.id === 'string' && !('record_format' in o) && !(EVIDENCE_FIELD in o);
};

/**
 * The core's change packet (`takeRecordChanges`, version 2): rows to put, ids to delete, the metadata
 * as text when it changed, the clock, and which of the rows this device wrote itself and has not
 * sent (`local_ids`: the only ones the journal and another tab may be handed).
 */
export interface RecordChanges {
  v: 2;
  ops: SavedRow[];
  removed: string[];
  meta_json?: string;
  hlc_last: string;
  local_ids: string[];
}

/** The packet `text`, checked: another version, or a row that isn't a record row, is refused (the
 * core and this code disagree; nothing of it is saved). The rows' `json` stays a string. */
export function readChanges(text: string): RecordChanges {
  const c = JSON.parse(text) as Partial<RecordChanges> & { v?: unknown };
  const strings = (a: unknown): a is string[] => Array.isArray(a) && a.every((x) => typeof x === 'string');
  if (c?.v !== 2) throw new Error(`unknown change packet version ${String(c?.v)}`);
  if (!Array.isArray(c.ops) || !c.ops.every(isSavedRow) || !strings(c.removed) || !strings(c.local_ids) ||
    typeof c.hlc_last !== 'string' || (c.meta_json !== undefined && typeof c.meta_json !== 'string')) {
    throw new Error('a malformed change packet');
  }
  return c as RecordChanges;
}

/** What one save writes: rows (record rows; older rows only from the older journal), removals, the
 * metadata text when it changed, and the clock. */
export interface Changes {
  ops: StoredRow[];
  /** ops this device no longer holds (the account lost sight of them; SYNC.md §4.2) */
  removed?: string[];
  /** the core's metadata as its text (`meta_json`): stored as the string it is */
  meta_json?: string;
  /** the chats this account lost (`lostChats().since`) once all of this is applied; absent: not known now */
  lost?: Record<string, number>;
  hlc_last: string;
}

/** The saved metadata as the text the core reads: what the core wrote, or (saved by an older
 * Chorus) the object serialised once; `''` when nothing is saved. */
export function metaText(saved: unknown): string {
  if (typeof saved === 'string') return saved;
  return saved === undefined || saved === null ? '' : JSON.stringify(saved);
}

export interface BlobUpload {
  hash: string;
  blob: Blob;
  mime: string;
  account_id: string;
  /** The server refused it for good (`retry: false`): the bytes stay on this device and Sync issues
   * offers Retry, instead of the uploader retrying it every ten seconds. */
  blocked?: { code: string; message: string; at: number };
}

const DB = 'chorus';
/**
 * The storage format this code reads and writes. 3: saved rows may be the core's record rows
 * (`{id, record_format: 1, json}`) and the metadata its text (D-488 phase 2C). Older code (2) cannot
 * read them, and IndexedDB refuses it once the database is at 3 (`VersionError`): the version is the
 * fence that keeps an older tab or a stale cached bundle from writing rows it does not understand.
 * 4: saved rows may be of a chat this account lost (D-453, SYNC §6.5 "A lost chat"), which 3 would show
 * again, offer to the server or let go of. Nothing is stated to a server (`access1`) before this fence.
 */
export const DB_VERSION = 4;
let dbp: Promise<IDBPDatabase> | null = null;

/** Why this tab's storage is waiting or gone: `blocked`, a tab of an older Chorus holds the database
 * open, and this one waits until it closes; `newer`, a newer Chorus upgraded it in another tab, and
 * this tab must reload. `null`: neither (any more). */
export type StorageWait = 'blocked' | 'newer' | null;
/** (An array, not a Set: `.add(` and `.delete(` in this file are IndexedDB writes to the fence scan.) */
let waitListeners: ((w: StorageWait) => void)[] = [];
let storageWait: StorageWait = null;

function waiting(w: StorageWait): void {
  if (storageWait === 'newer') return; // only a reload ends that
  storageWait = w;
  for (const l of waitListeners) l(w);
}

/** Be told when this tab's storage waits for older tabs to close, or was upgraded by a newer Chorus. */
export function onStorageWait(listener: (w: StorageWait) => void): () => void {
  waitListeners = [...waitListeners, listener];
  if (storageWait) listener(storageWait);
  return () => { waitListeners = waitListeners.filter((l) => l !== listener); };
}

/** A newer Chorus upgraded the database (or the browser closed it): nothing more is read or written
 * through this tab's handle, so every fenced write and send of it fails from now on. */
class StorageGone extends Error {
  constructor() {
    super('a newer Chorus updated this browser\'s storage: reload this tab');
    this.name = 'StorageGone';
  }
}

/**
 * The schema steps. Each creates what a version adds and changes no saved data: 3 and 4 add nothing at all,
 * since older rows and metadata stay readable as they are (the core reads both forms) until a save
 * rewrites them. A step that fails or is interrupted aborts the whole upgrade, and the database
 * stays at the old version with all of its data (IndexedDB's versionchange transaction).
 */
export function upgradeSchema(d: { createObjectStore(name: string, o?: { keyPath?: string }): unknown }, oldVersion: number): void {
  if (oldVersion < 1) {
    d.createObjectStore('ops', { keyPath: 'id' });
    d.createObjectStore('kv');
  }
  if (oldVersion < 2) d.createObjectStore('blob_uploads', { keyPath: 'hash' });
  // 2 → 3 and 3 → 4: nothing to create or rewrite (see DB_VERSION)
}

function db(): Promise<IDBPDatabase> {
  if (!dbp) {
    const opening = openDB(DB, DB_VERSION, {
      upgrade: (d, oldVersion) => upgradeSchema(d, oldVersion),
      // a tab of an older Chorus holds the database open: wait for it to close (never delete or
      // clear anything, and never open a second replica meanwhile), and say so
      blocked: () => waiting('blocked'),
      // a newer Chorus wants to upgrade: let it, and stop here (this tab must reload)
      blocking: () => {
        void opening.then((d) => d.close());
        dbp = Promise.reject(new StorageGone());
        dbp.catch(() => {});
        waiting('newer');
      },
      // the browser closed it (storage cleared, a crash): the next read opens it again
      terminated: () => { if (storageWait !== 'newer') dbp = null; },
    });
    const opened: Promise<IDBPDatabase> = opening.then(
      (d) => {
        if (storageWait === 'blocked') waiting(null);
        return d;
      },
      (e) => {
        // a failed or interrupted open changed nothing: the next read tries again
        if (dbp === opened) dbp = null;
        throw e;
      },
    );
    dbp = opened;
  }
  return dbp;
}

/** The last projection the UI showed and the op copies it came from (CLIENTS.md §4.3). */
export interface Snapshot {
  /** The durable state save this projection represents. Absent in older caches. */
  commit?: number;
  projection: string;
  /** the core's `projectionDigest()` when it was taken */
  digest: string;
  /** the core's `shownKey()` when it was taken: what the read rule depended on (SYNC §6.5) */
  shown?: string;
  /** the core's `lostChats()` when it was taken, so a lost chat is listed as soon as the others */
  lost?: string;
  at: number;
}

export interface Head {
  device: DeviceRecord | null;
  /** the saved metadata as the core's text (`metaText`); `''` when none */
  meta: string;
  hlc: string;
  snapshot: Snapshot | null;
  /** How many changes of the shared state the syncing tabs committed (`save`): a tab that doesn't
   * sync knows from it whether what it was built from is still the newest (SYNC §6.5). */
  commit: number;
  /** Which copy of the database this is (the grant's `store`, renewed by a wipe): a tab's own-ops
   * fence carries the one it opened. */
  store: string;
}

/**
 * The commit count: raised by every save of the syncing tab that changed the shared state (ops,
 * removals, metadata), in the same transaction. The syncing tab tells the others the new count
 * (`changed`), and a tab that doesn't sync builds its replica again from what is saved whenever it
 * hears of a count above the one it was built from (D-481).
 */
const COMMIT = 'commit';

type ReadTx = IDBPTransaction<unknown, string[], 'readonly'>;

/** One read-only transaction: what `body` reads is one state of the disk (no write lands between
 * two of its reads). The only other transaction in this file besides `write`'s. */
async function read<T>(stores: string[], body: (tx: ReadTx) => Promise<T>): Promise<T> {
  const tx = (await db()).transaction(stores, 'readonly') as unknown as ReadTx;
  const out = await body(tx);
  await tx.done;
  return out;
}

/** Everything but the ops — the device, the metadata, the clock, the snapshot and the commit count —
 * in ONE transaction, so they are one state of the disk (SYNC §6.5): enough to show the app from a
 * snapshot at once, checked against the metadata and commit read with it. */
export async function loadHead(): Promise<Head> {
  const head = await read(['kv'], async (tx) => {
    const kv = tx.objectStore('kv');
    const [device, meta, hlc, snapshot, commit, grant] = await Promise.all([
      kv.get('device'),
      kv.get('meta'),
      kv.get('hlc'),
      kv.get('snapshot'),
      kv.get(COMMIT),
      kv.get(GRANT),
    ]);
    return {
      device: device ?? null,
      meta: metaText(meta),
      hlc: hlc ?? '',
      snapshot: snapshot ?? null,
      commit: (commit as number | undefined) ?? 0,
      store: (grant as Grant | undefined)?.store ?? '',
    };
  });
  opened ??= head.store;
  return head;
}

/** The copy of the database this tab opened: the `store` of its first head read (a tab is one
 * instance of this module). Every write this tab makes on behalf of the account — the device record,
 * a device setting, a staged upload — carries it (`onBehalf`), and is refused once a wipe renewed the
 * store, whatever the write waited on meanwhile (Kimi r12 finding 2). */
let opened: string | null = null;

/** Never a stored `store`: what a write on behalf of the account carries in a tab that has not read
 * the head yet (it is refused). */
const UNOPENED = 'unopened';

/** A write on behalf of the account this tab opened, made now or once what it waits on is done (a
 * renewal's round trip, a file being hashed): `device`, the record of the device `device` only;
 * `setting`, this device's setting; `upload`, a file staged for `account`. Its transaction aborts
 * (`FenceLost`) unless the database is still the copy the tab opened and, when named, the stored
 * device is still `device` and belongs to `account`: a wipe and a new enrolment both move them. */
export function onBehalf(what: 'device' | 'setting' | 'upload', of: { device?: string; account?: string } = {}): Fence {
  return { owner: what, store: opened ?? UNOPENED, ...of };
}

/** The fence of an enrolment: it saves a new device record into the copy that is there when it
 * starts (after the erasure that made room for it, if any), and is refused if another wipe lands
 * before it is saved. */
export async function enrolling(): Promise<Fence> {
  const grant = await read(['kv'], async (tx) => (await tx.objectStore('kv').get(GRANT)) as Grant | undefined);
  return { owner: 'enrol', store: grant?.store ?? '' };
}

/** The commit count now. A build reads the head and its op slices in separate transactions, so it
 * reads this again after the last slice: a build whose slices are of a later commit than its head is
 * discarded, never installed (CLIENTS §4: a displayed replica is one commit). */
export async function loadCommit(): Promise<number> {
  return read(['kv'], async (tx) => ((await tx.objectStore('kv').get(COMMIT)) as number | undefined) ?? 0);
}

/** Up to `n` saved rows with ids after `after`, in id order (a slice of the replica), as they are
 * stored: record rows and older rows side by side. */
export async function loadOps(after: string | undefined, n: number): Promise<StoredRow[]> {
  const range = after === undefined ? undefined : IDBKeyRange.lowerBound(after, true);
  return (await db()).getAll('ops', range, n);
}

// Only read the new answers, never the account log. A local row has no server sequence yet.
export async function answersTaken(ids: string[]): Promise<boolean> {
  const rows = await read(['ops'], (tx) => Promise.all(ids.map((id) => tx.objectStore('ops').get(id))));
  return rows.every(row => {
    const op = isSavedRow(row) ? JSON.parse(row.json) : row;
    return typeof op?.seq === 'number' && op.seq > 0;
  });
}

/** A setting that belongs to this device only (never synced). */
export async function deviceSetting<T>(key: string): Promise<T | undefined> {
  return (await db()).get('kv', `setting:${key}`);
}

/**
 * The lock grant (SYNC §6.5 fencing, CLIENTS §4.1), kept with the metadata it guards: `gen`, a
 * counter that only grows (the order: the server keeps the newest it has seen, D-481), `token`, a
 * fresh random 128-bit value per grant (what the fence compares), and `store`, a random value that
 * names this copy of the database and changes only when it is wiped. The syncing tab is whoever
 * holds the CURRENT grant. A tab the Web Lock is granted to claims a new one (`claimGeneration`)
 * before it reads anything; every write of the shared sync state checks it first (`write`). A wipe
 * clears everything else but never this record: it claims a new grant and a new `store` itself, so
 * no write fenced before the wipe — the syncing tab's, or another tab's own ops — can land after it,
 * whatever generation a later enrolment's first tab gets (Kimi r11 finding 4).
 */
const GRANT = 'lock_grant';
/** Before the grant record: the bare counter (read once, when the next grant is claimed). */
const LEGACY_GENERATION = 'lock_generation';

interface Grant {
  gen: number;
  token: string;
  store: string;
}

/** A fresh random 128-bit value, as hex. */
function random128(): string {
  return [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/** Who writes. `{ gen, token }`: the syncing tab, with the grant it claimed; the transaction aborts
 * unless that is still the stored one. `{ open, store }`: a tab that doesn't sync writing the ops it
 * made (`own-ops`: added, never over a stored copy), or every tab of a browser without Web Locks
 * (`no-web-locks`: all of them sync, as before) — aborted unless the database is still the copy the
 * tab opened (`store`, renewed by a wipe). `{ owner, store }`: a write on behalf of the account
 * (`onBehalf`: the device record, a setting, an upload; `enrolling`: a new device record), aborted
 * unless the database is still that copy and the stored device the one named. `{ open }`: only the
 * two writes that move the fence itself, `claim` (the grant) and `wipe`; no store is written with an
 * open fence (Kimi r12 finding 2). */
export type Fence =
  | { gen: number; token: string }
  | { open: 'own-ops' | 'no-web-locks'; store: string }
  | { owner: 'device' | 'setting' | 'upload' | 'enrol'; store: string; device?: string; account?: string }
  | { open: 'claim' | 'wipe' };

/** A fenced write found that another tab claimed the lock, or the database was wiped: nothing of
 * it was written. */
export class FenceLost extends Error {
  constructor() {
    super('another tab of this browser syncs now');
    this.name = 'FenceLost';
  }
}

type WriteTx = IDBPTransaction<unknown, string[], 'readwrite'>;

/** The two writes that move the fence itself: ordered by IndexedDB, checked by nothing else. */
const unfenced = (fence: Fence): boolean => 'open' in fence && (fence.open === 'claim' || fence.open === 'wipe');

/** Whether the stored grant (and, for a write on behalf of the account, the stored device) still
 * admits `fence`. Every fence but `claim` and `wipe` is checked; those two never come here. */
function admits(grant: Grant | undefined, dev: DeviceRecord | undefined, fence: Fence): boolean {
  if ('gen' in fence) return grant?.gen === fence.gen && grant.token === fence.token;
  if (!('store' in fence) || (grant?.store ?? '') !== fence.store) return false;
  if (!('owner' in fence)) return true;
  if (fence.device !== undefined && dev?.device_id !== fence.device) return false;
  return fence.account === undefined || dev?.account_id === fence.account;
}

const namesDevice = (fence: Fence): boolean => 'owner' in fence && (fence.device !== undefined || fence.account !== undefined);

/**
 * THE one way anything in `web/src/lib/sync/` writes IndexedDB (a source scan holds every other
 * write to it: `fenced_writes_choke_point.rs`). One transaction. With a fence that carries a grant
 * or a store, the stored grant is read first, and the whole transaction aborts (throwing
 * `FenceLost`) unless it admits the fence. IndexedDB runs transactions over the same store one after
 * another in the order they were made, so a tab that claimed the grant reads only after every write
 * fenced with the old one has committed, and every such write made after that fails.
 */
async function write(stores: string[], fence: Fence, body: (tx: WriteTx) => void | Promise<void>): Promise<void> {
  const d = await db();
  const fenced = !unfenced(fence);
  const scope = fenced && !stores.includes('kv') ? [...stores, 'kv'] : stores;
  const tx = d.transaction(scope, 'readwrite') as unknown as WriteTx;
  if (fenced) {
    const kv = tx.objectStore('kv');
    const grant = (await kv.get(GRANT)) as Grant | undefined;
    const dev = namesDevice(fence) ? ((await kv.get('device')) as DeviceRecord | undefined) : undefined;
    if (!admits(grant, dev, fence)) {
      tx.abort();
      await tx.done.catch(() => {});
      throw new FenceLost();
    }
  }
  await body(tx);
  await tx.done;
}

/** Claim a new grant (the Web Lock was just granted to this tab): the fence it gives. */
export async function claimGeneration(): Promise<{ gen: number; token: string }> {
  let grant!: Grant;
  await write(['kv'], { open: 'claim' }, async (tx) => {
    const kv = tx.objectStore('kv');
    const old = (await kv.get(GRANT)) as Grant | undefined;
    const gen = old?.gen ?? (((await kv.get(LEGACY_GENERATION)) as number | undefined) ?? 0);
    grant = { gen: gen + 1, token: random128(), store: old?.store ?? '' };
    await kv.put(grant, GRANT);
  });
  return { gen: grant.gen, token: grant.token };
}

/** Whether `fence` still holds: a read, right before a socket write (`sendFenced`) or opening one,
 * or before a file goes into the offline cache (which is not IndexedDB). */
export async function fenceHolds(fence: Fence): Promise<boolean> {
  if (unfenced(fence)) return true;
  return read(['kv'], async (tx) => {
    const kv = tx.objectStore('kv');
    const grant = (await kv.get(GRANT)) as Grant | undefined;
    const dev = namesDevice(fence) ? ((await kv.get('device')) as DeviceRecord | undefined) : undefined;
    return admits(grant, dev, fence);
  });
}

/** This device's setting `key`, in the copy this tab opened (`onBehalf('setting')`). */
export async function saveDeviceSetting(key: string, value: unknown, fence: Fence): Promise<void> {
  await write(['kv'], fence, (tx) => void tx.objectStore('kv').put(value, `setting:${key}`));
}

export async function saveSnapshot(snapshot: Snapshot, fence: Fence): Promise<void> {
  await write(['kv'], fence, async (tx) => {
    const kv = tx.objectStore('kv');
    const commit = ((await kv.get(COMMIT)) as number | undefined) ?? 0;
    if (snapshot.commit === commit) await kv.put(snapshot, 'snapshot');
  });
}

/** Save `ch`. The syncing tab (`{ gen }`, or `no-web-locks`): its rows, removals, metadata text and
 * clock in one transaction, with the commit count raised when any of the first three changed (the new
 * count is returned: the syncing tab tells the other tabs). A tab that doesn't sync (`own-ops`, SYNC
 * §6.1): the rows it wrote itself, each only if no copy is stored (another tab's copy is never
 * replaced), and nothing of the shared metadata (null). Rows are stored as given: a record row's
 * `json` is never parsed or rewritten. */
export async function save(ch: Changes, fence: Fence): Promise<number | null> {
  if ('open' in fence && fence.open === 'own-ops') {
    if (!ch.ops.length) return null;
    await write(['ops'], fence, async (tx) => {
      const ops = tx.objectStore('ops');
      await Promise.all(ch.ops.map(async (o) => { if ((await ops.get(o.id)) === undefined) await ops.put(o); }));
    });
    return null;
  }
  let commit: number | null = null;
  await write(['ops', 'kv'], fence, async (tx) => {
    const ops = tx.objectStore('ops');
    for (const o of ch.ops) void ops.put(o);
    for (const id of ch.removed ?? []) void ops.delete(id);
    const kv = tx.objectStore('kv');
    if (ch.meta_json !== undefined) void kv.put(ch.meta_json, 'meta');
    // for the service worker, which has no core to ask (plugins/service-worker.ts)
    if (ch.lost) void kv.put(ch.lost, 'lost');
    void kv.put(ch.hlc_last, 'hlc');
    if (ch.ops.length || ch.removed?.length || ch.meta_json !== undefined) {
      commit = (((await kv.get(COMMIT)) as number | undefined) ?? 0) + 1;
      await kv.put(commit, COMMIT);
    }
  });
  return commit;
}

/** The ids a start took from the older journal (`chorus-unsaved-ops`), kept in `kv`: that journal is
 * never written (an older tab may be writing it, r17 H2), so this is what says an entry of it was
 * imported already. Cleared with the rest by a wipe: a new enrolment has another clock node, and the
 * core imports only entries of this device's node (`legacyJournalOwn`). */
export const LEGACY_IMPORTED = 'legacy-journal-imported';

/** What a start puts back from the journals (`importJournalled`): the rows to put, and the ids of
 * the older journal it takes now (recorded beside them). */
export interface Recovery {
  puts: StoredRow[];
  consumed: string[];
}

/** What the journals hold, into IndexedDB at a start (`own-ops`, before anything is read), in one
 * transaction: every id the journals name (`ids`) is read first; then `plan` decides, from the rows
 * stored under them (`stored`, compared by body, r19) and which older-journal ids a start already took (`imported`,
 * `LEGACY_IMPORTED`), what goes in; nothing is put before every source of an id was seen (r18). The
 * older-journal ids taken now are recorded in the same transaction: a row imported once and removed
 * later never comes back from that journal, and two tabs starting at once import an entry once. */
export async function importJournalled(ids: string[], plan: (stored: ReadonlyMap<string, StoredRow>, imported: ReadonlySet<string>) => Recovery, fence: Fence): Promise<void> {
  if (!ids.length) return;
  await write(['ops', 'kv'], fence, async (tx) => {
    const ops = tx.objectStore('ops');
    const kv = tx.objectStore('kv');
    const [had, found] = await Promise.all([kv.get(LEGACY_IMPORTED) as Promise<string[] | undefined>, Promise.all(ids.map((id) => ops.get(id)))]);
    const before = had ?? [];
    const stored = new Map<string, StoredRow>();
    ids.forEach((id, i) => { if (found[i] !== undefined) stored.set(id, found[i] as StoredRow); });
    const { puts, consumed } = plan(stored, new Set(before));
    for (const o of puts) void ops.put(o);
    const fresh = consumed.filter((id) => !before.includes(id));
    if (fresh.length) void kv.put([...before, ...fresh], LEGACY_IMPORTED);
  });
}

/** The device record: a renewal or a sign-out of the device it names (`onBehalf('device', {
 * device })`), or an enrolment (`enrolling`). Signed out, nothing may be told of the kept copy: what the
 * service worker reads goes with it (it checks the record too, for a save that lands after this one). */
export async function saveDevice(dev: DeviceRecord, fence: Fence): Promise<void> {
  await write(['kv'], fence, (tx) => {
    const kv = tx.objectStore('kv');
    void kv.put(dev, 'device');
    if (dev.signed_out) void kv.delete('lost');
  });
}

/** A file staged for its account (`onBehalf('upload', { account })`, taken when staging began). */
export async function queueBlob(upload: BlobUpload, fence: Fence): Promise<void> {
  await write(['blob_uploads'], fence, (tx) => void tx.objectStore('blob_uploads').put(upload));
}

export async function pendingBlobs(): Promise<BlobUpload[]> {
  return (await db()).getAll('blob_uploads');
}

export async function pendingBlob(hash: string): Promise<Blob | undefined> {
  return ((await db()).get('blob_uploads', hash) as Promise<BlobUpload | undefined>).then((r) => r?.blob);
}

export async function uploadedBlob(hash: string, fence: Fence): Promise<void> {
  await write(['blob_uploads'], fence, (tx) => void tx.objectStore('blob_uploads').delete(hash));
}

/** The server refused this upload for good (a quota, a suspension, a bad hash): keep the bytes and
 * the reason, so Sync issues can show it and the uploader stops retrying it every ten seconds. */
export async function blockBlob(hash: string, code: string, message: string, at: number, fence: Fence): Promise<void> {
  await write(['blob_uploads'], fence, async (tx) => {
    const store = tx.objectStore('blob_uploads');
    const upload = (await store.get(hash)) as BlobUpload | undefined;
    if (upload) await store.put({ ...upload, blocked: { code, message, at } });
  });
}

/** A writable welcome releases the whole account queue before any network request. */
export async function releaseUpgradedBlobs(account: string, fence: Fence): Promise<void> {
  await write(['blob_uploads'], fence, async (tx) => {
    const store = tx.objectStore('blob_uploads');
    for (const upload of (await store.getAll()) as BlobUpload[]) {
      if (upload.account_id !== account || upload.blocked?.code !== 'upgrade_required') continue;
      delete upload.blocked;
      await store.put(upload);
    }
  });
}

/** Clear that refusal: the next flush tries this upload again (the person's Retry). */
export async function retryBlob(hash: string, fence: Fence): Promise<void> {
  await write(['blob_uploads'], fence, async (tx) => {
    const store = tx.objectStore('blob_uploads');
    const upload = (await store.get(hash)) as BlobUpload | undefined;
    if (upload) await store.put({ hash: upload.hash, blob: upload.blob, mime: upload.mime, account_id: upload.account_id });
  });
}

/** The uploads the server refused for good, which the person can retry. */
export async function blockedBlobs(): Promise<BlobUpload[]> {
  return ((await pendingBlobs()) as BlobUpload[]).filter((u) => u.blocked);
}

/**
 * The sealing keyring's rows (ENCRYPTION §4.10; `lib/seal/keyring.ts` validates them, this file
 * stores and returns them unread), kept in `kv` beside the replica under names that start with
 * `seal-`. They live here, not in a database of their own, so that every write of them is a fenced
 * `write` like any other (D-481): a tab the lock was taken from, or one whose copy was wiped since,
 * cannot put a stale device record, pin or key over a newer one. A wipe (D-152) clears them with the
 * rest. Reads are plain, as every read here is: the service worker reads keys too.
 *
 * Only the syncing tab writes them, under the grant it claimed (`KeyringFence`): a write on behalf
 * of the device (`onBehalf`) or of a tab's own ops is admitted by the copy's `store` alone, which a
 * lock handover does not change, so it would let a tab that lost the lock put an older pin back.
 * A browser without Web Locks has no grant, and does not seal (ENCRYPTION §4.10).
 */
export type KeyringFence = { gen: number; token: string };

/** Refuse anything but a grant at run time too: a cast cannot widen what a keyring write accepts. */
function grantOnly(fence: KeyringFence): KeyringFence {
  const f = fence as Fence;
  if (!f || typeof f !== 'object' || !('gen' in f) || typeof f.gen !== 'number' || typeof f.token !== 'string') {
    throw new FenceLost();
  }
  return { gen: f.gen, token: f.token };
}
export const KEYRING_PREFIX = 'seal-';
/** Every name that starts with `prefix`: from it (included) to the prefix with its last code unit
 * raised by one (excluded), e.g. `seal-` to `seal.`, so no name under it falls outside the range. */
const keyringRange = (prefix: string): IDBKeyRange =>
  IDBKeyRange.bound(prefix, prefix.slice(0, -1) + String.fromCharCode(prefix.charCodeAt(prefix.length - 1) + 1), false, true);

/** A keyring name, or an error: these exports read and write `seal-` rows only, never the grant
 * (`lock_grant`, the syncing tab's fence), the device record (its session) or anything else in `kv`. */
function keyringName(name: string): string {
  if (typeof name !== 'string' || !name.startsWith(KEYRING_PREFIX)) throw new Error(`not a keyring name: ${String(name)}`);
  return name;
}

/** The rows stored under `names`, in that order (`undefined` where there is none), in one transaction. */
export async function keyringGet(names: readonly string[]): Promise<unknown[]> {
  names.forEach(keyringName);
  return read(['kv'], async (tx) => {
    const kv = tx.objectStore('kv');
    return Promise.all(names.map((n) => kv.get(n) as Promise<unknown>));
  });
}

/** Whether a row is stored under `name`, and its value. IndexedDB answers `undefined` both for no
 * row and for a row that holds `undefined`, so presence is read with a cursor. */
export async function keyringFind(name: string): Promise<{ found: boolean; value: unknown }> {
  keyringName(name);
  return read(['kv'], async (tx) => {
    const cursor = await tx.objectStore('kv').openCursor(IDBKeyRange.only(name));
    return cursor ? { found: true, value: cursor.value as unknown } : { found: false, value: undefined };
  });
}

/** Every row whose name starts with `prefix` (itself under `seal-`), in name order, as `[name,
 * value]`: the caller checks that a row is stored under the name its value says. */
export async function keyringScan(prefix: string): Promise<[string, unknown][]> {
  keyringName(prefix);
  return read(['kv'], async (tx) => {
    const kv = tx.objectStore('kv');
    // one transaction, one range: both lists are in key order, so they pair up
    const [names, values] = await Promise.all([kv.getAllKeys(keyringRange(prefix)), kv.getAll(keyringRange(prefix))]);
    return names.map((n, i) => [String(n), values[i] as unknown] as [string, unknown]);
  });
}

/** Store a keyring row under the syncing tab's grant; `FenceLost` and nothing written if it no
 * longer holds (or is not a grant). */
export async function keyringPut(name: string, value: unknown, fence: KeyringFence): Promise<void> {
  keyringName(name);
  const grant = grantOnly(fence);
  await write(['kv'], grant, (tx) => void tx.objectStore('kv').put(value, name));
}

/** Every keyring row gone, under the syncing tab's grant, in one transaction (the rest of `kv` stays). */
export async function keyringErase(fence: KeyringFence): Promise<void> {
  const grant = grantOnly(fence);
  await write(['kv'], grant, (tx) => void tx.objectStore('kv').delete(keyringRange(KEYRING_PREFIX)));
}

/** Every store of this browser's copy. Only `erase.ts` calls it (D-152). The grant record stays and
 * moves on — a new generation, a new token and a new `store` — and the commit count keeps growing:
 * every write fenced before the wipe, queued anywhere, is refused after it (Kimi r11 finding 4). */
export async function wipe(): Promise<void> {
  await write(['ops', 'kv', 'blob_uploads'], { open: 'wipe' }, async (tx) => {
    const kv = tx.objectStore('kv');
    const old = (await kv.get(GRANT)) as Grant | undefined;
    const gen = old?.gen ?? (((await kv.get(LEGACY_GENERATION)) as number | undefined) ?? 0);
    const commit = ((await kv.get(COMMIT)) as number | undefined) ?? 0;
    await Promise.all([tx.objectStore('ops').clear(), kv.clear(), tx.objectStore('blob_uploads').clear()]);
    await kv.put({ gen: gen + 1, token: random128(), store: random128() } satisfies Grant, GRANT);
    await kv.put(commit + 1, COMMIT);
  });
}
