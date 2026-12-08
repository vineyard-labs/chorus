// Content sealing for the web (ENCRYPTION.md §3, §4.9): the module's main interface, on key handles.
//
// A key here is a handle, not bytes. A device holds keys as non-extractable `CryptoKey`s in IndexedDB
// (§4.10), so `SealKey` is `{ kid, seal, wrap }` — each half carrying its purpose — and an
// `ExchangeKey` keeps its private half beside the public point and SPKI. `importSecret` is the one
// function that takes a raw symmetric secret; everything else takes a handle, and no function
// exports a private key or hands out a key's bytes: a wrapped secret comes back as a handle through
// `unwrap` or `eciesUnwrapKey`, and the raw-bytes forms exist only for the non-key secrets the
// document names (a 33-byte Shamir share) and in the vector adapter `./raw`.
//
// A refusal is a `SealError` whose `code` is the stable text the vectors use (`bad_envelope`,
// `open_failed`, `no_key`, `bad_length`, …), the same codes core reports for the same input.
//
// To keep a key across a reload: store it through the keyring (`keyring.ts`, §4.10's `keys` store),
// which keeps each half's `CryptoKey` beside the purpose it was derived for and rebuilds the handle
// on every read. A structured clone of a handle is not a handle — its purpose has no provenance —
// so a handle is never what is stored.

import { unwrapWith, wrapWith } from './crypto';
import { importSecret } from './keys';
import type { SealKey } from './keys';
import type { Bytes } from './bytes';
import { SealError } from './errors';
import { heldKey } from './handles';
import { inputs } from './boundary';
import type { Inputs } from './boundary';

export { SealError, isSealCode, SEAL_CODES } from './errors';
export type { SealCode } from './errors';
export type { Envelope, EnvelopeCheck, EnvelopeK, EnvelopeW, ParsedEnvelope } from './envelope';
export type { Audience, OpenInput, SealInput, SealMultiInput } from './envelope';
export { contentKey, importSecret, kidOf } from './keys';
export type { SealKey } from './keys';
export type { ContentHandle, KeyPurpose, PurposeHandle, SealHandle, WrapHandle } from './handles';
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
// A whole op: one keyless plan, WebCrypto for each slot, one refill (§8.3, laneB E1d).
export { openOp } from './op';
export type { KeyResolver, OpenOpInput, OpenOpResult } from './op';
// An envelope's JSON text, checked as core's own reader checks it (`seal_envelope_check`); the
// parsed-value forms (`sealEnvelopeCheck`, `open`) cannot see a duplicate member, a number past a
// double or nesting past serde's limit (laneB F7, Opus 1; docs/NOTES.md).
export { checkEnvelopeText } from './envelope';
export { eciesUnwrap, eciesUnwrapKey, eciesWrap, importPublicKey, sign, verify } from './device';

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
  sealOpCheck,
  sealOpFinish,
  sealOpOpenFinish,
  sealOpOpenPlan,
  sealOpPlan,
  sealOpReseal,
  sealPad,
  sealPaddedLen,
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
  SealCreatedOp,
  SealOpInput,
  SealOpOpenPlan,
  SealOpOpenSlot,
  SealOpPlan,
  SealOpSlot,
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
  // read through the boundary before the first await (laneB F5): the issued key, then copies of the
  // nonce, the secret and the context in the call's scope, which clears them
  const i = inputs();
  try {
    const o = i.record(input, ['key', 'nonce', 'secret', 'what', 'to', 'context']);
    const key = heldKey(o.key);
    const nonce = i.bytes(o.nonce);
    const secret = i.bytes(o.secret);
    return await wrapWith(key.wrap, nonce, secret, i.text(o.what), i.text(o.to), i.optBytes(o.context));
  } finally {
    i.clear();
  }
}

export interface UnwrapInput {
  key: SealKey;
  wrapped: Bytes;
  what: string;
  to: string;
  /** The wrap's context bytes; absent is no context (§4.9). */
  context?: Bytes;
}

/** An unwrap's input in the call's scope: the issued key's `wrap` handle and owned copies. */
function unwrapInput(i: Inputs, input: UnwrapInput) {
  const o = i.record(input, ['key', 'wrapped', 'what', 'to', 'context']);
  const { wrap } = heldKey(o.key);
  return { wrap, wrapped: i.bytes(o.wrapped), what: i.text(o.what), to: i.text(o.to), context: i.optBytes(o.context) };
}

/**
 * The secret of a symmetric wrap, as a handle: what a reader keeps. `open_failed` when the `what`,
 * `to` or `context` differs, `bad_length` when the secret is not a 32-byte key.
 */
export async function unwrap(input: UnwrapInput): Promise<SealKey> {
  const i = inputs();
  try {
    const { wrap, wrapped, what, to, context } = unwrapInput(i, input);
    const secret = i.own(await unwrapWith(wrap, wrapped, what, to, context));
    return await importSecret(secret);
  } finally {
    i.clear();
  }
}

/**
 * The bytes of a symmetric wrap that does not carry a key: the 33-byte Shamir share of
 * `key.recovery` is the one §4.9 names. A 32-byte secret is a key and comes back as a handle
 * through [`unwrap`], so this refuses it (`bad_length`): no caller of this module can obtain a
 * held key's bytes.
 */
export async function unwrapSecret(input: UnwrapInput): Promise<Bytes> {
  const i = inputs();
  try {
    const { wrap, wrapped, what, to, context } = unwrapInput(i, input);
    const secret = await unwrapWith(wrap, wrapped, what, to, context);
    if (secret.length === 32) {
      secret.fill(0);
      throw new SealError('bad_length');
    }
    return secret;
  } finally {
    i.clear();
  }
}
