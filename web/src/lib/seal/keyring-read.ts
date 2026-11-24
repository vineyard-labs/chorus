// The read half of the key store (ENCRYPTION.md §4.10): an IndexedDB database of its own,
// `chorus-keys`, holding the two non-extractable AES keys per key id and the device's own P-256
// keys. The page writes it (`keyring.ts`); the service worker reads it (§6.2), and a worker cannot
// load the app, so this file imports nothing from it - only `idb`, WebCrypto's own types,
// `boundary.ts`'s one key check and the handle helpers.
//
// What a record holds is the *key* beside the purpose it was derived for, never a handle: a handle
// is an object a constructor made, and a structured clone of one is not. `keyring.ts` rebuilds the
// handles through `adoptHandle` on every read, so a handle that comes back from the store is a
// handle like any other.
//
// Raw secrets are never stored: neither half is exportable, before or after the clone.
//
// Every record read here is validated, because the keyring is a rebuildable cache (§4.10): a record
// that is corrupt — a plain object where a key belongs, an exportable key, a kid that disagrees
// with its key — is skipped, never returned and never thrown. A caller that wanted a key simply
// does not find it and rebuilds it from the root, which is what the cache is for.
//
// One database for the whole origin: the page and the service worker see the same records, and
// `eraseAll` (§4.10, D-152) deletes this database and nothing else.

import { openDB, type IDBPDatabase } from 'idb';
import { isCryptoKey } from './boundary';

/** The database's name. One per origin: the page and the service worker share it. */
export const KEYRING_DB = 'chorus-keys';

/** Its schema version. A change to a store's shape bumps this and adds an `upgrade` step. */
export const KEYRING_VERSION = 1;

/** One half of a stored key: the key, and the purpose it was derived for. */
export interface StoredHalf<P extends 'seal' | 'wrap'> {
  readonly purpose: P;
  readonly key: CryptoKey;
}

/** A key id and the two halves kept for it (§4.10). */
export interface StoredKeyHandle {
  readonly kid: string;
  readonly seal: StoredHalf<'seal'>;
  readonly wrap: StoredHalf<'wrap'>;
}

/** One `keys` record: the halves, and what the caller said about them (§4.10, §9.2). */
export interface StoredKey {
  /** The store's key, the 22-character key id of §4.9. */
  readonly kid: string;
  readonly key: StoredKeyHandle;
  /**
   * What this key is for, as the caller names it: the account's root (`root`), a space's key
   * (`space`), an audience's (`audience`), an item's (`item`), a recovery or Link key. The store
   * does not interpret it; `allKeysForRole` filters on it.
   */
  readonly role: string;
  /** The root epoch the key belongs to, when the caller knows it (§4.2). */
  readonly epoch?: number;
  /** The scope the key is for, when it is a space's or an audience's (`space:s1`, §3.3). */
  readonly scope?: string;
}

/** The names of its stores; `device` holds one record, `pins` one per account id. */
export type KeyringStoreName = 'keys' | 'device' | 'pins' | 'sealed_scopes';

/** The usages each stored half must carry: a held key both encrypts and decrypts (§4.9, §4.10). */
const HALF_USAGES: readonly KeyUsage[] = ['encrypt', 'decrypt'];

/**
 * A half that is what its purpose says: a non-extractable AES-256-GCM key under the tag, usable for
 * both encrypt and decrypt — a seal half that cannot decrypt could never open the envelope it
 * sealed, and a wrap half that cannot encrypt could never write the wrap the keyring holds it for.
 *
 * It returns the checked values as a fresh `{ purpose, key }`, not the caller's object: a record must
 * not carry extra fields, and a getter on the caller's `key` must not be read again by the store.
 */
function asHalf<P extends 'seal' | 'wrap'>(value: unknown, purpose: P): StoredHalf<P> | undefined {
  if (!value || typeof value !== 'object') return undefined;
  const half = value as { purpose?: unknown; key?: unknown };
  // each field once, for the same reason as `storedKey`
  const halfPurpose = half.purpose;
  const key = half.key;
  if (halfPurpose !== purpose || !isCryptoKey(key)) return undefined;
  const algorithm = key.algorithm as AesKeyAlgorithm | undefined;
  // a stored key is never exportable: a clone keeps extractability, so a record with one was
  // written by something other than `importSecret`
  if (algorithm?.name !== 'AES-GCM' || algorithm.length !== 256 || key.extractable !== false) return undefined;
  if (!HALF_USAGES.every((usage) => key.usages.includes(usage))) return undefined;
  return { purpose, key };
}

/**
 * The whitelisted record for a stored key, or `undefined` when `value` is not one. Only these five
 * fields are kept: anything else a writer put in the record is dropped, here and on the way in. Each
 * field is read exactly once, and each half is a fresh object of the values that were checked, so an
 * object with getters cannot pass one value to the checks and hand another to the record.
 */
export function storedKey(value: unknown): StoredKey | undefined {
  try {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
    const record = value as Record<string, unknown>;
    const kid = record.kid;
    const role = record.role;
    const epoch = record.epoch;
    const scope = record.scope;
    const halves = record.key;
    if (typeof kid !== 'string' || kid.length !== 22) return undefined;
    if (typeof role !== 'string' || role.length === 0) return undefined;
    if (epoch !== undefined && !(typeof epoch === 'number' && Number.isSafeInteger(epoch))) return undefined;
    if (scope !== undefined && typeof scope !== 'string') return undefined;
    if (!halves || typeof halves !== 'object') return undefined;
    const halvesRecord = halves as Record<string, unknown>;
    const halvesKid = halvesRecord.kid;
    // the store's key and the handle's id must agree, and both halves must be the halves they say
    if (halvesKid !== kid) return undefined;
    const seal = asHalf(halvesRecord.seal, 'seal');
    const wrap = asHalf(halvesRecord.wrap, 'wrap');
    if (!seal || !wrap) return undefined;
    const key: StoredKeyHandle = { kid, seal, wrap };
    const out: { -readonly [K in keyof StoredKey]: StoredKey[K] } = { kid, key, role };
    if (epoch !== undefined) out.epoch = epoch as number;
    if (scope !== undefined) out.scope = scope as string;
    return out;
  } catch {
    // a Proxy trap that throws while a record is read is a corrupt record: a cache miss, never a
    // foreign error (laneB F8, Neon 6)
    return undefined;
  }
}

/** The ids a read may name: strings, non-empty, no repeats, in the order asked. */
export function wantedKids(kids: readonly unknown[]): string[] {
  return [...new Set(kids.filter((k): k is string => typeof k === 'string' && k.length > 0))];
}

let dbp: Promise<IDBPDatabase> | null = null;

/**
 * The database, opened once per context and kept. The page and the service worker each open their
 * own connection to the same file; IndexedDB shares the records, not the connection.
 *
 * A failed open is not kept: `VersionError` (a newer schema on disk, a rollback) or a transient
 * failure would otherwise fail every later call for the life of the context.
 */
export function openKeysDb(): Promise<IDBPDatabase> {
  if (!dbp) {
    const pending = openDB(KEYRING_DB, KEYRING_VERSION, {
      upgrade(d, oldVersion) {
        if (oldVersion < 1) {
          const keys = d.createObjectStore('keys', { keyPath: 'kid' });
          // the caller's `role`, so `allKeysForRole` is an index read rather than a scan
          keys.createIndex('by_role', 'role');
          // one record under the fixed key 'device': the exchange and signing handles
          d.createObjectStore('device');
          // one opaque record per account id, keyed by that id
          d.createObjectStore('pins');
          // the set of scope strings the device has seen sealed (§9.2): the key is the scope
          d.createObjectStore('sealed_scopes');
        }
      },
      // another context (a second tab, the worker) upgraded first: reopen on our version
      blocking() {
        void dbp?.then((d) => d.close()).catch(() => undefined);
        dbp = null;
      },
      // the browser closed the connection under us (storage pressure, Safari): open a new one next time
      terminated() {
        dbp = null;
      },
    });
    dbp = pending;
    pending.catch(() => {
      // forget it, so the next call retries rather than repeating this rejection forever
      if (dbp === pending) dbp = null;
    });
    return pending;
  }
  return dbp;
}

/** Drop this context's connection, so `deleteDB` is not blocked by us. */
export async function closeKeysDb(): Promise<void> {
  const pending = dbp;
  dbp = null;
  if (pending) (await pending).close();
}

const readHandles = new WeakSet<StoredKeyHandle>();

/** Whether this exact key tuple came from the validated IndexedDB reader. */
export function isReadKey(value: unknown): value is StoredKeyHandle {
  return typeof value === 'object' && value !== null && readHandles.has(value as StoredKeyHandle);
}

function readRecord(value: unknown): StoredKey | undefined {
  const record = storedKey(value);
  if (record) {
    Object.freeze(record.key.seal);
    Object.freeze(record.key.wrap);
    readHandles.add(Object.freeze(record.key));
  }
  return record;
}

/** One key by id, or `undefined`: a corrupt record is a cache miss, not an error (§4.10). */
export async function readKey(kid: string): Promise<StoredKey | undefined> {
  if (typeof kid !== 'string' || kid.length === 0) return undefined;
  return readRecord(await (await openKeysDb()).get('keys', kid));
}

/**
 * The keys of these ids that the device holds, in one read transaction: an open needs them all at
 * once, and unknown ids are simply absent from the answer. This is what the service worker calls;
 * it takes the same id filtering `getKeys` does, and drops every record that is not one.
 */
export async function readKeys(kids: readonly string[]): Promise<StoredKey[]> {
  const wanted = wantedKids(kids);
  if (wanted.length === 0) return [];
  const d = await openKeysDb();
  const tx = d.transaction('keys', 'readonly');
  const store = tx.objectStore('keys');
  const rows = await Promise.all(wanted.map((kid) => store.get(kid) as Promise<unknown>));
  await tx.done;
  return rows.flatMap((row) => {
    const record = readRecord(row);
    return record ? [record] : [];
  });
}
