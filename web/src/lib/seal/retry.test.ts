// The writer cannot produce a record its own reader refuses (laneB E1 fix-r5): one read of the
// record — every present sealed path's state, and §3.3's binding measured over all of them — is
// what plan, finish and the reader use. The page's plan and finish are core's through wasm, so
// these vectors run here as they run in Rust, and the same record driven through the page's whole
// writer path opens with the page's reader.
//
// The vectors (`ops_*retry_*`) are the shared ones: `fixtures.test.ts` runs their `expect` through
// the same wasm entry points. What this file adds is the round trip the vectors cannot carry — a
// slot sealed with WebCrypto and finished back into the op — and the over-cap record, built here
// rather than committed as a 90 KB vector.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { unb64 } from './bytes';
import { importSecret, openOp, seal, sealOpFinish, sealOpPlan, sealOpReseal } from './index';
import type { OpenOpResult, SealKey, SealOpSlot } from './index';

const dir = fileURLToPath(new URL('../../../../fixtures/crypto/', import.meta.url));
interface Fixture {
  args: unknown[];
  expect: unknown;
}
const fx = (name: string): Fixture => JSON.parse(readFileSync(`${dir}${name}.json`, 'utf8')) as Fixture;

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

/** The space key every `ops_*` vector seals under (32 × 0x22). */
const spaceKey = (): Promise<SealKey> => importSecret(new Uint8Array(32).fill(0x22));

/**
 * A well-formed v1 envelope (`ct` 48 bytes: a 32-byte padded plaintext; the key id is 32 × 0x33,
 * the nonce 12 × 0x00). The retry vectors carry these for fields that are already sealed: the
 * writer only has to leave them alone, and a reader without that key reports them locked.
 */
const FAKE = { $s: 1, c: 'A'.repeat(64), k: 'MzMzMzMzMzMzMzMzMzMzMw', n: 'A'.repeat(16) };

/** The plaintext a slot carries: its canonical JSON text, unpadded (§3.4). */
const plainOf = (slot: SealOpSlot): unknown => JSON.parse(new TextDecoder().decode(unb64(slot.canonical)));

/** Seal each slot under `key`, nonces from its position as the callers of this test do. */
async function sealSlots(slots: SealOpSlot[], key: SealKey): Promise<{ path: string; envelope: unknown }[]> {
  const out: { path: string; envelope: unknown }[] = [];
  for (const [i, slot] of slots.entries()) {
    const nonce = new Uint8Array(12).fill(i + 1);
    out.push({ path: slot.path, envelope: await seal({ key, nonce, ad: unb64(slot.ad), value: plainOf(slot) }) });
  }
  return out;
}

describe('the writer never returns a record its own reader refuses (§3.1–§3.3, §8.3)', () => {
  it('refuses a field of a later version instead of writing over the marker', async () => {
    // the shared vector: the record has `text: {"$s":2}` and plaintext entities
    const plan = fx('ops_plan_retry_newer_refused');
    const finish = fx('ops_finish_retry_newer_refused');
    await expect(sealOpPlan(JSON.parse(String(plan.args[0])), null)).rejects.toMatchObject({
      name: 'SealError',
      code: (plan.expect as { message: string }).message,
    });
    await expect(
      sealOpFinish(JSON.parse(String(finish.args[0])), null, JSON.parse(String(finish.args[2])) as never),
    ).rejects.toMatchObject({ name: 'SealError', code: (finish.expect as { message: string }).message });

    // the reader still shows the field as newer, never as content: a fully sealed record with one
    // later-version field opens, with that field null and named
    const control = JSON.parse(String(fx('ops_finish_retry_partly_sealed_control').args[0])) as {
      payload: Record<string, unknown>;
    };
    control.payload.text = { $s: 2 };
    const result = await openOp({ op: JSON.stringify(control), keys: { space: [await spaceKey()] } });
    expect(result).toMatchObject({ ok: true, op: { payload: { text: null } }, newer: ['text'] });
    // and the writer refuses that record too rather than finishing it
    await expect(sealOpPlan(control, null)).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
  });

  it('refuses a card that carries a wrap list on the retry path (§3.5)', async () => {
    const plan = fx('ops_plan_retry_card_wraps_refused');
    const finish = fx('ops_finish_retry_card_wraps_refused');
    await expect(sealOpPlan(JSON.parse(String(plan.args[0])), null)).rejects.toMatchObject({
      name: 'SealError',
      code: (plan.expect as { message: string }).message,
    });
    await expect(sealOpFinish(JSON.parse(String(finish.args[0])), null, JSON.parse(String(finish.args[2])) as never)).rejects.toMatchObject({
      name: 'SealError',
      code: (finish.expect as { message: string }).message,
    });
  });

  it('a partly sealed retry names only its plaintext and opens with its reader', async () => {
    // the shared control: every sealed path but `text` already holds an envelope
    const planned = fx('ops_plan_retry_partly_sealed_control');
    const finished = fx('ops_finish_retry_partly_sealed_control');
    const input = JSON.parse(String(planned.args[0])) as { payload: Record<string, unknown> };
    const key = await spaceKey();
    const plan = await sealOpPlan(input, null);
    expect(plan.slots.map((s) => s.path)).toEqual(['text']);
    expect(plan).toEqual(planned.expect);
    const op = await sealOpFinish(input, null, { input: plan.input, slots: await sealSlots(plan.slots, key) });
    // the retry wrote only the plaintext field: every other field stands exactly as it was, and
    // `text` is now an envelope under this key (the shared vector's finished form has a made-up
    // envelope there, since it cannot seal)
    const after = (op as { payload: Record<string, unknown> }).payload;
    const before = input.payload;
    const { text: afterText, ...afterRest } = after;
    const { text: _, ...beforeRest } = before;
    expect(afterRest).toEqual(beforeRest);
    expect(afterText).toEqual({ $s: 1, c: expect.any(String) as string, k: key.kid, n: expect.any(String) as string });
    expect((finished.expect as { payload: Record<string, unknown> }).payload).toMatchObject(beforeRest);
    // ... and the reader opens it: the one real envelope opens, the already-sealed fields are
    // locked (this device does not hold their key) and none of it fails the record
    const opened = await openOp({ op: JSON.stringify(op), keys: { space: [key] } });
    expect(opened).toMatchObject({
      ok: true,
      op: { payload: { text: 'Morning, all.', entities: null, quote: { text: null, entities: null } } },
    });
    const locked = (opened as { locked?: string[] }).locked ?? [];
    expect(locked).toContain('entities');
    expect(locked).toContain('quote.items.0.text');
  });

  it('a stale_key reseal starts from plaintext: a sealed op handed back is refused (§8.2)', async () => {
    // laneB E1 fix-r6 item 3: a writer without keys cannot vouch for an envelope already in the op
    // (it may be under the stale epoch), so `sealOpPlan` would keep it and resend it; the reseal
    // refuses it, and from the opened plaintext it is a fresh plan
    const sealedCase = fx('ops_reseal_sealed_refused');
    const sealedOp = JSON.parse(String(sealedCase.args[0])) as unknown;
    await expect(sealOpPlan(sealedOp, null)).resolves.toMatchObject({ slots: [] });
    await expect(sealOpReseal(sealedOp, null)).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    const partly = fx('ops_reseal_partly_sealed_refused');
    await expect(sealOpReseal(JSON.parse(String(partly.args[0])), null)).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
    // the device reseals from plaintext under its current key, and its reader opens the result
    const control = fx('ops_reseal_plain_message');
    const plain = JSON.parse(String(control.args[0])) as { payload: unknown };
    const plan = await sealOpReseal(plain, null);
    expect(plan).toEqual(await sealOpPlan(plain, null));
    const key = await spaceKey();
    const op = await sealOpFinish(plain, null, { input: plan.input, slots: await sealSlots(plan.slots, key) });
    const opened = await openOp({ op: JSON.stringify(op), keys: { space: [key] } });
    expect(opened).toMatchObject({ ok: true, op: { payload: plain.payload } });
  });

  it('retains a boundary-depth single-key field while sealing a shallow sibling', async () => {
    const full = fx('ops_open_deep_single_retry');
    const partial = fx('ops_open_deep_single_retry_locked');
    const input = JSON.parse(String(full.args[0])) as { payload: { name: unknown; query_ast: unknown } };
    const retained = input.payload.query_ast;
    input.payload.name = 'Deep';
    const plan = await sealOpPlan(input, null);
    expect(plan.slots.map(({ path }) => path)).toEqual(['name']);
    const key = await spaceKey();
    const oldKey = await importSecret(new Uint8Array(32).fill(0x11));
    const op = await sealOpFinish(input, null, { input: plan.input, slots: await sealSlots(plan.slots, key) });
    expect(op).toMatchObject({ payload: { query_ast: retained } });
    const wire = JSON.stringify(op);
    expect(await openOp({ op: wire, keys: { 'audience:visibility': [oldKey, key] } })).toEqual(full.expect);
    expect(await openOp({ op: wire, keys: { 'audience:visibility': [key] } })).toEqual(partial.expect);
  });

  it('requires a complete open result before converting it to a stale-key retry', async () => {
    // This example is the gate at the future outbox conversion. The primitive takes plaintext.
    function retryInput(result: OpenOpResult): unknown {
      if (!result.ok || result.locked?.length || result.newer?.length) throw new Error('Incomplete open');
      return result.op;
    }

    const fixture = fx('ops_open_locked_banner_key');
    const description = await importSecret(new Uint8Array(32).fill(0x66));
    const keys = { 'audience:field_visibility.description': [description] };
    const locked = await openOp({ op: String(fixture.args[0]), keys });
    expect(locked).toEqual(fixture.expect);
    expect(() => retryInput(locked)).toThrow('Incomplete open');

    const wire = JSON.parse(String(fixture.args[0])) as { payload: { banner_key: unknown; banner_blob: unknown } };
    wire.payload.banner_key = { $s: 2 };
    const newer = await openOp({ op: JSON.stringify(wire), keys });
    expect(newer).toMatchObject({ ok: true, newer: ['banner_key'] });
    expect(() => retryInput(newer)).toThrow('Incomplete open');

    wire.payload.banner_key = null;
    wire.payload.banner_blob = null;
    const complete = await openOp({ op: JSON.stringify(wire), keys });
    const retry = await sealOpReseal(retryInput(complete), null);
    expect(retry.slots.map(({ path }) => path)).toEqual(['description', 'description_entities']);
    // The fixture's pending plaintext can legitimately clear its banner with null.
    const pending = (fixture.expect as { op: typeof wire }).op;
    pending.payload.banner_blob = null;
    expect((await sealOpReseal(pending, null)).slots.map(({ path }) => path)).not.toContain('banner_key');
  });

  it('budgets a partly sealed retry over the whole record, and the reader agrees (D-465)', async () => {
    // the record the Rust regression uses, built here: every field already holds an envelope, only
    // the top-level text is plaintext, and the fields together bind far more than 8 MiB of AD from
    // a payload well under the 256 KiB the server accepts. A writer that counts only the fields it
    // is about to seal accepts this and hands the reader an op it refuses.
    const attachments = Array.from({ length: 1000 }, (_, i) => `att_${String(i).padStart(4, '0')}`);
    const items = Array.from({ length: 400 }, (_, i) => ({
      message_id: `q${i}`,
      authors: ['m1'],
      occurred_at: i,
      text: FAKE,
      entities: FAKE,
    }));
    const op = {
      kind: 'message.send',
      scope: 'space:s1',
      entity_id: 'm1',
      account_id: 'acc',
      payload: {
        channel_id: 'ch1',
        authors: ['m1'],
        text: 'hi',
        entities: FAKE,
        attachments,
        quote: { message_id: 'q0', items },
      },
    };
    const text = JSON.stringify(op);
    expect(text.length).toBeLessThan(262_144);
    await expect(sealOpPlan(op, null)).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    await expect(openOp({ op: text, keys: { space: [await spaceKey()] } })).resolves.toEqual({
      ok: false,
      failures: [['', 'bad_input']],
    });
    // the control: the same shape with two items is under the cap and plans its one plaintext field
    const small = { ...op, payload: { ...op.payload, attachments: attachments.slice(0, 3), quote: { message_id: 'q0', items: items.slice(0, 2) } } };
    await expect(sealOpPlan(small, null)).resolves.toMatchObject({ slots: [{ path: 'text' }] });
  });
});
