// The ciphers of ENCRYPTION.md §3 and §4.9, on WebCrypto only: AES-256-GCM, HKDF-SHA256, HMAC-
// SHA256, ECDH and ECDSA on P-256. Core implements the same bytes with Rust crates; the vectors in
// `fixtures/crypto/` are what proves the two agree.
//
// Everything that uses a key takes a handle, so no caller here has to hold a raw secret: the
// lower-level `importKey`/`generateKey` calls live in this file (the EC importers) and in
// `handles.ts`/`device.ts`, which are the only places a raw secret or a key pair is seen at all.
// A handle is what survives in IndexedDB by way of the keyring, which keeps the key and rebuilds the
// handle (§4.10).
//
// Key material never leaves this module as text except where the API returns it on purpose (a key
// id, a wrap, a MAC, a signature). Nothing logs a key, a nonce or a plaintext.

import { b64, bytesEqual, checkedLength, clearBytes, concat, copy, lp, lpText, sha256, u32be, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { SealError } from './errors';
import { attachedLength, checkKeyShape } from './boundary';
import type { KeyShape } from './boundary';
import { aesHandle, isHandleOf, keyOf } from './handles';
import type { ContentHandle, KeyPurpose, PurposeHandle, SealHandle, WrapHandle } from './handles';

/**
 * The saltless labels of §4.9, the ones `seal_hkdf` takes (core's `Label::ALL`). ECIES's label is
 * not among them: it derives with the salt `E ‖ Q` and has an entry point of its own, so a caller
 * asking for it here is `unknown_label`, as core answers (lbf4 H2).
 */
export const HKDF_LABELS = [
  'chorus/v1/seal',
  'chorus/v1/wrap',
  'chorus/v1/kid',
  'chorus/v1/account-private',
  'chorus/v1/keyring',
  'chorus/v1/account-mac',
  'chorus/v1/link',
  'chorus/v1/recovery-code',
  'chorus/v1/approve',
  'chorus/v1/token',
  'chorus/v1/file',
  'chorus/v1/thumb',
] as const;

export type HkdfLabel = (typeof HKDF_LABELS)[number];

/** ECIES's HKDF label (§4.9), used only with its salt `E ‖ Q` and never through [`parseLabel`]. */
export const ECIES_LABEL = 'chorus/v1/ecies' as const;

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
export async function hkdf(input: Bytes, label: HkdfLabel | typeof ECIES_LABEL, salt: Bytes = new Uint8Array(0)): Promise<Bytes> {
  const saltBytes = copy(salt);
  try {
    // WebCrypto captures the IKM during importKey. The salt is used after import finishes.
    const base = await crypto.subtle.importKey('raw', input, 'HKDF', false, ['deriveBits']);
    const bits = await crypto.subtle.deriveBits(
      { name: 'HKDF', hash: 'SHA-256', salt: saltBytes, info: utf8(label) }, base, 256,
    );
    return new Uint8Array(bits);
  } finally {
    saltBytes.fill(0);
  }
}

/**
 * Derive an AES handle and clear the temporary derived key bytes after importing them. The usage
 * list is read before the derivation yields: the import runs after it, and a caller that reuses
 * its array meanwhile must not change what the key may do.
 */
export async function deriveAesHandle<P extends KeyPurpose>(
  purpose: P, input: Bytes, label: HkdfLabel | typeof ECIES_LABEL, usages: readonly KeyUsage[], salt?: Bytes,
): Promise<PurposeHandle<P>> {
  const wanted: KeyUsage[] = [];
  for (let i = 0, n = usages.length; i < n; i++) wanted.push(usages[i]);
  const bits = await hkdf(input, label, salt);
  try {
    return await aesHandle(purpose, bits, wanted);
  } finally {
    bits.fill(0);
  }
}

/** The first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (§4.9). */
export async function kidSecret(secret: Bytes): Promise<string> {
  const bits = await hkdf(key32(secret), 'chorus/v1/kid');
  try {
    return b64(bits.subarray(0, 16));
  } finally {
    bits.fill(0);
  }
}

/**
 * A key argument: exactly 32 bytes, `bad_length` otherwise (core's `crypto::key32`). The length is
 * the intrinsic one (`attachedLength`), so a `Uint8Array` from another realm is a key, and a Proxy
 * or a detached view is refused without running a trap (laneB F9, Neon 5).
 */
export function key32(raw: Bytes): Bytes {
  if (attachedLength(raw) !== 32) throw new SealError('bad_length');
  return raw;
}

/** A nonce argument: exactly 12 bytes, `bad_length` otherwise, measured as {@link key32}. */
export function nonce12(raw: Bytes): Bytes {
  if (attachedLength(raw) !== 12) throw new SealError('bad_length');
  return raw;
}

/**
 * The key behind a handle, checked before any crypto: the object must be a handle this module made
 * (`keyOf` finds a key only for those), its purpose must be one this operation takes, and its key
 * must be usable — AES-GCM of 256 bits, never an AES-128 key WebCrypto would happily use, never an
 * exportable one (§4.10), and carrying the usage about to be used. A wrong size is `bad_length`,
 * the code core's `crypto::key32` gives a key that is not 32 bytes; everything else is `bad_key`.
 */
function handleKey(handle: unknown, purposes: readonly KeyPurpose[], usage: KeyUsage): CryptoKey {
  const key = keyOf(handle);
  if (!key) throw new SealError('bad_key');
  if (!purposes.some((purpose) => isHandleOf(handle, purpose))) throw new SealError('bad_key');
  const checked = checkKeyShape(key, {
    type: 'secret',
    algorithm: 'AES-GCM',
    length: 256,
    usages: [usage],
    extractable: false,
  });
  if (checked === 'bad_length') throw new SealError('bad_length');
  if (checked !== 'ok') throw new SealError('bad_key');
  return key;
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
  checkedLength(secret);
  const ad = wrapAd(what, to, context);
  const iv = copy(nonce);
  try {
    // WebCrypto consumes the secret synchronously. The private IV also supplies the prefix.
    return concat(iv, await gcmSeal(key, iv, secret, ad));
  } finally {
    clearBytes(iv, ad);
  }
}

/** The secret of a symmetric wrap, as bytes: the caller decides what to do with it (§4.9). */
export async function unwrapWith(
  handle: WrapHandle,
  wrapped: Bytes,
  what: string,
  to: string,
  context: Bytes,
): Promise<Bytes> {
  if (checkedLength(wrapped) < 12 + 16) throw new SealError('bad_length');
  const key = handleKey(handle, ['wrap'], 'decrypt');
  const ad = wrapAd(what, to, context);
  try {
    return await gcmOpen(key, wrapped.subarray(0, 12), wrapped.subarray(12), ad);
  } finally {
    ad.fill(0);
  }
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

const HMAC_KEY_SHAPE: KeyShape = {
  type: 'secret',
  algorithm: 'HMAC',
  hash: 'SHA-256',
  length: 256,
  usages: ['sign'],
  extractable: false,
};

/**
 * The key an HMAC may use: a real `CryptoKey` (§4.9's `Kmac`), 32 bytes of HMAC-SHA256,
 * non-extractable and able to sign. A wrong size is `bad_length`; anything else is `bad_key` —
 * including an object that merely looks like a key, and a key imported with `verify` only, which
 * could check a tag but never make one.
 */
function hmacKey(key: CryptoKey | unknown): CryptoKey {
  const checked = checkKeyShape(key, HMAC_KEY_SHAPE);
  if (checked === 'bad_length') throw new SealError('bad_length');
  if (checked !== 'ok') throw new SealError('bad_key');
  return key as CryptoKey;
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
  // core's order: the key, the statement, then the tag. Only a 32-byte tag can match, so only one
  // is copied; any other length is measured (intrinsically) and answers false without a copy.
  hmacKey(key);
  checkedLength(statement);
  const expected = checkedLength(tag) === 32 ? copy(tag) : undefined;
  let actual: Bytes | undefined;
  try {
    actual = await hmacSha256(key, statement);
    return expected !== undefined && bytesEqual(actual, expected);
  } finally {
    clearBytes(expected, actual);
  }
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
