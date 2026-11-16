// What sealing costs on the web (ENCRYPTION.md §10, E1f). Skipped unless SEAL_COST=1, because a
// timing on a shared machine means nothing in a gate; run it by hand:
//
//   SEAL_COST=1 npx vitest run src/lib/seal/cost.bench.test.ts
//
// The same 5 000 texts as `crates/chorus-core/tests/seal_cost.rs`: one `k` envelope per message
// text of 20 to 400 characters from the same fixed xorshift32 sequence (no randomness — core draws
// none, and the two measurements must produce the same bytes), associated data from the core's own
// `seal_ad`, then opening with key rings of 1, 10 and 100 held keys, and the same for `w`
// envelopes with three audiences. It also reports how many `crypto.subtle` calls one open makes,
// and the plain/deflated sizes the wire budget is estimated from.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { deflateSync } from 'node:zlib';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64 } from './bytes';
import type { Bytes } from './bytes';
import * as seal from './index';

const MEASURE = process.env.SEAL_COST === '1';

const COUNT = 5_000;
const ACCOUNT = '0192f8c2-0000-7000-8000-0000000000a1';
const SPACE = '0192f8c2-0000-7000-8000-0000000000d1';
const CHANNEL = '0192f8c2-0000-7000-8000-0000000000c1';
const AUTHOR_B = '0192f8c2-0000-7000-8000-0000000000b1';
const SEAL_KEY: Bytes = new Uint8Array(32).fill(0xee);

/** The words the texts are drawn from; the same list, in the same order, as the Rust measurement. */
const WORDS = [
  'the', 'a', 'and', 'but', 'so', 'I', 'we', 'you', 'they', 'it', 'is', 'was', 'will', 'can', 'not', 'no', 'yes',
  'today', 'tomorrow', 'yesterday', 'morning', 'evening', 'night', 'work', 'home', 'walk', 'coffee', 'tea', 'lunch',
  'dinner', 'ready', 'tired', 'happy', 'quiet', 'loud', 'cold', 'warm', 'rain', 'sun', 'wind', 'snow', 'window',
  'door', 'book', 'music', 'song', 'film', 'game', 'cat', 'dog', 'friend', 'family', 'house', 'street', 'train',
  'bus', 'car', 'phone', 'message', 'reply', 'later', 'soon', 'maybe', 'always', 'never', 'often', 'again',
  'because', 'really', 'actually', 'still', 'already', 'about', 'around', 'between', 'without', 'together',
  'conversation', 'interesting', 'difficult', 'important', 'beautiful', 'wonderful', 'something', 'everything',
  'nothing', 'everyone', 'remember', 'forget', 'wonder', 'think', 'said', 'asked', 'told', 'heard', 'saw', 'went',
  'came', 'left', 'stayed', 'found', 'lost', 'tried', 'kept', 'started', 'finished', 'waiting', 'coming', 'going',
  'done', 'okay', 'sure', 'thanks', 'please', 'sorry', 'hello', 'goodbye', 'well', 'then', 'there', 'here', 'when',
  'where', 'why', 'how', 'what', 'who', 'which', 'one', 'two', 'three', 'four', 'five', 'ten', 'hundred', 'first',
  'last', 'next', 'other', 'same', 'different', 'little', 'big', 'long', 'short', 'good', 'bad', 'nice', 'fine',
  'hard', 'easy', 'slow', 'fast', 'early', 'late', 'open', 'closed', 'inside', 'outside', 'above', 'below',
];

/** xorshift32, the same sequence as the Rust measurement's `Seq`. */
class Seq {
  private state: number;

  constructor(seed: number) {
    this.state = seed >>> 0;
  }

  next(): number {
    let x = this.state;
    x = (x ^ ((x << 13) >>> 0)) >>> 0;
    x = (x ^ (x >>> 17)) >>> 0;
    x = (x ^ ((x << 5) >>> 0)) >>> 0;
    this.state = x;
    return x;
  }
}

/** 5 000 message texts of 20 to 400 characters (ASCII, so characters are bytes). */
function texts(): string[] {
  const seq = new Seq(0x2545f491);
  const out: string[] = [];
  for (let i = 0; i < COUNT; i++) {
    const want = 20 + (seq.next() % 381);
    let s = '';
    while (s.length < want) {
      if (s.length > 0) s += ' ';
      s += WORDS[seq.next() % WORDS.length];
    }
    s = s.slice(0, want);
    if (s.endsWith(' ')) s = `${s.slice(0, -1)}.`;
    out.push(s);
  }
  return out;
}

function row(i: number): string {
  return `0192f8c2-0000-7000-8000-${i.toString(16).padStart(12, '0')}`;
}

/** The associated data of a message's text (§3.3), from the core's `seal_ad`, once per message. */
async function messageAd(i: number): Promise<string> {
  return seal.sealAd({
    scope: `space:${SPACE}`,
    table: 'message',
    row: row(i),
    path: 'text',
    bound: [
      ['account', ACCOUNT],
      ['channel_id', CHANNEL],
      ['authors', [ACCOUNT, AUTHOR_B]],
      ['attachments', []],
    ],
  });
}

/** A nonce that differs per envelope: 12 bytes of 0x5a with the index in the first four. */
function nonce(i: number): string {
  const n = new Uint8Array(12).fill(0x5a);
  new DataView(n.buffer).setUint32(0, i);
  return b64(n);
}

/** A key ring of `n` keys, the last of which is the key the values are sealed under. */
function ring(n: number): Bytes[] {
  const keys: Bytes[] = [];
  for (let i = 1; i < n; i++) keys.push(new Uint8Array(32).fill(i));
  keys.push(SEAL_KEY);
  return keys;
}

const enc = (keys: Bytes[]): string[] => keys.map((k) => b64(k));

/** Counts `crypto.subtle` calls over one call, then puts the real `crypto` back. */
function countSubtle(): { calls: () => number; restore: () => void } {
  let calls = 0;
  const real = globalThis.crypto;
  const target = real.subtle;
  const subtle = new Proxy(target, {
    get(t, prop) {
      const value = Reflect.get(t, prop, t) as unknown;
      if (typeof value !== 'function') return value;
      return (...args: unknown[]) => {
        calls += 1;
        return (value as (...a: unknown[]) => unknown).apply(t, args);
      };
    },
  });
  Object.defineProperty(globalThis, 'crypto', {
    value: { subtle, getRandomValues: real.getRandomValues.bind(real) },
    configurable: true,
  });
  return {
    calls: () => calls,
    restore: () => Object.defineProperty(globalThis, 'crypto', { value: real, configurable: true }),
  };
}

const ms = (t: number): number => performance.now() - t;
const per = (total: number): string => `${((total * 1000) / COUNT).toFixed(1)} µs/envelope`;
const bytes = (texts: readonly string[]): number => texts.reduce((n, s) => n + Buffer.byteLength(s, 'utf8'), 0);
const deflated = (texts: readonly string[]): number =>
  texts.reduce((n, s) => n + deflateSync(Buffer.from(s, 'utf8')).length, 0);

describe.skipIf(!MEASURE)('sealing cost on WebCrypto (E1f, by hand)', () => {
  beforeAll(async () => {
    await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  });

  it('seals and opens 5 000 messages, and reports sizes', async () => {
    const plain = texts();
    const ads: string[] = [];
    const adStart = performance.now();
    for (let i = 0; i < COUNT; i++) ads.push(await messageAd(i));
    const adMs = ms(adStart);
    console.log(`associated data (seal_ad, wasm)      total ${adMs.toFixed(1)} ms   ${per(adMs)}`);
    const values = plain.map((text) => ({ text }));

    const sealStart = performance.now();
    const sealed: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealed.push(await seal.seal({ key: b64(SEAL_KEY), nonce: nonce(i), ad: ads[i], value: values[i] }));
    }
    const sealMs = ms(sealStart);
    console.log(`seal k (one key)                     total ${sealMs.toFixed(1)} ms   ${per(sealMs)}`);

    const wire = sealed.map((e) => JSON.stringify(e));
    const rings = [1, 10, 100];
    for (const held of rings) {
      const keys = enc(ring(held));
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) {
        await seal.open({ envelope: sealed[i], keys, ad: ads[i] });
      }
      const total = ms(start);
      // One checked outside the timer: an assertion per envelope would be measured as sealing cost.
      expect(await seal.open({ envelope: sealed[0], keys, ad: ads[0] })).toEqual(values[0]);
      console.log(`open k (ring of ${String(held).padEnd(3)})               total ${total.toFixed(1)} ms   ${per(total)}`);
    }

    // The same value for three audiences: an item key wrapped under each audience key (§3.5).
    const contentKey = new Uint8Array(32).fill(0x11);
    const audienceKeys = [0, 1, 2].map((a) => new Uint8Array(32).fill(0xa1 + a));
    const audiences = audienceKeys.map((key, a) => {
      const wrapNonce = new Uint8Array(12).fill(0x33);
      wrapNonce[0] = a;
      return { key: b64(key), wrap_nonce: b64(wrapNonce) };
    });
    const sealStartW = performance.now();
    const sealedW: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealedW.push(
        await seal.sealMulti({ content_key: b64(contentKey), nonce: nonce(i), ad: ads[i], value: values[i], audiences }),
      );
    }
    const sealWMs = ms(sealStartW);
    console.log(`seal w (3 audiences)                 total ${sealWMs.toFixed(1)} ms   ${per(sealWMs)}`);

    const wireW = sealedW.map((e) => JSON.stringify(e));
    for (const held of rings) {
      const keys = enc([...ring(held), ...audienceKeys]);
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) {
        await seal.open({ envelope: sealedW[i], keys, ad: ads[i] });
      }
      const total = ms(start);
      expect(await seal.open({ envelope: sealedW[0], keys, ad: ads[0] })).toEqual(values[0]);
      console.log(
        `open w (audience keys + ring of ${String(held).padEnd(3)}) total ${total.toFixed(1)} ms   ${per(total)}`,
      );
    }

    // How many `crypto.subtle` calls one open makes: the kid of every held key, then the cipher.
    const oneOpen = async (envelope: unknown, keys: string[], ad: string): Promise<number> => {
      const count = countSubtle();
      await seal.open({ envelope, keys, ad });
      const calls = count.calls();
      count.restore();
      return calls;
    };
    for (const held of rings) {
      const k = await oneOpen(sealed[0], enc(ring(held)), ads[0]);
      const w = await oneOpen(sealedW[0], enc([...ring(held), ...audienceKeys]), ads[0]);
      console.log(`crypto.subtle calls for one open, ring of ${String(held).padEnd(3)}: k ${k}, w/3 ${w}`);
    }

    // Sizes: the plain value against the envelope that takes its place in the op (item 3 of the brief).
    const plainText = values.map((v) => JSON.stringify(v));
    const plainB = bytes(plainText);
    const plainDeflated = deflated(plainText);
    for (const [form, envelopeTexts] of [
      ['k', wire],
      ['w/3', wireW],
    ] as const) {
      const sealedB = bytes(envelopeTexts);
      const sealedDeflated = deflated(envelopeTexts);
      console.log(
        `sizes ${form.padEnd(3)}: plain ${plainB} B → sealed ${sealedB} B (${(sealedB / plainB).toFixed(2)}×); ` +
          `deflated ${plainDeflated} B → ${sealedDeflated} B (${(sealedDeflated / plainDeflated).toFixed(2)}×)`,
      );
      console.log(`per envelope ${form.padEnd(3)}: sealed ${(sealedB / COUNT).toFixed(1)} B`);
    }
    console.log(`per envelope plain: ${(plainB / COUNT).toFixed(1)} B`);
  }, 900_000);
});
