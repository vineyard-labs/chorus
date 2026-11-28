// The version rule of ENCRYPTION.md §3.1 in the two readers a browser has: `$s` is a JSON integer,
// 1 is this version, anything greater is `newer_version` whatever else the object holds, and
// anything else (0, a negative, a fraction, a string) is `bad_envelope`.
//
// A version past 2^53 is still an integer to `Number.isInteger`, and one past `u64` is still an
// integer in core (serde keeps it as an `f64`), so both answer `newer_version` there too — the
// vectors `envelope_check_version_2p53`/`_2p64`/`_fraction` pin the same rule from the outside.

import { beforeAll, describe, expect, it, vi } from 'vitest';
import { Inputs } from './boundary';
import { b64, unb64 } from './bytes';
import { open, parseEnvelope, seal, sealMulti } from './envelope';
import { indexByKid } from './handles';
import type { HeldParts } from './handles';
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

describe('a wrap list is read against a held-key index built once (laneB E1 Astra B1)', () => {
  it('reads each held key id once and does not touch the list again for any number of wraps', () => {
    let reads = 0;
    const held = Array.from({ length: 8 }, (_, i) => {
      const key = { seal: {}, wrap: {} } as Record<string, unknown>;
      Object.defineProperty(key, 'kid', {
        enumerable: true,
        get: () => {
          reads += 1;
          return `kid${i}`;
        },
      });
      return key;
    }) as unknown as HeldParts[];
    const index = indexByKid(held);
    expect(reads).toBe(held.length);
    // 64 named wraps, 56 of them misses: no further read of the held list
    for (let i = 0; i < 64; i += 1) expect(index.get(`kid${i % 16}`)).toEqual(i % 16 < 8 ? [held[i % 16]] : undefined);
    expect(reads).toBe(held.length);
  });

  it('counts the lookups the page’s own opener makes: one per wrap, whatever it holds (R10)', async () => {
    // R10: the helper test above stays green if `openWrapped` stops using the index. This drives
    // `open` itself, with a wrap list of 64 ids and 8 held keys, and counts the map lookups the
    // read makes: one per wrap. The old nested scan answers a different number (none).
    const held = await Promise.all(
      Array.from({ length: 8 }, (_, i) => importSecret(new Uint8Array(32).fill(0x11 + i))),
    );
    const kids = new Set(held.map((key) => key.kid));
    for (let i = 0; kids.size < 64; i += 1) kids.add(b64(new Uint8Array(16).fill(0x60 + i)));
    const named = [...kids].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    const envelope = {
      $s: 1,
      c: b64(new Uint8Array(48).fill(0x33)),
      n: b64(new Uint8Array(12).fill(0x44)),
      // every wrap is 60 bytes of filler: a held key is named, so the answer is "it did not open"
      w: named.map((kid) => [kid, b64(new Uint8Array(60).fill(0x55))]),
    };
    const get = vi.spyOn(Map.prototype, 'get');
    let answer: unknown;
    let lookups: unknown[][] = [];
    try {
      answer = await open({ envelope, keys: held, ad: new Uint8Array(0) }).catch((e: unknown) => e);
      // read the calls before `mockRestore`, which resets them
      lookups = get.mock.calls.filter(([key]) => typeof key === 'string' && kids.has(key));
    } finally {
      get.mockRestore();
    }
    expect(codeOf(answer)).toBe('open_failed');
    // one lookup per named wrap, plus at most one more per held key further in; a per-wrap scan of
    // the held list is named × held (512 here), and a reverted caller makes none of these at all
    expect(lookups.length).toBeGreaterThanOrEqual(named.length);
    expect(lookups.length).toBeLessThanOrEqual(named.length + held.length);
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

  it('assigns the supplied wrap nonces to the sorted key order (§4.9)', async () => {
    // four audiences are supplied with distinct nonces in an order that is not the kid order; the
    // sorted entries take the nonce sequence as supplied, so wrap i carries nonce i
    const keys = [a, b, c].sort((x, y) => (x.kid < y.kid ? -1 : x.kid > y.kid ? 1 : 0));
    const supplied = [...keys].reverse();
    const nonces = [0xb1, 0xb2, 0xb3].map(wrapNonce);
    const envelope = await sealMulti({
      content: content(),
      nonce: nonce(),
      ad,
      value: 'sorted',
      audiences: supplied.map((key, i) => ({ key, wrapNonce: nonces[i] })),
    });
    expect(envelope.w.map(([kid]) => kid)).toEqual(keys.map((key) => key.kid));
    envelope.w.forEach(([, wrap], i) => {
      const bytes = unb64(wrap);
      expect(Array.from(bytes.slice(0, 12))).toEqual(Array.from(nonces[i]));
    });
    expect(await open({ envelope, keys: [a, b, c], ad })).toBe('sorted');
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

  it('the envelope module exports only its checked entry points (laneB F5, Astra 4 and 2)', async () => {
    // sealCanonical, sealMultiCanonical and openParsed took a key's parts (or a bare kid and wrap
    // handle) without the issued-tuple check, and openParsed read the caller's AD after its wrap
    // opened; they are internal now, and raw.ts seals and opens through the checked entry points
    const envelopeModule = (await import('./envelope')) as Record<string, unknown>;
    const functions = Object.keys(envelopeModule).filter((k) => typeof envelopeModule[k] === 'function').sort();
    expect(functions).toEqual([
      'checkEnvelope',
      'checkEnvelopeText',
      'open',
      'parseEnvelope',
      'parseEnvelopeText',
      'seal',
      'sealMulti',
      'snapshotEnvelope',
    ]);
    const key = await importSecret(new Uint8Array(32).fill(0x11));
    const other = await importSecret(new Uint8Array(32).fill(0x22));
    const mixed = { kid: key.kid, seal: other.seal, wrap: key.wrap } as SealKey;
    const input = { nonce: new Uint8Array(12).fill(0xa1), ad: enc('ad'), value: 'x' };
    await expect(seal({ ...input, key: { ...key } })).rejects.toMatchObject({ code: 'bad_key' });
    await expect(seal({ ...input, key: mixed })).rejects.toMatchObject({ code: 'bad_key' });
    await expect(
      sealMulti({ ...input, content: new Uint8Array(32).fill(0x66), audiences: [{ key: mixed, wrapNonce: new Uint8Array(12) }] }),
    ).rejects.toMatchObject({ code: 'bad_key' });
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

describe('a fixed-length field is measured in UTF-8 bytes, as core measures it (laneB F5, Astra 5)', () => {
  const k = { $s: 1, c: 'AAAAAAAAAAAAAAAAAAAAAA', k: 'AQIDBAUGBwgJCgsMDQ4PEA' };
  it.each([
    ['é (two bytes, one UTF-16 unit)', 'é', 'bad_length'],
    ['an astral character (four bytes)', '\u{1F600}', 'bad_length'],
    ['sixteen UTF-8 bytes (fifteen units) ending in a two-byte character', 'AAAAAAAAAAAAAAé', 'bad_base64'],
  ])('%s', (_name, n, code) => {
    expect(refusal(() => parseEnvelope({ ...k, n }))).toBe(code);
    expect(refusal(() => swParseEnvelope({ ...k, n }))).toBe(code);
  });
});

it("sealMulti clears its content-key copy when a later argument is refused (laneB F5, Astra 10)", async () => {
  // sealMultiCanonical copied the content key before its cleanup scope began; the boundary copies
  // every secret inside the try whose finally clears it, so a value refused after it leaves zeros
  const key = await importSecret(new Uint8Array(32).fill(0x12));
  const bytes = Inputs.prototype.bytes;
  const copies: Uint8Array[] = [];
  const spy = vi.spyOn(Inputs.prototype, 'bytes').mockImplementation(function (this: Inputs, value: unknown) {
    const out = bytes.call(this, value);
    copies.push(out);
    return out;
  });
  try {
    await expect(
      sealMulti({
        content: new Uint8Array(32).fill(0x70),
        nonce: new Uint8Array(12).fill(0xa1),
        ad: new Uint8Array([1]),
        value: NaN,
        audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xbb) }],
      }),
    ).rejects.toMatchObject({ code: 'bad_input' });
  } finally {
    spy.mockRestore();
  }
  expect(copies.some((c) => c.length === 32)).toBe(true);
  for (const copy of copies) expect(copy.every((b) => b === 0)).toBe(true);
});

describe('a lone surrogate anywhere in an envelope is bad_input, as core refuses its JSON text (laneB F6, Opus 1)', () => {
  const k = { $s: 1, c: 'AAAAAAAAAAAAAAAAAAAAAA', k: 'AQIDBAUGBwgJCgsMDQ4PEA', n: 'AAAAAAAAAAAAAAAA' };
  const lone = String.fromCharCode(0xd800);
  const loneLow = String.fromCharCode(0xdc00);
  it.each([
    ['the nonce, which a UTF-16 count measured as 18 bytes (bad_length)', { ...k, n: lone + 'A'.repeat(15) }],
    ['the nonce, at the right count (bad_base64)', { ...k, n: lone + 'A'.repeat(13) }],
    ['the ciphertext (bad_base64)', { ...k, c: lone + lone }],
    ['the kid', { ...k, k: loneLow + 'A'.repeat(21) }],
    ['a wrap pair, beside k (bad_envelope)', { ...k, w: [[lone, 'A']] }],
    ['a member name', { ...k, [loneLow]: 1 }],
    ['a value beside a newer version (newer_version)', { $s: 2, x: lone }],
    ['a value inside the version (bad_envelope)', { ...k, $s: { x: lone } }],
    ['a top-level string', lone],
  ])('%s', (_name, envelope) => {
    expect(refusal(() => parseEnvelope(envelope))).toBe('bad_input');
    expect(refusal(() => swParseEnvelope(envelope))).toBe('bad_input');
  });

  it('keeps a surrogate pair a well-formed character, judged by the field it is in', () => {
    const pair = '\u{1F600}';
    expect(refusal(() => parseEnvelope({ ...k, n: pair }))).toBe('bad_length');
    expect(refusal(() => swParseEnvelope({ ...k, n: pair }))).toBe('bad_length');
  });

  it('reads each member once, so the second answer a Proxy would give is never asked for', () => {
    // the check ran on the live value and the copy read it again: a Proxy could answer the walk with
    // a well-formed nonce and the copy with a lone surrogate, which the field then judged as
    // bad_base64 instead of the answer the text it showed has (laneB F7, Opus nit 3)
    const lying = (): { value: unknown; reads: () => number } => {
      let reads = 0;
      const value = new Proxy({ ...k }, {
        getOwnPropertyDescriptor: (target, key) => {
          if (key !== 'n') return Reflect.getOwnPropertyDescriptor(target, key);
          reads++;
          const nonce = reads > 1 ? lone + 'A'.repeat(13) : (k.n as string);
          return { value: nonce, enumerable: true, configurable: true, writable: true };
        },
      });
      return { value, reads: () => reads };
    };
    const page = lying();
    expect(parseEnvelope(page.value).form).toBe('k');
    expect(page.reads()).toBe(1);
    const worker = lying();
    expect(swParseEnvelope(worker.value).form).toBe('k');
    expect(worker.reads()).toBe(1);
  });

  it('reads w and each wrap pair once, never a second time', () => {
    // `wellFormedDeep` and the parser both walk the wrap list, but only the copy is walked and
    // parsed: a second read of the caller's array never happens, so a Proxy cannot answer read 1
    // with the valid pair and read 2 with a lone surrogate (laneB F8, Neon 4)
    const lying = (target: unknown[]): { value: unknown[]; reads: () => number } => {
      const counts = new Map<string, number>();
      const value = new Proxy(target, {
        getOwnPropertyDescriptor: (t, key) => {
          if (typeof key !== 'string' || !/^\d+$/.test(key)) return Reflect.getOwnPropertyDescriptor(t, key);
          const n = (counts.get(key) ?? 0) + 1;
          counts.set(key, n);
          if (n > 1) {
            return { value: lone + 'A'.repeat(21), enumerable: true, configurable: true, writable: true };
          }
          return Reflect.getOwnPropertyDescriptor(t, key);
        },
      });
      return { value, reads: () => Math.max(0, ...counts.values()) };
    };
    const pairOf = (): { value: unknown[]; reads: () => number } => lying([KID, 'A'.repeat(80)]);

    const pagePair = pairOf();
    const pageW = lying([pagePair.value]);
    const page = parseEnvelope({ $s: 1, c: CT, n: NONCE, w: pageW.value });
    expect(page).toMatchObject({ form: 'w' });
    expect(page.form === 'w' && page.wraps[0].kidText).toBe(KID);
    expect(pageW.reads()).toBe(1);
    expect(pagePair.reads()).toBe(1);

    const workerPair = pairOf();
    const workerW = lying([workerPair.value]);
    const worker = swParseEnvelope({ $s: 1, c: CT, n: NONCE, w: workerW.value });
    expect(worker).toMatchObject({ form: 'w' });
    expect(worker.form === 'w' && worker.wraps[0].kidText).toBe(KID);
    expect(workerW.reads()).toBe(1);
    expect(workerPair.reads()).toBe(1);
  });

  it('rejects a sparse array in w or a wrap pair in O(own keys), never iterating holes', () => {
    const sparse = new Array(100_000_000);
    const sparseNested = [new Array(100_000_000)];
    const sparseSurrogate: unknown[] = [];
    sparseSurrogate[100_000_000] = [lone, 'A'];
    const beforeHoleObjectSurrogate: unknown[] = [{ x: lone }];
    beforeHoleObjectSurrogate.length = 100_000_000;

    const started = performance.now();
    for (const run of [parseEnvelope, swParseEnvelope]) {
      expect(refusal(() => run({ $s: 1, c: CT, n: NONCE, w: sparse }))).toBe('bad_envelope');
      expect(refusal(() => run({ $s: 2, w: sparse }))).toBe('newer_version');
      expect(refusal(() => run({ $s: 1, c: CT, n: NONCE, w: sparseNested }))).toBe('bad_envelope');
      expect(refusal(() => run({ $s: 1, c: CT, n: NONCE, w: sparseSurrogate }))).toBe('bad_input');
      expect(refusal(() => run({ $s: 1, c: CT, n: NONCE, w: beforeHoleObjectSurrogate }))).toBe('bad_input');
    }
    expect(performance.now() - started).toBeLessThan(100);
  });
});

