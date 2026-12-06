// The service worker's own edge cases (ENCRYPTION.md §3.1, §3.3, §3.5, §4.9). The fixtures hold
// it to core on the shared vectors; this file pins the inputs a vector cannot carry: an object
// that is not plain JSON, a bound value outside §3.3's four kinds, an over-full bound list, a
// padded plaintext that `pad` could not have produced, and the byte order of wrap key ids.

import 'fake-indexeddb/auto';
import { beforeAll, describe, expect, it, vi } from 'vitest';
import type { Bytes } from './bytes';
import { aesSeal } from './crypto';
import { indexedDbBackend, openKeyring } from './keyring';
import { claimGeneration } from '../sync/persist';
import { readKey } from './keyring-read';
import { importSecret, open as openPage, seal as sealValue, sealMulti } from './index';
import type { SealKey } from './keys';
import {
  buildAd,
  buildAdFromValues,
  open,
  openK,
  openW,
  parseEnvelope,
  swFixtureApi,
  unwrap,
  SwError,
} from './sw';
import type { SwHeldKey } from './sw';

const utf8 = (s: string) => new TextEncoder().encode(s);
const b64url = (bytes: Uint8Array): string =>
  Buffer.from(bytes).toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

function codeOf(run: () => unknown): string {
  try {
    run();
  } catch (e) {
    expect(e).toBeInstanceOf(SwError);
    return (e as SwError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

async function codeOfAsync(run: () => Promise<unknown>): Promise<string> {
  try {
    await run();
  } catch (e) {
    expect(e).toBeInstanceOf(SwError);
    return (e as SwError).code;
  }
  throw new Error('expected a refusal, but the call succeeded');
}

const nonce = 'oaGhoaGhoaGhoaGh'; // 12 bytes of 0xa1
const ct = 'NduO_VmkY8EzvO6Kqa4WJlbG7xB-B3vNmH_M6BB9agMMaRepGWPtCt50it7EwtW9';
const kid = '0sZvhVnrQKNe6Dgp8XsBgQ';

describe('parseEnvelope: the version', () => {
  it('answers bad_envelope for 0, -0 and a non-integer, newer_version only above 1', () => {
    for (const $s of [0, -0, -1, 1.5, '1', null]) {
      expect(codeOf(() => parseEnvelope({ $s }))).toBe('bad_envelope');
    }
    expect(codeOf(() => parseEnvelope({ $s: 2 }))).toBe('newer_version');
    expect(codeOf(() => parseEnvelope({ $s: 2, z: 1, c: 7 }))).toBe('newer_version');
  });
});

describe('parseEnvelope: a plain object with own data members only', () => {
  const ok = { $s: 1, c: ct, k: kid, n: nonce };

  it('accepts a plain object and a null-prototype one', () => {
    expect(parseEnvelope({ ...ok }).form).toBe('k');
    const bare = Object.create(null) as Record<string, unknown>;
    Object.assign(bare, ok);
    expect(parseEnvelope(bare).form).toBe('k');
  });

  it('refuses an inherited member, an accessor and an array', () => {
    const inherited = Object.create(ok) as Record<string, unknown>;
    expect(codeOf(() => parseEnvelope(inherited))).toBe('bad_envelope');
    const getter = { ...ok } as Record<string, unknown>;
    Object.defineProperty(getter, 'k', { get: () => kid, enumerable: true });
    expect(codeOf(() => parseEnvelope(getter))).toBe('bad_envelope');
    expect(codeOf(() => parseEnvelope([ok]))).toBe('bad_envelope');
    expect(codeOf(() => parseEnvelope('an envelope'))).toBe('bad_envelope');
    expect(codeOf(() => parseEnvelope(null))).toBe('bad_envelope');
  });

  it('counts k and w as present even when one is undefined', () => {
    expect(codeOf(() => parseEnvelope({ ...ok, w: undefined }))).toBe('bad_envelope');
    expect(codeOf(() => parseEnvelope({ $s: 1, c: ct, n: nonce, k: undefined }))).toBe('bad_envelope');
  });
});

describe('the wrap list is sorted by key id text, in ASCII order', () => {
  const kidText = (first: number) => b64url(new Uint8Array(16).fill(first));
  // base64url's alphabet in ASCII order: - < 0…9 < A…Z < _ < a…z
  const order = [0xf8, 0xd0, 0x00, 0xfc, 0x68].map(kidText);

  it('accepts ascending ids and refuses any other order', () => {
    expect(order.map((t) => t[0])).toEqual(['-', '0', 'A', '_', 'a']);
    const wrap = (k: string) => [k, 'A'.repeat(80)];
    const ascending = order.map(wrap);
    const envelope = { $s: 1, c: ct, n: nonce, w: ascending };
    expect(parseEnvelope(envelope).form).toBe('w');
    // two ids swapped is not the writer's order
    const swapped = [ascending[1], ascending[0]];
    expect(codeOf(() => parseEnvelope({ ...envelope, w: swapped }))).toBe('bad_envelope');
    // and one id twice is refused
    expect(codeOf(() => parseEnvelope({ ...envelope, w: [ascending[0], ascending[0]] }))).toBe('bad_envelope');
  });
});

describe('buildAd: the bound values of §3.3', () => {
  const base = { scope: 'space:s1', table: 'message', row: 'm1', path: 'text' };

  it('takes null, a string, a safe integer and a flat list of strings', () => {
    for (const value of [null, 'a"\\\n', 0, -1, 9_007_199_254_740_991, ['a', 'b'], []]) {
      expect(buildAdFromValues({ ...base, bound: [['n', value]] }).length).toBeGreaterThan(0);
    }
    // the wire's own tokens: the form a remote record's AD is built from
    for (const token of ['null', '"a"', '0', '-1', '9007199254740991', '["a","b"]', '[]']) {
      expect(buildAd({ ...base, boundJson: [['n', token]] }).length).toBeGreaterThan(0);
    }
  });

  it('refuses a float, an unsafe integer, a boolean, an object and a nested list', () => {
    for (const value of [1.5, 1e21, -0, true, { a: 1 }, [['a']], [1], new Date()]) {
      expect(codeOf(() => buildAdFromValues({ ...base, bound: [['n', value]] }))).toBe('bad_input');
    }
  });

  it('refuses the parsed form on the wire builder: a remote AD is built from text only (F2)', () => {
    // the round-3 hole: `boundJson ?? bound` let a caller that had already parsed the record supply
    // the number 12 for a wire `12e0`, which the native reader refuses
    for (const value of [12, null, 'a', ['a']]) {
      expect(codeOf(() => buildAd({ ...base, bound: [['n', value]] } as never)), String(value)).toBe('bad_input');
    }
  });

  it('refuses the wire token table on the local builder: one input form per builder (fix-r5 F4)', () => {
    // `boundJson` is the wire's own form (`buildAd`). The local builder used to ignore it and read
    // `bound ?? []`, so a caller holding a vector's tokens got an AD with none of its bindings, and
    // with both forms present it silently took the parsed one — the ambiguity the wire builder and
    // core's `seal_ad` refuse.
    const tokens = { ...base, boundJson: [['size', '12']] } as never;
    expect(Array.from(buildAd(tokens))).not.toEqual([0, 0]);
    expect(codeOf(() => buildAdFromValues(tokens))).toBe('bad_input');
    expect(codeOf(() => buildAdFromValues({ ...base, bound: [['size', 12]], boundJson: [['size', '12']] } as never))).toBe(
      'bad_input',
    );
    // and no `boundJson` at all is still the empty binding list it always was
    expect(Array.from(buildAdFromValues({ ...base }))).toEqual(Array.from(buildAd({ ...base, boundJson: null })));
  });

  it('judges a bound value by its wire text, refusing a forbidden number token before normalising it (B5)', () => {
    const numeric = buildAdFromValues({ ...base, bound: [['size', 12]] });
    expect(Array.from(buildAd({ ...base, boundJson: [['size', '12']] }))).toEqual(Array.from(numeric));
    // a JSON escape is the same value as its canonical text
    expect(Array.from(buildAd({ ...base, boundJson: [['e', '"\\u0041"']] }))).toEqual(
      Array.from(buildAdFromValues({ ...base, bound: [['e', 'A']] })),
    );
    // whitespace around a token is accepted, as JSON text carries it
    expect(Array.from(buildAd({ ...base, boundJson: [['n', ' null ']] }))).toEqual(
      Array.from(buildAdFromValues({ ...base, bound: [['n', null]] })),
    );
    // §3.4 excludes a fraction, an exponent, negative zero and a larger integer; `JSON.parse` would
    // turn each into a value this builder used to accept
    for (const text of ['12e0', '1.2e1', '12.0', '-0', '1e0', '9007199254740992', '01', 'true', '{}', '[1]', '"a']) {
      expect(codeOf(() => buildAd({ ...base, boundJson: [['n', text]] })), text).toBe('bad_input');
    }
  });

  it('refuses an unpaired surrogate in a value, a name or a coordinate', () => {
    expect(codeOf(() => buildAdFromValues({ ...base, bound: [['n', '\uD800']] }))).toBe('bad_input');
    expect(codeOf(() => buildAdFromValues({ ...base, bound: [['\uD800', 'x']] }))).toBe('bad_input');
    expect(codeOf(() => buildAd({ ...base, row: 'm\uDFFF' }))).toBe('bad_input');
  });

  it('writes each bound value as serde_json would: escaped, with astral characters as UTF-8', () => {
    // lp("e") then lp("\"😀\""): the emoji is 4 UTF-8 bytes, not an escape
    const withEmoji = buildAdFromValues({ ...base, bound: [['e', '\u{1F600}']] });
    expect(Array.from(withEmoji.slice(-11))).toEqual([0, 1, 0x65, 0, 6, 0x22, 0xf0, 0x9f, 0x98, 0x80, 0x22]);
    // lp("q") then lp("\"a\\\"\\\\\"") for the value a, quote, backslash: 7 bytes
    const withQuotes = buildAdFromValues({ ...base, bound: [['q', 'a"\\']] });
    expect(Array.from(withQuotes.slice(-12))).toEqual([0, 1, 0x71, 0, 7, 0x22, 0x61, 0x5c, 0x22, 0x5c, 0x5c, 0x22]);
  });

  it('trims a bound value’s wire text in one pass, however long a whitespace run is (F2)', () => {
    // the old unanchored trailing-run trim retried the end-of-string assertion from every space of
    // a hostile run (minutes at this size), so this case is a hang without a linear trim. No
    // wall-clock assertion: finishing inside vitest's own timeout is the bound.
    const run = ' '.repeat(200_000);
    // the run makes the value itself past lp's 65 535 bytes, so the answer is too_long — the point is
    // that the answer arrives at all, and at once
    expect(codeOf(() => buildAd({ ...base, boundJson: [['n', `"a${run}b"`]] }))).toBe('too_long');
    // whitespace around a token, where the trim is the whole cost: trimmed to null, it builds
    expect(Array.from(buildAd({ ...base, boundJson: [['n', `${run}null${run}`]] }))).toEqual(
      Array.from(buildAdFromValues({ ...base, bound: [['n', null]] })),
    );
    // a run inside a value that still fits: the spaces are kept, and the text is the parsed value's
    const fits = ' '.repeat(60_000);
    expect(Array.from(buildAd({ ...base, boundJson: [['n', `"a${fits}b"`]] }))).toEqual(
      Array.from(buildAdFromValues({ ...base, bound: [['n', `a${fits}b`]] })),
    );
    // and a list, where the run sits inside its first element's text
    expect(codeOf(() => buildAd({ ...base, boundJson: [['n', `["a${run}b"]`]] }))).toBe('too_long');
  });

  it('refuses 65 536 bound values before building anything, and takes 65 535', () => {
    const many = Array.from({ length: 0xffff }, () => ['n', null] as [string, null]);
    expect(buildAdFromValues({ ...base, bound: many }).length).toBeGreaterThan(0xffff);
    expect(codeOf(() => buildAdFromValues({ ...base, bound: [...many, ['n', null]] }))).toBe('too_long');
    // the wire's tokens are counted the same way
    const tokens = Array.from({ length: 0xffff }, () => ['n', 'null'] as [string, string]);
    expect(buildAd({ ...base, boundJson: tokens }).length).toBeGreaterThan(0xffff);
    expect(codeOf(() => buildAd({ ...base, boundJson: [...tokens, ['n', 'null']] }))).toBe('too_long');
  });
});

async function workerKey(key: SealKey): Promise<SwHeldKey> {
  await (await openKeyring(indexedDbBackend(await claimGeneration()))).putKey({ kid: key.kid, key, role: 'test' });
  return (await readKey(key.kid))!.key;
}

describe('open: a padded plaintext that pad could not have produced', () => {
  // A `k` envelope we seal here with the module's own handle, so the padding itself can be wrong:
  // 1, 17 and 36 byte plaintexts, one that is all zeros, and one of marker-looking bytes.
  const ad = new Uint8Array(0);
  let held: SealKey;
  beforeAll(async () => {
    held = await importSecret(new Uint8Array(32).fill(0x11));
  });

  async function seal(padded: Uint8Array<ArrayBuffer>): Promise<Record<string, unknown>> {
    const ct = await aesSeal(held.seal, new Uint8Array(12).fill(0xa1), padded, ad);
    return { $s: 1, c: b64url(ct), k: held.kid, n: nonce };
  }

  it('opens exactly pad(null)', async () => {
    const plain = utf8('null');
    const padded = new Uint8Array(32);
    padded.set(plain);
    padded[plain.length] = 0x80;
    const envelope = await seal(padded);
    expect(await open(envelope, [await workerKey(held)], ad)).toBe(null);
  });

  it('refuses a leading BOM in the opened JSON bytes', async () => {
    const plain = utf8('\uFEFFnull');
    const padded = new Uint8Array(32);
    padded.set(plain);
    padded[plain.length] = 0x80;
    const envelope = await seal(padded);
    const workerHeld = await workerKey(held);
    expect(await codeOfAsync(() => open(envelope, [workerHeld], ad))).toBe('bad_input');
  });

  it('refuses a short, non-Padmé, over-padded or unterminated plaintext', async () => {
    const cases = [
      [0x80], // 1 byte: shorter than the smallest padded length
      [...new Array(16).fill(0), 0x80], // 17 bytes: not a padded size
      [...new Array(34).fill(0), 0x22, 0x22], // 36 bytes, no marker
      [...new Array(32).fill(0)], // 32 zeros: no marker at all
      [...new Array(32).fill(0x22)], // 32 marker-looking bytes
    ];
    const workerHeld = await workerKey(held);
    for (const bytes of cases) {
      const envelope = await seal(new Uint8Array(bytes));
      expect(await codeOfAsync(() => open(envelope, [workerHeld], ad))).toBe('bad_padding');
    }
  });
});

it('opens a w envelope using the keys and associated data present at call time', async () => {
  const a = await importSecret(new Uint8Array(32).fill(1));
  const b = await importSecret(new Uint8Array(32).fill(2));
  const ad = new Uint8Array([1, 2, 3]);
  const envelope = await sealMulti({
    content: new Uint8Array(32).fill(3),
    nonce: new Uint8Array(12).fill(4),
    ad,
    value: 'shared',
    audiences: [{ key: a, wrapNonce: new Uint8Array(12).fill(5) }, { key: b, wrapNonce: new Uint8Array(12).fill(6) }],
  });
  // the worker takes only issued key tuples (F2-A4), so the caller can only swap or drop entries
  const [first, second] = [await workerKey(a), await workerKey(b)];
  const keys = [first, second];
  const pending = open(envelope, keys, ad);
  keys[0] = second;
  keys[1] = first;
  keys.length = 0;
  ad.fill(0);
  await expect(pending).resolves.toBe('shared');
});

describe('a key the worker cannot use is refused before any crypto', () => {
  // The worker is given the keyring's stored halves. Anything else — a lookalike object, or a
  // page-side opaque handle whose key is not a property — is `bad_key`, never `open_failed` (a
  // TypeError from WebCrypto) or `bad_length` (a size it never had).
  const ad = new Uint8Array(0);
  const lookalike = {
    algorithm: { name: 'AES-GCM', length: 256 },
    extractable: false,
    usages: ['decrypt'],
  } as unknown as CryptoKey;

  it('refuses a lookalike key object and a page handle as bad_key', async () => {
    const key = await importSecret(new Uint8Array(32).fill(0x11));
    const envelope = await sealValue({ key, nonce: new Uint8Array(12).fill(0xa1), ad, value: 'x' });
    const record = await workerKey(key);
    expect(await open(envelope, [record], ad)).toBe('x');

    const forged: SwHeldKey = { ...record, seal: { purpose: 'seal', key: lookalike } };
    expect(await codeOfAsync(() => open(envelope, [forged], ad))).toBe('bad_key');

    // the page's own handle: opaque, so `key` is not a property of it
    const pageHandle = { ...record, seal: key.seal as unknown as SwHeldKey['seal'] };
    expect(await codeOfAsync(() => open(envelope, [pageHandle], ad))).toBe('bad_key');

    // openK is exported too: a missing key is `bad_key`, not a TypeError on `key.seal`
    expect(await codeOfAsync(() => openK(envelope, undefined as unknown as SwHeldKey, ad))).toBe('bad_key');

    // a key list that is not a list is the boundary's `bad_input`, as the page's `open` answers
    // (laneB F5); one that holds nothing is `no_key` — never a TypeError
    expect(await codeOfAsync(() => open(envelope, undefined as unknown as SwHeldKey[], ad))).toBe('bad_input');
    expect(await codeOfAsync(() => open(envelope, [undefined as unknown as SwHeldKey], ad))).toBe('no_key');
    const wEnvelope = await sealMulti({
      content: new Uint8Array(32).fill(0x66),
      nonce: new Uint8Array(12).fill(0xa1),
      ad,
      value: 'w',
      audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xb2) }],
    });
    expect(await codeOfAsync(() => openW(wEnvelope, undefined as unknown as SwHeldKey[], ad))).toBe('bad_input');
    expect(await codeOfAsync(() => openW(wEnvelope, [undefined as unknown as SwHeldKey], ad))).toBe('no_key');
    // and a wrap that is not bytes is `bad_input`, as the page's `unwrapWith` answers, never a
    // TypeError: a lookalike with Uint8Array's prototype is measured by its intrinsic length too
    expect(await codeOfAsync(() => unwrap(record, undefined as unknown as Bytes, 'env', 'key:x', ad))).toBe('bad_input');
    const fakeWrap = Object.create(Uint8Array.prototype, { length: { value: 60 } }) as Bytes;
    expect(await codeOfAsync(() => unwrap(record, fakeWrap, 'env', 'key:x', ad))).toBe('bad_input');
  });

  it('reads stored key slots in aesKey through WebIDL prototype getters, ignoring own shadowing properties', async () => {
    const key = await importSecret(new Uint8Array(32).fill(0x11));
    const envelope = await sealValue({ key, nonce: new Uint8Array(12).fill(0xa1), ad, value: 'x' });
    const record = await workerKey(key);
    let ownReads = 0;
    Object.defineProperty(record.seal.key, 'extractable', {
      get() {
        ownReads++;
        return true;
      },
      configurable: true,
    });
    Object.defineProperty(record.seal.key, 'algorithm', {
      get() {
        ownReads++;
        return { name: 'AES-GCM', length: 128 };
      },
      configurable: true,
    });
    expect(await open(envelope, [record], ad)).toBe('x');
    expect(ownReads).toBe(0);
  });
});

describe('openK opens only under the key the envelope names (B5)', () => {
  const ad = new Uint8Array(0);
  const nonce = new Uint8Array(12).fill(0xa1);

  it('answers no_key, as open, the page and core do, when the envelope names another key', async () => {
    const a = await importSecret(new Uint8Array(32).fill(0x11));
    const b = await importSecret(new Uint8Array(32).fill(0x22));
    const envelope = await sealValue({ key: b, nonce, ad, value: 'for b' });
    const heldB = await workerKey(b);
    expect(await openK(envelope, heldB, ad)).toBe('for b');
    // the same nonce, ciphertext and associated data, with only `k` changed to another key's id
    const relabelled = { ...envelope, k: a.kid };
    expect(await codeOfAsync(() => openK(relabelled, heldB, ad))).toBe('no_key');
    expect(await codeOfAsync(() => open(relabelled, [heldB], ad))).toBe('no_key');
    // the page's reader agrees
    await expect(openPage({ envelope: relabelled, keys: [b], ad })).rejects.toMatchObject({ code: 'no_key' });
  });
});

it('counts the worker’s own wrap lookups: one per named wrap (R10)', async () => {
  // R10: a wrap list of 64 ids against 8 held keys, through the worker's `openW`, counting the map
  // lookups the read makes. Restoring the per-wrap scan of the held list answers a different number
  // (none here: the scan uses no map), so this fails where an assertion on the result would not.
  const keys: SwHeldKey[] = [];
  for (let i = 0; i < 8; i += 1) keys.push(await workerKey(await importSecret(new Uint8Array(32).fill(0x31 + i))));
  const kids = new Set(keys.map((key) => key.kid));
  for (let i = 0; kids.size < 64; i += 1) kids.add(b64url(new Uint8Array(16).fill(0x60 + i)));
  const named = [...kids].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const envelope = {
    $s: 1,
    c: b64url(new Uint8Array(48).fill(0x33)),
    n: b64url(new Uint8Array(12).fill(0x44)),
    // every wrap is 60 bytes of filler: a held key is named, so the answer is "it did not open"
    w: named.map((kid) => [kid, b64url(new Uint8Array(60).fill(0x55))]),
  };
  const get = vi.spyOn(Map.prototype, 'get');
  let answer: unknown;
  let lookups: unknown[][] = [];
  try {
    answer = await openW(envelope, keys, new Uint8Array(0)).catch((e: unknown) => e);
    // read the calls before `mockRestore`, which resets them
    lookups = get.mock.calls.filter(([key]) => typeof key === 'string' && kids.has(key));
  } finally {
    get.mockRestore();
  }
  expect((answer as SwError).code).toBe('open_failed');
  // one lookup per named wrap, plus at most one more per held key further in; a per-wrap scan of the
  // held list is named × held (512 here)
  expect(lookups.length).toBeGreaterThanOrEqual(named.length);
  expect(lookups.length).toBeLessThanOrEqual(named.length + keys.length);
});

it('opens multiple audiences using the original key list and AD (F2 sweep)', async () => {
  const a = await importSecret(new Uint8Array(32).fill(0x11));
  const b = await importSecret(new Uint8Array(32).fill(0x22));
  const associatedData = new Uint8Array([1, 2, 3]);
  const envelope = await sealMulti({
    content: new Uint8Array(32).fill(0x66),
    nonce: new Uint8Array(12).fill(0xa1),
    ad: associatedData,
    value: 'w',
    audiences: [{ key: b, wrapNonce: new Uint8Array(12).fill(0xb2) }],
  });
  const keys = [await workerKey(a), await workerKey(b)];
  const pending = openW(envelope, keys, associatedData);
  keys.length = 0;
  associatedData.fill(0);
  await expect(pending).resolves.toBe('w');
});

it('refuses associated data or a context that is not bytes, as the page and core do (F3-A1, F3-O1)', async () => {
  // WebCrypto reads an absent `additionalData` as empty, so an envelope sealed with an empty AD
  // used to open with none at all; core requires the AD and refuses text that is not base64url.
  const key = await importSecret(new Uint8Array(32).fill(0x11));
  const empty = new Uint8Array(0);
  const envelope = await sealValue({ key, nonce: new Uint8Array(12).fill(0xa1), ad: empty, value: 'k' });
  const wEnvelope = await sealMulti({
    content: new Uint8Array(32).fill(0x66),
    nonce: new Uint8Array(12).fill(0xa1),
    ad: empty,
    value: 'w',
    audiences: [{ key, wrapNonce: new Uint8Array(12).fill(0xb2) }],
  });
  const held = await workerKey(key);
  expect(await open(envelope, [held], empty)).toBe('k');
  for (const bad of [undefined, new ArrayBuffer(0), 0, [0]] as unknown as Bytes[]) {
    expect(await codeOfAsync(() => open(envelope, [held], bad))).toBe('bad_input');
    expect(await codeOfAsync(() => openK(envelope, held, bad))).toBe('bad_input');
    expect(await codeOfAsync(() => open(wEnvelope, [held], bad))).toBe('bad_input');
    expect(await codeOfAsync(() => openW(wEnvelope, [held], bad))).toBe('bad_input');
    expect(await codeOfAsync(() => unwrap(held, new Uint8Array(60), 'env', 'key:x', bad))).toBe('bad_input');
    await expect(openPage({ envelope, keys: [key], ad: bad })).rejects.toMatchObject({ code: 'bad_input' });
  }
  // an AD whose buffer was detached is the worker's own `bad_input` (an SwError), not the page's
  // SealError from the shared copy helper (b2-f3 H3)
  const detached = new Uint8Array(4);
  structuredClone(detached.buffer, { transfer: [detached.buffer] });
  const error = await openW(wEnvelope, [held], detached).catch((e: unknown) => e);
  expect(error).toBeInstanceOf(SwError);
  expect((error as SwError).code).toBe('bad_input');
  // and on every other path (Hydrogen 3): openK and open with a `k` envelope answered open_failed
  // (WebCrypto's TypeError caught as a failed decrypt), unwrap's context threw a raw TypeError
  for (const run of [
    () => openK(envelope, held, detached),
    () => open(envelope, [held], detached),
    () => open(wEnvelope, [held], detached),
    () => unwrap(held, new Uint8Array(60), 'env', 'key:x', detached),
  ]) {
    const refused = await run().catch((e: unknown) => e);
    expect(refused).toBeInstanceOf(SwError);
    expect((refused as SwError).code).toBe('bad_input');
  }
});

it('refuses a non-string base64url argument and a missing AD input as bad_input (lbf4 H5)', async () => {
  const error = (run: () => unknown) => {
    try {
      run();
    } catch (e) {
      return e;
    }
    return undefined;
  };
  for (const input of [null, undefined, 5]) {
    const e = error(() => buildAd(input as never));
    expect(e).toBeInstanceOf(SwError);
    expect((e as SwError).code).toBe('bad_input');
  }
  const key = 'ERERERERERERERERERERERERERERERERERERERERERE';
  const held = await importSecret(new Uint8Array(32).fill(0x11));
  const envelope = await sealValue({ key: held, nonce: new Uint8Array(12).fill(0xa1), ad: new Uint8Array(0), value: 'x' });
  expect(await swFixtureApi.open(envelope, [key], '')).toBe('x');
  for (const ad of [123, null]) {
    expect(await codeOfAsync(() => swFixtureApi.open(envelope, [key], ad as never))).toBe('bad_input');
  }
});
