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
  importExchangePublic,
  importPointEcdh,
  importSigningPublic,
  nonce12,
  owned,
  point65,
  pointOfPublic,
  signWith,
  spkiOfPublic,
  verifyWith,
  wrapAd,
} from './crypto';
import { aesHandle } from './handles';
import { importSecret } from './keys';
import type { SealKey } from './keys';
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
 *
 * The input is taken before the key pair is generated and the secret's copy is dropped afterwards:
 * a caller that clears its secret (or reuses its nonce buffer) as soon as the call starts must still
 * get the wrap of the key it passed (F4 A2).
 */
export async function eciesWrap(input: EciesWrapInput): Promise<Bytes> {
  const owned = ownEciesInput(input);
  try {
    const pair = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: P256 }, false, [
      'deriveBits',
    ])) as CryptoKeyPair;
    const point = await pointOfPublic(pair.publicKey);
    return await eciesWrapOwned(pair.privateKey, point, owned);
  } finally {
    owned.secret.fill(0);
  }
}

/**
 * The wrap under a caller's own ephemeral key. `eciesWrap` is this with a generated pair; a caller
 * that must fix `E` (a conformance vector pins the ephemeral scalar) supplies the key and its point.
 * Everything else — the ECDH x, the `E ‖ Q` salt, the HKDF label, the AES-GCM — is the same code.
 */
export async function eciesWrapWith(ephemeralPrivate: CryptoKey, ephemeralPoint: Bytes, input: EciesWrapInput): Promise<Bytes> {
  const snapshot = ownEciesInput(input);
  try {
    return await eciesWrapOwned(ephemeralPrivate, owned(ephemeralPoint), snapshot);
  } finally {
    snapshot.secret.fill(0);
  }
}

/** A wrap input's own bytes: what the awaits below read, never the caller's buffers. */
interface OwnedEciesWrap {
  recipient: Bytes;
  nonce: Bytes;
  secret: Bytes;
  what: string;
  to: string;
  context: Bytes;
}

function ownEciesInput(input: EciesWrapInput): OwnedEciesWrap {
  return {
    recipient: owned(input.recipient),
    nonce: owned(input.nonce),
    secret: owned(input.secret),
    what: input.what,
    to: input.to,
    context: input.context === undefined ? EMPTY : owned(input.context),
  };
}

async function eciesWrapOwned(ephemeralPrivate: CryptoKey, ephemeralPoint: Bytes, input: OwnedEciesWrap): Promise<Bytes> {
  const point = point65(ephemeralPoint);
  const q = await importExchangePublic(input.recipient);
  return eciesWrapWithKey(ephemeralPrivate, point, q, input);
}

/** Wrap using an already imported recipient and owned input bytes. */
export async function eciesWrapWithKey(
  ephemeralPrivate: CryptoKey,
  point: Bytes,
  q: CryptoKey,
  input: Omit<OwnedEciesWrap, 'recipient'>,
): Promise<Bytes> {
  const qPoint = await pointOfPublic(q);
  nonce12(input.nonce);
  const x = await ecdhX(ephemeralPrivate, q);
  const k = await aesHandle('content', await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint)), ['encrypt']);
  const ct = await aesSeal(k, input.nonce, input.secret, wrapAd(input.what, input.to, input.context));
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

/**
 * Open an ECIES wrap and hand back the secret as bytes — internal: a 32-byte secret is a symmetric
 * key, and the public [`eciesUnwrap`] refuses to hand one out. This form is what
 * [`eciesUnwrapKey`] and the vector adapter (`raw.ts`) use.
 */
export async function eciesUnwrapRaw(input: EciesUnwrapInput): Promise<Bytes> {
  const { key, wrapped, what, to, context } = input;
  if (wrapped.length < 65 + 12 + 16) throw new SealError('bad_length');
  const point = wrapped.slice(0, 65);
  const nonce = wrapped.slice(65, 77);
  const ct = wrapped.slice(77);
  const privateKey = key.privateKey;
  const publicPoint = owned(key.publicPoint);
  const contextBytes = context === undefined ? EMPTY : owned(context);
  const e = await importPointEcdh(point);
  const qPoint = point65(publicPoint);
  const x = await ecdhX(privateKey, e);
  const k = await aesHandle('content', await hkdf(x, 'chorus/v1/ecies', concat(point, qPoint)), ['decrypt']);
  return aesOpen(k, nonce, ct, wrapAd(what, to, contextBytes));
}

/**
 * Open an ECIES wrap that carries a secret which is not a key: the 33-byte Shamir share of a
 * `key.recovery` is the one §4.9 wraps with ECIES. A 32-byte secret is a symmetric key and comes
 * back as a handle through [`eciesUnwrapKey`], so this refuses it (`bad_length`) — no caller of this
 * module can obtain a held key's bytes. `bad_point` for an `E` off the curve.
 */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<Bytes> {
  const secret = await eciesUnwrapRaw(input);
  if (secret.length === 32) throw new SealError('bad_length');
  return secret;
}

/**
 * Open an ECIES wrap that carries a 32-byte symmetric key — a root, a space key, an audience or
 * item key — as the handle a device keeps (§4.10): the bytes never leave this call.
 */
export async function eciesUnwrapKey(input: EciesUnwrapInput): Promise<SealKey> {
  const secret = await eciesUnwrapRaw(input);
  if (secret.length !== 32) throw new SealError('bad_length');
  return importSecret(secret);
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
  const { key, statement, signature } = input;
  if (key instanceof CryptoKey) return verifyWith(key, statement, signature);
  const message = owned(statement);
  const sig = owned(signature);
  return verifyWith(await importSigningPublic(key), message, sig);
}

/** A public key handle from a canonical SPKI, for a caller that verifies many statements. */
export async function importPublicKey(spki: Bytes): Promise<CryptoKey> {
  return importSigningPublic(spki);
}
