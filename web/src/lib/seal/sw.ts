// The service worker's half of content sealing: just enough to open a pushed copy of a record.
//
// A service worker cannot load or instantiate the wasm core, so this file is plain TypeScript
// with its own base64url, canonical JSON for bound values, padding check and envelope parse. It
// imports nothing — not the module's other files, not the app — and stays small because it ships
// inside the worker. Its job: build the associated data of §3.3, parse an envelope (§3.1), open a
// `k` envelope under the key it holds, and open a `w` envelope by unwrapping the content key under
// one of the audience keys it holds (or, for a sync replay, unwrap that one level alone).
//
// The `fixtures.test.ts` run holds every `ad_*`, `envelope_check_*`, `envelope_open_*`,
// `multi_envelope_open_*` and `wrap_unwrap_*` vector to this file as well as to the main one.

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
  if (text.length % 4 === 1) throw new SwError('bad_base64');
  const out = new Uint8Array(Math.floor((text.length * 6) / 8));
  let acc = 0;
  let bits = 0;
  let o = 0;
  for (let i = 0; i < text.length; i++) {
    const v = VALUES.get(text[i]);
    if (v === undefined) throw new SwError('bad_base64');
    acc = (acc << 6) | v;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out[o++] = (acc >> bits) & 0xff;
    }
  }
  if (bits > 0 && (acc & ((1 << bits) - 1)) !== 0) throw new SwError('bad_base64');
  return out;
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

/** Refuse a string that is not well-formed UTF-16; core's `String` cannot hold one (§4.9). */
function swText(s: string): string {
  if (typeof s !== 'string' || LONE_SURROGATE.test(s)) throw new SwError('bad_input');
  return s;
}

const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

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
  bound?: [string, unknown][] | null;
}

/** `AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path) u16be(m) ‖ (lp(name) lp(value))×m`. */
export function buildAd(input: SwAdInput): Bytes {
  const coordinates = [input.scope, input.table, input.row, input.path].map(swText);
  const bound = input.bound ?? [];
  if (!Array.isArray(bound)) throw new SwError('bad_input');
  const values = bound.map((pair) => {
    if (!Array.isArray(pair) || pair.length !== 2) throw new SwError('bad_input');
    return [swText(pair[0]), boundText(pair[1])] as const;
  });
  // Core parses the bound values before it encodes the count or any field's length.
  if (bound.length > 0xffff) throw new SwError('too_long');
  const parts: Bytes[] = [utf8('chorus-seal/1'), new Uint8Array([0])];
  for (const text of coordinates) parts.push(lpText(text));
  parts.push(new Uint8Array([(bound.length >> 8) & 0xff, bound.length & 0xff]));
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
 */
function plainObject(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new SwError('bad_envelope');
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto !== Object.prototype && proto !== null) throw new SwError('bad_envelope');
  if (Object.getOwnPropertySymbols(value).length > 0) throw new SwError('bad_envelope');
  const out = Object.create(null) as Record<string, unknown>;
  for (const key of Object.getOwnPropertyNames(value)) {
    const d = Object.getOwnPropertyDescriptor(value, key);
    if (!d || !('value' in d) || !d.enumerable) throw new SwError('bad_envelope');
    out[key] = d.value;
  }
  return out;
}

/** Parse an envelope (§3.1), in core's order: version, keys, nonce, ciphertext, sealer. */
export function parseEnvelope(value: unknown): SwEnvelope {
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
  const nonce = unb64url(text('n'));
  if (nonce.length !== NONCE_LEN) throw new SwError('bad_length');
  const ct = unb64url(text('c'));
  if (ct.length < TAG_LEN) throw new SwError('bad_length');
  const hasK = Object.hasOwn(o, 'k');
  const hasW = Object.hasOwn(o, 'w');
  if (hasK && hasW) throw new SwError('bad_envelope');
  if (!hasK && !hasW) throw new SwError('bad_envelope');
  if (hasK) {
    const kid = unb64url(text('k'));
    if (kid.length !== KID_LEN) throw new SwError('bad_length');
    return { form: 'k', nonce, ct, kid: b64url(kid) };
  }
  const list = o.w;
  if (!Array.isArray(list)) throw new SwError('bad_envelope');
  if (list.length === 0) throw new SwError('bad_envelope');
  const wraps: SwWrap[] = [];
  let prev: string | null = null;
  for (const item of list) {
    if (!Array.isArray(item) || item.length !== 2 || typeof item[0] !== 'string' || typeof item[1] !== 'string') {
      throw new SwError('bad_envelope');
    }
    const kid = unb64url(item[0]);
    if (kid.length !== KID_LEN) throw new SwError('bad_length');
    if (prev !== null && prev >= item[0]) throw new SwError('bad_envelope');
    prev = item[0];
    const wrap = unb64url(item[1]);
    if (wrap.length !== KEY_WRAP_LEN) throw new SwError('bad_length');
    wraps.push({ kidText: item[0], wrap });
  }
  return { form: 'w', nonce, ct, wraps };
}

/** `seal_envelope_check` without wasm: form, key ids and, for `k`, the nonce and ciphertext length. */
export function checkEnvelope(value: unknown):
  | { form: 'k'; kids: string[]; nonce: string; ct_len: number }
  | { form: 'w'; kids: string[] } {
  const e = parseEnvelope(value);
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
  if (!(key instanceof CryptoKey)) throw new SwError('bad_key');
  const algorithm = key.algorithm as AesKeyAlgorithm | undefined;
  if (algorithm?.name !== 'AES-GCM' || algorithm.length !== 256) throw new SwError('bad_length');
  if (key.extractable) throw new SwError('bad_key');
  if (!key.usages.includes('decrypt')) throw new SwError('bad_key');
  return key;
}

/** An AES-GCM handle from its 32 derived bytes; the worker only ever decrypts. */
async function importAes<P extends 'seal' | 'wrap' | 'content'>(raw: Bytes, purpose: P): Promise<SwHandle<P>> {
  if (raw.length !== 32) throw new SwError('bad_length');
  const key = await crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['decrypt']);
  return { purpose, key };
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

/** The symmetric unwrap of §4.9, one level: the secret a wrap carries under a held key. */
export async function unwrap(key: Pick<SwHeldKey, 'wrap'>, wrapped: Bytes, what: string, to: string, context: Bytes): Promise<Bytes> {
  if (!(wrapped instanceof Uint8Array) || wrapped.length < NONCE_LEN + TAG_LEN) {
    throw new SwError('bad_length');
  }
  const ad = concat([utf8('chorus-wrap/1'), new Uint8Array([0]), lpText(what), lpText(to), lp(context)]);
  return aesOpen(heldWrap(key), ['wrap'], wrapped.slice(0, NONCE_LEN), wrapped.slice(NONCE_LEN), ad);
}

/** The `wrap` half of a held key, with the purpose check `aesKey` makes. */
function heldWrap(key: Pick<SwHeldKey, 'wrap'>): SwHandle<'wrap'> {
  const wrap = key?.wrap;
  if (!wrap || typeof wrap !== 'object' || wrap.purpose !== 'wrap') throw new SwError('bad_key');
  return wrap;
}

/** How deeply an opened value may nest: the same number as the module's and core's (126, §3.4). */
const MAX_DEPTH = 126;

/**
 * What core's opener refuses after `JSON.parse` accepted it: a container at `MAX_DEPTH`, a string or
 * member name with an unpaired surrogate, and a number that is not finite (`1e400`). `bad_input`, as
 * the module's `checkOpened`.
 */
function checkOpened(value: unknown, depth = 0): void {
  if (typeof value === 'string') {
    swText(value);
    return;
  }
  if (typeof value === 'number') {
    if (!Number.isFinite(value)) throw new SwError('bad_input');
    return;
  }
  if (value === null || typeof value !== 'object') return;
  if (depth >= MAX_DEPTH) throw new SwError('bad_input');
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) checkOpened(value[i], depth + 1);
    return;
  }
  for (const [name, member] of Object.entries(value as Record<string, unknown>)) {
    swText(name);
    checkOpened(member, depth + 1);
  }
}

async function openValue(padded: Bytes): Promise<unknown> {
  const plain = unpad(padded);
  let value: unknown;
  try {
    value = JSON.parse(decoder.decode(plain));
  } catch {
    throw new SwError('bad_input');
  }
  checkOpened(value);
  return value;
}

/**
 * Open a `k` envelope under one held key: the value (§3.1), or `bad_padding`/`open_failed`. The key
 * must be the one the envelope names, as `open` selects it: a held key with another id is `no_key`
 * (as core and the page answer), never an attempt under a key the envelope does not name.
 */
export async function openK(envelope: unknown, key: SwHeldKey, ad: Bytes): Promise<unknown> {
  const e = parseEnvelope(envelope);
  if (e.form !== 'k') throw new SwError('bad_envelope');
  // a missing key stays `bad_key` (below); a key that is there but named otherwise is not this one
  if (key && typeof key === 'object' && key.kid !== e.kid) throw new SwError('no_key');
  return openValue(await aesOpen(key?.seal, ['seal'], e.nonce, e.ct, ad));
}

/** Open a `w` envelope: the content key under the first held audience key that unwraps (§3.5). */
export async function openW(envelope: unknown, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  const e = parseEnvelope(envelope);
  if (e.form !== 'w') throw new SwError('bad_envelope');
  return openWraps(e, keys, ad);
}

async function openWraps(e: Extract<SwEnvelope, { form: 'w' }>, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  // a key list that is not a list holds no key: `no_key`, never a TypeError
  if (!Array.isArray(keys)) throw new SwError('no_key');
  // each entry read once, before the first await; a missing entry names no kid
  const held = keys.map((k) => ({ kid: k?.kid, wrap: k?.wrap }));
  const context = new Uint8Array(ad);
  let named = false;
  for (const wrap of e.wraps) {
    const candidates = held.filter((k) => k.kid === wrap.kidText);
    if (candidates.length === 0) continue;
    named = true;
    for (const key of candidates) {
      let content: Bytes;
      try {
        content = await unwrap(key, wrap.wrap, 'env', `key:${wrap.kidText}`, context);
      } catch (err) {
        if (err instanceof SwError && err.code === 'open_failed') continue;
        throw err;
      }
      // a wrap that opens but carries no 32-byte content key is skipped, as core does
      if (content.length !== 32) continue;
      const k = await importAes(await hkdfLabel(content, 'chorus/v1/seal'), 'content');
      return openValue(await aesOpen(k, ['content'], e.nonce, e.ct, context));
    }
  }
  throw new SwError(named ? 'open_failed' : 'no_key');
}

/**
 * Open either form with any key held, the way the worker opens a pushed copy. The keys are handles,
 * so nothing is derived here: a miss is one comparison against the ids the envelope names.
 */
export async function open(envelope: unknown, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  return openParsed(parseEnvelope(envelope), keys, ad);
}

async function openParsed(e: SwEnvelope, keys: SwHeldKey[], ad: Bytes): Promise<unknown> {
  // a key list that is not a list holds no key: `no_key`, never a TypeError
  if (!Array.isArray(keys)) throw new SwError('no_key');
  if (e.form === 'k') {
    const key = keys.find((k) => k?.kid === e.kid);
    if (!key) throw new SwError('no_key');
    return openValue(await aesOpen(key.seal, ['seal'], e.nonce, e.ct, ad));
  }
  return openWraps(e, keys, ad);
}

/**
 * The vector adapter: a fixture carries base64url secrets, so this derives the handle here and
 * nowhere else. Only the fixture run calls it; the worker itself is given handles.
 */
function secretOf(secretB64: string): Bytes {
  if (typeof secretB64 !== 'string') throw new SwError('bad_input');
  const secret = unb64url(secretB64);
  if (secret.length !== 32) throw new SwError('bad_length');
  return secret;
}

async function handleFromSecret(secret: Bytes): Promise<SwHeldKey> {
  const [sealBits, wrapBits, kidBits] = await Promise.all([
    hkdfLabel(secret, 'chorus/v1/seal'),
    hkdfLabel(secret, 'chorus/v1/wrap'),
    hkdfLabel(secret, 'chorus/v1/kid'),
  ]);
  return {
    kid: b64url(kidBits.slice(0, 16)),
    seal: await importAes(sealBits, 'seal'),
    wrap: await importAes(wrapBits, 'wrap'),
  };
}

// The functions the fixture run needs, with the module's base64url interface.
export const swFixtureApi = {
  ad: (input: SwAdInput): string => b64url(buildAd(input)),
  checkEnvelope: (envelope: unknown) => checkEnvelope(envelope),
  open: async (envelope: unknown, keysB64: string[], adB64: string): Promise<unknown> => {
    const parsed = parseEnvelope(envelope);
    if (!Array.isArray(keysB64)) throw new SwError('bad_input');
    const secrets = keysB64.map(secretOf);
    const ad = unb64url(adB64);
    return openParsed(parsed, await Promise.all(secrets.map(handleFromSecret)), ad);
  },
  unwrap: async (keyB64: string, wrappedB64: string, what: string, to: string, contextB64: string): Promise<string> =>
    b64url(
      await unwrap(
        await handleFromSecret(secretOf(keyB64)),
        unb64url(wrappedB64),
        what,
        to,
        contextB64 === '' ? new Uint8Array(0) : unb64url(contextB64),
      ),
    ),
};
