// The ciphers of ENCRYPTION.md §3 and §4.9, on WebCrypto only: AES-256-GCM, HKDF-SHA256, HMAC-
// SHA256, ECDH and ECDSA on P-256. Core implements the same bytes with Rust crates; the vectors in
// `fixtures/crypto/` are what proves the two agree.
//
// Everything that uses a key takes a `CryptoKey`, so no caller here has to hold a raw secret: the
// lower-level `importKey`/`generateKey` calls live in this file (`importAesKey`, the EC importers)
// and in `keys.ts`/`device.ts`, which are the only places a raw secret or a key pair is seen at all.
// A `CryptoKey` is what survives in IndexedDB (see `docs/ENCRYPTION.md` §4.10).
//
// Key material never leaves this module as text except where the API returns it on purpose (a key
// id, a wrap, a MAC, a signature). Nothing logs a key, a nonce or a plaintext.

import { b64, bytesEqual, concat, lp, lpText, sha256, u32be, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { SealError } from './errors';
import type { ContentHandle, SealHandle, WrapHandle } from './handles';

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
 * document entry names (`ephemeral ‖ recipient`), everything else leaves it empty. The input is
 * raw bytes by nature: it is the secret being *derived from*, not a key being used.
 */
export async function hkdf(input: Bytes, label: HkdfLabel, salt: Bytes = new Uint8Array(0)): Promise<Bytes> {
  const params = { name: 'HKDF', hash: 'SHA-256', salt: owned(salt), info: utf8(label) };
  const base = await crypto.subtle.importKey('raw', input, 'HKDF', false, ['deriveBits']);
  const bits = await crypto.subtle.deriveBits(params, base, 256);
  return new Uint8Array(bits);
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (22 characters). `S` is a
 * 32-byte secret, as everywhere a key is taken: another length is `bad_length`. */
export async function kidSecret(secret: Bytes): Promise<string> {
  return b64((await hkdf(key32(secret), 'chorus/v1/kid')).slice(0, 16));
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

/**
 * An AES-256-GCM key from 32 raw bytes, non-extractable and usable for `usages` only. The bytes are
 * already derived (an HKDF output, an unwrapped secret), never a key the caller keeps.
 */
export async function importAesKey(raw: Bytes, usages: KeyUsage[]): Promise<CryptoKey> {
  if (raw.length !== 32) throw new SealError('bad_length');
  return crypto.subtle.importKey('raw', raw, 'AES-GCM', false, usages);
}

/**
 * The key an AES-256-GCM operation may use, checked before any crypto: an AES-GCM key of 256 bits,
 * never another size and never an AES-128 key WebCrypto would happily use. A wrong size is
 * `bad_length`, the code core's `crypto::key32` gives a key that is not 32 bytes; a key that cannot
 * be used here — an extractable one (§4.10: nothing here may leave the device as bytes), or one
 * whose usages do not cover the operation — is `bad_key`.
 */
function gcmKey(key: CryptoKey, usage: KeyUsage): CryptoKey {
  const algorithm = key?.algorithm as AesKeyAlgorithm | undefined;
  if (algorithm?.name !== 'AES-GCM' || algorithm.length !== 256) throw new SealError('bad_length');
  if (key.extractable) throw new SealError('bad_key');
  if (!key.usages.includes(usage)) throw new SealError('bad_key');
  return key;
}

/**
 * The key of a purpose handle, checked at run time: the object must say the purpose this operation
 * takes, and its key must be usable for the usage. A handle that lost its purpose (or never had
 * one) is refused like a handle of the wrong purpose, because a seal key used as a wrap key would
 * write an envelope under the wrong HKDF label.
 */
function handleKey(handle: { purpose?: unknown; key?: unknown } | null | undefined, purposes: readonly string[], usage: KeyUsage): CryptoKey {
  if (!handle || typeof handle !== 'object') throw new SealError('bad_key');
  if (typeof handle.purpose !== 'string' || !purposes.includes(handle.purpose)) throw new SealError('bad_key');
  if (!(handle.key instanceof CryptoKey)) throw new SealError('bad_key');
  return gcmKey(handle.key, usage);
}

/** AES-256-GCM encrypt with a key already checked for its purpose and usage. */
async function gcmSeal(key: CryptoKey, nonce: Bytes, plain: Bytes, ad: Bytes): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: nonce, additionalData: ad, tagLength: 128 }, key, plain));
}

/** AES-GCM open with a key already checked; any mismatch is one answer, `open_failed` (§4.9). */
async function gcmOpen(key: CryptoKey, nonce: Bytes, sealed: Bytes, ad: Bytes): Promise<Bytes> {
  try {
    return new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: nonce, additionalData: ad, tagLength: 128 }, key, sealed));
  } catch {
    // wrong key, wrong associated data or a changed byte: one answer, no oracle (§4.9)
    throw new SealError('open_failed');
  }
}

/**
 * AES-256-GCM under a `seal` or `content` handle: ciphertext with the 16-byte tag WebCrypto appends
 * (§4.9). A `wrap` handle is refused here.
 */
export async function aesSeal(handle: SealHandle | ContentHandle, nonce: Bytes, plain: Bytes, ad: Bytes): Promise<Bytes> {
  // WebCrypto would hash a wrong-length IV rather than refuse it
  nonce12(nonce);
  return gcmSeal(handleKey(handle, ['seal', 'content'], 'encrypt'), nonce, plain, ad);
}

/**
 * AES-256-GCM open under a `seal` or `content` handle; any mismatch is one answer, `open_failed`
 * (§4.9).
 */
export async function aesOpen(handle: SealHandle | ContentHandle, nonce: Bytes, sealed: Bytes, ad: Bytes): Promise<Bytes> {
  // a wrong-length nonce or key is an argument error, never a failed open: checked outside the
  // `try`, so `bad_length` cannot be reported as `open_failed` (core's `aes_open` takes a typed
  // nonce and key, and the api refuses a wrong length with `bad_length` first)
  nonce12(nonce);
  return gcmOpen(handleKey(handle, ['seal', 'content'], 'decrypt'), nonce, sealed, ad);
}

/**
 * AES-256-GCM under a bare key that is not one of §4.10's held purposes: a file body key or an
 * ECIES key, whose HKDF label and associated data already keep it to its one use. A held seal,
 * wrap or content key goes through `aesSeal`/`wrapWith` instead, which check the purpose.
 */
export async function aesSealRaw(key: CryptoKey, nonce: Bytes, plain: Bytes, ad: Bytes): Promise<Bytes> {
  nonce12(nonce);
  return gcmSeal(gcmKey(key, 'encrypt'), nonce, plain, ad);
}

/** The open half of [`aesSealRaw`]; any mismatch is `open_failed`, and its lengths are checked too. */
export async function aesOpenRaw(key: CryptoKey, nonce: Bytes, sealed: Bytes, ad: Bytes): Promise<Bytes> {
  nonce12(nonce);
  return gcmOpen(gcmKey(key, 'decrypt'), nonce, sealed, ad);
}

/** `wrap AD = "chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)` (§4.9). */
export function wrapAd(what: string, to: string, context: Bytes): Bytes {
  return concat(utf8('chorus-wrap/1'), new Uint8Array([0]), lpText(what), lpText(to), lp(context));
}

/** An owned copy of a caller's bytes: what a public entry point works on across its awaits. */
export function owned(bytes: Bytes): Bytes {
  return new Uint8Array(bytes) as Bytes;
}

/** A symmetric wrap under a `wrap` handle: `nonce ‖ AES-256-GCM(key, nonce, secret, wrap AD)`. */
export async function wrapWith(
  handle: WrapHandle,
  nonce: Bytes,
  secret: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  nonce12(nonce);
  const key = handleKey(handle, ['wrap'], 'encrypt');
  // the frame repeats the nonce after the ciphertext completes, so it must be this call's own copy:
  // a caller reusing its buffer in between would get a wrap that cannot be opened (F4 A2)
  const iv = owned(nonce);
  const ad = wrapAd(what, to, context);
  return concat(iv, await gcmSeal(key, iv, secret, ad));
}

/** The secret of a symmetric wrap, as bytes: the caller decides what to do with it (§4.9). */
export async function unwrapWith(
  handle: WrapHandle,
  wrapped: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  if (wrapped.length < 12 + 16) throw new SealError('bad_length');
  const key = handleKey(handle, ['wrap'], 'decrypt');
  return gcmOpen(key, wrapped.slice(0, 12), wrapped.slice(12), wrapAd(what, to, context));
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

/** A 65-byte uncompressed point as given; `bad_point` otherwise. */
export function point65(point: Bytes): Bytes {
  if (point.length !== 65 || point[0] !== 0x04) throw new SealError('bad_point');
  return point;
}

/** A P-256 public key for ECDH from its canonical SPKI; `bad_point` when it is not one. */
export async function importExchangePublic(spki: Bytes): Promise<CryptoKey> {
  canonicalSpki(spki);
  try {
    return await crypto.subtle.importKey('spki', spki, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
  } catch {
    throw new SealError('bad_point');
  }
}

/** A P-256 private key for ECDH from its PKCS#8; `bad_key` when it is not one. Never extractable:
 *  a private key leaves this module only as the handle that holds it (§4.10). */
export async function importExchangePrivate(pkcs8: Bytes): Promise<CryptoKey> {
  try {
    return await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'ECDH', namedCurve: 'P-256' }, false, [
      'deriveBits',
    ]);
  } catch {
    throw new SealError('bad_key');
  }
}

/** An encoded point as a public ECDH key; a bad `E` in a wrap is `bad_point`. */
export async function importPointEcdh(point: Bytes): Promise<CryptoKey> {
  point65(point);
  try {
    return await crypto.subtle.importKey('raw', point, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
  } catch {
    throw new SealError('bad_point');
  }
}

/** A P-256 private key for signing from its PKCS#8; `bad_key` when it is not one. Never extractable,
 *  for the same reason as [`importExchangePrivate`]. */
export async function importSigningPrivate(pkcs8: Bytes): Promise<CryptoKey> {
  try {
    return await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'ECDSA', namedCurve: 'P-256' }, false, [
      'sign',
    ]);
  } catch {
    throw new SealError('bad_key');
  }
}

/** A P-256 public key for verification from its canonical SPKI; `bad_point` otherwise. */
export async function importSigningPublic(spki: Bytes): Promise<CryptoKey> {
  canonicalSpki(spki);
  try {
    return await crypto.subtle.importKey('spki', spki, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
  } catch {
    throw new SealError('bad_point');
  }
}

/** The 65-byte uncompressed point of a public key, exported as raw bytes. */
export async function pointOfPublic(key: CryptoKey): Promise<Bytes> {
  const point = new Uint8Array(await crypto.subtle.exportKey('raw', key));
  return point65(point);
}

/** The canonical 91-byte SPKI of a public key. */
export async function spkiOfPublic(key: CryptoKey): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.exportKey('spki', key));
}

/** ECDH on P-256: the x coordinate of `d·Q`, 32 bytes, zero-padded on the left (§4.9). */
export async function ecdhX(privateKey: CryptoKey, publicKey: CryptoKey): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.deriveBits({ name: 'ECDH', public: publicKey }, privateKey, 256));
}

// ---- MACs and signatures ----

/** An HMAC-SHA256 key from its raw bytes, non-extractable and `sign` only (§4.9's `Kmac`). */
export async function importHmacKey(raw: Bytes): Promise<CryptoKey> {
  // checked here rather than left to WebCrypto: an empty key is a `DOMException` there, and a
  // 16-byte key would be used silently, while `Kmac` is 32 bytes (§4.9)
  key32(raw);
  return crypto.subtle.importKey('raw', raw, { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
}

/**
 * The key an HMAC may use: `Kmac`'s 32 bytes, non-extractable. A key of another size is
 * `bad_length`, as core's api refuses one; an extractable key is `bad_key`.
 */
function hmacKey(key: CryptoKey): CryptoKey {
  const algorithm = key.algorithm as HmacKeyAlgorithm;
  if (algorithm?.name !== 'HMAC' || algorithm.hash?.name !== 'SHA-256' || algorithm.length !== 256) {
    throw new SealError('bad_length');
  }
  if (key.extractable) throw new SealError('bad_key');
  return key;
}

/** `HMAC-SHA256(key, statement)`, 32 bytes (§4.9). */
export async function hmacSha256(key: CryptoKey, statement: Bytes): Promise<Bytes> {
  hmacKey(key);
  return new Uint8Array(await crypto.subtle.sign('HMAC', key, statement));
}

/**
 * Whether a tag matches, compared without an early exit (§4.9: constant time). A tag that is not
 * 32 bytes is not the one that was made, so it is `false`, not an error.
 */
export async function macMatches(key: CryptoKey, statement: Bytes, tag: Bytes): Promise<boolean> {
  const expected = owned(tag);
  return bytesEqual(await hmacSha256(key, statement), expected);
}

/** ECDSA P-256/SHA-256: `r ‖ s`, 64 bytes, which is WebCrypto's own signature format. */
export async function signWith(key: CryptoKey, statement: Bytes): Promise<Bytes> {
  return new Uint8Array(await crypto.subtle.sign({ name: 'ECDSA', hash: 'SHA-256' }, key, statement));
}

/**
 * Whether a signature verifies under a public key handle. A well-formed signature over another
 * statement is `false`, not an error; a signature that is not 64 bytes, or whose `r` or `s` is zero
 * or not below the curve order, is `bad_signature` (§4.9, matching `seal_verify`). WebCrypto
 * answers `false` for both a malformed and a non-verifying signature, so the ranges are checked
 * here first. Either a signature or its negation verifies: only `R`'s x coordinate matters, so no
 * normalisation is needed.
 */
export async function verifyWith(key: CryptoKey, statement: Bytes, sig: Bytes): Promise<boolean> {
  signatureShape(sig);
  try {
    return await crypto.subtle.verify({ name: 'ECDSA', hash: 'SHA-256' }, key, sig, statement);
  } catch {
    throw new SealError('bad_signature');
  }
}

/**
 * A signature argument's own checks, without a key: 64 bytes and `r`, `s` in `[1, n)`. Separate
 * from [`verifyWith`] so a caller can refuse a malformed signature *before* it compares the key a
 * statement must be signed by (the one refusal order).
 */
export function signatureShape(sig: Bytes): Bytes {
  if (sig.length !== 64) throw new SealError('bad_signature');
  if (!inRange(sig.subarray(0, 32)) || !inRange(sig.subarray(32))) throw new SealError('bad_signature');
  return sig;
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
