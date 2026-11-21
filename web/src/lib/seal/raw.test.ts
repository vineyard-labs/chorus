import { describe, expect, it } from 'vitest';
import { b64 } from './bytes';
import { pointOfPublic, spkiOfPublic } from './crypto';
import * as raw from './raw';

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
