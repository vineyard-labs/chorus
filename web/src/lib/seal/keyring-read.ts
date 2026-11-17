// The read half of the key store (ENCRYPTION.md §4.10): an IndexedDB database of its own,
// `chorus-keys`, holding the two non-extractable AES handles per key id and the device's own P-256
// keys. The page writes it (`keyring.ts`); the service worker reads it (§6.2), and a worker cannot
// load the app, so this file imports nothing from it — only `idb`, WebCrypto's own types and the
// shape of a purpose handle.
//
// Raw secrets are never stored: a `SealKey` is `{ kid, seal, wrap }` of purpose handles, which
// IndexedDB keeps by structured clone and which stay non-extractable after the clone.
//
// Every record read here is validated, because the keyring is a rebuildable cache (§4.10): a record
// that is corrupt — a plain object where a handle belongs, an exportable key, a kid that disagrees
// with its key — is skipped, never returned and never thrown. A caller that wanted a key simply
// does not find it and rebuilds it from the root, which is what the cache is for.
//
// One database for the whole origin: the page and the service worker see the same records, and
// `eraseAll` (§4.10, D-152) deletes this database and nothing else.

import { openDB, type IDBPDatabase } from 'idb';
import type { SealHandle, WrapHandle } from './handles';

/** The database's name. One per origin: the page and the service worker share it. */
export const KEYRING_DB = 'chorus-keys';

/** Its schema version. A change to a store's shape bumps this and adds an `upgrade` step. */
export const KEYRING_VERSION = 1;

/** A key id and the two purpose handles kept for it — structurally the module's `SealKey` (§4.10). */
export interface StoredKeyHandle {
  readonly kid: string;
  readonly seal: SealHandle;
  readonly wrap: WrapHandle;
}

/** One `keys` record: the handles, and what the caller said about them (§4.10, §9.2). */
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

/** A handle of one purpose: a plain object holding a non-extractable AES-256-GCM key (§4.10). */
function isHandle(value: unknown, purpose: 'seal' | 'wrap'): value is SealHandle | WrapHandle {
  if (!value || typeof value !== 'object') return false;
  const handle = value as { purpose?: unknown; key?: unknown };
  if (handle.purpose !== purpose || !(handle.key instanceof CryptoKey)) return false;
  const algorithm = handle.key.algorithm as AesKeyAlgorithm | undefined;
  // a stored handle is never exportable: a clone keeps extractability, so a record with one was
  // written by something other than `importSecret`
  return algorithm?.name === 'AES-GCM' && algorithm.length === 256 && handle.key.extractable === false;
}

/**
 * The whitelisted record for a stored key, or `undefined` when `value` is not one. Only these five
 * fields are kept: anything else a writer put in the record is dropped, here and on the way in.
 */
export function storedKey(value: unknown): StoredKey | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (typeof record.kid !== 'string' || record.kid.length !== 22) return undefined;
  if (typeof record.role !== 'string' || record.role.length === 0) return undefined;
  if (record.epoch !== undefined && !(typeof record.epoch === 'number' && Number.isSafeInteger(record.epoch))) {
    return undefined;
  }
  if (record.scope !== undefined && typeof record.scope !== 'string') return undefined;
  const handle = record.key;
  if (!handle || typeof handle !== 'object') return undefined;
  const halves = handle as Record<string, unknown>;
  // the store's key and the handle's id must agree, and both halves must be the handles they say
  if (halves.kid !== record.kid) return undefined;
  if (!isHandle(halves.seal, 'seal') || !isHandle(halves.wrap, 'wrap')) return undefined;
  const key: StoredKeyHandle = {
    kid: record.kid,
    seal: halves.seal as SealHandle,
    wrap: halves.wrap as WrapHandle,
  };
  const out: { -readonly [K in keyof StoredKey]: StoredKey[K] } = { kid: record.kid, key, role: record.role };
  if (record.epoch !== undefined) out.epoch = record.epoch as number;
  if (record.scope !== undefined) out.scope = record.scope as string;
  return out;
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

/** One key by id, or `undefined`: a corrupt record is a cache miss, not an error (§4.10). */
export async function readKey(kid: string): Promise<StoredKey | undefined> {
  if (typeof kid !== 'string' || kid.length === 0) return undefined;
  return storedKey(await (await openKeysDb()).get('keys', kid));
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
    const record = storedKey(row);
    return record ? [record] : [];
  });
}
