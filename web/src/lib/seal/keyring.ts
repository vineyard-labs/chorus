// The web device's key store (ENCRYPTION.md §4.10): the device's own seal and signing keys, and the
// two non-extractable AES keys per key id the keyring learns, in the `chorus-keys` IndexedDB
// database that the service worker also reads (see `keyring-read.ts` for the read half).
//
// RAW SECRETS are never stored, and neither is a handle: a record holds each half's `CryptoKey`
// beside the purpose it was derived for, and every read rebuilds the handle through `adoptHandle`.
// A handle is an object a constructor made, so a structured clone of one is not a handle — and the
// store's records are the only thing that survives a reload. The device gets a secret back when it
// needs one by opening the record that carries it (a `ring` copy, a grant) and calling
// `importSecret` on the bytes it unwraps.
//
// Every record is validated on the way in and on the way out, and only whitelisted fields are kept:
// a plain object where a key belongs, a key of another algorithm or size, an exportable key, a half
// that does not carry the usages its purpose needs, or a kid that disagrees with its key never
// reaches the store and never comes back from it. A corrupt record already on disk is a cache miss
// (§4.10: the keyring is a rebuildable cache), not an error.
//
// The keyring is a cache: everything in it can be rebuilt from the root and the log, except the
// pins of other accounts' keys (§4.7) and the scopes the device has seen sealed (§9.2), which live
// in their own stores here so they go with it when it is erased (D-152).
//
// IndexedDB is behind `KeyringBackend`, a handful of methods; the IndexedDB implementation is below
// and a test can pass an in-memory one (and `keyring-indexeddb.test.ts` runs the real one over
// `fake-indexeddb`).

import {
  canonicalSpki,
  ecdhX,
  importExchangePublic,
  importSigningPublic,
  pointOfPublic,
  signWith,
  verifyWith,
} from './crypto';
import { bytesEqual, clearBytes } from './bytes';
import { attachedLength, isKeyOfShape, inputs } from './boundary';
import { KEYRING_DB, closeKeysDb, openKeysDb, readKey, readKeys, storedKey, wantedKids } from './keyring-read';
import type { KeyringStoreName, StoredKey } from './keyring-read';
import type { Bytes } from './bytes';
import type { ExchangeKey, SigningKey } from './device';
import { adoptHandle, isAesKey, isHandleOf, isHeld, issueHeld, keyOf } from './handles';
import type { SealKey } from './keys';
import { SealError } from './errors';

export { KEYRING_DB, KEYRING_VERSION, storedKey } from './keyring-read';
export type { KeyringStoreName, StoredHalf, StoredKey, StoredKeyHandle } from './keyring-read';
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

/**
 * The verified public statement of another account's root that a pin keeps (§4.7): the fields of
 * the epoch's statement (the signing key, the exchange key, `p`, reason and `at` together), never
 * the `Kmac` that verified its MAC or any other secret a caller's record may carry. Written and read
 * through [`projectPin`], so only these members ever reach IndexedDB or come back from it.
 */
export interface Pin {
  readonly account: string;
  readonly epoch: number;
  readonly kid: string;
  readonly p: string;
  /** base64url of `SPKI(Xₑ)`. */
  readonly exchange_spki: string;
  /** base64url of `SPKI(Gₑ)`. */
  readonly sign_spki: string;
  readonly reason: string;
  /** The writing device's HLC, its 26-character text. */
  readonly at: string;
}

const PIN_FIELDS = [
  'account',
  'epoch',
  'kid',
  'p',
  'exchange_spki',
  'sign_spki',
  'reason',
  'at',
] as const;

/**
 * The public statement of a pin, and nothing else: each listed member read once through the seal
 * boundary, unlisted members (a `kmac` beside the record that was checked, a secret a caller left in
 * the object) never read and never stored. A missing member, a non-string or an epoch outside §4.8's
 * range is `bad_input` (laneB E1 Astra B6).
 *
 * With `account`, the statement must also be *that* account's: a row is keyed by the account it
 * belongs to, and a legacy or damaged row holding another account's otherwise valid statement must
 * not read as this account's pin (laneB E1 fix-r3 R2). Both write layers pass the account they store
 * under, and both read layers the account they asked for.
 */
export function projectPin(value: unknown, account?: string): Pin {
  const i = inputs();
  try {
    const o = i.record(value, PIN_FIELDS);
    const epoch = o.epoch;
    if (typeof epoch !== 'number' || !Number.isInteger(epoch) || epoch < 1 || epoch > 0xffff_ffff) {
      throw new SealError('bad_input');
    }
    const statement = Object.freeze({
      account: i.text(o.account),
      epoch,
      kid: i.text(o.kid),
      p: i.text(o.p),
      exchange_spki: i.text(o.exchange_spki),
      sign_spki: i.text(o.sign_spki),
      reason: i.text(o.reason),
      at: i.text(o.at),
    });
    if (account !== undefined && statement.account !== account) throw new SealError('bad_input');
    return statement;
  } finally {
    i.clear();
  }
}

/** A key as the app hands it over and gets it back: the two handles and the caller's note. */
export interface KeyRecord extends KeyMeta {
  /** The store's key, the 22-character key id of §4.9. */
  readonly kid: string;
  /** The held key as `importSecret` issues it (§4.10): its kid and halves come from one secret. */
  readonly key: SealKey;
}

/** The usages each stored half must carry: a held key both seals and opens (§4.10, §4.9). */
const SEAL_USAGES: readonly KeyUsage[] = ['encrypt', 'decrypt'];
const WRAP_USAGES: readonly KeyUsage[] = ['encrypt', 'decrypt'];

/**
 * The four stores as the keyring needs them. They hold the *stored* record (see `keyring-read.ts`),
 * not the handles: the keyring converts on the way in and rebuilds on the way out, so a backend is
 * never handed a handle and never returns one. The IndexedDB implementation is `indexedDbBackend()`;
 * a test can hand `openKeyring` an in-memory one.
 */
export interface KeyringBackend {
  putKey(record: StoredKey): Promise<void>;
  getKey(kid: string): Promise<StoredKey | undefined>;
  /** The known ids among these, in the order asked, read in one transaction where the store allows. */
  getKeys(kids: readonly string[]): Promise<StoredKey[]>;
  allKeysForRole(role: string): Promise<StoredKey[]>;
  putDevice(records: DeviceRecords): Promise<void>;
  getDevice(): Promise<DeviceRecords | undefined>;
  putPin(account: string, pin: Pin): Promise<void>;
  /** The pin, or `undefined` only when the store has no row: an unreadable row is `bad_input` (F5). */
  getPin(account: string): Promise<Pin | undefined>;
  markSealed(scope: string): Promise<void>;
  isSealed(scope: string): Promise<boolean>;
  /** Every key, pin and sealed scope gone (D-152); `onBlocked` says another context still holds it. */
  erase(onBlocked?: () => void): Promise<void>;
}

/** The keyring as the app uses it: the backend's methods, with the store's own checks. */
export interface Keyring {
  putKey(record: KeyRecord): Promise<void>;
  getKey(kid: string): Promise<KeyRecord | undefined>;
  getKeys(kids: readonly string[]): Promise<KeyRecord[]>;
  allKeysForRole(role: string): Promise<KeyRecord[]>;
  putDevice(records: DeviceRecords): Promise<void>;
  getDevice(): Promise<DeviceRecords | undefined>;
  putPin(account: string, pin: Pin): Promise<void>;
  getPin(account: string): Promise<Pin | undefined>;
  markSealed(scope: string): Promise<void>;
  isSealed(scope: string): Promise<boolean>;
  erase(onBlocked?: () => void): Promise<void>;
}

/**
 * The record to store, or `bad_input`: the key must be a held key as `importSecret` (or this
 * keyring's reader) issued it, its kid and both halves from one secret and not parts of two; both
 * halves must be handles of the right purpose, over non-extractable AES-256-GCM keys with the
 * usages a held key needs, under the kid the record names. Only the documented fields are kept, and
 * each field is read exactly once: a caller's getter cannot hand one value to the checks and
 * another to the record (an issued key is frozen, so its own parts cannot change).
 */
function storedFromRecord(record: unknown): StoredKey {
  try {
    if (!record || typeof record !== 'object' || Array.isArray(record)) throw new SealError('bad_input');
    const r = record as Record<string, unknown>;
    const key = r.key;
    if (!isHeld(key)) throw new SealError('bad_input');
    const kid = r.kid;
    const role = r.role;
    const epoch = r.epoch;
    const scope = r.scope;
    const keyKid = key.kid;
    const sealHandle = key.seal;
    const wrapHandle = key.wrap;
    if (typeof kid !== 'string' || kid.length !== 22 || keyKid !== kid) throw new SealError('bad_input');
    const seal = keyOf(sealHandle);
    const wrap = keyOf(wrapHandle);
    if (!seal || !wrap) throw new SealError('bad_input');
    if (!isAesKey(seal, SEAL_USAGES) || !isAesKey(wrap, WRAP_USAGES)) throw new SealError('bad_input');
    if (!isHandleOf(sealHandle, 'seal') || !isHandleOf(wrapHandle, 'wrap')) {
      throw new SealError('bad_input');
    }
    const stored: StoredKey = {
      kid,
      key: { kid, seal: { purpose: 'seal', key: seal }, wrap: { purpose: 'wrap', key: wrap } },
      role: role as string,
    };
    const checked = storedKey({ ...stored, epoch, scope });
    if (!checked) throw new SealError('bad_input');
    return checked;
  } catch {
    // this store's own refusal, or a Proxy trap that throws in a read: one answer either way
    throw new SealError('bad_input');
  }
}

/** A stored record rebuilt into the app's record, or `undefined` when it is not a usable one. */
function recordFromStored(stored: StoredKey | undefined): KeyRecord | undefined {
  const valid = storedKey(stored);
  if (!valid) return undefined;
  try {
    // the purpose is the record's, the key is a fresh handle: a handle is only ever made here or by
    // `aesHandle`, so a value that came out of the store is never used as one
    const seal = adoptHandle('seal', valid.key.seal.key, SEAL_USAGES);
    const wrap = adoptHandle('wrap', valid.key.wrap.key, WRAP_USAGES);
    // the stored halves are trusted local data (§4.10): the validated record is the tuple it issues
    const record: KeyRecord = { kid: valid.kid, key: issueHeld(valid.kid, seal, wrap), role: valid.role };
    if (valid.epoch !== undefined) record.epoch = valid.epoch;
    if (valid.scope !== undefined) record.scope = valid.scope;
    return record;
  } catch {
    // a key that is not usable for its purpose is a corrupt cache entry, i.e. a miss (§4.10)
    return undefined;
  }
}

/** A private P-256 key of one algorithm, non-extractable, with the usage its half needs (§4.10). */
function isPrivateKey(value: unknown, name: 'ECDH' | 'ECDSA', usage: KeyUsage): value is CryptoKey {
  // one shape check shared with `device.ts` (D-443): the half, the algorithm, the curve, the usage
  // and a non-extractable key, so a record holds no other key than the one it says
  return isKeyOfShape(value, { type: 'private', algorithm: name, namedCurve: 'P-256', usages: [usage], extractable: false });
}

/** Copy a fixed-size device field after checking the view's intrinsic length. */
function snapshot(value: unknown, length: number, first?: number): Bytes | undefined {
  // `attachedLength` (D-443) is the one length answer: any realm's `Uint8Array`, no own property,
  // and a view a resizable buffer shrank out from under is no bytes. A Proxy trap it runs, or a
  // `set` on a torn view, is answered here rather than escaping (laneB F8, Neon 6)
  try {
    if (attachedLength(value) !== length) return undefined;
    const copy = new Uint8Array(length);
    copy.set(value as Bytes);
    if (first === undefined || copy[0] === first) return copy;
    copy.fill(0);
    return undefined;
  } catch {
    return undefined;
  }
}

/**
 * The whitelisted device record, or `undefined` when `value` is not one: the two non-extractable
 * private handles with the algorithm and usage their half needs, and public bytes that are really
 * the matching keys.
 *
 * The public halves are not just 91-byte arrays: each SPKI must be the one canonical P-256 encoding
 * (the import refuses an off-curve point), the exchange point must be the point of the exchange
 * SPKI, the exchange private key must belong to it (agreement by deriving with a fresh pair on both
 * sides), and the signing private key must verify under the signing SPKI. None of that exports a
 * private key. A record that fails any of it is not usable, so it is a cache miss (§4.10) rather
 * than a device whose seals and signatures fail later.
 *
 * The three public byte strings are copied before the first check that awaits, and only the copies
 * are checked, stored and returned: the caller's arrays (or the store's) can change while the
 * checks run, and the record must be the bytes that were proved, not whatever they hold afterwards.
 */
export async function deviceRecords(value: unknown): Promise<DeviceRecords | undefined> {
  try {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
    const record = value as Record<string, unknown>;
    const exchange = record.exchange as Record<string, unknown> | undefined;
    const signing = record.signing as Record<string, unknown> | undefined;
    if (!exchange || typeof exchange !== 'object' || !signing || typeof signing !== 'object') return undefined;
    // each field once: a getter cannot hand one value to the checks and another to the record
    const exchangePrivate = exchange.privateKey;
    const exchangePoint = exchange.publicPoint;
    const exchangeSpki = exchange.spki;
    const signingPrivate = signing.privateKey;
    const signingSpki = signing.spki;
    if (!isPrivateKey(exchangePrivate, 'ECDH', 'deriveBits')) return undefined;
    if (!isPrivateKey(signingPrivate, 'ECDSA', 'sign')) return undefined;
    // the bytes once, synchronously, before anything awaits: these copies are what is proved and kept
    const point = snapshot(exchangePoint, 65, 0x04);
    const spki = snapshot(exchangeSpki, 91);
    const signingKey = snapshot(signingSpki, 91);
    if (!point || !spki || !signingKey || !(await halvesBelong(exchangePrivate, point, spki, signingPrivate, signingKey))) {
      clearBytes(point, spki, signingKey);
      return undefined;
    }
    return {
      exchange: { privateKey: exchangePrivate, publicPoint: point, spki },
      signing: { privateKey: signingPrivate, spki: signingKey },
    };
  } catch {
    // a record that is no record, a Proxy trap that throws while one is read, or a store's corrupt
    // row: every one is a cache miss (§4.10), never a thrown foreign error (laneB F8, Neon 6)
    return undefined;
  }
}

/** The statement a device record's signing key is proved with: any fixed bytes will do. */
const DEVICE_PROOF = new TextEncoder().encode('chorus-device-key/1');

/**
 * Whether each public half is a canonical SPKI on P-256 and belongs to the private half beside it.
 * Nothing here reads a private key: the exchange halves are matched by ECDH (both sides of a fresh
 * pair must agree) and the signing halves by a signature that must verify. The values are the
 * copies `deviceRecords` took, not the caller's object or its arrays.
 */
async function halvesBelong(
  exchangePrivate: CryptoKey,
  exchangePoint: Bytes,
  exchangeSpki: Bytes,
  signingPrivate: CryptoKey,
  signingSpki: Bytes,
): Promise<boolean> {
  try {
    // the one canonical encoding, then the point: WebCrypto refuses an off-curve or malformed one
    const exchangePublic = await importExchangePublic(canonicalSpki(exchangeSpki));
    if (!bytesEqual(await pointOfPublic(exchangePublic), exchangePoint)) return false;
    // ECDH exposes only x, so this proof matches the public point up to its sign.
    const ephemeral = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, [
      'deriveBits',
    ])) as CryptoKeyPair;
    const [left, right] = await Promise.allSettled([
      ecdhX(exchangePrivate, ephemeral.publicKey),
      ecdhX(ephemeral.privateKey, exchangePublic),
    ]);
    try {
      if (left.status !== 'fulfilled' || right.status !== 'fulfilled' || !bytesEqual(left.value, right.value)) return false;
    } finally {
      clearBytes(left.status === 'fulfilled' ? left.value : undefined, right.status === 'fulfilled' ? right.value : undefined);
    }
    // the signing half: a statement signed with the private key must verify under the SPKI
    const signingPublic = await importSigningPublic(canonicalSpki(signingSpki));
    const signature = await signWith(signingPrivate, DEVICE_PROOF);
    return verifyWith(signingPublic, DEVICE_PROOF, signature);
  } catch {
    // not a canonical point, not a key of that curve, not the pair it says: a corrupt cache record
    return false;
  }
}

/** The record to store, or `bad_input`. */
async function checkedDevice(records: unknown): Promise<DeviceRecords> {
  const stored = await deviceRecords(records);
  if (!stored) throw new SealError('bad_input');
  return stored;
}

/**
 * The IndexedDB backend. Each call opens (once) the shared `chorus-keys` connection; reads go
 * through `keyring-read.ts`, so the page and the service worker agree on the records.
 *
 * The backend is the *store*: it writes what the keyring validated and returns what is on disk.
 * `deviceRecords` (a P-256 key agreement and a signature) runs once in `openKeyring`, not again
 * here; a record read back is validated there, so a corrupt one is still a miss.
 */
export function indexedDbBackend(): KeyringBackend {
  return {
    async putKey(record) {
      // checked, and so copied to its whitelisted fields, before the first await
      const checked = storedKey(record);
      if (!checked) throw new SealError('bad_input');
      await (await openKeysDb()).put('keys', checked);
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
      // a store again: `openKeyring` checks the record; this copies it (bytes included) before the
      // first await, so a caller's later change cannot reach the stored record, and clears the
      // copy's public bytes once IndexedDB has cloned them
      let snapshot: DeviceRecords;
      try {
        snapshot = structuredClone(records);
      } catch {
        throw new SealError('bad_input');
      }
      try {
        await (await openKeysDb()).put('device', snapshot, 'device');
      } finally {
        clearBytes(snapshot.exchange.publicPoint, snapshot.exchange.spki, snapshot.signing.spki);
      }
    },
    async getDevice() {
      return (await (await openKeysDb()).get('device', 'device')) as DeviceRecords | undefined;
    },
    async putPin(account, pin) {
      // only the public statement is stored: the projection reads the listed members once, before
      // the first await, never reads a secret beside them, and checks it is this account's (laneB
      // E1 Astra B6, fix-r3 R2)
      const statement = projectPin(pin, account);
      await (await openKeysDb()).put('pins', statement, account);
    },
    async getPin(account) {
      // §4.7, F5, R2: IndexedDB answers `undefined` for a missing row *and* for a row another
      // writer stored as `undefined`, so presence is read with a cursor in one transaction rather
      // than from a value; a row that is there but does not project, or names another account, is
      // an unreadable pin, never a miss. A miss is the only answer that means first use, and
      // returning it for a damaged row would silently re-pin whatever the server shows now.
      const db = await openKeysDb();
      // one readonly transaction, one cursor at the account's key: `idb` hands the cursor back as a
      // promise, and a `null` cursor is the only proof that the row is absent
      const cursor = await db.transaction('pins', 'readonly').objectStore('pins').openCursor(IDBKeyRange.only(account));
      if (cursor === null) return undefined;
      try {
        return projectPin(cursor.value, account);
      } catch {
        throw new SealError('bad_input');
      }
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
 * disagrees with its key, an exportable key, a half without the usages its purpose needs, an empty
 * scope) and `getKeys` returning the known ids in the order asked. A write converts the handles into
 * the stored halves; every read validates the record and rebuilds the handles, so a corrupt cache
 * entry is a miss here too.
 *
 * `openKeyring()` with no argument is the IndexedDB store. The argument exists for the tests.
 */
export async function openKeyring(backend: KeyringBackend = indexedDbBackend()): Promise<Keyring> {
  return {
    async putKey(record) {
      await backend.putKey(storedFromRecord(record));
    },
    async getKey(kid) {
      if (typeof kid !== 'string' || kid.length === 0) return undefined;
      return recordFromStored(await backend.getKey(kid));
    },
    async getKeys(kids) {
      const wanted = wantedKids(kids);
      if (wanted.length === 0) return [];
      const rows = await backend.getKeys(wanted);
      const byKid = new Map<string, KeyRecord>();
      for (const row of rows) {
        const record = recordFromStored(row);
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
        const record = recordFromStored(row);
        return record ? [record] : [];
      });
    },
    async putDevice(records) {
      await backend.putDevice(await checkedDevice(records));
    },
    async getDevice() {
      return await deviceRecords(await backend.getDevice());
    },
    async putPin(account, pin) {
      if (typeof account !== 'string' || account.length === 0) throw new SealError('bad_input');
      // projected once here as well, so a backend is never handed more than this account's public
      // statement (laneB E1 fix-r3 R2)
      const statement = projectPin(pin, account);
      await backend.putPin(account, statement);
    },
    async getPin(account) {
      if (typeof account !== 'string' || account.length === 0) return undefined;
      const stored = await backend.getPin(account);
      if (stored === undefined) return undefined;
      // unreadable is an error, never "no pin", and a statement for another account is not this
      // account's (§4.7, laneB E1 fix-r2 F5, fix-r3 R2)
      try {
        return projectPin(stored, account);
      } catch {
        throw new SealError('bad_input');
      }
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
