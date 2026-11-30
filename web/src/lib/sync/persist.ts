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

export interface Changes {
  ops: { id: string }[];
  /** ops this device no longer holds (the account lost sight of them; SYNC.md §4.2) */
  removed?: string[];
  meta?: unknown;
  hlc_last: string;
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
let dbp: Promise<IDBPDatabase> | null = null;

function db(): Promise<IDBPDatabase> {
  if (!dbp) {
    dbp = openDB(DB, 2, {
      upgrade(d, oldVersion) {
        if (oldVersion < 1) {
          d.createObjectStore('ops', { keyPath: 'id' });
          d.createObjectStore('kv');
        }
        if (oldVersion < 2) d.createObjectStore('blob_uploads', { keyPath: 'hash' });
      },
    });
  }
  return dbp;
}

/** The last projection the UI showed and the op copies it came from (CLIENTS.md §4.3). */
export interface Snapshot {
  projection: string;
  /** the core's `projectionDigest()` when it was taken */
  digest: string;
  /** the core's `shownKey()` when it was taken: what the read rule depended on (SYNC §6.5) */
  shown?: string;
  at: number;
}

export interface Head {
  device: DeviceRecord | null;
  meta: unknown | null;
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
 * snapshot at once, checked against the metadata read with it. */
export async function loadHead(): Promise<Head> {
  return read(['kv'], async (tx) => {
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
      meta: meta ?? null,
      hlc: hlc ?? '',
      snapshot: snapshot ?? null,
      commit: (commit as number | undefined) ?? 0,
      store: (grant as Grant | undefined)?.store ?? '',
    };
  });
}

/** The commit count now. A build reads the head and its op slices in separate transactions, so it
 * reads this again after the last slice: a build whose slices are of a later commit than its head is
 * discarded, never installed (CLIENTS §4: a displayed replica is one commit). */
export async function loadCommit(): Promise<number> {
  return read(['kv'], async (tx) => ((await tx.objectStore('kv').get(COMMIT)) as number | undefined) ?? 0);
}

/** Up to `n` persisted ops with ids after `after`, in id order (a slice of the replica). */
export async function loadOps(after: string | undefined, n: number): Promise<{ id: string }[]> {
  const range = after === undefined ? undefined : IDBKeyRange.lowerBound(after, true);
  return (await db()).getAll('ops', range, n);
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
 * tab opened (`store`, renewed by a wipe). `{ open }`: a write that is not the shared sync state, and
 * why: `claim` the grant itself, `device`, `setting`, `upload`, `wipe`. */
export type Fence =
  | { gen: number; token: string }
  | { open: 'own-ops' | 'no-web-locks'; store: string }
  | { open: 'claim' | 'device' | 'setting' | 'upload' | 'wipe' };

/** A fenced write found that another tab claimed the lock, or the database was wiped: nothing of
 * it was written. */
export class FenceLost extends Error {
  constructor() {
    super('another tab of this browser syncs now');
    this.name = 'FenceLost';
  }
}

type WriteTx = IDBPTransaction<unknown, string[], 'readwrite'>;

/** Whether the stored grant still admits `fence` (no check for the open fences that carry none). */
function admits(grant: Grant | undefined, fence: Fence): boolean {
  if ('gen' in fence) return grant?.gen === fence.gen && grant.token === fence.token;
  if ('store' in fence) return (grant?.store ?? '') === fence.store;
  return true;
}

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
  const fenced = 'gen' in fence || 'store' in fence;
  const scope = fenced && !stores.includes('kv') ? [...stores, 'kv'] : stores;
  const tx = d.transaction(scope, 'readwrite') as unknown as WriteTx;
  if (fenced && !admits((await tx.objectStore('kv').get(GRANT)) as Grant | undefined, fence)) {
    tx.abort();
    await tx.done.catch(() => {});
    throw new FenceLost();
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

/** Whether `fence` still holds: a read, right before a socket write (`sendFenced`) or opening one. */
export async function fenceHolds(fence: Fence): Promise<boolean> {
  return admits((await (await db()).get('kv', GRANT)) as Grant | undefined, fence);
}

export async function saveDeviceSetting(key: string, value: unknown): Promise<void> {
  await write(['kv'], { open: 'setting' }, (tx) => void tx.objectStore('kv').put(value, `setting:${key}`));
}

export async function saveSnapshot(snapshot: Snapshot, fence: Fence): Promise<void> {
  await write(['kv'], fence, (tx) => void tx.objectStore('kv').put(snapshot, 'snapshot'));
}

/** Save `ch`. The syncing tab (`{ gen }`, or `no-web-locks`): its ops, removals, metadata and clock
 * in one transaction, with the commit count raised when any of the first three changed (the new
 * count is returned: the syncing tab tells the other tabs). A tab that doesn't sync (`own-ops`, SYNC
 * §6.1): the ops it made, each only if no copy is stored (another tab's copy is never replaced), and
 * nothing of the shared metadata (null). */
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
    if (ch.meta !== undefined) void kv.put(ch.meta, 'meta');
    void kv.put(ch.hlc_last, 'hlc');
    if (ch.ops.length || ch.removed?.length || ch.meta !== undefined) {
      commit = (((await kv.get(COMMIT)) as number | undefined) ?? 0) + 1;
      await kv.put(commit, COMMIT);
    }
  });
  return commit;
}

export async function saveDevice(dev: DeviceRecord): Promise<void> {
  await write(['kv'], { open: 'device' }, (tx) => void tx.objectStore('kv').put(dev, 'device'));
}

export async function queueBlob(upload: BlobUpload): Promise<void> {
  await write(['blob_uploads'], { open: 'upload' }, (tx) => void tx.objectStore('blob_uploads').put(upload));
}

export async function pendingBlobs(): Promise<BlobUpload[]> {
  return (await db()).getAll('blob_uploads');
}

export async function pendingBlob(hash: string): Promise<Blob | undefined> {
  return ((await db()).get('blob_uploads', hash) as Promise<BlobUpload | undefined>).then((r) => r?.blob);
}

export async function uploadedBlob(hash: string): Promise<void> {
  await write(['blob_uploads'], { open: 'upload' }, (tx) => void tx.objectStore('blob_uploads').delete(hash));
}

/** The server refused this upload for good (a quota, a suspension, a bad hash): keep the bytes and
 * the reason, so Sync issues can show it and the uploader stops retrying it every ten seconds. */
export async function blockBlob(hash: string, code: string, message: string, at: number): Promise<void> {
  await write(['blob_uploads'], { open: 'upload' }, async (tx) => {
    const store = tx.objectStore('blob_uploads');
    const upload = (await store.get(hash)) as BlobUpload | undefined;
    if (upload) await store.put({ ...upload, blocked: { code, message, at } });
  });
}

/** Clear that refusal: the next flush tries this upload again (the person's Retry). */
export async function retryBlob(hash: string): Promise<void> {
  await write(['blob_uploads'], { open: 'upload' }, async (tx) => {
    const store = tx.objectStore('blob_uploads');
    const upload = (await store.get(hash)) as BlobUpload | undefined;
    if (upload) await store.put({ hash: upload.hash, blob: upload.blob, mime: upload.mime, account_id: upload.account_id });
  });
}

/** The uploads the server refused for good, which the person can retry. */
export async function blockedBlobs(): Promise<BlobUpload[]> {
  return ((await pendingBlobs()) as BlobUpload[]).filter((u) => u.blocked);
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

/** The unsaved-ops journal with `ops` added (tabs of one browser share it): by op id, `ops`' copy
 * winning. An unreadable journal is replaced. */
export function mergeJournal(held: string | null, ops: { id: string }[]): { id: string }[] {
  let old: unknown = [];
  try {
    old = JSON.parse(held ?? '[]');
  } catch {
    // replaced
  }
  const out = new Map<string, { id: string }>();
  for (const o of Array.isArray(old) ? old : []) if (o && typeof o.id === 'string') out.set(o.id, o);
  for (const o of ops) out.set(o.id, o);
  return [...out.values()];
}
