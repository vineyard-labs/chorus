// The recovery code on the web (§4.9, D-342): twelve BIP-39 English words, a four-bit checksum, and
// no normalisation but ASCII case. `fixtures/crypto/`'s `recovery_code*` vectors run this module
// through `fixtures.test.ts`; what a vector cannot carry is the list's own bytes and the code
// points a decoder must not fold.

import { describe, expect, it } from 'vitest';
import { sha256, unb64 } from './bytes';
import { SealError } from './errors';
import { ENGLISH, WORDS } from './bip39-english';
import { decodeRecoveryCode, recoveryCode } from './recovery-code';

/** The code a call refused with; fails the test if it did not refuse. */
async function codeOf(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SealError);
    return (e as SealError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

const hex = (bytes: Uint8Array): string => [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');

describe('the pinned word list', () => {
  it('is the BIP-39 English list the document pins, byte for byte', async () => {
    // §4.9 (D-342): the list's UTF-8 LF bytes, the final LF included
    expect(hex(await sha256(new TextEncoder().encode(ENGLISH)))).toBe(
      '2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda',
    );
    expect(WORDS.length).toBe(2048);
    expect(WORDS[0]).toBe('abandon');
    expect(WORDS[2047]).toBe('zoo');
    expect(ENGLISH.endsWith('\n')).toBe(true);
  });
});

describe('a recovery code', () => {
  it('is twelve words, and its canonical text round-trips', async () => {
    // §11.2's fixtures: all-zero is eleven "abandon" and "about"
    const zero = new Uint8Array(16);
    expect(await recoveryCode(zero)).toBe(
      'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about',
    );
    expect(await decodeRecoveryCode(await recoveryCode(zero))).toEqual(zero);
    const ff = new Uint8Array(16).fill(0xff);
    expect(await recoveryCode(ff)).toBe('zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong');
    const s = new Uint8Array(16).map((_, i) => (i * 17) as number);
    const code = await recoveryCode(s);
    expect(code.split(' ').length).toBe(12);
    expect(code).toBe(code.toLowerCase());
    expect(code.endsWith(' ')).toBe(false);
    expect(await decodeRecoveryCode(code)).toEqual(s);
  });

  it('is decoded with ASCII whitespace and A-Z folding only', async () => {
    const s = unb64('AAECAwQFBgcICQoLDA0ODw');
    const code = await recoveryCode(s);
    // a person's typing: uppercase, tabs, newlines, runs of spaces, around the code too
    const messy = `\t  ${code.toUpperCase().split(' ').join(' \t\n')}  \n`;
    expect(await decodeRecoveryCode(messy)).toEqual(s);
  });

  it('reads a long paste in one linear pass, however long the run of separators is', async () => {
    const s = unb64('AAECAwQFBgcICQoLDA0ODw');
    const words = (await recoveryCode(s)).split(' ');
    // a separator run between two words: the old unanchored trailing trim could retry the
    // end-of-string assertion from every space, so this paste was quadratic (Astra B8)
    const pasted = `${words.slice(0, 6).join(' ')}${' '.repeat(200_000)}${words.slice(6).join(' ')}`;
    expect(await decodeRecoveryCode(pasted)).toEqual(s);
    // the scan stops at the thirteenth word, whatever separators follow it
    expect(await codeOf(() => decodeRecoveryCode(`${words.join(' ')}${' '.repeat(200_000)}zoo`))).toBe('typo');
  });

  it('refuses anything else as a typo, without deriving anything', async () => {
    const s = unb64('AAECAwQFBgcICQoLDA0ODw');
    const words = (await recoveryCode(s)).split(' ');
    // eleven words, thirteen words
    expect(await codeOf(() => decodeRecoveryCode(words.slice(0, 11).join(' ')))).toBe('typo');
    expect(await codeOf(() => decodeRecoveryCode(`${words.join(' ')} zoo`))).toBe('typo');
    // a word that is not in the list
    expect(await codeOf(() => decodeRecoveryCode(['zzz', ...words.slice(1)].join(' ')))).toBe('typo');
    // the secret's own bytes are not 16 here
    expect(await codeOf(() => recoveryCode(new Uint8Array(15)))).toBe('bad_input');
  });

  it('refuses non-Uint8Array byte-like objects and non-strings with bad_input', async () => {
    const detached16 = new Uint8Array(16);
    structuredClone(detached16.buffer, { transfer: [detached16.buffer] });
    expect(await codeOf(() => recoveryCode({ length: 16 } as never))).toBe('bad_input');
    expect(await codeOf(() => recoveryCode(new Uint16Array(16) as never))).toBe('bad_input');
    expect(await codeOf(() => recoveryCode(detached16))).toBe('bad_input');
    expect(await codeOf(() => decodeRecoveryCode(undefined as never))).toBe('bad_input');
    expect(await codeOf(() => decodeRecoveryCode({ replace: () => '' } as never))).toBe('bad_input');
  });

  it('folds nothing but ASCII case (§4.9 names the code points)', async () => {
    // a secret whose code carries a k-word, so the Kelvin sign has somewhere to go wrong
    const s = new Uint8Array(16).fill(0x4f);
    const words = (await recoveryCode(s)).split(' ');
    const rest = words.slice(1).join(' ');
    // a no-break space, U+0085, U+FEFF and an ideographic space are not the separators named
    for (const space of ['\u00a0', '\u0085', '\ufeff', '\u3000']) {
      expect(await codeOf(() => decodeRecoveryCode(`${words[0]}${space}${rest}`))).toBe('typo');
    }
        // the Kelvin sign (U+212A) lowercases to "k" under Unicode folding. This is the valid phrase
    // for 0x4f repeated with only the first letter of "kidney" replaced, so a decoder that folded
    // Unicode case would accept it and return the bytes; it must be a typo here
    const kelvin = words.map((w) => (w === 'kidney' ? '\u212Aidney' : w)).join(' ');
    expect(await codeOf(() => decodeRecoveryCode(kelvin))).toBe('typo');
    // restoring the ASCII k is the phrase that decodes to those bytes
    expect(await decodeRecoveryCode(kelvin.split('\u212A').join('k'))).toEqual(s);
    // a full-width letter is not its ASCII letter
    const wide = words.map((w) => (w === 'stable' ? 'st\uff41ble' : w)).join(' ');
    expect(wide).not.toBe(words.join(' '));
    expect(await codeOf(() => decodeRecoveryCode(wide))).toBe('typo');
  });

  it('checks the four checksum bits, not just the words', async () => {
    // the last word carries the last seven bits of the secret and the four checksum bits, so one
    // whose low bit differs keeps the secret's bits and breaks the checksum — deterministically
    const s = new Uint8Array(16).fill(0x4f);
    const words = (await recoveryCode(s)).split(' ');
    const last = WORDS.indexOf(words[11]);
    const broken = [...words.slice(0, 11), WORDS[last ^ 1]].join(' ');
    expect(await codeOf(() => decodeRecoveryCode(broken))).toBe('typo');
  });
});

/**
 * The caller's buffer belongs to the caller: the digest and the words must describe the same 16
 * bytes, so the bytes are snapshotted before the hash is awaited (F3 A2). A setup screen that
 * clears its entropy buffer while the digest is pending must still show the code for those bytes.
 */
describe('the encoder uses the bytes it was called with', () => {
  it('keeps its own copy of the secret while the digest is pending', async () => {
    const secret = new Uint8Array(16).fill(0xff);
    const pending = recoveryCode(secret);
    secret.fill(0); // the caller clears its buffer
    const code = await pending;
    expect(code).toBe('zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong');
    expect(await decodeRecoveryCode(code)).toEqual(new Uint8Array(16).fill(0xff));
  });
});

/**
 * §4.9 names five ASCII whitespace code points, at the ends and between words. JS's
 * `String.prototype.trim` would also strip U+FEFF, U+00A0 and U+3000, so the boundary matters as
 * much as the between-words cases above (F3 H6).
 */
describe('whitespace at the boundaries', () => {
  it('trims only the five ASCII code points', async () => {
    const s = new Uint8Array(16);
    const code = await recoveryCode(s);
    expect(await decodeRecoveryCode(` \t\n\f\r${code}\f\t `)).toEqual(s);
  });

  it('keeps a boundary character that is not one of them inside the token', async () => {
    const s = new Uint8Array(16);
    const code = await recoveryCode(s);
    for (const edge of ['\ufeff', '\u00a0', '\u3000', '\u0085']) {
      expect(await codeOf(() => decodeRecoveryCode(`${edge}${code}`))).toBe('typo');
      expect(await codeOf(() => decodeRecoveryCode(`${code}${edge}`))).toBe('typo');
    }
  });
});
