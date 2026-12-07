import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64 } from './bytes';
import { pointOfPublic, spkiOfPublic } from './crypto';
import * as raw from './raw';

beforeAll(async () => {
  // `raw.openOp` is the page's opener: it plans through the wasm core, as `fixtures.test.ts` does
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

const key = b64(new Uint8Array(32).fill(1));
const nonce = b64(new Uint8Array(12).fill(2));

describe('raw adapters snapshot mutable inputs before importing keys', () => {
  it('seals and opens the values passed to the single-key adapter', async () => {
    const input = { key, nonce, ad: '', value: { nested: [1] } };
    const sealing = raw.seal(input);
    input.value.nested[0] = 2;
    input.nonce = '!';
    const envelope = await sealing;
    const opening = raw.open({ envelope, keys: [key], ad: '' });
    envelope.c = '!';
    await expect(opening).resolves.toEqual({ nested: [1] });
  });

  it('seals for the audiences present when the call starts', async () => {
    const input = {
      content_key: key, nonce, ad: '', value: { nested: [1] },
      audiences: [{ key, wrap_nonce: nonce }],
    };
    const sealing = raw.sealMulti(input);
    input.audiences[0].wrap_nonce = '!';
    input.audiences.pop();
    input.value.nested[0] = 2;
    input.content_key = '!';
    await expect(sealing.then((envelope) => raw.open({ envelope, keys: [key], ad: '' })))
      .resolves.toEqual({ nested: [1] });
  });

  it('wraps and unwraps the secret and metadata passed to the symmetric adapters', async () => {
    const input = { key, nonce, secret: 'AQ', what: 'env', to: 'audience', context: 'Ag' };
    const wrapping = raw.wrap(input);
    input.secret = '!';
    const bag = { key, wrapped: await wrapping, what: 'env', to: 'audience', context: 'Ag' };
    const opening = raw.unwrap(bag);
    bag.context = '!';
    await expect(opening).resolves.toBe('AQ');
  });

  it('snapshots ECIES arguments across PKCS#8 import', async () => {
    const generate = () => crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
    const recipient = await generate();
    const ephemeral = await generate();
    const pkcs8 = async (key: CryptoKey) => b64(new Uint8Array(await crypto.subtle.exportKey('pkcs8', key)));
    const ephemeral_jwk = await crypto.subtle.exportKey('jwk', ephemeral.privateKey);
    const input = {
      ephemeral_pkcs8: await pkcs8(ephemeral.privateKey),
      ephemeral_jwk,
      nonce,
      recipient_spki: b64(await spkiOfPublic(recipient.publicKey)),
      secret: 'AQ',
      what: 'env',
      to: 'audience',
      context: 'Ag',
    };
    const wrapping = raw.eciesWrap(input);
    ephemeral_jwk.x = '!';
    input.secret = '!';
    const bag = {
      private_pkcs8: await pkcs8(recipient.privateKey),
      public_point: b64(await pointOfPublic(recipient.publicKey)),
      wrapped: await wrapping,
      what: 'env',
      to: 'audience',
      context: 'Ag',
    };
    const opening = raw.eciesUnwrap(bag);
    bag.public_point = '!';
    bag.context = '!';
    await expect(opening).resolves.toBe('AQ');
  });
});

describe('raw.openOp reads its three JSON texts in core’s order (laneB E1d, Neon 3, 4)', () => {
  const dir = fileURLToPath(new URL('../../../../fixtures/crypto/', import.meta.url));
  const fixture = JSON.parse(readFileSync(`${dir}ops_open_message.json`, 'utf8')) as { args: string[] };
  const [opJson, , keysJson] = fixture.args;
  const validKey = b64(new Uint8Array(32).fill(0x22));

  /** Run a call that must refuse with bad_input, and the unhandled rejections seen meanwhile. */
  async function refusedAlone(run: () => Promise<unknown>): Promise<unknown[]> {
    const seen: unknown[] = [];
    const listener = (reason: unknown): void => {
      seen.push(reason);
    };
    process.on('unhandledRejection', listener);
    try {
      await expect(run()).rejects.toMatchObject({ name: 'SealError', code: 'bad_input' });
      // an unhandled rejection is reported on a later turn of the event loop
      await new Promise((resolve) => setTimeout(resolve, 0));
      await new Promise((resolve) => setTimeout(resolve, 0));
      return seen;
    } finally {
      process.off('unhandledRejection', listener);
    }
  }

  it('refuses a malformed key list synchronously, with no rejection left behind', async () => {
    // every entry is checked and decoded before a single secret is imported: a bad later entry
    // cannot strand an earlier decode past `finally`, and no promise exists to go unhandled
    const malformed = [
      '{"space":["AA",123]}',
      '{"\\uD800":["AA"]}',
      `{"space":["${validKey}",123]}`,
      // a lone surrogate is no text at all: `bad_input`, as serde refuses the escape, not bad_base64
      '{"space":["\\uD800A"]}',
    ];
    for (const keys of malformed) {
      expect(await refusedAlone(() => raw.openOp(opJson, '', keys)), keys).toEqual([]);
    }
  });

  it('takes a "__proto__" rule as an ordinary entry, and whitespace for an absent creating op', async () => {
    // Rust's BTreeMap ignores an unused entry; `Object.prototype.__proto__`'s setter would reparent
    // the map and the opener would refuse it
    await expect(raw.openOp(opJson, '', `{"__proto__":[],"space":["${validKey}"]}`)).resolves.toMatchObject({
      ok: true,
    });
    // `created_op` trims: '' and ' ' are both an op that binds its own values
    await expect(raw.openOp(opJson, ' ', keysJson)).resolves.toMatchObject({ ok: true });
  });

  it('refuses an op core cannot classify before it reads a key', async () => {
    // `api::seal_op_open` validates op_json before keys_json, so this is bad_input, not bad_base64
    await expect(raw.openOp('{}', '', '{"space":["!!!"]}')).rejects.toMatchObject({
      name: 'SealError',
      code: 'bad_input',
    });
  });

  it('refuses a bound number written non-canonically, as core’s seal_op_open does', async () => {
    // the plan is read once from the caller's text and handed to the opener: a `JSON.parse` round
    // trip would turn `12.0` back into `12`, compute valid ADs and open what core refuses
    // (laneB E1d, Neon 2)
    const attachment = JSON.parse(readFileSync(`${dir}ops_open_attachment.json`, 'utf8')) as { args: string[] };
    const [opText, createdText, keysText] = attachment.args;
    await expect(raw.openOp(opText, createdText, keysText)).resolves.toMatchObject({ ok: true });
    for (const written of ['12.0', '1.2e1']) {
      const text = opText.replace('"size":12', `"size":${written}`);
      expect(text, written).not.toBe(opText);
      await expect(raw.openOp(text, createdText, keysText), written).resolves.toEqual({
        ok: false,
        failures: [
          ['alt_text', 'bad_input'],
          ['file_key', 'bad_input'],
          ['filename', 'bad_input'],
          ['mime', 'bad_input'],
        ],
      });
    }
  });

  it('reads the key map as serde does, so an overwritten lone surrogate or an out-of-range number is bad_input', async () => {
    // `serde_json::from_str` refuses the text itself, where `JSON.parse` keeps the last member and
    // drops the overwritten one; opening with an alias is no longer reachable (laneB E1d, Neon 4)
    for (const keys of [
      `{"a":["\\uD800"],"a":[],"space":["${validKey}"]}`,
      `{"a":1e309,"a":[],"space":["${validKey}"]}`,
    ]) {
      await expect(raw.openOp(opJson, '', keys), keys).rejects.toMatchObject({
        name: 'SealError',
        code: 'bad_input',
      });
    }
  });
});

describe("the vector adapter's ephemeral point (laneB F6, Opus nit 6)", () => {
  const vector = async () => {
    const text = readFileSync(new URL('../../../../fixtures/crypto/ecies_root_to_device.json', import.meta.url), 'utf8');
    return JSON.parse((JSON.parse(text) as { args: string[] }).args[0]) as Record<string, unknown> & {
      ephemeral_jwk: Record<string, unknown>;
    };
  };

  it.each([
    ['x of 33 bytes', 'x', 33],
    ['y of 33 bytes', 'y', 33],
    ['x of 31 bytes', 'x', 31],
    ['y of 31 bytes', 'y', 31],
  ])('refuses a coordinate that is not 32 bytes (%s) as bad_point, never a RangeError or a shifted point', async (_name, coordinate, n) => {
    const o = await vector();
    o.ephemeral_jwk = { ...o.ephemeral_jwk, [coordinate]: b64(new Uint8Array(n).fill(7)) };
    await expect(raw.eciesWrap(o as never)).rejects.toMatchObject({ name: 'SealError', code: 'bad_point' });
  });
});
