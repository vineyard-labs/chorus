// The envelope of ENCRYPTION.md §3.1 and its two sealer forms: a `k` envelope sealed under one key
// and a `w` envelope whose content key is wrapped once per audience (§3.5).
//
// The sealer functions here take `SealKey` handles (§4.10): a device holds keys as non-extractable
// `CryptoKey`s, so nothing in this path imports a key per call or derives a kid per held key. The
// raw-bytes forms the vectors use live in `raw.ts`, implemented on top of these.
//
// Parsing is strict and checks in core's order — version first (so a newer `$s` is
// `newer_version` whatever else the object holds), then the keys, then the nonce and ciphertext,
// then the sealer — so this module answers with the same codes as `seal_envelope_check`. The text
// forms (`parseEnvelopeText`, `checkEnvelopeText`) also read the JSON text as core's parser does;
// the parsed forms cannot see what a text lost before it was parsed (laneB F7, Opus 1).

import { b64, clearBytes, fromUtf8, unb64, unb64Len } from './bytes';
import { inputs, wellFormed, wellFormedDeep } from './boundary';
import type { Inputs } from './boundary';
import type { Bytes } from './bytes';
import { canonicalBytes, compareText } from './json';
import { jsonArrayCopy, jsonElements } from './elements';
import { parseOpenedJson, serdeJson, SERDE_DEPTH } from './opened-json';
import { aesOpen, aesSeal, key32, nonce12, unwrapWith, wrapWith } from './crypto';
import type { SealKey } from './keys';
import { contentKey, sealKeyOf } from './keys';
import { heldKey, indexByKid } from './handles';
import type { HeldParts } from './handles';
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
 *
 * A lone surrogate anywhere in the value (a member name, a field, a wrap pair) is `bad_input`:
 * core parses the envelope's JSON text first and refuses it there (laneB F6, Opus 1). The walk is
 * of the copy this function made, with each member's name checked as it is copied, so a Proxy that
 * answers differently on a second read cannot show the walk a well-formed string and the copy a
 * lone surrogate (laneB F7, Opus nit 3). The wrap list and each pair in it are copied here too
 * (`jsonArrayCopy`), so the walk below and the parser read one copy, never the caller's arrays twice
 * (laneB F8, Neon 4).
 */
function plainObject(value: unknown): Record<string, unknown> {
  // a value that is no object is refused for its shape, after the walk a string's own characters
  // need: core refuses a lone surrogate in the text before it sees the value is no envelope
  if (typeof value !== 'object' || value === null) {
    if (typeof value === 'string' && !wellFormed(value)) throw new SealError('bad_input');
    throw new SealError('bad_envelope');
  }
  if (Array.isArray(value)) {
    if (!wellFormedDeep(value)) throw new SealError('bad_input');
    throw new SealError('bad_envelope');
  }
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto !== Object.prototype && proto !== null) throw new SealError('bad_envelope');
  if (Object.getOwnPropertySymbols(value).length > 0) throw new SealError('bad_envelope');
  const out = Object.create(null) as Record<string, unknown>;
  // not `Object.keys`: a non-enumerable member is still a member, and one hidden from the key check
  // would be a member core cannot see. A JSON object has only enumerable data members.
  for (const key of Object.getOwnPropertyNames(value)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (!d || !('value' in d) || !d.enumerable) throw new SealError('bad_envelope');
    if (!wellFormed(key)) throw new SealError('bad_input');
    out[key] = d.value;
  }
  // the wrap list is the one member the walk and the parser both read: copy it and its pairs once,
  // here, judging each string as it is copied, so `parseEnvelopeValue` never reads `o.w` or a pair
  // again (laneB F8, Neon 4)
  if (Array.isArray(out['w'])) out['w'] = jsonArrayCopy(out['w'], () => new SealError('bad_input'));
  if (!wellFormedDeep(out)) throw new SealError('bad_input');
  return out;
}

/**
 * Parse a JSON value as an envelope (§3.1); throws the documented code on a refusal. Every reflective
 * read of the value (its prototype, keys, members, the wrap list) is inside: a Proxy trap that throws,
 * or a revoked Proxy, is `bad_envelope`, never its own error (laneB F6, Opus 4, Hydrogen 1).
 *
 * A value already parsed cannot show what core's reader refuses in the text before parsing: a
 * duplicate member, a number past a double, or nesting past serde's limit. `parseEnvelopeText` takes
 * the text and does see them (laneB F7, Opus 1).
 */
export function parseEnvelope(value: unknown): ParsedEnvelope {
  try {
    return parseEnvelopeValue(value);
  } catch (e) {
    if (e instanceof SealError) throw e;
    throw new SealError('bad_envelope');
  }
}

/**
 * Parse an envelope from its JSON text, as core's `seal_envelope_check` reads it: `serde_json`
 * first, so a lone surrogate anywhere in the text (a duplicate member's overwritten value included),
 * a number outside a double's range and nesting past serde's limit are `bad_input` before the
 * version, a length or an alphabet is judged (laneB F7, Opus 1).
 */
export function parseEnvelopeText(source: string): ParsedEnvelope {
  const text = inputs().text(source);
  let value: unknown;
  try {
    value = serdeJson(text, SERDE_DEPTH);
  } catch {
    throw new SealError('bad_input');
  }
  return parseEnvelope(value);
}

function parseEnvelopeValue(value: unknown): ParsedEnvelope {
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
  // fixed-length fields are judged by their text's length before their alphabet, as core's
  // `unb64_arr` does (lbf4 H1)
  const nonce = unb64Len(text('n'), NONCE_LEN);
  const ct = unb64(text('c'));
  if (ct.length < TAG_LEN) throw new SealError('bad_length');
  const hasK = Object.hasOwn(o, 'k');
  const hasW = Object.hasOwn(o, 'w');
  if (hasK && hasW) throw new SealError('bad_envelope');
  if (!hasK && !hasW) throw new SealError('bad_envelope');
  if (hasK) {
    const kid = unb64Len(text('k'), KID_LEN);
    return { form: 'k', nonce, ct, kid };
  }
  // the list and each pair as JSON text carries them: own indexed data, never their iteration
  const list = jsonElements(o.w);
  if (!list) throw new SealError('bad_envelope');
  if (list.length === 0) throw new SealError('bad_envelope');
  const wraps: EnvelopeWrap[] = [];
  let prev: string | null = null;
  for (let i = 0; i < list.length; i++) {
    const item = jsonElements(list[i]);
    if (!item || item.length !== 2) throw new SealError('bad_envelope');
    const kidText: unknown = item[0];
    const wrapText: unknown = item[1];
    if (typeof kidText !== 'string' || typeof wrapText !== 'string') throw new SealError('bad_envelope');
    // the pair's strings were judged as `plainObject` copied them: nothing here reads the caller's
    // pair, whose second answer could turn a lone surrogate into a length or alphabet code
    const kid = unb64Len(kidText, KID_LEN);
    // sorted by the kid's text, strictly: a duplicate or an unsorted list is refused
    if (prev !== null && prev >= kidText) throw new SealError('bad_envelope');
    prev = kidText;
    const wrap = unb64Len(wrapText, KEY_WRAP_LEN);
    wraps.push({ kid, kidText, wrap });
  }
  return { form: 'w', nonce, ct, wraps };
}

/** The validated envelope as plain JSON data, independent of the object it came from. */
export function snapshotEnvelope(value: unknown): Envelope {
  const parsed = parseEnvelope(value);
  const body = { $s: 1 as const, c: b64(parsed.ct), n: b64(parsed.nonce) };
  if (parsed.form === 'k') return { ...body, k: b64(parsed.kid) };
  return { ...body, w: parsed.wraps.map(({ kidText, wrap }): [string, string] => [kidText, b64(wrap)]) };
}

/** What `seal_envelope_check` reports: form, key ids and, for `k`, the nonce and ciphertext length. */
export type EnvelopeCheck =
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] };

export function checkEnvelope(value: unknown): EnvelopeCheck {
  return checkParsed(parseEnvelope(value));
}

/** `seal_envelope_check` for an envelope's JSON text: the form core's own reader takes. */
export function checkEnvelopeText(source: string): EnvelopeCheck {
  return checkParsed(parseEnvelopeText(source));
}

function checkParsed(e: ParsedEnvelope): EnvelopeCheck {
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
  // every argument is read through the boundary before the first await (laneB F5): the key is the
  // tuple importSecret issued (B1), and the nonce and AD are this call's copies, which both the
  // cipher and the serialised `n` use (F2-A2) and which are cleared once the envelope is written
  const i = inputs();
  try {
    const o = i.record(input, ['key', 'nonce', 'ad', 'value']);
    const key = heldKey(o.key);
    const nonce = nonce12(i.bytes(o.nonce));
    const ad = i.bytes(o.ad);
    const plain = i.own(canonicalBytes(i.json(o.value)));
    return await sealOwned(key, nonce, ad, plain);
  } finally {
    i.clear();
  }
}

/** Seal canonical JSON bytes this module owns under an issued key; the padded copy is cleared. */
async function sealOwned(key: HeldParts, nonce: Bytes, ad: Bytes, value: Bytes): Promise<EnvelopeK> {
  const plain = pad(value);
  try {
    const ct = await aesSeal(key.seal, nonce, plain, ad);
    return { $s: 1, c: b64(ct), k: key.kid, n: b64(nonce) };
  } finally {
    plain.fill(0);
  }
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
  const i = inputs();
  try {
    const o = i.record(input, ['content', 'nonce', 'ad', 'value', 'audiences']);
    // the audiences first, as before: the list, each issued key and each wrap nonce (F2-A1)
    const audiences = snapshotAudiences(i, o.audiences);
    const nonce = nonce12(i.bytes(o.nonce));
    const ad = i.bytes(o.ad);
    // the content key is a secret: copied inside this `try`, so any refusal after it clears it
    const secret = key32(i.bytes(o.content));
    const plain = i.own(canonicalBytes(i.json(o.value)));
    return await sealMultiOwned(secret, nonce, ad, plain, audiences);
  } finally {
    i.clear();
  }
}

/** One audience as the sealer keeps it: the issued key, and the call's copy of its wrap nonce. */
interface OwnedAudience {
  readonly key: HeldParts;
  readonly wrapNonce: Bytes;
}

/**
 * The audience list read once, before the seal awaits: at least one audience, each an issued key
 * (`bad_key`), no key twice (core's `cipher::seal_w` refuses both), and each wrap nonce copied into
 * the call's scope.
 */
function snapshotAudiences(i: Inputs, value: unknown): OwnedAudience[] {
  const list = i.list(value);
  if (list.length === 0) throw new SealError('bad_input');
  const out: OwnedAudience[] = [];
  const seen = new Set<string>();
  for (const item of list) {
    const audience = i.record(item, ['key', 'wrapNonce']);
    const key = heldKey(audience.key);
    if (seen.has(key.kid)) throw new SealError('bad_input');
    seen.add(key.kid);
    out.push({ key, wrapNonce: nonce12(i.bytes(audience.wrapNonce)) });
  }
  return out;
}

/**
 * Seal canonical JSON bytes this module owns for audiences it checked: not exported, so every
 * caller has been through the boundary and every key is an issued tuple (Astra 4).
 */
async function sealMultiOwned(
  secret: Bytes, nonce: Bytes, ad: Bytes, plain: Bytes, audiences: OwnedAudience[],
): Promise<EnvelopeW> {
  const padded = pad(plain);
  try {
    // the content key is one use, encrypt: it is not an audience key and can wrap nothing
    const content = await contentKey(secret, 'encrypt');
    // §4.9: the list is written sorted by kid text, and the nonces supplied are assigned to the
    // entries in that sorted order — sort the keys first, then pair them with the nonce sequence as
    // given, so the assignment does not depend on the order the caller listed the keys in.
    const sorted = [...audiences].sort((a, b) => compareText(a.key.kid, b.key.kid));
    const nonces = audiences.map((a) => a.wrapNonce);
    const wraps: [string, string][] = [];
    for (let i = 0; i < sorted.length; i++) {
      const { key } = sorted[i];
      // §3.5: the envelope AD is also the context of each audience's wrap.
      const wrap = await wrapWith(key.wrap, nonces[i], secret, 'env', `key:${key.kid}`, ad);
      wraps.push([key.kid, b64(wrap)]);
    }
    const ct = await aesSeal(content, nonce, padded, ad);
    return { $s: 1, c: b64(ct), n: b64(nonce), w: wraps };
  } finally {
    padded.fill(0);
  }
}

export interface OpenInput {
  envelope: unknown;
  /** The keys the reader holds, as handles: looked up by `kid`, never derived at open time. */
  keys: SealKey[];
  ad: Bytes;
}

/** Open an envelope with any held key: the value itself; `no_key`/`open_failed` otherwise. */
export async function open(input: OpenInput): Promise<unknown> {
  const i = inputs();
  try {
    const o = i.record(input, ['envelope', 'keys', 'ad']);
    // the envelope first (core reads it first), into bytes this call owns
    const env = parseEnvelope(o.envelope);
    // every key given must be a held key as it was issued, not only the one the envelope names
    const keys = i.list(o.keys).map(heldKey);
    const ad = i.bytes(o.ad);
    return await openOwned(env, keys, ad);
  } finally {
    i.clear();
  }
}

/**
 * Open a parsed envelope with issued keys, on an AD this module owns. Not exported: the AD snapshot
 * lane E took at this boundary (`owned(ad)`, Astra 2) is now `open`'s, and the keys are checked
 * there (Astra 4).
 */
async function openOwned(env: ParsedEnvelope, keys: HeldParts[], ad: Bytes): Promise<unknown> {
  if (env.form === 'w') return openWrapped(env, keys, ad);
  const kid = encodeKid(env.kid);
  const key = keys.find((k) => k.kid === kid);
  if (!key) throw new SealError('no_key');
  return decodeValue(await aesOpen(key.seal, env.nonce, env.ct, ad));
}

/** Open a `w` envelope against an index of the held keys built once (laneB E1 Astra B1). */
async function openWrapped(env: Extract<ParsedEnvelope, { form: 'w' }>, keys: HeldParts[], ad: Bytes): Promise<unknown> {
  // §3.5: the first wrap under a key we hold that opens decides; a failed one is skipped
  const byKid = indexByKid(keys);
  let anyNamed = false;
  for (const wrap of env.wraps) {
    const candidates = byKid.get(wrap.kidText) ?? [];
    if (candidates.length === 0) continue;
    anyNamed = true;
    for (const key of candidates) {
      let secret: Bytes;
      try {
        secret = await unwrapWith(key.wrap, wrap.wrap, 'env', `key:${wrap.kidText}`, ad);
      } catch (e) {
        if (e instanceof SealError && e.code === 'open_failed') continue;
        throw e;
      }
      try {
        // a wrap that opens but does not carry a 32-byte content key is skipped, as core does
        if (secret.length !== KEY_LEN) continue;
        // the opener needs the content key's seal key only: one HKDF and one import, not a whole handle
        const content = await sealKeyOf(secret);
        return decodeValue(await aesOpen(content, env.nonce, env.ct, ad));
      } finally {
        secret.fill(0);
      }
    }
  }
  throw new SealError(anyNamed ? 'open_failed' : 'no_key');
}

function decodeValue(padded: Bytes): unknown {
  let plain: Bytes | undefined;
  try {
    plain = unpad(padded);
    try {
      return parseOpenedJson(fromUtf8(plain));
    } catch {
      throw new SealError('bad_input');
    }
  } finally {
    clearBytes(padded, plain);
  }
}
