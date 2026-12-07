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
  sealRootMac,
  sealRootMacCheck,
  sealSealSig,
} from './stage1';
import { swFixtureApi } from './sw';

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

// A secret decoded from its text and then refused for its length never reaches WebCrypto, so the
// spy above cannot see it: every Uint8Array made while the call runs is recorded instead (a subclass
// stands in for the global for the call's duration), and each buffer of the refused secret's length
// must be all zeros once the call has settled (laneB F6, Opus 3).
describe('a decoded secret refused for its length is cleared (laneB F6, Opus 3)', () => {
  afterEach(() => vi.unstubAllGlobals());

  /** Every byte buffer of `length` created while `run` runs, and the code it was refused with. */
  async function made(length: number, run: () => Promise<unknown>): Promise<{ buffers: Uint8Array[]; code: unknown }> {
    const buffers: Uint8Array[] = [];
    const Base = Uint8Array;
    class Recorded extends Base {
      constructor(...args: unknown[]) {
        super(...(args as []));
        if (this.length === length) buffers.push(this);
      }
    }
    vi.stubGlobal('Uint8Array', Recorded);
    let code: unknown;
    try {
      await run();
    } catch (e) {
      code = (e as { code?: unknown }).code;
    } finally {
      vi.unstubAllGlobals();
    }
    return { buffers, code };
  }

  // made before any recording starts: the source bytes of a test's text are not the module's buffers
  const text = (n: number): string => Buffer.from(new Uint8Array(n).fill(0x5a)).toString('base64url');
  const [k31, k33, l17] = [text(31), text(33), text(17)];

  it.each([
    ['page sealRootMac, a 33-byte Kmac', 33, () => sealRootMac({ ...args('root_mac.json'), kmac: k33 } as never)],
    ['page sealRootMacCheck, a 33-byte Kmac', 33, () => sealRootMacCheck({ ...args('root_mac_check.json'), kmac: k33 } as never)],
    ['page sealLinked, a 17-byte Link secret', 17, () => sealLinked({ ...args('linked.json'), link_secret: l17 } as never)],
    ['worker unwrap, a 31-byte key', 31, () => {
      const o = args('wrap_unwrap_ok.json');
      return swFixtureApi.unwrap(k31, o.wrapped as string, o.what as string, o.to as string, (o.context as string) ?? '');
    }],
    ['worker open, a 31-byte key', 31, () => {
      const o = args('multi_envelope_open_first_key.json');
      return swFixtureApi.open(o.envelope, [k31], o.ad as string);
    }],
  ] as const)('%s', async (_name, length, run) => {
    const { buffers, code } = await made(length, run);
    expect(code).toBe('bad_length');
    // the decoded secret was made (it is what was refused) and nothing of it is left
    expect(buffers.length).toBeGreaterThan(0);
    for (const bytes of buffers) expect(allZero(bytes)).toBe(true);
  });
});
