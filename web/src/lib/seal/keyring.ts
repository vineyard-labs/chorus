// The web device's key store (ENCRYPTION.md §4.10): the device's own seal and signing keys, and the
// two non-extractable AES handles per key id the keyring learns, in the `chorus-keys` IndexedDB
// database that the service worker also reads (see `keyring-read.ts` for the read half).
//
// Raw secrets are never stored. A key arrives as a handle (`importSecret`), and the store keeps the
// handle; the device gets a secret back when it needs one by opening the record that carries it (a
// `ring` copy, a grant) and calling `importSecret` on the bytes it unwraps.
//
// The keyring is a cache (§4.10): everything in it can be rebuilt from the root and the log, except
// the pins of other accounts' keys (§4.7) and the scopes the device has seen sealed (§9.2), which
// live in their own stores here so they go with it when it is erased (D-152).
//
// IndexedDB is behind `KeyringBackend`, a handful of methods; the IndexedDB implementation is below
// and a test can pass an in-memory one. `fake-indexeddb` is not a dependency of this repo, so the
// real IndexedDB path is exercised by a browser check, not by vitest.

import { KEYRING_DB, closeKeysDb, openKeysDb, readKey, readKeys } from './keyring-read';
import type { KeyringStoreName, StoredKey } from './keyring-read';
import type { ExchangeKey, SigningKey } from './device';
import { SealError } from './errors';

export { KEYRING_DB, KEYRING_VERSION } from './keyring-read';
export type { KeyringStoreName, StoredKey, StoredKeyHandle } from './keyring-read';
export { readKey, readKeys } from './keyring-read';

/** The device's own keys, kept as one record: the exchange key and the signing key of `device.ts`. */
export interface DeviceRecords {
  exchange: ExchangeKey;
  signing: SigningKey;
}

/** What a caller may say about a key it stores; `role` is required, the rest is optional. */
export interface KeyMeta {
  role: string;
  epoch?: number;
  scope?: string;
}

/** A key as it is stored: the handles and the caller's note about them. */
export type KeyRecord = StoredKey;

/**
 * The four stores as the keyring needs them. The IndexedDB implementation is `indexedDbBackend()`;
 * a test can hand `openKeyring` an in-memory one, which is the only way this code runs without a
 * browser (this repo has no `fake-indexeddb`).
 */
export interface KeyringBackend {
  putKey(record: KeyRecord): Promise<void>;
  getKey(kid: string): Promise<KeyRecord | undefined>;
  /** The known ids among these, in the order asked, read in one transaction where the store allows. */
  getKeys(kids: readonly string[]): Promise<KeyRecord[]>;
  allKeysForRole(role: string): Promise<KeyRecord[]>;
  putDevice(records: DeviceRecords): Promise<void>;
  getDevice(): Promise<DeviceRecords | undefined>;
  putPin(account: string, pin: unknown): Promise<void>;
  getPin(account: string): Promise<unknown | undefined>;
  markSealed(scope: string): Promise<void>;
  isSealed(scope: string): Promise<boolean>;
  /** Every key, pin and sealed scope gone (D-152). */
  erase(): Promise<void>;
}

/** The keyring as the app uses it: the backend's methods, with the store's own checks. */
export type Keyring = KeyringBackend;

/**
 * The IndexedDB backend. Each call opens (once) the shared `chorus-keys` connection; reads go
 * through `keyring-read.ts`, so the page and the service worker agree on the records.
 */
export function indexedDbBackend(): KeyringBackend {
  return {
    async putKey(record) {
      const snapshot = structuredClone(record);
      await (await openKeysDb()).put('keys', snapshot);
    },
    getKey: (kid) => readKey(kid),
    getKeys: (kids) => readKeys(kids),
    async allKeysForRole(role) {
      const d = await openKeysDb();
      const rows = (await d.getAllFromIndex('keys', 'by_role', role)) as StoredKey[];
      return rows;
    },
    async putDevice(records) {
      const snapshot = structuredClone(records);
      await (await openKeysDb()).put('device', snapshot, 'device');
    },
    async getDevice() {
      return (await (await openKeysDb()).get('device', 'device')) as DeviceRecords | undefined;
    },
    async putPin(account, pin) {
      const snapshot = structuredClone(pin);
      await (await openKeysDb()).put('pins', snapshot, account);
    },
    async getPin(account) {
      return (await openKeysDb()).get('pins', account) as Promise<unknown | undefined>;
    },
    async markSealed(scope) {
      await (await openKeysDb()).put('sealed_scopes', scope, scope);
    },
    async isSealed(scope) {
      return (await (await openKeysDb()).getKey('sealed_scopes', scope)) !== undefined;
    },
    erase: () => eraseAll(),
  };
}

/**
 * The keyring over a backend: the app's calls, with the checks the stores do not make (a kid that
 * disagrees with its key, an empty scope) and `getKeys` returning the known ids in the order asked.
 *
 * `openKeyring()` with no argument is the IndexedDB store. The argument exists for the tests: this
 * repo has no `fake-indexeddb`, so the logic is tested over a `Map` and the browser path needs a
 * real check.
 */
export async function openKeyring(backend: KeyringBackend = indexedDbBackend()): Promise<Keyring> {
  return {
    async putKey(record) {
      if (typeof record.kid !== 'string' || record.kid.length !== 22) throw new SealError('bad_input');
      if (!record.key || record.key.kid !== record.kid) throw new SealError('bad_input');
      if (typeof record.role !== 'string' || record.role.length === 0) throw new SealError('bad_input');
      await backend.putKey(record);
    },
    getKey: (kid) => backend.getKey(kid),
    async getKeys(kids) {
      const wanted = [...new Set(kids.filter((k) => typeof k === 'string' && k.length > 0))];
      if (wanted.length === 0) return [];
      const rows = await backend.getKeys(wanted);
      const byKid = new Map(rows.map((r) => [r.kid, r]));
      return wanted.flatMap((kid) => {
        const row = byKid.get(kid);
        return row ? [row] : [];
      });
    },
    allKeysForRole: (role) => backend.allKeysForRole(role),
    putDevice: (records) => backend.putDevice(records),
    getDevice: () => backend.getDevice(),
    async putPin(account, pin) {
      if (typeof account !== 'string' || account.length === 0) throw new SealError('bad_input');
      await backend.putPin(account, pin);
    },
    getPin: (account) => backend.getPin(account),
    async markSealed(scope) {
      if (typeof scope !== 'string' || scope.length === 0) throw new SealError('bad_input');
      await backend.markSealed(scope);
    },
    isSealed: (scope) => backend.isSealed(scope),
    erase: () => backend.erase(),
  };
}

/**
 * Erase every key: signing out deletes the whole database (§4.10, D-152), not one store at a time.
 *
 * What `deleteDatabase` guarantees: the deletion is one request, it removes the database as a
 * whole, and the promise resolves only when the database is gone — a page closed mid-way leaves
 * either the old database or none, never a half-erased one. To make that hold even when the
 * deletion is blocked, the stores are cleared first: a `readwrite` transaction is atomic, so after
 * it there is no key left to find, and the delete that follows makes the database itself go.
 *
 * What it does not guarantee: (1) it cannot finish while another context (a second tab, the service
 * worker) holds the database open — the request waits until that connection closes, so a tab left
 * open keeps the file, and `onblocked` is where a caller could tell the person to close it; (2) it
 * is not a secure erase: the browser may keep the bytes in its file until it reuses the space;
 * (3) `CryptoKey` handles other contexts already hold in memory stay usable — they hold no secret,
 * but they open what they opened; (4) anything can recreate the database afterwards, so a signed-out
 * page must also drop its handles.
 */
export async function eraseAll(): Promise<void> {
  // 1. clear every store, atomically, so nothing is readable even if the delete stays blocked
  const d = await openKeysDb();
  const stores: KeyringStoreName[] = ['keys', 'device', 'pins', 'sealed_scopes'];
  const tx = d.transaction(stores, 'readwrite');
  await Promise.all([...stores.map((s) => tx.objectStore(s).clear()), tx.done]);
  // 2. drop our connection (a connection of our own would block our own delete)
  await closeKeysDb();
  // 3. delete the database and wait until it is gone; blocked by another open connection, this
  //    stays pending until that one closes, which is the promise's documented behaviour
  await deleteDatabase(KEYRING_DB);
}

/** `deleteDatabase` as a promise: resolves when the database is gone (§4.10, D-152). */
function deleteDatabase(name: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.deleteDatabase(name);
    request.onsuccess = () => resolve();
    request.onerror = () => reject(request.error ?? new Error('the key database could not be deleted'));
    // `onblocked` is not an error: the request waits for the last other connection to close. The
    // caller can surface it (a tab left open still holds the keys); this promise stays pending.
  });
}
