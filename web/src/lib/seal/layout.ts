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
import type { EnvelopeCheck } from './envelope';
import { toSealError } from './errors';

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
  return call(() => wasm.sealPaddedLen(len), json<number>);
}

/** Whether `n` is a length padding can produce (§3.4). */
export async function sealIsPaddedLen(n: number): Promise<boolean> {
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
  return call(() => wasm.sealAd(JSON.stringify(input)), json<string>);
}

/** Parse an envelope (§3.1): its form, key ids and, for `k`, its nonce and ciphertext length. */
export async function sealEnvelopeCheck(envelope: unknown): Promise<EnvelopeCheck> {
  return call(() => wasm.sealEnvelopeCheck(JSON.stringify(envelope)), json<EnvelopeCheck>);
}

/** A wrap's associated data (§4.9), base64url. */
export async function sealWrapAd(what: string, to: string, contextB64: string): Promise<string> {
  return call(() => wasm.sealWrapAd(what, to, contextB64), json<string>);
}

/** A MAC statement (§4.9), base64url. */
export async function sealMacStatement(purpose: string, account: string, fieldsB64: string): Promise<string> {
  return call(() => wasm.sealMacStatement(purpose, account, fieldsB64), json<string>);
}

/** A signature statement (§4.9), base64url. */
export async function sealSigStatement(purpose: string, account: string, e: number, fieldsB64: string): Promise<string> {
  return call(() => wasm.sealSigStatement(purpose, account, e, fieldsB64), json<string>);
}

/** `kid(Q)` = the first 16 bytes of SHA-256(SPKI) (§4.9). */
export async function sealKidPublic(spkiB64: string): Promise<string> {
  return call(() => wasm.sealKidPublic(spkiB64), json<string>);
}

/** The recovery code for its 16 secret bytes (§4.9). */
export async function sealRecoveryCode(secretB64: string): Promise<string> {
  return call(() => wasm.sealRecoveryCode(secretB64), json<string>);
}

/** A typed recovery code back to its 16 secret bytes (§4.9); `typo`/`bad_code` otherwise. */
export async function sealRecoveryCodeDecode(typed: string): Promise<string> {
  return call(() => wasm.sealRecoveryCodeDecode(typed), json<string>);
}

/** Shamir's split of a 32-byte secret into `n` shares, any `t` of which recover it (§4.9). */
export async function sealShamirSplit(secretB64: string, t: number, n: number, randomB64: string): Promise<string[]> {
  return call(() => wasm.sealShamirSplit(secretB64, t, n, randomB64), json<string[]>);
}

/** Shamir's combine over exactly the shares given (§4.9). */
export async function sealShamirCombine(shares: string[]): Promise<string> {
  return call(() => wasm.sealShamirCombine(JSON.stringify(shares)), json<string>);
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
  return call(() => wasm.sealFilePlan(len, prefixB64), json<SealFilePlan>);
}
