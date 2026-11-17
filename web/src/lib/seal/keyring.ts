// The web device's key store (ENCRYPTION.md §4.10): the device's own seal and signing keys, and the
// two non-extractable AES handles per key id the keyring learns, in the `chorus-keys` IndexedDB
// database that the service worker also reads (see `keyring-read.ts` for the read half).
//
// Raw secrets are never stored. A key arrives as a handle (`importSecret`), and the store keeps the
// handle; the device gets a secret back when it needs one by opening the record that carries it (a
// `ring` copy, a grant) and calling `importSecret` on the bytes it unwraps.
//
// Every record is validated on the way in and on the way out, and only whitelisted fields are kept:
// a plain object where a handle belongs, a key of another algorithm or size, an exportable key, or a
// kid that disagrees with its key never reaches the store and never comes back from it. A corrupt
// record already on disk is a cache miss (§4.10: the keyring is a rebuildable cache), not an error.
//
// The keyring is a cache: everything in it can be rebuilt from the root and the log, except the
// pins of other accounts' keys (§4.7) and the scopes the device has seen sealed (§9.2), which live
// in their own stores here so they go with it when it is erased (D-152).
//
// IndexedDB is behind `KeyringBackend`, a handful of methods; the IndexedDB implementation is below
// and a test can pass an in-memory one (and `keyring-indexeddb.test.ts` runs the real one over
// `fake-indexeddb`).

import { KEYRING_DB, closeKeysDb, openKeysDb, readKey, readKeys, storedKey, wantedKids } from './keyring-read';
import type { KeyringStoreName, StoredKey } from './keyring-read';
import type { Bytes } from './bytes';
import type { ExchangeKey, SigningKey } from './device';
import { SealError } from './errors';

export { KEYRING_DB, KEYRING_VERSION, storedKey } from './keyring-read';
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
 * a test can hand `openKeyring` an in-memory one.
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
  /** Every key, pin and sealed scope gone (D-152); `onBlocked` says another context still holds it. */
  erase(onBlocked?: () => void): Promise<void>;
}

/** The keyring as the app uses it: the backend's methods, with the store's own checks. */
export type Keyring = KeyringBackend;

/** A private P-256 key of one algorithm, non-extractable, with the usage its half needs (§4.10). */
function isPrivateKey(value: unknown, name: 'ECDH' | 'ECDSA', usage: KeyUsage): value is CryptoKey {
  if (!(value instanceof CryptoKey)) return false;
  const algorithm = value.algorithm as EcKeyAlgorithm | undefined;
  if (algorithm?.name !== name || algorithm.namedCurve !== 'P-256') return false;
  return value.extractable === false && value.usages.includes(usage);
}

/** A byte string of exactly `length` bytes, the first of which is `first` when given. */
function isBytes(value: unknown, length: number, first?: number): value is Bytes {
  if (!(value instanceof Uint8Array) || value.length !== length) return false;
  return first === undefined || value[0] === first;
}

/**
 * The whitelisted device record, or `undefined` when `value` is not one: the two non-extractable
 * private handles with the algorithm and usage their half needs, and the public bytes beside them —
 * an uncompressed point for the exchange key and a canonical 91-byte SPKI for both.
 */
export function deviceRecords(value: unknown): DeviceRecords | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const exchange = record.exchange as Record<string, unknown> | undefined;
  const signing = record.signing as Record<string, unknown> | undefined;
  if (!exchange || typeof exchange !== 'object' || !signing || typeof signing !== 'object') return undefined;
  if (!isPrivateKey(exchange.privateKey, 'ECDH', 'deriveBits')) return undefined;
  if (!isBytes(exchange.publicPoint, 65, 0x04)) return undefined;
  if (!isBytes(exchange.spki, 91)) return undefined;
  if (!isPrivateKey(signing.privateKey, 'ECDSA', 'sign')) return undefined;
  if (!isBytes(signing.spki, 91)) return undefined;
  return {
    exchange: {
      privateKey: exchange.privateKey,
      publicPoint: exchange.publicPoint,
      spki: exchange.spki,
    },
    signing: { privateKey: signing.privateKey, spki: signing.spki },
  };
}

/** The record to store, or `bad_input`: the same check a read makes, and only its fields. */
function checkedKey(record: unknown): StoredKey {
  const stored = storedKey(record);
  if (!stored) throw new SealError('bad_input');
  return stored;
}

/** The record to store, or `bad_input`. */
function checkedDevice(records: unknown): DeviceRecords {
  const stored = deviceRecords(records);
  if (!stored) throw new SealError('bad_input');
  return stored;
}

/**
 * The IndexedDB backend. Each call opens (once) the shared `chorus-keys` connection; reads go
 * through `keyring-read.ts`, so the page and the service worker agree on the records.
 */
export function indexedDbBackend(): KeyringBackend {
  return {
    async putKey(record) {
      // checked, and so copied to its whitelisted fields, before the first await
      const snapshot = checkedKey(record);
      await (await openKeysDb()).put('keys', snapshot);
    },
    getKey: (kid) => readKey(kid),
    getKeys: (kids) => readKeys(kids),
    async allKeysForRole(role) {
      const d = await openKeysDb();
      const rows: unknown[] = await d.getAllFromIndex('keys', 'by_role', role);
      return rows.flatMap((row) => {
        const record = storedKey(row);
        return record ? [record] : [];
      });
    },
    async putDevice(records) {
      // checked, then copied (bytes included) before the first await
      const snapshot = structuredClone(checkedDevice(records));
      await (await openKeysDb()).put('device', snapshot, 'device');
    },
    async getDevice() {
      return deviceRecords(await (await openKeysDb()).get('device', 'device'));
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
    erase: (onBlocked) => eraseAll(onBlocked),
  };
}

/**
 * The keyring over a backend: the app's calls, with the checks a store does not make (a kid that
 * disagrees with its key, an exportable handle, an empty scope) and `getKeys` returning the known
 * ids in the order asked. Every read passes a record through the same whitelist a write does, so a
 * corrupt cache entry is a miss here too.
 *
 * `openKeyring()` with no argument is the IndexedDB store. The argument exists for the tests.
 */
export async function openKeyring(backend: KeyringBackend = indexedDbBackend()): Promise<Keyring> {
  return {
    async putKey(record) {
      await backend.putKey(checkedKey(record));
    },
    async getKey(kid) {
      if (typeof kid !== 'string' || kid.length === 0) return undefined;
      return storedKey(await backend.getKey(kid));
    },
    async getKeys(kids) {
      const wanted = wantedKids(kids);
      if (wanted.length === 0) return [];
      const rows = await backend.getKeys(wanted);
      const byKid = new Map<string, StoredKey>();
      for (const row of rows) {
        const record = storedKey(row);
        if (record) byKid.set(record.kid, record);
      }
      return wanted.flatMap((kid) => {
        const row = byKid.get(kid);
        return row ? [row] : [];
      });
    },
    async allKeysForRole(role) {
      if (typeof role !== 'string' || role.length === 0) return [];
      const rows = await backend.allKeysForRole(role);
      return rows.flatMap((row) => {
        const record = storedKey(row);
        return record ? [record] : [];
      });
    },
    async putDevice(records) {
      await backend.putDevice(checkedDevice(records));
    },
    async getDevice() {
      return deviceRecords(await backend.getDevice());
    },
    async putPin(account, pin) {
      if (typeof account !== 'string' || account.length === 0) throw new SealError('bad_input');
      await backend.putPin(account, pin);
    },
    async getPin(account) {
      if (typeof account !== 'string' || account.length === 0) return undefined;
      return backend.getPin(account);
    },
    async markSealed(scope) {
      if (typeof scope !== 'string' || scope.length === 0) throw new SealError('bad_input');
      await backend.markSealed(scope);
    },
    isSealed: (scope) => (typeof scope === 'string' && scope.length > 0 ? backend.isSealed(scope) : Promise.resolve(false)),
    erase: (onBlocked) => backend.erase(onBlocked),
  };
}

/**
 * Erase every key: signing out deletes the whole database (§4.10, D-152), not one store at a time.
 *
 * What `deleteDatabase` guarantees: the deletion is one request, it removes the database as a
 * whole, and the promise resolves only when the database is gone — a page closed mid-way leaves
 * either the old database or none, never a half-erased one. To make that hold even when the
 * deletion is blocked, the stores are cleared first: a `readwrite` transaction is atomic, so after
 * it there is no key left to find, and the delete that follows makes the database itself go. The
 * clear is best effort: a database too new for this build, or one missing a store, still gets
 * deleted rather than staying on disk with the keys in it.
 *
 * What it does not guarantee: (1) it cannot finish while another context (a second tab, the service
 * worker) holds the database open — the request waits until that connection closes, so a tab left
 * open keeps the file, and `onBlocked` is called when that happens so the caller can tell the person
 * to close it (`versionchange` closes a context that uses `openKeysDb`, so it is an old or foreign
 * connection that blocks); (2) it is not a secure erase: the browser may keep the bytes in its file
 * until it reuses the space; (3) handles other contexts already hold in memory stay usable — they
 * hold no secret, but they open what they opened; (4) anything can recreate the database afterwards,
 * so a signed-out page must also drop its handles.
 */
export async function eraseAll(onBlocked?: () => void): Promise<void> {
  try {
    // 1. clear every store, atomically, so nothing is readable even if the delete stays blocked
    const d = await openKeysDb();
    const stores: KeyringStoreName[] = ['keys', 'device', 'pins', 'sealed_scopes'];
    const tx = d.transaction(stores, 'readwrite');
    await Promise.all([...stores.map((s) => tx.objectStore(s).clear()), tx.done]);
  } catch {
    // best effort: deleting the database is what must happen, and it does not depend on this
  } finally {
    // 2. drop our connection (a connection of our own would block our own delete)
    await closeKeysDb().catch(() => undefined);
  }
  // 3. delete the database and wait until it is gone; blocked by another open connection, this
  //    calls `onBlocked` and stays pending until that one closes (the promise's documented behaviour)
  await deleteDatabase(KEYRING_DB, onBlocked);
}

/** `deleteDatabase` as a promise: resolves when the database is gone (§4.10, D-152). */
function deleteDatabase(name: string, onBlocked?: () => void): Promise<void> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.deleteDatabase(name);
    request.onsuccess = () => resolve();
    request.onerror = () => reject(request.error ?? new Error('the key database could not be deleted'));
    // `onblocked` is not an error: the request waits for the last other connection to close, and the
    // caller can tell the person to close the tab that holds it. The promise stays pending.
    request.onblocked = () => onBlocked?.();
  });
}
