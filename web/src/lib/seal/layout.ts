// Typed wrappers over the sealing layout exports of the wasm core (crates/chorus-wasm).
//
// These are the parts of track E that need no cipher — associated data, padding, envelope parsing,
// statements, ids, codes, Shamir and the file plan — so the browser gets them from the same Rust
// code as the server, Android and the vectors. `fixtures.test.ts` runs the layout vectors through
// these wrappers, so a drift in the binding is a failing test rather than a wrong byte.
//
// Each wrapper awaits `loadCore()` first: in the app the core is already loaded at start, and a
// caller that reaches a layout before that just pays the one load.
//
// The arguments are checked before they cross the binding, never coerced by it: a wasm `u32`
// parameter takes a JS number modulo 2^32 and truncates a fraction, and `JSON.stringify` turns -0
// into 0 and NaN, an infinity, `undefined` or a hole into `null` (a valid bound value). So an epoch
// or a count that is not a `u32` is `bad_input`, a file length that is not one is `bad_size` (as
// `filePlan` and core's `file::plan` refuse it), a padding length past 2^32 takes `./pad`'s copy of
// core's arithmetic, and the AD input is checked as the worker's `buildAd` checks it. A string
// argument must be a primitive string with no lone surrogate (`bad_input`), checked before the core
// is awaited: wasm-bindgen would write a lone surrogate as U+FFFD.
//
// Every argument is read through the seal modules' one boundary (`boundary.ts`, laneB F5): strings
// with `text`, and a JSON argument (an op, a creating op, a stage 1 record) as the JSON text of its
// snapshot, never `JSON.stringify` of the caller's value — which turns -0 into 0, a hole or a
// non-finite number into `null` (a field the planner then skips), drops `undefined`, and throws a
// raw TypeError on a BigInt or a cycle (Astra 3, Hydrogen 1). A refusal is `bad_input`.

import { loadCore } from '../core';
import * as wasm from '../core/pkg/chorus_wasm.js';
import { inputs } from './boundary';
import { snapshotEnvelope, type EnvelopeCheck } from './envelope';
import { SealError, toSealError } from './errors';
import type { SealCode } from './errors';
import { isPaddedLen, paddedLen } from './pad';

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

const U32_MAX = 0xffffffff;

/** `n` when it is an integer a wasm `u32` parameter carries unchanged, or `code`. */
function u32(n: unknown, code: SealCode = 'bad_input'): number {
  if (typeof n !== 'number' || !Number.isInteger(n) || Object.is(n, -0) || n < 0 || n > U32_MAX) throw new SealError(code);
  return n;
}

/** `n` when it is a length: a non-negative safe integer, or `bad_input`. */
function length(n: unknown): number {
  if (typeof n !== 'number' || !Number.isSafeInteger(n) || Object.is(n, -0) || n < 0) throw new SealError('bad_input');
  return n;
}

/**
 * A string argument passed to the binding as is: a primitive string with no lone surrogate, or
 * `bad_input`, checked before the core is awaited (the boundary's `text`). wasm-bindgen would read a
 * non-string's `length` and characters after that await and write a lone surrogate as U+FFFD, where
 * core and the worker refuse it.
 */
const text = (value: unknown): string => inputs().text(value);

/** The JSON text of a JSON options object's snapshot (the boundary's `jsonRecord`). */
const recordText = (value: unknown): string => JSON.stringify(inputs().jsonRecord(value));

/** The JSON text of a JSON value's snapshot (the boundary's `json`). */
const jsonText = (value: unknown): string => inputs().jsonText(value);

/**
 * A whole op's JSON text (the boundary's `opText`): -0 reaches core as `-0`, which plans at a plain
 * path and is `bad_input` at a sealed or bound one, as in Rust (laneB F6, Opus 2).
 */
const opText = (value: unknown): string => inputs().opText(value);

/** A creating op's JSON text, or the empty text for an op that binds its own values. */
const createdText = (created: unknown): string => (created === undefined || created === null ? '' : opText(created));

/** A string (one with a lone surrogate reaches core as a JSON escape, which core refuses). */
function adText(value: unknown): string {
  if (typeof value !== 'string') throw new SealError('bad_input');
  return value;
}

/**
 * A bound value that `JSON.stringify` carries unchanged and core can take: `null`, a string, a
 * safe integer that is not -0, or a list of strings with no holes. Anything else is `bad_input`
 * here, as core's `ad::bound_text` and the worker's `boundText` refuse it, rather than whatever
 * value its JSON text would become.
 */
function boundValue(value: unknown): BoundValue {
  if (value === null || typeof value === 'string') return value;
  if (typeof value === 'number') {
    if (!Number.isSafeInteger(value) || Object.is(value, -0)) throw new SealError('bad_input');
    return value;
  }
  if (Array.isArray(value)) {
    const out: string[] = [];
    // an index loop: a hole is not a string (and JSON text would make it `null`)
    for (let i = 0; i < value.length; i++) out.push(adText(value[i]));
    return out;
  }
  throw new SealError('bad_input');
}

/**
 * The AD input as plain data whose JSON text is exactly what was checked.
 */
function adInput(input: SealAdInput): SealAdInput {
  if (!input || typeof input !== 'object') throw new SealError('bad_input');
  const { scope, table, row, path, bound, boundJson } = input;
  const out: SealAdInput = { scope: adText(scope), table: adText(table), row: adText(row), path: adText(path) };
  const hasValues = bound !== undefined && bound !== null;
  const hasTokens = boundJson !== undefined && boundJson !== null;
  // one form of the table or the other: a caller that gives both has not said which spelling is the
  // wire's, so the AD is `bad_input` rather than one of the two silently winning (fix-r4 F2)
  if (hasValues && hasTokens) throw new SealError('bad_input');
  if (hasTokens) {
    if (!Array.isArray(boundJson)) throw new SealError('bad_input');
    const pairs: [string, string][] = [];
    for (let i = 0; i < boundJson.length; i++) {
      const pair: unknown = boundJson[i];
      if (!Array.isArray(pair) || pair.length !== 2) throw new SealError('bad_input');
      // the token itself is text: core judges its spelling, so nothing here parses it
      pairs.push([adText(pair[0]), adText(pair[1])]);
    }
    out.boundJson = pairs;
    return out;
  }
  if (bound === undefined || bound === null) return out;
  if (!Array.isArray(bound)) throw new SealError('bad_input');
  const pairs: [string, BoundValue][] = [];
  for (let i = 0; i < bound.length; i++) {
    const pair: unknown = bound[i];
    if (!Array.isArray(pair) || pair.length !== 2) throw new SealError('bad_input');
    pairs.push([adText(pair[0]), boundValue(pair[1])]);
  }
  out.bound = pairs;
  return out;
}

/** A bound value of §3.3: a string, an integer, a list of strings, or `null` when absent. */
export type BoundValue = string | number | null | string[];

export interface SealAdInput {
  scope: string;
  table: string;
  row: string;
  path: string;
  /** `[name, value]` in the table's order, for values this device holds; absent or `null` binds nothing. */
  bound?: [string, BoundValue][] | null;
  /**
   * `[name, JSON token]` in the table's order, as the wire wrote it: what a remote record's AD is
   * built from, because a parsed number cannot say it was written `12e0` (§3.4 refuses it), and core
   * judges the token as written (laneB E1 Astra B5, fix-r4 F2). Never both this and `bound`.
   */
  boundJson?: [string, string][] | null;
}

/**
 * The padded length of a plaintext of `len` bytes (§3.4). A length past 2^32 does not fit the
 * binding's `u32`, so it takes `./pad`'s arithmetic, which is core's (`pad.rs` and `seal.test.ts`
 * pin the same numbers above 2^32); `bad_size` when the answer is not a safe integer.
 */
export async function sealPaddedLen(len: number): Promise<number> {
  const n = length(len);
  if (n > U32_MAX) {
    const padded = paddedLen(n);
    if (!Number.isSafeInteger(padded)) throw new SealError('bad_size');
    return padded;
  }
  return call(() => wasm.sealPaddedLen(n), json<number>);
}

/**
 * Whether `n` is a length padding can produce (§3.4). It answers for every length
 * `sealPaddedLen` can give, 2^32 included (the padding of 2^32 - 1 bytes), with the same split.
 */
export async function sealIsPaddedLen(n: number): Promise<boolean> {
  const checked = length(n);
  if (checked > U32_MAX) return isPaddedLen(checked);
  return call(() => wasm.sealIsPaddedLen(checked), json<boolean>);
}

/** Padded bytes, base64url in and out: the plaintext, `0x80`, then `0x00` (§3.4). */
export async function sealPad(plainB64: string): Promise<string> {
  const plain = text(plainB64);
  return call(() => wasm.sealPad(plain), json<string>);
}

/** The plaintext of padded bytes, base64url in and out; `bad_padding` otherwise (§3.4). */
export async function sealUnpad(paddedB64: string): Promise<string> {
  const padded = text(paddedB64);
  return call(() => wasm.sealUnpad(padded), json<string>);
}

/** The associated data of §3.3, base64url: each bound value taken as its canonical JSON text. */
export async function sealAd(input: SealAdInput): Promise<string> {
  const ad = JSON.stringify(adInput(inputs().jsonRecord(input) as unknown as SealAdInput));
  return call(() => wasm.sealAd(ad), json<string>);
}

/**
 * Parse an envelope (§3.1): its form, key ids and, for `k`, its nonce and ciphertext length.
 *
 * It takes the envelope already parsed, so it cannot see what core's reader refuses in the text
 * before parsing (a duplicate member, a number past a double, nesting past serde's limit). For the
 * text, which answers exactly as `seal_envelope_check` does, use `checkEnvelopeText` (laneB F7).
 */
export async function sealEnvelopeCheck(envelope: unknown): Promise<EnvelopeCheck> {
  const checked = JSON.stringify(snapshotEnvelope(envelope));
  return call(() => wasm.sealEnvelopeCheck(checked), json<EnvelopeCheck>);
}

/** A wrap's associated data (§4.9), base64url. */
export async function sealWrapAd(what: string, to: string, contextB64: string): Promise<string> {
  const [w, t, context] = [text(what), text(to), text(contextB64)];
  return call(() => wasm.sealWrapAd(w, t, context), json<string>);
}

/** A MAC statement (§4.9), base64url. */
export async function sealMacStatement(purpose: string, account: string, fieldsB64: string): Promise<string> {
  const [p, a, fields] = [text(purpose), text(account), text(fieldsB64)];
  return call(() => wasm.sealMacStatement(p, a, fields), json<string>);
}

/** A signature statement (§4.9), base64url. */
export async function sealSigStatement(purpose: string, account: string, e: number, fieldsB64: string): Promise<string> {
  const [p, a] = [text(purpose), text(account)];
  const epoch = u32(e);
  const fields = text(fieldsB64);
  return call(() => wasm.sealSigStatement(p, a, epoch, fields), json<string>);
}

/** `kid(Q)` = the first 16 bytes of SHA-256(SPKI) (§4.9). */
export async function sealKidPublic(spkiB64: string): Promise<string> {
  const spki = text(spkiB64);
  return call(() => wasm.sealKidPublic(spki), json<string>);
}

/** Shamir's split of a 32-byte secret into `n` shares, any `t` of which recover it (§4.9). */
export async function sealShamirSplit(secretB64: string, t: number, n: number, randomB64: string): Promise<string[]> {
  const secret = text(secretB64);
  const [threshold, count] = [u32(t), u32(n)];
  const random = text(randomB64);
  return call(() => wasm.sealShamirSplit(secret, threshold, count, random), json<string[]>);
}

/** Shamir's combine over exactly the shares given (§4.9). */
export async function sealShamirCombine(shares: string[]): Promise<string> {
  const i = inputs();
  const input = JSON.stringify(i.list(shares).map((share) => i.text(share)));
  return call(() => wasm.sealShamirCombine(input), json<string>);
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

/**
 * The chunk plan of a plain file of `len` bytes with a 7-byte prefix (§3.6). A length that is not a
 * byte count, or one past 2^32 (whose padding is over the 4 GiB cap), is `bad_size`, as `filePlan`
 * and core's `file::plan` answer.
 */
export async function sealFilePlan(len: number, prefixB64: string): Promise<SealFilePlan> {
  const n = u32(len, 'bad_size');
  // the prefix is a string argument like every other (F3-O2): read and checked before `call` awaits
  const prefix = text(prefixB64);
  return call(() => wasm.sealFilePlan(n, prefix), json<SealFilePlan>);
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
  const checked = text(kind);
  return call(() => wasm.sealClasses(checked), json<SealClassRow[]>);
}

/** One op's payload, classified (§2.2). */
export interface SealClassified {
  sealed: SealClassRow[];
  /** The payload paths that are not sealed, as concrete paths. */
  plain: string[];
}

/** One op's payload classified: which paths are sealed and under which rule, and which are plain. */
export async function sealClassify(op: SealOpInput): Promise<SealClassified> {
  const opJson = opText(op);
  return call(() => wasm.sealClassify(opJson), json<SealClassified>);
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
  const opJson = opText(op);
  const at = text(path);
  return call(() => wasm.sealCoordinates(opJson, at), json<SealCoordinates>);
}

/**
 * The creating op an edit's envelopes bind to (§3.3): `{account_id, payload}`, as core's JSON entry
 * points take it. The account is the creator's, not the editor's, and the payload supplies the
 * item's values.
 */
export interface SealCreatedOp {
  account_id: string;
  payload: unknown;
}

/**
 * The plain values the envelope at `path` binds, in §3.3's order. `created` is the creating op,
 * `{account_id, payload}` ([`SealCreatedOp`]): an edit requires it, and its envelopes bind the
 * creator's account and the created item's values; absent or `null` when the op binds its own.
 */
export async function sealBound(
  op: SealOpInput,
  path: string,
  created?: SealCreatedOp | null,
): Promise<[string, BoundValue][]> {
  const opJson = opText(op);
  const at = text(path);
  const createdJson = createdText(created);
  return call(() => wasm.sealBound(opJson, at, createdJson), json<[string, BoundValue][]>);
}

/** One slot of an op's seal plan (§3.3): what to seal at `path`, its AD and its canonical text. */
export interface SealOpSlot {
  path: string;
  rule: string;
  field: string | null;
  coordinates: SealCoordinates;
  bound: [string, BoundValue][];
  ad: string;
  canonical: string;
}

/**
 * One op's seal plan (§3.3): the slots, sorted by path, and `input`, core's digest of the op and
 * creating op it planned. `sealOpFinish` takes the digest back with the same op and creating op,
 * and refuses another (laneB E1 fix-r6 item 2).
 */
export interface SealOpPlan {
  input: string;
  slots: SealOpSlot[];
}

/**
 * What to seal in one op (§3.3). `created` is the creating op `{account_id, payload}` an edit
 * requires; absent or `null` for an op that binds its own values.
 */
export async function sealOpPlan(op: unknown, created?: SealCreatedOp | null): Promise<SealOpPlan> {
  // the op's own JSON text is its snapshot's: a hole or a non-finite number is bad_input here, as
  // core answers for the text, never a different value planned in its place (Astra 3); a -0 is
  // written as `-0` and judged by core where it judges (laneB F6)
  const opJson = opText(op);
  const createdJson = createdText(created);
  return call(() => wasm.sealOpPlan(opJson, createdJson), json<SealOpPlan>);
}

/**
 * What to seal when resealing an op after the server's `stale_key` (§8.2): `sealOpPlan` from the
 * op's plaintext only. A writer without keys cannot vouch for an envelope already in the op, so an
 * op that still holds one (or a later-version field) at a sealed path is `bad_input`, never planned
 * around and resent. Use pending plaintext or extract the op from an `openOp` result only
 * after checking that both `locked` and `newer` are empty. Each list identifies null placeholders
 * for unavailable plaintext.
 */
export async function sealOpReseal(op: unknown, created?: SealCreatedOp | null): Promise<SealOpPlan> {
  const opJson = opText(op);
  const createdJson = createdText(created);
  return call(() => wasm.sealOpReseal(opJson, createdJson), json<SealOpPlan>);
}

/**
 * The op with each envelope put back at its planned path. `op` and `created` are the ones planned,
 * `plan.input` is the digest `sealOpPlan` returned for them and `plan.slots` exactly its paths; a
 * finished record any reader would refuse is `bad_input` (laneB E1 fix-r6 item 2).
 */
export async function sealOpFinish(
  op: unknown,
  created: SealCreatedOp | null | undefined,
  plan: { input: string; slots: { path: string; envelope: unknown }[] },
): Promise<unknown> {
  const opJson = opText(op);
  const createdJson = createdText(created);
  const planJson = jsonText(plan);
  return call(() => wasm.sealOpFinish(opJson, createdJson, planJson), json<unknown>);
}

/** The server's keyless view of a sealed op (§8.2): `{ok, failures: [[path, code], …]}`. */
export async function sealOpCheck(op: unknown): Promise<{ ok: boolean; failures: [string, string][] }> {
  const opJson = opText(op);
  return call(() => wasm.sealOpCheck(opJson), json<{ ok: boolean; failures: [string, string][] }>);
}

/** One sealed value to open (§8.3): where it lives, the key its rule names, and its envelope. */
export interface SealOpOpenSlot {
  path: string;
  rule: string;
  /** The audience field whose key opens it; `null` for every other rule. */
  field: string | null;
  coordinates: SealCoordinates;
  bound: [string, BoundValue][];
  /** The associated data to open the envelope with, base64url. */
  ad: string;
  /** The key ids the envelope names, base64url, in its own order: what the caller resolves. */
  kids: string[];
  /** The envelope as the payload carries it. */
  envelope: unknown;
}

/** What to open in one op: the slots to open with WebCrypto, and the paths already refused. */
export interface SealOpOpenPlan {
  slots: SealOpOpenSlot[];
  /** `[path, code]`; an empty path means the op itself could not be classified. */
  failures: [string, string][];
  /** Sealed paths holding a newer `$s` than this build reads: shown as "needs a newer Chorus". */
  newer: string[];
}

/**
 * `seal_op_open_plan` on JSON text: the half [`openOp`](./op) calls after it has read its caller's
 * objects once. Not exported from `./index`: app code uses `openOp`.
 */
export async function sealOpOpenPlanJson(opJson: string, createdJson: string): Promise<SealOpOpenPlan> {
  const i = inputs();
  const [op, created] = [i.text(opJson), i.text(createdJson)];
  return call(() => wasm.sealOpOpenPlan(op, created), json<SealOpOpenPlan>);
}

/**
 * What to open in one op (§8.3), without a cipher, from **the wire's own JSON text**: the record as
 * it arrived, which keeps number tokens a parsed value loses (`12e0` for `12`), so a bound number
 * the native reader refuses is refused here too (laneB E1 Astra B5, fix-r4 F2). A parsed object
 * cannot say how its numbers were written, so it is not an argument this boundary has; a locally
 * built op goes through `JSON.stringify` at the caller, which is what a writer's op is before it is
 * sent. `createdJson` is the creating op's text, empty when the op binds its own values.
 */
export async function sealOpOpenPlan(opJson: string, createdJson: string): Promise<SealOpOpenPlan> {
  return sealOpOpenPlanJson(opJson, createdJson);
}

/**
 * `seal_op_open_finish` on JSON text: `[{"path","value"}, …]`, exactly the plan's paths. The text
 * goes straight to core, which keeps every number as written — including a `-0` a legacy ciphertext
 * holds, which the caller writes out with `jsonWithNegativeZero` (§3.4). `sealOpOpenFinish` below
 * refuses `-0` instead: it takes values through `jsonText`, which only carries what a sealed
 * plaintext may hold. `createdJson` is the creating op's text, as `sealOpOpenPlanJson` takes it: the
 * refill checks the sealed input's bindings as the opener does. Refilling a value has its own
 * plaintext depth limit and does not reserve space for a future envelope.
 */
export async function sealOpOpenFinishJson(opJson: string, createdJson: string, slotsJson: string): Promise<unknown> {
  const i = inputs();
  const [op, created, slots] = [i.text(opJson), i.text(createdJson), i.text(slotsJson)];
  return call(() => wasm.sealOpOpenFinish(op, created, slots), json<unknown>);
}

/** The op with each opened value put back at its path; the slots must be exactly the plan's. */
export async function sealOpOpenFinish(
  op: unknown,
  created: SealCreatedOp | null | undefined,
  slots: { path: string; value: unknown }[],
): Promise<unknown> {
  const opJson = opText(op);
  const createdJson = createdText(created);
  const slotsJson = jsonText(slots);
  return sealOpOpenFinishJson(opJson, createdJson, slotsJson);
}

/**
 * The file-key rule of §3.6 for one value, from core: `""` when `valueJson` can stand at `path`,
 * else its code (`bad_input`). The page's opener asks this rather than keeping a second copy of
 * core's rule, so a change to the sealed file-key paths cannot leave the two disagreeing (laneB E1
 * fix-r2 F6, D-443).
 */
export async function sealOpValueProblemJson(path: string, valueJson: string): Promise<string> {
  const i = inputs();
  const [at, value] = [i.text(path), i.text(valueJson)];
  return call(() => wasm.sealOpValueProblem(at, value), json<string>);
}

// ---- stage 1's statements (ENCRYPTION.md §4.1, §4.2, §4.8, §4.9) ----
//
// The ones that need no cipher, from the wasm export of `chorus_core::api`: the statements, the
// recovery secret's framing, the comparison code's text and the fingerprint. The MACs, signatures
// and tags are WebCrypto's, in `./stage1`.

/** A root's one statement, base64url (§4.9). */
export async function sealRootFields(input: Record<string, unknown>): Promise<string> {
  const fields = recordText(input);
  return call(() => wasm.sealRootFields(fields), json<string>);
}

/** The statement a `link` tag covers (§4.9), base64url. */
export async function sealLinkedStatement(input: {
  account: string;
  device_id: string;
  seal_spki: string;
}): Promise<string> {
  const fields = recordText(input);
  return call(() => wasm.sealLinkedStatement(fields), json<string>);
}

/** The text `seal_sig` signs (§4.1). */
export async function sealSealSigInput(input: { device_id: string; seal_spki: string }): Promise<string> {
  const fields = recordText(input);
  return call(() => wasm.sealSealSigInput(fields), json<string>);
}

/** The recovery secret of §4.9, base64url. */
export async function sealRecoverySecret(input: {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}): Promise<string> {
  const fields = recordText(input);
  return call(() => wasm.sealRecoverySecret(fields), json<string>);
}

/** A recovery secret back to its four parts (§4.9). */
export interface RecoverySecretParts {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}

export async function sealRecoverySecretDecode(secretB64: string): Promise<RecoverySecretParts> {
  const secret = text(secretB64);
  return call(() => wasm.sealRecoverySecretDecode(secret), json<RecoverySecretParts>);
}

/** The comparison code's 10 secret bytes as a person reads them (§4.9). */
export async function sealApproveCode(input: { a: string }): Promise<string> {
  const fields = recordText(input);
  return call(() => wasm.sealApproveCode(fields), json<string>);
}

/** A typed comparison code back to its 10 bytes (§4.9). */
export async function sealApproveCodeDecode(typed: string): Promise<string> {
  const code = text(typed);
  return call(() => wasm.sealApproveCodeDecode(code), json<string>);
}

/** A pinned signing key's fingerprint, 12 groups of five digits (§4.7). */
export async function sealFingerprint(input: { account: string; sign_spki: string }): Promise<string[]> {
  const fields = recordText(input);
  return call(() => wasm.sealFingerprint(fields), json<string[]>);
}
