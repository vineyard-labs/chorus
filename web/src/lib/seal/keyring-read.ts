// The read half of the key store (ENCRYPTION.md §4.10): an IndexedDB database of its own,
// `chorus-keys`, holding the two non-extractable AES handles per key id and the device's own P-256
// keys. The page writes it (`keyring.ts`); the service worker reads it (§6.2), and a worker cannot
// load the app, so this file imports nothing from it — only `idb` and WebCrypto's own types.
//
// Raw secrets are never stored: a `SealKey` is `{ kid, seal, wrap }` of `CryptoKey`s, which
// IndexedDB keeps by structured clone and which stay non-extractable after the clone.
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

let dbp: Promise<IDBPDatabase> | null = null;

/**
 * The database, opened once per context and kept. The page and the service worker each open their
 * own connection to the same file; IndexedDB shares the records, not the connection.
 */
export function openKeysDb(): Promise<IDBPDatabase> {
  if (!dbp) {
    dbp = openDB(KEYRING_DB, KEYRING_VERSION, {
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
  }
  return dbp;
}

/** Drop this context's connection, so `deleteDB` is not blocked by us. */
export async function closeKeysDb(): Promise<void> {
  const pending = dbp;
  dbp = null;
  if (pending) (await pending).close();
}

/** One key by id, or `undefined`. */
export async function readKey(kid: string): Promise<StoredKey | undefined> {
  return (await openKeysDb()).get('keys', kid) as Promise<StoredKey | undefined>;
}

/**
 * The keys of these ids that the device holds, in one read transaction: an open needs them all at
 * once, and unknown ids are simply absent from the answer. This is what the service worker calls.
 */
export async function readKeys(kids: readonly string[]): Promise<StoredKey[]> {
  const wanted = [...kids];
  const d = await openKeysDb();
  const tx = d.transaction('keys', 'readonly');
  const store = tx.objectStore('keys');
  const rows = await Promise.all(wanted.map((kid) => store.get(kid) as Promise<StoredKey | undefined>));
  await tx.done;
  return rows.filter((r): r is StoredKey => r !== undefined);
}
