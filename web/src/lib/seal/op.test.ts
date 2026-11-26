// The page's whole-op opener (laneB E1d): core's keyless plan and finish, WebCrypto for each slot.
//
// These are the cases the conformance vectors cannot carry: a resolver instead of a key map, a
// structural refusal beside a cipher one, an op the caller mutates mid-call, and handles a caller
// assembled by hand. The vectors themselves run through `raw.openOp` in `fixtures.test.ts`.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { aesSeal } from './crypto';
import { importSecret, kidOf, openOp, seal, sealOpPlan } from './index';
import type { SealCreatedOp, SealKey } from './index';
import { pad } from './pad';

const dir = fileURLToPath(new URL('../../../../fixtures/crypto/', import.meta.url));
interface Fixture {
  args: unknown[];
  expect: unknown;
}
const fx = (name: string): Fixture => JSON.parse(readFileSync(`${dir}${name}.json`, 'utf8')) as Fixture;

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

/** The space key every `ops_open_*` vector names, as the vector carries it (32 × 0x22). */
async function spaceKey(): Promise<SealKey> {
  return importSecret(new Uint8Array(32).fill(0x22));
}

describe('openOp: the page opens a whole op (§8.3)', () => {
  it('opens a message through a key map, as the vector says', async () => {
    const fixture = fx('ops_open_message');
    const op = JSON.parse(String(fixture.args[0])) as unknown;
    const result = await openOp({ op, keys: { space: [await spaceKey()] } });
    expect(result).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });

  it('opens an edit with the creating op its envelopes bind (§3.3)', async () => {
    const fixture = fx('ops_open_message_edit');
    const op = JSON.parse(String(fixture.args[0])) as unknown;
    const created = JSON.parse(String(fixture.args[1])) as SealCreatedOp;
    const result = await openOp({ op, created, keys: { space: [await spaceKey()] } });
    expect(result).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });

  it('resolves each slot through a KeyResolver, with its rule, field and key ids', async () => {
    const fixture = fx('ops_open_message');
    const key = await spaceKey();
    const seen: { rule: string; field: string | null; kids: readonly string[] }[] = [];
    const result = await openOp({
      op: JSON.parse(String(fixture.args[0])),
      keys: async (rule, field, kids) => {
        seen.push({ rule, field, kids });
        return [key];
      },
    });
    expect(result).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
    expect(seen.map((s) => s.rule)).toEqual(['space', 'space', 'space', 'space']);
    expect(seen.every((s) => s.field === null)).toBe(true);
    expect(seen[0].kids).toEqual([await kidOf(new Uint8Array(32).fill(0x22))]);
  });

  it('reports a structural, a missing-key and a corrupt-plaintext failure together, sorted by path', async () => {
    const key = await spaceKey();
    const other = await importSecret(new Uint8Array(32).fill(0x99));
    const plain = { channel_id: 'ch1', authors: ['m1'], text: 'hi', entities: [], segments: null };
    const op = { kind: 'message.send', scope: 'space:s1', entity_id: 'm1', account_id: 'acc', payload: plain };
    const plan = await sealOpPlan(op, null);
    const adOf = (path: string): Bytes => unb64(plan.find((s) => s.path === path)!.ad);
    const nonce = new Uint8Array(12).fill(0x5a);
    // text: a ciphertext that opens but holds no JSON (§3.4), under the right key and AD
    const corrupt = await aesSeal(key.seal, nonce, pad(utf8('{bad')), adOf('text'));
    const payload: Record<string, unknown> = {
      ...plain,
      text: { $s: 1, c: b64(corrupt), k: key.kid, n: b64(nonce) },
      // entities: sealed under a key the caller does not hold
      entities: await seal({ key: other, nonce, ad: adOf('entities'), value: [] }),
      // segments: left plain at a sealed path (§2.1)
      segments: [],
    };
    const result = await openOp({ op: { ...op, payload }, keys: { space: [key] } });
    expect(result).toEqual({
      ok: false,
      failures: [
        ['entities', 'no_key'],
        ['segments', 'must_seal'],
        ['text', 'bad_input'],
      ],
    });
  });

  it('refuses an op whose path aliases another with one bad_input and no slots', async () => {
    const op = {
      kind: 'message.send',
      scope: 'space:s1',
      entity_id: 'm1',
      account_id: 'acc',
      payload: {
        channel_id: 'ch1',
        authors: ['m1'],
        text: 'hi',
        entities: [],
        'quote.text': 'secret',
      },
    };
    expect(await openOp({ op, keys: { space: [await spaceKey()] } })).toEqual({
      ok: false,
      failures: [['', 'bad_input']],
    });
  });

  it('refuses a forged or re-tagged handle with bad_key, before opening anything', async () => {
    const key = await spaceKey();
    const op = JSON.parse(String(fx('ops_open_message').args[0])) as unknown;
    for (const forged of [{ ...key }, { ...key, seal: key.wrap }, { kid: key.kid }]) {
      await expect(openOp({ op, keys: { space: [forged as SealKey] } })).rejects.toMatchObject({
        name: 'SealError',
        code: 'bad_key',
      });
    }
  });

  it('reports a resolver answer that is no key list per slot, with core’s codes', async () => {
    const key = await spaceKey();
    const fixture = fx('ops_open_message');
    const op = JSON.parse(String(fixture.args[0])) as unknown;
    const paths = [['entities', 'bad_input'], ['quote.entities', 'bad_input'], ['quote.text', 'bad_input'], ['text', 'bad_input']];
    await expect(openOp({ op, keys: () => 'nope' as unknown as SealKey[] })).resolves.toEqual({
      ok: false,
      failures: paths,
    });
    await expect(openOp({ op, keys: () => [{} as SealKey] })).resolves.toEqual({
      ok: false,
      failures: paths.map(([path]) => [path, 'bad_key']),
    });
    await expect(openOp({ op, keys: () => [key] })).resolves.toMatchObject({ ok: true });
  });

  it('reads the op once: a change after the call does not change the answer', async () => {
    const fixture = fx('ops_open_message');
    const op = JSON.parse(String(fixture.args[0])) as { payload: Record<string, unknown> };
    const pending = openOp({ op, keys: { space: [await spaceKey()] } });
    op.payload.text = 'changed while opening';
    op.payload.channel_id = 'ch2';
    expect(await pending).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });
});
