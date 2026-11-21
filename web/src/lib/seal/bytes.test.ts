// The byte helpers' own edges, which no vector can show: what a failed decode leaves in memory.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { unb64 } from './bytes';
import { SealError } from './errors';
import { parseEnvelope, SwError } from './sw';

/** Run `decode` while recording every byte array it allocates by size. */
function allocations(decode: () => unknown): { error: unknown; made: Uint8Array[] } {
  const Native = Uint8Array;
  const made: Uint8Array[] = [];
  vi.stubGlobal('Uint8Array', new Proxy(Native, {
    construct(target, args, newTarget) {
      const out = Reflect.construct(target, args, newTarget) as Uint8Array;
      if (typeof args[0] === 'number') made.push(out);
      return out;
    },
  }));
  try {
    decode();
    return { error: undefined, made };
  } catch (error) {
    return { error, made };
  } finally {
    vi.unstubAllGlobals();
  }
}

describe('a refused base64url text leaves no decoded bytes behind (F3-A5)', () => {
  afterEach(() => vi.unstubAllGlobals());

  // each refusal comes after whole bytes of 0xff could have been written
  const late = ['______!', '___', '______9'];

  it('on the page', () => {
    for (const text of late) {
      const { error, made } = allocations(() => unb64(text));
      expect(error).toBeInstanceOf(SealError);
      expect((error as SealError).code).toBe('bad_base64');
      for (const bytes of made) expect(bytes.every((b) => b === 0)).toBe(true);
    }
  });

  it('in the worker', () => {
    for (const text of late) {
      // the ciphertext, which has no fixed length: a fixed-length field is refused by its length
      // first (`bad_length`, core's order, lbf4 H1) and never reaches the decoder with such a text
      const { error, made } = allocations(() =>
        parseEnvelope({ $s: 1, n: 'AAAAAAAAAAAAAAAA', c: text, k: 'AAAAAAAAAAAAAAAAAAAAAA' }),
      );
      expect(error).toBeInstanceOf(SwError);
      expect((error as SwError).code).toBe('bad_base64');
      for (const bytes of made) expect(bytes.every((b) => b === 0)).toBe(true);
    }
  });

  it('still decodes canonical text', () => {
    expect(unb64('_-8')).toEqual(new Uint8Array([0xff, 0xef]));
    expect(unb64('')).toEqual(new Uint8Array(0));
  });
});
