// The ciphers of ENCRYPTION.md §3 and §4.9, on WebCrypto only: AES-256-GCM, HKDF-SHA256, HMAC-
// SHA256, ECDH and ECDSA on P-256. Core implements the same bytes with Rust crates; the vectors in
// `fixtures/crypto/` are what proves the two agree.
//
// Key material never leaves this module as text except where the API returns it on purpose (a key
// id, a wrap, a MAC, a signature). Nothing logs a key, a nonce or a plaintext.

import { b64, bytesEqual, concat, lp, lpText, sha256, u32be, unb64, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { SealError } from './errors';

/** The labels of §4.9: no others exist, and none is a prefix of another. */
export const HKDF_LABELS = [
  'chorus/v1/seal',
  'chorus/v1/wrap',
  'chorus/v1/kid',
  'chorus/v1/account-private',
  'chorus/v1/keyring',
  'chorus/v1/account-mac',
  'chorus/v1/ecies',
  'chorus/v1/link',
  'chorus/v1/recovery-code',
  'chorus/v1/approve',
  'chorus/v1/token',
  'chorus/v1/file',
  'chorus/v1/thumb',
] as const;

export type HkdfLabel = (typeof HKDF_LABELS)[number];

const LABELS = new Set<string>(HKDF_LABELS);

/** Check a label argument; an unknown one is `unknown_label` (core's `Label::parse`). */
export function parseLabel(label: string): HkdfLabel {
  if (!LABELS.has(label)) throw new SealError('unknown_label');
  return label as HkdfLabel;
}

/**
 * HKDF-SHA256 with an empty salt and the label as `info`, 32 bytes out. ECIES passes the salt its
 * document entry names (`ephemeral ‖ recipient`), everything else leaves it empty.
 */
export async function hkdf(input: Bytes, label: HkdfLabel, salt: Bytes = new Uint8Array(0)): Promise<Bytes> {
  const base = await crypto.subtle.importKey('raw', input, 'HKDF', false, ['deriveBits']);
  const bits = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info: utf8(label) }, base, 256);
  return new Uint8Array(bits);
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (22 characters). */
export async function kidSecret(secret: Bytes): Promise<string> {
  return b64((await hkdf(secret, 'chorus/v1/kid')).slice(0, 16));
}

/** A key argument: exactly 32 bytes, `bad_length` otherwise (core's `crypto::key32`). */
export function key32(raw: Bytes): Bytes {
  if (raw.length !== 32) throw new SealError('bad_length');
  return raw;
}

/** A nonce argument: exactly 12 bytes, `bad_length` otherwise. */
export function nonce12(raw: Bytes): Bytes {
  if (raw.length !== 12) throw new SealError('bad_length');
  return raw;
}

async function aesKey(raw: Bytes, usage: KeyUsage): Promise<CryptoKey> {
  return crypto.subtle.importKey('raw', raw, 'AES-GCM', false, [usage]);
}

export async function aesSeal(key: Bytes, nonce: Bytes, plain: Bytes, ad: Bytes): Promise<Bytes> {
  // WebCrypto would silently run AES-128-GCM for a 16-byte key and hash a wrong-length IV
  const k = await aesKey(key32(key), 'encrypt');
  nonce12(nonce);
  // WebCrypto appends the 16-byte tag, which is exactly the document's layout.
  return new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce, additionalData: ad, tagLength: 128 }, k, plain));
}

export async function aesOpen(key: Bytes, nonce: Bytes, sealed: Bytes, ad: Bytes): Promise<Bytes> {
  try {
    const k = await aesKey(key32(key), 'decrypt');
    nonce12(nonce);
    return new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: ad, tagLength: 128 }, k, sealed));
  } catch {
    // wrong key, wrong associated data or a changed byte: one answer, no oracle (§4.9)
    throw new SealError('open_failed');
  }
}

/** `wrap AD = "chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)` (§4.9). */
export function wrapAd(what: string, to: string, context: Bytes): Bytes {
  return concat(utf8('chorus-wrap/1'), new Uint8Array([0]), lpText(what), lpText(to), lp(context));
}

/** A symmetric wrap: `nonce ‖ AES-256-GCM(HKDF(S, "chorus/v1/wrap"), nonce, secret, wrap AD)`. */
export async function wrapSecret(
  key: Bytes,
  nonce: Bytes,
  secret: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  key32(key);
  nonce12(nonce);
  const ad = wrapAd(what, to, context);
  const ct = await aesSeal(await hkdf(key, 'chorus/v1/wrap'), nonce, secret, ad);
  return concat(nonce, ct);
}

/** The secret of a symmetric wrap; `open_failed` when the `what`, `to` or `context` differs. */
export async function unwrapSecret(
  key: Bytes,
  wrapped: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  key32(key);
  if (wrapped.length < 12 + 16) throw new SealError('bad_length');
  const ad = wrapAd(what, to, context);
  return aesOpen(await hkdf(key, 'chorus/v1/wrap'), wrapped.slice(0, 12), wrapped.slice(12), ad);
}

// ---- P-256 keys ----

/**
 * The fixed 27-byte start of a canonical P-256 `SPKI(Q)` (§4.9): the DER header for id-ecPublicKey
 * on prime256v1 with a 66-byte BIT STRING whose first content byte is `0x04`.
 */
const SPKI_PREFIX: Bytes = new Uint8Array([
  0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
  0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
]);

/**
 * A public key argument: exactly the canonical 91-byte SPKI, `bad_point` otherwise. WebCrypto would
 * import a compressed or hybrid encoding of the same point, which is not the key's one encoding
 * (§4.9) and whose `kid(Q)` would differ.
 */
export function canonicalSpki(spki: Bytes): Bytes {
  if (spki.length !== SPKI_PREFIX.length + 64) throw new SealError('bad_point');
  for (let i = 0; i < SPKI_PREFIX.length; i++) {
    if (spki[i] !== SPKI_PREFIX[i]) throw new SealError('bad_point');
  }
  return spki;
}

/** A P-256 private key from its PKCS#8; `bad_key` when it is not one. */
export async function importEcdsaPrivate(pkcs8: Bytes, extractable = false): Promise<CryptoKey> {
  try {
    return await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'ECDSA', namedCurve: 'P-256' }, extractable, [
      'sign',
    ]);
  } catch {
    throw new SealError('bad_key');
  }
}

/** A P-256 public key from its SPKI; `bad_point` when it is not the canonical encoding. */
export async function importEcdsaPublic(spki: Bytes): Promise<CryptoKey> {
  canonicalSpki(spki);
  try {
    return await crypto.subtle.importKey('spki', spki, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
  } catch {
    throw new SealError('bad_point');
  }
}

/** A P-256 private key for ECDH; `bad_key` when it is not one. */
export async function importEcdhPrivate(pkcs8: Bytes, extractable = false): Promise<CryptoKey> {
  try {
    return await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'ECDH', namedCurve: 'P-256' }, extractable, ['deriveBits']);
  } catch {
    throw new SealError('bad_key');
  }
}

/** A P-256 public key for ECDH; `bad_point` when it is not the canonical encoding. */
export async function importEcdhPublic(spki: Bytes): Promise<CryptoKey> {
  canonicalSpki(spki);
  try {
    return await crypto.subtle.importKey('spki', spki, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
  } catch {
    throw new SealError('bad_point');
  }
}

/** An encoded point as a public ECDH key; a bad `E` in a wrap is `bad_point`. */
async function importEcdhPoint(point: Bytes): Promise<CryptoKey> {
  if (point.length !== 65 || point[0] !== 0x04) throw new SealError('bad_point');
  try {
    return await crypto.subtle.importKey('raw', point, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
  } catch {
    throw new SealError('bad_point');
  }
}

/**
 * The 65-byte uncompressed public point of a key pair. WebCrypto exports no SPKI for a private
 * key, so the point is rebuilt from the JWK's `x` and `y`; the key must have been imported
 * extractable.
 */
async function publicPoint(key: CryptoKey): Promise<Bytes> {
  const jwk = (await crypto.subtle.exportKey('jwk', key)) as { x?: string; y?: string };
  if (typeof jwk.x !== 'string' || typeof jwk.y !== 'string') throw new SealError('bad_key');
  const point = new Uint8Array(65);
  point[0] = 0x04;
  point.set(unb64(jwk.x), 1);
  point.set(unb64(jwk.y), 33);
  return point;
}

/** The uncompressed point of an imported public key, exported as raw bytes. */
async function rawPoint(key: CryptoKey): Promise<Bytes> {
  const point = new Uint8Array(await crypto.subtle.exportKey('raw', key));
  if (point.length !== 65 || point[0] !== 0x04) throw new SealError('bad_point');
  return point;
}

async function ecdhX(privateKey: CryptoKey, publicKey: CryptoKey): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'ECDH', public: publicKey }, privateKey, 256));
}

/** A 65-byte uncompressed point as given; `bad_point` otherwise. */
function point65(point: Bytes): Bytes {
  if (point.length !== 65 || point[0] !== 0x04) throw new SealError('bad_point');
  return point;
}

/**
 * An ECIES wrap: `b64(E ‖ nonce ‖ AES-256-GCM(K, nonce, secret, wrap AD))`, with
 * `K = HKDF-SHA256(x, salt = E ‖ Q, info = "chorus/v1/ecies")` (§4.9). `Q` is the recipient's
 * public key, `E` the ephemeral public key; `x` is the 32-byte ECDH x coordinate. The ephemeral
 * key is imported extractable because WebCrypto can only give its public point that way; it is a
 * throwaway per call, never a stored key.
 */
export async function eciesWrap(
  ephemeralPkcs8: Bytes,
  recipientSpki: Bytes,
  nonce: Bytes,
  secret: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  const e = await importEcdhPrivate(ephemeralPkcs8, true);
  const q = await importEcdhPublic(recipientSpki);
  nonce12(nonce);
  const point = await publicPoint(e);
  const qPoint = await rawPoint(q);
  const x = await ecdhX(e, q);
  const k = await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint));
  const ct = await aesSeal(k, nonce, secret, wrapAd(what, to, context));
  return concat(point, nonce, ct);
}

/**
 * Open an ECIES wrap with the recipient's PKCS#8 and its public point (the caller holds it, so the
 * private key never has to be exportable); `bad_point` for an `E` off the curve.
 */
export async function eciesUnwrap(
  privatePkcs8: Bytes,
  publicPointOfRecipient: Bytes,
  wrapped: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  if (wrapped.length < 65 + 12 + 16) throw new SealError('bad_length');
  const point = wrapped.slice(0, 65);
  const nonce = wrapped.slice(65, 77);
  const ct = wrapped.slice(77);
  const e = await importEcdhPoint(point);
  const d = await importEcdhPrivate(privatePkcs8);
  const qPoint = point65(publicPointOfRecipient);
  const x = await ecdhX(d, e);
  const k = await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint));
  return aesOpen(k, nonce, ct, wrapAd(what, to, context));
}

// ---- MACs and signatures ----

/** `HMAC-SHA256(key, statement)`, 32 bytes (§4.9). */
export async function hmacSha256(key: Bytes, statement: Bytes): Promise<Bytes> {
  const k = await crypto.subtle.importKey('raw', key, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return new Uint8Array(await crypto.subtle.sign('HMAC', k, statement));
}

/** Whether a tag matches, compared without an early exit (§4.9: constant time). */
export async function macMatches(key: Bytes, statement: Bytes, tag: Bytes): Promise<boolean> {
  const want = await hmacSha256(key, statement);
  return bytesEqual(want, tag);
}

/** ECDSA P-256/SHA-256: `r ‖ s`, 64 bytes, which is WebCrypto's own signature format. */
export async function signStatement(privatePkcs8: Bytes, statement: Bytes): Promise<Bytes> {
  const key = await importEcdsaPrivate(privatePkcs8);
  return new Uint8Array(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, statement));
}

/**
 * Whether a signature verifies. A well-formed signature over another statement is `false`, not an
 * error; a malformed key is `bad_point` and a signature that is not 64 bytes, or whose `r` or `s`
 * is zero or not below the curve order, is `bad_signature` (§4.9, matching `seal_verify`).
 * WebCrypto answers `false` for both a malformed and a non-verifying signature, so the ranges are
 * checked here first. Either a signature or its negation verifies: only `R`'s x coordinate
 * matters, so no normalisation is needed.
 */
export async function verifyStatement(spki: Bytes, statement: Bytes, sig: Bytes): Promise<boolean> {
  const key = await importEcdsaPublic(spki);
  if (sig.length !== 64) throw new SealError('bad_signature');
  if (!inRange(sig.subarray(0, 32)) || !inRange(sig.subarray(32))) throw new SealError('bad_signature');
  try {
    return await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, sig, statement);
  } catch {
    throw new SealError('bad_signature');
  }
}

/** The order of P-256's base point (§4.9): `r` and `s` are in `[1, n)`. */
const CURVE_ORDER = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;

/** Whether 32 big-endian bytes are a scalar in `[1, n)`. */
function inRange(bytes: Bytes): boolean {
  let n = 0n;
  for (const b of bytes) n = (n << 8n) | BigInt(b);
  return n > 0n && n < CURVE_ORDER;
}

// ---- statement frames (layout, but the callers need them as bytes) ----

/** `"chorus-mac/1" 0x00 lp(purpose) lp(account) ‖ fields` (§4.9). */
export function macStatement(purpose: string, account: string, fields: Bytes): Bytes {
  return concat(utf8('chorus-mac/1'), new Uint8Array([0]), lpText(purpose), lpText(account), fields);
}

/** `"chorus-sig/1" 0x00 lp(purpose) lp(account) u32be(e) ‖ fields` (§4.9). */
export function sigStatement(purpose: string, account: string, e: number, fields: Bytes): Bytes {
  return concat(utf8('chorus-sig/1'), new Uint8Array([0]), lpText(purpose), lpText(account), u32be(e), fields);
}

/** A SHA-256 digest as base64url, the form a file's `hash` takes (§3.6). */
export async function sha256Text(bytes: Bytes): Promise<string> {
  return b64(await sha256(bytes));
}
