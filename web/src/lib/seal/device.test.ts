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

describe('ECIES unwrap and verify measure their arguments before copying or awaiting (b2-f3 H4)', () => {
  const codeOf = async (run: () => Promise<unknown>): Promise<string> => {
    const error = await run().then(
      () => undefined,
      (e: unknown) => e,
    );
    if (error === undefined) throw new Error('expected a refusal');
    return (error as { code?: string }).code ?? String(error);
  };

  it('refuses a wrap that is not bytes as bad_input, and builds its AD before the first await', async () => {
    const recipient = await generateExchangeKey();
    const input = { key: recipient, what: WHAT, to: TO };
    expect(await codeOf(() => eciesUnwrap({ ...input, wrapped: undefined as unknown as Uint8Array<ArrayBuffer> }))).toBe('bad_input');
    const lookalike = { length: 200 } as unknown as Uint8Array<ArrayBuffer>;
    expect(await codeOf(() => eciesUnwrap({ ...input, wrapped: lookalike }))).toBe('bad_input');
    // an `E` off the curve and a lone surrogate in `what`: the text is refused first, as core reads it
    const offCurve = new Uint8Array(65 + 12 + 16 + 33);
    offCurve[0] = 0x04;
    expect(await codeOf(() => eciesUnwrap({ ...input, what: '\uD800', wrapped: offCurve }))).toBe('bad_input');
    // a recipient point that is not 65 bytes is bad_point before anything is copied or awaited
    const longPoint = { ...recipient, publicPoint: new Uint8Array(66).fill(4) };
    expect(await codeOf(() => eciesUnwrap({ key: longPoint, what: WHAT, to: TO, wrapped: offCurve }))).toBe('bad_point');
  });

  it('refuses a verify argument that is not bytes as bad_input, never a TypeError', async () => {
    const key = await generateSigningKey();
    const statement = new Uint8Array([1, 2, 3]);
    const signature = await sign({ key, statement });
    const handle = await crypto.subtle.importKey('spki', key.spki, { name: 'ECDSA', namedCurve: 'P-256' }, false, [
      'verify',
    ]);
    const none = undefined as unknown as Uint8Array<ArrayBuffer>;
    expect(await codeOf(() => verify({ key: none, statement, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: key.spki, statement: none, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: key.spki, statement, signature: none }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: handle, statement: none, signature }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: handle, statement, signature: none }))).toBe('bad_input');
    expect(await codeOf(() => verify({ key: new Uint8Array(90), statement, signature }))).toBe('bad_point');
    expect(await verify({ key: handle, statement, signature })).toBe(true);
  });
});
