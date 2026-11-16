// The device's own P-256 keys (ENCRYPTION.md §4.9, §4.10): an ECDH key that opens ECIES wraps, and
// an ECDSA key that signs this account's statements.
//
// Both are made here with WebCrypto's `generateKey` and imported non-extractable, and each handle
// carries the public half beside the private key (the point and the canonical SPKI for the exchange
// key, the SPKI for the signing key). Nothing in the module derives a public key from a private one,
// so nothing has to export a private key at all: a 32-byte non-extractable key survives an
// IndexedDB clone, and so do the public bytes next to it.

import { concat } from './bytes';
import type { Bytes } from './bytes';
import {
  aesOpen,
  aesSeal,
  canonicalSpki,
  ecdhX,
  hkdf,
  importAesKey,
  importExchangePublic,
  importPointEcdh,
  importSigningPublic,
  nonce12,
  point65,
  pointOfPublic,
  signWith,
  spkiOfPublic,
  verifyWith,
  wrapAd,
} from './crypto';
import { SealError } from './errors';

const P256 = 'P-256' as const;

/** A device's ECDH key: the handle that opens ECIES wraps, and the public half others wrap to. */
export interface ExchangeKey extends ExchangePrivate {
  /** The canonical 91-byte SPKI, which is what `kid(Q)` and an ECIES recipient name (§4.9). */
  readonly spki: Bytes;
}

/** The two halves an ECIES open needs: the private handle and the point beside it. */
export interface ExchangePrivate {
  /** Non-extractable, `deriveBits` only. */
  readonly privateKey: CryptoKey;
  /** The 65-byte uncompressed point, `0x04 ‖ x ‖ y` (§4.9). */
  readonly publicPoint: Bytes;
}

/** A device's ECDSA key: the handle that signs, and the SPKI others verify with. */
export interface SigningKey extends SigningPrivate {
  /** The canonical 91-byte SPKI of the matching public key. */
  readonly spki: Bytes;
}

/** The half a signature needs. */
export interface SigningPrivate {
  /** Non-extractable, `sign` only. */
  readonly privateKey: CryptoKey;
}

/** A fresh ECDH key pair, the private half non-extractable. */
export async function generateExchangeKey(): Promise<ExchangeKey> {
  const pair = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: P256 }, false, [
    'deriveBits',
  ])) as CryptoKeyPair;
  const [publicPoint, spki] = await Promise.all([pointOfPublic(pair.publicKey), spkiOfPublic(pair.publicKey)]);
  canonicalSpki(spki);
  return { privateKey: pair.privateKey, publicPoint, spki };
}

/** A fresh ECDSA key pair, the private half non-extractable. */
export async function generateSigningKey(): Promise<SigningKey> {
  const pair = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: P256 }, false, ['sign'])) as CryptoKeyPair;
  const spki = await spkiOfPublic(pair.publicKey);
  canonicalSpki(spki);
  return { privateKey: pair.privateKey, spki };
}

export interface EciesWrapInput {
  /** The recipient's canonical SPKI (§4.9): 91 bytes, uncompressed. */
  recipient: Bytes;
  nonce: Bytes;
  /** The secret being wrapped: 32 bytes for a key, 33 for a Shamir share (§4.9). */
  secret: Bytes;
  what: string;
  to: string;
  /** The wrap's context bytes; absent is no context (§4.9). */
  context?: Bytes;
}

/**
 * An ECIES wrap to a recipient's public key, with a fresh ephemeral key pair made here:
 * `E (65) ‖ nonce ‖ AES-256-GCM(K, nonce, secret, wrap AD)` (§4.9). The ephemeral private key is
 * generated non-extractable and thrown away; its public point is what the wrap carries.
 */
export async function eciesWrap(input: EciesWrapInput): Promise<Bytes> {
  const pair = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: P256 }, false, [
    'deriveBits',
  ])) as CryptoKeyPair;
  const point = await pointOfPublic(pair.publicKey);
  return eciesWrapWith(pair.privateKey, point, input);
}

/**
 * The wrap under a caller's own ephemeral key. `eciesWrap` is this with a generated pair; a caller
 * that must fix `E` (a conformance vector pins the ephemeral scalar) supplies the key and its point.
 * Everything else — the ECDH x, the `E ‖ Q` salt, the HKDF label, the AES-GCM — is the same code.
 */
export async function eciesWrapWith(ephemeralPrivate: CryptoKey, ephemeralPoint: Bytes, input: EciesWrapInput): Promise<Bytes> {
  const point = point65(ephemeralPoint);
  const q = await importExchangePublic(input.recipient);
  const qPoint = await pointOfPublic(q);
  nonce12(input.nonce);
  const x = await ecdhX(ephemeralPrivate, q);
  const k = await importAesKey(await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint)), ['encrypt']);
  const ct = await aesSeal(k, input.nonce, input.secret, wrapAd(input.what, input.to, input.context ?? EMPTY));
  return concat(point, input.nonce, ct);
}

export interface EciesUnwrapInput {
  /** The device's own exchange key: the private half is never exported to find its point. */
  key: ExchangePrivate;
  wrapped: Bytes;
  what: string;
  to: string;
  /** The wrap's context bytes; absent is no context (§4.9). */
  context?: Bytes;
}

/** Open an ECIES wrap with the device's exchange key; `bad_point` for an `E` off the curve. */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<Bytes> {
  const wrapped = input.wrapped;
  if (wrapped.length < 65 + 12 + 16) throw new SealError('bad_length');
  const point = wrapped.slice(0, 65);
  const nonce = wrapped.slice(65, 77);
  const ct = wrapped.slice(77);
  const e = await importPointEcdh(point);
  const qPoint = point65(input.key.publicPoint);
  const x = await ecdhX(input.key.privateKey, e);
  const k = await importAesKey(await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint)), ['decrypt']);
  return aesOpen(k, nonce, ct, wrapAd(input.what, input.to, input.context ?? EMPTY));
}

/** The empty context of a wrap that has none. */
const EMPTY = new Uint8Array(0);

export interface SignInput {
  key: SigningPrivate;
  statement: Bytes;
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes (§4.9). */
export async function sign(input: SignInput): Promise<Bytes> {
  return signWith(input.key.privateKey, input.statement);
}

export interface VerifyInput {
  /** The signer's canonical SPKI, or an already imported public key handle. */
  key: Bytes | CryptoKey;
  statement: Bytes;
  signature: Bytes;
}

/**
 * Whether a signature verifies: `false` for a well-formed signature over another statement,
 * `bad_point` for a key that is not canonical and `bad_signature` for a malformed signature (§4.9).
 */
export async function verify(input: VerifyInput): Promise<boolean> {
  const key = input.key instanceof CryptoKey ? input.key : await importSigningPublic(input.key);
  return verifyWith(key, input.statement, input.signature);
}

/** A public key handle from a canonical SPKI, for a caller that verifies many statements. */
export async function importPublicKey(spki: Bytes): Promise<CryptoKey> {
  return importSigningPublic(spki);
}
