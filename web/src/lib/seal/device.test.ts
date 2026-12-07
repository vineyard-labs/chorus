// ECIES wrapping takes its inputs before its first await (ENCRYPTION.md §4.9): an ephemeral key is
// generated first, so a caller that clears its secret right after starting the call used to get a
// valid wrap of zero bytes, and one that reuses its nonce buffer got a wrap that cannot be opened
// (F4 A2). The secrets are 33 bytes, a Shamir share: `eciesUnwrap` hands out no 32-byte key's
// bytes, so a share is the secret these byte-level checks can read back.

import { describe, expect, it, vi } from 'vitest';
import { Inputs } from './boundary';
import {
  eciesUnwrap,
  eciesUnwrapKey,
  eciesWrap,
  eciesWrapWith,
  eciesWrapWithKey,
  generateExchangeKey,
  generateSigningKey,
  sign,
  verify,
} from './device';

const WHAT = 'key';
const TO = 'device:d1';

describe('eciesWrap', () => {
  it('wraps the secret that was passed, not the buffer the caller cleared', async () => {
    const recipient = await generateExchangeKey();
    const secret = new Uint8Array(33).fill(5);
    const pending = eciesWrap({ recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO });
    secret.fill(0);
    const wrapped = await pending;
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(33).fill(5));
  });

  it('frames the nonce it encrypted under, even if the caller reuses the buffer', async () => {
    const recipient = await generateExchangeKey();
    const nonce = new Uint8Array(12).fill(3);
    const pending = eciesWrap({
      recipient: recipient.spki,
      nonce,
      secret: new Uint8Array(33).fill(5),
      what: WHAT,
      to: TO,
    });
    nonce.fill(0);
    const wrapped = await pending;
    // `E (65) ‖ nonce (12) ‖ ciphertext`: the frame names the nonce the ciphertext was made under
    expect([...wrapped.subarray(65, 77)]).toEqual(new Array(12).fill(3));
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(33).fill(5));
  });
});

it('wraps with a snapshot of the supplied ephemeral point', async () => {
  const recipient = await generateExchangeKey();
  const ephemeral = await generateExchangeKey();
  const point = ephemeral.publicPoint.slice();
  const secret = new Uint8Array(33).fill(5);
  const pending = eciesWrapWith(ephemeral.privateKey, point, {
    recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO,
  });
  point.fill(0);
  const wrapped = await pending;
  expect(wrapped.slice(0, 65)).toEqual(ephemeral.publicPoint);
  await expect(eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).resolves.toEqual(secret);
});

it('unwraps with the recipient point and associated data passed at call time', async () => {
  const recipient = await generateExchangeKey();
  const other = await generateExchangeKey();
  const context = new Uint8Array([1, 2, 3]);
  const secret = new Uint8Array(33).fill(5);
  const wrapped = await eciesWrap({
    recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO, context,
  });
  const key = { ...recipient, publicPoint: recipient.publicPoint.slice() };
  const input = { key, wrapped, what: WHAT, to: TO, context };
  const pending = eciesUnwrap(input);
  key.publicPoint.fill(0);
  key.privateKey = other.privateKey;
  context.fill(0);
  input.to = 'other';
  await expect(pending).resolves.toEqual(secret);
});

it('verifies the supplied statement and signature across a public key import', async () => {
  const key = await generateSigningKey();
  const statement = new Uint8Array([1, 2, 3]);
  const signature = await sign({ key, statement });
  const pending = verify({ key: key.spki, statement, signature });
  statement.fill(0);
  signature.fill(0);
  await expect(pending).resolves.toBe(true);
});

describe('ECIES unwrap and verify measure their arguments before copying or awaiting (b2-f3 H4)', () => {
  const codeOf = async (run: () => Promise<unknown>): Promise<string> => {
    const error = await run().then(
      () => undefined,
      (e: unknown) => e,
    );
    if (error === undefined) throw new Error('expected a refusal');
    return (error as { code?: string }).code ?? String(error);
  };

  it('refuses a wrap that is not bytes as bad_input, and builds its AD before the first await', async () => {
    const recipient = await generateExchangeKey();
    const input = { key: recipient, what: WHAT, to: TO };
    expect(await codeOf(() => eciesUnwrap({ ...input, wrapped: undefined as unknown as Uint8Array<ArrayBuffer> }))).toBe('bad_input');
    const lookalike = { length: 200 } as unknown as Uint8Array<ArrayBuffer>;
    expect(await codeOf(() => eciesUnwrap({ ...input, wrapped: lookalike }))).toBe('bad_input');
    // an `E` off the curve and a lone surrogate in `what`: the text is refused first, as core reads it
    const offCurve = new Uint8Array(65 + 12 + 16 + 33);
    offCurve[0] = 0x04;
    expect(await codeOf(() => eciesUnwrap({ ...input, what: '\uD800', wrapped: offCurve }))).toBe('bad_input');
    // a recipient point that is not 65 bytes is bad_point before anything is copied or awaited
    const longPoint = { ...recipient, publicPoint: new Uint8Array(66).fill(4) };
    expect(await codeOf(() => eciesUnwrap({ key: longPoint, what: WHAT, to: TO, wrapped: offCurve }))).toBe('bad_point');
  });

  it('refuses a verify argument that is not bytes as bad_input, never a TypeError', async () => {
    const key = await generateSigningKey();
    const statement = new Uint8Array([1, 2, 3]);
    const signature = await sign({ key, statement });
    const handle = await crypto.subtle.importKey('spki', key.spki, { name: 'ECDSA', namedCurve: 'P-256' }, false, [
      'verify',
    ]);
    const none = undefined as unknown as Uint8Array<ArrayBuffer>;
    expect(await codeOf(() => verify({ key: none, statement, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: key.spki, statement: none, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: key.spki, statement, signature: none }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: handle, statement: none, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: handle, statement, signature: none }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: new Uint8Array(90), statement, signature }))).toBe('bad_point');
    expect(await verify({ key: handle, statement, signature })).toBe(true);
  });
});

describe('a key argument is judged by its shape, not by being a CryptoKey at all (laneB F8, Neon 2)', () => {
  const codeOf = async (run: () => Promise<unknown>): Promise<string> => {
    try {
      await run();
    } catch (e) {
      return (e as { code?: string }).code ?? String(e);
    }
    throw new Error('expected a refusal');
  };

  it('refuses wrong-algorithm, wrong-usage, wrong-curve and extractable CryptoKeys as bad_key', async () => {
    const exchange = await generateExchangeKey();
    const signing = await generateSigningKey();
    const statement = new Uint8Array([1, 2, 3]);
    const signature = await sign({ key: signing, statement });
    const wrapped = await eciesWrap({
      recipient: exchange.spki,
      nonce: new Uint8Array(12).fill(3),
      secret: new Uint8Array(33).fill(5),
      what: WHAT,
      to: TO,
    });

    // (a) sign: another algorithm's private key, an extractable one, and a public half
    const extractableSigning = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, [
      'sign',
    ])) as CryptoKeyPair;
    const p384 = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-384' }, false, [
      'sign',
    ])) as CryptoKeyPair;
    for (const privateKey of [exchange.privateKey, extractableSigning.privateKey, p384.privateKey]) {
      expect(await codeOf(() => sign({ key: { privateKey }, statement }))).toBe('bad_key');
    }
    expect(await codeOf(() => sign({ key: { privateKey: extractableSigning.publicKey }, statement }))).toBe('bad_key');

    // (b) eciesUnwrap / eciesUnwrapKey: a signer's key, and an extractable exchange key
    const extractableExchange = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, [
      'deriveBits',
    ])) as CryptoKeyPair;
    for (const privateKey of [signing.privateKey, extractableExchange.privateKey]) {
      const key = { privateKey, publicPoint: exchange.publicPoint };
      expect(await codeOf(() => eciesUnwrap({ key, wrapped, what: WHAT, to: TO }))).toBe('bad_key');
      expect(await codeOf(() => eciesUnwrapKey({ key, wrapped, what: WHAT, to: TO }))).toBe('bad_key');
    }

    // (c) verify: a private key, an AES key, another curve, and a key without `verify`
    const aes = (await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt'])) as CryptoKey;
    const noVerify = await crypto.subtle.importKey(
      'spki',
      signing.spki,
      { name: 'ECDSA', namedCurve: 'P-256' },
      true,
      [],
    );
    for (const key of [exchange.privateKey, aes, p384.publicKey, noVerify]) {
      expect(await codeOf(() => verify({ key, statement, signature }))).toBe('bad_key');
    }
    const handle = await crypto.subtle.importKey('spki', signing.spki, { name: 'ECDSA', namedCurve: 'P-256' }, false, [
      'verify',
    ]);
    expect(await verify({ key: handle, statement, signature })).toBe(true);
  });

  it('reads CryptoKey slots through WebIDL prototype getters, ignoring own shadowing properties, and refuses non-extractable ECDH public key in eciesWrapWithKey', async () => {
    const exchange = await generateExchangeKey();
    const signing = await generateSigningKey();
    const statement = new Uint8Array([1, 2, 3]);
    const signature = await sign({ key: signing, statement });

    // 1. An extractable ECDSA private key shadowed with own `extractable: false` must still be refused (§4.10)
    const extractableSigning = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, [
      'sign',
    ])) as CryptoKeyPair;
    Object.defineProperty(extractableSigning.privateKey, 'extractable', { value: false, configurable: true });
    expect(await codeOf(() => sign({ key: { privateKey: extractableSigning.privateKey }, statement }))).toBe('bad_key');

    // 2. An ECDH private key shadowed with ECDSA algorithm/usages, or an AES key shadowed as ECDSA verify public key
    const shadowedEcdh = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, [
      'deriveBits',
    ])) as CryptoKeyPair;
    Object.defineProperty(shadowedEcdh.privateKey, 'algorithm', {
      value: { name: 'ECDSA', namedCurve: 'P-256' },
      configurable: true,
    });
    Object.defineProperty(shadowedEcdh.privateKey, 'usages', { value: ['sign'], configurable: true });
    expect(await codeOf(() => sign({ key: { privateKey: shadowedEcdh.privateKey }, statement }))).toBe('bad_key');

    const aes = (await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt'])) as CryptoKey;
    Object.defineProperty(aes, 'type', { value: 'public', configurable: true });
    Object.defineProperty(aes, 'algorithm', { value: { name: 'ECDSA', namedCurve: 'P-256' }, configurable: true });
    Object.defineProperty(aes, 'usages', { value: ['verify'], configurable: true });
    expect(await codeOf(() => verify({ key: aes, statement, signature }))).toBe('bad_key');

    // 3. A throwing own `extractable` getter must never run: WebIDL prototype getters read the internal slot
    let validReads = 0;
    Object.defineProperty(signing.privateKey, 'extractable', {
      get() {
        validReads++;
        throw new Error('boom');
      },
      configurable: true,
    });
    const sig = await sign({ key: { privateKey: signing.privateKey }, statement });
    expect(validReads).toBe(0);
    expect(await verify({ key: signing.spki, statement, signature: sig })).toBe(true);

    let badReads = 0;
    const extractable2 = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, [
      'sign',
    ])) as CryptoKeyPair;
    Object.defineProperty(extractable2.privateKey, 'extractable', {
      get() {
        badReads++;
        throw new Error('boom');
      },
      configurable: true,
    });
    expect(await codeOf(() => sign({ key: { privateKey: extractable2.privateKey }, statement }))).toBe('bad_key');
    expect(badReads).toBe(0);

    // 4. A non-extractable ECDH public key cannot export its point in eciesWrapWithKey: refused as bad_key
    const nonExtractablePublic = await crypto.subtle.importKey(
      'spki',
      exchange.spki,
      { name: 'ECDH', namedCurve: 'P-256' },
      false,
      [],
    );
    expect(
      await codeOf(() =>
        eciesWrapWithKey(exchange.privateKey, exchange.publicPoint, nonExtractablePublic, {
          nonce: new Uint8Array(12).fill(3),
          secret: new Uint8Array(33).fill(7),
          what: WHAT,
          to: TO,
          context: new Uint8Array(0),
        }),
      ),
    ).toBe('bad_key');
  });
});

describe('copies are taken only where they are needed, and cleared even on a refusal (laneB F5)', () => {
  const codeOf = async (run: () => Promise<unknown>): Promise<string> => {
    try {
      await run();
    } catch (e) {
      return (e as { code?: string }).code ?? String(e);
    }
    throw new Error('expected a refusal');
  };

  /** Every copy the boundary hands out while `run` runs. */
  async function copiesDuring(run: () => Promise<unknown>): Promise<{ sources: unknown[]; copies: Uint8Array[] }> {
    const bytes = Inputs.prototype.bytes;
    const sources: unknown[] = [];
    const copies: Uint8Array[] = [];
    const spy = vi.spyOn(Inputs.prototype, 'bytes').mockImplementation(function (this: Inputs, value: unknown) {
      sources.push(value);
      const out = bytes.call(this, value);
      copies.push(out);
      return out;
    });
    try {
      await run().catch(() => undefined);
    } finally {
      spy.mockRestore();
    }
    return { sources, copies };
  }

  it('verify never copies a signature that is not 64 bytes, and judges the key first (Astra 9)', async () => {
    const key = await generateSigningKey();
    const statement = new Uint8Array([1, 2, 3]);
    const long = new Uint8Array(65).fill(1);
    const { sources } = await copiesDuring(() => verify({ key: key.spki, statement, signature: long }));
    expect(sources).not.toContain(long);
    expect(await codeOf(() => verify({ key: key.spki, statement, signature: long }))).toBe('bad_signature');
    // a key off the curve is bad_point, before the signature's length is answered
    const offCurve = key.spki.slice();
    offCurve[offCurve.length - 1] ^= 1;
    expect(await codeOf(() => verify({ key: offCurve, statement, signature: long }))).toBe('bad_point');
  });

  it("eciesWrapWithKey clears the secret's copy when a later argument is refused (Astra 10)", async () => {
    const ephemeral = await generateExchangeKey();
    const recipient = await generateExchangeKey();
    const q = await crypto.subtle.importKey('spki', recipient.spki, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
    const context = new Uint8Array(4);
    structuredClone(context.buffer, { transfer: [context.buffer] });
    const input = { nonce: new Uint8Array(12).fill(3), secret: new Uint8Array(33).fill(7), what: WHAT, to: TO, context };
    expect(await codeOf(() => eciesWrapWithKey(ephemeral.privateKey, ephemeral.publicPoint, q, input))).toBe('bad_input');
    const { copies } = await copiesDuring(() => eciesWrapWithKey(ephemeral.privateKey, ephemeral.publicPoint, q, input));
    expect(copies.some((c) => c.length === 33)).toBe(true);
    for (const copy of copies) expect(copy.every((b) => b === 0)).toBe(true);
  });

  it('sign refuses a statement that is not bytes as bad_input (Hydrogen 4)', async () => {
    const key = await generateSigningKey();
    for (const statement of [undefined, [1, 2], new ArrayBuffer(2), new Uint8Array(new ArrayBuffer(0))]) {
      const value = statement instanceof Uint8Array ? (() => {
        const v = new Uint8Array(2);
        structuredClone(v.buffer, { transfer: [v.buffer] });
        return v;
      })() : statement;
      expect(await codeOf(() => sign({ key, statement: value as Uint8Array<ArrayBuffer> }))).toBe('bad_input');
    }
  });
});
