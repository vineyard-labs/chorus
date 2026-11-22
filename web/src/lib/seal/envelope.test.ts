// The version rule of ENCRYPTION.md §3.1 in the two readers a browser has: `$s` is a JSON integer,
// 1 is this version, anything greater is `newer_version` whatever else the object holds, and
// anything else (0, a negative, a fraction, a string) is `bad_envelope`.
//
// A version past 2^53 is still an integer to `Number.isInteger`, and one past `u64` is still an
// integer in core (serde keeps it as an `f64`), so both answer `newer_version` there too — the
// vectors `envelope_check_version_2p53`/`_2p64`/`_fraction` pin the same rule from the outside.

import { beforeAll, describe, expect, it, vi } from 'vitest';
import { open, openParsed, parseEnvelope, seal, sealCanonical, sealMulti, sealMultiCanonical } from './envelope';
import { eciesUnwrapRaw, eciesWrapWithKey, generateExchangeKey } from './device';
import { importExchangePublic } from './crypto';
import type { Audience } from './envelope';
import { SealError } from './errors';
import { importSecret } from './keys';
import type { SealKey } from './keys';
import { SwError, parseEnvelope as swParseEnvelope } from './sw';

const CT = 'AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB';
const KID = 'MzMzMzMzMzMzMzMzMzMzMw';
const NONCE = 'oaGhoaGhoaGhoaGh';

const envelopeWith = (version: unknown): Record<string, unknown> => ({ $s: version, c: CT, k: KID, n: NONCE });

function codeOf(thrown: unknown): string {
  if (thrown instanceof SealError || thrown instanceof SwError) return thrown.code;
  throw thrown;
}

function refusal(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    return codeOf(e);
  }
  throw new Error('expected a refusal');
}

describe('the $s rule, in the module and in the worker', () => {
  const newer = [2, 3, 2 ** 53, 2 ** 64, 1e21];
  const malformed = [0, -1, -(2 ** 53), 1.5, 2.5, '1', null, true, undefined];
  it('accepts the integer 1', () => {
    expect(parseEnvelope(envelopeWith(1)).form).toBe('k');
    expect(swParseEnvelope(envelopeWith(1)).form).toBe('k');
  });

  for (const version of newer) {
    it(`calls ${String(version)} newer_version`, () => {
      expect(refusal(() => parseEnvelope(envelopeWith(version)))).toBe('newer_version');
      expect(refusal(() => swParseEnvelope(envelopeWith(version)))).toBe('newer_version');
    });
  }

  for (const version of malformed) {
    it(`calls ${String(version)} bad_envelope`, () => {
      expect(refusal(() => parseEnvelope(envelopeWith(version)))).toBe('bad_envelope');
      expect(refusal(() => swParseEnvelope(envelopeWith(version)))).toBe('bad_envelope');
    });
  }
});

describe('the version is classified before the keys, as core reads it', () => {
  // `JSON.parse` makes `__proto__` an own data property; a reader that refuses it while copying
  // would answer bad_envelope where core answers newer_version.
  const parsed = (text: string): Record<string, unknown> => JSON.parse(text) as Record<string, unknown>;
  const kEnvelope = JSON.stringify({ $s: 1, c: CT, k: KID, n: NONCE });

  it('calls a newer $s with an unknown key newer_version', () => {
    for (const envelope of [
      parsed('{"$s":2,"__proto__":{}}'),
      parsed(`{"$s":2,"__proto__":{},"c":"${CT}","k":"${KID}","n":"${NONCE}"}`),
      parsed('{"__proto__":{"$s":2},"c":"' + CT + '"}'),
    ]) {
      // the last one has no own `$s` at all: the version sits in the member, so it is bad_envelope
      const want = Object.hasOwn(envelope, '$s') ? 'newer_version' : 'bad_envelope';
      expect(refusal(() => parseEnvelope(envelope))).toBe(want);
      expect(refusal(() => swParseEnvelope(envelope))).toBe(want);
    }
  });

  it('calls a valid version with an unknown key bad_envelope', () => {
    const withExtra = parsed(kEnvelope.replace('}', ',"__proto__":{}}'));
    expect(refusal(() => parseEnvelope(withExtra))).toBe('bad_envelope');
    expect(refusal(() => swParseEnvelope(withExtra))).toBe('bad_envelope');
    // ... and the same envelope without it is still read
    expect(parseEnvelope(parsed(kEnvelope)).form).toBe('k');
    expect(swParseEnvelope(parsed(kEnvelope)).form).toBe('k');
  });
});

describe('sealMulti seals to the recipients and content it was called with (F2-A1)', () => {
  // The sealer is asynchronous (one HKDF and one wrap per audience), so everything it was given is
  // read from the caller's objects across awaits. A caller that reuses a list or a buffer while the
  // seal is pending must not change who receives the value, or leave every audience holding a
  // different secret from the one that encrypted it.
  const ad = new TextEncoder().encode('chorus-seal/1 custom test');
  const nonce = () => new Uint8Array(12).fill(0xa1);
  const wrapNonce = (fill: number) => new Uint8Array(12).fill(fill);
  const content = () => new Uint8Array(32).fill(0x66);

  let a: SealKey;
  let b: SealKey;
  let c: SealKey;
  beforeAll(async () => {
    a = await importSecret(new Uint8Array(32).fill(0x11));
    b = await importSecret(new Uint8Array(32).fill(0x22));
    c = await importSecret(new Uint8Array(32).fill(0x33));
  });

  it('keeps the audience list it was given when the caller empties it while the seal is pending', async () => {
    const audiences: Audience[] = [
      { key: a, wrapNonce: wrapNonce(0xb1) },
      { key: b, wrapNonce: wrapNonce(0xb2) },
    ];
    const pending = sealMulti({ content: content(), nonce: nonce(), ad, value: 'both', audiences });
    audiences.length = 0;
    const envelope = await pending;
    expect(envelope.w).toHaveLength(2);
    expect(await open({ envelope, keys: [a], ad })).toBe('both');
    expect(await open({ envelope, keys: [b], ad })).toBe('both');
  });

  it('keeps the audiences it was given when the caller replaces one while the seal is pending', async () => {
    const audiences: Audience[] = [
      { key: a, wrapNonce: wrapNonce(0xb1) },
      { key: b, wrapNonce: wrapNonce(0xb2) },
    ];
    const pending = sealMulti({ content: content(), nonce: nonce(), ad, value: 'the first list', audiences });
    audiences[0] = { key: c, wrapNonce: wrapNonce(0xb3) };
    const envelope = await pending;
    // the original audience can open it, and the replacement it was swapped for cannot
    expect(await open({ envelope, keys: [a], ad })).toBe('the first list');
    await expect(open({ envelope, keys: [c], ad })).rejects.toMatchObject({ code: 'no_key' });
  });

  it('wraps and seals under the content key it was given, not a later reuse of its buffer', async () => {
    const bytes = content();
    const pending = sealMulti({
      content: bytes,
      nonce: nonce(),
      ad,
      value: 'content',
      audiences: [{ key: a, wrapNonce: wrapNonce(0xb1) }],
    });
    bytes.fill(0x99);
    const envelope = await pending;
    expect(await open({ envelope, keys: [a], ad })).toBe('content');
  });

  it('wraps and seals under the associated data it was given, not a later change to it', async () => {
    const bytes = ad.slice();
    const pending = sealMulti({
      content: content(),
      nonce: nonce(),
      ad: bytes,
      value: 'ad',
      audiences: [{ key: a, wrapNonce: wrapNonce(0xb1) }],
    });
    bytes.fill(0x21);
    const envelope = await pending;
    expect(await open({ envelope, keys: [a], ad: new TextEncoder().encode('chorus-seal/1 custom test') })).toBe('ad');
  });

  it('serialises the nonce it encrypted under in a single-key envelope', async () => {
    // AES-GCM captures the nonce when encryption starts; the envelope's `n` is written afterwards
    const bytes = nonce();
    const pending = seal({ key: a, nonce: bytes, ad, value: 'one key' });
    bytes.fill(0xb2);
    const envelope = await pending;
    expect(envelope.n).toBe('oaGhoaGhoaGhoaGh');
    expect(await open({ envelope, keys: [a], ad })).toBe('one key');
  });
});

it('opens a multi-audience envelope with the original associated data (F2 sweep)', async () => {
  const associatedData = new Uint8Array([1, 2, 3]);
  const key = await importSecret(new Uint8Array(32).fill(0x12));
  const envelope = await sealMulti({
    content: new Uint8Array(32).fill(0x70),
    nonce: new Uint8Array(12).fill(0xa1),
    ad: associatedData,
    value: 'sealed',
    audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xbb) }],
  });
  const pending = open({ envelope, keys: [key], ad: associatedData });
  associatedData.fill(0);
  await expect(pending).resolves.toBe('sealed');
});

it('clears the private seal buffers after success and rejection (F2 sweep)', async () => {
  const key = await importSecret(new Uint8Array(32).fill(0x12));
  const content = new Uint8Array(32).fill(0x70);
  const input = {
    content, nonce: new Uint8Array(12).fill(0xa1), ad: new Uint8Array([1, 2, 3]),
    value: 'sealed', audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xbb) }],
  };
  const encrypt = vi.spyOn(crypto.subtle, 'encrypt');
  try {
    await sealMulti(input);
    expect(encrypt.mock.calls).toHaveLength(2);
    for (const [, , bytes] of encrypt.mock.calls) expect((bytes as Uint8Array).every((byte) => byte === 0)).toBe(true);
    encrypt.mockClear();
    encrypt.mockRejectedValueOnce(new Error('cipher failed'));
    await expect(sealMulti(input)).rejects.toThrow('cipher failed');
    expect(encrypt.mock.calls).toHaveLength(1);
    expect((encrypt.mock.calls[0][2] as Uint8Array).every((byte) => byte === 0)).toBe(true);
    expect(content).toEqual(new Uint8Array(32).fill(0x70));
    expect(input.nonce).toEqual(new Uint8Array(12).fill(0xa1));
  } finally {
    encrypt.mockRestore();
  }
});

describe('the exported lower-level sealers own their inputs too (lbf4 H4)', () => {
  const enc = (t: string) => new TextEncoder().encode(t) as Uint8Array<ArrayBuffer>;

  it('sealCanonical and sealMultiCanonical use the bytes they were called with', async () => {
    const key = await importSecret(new Uint8Array(32).fill(0x11));
    const nonce = new Uint8Array(12).fill(0xa1);
    const ad = enc('ad');
    const value = enc('"x"');
    const pending = sealCanonical(key, nonce, ad, value);
    nonce.fill(0);
    ad.fill(0);
    value.fill(0x20);
    const k = await pending;
    expect(k.n).toBe('oaGhoaGhoaGhoaGh');
    expect(await open({ envelope: k, keys: [key], ad: enc('ad') })).toBe('x');

    const secret = new Uint8Array(32).fill(0x66);
    const wNonce = new Uint8Array(12).fill(0xa1);
    const wAd = enc('ad');
    const plain = enc('"y"');
    const wrapNonce = new Uint8Array(12).fill(0xb2);
    const pendingW = sealMultiCanonical(secret, wNonce, wAd, plain, [{ key, wrapNonce }]);
    secret.fill(0);
    wNonce.fill(0);
    wAd.fill(0);
    plain.fill(0x20);
    wrapNonce.fill(0);
    const w = await pendingW;
    expect(w.n).toBe('oaGhoaGhoaGhoaGh');
    expect(await open({ envelope: w, keys: [key], ad: enc('ad') })).toBe('y');
  });

  it('openParsed opens a multi-audience envelope with the associated data it was called with (laneB F5, Astra 2)', async () => {
    // lane E's `owned(ad)` at this exported boundary (f97f4bde) was lost in the integration: the wrap
    // opened under the original AD and the content decrypt then read the caller's reused buffer
    const key = await importSecret(new Uint8Array(32).fill(0x12));
    const other = await importSecret(new Uint8Array(32).fill(0x13));
    const envelope = await sealMulti({
      content: new Uint8Array(32).fill(0x70),
      nonce: new Uint8Array(12).fill(0xa1),
      ad: enc('ad'),
      value: 'parsed',
      audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xbb) }, { key: other, wrapNonce: new Uint8Array(12).fill(0xbc) }],
    });
    const ad = enc('ad');
    const pending = openParsed(parseEnvelope(envelope), [key], ad);
    ad.fill(0);
    await expect(pending).resolves.toBe('parsed');
  });

  it('eciesWrapWithKey frames and wraps the nonce and secret it was called with', async () => {
    const ephemeral = await generateExchangeKey();
    const recipient = await generateExchangeKey();
    const q = await importExchangePublic(recipient.spki);
    const input = {
      nonce: new Uint8Array(12).fill(3),
      secret: new Uint8Array(33).fill(7),
      what: 'key',
      to: 'device:d1',
      context: new Uint8Array(0),
    };
    const pending = eciesWrapWithKey(ephemeral.privateKey, ephemeral.publicPoint, q, input);
    input.nonce.fill(0);
    input.secret.fill(0);
    const wrapped = await pending;
    expect([...wrapped.subarray(65, 77)]).toEqual(new Array(12).fill(3));
    const opened = await eciesUnwrapRaw({ key: recipient, wrapped, what: 'key', to: 'device:d1' });
    expect(opened).toEqual(new Uint8Array(33).fill(7));
  });
});
