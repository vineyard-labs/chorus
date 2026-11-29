// The layout wrappers that hand *text* to wasm (ENCRYPTION.md §4.9): wasm-bindgen's glue encodes a
// string with `TextEncoder.encodeInto`, which writes U+FFFD for a lone UTF-16 surrogate, so two
// different texts would become one statement there even though `bytes.ts`'s `utf8` refuses them
// (F3 A4). A vector cannot reach this: the fixtures carry JSON, and a lone surrogate inside a JSON
// string is refused by serde before these entry points run.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64 } from './bytes';
import { sigStatement } from './crypto';
import { SealError } from './errors';
import { paddedLen } from './pad';
import {
  sealFilePlan, sealIsPaddedLen, sealPaddedLen, sealShamirSplit, sealSigStatement as publicSigStatement,
} from './index';
import * as wasm from '../core/pkg/chorus_wasm.js';
import {
  sealBound,
  sealClassify,
  sealCoordinates,
  sealFingerprint,
  sealLinkedStatement,
  sealOpCheck,
  sealOpPlan,
  sealMacStatement,
  sealRecoverySecret,
  sealRecoverySecretDecode,
  sealRootFields,
  sealSealSigInput,
  sealSigStatement,
  sealWrapAd,
} from './layout';

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

describe('public signature statement epoch', () => {
  it.each([1.5, 0x1_0000_0000, 0x1_0000_0001])('refuses %s before wasm coerces it to u32', async (epoch) => {
    expect(await codeOf(() => publicSigStatement('root-self', 'acc_vayne', epoch, ''))).toBe('bad_input');
  });

  it('encodes the maximum u32 exactly', async () => {
    const fields = 'AQ';
    const expected = b64(sigStatement('root-self', 'acc_vayne', 0xffff_ffff, unb64(fields)));
    await expect(publicSigStatement('root-self', 'acc_vayne', 0xffff_ffff, fields)).resolves.toBe(expected);
  });
});

it('judges a file length as the byte count it is before wasm narrows it (Astra A7)', async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  const prefix = b64(new Uint8Array(7));
  // a `u32` parameter would take 2^32 as 0 (an empty file), a fraction as its integer part and -1
  // as u32::MAX; all are refused, and 2^32 is exactly the length §3.6's 4 GiB padded cap excludes
  for (const len of [2 ** 32, 2 ** 32 + 1, 1.5, -1, Number.NaN, Number.POSITIVE_INFINITY]) {
    let message = '';
    try {
      wasm.sealFilePlan(len, prefix);
    } catch (e) {
      message = (e as Error).message;
    }
    expect(message, String(len)).toBe('bad_size');
  }
  // the endpoint still plans: the largest length that pads to exactly the 4 GiB cap
  const plan = JSON.parse(wasm.sealFilePlan(2 ** 32 - 1, prefix)) as { padded_len: number };
  expect(plan.padded_len).toBe(2 ** 32);
  // R8: negative zero passes a `len < 0.0` test and casts to 0, where the page's wrapper refuses it
  // with bad_size. Both public surfaces answer the same code now, and positive zero still plans.
  let negativeZero = '';
  try {
    wasm.sealFilePlan(-0, prefix);
  } catch (e) {
    negativeZero = (e as Error).message;
  }
  expect(negativeZero).toBe('bad_size');
  expect(await codeOf(() => sealFilePlan(-0, prefix))).toBe('bad_size');
  expect(JSON.parse(wasm.sealFilePlan(0, prefix)) as { padded_len: number }).toEqual(
    await sealFilePlan(0, prefix),
  );
});

it('refuses numeric layout arguments that wasm would silently truncate', async () => {
  const secret = b64(new Uint8Array(32));
  const prefix = b64(new Uint8Array(7));
  const random = b64(new Uint8Array(32));
  // past u32, the padded length is `./pad`'s (core's) answer rather than a truncated one, and a file
  // plan is core's `bad_size` (B3)
  expect(await sealPaddedLen(0x1_0000_0000)).toBe(paddedLen(0x1_0000_0000));
  expect(await codeOf(() => sealPaddedLen(2 ** 53))).toBe('bad_input');
  expect(await codeOf(() => sealIsPaddedLen(32.5))).toBe('bad_input');
  expect(await codeOf(() => sealFilePlan(0x1_0000_0001, prefix))).toBe('bad_size');
  expect(await codeOf(() => sealShamirSplit(secret, 2.5, 3, random))).toBe('bad_input');
  expect(await codeOf(() => sealShamirSplit(secret, 2, 0x1_0000_0003, random))).toBe('bad_input');
});

/** The code the call refused with; fails the test if it did not refuse. */
async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

describe('the wrappers that pass text to wasm', () => {
  it('refuses a lone surrogate in a wrap AD', async () => {
    expect(await codeOf(() => sealWrapAd('env', 'key:\ud800', ''))).toBe('bad_input');
    expect(await codeOf(() => sealWrapAd('what\ud800', 'key:abc', ''))).toBe('bad_input');
  });

  it('refuses a lone surrogate in a MAC or signature statement', async () => {
    expect(await codeOf(() => sealMacStatement('root', 'acc_\ud800', ''))).toBe('bad_input');
    expect(await codeOf(() => sealMacStatement('ro\ud800ot', 'acc_vayne', ''))).toBe('bad_input');
    expect(await codeOf(() => sealSigStatement('root-self', 'acc_\udc00', 1, ''))).toBe('bad_input');
    expect(await codeOf(() => sealSigStatement('root\ud800', 'acc_vayne', 1, ''))).toBe('bad_input');
  });

  it('accepts a literal U+FFFD, which is a character like any other', async () => {
    await expect(sealWrapAd('env', 'key:\ufffd', '')).resolves.toEqual(expect.any(String));
    await expect(sealMacStatement('root', 'acc_\ufffd', '')).resolves.toEqual(expect.any(String));
    await expect(sealSigStatement('root-self', 'acc_\ufffd', 1, '')).resolves.toEqual(expect.any(String));
  });
});

// The two canonical P-256 pairs of the vectors' scalars 2 and 3 (`seal_keypair`), as SPKI and PKCS#8.
const G5_SPKI =
  'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEVQ9HEAPz35fD31Bqx5f2ch-xoft7j2-D0iRJimXIjiQTYJPXAS5QmnNxXL0LAKPMD_S1wBs_-hlqsfsycDa45g';
const G5_PKCS8 =
  'MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgKhRANCAARVD0cQA_Pfl8PfUGrHl_ZyH7Gh-3uPb4PSJEmKZciOJBNgk9cBLlCac3FcvQsAo8wP9LXAGz_6GWqx-zJwNrjm';
const G4_SPKI =
  'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWRq3ceu8_W2cuQlNEGUordGmnUTCwfYn8InsWLnGGt-fTmq_DQRcDGk6PGitfJfKcr5k3vSib-zSY92YqSeA8A';

// `call()` awaits `loadCore()` even when the core is already loaded, and an `await` yields: a caller
// that reuses its input object in the same turn must not change what was encoded (F4 A1). Each test
// starts the call, mutates the object, and compares with the answer for the object it passed.
describe('the exported wrappers snapshot their input before the first await', () => {
  it('encodes the recovery secret that was passed, not the caller\'s next record', async () => {
    const record = { account: 'acc_vayne', anchor_epoch: 1, sign_spki: G5_SPKI, private_pkcs8: G5_PKCS8 };
    const want = await sealRecoverySecret(record);
    const input = { ...record };
    const pending = sealRecoverySecret(input);
    input.private_pkcs8 = G5_PKCS8.replace(/A/g, 'B');
    input.account = 'acc_other';
    input.sign_spki = G4_SPKI;
    expect(await pending).toBe(want);
    // the decoded result carries the key the caller passed, so the private half is the right one
    const parts = await sealRecoverySecretDecode(want);
    expect(parts.private_pkcs8).toBe(G5_PKCS8);
    expect(parts.account).toBe('acc_vayne');
    expect(parts.sign_spki).toBe(G5_SPKI);
  });

  it('encodes the root fields, link and seal-sig statements that were passed', async () => {
    const root = {
      account: 'acc_vayne',
      epoch: 1,
      kid: 'AQIDBAUGBwgJCgsMDQ4PEA',
      p: 'ERITFBUWFxgZGhscHR4fIA',
      exchange_spki: G5_SPKI,
      sign_spki: G5_SPKI,
      reason: 'setup',
      at: '019a1b2c3d4e-0007-00000001',
    };
    const wantRoot = await sealRootFields(root);
    const rootInput = { ...root };
    const pendingRoot = sealRootFields(rootInput);
    rootInput.exchange_spki = G4_SPKI;
    rootInput.kid = 'other';
    expect(await pendingRoot).toBe(wantRoot);

    const linked = { account: 'acc_vayne', device_id: 'dev_new', seal_spki: G5_SPKI };
    const wantLinked = await sealLinkedStatement(linked);
    const linkedInput = { ...linked };
    const pendingLinked = sealLinkedStatement(linkedInput);
    linkedInput.seal_spki = G4_SPKI;
    linkedInput.device_id = 'dev_other';
    expect(await pendingLinked).toBe(wantLinked);

    const sig = { device_id: 'dev_new', seal_spki: G5_SPKI };
    const wantSig = await sealSealSigInput(sig);
    const sigInput = { ...sig };
    const pendingSig = sealSealSigInput(sigInput);
    sigInput.seal_spki = G4_SPKI;
    expect(await pendingSig).toBe(wantSig);
  });

  it('fingerprints the key that was passed', async () => {
    const pin = { account: 'acc_vayne', sign_spki: G5_SPKI };
    const want = await sealFingerprint(pin);
    const input = { ...pin };
    const pending = sealFingerprint(input);
    input.sign_spki = G4_SPKI;
    expect(await pending).toEqual(want);
  });
});

describe('a JSON argument reaches core as the value that was passed (laneB F5, Astra 3)', () => {
  // `JSON.stringify` wrote -0 as 0, a hole and a non-finite number as `null` (a field the planner
  // skips), and dropped `undefined`: core then planned a slot for other bytes than the caller's
  const fixture = JSON.parse(
    readFileSync(fileURLToPath(new URL('../../../../fixtures/crypto/ops_plan_member.json', import.meta.url)), 'utf8'),
  ) as { args: string[] };
  const member = () => JSON.parse(fixture.args[0]) as { payload: Record<string, unknown> };

  it('plans the member fixture as it stands', async () => {
    expect((await sealOpPlan(member(), null)).slots.length).toBeGreaterThan(0);
  });

  it.each([
    ['-0 in a sealed list', [-0]],
    ['a hole in a sealed list', (() => { const a: unknown[] = []; a[1] = 1; return a; })()],
    ['NaN', NaN],
    ['Infinity', Infinity],
    ['undefined inside the payload', [undefined]],
    ['a BigInt', 1n],
  ])('refuses %s as bad_input', async (_name, value) => {
    const op = member();
    op.payload.description_entities = value;
    expect(await codeOf(() => sealOpPlan(op, null))).toBe('bad_input');
  });

  it('refuses -0 at the binding itself, given the JSON text a caller would mean', async () => {
    const text = fixture.args[0].replace('"description_entities":[]', '"description_entities":[-0]');
    expect(text).toContain('[-0]');
    let code: string | undefined;
    try {
      wasm.sealOpPlan(text, '');
    } catch (e) {
      code = (e as Error).message;
    }
    expect(code).toBe('bad_input');
  });

  it('refuses a non-finite or -0 field of a stage 1 record, and a non-finite field of a creating op', async () => {
    expect(await codeOf(() => sealRootFields({ ...rootFixture(), epoch: NaN }))).toBe('bad_input');
    expect(await codeOf(() => sealRootFields({ ...rootFixture(), epoch: -0 }))).toBe('bad_input');
    expect(await codeOf(() => sealBound(member() as never, 'description', { account_id: 'acc', payload: { x: NaN } }))).toBe('bad_input');
  });
});

// Core judges only sealed and bound values (ENCRYPTION §3.4): a plain value is never judged, so -0 at
// a plain path of an op plans in Rust and on the JVM. The whole-op wrappers hand core the JSON text
// `-0` for it, where `JSON.stringify` would write `0`, and core answers (laneB F6, Opus 2).
describe('-0 in a whole op is judged where core judges it (laneB F6, Opus 2)', () => {
  const vector = (name: string) =>
    JSON.parse(readFileSync(fileURLToPath(new URL(`../../../../fixtures/crypto/${name}.json`, import.meta.url)), 'utf8')) as {
      args: string[];
      expect: unknown;
    };
  const member = () => JSON.parse(vector('ops_plan_member').args[0]) as { payload: Record<string, unknown> };
  const memberState = () => {
    const op = JSON.parse(vector('ops_plan_member_state').args[0]) as { payload: { value: Record<string, unknown> } };
    op.payload.value.at = -0;
    return op;
  };

  it('plans -0 at a plain path as the op with any other number there', async () => {
    // the same slots as the op with 0 there; the plan's input digest binds the op as written, so
    // it is its own (laneB E1 fix-r6 item 2)
    expect((await sealOpPlan(memberState(), null)).slots).toEqual(
      (vector('ops_plan_member_state').expect as { slots: unknown }).slots,
    );
    expect((await sealClassify(memberState() as never)).plain).toContain('value.at');
    expect((await sealOpCheck(memberState())).failures).toEqual([['value.sealed', 'must_seal']]);
    expect((await sealCoordinates(memberState() as never, 'value.sealed')).path).toBe('value.sealed');
  });

  it('accepts -0 at a plain path of a creating op', async () => {
    expect(await sealBound(member() as never, 'description', { account_id: 'acc', payload: { x: -0 } })).toEqual([]);
  });

  it('refuses -0 at a bound path, as at a sealed one', async () => {
    const attachment = JSON.parse(vector('ops_plan_attachment').args[0]) as { payload: Record<string, unknown> };
    attachment.payload.size = -0;
    expect(await codeOf(() => sealOpPlan(attachment, null))).toBe('bad_input');
    expect(await codeOf(() => sealBound(attachment as never, 'alt_text', null))).toBe('bad_input');
    const op = member();
    op.payload.description_entities = [-0];
    expect(await codeOf(() => sealOpPlan(op, null))).toBe('bad_input');
  });
});

function rootFixture(): Record<string, unknown> {
  const text = readFileSync(fileURLToPath(new URL('../../../../fixtures/crypto/root_fields.json', import.meta.url)), 'utf8');
  return JSON.parse((JSON.parse(text) as { args: string[] }).args[0]) as Record<string, unknown>;
}
