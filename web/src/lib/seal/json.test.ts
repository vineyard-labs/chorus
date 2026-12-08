// The canonical-JSON rules ENCRYPTION.md §3.4 puts on a sealed value, which no shared vector can
// hold: vectors arrive as JSON text in the fixture file, and a lone UTF-16 surrogate or a nesting
// depth is either inexpressible there or already refused by Rust's parser. Core refuses the same
// values (`envelope::canonical_value`), so this pins the web half of that rule.

import { describe, expect, it, vi } from 'vitest';
import { canonicalJson, MAX_DEPTH } from './json';
import { SealError } from './errors';
import { buildAdFromValues, SwError } from './sw';

function codeOf(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

describe('canonical JSON: numbers', () => {
  it('writes the safe integers as digits', () => {
    expect(canonicalJson(0)).toBe('0');
    expect(canonicalJson(-1)).toBe('-1');
    expect(canonicalJson(9_007_199_254_740_991)).toBe('9007199254740991');
    expect(canonicalJson(-9_007_199_254_740_991)).toBe('-9007199254740991');
    expect(canonicalJson({ b: 2, a: [1, 2] })).toBe('{"a":[1,2],"b":2}');
  });

  it('refuses a fraction, negative zero, a non-finite number and a larger integer', () => {
    for (const n of [1.5, 1e21, -0, 9_007_199_254_740_992, Infinity, NaN]) {
      expect(codeOf(() => canonicalJson(n))).toBe('bad_input');
    }
  });

  it('cannot tell an exponent or .0 token from its integer value, and seals the integer', () => {
    // `1e3` and `1000.0` are the same JS number; only core, which reads the JSON text, can refuse
    // the token. This writer seals 1000, which is what the value is after parsing.
    expect(canonicalJson(1e3)).toBe('1000');
    expect(canonicalJson(1_000.0)).toBe('1000');
  });
});

describe('canonical JSON: strings', () => {
  it('accepts a paired surrogate and escapes what serde_json escapes', () => {
    expect(canonicalJson('\u{1F600}')).toBe('"\u{1F600}"');
    expect(canonicalJson('a"\\\n')).toBe('"a\\"\\\\\\n"');
    expect(canonicalJson({ '\u{1F600}': 'x' })).toBe('{"\u{1F600}":"x"}');
  });

  it('refuses an unpaired surrogate in a value or a key', () => {
    expect(codeOf(() => canonicalJson('\uD800'))).toBe('bad_input');
    expect(codeOf(() => canonicalJson('\uDC00'))).toBe('bad_input');
    expect(codeOf(() => canonicalJson(['a', '\uD800']))).toBe('bad_input');
    expect(codeOf(() => canonicalJson({ '\uD800': 1 }))).toBe('bad_input');
    expect(codeOf(() => canonicalJson({ a: { b: '\uDFFF' } }))).toBe('bad_input');
  });
});

describe('canonical JSON: a sparse array', () => {
  it('refuses a hole instead of writing malformed JSON', () => {
    const sparse: unknown[] = [];
    sparse[1] = 'x';
    expect(codeOf(() => canonicalJson(sparse))).toBe('bad_input');
    const trailing: unknown[] = ['a'];
    trailing.length = 2;
    expect(codeOf(() => canonicalJson(trailing))).toBe('bad_input');
    expect(codeOf(() => canonicalJson({ bound: sparse }))).toBe('bad_input');
    // an explicit `undefined` is refused the same way (`JSON` has no such value)
    expect(codeOf(() => canonicalJson([undefined]))).toBe('bad_input');
  });

  it('is refused by the worker’s bound text too', () => {
    const sparse: unknown[] = [];
    sparse[1] = 'x';
    const bound = [['k', sparse]] as [string, unknown][];
    let code: string | null = null;
    try {
      buildAdFromValues({ scope: 's', table: 't', row: 'r', path: 'p', bound });
    } catch (e) {
      code = (e as SwError).code;
    }
    expect(code).toBe('bad_input');
  });
});

describe('canonical JSON: depth', () => {  const nest = (depth: number): unknown => {
    let v: unknown = null;
    for (let i = 0; i < depth; i++) v = [v];
    return v;
  };

  it(`accepts ${MAX_DEPTH} levels and refuses one more`, () => {
    expect(canonicalJson(nest(MAX_DEPTH))).toBe('['.repeat(MAX_DEPTH) + 'null' + ']'.repeat(MAX_DEPTH));
    expect(codeOf(() => canonicalJson(nest(MAX_DEPTH + 1)))).toBe('bad_input');
    expect(codeOf(() => canonicalJson(nest(5000)))).toBe('bad_input');
  });
});

describe('member names sort in UTF-8 byte order without byte copies (F3-A6)', () => {
  it('orders names as their UTF-8 bytes, which is code point order, not UTF-16 order', () => {
    // UTF-16 puts the surrogate pair of U+10000 (D800 DC00) before U+E000 and U+FFFF; UTF-8 and
    // code points put it after them (F0 90 80 80 > EF BF BF > EE 80 80)
    const value = { '\u{10000}': 1, '￿': 2, '': 3, z: 4, 'é': 5, a: 6, ab: 7, '': 8 };
    expect(canonicalJson(value)).toBe('{"":8,"a":6,"ab":7,"z":4,"é":5,"":3,"￿":2,"\u{10000}":1}');
  });

  it('encodes no name to bytes while it sorts', () => {
    const encode = vi.spyOn(TextEncoder.prototype, 'encode');
    try {
      canonicalJson({ secret: 1, another: 2, third: { nested: 3, inner: 4 } });
      expect(encode).not.toHaveBeenCalled();
    } finally {
      encode.mockRestore();
    }
  });
});
