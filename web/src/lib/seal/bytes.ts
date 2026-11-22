// Byte strings as ENCRYPTION.md §4.9 writes them: base64url without padding, `u16be`/`u32be`,
// `lp`, `lp32` and `ls`. Decoding is strict — every byte string has exactly one text — so a
// value that is not canonical base64url is `bad_base64` and never silently accepted.

import { SealError } from './errors';
import { utf8Length } from './boundary';
import { LONE_SURROGATE } from './opened-json';

const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
const VALUES = new Map<string, number>([...ALPHABET].map((c, i) => [c, i]));

/** A byte string backed by a plain ArrayBuffer: what WebCrypto's BufferSource accepts. */
export type Bytes = Uint8Array<ArrayBuffer>;

const encoder = new TextEncoder();
// `ignoreBOM: true` is "do not treat the leading bytes as a byte-order mark": they are decoded to
// U+FEFF like any other text, which is what Rust's `from_utf8` keeps. Stripping them would make two
// accounts — and two recovery secrets — one text.
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

/**
 * Whether `text` is well formed UTF-16 — the only text that has a UTF-8 encoding, and so the only
 * text a statement may carry. A high surrogate must be followed by a low one and a low one must
 * follow a high one; `TextEncoder` (and wasm-bindgen's glue, which uses `encodeInto`) writes U+FFFD
 * for a lone surrogate instead, which would make two different texts one statement. Every text that
 * becomes bytes — here or across the wasm boundary — is checked with this first.
 */
export function checkText(text: string): string {
  if (typeof text !== 'string') throw new SealError('bad_input');
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    if (unit >= 0xd800 && unit <= 0xdbff) {
      const low = text.charCodeAt(i + 1);
      if (!(low >= 0xdc00 && low <= 0xdfff)) throw new SealError('bad_input');
      i++; // a well-formed pair: one code point, four UTF-8 bytes
    } else if (unit >= 0xdc00 && unit <= 0xdfff) {
      throw new SealError('bad_input'); // a low surrogate with no high one before it
    }
  }
  return text;
}

export function utf8(text: string): Bytes {
  return encoder.encode(checkText(text));
}

/** UTF-8 text of bytes; invalid UTF-8 is `bad_input` (core refuses it the same way). */
export function fromUtf8(bytes: Bytes): string {
  try {
    return decoder.decode(bytes);
  } catch {
    throw new SealError('bad_input');
  }
}

const typedArrayPrototype = Object.getPrototypeOf(Uint8Array.prototype) as object;
const tagOf = Object.getOwnPropertyDescriptor(typedArrayPrototype, Symbol.toStringTag)!.get!;
const lengthOf = Object.getOwnPropertyDescriptor(typedArrayPrototype, 'length')!.get!;

/**
 * The intrinsic length of a real `Uint8Array` (from any realm), or `undefined` for anything else:
 * an `ArrayBuffer`, another typed array, an array, a number, an object faking the prototype. An own
 * `length` property cannot change the answer, and a detached view reads as 0.
 */
export function bytesLength(value: unknown): number | undefined {
  if (tagOf.call(value) !== 'Uint8Array') return undefined;
  return lengthOf.call(value) as number;
}

/**
 * A fresh copy of a caller's byte string: what an asynchronous function keeps across its awaits.
 * The caller may reuse or change its buffer while an operation is pending, so anything read after
 * the first `await` must be a copy taken before it, and only the copy is ever cleared.
 *
 * Only a `Uint8Array` is bytes: `new Uint8Array(x)` would make a *view* of an `ArrayBuffer` (whose
 * cleanup would erase the caller's storage), n zero bytes of a number, and nothing of `undefined`,
 * so anything else is `bad_input` (core refuses a byte argument that is not base64url text).
 */
export function copy(bytes: Bytes): Bytes {
  const n = checkedLength(bytes);
  const out = new Uint8Array(n);
  try {
    out.set(bytes);
  } catch {
    // a view detached since its length was read
    throw new SealError('bad_input');
  }
  return out;
}

/** Clear byte arrays owned by this call when they are no longer needed. */
export function clearBytes(...buffers: (Bytes | undefined)[]): void {
  for (const buffer of buffers) buffer?.fill(0);
}

export function b64(bytes: Bytes): string {
  let out = '';
  let i = 0;
  for (; i + 3 <= bytes.length; i += 3) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
    out += ALPHABET[(n >> 18) & 63] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63] + ALPHABET[n & 63];
  }
  const rest = bytes.length - i;
  if (rest === 1) {
    const n = bytes[i] << 16;
    out += ALPHABET[(n >> 18) & 63] + ALPHABET[(n >> 12) & 63];
  } else if (rest === 2) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8);
    out += ALPHABET[(n >> 18) & 63] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63];
  }
  return out;
}

/**
 * Strict base64url: the RFC 4648 alphabet with `-` and `_`, no `=`, no whitespace, and the unused
 * low bits of the last character zero (`bad_base64` otherwise). A length of 4n+1 is impossible.
 */
export function unb64(text: string): Bytes {
  if (typeof text !== 'string') throw new SealError('bad_input');
  // The whole text is checked before anything is written: a refusal after some bytes were decoded
  // would leave them in an allocation no caller can reach to clear (the text may be a key).
  if (!canonicalB64(text)) throw new SealError('bad_base64');
  const n = text.length;
  const out = new Uint8Array(Math.floor((n * 6) / 8));
  let acc = 0;
  let bits = 0;
  let o = 0;
  for (let i = 0; i < n; i++) {
    acc = (acc << 6) | VALUES.get(text[i])!;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out[o++] = (acc >> bits) & 0xff;
    }
  }
  return out;
}

/** Whether a text is canonical base64url: a possible length, the alphabet, zero spare low bits. */
/**
 * [`unb64`] for an argument of a fixed byte length, in core's order (`enc::unb64_len`): a text
 * length no base64url has is `bad_base64`, then the byte count that length decodes to is
 * `bad_length` when it is not `len`, and only then is the alphabet read (`bad_base64`). So `"!!"`
 * for a 12-byte nonce is `bad_length` here as in core, not `bad_base64`.
 */
export function unb64Len(text: string, len: number): Bytes {
  if (typeof text !== 'string') throw new SealError('bad_input');
  // core counts the text's UTF-8 bytes (`str::len`), not its UTF-16 units: "é" is two (Astra 5)
  const n = utf8Length(text);
  if (n % 4 === 1) throw new SealError('bad_base64');
  if (Math.floor(n / 4) * 3 + Math.max(0, (n % 4) - 1) !== len) throw new SealError('bad_length');
  return unb64(text);
}

function canonicalB64(text: string): boolean {
  const n = text.length;
  if (n % 4 === 1) return false;
  let last = 0;
  for (let i = 0; i < n; i++) {
    const v = VALUES.get(text[i]);
    if (v === undefined) return false;
    last = v;
  }
  // 6n bits decode to whole bytes and (6n mod 8) spare bits, all of them in the last character
  const spare = (n * 6) % 8;
  return (last & ((1 << spare) - 1)) === 0;
}

export function concat(...parts: Bytes[]): Bytes {
  return concatAll(parts);
}

/** [`concat`] over a list: a 65 535-entry one would be too many arguments to spread. */
export function concatAll(parts: Bytes[]): Bytes {
  const lengths = parts.map(checkedLength);
  let total = 0;
  for (const n of lengths) total += n;
  const out = new Uint8Array(total);
  let at = 0;
  parts.forEach((part, i) => {
    out.set(part, at);
    at += lengths[i];
  });
  return out;
}

/**
 * An integer of §4.9's fixed widths: an integer in `0..=max`, or `bad_input`. Core's widths are
 * types, so a value that does not fit cannot be written at all; masking here would make 258 and 2
 * the same statement, which is what a MAC must never do.
 */
function integer(n: number, max: number): number {
  if (!Number.isInteger(n) || n < 0 || n > max) throw new SealError('bad_input');
  return n;
}

export function u8(n: number): Bytes {
  return new Uint8Array([integer(n, 0xff)]);
}

/** The intrinsic length of a byte argument; `bad_input` for anything that is not a `Uint8Array`. */
export function checkedLength(bytes: Bytes): number {
  const n = bytesLength(bytes);
  if (n === undefined) throw new SealError('bad_input');
  return n;
}

export function u16be(n: number): Bytes {
  const v = integer(n, 0xffff);
  return new Uint8Array([v >>> 8, v & 0xff]);
}

export function u32be(n: number): Bytes {
  const v = integer(n, 0xffff_ffff);
  return new Uint8Array([(v >>> 24) & 0xff, (v >>> 16) & 0xff, (v >>> 8) & 0xff, v & 0xff]);
}

/** `lp(x) = u16be(byte length of x) ‖ x`; core never truncates, so a longer part is `too_long`. */
export function lp(bytes: Bytes): Bytes {
  const n = checkedLength(bytes);
  if (n > 0xffff) throw new SealError('too_long');
  return concat(u16be(n), bytes);
}

/**
 * `lp` of a string's UTF-8. A value that is not a string, or a string with a lone surrogate, is
 * `bad_input`: `TextEncoder` would write `undefined` as nothing and a lone surrogate as U+FFFD
 * (colliding with the real U+FFFD), where the worker and core refuse both.
 */
export function lpText(text: string): Bytes {
  if (typeof text !== 'string' || LONE_SURROGATE.test(text)) throw new SealError('bad_input');
  return lp(utf8(text));
}

/** `lp32(x) = u32be(byte length of x) ‖ x` for a payload, which may be up to 256 KiB. */
export function lp32(bytes: Bytes): Bytes {
  const n = checkedLength(bytes);
  if (n > 0xffffffff) throw new SealError('too_long');
  return concat(u32be(n), bytes);
}

/** `ls(xs) = u16be(count) ‖ lp(x₁) ‖ …`; the caller sorts where the document says so. */
export function ls(items: string[]): Bytes {
  if (items.length > 0xffff) throw new SealError('too_long');
  return concatAll([u16be(items.length), ...items.map(lpText)]);
}

/** Whether two byte strings are equal, without an early exit. */
export function bytesEqual(a: Bytes, b: Bytes): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

/** Base64url text of a SHA-256 digest. */
export async function sha256(bytes: Bytes): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
}
