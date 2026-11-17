// The vector adapter: the raw-bytes interface the conformance vectors and the tests use, written
// on top of the handle API (`keys.ts`, `envelope.ts`, `device.ts`) so a vector exercises the code
// the app runs, not a second implementation.
//
// Only tests import this module. The app uses `./index`, where a key is a `SealKey` handle (§4.10):
// here a key is 32 raw bytes or base64url text, which is what a fixture can carry. Two places need
// a private key to be exportable and say so: `eciesUnwrap` learns the public point of a vector's
// PKCS#8 (the app keeps its exchange key's point beside the handle), and nothing else does.

import { b64, checkText, unb64 } from './bytes';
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
import { openParsed, parseEnvelope, sealCanonical, sealMultiCanonical } from './envelope';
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
  return b64(await hkdf(unb64(inputB64), parseLabel(label)));
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (§4.9). */
export async function kid(secretB64: string): Promise<string> {
  return kidSecret(unb64(secretB64));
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
  const secret = key32(unb64(input.key));
  const nonce = nonce12(unb64(input.nonce));
  const ad = unb64(input.ad);
  const plain = canonicalBytes(input.value);
  return sealCanonical(await importSecret(secret), nonce, ad, plain);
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
  const content = key32(unb64(input.content_key));
  try {
    const nonce = nonce12(unb64(input.nonce));
    const ad = unb64(input.ad);
    const plain = canonicalBytes(input.value);
    if (!Array.isArray(input.audiences)) throw new SealError('bad_input');
    const raw = input.audiences.map((audience) => {
      if (audience === null || typeof audience !== 'object') throw new SealError('bad_input');
      return { secret: key32(unb64(audience.key)), wrapNonce: nonce12(unb64(audience.wrap_nonce)) };
    });
    const audiences = await Promise.all(raw.map(async ({ secret, wrapNonce }) => ({
      key: await importSecret(secret),
      wrapNonce,
    })));
    return await sealMultiCanonical(content, nonce, ad, plain, audiences);
  } finally {
    content.fill(0);
  }
}

/** Open a `k` or `w` envelope with any key held: the value; `no_key`/`open_failed` otherwise. */
export interface OpenInput {
  envelope: unknown;
  keys: string[];
  ad: string;
}

export async function open(input: OpenInput): Promise<unknown> {
  const envelope = parseEnvelope(input.envelope);
  if (!Array.isArray(input.keys)) throw new SealError('bad_input');
  const secrets = input.keys.map((key) => key32(unb64(key)));
  const ad = unb64(input.ad);
  return openParsed(envelope, await Promise.all(secrets.map(importSecret)), ad);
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
  const key = await importSecret(rawKey);
  return b64(await wrapWith(key.wrap, nonce, secret, what, to, context));
}

/** The secret of a symmetric wrap, as base64url: the vectors compare those bytes. */
export async function unwrap(input: UnwrapInput): Promise<string> {
  const rawKey = key32(unb64(input.key));
  const wrapped = unb64(input.wrapped);
  const what = checkText(input.what);
  const to = checkText(input.to);
  const context = contextBytes(input.context);
  const key = await importSecret(rawKey);
  return b64(await unwrapWith(key.wrap, wrapped, what, to, context));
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
  const privateKey = await importExchangePrivate(unb64(ephemeral_pkcs8));
  const point = pointOfJwk(jwk);
  const recipient = await importExchangePublic(unb64(recipient_spki));
  const wrapped = await eciesWrapWithKey(privateKey, point, recipient, {
    nonce: nonce12(unb64(nonce)),
    secret: unb64(secret),
    what: checkText(what),
    to: checkText(to),
    context: contextBytes(context),
  });
  return b64(wrapped);
}

/** Open an ECIES wrap with the vector's PKCS#8; `bad_point` for an `E` off the curve (§4.9). */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<string> {
  const { private_pkcs8, public_point, wrapped, what, to, context } = input;
  const privateKey =
    public_point === undefined
      ? await importExchangePrivateExtractable(unb64(private_pkcs8))
      : await importExchangePrivate(unb64(private_pkcs8));
  const publicPoint = public_point === undefined ? await pointOfPrivate(privateKey) : unb64(public_point);
  // the raw form: a vector may carry a 32-byte key, which the app's public `eciesUnwrap` refuses
  const secret = await eciesUnwrapRaw({
    key: { privateKey, publicPoint },
    wrapped: unb64(wrapped),
    what: checkText(what),
    to: checkText(to),
    context: contextBytes(context),
  });
  return b64(secret);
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
  return b64(await hmacSha256(await importHmacKey(unb64(keyB64)), unb64(statementB64)));
}

/** Whether a MAC tag matches, in constant time (§4.9). */
export async function macVerify(keyB64: string, statementB64: string, tagB64: string): Promise<boolean> {
  return macMatches(await importHmacKey(unb64(keyB64)), unb64(statementB64), unb64(tagB64));
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes, base64url (§4.9). */
export async function sign(privatePkcs8B64: string, statementB64: string): Promise<string> {
  const privateKey = await importSigningPrivate(unb64(privatePkcs8B64));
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
