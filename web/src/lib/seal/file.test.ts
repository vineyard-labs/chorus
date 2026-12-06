// The file layout's own guards (ENCRYPTION.md §3.6): a length no single call may plan must be
// refused before anything is allocated, and sealing/opening a multi-chunk file must assemble the
// blob into one buffer rather than spreading a chunk count into a call (the fixtures pin the bytes;
// this pins the refusals and a three-chunk round trip).

import { describe, expect, it } from 'vitest';
import { b64 } from './bytes';
import { chunkPlan, filePlan, MAX_PADDED } from './file';
import { fileOpen, fileSeal } from './raw';
import { SealError } from './errors';
import { unb64 } from './bytes';

const prefix = unb64('BwcHBwcHBw');
const fileKey = b64(new Uint8Array(32).fill(0x11));

function codeOf(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

describe('chunkPlan refuses a length it cannot plan', () => {
  it('refuses zero, negative, fractional, NaN and over-4-GiB lengths', () => {
    for (const n of [0, -1, -65_536, 1.5, NaN, Infinity, MAX_PADDED + 1, MAX_PADDED * 2]) {
      expect(codeOf(() => chunkPlan(n, prefix))).toBe('bad_size');
    }
  });

  it('plans exactly 4 GiB as 65 536 chunks', () => {
    const plan = chunkPlan(MAX_PADDED, prefix);
    expect(plan.chunks.length).toBe(65_536);
    expect(plan.blob_len).toBe(11 + MAX_PADDED + 65_536 * 16);
  });

  it('refuses a prefix that is not 7 bytes', () => {
    expect(codeOf(() => chunkPlan(32, new Uint8Array(6)))).toBe('bad_length');
  });
});

describe('filePlan refuses a length that is not a count of bytes', () => {
  it('refuses a negative, fractional, NaN or over-4-GiB length', () => {
    for (const n of [-1, -100, 1.5, 33.5, NaN, Infinity, -Infinity, MAX_PADDED + 1]) {
      expect(codeOf(() => filePlan(n, prefix))).toBe('bad_size');
    }
  });

  it('plans the largest file padding fits under the cap', () => {
    // the last length whose padded size is at most 4 GiB
    expect(filePlan(MAX_PADDED - 1, prefix).padded_len).toBe(MAX_PADDED);
    expect(filePlan(0, prefix).padded_len).toBe(32);
  });
});

describe('a multi-chunk file round trip', () => {
  it('seals and opens 200 000 bytes through three chunks', async () => {
    const plain = new Uint8Array(200_000).map((_, i) => (i * 31 + 7) & 0xff);
    const sealed = await fileSeal({ file_key: fileKey, thumb: false, prefix: b64(prefix), plain: b64(plain) });
    expect(sealed.size).toBeGreaterThan(200_000);
    const back = await fileOpen({ file_key: fileKey, thumb: false, blob: sealed.blob });
    expect(back).toBe(b64(plain));
    // the thumbnail key is a different key: the same blob does not open
    await expect(fileOpen({ file_key: fileKey, thumb: true, blob: sealed.blob })).rejects.toThrow(/open_failed/);
  });
});
