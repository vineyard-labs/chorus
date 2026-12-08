// The recovery code (ENCRYPTION.md §4.9, D-342): twelve BIP-39 English words for the 16 secret
// bytes `s` and their four-bit checksum. Only BIP-39's mnemonic encoding, never its
// mnemonic-to-seed: `Krec` still derives from `s` as §4.9 says.
//
// The word list is `./bip39-english`, which is loaded only from here, and this module is loaded only
// by a screen that shows or asks for a code: the setup and recovery flows import it dynamically (as
// `Composer.svelte` loads its sheets), and the opening bundle never does — `index.ts` does not
// re-export it, and the wasm core no longer exports the code either. `recovery-code.test.ts` holds
// the list's bytes to the SHA-256 the document pins, so the lazy copy cannot rot.

import { inputs } from './boundary';
import { sha256 } from './bytes';
import type { Bytes } from './bytes';
import { SealError } from './errors';
import { WORDS } from './bip39-english';

/** Twelve words, 132 bits: the secret's 128 and the checksum's 4 (§4.9). */
const RECOVERY_WORDS = 12;

const INDEX = new Map<string, number>(WORDS.map((word, index) => [word, index]));

/**
 * The canonical recovery code for its 16 secret bytes: the words lowercase as in the list, joined by
 * single spaces, with nothing before the first or after the last (no trailing newline). The 128 bits
 * and the first four bits of `SHA-256(s)`, read most significant first, as twelve 11-bit indices.
 */
export async function recoveryCode(secret: Bytes): Promise<string> {
  // the caller's array belongs to the caller: one copy is taken through the boundary and cleared on
  // every path, even a refusal, and only that copy is read after the first await
  const i = inputs();
  try {
    if (i.measure(secret) !== 16) throw i.fail();
    const snapshot = i.bytes(secret);
    const digest = await sha256(snapshot);
    try {
      const bits: number[] = [];
      for (const byte of snapshot) for (let i = 7; i >= 0; i--) bits.push((byte >> i) & 1);
      for (let i = 7; i >= 4; i--) bits.push((digest[0] >> i) & 1);
      const words: string[] = [];
      for (let w = 0; w < RECOVERY_WORDS; w++) {
        let index = 0;
        for (let b = 0; b < 11; b++) index = (index << 1) | bits[w * 11 + b];
        words.push(WORDS[index]);
      }
      return words.join(' ');
    } finally {
      digest.fill(0);
    }
  } finally {
    i.clear(); // the copy is a secret too: nothing here keeps it after the answer
  }
}

/** Whether a code unit is one of §4.9's five ASCII separators. */
function isSeparator(code: number): boolean {
  return code === 0x09 || code === 0x0a || code === 0x0c || code === 0x0d || code === 0x20;
}

/**
 * A typed code back to its 16 secret bytes, in §4.9's five steps: split on runs of ASCII
 * whitespace, fold A-Z to a-z and nothing else (no Unicode case folding, no NFKD), require exactly
 * twelve words of the list compared as bytes, then check the four checksum bits. Any other code
 * point — a no-break space, U+0085, U+FEFF, an ideographic space, a full-width letter, the Kelvin
 * sign — is part of a token, so that token is not a word of the list. Anything wrong is `typo`.
 *
 * The split is one forward scan over the five separators: empty tokens are skipped and a thirteenth
 * word is refused when it is reached, so a pasted phrase with a long run of spaces costs its own
 * length, never its square (laneB E1 Astra B8).
 */
export async function decodeRecoveryCode(typed: string): Promise<Bytes> {
  const text = inputs().text(typed);
  const indices: number[] = [];
  let start = -1;
  for (let i = 0; i <= text.length; i += 1) {
    if (i < text.length && !isSeparator(text.charCodeAt(i))) {
      if (start < 0) start = i;
      continue;
    }
    if (start < 0) continue;
    const token = text.slice(start, i);
    start = -1;
    if (indices.length === RECOVERY_WORDS) throw new SealError('typo');
    // ASCII only: `ch.toUpperCase()` would fold ſ, ı and ß into letters of the list
    let folded = '';
    for (const ch of token) folded += ch >= 'A' && ch <= 'Z' ? ch.toLowerCase() : ch;
    const index = INDEX.get(folded);
    if (index === undefined) throw new SealError('typo');
    indices.push(index);
  }
  if (indices.length !== RECOVERY_WORDS) throw new SealError('typo');
  const secret = new Uint8Array(16);
  for (let w = 0; w < RECOVERY_WORDS; w++) {
    for (let b = 0; b < 11; b++) {
      const bit = w * 11 + b;
      if (bit < 128 && (indices[w] >> (10 - b)) & 1) secret[bit >> 3] |= 1 << (7 - (bit & 7));
    }
  }
  // the checksum's four bits are the last four of the twelfth word
  const digest = await sha256(secret);
  if (digest[0] >> 4 !== (indices[RECOVERY_WORDS - 1] & 0xf)) {
    // a code that fails its checksum is not handed back, so its secret is cleared here (lbf4 H3)
    secret.fill(0);
    digest.fill(0);
    throw new SealError('typo');
  }
  digest.fill(0);
  return secret;
}
