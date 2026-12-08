// What sealing costs on the web (ENCRYPTION.md §10, E1f and E1f-2). Skipped unless SEAL_COST=1,
// because a timing on a shared machine means nothing in a gate; run it by hand:
//
//   cd web; $env:SEAL_COST='1'
//   npx vitest run src/lib/seal/cost.bench.test.ts --disableConsoleIntercept
//
// The same 5 000 texts as `crates/chorus-core/tests/seal_cost.rs`: one `k` envelope per message
// text of 20 to 400 characters from the same fixed xorshift32 sequence (no randomness — core draws
// none, and the two measurements must produce the same bytes), associated data from the core's own
// `seal_ad`, then opening with key rings of 1, 10 and 100 held keys, and the same for `w`
// envelopes with three audiences. It also reports how many `crypto.subtle` calls one open makes,
// the plain/deflated sizes the wire budget is estimated from, and three wire-size alternatives.
//
// Two describes, so the numbers stay comparable:
//
// - "raw adapter": the E1f path (`./raw`, keys as base64url secrets), where an open derives a kid
//   with HKDF for every held key. This is what `laneB-e1f-measurements.md` tabulates.
// - "handle API": the app's path (`./index`, `SealKey` handles imported once, §4.10). A handle
//   carries its kid, so an open is one comparison and the cipher's own calls.
//
// The handles are imported outside every timer, because that is what the app holds: a reader's keys
// are already imported when the envelope arrives.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { deflateSync } from 'node:zlib';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64 } from './bytes';
import type { Bytes } from './bytes';
import * as handles from './index';
import type { SealKey } from './index';
import * as raw from './raw';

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
  return handles.sealAd({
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
function nonce(i: number): Bytes {
  const n = new Uint8Array(12).fill(0x5a);
  new DataView(n.buffer).setUint32(0, i);
  return n;
}

/** The raw secrets of a ring of `n` keys, the last of which is the key the values are sealed under. */
function ringSecrets(n: number): Bytes[] {
  const out: Bytes[] = [];
  for (let i = 1; i < n; i++) out.push(new Uint8Array(32).fill(i));
  out.push(SEAL_KEY);
  return out;
}

/** The same ring as handles, imported once, outside every timer (§4.10). */
async function ringHandles(n: number): Promise<SealKey[]> {
  const out: SealKey[] = [];
  for (const secret of ringSecrets(n)) out.push(await handles.importSecret(secret));
  return out;
}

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
const byteLen = (text: string): number => Buffer.byteLength(text, 'utf8');
const bytes = (texts: readonly string[]): number => texts.reduce((n, s) => n + byteLen(s), 0);
const deflated = (texts: readonly string[]): number =>
  texts.reduce((n, s) => n + deflateSync(Buffer.from(s, 'utf8')).length, 0);
const RINGS = [1, 10, 100];

/** The 5 000 texts, their associated data and the plain values, once per file. */
async function preparation(): Promise<{ plain: string[]; adBytes: Bytes[]; values: { text: string }[] }> {
  const plain = texts();
  const ads: string[] = [];
  const adStart = performance.now();
  for (let i = 0; i < COUNT; i++) ads.push(await messageAd(i));
  const adMs = ms(adStart);
  console.log(`associated data (seal_ad, wasm)              total ${adMs.toFixed(1)} ms   ${per(adMs)}`);
  const adBytes = ads.map((ad) => unb64(ad));
  return { plain, adBytes, values: plain.map((text) => ({ text })) };
}

describe.skipIf(!MEASURE)('sealing cost: the raw adapter (the E1f path, ./raw)', () => {
  beforeAll(async () => {
    await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  });

  it('seals and opens 5 000 messages with base64url keys', async () => {
    const { adBytes, values } = await preparation();
    const ads = adBytes.map((a) => b64(a));

    const sealKey = b64(ringSecrets(1)[0]);
    const sealStart = performance.now();
    const sealed: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealed.push(await raw.seal({ key: sealKey, nonce: b64(nonce(i)), ad: ads[i], value: values[i] }));
    }
    const sealMs = ms(sealStart);
    console.log(`seal k (one key)                             total ${sealMs.toFixed(1)} ms   ${per(sealMs)}`);

    for (const held of RINGS) {
      const keys = ringSecrets(held).map(b64);
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) await raw.open({ envelope: sealed[i], keys, ad: ads[i] });
      const total = ms(start);
      expect(await raw.open({ envelope: sealed[0], keys, ad: ads[0] })).toEqual(values[0]);
      console.log(`open k (ring of ${String(held).padEnd(3)})                       total ${total.toFixed(1)} ms   ${per(total)}`);
    }

    const contentKey = b64(new Uint8Array(32).fill(0x11));
    const audienceSecrets = [0, 1, 2].map((a) => b64(new Uint8Array(32).fill(0xa1 + a)));
    const audiences = audienceSecrets.map((key, a) => {
      const wrapNonce = new Uint8Array(12).fill(0x33);
      wrapNonce[0] = a;
      return { key, wrap_nonce: b64(wrapNonce) };
    });
    const sealStartW = performance.now();
    const sealedW: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealedW.push(await raw.sealMulti({ content_key: contentKey, nonce: b64(nonce(i)), ad: ads[i], value: values[i], audiences }));
    }
    const sealWMs = ms(sealStartW);
    console.log(`seal w (3 audiences)                         total ${sealWMs.toFixed(1)} ms   ${per(sealWMs)}`);

    for (const held of RINGS) {
      const keys = [...ringSecrets(held).map(b64), ...audienceSecrets];
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) await raw.open({ envelope: sealedW[i], keys, ad: ads[i] });
      const total = ms(start);
      expect(await raw.open({ envelope: sealedW[0], keys, ad: ads[0] })).toEqual(values[0]);
      console.log(`open w (audience keys + ring of ${String(held).padEnd(3)}) total ${total.toFixed(1)} ms   ${per(total)}`);
    }

    const one = async (envelope: unknown, keys: string[], ad: string): Promise<number> => {
      const count = countSubtle();
      await raw.open({ envelope, keys, ad });
      const calls = count.calls();
      count.restore();
      return calls;
    };
    for (const held of RINGS) {
      const ring = ringSecrets(held).map(b64);
      const k = await one(sealed[0], ring, ads[0]);
      const w = await one(sealedW[0], [...ring, ...audienceSecrets], ads[0]);
      console.log(`crypto.subtle calls for one open, ring of ${String(held).padEnd(3)}: k ${k}, w/3 ${w}`);
    }
  }, 900_000);
});

describe.skipIf(!MEASURE)('sealing cost: the handle API (./index, §4.10)', () => {
  beforeAll(async () => {
    await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
  });

  it('seals and opens 5 000 messages with SealKey handles', async () => {
    const { adBytes, values } = await preparation();

    const sealKey = (await ringHandles(1))[0];
    const sealStart = performance.now();
    const sealed: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealed.push(await handles.seal({ key: sealKey, nonce: nonce(i), ad: adBytes[i], value: values[i] }));
    }
    const sealMs = ms(sealStart);
    console.log(`seal k (one key)                             total ${sealMs.toFixed(1)} ms   ${per(sealMs)}`);

    for (const held of RINGS) {
      const keys = await ringHandles(held);
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) await handles.open({ envelope: sealed[i], keys, ad: adBytes[i] });
      const total = ms(start);
      expect(await handles.open({ envelope: sealed[0], keys, ad: adBytes[0] })).toEqual(values[0]);
      console.log(`open k (ring of ${String(held).padEnd(3)})                       total ${total.toFixed(1)} ms   ${per(total)}`);
    }

    const contentKey = new Uint8Array(32).fill(0x11);
    const audiences = await Promise.all(
      [0, 1, 2].map(async (a) => {
        const wrapNonce = new Uint8Array(12).fill(0x33);
        wrapNonce[0] = a;
        return { key: await handles.importSecret(new Uint8Array(32).fill(0xa1 + a)), wrapNonce };
      }),
    );
    const sealStartW = performance.now();
    const sealedW: unknown[] = [];
    for (let i = 0; i < COUNT; i++) {
      sealedW.push(
        await handles.sealMulti({ content: contentKey, nonce: nonce(i), ad: adBytes[i], value: values[i], audiences }),
      );
    }
    const sealWMs = ms(sealStartW);
    console.log(`seal w (3 audiences)                         total ${sealWMs.toFixed(1)} ms   ${per(sealWMs)}`);

    const audienceHandles = audiences.map((a) => a.key);
    for (const held of RINGS) {
      const keys = [...(await ringHandles(held)), ...audienceHandles];
      const start = performance.now();
      for (let i = 0; i < COUNT; i++) await handles.open({ envelope: sealedW[i], keys, ad: adBytes[i] });
      const total = ms(start);
      expect(await handles.open({ envelope: sealedW[0], keys, ad: adBytes[0] })).toEqual(values[0]);
      console.log(`open w (audience keys + ring of ${String(held).padEnd(3)}) total ${total.toFixed(1)} ms   ${per(total)}`);
    }

    const one = async (envelope: unknown, keys: SealKey[], ad: Bytes): Promise<number> => {
      const count = countSubtle();
      await handles.open({ envelope, keys, ad });
      const calls = count.calls();
      count.restore();
      return calls;
    };
    for (const held of RINGS) {
      const ring = await ringHandles(held);
      const k = await one(sealed[0], ring, adBytes[0]);
      const w = await one(sealedW[0], [...ring, ...audienceHandles], adBytes[0]);
      console.log(`crypto.subtle calls for one open, ring of ${String(held).padEnd(3)}: k ${k}, w/3 ${w}`);
    }

    // ---- wire size: the envelope as now, base64 instead of base64url, raw bytes in a frame ----
    const plainText = values.map((v) => JSON.stringify(v));
    const plainB = bytes(plainText);
    const plainDeflated = deflated(plainText);
    console.log(`sizes plain: ${plainB} B, deflated ${plainDeflated} B (${(plainB / COUNT).toFixed(1)} B per message)`);

    const b64std = (u: Uint8Array): string => Buffer.from(u).toString('base64');
    for (const [form, envelopes] of [
      ['k', sealed],
      ['w/3', sealedW],
    ] as const) {
      const wire = envelopes.map((e) => JSON.stringify(e));
      const asNow = deflated(wire);
      // the same envelope with `c` and `n` in the standard alphabet, padded: only the characters change
      const standard = deflated(
        envelopes.map((e) => {
          const o = e as { c: string; n: string };
          return JSON.stringify({ ...(e as object), c: b64std(unb64(o.c)), n: b64std(unb64(o.n)) });
        }),
      );
      // the floor: version, nonce, key id and length in a 30-byte header, the ciphertext as raw
      // bytes behind it, and for `w` each audience's 16-byte kid and 60-byte wrap as raw bytes too —
      // ciphertext, so deflating it does not help
      const frameBytes = (e: unknown): number => {
        const o = e as { c: string; n: string; w?: [string, string][] };
        const wraps = (o.w ?? []).reduce((m, [kid, wrap]) => m + unb64(kid).length + unb64(wrap).length, 0);
        return 30 + unb64(o.c).length + wraps;
      };
      const rawBytes = envelopes.reduce<number>((n, e) => n + frameBytes(e), 0);
      // deflated per envelope, the way sync frames one op: deflating all 5 000 in one stream would
      // let zlib match the wraps that repeat between envelopes, which a per-op frame cannot
      const rawDeflated = envelopes.reduce<number>((n, e) => {
        const o = e as { c: string; n: string; w?: [string, string][] };
        const parts = [
          Buffer.from(unb64(o.c)),
          ...(o.w ?? []).flatMap(([kid, wrap]) => [Buffer.from(unb64(kid)), Buffer.from(unb64(wrap))]),
        ];
        return n + 30 + deflateSync(Buffer.concat(parts)).length;
      }, 0);
      console.log(
        `wire ${form.padEnd(3)}: as now ${asNow} B (${(asNow / plainDeflated).toFixed(2)}× deflated plain); ` +
          `standard base64 ${standard} B (${(standard / plainDeflated).toFixed(2)}×); ` +
          `raw in a frame ${rawBytes} B (${(rawBytes / plainDeflated).toFixed(2)}×), ` +
          `deflated frame ${rawDeflated} B (${(rawDeflated / plainDeflated).toFixed(2)}×)`,
      );
    }
  }, 900_000);
});
