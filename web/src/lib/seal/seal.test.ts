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
import { sealFilePlan, sealIsPaddedLen, sealPad, sealPaddedLen, sealUnpad } from './index';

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

describe('the file plan matches the wasm layout', () => {
  const prefix = unb64('BwcHBwcHBw');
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
