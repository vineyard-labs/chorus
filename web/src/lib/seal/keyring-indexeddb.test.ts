// The real IndexedDB path (ENCRYPTION.md §4.10, D-152), over `fake-indexeddb` (6.2.7, a devDependency
// pinned exactly): everything `keyring.test.ts` checks over an in-memory backend, plus the parts that
// only exist in a store — the database's own schema and index, records read from a second connection,
// `CryptoKey`s surviving the structured clone, and `eraseAll` deleting the database while another
// context holds it open.
//
// Node's `structuredClone` (which fake-indexeddb uses) keeps a `CryptoKey` a `CryptoKey`: it comes
// back non-extractable and still usable, so these tests use the real handles rather than a stand-in.

import 'fake-indexeddb/auto';
import { openDB } from 'idb';
import type { IDBPDatabase } from 'idb';
import { beforeEach, describe, expect, it } from 'vitest';
import { SealError } from './errors';
import { importSecret, open, seal, sealMulti, wrap } from './index';
import { closeKeysDb, openKeysDb, readKey, readKeys, storedKey } from './keyring-read';
import { keyOf } from './handles';
import { open as openWorker, openK, openW, unwrap } from './sw';
import { KEYRING_DB, KEYRING_VERSION, eraseAll, indexedDbBackend, openKeyring } from './keyring';

const utf8 = (s: string) => new TextEncoder().encode(s);
const nonce = new Uint8Array(12).fill(0xa1);
const ad = utf8('chorus-seal/1 keyring indexeddb test');
const secretA = new Uint8Array(32).fill(0x11);
const secretB = new Uint8Array(32).fill(0x22);

/** A verified public root statement as `projectPin` takes it (`Pin`), with no secret beside it. */
const PIN = {
  account: 'a2',
  epoch: 1,
  kid: 'KIDKIDKIDKIDKIDKIDKID',
  p: 'P',
  exchange_spki: 'EXCHANGE',
  sign_spki: 'SIGN',
  reason: 'setup',
  at: '2026-11-28T01:00:00.000000Z',
};
const pinOf = (account = PIN.account) => ({ ...PIN, account });

/** This context's connection dropped and the database deleted, so each case starts from nothing. */
async function freshDb(): Promise<void> {
  await closeKeysDb();
  await new Promise<void>((resolve) => {
    const request = indexedDB.deleteDatabase(KEYRING_DB);
    request.onsuccess = () => resolve();
    request.onerror = () => resolve();
    request.onblocked = () => resolve();
  });
}

beforeEach(freshDb);

describe('the IndexedDB keyring', () => {
  it('stores a held key and finds it again through the index and by id', async () => {
    const keyring = await openKeyring();
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    await keyring.putKey({ kid: a.kid, key: a, role: 'space', scope: 'space:s1', epoch: 2 });
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });

    const stored = await keyring.getKey(a.kid);
    expect(stored?.role).toBe('space');
    expect(stored?.scope).toBe('space:s1');
    expect(stored?.epoch).toBe(2);
    // the handles came back through IndexedDB's structured clone: still handles, still usable
    // the handles were rebuilt on the read: each is opaque, and its key came back from the store
    expect(stored?.key.seal.purpose).toBe('seal');
    expect(stored?.key.wrap.purpose).toBe('wrap');
    const inner = keyOf(stored!.key.seal)!;
    expect(inner instanceof CryptoKey).toBe(true);
    expect(inner.extractable).toBe(false);
    const envelope = await seal({ key: stored!.key, nonce, ad, value: 'out of the store' });
    expect(await open({ envelope, keys: [stored!.key], ad })).toBe('out of the store');

    expect((await keyring.getKeys([b.kid, a.kid, b.kid])).map((r) => r.kid)).toEqual([b.kid, a.kid]);
    expect((await keyring.allKeysForRole('space')).map((r) => r.kid)).toEqual([a.kid]);
    expect(await keyring.allKeysForRole('friend')).toEqual([]);
    // an id that is not a string, or is empty, never reaches the store (and does not abort a batch)
    expect(await keyring.getKeys([undefined as unknown as string, '', a.kid])).toHaveLength(1);
    expect(await keyring.getKey('')).toBeUndefined();
  });

  it('reads the same record from a second connection, the way the worker does', async () => {
    const a = await importSecret(secretA);
    await (await openKeyring()).putKey({ kid: a.kid, key: a, role: 'root' });

    // a second connection to the same database, as the service worker's own context would open
    const other = await openDB(KEYRING_DB, KEYRING_VERSION);
    const row = await other.get('keys', a.kid);
    expect(storedKey(row)?.kid).toBe(a.kid);
    other.close();

    // and the readers open their own connection when ours is dropped
    await closeKeysDb();
    expect((await readKey(a.kid))?.kid).toBe(a.kid);
    expect((await readKeys([a.kid, 'AAAAAAAAAAAAAAAAAAAAAA'])).map((r) => r.kid)).toEqual([a.kid]);
    // a bad id is dropped rather than throwing an IndexedDB DataError
    expect(await readKeys([undefined as unknown as string, ''])).toEqual([]);
    expect(await readKey('')).toBeUndefined();
  });

  it('accepts stored keys in the worker only as the tuples the reader issued (F2-A4)', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const keyring = await openKeyring();
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });
    const [left, right] = (await readKeys([a.kid, b.kid])).map((row) => row.key);
    const envelope = await seal({ key: b, nonce, ad, value: 'for b' });
    expect(await openWorker(envelope, [right], ad)).toBe('for b');

    const relabelled = { ...envelope, k: a.kid };
    const mixed = { ...left, seal: right.seal };
    await expect(openWorker(relabelled, [mixed], ad)).rejects.toMatchObject({ code: 'bad_key' });
    await expect(openK(relabelled, mixed, ad)).rejects.toMatchObject({ code: 'bad_key' });
    const callable = Object.assign(() => {}, right);
    await expect(openK(relabelled, callable, ad)).rejects.toMatchObject({ code: 'bad_key' });

    const mixedWrap = { ...right, wrap: left.wrap };
    const wrapped = await wrap({ key: a, nonce, secret: secretB, what: 'env', to: 'test', context: ad });
    await expect(unwrap(mixedWrap, wrapped, 'env', 'test', ad)).rejects.toMatchObject({ code: 'bad_key' });
    const multi = await sealMulti({
      content: secretA, nonce, ad, value: 'audience b', audiences: [{ key: b, wrapNonce: nonce }],
    });
    expect(await openW(multi, [right], ad)).toBe('audience b');
    await expect(openW(multi, [mixedWrap], ad)).rejects.toMatchObject({ code: 'bad_key' });
    expect(Object.isFrozen(right)).toBe(true);
    expect(Object.isFrozen(right.seal)).toBe(true);
    expect(Object.isFrozen(right.wrap)).toBe(true);
  });

  it('stores only the pin’s public statement, with extra secret fields dropped before the await (B6)', async () => {
    const keyring = await openKeyring();
    const pin = { ...pinOf('account'), kmac: 'a-mac-secret', nested: new Uint8Array([1, 2, 3]) };
    const pending = keyring.putPin('account', pin);
    pin.reason = 'changed';
    await pending;
    // the statement as it was before the await, and nothing a verifier held beside it
    expect(await keyring.getPin('account')).toEqual(pinOf('account'));
    const raw = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      const stored = await raw.get('pins', 'account');
      expect(stored).toEqual(pinOf('account'));
      expect(Object.hasOwn(stored as object, 'kmac')).toBe(false);
      expect(Object.hasOwn(stored as object, 'nested')).toBe(false);
    } finally {
      raw.close();
    }
  });

  it('refuses a pin that is not the verified public statement, and reports a corrupt stored one (B6, F5)', async () => {
    const backend = indexedDbBackend();
    for (const bad of [() => {}, new Proxy({}, {}), {}, { ...pinOf(), epoch: 0 }]) {
      let caught: unknown;
      try {
        await backend.putPin('account', bad as never);
      } catch (e) {
        caught = e;
      }
      expect(caught).toBeInstanceOf(SealError);
      expect((caught as SealError).code).toBe('bad_input');
    }
    // a row another writer left behind is "pin unreadable", never "no pin": reading it as first use
    // would silently re-pin whatever the server shows now (laneB E1 fix-r2 F5)
    await openKeysDb();
    const raw = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      await raw.put('pins', { only: 'a secret' }, 'account');
    } finally {
      raw.close();
    }
    await expect((await openKeyring()).getPin('account')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // an account with no row at all is still a miss, which is what first use means
    expect(await (await openKeyring()).getPin('other')).toBeUndefined();
  });

  it('keys a pin by its account, and never reads a row as a miss (R2)', async () => {
    const keyring = await openKeyring();
    await openKeysDb();
    const raw = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      // IndexedDB answers `undefined` both for no row and for a row another writer left as
      // `undefined`, so a store lookup cannot tell them apart; presence has to be read.
      await raw.put('pins', undefined, 'empty');
      // and one account's row can hold another account's otherwise valid public statement
      await raw.put('pins', pinOf('b2'), 'a2');
    } finally {
      raw.close();
    }
    // an explicit undefined row is unreadable, not "first use"
    await expect((await openKeyring()).getPin('empty')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // a statement for another account is not this account's pin
    await expect((await openKeyring()).getPin('a2')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // the same at the backend layer, which projects through the same check
    await expect(indexedDbBackend().getPin('a2')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    await expect(indexedDbBackend().getPin('empty')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // a genuine miss and a row of the right account still answer as before
    expect(await keyring.getPin('nobody')).toBeUndefined();
    await keyring.putPin('c3', pinOf('c3'));
    expect(await keyring.getPin('c3')).toEqual(pinOf('c3'));
  });

  it('skips a record another writer left behind', async () => {
    const a = await importSecret(secretA);
    await (await openKeyring()).putKey({ kid: a.kid, key: a, role: 'root' });
    const other = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      // a record whose halves are not the halves they say, and one whose kid disagrees with them
      await other.put('keys', { kid: 'AAAAAAAAAAAAAAAAAAAAAA', key: { kid: 'AAAAAAAAAAAAAAAAAAAAAA' }, role: 'root' });
      await other.put('keys', {
        kid: 'BBBBBBBBBBBBBBBBBBBBBB',
        key: { kid: 'CCCCCCCCCCCCCCCCCCCCCC', seal: { purpose: 'seal', key: null }, wrap: { purpose: 'wrap', key: null } },
        role: 'root',
      });
    } finally {
      other.close();
    }

    expect(await readKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    expect(await readKeys(['AAAAAAAAAAAAAAAAAAAAAA', 'BBBBBBBBBBBBBBBBBBBBBB', a.kid])).toHaveLength(1);
    const keyring = await openKeyring();
    expect(await keyring.getKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    expect(await keyring.getKey('BBBBBBBBBBBBBBBBBBBBBB')).toBeUndefined();
    expect((await keyring.allKeysForRole('root')).map((r) => r.kid)).toEqual([a.kid]);
  });

  it('deletes the database while another context closes on versionchange', async () => {
    const a = await importSecret(secretA);
    await (await openKeyring()).putKey({ kid: a.kid, key: a, role: 'root' });

    let other: IDBPDatabase | undefined = await openDB(KEYRING_DB, KEYRING_VERSION, {
      blocking() {
        // what a context using this module does: close our own connection so the delete can go on
        other?.close();
        other = undefined;
      },
    });
    try {
      await eraseAll();
      expect(other).toBeUndefined();
    } finally {
      other?.close();
    }

    // the database is gone, not merely emptied: a new one is created without the old record
    const keyring = await openKeyring();
    expect(await keyring.getKey(a.kid)).toBeUndefined();
  });

  it('calls onBlocked while another context holds the database, and resolves once it closes', async () => {
    const a = await importSecret(secretA);
    await (await openKeyring()).putKey({ kid: a.kid, key: a, role: 'root' });

    // a connection that ignores versionchange: an older client, or a long-running transaction
    const other = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      let blocked = 0;
      const erased = eraseAll(() => {
        blocked++;
      });
      // the request is blocked, so the promise is still pending; the stores are already empty
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(blocked).toBe(1);
      other.close();
      await erased;
      expect(blocked).toBe(1); // once, not once per check
    } finally {
      other.close();
    }
    expect(await readKey(a.kid)).toBeUndefined();
  });

  it('deletes a database this build cannot open (a newer schema), where the clear fails', async () => {
    // a database at a version from a newer build, with no store this schema knows
    const future = await openDB(KEYRING_DB, KEYRING_VERSION + 1, {
      upgrade(d) {
        d.createObjectStore('keys', { keyPath: 'kid' });
      },
    });
    try {
      await future.put('keys', { kid: 'AAAAAAAAAAAAAAAAAAAAAA' });
    } finally {
      future.close();
    }
    await closeKeysDb(); // our cached connection, if any, would be on the older version

    // the clear cannot touch a store this schema does not know; the delete must still happen
    await eraseAll();
    const fresh = await openDB(KEYRING_DB, KEYRING_VERSION, {
      upgrade(d) {
        d.createObjectStore('keys', { keyPath: 'kid' });
      },
    });
    try {
      expect(await fresh.get('keys', 'AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    } finally {
      fresh.close();
    }
  });

  it('retries an open that failed instead of caching the failure', async () => {
    // a schema newer than this build makes `openKeysDb` reject with VersionError
    const future = await openDB(KEYRING_DB, KEYRING_VERSION + 1);
    future.close();
    await closeKeysDb();

    await expect(openKeysDb()).rejects.toThrow();
    // the failed open was forgotten: deleting the newer database lets the next call succeed
    await freshDb();
    const a = await importSecret(secretA);
    const keyring = await openKeyring(indexedDbBackend());
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    expect((await keyring.getKey(a.kid))?.kid).toBe(a.kid);
  });

  it('skips a record whose half lacks a usage a held key needs', async () => {
    const a = await importSecret(secretA);
    const good = {
      kid: a.kid,
      seal: { purpose: 'seal' as const, key: keyOf(a.seal)! },
      wrap: { purpose: 'wrap' as const, key: keyOf(a.wrap)! },
    };
    // each half of a held key both encrypts and decrypts: one that cannot is a record nothing can
    // use, so it is a cache miss rather than a key that fails later
    const encryptOnly = await crypto.subtle.importKey('raw', new Uint8Array(32).fill(0x33), 'AES-GCM', false, ['encrypt']);
    const decryptOnly = await crypto.subtle.importKey('raw', new Uint8Array(32).fill(0x44), 'AES-GCM', false, ['decrypt']);
    await openKeysDb(); // the schema exists before a second connection writes to it
    const other = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      await other.put('keys', { kid: a.kid, key: { ...good, seal: { purpose: 'seal', key: encryptOnly } }, role: 'root' });
      await other.put('keys', {
        kid: 'ZZZZZZZZZZZZZZZZZZZZZZ',
        key: { kid: 'ZZZZZZZZZZZZZZZZZZZZZZ', seal: good.seal, wrap: { purpose: 'wrap', key: decryptOnly } },
        role: 'root',
      });
    } finally {
      other.close();
    }

    expect(await readKey(a.kid)).toBeUndefined();
    expect(await readKey('ZZZZZZZZZZZZZZZZZZZZZZ')).toBeUndefined();
    expect(await readKeys([a.kid, 'ZZZZZZZZZZZZZZZZZZZZZZ'])).toEqual([]);
    const keyring = await openKeyring();
    expect(await keyring.getKey(a.kid)).toBeUndefined();
    expect(await keyring.allKeysForRole('root')).toEqual([]);
  });

  it('keeps the device record and the pins in their own stores', async () => {
    const { generateExchangeKey, generateSigningKey } = await import('./index');
    const keyring = await openKeyring();
    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    await keyring.putDevice(device);
    const stored = await keyring.getDevice();
    expect(stored?.exchange.spki).toEqual(device.exchange.spki);
    expect(stored?.exchange.privateKey.extractable).toBe(false);

    // a device record another writer left with all-zero SPKI bytes is a cache miss, not a device
    const other = await openDB(KEYRING_DB, KEYRING_VERSION);
    try {
      await other.put('device', { exchange: { ...device.exchange, spki: new Uint8Array(91) }, signing: device.signing }, 'device');
    } finally {
      other.close();
    }
    expect(await keyring.getDevice()).toBeUndefined();

    await keyring.putPin('a2', pinOf('a2'));
    expect(await keyring.getPin('a2')).toEqual(pinOf('a2'));

    await keyring.markSealed('space:s1');
    expect(await keyring.isSealed('space:s1')).toBe(true);

    // eraseAll takes every store with it; the device record was overwritten with a corrupt one, so
    // put the good one back first (the store keeps what it is given) and then erase everything
    await keyring.putDevice(device);
    await keyring.erase();
    expect(await keyring.getDevice()).toBeUndefined();
    expect(await keyring.getPin('a2')).toBeUndefined();
    expect(await keyring.isSealed('space:s1')).toBe(false);
  });
});
