import type { Bytes } from './bytes';
// Padmé padding (ENCRYPTION.md §3.4) for the paths that cannot round-trip through wasm: whole
// files (too large to shuttle as base64 twice) and the service worker's envelope opening.
//
// The module's public `sealPad`/`sealUnpad` are the wasm layout functions; `seal.test.ts` checks
// this implementation against them, and the `file_seal_*`, `file_open_*` and `envelope_open_*`
// vectors check it against core.

import { SealError } from './errors';

const MIN_PADDED = 32;

/** The largest padded length one call handles (§3.6): 4 GiB, so a file is at most 65 536 chunks. */
export const MAX_PADDED = 2 ** 32;

/**
 * `⌊log₂ l⌋` for an integer `l ≥ 2`, by counting halvings. `Math.clz32` truncates its argument to
 * 32 bits, so at and above 2³² it answers 0 and every length there would pad to itself.
 */
function ilog2(l: number): number {
  let e = 0;
  for (let v = l; v >= 2; v = Math.floor(v / 2)) e++;
  return e;
}

/**
 * Padmé of `l`: `E = ⌊log₂ L⌋`, `S = ⌊log₂ E⌋ + 1`, `z = E − S`, rounded up to a multiple of 2ᶻ.
 * The arithmetic is core's `pad::padme` for every safe integer; a length that is not one has no
 * padded size, and the answer is `NaN`, which no caller can take for one (`isPaddedLen` is false
 * and `pad` refuses `bad_size`).
 */
export function padme(l: number): number {
  if (l < 2) return l;
  if (!Number.isSafeInteger(l)) return Number.NaN;
  const e = ilog2(l);
  const s = ilog2(e) + 1;
  const unit = 2 ** (e - s);
  return Math.ceil(l / unit) * unit;
}

/** The padded length of a plaintext of `len` bytes: `padme(max(32, len + 1))`. */
export function paddedLen(len: number): number {
  return padme(Math.max(MIN_PADDED, len + 1));
}

/** Whether `n` is a length padding can produce (the server's `must_seal` check). */
export function isPaddedLen(n: number): boolean {
  return n >= MIN_PADDED && padme(n) === n;
}

/** `plain ‖ 0x80 ‖ 0x00…` up to the padded length. */
export function pad(plain: Bytes): Bytes {
  const total = paddedLen(plain.length);
  // a size this target cannot allocate is an answer, not a RangeError: core refuses it the same way
  // (a file over 4 GiB is `bad_size` in `file::plan`, §3.6, and no sealed value comes near it)
  if (!Number.isSafeInteger(total) || total < MIN_PADDED || total > MAX_PADDED) throw new SealError('bad_size');
  let out: Bytes;
  try {
    out = new Uint8Array(total);
  } catch {
    throw new SealError('bad_size');
  }
  out.set(plain);
  out[plain.length] = 0x80;
  return out;
}

/**
 * Strip trailing `0x00` bytes, then one `0x80`. The length must be exactly what `pad` produces
 * for that plaintext (a padded size, and the smallest one that fits), so an unterminated,
 * non-Padmé or over-padded blob is `bad_padding` (§3.4).
 */
export function unpad(padded: Bytes): Bytes {
  let end = padded.length - 1;
  while (end >= 0 && padded[end] === 0) end--;
  if (end < 0 || padded[end] !== 0x80) throw new SealError('bad_padding');
  if (padded.length !== paddedLen(end)) throw new SealError('bad_padding');
  return padded.slice(0, end);
}
