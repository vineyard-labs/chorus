// The page's whole-op opener (laneB E1d): core's keyless plan and finish, WebCrypto for each slot.
//
// These are the cases the conformance vectors cannot carry: a resolver instead of a key map, a
// structural refusal beside a cipher one, an op the caller mutates mid-call, and handles a caller
// assembled by hand. The vectors themselves run through `raw.openOp` in `fixtures.test.ts`.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { aesSeal } from './crypto';
import { SealError } from './errors';
import { importSecret, kidOf, openOp, seal, sealOpOpenPlan, sealOpPlan } from './index';
import type { SealKey } from './index';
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
  it('opens the wire text as written, so a forbidden bound number is refused as core refuses it (B5)', async () => {
    // the plan is taken from the text the caller has, not from a `JSON.parse` snapshot whose writer
    // turns `12e0` back into `12` and authenticates a record the native reader refuses
    const fixture = fx('ops_open_attachment');
    const [opText, createdText] = fixture.args as string[];
    await expect(openOp({ op: opText, created: createdText, keys: { attached: [await attachedKey()] } })).resolves.toMatchObject({
      ok: true,
    });
    const exponent = opText.replace('"size":12', '"size":12e0');
    expect(exponent).not.toBe(opText);
    await expect(
      openOp({ op: exponent, created: createdText, keys: { attached: [await attachedKey()] } }),
    ).resolves.toEqual({
      ok: false,
      failures: [
        ['alt_text', 'bad_input'],
        ['file_key', 'bad_input'],
        ['filename', 'bad_input'],
        ['mime', 'bad_input'],
      ],
    });
  });

  /** The attachment vector's key, as `ops_open_attachment.json` carries it (32 × 0x33). */
  async function attachedKey(): Promise<SealKey> {
    return importSecret(new Uint8Array(32).fill(0x33));
  }

  it('takes only the wire text, so a parsed transport record cannot enter (R6)', async () => {
    const fixture = fx('ops_open_message');
    const key = await spaceKey();
    // a record that arrived as parsed JSON is not an op this boundary accepts: it cannot say how
    // its numbers were written, and a writer would re-serialise them as integers
    await expect(openOp({ op: JSON.parse(String(fixture.args[0])) as never, keys: { space: [key] } })).rejects.toMatchObject(
      { name: 'SealError', code: 'bad_input' },
    );
    // the shared exponent vector, parsed: `JSON.parse` turns `12e0` into 12, so the object API would
    // authenticate a bound value §3.4 refuses. The text is the only form that keeps the token.
    const exponent = String(fx('ops_open_attachment').args[0]).replace('"size":12', '"size":12e0');
    const parsed = JSON.parse(exponent) as { payload: { size: unknown } };
    expect(parsed.payload.size).toBe(12);
    await expect(
      openOp({ op: parsed as never, keys: { attached: [await attachedKey()] } }),
    ).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // the creating op is wire text too: an edit's bound values come from it
    await expect(
      openOp({
        op: String(fixture.args[0]),
        created: { account_id: 'acc_vayne', payload: {} } as never,
        keys: { space: [key] },
      }),
    ).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
    // and the text of the same record still opens
    await expect(openOp({ op: String(fixture.args[0]), keys: { space: [key] } })).resolves.toMatchObject({ ok: true });
  });

  it('opens a message through a key map, as the vector says', async () => {
    const fixture = fx('ops_open_message');
    const op = String(fixture.args[0]);
    const result = await openOp({ op, keys: { space: [await spaceKey()] } });
    expect(result).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });

  it('opens an edit with the creating op its envelopes bind (§3.3)', async () => {
    const fixture = fx('ops_open_message_edit');
    const op = String(fixture.args[0]);
    const created = String(fixture.args[1]);
    const result = await openOp({ op, created, keys: { space: [await spaceKey()] } });
    expect(result).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });

  it('resolves each slot through a KeyResolver, with its rule, field and key ids', async () => {
    const fixture = fx('ops_open_message');
    const key = await spaceKey();
    const seen: { rule: string; field: string | null; kids: readonly string[] }[] = [];
    const result = await openOp({
      op: String(fixture.args[0]),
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
    const adOf = (path: string): Bytes => unb64(plan.slots.find((s) => s.path === path)!.ad);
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
    const result = await openOp({ op: JSON.stringify({ ...op, payload }), keys: { space: [key] } });
    // `entities` is locked, not a record failure (A10); `segments` (a plain value at a sealed
    // path) and `text` (a ciphertext that is not JSON) are corruption, so the record still fails
    expect(result).toEqual({
      ok: false,
      failures: [
        ['segments', 'must_seal'],
        ['text', 'bad_input'],
      ],
    });
  });

  it('the split plan takes the wire text: an exponent bound number is refused, not normalised (R6, F2)', async () => {
    // the existing negative fixture, through the public split reader itself
    const bad = fx('ops_open_attachment_exponent_size');
    const plan = await sealOpOpenPlan(String(bad.args[0]), String(bad.args[1] ?? ''));
    expect(plan.slots).toEqual([]);
    expect(plan.failures).toEqual((bad.expect as { failures: [string, string][] }).failures);
    // the positive control: the same op written with size 12 names its four slots and refuses nothing
    const good = fx('ops_open_attachment');
    const okPlan = await sealOpOpenPlan(String(good.args[0]), '');
    expect(okPlan.failures).toEqual([]);
    expect(okPlan.slots.map((s) => s.path)).toEqual(['alt_text', 'file_key', 'filename', 'mime']);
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
    expect(await openOp({ op: JSON.stringify(op), keys: { space: [await spaceKey()] } })).toEqual({
      ok: false,
      failures: [['', 'bad_input']],
    });
  });

  it('refuses an op whose payload is past the 256 KiB the server accepts, before any field (F3)', async () => {
    // core's op::validate caps a stored payload at 256 KiB; the reader applies the same cap as one
    // bad_input with an empty path, before it classifies or resolves a single field, so a hostile op
    // cannot make it do per-field work proportional to its own size
    const key = await spaceKey();
    const op = (text: string) => ({
      kind: 'message.send',
      scope: 'space:s1',
      entity_id: 'm1',
      account_id: 'acc',
      payload: { channel_id: 'ch1', authors: ['m1'], text, entities: [] },
    });
    expect(await openOp({ op: JSON.stringify(op('x'.repeat(300_000))), keys: { space: [key] } })).toEqual({
      ok: false,
      failures: [['', 'bad_input']],
    });
    // a payload under the cap is still read, and reports its plain sealed paths
    const under = await openOp({ op: JSON.stringify(op('x'.repeat(200_000))), keys: { space: [key] } });
    expect(under).toEqual({
      ok: false,
      failures: [
        ['entities', 'must_seal'],
        ['text', 'must_seal'],
      ],
    });
  });

  it('refuses a forged or re-tagged handle with bad_key, before opening anything', async () => {
    const key = await spaceKey();
    const op = String(fx('ops_open_message').args[0]);
    for (const forged of [{ ...key }, { ...key, seal: key.wrap }, { kid: key.kid }]) {
      await expect(openOp({ op, keys: { space: [forged as SealKey] } })).rejects.toMatchObject({
        name: 'SealError',
        code: 'bad_key',
      });
    }
  });

  it('rejects a resolver answer that is no key list, as a record map is refused', async () => {
    const key = await spaceKey();
    const op = String(fx('ops_open_message').args[0]);
    const holey: SealKey[] = [];
    holey[1] = key;
    const accessor = [key];
    Object.defineProperty(accessor, 0, { get: () => key, enumerable: true, configurable: true });
    const hostile = new Proxy([key], {
      get: () => {
        throw new Error('a Proxy trap');
      },
    });
    const cases: [string, () => SealKey[], string][] = [
      ['a non-list', () => 'nope' as unknown as SealKey[], 'bad_input'],
      ['a hole', () => holey, 'bad_input'],
      ['an accessor element', () => accessor, 'bad_input'],
      ['a hostile Proxy', () => hostile, 'bad_input'],
      ['a forged handle', () => [{ ...key } as SealKey], 'bad_key'],
    ];
    for (const [what, answer, code] of cases) {
      await expect(openOp({ op, keys: answer }), what).rejects.toMatchObject({ name: 'SealError', code });
    }
    await expect(openOp({ op, keys: () => [key] })).resolves.toMatchObject({ ok: true });
  });

  it('refuses a hostile Proxy answer without running a trap, and cannot have a code spoofed through one', async () => {
    // `instanceof Promise` reads `[[GetPrototypeOf]]`, so it fires the second trap below outside any
    // `try`, and answers `true` for a Proxy wrapping a Promise; `e instanceof SealError` would then
    // let a trap pick the code. The answer must be this boundary's `bad_input` in all three cases
    // (laneB E1d, Neon 1).
    const key = await spaceKey();
    const op = String(fx('ops_open_message').args[0]);
    const allTraps = new Proxy([key], {
      get: () => {
        throw new Error('get trap');
      },
      getPrototypeOf: () => {
        throw new Error('prototype trap');
      },
    });
    const wrappedPromise = new Proxy(Promise.resolve([key]), {
      get: () => {
        throw new Error('promise proxy trap');
      },
    });
    const spoofedCode = new Proxy([key], {
      get: () => {
        throw new SealError('open_failed');
      },
    });
    const cases: [string, () => SealKey[]][] = [
      ['every trap', () => allTraps as unknown as SealKey[]],
      ['a Proxy wrapping a Promise', () => wrappedPromise as unknown as SealKey[]],
      ['a Proxy raising a SealError', () => spoofedCode as unknown as SealKey[]],
    ];
    for (const [what, answer] of cases) {
      await expect(openOp({ op, keys: answer }), what).rejects.toMatchObject({
        name: 'SealError',
        code: 'bad_input',
      });
    }
  });

  it('lets a resolver’s own failure through untouched, from this realm or another', async () => {
    // the answer's promise-ness is judged by its internal slot, so a genuine rejected Promise is the
    // caller's error and not the boundary's `bad_input` — including one from another realm, where
    // `instanceof Promise` is false (laneB E1d, Neon 1)
    const op = String(fx('ops_open_message').args[0]);
    await expect(
      openOp({
        op,
        keys: () => {
          throw new Error('sync boom');
        },
      }),
    ).rejects.toThrow('sync boom');
    await expect(
      openOp({
        op,
        keys: async () => {
          throw new Error('async boom');
        },
      }),
    ).rejects.toThrow('async boom');
    const otherRealm = runInNewContext('Promise.reject(new Error("realm boom"))') as Promise<SealKey[]>;
    await expect(openOp({ op, keys: () => otherRealm })).rejects.toThrow('realm boom');
  });

  it('sorts failures in UTF-8 / code-point order when astral and U+E000..U+FFFF ids meet, matching core', async () => {
    const key = await spaceKey();
    const other = await importSecret(new Uint8Array(32).fill(0x99));
    const plain = {
      channel_id: 'ch1',
      authors: ['m1'],
      text: 'hi',
      entities: [],
      poll: {
        question: 'q',
        multiple: false,
        options: [
          { id: '！', text: 'plain' },
          { id: '😀', text: 'sealed' },
        ],
      },
    };
    const op = { kind: 'message.send', scope: 'space:s1', entity_id: 'm1', account_id: 'acc', payload: plain };
    const plan = await sealOpPlan(op, null);
    const adOf = (path: string): Bytes => unb64(plan.slots.find((s) => s.path === path)!.ad);
    const nonce = new Uint8Array(12).fill(0x6b);
    const payload = {
      ...plain,
      entities: await seal({ key, nonce, ad: adOf('entities'), value: [] }),
      text: await seal({ key, nonce, ad: adOf('text'), value: 'hi' }),
      poll: {
        ...plain.poll,
        question: await seal({ key, nonce, ad: adOf('poll.question'), value: 'q' }),
        options: [
          // left plain at a sealed path, and sealed under a key the caller does not hold
          { id: '！', text: 'plain' },
          { id: '😀', text: await seal({ key: other, nonce, ad: adOf('poll.options.😀.text'), value: 'sealed' }) },
        ],
      },
    };
    const result = await openOp({ op: JSON.stringify({ ...op, payload }), keys: { space: [key] } });
    // '😀' is 0xd83d 0xde00 in UTF-16 and 0xf0 0x9f 0x98 0x80 in UTF-8: JS's `<` reverses these.
    // The 😀 value's key is not held, so it is locked, not a failure; the plain ！ value is
    // corruption and fails the record, so only that path is reported here (A10)
    expect(result).toEqual({ ok: false, failures: [['poll.options.！.text', 'must_seal']] });
    // core's own order for two structural failures, which the opener must not reverse either
    const bothPlain = { ...plain, poll: { ...plain.poll, options: [{ id: '！', text: 'a' }, { id: '😀', text: 'b' }] } };
    const corePlan = await sealOpOpenPlan(JSON.stringify({ ...op, payload: bothPlain }), '');
    const paths = corePlan.failures.map(([path]) => path);
    expect(paths.indexOf('poll.options.！.text')).toBeLessThan(paths.indexOf('poll.options.😀.text'));
  });

  it('keeps a -0 a legacy ciphertext holds, as core’s finish does', async () => {
    const key = await spaceKey();
    const op = {
      kind: 'message.send',
      scope: 'space:s1',
      entity_id: 'm1',
      account_id: 'acc',
      payload: { channel_id: 'ch1', authors: ['m1'], text: 'hi', entities: [] },
    };
    const plan = await sealOpPlan(op, null);
    const adOf = (path: string): Bytes => unb64(plan.slots.find((s) => s.path === path)!.ad);
    const nonce = new Uint8Array(12).fill(0x7c);
    const payload = {
      ...op.payload,
      entities: await seal({ key, nonce, ad: adOf('entities'), value: [] }),
      // a plaintext that is exactly `-0`: no honest writer seals one (`seal` refuses it), and it is
      // the one value `JSON.stringify` cannot carry unchanged
      text: { $s: 1, c: b64(await aesSeal(key.seal, nonce, pad(utf8('-0')), adOf('text'))), k: key.kid, n: b64(nonce) },
    };
    const result = await openOp({ op: JSON.stringify({ ...op, payload }), keys: { space: [key] } });
    expect(result.ok, result.ok ? '' : JSON.stringify(result.failures)).toBe(true);
    const opened = (result as { op: { payload: { text: unknown } } }).op.payload.text;
    expect(Object.is(opened, -0)).toBe(true);
  });

  it('reads the op once: a change after the call does not change the answer', async () => {
    const fixture = fx('ops_open_message');
    const parsed = JSON.parse(String(fixture.args[0])) as { payload: Record<string, unknown> };
    const op = String(fixture.args[0]);
    const pending = openOp({ op, keys: { space: [await spaceKey()] } });
    parsed.payload.text = 'changed while opening';
    parsed.payload.channel_id = 'ch2';
    expect(await pending).toEqual({ ok: true, op: (fixture.expect as { op: unknown }).op });
  });

  it('returns { ok: false, failures } when an opened value looks sealed, matching core (r7 finding 5)', async () => {
    const key = await spaceKey();
    const op = {
      kind: 'message.send',
      scope: 'space:s1',
      entity_id: 'm1',
      account_id: 'acc',
      payload: { channel_id: 'ch1', authors: ['m1'], text: 'hi', entities: [] },
    };
    const plan = await sealOpPlan(op, null);
    const adOf = (path: string): Bytes => unb64(plan.slots.find((s) => s.path === path)!.ad);
    const nonce = new Uint8Array(12).fill(0x5a);
    const validInner = await seal({ key, nonce, ad: utf8('inner'), value: 'hi' });
    const cases: [string, unknown, string][] = [
      ['broken envelope {$s: 1}', { $s: 1 }, 'bad_envelope'],
      ['valid v1 envelope', validInner, 'bad_input'],
      ['newer version {$s: 2}', { $s: 2 }, 'bad_input'],
    ];
    for (const [label, inner, code] of cases) {
      const payload = {
        ...op.payload,
        entities: await seal({ key, nonce, ad: adOf('entities'), value: [] }),
        text: await seal({ key, nonce, ad: adOf('text'), value: inner }),
      };
      const result = await openOp({ op: JSON.stringify({ ...op, payload }), keys: { space: [key] } });
      expect(result, label).toEqual({ ok: false, failures: [['text', code]] });
    }
  });

  it('refuses non-word and null feed.set operands alone and beside a locked sibling (r7 finding 4)', async () => {
    const key = await spaceKey();
    const other = await importSecret(new Uint8Array(32).fill(0x99));
    const nonce = new Uint8Array(12).fill(0x4b);

    // single feed.set sealing 123 or null
    const singleOp = {
      kind: 'feed.set',
      scope: 'account:acc',
      entity_id: 'feed1',
      account_id: 'acc',
      payload: {
        name: 'Therapy',
        visibility: { mode: 'private' },
        query_ast: { op: 'text', value: 'coping' },
      },
    };
    const singlePlan = await sealOpPlan(singleOp, null);
    const singleAd = (path: string): Bytes => unb64(singlePlan.slots.find((s) => s.path === path)!.ad);
    for (const [label, bad] of [
      ['number 123', 123],
      ['null', null],
    ] as const) {
      const payload = {
        ...singleOp.payload,
        name: await seal({ key, nonce, ad: singleAd('name'), value: 'Therapy' }),
        query_ast: { op: 'text', value: await seal({ key, nonce, ad: singleAd('query_ast.value'), value: bad }) },
      };
      const res = await openOp({
        op: JSON.stringify({ ...singleOp, payload }),
        keys: { 'audience:visibility': [key] },
      });
      expect(res, `single ${label}`).toEqual({ ok: false, failures: [['query_ast.value', 'bad_input']] });
    }

    // mixed feed.set with locked sibling (`args.1.value` sealed under `other`)
    const pairOp = {
      kind: 'feed.set',
      scope: 'account:acc',
      entity_id: 'feed2',
      account_id: 'acc',
      payload: {
        name: 'Therapy',
        visibility: { mode: 'private' },
        query_ast: {
          op: 'and',
          args: [
            { op: 'text', value: 'coping' },
            { op: 'tag', value: 'calm' },
          ],
        },
      },
    };
    const pairPlan = await sealOpPlan(pairOp, null);
    const pairAd = (path: string): Bytes => unb64(pairPlan.slots.find((s) => s.path === path)!.ad);
    const lockedSibling = await seal({ key: other, nonce, ad: pairAd('query_ast.args.1.value'), value: 'calm' });
    const sealedName = await seal({ key, nonce, ad: pairAd('name'), value: 'Therapy' });

    // control: valid string beside locked sibling opens with `locked`
    const okPayload = {
      ...pairOp.payload,
      name: sealedName,
      query_ast: {
        op: 'and',
        args: [
          { op: 'text', value: await seal({ key, nonce, ad: pairAd('query_ast.args.0.value'), value: 'coping' }) },
          { op: 'tag', value: lockedSibling },
        ],
      },
    };
    const okRes = await openOp({
      op: JSON.stringify({ ...pairOp, payload: okPayload }),
      keys: { 'audience:visibility': [key] },
    });
    expect(okRes).toEqual({
      ok: true,
      op: {
        ...pairOp,
        payload: {
          ...pairOp.payload,
          query_ast: {
            op: 'and',
            args: [
              { op: 'text', value: 'coping' },
              { op: 'tag', value: null },
            ],
          },
        },
      },
      locked: ['query_ast.args.1.value'],
    });

    // 123 or null beside locked sibling fails at `query_ast.args.0.value`
    for (const [label, bad] of [
      ['number 123', 123],
      ['null', null],
    ] as const) {
      const badPayload = {
        ...pairOp.payload,
        name: sealedName,
        query_ast: {
          op: 'and',
          args: [
            { op: 'text', value: await seal({ key, nonce, ad: pairAd('query_ast.args.0.value'), value: bad }) },
            { op: 'tag', value: lockedSibling },
          ],
        },
      };
      const res = await openOp({
        op: JSON.stringify({ ...pairOp, payload: badPayload }),
        keys: { 'audience:visibility': [key] },
      });
      expect(res, `mixed ${label}`).toEqual({ ok: false, failures: [['query_ast.args.0.value', 'bad_input']] });
    }
  });
});
