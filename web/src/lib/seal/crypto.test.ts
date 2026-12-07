// The length, purpose and provenance rules of ENCRYPTION.md §4.9 and §4.10 at the WebCrypto
// boundary.
//
// What a vector can carry is the api's answer for a base64url key of the wrong length
// (`envelope_open_key16`, `wrap_unwrap_key16`, `mac_key16`, `kid_secret_short`); these are the
// rules one layer down, where the browser hands the module an `iv` or a `CryptoKey` of its own
// making — and where a handle could be forged:
//
// - a wrong-length nonce or key is `bad_length` before any crypto, and never `open_failed`;
// - a key that is not AES-256-GCM is `bad_length` (core's api refuses 16 bytes the same way);
// - `Kmac` is 32 bytes: an empty key is `bad_length`, not a WebCrypto `DOMException`;
// - a key that could be exported, or whose usages do not cover the operation, is `bad_key`;
// - a handle of another purpose — and any object this module did not make, including a re-tagged
//   copy of a real handle's key and a structured clone of a handle — is `bad_key`.

import { runInNewContext } from 'node:vm';
import { describe, expect, it, vi } from 'vitest';
import {
  aesOpen,
  aesSeal,
  deriveAesHandle,
  hkdf,
  hmacSha256,
  importHmacKey,
  key32,
  macMatches,
  nonce12,
  unwrapWith,
  wrapWith,
} from './crypto';
import { adoptHandle, aesHandle, isAesKey, keyOf } from './handles';
import type { ContentHandle, SealHandle, WrapHandle } from './handles';
import { SealError } from './errors';
import { open, seal } from './envelope';
import { importSecret } from './keys';
import { eciesUnwrap, eciesWrap, eciesWrapWith, generateExchangeKey, generateSigningKey, sign, verify } from './device';

const nonce = new Uint8Array(12).fill(0xa1);
const ad = new TextEncoder().encode('chorus-seal/1 crypto test');
const plain = new Uint8Array(32).fill(7);
const raw = (fill = 0x11) => new Uint8Array(32).fill(fill);

function codeOf(e: unknown): string {
  if (e instanceof SealError) return e.code;
  throw e;
}

async function refusalOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    return codeOf(e);
  }
  throw new Error('expected a refusal');
}

/** An AES key with the given size, usages and extractability: not a handle, just a key. */
const rawKey = async (length: number, usage: KeyUsage[] = ['encrypt', 'decrypt'], extractable = false) =>
  crypto.subtle.importKey('raw', new Uint8Array(length).fill(0x11), 'AES-GCM', extractable, usage);

describe('AES-GCM key and nonce lengths', () => {
  it('refuses a wrong-length nonce as bad_length, never open_failed', async () => {
    const key = await aesHandle('seal', raw(), ['encrypt', 'decrypt']);
    const sealed = await aesSeal(key, nonce, plain, ad);
    expect(await aesOpen(key, nonce, sealed, ad)).toEqual(plain);
    expect(await refusalOf(() => aesSeal(key, new Uint8Array(8), plain, ad))).toBe('bad_length');
    expect(await refusalOf(() => aesOpen(key, new Uint8Array(8), sealed, ad))).toBe('bad_length');
    expect(await refusalOf(() => aesOpen(key, nonce, sealed.subarray(0, 15), ad))).toBe('open_failed');
  });

  it('refuses a wrong-length key, and adopting a stored key checks size, exportability and usages', async () => {
    expect(await refusalOf(async () => aesHandle('seal', new Uint8Array(16), ['encrypt']))).toBe('bad_length');
    const ok = await rawKey(32);
    // a stored key is adopted (§4.10): it must be the key a held half needs
    expect(adoptHandle('seal', ok, ['encrypt', 'decrypt'])).toBeDefined();
    const short = await rawKey(16);
    const exportable = await rawKey(32, ['encrypt', 'decrypt'], true);
    const encryptOnly = await rawKey(32, ['encrypt']);
    const code = (run: () => unknown): string => {
      try {
        run();
      } catch (e) {
        return codeOf(e);
      }
      throw new Error('expected a refusal');
    };
    expect(code(() => adoptHandle('seal', short, ['encrypt', 'decrypt']))).toBe('bad_length');
    expect(code(() => adoptHandle('seal', exportable, ['encrypt', 'decrypt']))).toBe('bad_key');
    expect(code(() => adoptHandle('seal', encryptOnly, ['encrypt', 'decrypt']))).toBe('bad_key');
    expect(code(() => adoptHandle('seal', {}, ['encrypt']))).toBe('bad_key');
    // a Proxy over a real key is not a key, and asking costs no trap: the brand check is the one
    // answer (laneB F7, Opus nit 2). `instanceof` said yes and handed the Proxy to WebCrypto.
    let traps = 0;
    const proxied = new Proxy(ok, {
      get: (target, key, receiver) => {
        traps++;
        return Reflect.get(target, key, receiver);
      },
      getPrototypeOf: (target) => {
        traps++;
        return Reflect.getPrototypeOf(target);
      },
      getOwnPropertyDescriptor: (target, key) => {
        traps++;
        return Reflect.getOwnPropertyDescriptor(target, key);
      },
    });
    expect(isAesKey(proxied, ['encrypt', 'decrypt'])).toBe(false);
    expect(code(() => adoptHandle('seal', proxied, ['encrypt', 'decrypt']))).toBe('bad_key');
    expect(traps).toBe(0);

    // own shadowing properties on a real CryptoKey are ignored by handles.ts (`isAesKey` and `adoptHandle`)
    const shadowedExtractable = await rawKey(32, ['encrypt', 'decrypt'], true);
    Object.defineProperty(shadowedExtractable, 'extractable', { value: false, configurable: true });
    expect(isAesKey(shadowedExtractable, ['encrypt', 'decrypt'])).toBe(false);
    expect(code(() => adoptHandle('seal', shadowedExtractable, ['encrypt', 'decrypt']))).toBe('bad_key');

    const shadowedShort = await rawKey(16, ['encrypt', 'decrypt'], false);
    Object.defineProperty(shadowedShort, 'algorithm', { value: { name: 'AES-GCM', length: 256 }, configurable: true });
    expect(isAesKey(shadowedShort, ['encrypt', 'decrypt'])).toBe(false);
    expect(code(() => adoptHandle('seal', shadowedShort, ['encrypt', 'decrypt']))).toBe('bad_length');

    const ecKey = await generateSigningKey();
    Object.defineProperty(ecKey.privateKey, 'type', { value: 'secret', configurable: true });
    Object.defineProperty(ecKey.privateKey, 'algorithm', { value: { name: 'AES-GCM', length: 256 }, configurable: true });
    Object.defineProperty(ecKey.privateKey, 'usages', { value: ['encrypt', 'decrypt'], configurable: true });
    expect(isAesKey(ecKey.privateKey, ['encrypt', 'decrypt'])).toBe(false);
    expect(code(() => adoptHandle('seal', ecKey.privateKey, ['encrypt', 'decrypt']))).toBe('bad_key');

    let ownReads = 0;
    const validKey = await rawKey(32);
    Object.defineProperty(validKey, 'extractable', {
      get() {
        ownReads++;
        throw new Error('boom');
      },
      configurable: true,
    });
    expect(isAesKey(validKey, ['encrypt', 'decrypt'])).toBe(true);
    const adopted = adoptHandle('seal', validKey, ['encrypt', 'decrypt']);
    expect((await aesSeal(adopted, nonce, plain, ad)).length).toBe(plain.length + 16);
    expect(ownReads).toBe(0);
  });

  it('ignores own shadowing properties in handleKey', async () => {
    const held = await aesHandle('seal', raw(), ['encrypt', 'decrypt']);
    const inner = keyOf(held)!;
    let ownReads = 0;
    Object.defineProperty(inner, 'extractable', {
      get() {
        ownReads++;
        return true;
      },
      configurable: true,
    });
    Object.defineProperty(inner, 'algorithm', {
      get() {
        ownReads++;
        return { name: 'AES-GCM', length: 128 };
      },
      configurable: true,
    });
    const sealed = await aesSeal(held, nonce, plain, ad);
    expect(await aesOpen(held, nonce, sealed, ad)).toEqual(plain);
    expect(ownReads).toBe(0);
  });

  it('refuses a key whose usages do not cover the operation', async () => {
    const encryptOnly = await aesHandle('content', raw(), ['encrypt']);
    const sealed = await aesSeal(encryptOnly, nonce, plain, ad);
    expect(await refusalOf(() => aesOpen(encryptOnly, nonce, sealed, ad))).toBe('bad_key');
  });
});

describe('a handle is opaque: only this module makes one', () => {
  it('cannot be minted through the constructor a handle exposes', async () => {
    const key = await importSecret(raw());
    // every object exposes its constructor: reaching the class must not be enough to make a handle
    const Ctor = (key.wrap as unknown as { constructor: new (...args: unknown[]) => unknown }).constructor;
    const anyKey = await crypto.subtle.importKey('raw', raw(0x33), 'AES-GCM', false, ['encrypt', 'decrypt']);
    expect(() => new Ctor('seal', anyKey)).toThrow();
    expect(() => new Ctor(Symbol('forged'), 'seal', anyKey)).toThrow();
    // the honest constructors still make handles
    expect((await aesSeal(key.seal, nonce, plain, ad)).length).toBe(plain.length + 16);
  });

  it('cannot change a real wrap handle into a seal handle in place', async () => {
    const key = await importSecret(raw());
    expect(Reflect.set(key.wrap, 'purpose', 'seal')).toBe(false);
    expect(() => Object.defineProperty(key.wrap, 'purpose', { value: 'seal' })).toThrow(TypeError);
    expect(key.wrap.purpose).toBe('wrap');
    expect(await refusalOf(() => aesSeal(key.wrap as unknown as SealHandle, nonce, plain, ad))).toBe('bad_key');
    expect(await refusalOf(() => seal({ key: { ...key, seal: key.wrap as unknown as SealHandle }, nonce, ad, value: 'x' }))).toBe('bad_key');
    expect((await aesSeal(key.seal, nonce, plain, ad)).length).toBe(plain.length + 16);
  });

  it('refuses a re-tagged copy of a real handle, and a bare key', async () => {
    const key = await importSecret(raw());
    // the shape that used to pass: the wrap half's key, re-tagged as a seal handle
    const retagged = { purpose: 'seal', key: keyOf(key.wrap) } as unknown as SealHandle;
    expect(await refusalOf(() => aesSeal(retagged, nonce, plain, ad))).toBe('bad_key');
    expect(await refusalOf(() => seal({ key: { ...key, seal: retagged }, nonce, ad, value: 'x' }))).toBe('bad_key');
    // a bare key is not a handle either
    expect(await refusalOf(() => aesSeal(keyOf(key.seal) as unknown as SealHandle, nonce, plain, ad))).toBe('bad_key');
    // nor is a structured clone: it is another object, so the keyring rebuilds instead (§4.10)
    const clone = structuredClone(key.seal) as SealHandle;
    expect(await refusalOf(() => aesSeal(clone, nonce, plain, ad))).toBe('bad_key');
    // the real handle still works
    expect((await aesSeal(key.seal, nonce, plain, ad)).length).toBe(plain.length + 16);
  });

  it('refuses a wrap handle where a seal handle belongs, and the other way round', async () => {
    const key = await importSecret(raw());
    const swapped = { ...key, seal: key.wrap as unknown as SealHandle, wrap: key.seal as unknown as WrapHandle };
    expect(await refusalOf(() => seal({ key: swapped, nonce, ad, value: 'x' }))).toBe('bad_key');
    const envelope = await seal({ key, nonce, ad, value: 'x' });
    expect(await refusalOf(() => open({ envelope, keys: [swapped], ad }))).toBe('bad_key');
    expect(await open({ envelope, keys: [key], ad })).toBe('x');
  });

  it('takes a content handle only where a content key belongs', async () => {
    const content: ContentHandle = await aesHandle('content', raw(0x22), ['encrypt', 'decrypt']);
    expect((await aesSeal(content, nonce, plain, ad)).length).toBe(plain.length + 16);
  });
});

describe('a symmetric wrap carries the nonce it encrypted under (F2-A2)', () => {
  it('writes the nonce it was given as the prefix, not a later reuse of its buffer', async () => {
    const key = await importSecret(raw());
    const bytes = new Uint8Array(12).fill(0xb1);
    const pending = wrapWith(key.wrap, bytes, plain, 'what', 'to:key', ad);
    bytes.fill(0xb2);
    const wrapped = await pending;
    // the prefix is the nonce the ciphertext was made with, and the wrap opens under it
    expect(wrapped.slice(0, 12)).toEqual(new Uint8Array(12).fill(0xb1));
    expect(await unwrapWith(key.wrap, wrapped, 'what', 'to:key', ad)).toEqual(plain);
  });
});

describe('HMAC keys are Kmac: a real 32-byte signing key', () => {
  it('refuses a 16-byte, empty or non-HMAC key as bad_length, and anything else as bad_key', async () => {
    for (const length of [0, 16, 31, 33]) {
      expect(await refusalOf(() => importHmacKey(new Uint8Array(length)))).toBe('bad_length');
    }
    const aes = await rawKey(32);
    expect(await refusalOf(() => hmacSha256(aes, plain))).toBe('bad_length');
    // an object that only looks like a key
    const lookalike = {
      algorithm: { name: 'HMAC', hash: { name: 'SHA-256' }, length: 256 },
      extractable: false,
      usages: ['sign'],
    } as unknown as CryptoKey;
    expect(await refusalOf(() => hmacSha256(lookalike, plain))).toBe('bad_key');
    // a real HMAC key that cannot sign: it could check a tag but never make one
    const verifyOnly = await crypto.subtle.importKey('raw', new Uint8Array(32).fill(0x22), { name: 'HMAC', hash: 'SHA-256' }, false, [
      'verify',
    ]);
    expect(await refusalOf(() => hmacSha256(verifyOnly, plain))).toBe('bad_key');
    // and an exportable one
    const exportable = await crypto.subtle.importKey('raw', new Uint8Array(32).fill(0x22), { name: 'HMAC', hash: 'SHA-256' }, true, [
      'sign',
    ]);
    expect(await refusalOf(() => hmacSha256(exportable, plain))).toBe('bad_key');
  });

  it('signs with a 32-byte key', async () => {
    const key = await importHmacKey(raw(0x22));
    expect((await hmacSha256(key, plain)).length).toBe(32);
  });

  it('reads HMAC key slots through WebIDL prototype getters, ignoring own shadowing properties', async () => {
    const exportable = await crypto.subtle.importKey('raw', raw(0x22), { name: 'HMAC', hash: 'SHA-256' }, true, [
      'sign',
    ]);
    Object.defineProperty(exportable, 'extractable', { value: false, configurable: true });
    expect(await refusalOf(() => hmacSha256(exportable, plain))).toBe('bad_key');

    const aes = await rawKey(32);
    Object.defineProperty(aes, 'algorithm', {
      value: { name: 'HMAC', hash: { name: 'SHA-256' }, length: 256 },
      configurable: true,
    });
    Object.defineProperty(aes, 'usages', { value: ['sign'], configurable: true });
    expect(await refusalOf(() => hmacSha256(aes, plain))).toBe('bad_length');

    const valid = await importHmacKey(raw(0x22));
    let ownReads = 0;
    Object.defineProperty(valid, 'extractable', {
      get() {
        ownReads++;
        throw new Error('boom');
      },
      configurable: true,
    });
    expect((await hmacSha256(valid, plain)).length).toBe(32);
    expect(ownReads).toBe(0);
  });
});

// The symmetric wrap's own copy discipline (ENCRYPTION.md §4.9): WebCrypto takes the IV when the
// encryption starts, but the wrap's first 12 bytes are framed after it completes, so a caller that
// reuses its nonce buffer in between would get a wrap that cannot be opened (F4 A2).

const WHAT = 'env';
const TO = 'key:kidDkidDkidDkidD';

it('derives with the salt passed to HKDF before key import', async () => {
  const secret = new Uint8Array(32).fill(7);
  const salt = new Uint8Array(16).fill(1);
  const expected = await hkdf(secret, 'chorus/v1/ecies', salt);
  const pending = hkdf(secret, 'chorus/v1/ecies', salt);
  salt.fill(0);
  await expect(pending).resolves.toEqual(expected);
});

it('compares the original tag while the HMAC is pending', async () => {
  const key = await importHmacKey(new Uint8Array(32).fill(7));
  const statement = new Uint8Array([1, 2, 3]);
  const tag = await hmacSha256(key, statement);
  const pending = macMatches(key, statement, tag);
  tag.fill(0);
  await expect(pending).resolves.toBe(true);
});

describe('wrapWith', () => {
  it('frames the nonce it encrypted under, even if the caller reuses the buffer', async () => {
    const key = await importSecret(new Uint8Array(32).fill(7));
    const nonce = new Uint8Array(12).fill(1);
    const secret = new Uint8Array(32).fill(9);
    const pending = wrapWith(key.wrap, nonce, secret, WHAT, TO, new Uint8Array(0));
    nonce.fill(0); // the caller draws its next nonce into the same buffer
    const wrapped = await pending;
    // the frame names the nonce the ciphertext was made under, so the wrap still opens
    expect([...wrapped.subarray(0, 12)]).toEqual(new Array(12).fill(1));
    expect(await unwrapWith(key.wrap, wrapped, WHAT, TO, new Uint8Array(0))).toEqual(secret);
  });

  it('wraps a copy of the secret the caller passed', async () => {
    const key = await importSecret(new Uint8Array(32).fill(7));
    const secret = new Uint8Array(32).fill(9);
    const pending = wrapWith(key.wrap, new Uint8Array(12).fill(1), secret, WHAT, TO, new Uint8Array(0));
    secret.fill(0);
    const wrapped = await pending;
    expect(await unwrapWith(key.wrap, wrapped, WHAT, TO, new Uint8Array(0))).toEqual(new Uint8Array(32).fill(9));
  });
});

describe('pending crypto uses the original arguments (F2 sweep)', () => {
  it('uses the HKDF salt and MAC tag it was called with', async () => {
    const salt = raw(1);
    const expected = await hkdf(raw(), 'chorus/v1/ecies', salt);
    const derive = hkdf(raw(), 'chorus/v1/ecies', salt);
    salt.fill(2);
    await expect(derive).resolves.toEqual(expected);

    const key = await importHmacKey(raw());
    const tag = await hmacSha256(key, ad);
    const check = macMatches(key, ad, tag);
    tag.fill(0);
    await expect(check).resolves.toBe(true);
  });

  it('uses the statement and signature present before importing the verifier', async () => {
    const key = await generateSigningKey();
    const statement = ad.slice();
    const signature = await sign({ key, statement });
    const pending = verify({ key: key.spki, statement, signature });
    statement.fill(0);
    signature.fill(0);
    await expect(pending).resolves.toBe(true);
  });

  it('uses the original ECIES point, secret and context while wrapping and opening', async () => {
    const ephemeral = await generateExchangeKey();
    const recipient = await generateExchangeKey();
    const point = ephemeral.publicPoint.slice();
    const secret = new Uint8Array(33).fill(7);
    const context = ad.slice();
    const pending = eciesWrapWith(ephemeral.privateKey, point, {
      recipient: recipient.spki, nonce, secret, context, what: 'test', to: 'recipient',
    });
    point.fill(0);
    secret.fill(0);
    context.fill(0);
    const wrapped = await pending;
    const opening = eciesUnwrap({
      key: recipient, wrapped, what: 'test', to: 'recipient', context: ad,
    });
    recipient.publicPoint.fill(0);
    wrapped.fill(0);
    await expect(opening).resolves.toEqual(new Uint8Array(33).fill(7));
  });
});

describe('a derived handle keeps the usages it was asked for (F3-A3)', () => {
  it('ignores a change to the usage list while the derivation is pending', async () => {
    const usages: KeyUsage[] = ['decrypt'];
    const pending = deriveAesHandle('content', raw(), 'chorus/v1/seal', usages);
    usages[0] = 'encrypt';
    usages.push('wrapKey');
    const handle = await pending;
    expect(keyOf(handle)!.usages).toEqual(['decrypt']);
    // and an emptied list cannot make the import fail after the call was accepted
    const emptied: KeyUsage[] = ['encrypt'];
    const again = deriveAesHandle('content', raw(), 'chorus/v1/seal', emptied);
    emptied.length = 0;
    expect(keyOf(await again)!.usages).toEqual(['encrypt']);
  });
});

describe('fixed-size inputs are measured before they are copied (F3-A7)', () => {
  const HUGE = 1 << 20;

  /** Run `call` while recording the size of every byte array allocated by length. */
  async function sizes(call: () => Promise<unknown>): Promise<{ result: unknown; made: number[] }> {
    const Native = Uint8Array;
    const made: number[] = [];
    vi.stubGlobal('Uint8Array', new Proxy(Native, {
      construct(target, args, newTarget) {
        if (typeof args[0] === 'number') made.push(args[0]);
        else if (args[0] instanceof Native) made.push(args[0].length);
        return Reflect.construct(target, args, newTarget);
      },
    }));
    try {
      let result: unknown;
      try {
        result = await call();
      } catch (e) {
        result = codeOf(e);
      }
      return { result, made };
    } finally {
      vi.unstubAllGlobals();
    }
  }

  it('refuses an oversized ECIES recipient as bad_point without copying it', async () => {
    const recipient = await generateExchangeKey();
    const oversized = new Uint8Array(HUGE);
    oversized.set(recipient.spki);
    const input = { nonce, secret: raw(), what: 'w', to: 't' };
    const { result, made } = await sizes(() => eciesWrap({ ...input, recipient: oversized }));
    expect(result).toBe('bad_point');
    expect(Math.max(0, ...made)).toBeLessThan(HUGE);
    // an own `length` cannot pass it off as 91 bytes
    Object.defineProperty(oversized, 'length', { value: 91 });
    expect((await sizes(() => eciesWrap({ ...input, recipient: oversized }))).result).toBe('bad_point');
  });

  it('answers false for a tag of another length without copying it, after the key checks', async () => {
    const key = await importHmacKey(raw());
    const tag = await hmacSha256(key, ad);
    const oversized = new Uint8Array(HUGE);
    oversized.set(tag);
    const { result, made } = await sizes(() => macMatches(key, ad, oversized));
    expect(result).toBe(false);
    expect(Math.max(0, ...made)).toBeLessThan(HUGE);
    expect(await macMatches(key, ad, tag.slice(0, 31))).toBe(false);
    expect(await macMatches(key, ad, tag)).toBe(true);
    // a bad key is refused before the tag is looked at, whatever the tag
    const verifyOnly = await crypto.subtle.importKey('raw', raw(), { name: 'HMAC', hash: 'SHA-256' }, false, ['verify']);
    for (const bad of [oversized, undefined as unknown as Uint8Array<ArrayBuffer>]) {
      expect(await refusalOf(() => macMatches(verifyOnly, ad, bad))).toBe('bad_key');
    }
    expect(await refusalOf(() => macMatches(key, ad, undefined as unknown as Uint8Array<ArrayBuffer>))).toBe('bad_input');
  });
});

describe('key32 and nonce12 boundaries (laneB F9, Neon 5)', () => {
  it('key32 and nonce12 accept cross-realm Uint8Arrays and refuse detached or Proxy inputs without running traps', () => {
    const syncCode = (fn: () => unknown): string => {
      try {
        fn();
        return 'ok';
      } catch (e) {
        return e instanceof Error ? `${e.name}:${(e as { code?: string }).code ?? ''}` : String(e);
      }
    };

    const crossKey = runInNewContext('new Uint8Array(32).fill(7)') as Uint8Array<ArrayBuffer>;
    const crossNonce = runInNewContext('new Uint8Array(12).fill(9)') as Uint8Array<ArrayBuffer>;
    expect(key32(crossKey)).toBe(crossKey);
    expect(nonce12(crossNonce)).toBe(crossNonce);

    const detachedKey = new Uint8Array(32);
    structuredClone(detachedKey, { transfer: [detachedKey.buffer] });
    const detachedNonce = new Uint8Array(12);
    structuredClone(detachedNonce, { transfer: [detachedNonce.buffer] });
    expect(syncCode(() => key32(detachedKey))).toBe('SealError:bad_length');
    expect(syncCode(() => nonce12(detachedNonce))).toBe('SealError:bad_length');

    let traps = 0;
    const trapHandler: ProxyHandler<Uint8Array<ArrayBuffer>> = {
      getPrototypeOf() {
        traps++;
        throw new Error('getPrototypeOf trap ran');
      },
      get() {
        traps++;
        throw new Error('get trap ran');
      },
      getOwnPropertyDescriptor() {
        traps++;
        throw new Error('descriptor trap ran');
      },
    };
    const keyProxy = new Proxy(new Uint8Array(32), trapHandler);
    const nonceProxy = new Proxy(new Uint8Array(12), trapHandler);
    expect(syncCode(() => key32(keyProxy))).toBe('SealError:bad_length');
    expect(syncCode(() => nonce12(nonceProxy))).toBe('SealError:bad_length');
    expect(traps).toBe(0);

    expect(syncCode(() => key32(new Uint16Array(32) as unknown as Uint8Array<ArrayBuffer>))).toBe('SealError:bad_length');
    expect(syncCode(() => nonce12(new Uint16Array(12) as unknown as Uint8Array<ArrayBuffer>))).toBe('SealError:bad_length');
  });
});
