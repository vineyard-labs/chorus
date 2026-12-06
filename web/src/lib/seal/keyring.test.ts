// The key store's logic, over an in-memory backend: the checks the keyring adds on top of a store —
// the kid, the purpose, the algorithm, the extractability — the id filtering, and that a stored key
// still seals and opens after a round trip (the property IndexedDB's structured clone gives, since a
// `CryptoKey` clones and stays non-extractable). The store's records hold keys and purposes; the
// handles are rebuilt on every read, so nothing here depends on a handle surviving a clone.
// `keyring-indexeddb.test.ts` runs the same code over the real IndexedDB path (`fake-indexeddb`),
// including the fence and the wipe; nothing here needs a browser.

import { describe, expect, it, vi } from 'vitest';
import { runInNewContext } from 'node:vm';
import { openDB } from 'idb';
import { generateExchangeKey, generateSigningKey, importSecret, open, seal } from './index';
import { SealError } from './errors';
import type { DeviceRecords, StoredKey, KeyringBackend, Pin } from './keyring';
import { deviceRecords, openKeyring } from './keyring';
import { storedKey } from './keyring-read';
import { adoptHandle, keyOf } from './handles';

vi.mock('idb', () => ({ openDB: vi.fn() }));

const utf8 = (s: string) => new TextEncoder().encode(s);
const nonce = new Uint8Array(12).fill(0xa1);
const ad = utf8('chorus-seal/1 keyring test');

/** A verified public root statement as `projectPin` takes it (`Pin`), with no secret beside it. */
const PIN: Pin = {
  account: 'a2',
  epoch: 1,
  kid: 'KIDKIDKIDKIDKIDKIDKID',
  p: 'P',
  exchange_spki: 'EXCHANGE',
  sign_spki: 'SIGN',
  reason: 'setup',
  at: '2026-11-28T01:00:00.000000Z',
};
const pinOf = (account = PIN.account): Pin => ({ ...PIN, account });

/**
 * A `Map` per store: the same shape as `KeyringBackend` (stored records, not handles), with a
 * `structuredClone` on the way in, and a way to put a corrupt record there directly (which is what
 * a store written by an older build, or by something that is not this module, looks like).
 */
function memoryBackend(): KeyringBackend & {
  rawKey(record: unknown): void;
  rawDevice(record: unknown): void;
  rawPin(account: string, record: unknown): void;
} {
  const keys = new Map<string, StoredKey>();
  const pins = new Map<string, Pin>();
  const sealed = new Set<string>();
  let device: DeviceRecords | undefined;
  return {
    async putKey(record) {
      keys.set(record.kid, structuredClone(record));
    },
    async getKey(kid) {
      return keys.get(kid);
    },
    async getKeys(kids) {
      return kids.flatMap((kid) => {
        const row = keys.get(kid);
        return row ? [row] : [];
      });
    },
    async allKeysForRole(role) {
      return [...keys.values()].filter((r) => r.role === role);
    },
    async putDevice(records) {
      device = structuredClone(records);
    },
    async getDevice() {
      return device;
    },
    async putPin(account, pin) {
      pins.set(account, pin);
    },
    async getPin(account) {
      return pins.get(account);
    },
    async markSealed(scope) {
      sealed.add(scope);
    },
    async isSealed(scope) {
      return sealed.has(scope);
    },
    async erase() {
      keys.clear();
      pins.clear();
      sealed.clear();
      device = undefined;
    },
    rawKey(record: unknown) {
      const r = record as { kid?: string } | null;
      if (r && typeof r.kid === 'string') keys.set(r.kid, record as StoredKey);
    },
    rawDevice(record: unknown) {
      device = record as DeviceRecords;
    },
    rawPin(account: string, record: unknown) {
      pins.set(account, record as Pin);
    },
  };
}

const secretA = new Uint8Array(32).fill(0x11);
const secretB = new Uint8Array(32).fill(0x22);

it('sends the original records and ids to the database after its connection opens', async () => {
  // the replica database's `kv` as persist's fenced `write` and `read` use it: the grant this tab
  // holds, and every put recorded with the row name it was stored under
  const fence = { gen: 1, token: 't' };
  const put = vi.fn(async (value: unknown, _name?: string) => structuredClone(value));
  const get = vi.fn(async (name: string) => (name === 'lock_grant' ? { ...fence, store: '' } : undefined));
  const db = {
    close: vi.fn(),
    transaction: () => ({ objectStore: () => ({ get, put }), done: Promise.resolve(), abort: vi.fn() }),
  };
  let connect!: (value: typeof db) => void;
  const pendingDb = new Promise<typeof db>((resolve) => { connect = resolve; });
  vi.mocked(openDB).mockReturnValue(pendingDb as unknown as ReturnType<typeof openDB>);
  // a fresh persist (through a fresh keyring), so its cached connection is this fake one only for
  // this test, and the modules are reset again after it
  vi.resetModules();
  const { indexedDbBackend, readKeys } = await import('./keyring');

  try {
    const backend = indexedDbBackend(fence);
    const key = await importSecret(secretA);
    const record = storedShape(key.kid, key) as StoredKey & { key: { kid: string }; role: string };
    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const point = device.exchange.publicPoint.slice();
    const pin = { ...PIN, account: 'acc', reason: 'first', kmac: 'a-mac-secret' };
    const kids = [key.kid];
    const pending = [
      backend.putKey(record),
      backend.putDevice(device),
      backend.putPin('acc', pin),
      readKeys(kids),
    ];
    record.key.kid = 'changed';
    record.role = 'other';
    device.exchange.publicPoint.fill(0);
    pin.reason = 'changed';
    kids[0] = 'other';
    connect(db);
    await Promise.all(pending);
    // by row name, not by call order: the device record's pair check awaits before its put
    const values = await Promise.all(put.mock.results.map(({ value }) => value));
    const stored = Object.fromEntries(put.mock.calls.map(([, name], i) => [name, values[i]]));
    expect(stored[`seal-key:${key.kid}`]).toMatchObject({ role: 'root', key: { kid: key.kid } });
    expect(stored['seal-device']).toMatchObject({ exchange: { publicPoint: point } });
    // the public statement as it was before the await, and no `kmac` beside it
    expect(stored['seal-pin:acc']).toEqual({ ...PIN, account: 'acc', reason: 'first' });
    // each write read the grant first (the fence); the one read asked for the original id
    expect(get.mock.calls.filter(([name]) => name !== 'lock_grant')).toEqual([[`seal-key:${key.kid}`]]);
  } finally {
    vi.mocked(openDB).mockReset();
    vi.resetModules();
  }
});

async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

/** The record a store holds for a key: each half is the key beside its purpose, never a handle. */
function storedShape(kid: string, key: Awaited<ReturnType<typeof importSecret>>, role = 'root'): unknown {
  return {
    kid,
    key: {
      kid,
      seal: { purpose: 'seal', key: keyOf(key.seal) },
      wrap: { purpose: 'wrap', key: keyOf(key.wrap) },
    },
    role,
  };
}

describe('the keyring store', () => {
  it('keeps a key that still seals and opens after a round trip', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    await keyring.putKey({ kid: key.kid, key, role: 'root', epoch: 1 });

    const stored = await keyring.getKey(key.kid);
    expect(stored?.role).toBe('root');
    expect(stored?.epoch).toBe(1);
    expect(stored?.key.kid).toBe(key.kid);
    // the handles were rebuilt by the read, from a stored key that never was a handle
    expect(stored?.key.seal.purpose).toBe('seal');
    expect(stored?.key.wrap.purpose).toBe('wrap');
    expect(keyOf(stored!.key.seal)).toBeInstanceOf(CryptoKey);
    expect(keyOf(stored!.key.seal)!.extractable).toBe(false);
    await expect(crypto.subtle.exportKey('raw', keyOf(stored!.key.seal)!)).rejects.toThrow();

    const envelope = await seal({ key: stored!.key, nonce, ad, value: 'kept across a read' });
    expect(await open({ envelope, keys: [stored!.key], ad })).toBe('kept across a read');
  });

  it('getKeys returns the known ids in the order asked, and only those', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    await keyring.putKey({ kid: a.kid, key: a, role: 'space', scope: 'space:s1' });
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });

    const asked = await keyring.getKeys([b.kid, 'AAAAAAAAAAAAAAAAAAAAAA', a.kid, b.kid]);
    expect(asked.map((r) => r.kid)).toEqual([b.kid, a.kid]);
    expect(await keyring.getKeys([])).toEqual([]);
    expect(await keyring.getKeys(['AAAAAAAAAAAAAAAAAAAAAA'])).toEqual([]);
    expect(await keyring.getKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    // a non-string or empty id is not a lookup: it is dropped, never sent to the store
    expect(await keyring.getKeys([undefined as unknown as string, '', a.kid])).toHaveLength(1);
    expect(await keyring.getKey('')).toBeUndefined();
  });

  it('finds the keys of a role and keeps the device, the pins and the sealed scopes apart', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    await keyring.putKey({ kid: a.kid, key: a, role: 'space', scope: 'space:s1' });
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });
    expect((await keyring.allKeysForRole('space')).map((r) => r.kid)).toEqual([a.kid]);
    expect(await keyring.allKeysForRole('friend')).toEqual([]);

    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    await keyring.putDevice(device);
    const stored = await keyring.getDevice();
    expect(stored?.exchange.spki).toEqual(device.exchange.spki);
    expect(stored?.exchange.publicPoint).toEqual(device.exchange.publicPoint);
    expect(stored?.signing.spki).toEqual(device.signing.spki);
    // the private halves are still non-extractable after the store
    await expect(crypto.subtle.exportKey('pkcs8', stored!.exchange.privateKey)).rejects.toThrow();
    await expect(crypto.subtle.exportKey('pkcs8', stored!.signing.privateKey)).rejects.toThrow();

    // a pin stores only the verified public statement (§4.7): a kmac beside it is never read back
    const pin = { ...pinOf('a2'), kmac: 'a-mac-secret' };
    await keyring.putPin('a2', pin);
    expect(await keyring.getPin('a2')).toEqual(pinOf('a2'));
    expect(await keyring.getPin('a3')).toBeUndefined();

    expect(await keyring.isSealed('space:s1')).toBe(false);
    await keyring.markSealed('space:s1');
    await keyring.markSealed('space:s1');
    expect(await keyring.isSealed('space:s1')).toBe(true);
    expect(await keyring.isSealed('account:a1')).toBe(false);
  });

  it('reports an unreadable pin row as an error, never as no pin (F5)', async () => {
    // a pin is the trust-on-first-use anchor (§4.7). A row that exists but does not project must not
    // read as "no pin": the caller would then pin whatever the server shows now, a silent re-TOFU,
    // instead of reporting that this account's keys changed
    const backend = memoryBackend();
    const keyring = await openKeyring(backend);
    backend.rawPin('a2', { ...pinOf('a2'), epoch: 0 });
    await expect(keyring.getPin('a2')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // a store that hands back something that is not a record at all is unreadable too
    backend.rawPin('a3', 'not a pin');
    await expect(keyring.getPin('a3')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // and a store that never had one still answers no pin, which is what first use means
    expect(await keyring.getPin('a4')).toBeUndefined();
  });

  it('refuses a stored pin whose account is not the one asked for (R2)', async () => {
    // a row is keyed by the account it belongs to, and the statement inside it names that account.
    // A legacy or damaged row for one account holding another's otherwise valid statement must not
    // read as this account's pin (laneB E1 fix-r3 R2).
    const backend = memoryBackend();
    const keyring = await openKeyring(backend);
    backend.rawPin('a2', pinOf('b2'));
    await expect(keyring.getPin('a2')).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // the statement is still the pin of the account it names, when read under that account
    await expect(keyring.getPin('b2')).resolves.toBeUndefined();
  });

  it('erase leaves nothing (D-152)', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    await keyring.putPin('a2', pinOf('a2'));
    await keyring.markSealed('space:s1');
    await keyring.putDevice({ exchange: await generateExchangeKey(), signing: await generateSigningKey() });

    await keyring.erase();

    expect(await keyring.getKey(a.kid)).toBeUndefined();
    expect(await keyring.getKeys([a.kid])).toEqual([]);
    expect(await keyring.allKeysForRole('root')).toEqual([]);
    expect(await keyring.getPin('a2')).toBeUndefined();
    expect(await keyring.isSealed('space:s1')).toBe(false);
    expect(await keyring.getDevice()).toBeUndefined();
  });

  it('refuses a record whose kid disagrees with its key, an empty role and an empty scope', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    expect(await codeOf(() => keyring.putKey({ kid: 'AAAAAAAAAAAAAAAAAAAAAA', key: a, role: 'root' }))).toBe('bad_input');
    expect(await codeOf(() => keyring.putKey({ kid: a.kid.slice(0, 21), key: a, role: 'root' }))).toBe('bad_input');
    expect(await codeOf(() => keyring.putKey({ kid: a.kid, key: a, role: '' }))).toBe('bad_input');
    expect(await codeOf(() => keyring.markSealed(''))).toBe('bad_input');
    expect(await codeOf(() => keyring.putPin('', pinOf()))).toBe('bad_input');
    // a record that is not the verified statement is refused, not stored
    expect(await codeOf(() => keyring.putPin('a2', {} as never))).toBe('bad_input');
    expect(await codeOf(() => keyring.putPin('a2', { ...pinOf(), epoch: 0 }))).toBe('bad_input');
    expect(await codeOf(() => keyring.putPin('a3', pinOf('a2')))).toBe('bad_input');
  });
});

describe('a record that is not a held key is never stored or returned', () => {
  it('refuses a held key whose halves were issued for another secret (B1)', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    // each half has the right purpose and usages; only the tuple is not one `importSecret` issued
    const mixedSeal = { ...a, seal: b.seal };
    const mixedWrap = { ...a, wrap: b.wrap };
    for (const mixed of [mixedSeal, mixedWrap]) {
      expect(await codeOf(() => keyring.putKey({ kid: a.kid, key: mixed, role: 'root' }))).toBe('bad_input');
    }
    expect(await keyring.getKey(a.kid)).toBeUndefined();
    // a held key cannot be changed in place either
    expect(Reflect.set(a, 'seal', b.seal)).toBe(false);
    expect(Reflect.set(a, 'kid', b.kid)).toBe(false);
    // and what the keyring gives back is a held key again: it seals and opens with the original
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    const stored = await keyring.getKey(a.kid);
    const envelope = await seal({ key: stored!.key, nonce, ad, value: 'tuple' });
    expect(await open({ envelope, keys: [a], ad })).toBe('tuple');
    expect(await codeOf(() => keyring.putKey({ kid: a.kid, key: { ...stored!.key, seal: b.seal }, role: 'root' }))).toBe(
      'bad_input',
    );
  });

  it('refuses handles whose keys cannot be used, and object shapes that are not handles', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    const swapped = { ...key, seal: key.wrap as never, wrap: key.seal as never };
    expect(await codeOf(() => keyring.putKey({ kid: key.kid, key: swapped, role: 'root' }))).toBe('bad_input');
    // a plain object where a handle belongs (what a store from an older build holds)
    const plain = { kid: key.kid, key: { kid: key.kid, seal: {}, wrap: {} }, role: 'root' } as never;
    expect(await codeOf(() => keyring.putKey(plain))).toBe('bad_input');
    // Runtime mutation cannot turn the real wrap half into the seal half.
    expect(Reflect.set(key.wrap, 'purpose', 'seal')).toBe(false);
    expect(await codeOf(() => keyring.putKey({ kid: key.kid, key: { ...key, seal: key.wrap as never }, role: 'root' }))).toBe('bad_input');
    // a real handle whose key carries only one of the usages a held half needs is refused too
    const encryptOnly = await crypto.subtle.importKey('raw', new Uint8Array(32).fill(0x55), 'AES-GCM', false, ['encrypt']);
    const sealHalf = adoptHandle('seal', encryptOnly, ['encrypt']);
    expect(
      await codeOf(() => keyring.putKey({ kid: key.kid, key: { kid: key.kid, seal: sealHalf, wrap: key.wrap }, role: 'root' })),
    ).toBe('bad_input');
  });

  it('reads each field of a record once, so a getter cannot swap a half', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    const other = await importSecret(secretB);
    let sealReads = 0;
    // a key object with a getter is not a held key: refused before the getter is ever read
    const getterKey = {
      kid: key.kid,
      get seal() {
        sealReads++;
        return sealReads === 1 ? key.seal : key.wrap;
      },
      wrap: key.wrap,
    };
    expect(await codeOf(() => keyring.putKey({ kid: key.kid, role: 'root', key: getterKey } as never))).toBe('bad_input');
    expect(sealReads).toBe(0);
    // the record's own `key` is read once: the held key that was checked is the one stored
    let keyReads = 0;
    const record = {
      kid: key.kid,
      role: 'root',
      get key() {
        keyReads++;
        return keyReads === 1 ? key : other;
      },
    };
    await keyring.putKey(record as never);
    expect(keyReads).toBe(1);
    const stored = await keyring.getKey(key.kid);
    expect(stored).toBeDefined();
    // what was stored is the half that was checked, and it still seals and opens
    const envelope = await seal({ key: stored!.key, nonce, ad, value: 'one read' });
    expect(await open({ envelope, keys: [stored!.key], ad })).toBe('one read');
  });

  it('deviceRecords accepts cross-realm Uint8Arrays and never leaks a Proxy trap error', async () => {
    const real = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    // a Uint8Array from another realm (a VM, iframe or worker boundary): bytes are bytes
    const crossRealm = (bytes: Uint8Array): Uint8Array =>
      runInNewContext('new Uint8Array(arr)', { arr: Array.from(bytes) }) as Uint8Array;
    const record = {
      exchange: {
        ...real.exchange,
        publicPoint: crossRealm(real.exchange.publicPoint),
        spki: crossRealm(real.exchange.spki),
      },
      signing: { ...real.signing, spki: crossRealm(real.signing.spki) },
    };
    const read = await deviceRecords(record);
    expect(read).toBeDefined();
    expect(read!.exchange.publicPoint).toEqual(real.exchange.publicPoint);
    expect(read!.exchange.spki).toEqual(real.exchange.spki);
    expect(read!.signing.spki).toEqual(real.signing.spki);

    // a Proxy whose `getPrototypeOf` trap throws is no record: `undefined`, never its error
    const throwing = new Proxy(real.exchange.publicPoint, {
      getPrototypeOf: () => {
        throw new Error('the trap');
      },
    });
    const keyring = await openKeyring(memoryBackend());
    const bad = { exchange: { ...real.exchange, publicPoint: throwing }, signing: real.signing };
    expect(await deviceRecords(bad)).toBeUndefined();
    expect(await codeOf(() => keyring.putDevice(bad as DeviceRecords))).toBe('bad_input');
  });

  it('rejects oversized device fields before copying their intrinsic bytes (F2-A8)', async () => {
    const exchange = await generateExchangeKey();
    const signing = await generateSigningKey();
    const oversized = new Uint8Array(4096);
    Object.defineProperty(oversized, 'length', { value: 65 });
    const NativeUint8Array = Uint8Array;
    const copies: unknown[] = [];
    vi.stubGlobal('Uint8Array', new Proxy(NativeUint8Array, {
      construct(target, args, newTarget) {
        if (args[0] === oversized) copies.push(args[0]);
        return Reflect.construct(target, args, newTarget);
      },
    }));
    try {
      expect(await deviceRecords({ exchange: { ...exchange, publicPoint: oversized }, signing })).toBeUndefined();
      expect(copies).toHaveLength(0);
    } finally {
      vi.unstubAllGlobals();
    }
    const detached = new Uint8Array(65);
    structuredClone(detached.buffer, { transfer: [detached.buffer] });
    expect(await deviceRecords({ exchange: { ...exchange, publicPoint: detached }, signing })).toBeUndefined();
  });

  it('keeps the device bytes it checked, even when the caller changes them while it checks (B2)', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const b = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const original = a.exchange.spki.slice();
    // the write's checks are asynchronous: change A's SPKI to B's while they run
    const pending = keyring.putDevice(a);
    a.exchange.spki.set(b.exchange.spki);
    await pending;
    const stored = await keyring.getDevice();
    expect(stored).toBeDefined();
    expect(stored!.exchange.spki).toEqual(original);
    // what the keyring returns is its own copy: changing it changes nothing stored
    stored!.exchange.spki.set(b.exchange.spki);
    stored!.exchange.publicPoint.fill(0);
    stored!.signing.spki.fill(0);
    expect((await keyring.getDevice())!.exchange.spki).toEqual(original);

    // the same in the validator every read goes through: a record that changes while it is checked
    // is not handed back mixed
    const c = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const cSpki = c.exchange.spki.slice();
    const reading = deviceRecords(c);
    c.exchange.spki.set(b.exchange.spki);
    const read = await reading;
    expect(read).toBeDefined();
    expect(read!.exchange.spki).toEqual(cSpki);
    expect(read!.exchange.spki).not.toBe(c.exchange.spki);
  });

  it('reads a device record once, so a getter cannot swap the SPKI after it is checked', async () => {
    const keyring = await openKeyring(memoryBackend());
    const real = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const zeros = new Uint8Array(91);
    let spkiReads = 0;
    const exchange: Record<string, unknown> = { ...real.exchange };
    Object.defineProperty(exchange, 'spki', {
      enumerable: true,
      get() {
        spkiReads++;
        return spkiReads === 1 ? real.exchange.spki : zeros;
      },
    });
    await keyring.putDevice({ exchange, signing: real.signing } as unknown as DeviceRecords);
    expect(spkiReads).toBe(1);
    const stored = await keyring.getDevice();
    expect(stored?.exchange.spki).toEqual(real.exchange.spki);
  });

  it('reads a record once in storedKey too, so a getter cannot swap a half', async () => {
    const key = await importSecret(secretA);
    const validKey = keyOf(key.seal)!;
    const junk = { purpose: 'wrap' as const, key: keyOf(key.wrap)! };
    let sealReads = 0;
    let keyReads = 0;
    const good = {
      purpose: 'seal' as const,
      get key() {
        keyReads++;
        return keyReads === 1 ? validKey : (keyOf(key.wrap) as CryptoKey);
      },
      extra: 'dropped',
    };
    const halves = {
      kid: key.kid,
      get seal() {
        sealReads++;
        return sealReads === 1 ? good : junk;
      },
      wrap: { purpose: 'wrap' as const, key: keyOf(key.wrap)! },
    };
    const stored = storedKey({ kid: key.kid, key: halves, role: 'root' });
    expect(stored).toBeDefined();
    expect(sealReads).toBe(1);
    expect(keyReads).toBe(1);
    // the half is rebuilt from the checked values: the key that was checked, and no extra field
    expect(stored!.key.seal).toEqual({ purpose: 'seal', key: validKey });
    expect(stored!.key.seal).not.toBe(good);
  });

  it('reads a stored half only through the one CryptoKey check, so a Proxy over a key is no half', async () => {
    // a record is structured-cloned into the store, so nothing in the app can store a Proxy; the
    // answer still has to be the one function's (laneB F7, Opus nit 2), and this is the read path
    const key = await importSecret(secretA);
    let traps = 0;
    const proxied = new Proxy(keyOf(key.seal)!, {
      getPrototypeOf: (target) => {
        traps++;
        return Reflect.getPrototypeOf(target);
      },
      getOwnPropertyDescriptor: (target, name) => {
        traps++;
        return Reflect.getOwnPropertyDescriptor(target, name);
      },
      get: (target, name, receiver) => {
        traps++;
        return Reflect.get(target, name, receiver);
      },
    });
    const record = {
      kid: key.kid,
      key: { kid: key.kid, seal: { purpose: 'seal', key: proxied }, wrap: { purpose: 'wrap', key: keyOf(key.wrap)! } },
      role: 'root',
    };
    expect(storedKey(record)).toBeUndefined();
    expect(traps).toBe(0);
  });

  it('reads stored half key slots through WebIDL prototype getters, ignoring own shadowing properties', async () => {
    const key = await importSecret(secretA);
    const extractableAes = await crypto.subtle.importKey('raw', secretA, 'AES-GCM', true, ['encrypt', 'decrypt']);
    Object.defineProperty(extractableAes, 'extractable', { value: false, configurable: true });
    expect(
      storedKey({
        kid: key.kid,
        key: { kid: key.kid, seal: { purpose: 'seal', key: extractableAes }, wrap: { purpose: 'wrap', key: keyOf(key.wrap)! } },
        role: 'root',
      }),
    ).toBeUndefined();

    const aes128 = await crypto.subtle.importKey('raw', new Uint8Array(16), 'AES-GCM', false, ['encrypt', 'decrypt']);
    Object.defineProperty(aes128, 'algorithm', { value: { name: 'AES-GCM', length: 256 }, configurable: true });
    expect(
      storedKey({
        kid: key.kid,
        key: { kid: key.kid, seal: { purpose: 'seal', key: aes128 }, wrap: { purpose: 'wrap', key: keyOf(key.wrap)! } },
        role: 'root',
      }),
    ).toBeUndefined();

    let ownReads = 0;
    const realSeal = keyOf(key.seal)!;
    Object.defineProperty(realSeal, 'extractable', {
      get() {
        ownReads++;
        throw new Error('boom');
      },
      configurable: true,
    });
    expect(
      storedKey({
        kid: key.kid,
        key: { kid: key.kid, seal: { purpose: 'seal', key: realSeal }, wrap: { purpose: 'wrap', key: keyOf(key.wrap)! } },
        role: 'root',
      }),
    ).toBeDefined();
    expect(ownReads).toBe(0);
  });

  it('skips a corrupt record on every read, as a cache miss (§4.10)', async () => {
    const backend = memoryBackend();
    const keyring = await openKeyring(backend);
    const good = await importSecret(secretA);
    await keyring.putKey({ kid: good.kid, key: good, role: 'root' });
    const corrupt = [
      // halves that are not the halves they say
      { kid: 'AAAAAAAAAAAAAAAAAAAAAA', key: { kid: 'AAAAAAAAAAAAAAAAAAAAAA', seal: {}, wrap: {} }, role: 'root' },
      // no key at all
      { kid: 'BBBBBBBBBBBBBBBBBBBBBB', role: 'root' },
      // its kid disagrees with the halves' kid
      {
        kid: 'CCCCCCCCCCCCCCCCCCCCCC',
        key: { ...(storedShape('CCCCCCCCCCCCCCCCCCCCCC', good) as { key: object }).key, kid: 'DDDDDDDDDDDDDDDDDDDDDD' },
        role: 'root',
      },
      null,
      'not a record',
    ];
    for (const record of corrupt) backend.rawKey(record);

    expect(await keyring.getKey('AAAAAAAAAAAAAAAAAAAAAA')).toBeUndefined();
    expect(await keyring.getKeys(['AAAAAAAAAAAAAAAAAAAAAA', 'BBBBBBBBBBBBBBBBBBBBBB', good.kid])).toEqual([
      expect.objectContaining({ kid: good.kid }),
    ]);
    expect((await keyring.allKeysForRole('root')).map((r) => r.kid)).toEqual([good.kid]);
    expect(storedKey(corrupt[2])).toBeUndefined();
  });

  it('returns only the whitelisted fields, dropping anything else a writer added', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    // a copy of the held key with an extra field is not the held key at all
    expect(
      await codeOf(() => keyring.putKey({ kid: key.kid, key: { ...key, extra: 'dropped' } as never, role: 'root' })),
    ).toBe('bad_input');
    await keyring.putKey({ kid: key.kid, key, role: 'root', extra: 'dropped' } as never);
    const stored = await keyring.getKey(key.kid);
    expect(Object.keys(stored!).sort()).toEqual(['key', 'kid', 'role']);
    expect(Object.keys(stored!.key).sort()).toEqual(['kid', 'seal', 'wrap']);
  });

  it('refuses or skips a device record that is not two non-extractable P-256 keys', async () => {
    const backend = memoryBackend();
    const keyring = await openKeyring(backend);
    const real = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    expect(await deviceRecords(real)).toBeDefined();
    // the same shapes with the private halves replaced by plain objects
    const plain = {
      exchange: { ...real.exchange, privateKey: {} },
      signing: { ...real.signing, privateKey: {} },
    };
    expect(await codeOf(() => keyring.putDevice(plain as unknown as DeviceRecords))).toBe('bad_input');
    // an extractable private key
    const exportable = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
    expect(
      await codeOf(() =>
        keyring.putDevice({
          exchange: { ...real.exchange, privateKey: exportable.privateKey },
          signing: real.signing,
        }),
      ),
    ).toBe('bad_input');
    // a point that is not 65 bytes, and a signature key of the wrong algorithm
    expect(
      await codeOf(() =>
        keyring.putDevice({ exchange: { ...real.exchange, publicPoint: new Uint8Array(64) }, signing: real.signing }),
      ),
    ).toBe('bad_input');
    expect(
      await codeOf(() =>
        keyring.putDevice({
          exchange: { ...real.exchange, privateKey: real.signing.privateKey },
          signing: real.signing,
        }),
      ),
    ).toBe('bad_input');
    // and a corrupt record already in the store is a miss
    backend.rawDevice(plain);
    expect(await keyring.getDevice()).toBeUndefined();
  });

  it('refuses public bytes that are not the keys beside them (§4.10, F1-3)', async () => {
    const backend = memoryBackend();
    const keyring = await openKeyring(backend);
    const real = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const other = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    // all-zero SPKI bytes: the encoding is 91 bytes, the point is not on P-256
    const zeros = new Uint8Array(91);
    for (const record of [
      { exchange: { ...real.exchange, spki: zeros }, signing: real.signing },
      { exchange: real.exchange, signing: { ...real.signing, spki: zeros } },
      // an SPKI of another key beside this private half
      { exchange: { ...real.exchange, spki: other.exchange.spki }, signing: real.signing },
      { exchange: real.exchange, signing: { ...real.signing, spki: other.signing.spki } },
      // the point of another key
      { exchange: { ...real.exchange, publicPoint: other.exchange.publicPoint }, signing: real.signing },
    ]) {
      expect(await codeOf(() => keyring.putDevice(record as DeviceRecords))).toBe('bad_input');
    }
    // and a record put there by something else is a cache miss, never a device whose keys are wrong
    for (const record of [
      { exchange: { ...real.exchange, spki: zeros }, signing: real.signing },
      { exchange: { ...real.exchange, spki: other.exchange.spki }, signing: real.signing },
      { exchange: real.exchange, signing: { ...real.signing, spki: other.signing.spki } },
    ]) {
      backend.rawDevice(record);
      expect(await keyring.getDevice()).toBeUndefined();
    }
    // the honest pair still passes
    backend.rawDevice(real);
    expect((await keyring.getDevice())?.exchange.spki).toEqual(real.exchange.spki);
  });

  it('refuses a throwing-get Proxy on storedKey and keyring.putKey, and never runs a descriptor trap (laneB F9, Neon 6)', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    const validRecord = storedShape(key.kid, key) as Record<string, unknown>;
    const validInput = { kid: key.kid, key, role: 'root' };

    const getTrap = {
      get(): never {
        throw new Error('proxy get trap');
      },
    };
    const bothTraps = {
      ...getTrap,
      getOwnPropertyDescriptor(): never {
        throw new Error('proxy getOwnPropertyDescriptor trap');
      },
    };

    // a trap that throws while a record is read is a miss (`storedKey`) or `bad_input` (`putKey`),
    // never the foreign error
    for (const handler of [getTrap, bothTraps]) {
      expect(storedKey(new Proxy(validRecord, handler))).toBeUndefined();
      expect(
        storedKey({ kid: key.kid, key: new Proxy(validRecord.key as object, handler), role: 'root' }),
      ).toBeUndefined();

      expect(await codeOf(() => keyring.putKey(new Proxy(validInput, handler) as never))).toBe('bad_input');
      expect(
        await codeOf(() => keyring.putKey({ kid: key.kid, key: new Proxy(key, handler) as never, role: 'root' })),
      ).toBe('bad_input');
    }

    // a record is read field by field through `get`, so a descriptor trap is never run: the guard
    // above catches traps that do run, and this one cannot make a valid record look corrupt
    let descReads = 0;
    const descTrap = {
      getOwnPropertyDescriptor(): never {
        descReads++;
        throw new Error('proxy getOwnPropertyDescriptor trap');
      },
    };
    expect(storedKey(new Proxy(validRecord, descTrap))?.kid).toBe(key.kid);
    expect(descReads).toBe(0);
  });
});
