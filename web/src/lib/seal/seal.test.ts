// Parity between the module's in-memory layouts (`./pad`, `./file`) and the wasm layout exports.
//
// The vectors already pin both ends: `seal_pad`/`seal_unpad`/`seal_file_plan` run through wasm and
// the envelope and file vectors run through these TypeScript copies. This test pins the copies
// directly so a change in one is caught next to the other, without a file or a cipher in between.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64 } from './bytes';
import { chunkPlan, filePlan } from './file';
import { isPaddedLen, pad, paddedLen, unpad } from './pad';
import {
  eciesWrap,
  generateExchangeKey,
  importPublicKey,
  importSecret,
  sealAd,
  sealEnvelopeCheck,
  sealFilePlan,
  sealIsPaddedLen,
  sealKidPublic,
  sealMacStatement,
  sealPad,
  sealPaddedLen,
  sealShamirCombine,
  sealShamirSplit,
  sealSigStatement,
  sealUnpad,
  sealWrapAd,
  unwrap,
  verify,
  wrap,
} from './index';
import { macStatement, sigStatement } from './crypto';
import type { SealAdInput } from './index';
import { SealError } from './errors';
import { checkEnvelope as pageCheck } from './envelope';
import { checkEnvelope as workerCheck, SwError } from './sw';

async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

describe('padding matches the wasm layout', () => {
  const lengths = [0, 1, 5, 9, 30, 31, 32, 33, 100, 1000, 5000, 65_535, 65_536, 65_537];
  for (const len of lengths) {
    it(`pads and unpads ${len} bytes`, async () => {
      const plain = new Uint8Array(len).map((_, i) => (i * 7 + 3) & 0xff);
      expect(paddedLen(len)).toBe(await sealPaddedLen(len));
      expect(isPaddedLen(paddedLen(len))).toBe(await sealIsPaddedLen(paddedLen(len)));
      expect(b64(pad(plain))).toBe(await sealPad(b64(plain)));
      const padded = pad(plain);
      expect(b64(unpad(padded))).toBe(await sealUnpad(b64(padded)));
      expect(unpad(padded)).toEqual(plain);
    });
  }

  it('refuses the same bad paddings', async () => {
    for (const bad of [new Uint8Array(0), new Uint8Array([0, 0]), new TextEncoder().encode('abc')]) {
      expect(() => unpad(bad)).toThrow(/bad_padding/);
      await expect(sealUnpad(b64(bad))).rejects.toThrow(/bad_padding/);
    }
  });
});

describe('padding at and above 2^32', () => {
  // `Math.clz32` truncates its argument to 32 bits, so `padme` used to answer 2³²+1 for 2³²+1 (and
  // call it a padded length). These are core's answers for the same lengths (`pad::padme`, which
  // works on the whole `u64`), written out here so a wrap on either side is a failure.
  it('counts the bits of a length past 2^32', () => {
    expect(paddedLen(2 ** 32)).toBe(4_362_076_160); // 2^32 + 2^26
    expect(paddedLen(2 ** 32 - 1)).toBe(2 ** 32);
    expect(paddedLen(2 ** 32 + 1)).toBe(4_362_076_160);
    expect(paddedLen(2 ** 40)).toBe(1_116_691_496_960); // padme(2^40 + 1) = 65 × 2^34
    expect(paddedLen(2 ** 40 - 1)).toBe(2 ** 40); // padme(2^40) is 2^40 itself
    expect(paddedLen(2 ** 40 + 1)).toBe(1_116_691_496_960);
    expect(isPaddedLen(4_362_076_160)).toBe(true);
    expect(isPaddedLen(2 ** 32 + 1)).toBe(false);
    expect(isPaddedLen(2 ** 32)).toBe(true);
    expect(isPaddedLen(2 ** 40 + 1)).toBe(false);
  });

  it('answers NaN, never a wrong length, past the largest safe integer', () => {
    expect(Number.isNaN(paddedLen(Number.MAX_SAFE_INTEGER))).toBe(true); // padme(2^53) is not exact
    expect(Number.isNaN(paddedLen(2 ** 53))).toBe(true);
    expect(Number.isNaN(paddedLen(Infinity))).toBe(true);
    expect(Number.isNaN(paddedLen(NaN))).toBe(true);
    expect(isPaddedLen(Number.POSITIVE_INFINITY)).toBe(false);
    expect(isPaddedLen(2 ** 53 + 2)).toBe(false);
  });
});

describe("kid(Q) hashes the encoding, and every use of the key refuses an off-curve point", () => {
  // The one rule (§4.9): `kid(Q)` is a hash of the 91 canonical bytes, so an off-curve SPKI has a
  // kid like any other — and nothing that *uses* a public key accepts it (ECIES, a signature check,
  // a wrap). Core's `code::kid_public` and its crypto tests pin the same pair.
  const OFF_CURVE =
    'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';

  it('gives the same kid for an off-curve point in Rust and here', async () => {
    // SHA-256 of the 27-byte prefix followed by 64 zero bytes, first 16 bytes, base64url
    expect(await sealKidPublic(OFF_CURVE)).toBe('FhPubfxu6YoU7IG0Hq45pQ');
  });

  it('refuses that key for ECIES, for verification and as an imported public key', async () => {
    const recipient = unb64(OFF_CURVE);
    await expect(
      eciesWrap({ recipient, nonce: new Uint8Array(12).fill(1), secret: new Uint8Array(32), what: 'w', to: 'key:x' }),
    ).rejects.toThrow(/bad_point/);
    await expect(
      verify({ key: recipient, statement: new TextEncoder().encode('s'), signature: new Uint8Array(64) }),
    ).rejects.toThrow(/bad_point/);
    await expect(importPublicKey(recipient)).rejects.toThrow(/bad_point/);
  });
});

describe('the file plan matches the wasm layout', () => {  const prefix = unb64('BwcHBwcHBw');
  for (const len of [0, 10, 65_535, 65_536, 131_071, 150_000]) {
    it(`plans ${len} bytes`, async () => {
      const mine = filePlan(len, prefix);
      const theirs = await sealFilePlan(len, b64(prefix));
      expect({
        padded_len: mine.padded_len,
        blob_len: mine.blob_len,
        chunks: mine.chunks.map((c) => ({ ...c, nonce: b64(c.nonce) })),
      }).toEqual(theirs);
      expect(chunkPlan(mine.padded_len, prefix)).toEqual(mine);
    });
  }
});

describe('the layout wrappers refuse a number the binding would change (B3)', () => {
  const prefix = 'BwcHBwcHBw';

  it('plans no file for a length that is not a byte count, as filePlan and core refuse it', async () => {
    for (const len of [2 ** 32, 2 ** 32 + 10, 2 ** 53, 1.5, -1, -0, Number.NaN, Infinity]) {
      expect(await codeOf(() => sealFilePlan(len, prefix))).toBe('bad_size');
      expect(await codeOf(async () => filePlan(len, unb64(prefix)))).toBe('bad_size');
    }
  });

  it('answers the padding of a length past 2^32 instead of wrapping it, and refuses a non-length', async () => {
    // the largest padded size a 32-bit length has is 2^32, and the predicate says it is one
    expect(await sealPaddedLen(0xffffffff)).toBe(2 ** 32);
    expect(await sealIsPaddedLen(2 ** 32)).toBe(true);
    expect(await sealIsPaddedLen(2 ** 32 + 1)).toBe(false);
    // past 2^32 the answer is core's arithmetic (pad.rs pins the same numbers), never the low 32 bits
    expect(await sealPaddedLen(2 ** 32 + 5)).toBe(paddedLen(2 ** 32 + 5));
    expect(await sealPaddedLen(2 ** 32 + 5)).not.toBe(32);
    for (const n of [1.5, -1, -0, Number.NaN, Infinity, 2 ** 53]) {
      expect(await codeOf(() => sealPaddedLen(n))).toBe('bad_input');
      expect(await codeOf(() => sealIsPaddedLen(n))).toBe('bad_input');
    }
  });

  it('refuses an epoch or a Shamir count that is not a 32-bit count', async () => {
    const secret = b64(new Uint8Array(32).fill(7));
    const random = b64(new Uint8Array(32).fill(9));
    expect(await sealSigStatement('p', 'a', 1, '')).toBeTypeOf('string');
    expect((await sealShamirSplit(secret, 2, 3, random)).length).toBe(3);
    for (const bad of [2 ** 32, 2 ** 32 + 1, 1.5, -1, -0, Number.NaN]) {
      expect(await codeOf(() => sealSigStatement('p', 'a', bad, ''))).toBe('bad_input');
      expect(await codeOf(() => sealShamirSplit(secret, bad, 3, random))).toBe('bad_input');
      expect(await codeOf(() => sealShamirSplit(secret, 2, bad, random))).toBe('bad_input');
    }
  });

  it('rejects Shamir sizes that wasm would turn into valid parameters (F2-A6)', async () => {
    const secret = b64(new Uint8Array(32).fill(7));
    const random = b64(new Uint8Array(32).fill(9));
    expect(await codeOf(() => sealShamirSplit(secret, 2.5, 3, random))).toBe('bad_input');
    expect(await codeOf(() => sealShamirSplit(secret, 2, 2 ** 32 + 3, random))).toBe('bad_input');
  });

  it('refuses a bound value JSON text would change on its way to core', async () => {
    const at = { scope: 's', table: 't', row: 'r', path: 'p' };
    expect(await sealAd({ ...at, bound: [['size', 0]] })).toBeTypeOf('string');
    const changed: unknown[] = [-0, Number.NaN, Infinity, -Infinity, undefined, 1n, new Date(0), true, { a: 1 }, ['a', 1]];
    for (const value of changed) {
      const input = { ...at, bound: [['size', value]] } as unknown as SealAdInput;
      expect(await codeOf(() => sealAd(input))).toBe('bad_input');
    }
    // a hole in a bound list would be `null` in JSON text
    const holed = { ...at, bound: [['tags', ['a', , 'b']]] } as unknown as SealAdInput;
    expect(await codeOf(() => sealAd(holed))).toBe('bad_input');
    // and a coordinate or a pair that is not text where text belongs
    expect(await codeOf(() => sealAd({ ...at, row: undefined } as unknown as SealAdInput))).toBe('bad_input');
    expect(await codeOf(() => sealAd({ ...at, bound: [[undefined, 1]] } as unknown as SealAdInput))).toBe('bad_input');
  });
});

describe('the wasm envelope check snapshots a strict envelope (F2-A7)', () => {
  const good = {
    $s: 1,
    k: b64(new Uint8Array(16)),
    n: b64(new Uint8Array(12)),
    c: b64(new Uint8Array(16)),
  };

  it('refuses an unknown field that JSON.stringify would drop', async () => {
    expect(await codeOf(() => sealEnvelopeCheck({ ...good, extra: undefined }))).toBe('bad_envelope');
  });

  it('checks the envelope as it was passed, before awaiting the core', async () => {
    const envelope = { ...good };
    const pending = sealEnvelopeCheck(envelope);
    envelope.k = 'changed';
    await expect(pending).resolves.toEqual({ form: 'k', kids: [good.k], nonce: good.n, ct_len: 16 });
  });
});

describe('every envelope check reads the wrap list as JSON does (F3-A4)', () => {
  const kid = (fill: number) => b64(new Uint8Array(16).fill(fill));
  const wrap = b64(new Uint8Array(60).fill(5));
  const base = { $s: 1, n: b64(new Uint8Array(12)), c: b64(new Uint8Array(16)) };
  const expected = (...fills: number[]) => ({ form: 'w', kids: fills.map(kid) });

  /** Each checker's answer: the report, or the refusal code. */
  async function checks(envelope: unknown): Promise<unknown[]> {
    const answer = async (run: () => unknown) => {
      try {
        return await run();
      } catch (e) {
        if (e instanceof SealError || e instanceof SwError) return e.code;
        throw e;
      }
    };
    return Promise.all([answer(() => pageCheck(envelope)), answer(() => workerCheck(envelope)), answer(() => sealEnvelopeCheck(envelope))]);
  }

  /** An array whose iteration yields `iterated`, whatever its indexed elements are. */
  function iteratingAs<T>(indexed: T[], iterated: unknown[]): T[] {
    Object.defineProperty(indexed, Symbol.iterator, { value: () => iterated[Symbol.iterator]() });
    return indexed;
  }

  it('checks the indexed entries, not what the list or a pair iterates', async () => {
    // JSON.stringify writes [[123,…]]: malformed, however valid the iteration looks
    const hidden = { ...base, w: iteratingAs([[123, wrap]], [[kid(1), wrap]]) };
    expect(await checks(hidden)).toEqual(['bad_envelope', 'bad_envelope', 'bad_envelope']);
    const pair = iteratingAs([kid(1), 'x'], [kid(1), wrap]);
    expect(await checks({ ...base, w: [pair] })).toEqual(['bad_base64', 'bad_base64', 'bad_base64']);
    // and the other way round: valid indexed data is what is reported
    const valid = { ...base, w: iteratingAs([[kid(1), wrap], [kid(2), wrap]], [[kid(9), wrap]]) };
    expect(await checks(valid)).toEqual([expected(1, 2), expected(1, 2), expected(1, 2)]);
  });

  it('refuses a hole or an accessor in the list or a pair', async () => {
    const list = [[kid(1), wrap]] as unknown[];
    Object.defineProperty(list, 0, { get: () => [kid(1), wrap], enumerable: true });
    const pair = [kid(1), wrap];
    Object.defineProperty(pair, 1, { get: () => wrap, enumerable: true });
    const holed = [kid(1), wrap];
    delete holed[1];
    // eslint-disable-next-line no-sparse-arrays
    for (const w of [list, [pair], [holed], [, [kid(1), wrap]]]) {
      expect(await checks({ ...base, w })).toEqual(['bad_envelope', 'bad_envelope', 'bad_envelope']);
    }
  });
});

it('combines the shares received before the core await (F2 sweep)', async () => {
  const secret = b64(new Uint8Array(32).fill(7));
  const random = b64(new Uint8Array(32).fill(9));
  const shares = await sealShamirSplit(secret, 2, 3, random);
  const pending = sealShamirCombine(shares);
  shares.length = 0;
  await expect(pending).resolves.toBe(secret);
});

describe('a string that is not well-formed UTF-16 is refused, never replaced (F3-O2)', () => {
  // wasm-bindgen and TextEncoder write U+FFFD for a lone surrogate, so '\uD800' would collide with
  // '�'; the worker and core refuse it as bad_input, and so does the page now
  const lone = ['\uD800', 'a\uDC00', '\uDBFF\uDBFF'];
  const b = b64(new Uint8Array(16).fill(1));

  it('in the layout wrappers, before the core is awaited', async () => {
    for (const s of lone) {
      const calls: (() => Promise<unknown>)[] = [
        () => sealWrapAd(s, 't', ''),
        () => sealWrapAd('w', s, ''),
        () => sealWrapAd('w', 't', s),
        () => sealMacStatement(s, 'a', ''),
        () => sealMacStatement('p', s, ''),
        () => sealSigStatement(s, 'a', 1, ''),
        () => sealSigStatement('p', s, 1, ''),
        () => sealKidPublic(s),
        () => sealShamirSplit(s, 2, 3, b),
        () => sealShamirSplit(b, 2, 3, s),
        () => sealShamirCombine([s, b]),
        () => sealPad(s),
        () => sealUnpad(s),
        () => sealFilePlan(0, s),
        () => sealFilePlan(0, `AAAA${s}`),
      ];
      for (const call of calls) expect(await codeOf(call)).toBe('bad_input');
    }
    // the replacement character itself is a well-formed string, and is taken
    await expect(sealWrapAd('�', 't', '')).resolves.toEqual(expect.any(String));
  });

  it('never reads an argument that is not a string', async () => {
    let reads = 0;
    const sneaky = { get length() { reads++; return 1; }, charCodeAt: () => { reads++; return 0x61; } };
    const s = sneaky as unknown as string;
    for (const call of [() => sealWrapAd(s, 't', ''), () => sealKidPublic(s), () => sealMacStatement(s, 'a', ''), () => sealFilePlan(0, s)]) {
      expect(await codeOf(call)).toBe('bad_input');
    }
    expect(await codeOf(() => sealShamirCombine(5 as unknown as string[]))).toBe('bad_input');
    expect(await codeOf(() => sealFilePlan(0, undefined as unknown as string))).toBe('bad_input');
    expect(reads).toBe(0);
  });

  it('in the page wraps and statements', async () => {
    const key = await importSecret(new Uint8Array(32).fill(0x11));
    const recipient = await generateExchangeKey();
    const nonce = new Uint8Array(12).fill(1);
    const secret = new Uint8Array(32).fill(2);
    for (const s of [...lone, undefined as unknown as string]) {
      expect(await codeOf(() => wrap({ key, nonce, secret, what: s, to: 't' }))).toBe('bad_input');
      expect(await codeOf(() => wrap({ key, nonce, secret, what: 'w', to: s }))).toBe('bad_input');
      expect(await codeOf(() => eciesWrap({ recipient: recipient.spki, nonce, secret, what: s, to: 't' }))).toBe('bad_input');
      expect(() => macStatement(s, 'a', new Uint8Array(0))).toThrow(SealError);
      expect(() => sigStatement('p', s, 1, new Uint8Array(0))).toThrow(SealError);
    }
    // the replacement character itself is a well-formed string and still wraps
    const wrapped = await wrap({ key, nonce, secret: new Uint8Array(33), what: '�', to: 't' });
    expect(await codeOf(() => unwrap({ key, wrapped, what: '\uD800', to: 't' }))).toBe('bad_input');
  });
});
