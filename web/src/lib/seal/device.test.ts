// ECIES wrapping takes its inputs before its first await (ENCRYPTION.md §4.9): an ephemeral key is
// generated first, so a caller that clears its secret right after starting the call used to get a
// valid wrap of zero bytes, and one that reuses its nonce buffer got a wrap that cannot be opened
// (F4 A2). The secrets are 33 bytes, a Shamir share: `eciesUnwrap` hands out no 32-byte key's
// bytes, so a share is the secret these byte-level checks can read back.

import { describe, expect, it } from 'vitest';
import { eciesUnwrap, eciesWrap, eciesWrapWith, generateExchangeKey, generateSigningKey, sign, verify } from './device';

const WHAT = 'key';
const TO = 'device:d1';

describe('eciesWrap', () => {
  it('wraps the secret that was passed, not the buffer the caller cleared', async () => {
    const recipient = await generateExchangeKey();
    const secret = new Uint8Array(33).fill(5);
    const pending = eciesWrap({ recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO });
    secret.fill(0);
    const wrapped = await pending;
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(33).fill(5));
  });

  it('frames the nonce it encrypted under, even if the caller reuses the buffer', async () => {
    const recipient = await generateExchangeKey();
    const nonce = new Uint8Array(12).fill(3);
    const pending = eciesWrap({
      recipient: recipient.spki,
      nonce,
      secret: new Uint8Array(33).fill(5),
      what: WHAT,
      to: TO,
    });
    nonce.fill(0);
    const wrapped = await pending;
    // `E (65) ‖ nonce (12) ‖ ciphertext`: the frame names the nonce the ciphertext was made under
    expect([...wrapped.subarray(65, 77)]).toEqual(new Array(12).fill(3));
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(33).fill(5));
  });
});

it('wraps with a snapshot of the supplied ephemeral point', async () => {
  const recipient = await generateExchangeKey();
  const ephemeral = await generateExchangeKey();
  const point = ephemeral.publicPoint.slice();
  const secret = new Uint8Array(33).fill(5);
  const pending = eciesWrapWith(ephemeral.privateKey, point, {
    recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO,
  });
  point.fill(0);
  const wrapped = await pending;
  expect(wrapped.slice(0, 65)).toEqual(ephemeral.publicPoint);
  await expect(eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).resolves.toEqual(secret);
});

it('unwraps with the recipient point and associated data passed at call time', async () => {
  const recipient = await generateExchangeKey();
  const other = await generateExchangeKey();
  const context = new Uint8Array([1, 2, 3]);
  const secret = new Uint8Array(33).fill(5);
  const wrapped = await eciesWrap({
    recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO, context,
  });
  const key = { ...recipient, publicPoint: recipient.publicPoint.slice() };
  const input = { key, wrapped, what: WHAT, to: TO, context };
  const pending = eciesUnwrap(input);
  key.publicPoint.fill(0);
  key.privateKey = other.privateKey;
  context.fill(0);
  input.to = 'other';
  await expect(pending).resolves.toEqual(secret);
});

it('verifies the supplied statement and signature across a public key import', async () => {
  const key = await generateSigningKey();
  const statement = new Uint8Array([1, 2, 3]);
  const signature = await sign({ key, statement });
  const pending = verify({ key: key.spki, statement, signature });
  statement.fill(0);
  signature.fill(0);
  await expect(pending).resolves.toBe(true);
});
