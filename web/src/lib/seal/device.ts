// The device's own P-256 keys (ENCRYPTION.md §4.9, §4.10): an ECDH key that opens ECIES wraps, and
// an ECDSA key that signs this account's statements.
//
// Both are made here with WebCrypto's `generateKey` and imported non-extractable, and each handle
// carries the public half beside the private key (the point and the canonical SPKI for the exchange
// key, the SPKI for the signing key). Nothing in the module derives a public key from a private one,
// so nothing has to export a private key at all: a 32-byte non-extractable key survives an
// IndexedDB clone, and so do the public bytes next to it.

import { clearBytes, concat } from './bytes';
import { inputs, isCryptoKey, isKeyOfShape } from './boundary';
import type { Inputs, KeyShape } from './boundary';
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
  const i = inputs();
  try {
    const held = snapshotWrap(i, input);
    const pair = (await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: P256 }, false, [
      'deriveBits',
    ])) as CryptoKeyPair;
    const point = i.own(await pointOfPublic(pair.publicKey));
    return await wrapPrepared(i, pair.privateKey, point, held);
  } finally {
    i.clear();
  }
}

/** An ECIES wrap's input in the call's scope: every copy, the secret's included, is cleared by it. */
function snapshotWrap(i: Inputs, input: EciesWrapInput) {
  const o = i.record(input, ['recipient', 'nonce', 'secret', 'what', 'to', 'context']);
  const nonce = nonce12(i.bytes(o.nonce));
  const ad = i.own(wrapAd(i.text(o.what), i.text(o.to), i.optBytes(o.context)));
  // a recipient is exactly the 91-byte SPKI: measured (intrinsically) before it is copied, so an
  // oversized one is never duplicated, and its prefix is checked on the copy
  if (i.measure(o.recipient) !== 91) throw new SealError('bad_point');
  const recipient = canonicalSpki(i.bytes(o.recipient));
  const secret = i.bytes(o.secret);
  return { recipient, nonce, secret, ad };
}

/** The same wrap with a supplied ephemeral key and point, for a deterministic conformance vector. */
export async function eciesWrapWith(ephemeralPrivate: CryptoKey, ephemeralPoint: Bytes, input: EciesWrapInput): Promise<Bytes> {
  const i = inputs();
  try {
    const privateKey = cryptoKeyOf(ephemeralPrivate, EXCHANGE_PRIVATE);
    const point = point65(i.bytes(ephemeralPoint));
    const held = snapshotWrap(i, input);
    return await wrapPrepared(i, privateKey, point, held);
  } finally {
    i.clear();
  }
}

async function wrapPrepared(
  i: Inputs,
  ephemeralPrivate: CryptoKey,
  point: Bytes,
  { recipient, nonce, secret, ad }: ReturnType<typeof snapshotWrap>,
): Promise<Bytes> {
  const q = await importExchangePublic(recipient);
  const qPoint = i.own(await pointOfPublic(q));
  const key = await eciesKey(ephemeralPrivate, q, point, qPoint, 'encrypt');
  const ct = await aesSeal(key, nonce, secret, ad);
  return concat(point, nonce, ct);
}

/**
 * The vector adapter's form (`raw.ts`): the wrap under a supplied ephemeral key and an already
 * imported recipient. The recipient is imported before the nonce is checked, which is the order
 * core's `seal_ecies_wrap` refuses them in (F4 stage 0), so the nonce's length is judged after the
 * first await, on the copy the boundary took before it.
 */
export async function eciesWrapWithKey(
  ephemeralPrivate: CryptoKey,
  point: Bytes,
  q: CryptoKey,
  input: { nonce: Bytes; secret: Bytes; what: string; to: string; context: Bytes },
): Promise<Bytes> {
  // every input, the secret included, is copied inside the cleanup scope (Astra 10)
  const i = inputs();
  try {
    const privateKey = cryptoKeyOf(ephemeralPrivate, EXCHANGE_PRIVATE);
    const recipient = cryptoKeyOf(q, EXCHANGE_PUBLIC);
    const ephemeral = i.bytes(point);
    const o = i.record(input, ['nonce', 'secret', 'what', 'to', 'context']);
    const nonce = i.bytes(o.nonce);
    const secret = i.bytes(o.secret);
    const ad = i.own(wrapAd(i.text(o.what), i.text(o.to), i.optBytes(o.context)));
    const qPoint = i.own(await pointOfPublic(recipient));
    nonce12(nonce);
    const key = await eciesKey(privateKey, recipient, ephemeral, qPoint, 'encrypt');
    const ct = await aesSeal(key, nonce, secret, ad);
    return concat(ephemeral, nonce, ct);
  } finally {
    i.clear();
  }
}

/**
 * A `CryptoKey` argument, or `bad_key`: an object that is not a key is no key, and neither is a
 * Proxy, whatever its traps do (`isCryptoKey` runs none). A real key is then judged by its shape —
 * half, algorithm, curve, usages and extractability — before WebCrypto is handed it, so another
 * algorithm's key is `bad_key` rather than a raw `DOMException` from `deriveBits`/`sign` (laneB F8,
 * Neon 2).
 */
function cryptoKeyOf(value: unknown, shape: KeyShape): CryptoKey {
  if (!isKeyOfShape(value, shape)) throw new SealError('bad_key');
  return value;
}

/** The exchange private half: P-256 ECDH, `deriveBits` only, never extractable (§4.9, §4.10). */
const EXCHANGE_PRIVATE: KeyShape = {
  type: 'private', algorithm: 'ECDH', namedCurve: P256, usages: ['deriveBits'], extractable: false,
};

/** The signing private half: P-256 ECDSA, `sign` only, never extractable (§4.9, §4.10). */
const SIGNING_PRIVATE: KeyShape = {
  type: 'private', algorithm: 'ECDSA', namedCurve: P256, usages: ['sign'], extractable: false,
};

/** A signing public handle: P-256 ECDSA, `verify` (§4.9). It may be extractable either way. */
const SIGNING_PUBLIC: KeyShape = { type: 'public', algorithm: 'ECDSA', namedCurve: P256, usages: ['verify'] };

/** An exchange public handle: P-256 ECDH, `deriveBits`' public half carries no usage (§4.9), extractable for `exportKey('raw')`. */
const EXCHANGE_PUBLIC: KeyShape = {
  type: 'public',
  algorithm: 'ECDH',
  namedCurve: P256,
  usages: [],
  extractable: true,
};

/**
 * The vector adapter's exchange private key: `raw.ts` derives the public point from a fixture's
 * PKCS#8 when the vector carries no point, which needs an extractable import. Nothing in the app
 * hands an extractable private key to these operations; only this opt-in accepts one.
 */
const EXCHANGE_PRIVATE_FIXTURE: KeyShape = { ...EXCHANGE_PRIVATE, extractable: undefined };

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
 *
 * `fixture` is the vector adapter's opt-in for an extractable exchange key: a vector carries only a
 * PKCS#8, so `raw.ts` derives its public point there. Every app path leaves it off, and an
 * extractable private key is then `bad_key` (§4.10).
 */
export async function eciesUnwrapRaw(input: EciesUnwrapInput, fixture = false): Promise<Bytes> {
  const i = inputs();
  try {
    const o = i.record(input, ['key', 'wrapped', 'what', 'to', 'context']);
    const k = i.record(o.key, ['privateKey', 'publicPoint']);
    // measured before anything is copied: not bytes is `bad_input`, a short wrap `bad_length`, a
    // recipient point of another size `bad_point` (b2-f3 H4)
    if (i.measure(o.wrapped) < 65 + 12 + 16) throw new SealError('bad_length');
    if (i.measure(k.publicPoint) !== 65) throw new SealError('bad_point');
    // the AD, and so the checks of `what` and `to`, before the first await: core reads its text
    // arguments before it touches the point
    const ad = i.own(wrapAd(i.text(o.what), i.text(o.to), i.optBytes(o.context)));
    const qPoint = i.bytes(k.publicPoint);
    const snapshot = i.bytes(o.wrapped);
    const privateKey = cryptoKeyOf(k.privateKey, fixture ? EXCHANGE_PRIVATE_FIXTURE : EXCHANGE_PRIVATE);
    const point = snapshot.subarray(0, 65);
    const e = await importPointEcdh(point);
    point65(qPoint);
    const key = await eciesKey(privateKey, e, point, qPoint, 'decrypt');
    return await aesOpen(key, snapshot.subarray(65, 77), snapshot.subarray(77), ad);
  } finally {
    i.clear();
  }
}

/**
 * Open an ECIES wrap that carries a secret which is not a key: the 33-byte Shamir share of a
 * `key.recovery` is the one §4.9 wraps with ECIES. A 32-byte secret is a symmetric key and comes
 * back as a handle through [`eciesUnwrapKey`], so this refuses it (`bad_length`) — no caller of this
 * module can obtain a held key's bytes. `bad_point` for an `E` off the curve.
 */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<Bytes> {
  // the boundary is `eciesUnwrapRaw`'s, which runs to its first await before this one yields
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

export interface SignInput {
  key: SigningPrivate;
  statement: Bytes;
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes (§4.9). */
export async function sign(input: SignInput): Promise<Bytes> {
  // the statement is bytes, checked and copied like every other (Hydrogen 4)
  const i = inputs();
  try {
    const o = i.record(input, ['key', 'statement']);
    const privateKey = cryptoKeyOf(i.record(o.key, ['privateKey']).privateKey, SIGNING_PRIVATE);
    const statement = i.bytes(o.statement);
    return await signWith(privateKey, statement);
  } finally {
    i.clear();
  }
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
  const i = inputs();
  try {
    const o = i.record(input, ['key', 'statement', 'signature']);
    // every argument measured before anything is copied or awaited (b2-f3 H4): the key (when it is
    // an SPKI, its canonical form) first, as core reads it first, then the statement and the
    // signature are bytes. A signature that is not 64 bytes is never copied (Astra 9); it is
    // `bad_signature` once the key's point has been judged, which core does first
    let spki: Bytes | undefined;
    // a Proxy is neither a key handle nor bytes: `bad_input` from `measure`, no trap run
    if (isCryptoKey(o.key)) {
      // a handle is judged by its shape before anything awaits: another algorithm's or curve's key,
      // a private half, or one without `verify` is `bad_key`, never a `bad_signature` that blames
      // the statement's signature (laneB F8, Neon 2)
      if (!isKeyOfShape(o.key, SIGNING_PUBLIC)) throw new SealError('bad_key');
    } else {
      if (i.measure(o.key) !== 91) throw new SealError('bad_point');
      spki = canonicalSpki(i.bytes(o.key));
    }
    const statement = i.bytes(o.statement);
    const signature = i.measure(o.signature) === 64 ? i.bytes(o.signature) : undefined;
    const publicKey = spki ? await importSigningPublic(spki) : (o.key as CryptoKey);
    if (!signature) throw new SealError('bad_signature');
    return await verifyWith(publicKey, statement, signature);
  } finally {
    i.clear();
  }
}

/** A public key handle from a canonical SPKI, for a caller that verifies many statements. */
export async function importPublicKey(spki: Bytes): Promise<CryptoKey> {
  const i = inputs();
  try {
    return await importSigningPublic(i.bytes(spki));
  } finally {
    i.clear();
  }
}
