// Every exported function of the seal modules through one adversarial table (laneB F5, C).
//
// The exports are enumerated from the modules themselves, not from a list written here: a new export
// with no entry in `SPECS` fails `every export has a spec`, so it cannot skip the input boundary
// (`boundary.ts`) by being forgotten. Each entry gives a valid call and the argument slots it reads;
// each slot is then replaced, one at a time, by the values of its kind's table, and the call must be
// refused with the module's own error (`SealError`, or `SwError` in the worker) and code. Finally the
// valid call runs with every object argument behind a recording Proxy and every byte argument changed
// as soon as the call returns: the answer must be the one the untouched call gives, and no argument
// may be read after the call's first `await`.

import 'fake-indexeddb/auto';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { utf8Length, wellFormed } from './boundary';
import { b64, utf8 } from './bytes';
import { SealError } from './errors';
import * as device from './device';
import * as envelope from './envelope';
import * as page from './index';
import { indexedDbBackend, openKeyring } from './keyring';
import { claimGeneration } from '../sync/persist';
import { readKey } from './keyring-read';
import * as layout from './layout';
import * as raw from './raw';
import * as recoveryCodeModule from './recovery-code';
import * as sw from './sw';

type Bytes = Uint8Array<ArrayBuffer>;
type Fn = (...args: unknown[]) => unknown;

// ---- fixtures ----

const dir = fileURLToPath(new URL('../../../../fixtures/crypto/', import.meta.url));
const fixture = (name: string): { args: unknown[]; expect: unknown } =>
  JSON.parse(readFileSync(`${dir}${name}.json`, 'utf8')) as { args: unknown[]; expect: unknown };
/** A vector's arguments as given (strings and numbers). */
const fx = (name: string): unknown[] => fixture(name).args;
/** A vector's first argument, parsed: the JSON object most entry points take. */
const fxo = (name: string): Record<string, unknown> => JSON.parse(String(fixture(name).args[0])) as Record<string, unknown>;
/** A vector's JSON-text argument, parsed, or `null` for the empty text (an absent creating op). */
const parsedOrNull = (text: unknown): unknown => (String(text) === '' ? null : JSON.parse(String(text)));

// ---- slots and their adversarial tables ----

type Kind =
  | 'text' // a string argument
  | 'optText' // a string that may be absent
  | 'bytes'
  | 'optBytes'
  | 'number'
  | 'bool'
  | 'json' // a JSON value, snapshotted
  | 'optJson'
  | 'record' // an options object
  | 'list'
  | 'keyMap' // a rule → keys record for the op opener: bad_input for its shape, bad_key for a handle
  | 'held' // a SealKey: refused with bad_key
  | 'heldList'
  | 'swHeld' // a worker key tuple: bad_key
  | 'swHeldList'
  | 'cryptoKey' // a CryptoKey argument: bad_key
  | 'envelope'; // an envelope value: bad_envelope, as core's check answers

type Path = (string | number)[];

interface Slot {
  path: Path;
  kind: Kind;
  /** The code the module answers for this slot; `bad_input` unless the kind says otherwise. */
  code?: string;
}

interface Spec {
  args: () => unknown[];
  slots: Slot[];
  /** For an answer that differs on every call (a fresh ephemeral key, a randomised signature). */
  check?: (result: unknown, args: unknown[]) => Promise<void> | void;
}

type Entry = Spec | { none: string };

const KIND_CODE: Partial<Record<Kind, string>> = {
  held: 'bad_key',
  swHeld: 'bad_key',
  cryptoKey: 'bad_key',
  envelope: 'bad_envelope',
};

/** A non-string that answers `length` and characters, as a string would. */
const getterText = (): unknown => ({ get length() { return 2; }, 0: 'A', 1: 'A', toString: () => 'AA' });
/** An object whose first member is an accessor. */
function getterBacked(value: unknown): unknown {
  const base = (value && typeof value === 'object' && !Array.isArray(value) ? { ...value } : { x: 1 }) as Record<string, unknown>;
  const key = Object.keys(base)[0] ?? 'x';
  const v = base[key];
  Object.defineProperty(base, key, { get: () => v, enumerable: true, configurable: true });
  return base;
}
function detached(n = 12): Bytes {
  const bytes = new Uint8Array(n);
  structuredClone(bytes.buffer, { transfer: [bytes.buffer] });
  return bytes;
}
function cycle(): unknown {
  const a: unknown[] = [];
  a.push(a);
  return a;
}
// eslint-disable-next-line no-sparse-arrays
const holey = (): unknown => [1, , 3];
function getterElement(): unknown {
  const a = ['A', 'A'];
  Object.defineProperty(a, 0, { get: () => 'A', enumerable: true, configurable: true });
  return a;
}

/**
 * The values each kind is refused for: `[name, value from the valid one]`, and the code a row
 * answers when it is not its kind's.
 */
function table(kind: Kind): [string, (valid: unknown) => unknown, string?][] {
  const text: [string, (v: unknown) => unknown][] = [
    ['a getter-backed object', () => getterText()],
    ['a lone surrogate', () => '\uD800'],
    ['a number', () => 7],
  ];
  const bytes: [string, (v: unknown) => unknown][] = [
    ['a detached buffer', (v) => detached(v instanceof Uint8Array ? v.length : 12)],
    ['a getter-backed object', () => ({ get length() { return 12; }, 0: 1 })],
    ['an ArrayBuffer', () => new ArrayBuffer(12)],
    ['a number array', () => [1, 2, 3]],
  ];
  const json: [string, (v: unknown) => unknown][] = [
    ['NaN', () => NaN],
    ['Infinity', () => Infinity],
    ['-0', () => -0],
    ['a BigInt', () => 1n],
    ['a cycle', () => cycle()],
    ['a getter-backed object', (v) => getterBacked(v)],
    ['an array hole', () => holey()],
    ['a Date', () => new Date(0)],
    ['a lone surrogate', () => '\uD800'],
  ];
  const undef: [string, (v: unknown) => unknown] = ['undefined', () => undefined];
  switch (kind) {
    case 'text':
      return [undef, ...text];
    case 'optText':
      return text;
    case 'bytes':
      return [undef, ...bytes];
    case 'optBytes':
      return bytes;
    case 'number':
      return [undef, ['a getter-backed object', () => ({ valueOf: () => 1 })], ['a numeric string', () => '1']];
    case 'bool':
      return [undef, ['a string', () => 'true'], ['a number', () => 1]];
    case 'json':
      return [undef, ...json];
    case 'optJson':
      return json;
    case 'record':
      return [undef, ['null', () => null], ['a getter-backed object', (v) => getterBacked(v)], ['an array', () => []]];
    case 'list':
      return [undef, ['an accessor element', () => getterElement()], ['a hole', () => holey()], ['an object', () => ({ 0: 'A', length: 1 })]];
    case 'keyMap':
      return [
        undef,
        ['null', () => null],
        ['a getter-backed object', (v) => getterBacked(v)],
        ['an array', () => []],
        ['a plain entry', () => ({ space: 'a key' })],
        ['a forged handle', () => ({ space: [{ kid: 'A'.repeat(22) }] }), 'bad_key'],
      ];
    case 'held':
    case 'swHeld':
      return [undef, ['a copy of the tuple', (v) => ({ ...(v as object) })], ['a plain object', () => ({ kid: 'A'.repeat(22) })]];
    case 'heldList':
    case 'swHeldList':
      return [['an accessor element', () => getterElement()], ['a hole', () => holey()], ['an object', () => ({ 0: 'A', length: 1 })]];
    case 'cryptoKey':
      return [undef, ['a plain object', () => ({ type: 'private' })]];
    case 'envelope':
      return [
        undef,
        ['a getter-backed object', (v) => getterBacked(v)],
        ['a string', () => 'envelope'],
        // core's JSON parser refuses a lone surrogate anywhere in the text before it reads a field,
        // so these are `bad_input`, never a length, alphabet or version code (laneB F6, Opus 1)
        ['a lone surrogate in the nonce', (v) => envelopeWith(v, 'n', `\uD800${'A'.repeat(15)}`), 'bad_input'],
        ['lone surrogates in the ciphertext', (v) => envelopeWith(v, 'c', '\uD800\uD800'), 'bad_input'],
        ['a lone surrogate in a wrap pair', (v) => envelopeWith(v, 'w', [['\uDC00', 'A']]), 'bad_input'],
        ['a lone surrogate in a member name', (v) => envelopeWith(v, '\uDC00', 1), 'bad_input'],
        ['a lone surrogate beside a newer version', () => ({ $s: 2, x: '\uD800' }), 'bad_input'],
      ];
  }
}

/** An envelope with one member replaced, its other members kept. */
function envelopeWith(valid: unknown, member: string, value: unknown): unknown {
  return { ...(valid as object), [member]: value };
}

/** The code a list of handles answers: the list's shape is the boundary's, its members `bad_key`. */
function codeFor(slot: Slot, valueName: string, rowCode?: string): string {
  if (rowCode) return rowCode;
  if (slot.code) return slot.code;
  if ((slot.kind === 'heldList' || slot.kind === 'swHeldList') && valueName !== 'a copy of the tuple') return 'bad_input';
  return KIND_CODE[slot.kind] ?? 'bad_input';
}

// ---- reading arguments at a path ----

function at(root: unknown, path: Path): unknown {
  let cur = root;
  for (const key of path) cur = (cur as Record<string | number, unknown>)[key];
  return cur;
}

function setAt(root: unknown[], path: Path, value: unknown): void {
  const parent = at(root, path.slice(0, -1)) as Record<string | number, unknown>;
  parent[path[path.length - 1]] = value;
}

const isHandleLike = (v: unknown): boolean =>
  v instanceof Uint8Array || v instanceof CryptoKey || v instanceof ArrayBuffer || (typeof v === 'object' && v !== null && Object.isFrozen(v));

/** A Proxy that records every reflective access made after `late()` turns true. */
function recording<T extends object>(target: T, late: () => boolean, log: string[], where: string): T {
  const note = (what: string) => {
    if (late()) log.push(`${where}: ${what}`);
  };
  return new Proxy(target, {
    get(t, k, r) {
      note(`get ${String(k)}`);
      return Reflect.get(t, k, r);
    },
    getOwnPropertyDescriptor(t, k) {
      note(`descriptor ${String(k)}`);
      return Reflect.getOwnPropertyDescriptor(t, k);
    },
    ownKeys(t) {
      note('ownKeys');
      return Reflect.ownKeys(t);
    },
    has(t, k) {
      note(`has ${String(k)}`);
      return Reflect.has(t, k);
    },
    getPrototypeOf(t) {
      note('getPrototypeOf');
      return Reflect.getPrototypeOf(t);
    },
  });
}

/** Every plain object and array inside `value` behind a recording Proxy (bytes and handles as they are). */
function deepRecording(value: unknown, late: () => boolean, log: string[], where: string): unknown {
  if (typeof value !== 'object' || value === null || isHandleLike(value)) return value;
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) value[i] = deepRecording(value[i], late, log, `${where}[${i}]`);
  } else {
    for (const key of Object.keys(value)) {
      (value as Record<string, unknown>)[key] = deepRecording((value as Record<string, unknown>)[key], late, log, `${where}.${key}`);
    }
  }
  return recording(value, late, log, where);
}

async function settle(run: () => unknown): Promise<{ ok: true; value: unknown } | { ok: false; error: unknown }> {
  try {
    return { ok: true, value: await run() };
  } catch (error) {
    return { ok: false, error };
  }
}

// ---- the keys and values the valid calls use ----

const A = new Uint8Array(32).fill(0x11) as Bytes;
const B = new Uint8Array(32).fill(0x22) as Bytes;
const nonce = (): Bytes => new Uint8Array(12).fill(0xa1) as Bytes;
const ad = (): Bytes => utf8('chorus-seal/1 boundary');

let keyA: page.SealKey;
let keyB: page.SealKey;
/** The space key the `ops_open_*` vectors name (32 × 0x22). */
let vectorKey: page.SealKey;
let exchange: page.ExchangeKey;
let signing: page.SigningKey;
let ephemeral: page.ExchangeKey;
let recipientQ: CryptoKey;
let swKey: sw.SwHeldKey;
let kEnvelope: unknown;
let wEnvelope: unknown;
let wrapped32: Bytes;
let wrapped33: Bytes;
let ecies32: Bytes;
let ecies33: Bytes;
let signature: Bytes;
let swWrapped: Bytes;

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  keyA = await page.importSecret(A.slice());
  keyB = await page.importSecret(B.slice());
  vectorKey = await page.importSecret(new Uint8Array(32).fill(0x22));
  exchange = await page.generateExchangeKey();
  ephemeral = await page.generateExchangeKey();
  signing = await page.generateSigningKey();
  recipientQ = await crypto.subtle.importKey('spki', exchange.spki, { name: 'ECDH', namedCurve: 'P-256' }, true, []);
  await (await openKeyring(indexedDbBackend(await claimGeneration()))).putKey({ kid: keyA.kid, key: keyA, role: 'test' } as never);
  swKey = (await readKey(keyA.kid))!.key as unknown as sw.SwHeldKey;
  kEnvelope = await page.seal({ key: keyA, nonce: nonce(), ad: ad(), value: { v: 1 } });
  wEnvelope = await page.sealMulti({
    content: new Uint8Array(32).fill(0x66),
    nonce: nonce(),
    ad: ad(),
    value: { v: 2 },
    audiences: [{ key: keyA, wrapNonce: new Uint8Array(12).fill(0xb1) }],
  });
  wrapped32 = await page.wrap({ key: keyA, nonce: nonce(), secret: B.slice(), what: 'key', to: 'space:s1' });
  wrapped33 = await page.wrap({ key: keyA, nonce: nonce(), secret: new Uint8Array(33).fill(3), what: 'share', to: 'acc' });
  swWrapped = wrapped33;
  ecies32 = await page.eciesWrap({ recipient: exchange.spki, nonce: nonce(), secret: B.slice(), what: 'key', to: 'device:d1' });
  ecies33 = await page.eciesWrap({
    recipient: exchange.spki, nonce: nonce(), secret: new Uint8Array(33).fill(3), what: 'share', to: 'acc',
  });
  signature = await page.sign({ key: signing, statement: utf8('statement') });
});

// ---- the specs ----

/** The slots of a JSON options object: the object, and each member by its type in the valid call. */
function jsonRecordSlots(valid: Record<string, unknown>, base: Path = [0], optional: string[] = [], ignored: string[] = []): Slot[] {
  const slots: Slot[] = [{ path: base, kind: 'record' }];
  for (const [key, value] of Object.entries(valid)) {
    if (ignored.includes(key)) continue;
    const opt = optional.includes(key) || value === null;
    const path = [...base, key];
    // a sealed value is any JSON value, whatever the vector's happens to be
    if (key === 'value') {
      slots.push({ path, kind: 'json' });
      continue;
    }
    if (typeof value === 'string') slots.push({ path, kind: opt ? 'optText' : 'text' });
    else if (typeof value === 'number') slots.push({ path, kind: 'number' });
    else if (typeof value === 'boolean') slots.push({ path, kind: 'bool' });
    else if (value !== null) slots.push({ path, kind: opt ? 'optJson' : 'json' });
  }
  return slots;
}

/** A spec over a vector's JSON options object. */
const objSpec = (name: string, optional: string[] = [], check?: Spec['check'], ignored: string[] = []): Spec => ({
  args: () => [fxo(name)],
  slots: jsonRecordSlots(fxo(name), [0], optional, ignored),
  check,
});

/** A spec over positional string arguments (and numbers), taken from a vector. */
const positional = (name: string, numberCode?: string): Spec => ({
  args: () => fx(name),
  slots: fx(name).map((v, i) =>
    typeof v === 'number' ? { path: [i], kind: 'number', code: numberCode } : { path: [i], kind: 'text' },
  ),
});

const jsonArgs = (name: string, kinds: Kind[]): Spec => ({
  args: () => fx(name).map((v, i) => (kinds[i] === 'text' ? v : kinds[i] === 'optJson' ? parsedOrNull(v) : JSON.parse(String(v)))),
  slots: kinds.map((kind, i) => ({ path: [i], kind })),
});

const sameStatement = (result: unknown, args: unknown[]): void => {
  expect(typeof (result as { statement?: unknown }).statement).toBe('string');
  void args;
};

const SPECS = new Map<unknown, Entry>();
const spec = (fn: unknown, entry: Entry) => SPECS.set(fn, entry);

// classes, constants and predicates: nothing to read
spec(SealError, { none: 'a class' });
spec(sw.SwError, { none: 'a class' });
spec(page.isSealCode, { none: 'a total predicate over any value: it answers a boolean and awaits nothing' });
spec(page.generateExchangeKey, { none: 'takes no arguments' });
spec(page.generateSigningKey, { none: 'takes no arguments' });

// layout (wasm), also exported by the page
spec(layout.sealPaddedLen, { args: () => [5000], slots: [{ path: [0], kind: 'number' }] });
spec(layout.sealIsPaddedLen, { args: () => [68], slots: [{ path: [0], kind: 'number' }] });
spec(layout.sealPad, positional('padme_pad_hello'));
spec(layout.sealUnpad, positional('padme_unpad_hello'));
spec(layout.sealAd, objSpec('ad_attachment_file_key', ['bound']));
spec(layout.sealEnvelopeCheck, { args: () => [JSON.parse(String(fx('envelope_check_k')[0]))], slots: [{ path: [0], kind: 'envelope' }] });
spec(layout.sealWrapAd, { args: () => ['key', 'space:s1', ''], slots: [0, 1, 2].map((i) => ({ path: [i], kind: 'text' })) });
spec(layout.sealMacStatement, positional('mac_statement'));
spec(layout.sealSigStatement, positional('sig_statement'));
spec(layout.sealKidPublic, positional('kid_public'));
spec(layout.sealShamirSplit, positional('shamir_split_2of3'));
spec(layout.sealShamirCombine, {
  args: () => [JSON.parse(String(fx('shamir_combine_2of3')[0]))],
  slots: [{ path: [0], kind: 'list' }, { path: [0, 0], kind: 'text' }],
});
spec(layout.sealFilePlan, positional('file_plan_65535', 'bad_size'));
spec(layout.sealClasses, positional('classes_classes_card'));
spec(layout.sealClassify, jsonArgs('classes_account_set', ['json']));
spec(layout.sealCoordinates, jsonArgs('classes_coordinates_card', ['json', 'text']));
spec(layout.sealBound, jsonArgs('classes_bound_attachment', ['json', 'text', 'optJson']));
spec(layout.sealOpPlan, jsonArgs('ops_plan_member', ['json', 'optJson']));
spec(layout.sealOpReseal, jsonArgs('ops_reseal_plain_message', ['json', 'optJson']));
spec(layout.sealOpFinish, jsonArgs('ops_finish_member', ['json', 'optJson', 'json']));
spec(layout.sealOpCheck, jsonArgs('ops_check_attachment', ['json']));

// the whole-op opener (§8.3, laneB E1d): core's keyless plan and finish, and the page's cipher loop/** One message with a single sealed path (`text`), so a finish call has one slot. */
const openOneOp = (): Record<string, unknown> => ({
  account_id: 'acc',
  entity_id: 'm1',
  kind: 'message.send',
  scope: 'space:s1',
  payload: { channel_id: 'ch1', authors: ['m1'], text: structuredClone(kEnvelope), entities: null },
});
/** The `ops_open_message` op, which the vector's space key opens fully. */
// the wire text as the transport carries it: R6 takes the op (and the creating op) only in that
// form, so a parsed record is not an argument this boundary has
const openVector = (): string => String(fx('ops_open_message')[0]);
const openKeyMap = (): Record<string, page.SealKey[]> => ({ space: [vectorKey] });
// R6: the split reader takes the wire's text, not a parsed record (a parsed `12e0` is the integer 12)
spec(layout.sealOpOpenPlan, {
  args: () => [String(fx('ops_open_message')[0]), ''],
  slots: [
    { path: [0], kind: 'text' },
    { path: [1], kind: 'text' },
  ],
});
spec(layout.sealOpOpenPlanJson, {
  args: () => [String(fx('ops_open_message')[0]), ''],
  slots: [
    { path: [0], kind: 'text' },
    { path: [1], kind: 'text' },
  ],
});
spec(layout.sealOpOpenFinish, {
  args: () => [openOneOp(), null, [{ path: 'text', value: 'hi' }]],
  slots: [
    { path: [0], kind: 'json' },
    { path: [1], kind: 'optJson' },
    { path: [2], kind: 'json' },
  ],
});
spec(layout.sealOpOpenFinishJson, {
  args: () => [JSON.stringify(openOneOp()), '', JSON.stringify([{ path: 'text', value: 'hi' }])],
  slots: [
    { path: [0], kind: 'text' },
    { path: [1], kind: 'text' },
    { path: [2], kind: 'text' },
  ],
});
// the file-key rule the opener asks core for instead of keeping its own copy (F6)
spec(layout.sealOpValueProblemJson, {
  args: () => ['file_key', '"REREREREREREREREREREREREREREREREREREREREREQ"'],
  slots: [
    { path: [0], kind: 'text' },
    { path: [1], kind: 'text' },
  ],
});
spec(page.openOp, {
  args: () => [{ op: openVector(), keys: openKeyMap() }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'op'], kind: 'text' },
    { path: [0, 'created'], kind: 'optText' },
    { path: [0, 'keys'], kind: 'keyMap' },
  ],
});
spec(layout.sealRootFields, objSpec('root_fields'));
spec(layout.sealLinkedStatement, objSpec('linked_statement'));
spec(layout.sealSealSigInput, objSpec('seal_sig_input'));
spec(layout.sealRecoverySecret, objSpec('recovery_secret'));
spec(layout.sealRecoverySecretDecode, positional('recovery_secret_decode'));
spec(layout.sealApproveCode, objSpec('approve_code'));
spec(layout.sealApproveCodeDecode, positional('approve_code_decode'));
spec(layout.sealFingerprint, objSpec('fingerprint'));

// stage 1 (WebCrypto), exported by the page
spec(page.sealRootMac, objSpec('root_mac', ['below']));
spec(page.sealRootMacCheck, objSpec('root_mac_check', ['below']));
spec(page.sealRootSig, objSpec('root_self', [], sameStatement));
spec(page.sealRootSigCheck, objSpec('root_self_check'));
spec(page.sealDeviceMac, objSpec('device_mac'));
spec(page.sealDeviceMacCheck, objSpec('device_mac_check_wrong_key'));
spec(page.sealLinked, objSpec('linked'));
spec(page.sealLinkedCheck, objSpec('linked_check_wrong_secret'));
spec(page.sealSealSig, objSpec('seal_sig', [], sameStatement));
spec(page.sealSealSigCheck, objSpec('seal_sig_check_wrong_device'));
spec(page.sealTokenMac, objSpec('token_mac'));
spec(page.sealTokenMacCheck, objSpec('token_mac_check_revoked'));
spec(page.sealRecoveryMac, objSpec('recovery_mac', ['threshold', 'holders']));
spec(page.sealRecoveryMacCheck, objSpec('recovery_mac_check_wrong_key', ['threshold', 'holders']));
spec(page.sealApprove, objSpec('approve_tag'));
spec(page.sealApproveCheck, objSpec('approve_check_wrong_code'));
spec(page.sealRequest, objSpec('request_tag'));
spec(page.sealRequestCheck, objSpec('request_check_other_holder'));
spec(page.sealProof, objSpec('proof_tag'));
spec(page.sealProofCheck, objSpec('proof_check_wrong_root'));

// keys
spec(page.importSecret, { args: () => [A.slice()], slots: [{ path: [0], kind: 'bytes' }] });
spec(page.kidOf, { args: () => [A.slice()], slots: [{ path: [0], kind: 'bytes' }] });
spec(page.contentKey, { args: () => [A.slice(), 'encrypt'], slots: [{ path: [0], kind: 'bytes' }, { path: [1], kind: 'text' }] });

// the page's own wrap entry points
const wrapSlots: Slot[] = [
  { path: [0], kind: 'record' },
  { path: [0, 'key'], kind: 'held' },
  { path: [0, 'what'], kind: 'text' },
  { path: [0, 'to'], kind: 'text' },
  { path: [0, 'context'], kind: 'optBytes' },
];
spec(page.wrap, {
  args: () => [{ key: keyA, nonce: nonce(), secret: B.slice(), what: 'key', to: 'space:s1' }],
  slots: [...wrapSlots, { path: [0, 'nonce'], kind: 'bytes' }, { path: [0, 'secret'], kind: 'bytes' }],
});
spec(page.unwrap, {
  args: () => [{ key: keyA, wrapped: wrapped32.slice(), what: 'key', to: 'space:s1' }],
  slots: [...wrapSlots, { path: [0, 'wrapped'], kind: 'bytes' }],
});
spec(page.unwrapSecret, {
  args: () => [{ key: keyA, wrapped: wrapped33.slice(), what: 'share', to: 'acc' }],
  slots: [...wrapSlots, { path: [0, 'wrapped'], kind: 'bytes' }],
});

// envelope
const sealSpec: Spec = {
  args: () => [{ key: keyA, nonce: nonce(), ad: ad(), value: { v: [1, 'two', null, true] } }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'key'], kind: 'held' },
    { path: [0, 'nonce'], kind: 'bytes' },
    { path: [0, 'ad'], kind: 'bytes' },
    { path: [0, 'value'], kind: 'json' },
  ],
};
spec(envelope.seal, sealSpec);
const sealMultiSpec: Spec = {
  args: () => [
    {
      content: new Uint8Array(32).fill(0x66),
      nonce: nonce(),
      ad: ad(),
      value: { v: 2 },
      audiences: [{ key: keyA, wrapNonce: new Uint8Array(12).fill(0xb1) }, { key: keyB, wrapNonce: new Uint8Array(12).fill(0xb2) }],
    },
  ],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'content'], kind: 'bytes' },
    { path: [0, 'nonce'], kind: 'bytes' },
    { path: [0, 'ad'], kind: 'bytes' },
    { path: [0, 'value'], kind: 'json' },
    { path: [0, 'audiences'], kind: 'list' },
    { path: [0, 'audiences', 0], kind: 'record' },
    { path: [0, 'audiences', 0, 'key'], kind: 'held' },
    { path: [0, 'audiences', 1, 'wrapNonce'], kind: 'bytes' },
  ],
};
spec(envelope.sealMulti, sealMultiSpec);
const openSpec = (env: () => unknown): Spec => ({
  args: () => [{ envelope: env(), keys: [keyB, keyA], ad: ad() }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'envelope'], kind: 'envelope' },
    { path: [0, 'keys'], kind: 'heldList' },
    { path: [0, 'ad'], kind: 'bytes' },
  ],
});
spec(envelope.open, openSpec(() => structuredClone(wEnvelope)));
for (const fn of [envelope.parseEnvelope, envelope.snapshotEnvelope, envelope.checkEnvelope]) {
  spec(fn, { args: () => [structuredClone(wEnvelope)], slots: [{ path: [0], kind: 'envelope' }] });
}
// the text forms (laneB F7): an envelope's JSON text, checked as core's parser reads it
for (const fn of [envelope.parseEnvelopeText, envelope.checkEnvelopeText, page.checkEnvelopeText]) {
  spec(fn, { args: () => [String(fx('envelope_check_k')[0])], slots: [{ path: [0], kind: 'text' }] });
}

// device
const eciesUnwrapSpec = (wrapped: () => Bytes, what: string, to: string): Spec => ({
  args: () => [{ key: { privateKey: exchange.privateKey, publicPoint: exchange.publicPoint.slice() }, wrapped: wrapped(), what, to }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'key'], kind: 'record' },
    { path: [0, 'key', 'privateKey'], kind: 'cryptoKey' },
    { path: [0, 'key', 'publicPoint'], kind: 'bytes' },
    { path: [0, 'wrapped'], kind: 'bytes' },
    { path: [0, 'what'], kind: 'text' },
    { path: [0, 'to'], kind: 'text' },
    { path: [0, 'context'], kind: 'optBytes' },
  ],
});
spec(device.eciesUnwrap, eciesUnwrapSpec(() => ecies33.slice(), 'share', 'acc'));
spec(device.eciesUnwrapRaw, eciesUnwrapSpec(() => ecies32.slice(), 'key', 'device:d1'));
spec(device.eciesUnwrapKey, eciesUnwrapSpec(() => ecies32.slice(), 'key', 'device:d1'));
const eciesInputSlots = (base: Path): Slot[] => [
  { path: base, kind: 'record' },
  { path: [...base, 'nonce'], kind: 'bytes' },
  { path: [...base, 'secret'], kind: 'bytes' },
  { path: [...base, 'what'], kind: 'text' },
  { path: [...base, 'to'], kind: 'text' },
  { path: [...base, 'context'], kind: 'optBytes' },
];
const opensTo = (secret: Bytes) => async (result: unknown): Promise<void> => {
  const opened = await device.eciesUnwrapRaw({ key: exchange, wrapped: result as Bytes, what: 'key', to: 'device:d1' });
  expect(opened).toEqual(secret);
};
spec(device.eciesWrap, {
  args: () => [{ recipient: exchange.spki.slice(), nonce: nonce(), secret: B.slice(), what: 'key', to: 'device:d1' }],
  slots: [...eciesInputSlots([0]), { path: [0, 'recipient'], kind: 'bytes' }],
  check: opensTo(B),
});
spec(device.eciesWrapWith, {
  args: () => [ephemeral.privateKey, ephemeral.publicPoint.slice(), {
    recipient: exchange.spki.slice(), nonce: nonce(), secret: B.slice(), what: 'key', to: 'device:d1',
  }],
  slots: [
    { path: [0], kind: 'cryptoKey' },
    { path: [1], kind: 'bytes' },
    ...eciesInputSlots([2]),
    { path: [2, 'recipient'], kind: 'bytes' },
  ],
});
spec(device.eciesWrapWithKey, {
  args: () => [ephemeral.privateKey, ephemeral.publicPoint.slice(), recipientQ, {
    nonce: nonce(), secret: B.slice(), what: 'key', to: 'device:d1', context: new Uint8Array(0),
  }],
  slots: [
    { path: [0], kind: 'cryptoKey' },
    { path: [1], kind: 'bytes' },
    { path: [2], kind: 'cryptoKey' },
    ...eciesInputSlots([3]),
  ],
});
spec(device.sign, {
  args: () => [{ key: { privateKey: signing.privateKey }, statement: utf8('statement') }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'key'], kind: 'record' },
    { path: [0, 'key', 'privateKey'], kind: 'cryptoKey' },
    { path: [0, 'statement'], kind: 'bytes' },
  ],
  check: async (result) => {
    expect(await device.verify({ key: signing.spki, statement: utf8('statement'), signature: result as Bytes })).toBe(true);
  },
});
spec(device.verify, {
  args: () => [{ key: signing.spki.slice(), statement: utf8('statement'), signature: signature.slice() }],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'key'], kind: 'bytes' },
    { path: [0, 'statement'], kind: 'bytes' },
    { path: [0, 'signature'], kind: 'bytes' },
  ],
});
spec(device.importPublicKey, { args: () => [signing.spki.slice()], slots: [{ path: [0], kind: 'bytes' }] });

// recovery (lazy-loaded module omitted from index.ts by design)
const recoveryPhrase = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';
spec(recoveryCodeModule.recoveryCode, {
  args: () => [new Uint8Array(16).fill(0x11)],
  slots: [{ path: [0], kind: 'bytes' }],
});
spec(recoveryCodeModule.decodeRecoveryCode, {
  args: () => [recoveryPhrase],
  slots: [{ path: [0], kind: 'text' }],
});

// the vector adapter
spec(raw.hkdfLabel, positional('hkdf_account_mac'));
spec(raw.kid, positional('kid_secret'));
spec(raw.seal, objSpec('envelope_seal_array'));
spec(raw.sealMulti, {
  args: () => [fxo('multi_envelope_seal_two')],
  slots: [
    ...jsonRecordSlots(fxo('multi_envelope_seal_two')),
    { path: [0, 'audiences'], kind: 'list' },
    { path: [0, 'audiences', 0], kind: 'record' },
    { path: [0, 'audiences', 0, 'key'], kind: 'text' },
    { path: [0, 'audiences', 1, 'wrap_nonce'], kind: 'text' },
  ],
});
spec(raw.open, {
  args: () => [fxo('multi_envelope_open_first_key')],
  slots: [
    { path: [0], kind: 'record' },
    { path: [0, 'envelope'], kind: 'envelope' },
    { path: [0, 'keys'], kind: 'list' },
    { path: [0, 'keys', 0], kind: 'text' },
    { path: [0, 'ad'], kind: 'text' },
  ],
});
spec(raw.openOp, {
  args: () => fx('ops_open_message'),
  slots: [0, 1, 2].map((i) => ({ path: [i], kind: 'text' as const })),
});
spec(raw.wrap, objSpec('wrap_card_to_family', ['context']));
spec(raw.unwrap, objSpec('wrap_unwrap_ok', ['context']));
// `ephemeral` is the vector's scalar form, carried so a vector object passes as is and never read
spec(raw.eciesWrap, objSpec('ecies_root_to_device', ['context'], undefined, ['ephemeral']));
spec(raw.eciesUnwrap, objSpec('ecies_unwrap_ok', ['context', 'public_point']));
spec(raw.mac, positional('mac_tag'));
spec(raw.macVerify, positional('mac_verify_ok'));
spec(raw.sign, {
  ...positional('sig_sign'),
  check: async (result) => {
    const [pkcs8, statement] = fx('sig_sign') as [string, string];
    const key = await crypto.subtle.importKey('pkcs8', Buffer.from(pkcs8, 'base64url'), { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign']);
    const jwk = await crypto.subtle.exportKey('jwk', key);
    const pub = await crypto.subtle.importKey('jwk', { kty: 'EC', crv: 'P-256', x: jwk.x, y: jwk.y }, { name: 'ECDSA', namedCurve: 'P-256' }, true, ['verify']);
    const spki = b64(new Uint8Array(await crypto.subtle.exportKey('spki', pub)));
    expect(await raw.verify(spki, statement, result as string)).toBe(true);
  },
});
spec(raw.verify, positional('sig_verify_ok'));
spec(raw.fileSeal, objSpec('file_seal_small'));
spec(raw.fileOpen, objSpec('file_open_small'));

// the service worker
const swAd = (): Bytes => ad();
// a remote record's AD is built from the wire's own tokens, never a parsed value (fix-r4 F2)
spec(sw.buildAd, objSpec('ad_bound_tokens', ['boundJson']));
spec(sw.buildAdFromValues, objSpec('ad_attachment_file_key', ['bound']));
spec(sw.parseEnvelope, { args: () => [structuredClone(wEnvelope)], slots: [{ path: [0], kind: 'envelope' }] });
spec(sw.checkEnvelope, { args: () => [structuredClone(kEnvelope)], slots: [{ path: [0], kind: 'envelope' }] });
for (const fn of [sw.parseEnvelopeText, sw.checkEnvelopeText, sw.swFixtureApi.checkEnvelopeText]) {
  spec(fn, { args: () => [String(fx('envelope_check_k')[0])], slots: [{ path: [0], kind: 'text' }] });
}
spec(sw.unwrap, {
  args: () => [swKey, swWrapped.slice(), 'share', 'acc', new Uint8Array(0)],
  slots: [
    { path: [0], kind: 'swHeld' },
    { path: [1], kind: 'bytes' },
    { path: [2], kind: 'text' },
    { path: [3], kind: 'text' },
    { path: [4], kind: 'bytes' },
  ],
});
spec(sw.openK, {
  args: () => [structuredClone(kEnvelope), swKey, swAd()],
  slots: [{ path: [0], kind: 'envelope' }, { path: [1], kind: 'swHeld' }, { path: [2], kind: 'bytes' }],
});
for (const [fn, env] of [[sw.openW, () => wEnvelope], [sw.open, () => kEnvelope]] as const) {
  spec(fn, {
    args: () => [structuredClone(env()), [swKey], swAd()],
    slots: [{ path: [0], kind: 'envelope' }, { path: [1], kind: 'swHeldList' }, { path: [2], kind: 'bytes' }],
  });
}
spec(sw.swFixtureApi.ad, objSpec('ad_bound_tokens', ['boundJson']));
spec(sw.swFixtureApi.checkEnvelope, { args: () => [structuredClone(kEnvelope)], slots: [{ path: [0], kind: 'envelope' }] });
spec(sw.swFixtureApi.open, {
  args: () => {
    const o = fxo('multi_envelope_open_first_key');
    return [o.envelope, o.keys, o.ad];
  },
  slots: [{ path: [0], kind: 'envelope' }, { path: [1], kind: 'list' }, { path: [1, 0], kind: 'text' }, { path: [2], kind: 'text' }],
});
spec(sw.swFixtureApi.unwrap, {
  args: () => {
    const o = fxo('wrap_unwrap_ok');
    return [o.key, o.wrapped, o.what, o.to, o.context ?? ''];
  },
  slots: [0, 1, 2, 3, 4].map((i) => ({ path: [i], kind: 'text' as const })),
});

// ---- the modules, enumerated ----

const MODULES: [string, Record<string, unknown>, typeof SealError | typeof sw.SwError][] = [
  ['page', page as Record<string, unknown>, SealError],
  ['layout', layout as Record<string, unknown>, SealError],
  ['envelope', envelope as Record<string, unknown>, SealError],
  ['device', device as Record<string, unknown>, SealError],
  ['raw', raw as Record<string, unknown>, SealError],
  ['recovery', recoveryCodeModule as Record<string, unknown>, SealError],
  ['sw', sw as Record<string, unknown>, sw.SwError],
];

/** Every function a module exports, with the functions of an exported object of functions. */
function functionsOf(module: Record<string, unknown>): [string, Fn][] {
  const out: [string, Fn][] = [];
  for (const [name, value] of Object.entries(module)) {
    if (typeof value === 'function') out.push([name, value as Fn]);
    else if (value && typeof value === 'object' && !Array.isArray(value)) {
      for (const [inner, fn] of Object.entries(value)) if (typeof fn === 'function') out.push([`${name}.${inner}`, fn as Fn]);
    }
  }
  return out;
}

describe('every export of the seal modules reads its input through the boundary (laneB F5, C)', () => {
  it('every export has a spec', () => {
    const missing: string[] = [];
    for (const [module, exports] of MODULES) {
      for (const [name, fn] of functionsOf(exports)) if (!SPECS.has(fn)) missing.push(`${module}.${name}`);
    }
    expect(missing).toEqual([]);
  });

  it('enumerated the modules, not an empty list', () => {
    const count = MODULES.reduce((n, [, exports]) => n + functionsOf(exports).length, 0);
    expect(count).toBeGreaterThan(100);
  });

  it('the late-read check sees a read after an await, and a byte argument read late', async () => {
    // the harness itself, on two functions that break the rule: if this passes, a clean run of the
    // table below means something
    const lateRecord = async (o: { x: number }) => {
      await Promise.resolve();
      return o.x;
    };
    const log: string[] = [];
    let late = false;
    const pending = lateRecord(recording({ x: 1 }, () => late, log, 'o'));
    late = true;
    await pending;
    expect(log).toEqual(['o: get x']);
    const lateBytes = async (b: Uint8Array) => {
      await Promise.resolve();
      return b[0];
    };
    const bytes = new Uint8Array([1]);
    const answer = lateBytes(bytes);
    bytes.fill(0x5a);
    expect(await answer).toBe(0x5a);
  });

  for (const [module, exports, ErrorClass] of MODULES) {
    for (const [name, fn] of functionsOf(exports)) {
      const entry = SPECS.get(fn);
      if (!entry || 'none' in entry) continue;

      it(`${module}.${name}: refuses each adversarial argument with the module's code`, async () => {
        const failures: string[] = [];
        for (const slot of entry.slots) {
          for (const [valueName, make, rowCode] of table(slot.kind)) {
            const args = entry.args();
            setAt(args, slot.path, make(at(args, slot.path)));
            const outcome = await settle(() => fn(...args));
            const want = codeFor(slot, valueName, rowCode);
            const where = `${JSON.stringify(slot.path)} = ${valueName}`;
            if (outcome.ok) {
              failures.push(`${where}: answered, want ${want}`);
            } else if (!(outcome.error instanceof ErrorClass)) {
              failures.push(`${where}: threw ${String(outcome.error)}, want ${ErrorClass.name}(${want})`);
            } else if ((outcome.error as SealError).code !== want) {
              failures.push(`${where}: ${(outcome.error as SealError).code}, want ${want}`);
            }
          }
        }
        expect(failures).toEqual([]);
      });

      it(`${module}.${name}: reads nothing after its first await, and keeps the bytes it was called with`, async () => {
        const baseline = await settle(() => fn(...entry.args()));
        expect(baseline.ok, `the valid call: ${baseline.ok ? '' : String((baseline as { error: unknown }).error)}`).toBe(true);
        const args = entry.args();
        const log: string[] = [];
        let late = false;
        const isLate = () => late;
        // the bytes are changed in place once the call returns; collected before any Proxy wraps them
        const buffers = entry.slots
          .filter((s) => s.kind === 'bytes' || s.kind === 'optBytes')
          .map((s) => at(args, s.path))
          .filter((v): v is Uint8Array => v instanceof Uint8Array);
        // object arguments behind recording proxies, the deepest first so a parent wraps its proxied child
        const objectSlots = entry.slots
          .filter((s) => ['record', 'json', 'optJson', 'list', 'envelope', 'keyMap', 'heldList', 'swHeldList'].includes(s.kind))
          .sort((a, b) => b.path.length - a.path.length);
        for (const slot of objectSlots) {
          const value = at(args, slot.path);
          if (typeof value !== 'object' || value === null) continue;
          const wrapped = slot.kind === 'heldList' || slot.kind === 'swHeldList' || slot.kind === 'record'
            ? recording(value, isLate, log, JSON.stringify(slot.path))
            : deepRecording(value, isLate, log, JSON.stringify(slot.path));
          setAt(args, slot.path, wrapped);
        }
        const pending = settle(() => fn(...args));
        late = true;
        for (const buffer of buffers) buffer.fill(0x5a);
        const outcome = await pending;
        expect(log).toEqual([]);
        expect(outcome.ok, outcome.ok ? '' : String((outcome as { error: unknown }).error)).toBe(true);
        if (!outcome.ok || !baseline.ok) return;
        if (entry.check) await entry.check(outcome.value, entry.args());
        else expect(outcome.value).toEqual(baseline.value);
      });
    }
  }
});

// ---- Proxies whose traps throw ----

const TRAPS = ['getPrototypeOf', 'ownKeys', 'getOwnPropertyDescriptor', 'get', 'has', 'revoked'] as const;

/** A Proxy over `target` whose `trap` throws (`fired` notes that it ran), or a revoked Proxy. */
function throwingProxy(target: object, trap: (typeof TRAPS)[number], fired: () => void): unknown {
  if (trap === 'revoked') {
    const { proxy, revoke } = Proxy.revocable(target, {});
    revoke();
    return proxy;
  }
  return new Proxy(target, {
    [trap]: () => {
      fired();
      throw new Error(`the ${trap} trap`);
    },
  });
}

describe('Proxies at the boundary (laneB F6, Opus 4, Hydrogen 1)', () => {
  it("refuses a Proxy whose reflective trap throws with the module error", async () => {
    // every slot of every export, each trap in turn, over the valid argument (a real CryptoKey, an
    // envelope, a record...): a trap's error must never escape, and a trap that ran (or a revoked
    // Proxy, on which every reflective step throws) must end in the slot's own refusal. A Proxy whose
    // trap is never consulted may answer; a real CryptoKey behind a Proxy is still no CryptoKey, since
    // WebCrypto refuses it with its own TypeError
    const failures: string[] = [];
    const covered = new Set<string>();
    for (const [module, exports, ErrorClass] of MODULES) {
      for (const [name, fn] of functionsOf(exports)) {
        const entry = SPECS.get(fn);
        if (!entry || 'none' in entry) continue;
        for (const slot of entry.slots) {
          for (const trap of TRAPS) {
            const args = entry.args();
            const valid = at(args, slot.path);
            let ran = trap === 'revoked';
            const target = typeof valid === 'object' && valid !== null ? valid : {};
            setAt(args, slot.path, throwingProxy(target, trap, () => (ran = true)));
            const outcome = await settle(() => fn(...args));
            const want = codeFor(slot, 'a Proxy');
            const where = `${module}.${name} ${JSON.stringify(slot.path)} (${slot.kind}) ${trap}`;
            if (slot.kind === 'envelope' || slot.kind === 'cryptoKey') covered.add(`${module}.${name} ${slot.kind}`);
            if (!outcome.ok && !(outcome.error instanceof ErrorClass)) {
              failures.push(`${where}: threw ${String(outcome.error)}, want ${ErrorClass.name}(${want})`);
            } else if (ran && outcome.ok) {
              failures.push(`${where}: answered, want ${want}`);
            } else if (ran && (outcome as { error: SealError }).error.code !== want) {
              failures.push(`${where}: ${(outcome as { error: SealError }).error.code}, want ${want}`);
            }
          }
        }
      }
    }
    expect(failures).toEqual([]);
    // every envelope entry point (page 2, layout 1, envelope 4, raw 1, worker 7) and every function
    // with a CryptoKey parameter (page 3, device 6) was among them
    expect([...covered].filter((c) => c.endsWith(' envelope')).length).toBe(15);
    expect([...covered].filter((c) => c.endsWith(' cryptoKey')).length).toBe(9);
  });

  it("verify takes a Proxy where a CryptoKey or an SPKI goes for neither: bad_input, the trap's error never escapes", async () => {
    const statement = utf8('statement');
    const publicKey = await device.importPublicKey(signing.spki.slice());
    // the key itself verifies, so only the Proxy can be what is refused
    expect(await device.verify({ key: publicKey, statement, signature: signature.slice() })).toBe(true);
    for (const trap of TRAPS) {
      const key = throwingProxy(publicKey, trap, () => {});
      await expect(device.verify({ key: key as CryptoKey, statement, signature: signature.slice() })).rejects.toMatchObject({
        name: 'SealError',
        code: 'bad_input',
      });
    }
  });
});

describe('utf8Length counts what core counts (laneB F5, Astra 5)', () => {
  it.each([
    ['', 0],
    ['A', 1],
    ['é', 2],
    ['€', 3],
    ['\u{1F600}', 4],
    ['\uD800é', 5], // a lone high surrogate (3, as WTF-8 would) and "é" (2): never a pair (it was 4)
    ['\uDC00', 3],
  ])('%j is %i bytes', (text, n) => {
    expect(utf8Length(text)).toBe(n);
    if (wellFormed(text)) expect(utf8Length(text)).toBe(new TextEncoder().encode(text).length);
  });
});
