// Secret bytes the module makes for itself are cleared once WebCrypto has taken them (lbf4 H3,
// opus nit 3): the decoded `Kmac`, Link secret and comparison code, the HKDF keys derived from
// them, a decoded PKCS#8 private key, and a recovery code's secret when its checksum fails.
// WebCrypto copies its inputs when an operation starts, so each buffer it was handed is captured
// here and must be all zeros once the call has settled.

import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import * as raw from './raw';
import { decodeRecoveryCode, recoveryCode } from './recovery-code';
import {
  sealApprove,
  sealApproveCheck,
  sealDeviceMac,
  sealDeviceMacCheck,
  sealLinked,
  sealLinkedCheck,
  sealSealSig,
} from './stage1';

function args(name: string): Record<string, unknown> {
  const text = readFileSync(new URL(`../../../../fixtures/crypto/${name}`, import.meta.url), 'utf8');
  return JSON.parse((JSON.parse(text) as { args: string[] }).args[0]) as Record<string, unknown>;
}

/** Every byte buffer handed to `importKey` ('raw' or 'pkcs8') or `digest` while `run` runs. */
async function handed(run: () => Promise<unknown>): Promise<Uint8Array[]> {
  const seen: Uint8Array[] = [];
  const subtle = crypto.subtle;
  const importKey = subtle.importKey.bind(subtle);
  const digest = subtle.digest.bind(subtle);
  vi.spyOn(subtle, 'importKey').mockImplementation(((format: string, data: unknown, ...rest: unknown[]) => {
    if ((format === 'raw' || format === 'pkcs8') && data instanceof Uint8Array) seen.push(data);
    return (importKey as (...a: unknown[]) => Promise<CryptoKey>)(format, data, ...rest);
  }) as typeof subtle.importKey);
  vi.spyOn(subtle, 'digest').mockImplementation(((algorithm: AlgorithmIdentifier, data: BufferSource) => {
    if (data instanceof Uint8Array) seen.push(data);
    return digest(algorithm, data);
  }) as typeof subtle.digest);
  await run().catch(() => undefined);
  return seen;
}

const allZero = (bytes: Uint8Array) => bytes.every((b) => b === 0);

describe('secrets made inside the module are cleared (lbf4 H3)', () => {
  afterEach(() => vi.restoreAllMocks());

  it('the decoded Kmac and the keys derived from a Link secret or a code', async () => {
    const device = args('device_mac.json');
    const check = args('device_mac_check_wrong_key.json');
    const linked = args('linked.json');
    const approve = args('approve_tag.json');
    for (const run of [
      () => sealDeviceMac(device as never),
      () => sealDeviceMacCheck(check as never),
      () => sealLinked(linked as never),
      () => sealLinkedCheck({ ...linked, tag: 'A'.repeat(43) } as never),
      () => sealApprove(approve as never),
      () => sealApproveCheck({ ...approve, tag: 'A'.repeat(43) } as never),
    ]) {
      const seen = await handed(run);
      expect(seen.length).toBeGreaterThan(0);
      for (const bytes of seen) expect(allZero(bytes), String(run)).toBe(true);
    }
  });

  it('a decoded PKCS#8 private key', async () => {
    const seen = await handed(() => sealSealSig(args('seal_sig.json') as never));
    expect(seen.length).toBeGreaterThan(0);
    for (const bytes of seen) expect(allZero(bytes)).toBe(true);
  });

  // the vector adapter decodes keys itself, so it clears them itself (laneB F5, Astra 1): b2's
  // `useDecoded` scoped each decoded audience secret and PKCS#8, and the integration dropped it
  it("the vector adapter's decoded audience secrets and ECIES private keys", async () => {
    for (const [name, run] of [
      ['sealMulti', () => raw.sealMulti(args('multi_envelope_seal_two.json') as never)],
      ['eciesWrap', () => raw.eciesWrap(args('ecies_root_to_device.json') as never)],
      ['eciesUnwrap', () => raw.eciesUnwrap(args('ecies_unwrap_ok.json') as never)],
    ] as const) {
      const seen = await handed(run);
      expect(seen.length, name).toBeGreaterThan(0);
      for (const bytes of seen) expect(allZero(bytes), name).toBe(true);
    }
  });

  it("a recovery code's secret when its checksum fails", async () => {
    const one = (await recoveryCode(new Uint8Array(16).fill(1))).split(' ');
    const two = (await recoveryCode(new Uint8Array(16).fill(2))).split(' ');
    const typo = [...one.slice(0, 11), two[11]].join(' ');
    await expect(decodeRecoveryCode(typo)).rejects.toMatchObject({ code: 'typo' });
    const seen = await handed(() => decodeRecoveryCode(typo));
    expect(seen.length).toBe(1);
    expect(allZero(seen[0])).toBe(true);
  });
});
