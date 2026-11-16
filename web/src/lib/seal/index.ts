// Content sealing for the web (ENCRYPTION.md §3, §4.9): the module's main interface, on key handles.
//
// A key here is a handle, not bytes. A device holds keys as non-extractable `CryptoKey`s in IndexedDB
// (§4.10), so `SealKey` is `{ kid, seal, wrap }` and an `ExchangeKey` keeps its private half beside
// the public point and SPKI. `importSecret` is the one function that takes a raw symmetric secret;
// everything else takes a handle, and no function exports a private key. The raw-bytes form the
// conformance vectors use is `./raw`, for tests only.
//
// A refusal is a `SealError` whose `code` is the stable text the vectors use (`bad_envelope`,
// `open_failed`, `no_key`, `bad_length`, …), the same codes core reports for the same input.
//
// To keep a key across a reload: `structuredClone` the handle into IndexedDB — a `CryptoKey` clones
// and stays non-extractable — and read it back on start (§4.10's `keys` store).

import { unwrapWith, wrapWith } from './crypto';
import { importSecret } from './keys';
import type { SealKey } from './keys';
import type { Bytes } from './bytes';

export { SealError, isSealCode, SEAL_CODES } from './errors';
export type { SealCode } from './errors';
export type { Envelope, EnvelopeCheck, EnvelopeK, EnvelopeW, ParsedEnvelope } from './envelope';
export type { Audience, OpenInput, SealInput, SealMultiInput } from './envelope';
export { importSecret, kidOf } from './keys';
export type { SealKey } from './keys';
export { generateExchangeKey, generateSigningKey } from './device';
export type {
  EciesUnwrapInput,
  EciesWrapInput,
  ExchangeKey,
  ExchangePrivate,
  SignInput,
  SigningKey,
  SigningPrivate,
  VerifyInput,
} from './device';
export { HKDF_LABELS } from './crypto';
export type { HkdfLabel } from './crypto';

// The handle operations: seal, open, wrap, unwrap, ECIES and signatures.
export { open, seal, sealMulti } from './envelope';
export { eciesUnwrap, eciesWrap, importPublicKey, sign, verify } from './device';

// The layouts: associated data, padding, envelope parsing, statements, ids, codes, Shamir, the
// classes and bound values of a sealed path (§2.1, §2.2, §3.3), the file plan, and stage 1's
// statements that need no cipher (§4.1, §4.2, §4.8, §4.9).
export {
  sealAd,
  sealApproveCode,
  sealApproveCodeDecode,
  sealBound,
  sealClasses,
  sealClassify,
  sealCoordinates,
  sealEnvelopeCheck,
  sealFilePlan,
  sealFingerprint,
  sealIsPaddedLen,
  sealKidPublic,
  sealLinkedStatement,
  sealMacStatement,
  sealPad,
  sealPaddedLen,
  sealRecoveryCode,
  sealRecoveryCodeDecode,
  sealRecoverySecret,
  sealRecoverySecretDecode,
  sealRootFields,
  sealSealSigInput,
  sealShamirCombine,
  sealShamirSplit,
  sealSigStatement,
  sealUnpad,
  sealWrapAd,
} from './layout';
export type {
  BoundValue,
  RecoverySecretParts,
  SealAdInput,
  SealClassified,
  SealClassRow,
  SealCoordinates,
  SealFilePlan,
  SealFilePlanChunk,
  SealOpInput,
} from './layout';

// Stage 1's MACs, signatures and tags, in WebCrypto (§4.1, §4.2, §4.8, §4.9).
export {
  sealApprove,
  sealApproveCheck,
  sealDeviceMac,
  sealDeviceMacCheck,
  sealLinked,
  sealLinkedCheck,
  sealProof,
  sealProofCheck,
  sealRecoveryMac,
  sealRecoveryMacCheck,
  sealRequest,
  sealRequestCheck,
  sealRootMac,
  sealRootMacCheck,
  sealRootSig,
  sealRootSigCheck,
  sealSealSig,
  sealSealSigCheck,
  sealTokenMac,
  sealTokenMacCheck,
} from './stage1';
export type { Roster, RootInput, Signer } from './stage1';

export interface WrapInput {
  key: SealKey;
  nonce: Bytes;
  /** The secret being wrapped, as bytes: it is the input, not a key the caller keeps. */
  secret: Bytes;
  what: string;
  to: string;
  /** The wrap's context bytes; absent is no context (§4.9). */
  context?: Bytes;
}

/** A symmetric wrap of a secret under a held key's `wrap` handle (§4.9). */
export async function wrap(input: WrapInput): Promise<Bytes> {
  return wrapWith(input.key.wrap, input.nonce, input.secret, input.what, input.to, input.context ?? EMPTY);
}

export interface UnwrapInput {
  key: SealKey;
  wrapped: Bytes;
  what: string;
  to: string;
  /** The wrap's context bytes; absent is no context (§4.9). */
  context?: Bytes;
}

/**
 * The secret of a symmetric wrap, as a handle: what a reader keeps. `open_failed` when the `what`,
 * `to` or `context` differs, `bad_length` when the secret is not a 32-byte key.
 */
export async function unwrap(input: UnwrapInput): Promise<SealKey> {
  return importSecret(await unwrapBytes(input));
}

/**
 * The bytes of a symmetric wrap, for a caller with a stated reason to keep them (a secret that is
 * not a key the device holds, a test). A held key comes back as a handle through `unwrap`.
 */
export async function unwrapBytes(input: UnwrapInput): Promise<Bytes> {
  return unwrapWith(input.key.wrap, input.wrapped, input.what, input.to, input.context ?? EMPTY);
}

/** The empty context of a wrap that has none. */
const EMPTY = new Uint8Array(0);
