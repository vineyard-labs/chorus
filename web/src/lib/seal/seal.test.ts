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
import { eciesWrap, importPublicKey, sealFilePlan, sealIsPaddedLen, sealKidPublic, sealPad, sealPaddedLen, sealUnpad, verify } from './index';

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
