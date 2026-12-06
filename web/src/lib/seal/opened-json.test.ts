// The number conversion the page and the worker share with core's opener (F3-A2). The shared
// `envelope_open_number_*` vectors pin one literal on each path through serde_json's parser on Rust,
// the page and the worker; these are the edges a sealed vector would only repeat.

import { describe, expect, it } from 'vitest';
import { parseOpenedJson, serdeNumber } from './opened-json';

describe('serdeNumber follows serde_json 1.0.151 without float_roundtrip', () => {
  it('keeps every integer that fits the u64 significand at its nearest double', () => {
    for (const token of ['0', '-0', '9007199254740993', '18446744073709551615', '-9223372036854775809']) {
      expect(Object.is(serdeNumber(token), Number(token))).toBe(true);
    }
  });

  it('reads an exponent past i32 as a signed zero or out of range, as parse_exponent_overflow does', () => {
    expect(Object.is(serdeNumber('0e99999999999'), 0)).toBe(true);
    expect(Object.is(serdeNumber('-0e99999999999'), -0)).toBe(true);
    expect(Object.is(serdeNumber('1e-99999999999'), 0)).toBe(true);
    expect(Object.is(serdeNumber('-1e-99999999999'), -0)).toBe(true);
    expect(serdeNumber('1e99999999999')).toBeUndefined();
    expect(serdeNumber('1e2147483647')).toBeUndefined();
    expect(Object.is(serdeNumber('1e-2147483647'), 0)).toBe(true);
  });

  it('appends a fraction digit that fits after dropped whole digits, as parse_long_integer does', () => {
    // 1844674407370955161|9 overflows at the 9, which becomes 10^1; the fraction 5 still fits after
    // the first 19 digits, so serde reads 18446744073709551615 × 10^0
    expect(serdeNumber('18446744073709551619.5')).toBe(Number(18446744073709551615n));
  });

  it('refuses a product that overflows and keeps a quotient that underflows', () => {
    expect(serdeNumber('1.8e308')).toBeUndefined();
    expect(serdeNumber('17976931348623157e292')).toBe(Number.MAX_VALUE);
    expect(Object.is(serdeNumber('-1e-400'), -0)).toBe(true);
  });

  it('opens the value serde_json reads, inside containers and under a duplicate member', () => {
    expect(parseOpenedJson('{"a":[1.0000000000000003,-224e-25],"a":[9007199254740993e1]}')).toEqual({ a: [90071992547409920] });
    expect(parseOpenedJson('[1.0000000000000003,-224e-25]')).toEqual([1.0000000000000004, -2.2399999999999998e-23]);
    expect(Object.is((parseOpenedJson('[-1e-400]') as number[])[0], -0)).toBe(true);
  });
});
