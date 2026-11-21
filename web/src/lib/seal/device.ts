// The device's own P-256 keys (ENCRYPTION.md §4.9, §4.10): an ECDH key that opens ECIES wraps, and
// an ECDSA key that signs this account's statements.
//
// Both are made here with WebCrypto's `generateKey` and imported non-extractable, and each handle
// carries the public half beside the private key (the point and the canonical SPKI for the exchange
// key, the SPKI for the signing key). Nothing in the module derives a public key from a private one,
// so nothing has to export a private key at all: a 32-byte non-extractable key survives an
// IndexedDB clone, and so do the public bytes next to it.

import { checkedLength, clearBytes, concat, copy } from './bytes';
import type { Bytes } from './bytes';
import {
  aesOpen,
  aesSeal,
  canonicalSpki,
  ecdhX,
  deriveAesHandle,
  ECIES_LABEL,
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
import type { ContentHandle } from './handles';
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
  const held = snapshotWrap(input);
  let point: Bytes | undefined;
  try {
    const pair = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: P256 }, false, [
      'deriveBits',
    ])) as CryptoKeyPair;
    point = await pointOfPublic(pair.publicKey);
    return await wrapPrepared(pair.privateKey, point, held);
  } finally {
    clearBytes(point, held.recipient, held.nonce, held.secret, held.ad);
  }
}

function snapshotWrap({ recipient, nonce, secret, what, to, context }: EciesWrapInput) {
  nonce12(nonce);
  const ad = wrapAd(what, to, context ?? EMPTY);
  // a recipient is exactly the 91-byte SPKI: measured (intrinsically) before it is copied, so an
  // oversized one is never duplicated, and its prefix is checked on the copy
  if (checkedLength(recipient) !== 91) throw new SealError('bad_point');
  const spki = canonicalSpki(copy(recipient));
  return { recipient: spki, nonce: copy(nonce), secret: copy(secret), ad };
}

/** The same wrap with a supplied ephemeral key and point, for a deterministic conformance vector. */
export async function eciesWrapWith(ephemeralPrivate: CryptoKey, ephemeralPoint: Bytes, input: EciesWrapInput): Promise<Bytes> {
  point65(ephemeralPoint);
  const held = snapshotWrap(input);
  const point = copy(ephemeralPoint);
  try {
    return await wrapPrepared(ephemeralPrivate, point, held);
  } finally {
    clearBytes(point, held.recipient, held.nonce, held.secret, held.ad);
  }
}

async function wrapPrepared(
  ephemeralPrivate: CryptoKey,
  point: Bytes,
  { recipient, nonce, secret, ad }: ReturnType<typeof snapshotWrap>,
): Promise<Bytes> {
  const q = await importExchangePublic(recipient);
  const qPoint = await pointOfPublic(q);
  try {
    const key = await eciesKey(ephemeralPrivate, q, point, qPoint, 'encrypt');
    const ct = await aesSeal(key, nonce, secret, ad);
    return concat(point, nonce, ct);
  } finally {
    qPoint.fill(0);
  }
}

/**
 * The vector adapter's form (`raw.ts`): the wrap under a supplied ephemeral key and an already
 * imported recipient, with input bytes the adapter decoded itself. The recipient is imported before
 * the nonce is checked, which is the order core's `seal_ecies_wrap` refuses them in (F4 stage 0).
 */
export async function eciesWrapWithKey(
  ephemeralPrivate: CryptoKey,
  point: Bytes,
  q: CryptoKey,
  input: { nonce: Bytes; secret: Bytes; what: string; to: string; context: Bytes },
): Promise<Bytes> {
  // exported, so its own copies are taken before the first await (lbf4 H4); the nonce's length is
  // still judged after the recipient, core's order
  const { what, to } = input;
  const ephemeral = copy(point);
  const nonce = copy(input.nonce);
  const secret = copy(input.secret);
  const context = copy(input.context);
  let qPoint: Bytes | undefined;
  try {
    qPoint = await pointOfPublic(q);
    nonce12(nonce);
    const key = await eciesKey(ephemeralPrivate, q, ephemeral, qPoint, 'encrypt');
    const ct = await aesSeal(key, nonce, secret, wrapAd(what, to, context));
    return concat(ephemeral, nonce, ct);
  } finally {
    clearBytes(qPoint, ephemeral, nonce, secret, context);
  }
}

async function eciesKey(
  privateKey: CryptoKey, publicKey: CryptoKey, ephemeral: Bytes, recipient: Bytes, usage: 'encrypt' | 'decrypt',
): Promise<ContentHandle> {
  const salt = concat(ephemeral, recipient);
  let x: Bytes | undefined;
  try {
    x = await ecdhX(privateKey, publicKey);
    return await deriveAesHandle('content', x, ECIES_LABEL, [usage], salt);
  } finally {
    clearBytes(salt, x);
  }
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
  const { key: { privateKey, publicPoint }, wrapped, what, to, context } = input;
  // measured before anything is copied: not bytes is `bad_input`, a short wrap `bad_length`, a
  // recipient point of another size `bad_point` (b2-f3 H4)
  if (checkedLength(wrapped) < 65 + 12 + 16) throw new SealError('bad_length');
  if (checkedLength(publicPoint) !== 65) throw new SealError('bad_point');
  const contextBytes = copy(context ?? EMPTY);
  let ad: Bytes | undefined;
  let qPoint: Bytes | undefined;
  let snapshot: Bytes | undefined;
  try {
    // the AD, and so the checks of `what` and `to`, before the first await: core reads its text
    // arguments before it touches the point
    ad = wrapAd(what, to, contextBytes);
    qPoint = copy(publicPoint);
    snapshot = copy(wrapped);
    const point = snapshot.subarray(0, 65);
    const e = await importPointEcdh(point);
    point65(qPoint);
    const key = await eciesKey(privateKey, e, point, qPoint, 'decrypt');
    return await aesOpen(key, snapshot.subarray(65, 77), snapshot.subarray(77), ad);
  } finally {
    clearBytes(qPoint, snapshot, contextBytes, ad);
  }
}

/**
 * Open an ECIES wrap that carries a secret which is not a key: the 33-byte Shamir share of a
 * `key.recovery` is the one §4.9 wraps with ECIES. A 32-byte secret is a symmetric key and comes
 * back as a handle through [`eciesUnwrapKey`], so this refuses it (`bad_length`) — no caller of this
 * module can obtain a held key's bytes. `bad_point` for an `E` off the curve.
 */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<Bytes> {
  const secret = await eciesUnwrapRaw(input);
  if (secret.length === 32) {
    secret.fill(0);
    throw new SealError('bad_length');
  }
  return secret;
}

/**
 * Open an ECIES wrap that carries a 32-byte symmetric key — a root, a space key, an audience or
 * item key — as the handle a device keeps (§4.10): the bytes never leave this call.
 */
export async function eciesUnwrapKey(input: EciesUnwrapInput): Promise<SealKey> {
  const secret = await eciesUnwrapRaw(input);
  try {
    return await importSecret(secret);
  } finally {
    secret.fill(0);
  }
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
  // every argument measured before anything is copied or awaited (b2-f3 H4): the key (when it is
  // an SPKI, its canonical form) first, as core reads it first, then that the statement and the
  // signature are bytes; the signature's shape is judged after the key's point, in `verifyWith`
  if (!(key instanceof CryptoKey)) {
    checkedLength(key);
    canonicalSpki(key);
  }
  checkedLength(statement);
  checkedLength(signature);
  if (key instanceof CryptoKey) return verifyWith(key, statement, signature);

  const statementBytes = copy(statement);
  const signatureBytes = copy(signature);
  try {
    const publicKey = await importSigningPublic(key);
    return await verifyWith(publicKey, statementBytes, signatureBytes);
  } finally {
    clearBytes(statementBytes, signatureBytes);
  }
}

/** A public key handle from a canonical SPKI, for a caller that verifies many statements. */
export async function importPublicKey(spki: Bytes): Promise<CryptoKey> {
  return importSigningPublic(spki);
}
