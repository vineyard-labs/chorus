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
  /** The op to open, as `sealOpOpenPlan` takes it (`{kind, scope?, …, payload}`). */
  op: unknown;
  /** The creating op `{account_id, payload}` an edit binds; absent or `null` otherwise. */
  created?: SealCreatedOp | null;
  /**
   * The keys to open with: a record by rule (`{"space": [key]}`, or `"audience:<field>"` with the
   * bare rule as the fallback, as `api::seal_op_open` takes it), or a resolver called per slot.
   */
  keys: KeyResolver | Record<string, readonly SealKey[]>;
}

export type OpenOpResult = { ok: true; op: unknown } | { ok: false; failures: [string, string][] };

/** The keys as the call keeps them: a snapshot of a record map, or the caller's resolver. */
type Keys = { map: Map<string, readonly SealKey[]> } | { resolve: KeyResolver };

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
 * A resolver's answer for one slot: a list of issued keys, or `bad_input` / `bad_key`. It is read
 * outside the per-slot cipher `try`: an answer that is no key list is the caller's bug, not a wire
 * failure of this op, and `api::seal_op_open` refuses it before opening any slot (laneB E1d, Neon 1).
 *
 * The call is made apart from the await of its answer, because `await` reads `then`: a hostile Proxy
 * in that position raises its trap's error there, which is the boundary's refusal (`bad_input`),
 * while an error the resolver itself throws — synchronously, or as a rejected promise of its own —
 * is the caller's and propagates untouched.
 */
async function resolverKeys(i: Inputs, resolver: KeyResolver, slot: SealOpOpenSlot): Promise<readonly SealKey[]> {
  const answer = resolver(slot.rule, slot.field, slot.kids);
  let returned: unknown;
  try {
    returned = await answer;
  } catch (e) {
    if (answer instanceof Promise || e instanceof SealError) throw e;
    throw i.fail();
  }
  const list = i.list(returned);
  const keys: SealKey[] = [];
  for (const key of list) keys.push(heldKey(key));
  return keys;
}

/** Failures by path in UTF-8 / code-point order, as core sorts them (`sort::by`, D-443). */
function ordered(failures: [string, string][]): [string, string][] {
  return failures.sort((a, b) => compareText(a[0], b[0]));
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
    const opJson = i.opText(o.op);
    const createdJson = o.created === undefined || o.created === null ? '' : i.opText(o.created);
    const keys = snapshotKeys(i, o.keys);
    const plan: SealOpOpenPlan = await sealOpOpenPlanJson(opJson, createdJson);
    const failures: [string, string][] = plan.failures.map(([path, code]) => [path, code]);
    const opened: { path: string; value: unknown }[] = [];
    for (const slot of plan.slots) {
      // the keys first, outside the cipher's try: only `open` failures are the op's
      const held = 'map' in keys ? mapKeys(keys.map, slot) : await resolverKeys(i, keys.resolve, slot);
      try {
        // decoded into the call's scope, so the buffer is zeroed when it ends; a -0 a legacy
        // ciphertext holds is kept as `-0` by `jsonWithNegativeZero` below
        const ad = i.own(unb64(slot.ad));
        const value = await open({ envelope: slot.envelope, keys: held as SealKey[], ad });
        opened.push({ path: slot.path, value });
      } catch (e) {
        // every slot is attempted: one bad path must not hide another
        if (e instanceof SealError) failures.push([slot.path, e.code]);
        else throw e;
      }
    }
    if (failures.length > 0) return { ok: false, failures: ordered(failures) };
    return { ok: true, op: await sealOpOpenFinishJson(opJson, jsonWithNegativeZero(opened)) };
  } finally {
    i.clear();
  }
}
