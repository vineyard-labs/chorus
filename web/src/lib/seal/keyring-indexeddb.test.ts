// The real IndexedDB path (ENCRYPTION.md §4.10, D-152), over `fake-indexeddb` (6.2.7, a devDependency
// pinned exactly): everything `keyring.test.ts` checks over an in-memory backend, plus the parts that
// only exist in a store — the rows in the replica database's `kv`, records read from a second
// connection, `CryptoKey`s surviving the structured clone, every write fenced like the replica's
// (D-481: a tab that lost the lock writes nothing), and a wipe (D-152) taking the keyring with it.
//
// Node's `structuredClone` (which fake-indexeddb uses) keeps a `CryptoKey` a `CryptoKey`: it comes
// back non-extractable and still usable, so these tests use the real handles rather than a stand-in.

import 'fake-indexeddb/auto';
import { openDB } from 'idb';
import { beforeEach, describe, expect, it } from 'vitest';
import { SealError } from './errors';
import { importSecret, open, seal, sealMulti, wrap } from './index';
import { readKey, readKeys, storedKey } from './keyring-read';
import { keyOf } from './handles';
import { open as openWorker, openK, openW, unwrap } from './sw';
import { DEVICE_ROW, KEY_ROW, PIN_ROW, SCOPE_ROW, indexedDbBackend, openKeyring } from './keyring';
import {
  DB_VERSION,
  FenceLost,
  claimGeneration,
  keyringFind,
  keyringGet,
  keyringPut,
  keyringScan,
  loadHead,
  onBehalf,
  saveDeviceSetting,
  wipe,
} from '../sync/persist';
import type { KeyringFence } from '../sync/persist';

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

/** The replica database (`sync/persist.ts`), where the keyring's rows live. */
const REPLICA_DB = 'chorus';

/** This tab's fence: the grant it claimed, as the syncing tab does when the Web Lock comes to it. */
let fence: KeyringFence;

/** The copy wiped (D-152) and a new grant claimed, so each case starts from nothing and holds the lock. */
beforeEach(async () => {
  await wipe();
  fence = await claimGeneration();
});

/** The keyring over the real store, writing under this tab's fence. */
const keyringNow = () => openKeyring(indexedDbBackend(fence));

/** A second connection to the replica database, as another writer (an older build, a foreign
 * script) or the service worker's own context would open; the test writes raw rows through it. */
async function raw<T>(body: (db: Awaited<ReturnType<typeof openDB>>) => Promise<T>): Promise<T> {
  const db = await openDB(REPLICA_DB, DB_VERSION);
  try {
    return await body(db);
  } finally {
    db.close();
  }
}

describe('the IndexedDB keyring', () => {
  it('stores a held key and finds it again by role and by id', async () => {
    const keyring = await keyringNow();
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
    await (await keyringNow()).putKey({ kid: a.kid, key: a, role: 'root' });

    // a second connection to the same database, as the service worker's own context would open
    const row = await raw((other) => other.get('kv', KEY_ROW + a.kid));
    expect(storedKey(row)?.kid).toBe(a.kid);

    expect((await readKey(a.kid))?.kid).toBe(a.kid);
    expect((await readKeys([a.kid, 'AAAAAAAAAAAAAAAAAAAAAA'])).map((r) => r.kid)).toEqual([a.kid]);
    // a bad id is dropped rather than throwing an IndexedDB DataError
    expect(await readKeys([undefined as unknown as string, ''])).toEqual([]);
    expect(await readKey('')).toBeUndefined();
  });

  it('accepts stored keys in the worker only as the tuples the reader issued (F2-A4)', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const keyring = await keyringNow();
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
    const keyring = await keyringNow();
    const pin = { ...pinOf('account'), kmac: 'a-mac-secret', nested: new Uint8Array([1, 2, 3]) };
    const pending = keyring.putPin('account', pin);
    pin.reason = 'changed';
    await pending;
    // the statement as it was before the await, and nothing a verifier held beside it
    expect(await keyring.getPin('account')).toEqual(pinOf('account'));
    const stored = await raw((db) => db.get('kv', PIN_ROW + 'account'));
    expect(stored).toEqual(pinOf('account'));
    expect(Object.hasOwn(stored as object, 'kmac')).toBe(false);
    expect(Object.hasOwn(stored as object, 'nested')).toBe(false);
  });

  it('refuses a pin that is not the verified public statement, and reports a corrupt stored one (B6, F5)', async () => {
    const backend = indexedDbBackend(fence);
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
    await raw((db) => db.put('kv', { only: 'a secret' }, PIN_ROW + 'account'));
    await expect((await keyringNow()).getPin('account')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // an account with no row at all is still a miss, which is what first use means
    expect(await (await keyringNow()).getPin('other')).toBeUndefined();
  });

  it('keys a pin by its account, and never reads a row as a miss (R2)', async () => {
    const keyring = await keyringNow();
    await raw(async (db) => {
      // IndexedDB answers `undefined` both for no row and for a row another writer left as
      // `undefined`, so a store lookup cannot tell them apart; presence has to be read.
      await db.put('kv', undefined, PIN_ROW + 'empty');
      // and one account's row can hold another account's otherwise valid public statement
      await db.put('kv', pinOf('b2'), PIN_ROW + 'a2');
    });
    // an explicit undefined row is unreadable, not "first use"
    await expect((await keyringNow()).getPin('empty')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // a statement for another account is not this account's pin
    await expect((await keyringNow()).getPin('a2')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // the same at the backend layer, which projects through the same check
    await expect(indexedDbBackend(fence).getPin('a2')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    await expect(indexedDbBackend(fence).getPin('empty')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // a genuine miss and a row of the right account still answer as before
    expect(await keyring.getPin('nobody')).toBeUndefined();
    await keyring.putPin('c3', pinOf('c3'));
    expect(await keyring.getPin('c3')).toEqual(pinOf('c3'));
  });

  it('skips a record another writer left behind', async () => {
    const a = await importSecret(secretA);
    await (await keyringNow()).putKey({ kid: a.kid, key: a, role: 'root' });
    await raw(async (other) => {
      // a record whose halves are not the halves they say, and one whose kid disagrees with them
      await other.put('kv', { kid: 'AAAAAAAAAAAAAAAAAAAAAA', key: { kid: 'AAAAAAAAAAAAAAAAAAAAAA' }, role: 'root' }, KEY_ROW + 'AAAAAAAAAAAAAAAAAAAAAA');
      await other.put('kv', {
        kid: 'BBBBBBBBBBBBBBBBBBBBBB',
        key: { kid: 'CCCCCCCCCCCCCCCCCCCCCC', seal: { purpose: 'seal', key: null }, wrap: { purpose: 'wrap', key: null } },
        role: 'root',
      }, KEY_ROW + 'BBBBBBBBBBBBBBBBBBBBBB');
    });

    expect(await readKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    expect(await readKeys(['AAAAAAAAAAAAAAAAAAAAAA', 'BBBBBBBBBBBBBBBBBBBBBB', a.kid])).toHaveLength(1);
    const keyring = await keyringNow();
    expect(await keyring.getKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    expect(await keyring.getKey('BBBBBBBBBBBBBBBBBBBBBB')).toBeUndefined();
    expect((await keyring.allKeysForRole('root')).map((r) => r.kid)).toEqual([a.kid]);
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
    await raw(async (other) => {
      await other.put('kv', { kid: a.kid, key: { ...good, seal: { purpose: 'seal', key: encryptOnly } }, role: 'root' }, KEY_ROW + a.kid);
      await other.put('kv', {
        kid: 'ZZZZZZZZZZZZZZZZZZZZZZ',
        key: { kid: 'ZZZZZZZZZZZZZZZZZZZZZZ', seal: good.seal, wrap: { purpose: 'wrap', key: decryptOnly } },
        role: 'root',
      }, KEY_ROW + 'ZZZZZZZZZZZZZZZZZZZZZZ');
    });

    expect(await readKey(a.kid)).toBeUndefined();
    expect(await readKey('ZZZZZZZZZZZZZZZZZZZZZZ')).toBeUndefined();
    expect(await readKeys([a.kid, 'ZZZZZZZZZZZZZZZZZZZZZZ'])).toEqual([]);
    const keyring = await keyringNow();
    expect(await keyring.getKey(a.kid)).toBeUndefined();
    expect(await keyring.allKeysForRole('root')).toEqual([]);
  });

  it('keeps the device record, the pins and the sealed scopes in their own rows', async () => {
    const { generateExchangeKey, generateSigningKey } = await import('./index');
    const keyring = await keyringNow();
    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    await keyring.putDevice(device);
    const stored = await keyring.getDevice();
    expect(stored?.exchange.spki).toEqual(device.exchange.spki);
    expect(stored?.exchange.privateKey.extractable).toBe(false);

    // a device record another writer left with all-zero SPKI bytes is a cache miss, not a device
    await raw((other) => other.put('kv', { exchange: { ...device.exchange, spki: new Uint8Array(91) }, signing: device.signing }, DEVICE_ROW));
    expect(await keyring.getDevice()).toBeUndefined();

    await keyring.putPin('a2', pinOf('a2'));
    expect(await keyring.getPin('a2')).toEqual(pinOf('a2'));

    await keyring.markSealed('space:s1');
    expect(await keyring.isSealed('space:s1')).toBe(true);

    expect(await raw((db) => db.get('kv', SCOPE_ROW + 'space:s1'))).toBe('space:s1');

    // erase takes every keyring row with it and nothing else; the device record was overwritten with
    // a corrupt one, so put the good one back first (the store keeps what it is given)
    await keyring.putDevice(device);
    await saveDeviceSetting('theme', 'dark', fence);
    await keyring.erase();
    expect(await keyring.getDevice()).toBeUndefined();
    expect(await keyring.getPin('a2')).toBeUndefined();
    expect(await keyring.isSealed('space:s1')).toBe(false);
    expect(await raw((db) => db.get('kv', 'setting:theme'))).toBe('dark');
  });

  it('writes nothing once another tab claimed the lock (D-481)', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const { generateExchangeKey, generateSigningKey } = await import('./index');
    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const stale = await keyringNow();
    await stale.putKey({ kid: a.kid, key: a, role: 'root' });
    await stale.putPin('a2', pinOf('a2'));

    // the Web Lock goes to another tab, which claims a new grant and writes the newer pin
    const newer = await claimGeneration();
    const current = await openKeyring(indexedDbBackend(newer));
    await current.putPin('a2', { ...pinOf('a2'), epoch: 2 });

    // every write of the tab that lost the lock is refused whole, whatever it was
    const refused = [
      () => stale.putPin('a2', pinOf('a2')),
      () => stale.putKey({ kid: b.kid, key: b, role: 'root' }),
      () => stale.putDevice(device),
      () => stale.markSealed('space:s1'),
      () => stale.erase(),
    ];
    for (const write of refused) await expect(write()).rejects.toBeInstanceOf(FenceLost);
    // and the newer state is what is stored
    expect((await current.getPin('a2'))?.epoch).toBe(2);
    expect(await current.getKey(b.kid)).toBeUndefined();
    expect((await current.getKey(a.kid))?.kid).toBe(a.kid);
    expect(await current.getDevice()).toBeUndefined();
    expect(await current.isSealed('space:s1')).toBe(false);
    // reading needs no fence: the stale tab (or the service worker) still reads
    expect((await stale.getPin('a2'))?.epoch).toBe(2);
  });

  it('erases every name under the prefix, the highest code units included, and nothing past it', async () => {
    const high = String.fromCharCode(0xffff);
    const keyring = await keyringNow();
    await raw(async (db) => {
      await db.put('kv', 'x', `seal-${high}more`); // past the old inclusive `seal-` + U+FFFF bound
      await db.put('kv', 'x', `${SCOPE_ROW}${high}${high}more`);
      await db.put('kv', 'kept', 'seal.');
    });
    await keyring.erase();
    expect(await raw((db) => db.get('kv', `seal-${high}more`))).toBeUndefined();
    expect(await raw((db) => db.get('kv', `${SCOPE_ROW}${high}${high}more`))).toBeUndefined();
    expect(await raw((db) => db.get('kv', 'seal.'))).toBe('kept');
  });

  it('reads and writes keyring rows only, never the grant or the device record', async () => {
    await loadHead();
    for (const name of ['lock_grant', 'device', 'meta', 'setting:theme', 'seal', '']) {
      await expect(keyringGet([name])).rejects.toThrow('not a keyring name');
      await expect(keyringGet([KEY_ROW + 'x', name])).rejects.toThrow('not a keyring name');
      await expect(keyringFind(name)).rejects.toThrow('not a keyring name');
      await expect(keyringScan(name)).rejects.toThrow('not a keyring name');
      await expect(keyringPut(name, 'x', fence)).rejects.toThrow('not a keyring name');
    }
    // the grant this tab holds is still the one it claimed: nothing was written
    await expect(keyringPut(SCOPE_ROW + 'space:s1', 'space:s1', fence)).resolves.toBeUndefined();
  });

  it('never answers with a key stored under another key’s id', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const keyring = await keyringNow();
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });
    // B's valid record copied under A's name, as another writer (or damage) could leave it: the
    // value is a key, but not the key that name stores
    await raw(async (db) => db.put('kv', await db.get('kv', KEY_ROW + b.kid), KEY_ROW + a.kid));

    expect(await readKey(a.kid)).toBeUndefined();
    expect(await readKeys([a.kid])).toEqual([]);
    expect((await readKeys([a.kid, b.kid])).map((r) => r.kid)).toEqual([b.kid]);
    expect(await keyring.getKey(a.kid)).toBeUndefined();
    expect(await keyring.getKeys([a.kid])).toEqual([]);
    // the scan by role finds B once, under its own name, and drops the copy
    expect((await keyring.allKeysForRole('root')).map((r) => r.kid)).toEqual([b.kid]);
    expect((await keyring.getKey(b.kid))?.kid).toBe(b.kid);
  });

  it('refuses every fence but the syncing tab’s grant, even one that still admits other writes', async () => {
    const a = await importSecret(secretA);
    await loadHead(); // the copy this tab opened, so `onBehalf` names the current store
    const current = await keyringNow();
    await current.putPin('a2', { ...pinOf('a2'), epoch: 2 });
    // these still admit their own writes after a lock handover (the store is unchanged), which is
    // exactly why the keyring refuses them: a tab that lost the lock could put an older pin back
    const others = [
      onBehalf('device', { device: 'd1' }),
      onBehalf('setting'),
      { open: 'own-ops', store: 'any' },
      { open: 'no-web-locks', store: 'any' },
      { open: 'claim' },
      { open: 'wipe' },
    ] as unknown as KeyringFence[];
    for (const other of others) {
      const keyring = await openKeyring(indexedDbBackend(other));
      await expect(keyring.putPin('a2', pinOf('a2'))).rejects.toBeInstanceOf(FenceLost);
      await expect(keyring.putKey({ kid: a.kid, key: a, role: 'root' })).rejects.toBeInstanceOf(FenceLost);
      await expect(keyring.markSealed('space:s1')).rejects.toBeInstanceOf(FenceLost);
      await expect(keyring.erase()).rejects.toBeInstanceOf(FenceLost);
    }
    expect((await current.getPin('a2'))?.epoch).toBe(2);
    expect(await current.getKey(a.kid)).toBeUndefined();
    expect(await current.isSealed('space:s1')).toBe(false);
  });

  it('goes with the copy when it is wiped (D-152), and a write fenced before the wipe is refused', async () => {
    const a = await importSecret(secretA);
    const keyring = await keyringNow();
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    await keyring.putPin('a2', pinOf('a2'));
    await keyring.markSealed('space:s1');

    await wipe();
    expect(await readKey(a.kid)).toBeUndefined();
    expect(await keyring.getPin('a2')).toBeUndefined();
    expect(await keyring.isSealed('space:s1')).toBe(false);
    await expect(keyring.putKey({ kid: a.kid, key: a, role: 'root' })).rejects.toBeInstanceOf(FenceLost);
    expect(await readKey(a.kid)).toBeUndefined();
    // the replica's own head is untouched by the keyring's rows
    expect((await loadHead()).meta).toBe('');
  });
});
