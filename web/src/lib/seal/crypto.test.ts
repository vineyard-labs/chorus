// The length and key rules of ENCRYPTION.md §4.9 at the WebCrypto boundary. What a vector can
// carry is the api's answer for a base64url key of the wrong length (`envelope_open_key16`,
// `wrap_unwrap_key16`, `mac_key16`, `kid_secret_short`); these are the same rules one layer down,
// where the browser hands the module a `CryptoKey` or an `iv` of its own making:
//
// - a wrong-length nonce or key is `bad_length` before any crypto, and never `open_failed`;
// - a key that is not AES-256-GCM is `bad_length` (core's api refuses 16 bytes the same way);
// - `Kmac` is 32 bytes: an empty key is `bad_length`, not a WebCrypto `DOMException`;
// - a key that could be exported is `bad_key` (§4.10: nothing here may leave the device as bytes).

import { describe, expect, it } from 'vitest';
import { aesOpen, aesSeal, hkdf, hmacSha256, importAesKey, importHmacKey, macMatches, unwrapWith, wrapWith } from './crypto';
import { SealError } from './errors';
import { importSecret } from './keys';

const nonce = new Uint8Array(12).fill(0xa1);
const ad = new TextEncoder().encode('chorus-seal/1 crypto test');
const plain = new Uint8Array(32).fill(7);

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

const rawKey = (length: number, usage: KeyUsage[] = ['encrypt', 'decrypt'], extractable = false) =>
  crypto.subtle.importKey('raw', new Uint8Array(length).fill(0x11), 'AES-GCM', extractable, usage);

describe('AES-GCM key and nonce lengths', () => {
  it('refuses a wrong-length nonce as bad_length, never open_failed', async () => {
    const key = await importAesKey(new Uint8Array(32).fill(0x11), ['encrypt', 'decrypt']);
    const sealed = await aesSeal(key, nonce, plain, ad);
    expect(await aesOpen(key, nonce, sealed, ad)).toEqual(plain);
    expect(await refusalOf(() => aesSeal(key, new Uint8Array(8), plain, ad))).toBe('bad_length');
    expect(await refusalOf(() => aesOpen(key, new Uint8Array(8), sealed, ad))).toBe('bad_length');
    expect(await refusalOf(() => aesOpen(key, nonce, sealed.subarray(0, 15), ad))).toBe('open_failed');
  });

  it('refuses an AES-128 key as bad_length and an extractable one as bad_key', async () => {
    const short = await rawKey(16);
    const sealed = await aesSeal(await rawKey(32), nonce, plain, ad);
    expect(await refusalOf(() => aesOpen(short, nonce, sealed, ad))).toBe('bad_length');
    expect(await refusalOf(() => aesSeal(short, nonce, plain, ad))).toBe('bad_length');
    const exportable = await rawKey(32, ['encrypt', 'decrypt'], true);
    expect(await refusalOf(() => aesSeal(exportable, nonce, plain, ad))).toBe('bad_key');
    expect(await refusalOf(() => aesOpen(exportable, nonce, sealed, ad))).toBe('bad_key');
  });

  it('refuses a key whose usages do not cover the operation', async () => {
    const encryptOnly = await rawKey(32, ['encrypt']);
    const sealed = await aesSeal(encryptOnly, nonce, plain, ad);
    expect(await refusalOf(() => aesOpen(encryptOnly, nonce, sealed, ad))).toBe('bad_key');
  });
});

describe('HMAC keys are Kmac: 32 bytes', () => {
  it('refuses a 16-byte, empty or non-HMAC key as bad_length', async () => {
    for (const length of [0, 16, 31, 33]) {
      expect(await refusalOf(() => importHmacKey(new Uint8Array(length)))).toBe('bad_length');
    }
    const aes = await rawKey(32);
    expect(await refusalOf(() => hmacSha256(aes, plain))).toBe('bad_length');
  });

  it('signs with a 32-byte key', async () => {
    const key = await importHmacKey(new Uint8Array(32).fill(0x22));
    expect((await hmacSha256(key, plain)).length).toBe(32);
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
