// The one input boundary of the seal modules (laneB F5, B).
//
// Every exported function of the page module (`index.ts` and what it re-exports: `envelope`,
// `device`, `layout`, `stage1`, `keys`), the worker (`sw.ts`) and the vector adapter (`raw.ts`)
// reads its arguments through an `Inputs` scope, synchronously, before its first `await`. Each
// review round before this one closed the wrappers it listed and the next found more with the same
// gaps; so the rules live here once, and `boundary-exports.test.ts` calls every export of those
// modules with the same adversarial table:
//
// - **text** is a primitive string with no lone surrogate. wasm-bindgen and `TextEncoder` write a
//   lone surrogate as U+FFFD, and a non-string's `length` and characters would be read after the
//   first await.
// - **bytes** are a real `Uint8Array` (any realm), not detached, copied into a buffer the scope owns:
//   the caller may reuse, change or detach its buffer while the call is pending, and two arguments
//   may share one. Only the copy is ever read after an await, and the scope clears every copy.
// - **a secret** is bytes too; the rule is where it is copied: inside the `try` whose `finally`
//   calls `clear()`, so a refusal of a later argument still zeroes it. A buffer the module makes
//   from an argument (a decoded key) is registered with `own` for the same cleanup.
// - **a record** (an options object) is a plain object whose listed members are own data members,
//   each read once. An accessor is refused rather than called, so nothing is computed late.
// - **a JSON value** is snapshotted: `null`, booleans, finite numbers other than -0, well-formed
//   strings, arrays without holes and plain objects of own enumerable data members. `undefined`,
//   NaN, an infinity, -0, a BigInt, a symbol, a function, a cycle, a class instance and an accessor
//   are refused: `JSON.stringify` would drop, change or throw on each, so the value core receives
//   would not be the one the caller passed (Astra 3). The one exception is a whole op (`opText`):
//   core judges only its sealed and bound values, so -0 is handed to core as the text `-0`.
//
// A refusal is the module's own `bad_input` (`SealError` on the page, `SwError` in the worker). A
// trap of a Proxy that throws is a refusal too, never an uncaught error: the envelope parsers answer
// `bad_envelope` for one, and a `CryptoKey` argument is judged by `isCryptoKey`, which runs no trap.

import { SealError } from './errors';
import type { Bytes } from './bytes';

const typedArrayPrototype = Object.getPrototypeOf(Uint8Array.prototype) as object;
const getter = (target: object, key: PropertyKey): ((this: unknown) => unknown) =>
  Object.getOwnPropertyDescriptor(target, key)!.get! as (this: unknown) => unknown;
const tagOf = getter(typedArrayPrototype, Symbol.toStringTag);
const lengthOf = getter(typedArrayPrototype, 'length');
const bufferOf = getter(typedArrayPrototype, 'buffer');
// ES2024; a runtime without it reads a detached view as empty, which is what it is
const detachedOf = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached')?.get as
  | ((this: unknown) => boolean)
  | undefined;
// ES2024; its own methods throw on a view a resized buffer left out of bounds, which is a cheap way
// to tell one from a real zero length
const sliceOf = (typedArrayPrototype as unknown as { slice(start: number, end: number): unknown }).slice;

/**
 * How deep a JSON argument may nest here. Far past every limit core applies (128 for a sealed
 * value, 135 for a whole op): core judges depth itself and answers for it, and this bound only keeps
 * a pathological value from exhausting the stack before core is reached.
 */
export const JSON_SAFETY_DEPTH = 1024;

/** Whether a well-formed UTF-16 string: every surrogate is half of a pair. */
export function wellFormed(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    if (unit >= 0xd800 && unit <= 0xdbff) {
      const low = text.charCodeAt(i + 1);
      if (!(low >= 0xdc00 && low <= 0xdfff)) return false;
      i++;
    } else if (unit >= 0xdc00 && unit <= 0xdfff) {
      return false;
    }
  }
  return true;
}

/**
 * Whether every string a parsed JSON value carries, member names and string values at any depth, is
 * well-formed. Core reads an envelope from JSON text, and serde refuses a lone surrogate escape
 * anywhere in it before any field is read, so its answer is `bad_input` whatever the field. A reader
 * that takes the parsed value (the page's and the worker's envelope parsers) asks this first, before
 * the version or any length or alphabet (laneB F6, Opus 1).
 *
 * Only the own data members of arrays and plain objects are walked; an accessor is never called, and
 * any other object is left to the reader's own checks (no JSON text carries one). A value nested
 * deeper than `JSON_SAFETY_DEPTH`, or a cycle, is not walked further. A Proxy trap that throws
 * propagates: the caller maps it to its own code.
 */
export function wellFormedDeep(value: unknown): boolean {
  return wellFormedWalk(value, 0, new Set());
}

function wellFormedWalk(value: unknown, depth: number, ancestors: Set<object>): boolean {
  if (typeof value === 'string') return wellFormed(value);
  if (typeof value !== 'object' || value === null) return true;
  if (depth >= JSON_SAFETY_DEPTH || ancestors.has(value)) return true;
  if (!Array.isArray(value)) {
    const proto = Object.getPrototypeOf(value) as object | null;
    if (proto !== Object.prototype && proto !== null) return true;
  }
  ancestors.add(value);
  try {
    for (const key of Object.getOwnPropertyNames(value)) {
      if (!wellFormed(key)) return false;
      const d = Object.getOwnPropertyDescriptor(value, key);
      if (d && 'value' in d && !wellFormedWalk(d.value, depth + 1, ancestors)) return false;
    }
    return true;
  } finally {
    ancestors.delete(value);
  }
}

/**
 * The UTF-8 byte count of a well-formed string, without encoding it: what core's `str::len` gives,
 * and so what a base64url text's length is judged by (`enc::unb64_len`). A string's `length`
 * counts UTF-16 units, which differs for any character past U+007F (Astra 5).
 */
export function utf8Length(text: string): number {
  let n = 0;
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    if (unit < 0x80) n += 1;
    else if (unit < 0x800) n += 2;
    else if (unit >= 0xd800 && unit <= 0xdbff && isLow(text.charCodeAt(i + 1))) {
      // a surrogate pair is one code point past U+FFFF: four bytes
      n += 4;
      i++;
    } else n += 3; // the rest of the BMP; a lone surrogate (no UTF-8 at all) counts as its 3
  }
  return n;
}

const isLow = (unit: number): boolean => unit >= 0xdc00 && unit <= 0xdfff;

// WebIDL's `type` getter checks the receiver's internal slot: a real key answers, anything else
// throws, and a Proxy (even over a real key) is anything else without a single trap being run.
// `instanceof` asks the Proxy's `getPrototypeOf` trap instead, which may throw, and it passes a Proxy
// over a real key that WebCrypto then refuses with its own TypeError (laneB F6, Opus 4, Hydrogen 1).
const cryptoKeyTypeOf = (typeof CryptoKey === 'function'
  ? Object.getOwnPropertyDescriptor(CryptoKey.prototype, 'type')?.get
  : undefined) as ((this: unknown) => unknown) | undefined;

/** Whether `value` is a real `CryptoKey` (any realm): never a Proxy, and no trap is ever run. */
export function isCryptoKey(value: unknown): value is CryptoKey {
  if (typeof value !== 'object' || value === null || !cryptoKeyTypeOf) return false;
  try {
    cryptoKeyTypeOf.call(value);
    return true;
  } catch {
    return false;
  }
}

/**
 * What a handle operation needs of a `CryptoKey` argument: the half it is (`type`), the algorithm and
 * curve, the usages its job needs, and whether it may be exportable. One answer to "may this key do
 * this job", shared by `device.ts` and `keyring.ts::isPrivateKey` (D-443), so a wrong key is refused
 * before WebCrypto sees it — as `bad_key` there, never as a raw `DOMException` or a `bad_signature`
 * that blames a valid signature.
 */
export interface KeyShape {
  /** `private` for a key that holds a secret, `public` for one that is shared. */
  readonly type: KeyType;
  /** `ECDH`, `ECDSA`, `AES-GCM`, `HMAC`: what `algorithm.name` reports. */
  readonly algorithm: string;
  /** `P-256` for an EC key; absent for an algorithm with no curve. */
  readonly namedCurve?: 'P-256';
  /** Every usage the job needs; a key may carry more. */
  readonly usages: readonly KeyUsage[];
  /** `false` for a key that holds a secret (§4.10); absent accepts either, as a public key's may be. */
  readonly extractable?: boolean;
}

/** Whether `value` is a real `CryptoKey` (any realm) of exactly this shape; no trap is ever run. */
export function isKeyOfShape(value: unknown, shape: KeyShape): value is CryptoKey {
  if (!isCryptoKey(value)) return false;
  if (value.type !== shape.type) return false;
  // WebIDL getters on a real key: they read internal slots, never the caller's properties
  const algorithm = value.algorithm as { name?: string; namedCurve?: string } | undefined;
  if (algorithm?.name !== shape.algorithm) return false;
  if (shape.namedCurve !== undefined && algorithm?.namedCurve !== shape.namedCurve) return false;
  if (shape.extractable !== undefined && value.extractable !== shape.extractable) return false;
  for (const usage of shape.usages) if (!value.usages.includes(usage)) return false;
  return true;
}

/** The intrinsic length of an attached `Uint8Array` from any realm; `undefined` for anything else. */
export function attachedLength(value: unknown): number | undefined {
  if (tagOf.call(value) !== 'Uint8Array') return undefined;
  if (detachedOf) {
    const buffer = bufferOf.call(value);
    try {
      if (detachedOf.call(buffer)) return undefined;
    } catch {
      // a view of a SharedArrayBuffer, which cannot be detached
    }
  }
  const length = lengthOf.call(value) as number;
  if (length === 0) {
    // ES2024: a resizable buffer shrunk below its view leaves the view out of bounds and *not*
    // detached, and its `length` reads 0 — the same 0 a real empty view reads. One of its own
    // methods throws for the first and answers an empty array for the second, so the two are told
    // apart here: the copy `Inputs.bytes` would refuse is refused by its measure too, instead of
    // reading as a zero-length field (laneB F8, Neon nit)
    try {
      sliceOf.call(value, 0, 0);
    } catch {
      return undefined;
    }
  }
  return length;
}

/** One call's reading of its arguments, and the buffers it owns until `clear`. */
export class Inputs {
  readonly #fail: () => Error;
  readonly #owned: Uint8Array[] = [];

  constructor(fail: () => Error) {
    this.#fail = fail;
  }

  /** The module's `bad_input`, to throw. */
  fail(): Error {
    return this.#fail();
  }

  /** A primitive, well-formed string. */
  text(value: unknown): string {
    if (typeof value !== 'string' || !wellFormed(value)) throw this.#fail();
    return value;
  }

  /** A primitive boolean. */
  bool(value: unknown): boolean {
    if (typeof value !== 'boolean') throw this.#fail();
    return value;
  }

  /** A primitive number, unchanged: the caller judges its range in core's order and code. */
  number(value: unknown): number {
    if (typeof value !== 'number') throw this.#fail();
    return value;
  }

  /** The length of a byte argument, without copying it (a size can be judged before a copy). */
  measure(value: unknown): number {
    const n = attachedLength(value);
    if (n === undefined) throw this.#fail();
    return n;
  }

  /** An owned copy of a byte argument, cleared by `clear`. */
  bytes(value: unknown): Bytes {
    const n = this.measure(value);
    const out = new Uint8Array(n);
    try {
      // a typed array source is read through its internal slots, never its own properties
      out.set(value as Uint8Array);
    } catch {
      throw this.#fail();
    }
    this.#owned.push(out);
    return out;
  }

  /** A byte argument that may be absent (`undefined`): the empty bytes then. */
  optBytes(value: unknown): Bytes {
    return value === undefined ? this.own(new Uint8Array(0)) : this.bytes(value);
  }

  /** A buffer this call made (a decoded secret, a derived key), cleared by `clear` with the copies. */
  own<T extends Uint8Array>(bytes: T): T {
    this.#owned.push(bytes);
    return bytes;
  }

  /**
   * An options object's members, each read once: a plain object (prototype `Object.prototype` or
   * `null`) whose listed members are absent (`undefined`) or own data members. Other members are
   * not read.
   */
  record<K extends string>(value: unknown, keys: readonly K[]): { [key in K]: unknown } {
    return this.#guard(() => {
      if (value === null || typeof value !== 'object' || Array.isArray(value)) throw this.#fail();
      const proto = Object.getPrototypeOf(value) as object | null;
      if (proto !== Object.prototype && proto !== null) throw this.#fail();
      const out = Object.create(null) as { [key in K]: unknown };
      for (const key of keys) {
        const d = Object.getOwnPropertyDescriptor(value, key);
        if (d === undefined) continue;
        if (!('value' in d)) throw this.#fail();
        out[key] = d.value;
      }
      return out;
    });
  }

  /**
   * A JSON options object, snapshotted whole: a plain object whose own members are JSON values
   * (each as `json` takes it). A member whose value is `undefined` is absent, as an optional member
   * of a TypeScript options object is; anywhere deeper `undefined` is refused, since it is no JSON.
   */
  jsonRecord(value: unknown, negativeZero: NegativeZero = 'refuse'): Record<string, unknown> {
    return this.#guard(() => {
      if (value === null || typeof value !== 'object' || Array.isArray(value)) throw this.#fail();
      const proto = Object.getPrototypeOf(value) as object | null;
      if (proto !== Object.prototype && proto !== null) throw this.#fail();
      if (Object.getOwnPropertySymbols(value).length > 0) throw this.#fail();
      const ancestors = new Set<object>([value]);
      const out = Object.create(null) as Record<string, unknown>;
      for (const key of Object.getOwnPropertyNames(value)) {
        const d = Object.getOwnPropertyDescriptor(value, key);
        if (!d || !('value' in d) || !d.enumerable) throw this.#fail();
        if (d.value === undefined) continue;
        out[this.text(key)] = this.#json(d.value, 1, ancestors, negativeZero);
      }
      return out;
    });
  }

  /**
   * The JSON text of a whole op (or a creating op) for core: `jsonRecord`'s snapshot, except that -0
   * is kept and written as the text `-0`. Core judges only sealed and bound values (ENCRYPTION
   * §3.4), so -0 at a plain path is an op Rust and the JVM plan, and one at a sealed or bound path is
   * core's `bad_input`; `JSON.stringify` would write `0` and plan a different value (laneB F6,
   * Opus 2). Everything else JSON cannot carry is refused here as before.
   */
  opText(value: unknown): string {
    return jsonWithNegativeZero(this.jsonRecord(value, 'keep'));
  }

  /** A list's elements, each an own indexed data element read once: no hole, no accessor. */
  list(value: unknown): unknown[] {
    return this.#guard(() => {
      if (!Array.isArray(value)) throw this.#fail();
      const n = (value as unknown[]).length;
      const out: unknown[] = [];
      for (let i = 0; i < n; i++) {
        const d = Object.getOwnPropertyDescriptor(value, i);
        if (!d || !('value' in d)) throw this.#fail();
        out.push(d.value);
      }
      return out;
    });
  }

  /** A snapshot of a JSON value (see the file comment); plain data the caller can no longer reach. */
  json(value: unknown): unknown {
    return this.#guard(() => this.#json(value, 0, new Set()));
  }

  /** The JSON text of a JSON value's snapshot: exactly the value that was checked. */
  jsonText(value: unknown): string {
    return JSON.stringify(this.json(value));
  }

  /** Zero every buffer this call copied or registered. */
  clear(): void {
    for (const buffer of this.#owned) buffer.fill(0);
    this.#owned.length = 0;
  }

  #json(value: unknown, depth: number, ancestors: Set<object>, negativeZero: NegativeZero = 'refuse'): unknown {
    switch (typeof value) {
      case 'string':
        return this.text(value);
      case 'boolean':
        return value;
      case 'number':
        if (!Number.isFinite(value) || (negativeZero === 'refuse' && Object.is(value, -0))) throw this.#fail();
        return value;
      case 'object':
        if (value === null) return null;
        break;
      default:
        // undefined, a BigInt, a symbol, a function
        throw this.#fail();
    }
    const object = value as object;
    if (depth >= JSON_SAFETY_DEPTH || ancestors.has(object)) throw this.#fail();
    ancestors.add(object);
    try {
      if (Array.isArray(object)) {
        return this.list(object).map((item) => this.#json(item, depth + 1, ancestors, negativeZero));
      }
      const proto = Object.getPrototypeOf(object) as object | null;
      if (proto !== Object.prototype && proto !== null) throw this.#fail();
      if (Object.getOwnPropertySymbols(object).length > 0) throw this.#fail();
      const out = Object.create(null) as Record<string, unknown>;
      for (const key of Object.getOwnPropertyNames(object)) {
        const d = Object.getOwnPropertyDescriptor(object, key);
        if (!d || !('value' in d) || !d.enumerable) throw this.#fail();
        out[this.text(key)] = this.#json(d.value, depth + 1, ancestors, negativeZero);
      }
      return out;
    } finally {
      ancestors.delete(object);
    }
  }

  /** Run a read that may meet a Proxy: a trap that throws is this module's refusal. */
  #guard<T>(read: () => T): T {
    try {
      return read();
    } catch {
      // this scope's own refusal, or a trap's error: one answer either way
      throw this.#fail();
    }
  }
}

/** Whether a JSON snapshot refuses -0 (every argument but a whole op) or keeps it for core to judge. */
type NegativeZero = 'refuse' | 'keep';

/**
 * `JSON.stringify` of a snapshot (null-prototype objects, arrays, primitives), except that -0 is the
 * text `-0`. Members come in the same order `JSON.stringify` writes them (`Object.keys`), so every
 * other text is exactly the one it would give.
 */
function jsonWithNegativeZero(value: unknown): string {
  if (typeof value === 'number') return Object.is(value, -0) ? '-0' : JSON.stringify(value);
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(jsonWithNegativeZero).join(',')}]`;
  const members = Object.keys(value).map(
    (key) => `${JSON.stringify(key)}:${jsonWithNegativeZero((value as Record<string, unknown>)[key])}`,
  );
  return `{${members.join(',')}}`;
}

/** The page module's scope: a refusal is `SealError('bad_input')`. */
export function inputs(): Inputs {
  return new Inputs(() => new SealError('bad_input'));
}
