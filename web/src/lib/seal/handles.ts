// A held symmetric key as ENCRYPTION.md §4.10 keeps one: the purpose it was derived for, and — in a
// place only this module can reach — the non-extractable `CryptoKey` itself.
//
// The purpose is not a field a caller can set: a handle is an object this module made, its key lives
// in the module-private `WeakMap` below, and every operation asks for the key through that map. So
// `{ purpose: 'seal', key: wrapHandle.key }` — which is what re-tagging a wrap handle as a seal one
// looked like before — is not a handle at all: it has no key the map knows, and it is refused. The
// same is true of a structured clone of a handle: the clone is another object, so it must be
// rebuilt through `adoptHandle` (which is what the keyring does on every read, §4.10).
//
// Two AES-256-GCM handles from the same secret — `seal` (HKDF "chorus/v1/seal") and `wrap`
// ("chorus/v1/wrap") — have the same type, algorithm and usages, so nothing but this provenance
// tells them apart. A swap would write a `k` envelope under the wrong HKDF label, which no compliant
// reader can open.

import type { Bytes } from './bytes';
import { checkKeyShape, isKeyOfShape } from './boundary';
import type { KeyShape } from './boundary';
import { SealError } from './errors';

/** What a held symmetric key is for (§4.10). No handle is usable for another purpose. */
export type KeyPurpose = 'seal' | 'wrap' | 'content';

declare const handleBrand: unique symbol;

/**
 * A handle of one purpose. The brand is a unique symbol no other module can name, so a
 * `SealHandle` cannot be built by hand in TypeScript either; `purpose` is there to read.
 */
export interface PurposeHandle<P extends KeyPurpose> {
  readonly purpose: P;
  readonly [handleBrand]: P;
}

/** `HKDF(S, "chorus/v1/seal")`: a `k` envelope's ciphertext, and a `w` envelope's content key. */
export type SealHandle = PurposeHandle<'seal'>;
/** `HKDF(S, "chorus/v1/wrap")`: the wraps a key appears in. */
export type WrapHandle = PurposeHandle<'wrap'>;
/** A `w` envelope's fresh content key, or a file body key: one use, encrypt or decrypt. */
export type ContentHandle = PurposeHandle<'content'>;
/** Any of the three, where a reader must accept one of several purposes. */
export type AnyHandle = SealHandle | WrapHandle | ContentHandle;

/** The keys behind the handles this module made; nothing else is ever in here. */
const KEYS = new WeakMap<object, Readonly<{ purpose: KeyPurpose; key: CryptoKey }>>();

/** The one token `Handle` accepts: a class instance exposes its constructor, not this symbol. */
const TOKEN = Symbol('chorus key handle');

class Handle {
  readonly purpose: KeyPurpose;

  constructor(token: symbol, purpose: KeyPurpose, key: CryptoKey) {
    // a caller can reach this class through `handle.constructor`; without the module's token the
    // object is not a handle, and nothing is registered for it
    if (token !== TOKEN) throw new TypeError('a key handle is made by its module');
    this.purpose = purpose;
    KEYS.set(this, Object.freeze({ purpose, key }));
    Object.freeze(this);
  }
}

// the instance is frozen above; the prototype is frozen too, so a handle's class cannot be extended
// or patched to observe or replace anything
Object.freeze(Handle.prototype);

/**
 * The `CryptoKey` of a handle, or `undefined` for anything this module did not make.
 *
 * Internal: §4.10's store keeps the key (a handle would lose its provenance in a structured clone,
 * so a record holds the key and the purpose and a read rebuilds the handle). `./index` does not
 * export this, and `sources.test.ts` fails if that ever changes; app code has no reason to hold a
 * bare key, and every operation here takes a handle instead.
 */
export function keyOf(handle: unknown): CryptoKey | undefined {
  if (typeof handle !== 'object' || handle === null) return undefined;
  return KEYS.get(handle)?.key;
}

/** Whether `value` is a handle this module made, for `purpose`. */
export function isHandleOf(value: unknown, purpose: KeyPurpose): boolean {
  if (typeof value !== 'object' || value === null) return false;
  return KEYS.get(value)?.purpose === purpose;
}

function aesShape(usages: readonly KeyUsage[]): KeyShape {
  return { type: 'secret', algorithm: 'AES-GCM', length: 256, usages, extractable: false };
}

/** Whether `value` is a non-extractable AES-256-GCM key usable for all of `usages`. */
export function isAesKey(value: unknown, usages: readonly KeyUsage[] = []): value is CryptoKey {
  return isKeyOfShape(value, aesShape(usages));
}

/**
 * The one way a handle is made from bytes: 32 of them, imported non-extractable for `usages`.
 * Anything else is `bad_length`, as core's api refuses a key that is not 32 bytes.
 */
export async function aesHandle<P extends KeyPurpose>(
  purpose: P,
  raw: Bytes,
  usages: KeyUsage[],
): Promise<PurposeHandle<P>> {
  if (raw.length !== 32) throw new SealError('bad_length');
  const key = await crypto.subtle.importKey('raw', raw, 'AES-GCM', false, usages);
  return handle(purpose, key);
}

/**
 * A handle rebuilt from a stored record (§4.10), where only the key and the purpose were kept: the
 * key must already be a non-extractable AES-256-GCM key with every usage the purpose needs.
 * `bad_length` for a key of another size, `bad_key` for one that is exportable or misses a usage.
 */
export function adoptHandle<P extends KeyPurpose>(purpose: P, key: unknown, usages: readonly KeyUsage[]): PurposeHandle<P> {
  const checked = checkKeyShape(key, aesShape(usages));
  if (checked === 'bad_length') throw new SealError('bad_length');
  if (checked !== 'ok') throw new SealError('bad_key');
  return handle(purpose, key as CryptoKey);
}

function handle<P extends KeyPurpose>(purpose: P, key: CryptoKey): PurposeHandle<P> {
  return new Handle(TOKEN, purpose, key) as unknown as PurposeHandle<P>;
}

/** A held key's three parts as they were issued together: `keys.ts`'s `SealKey`. */
export interface HeldParts {
  readonly kid: string;
  readonly seal: SealHandle;
  readonly wrap: WrapHandle;
}

/**
 * Held keys grouped by kid, each key's `kid` read once, same-kid candidates kept in the order they
 * were given. A wrap list is read against this index, so W named wraps cost W lookups rather than
 * W × H comparisons before any tag is checked (laneB E1 Astra B1). Internal to the seal modules.
 */
export function indexByKid<T extends { readonly kid: string }>(keys: readonly T[]): Map<string, T[]> {
  const byKid = new Map<string, T[]>();
  for (const key of keys) {
    const kid = key.kid;
    const same = byKid.get(kid);
    if (same) same.push(key);
    else byKid.set(kid, [key]);
  }
  return byKid;
}

/**
 * The held keys this module issued. A handle proves its purpose, not which secret it came from: two
 * `seal` handles of different secrets look alike. So the tuple is what is registered: a `{ kid,
 * seal, wrap }` made from one secret (`importSecret`) or from one validated stored record (the
 * keyring's reader), frozen, so its parts cannot change afterwards. `{ ...a, seal: b.seal }` is
 * another object and is not a held key (it would seal under B's key an envelope labelled A).
 */
const HELD = new WeakSet<object>();

/** Register `{ kid, seal, wrap }` as one held key. Internal: only the two issuers call it. */
export function issueHeld(kid: string, seal: SealHandle, wrap: WrapHandle): HeldParts {
  if (typeof kid !== 'string' || kid.length !== 22) throw new SealError('bad_key');
  if (!isHandleOf(seal, 'seal') || !isHandleOf(wrap, 'wrap')) throw new SealError('bad_key');
  const held: HeldParts = Object.freeze({ kid, seal, wrap });
  HELD.add(held);
  return held;
}

/** Whether `value` is a held key this module issued (frozen, so unchanged since). */
export function isHeld(value: unknown): value is HeldParts {
  return typeof value === 'object' && value !== null && HELD.has(value);
}

/** `value` as a held key, or `bad_key`: every public use of a `SealKey` goes through this. */
export function heldKey(value: unknown): HeldParts {
  if (!isHeld(value)) throw new SealError('bad_key');
  return value;
}
