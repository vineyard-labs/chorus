// ENCRYPTION.md §4.10's boundary, as a test rather than a promise: in the module's production code
// no private key is ever exported, and no private key is imported extractable, so a held key cannot
// leave the device as bytes even if some path asked it to.
//
// The one exception is `raw.ts`, the vector adapter: a conformance vector carries a key as PKCS#8
// *and* as a JWK, and one vector (`ecies_unwrap_ok`) gives no public point, so the adapter reads the
// point out of an extractable import. Nothing in the app imports `raw.ts` — `fixtures.test.ts` and
// `file.test.ts` are the only files that do — so this test names it as the exception and fails if a
// second file ever joins it.

import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const dir = fileURLToPath(new URL('.', import.meta.url));
const PRODUCTION = readdirSync(dir)
  .filter((f) => f.endsWith('.ts') && !f.endsWith('.test.ts') && f !== 'raw.ts')
  .sort();

/** A private key being exported: its JWK (where `x`, `y` and `d` all sit) or its PKCS#8. */
const EXPORTS_PRIVATE = /exportKey\(\s*'(?:jwk|pkcs8)'/;
/** A PKCS#8 import with the extractable flag set to `true`. */
const IMPORTS_EXTRACTABLE = /importKey\(\s*'pkcs8'[^)]*,\s*true\b/;

describe('no production file exports a private key (§4.10)', () => {
  it('names exactly one exception, the vector adapter', () => {
    const offenders = readdirSync(dir)
      .filter((f) => f.endsWith('.ts') && !f.endsWith('.test.ts'))
      .filter((f) => EXPORTS_PRIVATE.test(readFileSync(dir + f, 'utf8')));
    expect(offenders).toEqual(['raw.ts']);
  });

  it('imports no private key extractable outside the adapter', () => {
    const offenders = PRODUCTION.filter((f) => IMPORTS_EXTRACTABLE.test(readFileSync(dir + f, 'utf8')));
    expect(offenders).toEqual([]);
  });

  it('covers the whole module, not an empty file list', () => {
    // a moved or renamed file must not make the two checks above pass over nothing
    expect(PRODUCTION).toContain('crypto.ts');
    expect(PRODUCTION).toContain('device.ts');
    expect(PRODUCTION).toContain('envelope.ts');
    expect(PRODUCTION.length).toBeGreaterThanOrEqual(10);
  });
});

/** An import that reaches the seal module's internals, with or without an explicit extension. */
const REACHES_INTERNALS = /['"][^'"]*\bseal\/(?:handles|raw)(?:\.(?:ts|js|mjs))?['"]/;

describe('the handle internals stay inside the module', () => {
  // §4.10: a handle's key is reachable only by this module's own code. `keyOf` (the key behind a
  // handle) and `adoptHandle`/`aesHandle` (the constructors) live in `handles.ts`, which the
  // keyring imports; `./index` — what the app sees — must not hand any of them out.
  const index = () => readFileSync(dir + 'index.ts', 'utf8');

  it('recognises an internal import with or without an extension', () => {
    for (const specifier of [
      '../lib/seal/handles',
      '../lib/seal/handles.ts',
      '../lib/seal/raw.js',
      '../../seal/raw',
      './seal/handles',
    ]) {
      expect(REACHES_INTERNALS.test(`import { x } from '${specifier}';`), specifier).toBe(true);
    }
    for (const specifier of [
      // `web/src/lib/handles.ts` is the app's own UI module: never a match
      './handles',
      './raw',
      '../lib/handles',
      '../lib/seal/index',
      '../lib/seal/sw',
      '../lib/seal/envelope',
    ]) {
      expect(REACHES_INTERNALS.test(`import { x } from '${specifier}';`), specifier).toBe(false);
    }
  });

  for (const internal of ['keyOf', 'adoptHandle', 'aesHandle', 'isAesKey', 'isHandleOf', 'eciesUnwrapRaw']) {
    it(`does not export ${internal} from the module interface`, () => {
      expect(index()).not.toMatch(new RegExp(`\\b${internal}\\b`));
    });
  }

  it('names no raw AES entry point any more (the raw helpers are gone)', () => {
    for (const file of PRODUCTION) {
      expect(readFileSync(dir + file, 'utf8'), file).not.toMatch(/aes(Seal|Open)Raw|importAesKey/);
    }
  });

  it('is imported by nothing outside the seal module', () => {
    // app code (screens, sync, http) sees `lib/seal/index.ts`; only the module's own files and its
    // tests may reach `handles.ts` or `raw.ts`. Nothing imports the seal module yet — this is the
    // rule the first caller will be held to, and it fails if one crosses the line.
    const src = fileURLToPath(new URL('../../', import.meta.url)); // web/src/
    const sealDir = resolve(dir);
    const offenders: string[] = [];
    const visited: string[] = [];
    let scanned = 0;
    const walk = (at: string): void => {
      visited.push(resolve(at));
      for (const entry of readdirSync(at, { withFileTypes: true })) {
        // one path library throughout: mixing a '/'-joined walk with a '\'-resolved skip never
        // matches on Windows, and the module's own files would be scanned after all
        const path = join(at, entry.name);
        if (entry.isDirectory()) {
          // the module itself may import its own files: the exact directory, not a name ending in it
          if (path === sealDir) continue;
          walk(path);
          continue;
        }
        if (!/\.(ts|svelte)$/.test(entry.name) || entry.name.endsWith('.test.ts')) continue;
        scanned++;
        if (REACHES_INTERNALS.test(readFileSync(path, 'utf8'))) offenders.push(path);
      }
    };
    walk(src);
    expect(offenders).toEqual([]);
    // a mis-pathed src would otherwise pass over an empty walk
    expect(scanned).toBeGreaterThan(0);
    // and the module directory really was skipped, whatever path separator the platform uses
    expect(visited).not.toContain(sealDir);
  });
});

/** A brand test on a `CryptoKey` by prototype: it passes a Proxy over a real key, and runs traps. */
const INSTANCEOF_CRYPTO_KEY = /instanceof\s+CryptoKey/;

describe('one answer to "is this a real CryptoKey" (laneB F7, Opus nit 2)', () => {
  // `boundary.ts`'s `isCryptoKey` asks WebIDL's `type` getter, which reads the object's own internal
  // slot: a real key answers, a Proxy over one throws, and no trap runs. `instanceof` asks the
  // Proxy's `getPrototypeOf` trap instead (and a global's prototype chain, so it differs across
  // realms): a Proxy over a real key passes it, and WebCrypto refuses it later with its own
  // TypeError. D-443 allows one answer, so every site asks `isCryptoKey`.
  it('no production file asks it with instanceof', () => {
    const files = readdirSync(dir).filter((f) => f.endsWith('.ts') && !f.endsWith('.test.ts'));
    // a moved or renamed boundary must not make the scan pass over nothing
    expect(files).toContain('boundary.ts');
    expect(readFileSync(dir + 'boundary.ts', 'utf8')).toMatch(/export function isCryptoKey/);
    const offenders = files.filter((f) => INSTANCEOF_CRYPTO_KEY.test(readFileSync(dir + f, 'utf8')));
    expect(offenders).toEqual([]);
  });
});
