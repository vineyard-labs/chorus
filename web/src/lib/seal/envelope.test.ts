// The version rule of ENCRYPTION.md §3.1 in the two readers a browser has: `$s` is a JSON integer,
// 1 is this version, anything greater is `newer_version` whatever else the object holds, and
// anything else (0, a negative, a fraction, a string) is `bad_envelope`.
//
// A version past 2^53 is still an integer to `Number.isInteger`, and one past `u64` is still an
// integer in core (serde keeps it as an `f64`), so both answer `newer_version` there too — the
// vectors `envelope_check_version_2p53`/`_2p64`/`_fraction` pin the same rule from the outside.

import { describe, expect, it } from 'vitest';
import { parseEnvelope } from './envelope';
import { SealError } from './errors';
import { SwError, parseEnvelope as swParseEnvelope } from './sw';

const CT = 'AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB';
const KID = 'MzMzMzMzMzMzMzMzMzMzMw';
const NONCE = 'oaGhoaGhoaGhoaGh';

const envelopeWith = (version: unknown): Record<string, unknown> => ({ $s: version, c: CT, k: KID, n: NONCE });

function codeOf(thrown: unknown): string {
  if (thrown instanceof SealError || thrown instanceof SwError) return thrown.code;
  throw thrown;
}

function refusal(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    return codeOf(e);
  }
  throw new Error('expected a refusal');
}

describe('the $s rule, in the module and in the worker', () => {
  const newer = [2, 3, 2 ** 53, 2 ** 64, 1e21];
  const malformed = [0, -1, -(2 ** 53), 1.5, 2.5, '1', null, true, undefined];

  it('accepts the integer 1', () => {
    expect(parseEnvelope(envelopeWith(1)).form).toBe('k');
    expect(swParseEnvelope(envelopeWith(1)).form).toBe('k');
  });

  for (const version of newer) {
    it(`calls ${String(version)} newer_version`, () => {
      expect(refusal(() => parseEnvelope(envelopeWith(version)))).toBe('newer_version');
      expect(refusal(() => swParseEnvelope(envelopeWith(version)))).toBe('newer_version');
    });
  }

  for (const version of malformed) {
    it(`calls ${String(version)} bad_envelope`, () => {
      expect(refusal(() => parseEnvelope(envelopeWith(version)))).toBe('bad_envelope');
      expect(refusal(() => swParseEnvelope(envelopeWith(version)))).toBe('bad_envelope');
    });
  }
});
