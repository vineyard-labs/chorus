// Content sealing for the web (ENCRYPTION.md §3, §4.9).
//
// One import for app code: the ciphers on WebCrypto (this file) and the layouts from the wasm core
// (re-exported from `./layout`). The arguments and results are the ones `chorus_core::api` takes
// and gives for the same functions, and a refusal is a `SealError` whose `code` is the stable text
// the vectors use (`bad_envelope`, `open_failed`, `no_key`, …).
//
// Nothing here stores keys: a caller passes the raw 32-byte keys it holds (or the PKCS#8/SPKI of a
// P-256 key), and the module derives what it needs with `crypto.subtle` per call. See
// `docs/ENCRYPTION.md` §4.10 for where the app is expected to keep them.

import { b64, unb64 } from './bytes';
import type { Bytes } from './bytes';
import {
  eciesUnwrap as eciesUnwrapBytes,
  eciesWrap as eciesWrapBytes,
  hkdf,
  hmacSha256,
  key32,
  kidSecret,
  macMatches,
  nonce12,
  parseLabel,
  signStatement,
  unwrapSecret,
  verifyStatement,
  wrapSecret,
} from './crypto';
import { openEnvelope, sealK, sealW } from './envelope';
import type { EnvelopeK, EnvelopeW } from './envelope';
import { SealError } from './errors';
import { fileOpen as fileOpenBytes, fileSeal as fileSealBytes } from './file';
import type { FileOpenInput, FileSealed, FileSealInput } from './file';

export { SealError, isSealCode, SEAL_CODES } from './errors';
export type { SealCode } from './errors';
export type {
  Audience,
  Envelope,
  EnvelopeCheck,
  EnvelopeK,
  EnvelopeW,
  OpenInput,
  ParsedEnvelope,
  SealKInput,
  SealWInput,
} from './envelope';
export type { FileChunkPlan, FileOpenInput, FilePlan, FileSealed, FileSealInput } from './file';
export type { HkdfLabel } from './crypto';
export { HKDF_LABELS } from './crypto';

// The layouts: associated data, padding, envelope parsing, statements, ids, codes, Shamir, files.
export {
  sealAd,
  sealEnvelopeCheck,
  sealFilePlan,
  sealIsPaddedLen,
  sealKidPublic,
  sealMacStatement,
  sealPad,
  sealPaddedLen,
  sealRecoveryCode,
  sealRecoveryCodeDecode,
  sealShamirCombine,
  sealShamirSplit,
  sealSigStatement,
  sealUnpad,
  sealWrapAd,
} from './layout';
export type { BoundValue, SealAdInput, SealFilePlan, SealFilePlanChunk } from './layout';

/** `HKDF-SHA256(ikm = input, salt = empty, info = label)`, 32 bytes, base64url (§4.9). */
export async function hkdfLabel(inputB64: string, label: string): Promise<string> {
  return b64(await hkdf(unb64(inputB64), parseLabel(label)));
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (§4.9). */
export async function kid(secretB64: string): Promise<string> {
  return kidSecret(unb64(secretB64));
}

/** Seal a JSON value under one key: the `k` envelope of §3.1. */
export async function seal(input: { key: string; nonce: string; ad: string; value: unknown }): Promise<EnvelopeK> {
  return sealK(input);
}

/** Seal a JSON value for several audiences: the `w` envelope of §3.5. */
export async function sealMulti(input: {
  content_key: string;
  nonce: string;
  ad: string;
  value: unknown;
  audiences: { key: string; wrap_nonce: string }[];
}): Promise<EnvelopeW> {
  return sealW(input);
}

/** Open a `k` or `w` envelope with any key held: the value; `no_key`/`open_failed` otherwise. */
export async function open(input: { envelope: unknown; keys: string[]; ad: string }): Promise<unknown> {
  return openEnvelope(input);
}

export interface WrapInput {
  key: string;
  nonce: string;
  secret: string;
  what: string;
  to: string;
  /** Absent or `null` is no context bytes. */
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
  const wrapped = await wrapSecret(
    key32(unb64(input.key)),
    nonce12(unb64(input.nonce)),
    unb64(input.secret),
    input.what,
    input.to,
    contextBytes(input.context),
  );
  return b64(wrapped);
}

/** The secret of a symmetric wrap; `open_failed` when the `what`, `to` or `context` differs. */
export async function unwrap(input: UnwrapInput): Promise<string> {
  const secret = await unwrapSecret(
    key32(unb64(input.key)),
    unb64(input.wrapped),
    input.what,
    input.to,
    contextBytes(input.context),
  );
  return b64(secret);
}

export interface EciesWrapInput {
  /** The ephemeral key's PKCS#8, base64url: WebCrypto cannot import the raw scalar. */
  ephemeral_pkcs8: string;
  /** The vector's scalar form; carried so a vector object can be passed as is, not used here. */
  ephemeral?: string;
  nonce: string;
  recipient_spki: string;
  secret: string;
  what: string;
  to: string;
  context?: string | null;
}

export interface EciesUnwrapInput {
  private_pkcs8: string;
  /** The recipient's 65-byte uncompressed public point, base64url: the caller holds it. */
  public_point: string;
  wrapped: string;
  what: string;
  to: string;
  context?: string | null;
}

/** An ECIES wrap to a recipient's public key, base64url (§4.9). */
export async function eciesWrap(input: EciesWrapInput): Promise<string> {
  if (typeof input.ephemeral_pkcs8 !== 'string') throw new SealError('bad_input');
  const wrapped = await eciesWrapBytes(
    unb64(input.ephemeral_pkcs8),
    unb64(input.recipient_spki),
    nonce12(unb64(input.nonce)),
    unb64(input.secret),
    input.what,
    input.to,
    contextBytes(input.context),
  );
  return b64(wrapped);
}

/** Open an ECIES wrap with the recipient's PKCS#8 and public point; `bad_point` for a bad `E`. */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<string> {
  const secret = await eciesUnwrapBytes(
    unb64(input.private_pkcs8),
    unb64(input.public_point),
    unb64(input.wrapped),
    input.what,
    input.to,
    contextBytes(input.context),
  );
  return b64(secret);
}

/** `HMAC-SHA256(key, statement)`, 32 bytes, base64url (§4.9). */
export async function mac(keyB64: string, statementB64: string): Promise<string> {
  return b64(await hmacSha256(unb64(keyB64), unb64(statementB64)));
}

/** Whether a MAC tag matches, in constant time (§4.9). */
export async function macVerify(keyB64: string, statementB64: string, tagB64: string): Promise<boolean> {
  return macMatches(unb64(keyB64), unb64(statementB64), unb64(tagB64));
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes, base64url (§4.9). */
export async function sign(privatePkcs8B64: string, statementB64: string): Promise<string> {
  return b64(await signStatement(unb64(privatePkcs8B64), unb64(statementB64)));
}

/**
 * Whether a signature verifies; `false` for a well-formed signature over another statement,
 * `bad_point`/`bad_signature` for a malformed key or signature (§4.9).
 */
export async function verify(spkiB64: string, statementB64: string, sigB64: string): Promise<boolean> {
  return verifyStatement(unb64(spkiB64), unb64(statementB64), unb64(sigB64));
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
