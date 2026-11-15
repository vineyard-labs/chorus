// Core's canonical JSON text (ENCRYPTION.md §3.4, §4.9): compact, object keys sorted bytewise,
// as serde_json writes a `Value`. Envelope plaintexts and bound values are exactly these bytes, so
// `JSON.stringify` is not an option: it keeps insertion order and formats numbers differently.
//
// The shapes here are the ones the document lets a sealed value hold: strings, integers, arrays,
// objects, `null` and booleans. A non-integer number is formatted the way serde_json's ryu prints
// it where that is unambiguous (shortest round-trip, `e+` spelled `e`); a caller that needs
// byte-exact agreement on fractional values must get the text from core instead.

import { SealError } from './errors';
import { utf8 } from './bytes';
import type { Bytes } from './bytes';

const encoder = new TextEncoder();

function numberText(n: number): string {
  if (!Number.isFinite(n)) throw new SealError('bad_input');
  if (Number.isInteger(n) && Math.abs(n) <= Number.MAX_SAFE_INTEGER) return String(n);
  // ryu never writes a `+` in an exponent and keeps `.0` on whole floats; JavaScript's shortest
  // form drops the `.0`, which cannot be told apart from the integer after parsing (see the note).
  return String(n).replace('e+', 'e');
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

/** The canonical JSON text of a value: no spaces, keys sorted bytewise, UTF-8 characters as is. */
export function canonicalJson(value: unknown): string {
  if (value === null) return 'null';
  switch (typeof value) {
    case 'boolean':
      return value ? 'true' : 'false';
    case 'number':
      return numberText(value);
    case 'string':
      return JSON.stringify(value);
    case 'object': {
      if (Array.isArray(value)) return `[${value.map(canonicalJson).join(',')}]`;
      const entries = Object.entries(value as Record<string, unknown>);
      entries.sort(([a], [b]) => compareText(a, b));
      const body = entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalJson(v)}`).join(',');
      return `{${body}}`;
    }
    default:
      // undefined, functions, symbols: not a JSON value
      throw new SealError('bad_input');
  }
}

/** Canonical JSON as bytes. */
export function canonicalBytes(value: unknown): Bytes {
  return utf8(canonicalJson(value));
}
