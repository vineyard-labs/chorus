// The key store's logic, over an in-memory backend. `fake-indexeddb` is not a dependency of this
// repo (and this task may not add one), so the IndexedDB path itself is only covered by a browser
// check: what is tested here is everything the keyring adds on top of a store — the checks, the id
// filtering, and that a stored `SealKey` still seals and opens after a round trip (the property
// IndexedDB's structured clone gives, since a `CryptoKey` clones and stays non-extractable).

import { describe, expect, it, vi } from 'vitest';
import { openDB } from 'idb';
import { generateExchangeKey, generateSigningKey, importSecret, open, seal } from './index';
import { SealError } from './errors';
import type { DeviceRecords, KeyRecord, KeyringBackend } from './keyring';
import { indexedDbBackend, openKeyring, readKeys } from './keyring';
import { closeKeysDb } from './keyring-read';

vi.mock('idb', () => ({ openDB: vi.fn() }));

const utf8 = (s: string) => new TextEncoder().encode(s);
const nonce = new Uint8Array(12).fill(0xa1);
const ad = utf8('chorus-seal/1 keyring test');

/** A `Map` per store: the same shape as `KeyringBackend`, with a `structuredClone` on the way in. */
function memoryBackend(): KeyringBackend {
  const keys = new Map<string, KeyRecord>();
  const pins = new Map<string, unknown>();
  const sealed = new Set<string>();
  let device: DeviceRecords | undefined;
  // the clone is what makes this a fair stand-in: IndexedDB stores a structured clone, so a handle
  // that only worked because it was the same object would fail these tests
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
  };
}

const secretA = new Uint8Array(32).fill(0x11);
const secretB = new Uint8Array(32).fill(0x22);

it('sends the original records and ids to the database after its connection opens', async () => {
  const put = vi.fn(async (_store: string, value: unknown, _key?: string) => structuredClone(value));
  const get = vi.fn(async (_kid: string) => undefined);
  const db = { put, close: vi.fn(), transaction: () => ({ objectStore: () => ({ get }), done: Promise.resolve() }) };
  let connect!: (value: typeof db) => void;
  const pendingDb = new Promise<typeof db>((resolve) => { connect = resolve; });
  vi.mocked(openDB).mockReturnValue(pendingDb as unknown as ReturnType<typeof openDB>);

  try {
    const backend = indexedDbBackend();
    const key = await importSecret(secretA);
    const record = { kid: key.kid, key: { ...key }, role: 'root' };
    const device = { exchange: await generateExchangeKey(), signing: await generateSigningKey() };
    const point = device.exchange.publicPoint.slice();
    const pin = { chain: ['first'] };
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
    pin.chain[0] = 'changed';
    kids[0] = 'other';
    connect(db);
    await Promise.all(pending);
    const stored = await Promise.all(put.mock.results.map(({ value }) => value));
    expect(stored[0]).toMatchObject({ role: 'root', key: { kid: key.kid } });
    expect(stored[1]).toMatchObject({ exchange: { publicPoint: point } });
    expect(stored[2]).toEqual({ chain: ['first'] });
    expect(get).toHaveBeenCalledExactlyOnceWith(key.kid);
  } finally {
    await closeKeysDb();
  }
});

describe('the keyring store', () => {
  it('keeps a SealKey that still seals and opens after a round trip', async () => {
    const keyring = await openKeyring(memoryBackend());
    const key = await importSecret(secretA);
    await keyring.putKey({ kid: key.kid, key, role: 'root', epoch: 1 });

    const stored = await keyring.getKey(key.kid);
    expect(stored?.role).toBe('root');
    expect(stored?.epoch).toBe(1);
    expect(stored?.key.kid).toBe(key.kid);
    // the handles survived the clone, non-extractable and usable
    expect(stored?.key.seal.key.extractable).toBe(false);
    await expect(crypto.subtle.exportKey('raw', stored!.key.seal.key)).rejects.toThrow();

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
  });

  it('finds the keys of a role and keeps the device, the pins and the sealed scopes apart', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    await keyring.putKey({ kid: a.kid, key: a, role: 'space', scope: 'space:s1' });
    await keyring.putKey({ kid: b.kid, key: b, role: 'root' });
    expect((await keyring.allKeysForRole('space')).map((r) => r.kid)).toEqual([a.kid]);
    expect(await keyring.allKeysForRole('friend')).toEqual([]);

    const device = { exchange: { privateKey: {} as CryptoKey, publicPoint: new Uint8Array(65), spki: new Uint8Array(91) }, signing: { privateKey: {} as CryptoKey, spki: new Uint8Array(91) } };
    await keyring.putDevice(device);
    expect(await keyring.getDevice()).toEqual(device);

    // a pin is the caller's own record (§4.7): stored and returned as given
    const pin = { account: 'a2', kid: 'abc', spki: 'AAAA', at: 7 };
    await keyring.putPin('a2', pin);
    expect(await keyring.getPin('a2')).toEqual(pin);
    expect(await keyring.getPin('a3')).toBeUndefined();

    expect(await keyring.isSealed('space:s1')).toBe(false);
    await keyring.markSealed('space:s1');
    await keyring.markSealed('space:s1');
    expect(await keyring.isSealed('space:s1')).toBe(true);
    expect(await keyring.isSealed('account:a1')).toBe(false);
  });

  it('eraseAll leaves nothing (D-152)', async () => {
    const keyring = await openKeyring(memoryBackend());
    const a = await importSecret(secretA);
    await keyring.putKey({ kid: a.kid, key: a, role: 'root' });
    await keyring.putPin('a2', { account: 'a2' });
    await keyring.markSealed('space:s1');
    await keyring.putDevice({
      exchange: { privateKey: {} as CryptoKey, publicPoint: new Uint8Array(65), spki: new Uint8Array(91) },
      signing: { privateKey: {} as CryptoKey, spki: new Uint8Array(91) },
    });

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
    const bad = async (run: () => Promise<unknown>): Promise<string> => {
      try {
        await run();
      } catch (e) {
        expect(e).toBeInstanceOf(SealError);
        return (e as SealError).code;
      }
      throw new Error('expected a refusal');
    };
    expect(await bad(() => keyring.putKey({ kid: 'AAAAAAAAAAAAAAAAAAAAAA', key: a, role: 'root' }))).toBe('bad_input');
    expect(await bad(() => keyring.putKey({ kid: a.kid.slice(0, 21), key: a, role: 'root' }))).toBe('bad_input');
    expect(await bad(() => keyring.putKey({ kid: a.kid, key: a, role: '' }))).toBe('bad_input');
    expect(await bad(() => keyring.markSealed(''))).toBe('bad_input');
    expect(await bad(() => keyring.putPin('', {}))).toBe('bad_input');
  });
});
