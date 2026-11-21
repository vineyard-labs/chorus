// ECIES wrapping takes its inputs before its first await (ENCRYPTION.md §4.9): an ephemeral key is
// generated first, so a caller that clears its secret right after starting the call used to get a
// valid wrap of zero bytes, and one that reuses its nonce buffer got a wrap that cannot be opened
// (F4 A2).

import { describe, expect, it } from 'vitest';
import { eciesUnwrap, eciesWrap, generateExchangeKey } from './device';

const WHAT = 'key';
const TO = 'device:d1';

describe('eciesWrap', () => {
  it('wraps the secret that was passed, not the buffer the caller cleared', async () => {
    const recipient = await generateExchangeKey();
    const secret = new Uint8Array(32).fill(5);
    const pending = eciesWrap({ recipient: recipient.spki, nonce: new Uint8Array(12).fill(3), secret, what: WHAT, to: TO });
    secret.fill(0);
    const wrapped = await pending;
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(32).fill(5));
  });

  it('frames the nonce it encrypted under, even if the caller reuses the buffer', async () => {
    const recipient = await generateExchangeKey();
    const nonce = new Uint8Array(12).fill(3);
    const pending = eciesWrap({
      recipient: recipient.spki,
      nonce,
      secret: new Uint8Array(32).fill(5),
      what: WHAT,
      to: TO,
    });
    nonce.fill(0);
    const wrapped = await pending;
    // `E (65) ‖ nonce (12) ‖ ciphertext`: the frame names the nonce the ciphertext was made under
    expect([...wrapped.subarray(65, 77)]).toEqual(new Array(12).fill(3));
    expect(await eciesUnwrap({ key: recipient, wrapped, what: WHAT, to: TO })).toEqual(new Uint8Array(32).fill(5));
  });
});
