// Stage 1's statements and encodings on the web, where a vector cannot reach: an integer out of a
// byte's range, a roster past a `u16be` count. `fixtures/crypto/` pins the bytes themselves
// (ENCRYPTION.md §4.9); these are the two shapes it cannot hold — a list too long to write into a
// file, and refusals that only an out-of-range number shows.

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { b64, concat, lp, lpText, u16be, u32be, u8, unb64, utf8 } from './bytes';
import { SealError } from './errors';
import {
  codeBytes,
  codeText,
  recoveryMacStatement,
  recoverySecret,
  recoverySecretDecode,
  rootFields,
  rootMacStatement,
  sealApprove,
  sealApproveCheck,
  sealDeviceMac,
  sealDeviceMacCheck,
  sealFingerprint,
  sealLinked,
  sealLinkedCheck,
  sealLinkedStatement,
  sealProof,
  sealProofCheck,
  sealRecoveryMac,
  sealRecoveryMacCheck,
  sealRequest,
  sealRequestCheck,
  sealRootFields,
  sealRootSigCheck,
  sealRootSig,
  sealSealSig,
  sealSealSigCheck,
  sealSealSigInput,
  sealSigInput,
  sealTokenMac,
} from './stage1';
import type { RootInput } from './stage1';

/** The code the call refused with; fails the test if it did not refuse. */
function codeOf(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

/** §4.9's integers are fixed width: a value that does not fit is refused, never masked. */
describe('fixed-width integers', () => {  it('writes every value a byte holds, and refuses the rest', () => {
    expect([...u8(0)]).toEqual([0]);
    expect([...u8(255)]).toEqual([255]);
    for (const bad of [256, -1, 2.5, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(codeOf(() => u8(bad))).toBe('bad_input');
    }
  });

  it('writes every value a u16be holds, and refuses the rest', () => {
    expect([...u16be(0x0102)]).toEqual([1, 2]);
    expect([...u16be(0xffff)]).toEqual([255, 255]);
    for (const bad of [0x10000, -1, 1.5]) expect(codeOf(() => u16be(bad))).toBe('bad_input');
  });

  it('writes every value a u32be holds, including the high bit, and refuses the rest', () => {
    expect([...u32be(0x8000_0001)]).toEqual([0x80, 0, 0, 1]);
    expect([...u32be(0xffff_ffff)]).toEqual([255, 255, 255, 255]);
    for (const bad of [0x1_0000_0000, -1, 0.5]) expect(codeOf(() => u32be(bad))).toBe('bad_input');
  });
});

const X1_SPKI =
  'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEb_A7lJJBzh2t1DUZ5pYOCoW0GmmgXDKBA6orzhWUyhY8T3U6Vb8B3FP2wLDH7ueLQMb_fSWpbiKCuYnO9xwUSg';
const G5_SPKI =
  'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEVQ9HEAPz35fD31Bqx5f2ch-xoft7j2-D0iRJimXIjiQTYJPXAS5QmnNxXL0LAKPMD_S1wBs_-hlqsfsycDa45g';
const G5_PKCS8 =
  'MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgKhRANCAARVD0cQA_Pfl8PfUGrHl_ZyH7Gh-3uPb4PSJEmKZciOJBNgk9cBLlCac3FcvQsAo8wP9LXAGz_6GWqx-zJwNrjm';

/** The root of `fixtures/crypto/root_mac.json`. */
const ROOT: RootInput = {
  account: 'acc_vayne',
  epoch: 5,
  kid: 'AQIDBAUGBwgJCgsMDQ4PEA',
  p: 'ERITFBUWFxgZGhscHR4fIA',
  exchange_spki: X1_SPKI,
  sign_spki: G5_SPKI,
  reason: 'signout',
  at: '019a1b2c3d4e-0007-00000001',
};

const KID = 'kidDkidDkidDkidD';

/** A 43-character MAC text: the mac of the root below, which every root above epoch 1 carries. */
const ROOT_BELOW = 'A'.repeat(43);

/** The recovery record of `fixtures/crypto/recovery_mac_shares.json`, before its threshold. */
const shares = {
  account: 'acc_vayne',
  rid: 'rid_2',
  kind: 'shares',
  public_spki: G5_SPKI,
  private: 'c2VhbGVkLXByaXZhdGItaGFsZi0zMmJ5dGVzLWxvbmc',
  holders: ['acc_a', 'acc_b'],
};

describe('lists that do not fit their count', () => {
  it('refuses a roster past 65 535 entries instead of writing a wrapped count', () => {
    // core answers `too_long` for the same list (keys::root's `a_roster_over_the_count_bound...`)
    const tooMany: [string, string][] = Array.from({ length: 65_536 }, (_, i) => [`device:d${i}`, KID]);
    // the call is otherwise valid — a root below, no revoked — so `too_long` is the count's refusal
    expect(codeOf(() => rootMacStatement(ROOT, tooMany, [], ROOT_BELOW))).toBe('too_long');

    // the bound itself is a statement, and the entries it adds are exactly its entries' bytes
    const fits: [string, string][] = tooMany.slice(0, 0xffff);
    const two: [string, string][] = [
      ['device:d1', KID],
      ['device:d2', KID],
    ];
    const entries = (roster: [string, string][]): number =>
      roster.reduce((n, [to, kid]) => n + 2 + utf8(to).length + 2 + utf8(kid).length, 0);
    const big = rootMacStatement(ROOT, fits, [], ROOT_BELOW);
    const statement = rootMacStatement(ROOT, two, [], ROOT_BELOW);
    expect(big.length - statement.length).toBe(entries(fits) - entries(two));

    // and the count is the u16be of the number of entries, not of one
    const tail = concat(u16be(2), lpText('device:d1'), lpText(KID), lpText('device:d2'), lpText(KID), u16be(0), lpText('A'.repeat(43)));
    expect(b64(statement.slice(statement.length - tail.length))).toBe(b64(tail));
  });

  it('refuses a recovery threshold past a byte instead of writing threshold 2', () => {
    const holders = ['acc_a', 'acc_b'];
    // core's api refuses 258 as `bad_input` before the record is built (api::RecoveryArgs::read)
    for (const threshold of [258, 256, -1, 2.5]) {
      expect(
        codeOf(() =>
          recoveryMacStatement({
            account: 'acc_vayne',
            rid: 'rid_2',
            kind: 'shares',
            public_spki: G5_SPKI,
            private: 'c2VhbGVkLXByaXZhdGItaGFsZi0zMmJ5dGVzLWxvbmc',
            threshold,
            holders,
          }),
        ),
      ).toBe('bad_input');
    }
    // the thresholds a byte holds are still written; §4.8's split rules are a separate item
    expect(() => recoveryMacStatement({ ...shares, threshold: 2 })).not.toThrow();
    expect(() =>
      recoveryMacStatement({ ...shares, threshold: 3, holders: ['acc_a', 'acc_b', 'acc_c'] }),
    ).not.toThrow();
  });
});

/**
 * `stage1.ts`'s own codecs: the barrel exports `layout.ts`'s wasm ones for codes and the recovery
 * secret (`index.ts`), so no vector reaches these, and exact text decoding is exactly what a
 * decoder can quietly get wrong.
 */
describe('the code text and the recovery secret, through stage1 itself', () => {
  it('round-trips every anchor epoch, including those with the high bit set', () => {
    for (const epoch of [0, 1, 0x7fff_ffff, 0x8000_0000, 0x8000_0001, 0xffff_ffff]) {
      const secret = recoverySecret({
        account: 'acc_vayne',
        anchor_epoch: epoch,
        sign_spki: G5_SPKI,
        private_pkcs8: G5_PKCS8,
      });
      expect(recoverySecretDecode(secret).anchor_epoch).toBe(epoch);
    }
    // and it writes what `fixtures/crypto/recovery_secret_high_epoch.json` pins
    expect(
      recoverySecret({ account: 'acc_vayne', anchor_epoch: 2 ** 31 + 1, sign_spki: G5_SPKI, private_pkcs8: G5_PKCS8 }),
    ).toBe(
      'Y2hvcnVzLXJlY292ZXJ5LWtleS8xAAAJYWNjX3ZheW5lgAAAAQBbMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEVQ9HEAPz35fD31Bqx5f2ch-xoft7j2-D0iRJimXIjiQTYJPXAS5QmnNxXL0LAKPMD_S1wBs_-hlqsfsycDa45gCKMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgKhRANCAARVD0cQA_Pfl8PfUGrHl_ZyH7Gh-3uPb4PSJEmKZciOJBNgk9cBLlCac3FcvQsAo8wP9LXAGz_6GWqx-zJwNrjm',
    );
  });

  it('decodes what a person types, and only ASCII Crockford', () => {
    const a = codeBytes('0000-0000-0000-0000');
    expect([...a]).toEqual([0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // case, spaces, and I/L for 1 and O for 0 are what the document allows
    expect([...codeBytes('oooo-oooo-oooo-ooOo'.replace(/[oO]/g, '0'))]).toEqual([...a]);
    expect([...codeBytes('1111-1111-1111-11lL'.replace(/[lL]/g, '1'))]).toEqual([...codeBytes('1111-1111-1111-1111')]);
    // `I`, `L` and `O` in both cases, which is what a person types for 1, 1 and 0
    expect([...codeBytes('IIII-IIII-IIII-IIII')]).toEqual([...codeBytes('1111-1111-1111-1111')]);
    expect([...codeBytes('LLLL-LLLL-LLLL-LLLL')]).toEqual([...codeBytes('1111-1111-1111-1111')]);
    expect([...codeBytes('OOOO-OOOO-OOOO-OOOO')]).toEqual([...a]);
    expect(codeText(a)).toBe('0000-0000-0000-0000');
    // a character outside the alphabet is refused, whatever it upper-cases to (§4.9 is ASCII)
    for (const typed of ['0000-0000-0000-00\u00df', '0000-0000-0000-00\u0131', '0000-0000-0000-00\u017f']) {
      expect(codeOf(() => codeBytes(typed))).toBe('bad_code');
    }
  });

  it('keeps a leading U+FEFF in the account, as `from_utf8` does in Rust', () => {
    const account = '\uFEFFacc_vayne';
    const secret = recoverySecret({ account, anchor_epoch: 5, sign_spki: G5_SPKI, private_pkcs8: G5_PKCS8 });
    expect(recoverySecretDecode(secret).account).toBe(account);
  });
});

/**
 * An unpaired UTF-16 surrogate has no UTF-8: `TextEncoder` would write U+FFFD for it, so
 * `"acc_\ud800"` and `"acc_\ufffd"` would make the same bytes and one statement (an independent
 * review's F2-1). Rust's `str` cannot hold one and serde refuses the JSON, so the web refuses the
 * string itself.
 */
describe('text that has no UTF-8', () => {
  it('refuses a lone surrogate rather than writing U+FFFD for it', () => {
    expect(codeOf(() => utf8('acc_\ud800'))).toBe('bad_input');
    expect(codeOf(() => utf8('\udc00'))).toBe('bad_input');
    expect(codeOf(() => utf8('a\ud800b'))).toBe('bad_input');
    // a well-formed pair is one character, not two units that look like surrogates
    expect([...utf8('\u{1F600}')]).toEqual([0xf0, 0x9f, 0x98, 0x80]);
    expect([...utf8('plain')]).toEqual([0x70, 0x6c, 0x61, 0x69, 0x6e]);
  });

  it('refuses a holders list whose entries would otherwise encode alike', () => {
    // `\ud800` is what makes this the same MAC as two "acc_\ufffd" holders; the statement refuses
    expect(codeOf(() => recoveryMacStatement({ ...shares, threshold: 2, holders: ['acc_\ud800', 'acc_\ufffd'] }))).toBe(
      'bad_input',
    );
  });
});

/** The code an async call refused with; fails the test if it did not refuse. */async function codeOfAsync(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

const G4_SPKI =
  'MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWRq3ceu8_W2cuQlNEGUordGmnUTCwfYn8InsWLnGGt-fTmq_DQRcDGk6PGitfJfKcr5k3vSib-zSY92YqSeA8A';

/**
 * One refusal order, as Rust's `RecoverySecret::decode` and `RootRecord::sig_verifies` have it:
 * every public input is read and judged before a secret, and a malformed input is never answered
 * with `false`. The barrel exports wasm's decoders, so no vector reaches these copies.
 */
describe('refusals come in one order', () => {
  it('takes the whole recovery-secret label first: one byte is a truncation, not a wrong label', () => {
    expect(codeOf(() => recoverySecretDecode(b64(new Uint8Array([1]))))).toBe('bad_length');
    // a label with one wrong byte is a wrong label
    const secret = unb64(recoverySecret({ account: 'a', anchor_epoch: 1, sign_spki: G5_SPKI, private_pkcs8: G5_PKCS8 }));
    secret[0] = 'C'.charCodeAt(0);
    expect(codeOf(() => recoverySecretDecode(b64(secret)))).toBe('bad_input');
  });

  it('checks the signing key as it reads it, before the private half and the end', () => {
    const compressed = concat(new Uint8Array([2]), unb64(X1_SPKI).slice(27, 59));
    const badSpki = concat(
      utf8('chorus-recovery-key/1'),
      u8(0),
      lpText('acc_vayne'),
      u32be(5),
      lp(compressed),
      u16be(0), // an empty private half, which would be bad_length
      u8(0), // and a trailing byte, which would be bad_input
    );
    expect(codeOf(() => recoverySecretDecode(b64(badSpki)))).toBe('bad_point');

    // with a canonical key the empty private half is the next refusal, before the trailing byte
    const emptyHalf = concat(
      utf8('chorus-recovery-key/1'),
      u8(0),
      lpText('acc_vayne'),
      u32be(5),
      lp(unb64(G5_SPKI)),
      u16be(0),
      u8(0),
    );
    expect(codeOf(() => recoverySecretDecode(b64(emptyHalf)))).toBe('bad_length');
  });

  it('refuses a malformed signature before it answers the self-key question', async () => {
    // signing_spki is not the record's own key: the answer would be false, but the signature is
    // not a signature at all, and Rust answers bad_signature
    expect(
      await codeOfAsync(() =>
        sealRootSigCheck({ ...ROOT, signer: 'self', signing_spki: G4_SPKI, sig: b64(new Uint8Array(3)) }),
      ),
    ).toBe('bad_signature');
    // and a key that is not a canonical point is bad_point, not false, for a well-formed signature
    const otherSig = 'hWYoJZg0p6aKfwCvN8Wi_MwV1atwcxsEnNQW2D_-yVlGWUsSi2BHz0F4zgXp8Q6-Bk_D3ThoJ699miVV1zWRxQ';
    expect(
      await codeOfAsync(() =>
        sealRootSigCheck({ ...ROOT, signer: 'self', signing_spki: b64(unb64(G4_SPKI).slice(0, 90)), sig: otherSig }),
      ),
    ).toBe('bad_point');
  });
});

/** A vector's parsed JSON, so these tests are held to `fixtures/crypto/` and not to a constant. */
function vector(name: string): { args: unknown[]; expect: unknown } {
  return JSON.parse(
    readFileSync(new URL(`../../../../fixtures/crypto/${name}`, import.meta.url), 'utf8'),
  ) as { args: unknown[]; expect: unknown };
}

/**
 * The functions the barrel exports from `layout.ts` (wasm) also exist here, and `fixtures.test.ts`
 * runs the wasm ones, so nothing reached these copies. Each is now held to the vector it would
 * answer for the same input: a copy that drifts from Rust fails here, where the drift is.
 */
describe('the statement builders whose barrel entry points are wasm', () => {
  it('builds the root fields of `root_fields.json`, and refuses epoch 0', () => {
    const root = JSON.parse(vector('root_fields.json').args[0] as string) as RootInput;
    expect(b64(rootFields(root))).toBe(vector('root_fields.json').expect);
    expect(codeOf(() => rootFields({ ...root, epoch: 0 }))).toBe('bad_input');
  });

  it('builds the statement of `linked_statement.json`', async () => {
    expect(await sealLinkedStatement(JSON.parse(vector('linked_statement.json').args[0] as string))).toBe(
      vector('linked_statement.json').expect,
    );
  });

  it('builds the text of `seal_sig_input.json`', async () => {
    expect(await sealSealSigInput(JSON.parse(vector('seal_sig_input.json').args[0] as string))).toBe(
      vector('seal_sig_input.json').expect,
    );
  });

  it('groups the fingerprint of `fingerprint.json`', async () => {
    expect(await sealFingerprint(JSON.parse(vector('fingerprint.json').args[0] as string))).toEqual(
      vector('fingerprint.json').expect,
    );
  });
});

/**
 * A caller's object belongs to the caller: everything that decides an answer is read before the
 * first wait, so reusing the object while a key import is pending cannot change the answer for
 * the statement already built (F3 A1). A signature by G4 over ROOT's root-self statement is a
 * valid signature, but not by the key ROOT names.
 */
describe('answers come from the inputs the call was given', () => {
  const otherSig = 'hWYoJZg0p6aKfwCvN8Wi_MwV1atwcxsEnNQW2D_-yVlGWUsSi2BHz0F4zgXp8Q6-Bk_D3ThoJ699miVV1zWRxQ';

  it('keeps the self-key decision when the caller rewrites its object mid-import', async () => {
    const input = { ...ROOT, signer: 'self' as const, signing_spki: G4_SPKI, sig: otherSig };
    const pending = sealRootSigCheck(input);
    // the caller reuses its object: it now claims the signature is by its own key
    input.sign_spki = G4_SPKI;
    expect(await pending).toBe(false);
    // and without the rewrite the same call is false as well
    expect(await sealRootSigCheck({ ...ROOT, signer: 'self', signing_spki: G4_SPKI, sig: otherSig })).toBe(false);
  });
});

/** A compressed P-256 point: 33 bytes where the canonical SPKI is 91 (ENCRYPTION 4.9). */
const COMPRESSED_X1 = b64(concat(new Uint8Array([2]), unb64(X1_SPKI).slice(27, 59)));

describe('statement key validation', () => {
  const device = { account: 'acc_vayne', device_id: 'x'.repeat(65536), seal_spki: COMPRESSED_X1 };
  const proof = { ...device, root_kid: 'rk', sign_spki: COMPRESSED_X1 };
  const recovery = {
    account: device.account, rid: device.device_id, kind: 'code', public_spki: COMPRESSED_X1, private: 'wrapped',
  };
  const kmac = b64(new Uint8Array(32));
  const tag = kmac;
  const link_secret = b64(new Uint8Array(16));
  const a = b64(new Uint8Array(10));
  const cases: [string, () => Promise<unknown>][] = [
    ['root fields', () => sealRootFields({ ...ROOT, kid: device.device_id, exchange_spki: COMPRESSED_X1 })],
    ['device MAC', () => sealDeviceMac({ ...device, kmac })],
    ['device MAC check', () => sealDeviceMacCheck({ ...device, kmac, tag })],
    ['linked statement', () => sealLinkedStatement(device)],
    ['linked tag', () => sealLinked({ ...device, link_secret })],
    ['linked check', () => sealLinkedCheck({ ...device, link_secret, tag })],
    ['recovery MAC', () => sealRecoveryMac({ ...recovery, kmac })],
    ['recovery MAC check', () => sealRecoveryMacCheck({ ...recovery, kmac, tag })],
    ['approval tag', () => sealApprove({ ...device, a })],
    ['approval check', () => sealApproveCheck({ ...device, a, tag })],
    ['request tag', () => sealRequest({ ...device, holder: 'acc_friend', a })],
    ['request check', () => sealRequestCheck({ ...device, holder: 'acc_friend', a, tag })],
    ['proof tag', () => sealProof({ ...proof, a })],
    ['proof check', () => sealProofCheck({ ...proof, a, tag })],
  ];
  it.each(cases)('%s validates the public key before length-prefixing the identifier', async (_name, run) => {
    expect(await codeOfAsync(run)).toBe('bad_point');
  });
});

describe("the recovery secret encoder refuses in Rust's order", () => {
  it('checks the signing key before the private half', () => {
    // RecoverySecret::encode validates the SPKI first, so this pair is bad_point, not
    // bad_length (the empty private half); the vector recovery_secret_bad_spki_empty_pkcs8
    // pins the same pair through Rust
    expect(
      codeOf(() => recoverySecret({ account: 'acc_vayne', anchor_epoch: 5, sign_spki: COMPRESSED_X1, private_pkcs8: '' })),
    ).toBe('bad_point');
    // and with a canonical key the empty private half is the refusal
    expect(
      codeOf(() => recoverySecret({ account: 'acc_vayne', anchor_epoch: 5, sign_spki: G5_SPKI, private_pkcs8: '' })),
    ).toBe('bad_length');
  });

  it('checks the epoch, the key and then the private half\'s text, as api.rs does (F4 A4)', () => {
    // a negative epoch cannot be written as u32be: bad_input before the key's text, as core's api
    expect(
      codeOf(() => recoverySecret({ account: 'acc_vayne', anchor_epoch: -1, sign_spki: COMPRESSED_X1, private_pkcs8: G5_PKCS8 })),
    ).toBe('bad_input');
    // the decoded key before the private half's base64url: bad_point, not bad_base64
    expect(
      codeOf(() =>
        recoverySecret({ account: 'acc_vayne', anchor_epoch: 5, sign_spki: COMPRESSED_X1, private_pkcs8: 'not!b64' }),
      ),
    ).toBe('bad_point');
    // and a number that is not an integer (1.5) is no epoch either, whatever the other fields hold
    expect(
      codeOf(() => recoverySecret({ account: 'acc_vayne', anchor_epoch: 1.5, sign_spki: G5_SPKI, private_pkcs8: G5_PKCS8 })),
    ).toBe('bad_input');
  });
});

describe('the seal_sig check refuses in the same order as Rust', () => {
  it('checks the text, then the signature, then the device key', async () => {
    const base = { device_id: 'dev_new', seal_spki: G5_SPKI };
    // a compressed device key and a three-byte signature: the signature is refused first
    expect(
      await codeOfAsync(() => sealSealSigCheck({ ...base, device_spki: COMPRESSED_X1, sig: b64(new Uint8Array(3)) })),
    ).toBe('bad_signature');
    // a malformed device key text is behind the signature's own check too
    expect(
      await codeOfAsync(() => sealSealSigCheck({ ...base, device_spki: 'not!b64', sig: b64(new Uint8Array(3)) })),
    ).toBe('bad_signature');
    // and a bad seal key is the first refusal of all: SealSig::verifies builds the text first
    expect(
      await codeOfAsync(() =>
        sealSealSigCheck({ device_id: 'dev_new', seal_spki: COMPRESSED_X1, device_spki: G4_SPKI, sig: 'AAAA' }),
      ),
    ).toBe('bad_point');
  });
});

/**
 * The root below is a MAC's text (§4.9): 43 bytes of canonical base64url of 32 bytes, checked after
 * the record's lists and before anything is built, in Rust's order (F3 H5, F3 A5).
 */
describe('the mac of the root below', () => {
  const mac = 'A'.repeat(43);

  it('is 43 bytes, not 43 UTF-16 units', () => {
    // 43 code units, 44 UTF-8 bytes: Rust checks the byte length and refuses bad_length
    expect(codeOf(() => rootMacStatement(ROOT, [], [], 'A'.repeat(42) + '\u00e9'))).toBe('bad_length');
    // and a lone surrogate has no bytes at all
    expect(codeOf(() => rootMacStatement(ROOT, [], [], 'A'.repeat(42) + '\ud800'))).toBe('bad_input');
    expect(() => rootMacStatement(ROOT, [], [], mac)).not.toThrow();
  });

  it('is canonical base64url, not any 43 characters', () => {
    expect(codeOf(() => rootMacStatement(ROOT, [], [], '!'.repeat(43)))).toBe('bad_base64');
    // the last symbol's spare bits must be zero: 'B' has 01 there
    expect(codeOf(() => rootMacStatement(ROOT, [], [], 'A'.repeat(42) + 'B'))).toBe('bad_base64');
  });

  it('is checked after the record\'s lists, as Rust does', () => {
    // an overlong roster entry and no root below: the list is refused first, too_long
    const long: [string, string][] = [['device:' + 'x'.repeat(65536), KID]];
    expect(codeOf(() => rootMacStatement(ROOT, long, []))).toBe('too_long');
    // and the record's own shape is before the list
    expect(codeOf(() => rootMacStatement({ ...ROOT, epoch: 0 }, long, []))).toBe('bad_input');
  });

  it('is required above epoch 1 and refused at epoch 1 and at a reset', () => {
    expect(codeOf(() => rootMacStatement(ROOT, [], []))).toBe('bad_input');
    expect(() => rootMacStatement({ ...ROOT, epoch: 1, reason: 'setup' }, [], [])).not.toThrow();
    expect(codeOf(() => rootMacStatement({ ...ROOT, epoch: 1, reason: 'setup' }, [], [], mac))).toBe('bad_input');
    expect(() => rootMacStatement({ ...ROOT, epoch: 9, reason: 'reset' }, [], [])).not.toThrow();
  });
});

/** The MAC writers build the statement before they read the key, as Rust's entry points do (F3 A6). */
describe('the MAC writers refuse the statement before the secret', () => {
  it('a token id past the length prefix is too_long, not the Kmac\'s bad_length', async () => {
    const overlong = 'x'.repeat(65536);
    expect(
      await codeOfAsync(() => sealTokenMac({ account: 'acc_vayne', token_id: overlong, root: 'RK5', ring: 'QUJD', revoked: false, kmac: b64(new Uint8Array(3)) })),
    ).toBe('too_long');
  });

  it('a recovery record that breaks its kind rule is bad_input, not the Kmac\'s bad_length', async () => {
    expect(
      await codeOfAsync(() =>
        sealRecoveryMac({
          ...shares,
          kind: 'code',
          threshold: 2,
          holders: [],
          kmac: b64(new Uint8Array(3)),
        } as never),
      ),
    ).toBe('bad_input');
  });
});

/**
 * The seal_sig text and the fingerprint input: the text is checked before a private key is
 * parsed, and the pinned key before the account, as Rust's SealSig::sign and root::fingerprint
 * do (F3 H8).
 */
describe('the seal_sig text and the fingerprint input', () => {
  it('refuses a lone surrogate in the device id before the private key', async () => {
    // Rust's JSON parse refuses the surrogate (bad_input) before it parses the PKCS#8
    expect(
      await codeOfAsync(() =>
        sealSealSig({ device_id: 'dev_\ud800', seal_spki: G5_SPKI, device_pkcs8: 'not!b64' }),
      ),
    ).toBe('bad_input');
    // the text itself refuses it too, without a key
    expect(codeOf(() => sealSigInput({ device_id: 'dev_\ud800', seal_spki: G5_SPKI }))).toBe('bad_input');
  });

  it('checks the pinned key before the account in a fingerprint', async () => {
    // core's root::fingerprint checks the SPKI first: a compressed key and an overlong account
    // are bad_point, not the account's too_long
    expect(
      await codeOfAsync(() => sealFingerprint({ account: 'a'.repeat(65536), sign_spki: COMPRESSED_X1 })),
    ).toBe('bad_point');
  });
});

/**
 * A root signature's refusals in one order on both sides (F4 A3): the signer and the epoch it needs,
 * then the root's keys in the fields' order (exchange, then signing), and only then the signature or
 * key the entry point names. The four vectors `root_sig_chain_epoch1_bad_exchange*` and
 * `root_sig_bad_exchange_bad_sign_spki*` pin the same pairs through Rust.
 */
describe('a root signature refuses before its keys are decoded', () => {
  const chainAtOne = { ...ROOT, epoch: 1, reason: 'setup', signer: 'chain' as const };
  const otherSig = 'hWYoJZg0p6aKfwCvN8Wi_MwV1atwcxsEnNQW2D_-yVlGWUsSi2BHz0F4zgXp8Q6-Bk_D3ThoJ699miVV1zWRxQ';

  it('a chain at epoch 1 is bad_input, not an exchange key\'s bad_base64', async () => {
    expect(
      await codeOfAsync(() =>
        sealRootSig({ ...chainAtOne, exchange_spki: 'not!b64', signing_pkcs8: G5_PKCS8 }),
      ),
    ).toBe('bad_input');
    expect(
      await codeOfAsync(() =>
        sealRootSigCheck({ ...chainAtOne, exchange_spki: 'not!b64', signing_spki: G4_SPKI, sig: otherSig }),
      ),
    ).toBe('bad_input');
  });

  it('decodes the pinned key before it reads the account, as core does (lbf4 H5)', async () => {
    const bad = { account: 5 as unknown as string, sign_spki: '!' };
    expect(await codeOfAsync(() => sealFingerprint(bad))).toBe('bad_base64');
    // a key that decodes but is not canonical is still judged after the account is known to be text
    expect(await codeOfAsync(() => sealFingerprint({ ...bad, sign_spki: COMPRESSED_X1 }))).toBe('bad_input');
  });

  it('the exchange key is judged before the signing key\'s text is decoded', async () => {
    // a compressed exchange key and a malformed signing-key text: bad_point, not bad_base64
    expect(
      await codeOfAsync(() =>
        sealRootSig({ ...ROOT, exchange_spki: COMPRESSED_X1, sign_spki: 'not!b64', signer: 'self', signing_pkcs8: G5_PKCS8 }),
      ),
    ).toBe('bad_point');
    expect(
      await codeOfAsync(() =>
        sealRootSigCheck({
          ...ROOT,
          exchange_spki: COMPRESSED_X1,
          sign_spki: 'not!b64',
          signer: 'self',
          signing_spki: G5_SPKI,
          sig: otherSig,
        }),
      ),
    ).toBe('bad_point');
  });
});
