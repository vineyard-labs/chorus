// The vector adapter: the raw-bytes interface the conformance vectors and the tests use, written
// on top of the handle API (`keys.ts`, `envelope.ts`, `device.ts`) so a vector exercises the code
// the app runs, not a second implementation.
//
// Only tests import this module. The app uses `./index`, where a key is a `SealKey` handle (§4.10):
// here a key is 32 raw bytes or base64url text, which is what a fixture can carry. Two places need
// a private key to be exportable and say so: `eciesUnwrap` learns the public point of a vector's
// PKCS#8 (the app keeps its exchange key's point beside the handle), and nothing else does.

import { b64, checkText, clearBytes, unb64 } from './bytes';
import type { Bytes } from './bytes';
import {
  hkdf,
  hmacSha256,
  importExchangePrivate,
  importExchangePublic,
  importHmacKey,
  importSigningPrivate,
  importSigningPublic,
  key32,
  kidSecret,
  macMatches,
  nonce12,
  parseLabel,
  unwrapWith,
  verifyWith,
  wrapWith,
} from './crypto';
import { eciesUnwrapRaw, eciesWrapWithKey, sign as signHandle } from './device';
import { open as openHandle, seal as sealHandle, sealMulti as sealMultiHandle, snapshotEnvelope } from './envelope';
import { inputs } from './boundary';
import type { EnvelopeK, EnvelopeW } from './envelope';
import { canonicalBytes } from './json';
import { importSecret } from './keys';
import { fileOpen as fileOpenBytes, fileSeal as fileSealBytes } from './file';
import type { FileSealed, FileSealInput, FileOpenInput } from './file';
import { SealError } from './errors';

export { SealError, isSealCode, SEAL_CODES } from './errors';
export type { SealCode } from './errors';
export type { FileSealed, FileOpenInput, FilePlan, FileChunkPlan, FileSealInput } from './file';

/**
 * An extractable PKCS#8 import, for this adapter only. A vector carries a private key as PKCS#8 and
 * as a JWK; when it does not carry the public point, the point has to come out of the private key,
 * and WebCrypto only offers it as an exported JWK. Nothing in the app does this: an `ExchangeKey`
 * keeps its point beside a non-extractable handle (`device.ts`), and `./raw` is imported only by
 * tests.
 */
async function importExchangePrivateExtractable(pkcs8: Bytes): Promise<CryptoKey> {
  try {
    return await crypto.subtle.importKey('pkcs8', pkcs8, { name: 'ECDH', namedCurve: 'P-256' }, true, [
      'deriveBits',
    ]);
  } catch {
    throw new SealError('bad_key');
  }
}

async function useDecoded<T>(encoded: string, use: (bytes: Bytes) => Promise<T>): Promise<T> {
  const bytes = unb64(encoded);
  try {
    return await use(bytes);
  } finally {
    bytes.fill(0);
  }
}

/** The 65-byte public point of a key pair, read out of its private key's JWK (adapter only). */
async function pointOfPrivate(key: CryptoKey): Promise<Bytes> {
  const jwk = (await crypto.subtle.exportKey('jwk', key)) as { x?: string; y?: string };
  if (typeof jwk.x !== 'string' || typeof jwk.y !== 'string') throw new SealError('bad_key');
  const point = new Uint8Array(65);
  point[0] = 0x04;
  point.set(unb64(jwk.x), 1);
  point.set(unb64(jwk.y), 33);
  return point;
}

/** `HKDF-SHA256(ikm = input, salt = empty, info = label)`, 32 bytes, base64url (§4.9). */
export async function hkdfLabel(inputB64: string, label: string): Promise<string> {
  const bits = await useDecoded(inputB64, (bytes) => hkdf(bytes, parseLabel(label)));
  try {
    return b64(bits);
  } finally {
    bits.fill(0);
  }
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (§4.9). */
export async function kid(secretB64: string): Promise<string> {
  return useDecoded(secretB64, kidSecret);
}

/** Seal a JSON value under one key: the `k` envelope of §3.1. */
export interface SealInput {
  key: string;
  nonce: string;
  ad: string;
  value: unknown;
}

/** The `k` envelope of §3.1, from a base64url key, nonce and associated data. */
export async function seal(input: SealInput): Promise<EnvelopeK> {
  // decoded in core's order into this adapter's own buffers, which are cleared afterwards (F2
  // sweep); the value is judged here too (its canonical text), then sealed by the checked page
  // entry point, which takes an issued key only (Astra 4)
  const i = inputs();
  try {
    const secret = key32(i.own(unb64(input.key)));
    const nonce = nonce12(i.own(unb64(input.nonce)));
    const ad = i.own(unb64(input.ad));
    const value = i.json(input.value);
    i.own(canonicalBytes(value));
    return await sealHandle({ key: await importSecret(secret), nonce, ad, value });
  } finally {
    i.clear();
  }
}

/** Seal a JSON value for several audiences: the `w` envelope of §3.5. */
export interface SealMultiInput {
  content_key: string;
  nonce: string;
  ad: string;
  value: unknown;
  audiences: { key: string; wrap_nonce: string }[];
}

export async function sealMulti(input: SealMultiInput): Promise<EnvelopeW> {
  // every buffer this adapter decodes is its own and is cleared, on success and on any refusal:
  // the content key, each audience's secret once imported, and the rest (b2's `useDecoded`)
  const i = inputs();
  try {
    const content = key32(i.own(unb64(input.content_key)));
    const nonce = nonce12(i.own(unb64(input.nonce)));
    const ad = i.own(unb64(input.ad));
    const value = i.json(input.value);
    i.own(canonicalBytes(value));
    if (!Array.isArray(input.audiences)) throw new SealError('bad_input');
    const raw = input.audiences.map((audience) => {
      if (audience === null || typeof audience !== 'object') throw new SealError('bad_input');
      return { secret: key32(i.own(unb64(audience.key))), wrapNonce: nonce12(i.own(unb64(audience.wrap_nonce))) };
    });
    const audiences = await Promise.all(raw.map(async ({ secret, wrapNonce }) => ({
      key: await importSecret(secret),
      wrapNonce,
    })));
    return await sealMultiHandle({ content, nonce, ad, value, audiences });
  } finally {
    i.clear();
  }
}

/** Open a `k` or `w` envelope with any key held: the value; `no_key`/`open_failed` otherwise. */
export interface OpenInput {
  envelope: unknown;
  keys: string[];
  ad: string;
}

export async function open(input: OpenInput): Promise<unknown> {
  const i = inputs();
  try {
    // the envelope first, as core reads it, kept as the validated plain data it snapshots to
    const envelope = snapshotEnvelope(input.envelope);
    if (!Array.isArray(input.keys)) throw new SealError('bad_input');
    const secrets = input.keys.map((key) => key32(i.own(unb64(key))));
    const ad = i.own(unb64(input.ad));
    const keys = await Promise.all(secrets.map(importSecret));
    return await openHandle({ envelope, keys, ad });
  } finally {
    i.clear();
  }
}

export interface WrapInput {
  key: string;
  nonce: string;
  secret: string;
  what: string;
  to: string;
  context?: string | null;
}

export interface UnwrapInput {
  key: string;
  wrapped: string;
  what: string;
  to: string;
  context?: string | null;
}

/** A symmetric wrap of a secret under a key, base64url (§4.9). */
export async function wrap(input: WrapInput): Promise<string> {
  const rawKey = key32(unb64(input.key));
  const nonce = nonce12(unb64(input.nonce));
  const secret = unb64(input.secret);
  const what = checkText(input.what);
  const to = checkText(input.to);
  const context = contextBytes(input.context);
  try {
    const key = await importSecret(rawKey);
    return b64(await wrapWith(key.wrap, nonce, secret, what, to, context));
  } finally {
    clearBytes(rawKey, secret, context);
  }
}

/** The secret of a symmetric wrap, as base64url: the vectors compare those bytes. */
export async function unwrap(input: UnwrapInput): Promise<string> {
  const rawKey = key32(unb64(input.key));
  const wrapped = unb64(input.wrapped);
  const what = checkText(input.what);
  const to = checkText(input.to);
  const context = contextBytes(input.context);
  let secret: Bytes | undefined;
  try {
    const key = await importSecret(rawKey);
    secret = await unwrapWith(key.wrap, wrapped, what, to, context);
    return b64(secret);
  } finally {
    clearBytes(rawKey, context, secret);
  }
}

export interface EciesWrapInput {
  /** The ephemeral key's PKCS#8, base64url: a vector fixes the scalar, so it supplies the key. */
  ephemeral_pkcs8: string;
  /** The vector's scalar form; carried so a vector object can be passed as is, not used here. */
  ephemeral?: string;
  /**
   * The ephemeral key's public JWK: the point the wrap carries. A vector's key object has it, so the
   * adapter never has to export the private key to find its point.
   */
  ephemeral_jwk?: { x?: string; y?: string };
  nonce: string;
  recipient_spki: string;
  secret: string;
  what: string;
  to: string;
  context?: string | null;
}

export interface EciesUnwrapInput {
  private_pkcs8: string;
  /** The vector form of the point; absent in the vectors, which is why this adapter derives it. */
  public_point?: string;
  wrapped: string;
  what: string;
  to: string;
  context?: string | null;
}

/** An ECIES wrap with the vector's own ephemeral key, base64url (§4.9). */
export async function eciesWrap(input: EciesWrapInput): Promise<string> {
  const { ephemeral_pkcs8, ephemeral_jwk, recipient_spki, nonce, secret, what, to, context } = input;
  const jwk = ephemeral_jwk && { x: ephemeral_jwk.x, y: ephemeral_jwk.y };
  if (typeof ephemeral_pkcs8 !== 'string') throw new SealError('bad_input');
  const privateKey = await useDecoded(ephemeral_pkcs8, importExchangePrivate);
  const point = pointOfJwk(jwk);
  const recipient = await importExchangePublic(unb64(recipient_spki));
  const owned = {
    nonce: nonce12(unb64(nonce)),
    secret: unb64(secret),
    what: checkText(what),
    to: checkText(to),
    context: contextBytes(context),
  };
  try {
    return b64(await eciesWrapWithKey(privateKey, point, recipient, owned));
  } finally {
    clearBytes(point, owned.secret, owned.context);
  }
}

/** Open an ECIES wrap with the vector's PKCS#8; `bad_point` for an `E` off the curve (§4.9). */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<string> {
  const { private_pkcs8, public_point, wrapped, what, to, context } = input;
  const privateKey = await useDecoded(
    private_pkcs8, public_point === undefined ? importExchangePrivateExtractable : importExchangePrivate,
  );
  const publicPoint = public_point === undefined ? await pointOfPrivate(privateKey) : unb64(public_point);
  // the raw form: a vector may carry a 32-byte key, which the app's public `eciesUnwrap` refuses
  const wrapContext = contextBytes(context);
  let secret: Bytes | undefined;
  try {
    secret = await eciesUnwrapRaw({
      key: { privateKey, publicPoint },
      wrapped: unb64(wrapped),
      what: checkText(what),
      to: checkText(to),
      context: wrapContext,
    });
    return b64(secret);
  } finally {
    clearBytes(publicPoint, wrapContext, secret);
  }
}

/** A 65-byte point from a JWK's `x` and `y`; the vector's ephemeral key carries it. */
function pointOfJwk(jwk: { x?: string; y?: string } | undefined): Bytes {
  if (!jwk || typeof jwk.x !== 'string' || typeof jwk.y !== 'string') throw new SealError('bad_input');
  const point = new Uint8Array(65);
  point[0] = 0x04;
  point.set(unb64(jwk.x), 1);
  point.set(unb64(jwk.y), 33);
  return point;
}

/** `HMAC-SHA256(key, statement)`, 32 bytes, base64url (§4.9). */
export async function mac(keyB64: string, statementB64: string): Promise<string> {
  return b64(await hmacSha256(await useDecoded(keyB64, importHmacKey), unb64(statementB64)));
}

/** Whether a MAC tag matches, in constant time (§4.9). */
export async function macVerify(keyB64: string, statementB64: string, tagB64: string): Promise<boolean> {
  return macMatches(await useDecoded(keyB64, importHmacKey), unb64(statementB64), unb64(tagB64));
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes, base64url (§4.9). */
export async function sign(privatePkcs8B64: string, statementB64: string): Promise<string> {
  const privateKey = await useDecoded(privatePkcs8B64, importSigningPrivate);
  return b64(await signHandle({ key: { privateKey }, statement: unb64(statementB64) }));
}

/**
 * Whether a signature verifies; `false` for a well-formed signature over another statement,
 * `bad_point`/`bad_signature` for a malformed key or signature (§4.9).
 */
export async function verify(spkiB64: string, statementB64: string, sigB64: string): Promise<boolean> {
  const key = await importSigningPublic(unb64(spkiB64));
  return verifyWith(key, unb64(statementB64), unb64(sigB64));
}

/** Seal a whole file: `{blob, size, hash}` with `hash` the SHA-256 of the blob (§3.6). */
export async function fileSeal(input: FileSealInput): Promise<FileSealed> {
  return fileSealBytes(input);
}

/** Open a whole file; `open_failed` when a chunk does not open (§3.6). */
export async function fileOpen(input: FileOpenInput): Promise<string> {
  return fileOpenBytes(input);
}

function contextBytes(context: string | null | undefined): Bytes {
  return context === undefined || context === null ? new Uint8Array(0) : unb64(context);
}
