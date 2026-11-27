// The page's whole-op opener (ENCRYPTION.md §8.3): one plan from core, one WebCrypto open per slot,
// one refill.
//
// Core's `open_plan` names every sealed path with its rule, associated data and envelope, and
// `open_finish` puts the opened values back. This module is the cipher loop between them, so the
// page opens an op with the same classification, ADs and refusals as Rust and Android (D-443): the
// only web-specific part is AES-GCM, which is `./envelope`'s `open` like everywhere else on the
// page. It is also what `fixtures.test.ts` runs the `seal_op_open` vectors through.
//
// Every argument is read through `boundary.ts` before the first `await`: the op's and the creating
// op's JSON text, and the key map's entries and handles. A `KeyResolver` is called per slot, after
// the plan is read; its answer is checked the same way as a record's list — and a bad answer
// (no list, a hole, a forged handle) rejects the call, as a bad record map does, rather than
// becoming a per-slot wire failure (laneB E1d, Neon 1). So nothing the caller can change while a
// slot is opening is ever read twice.

import { inputs, jsonWithNegativeZero } from './boundary';
import type { Inputs } from './boundary';
import { unb64 } from './bytes';
import { open } from './envelope';
import { SealError } from './errors';
import { heldKey } from './handles';
import { compareText } from './json';
import type { SealKey } from './keys';
import { sealOpOpenFinishJson, sealOpOpenPlanJson } from './layout';
import type { SealCreatedOp, SealOpOpenPlan, SealOpOpenSlot } from './layout';

/**
 * The keys a slot's rule names, resolved by the caller: `rule` is `"space"`, `"private"`, …,
 * `field` the audience field (`null` for every other rule), and `kids` the envelope's key ids. The
 * answer may miss the envelope's key: the slot then fails `no_key`, as core's opener answers.
 */
export type KeyResolver = (
  rule: string,
  field: string | null,
  kids: readonly string[],
) => readonly SealKey[] | Promise<readonly SealKey[]>;

export interface OpenOpInput {
  /**
   * The op to open: `{kind, scope?, …, payload}` (snapshotted and written as JSON), or the wire's
   * own JSON text as written, which keeps number tokens a parsed value loses (`12e0` for `12`); a
   * forbidden bound number is then refused by core exactly as the native reader refuses it
   * (laneB E1 Astra B5).
   */
  op: unknown;
  /** The creating op `{account_id, payload}` an edit binds, as an object or its JSON text. */
  created?: SealCreatedOp | string | null;
  /**
   * The keys to open with: a record by rule (`{"space": [key]}`, or `"audience:<field>"` with the
   * bare rule as the fallback, as `api::seal_op_open` takes it), or a resolver called per slot.
   */
  keys: KeyResolver | Record<string, readonly SealKey[]>;
}

export type OpenOpResult =
  | { ok: true; op: unknown; locked?: string[]; newer?: string[] }
  | { ok: false; failures: [string, string][] };

/**
 * The keys as the call keeps them: a snapshot of a record map, or the caller's resolver. Exported
 * for `./raw`'s vector adapter, which builds the map from JSON text and hands it to `openOpPlanned`
 * (laneB E1d, Neon 2); `./index` does not export it.
 */
export type Keys = { map: Map<string, readonly SealKey[]> } | { resolve: KeyResolver };

/**
 * The keys read now: a record map is a plain object whose members are lists of the caller's
 * handles. Every entry and every handle is checked here, before the first `await`, so a Proxy that
 * answers differently later cannot change the answer, and a forged or re-tagged handle is `bad_key`.
 * A function is kept as it is and its answer checked per slot.
 */
function snapshotKeys(i: Inputs, value: unknown): Keys {
  if (typeof value === 'function') return { resolve: value as KeyResolver };
  try {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) throw i.fail();
    const proto = Object.getPrototypeOf(value) as object | null;
    if (proto !== Object.prototype && proto !== null) throw i.fail();
    if (Object.getOwnPropertySymbols(value).length > 0) throw i.fail();
    const map = new Map<string, readonly SealKey[]>();
    for (const name of Object.getOwnPropertyNames(value)) {
      const descriptor = Object.getOwnPropertyDescriptor(value, name);
      // a key map's members are own enumerable data: an accessor or a hidden member would be read
      // after the first await, or not at all
      if (!descriptor || !('value' in descriptor) || !descriptor.enumerable) throw i.fail();
      const list = i.list(descriptor.value);
      const keys: SealKey[] = [];
      for (const key of list) keys.push(heldKey(key));
      map.set(i.text(name), Object.freeze(keys));
    }
    return { map };
  } catch (e) {
    // this module's own refusal (bad_input, bad_key), or a Proxy trap: one answer either way
    if (e instanceof SealError) throw e;
    throw i.fail();
  }
}

/** The keys of one slot from a record map, as `api::seal_op_open` resolves them. */
function mapKeys(map: Map<string, readonly SealKey[]>, slot: SealOpOpenSlot): readonly SealKey[] {
  const named = slot.field === null ? null : `${slot.rule}:${slot.field}`;
  return (named === null ? undefined : map.get(named)) ?? map.get(slot.rule) ?? [];
}

/**
 * Whether `value` is a genuine `Promise`, from any realm, judged by its `[[PromiseState]]` internal
 * slot: `Promise.prototype.then` fails on anything without the slot before any trap could run, so a
 * Proxy — even one wrapping a `Promise` — is answered `false` without a single trap firing, and no
 * rejection is left unhandled because two handlers are attached (laneB E1d, Neon 1).
 */
const promiseThen = Promise.prototype.then;

function isNativePromise(value: unknown): boolean {
  if (typeof value !== 'object' || value === null) return false;
  try {
    // `then` is taken from the prototype once, so no value's `get` trap can answer for it, and its
    // internal-slot check runs before any trap on the value itself could
    promiseThen.call(value as Promise<unknown>, () => {}, () => {});
    return true;
  } catch {
    return false;
  }
}

/**
 * A resolver's answer for one slot: a list of issued keys, or `bad_input` / `bad_key`. It is read
 * outside the per-slot cipher `try`: an answer that is no key list is the caller's bug, not a wire
 * failure of this op, and `api::seal_op_open` refuses it before opening any slot (laneB E1d, Neon 1).
 *
 * The call is made apart from the await of its answer, because `await` reads `then`: a hostile Proxy
 * in that position raises its trap's error there, which is the boundary's refusal (`bad_input`),
 * while an error the resolver itself throws — synchronously, or as a rejection of a genuine promise
 * of its own, from this realm or another — is the caller's and propagates untouched. Whether the
 * answer is a promise at all is judged by `isNativePromise`, not `instanceof`: that check would fire
 * a Proxy's `getPrototypeOf` trap in the handler and would answer `false` for another realm's
 * `Promise`. The answer's list and handles are read under the same guard, so a trap that fires while
 * they are checked is `bad_input` too.
 */
async function resolverKeys(i: Inputs, resolver: KeyResolver, slot: SealOpOpenSlot): Promise<readonly SealKey[]> {
  const answer = resolver(slot.rule, slot.field, slot.kids);
  let returned: unknown;
  try {
    returned = await answer;
  } catch (e) {
    if (isNativePromise(answer)) throw e;
    throw i.fail();
  }
  try {
    const list = i.list(returned);
    const keys: SealKey[] = [];
    for (const key of list) keys.push(heldKey(key));
    return keys;
  } catch (e) {
    // this module's own refusal (bad_input, bad_key), or a Proxy trap: one answer either way
    if (e instanceof SealError) throw e;
    throw i.fail();
  }
}

/** Failures by path in UTF-8 / code-point order, as core sorts them (`sort::by`, D-443). */
function ordered(failures: [string, string][]): [string, string][] {
  return failures.sort((a, b) => compareText(a[0], b[0]));
}

/** The sealed paths that carry a file key (§3.6): `b64(F)` for 32 bytes of `F`. */
const FILE_KEY_PATHS = new Set(['file_key', 'avatar_key', 'banner_key']);

function fileKeyOk(value: unknown): boolean {
  if (typeof value !== 'string') return false;
  try {
    return unb64(value).length === 32;
  } catch {
    return false;
  }
}

/**
 * Whether an opened (or planned) value cannot stand at `path`: a file key that is not `b64(F)` for
 * 32 bytes, or a card whose own `avatar_key` is not (§4.5, §3.6). A reader and a refill refuse it,
 * so an authenticated but unusable key never reaches the app (laneB E1 Astra A3).
 */
function fileKeyProblem(path: string, value: unknown): boolean {
  if (FILE_KEY_PATHS.has(path)) return !fileKeyOk(value);
  if (path === 'card') {
    if (value === null || typeof value !== 'object' || Array.isArray(value)) return false;
    const avatar = (value as Record<string, unknown>).avatar_key;
    return avatar !== undefined && avatar !== null && !fileKeyOk(avatar);
  }
  return false;
}

/**
 * The cipher loop and refill of one op whose plan is already read: every slot against the keys its
 * rule resolves to, then `open_finish` with the opened values. Exported for `./raw`'s vector
 * adapter, which plans once from the caller's JSON text and must not round-trip it through
 * `JSON.parse` (a bound number core refuses as non-canonical would come back canonical; laneB E1d,
 * Neon 2); `./index` does not export it. The caller owns `i` and clears it.
 */
export async function openOpPlanned(
  i: Inputs,
  opJson: string,
  plan: SealOpOpenPlan,
  keys: Keys,
): Promise<OpenOpResult> {
  const failures: [string, string][] = plan.failures.map(([path, code]) => [path, code]);
  const opened: { path: string; value: unknown }[] = [];
  // §8.3: a field whose key is not held yet, or whose envelope is newer, is reported beside the
  // values that opened; it must not hide them (laneB E1 Astra A10)
  const locked: string[] = [];
  const newer: string[] = [...(plan.newer ?? [])];
  for (const slot of plan.slots) {
    // the keys first, outside the cipher's try: only `open` failures are the op's
    const held = 'map' in keys ? mapKeys(keys.map, slot) : await resolverKeys(i, keys.resolve, slot);
    try {
      // decoded into the call's scope, so the buffer is zeroed when it ends; a -0 a legacy
      // ciphertext holds is kept as `-0` by `jsonWithNegativeZero` below
      const ad = i.own(unb64(slot.ad));
      const value = await open({ envelope: slot.envelope, keys: held as SealKey[], ad });
      // §3.6: an authenticated file key that decodes to anything but 32 bytes fails at its path
      if (fileKeyProblem(slot.path, value)) failures.push([slot.path, 'bad_input']);
      else opened.push({ path: slot.path, value });
    } catch (e) {
      if (!(e instanceof SealError)) throw e;
      if (e.code === 'no_key') locked.push(slot.path);
      else failures.push([slot.path, e.code]);
    }
  }
  // a corrupt value (a bad tag, bad padding, bad JSON, a plain value at a sealed path) fails the
  // record as a whole; nothing is delivered from it
  if (failures.length > 0) return { ok: false, failures: ordered(failures) };
  // the refill needs every sealed path: a locked or newer field stays null, and the caller learns
  // which paths they are
  const nulls = [...locked, ...newer].map((path) => ({ path, value: null }));
  const op = await sealOpOpenFinishJson(opJson, jsonWithNegativeZero([...opened, ...nulls]));
  const result: { ok: true; op: unknown; locked?: string[]; newer?: string[] } = { ok: true, op };
  if (locked.length > 0) result.locked = locked;
  if (newer.length > 0) result.newer = newer;
  return result;
}

/**
 * Open every sealed value of an op against the caller's keys (§8.3). The plan names each path, its
 * associated data and its envelope; each envelope is opened with the keys its rule resolves to, and
 * the opened values are put back through `open_finish`. Every failure is reported as `[path, code]`
 * and sorted, so a structural refusal (`must_seal`), a missing key (`no_key`) and a corrupt
 * plaintext (`bad_input`) arrive together. Nothing is returned unless every value opens. A key map
 * or resolver answer that is not a list of issued keys rejects the call instead (`bad_input` /
 * `bad_key`), as the record map is checked up front.
 */
export async function openOp(input: OpenOpInput): Promise<OpenOpResult> {
  const i = inputs();
  try {
    const o = i.record(input, ['op', 'created', 'keys']);
    // the wire's text, when the caller has it, goes to core as written: `JSON.parse` + a writer
    // cannot recover that a bound number was `12e0`, which §3.4 refuses (B5)
    const opJson = typeof o.op === 'string' ? i.text(o.op) : i.opText(o.op);
    const createdJson =
      o.created === undefined || o.created === null
        ? ''
        : typeof o.created === 'string'
          ? i.text(o.created)
          : i.opText(o.created);
    const keys = snapshotKeys(i, o.keys);
    const plan: SealOpOpenPlan = await sealOpOpenPlanJson(opJson, createdJson);
    return await openOpPlanned(i, opJson, plan, keys);
  } finally {
    i.clear();
  }
}
