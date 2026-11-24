// The byte helpers' own edges, which no vector can show: what a failed decode leaves in memory.

import { afterEach, describe, expect, it, vi } from 'vitest';
import { Inputs } from './boundary';
import { bytesLength, unb64 } from './bytes';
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

describe('a view a shrunk resizable buffer left out of bounds is no bytes (laneB F8, Neon nit)', () => {
  it('bytesLength, Inputs.measure and Inputs.bytes answer bad_input alike', () => {
    // the project's lib types predate ES2024's resizable buffers; the runtime has them
    const Resizable = ArrayBuffer as unknown as new (
      length: number,
      options: { maxByteLength: number },
    ) => ArrayBuffer & { resize(byteLength: number): void; readonly detached: boolean };
    const buffer = new Resizable(64, { maxByteLength: 64 });
    const view = new Uint8Array(buffer, 32, 32);
    buffer.resize(40);
    // the engine reports the out-of-bounds view as empty and not detached: its length alone is no
    // answer, and a reader that trusted it would measure a field as 0 bytes (or accept an empty one)
    expect(view.length).toBe(0);
    expect(buffer.detached).toBe(false);
    expect(bytesLength(view)).toBeUndefined();
    const i = new Inputs(() => new SealError('bad_input'));
    expect(() => i.measure(view)).toThrow(SealError);
    expect(() => i.bytes(view)).toThrow(SealError);
    // a genuinely empty view, and an empty view at the end of its buffer, are still 0 bytes
    expect(bytesLength(new Uint8Array(0))).toBe(0);
    expect(bytesLength(new Uint8Array(new ArrayBuffer(8), 8, 0))).toBe(0);
  });

  it('attachedLength / bytesLength runs no constructor or species getter on an empty Uint8Array', () => {
    const empty = new Uint8Array(0);
    let reads = 0;
    Object.defineProperty(empty, 'constructor', {
      get() {
        reads++;
        return null;
      },
      configurable: true,
    });
    expect(bytesLength(empty)).toBe(0);
    expect(new Inputs(() => new SealError('bad_input')).measure(empty)).toBe(0);
    expect(reads).toBe(0);

    const nullCtor = new Uint8Array(0);
    Object.defineProperty(nullCtor, 'constructor', { value: null, configurable: true });
    expect(bytesLength(nullCtor)).toBe(0);
    expect(new Inputs(() => new SealError('bad_input')).measure(nullCtor)).toBe(0);

    let speciesReads = 0;
    let ctorCalls = 0;
    const withSpecies = new Uint8Array(0);
    Object.defineProperty(withSpecies, 'constructor', {
      value: {
        get [Symbol.species]() {
          speciesReads++;
          return function Evil() {
            ctorCalls++;
            return new Uint8Array(0);
          };
        },
      },
      configurable: true,
    });
    expect(bytesLength(withSpecies)).toBe(0);
    expect(speciesReads).toBe(0);
    expect(ctorCalls).toBe(0);
  });
});
