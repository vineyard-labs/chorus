// Typed wrappers over the sealing layout exports of the wasm core (crates/chorus-wasm).
//
// These are the parts of track E that need no cipher — associated data, padding, envelope parsing,
// statements, ids, codes, Shamir and the file plan — so the browser gets them from the same Rust
// code as the server, Android and the vectors. `fixtures.test.ts` runs the layout vectors through
// these wrappers, so a drift in the binding is a failing test rather than a wrong byte.
//
// Each wrapper awaits `loadCore()` first: in the app the core is already loaded at start, and a
// caller that reaches a layout before that just pays the one load.

import { loadCore } from '../core';
import * as wasm from '../core/pkg/chorus_wasm.js';
import { checkText, u32be } from './bytes';
import type { EnvelopeCheck } from './envelope';
import { toSealError } from './errors';

// Each wrapper computes everything it hands to wasm *before* `call`; a closure that reads the
// caller's object would read it after `await loadCore()` yields (F4 A1).
async function call<T>(fn: () => string, parse: (text: string) => T): Promise<T> {
  await loadCore();
  try {
    return parse(fn());
  } catch (e) {
    throw toSealError(e);
  }
}

const json = <T>(text: string): T => JSON.parse(text) as T;

/** A bound value of §3.3: a string, an integer, a list of strings, or `null` when absent. */
export type BoundValue = string | number | boolean | null | BoundValue[];

export interface SealAdInput {
  scope: string;
  table: string;
  row: string;
  path: string;
  /** `[name, value]` in the table's order; absent or `null` binds nothing. */
  bound?: [string, BoundValue][] | null;
}

/** The padded length of a plaintext of `len` bytes (§3.4). */
export async function sealPaddedLen(len: number): Promise<number> {
  u32be(len);
  return call(() => wasm.sealPaddedLen(len), json<number>);
}

/** Whether `n` is a length padding can produce (§3.4). */
export async function sealIsPaddedLen(n: number): Promise<boolean> {
  u32be(n);
  return call(() => wasm.sealIsPaddedLen(n), json<boolean>);
}

/** Padded bytes, base64url in and out: the plaintext, `0x80`, then `0x00` (§3.4). */
export async function sealPad(plainB64: string): Promise<string> {
  return call(() => wasm.sealPad(plainB64), json<string>);
}

/** The plaintext of padded bytes, base64url in and out; `bad_padding` otherwise (§3.4). */
export async function sealUnpad(paddedB64: string): Promise<string> {
  return call(() => wasm.sealUnpad(paddedB64), json<string>);
}

/** The associated data of §3.3, base64url: each bound value taken as its canonical JSON text. */
export async function sealAd(input: SealAdInput): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealAd(text), json<string>);
}

/** Parse an envelope (§3.1): its form, key ids and, for `k`, its nonce and ciphertext length. */
export async function sealEnvelopeCheck(envelope: unknown): Promise<EnvelopeCheck> {
  const text = JSON.stringify(envelope);
  return call(() => wasm.sealEnvelopeCheck(text), json<EnvelopeCheck>);
}

/** A wrap's associated data (§4.9), base64url. */
export async function sealWrapAd(what: string, to: string, contextB64: string): Promise<string> {
  // the text becomes bytes inside wasm-bindgen's glue, which writes U+FFFD for a lone surrogate:
  // refuse it here, as `utf8` does for everything else, so two texts cannot become one statement
  checkText(what);
  checkText(to);
  return call(() => wasm.sealWrapAd(what, to, contextB64), json<string>);
}

/** A MAC statement (§4.9), base64url. */
export async function sealMacStatement(purpose: string, account: string, fieldsB64: string): Promise<string> {
  checkText(purpose);
  checkText(account);
  return call(() => wasm.sealMacStatement(purpose, account, fieldsB64), json<string>);
}

/** A signature statement (§4.9), base64url. */
export async function sealSigStatement(purpose: string, account: string, e: number, fieldsB64: string): Promise<string> {
  checkText(purpose);
  checkText(account);
  u32be(e);
  return call(() => wasm.sealSigStatement(purpose, account, e, fieldsB64), json<string>);
}

/** `kid(Q)` = the first 16 bytes of SHA-256(SPKI) (§4.9). */
export async function sealKidPublic(spkiB64: string): Promise<string> {
  return call(() => wasm.sealKidPublic(spkiB64), json<string>);
}

/** Shamir's split of a 32-byte secret into `n` shares, any `t` of which recover it (§4.9). */
export async function sealShamirSplit(secretB64: string, t: number, n: number, randomB64: string): Promise<string[]> {
  u32be(t);
  u32be(n);
  return call(() => wasm.sealShamirSplit(secretB64, t, n, randomB64), json<string[]>);
}

/** Shamir's combine over exactly the shares given (§4.9). */
export async function sealShamirCombine(shares: string[]): Promise<string> {
  const text = JSON.stringify(shares);
  return call(() => wasm.sealShamirCombine(text), json<string>);
}

export interface SealFilePlanChunk {
  index: number;
  last: boolean;
  nonce: string;
  plain: [number, number];
  blob: [number, number];
}

export interface SealFilePlan {
  padded_len: number;
  blob_len: number;
  chunks: SealFilePlanChunk[];
}

/** The chunk plan of a plain file of `len` bytes with a 7-byte prefix (§3.6). */
export async function sealFilePlan(len: number, prefixB64: string): Promise<SealFilePlan> {
  u32be(len);
  return call(() => wasm.sealFilePlan(len, prefixB64), json<SealFilePlan>);
}

/** One sealed path of a kind and the rule that names its key (§2.1). */
export interface SealClassRow {
  path: string;
  rule: string;
  /** The audience field whose value names the key; `null` for a path sealed under a private key. */
  field: string | null;
}

/**
 * An op as §2.2's classification takes it: the kind, and the parts of the envelope a value's
 * coordinates are made from. `payload` is the op's own JSON value.
 */
export interface SealOpInput {
  kind: string;
  scope?: string;
  entity_id?: string;
  account_id?: string;
  payload?: unknown;
}

/** The sealed paths of one kind, sorted by path (§2.1). */
export async function sealClasses(kind: string): Promise<SealClassRow[]> {
  return call(() => wasm.sealClasses(kind), json<SealClassRow[]>);
}

/** One op's payload, classified (§2.2). */
export interface SealClassified {
  sealed: SealClassRow[];
  /** The payload paths that are not sealed, as concrete paths. */
  plain: string[];
}

/** One op's payload classified: which paths are sealed and under which rule, and which are plain. */
export async function sealClassify(op: SealOpInput): Promise<SealClassified> {
  const text = JSON.stringify(op);
  return call(() => wasm.sealClassify(text), json<SealClassified>);
}

/** Where the sealed value at `path` lives (§3.3). */
export interface SealCoordinates {
  scope: string;
  table: string;
  row: string;
  path: string;
}

/** The coordinates of a sealed value: scope, table, row and path, as its associated data carries them. */
export async function sealCoordinates(op: SealOpInput, path: string): Promise<SealCoordinates> {
  const text = JSON.stringify(op);
  return call(() => wasm.sealCoordinates(text, path), json<SealCoordinates>);
}

/**
 * The plain values the envelope at `path` binds, in §3.3's order. `created` is the creating op's
 * payload for an edit, which supplies the item's values; absent or `null` when the op binds its own.
 */
export async function sealBound(
  op: SealOpInput,
  path: string,
  created?: Record<string, unknown> | null,
): Promise<[string, BoundValue][]> {
  const opJson = JSON.stringify(op);
  const createdJson = created === undefined || created === null ? '' : JSON.stringify(created);
  return call(() => wasm.sealBound(opJson, path, createdJson), json<[string, BoundValue][]>);
}

// ---- stage 1's statements (ENCRYPTION.md §4.1, §4.2, §4.8, §4.9) ----
//
// The ones that need no cipher, from the wasm export of `chorus_core::api`: the statements, the
// recovery secret's framing, the comparison code's text and the fingerprint. The MACs, signatures
// and tags are WebCrypto's, in `./stage1`.

/** A root's one statement, base64url (§4.9). */
export async function sealRootFields(input: Record<string, unknown>): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealRootFields(text), json<string>);
}

/** The statement a `link` tag covers (§4.9), base64url. */
export async function sealLinkedStatement(input: {
  account: string;
  device_id: string;
  seal_spki: string;
}): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealLinkedStatement(text), json<string>);
}

/** The text `seal_sig` signs (§4.1). */
export async function sealSealSigInput(input: { device_id: string; seal_spki: string }): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealSealSigInput(text), json<string>);
}

/** The recovery secret of §4.9, base64url. */
export async function sealRecoverySecret(input: {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealRecoverySecret(text), json<string>);
}

/** A recovery secret back to its four parts (§4.9). */
export interface RecoverySecretParts {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}

export async function sealRecoverySecretDecode(secretB64: string): Promise<RecoverySecretParts> {
  return call(() => wasm.sealRecoverySecretDecode(secretB64), json<RecoverySecretParts>);
}

/** The comparison code's 10 secret bytes as a person reads them (§4.9). */
export async function sealApproveCode(input: { a: string }): Promise<string> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealApproveCode(text), json<string>);
}

/** A typed comparison code back to its 10 bytes (§4.9). */
export async function sealApproveCodeDecode(typed: string): Promise<string> {
  return call(() => wasm.sealApproveCodeDecode(typed), json<string>);
}

/** A pinned signing key's fingerprint, 12 groups of five digits (§4.7). */
export async function sealFingerprint(input: { account: string; sign_spki: string }): Promise<string[]> {
  const text = JSON.stringify(input);
  return call(() => wasm.sealFingerprint(text), json<string[]>);
}
