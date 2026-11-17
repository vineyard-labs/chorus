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

const encoder = new TextEncoder();

/**
 * How deeply a sealed value may nest: the same number as core's `envelope::MAX_DEPTH`, 126. It is
 * 128 minus the wrapper core's api puts the value in when it parses one, because `serde_json`
 * refuses a text nested more than 128 containers deep: at 126 this limit, not that parser, is what
 * answers, and every reader gives the same answer.
 */
export const MAX_DEPTH = 126;

/** An unpaired UTF-16 surrogate: a string Rust could not hold (§4.9's UTF-8 text). */
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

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

function compareText(a: string, b: string): number {
  if (a === b) return 0;
  const ab = encoder.encode(a);
  const bb = encoder.encode(b);
  const n = Math.min(ab.length, bb.length);
  for (let i = 0; i < n; i++) {
    if (ab[i] !== bb[i]) return ab[i] - bb[i];
  }
  return ab.length - bb.length;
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

/**
 * The nesting rule alone, for a value that is read rather than written: `bad_input` for a
 * container at `MAX_DEPTH`. It is what core's `envelope::check_depth` does when it opens a
 * value, so a reader refuses the same depth whatever wrote the envelope.
 */
export function checkDepth(value: unknown, depth = 0): void {
  if (value === null || typeof value !== 'object') return;
  if (depth >= MAX_DEPTH) throw new SealError('bad_input');
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) checkDepth(value[i], depth + 1);
    return;
  }
  for (const member of Object.values(value as Record<string, unknown>)) checkDepth(member, depth + 1);
}

/** Canonical JSON as bytes. */
export function canonicalBytes(value: unknown): Bytes {
  return utf8(canonicalJson(value));
}
