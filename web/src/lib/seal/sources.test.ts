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
