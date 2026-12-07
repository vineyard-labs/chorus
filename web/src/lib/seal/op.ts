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
import { sealOpOpenFinishJson, sealOpOpenPlanJson, sealOpValueProblemJson } from './layout';
import type { SealOpOpenPlan, SealOpOpenSlot } from './layout';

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
   * The op to open, as **the wire's own JSON text**: the record exactly as received, which keeps
   * number tokens a parsed value loses (`12e0` for `12`), so a forbidden bound number is refused by
   * core exactly as the native reader refuses it (laneB E1 Astra B5).
   *
   * Text only. A parsed object cannot say how its numbers were written, and `JSON.stringify` +
   * `JSON.parse` would authenticate a `12e0` as the integer `12` — the acceptance hole B5 closed at
   * the raw reader. A locally built value therefore goes through `JSON.stringify` *at the caller*
   * before it crosses this boundary, which is what a writer does anyway (laneB E1 fix-r3 R6).
   */
  op: string;
  /** The creating op `{account_id, payload}` an edit binds, as its wire JSON text. */
  created?: string | null;
  /**
   * The keys to open with: a record by rule (`{"space": [key]}`, or `"audience:<field>"` with the
   * bare rule as the fallback, as `api::seal_op_open` takes it), or a resolver called per slot.
   */
  keys: KeyResolver | Record<string, readonly SealKey[]>;
}

export type OpenOpResult =
  /**
   * Success: `op` is the record with every sealed path filled — the opened value, or `null` where
   * the device could not open it. `locked` names the paths left null because their envelope names
   * no key id this device holds, `newer` those whose envelope is a later version this build cannot
   * read; each list is absent when empty. A held key whose tag does not verify is not locked: the
   * record fails as `open_failed` instead (D-305). Neither null means the field was absent or
   * cleared: read the two lists before treating a null as "not set" (ENCRYPTION.md §8.3, §3.1).
   */
  | { ok: true; op: unknown; locked?: string[]; newer?: string[] }
  /** Nothing is delivered: `[path, code]` for every refusal, sorted by path. */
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

/**
 * The cipher loop and refill of one op whose plan is already read: every slot against the keys its
 * rule resolves to, then `open_finish` with the opened values. Exported for `./raw`'s vector
 * adapter, which plans once from the caller's JSON text and must not round-trip it through
 * `JSON.parse` (a bound number core refuses as non-canonical would come back canonical; laneB E1d,
 * Neon 2); `./index` does not export it. The caller owns `i` and clears it. `createdJson` is the
 * creating op's text the plan was read with, which the refill measures again (laneB E1 fix-r7 item 2).
 */
export async function openOpPlanned(
  i: Inputs,
  opJson: string,
  createdJson: string,
  plan: SealOpOpenPlan,
  keys: Keys,
): Promise<OpenOpResult> {
  const failures: [string, string][] = plan.failures.map(([path, code]) => [path, code]);
  // Core uses the empty path for a terminal plan refusal.
  if (failures.some(([path]) => path === '')) return { ok: false, failures };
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
      // §3.1/§3.4/§3.5/§3.6: an opened value that cannot stand at its path (a file key or card
      // avatar key that is not 32 bytes, or an opened plaintext shaped like an envelope) fails at
      // its path with core's exact code. Core answers the rule: the page keeps no copy of it
      // (laneB E1 fix-r2 F6, r7 findings 2 & 5, D-443), and the value is written as
      // `jsonWithNegativeZero` so a `-0` a legacy ciphertext holds still reaches core as itself.
      const problem = await sealOpValueProblemJson(slot.path, jsonWithNegativeZero(value));
      if (problem !== '') failures.push([slot.path, problem]);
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
  let op: unknown;
  try {
    op = await sealOpOpenFinishJson(opJson, createdJson, jsonWithNegativeZero([...opened, ...nulls]));
  } catch (e) {
    if (!(e instanceof SealError)) throw e;
    // match `op::open`'s whole-record refill refusal (`[("", code)]`) rather than throwing
    return { ok: false, failures: [['', e.code]] };
  }
  const result: { ok: true; op: unknown; locked?: string[]; newer?: string[] } = { ok: true, op };
  if (locked.length > 0) result.locked = locked;
  if (newer.length > 0) result.newer = newer;
  return result;
}

/**
 * Open every sealed value of an op against the caller's keys (§8.3). The plan names each path, its
 * associated data and its envelope; each envelope is opened with the keys its rule resolves to, and
 * the opened values are put back through `open_finish`. Every hard failure is reported as
 * `[path, code]` and sorted — a structural refusal (`must_seal`, `bad_envelope`), a corrupt
 * plaintext (`bad_input`), a tag that does not verify — and when there is one, nothing is delivered
 * (`{ok: false}`).
 *
 * A missing key is not a hard failure: a path whose envelope names no key id this device holds is
 * `locked` (a held key that matches one it names but does not verify it fails the record as
 * `open_failed`, D-305), and one whose envelope is a later version is `newer`. Both outcomes are
 * kept apart, and a field of either is left `null` beside the values that opened (§3.1, §8.3). A
 * key map or resolver answer that is not a list of issued keys rejects the call instead
 * (`bad_input` / `bad_key`), as the record map is checked up front.
 *
 * Success is `{ok: true, op, locked?, newer?}`: every sealed path is filled, with the opened value
 * or `null`, and the two optional lists name the paths that stayed null — `locked` (their envelope
 * names no key id this device holds) and `newer` (the envelope is a later version). A null there is
 * not an absent or cleared field: consult the lists before projecting absence. A value that fails to
 * open, or opens to a value it cannot be (§3.6), fails the record as a whole instead of shrinking the
 * lists.
 */
export async function openOp(input: OpenOpInput): Promise<OpenOpResult> {
  const i = inputs();
  try {
    const o = i.record(input, ['op', 'created', 'keys']);
    // the wire's text, as written: `JSON.parse` + a writer cannot recover that a bound number was
    // `12e0`, which §3.4 refuses (B5), so a parsed object is not an op this boundary accepts (R6)
    const opJson = i.text(o.op);
    const createdJson = o.created === undefined || o.created === null ? '' : i.text(o.created);
    const keys = snapshotKeys(i, o.keys);
    const plan: SealOpOpenPlan = await sealOpOpenPlanJson(opJson, createdJson);
    return await openOpPlanned(i, opJson, createdJson, plan, keys);
  } finally {
    i.clear();
  }
}
