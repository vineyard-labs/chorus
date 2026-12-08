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
import { open as openHandle, seal as sealHandle, sealMulti as sealMultiHandle, snapshotEnvelope } from './envelope';
import { inputs } from './boundary';
import type { EnvelopeK, EnvelopeW } from './envelope';
import { canonicalBytes, compareText } from './json';
import { importSecret } from './keys';
import type { SealKey } from './keys';
import { fileOpen as fileOpenBytes, fileSeal as fileSealBytes } from './file';
import type { FileSealed, FileSealInput, FileOpenInput } from './file';
import { openOpPlanned } from './op';
import { sealOpOpenPlanJson } from './layout';
import { SERDE_DEPTH, serdeJson } from './opened-json';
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
  const i = inputs();
  try {
    const input = i.text(inputB64);
    const name = i.text(label);
    const bits = i.own(await useDecoded(input, (bytes) => hkdf(bytes, parseLabel(name))));
    return b64(bits);
  } finally {
    i.clear();
  }
}

/** `kid(S)` = the first 16 bytes of HKDF(S, "chorus/v1/kid"), base64url (§4.9). */
export async function kid(secretB64: string): Promise<string> {
  return useDecoded(inputs().text(secretB64), kidSecret);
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
    const o = i.jsonRecord(input);
    const secret = key32(i.own(unb64(o.key as string)));
    const nonce = nonce12(i.own(unb64(o.nonce as string)));
    const ad = i.own(unb64(o.ad as string));
    i.own(canonicalBytes(o.value));
    return await sealHandle({ key: await importSecret(secret), nonce, ad, value: o.value });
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
    const o = i.jsonRecord(input);
    const content = key32(i.own(unb64(o.content_key as string)));
    const nonce = nonce12(i.own(unb64(o.nonce as string)));
    const ad = i.own(unb64(o.ad as string));
    i.own(canonicalBytes(o.value));
    if (!Array.isArray(o.audiences)) throw new SealError('bad_input');
    const raw = (o.audiences as unknown[]).map((item) => {
      if (item === null || typeof item !== 'object') throw new SealError('bad_input');
      const audience = item as { key?: unknown; wrap_nonce?: unknown };
      return {
        secret: key32(i.own(unb64(audience.key as string))),
        wrapNonce: nonce12(i.own(unb64(audience.wrap_nonce as string))),
      };
    });
    const audiences = await Promise.all(raw.map(async ({ secret, wrapNonce }) => ({
      key: await importSecret(secret),
      wrapNonce,
    })));
    return await sealMultiHandle({ content, nonce, ad, value: o.value, audiences });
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
    const o = i.record(input, ['envelope', 'keys', 'ad']);
    // the envelope first, as core reads it, kept as the validated plain data it snapshots to
    const envelope = snapshotEnvelope(o.envelope);
    const secrets = i.list(o.keys).map((key) => key32(i.own(unb64(i.text(key)))));
    const ad = i.own(unb64(i.text(o.ad)));
    const keys = await Promise.all(secrets.map(importSecret));
    return await openHandle({ envelope, keys, ad });
  } finally {
    i.clear();
  }
}

/**
 * `seal_op_open` for a vector: the op, the creating op and the key map as the vector carries them
 * (JSON text). The page's opener does the work; this adapter only turns each 32-byte secret into a
 * handle, zeroing the decoded bytes in `finally`, and answers `bad_base64` / `bad_input` for a key
 * the way `api::seal_op_open` does (a wrong length is `bad_input` there, not `bad_length`).
 *
 * Every text is planned and read once, as the caller wrote it: the plan comes from the op's and the
 * creating op's own text and is handed to `openOpPlanned`, never re-derived from a `JSON.parse` round
 * trip, so a bound number core refuses as non-canonical (`12.0` for `12`) is still refused here
 * (laneB E1d, Neon 2). The key map is read as serde reads it, not as `JSON.parse` does, so an
 * overwritten lone surrogate or a number out of range is `bad_input` (Neon 4).
 */
export async function openOp(opJson: string, createdJson: string, keysJson: string): Promise<unknown> {
  const i = inputs();
  try {
    const [opText, createdText, keysText] = [i.text(opJson), i.text(createdJson), i.text(keysJson)];
    // core's order, as `api::seal_op_open` reads its arguments (laneB E1d, Neon 4): the op and the
    // creating op are validated — serde's parse with its depth bound, the kind, the creator — before
    // a key is decoded, so an op it refuses is `bad_input` even when the key text is no base64url.
    // The creating op's text is passed as the caller wrote it: core trims ASCII whitespace, not a
    // byte-order mark (ECMAScript's `trim` does), so a document that starts with U+FEFF is
    // `bad_input` on every reader (b7). '' and ' ' are still an op that binds its own values, in core.
    const plan = await sealOpOpenPlanJson(opText, createdText);
    let entries: unknown;
    try {
      entries = serdeJson(keysText, SERDE_DEPTH);
    } catch {
      // serde's own refusals: a syntax error, a lone surrogate in any string, a number out of
      // range, a text nested past its recursion budget
      throw new SealError('bad_input');
    }
    if (entries === null || typeof entries !== 'object' || Array.isArray(entries)) throw new SealError('bad_input');
    // every rule and every secret is checked and decoded here, synchronously, before one is
    // imported: a bad entry a later one carries cannot leave an earlier decode alive past
    // `finally`, and no promise exists yet to be left without a rejection handler (Neon 3). A
    // string with a lone surrogate is no text at all, so it is `bad_input` before `unb64` can
    // call it `bad_base64`, as serde refuses the escape.
    const lists: { rule: string; secrets: Bytes[] }[] = [];
    // core reads a rule map from a sorted BTreeMap; JSON text order (and JS property order) must not
    // change which invalid entry is met first, so sort by the same comparator before validating
    const rules = Object.keys(entries as Record<string, unknown>).sort(compareText);
    for (const rule of rules) {
      const list = (entries as Record<string, unknown>)[rule];
      const name = i.text(rule);
      if (!Array.isArray(list)) throw new SealError('bad_input');
      const secrets: Bytes[] = [];
      for (const item of list as unknown[]) {
        const bytes = i.own(unb64(i.text(item)));
        if (bytes.length !== 32) throw new SealError('bad_input');
        secrets.push(bytes);
      }
      lists.push({ rule: name, secrets });
    }
    // a `Map` keyed by rule, so a "__proto__" rule is an ordinary entry and Object.prototype's
    // setter cannot reparent it: core's `BTreeMap` ignores an unused entry
    const map = new Map<string, readonly SealKey[]>();
    await Promise.all(
      lists.map(async ({ rule, secrets }) => {
        map.set(rule, await Promise.all(secrets.map((secret) => importSecret(secret))));
      }),
    );
    return await openOpPlanned(i, opText, createdText, plan, { map });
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
  const i = inputs();
  try {
    const o = i.jsonRecord(input);
    const rawKey = key32(i.own(unb64(o.key as string)));
    const nonce = nonce12(i.own(unb64(o.nonce as string)));
    const secret = i.own(unb64(o.secret as string));
    const what = checkText(o.what as string);
    const to = checkText(o.to as string);
    const context = i.own(contextBytes(o.context));
    const key = await importSecret(rawKey);
    return b64(await wrapWith(key.wrap, nonce, secret, what, to, context));
  } finally {
    i.clear();
  }
}

/** The secret of a symmetric wrap, as base64url: the vectors compare those bytes. */
export async function unwrap(input: UnwrapInput): Promise<string> {
  const i = inputs();
  try {
    const o = i.jsonRecord(input);
    const rawKey = key32(i.own(unb64(o.key as string)));
    const wrapped = i.own(unb64(o.wrapped as string));
    const what = checkText(o.what as string);
    const to = checkText(o.to as string);
    const context = i.own(contextBytes(o.context));
    const key = await importSecret(rawKey);
    return b64(i.own(await unwrapWith(key.wrap, wrapped, what, to, context)));
  } finally {
    i.clear();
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
  const i = inputs();
  try {
    const o = i.jsonRecord(input) as Partial<Record<keyof EciesWrapInput, unknown>>;
    const jwk = o.ephemeral_jwk as { x?: unknown; y?: unknown } | undefined;
    if (typeof o.ephemeral_pkcs8 !== 'string') throw new SealError('bad_input');
    const privateKey = await useDecoded(o.ephemeral_pkcs8, importExchangePrivate);
    const point = i.own(pointOfJwk(jwk));
    const recipient = await importExchangePublic(i.own(unb64(o.recipient_spki as string)));
    const owned = {
      nonce: nonce12(i.own(unb64(o.nonce as string))),
      secret: i.own(unb64(o.secret as string)),
      what: checkText(o.what as string),
      to: checkText(o.to as string),
      context: i.own(contextBytes(o.context)),
    };
    return b64(await eciesWrapWithKey(privateKey, point, recipient, owned));
  } finally {
    i.clear();
  }
}

/** Open an ECIES wrap with the vector's PKCS#8; `bad_point` for an `E` off the curve (§4.9). */
export async function eciesUnwrap(input: EciesUnwrapInput): Promise<string> {
  const i = inputs();
  try {
    const o = i.jsonRecord(input) as Partial<Record<keyof EciesUnwrapInput, unknown>>;
    const pkcs8 = o.private_pkcs8 as string;
    const derive = o.public_point === undefined;
    const privateKey = await useDecoded(pkcs8, derive ? importExchangePrivateExtractable : importExchangePrivate);
    const publicPoint = i.own(derive ? await pointOfPrivate(privateKey) : unb64(o.public_point as string));
    // the raw form: a vector may carry a 32-byte key, which the app's public `eciesUnwrap` refuses;
    // the context is decoded before the wrap, as it always was. `fixture` lets the adapter hand in
    // the extractable key it needs when it derives the point from the vector's PKCS#8.
    const context = i.own(contextBytes(o.context));
    const secret = await eciesUnwrapRaw({
      key: { privateKey, publicPoint },
      wrapped: i.own(unb64(o.wrapped as string)),
      what: checkText(o.what as string),
      to: checkText(o.to as string),
      context,
    }, true);
    return b64(i.own(secret));
  } finally {
    i.clear();
  }
}

/**
 * A 65-byte point from a JWK's `x` and `y`; the vector's ephemeral key carries it. Each coordinate
 * must be 32 bytes, `bad_point` otherwise: a longer one overran the point (a raw `RangeError`) and a
 * shorter one left a zero byte, a different point (laneB F6, Opus nit 6).
 */
function pointOfJwk(jwk: { x?: unknown; y?: unknown } | undefined): Bytes {
  if (!jwk || typeof jwk !== 'object' || typeof jwk.x !== 'string' || typeof jwk.y !== 'string') {
    throw new SealError('bad_input');
  }
  const [x, y] = [unb64(jwk.x), unb64(jwk.y)];
  if (x.length !== 32 || y.length !== 32) throw new SealError('bad_point');
  const point = new Uint8Array(65);
  point[0] = 0x04;
  point.set(x, 1);
  point.set(y, 33);
  return point;
}

/** `HMAC-SHA256(key, statement)`, 32 bytes, base64url (§4.9). */
export async function mac(keyB64: string, statementB64: string): Promise<string> {
  const i = inputs();
  const [key, statement] = [i.text(keyB64), i.text(statementB64)];
  return b64(await hmacSha256(await useDecoded(key, importHmacKey), unb64(statement)));
}

/** Whether a MAC tag matches, in constant time (§4.9). */
export async function macVerify(keyB64: string, statementB64: string, tagB64: string): Promise<boolean> {
  const i = inputs();
  const [key, statement, tag] = [i.text(keyB64), i.text(statementB64), i.text(tagB64)];
  return macMatches(await useDecoded(key, importHmacKey), unb64(statement), unb64(tag));
}

/** ECDSA P-256/SHA-256 over a signature statement: `r ‖ s`, 64 bytes, base64url (§4.9). */
export async function sign(privatePkcs8B64: string, statementB64: string): Promise<string> {
  const i = inputs();
  const [pkcs8, statement] = [i.text(privatePkcs8B64), i.text(statementB64)];
  const privateKey = await useDecoded(pkcs8, importSigningPrivate);
  return b64(await signHandle({ key: { privateKey }, statement: unb64(statement) }));
}

/**
 * Whether a signature verifies; `false` for a well-formed signature over another statement,
 * `bad_point`/`bad_signature` for a malformed key or signature (§4.9).
 */
export async function verify(spkiB64: string, statementB64: string, sigB64: string): Promise<boolean> {
  const i = inputs();
  const [spki, statement, sig] = [i.text(spkiB64), i.text(statementB64), i.text(sigB64)];
  const key = await importSigningPublic(unb64(spki));
  return verifyWith(key, unb64(statement), unb64(sig));
}

/** Seal a whole file: `{blob, size, hash}` with `hash` the SHA-256 of the blob (§3.6). */
export async function fileSeal(input: FileSealInput): Promise<FileSealed> {
  return fileSealBytes(inputs().jsonRecord(input) as unknown as FileSealInput);
}

/** Open a whole file; `open_failed` when a chunk does not open (§3.6). */
export async function fileOpen(input: FileOpenInput): Promise<string> {
  return fileOpenBytes(inputs().jsonRecord(input) as unknown as FileOpenInput);
}

function contextBytes(context: unknown): Bytes {
  return context === undefined || context === null ? new Uint8Array(0) : unb64(context as string);
}
