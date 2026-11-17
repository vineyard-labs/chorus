// Stage 1's statements and encodings on the web, where a vector cannot reach: an integer out of a
// byte's range, a roster past a `u16be` count. `fixtures/crypto/` pins the bytes themselves
// (ENCRYPTION.md §4.9); these are the two shapes it cannot hold — a list too long to write into a
// file, and refusals that only an out-of-range number shows.

import { describe, expect, it } from 'vitest';
import { b64, concat, lpText, u16be, u32be, u8, utf8 } from './bytes';
import { SealError } from './errors';
import { codeBytes, codeText, recoveryMacStatement, recoverySecret, recoverySecretDecode, rootMacStatement } from './stage1';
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
    expect(codeOf(() => rootMacStatement(ROOT, tooMany, []))).toBe('too_long');

    // the bound itself is a statement, and the entries it adds are exactly its entries' bytes
    const fits: [string, string][] = tooMany.slice(0, 0xffff);
    const two: [string, string][] = [
      ['device:d1', KID],
      ['device:d2', KID],
    ];
    const entries = (roster: [string, string][]): number =>
      roster.reduce((n, [to, kid]) => n + 2 + utf8(to).length + 2 + utf8(kid).length, 0);
    const big = rootMacStatement(ROOT, fits, []);
    const statement = rootMacStatement(ROOT, two, []);
    expect(big.length - statement.length).toBe(entries(fits) - entries(two));

    // and the count is the u16be of the number of entries, not of one
    const tail = concat(u16be(2), lpText('device:d1'), lpText(KID), lpText('device:d2'), lpText(KID), u16be(0));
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
