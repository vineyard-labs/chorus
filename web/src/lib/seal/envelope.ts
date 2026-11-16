// The envelope of ENCRYPTION.md §3.1 and its two sealer forms: a `k` envelope sealed under one key
// and a `w` envelope whose content key is wrapped once per audience (§3.5).
//
// Parsing is strict and checks in core's order — version first (so a newer `$s` is
// `newer_version` whatever else the object holds), then the keys, then the nonce and ciphertext,
// then the sealer — so this module answers with the same codes as `seal_envelope_check`.

import { b64, fromUtf8, unb64 } from './bytes';
import type { Bytes } from './bytes';
import { canonicalBytes } from './json';
import { aesSeal, aesOpen, hkdf, key32, kidSecret, nonce12, unwrapSecret, wrapSecret } from './crypto';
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
 * object with a prototype of its own, or one that hides a member behind an accessor is refused.
 * Everything later reads this copy, so nothing inherited or computed is ever taken for a member.
 */
function plainObject(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new SealError('bad_envelope');
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto !== Object.prototype && proto !== null) throw new SealError('bad_envelope');
  const out: Record<string, unknown> = {};
  for (const key of Object.keys(value as object)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (!d || !('value' in d)) throw new SealError('bad_envelope');
    out[key] = d.value;
  }
  return out;
}

/** Parse a JSON value as an envelope (§3.1); throws the documented code on a refusal. */
export function parseEnvelope(value: unknown): ParsedEnvelope {
  const o = plainObject(value);
  const version = o['$s'];
  // `$s` is a JSON integer; 1 is this version, anything greater is "needs a newer Chorus",
  // anything else (0, negative, a fraction, a string) is a malformed envelope (§3.1).
  if (typeof version !== 'number' || !Number.isSafeInteger(version)) throw new SealError('bad_envelope');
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

export interface SealKInput {
  key: string;
  nonce: string;
  ad: string;
  value: unknown;
}

/** Seal a JSON value under one key: the `k` envelope of §3.1. */
export async function sealK(input: SealKInput): Promise<EnvelopeK> {
  const key = key32(unb64(input.key));
  const nonce = nonce12(unb64(input.nonce));
  const ad = unb64(input.ad);
  const plain = pad(canonicalBytes(input.value));
  const ct = await aesSeal(await hkdf(key, 'chorus/v1/seal'), nonce, plain, ad);
  return { $s: 1, c: b64(ct), k: await kidSecret(key), n: b64(nonce) };
}

export interface Audience {
  key: string;
  wrap_nonce: string;
}

export interface SealWInput {
  content_key: string;
  nonce: string;
  ad: string;
  value: unknown;
  audiences: Audience[];
}

/** Seal a JSON value for several audiences: the `w` envelope of §3.5, its list sorted by kid. */
export async function sealW(input: SealWInput): Promise<EnvelopeW> {
  const contentKey = key32(unb64(input.content_key));
  const nonce = nonce12(unb64(input.nonce));
  const ad = unb64(input.ad);
  const plain = pad(canonicalBytes(input.value));
  // §3.5: at least one audience, and no key twice (core's `cipher::seal_w` refuses both)
  if (!Array.isArray(input.audiences) || input.audiences.length === 0) throw new SealError('bad_input');
  const ct = await aesSeal(await hkdf(contentKey, 'chorus/v1/seal'), nonce, plain, ad);
  const wraps: { kid: string; wrap: Bytes }[] = [];
  const seen = new Set<string>();
  for (const audience of input.audiences) {
    const key = key32(unb64(audience.key));
    const wrapNonce = nonce12(unb64(audience.wrap_nonce));
    const kid = await kidSecret(key);
    if (seen.has(kid)) throw new SealError('bad_input');
    seen.add(kid);
    // §3.5: `what = env`, `to = key:<audience kid>`, the envelope's associated data as context
    wraps.push({ kid, wrap: await wrapSecret(key, wrapNonce, contentKey, 'env', `key:${kid}`, ad) });
  }
  wraps.sort((a, b) => (a.kid < b.kid ? -1 : a.kid > b.kid ? 1 : 0));
  return { $s: 1, c: b64(ct), n: b64(nonce), w: wraps.map((w) => [w.kid, b64(w.wrap)]) };
}

export interface OpenInput {
  envelope: unknown;
  keys: string[];
  ad: string;
}

/** Open an envelope with any held key: the value itself; `no_key`/`open_failed` otherwise. */
export async function openEnvelope(input: OpenInput): Promise<unknown> {
  const env = parseEnvelope(input.envelope);
  const ad = unb64(input.ad);
  if (!Array.isArray(input.keys)) throw new SealError('bad_input');
  const held = input.keys.map((k) => key32(unb64(k)));
  const heldKids = await Promise.all(held.map(kidSecret));
  const named = (kid: string): number[] => {
    const at: number[] = [];
    heldKids.forEach((h, i) => {
      if (h === kid) at.push(i);
    });
    return at;
  };

  if (env.form === 'k') {
    const kid = encodeKid(env.kid);
    const at = named(kid);
    if (at.length === 0) throw new SealError('no_key');
    const plain = await aesOpen(await hkdf(held[at[0]], 'chorus/v1/seal'), env.nonce, env.ct, ad);
    return decodeValue(plain);
  }

  let anyNamed = false;
  let opened: Bytes | null = null;
  for (const wrap of env.wraps) {
    const at = named(wrap.kidText);
    if (at.length === 0) continue;
    anyNamed = true;
    // §3.5: the first wrap under a key we hold that opens decides; a failed one is skipped
    for (const index of at) {
      try {
        const secret = await unwrapSecret(held[index], wrap.wrap, 'env', `key:${wrap.kidText}`, ad);
        // a wrap that opens but does not carry a 32-byte content key is skipped, as core does
        if (secret.length !== KEY_LEN) continue;
        opened = secret;
        break;
      } catch (e) {
        if (!(e instanceof SealError) || e.code !== 'open_failed') throw e;
      }
    }
    if (opened) break;
  }
  if (!opened) throw new SealError(anyNamed ? 'open_failed' : 'no_key');
  const plain = await aesOpen(await hkdf(opened, 'chorus/v1/seal'), env.nonce, env.ct, ad);
  return decodeValue(plain);
}

function decodeValue(padded: Bytes): unknown {
  const text = fromUtf8(unpad(padded));
  try {
    return JSON.parse(text);
  } catch {
    throw new SealError('bad_input');
  }
}
