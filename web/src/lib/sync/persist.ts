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
    const [device, meta, hlc, snapshot, commit] = await Promise.all([
      kv.get('device'),
      kv.get('meta'),
      kv.get('hlc'),
      kv.get('snapshot'),
      kv.get(COMMIT),
    ]);
    return { device: device ?? null, meta: meta ?? null, hlc: hlc ?? '', snapshot: snapshot ?? null, commit: (commit as number | undefined) ?? 0 };
  });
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
 * The lock generation (SYNC §6.5 fencing, CLIENTS §4.1): a counter kept with the metadata it
 * guards. The syncing tab is whoever holds the CURRENT generation. A tab the Web Lock is granted to
 * raises it (`claimGeneration`) before it reads anything; every write of the shared sync state
 * checks it first (`write`).
 */
const GENERATION = 'lock_generation';

/** Who writes. `{ gen }`: the syncing tab, with the generation it raised; the transaction aborts
 * unless that is still the stored one. `{ open }`: a write that is not the shared sync state, and
 * why: `own-ops` the ops this tab made (added, never over a stored copy), `claim` raising the
 * generation itself, `no-web-locks` a browser without Web Locks (every tab syncs, as before),
 * `device`, `setting`, `upload`, `wipe`. */
export type Fence =
  | { gen: number }
  | { open: 'own-ops' | 'claim' | 'no-web-locks' | 'device' | 'setting' | 'upload' | 'wipe' };

/** A fenced write found that another tab raised the generation: nothing of it was written. */
export class FenceLost extends Error {
  constructor() {
    super('another tab of this browser syncs now');
    this.name = 'FenceLost';
  }
}

type WriteTx = IDBPTransaction<unknown, string[], 'readwrite'>;

/**
 * THE one way anything in `web/src/lib/sync/` writes IndexedDB (a source scan holds every other
 * write to it: `fenced_writes_choke_point.rs`). One transaction. With a `{ gen }` fence the stored
 * generation is read first, and the whole transaction aborts (throwing `FenceLost`) unless it is
 * `gen`. IndexedDB runs transactions over the same store one after another in the order they were
 * made, so a tab that raised the generation reads only after every write fenced with the old one
 * has committed, and every such write made after that fails.
 */
async function write(stores: string[], fence: Fence, body: (tx: WriteTx) => void | Promise<void>): Promise<void> {
  const d = await db();
  const fenced = 'gen' in fence;
  const scope = fenced && !stores.includes('kv') ? [...stores, 'kv'] : stores;
  const tx = d.transaction(scope, 'readwrite') as unknown as WriteTx;
  if (fenced && (await tx.objectStore('kv').get(GENERATION)) !== fence.gen) {
    tx.abort();
    await tx.done.catch(() => {});
    throw new FenceLost();
  }
  await body(tx);
  await tx.done;
}

/** Raise the lock generation (the Web Lock was just granted to this tab): the new one. */
export async function claimGeneration(): Promise<number> {
  let gen = 0;
  await write(['kv'], { open: 'claim' }, async (tx) => {
    const kv = tx.objectStore('kv');
    gen = (((await kv.get(GENERATION)) as number | undefined) ?? 0) + 1;
    await kv.put(gen, GENERATION);
  });
  return gen;
}

/** Whether `fence` still holds: a read, before the socket opens. */
export async function fenceHolds(fence: Fence): Promise<boolean> {
  return !('gen' in fence) || (await (await db()).get('kv', GENERATION)) === fence.gen;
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

/** Every store of this browser's copy. Only `erase.ts` calls it (D-152). */
export async function wipe(): Promise<void> {
  await write(['ops', 'kv', 'blob_uploads'], { open: 'wipe' }, async (tx) => {
    await Promise.all([tx.objectStore('ops').clear(), tx.objectStore('kv').clear(), tx.objectStore('blob_uploads').clear()]);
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
