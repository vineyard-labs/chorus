// Core's canonical JSON text (ENCRYPTION.md §3.4, §4.9): compact, object keys sorted bytewise,
// as serde_json writes a `Value`. Envelope plaintexts and bound values are exactly these bytes, so
// `JSON.stringify` is not an option: it keeps insertion order and formats numbers differently.
//
// The shapes here are the ones the document lets a sealed value hold: strings, integers, arrays,
// objects, `null` and booleans, nested at most `MAX_DEPTH` deep. Anything else is `bad_input`,
// because core or the vector contract refuses it: a fraction, an exponent form, negative zero and
// an integer above 2^53 − 1 have no text both platforms agree on, and a string with an unpaired
// surrogate cannot exist in Rust at all.

import { SealError } from './errors';
import { utf8 } from './bytes';
import type { Bytes } from './bytes';
import { LONE_SURROGATE, MAX_DEPTH } from './opened-json';

export { MAX_DEPTH };


/** Refuse a string that is not well-formed UTF-16; `bad_input`, as core refuses the text. */
function text(s: string): string {
  if (LONE_SURROGATE.test(s)) throw new SealError('bad_input');
  return s;
}

function numberText(n: number): string {
  // only integers in ±(2^53 − 1): a fraction, an exponent form or −0 has no canonical text that
  // another platform reproduces
  if (!Number.isSafeInteger(n) || Object.is(n, -0)) throw new SealError('bad_input');
  return String(n);
}

/**
 * Byte order of the names' UTF-8, compared on the UTF-16 code units without encoding either name
 * (a byte copy of a member name would outlive the seal that clears its plaintext). For well-formed
 * text UTF-8 order is code point order, and UTF-16 order differs from it only where a surrogate
 * (an astral character) meets U+E000–U+FFFF: lifting the surrogates above that range restores it.
 * A name with a lone surrogate is refused after the sort, so its place in the order never matters.
 *
 * The one UTF-8 / code-point comparator of the page (D-443): the whole-op opener sorts its failure
 * paths with it too, since `open_plan` and `open` sort by `a.0.cmp(&b.0)` in core (laneB E1d,
 * Neon 2). Internal: `./index` does not export it.
 */
export function compareText(a: string, b: string): number {
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const x = a.charCodeAt(i);
    const y = b.charCodeAt(i);
    if (x !== y) return codePointRank(x) - codePointRank(y);
  }
  return a.length - b.length;
}

function codePointRank(unit: number): number {
  if (unit >= 0xd800 && unit <= 0xdfff) return unit + 0x2000;
  if (unit >= 0xe000) return unit - 0x800;
  return unit;
}

function inner(value: unknown, depth: number): string {
  if (value === null) return 'null';
  switch (typeof value) {
    case 'boolean':
      return value ? 'true' : 'false';
    case 'number':
      return numberText(value);
    case 'string':
      return JSON.stringify(text(value));
    case 'object': {
      if (depth >= MAX_DEPTH) throw new SealError('bad_input');
      if (Array.isArray(value)) {
        // an index loop, not `map`: `map` skips a hole and would emit `[,…]`, which is not JSON.
        // A hole reads as `undefined` and is refused, which is also what core sees for a JSON array
        // that cannot have one.
        const parts: string[] = [];
        for (let i = 0; i < value.length; i++) parts.push(inner(value[i], depth + 1));
        return `[${parts.join(',')}]`;
      }
      const entries = Object.entries(value as Record<string, unknown>);
      entries.sort(([a], [b]) => compareText(a, b));
      const body = entries.map(([k, v]) => `${JSON.stringify(text(k))}:${inner(v, depth + 1)}`).join(',');
      return `{${body}}`;
    }
    default:
      // undefined, functions, symbols: not a JSON value
      throw new SealError('bad_input');
  }
}

/** The canonical JSON text of a value: no spaces, keys sorted bytewise, UTF-8 characters as is. */
export function canonicalJson(value: unknown): string {
  return inner(value, 0);
}

/** Canonical JSON as bytes. */
export function canonicalBytes(value: unknown): Bytes {
  return utf8(canonicalJson(value));
}
