// The handle API (ENCRYPTION.md §4.10): a key is an opaque handle, never raw bytes. The vectors
// prove this code too — `raw.ts` is only a thin adapter over it — so what is left to test here is
// what a vector cannot show: that a handle is really non-extractable and carries no key a caller can
// read, that opening picks by `kid` and does not stop at a corrupt wrap, that a device key and a
// generated ephemeral round-trip, that a signature needs the right statement.

import { describe, expect, it } from 'vitest';
import { b64, concat, unb64, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { aesSeal } from './crypto';
import { SealError } from './errors';
import { keyOf } from './handles';
import {
  eciesUnwrap,
  eciesUnwrapKey,
  eciesWrap,
  generateExchangeKey,
  generateSigningKey,
  importSecret,
  kidOf,
  open,
  seal,
  sealMulti,
  sign,
  unwrap,
  unwrapSecret,
  verify,
  wrap,
} from './index';
import type { SealKey } from './index';

const nonce = new Uint8Array(12).fill(0xa1);
const wrapNonce = new Uint8Array(12).fill(0xb2);
const ad = utf8('chorus-seal/1 a test');

const secretA = new Uint8Array(32).fill(0x11);
const secretB = new Uint8Array(32).fill(0x22);

async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

async function codeOfAsync(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

describe('a held key is a handle, not bytes', () => {
  it('has the kid of its secret and cannot be exported', async () => {
    const key = await importSecret(secretA);
    expect(key.kid).toBe(await kidOf(secretA));
    expect(key.kid).toHaveLength(22);
    for (const [purpose, handle] of [['seal', key.seal], ['wrap', key.wrap]] as const) {
      // the purpose is what keeps the two apart at run time, and the key is not on the object
      expect(handle.purpose).toBe(purpose);
      expect(handle).not.toHaveProperty('key');
      const inner = keyOf(handle)!;
      expect(inner.extractable).toBe(false);
      expect(inner.algorithm).toMatchObject({ name: 'AES-GCM', length: 256 });
      expect([...inner.usages].sort()).toEqual(['decrypt', 'encrypt']);
    }
  });

  it('refuses to export either key, raw or as JWK', async () => {
    const key = await importSecret(secretA);
    for (const handle of [key.seal, key.wrap]) {
      await expect(crypto.subtle.exportKey('raw', keyOf(handle)!)).rejects.toThrow();
      await expect(crypto.subtle.exportKey('jwk', keyOf(handle)!)).rejects.toThrow();
    }
  });

  it('refuses a secret that is not 32 bytes', async () => {
    expect(await codeOf(() => importSecret(new Uint8Array(31)))).toBe('bad_length');
    expect(await codeOf(() => importSecret(new Uint8Array(33)))).toBe('bad_length');
  });

  it('does not survive a structured clone as a handle: the store keeps keys and rebuilds (§4.10)', async () => {
    const key = await importSecret(secretA);
    const cloned = structuredClone(key) as SealKey;
    // the clone is another object, so it is not a handle this module made and nothing accepts it
    expect(await codeOfAsync(() => aesSeal(cloned.seal, nonce, new Uint8Array(32), ad))).toBe('bad_key');
    // what does survive is the key: the keyring stores it beside its purpose and rebuilds the
    // handle on every read, which `keyring-indexeddb.test.ts` proves against a real store
    expect(keyOf(cloned.seal)).toBeUndefined();
  });
});

describe('seal and open with handles', () => {
  it('frames a k envelope with its original key id and nonce', async () => {
    const key = await importSecret(secretA);
    const input = { key, nonce: nonce.slice(), ad, value: 'original' };
    const pending = seal(input);
    input.key = { ...key, kid: 'changed' };
    input.nonce.fill(0);
    const envelope = await pending;
    expect(envelope.k).toBe(key.kid);
    expect(envelope.n).toBe(b64(nonce));
    await expect(open({ envelope, keys: [key], ad })).resolves.toBe('original');
  });

  it('uses a held key only as the tuple importSecret issued (B1)', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const mixedSeal: SealKey = { ...a, seal: b.seal };
    const mixedWrap: SealKey = { ...a, wrap: b.wrap };
    // a `k` envelope labelled a.kid but sealed under b's key would open for nobody holding a
    expect(await codeOf(() => seal({ key: mixedSeal, nonce, ad, value: 'x' }))).toBe('bad_key');
    const envelope = await seal({ key: a, nonce, ad, value: 'x' });
    expect(await codeOf(() => open({ envelope, keys: [mixedSeal], ad }))).toBe('bad_key');
    // a `w` audience labelled a.kid but wrapped under b's wrap key
    const multi = { content: new Uint8Array(32).fill(0x66), nonce, ad, value: 'x' };
    expect(await codeOf(() => sealMulti({ ...multi, audiences: [{ key: mixedWrap, wrapNonce }] }))).toBe('bad_key');
    // the symmetric wraps take the tuple too
    const wrapped = await wrap({ key: a, nonce, secret: secretB, what: 'ring', to: `key:${b.kid}` });
    expect(await codeOf(() => wrap({ key: mixedWrap, nonce, secret: secretB, what: 'ring', to: `key:${b.kid}` }))).toBe(
      'bad_key',
    );
    expect(await codeOf(() => unwrap({ key: mixedWrap, wrapped, what: 'ring', to: `key:${b.kid}` }))).toBe('bad_key');
    expect(await codeOf(() => unwrapSecret({ key: mixedWrap, wrapped, what: 'ring', to: `key:${b.kid}` }))).toBe(
      'bad_key',
    );
    // the issued keys themselves still work, and a structured clone of one is not a held key
    expect(await open({ envelope, keys: [a], ad })).toBe('x');
    expect(await codeOf(() => open({ envelope, keys: [structuredClone(a) as SealKey], ad }))).toBe('bad_key');
  });

  it('round-trips a value and refuses the codes core refuses', async () => {
    const key = await importSecret(secretA);
    const other = await importSecret(secretB);
    const envelope = await seal({ key, nonce, ad, value: ['a', 1, null] });
    expect(await open({ envelope, keys: [key], ad })).toEqual(['a', 1, null]);
    expect(await codeOf(() => open({ envelope, keys: [other], ad }))).toBe('no_key');
    expect(await codeOf(() => open({ envelope, keys: [key], ad: utf8('other ad') }))).toBe('open_failed');
    const corrupt = { ...envelope, c: b64(toggle(unb64(envelope.c), 0)) };
    expect(await codeOf(() => open({ envelope: corrupt, keys: [key], ad }))).toBe('open_failed');
  });

  it('opens a w envelope by kid, falling through a corrupt wrap to the next held key', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const envelope = await sealMulti({
      content: new Uint8Array(32).fill(0x66),
      nonce,
      ad,
      value: 'shared',
      audiences: [
        { key: a, wrapNonce },
        { key: b, wrapNonce: new Uint8Array(12).fill(0xb3) },
      ],
    });
    expect(envelope.w).toHaveLength(2);
    // each holds one audience key
    expect(await open({ envelope, keys: [a], ad })).toBe('shared');
    expect(await open({ envelope, keys: [b], ad })).toBe('shared');
    // a corrupt first wrap is skipped while the second opens (§3.5)
    const first = envelope.w[0];
    const corruptFirst = { ...envelope, w: [[first[0], b64(toggle(unb64(first[1]), 20))], envelope.w[1]] };
    expect(await open({ envelope: corruptFirst, keys: [a, b], ad })).toBe('shared');
    // with only the key of the corrupt wrap it is open_failed; with neither, no_key
    const corruptIsA = corruptFirst.w[0][0] === a.kid;
    expect(await codeOf(() => open({ envelope: corruptFirst, keys: [corruptIsA ? a : b], ad }))).toBe('open_failed');
    expect(await codeOf(() => open({ envelope, keys: [], ad }))).toBe('no_key');
    // both wraps corrupt: still open_failed, not no_key
    const both = {
      ...envelope,
      w: [
        corruptFirst.w[0],
        [envelope.w[1][0], b64(toggle(unb64(envelope.w[1][1]), 20))],
      ] as [string, string][],
    };
    expect(await codeOf(() => open({ envelope: both, keys: [a, b], ad }))).toBe('open_failed');

    const context = ad.slice();
    // held keys are frozen tuples (B1), so the caller can only swap or drop its list's entries
    const keys = [a, b];
    const pending = open({ envelope: corruptFirst, keys, ad: context });
    keys[0] = b;
    keys[1] = a;
    keys.length = 0;
    context.fill(0);
    await expect(pending).resolves.toBe('shared');
  });

  it('refuses a w envelope with no audience or a repeated one', async () => {
    const a = await importSecret(secretA);
    expect(
      await codeOf(() =>
        sealMulti({ content: secretA, nonce, ad, value: 'x', audiences: [] }),
      ),
    ).toBe('bad_input');
    expect(
      await codeOf(() =>
        sealMulti({ content: secretA, nonce, ad, value: 'x', audiences: [{ key: a, wrapNonce }, { key: a, wrapNonce }] }),
      ),
    ).toBe('bad_input');
  });

  it('seals a w envelope with the input from the start of the call', async () => {
    const a = await importSecret(secretA);
    const b = await importSecret(secretB);
    const content = new Uint8Array(32).fill(0x66);
    const iv = nonce.slice();
    const context = ad.slice();
    const value = { text: 'shared' };
    const first = { key: a, wrapNonce: wrapNonce.slice() };
    const second = { key: b, wrapNonce: new Uint8Array(12).fill(0xb3) };
    const audiences = [first, second];
    const pending = sealMulti({ content, nonce: iv, ad: context, value, audiences });

    content.fill(0);
    iv.fill(0);
    context.fill(0);
    value.text = 'changed';
    first.key = b;
    first.wrapNonce.fill(0);
    audiences.pop();

    const envelope = await pending;
    expect(envelope.n).toBe(b64(nonce));
    expect(Object.fromEntries(envelope.w)[a.kid].slice(0, 16)).toBe(b64(wrapNonce));
    await expect(open({ envelope, keys: [a], ad })).resolves.toEqual({ text: 'shared' });
    await expect(open({ envelope, keys: [b], ad })).resolves.toEqual({ text: 'shared' });
  });
});

describe('wrapping a secret under a handle', () => {
  it('unwraps a key to a handle, and refuses to hand out a key\'s bytes', async () => {
    const holder = await importSecret(secretA);
    const held = await importSecret(secretB);
    const wrapped = await wrap({ key: holder, nonce, secret: secretB, what: 'ring', to: `key:${held.kid}`, context: ad });

    const back = await unwrap({ key: holder, wrapped, what: 'ring', to: `key:${held.kid}`, context: ad });
    expect(back.kid).toBe(held.kid);
    // the handle opens what the original key opens
    const envelope = await seal({ key: held, nonce, ad, value: 'mine' });
    expect(await open({ envelope, keys: [back], ad })).toBe('mine');
    // and the raw form refuses a secret that is a key: a caller cannot obtain a held key's bytes
    expect(await codeOf(() => unwrapSecret({ key: holder, wrapped, what: 'ring', to: `key:${held.kid}`, context: ad }))).toBe(
      'bad_length',
    );

    // the wrap is bound to what it is and whom it is for
    expect(await codeOf(() => unwrap({ key: holder, wrapped, what: 'link', to: `key:${held.kid}`, context: ad }))).toBe(
      'open_failed',
    );
    expect(await codeOf(() => unwrap({ key: holder, wrapped, what: 'ring', to: 'key:other', context: ad }))).toBe(
      'open_failed',
    );
    // a secret that is not a key — the 33-byte Shamir share of §4.9 — comes back as bytes, and is
    // not a handle at all
    const share = new Uint8Array(33).fill(0x77);
    const w2 = await wrap({ key: holder, nonce, secret: share, what: 'share:r1:1', to: 'account:a1', context: ad });
    expect(await unwrapSecret({ key: holder, wrapped: w2, what: 'share:r1:1', to: 'account:a1', context: ad })).toEqual(share);
    expect(
      await codeOf(() => unwrap({ key: holder, wrapped: w2, what: 'share:r1:1', to: 'account:a1', context: ad })),
    ).toBe('bad_length');
  });
});

describe('device keys', () => {
  it('round-trips ECIES with two generated exchange keys', async () => {
    const recipient = await generateExchangeKey();
    expect(recipient.privateKey.extractable).toBe(false);
    expect(recipient.privateKey.usages).toEqual(['deriveBits']);
    expect(recipient.publicPoint).toHaveLength(65);
    expect(recipient.spki).toHaveLength(91);
    await expect(crypto.subtle.exportKey('pkcs8', recipient.privateKey)).rejects.toThrow();

    const secret = new Uint8Array(32).fill(0x33);
    const wrapped = await eciesWrap({ recipient: recipient.spki, nonce, secret, what: 'device:d1', to: 'key:abc', context: ad });
    // E (65) ++ nonce (12) ++ ciphertext with its tag (16)
    expect(wrapped).toHaveLength(65 + 12 + 32 + 16);
    // a 32-byte secret is a key: the public form refuses to hand out its bytes (§4.10)
    expect(await codeOf(() => eciesUnwrap({ key: recipient, wrapped, what: 'device:d1', to: 'key:abc', context: ad }))).toBe(
      'bad_length',
    );
    // the same wrap as the handle a device keeps
    const asKey = await eciesUnwrapKey({ key: recipient, wrapped, what: 'device:d1', to: 'key:abc', context: ad });
    const envelope = await seal({ key: asKey, nonce, ad, value: 'a share' });
    expect(await open({ envelope, keys: [asKey], ad })).toBe('a share');
    // a secret that is not a key — the 33-byte Shamir share — does come back as bytes
    const share = new Uint8Array(33).fill(0x44);
    const shareWrap = await eciesWrap({ recipient: recipient.spki, nonce, secret: share, what: 'share:r1:1', to: 'account:a1', context: ad });
    expect(await eciesUnwrap({ key: recipient, wrapped: shareWrap, what: 'share:r1:1', to: 'account:a1', context: ad })).toEqual(
      share,
    );
    expect(await codeOf(() => eciesUnwrapKey({ key: recipient, wrapped: shareWrap, what: 'share:r1:1', to: 'account:a1', context: ad }))).toBe(
      'bad_length',
    );

    // another device cannot open it, and the wrap is bound to what it is for
    const other = await generateExchangeKey();
    expect(await codeOf(() => eciesUnwrapKey({ key: other, wrapped, what: 'device:d1', to: 'key:abc', context: ad }))).toBe(
      'open_failed',
    );
    expect(await codeOf(() => eciesUnwrapKey({ key: recipient, wrapped, what: 'device:d2', to: 'key:abc', context: ad }))).toBe(
      'open_failed',
    );
    // a wrap too short to hold E, a nonce and a tag is a length error
    expect(await codeOf(() => eciesUnwrapKey({ key: recipient, wrapped: wrapped.slice(0, 92), what: 'x', to: 'y', context: ad }))).toBe(
      'bad_length',
    );
    // two wraps of the same secret differ: the ephemeral key is fresh each time
    const again = await eciesWrap({ recipient: recipient.spki, nonce, secret, what: 'device:d1', to: 'key:abc', context: ad });
    expect(again).not.toEqual(wrapped);
  });

  it('carries the nonce it was given, not a later reuse of its buffer (F2-A2)', async () => {
    const recipient = await generateExchangeKey();
    const secret = new Uint8Array(32).fill(0x33);
    const bytes = new Uint8Array(12).fill(0xb1);
    const pending = eciesWrap({ recipient: recipient.spki, nonce: bytes, secret, what: 'device:d1', to: 'key:abc', context: ad });
    bytes.fill(0xb2);
    const wrapped = await pending;
    // E (65) then the nonce the ciphertext was made with, so the wrap opens
    expect(wrapped.slice(65, 77)).toEqual(new Uint8Array(12).fill(0xb1));
    const opened = await eciesUnwrapKey({ key: recipient, wrapped, what: 'device:d1', to: 'key:abc', context: ad });
    expect(opened.kid).toBe(await kidOf(secret));
  });

  it('never clears or coerces a caller buffer it was handed (F3-A1, F3-O1)', async () => {
    const recipient = await generateExchangeKey();
    const fill = (n: number, v: number) => new Uint8Array(n).fill(v);
    // resolution: every caller array is as it was after a wrap that succeeds
    const inputs = { recipient: recipient.spki.slice(), nonce: fill(12, 0xc1), secret: fill(32, 0x33), context: fill(5, 0x44) };
    const before = structuredClone(inputs);
    await eciesWrap({ ...inputs, what: 'device:d1', to: 'key:abc' });
    expect(inputs).toEqual(before);
    // rejection after the copies were made: an off-curve point is refused by the import
    const offCurve = concat(recipient.spki.subarray(0, 27), fill(64, 0x01));
    expect(await codeOf(() => eciesWrap({ ...inputs, recipient: offCurve, what: 'w', to: 't' }))).toBe('bad_point');
    expect(inputs).toEqual(before);
    // a plain ArrayBuffer is not a byte view: a view made over it would be the caller's storage,
    // which the cleanup would erase. It is refused, and its contents survive.
    const secretBuffer = fill(32, 0x55).buffer;
    const recipientBuffer = recipient.spki.slice().buffer;
    const asBytes = (b: ArrayBuffer) => b as unknown as Bytes;
    for (const bad of [{ secret: asBytes(secretBuffer) }, { recipient: asBytes(recipientBuffer) }]) {
      expect(await codeOf(() => eciesWrap({ ...inputs, ...bad, what: 'w', to: 't' }))).toBe('bad_input');
    }
    expect(new Uint8Array(secretBuffer)).toEqual(fill(32, 0x55));
    expect(new Uint8Array(recipientBuffer)).toEqual(recipient.spki);
    // nothing that is not bytes is taken for some: no empty secret, no five zero bytes of AD
    const coerced = [undefined, 5, '5', [1, 2, 3], { length: 32 }] as unknown as Bytes[];
    const sealKey = await importSecret(secretA);
    for (const value of coerced) {
      expect(await codeOf(() => eciesWrap({ ...inputs, secret: value, what: 'w', to: 't' }))).toBe('bad_input');
      expect(await codeOf(() => eciesWrap({ ...inputs, context: value ?? asBytes(secretBuffer), what: 'w', to: 't' }))).toBe('bad_input');
      expect(await codeOf(() => seal({ key: sealKey, nonce, ad: value, value: 'x' }))).toBe('bad_input');
    }
  });

  it('survives a clone of the exchange key handle', async () => {
    const key = await generateExchangeKey();
    const cloned = structuredClone(key);
    const wrapped = await eciesWrap({ recipient: key.spki, nonce, secret: secretA, what: 'w', to: 't', context: ad });
    const opened = await eciesUnwrapKey({ key: cloned, wrapped, what: 'w', to: 't', context: ad });
    expect(opened.kid).toBe(await kidOf(secretA));
  });

  it('signs and verifies with a generated signing key', async () => {
    const key = await generateSigningKey();
    expect(key.privateKey.extractable).toBe(false);
    expect(key.privateKey.usages).toEqual(['sign']);
    expect(key.spki).toHaveLength(91);
    await expect(crypto.subtle.exportKey('pkcs8', key.privateKey)).rejects.toThrow();

    const statement = utf8('a statement');
    const signature = await sign({ key, statement });
    expect(signature).toHaveLength(64);
    expect(await verify({ key: key.spki, statement, signature })).toBe(true);
    expect(await verify({ key: key.spki, statement: utf8('another statement'), signature })).toBe(false);
    // a signature that is malformed is an error, not a false (as seal_verify answers)
    expect(await codeOf(() => verify({ key: key.spki, statement, signature: signature.slice(0, 63) }))).toBe(
      'bad_signature',
    );
    const zeros = new Uint8Array(64);
    expect(await codeOf(() => verify({ key: key.spki, statement, signature: zeros }))).toBe('bad_signature');
    expect(await codeOf(() => verify({ key: key.spki.slice(0, 90), statement, signature }))).toBe('bad_point');
    // and another key's signature does not verify
    const other = await generateSigningKey();
    expect(await verify({ key: other.spki, statement, signature })).toBe(false);
  });
});

/** A copy of `bytes` with one bit of one byte flipped. */
function toggle(bytes: Bytes, at: number): Bytes {
  const out = concat(bytes);
  out[at] ^= 1;
  return out;
}
