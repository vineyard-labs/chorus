// The envelope of ENCRYPTION.md §3.1 and its two sealer forms: a `k` envelope sealed under one key
// and a `w` envelope whose content key is wrapped once per audience (§3.5).
//
// The sealer functions here take `SealKey` handles (§4.10): a device holds keys as non-extractable
// `CryptoKey`s, so nothing in this path imports a key per call or derives a kid per held key. The
// raw-bytes forms the vectors use live in `raw.ts`, implemented on top of these.
//
// Parsing is strict and checks in core's order — version first (so a newer `$s` is
// `newer_version` whatever else the object holds), then the keys, then the nonce and ciphertext,
// then the sealer — so this module answers with the same codes as `seal_envelope_check`.

import { b64, copy, fromUtf8, unb64 } from './bytes';
import type { Bytes } from './bytes';
import { checkOpened, canonicalBytes } from './json';
import { aesOpen, aesSeal, key32, nonce12, owned, unwrapWith, wrapWith } from './crypto';
import type { SealKey } from './keys';
import { contentKey, sealKeyOf } from './keys';
import { heldKey } from './handles';
import { pad, unpad } from './pad';
import { SealError } from './errors';

export interface EnvelopeK {
  $s: 1;
  c: string;
  k: string;
  n: string;
}
export interface EnvelopeW {
  $s: 1;
  c: string;
  n: string;
  w: [string, string][];
}
export type Envelope = EnvelopeK | EnvelopeW;

const KID_LEN = 16;
const TAG_LEN = 16;
const NONCE_LEN = 12;
const KEY_LEN = 32;
const KEY_WRAP_LEN = NONCE_LEN + 32 + TAG_LEN;
const ENVELOPE_KEYS = new Set(['$s', 'c', 'k', 'n', 'w']);

export interface EnvelopeWrap {
  kid: Bytes;
  kidText: string;
  wrap: Bytes;
}

export type ParsedEnvelope =
  | { form: 'k'; nonce: Bytes; ct: Bytes; kid: Bytes }
  | { form: 'w'; nonce: Bytes; ct: Bytes; wraps: EnvelopeWrap[] };

function encodeKid(kid: Bytes): string {
  if (kid.length !== KID_LEN) throw new SealError('bad_length');
  return b64(kid);
}

/**
 * A plain JSON object's own data members, or `bad_envelope`: an array, another kind of value, an
 * object with a prototype of its own, a symbol member, or one that hides a member behind an
 * accessor is refused. Everything later reads this copy, so nothing inherited or computed is ever
 * taken for a member.
 *
 * The copy is made with `Object.create(null)`: assigning `out["__proto__"] = …` on an ordinary
 * object runs `Object.prototype`'s setter and sets the copy's *prototype* instead of making a
 * member, which would hide that member from the key checks and supply inherited members in its
 * place. On a null-prototype copy it is an ordinary own member, so `__proto__` reaches the key
 * check as the unknown key it is for core — after the version, which core reads first and which
 * decides a newer `$s` even when the object holds keys this reader does not know.
 */
function plainObject(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new SealError('bad_envelope');
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto !== Object.prototype && proto !== null) throw new SealError('bad_envelope');
  if (Object.getOwnPropertySymbols(value).length > 0) throw new SealError('bad_envelope');
  const out = Object.create(null) as Record<string, unknown>;
  // not `Object.keys`: a non-enumerable member is still a member, and one hidden from the key check
  // would be a member core cannot see. A JSON object has only enumerable data members.
  for (const key of Object.getOwnPropertyNames(value)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (!d || !('value' in d) || !d.enumerable) throw new SealError('bad_envelope');
    out[key] = d.value;
  }
  return out;
}

/** Parse a JSON value as an envelope (§3.1); throws the documented code on a refusal. */
export function parseEnvelope(value: unknown): ParsedEnvelope {
  const o = plainObject(value);
  const version = o['$s'];
  // `$s` is a JSON integer; 1 is this version, anything greater is "needs a newer Chorus",
  // anything else (0, negative, a fraction, a string) is a malformed envelope (§3.1). An integer
  // too large to be a safe integer is still an integer: `Number.isInteger` keeps 2^53 and 2^64 as
  // numbers, and core answers `newer_version` for a version past `u64` as well.
  if (typeof version !== 'number' || !Number.isInteger(version)) throw new SealError('bad_envelope');
  if (version > 1) throw new SealError('newer_version');
  if (version !== 1) throw new SealError('bad_envelope');
  for (const key of Object.keys(o)) {
    if (!ENVELOPE_KEYS.has(key)) throw new SealError('bad_envelope');
  }
  const text = (key: string): string => {
    const v = o[key];
    if (typeof v !== 'string') throw new SealError('bad_envelope');
    return v;
  };
  const nonce = unb64(text('n'));
  if (nonce.length !== NONCE_LEN) throw new SealError('bad_length');
  const ct = unb64(text('c'));
  if (ct.length < TAG_LEN) throw new SealError('bad_length');
  const hasK = Object.hasOwn(o, 'k');
  const hasW = Object.hasOwn(o, 'w');
  if (hasK && hasW) throw new SealError('bad_envelope');
  if (!hasK && !hasW) throw new SealError('bad_envelope');
  if (hasK) {
    const kid = unb64(text('k'));
    if (kid.length !== KID_LEN) throw new SealError('bad_length');
    return { form: 'k', nonce, ct, kid };
  }
  const list = o.w;
  if (!Array.isArray(list)) throw new SealError('bad_envelope');
  if (list.length === 0) throw new SealError('bad_envelope');
  const wraps: EnvelopeWrap[] = [];
  let prev: string | null = null;
  for (const item of list) {
    if (!Array.isArray(item) || item.length !== 2 || typeof item[0] !== 'string' || typeof item[1] !== 'string') {
      throw new SealError('bad_envelope');
    }
    const kidText = item[0];
    const kid = unb64(kidText);
    if (kid.length !== KID_LEN) throw new SealError('bad_length');
    // sorted by the kid's text, strictly: a duplicate or an unsorted list is refused
    if (prev !== null && prev >= kidText) throw new SealError('bad_envelope');
    prev = kidText;
    const wrap = unb64(item[1]);
    if (wrap.length !== KEY_WRAP_LEN) throw new SealError('bad_length');
    wraps.push({ kid, kidText, wrap });
  }
  return { form: 'w', nonce, ct, wraps };
}

/** What `seal_envelope_check` reports: form, key ids and, for `k`, the nonce and ciphertext length. */
export type EnvelopeCheck =
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] };

export function checkEnvelope(value: unknown): EnvelopeCheck {
  const e = parseEnvelope(value);
  if (e.form === 'k') {
    return { form: 'k', kids: [encodeKid(e.kid)], nonce: b64(e.nonce), ct_len: e.ct.length };
  }
  return { form: 'w', kids: e.wraps.map((w) => w.kidText) };
}

export interface SealInput {
  /** The key that seals it, held as a handle (§4.10). */
  key: SealKey;
  nonce: Bytes;
  ad: Bytes;
  value: unknown;
}

/** Seal a JSON value under one held key: the `k` envelope of §3.1. */
export async function seal(input: SealInput): Promise<EnvelopeK> {
  // the key is the tuple importSecret issued (B1), read before the first await
  const key = heldKey(input.key);
  // copies are what both the cipher and the serialised `n` use (F2-A2): AES-GCM captures the nonce
  // when encryption starts, so a caller that reuses its buffer while the seal is pending would
  // otherwise get an envelope naming a nonce its ciphertext was not made with
  return sealCanonical(key, copy(nonce12(input.nonce)), copy(input.ad), canonicalBytes(input.value));
}

/** Seal already validated canonical JSON bytes under a held key. */
export async function sealCanonical(key: SealKey, nonce: Bytes, ad: Bytes, value: Bytes): Promise<EnvelopeK> {
  const { kid, seal } = key;
  const ct = await aesSeal(seal, nonce, pad(value), ad);
  return { $s: 1, c: b64(ct), k: kid, n: b64(nonce) };
}

/** One audience of a `w` envelope: the key that may open it and the nonce of its wrap (§3.5). */
export interface Audience {
  readonly key: SealKey;
  readonly wrapNonce: Bytes;
}

export interface SealMultiInput {
  /**
   * The fresh 32-byte content key. `w` wraps these bytes under each audience's `wrap` handle, so
   * the sealer must hold them while it seals; draw them from the CSPRNG and drop them afterwards.
   * The value's ciphertext is sealed with a one-use `content` handle derived from them.
   */
  content: Bytes;
  nonce: Bytes;
  ad: Bytes;
  value: unknown;
  audiences: Audience[];
}

/** Seal a JSON value for several audiences: the `w` envelope of §3.5, its list sorted by kid. */
export async function sealMulti(input: SealMultiInput): Promise<EnvelopeW> {
  if (!input || typeof input !== 'object') throw new SealError('bad_input');
  // Everything this sealer reads after its first `await` is a copy taken before it (F2-A1): the list
  // of recipients, the content key, the nonce and the associated data are all the caller's objects,
  // and a caller that reuses one while the seal is pending must not change who can open the result
  // or leave every audience holding a different secret from the one that encrypted the value.
  const audiences = snapshotAudiences(input.audiences);
  const nonce = copy(nonce12(input.nonce));
  const ad = copy(input.ad);
  const secret = copy(key32(input.content));
  try {
    const plain = canonicalBytes(input.value);
    const keys = audiences.map(({ key, wrapNonce }) => ({ key: { kid: key.kid, wrap: key.wrap }, wrapNonce }));
    return await sealMultiCanonical(secret, nonce, ad, plain, keys);
  } finally {
    // the sealer's own copy of the content key is dropped once every wrap holds it
    secret.fill(0);
  }
}

/** Seal already validated canonical JSON bytes. The caller owns the input buffers. */
export async function sealMultiCanonical(
  secret: Bytes,
  nonce: Bytes,
  ad: Bytes,
  plain: Bytes,
  audiences: { key: Pick<SealKey, 'kid' | 'wrap'>; wrapNonce: Bytes }[],
): Promise<EnvelopeW> {
  if (audiences.length === 0) throw new SealError('bad_input');
  // the content key is one use, encrypt: it is not an audience key and can wrap nothing
  const content = await contentKey(secret, 'encrypt');
  const seen = new Set<string>();
  const wraps: [string, string][] = [];
  for (const { key, wrapNonce } of audiences) {
    if (seen.has(key.kid)) throw new SealError('bad_input');
    seen.add(key.kid);
    // §3.5: the envelope AD is also the context of each audience's wrap.
    const wrap = await wrapWith(key.wrap, wrapNonce, secret, 'env', `key:${key.kid}`, ad);
    wraps.push([key.kid, b64(wrap)]);
  }
  const ct = await aesSeal(content, nonce, pad(plain), ad);
  wraps.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return { $s: 1, c: b64(ct), n: b64(nonce), w: wraps };
}

/** One audience as the sealer keeps it: the issued key, and a copy of its wrap nonce. */
interface SnapshotAudience {
  readonly key: ReturnType<typeof heldKey>;
  readonly wrapNonce: Bytes;
}

/**
 * The audience list read once, before the seal awaits: at least one audience, no key twice (core's
 * `cipher::seal_w` refuses both), and each wrap nonce copied.
 */
function snapshotAudiences(value: unknown): SnapshotAudience[] {
  if (!Array.isArray(value) || value.length === 0) throw new SealError('bad_input');
  const out: SnapshotAudience[] = [];
  const seen = new Set<string>();
  // an index loop: the array is read here, not after an await
  for (let i = 0; i < value.length; i++) {
    const audience = value[i] as Audience | undefined;
    const key = heldKey(audience?.key);
    if (seen.has(key.kid)) throw new SealError('bad_input');
    seen.add(key.kid);
    out.push({ key, wrapNonce: copy(nonce12(audience?.wrapNonce as Bytes)) });
  }
  return out;
}

export interface OpenInput {
  envelope: unknown;
  /** The keys the reader holds, as handles: looked up by `kid`, never derived at open time. */
  keys: SealKey[];
  ad: Bytes;
}

/** Open an envelope with any held key: the value itself; `no_key`/`open_failed` otherwise. */
export async function open(input: OpenInput): Promise<unknown> {
  const env = parseEnvelope(input.envelope);
  if (!Array.isArray(input.keys)) throw new SealError('bad_input');
  // every key given must be a held key as it was issued, not only the one the envelope names
  const keys = Array.from(input.keys, heldKey);
  return openParsed(env, keys, input.ad);
}

/** Open an envelope already parsed into owned bytes. */
export async function openParsed(env: ParsedEnvelope, keys: SealKey[], ad: Bytes): Promise<unknown> {
  if (env.form === 'k') {
    const kid = encodeKid(env.kid);
    const key = keys.find((k) => k.kid === kid);
    if (!key) throw new SealError('no_key');
    return decodeValue(await aesOpen(key.seal, env.nonce, env.ct, ad));
  }

  // §3.5: the first wrap under a key we hold that opens decides; a failed one is skipped
  const held = keys.map(({ kid, wrap }) => ({ kid, wrap }));
  const context = owned(ad);
  let anyNamed = false;
  for (const wrap of env.wraps) {
    const candidates = held.filter((k) => k.kid === wrap.kidText);
    if (candidates.length === 0) continue;
    anyNamed = true;
    for (const key of candidates) {
      let secret: Bytes;
      try {
        secret = await unwrapWith(key.wrap, wrap.wrap, 'env', `key:${wrap.kidText}`, context);
      } catch (e) {
        if (e instanceof SealError && e.code === 'open_failed') continue;
        throw e;
      }
      // a wrap that opens but does not carry a 32-byte content key is skipped, as core does
      if (secret.length !== KEY_LEN) continue;
      // the opener needs the content key's seal key only: one HKDF and one import, not a whole handle
      const content = await sealKeyOf(secret);
      return decodeValue(await aesOpen(content, env.nonce, env.ct, context));
    }
  }
  throw new SealError(anyNamed ? 'open_failed' : 'no_key');
}

function decodeValue(padded: Bytes): unknown {
  const text = fromUtf8(unpad(padded));
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new SealError('bad_input');
  }
  // §3.4's nesting limit and the text and number rules of core's parser: a reader must not accept a
  // value no compliant writer could have sealed and core's opener refuses
  checkOpened(value);
  return value;
}
