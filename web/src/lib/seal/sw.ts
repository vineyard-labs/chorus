// The service worker's half of content sealing: just enough to open a pushed copy of a record.
//
// A service worker cannot load or instantiate the wasm core, so this file is plain TypeScript
// with its own base64url, canonical JSON for bound values, padding check and envelope parse. It
// shares a few byte helpers, the JSON array reader, the plaintext parser and the IndexedDB reader. It stays small
// because it ships inside the worker. Its job: build the associated data of §3.3, parse an envelope (§3.1), open a
// `k` envelope under the key it holds, and open a `w` envelope by unwrapping the content key under
// one of the audience keys it holds (or, for a sync replay, unwrap that one level alone).
//
// The `fixtures.test.ts` run holds every `ad_*`, `envelope_check_*`, `envelope_open_*`,
// `multi_envelope_open_*` and `wrap_unwrap_*` vector to this file as well as to the main one.

import { checkKeyShape, Inputs, utf8Length, wellFormed, wellFormedDeep } from './boundary';
import type { KeyShape } from './boundary';
import { clearBytes } from './bytes';
import { jsonArrayCopy, jsonElements } from './elements';
import { isReadKey } from './keyring-read';
import { LONE_SURROGATE, parseOpenedJson, serdeJson, SERDE_DEPTH } from './opened-json';

export const SW_CODES = [
  'bad_base64',
  'bad_input',
  'bad_length',
  'bad_key',
  'bad_padding',
  'bad_envelope',
  'newer_version',
  'no_key',
  'open_failed',
  'bad_point',
  'too_long',
] as const;

export class SwError extends Error {
  readonly code: (typeof SW_CODES)[number];

  constructor(code: (typeof SW_CODES)[number]) {
    super(code);
    this.name = 'SwError';
    this.code = code;
  }
}

/** A byte string backed by a plain ArrayBuffer: what WebCrypto's BufferSource accepts. */
type Bytes = Uint8Array<ArrayBuffer>;

const ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
const VALUES = new Map<string, number>([...ALPHABET].map((c, i) => [c, i]));
const encoder = new TextEncoder();
// a leading byte order mark stays in the text (Rust's `String::from_utf8` keeps it), so JSON text
// that starts with one is refused here as core refuses it
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

function utf8(text: string): Bytes {
  return encoder.encode(text);
}

function b64url(bytes: Bytes): string {
  let out = '';
  let i = 0;
  for (; i + 3 <= bytes.length; i += 3) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2];
    out += ALPHABET[(n >> 18) & 63] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63] + ALPHABET[n & 63];
  }
  const rest = bytes.length - i;
  if (rest === 1) out += ALPHABET[(bytes[i] >> 2) & 63] + ALPHABET[(bytes[i] << 4) & 63];
  else if (rest === 2) {
    const n = (bytes[i] << 16) | (bytes[i + 1] << 8);
    out += ALPHABET[(n >> 18) & 63] + ALPHABET[(n >> 12) & 63] + ALPHABET[(n >> 6) & 63];
  }
  return out;
}

function unb64url(text: string): Bytes {
  // a non-string is no text: `(123).length` would decode as empty bytes (lbf4 H5)
  if (typeof text !== 'string') throw new SwError('bad_input');
  // checked whole before anything is written, so a refusal leaves no decoded bytes behind
  const n = text.length;
  if (n % 4 === 1) throw new SwError('bad_base64');
  let last = 0;
  for (let i = 0; i < n; i++) {
    const v = VALUES.get(text[i]);
    if (v === undefined) throw new SwError('bad_base64');
    last = v;
  }
  if ((last & ((1 << ((n * 6) % 8)) - 1)) !== 0) throw new SwError('bad_base64');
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

/**
 * [`unb64url`] for a field of a fixed byte length, in core's order (`enc::unb64_len`): an impossible
 * text length is `bad_base64`, then a text length that decodes to another byte count is
 * `bad_length`, and only then the alphabet (lbf4 H1).
 */
function unb64urlLen(text: string, len: number): Bytes {
  // the text's UTF-8 byte count, as core's `str::len` (Astra 5)
  const n = utf8Length(text);
  if (n % 4 === 1) throw new SwError('bad_base64');
  if (Math.floor(n / 4) * 3 + Math.max(0, (n % 4) - 1) !== len) throw new SwError('bad_length');
  return unb64url(text);
}

/** Concatenate a list of byte strings into one buffer; no argument-count limit can be hit. */
function concat(parts: Bytes[]): Bytes {
  let total = 0;
  for (const part of parts) total += part.length;
  const out = new Uint8Array(total);
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

function lp(bytes: Bytes): Bytes {
  if (bytes.length > 0xffff) throw new SwError('too_long');
  return concat([new Uint8Array([(bytes.length >> 8) & 0xff, bytes.length & 0xff]), bytes]);
}

function lpText(text: string): Bytes {
  return lp(utf8(swText(text)));
}

/**
 * The worker's reading of its arguments: the seal modules' one boundary (`boundary.ts`, laneB F5),
 * in the worker's vocabulary. A byte argument is an attached `Uint8Array` copied into the call's
 * scope (a detached AD or context is `bad_input`, never a TypeError or `open_failed`: Hydrogen 3),
 * a text is a well-formed primitive string, an options object a JSON snapshot.
 */
function swInputs(): Inputs {
  return new Inputs(() => new SwError('bad_input'));
}

/** Refuse a string that is not well-formed UTF-16; core's `String` cannot hold one (§4.9). */
function swText(s: string): string {
  if (typeof s !== 'string' || LONE_SURROGATE.test(s)) throw new SwError('bad_input');
  return s;
}


function boundText(value: unknown): string {
  if (value === null) return 'null';
  if (typeof value === 'string') return JSON.stringify(swText(value));
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || Object.is(value, -0)) throw new SwError('bad_input');
    return String(value);
  }
  if (Array.isArray(value)) {
    // a bound list is flat strings and nothing else; no recursion, so no depth to bound. An index
    // loop, not `map`: `map` skips a hole, and a hole is not a string, so it is refused
    const parts: string[] = [];
    for (let i = 0; i < value.length; i++) {
      const item: unknown = value[i];
      if (typeof item !== 'string') throw new SwError('bad_input');
      parts.push(JSON.stringify(swText(item)));
    }
    return `[${parts.join(',')}]`;
  }
  throw new SwError('bad_input');
}

export interface SwAdInput {
  scope: string;
  table: string;
  row: string;
  path: string;
  /**
   * The bound values as the wire wrote them: `[name, JSON text]`, in the table's order. This is the
   * only form `buildAd` reads: a parsed number cannot say that it was written `12e0`, which §3.4
   * refuses, so the token is judged as it stands (laneB E1 Astra B5, fix-r4 F2). A caller that
   * holds its own values uses `buildAdFromValues`, which is a separate builder.
   */
  boundJson?: [string, string][] | null;
  /**
   * Not read: the parsed form cannot see the wire's spelling. It is refused rather than ignored, so
   * a caller that hands it parsed values gets an error instead of an AD missing its bindings.
   */
  bound?: unknown;
}

/** The AD input for values this device holds: `[name, value]`, judged by `boundText`. */
export interface SwAdValuesInput extends Omit<SwAdInput, 'boundJson' | 'bound'> {
  bound?: [string, unknown][] | null;
}

/** JSON's own whitespace: space, tab, LF, CR. */
function isJsonSpace(code: number): boolean {
  return code === 0x20 || code === 0x09 || code === 0x0a || code === 0x0d;
}

/**
 * A bound value's canonical JSON text from its own wire text, judged as `boundText` judges the
 * parsed value: `null`, a string, an integer in ±(2^53 − 1) or a list of strings. The token itself
 * is checked, so `12e0`, `1.0`, `-0` and a larger integer are refused rather than normalised first.
 */
function boundTextOf(jsonText: string): string {
  if (typeof jsonText !== 'string' || LONE_SURROGATE.test(jsonText)) throw new SwError('bad_input');
  // whitespace at either end trimmed by index, in one pass: a regex's unanchored trailing run
  // retries the end-of-string assertion from every space of a hostile run, which is quadratic
  // (laneB E1 fix-r2 F2, the same fix as B8's in ./recovery-code). Core trims nothing, so the
  // caller hands the exact token; this only makes wire text with padding around it read the same.
  let start = 0;
  let end = jsonText.length;
  while (start < end && isJsonSpace(jsonText.charCodeAt(start))) start++;
  while (end > start && isJsonSpace(jsonText.charCodeAt(end - 1))) end--;
  const text = start === 0 && end === jsonText.length ? jsonText : jsonText.slice(start, end);
  if (text === 'null') return 'null';
  if (text.startsWith('"')) {
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      throw new SwError('bad_input');
    }
    if (typeof value !== 'string') throw new SwError('bad_input');
    return JSON.stringify(swText(value));
  }
  if (text.startsWith('[')) {
    let value: unknown;
    try {
      value = JSON.parse(text);
    } catch {
      throw new SwError('bad_input');
    }
    if (!Array.isArray(value)) throw new SwError('bad_input');
    const parts: string[] = [];
    for (let i = 0; i < value.length; i++) {
      const item: unknown = value[i];
      if (typeof item !== 'string') throw new SwError('bad_input');
      parts.push(JSON.stringify(swText(item)));
    }
    return `[${parts.join(',')}]`;
  }
  // an integer token, and only one: no fraction, exponent, leading zero or negative zero
  if (/^-?(0|[1-9][0-9]*)$/.test(text)) {
    const n = Number(text);
    if (!Number.isSafeInteger(n) || Object.is(n, -0)) throw new SwError('bad_input');
    return String(n);
  }
  throw new SwError('bad_input');
}

/**
 * Held keys grouped by kid, each key's `kid` read once, same-kid candidates kept in the order they
 * were given. A wrap list is read against this index, so W named wraps cost W lookups rather than
 * W × H comparisons before any tag is checked (laneB E1 Astra B1).
 *
 * Local to the worker on purpose: `./handles` is the page's handle registry and imports `./errors`
 * and the keyring's reader, none of which the worker needs, and this four-line index keeps what the
 * worker ships unchanged (laneB E1 fix-r2 F7). `handles.ts` has the same index for the page.
 */
function indexByKid<T extends { readonly kid: string }>(keys: readonly T[]): Map<string, T[]> {
  const byKid = new Map<string, T[]>();
  for (const key of keys) {
    const kid = key.kid;
    const same = byKid.get(kid);
    if (same) same.push(key);
    else byKid.set(kid, [key]);
  }
  return byKid;
}

/** `AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path) u16be(m) ‖ (lp(name) lp(value))×m`. */
export function buildAd(input: SwAdInput): Bytes {
  if (input === null || typeof input !== 'object') throw new SwError('bad_input');
  // a snapshot of plain JSON data: an accessor is refused, never called, and each member read once
  input = swInputs().jsonRecord(input) as unknown as SwAdInput;
  const coordinates = [input.scope, input.table, input.row, input.path].map(swText);
  // a remote record's AD is built from the wire's own tokens and nothing else: a parsed value cannot
  // say how its number was written, so it is refused rather than silently dropped (fix-r4 F2)
  if (input.bound !== undefined && input.bound !== null) throw new SwError('bad_input');
  const bound = input.boundJson ?? [];
  if (!Array.isArray(bound)) throw new SwError('bad_input');
  const values = bound.map((pair) => {
    if (!Array.isArray(pair) || pair.length !== 2) throw new SwError('bad_input');
    const name = swText(pair[0] as string);
    return [name, boundTextOf(pair[1] as string)] as const;
  });
  return adOf(coordinates, values);
}

/**
 * [`buildAd`] for values this device holds: `[name, value]` judged directly. Separate on purpose:
 * a remote record's AD must be built from the wire's text (`buildAd`), and a local builder that took
 * parsed numbers would be the normalisation hole B5 closed at the reader (fix-r4 F2).
 */
export function buildAdFromValues(input: SwAdValuesInput): Bytes {
  if (input === null || typeof input !== 'object') throw new SwError('bad_input');
  const snapshot = swInputs().jsonRecord(input) as unknown as SwAdValuesInput & { boundJson?: unknown };
  // the wire's token table is `buildAd`'s input, never this builder's: ignoring it would build an
  // AD with none of the bindings the caller meant, and with both forms present it silently chose
  // one — the ambiguity core's `seal_ad` and `buildAd` refuse (laneB E1 fix-r5 F4)
  if (snapshot.boundJson !== undefined && snapshot.boundJson !== null) throw new SwError('bad_input');
  const coordinates = [snapshot.scope, snapshot.table, snapshot.row, snapshot.path].map(swText);
  const bound = snapshot.bound ?? [];
  if (!Array.isArray(bound)) throw new SwError('bad_input');
  const values = bound.map((pair) => {
    if (!Array.isArray(pair) || pair.length !== 2) throw new SwError('bad_input');
    return [swText(pair[0] as string), boundText(pair[1])] as const;
  });
  return adOf(coordinates, values);
}

/** The AD bytes for coordinates and `[name, canonical JSON text]` pairs, in order. */
function adOf(coordinates: readonly string[], values: readonly (readonly [string, string])[]): Bytes {
  // Core parses the bound values before it encodes the count or any field's length.
  if (values.length > 0xffff) throw new SwError('too_long');
  const parts: Bytes[] = [utf8('chorus-seal/1'), new Uint8Array([0])];
  for (const text of coordinates) parts.push(lpText(text));
  parts.push(new Uint8Array([(values.length >> 8) & 0xff, values.length & 0xff]));
  for (const [name, value] of values) parts.push(lpText(name), lpText(value));
  return concat(parts);
}

/** `⌊log₂ l⌋` for an integer `l ≥ 2`: `Math.clz32` truncates to 32 bits, so it cannot serve here. */
function ilog2(l: number): number {
  let e = 0;
  for (let v = l; v >= 2; v = Math.floor(v / 2)) e++;
  return e;
}

/** Padmé of `l` (§3.4): the same arithmetic as core's and `./pad`'s. */
function padme(l: number): number {
  if (l < 2) return l;
  // a length that is not a safe integer has no padded size (`./pad` refuses it with bad_size)
  if (!Number.isSafeInteger(l)) return Number.NaN;
  const e = ilog2(l);
  const s = ilog2(e) + 1;
  const unit = 2 ** (e - s);
  return Math.ceil(l / unit) * unit;
}

/** The padded length of `len` bytes: `padme(max(32, len + 1))`. */
function paddedLen(len: number): number {
  return padme(Math.max(32, len + 1));
}

/**
 * Strip trailing `0x00` bytes, then one `0x80`; the total must be exactly `pad`'s output for the
 * bytes that remain, so an unterminated, non-Padmé or over-padded blob is `bad_padding` (§3.4).
 */
function unpad(padded: Bytes): Bytes {
  let end = padded.length - 1;
  while (end >= 0 && padded[end] === 0) end--;
  if (end < 0 || padded[end] !== 0x80) throw new SwError('bad_padding');
  if (padded.length !== paddedLen(end)) throw new SwError('bad_padding');
  return padded.slice(0, end);
}

const KID_LEN = 16;
const NONCE_LEN = 12;
const TAG_LEN = 16;
const KEY_WRAP_LEN = NONCE_LEN + 32 + TAG_LEN;
const ENVELOPE_KEYS = new Set(['$s', 'c', 'k', 'n', 'w']);

export interface SwWrap {
  kidText: string;
  wrap: Bytes;
}

export type SwEnvelope =
  | { form: 'k'; nonce: Bytes; ct: Bytes; kid: string }
  | { form: 'w'; nonce: Bytes; ct: Bytes; wraps: SwWrap[] };

/**
 * A plain JSON object's own data members, or `bad_envelope`: an array, another kind of value, an
 * object with a prototype of its own, a symbol member, or one that hides a member behind an
 * accessor is refused. Everything later reads this copy, so nothing inherited or computed is taken
 * for a member.
 *
 * The copy is made with `Object.create(null)`: assigning `out["__proto__"] = …` on an ordinary
 * object runs `Object.prototype`'s setter and sets the copy's *prototype* instead of making a
 * member, which would hide that member from the key checks and supply inherited members in its
 * place. On a null-prototype copy it is an ordinary own member, so it reaches the key check as the
 * unknown key it is for core — after the version, which is read first.
 *
 * A lone surrogate anywhere in the value (a member name, a field, a wrap pair) is `bad_input`, as
 * core's JSON parser answers before it reads a field (laneB F6, Opus 1). The walk is of the copy this
 * function made, with each member's name checked as it is copied, so a Proxy that answers
 * differently on a second read cannot show the walk one string and the copy another (laneB F7, Opus
 * nit 3). The wrap list and each pair in it are copied here too (`jsonArrayCopy`), so the walk below
 * and the parser read one copy, never the caller's arrays twice (laneB F8, Neon 4).
 */
function plainObject(value: unknown): Record<string, unknown> {
  // a value that is no object is refused for its shape, after the walk a string's own characters
  // need: core refuses a lone surrogate in the text before it sees the value is no envelope
  if (typeof value !== 'object' || value === null) {
    if (typeof value === 'string' && !wellFormed(value)) throw new SwError('bad_input');
    throw new SwError('bad_envelope');
  }
  if (Array.isArray(value)) {
    if (!wellFormedDeep(value)) throw new SwError('bad_input');
    throw new SwError('bad_envelope');
  }
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto !== Object.prototype && proto !== null) throw new SwError('bad_envelope');
  if (Object.getOwnPropertySymbols(value).length > 0) throw new SwError('bad_envelope');
  const out = Object.create(null) as Record<string, unknown>;
  for (const key of Object.getOwnPropertyNames(value)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (!d || !('value' in d) || !d.enumerable) throw new SwError('bad_envelope');
    if (!wellFormed(key)) throw new SwError('bad_input');
    out[key] = d.value;
  }
  // the wrap list is the one member the walk and the parser both read: copy it and its pairs once,
  // here, judging each string as it is copied, so `parseEnvelopeValue` never reads `o.w` or a pair
  // again (laneB F8, Neon 4)
  if (Array.isArray(out['w'])) out['w'] = jsonArrayCopy(out['w'], () => new SwError('bad_input'));
  if (!wellFormedDeep(out)) throw new SwError('bad_input');
  return out;
}

/**
 * Parse an envelope (§3.1), in core's order: version, keys, nonce, ciphertext, sealer. A Proxy trap
 * that throws while the value is read, or a revoked Proxy, is `bad_envelope` (laneB F6, Opus 4).
 *
 * A value already parsed cannot show what core's reader refuses in the text before parsing: a
 * duplicate member, a number past a double, or nesting past serde's limit. `parseEnvelopeText` takes
 * the text and does see them (laneB F7, Opus 1).
 */
export function parseEnvelope(value: unknown): SwEnvelope {
  try {
    return parseEnvelopeValue(value);
  } catch (e) {
    if (e instanceof SwError) throw e;
    throw new SwError('bad_envelope');
  }
}

/**
 * Parse an envelope from its JSON text, as core's `seal_envelope_check` reads it: `serde_json`
 * first, so a lone surrogate anywhere in the text (a duplicate member's overwritten value included),
 * a number outside a double's range and nesting past serde's limit are `bad_input` before the
 * version, a length or an alphabet is judged (laneB F7, Opus 1).
 */
export function parseEnvelopeText(source: string): SwEnvelope {
  const text = swInputs().text(source);
  let value: unknown;
  try {
    value = serdeJson(text, SERDE_DEPTH);
  } catch {
    throw new SwError('bad_input');
  }
  return parseEnvelope(value);
}

function parseEnvelopeValue(value: unknown): SwEnvelope {
  const o = plainObject(value);
  const version = o['$s'];
  // `$s` is a JSON integer: 1 is this version, greater is `newer_version`, anything else is
  // malformed (§3.1) — including 0, which is older, not newer. An integer past 2^53 is still an
  // integer (`Number.isInteger`), and core answers `newer_version` for one past `u64` too.
  if (typeof version !== 'number' || !Number.isInteger(version)) throw new SwError('bad_envelope');
  if (version > 1) throw new SwError('newer_version');
  if (version !== 1) throw new SwError('bad_envelope');
  for (const key of Object.keys(o)) if (!ENVELOPE_KEYS.has(key)) throw new SwError('bad_envelope');
  const text = (key: string): string => {
    const v = o[key];
    if (typeof v !== 'string') throw new SwError('bad_envelope');
    return v;
  };
  const nonce = unb64urlLen(text('n'), NONCE_LEN);
  const ct = unb64url(text('c'));
  if (ct.length < TAG_LEN) throw new SwError('bad_length');
  const hasK = Object.hasOwn(o, 'k');
  const hasW = Object.hasOwn(o, 'w');
  if (hasK && hasW) throw new SwError('bad_envelope');
  if (!hasK && !hasW) throw new SwError('bad_envelope');
  if (hasK) {
    const kid = unb64urlLen(text('k'), KID_LEN);
    return { form: 'k', nonce, ct, kid: b64url(kid) };
  }
  // the list and each pair as JSON text carries them: own indexed data, never their iteration
  const list = jsonElements(o.w);
  if (!list) throw new SwError('bad_envelope');
  if (list.length === 0) throw new SwError('bad_envelope');
  const wraps: SwWrap[] = [];
  let prev: string | null = null;
  for (let i = 0; i < list.length; i++) {
    const item = jsonElements(list[i]);
    if (!item || item.length !== 2) throw new SwError('bad_envelope');
    const kidText: unknown = item[0];
    const wrapText: unknown = item[1];
    if (typeof kidText !== 'string' || typeof wrapText !== 'string') throw new SwError('bad_envelope');
    // the pair's strings were judged as `plainObject` copied them: nothing here reads the caller's
    // pair, whose second answer could turn a lone surrogate into a length or alphabet code
    unb64urlLen(kidText, KID_LEN); // checked for its length and alphabet; the text is what is kept
    if (prev !== null && prev >= kidText) throw new SwError('bad_envelope');
    prev = kidText;
    const wrap = unb64urlLen(wrapText, KEY_WRAP_LEN);
    wraps.push({ kidText, wrap });
  }
  return { form: 'w', nonce, ct, wraps };
}

/** `seal_envelope_check` without wasm: form, key ids and, for `k`, the nonce and ciphertext length. */
export function checkEnvelope(value: unknown):
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] } {
  return checkParsed(parseEnvelope(value));
}

/** [`checkEnvelope`] for an envelope's JSON text: the form core's own reader takes (laneB F7). */
export function checkEnvelopeText(source: string):
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] } {
  return checkParsed(parseEnvelopeText(source));
}

function checkParsed(e: SwEnvelope):
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] } {
  if (e.form === 'k') return { form: 'k', kids: [e.kid], nonce: b64url(e.nonce), ct_len: e.ct.length };
  return { form: 'w', kids: e.wraps.map((w) => w.kidText) };
}

async function hkdfLabel(input: Bytes, label: string): Promise<Bytes> {
  const base = await crypto.subtle.importKey('raw', input, 'HKDF', false, ['deriveBits']);
  const info = utf8(label);
  const bits = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info }, base, 256);
  return new Uint8Array(bits);
}

/**
 * A stored half as §4.10 keeps it — the keyring's `StoredHalf`: the key beside the purpose it was
 * derived for. The page's `SealKey` handles are opaque objects (their key is not a property), so they
 * are not this shape; a worker record is what the keyring wrote.
 */
interface SwHandle<P extends 'seal' | 'wrap' | 'content'> {
  readonly purpose: P;
  readonly key: CryptoKey;
}

const SW_AES_SHAPE: KeyShape = {
  type: 'secret',
  algorithm: 'AES-GCM',
  length: 256,
  usages: ['decrypt'],
  extractable: false,
};

/**
 * A key the worker may use: a real `CryptoKey`, the purpose this call needs, AES-256-GCM,
 * non-extractable and `decrypt`. A handle that is not one — a page-side opaque handle (no key), an
 * object that only looks like a key, an AES-128 import, a `wrap` half where a `seal` one belongs —
 * is `bad_key`; only a wrong-size real key is `bad_length`, as core's api gives it.
 */
function aesKey(handle: { purpose?: unknown; key?: unknown } | null | undefined, purposes: readonly string[]): CryptoKey {
  if (!handle || typeof handle !== 'object') throw new SwError('bad_key');
  if (typeof handle.purpose !== 'string' || !purposes.includes(handle.purpose)) throw new SwError('bad_key');
  const key = handle.key;
  const checked = checkKeyShape(key, SW_AES_SHAPE);
  if (checked === 'bad_length') throw new SwError('bad_length');
  if (checked !== 'ok') throw new SwError('bad_key');
  return key as CryptoKey;
}

async function deriveHandle<P extends 'seal' | 'wrap' | 'content'>(
  secret: Bytes, label: string, purpose: P,
): Promise<SwHandle<P>> {
  const bits = await hkdfLabel(secret, label);
  try {
    const key = await crypto.subtle.importKey('raw', bits, 'AES-GCM', false, ['decrypt']);
    return Object.freeze({ purpose, key });
  } finally {
    bits.fill(0);
  }
}

async function deriveKid(secret: Bytes): Promise<string> {
  const bits = await hkdfLabel(secret, 'chorus/v1/kid');
  try {
    return b64url(bits.subarray(0, 16));
  } finally {
    bits.fill(0);
  }
}

async function aesOpen(
  handle: { purpose?: unknown; key?: unknown } | null | undefined,
  purposes: readonly string[],
  nonce: Bytes,
  sealed: Bytes,
  ad: Bytes,
): Promise<Bytes> {
  // the length checks come first, outside the `try`: a wrong-sized key or nonce is an argument
  // error, never `open_failed`
  if (nonce.length !== NONCE_LEN) throw new SwError('bad_length');
  const key = aesKey(handle, purposes);
  try {
    return new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: ad, tagLength: 128 }, key, sealed));
  } catch {
    throw new SwError('open_failed');
  }
}

/**
 * A held key as the worker receives it (§4.10): the id and the two non-extractable purpose handles
 * the page put in IndexedDB. These stored halves differ from the module's opaque `SealKey` handles.
 */
export interface SwHeldKey {
  readonly kid: string;
  readonly seal: SwHandle<'seal'>;
  readonly wrap: SwHandle<'wrap'>;
}

const fixtureKeys = new WeakSet<SwHeldKey>();

function heldKey(key: SwHeldKey): SwHeldKey {
  if (!isReadKey(key) && !fixtureKeys.has(key)) throw new SwError('bad_key');
  return key;
}

/**
 * The issued keys of a key list: the list is read as JSON reads it (`bad_input` for one that is not
 * a list, or has a hole or an accessor), an absent entry holds no key (`no_key` when none is
 * left), and every other entry must be an issued tuple (`bad_key`).
 */
function heldKeys(i: Inputs, keys: SwHeldKey[]): SwHeldKey[] {
  return i.list(keys).filter((key) => key != null).map((key) => heldKey(key as SwHeldKey));
}

/** The symmetric unwrap of §4.9, one level: the secret a wrap carries under a held key. */
export async function unwrap(key: SwHeldKey, wrapped: Bytes, what: string, to: string, context: Bytes): Promise<Bytes> {
  const i = swInputs();
  try {
    // measured by its intrinsic length, as the page's `unwrapWith` is: not bytes (or detached) is
    // `bad_input` (a cross-realm Uint8Array counts as bytes, a lookalike with its prototype does not)
    if (i.measure(wrapped) < NONCE_LEN + TAG_LEN) throw new SwError('bad_length');
    const held = heldKey(key);
    const ad = i.own(concat([
      utf8('chorus-wrap/1'), new Uint8Array([0]), lpText(i.text(what)), lpText(i.text(to)), lp(i.bytes(context)),
    ]));
    const sealed = i.bytes(wrapped);
    return await aesOpen(held.wrap, ['wrap'], sealed.subarray(0, NONCE_LEN), sealed.subarray(NONCE_LEN), ad);
  } finally {
    i.clear();
  }
}

function openValue(padded: Bytes): unknown {
  let plain: Bytes | undefined;
  try {
    plain = unpad(padded);
    try {
      return parseOpenedJson(decoder.decode(plain));
    } catch {
      throw new SwError('bad_input');
    }
  } finally {
    clearBytes(padded, plain);
  }
}

/** Open a single-key envelope under the issued key it names (§3.1). */
export async function openK(envelope: unknown, key: SwHeldKey, ad: Bytes): Promise<unknown> {
  const i = swInputs();
  try {
    const parsed = parseEnvelope(envelope);
    if (parsed.form !== 'k') throw new SwError('bad_envelope');
    const held = heldKey(key);
    return await openSingle(parsed, held, i.bytes(ad));
  } finally {
    i.clear();
  }
}

async function openSingle(env: Extract<SwEnvelope, { form: 'k' }>, key: SwHeldKey, ad: Bytes): Promise<unknown> {
  // WebCrypto captures the buffers synchronously for the only decrypt in this path.
  if (key.kid !== env.kid) throw new SwError('no_key');
  return openValue(await aesOpen(key.seal, ['seal'], env.nonce, env.ct, ad));
}

/** Open a multi-audience envelope with a held audience key (§3.5). */
export async function openW(envelope: unknown, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  const i = swInputs();
  try {
    const parsed = parseEnvelope(envelope);
    if (parsed.form !== 'w') throw new SwError('bad_envelope');
    const held = heldKeys(i, keys);
    return await openWrapped(parsed, held, i.bytes(ad));
  } finally {
    i.clear();
  }
}

/** Open a `w` envelope; `ad` is the calling entry point's own copy, which it clears. */
async function openWrapped(
  env: Extract<SwEnvelope, { form: 'w' }>, keys: SwHeldKey[], associatedData: Bytes,
): Promise<unknown> {
  // group the held keys by kid once: a wrap list is then read with a map lookup per wrap, not a
  // filter over every held key (W × H comparisons; laneB E1 Astra B1)
  const byKid = indexByKid(keys);
  let named = false;
  for (const wrap of env.wraps) {
    const candidates = byKid.get(wrap.kidText) ?? [];
    if (candidates.length === 0) continue;
    named = true;
    for (const key of candidates) {
      let content: Bytes;
      try {
        content = await unwrap(key, wrap.wrap, 'env', `key:${wrap.kidText}`, associatedData);
      } catch (err) {
        if (err instanceof SwError && err.code === 'open_failed') continue;
        throw err;
      }
      try {
        if (content.length !== 32) continue;
        const k = await deriveHandle(content, 'chorus/v1/seal', 'content');
        return openValue(await aesOpen(k, ['content'], env.nonce, env.ct, associatedData));
      } finally {
        content.fill(0);
      }
    }
  }
  throw new SwError(named ? 'open_failed' : 'no_key');
}

/** Open either envelope form with the issued keys the worker holds. */
export async function open(envelope: unknown, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  const i = swInputs();
  try {
    const parsed = parseEnvelope(envelope);
    const held = heldKeys(i, keys);
    return await openParsed(parsed, held, i.bytes(ad));
  } finally {
    i.clear();
  }
}

async function openParsed(env: SwEnvelope, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  if (env.form === 'w') return openWrapped(env, keys, ad);
  const key = keys.find((k) => k.kid === env.kid);
  if (!key) throw new SwError('no_key');
  return openSingle(env, key, ad);
}

/**
 * The vector adapter: a fixture carries base64url secrets, so this derives the handle here and
 * nowhere else. Only the fixture run calls it; the worker itself is given handles.
 *
 * The decoded bytes are the call's (`i.own`) before their length is judged, so a 31-byte key that is
 * refused is still zeroed by the scope's `clear` (laneB F6, Opus 3).
 */
function secretOf(i: Inputs, secretB64: unknown): Bytes {
  const secret = i.own(unb64url(i.text(secretB64)));
  if (secret.length !== 32) throw new SwError('bad_length');
  return secret;
}

async function handleFromSecret(secret: Bytes): Promise<SwHeldKey> {
  try {
    const [seal, wrap, kid] = await Promise.all([
      deriveHandle(secret, 'chorus/v1/seal', 'seal'),
      deriveHandle(secret, 'chorus/v1/wrap', 'wrap'),
      deriveKid(secret),
    ]);
    const held = Object.freeze({ kid, seal, wrap });
    fixtureKeys.add(held);
    return held;
  } finally {
    secret.fill(0);
  }
}

// The functions the fixture run needs, with the module's base64url interface.
export const swFixtureApi = {
  // the vectors give parsed bound values (`bound`) for the tables, or the wire's tokens
  // (`boundJson`) where the spelling is the point; each form has its own builder (fix-r4 F2). The
  // input is read through the boundary first, like every other entry point, so a Proxy or a
  // missing object is the module's own refusal and not a member read after the fact.
  ad: (input: SwAdInput & SwAdValuesInput): string => {
    const i = swInputs();
    try {
      const o = i.jsonRecord(input) as unknown as SwAdInput & SwAdValuesInput;
      const tokens = o.boundJson;
      return b64url(tokens === undefined || tokens === null ? buildAdFromValues(o) : buildAd(o));
    } finally {
      i.clear();
    }
  },
  checkEnvelope: (envelope: unknown) => checkEnvelope(envelope),
  checkEnvelopeText: (source: string) => checkEnvelopeText(source),
  open: async (envelope: unknown, keysB64: string[], adB64: string): Promise<unknown> => {
    const i = swInputs();
    try {
      const parsed = parseEnvelope(envelope);
      // every key is decoded and checked before the associated data, as core's `seal_open` reads
      // them; each decoded secret is the scope's, cleared on any refusal too
      const secrets = i.list(keysB64).map((key) => secretOf(i, key));
      const ad = i.own(unb64url(i.text(adB64)));
      const keys = await Promise.all(secrets.map(handleFromSecret));
      return await openParsed(parsed, keys, ad);
    } finally {
      i.clear();
    }
  },
  unwrap: async (keyB64: string, wrappedB64: string, what: string, to: string, contextB64: string): Promise<string> => {
    const i = swInputs();
    try {
      const secret = secretOf(i, keyB64);
      const wrapped = i.own(unb64url(i.text(wrappedB64)));
      const [w, t, c] = [i.text(what), i.text(to), i.text(contextB64)];
      const context = i.own(c === '' ? new Uint8Array(0) : unb64url(c));
      const key = await handleFromSecret(secret);
      return b64url(i.own(await unwrap(key, wrapped, w, t, context)));
    } finally {
      i.clear();
    }
  },
};
