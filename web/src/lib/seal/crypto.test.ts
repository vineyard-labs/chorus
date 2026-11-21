// The symmetric wrap's own copy discipline (ENCRYPTION.md §4.9): WebCrypto takes the IV when the
// encryption starts, but the wrap's first 12 bytes are framed after it completes, so a caller that
// reuses its nonce buffer in between would get a wrap that cannot be opened (F4 A2).

import { describe, expect, it } from 'vitest';
import { hkdf, hmacSha256, importHmacKey, macMatches, wrapWith, unwrapWith } from './crypto';
import { importSecret } from './keys';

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
