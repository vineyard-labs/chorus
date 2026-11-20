// The layout wrappers that hand *text* to wasm (ENCRYPTION.md §4.9): wasm-bindgen's glue encodes a
// string with `TextEncoder.encodeInto`, which writes U+FFFD for a lone UTF-16 surrogate, so two
// different texts would become one statement there even though `bytes.ts`'s `utf8` refuses them
// (F3 A4). A vector cannot reach this: the fixtures carry JSON, and a lone surrogate inside a JSON
// string is refused by serde before these entry points run.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { SealError } from './errors';
import { sealMacStatement, sealSigStatement, sealWrapAd } from './layout';

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

/** The code the call refused with; fails the test if it did not refuse. */
async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

describe('the wrappers that pass text to wasm', () => {
  it('refuses a lone surrogate in a wrap AD', async () => {
    expect(await codeOf(() => sealWrapAd('env', 'key:\ud800', ''))).toBe('bad_input');
    expect(await codeOf(() => sealWrapAd('what\ud800', 'key:abc', ''))).toBe('bad_input');
  });

  it('refuses a lone surrogate in a MAC or signature statement', async () => {
    expect(await codeOf(() => sealMacStatement('root', 'acc_\ud800', ''))).toBe('bad_input');
    expect(await codeOf(() => sealMacStatement('ro\ud800ot', 'acc_vayne', ''))).toBe('bad_input');
    expect(await codeOf(() => sealSigStatement('root-self', 'acc_\udc00', 1, ''))).toBe('bad_input');
    expect(await codeOf(() => sealSigStatement('root\ud800', 'acc_vayne', 1, ''))).toBe('bad_input');
  });

  it('accepts a literal U+FFFD, which is a character like any other', async () => {
    await expect(sealWrapAd('env', 'key:\ufffd', '')).resolves.toEqual(expect.any(String));
    await expect(sealMacStatement('root', 'acc_\ufffd', '')).resolves.toEqual(expect.any(String));
    await expect(sealSigStatement('root-self', 'acc_\ufffd', 1, '')).resolves.toEqual(expect.any(String));
  });
});
