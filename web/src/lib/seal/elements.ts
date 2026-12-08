// A JSON array as `JSON.stringify` and core see it: shared by the page's and the worker's envelope
// parsers, so keep it free of the app and of wasm.

import { wellFormed, wellFormedDeep } from './boundary';

function isIndexBelow(key: string, limit: number): boolean {
  const n = Number(key);
  return Number.isInteger(n) && n >= 0 && n < limit && String(n) === key;
}

/**
 * The elements of an array, each own indexed data element read once, or `undefined` for anything
 * else: a value that is not an array, a hole, or an element behind an accessor. Iteration is not
 * used — an own or patched `Symbol.iterator` can yield values that differ from the indexed data,
 * which is what JSON text (and so the wasm check and core) carries.
 */
export function jsonElements(value: unknown): unknown[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const n = (value as unknown[]).length;
  const out: unknown[] = [];
  for (let i = 0; i < n; i++) {
    const d = Object.getOwnPropertyDescriptor(value, i);
    if (!d || !('value' in d)) return undefined;
    out.push(d.value);
  }
  return out;
}

/**
 * A JSON array and the arrays it holds (the envelope's wrap list and each wrap pair), copied once:
 * the reader walks the copy twice — `wellFormedDeep` first, then `jsonElements` — and never reads
 * the caller's array or pair a second time, so a Proxy cannot answer the walk with a valid pair and
 * the parser with a lone surrogate (laneB F8, Neon 4).
 *
 * One level of nesting is copied: a pair is the last array the envelope reader asks `jsonElements`
 * for, and anything deeper is no string, so the reader refuses it without reading it. A hole or an
 * accessor becomes `undefined`, which the reader refuses exactly as it refused the hole. Every
 * string is judged with `wellFormed` as it is copied; a lone surrogate throws `badInput()`.
 */
export function jsonArrayCopy(value: unknown, badInput: () => Error): unknown[] {
  return copyLevel(value as unknown[], 1, badInput);
}

function copyLevel(value: unknown[], depth: number, badInput: () => Error): unknown[] {
  const n = value.length;
  const out: unknown[] = [];
  for (let i = 0; i < n; i++) {
    const d = Object.getOwnPropertyDescriptor(value, i);
    if (!d || !('value' in d)) {
      // Stop on the first hole or accessor so a sparse array (up to 2^32 - 1) never loops over
      // holes: validate what was already copied, scan only existing own keys via
      // `Object.getOwnPropertyNames` in O(own keys), and return `[undefined]` so `$s` is still
      // checked (`newer_version`) before rejecting `w` (`bad_envelope`).
      if (!wellFormedDeep(out)) throw badInput();
      for (const key of Object.getOwnPropertyNames(value)) {
        if (!wellFormed(key)) throw badInput();
        if (key === 'length' || isIndexBelow(key, i)) continue;
        const kd = Object.getOwnPropertyDescriptor(value, key);
        if (kd && 'value' in kd && !wellFormedDeep(kd.value)) throw badInput();
      }
      return [undefined];
    }
    out.push(copied(d.value, depth, badInput));
  }
  const names = Object.getOwnPropertyNames(value);
  if (names.length > n + 1) {
    for (const key of names) {
      if (!wellFormed(key)) throw badInput();
      if (key === 'length' || isIndexBelow(key, n)) continue;
      const kd = Object.getOwnPropertyDescriptor(value, key);
      if (kd && 'value' in kd && !wellFormedDeep(kd.value)) throw badInput();
    }
  }
  return out;
}

function copied(value: unknown, depth: number, badInput: () => Error): unknown {
  if (typeof value === 'string') {
    if (!wellFormed(value)) throw badInput();
    return value;
  }
  return depth > 0 && Array.isArray(value) ? copyLevel(value, depth - 1, badInput) : value;
}
