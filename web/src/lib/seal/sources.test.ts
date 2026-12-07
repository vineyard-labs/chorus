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

/**
 * The calls that export a private key: any `exportKey` whose format is not the public `spki` or
 * `raw`. Parsed with `callArguments` like the import checks, so a comment or a space before `(` and
 * a format behind a variable are caught (Neon F9 nit 1).
 */
function exportKeyCalls(source: string): string[] {
  const offenders: string[] = [];
  for (const args of callArguments(stripCodeComments(source), 'exportKey')) {
    const format = literalString(args[0]);
    if (format === 'spki' || format === 'raw') continue;
    offenders.push(`exportKey(${args.join(', ')})`);
  }
  return offenders;
}

/**
 * The end of a string literal starting at `start`, or -1 when it never closes. A backslash escapes
 * the next character; a template's `${` is not followed (the seal module's calls hold none).
 */
function endOfString(source: string, start: number): number {
  const quote = source[start];
  for (let i = start + 1; i < source.length; i++) {
    if (source[i] === '\\') i++;
    else if (source[i] === quote) return i;
  }
  return -1;
}

/** The index of the `)` that closes the `(` at `open`; -1 when it never closes. */
function closingParen(source: string, open: number): number {
  let depth = 0;
  for (let i = open; i < source.length; i++) {
    const ch = source[i];
    if (ch === '"' || ch === "'" || ch === '`') {
      i = endOfString(source, i);
      if (i === -1) return -1;
      continue;
    }
    if (ch === '(') depth++;
    else if (ch === ')' && --depth === 0) return i;
  }
  return -1;
}

/** A call's argument texts, split at the commas that are not inside a nested call, string or array. */
function splitArguments(text: string): string[] {
  const args: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === '"' || ch === "'" || ch === '`') {
      i = endOfString(text, i);
      if (i === -1) return [text.trim()];
      continue;
    }
    if (ch === '(' || ch === '[' || ch === '{') depth++;
    else if (ch === ')' || ch === ']' || ch === '}') depth--;
    else if (ch === ',' && depth === 0) {
      args.push(text.slice(start, i).trim());
      start = i + 1;
    }
  }
  args.push(text.slice(start).trim());
  return args;
}

/**
 * Every call of `name(...)` in `source`, as argument lists. The parentheses are balanced, so an
 * argument that holds a call (`unb64(k)`, `{ name: 'ECDSA', namedCurve: 'P-256' }`) does not end
 * the call early — the gap `[^)]*` in the old pattern had, which let an extractable import pass.
 */
function callArguments(source: string, name: string): string[][] {
  const calls: string[][] = [];
  const at = new RegExp(`\\b${name}\\s*\\(`, 'g');
  for (let m = at.exec(source); m; m = at.exec(source)) {
    const open = m.index + m[0].length - 1;
    const close = closingParen(source, open);
    if (close === -1) continue;
    calls.push(splitArguments(source.slice(open + 1, close)));
    at.lastIndex = close;
  }
  return calls;
}

/** Strip line and block comments while respecting string and template literals. */
function stripCodeComments(source: string): string {
  let out = '';
  let i = 0;
  const templateDepths: number[] = [];
  let braceDepth = 0;
  while (i < source.length) {
    const ch = source[i];
    if (templateDepths.length > 0 && braceDepth === templateDepths[templateDepths.length - 1]) {
      out += ch;
      if (ch === '\\' && i + 1 < source.length) {
        out += source[i + 1];
        i += 2;
        continue;
      }
      if (ch === '`') {
        templateDepths.pop();
        i++;
        continue;
      }
      if (ch === '$' && source[i + 1] === '{') {
        out += '{';
        braceDepth++;
        i += 2;
        continue;
      }
      i++;
      continue;
    }
    if (ch === "'" || ch === '"') {
      const quote = ch;
      out += ch;
      i++;
      while (i < source.length) {
        const c = source[i];
        out += c;
        i++;
        if (c === '\\' && i < source.length) {
          out += source[i];
          i++;
        } else if (c === quote || c === '\n' || c === '\r') {
          break;
        }
      }
      continue;
    }
    if (ch === '`') {
      out += ch;
      templateDepths.push(braceDepth);
      i++;
      continue;
    }
    if (ch === '{') {
      braceDepth++;
      out += ch;
      i++;
      continue;
    }
    if (ch === '}') {
      if (braceDepth > 0) braceDepth--;
      out += ch;
      i++;
      continue;
    }
    if (ch === '/' && source[i + 1] === '/') {
      i += 2;
      while (i < source.length && source[i] !== '\n' && source[i] !== '\r') i++;
      out += ' ';
      continue;
    }
    if (ch === '/' && source[i + 1] === '*') {
      i += 2;
      while (i < source.length && !(source[i] === '*' && source[i + 1] === '/')) i++;
      if (i < source.length) i += 2;
      out += ' ';
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

/** A string literal's text without its quotes, or `undefined` for non-literals (e.g. a variable). */
function literalString(text: string | undefined): string | undefined {
  if (!text) return undefined;
  if (/^'(?:[^'\\]|\\.)*'$|^"(?:[^"\\]|\\.)*"$|^`(?:[^`\\$]|\\.|\$(?!\{))*`$/.test(text)) {
    return text.slice(1, -1);
  }
  return undefined;
}

function isPublicEcAlgorithm(arg: string | undefined): boolean {
  if (!arg) return false;
  const trimmed = arg.trim();
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return false;
  return /(?:^|[{,\s])name\s*:\s*['"`](?:ECDH|ECDSA)['"`]/.test(trimmed);
}

/**
 * The calls that could make a key extractable (§4.10): any `importKey` whose extractable
 * argument is not literal `false` unless `format === 'spki'` or (`format === 'raw'` for public
 * `ECDH`/`ECDSA` with empty usages `[]`), or any `generateKey` whose extractable argument is not
 * literal `false`. Comments are stripped first so inline comments cannot break quote parity.
 */
function extractablePrivateCalls(source: string): string[] {
  const clean = stripCodeComments(source);
  const offenders: string[] = [];
  for (const args of callArguments(clean, 'importKey')) {
    if (args[3] === 'false') continue;
    const format = literalString(args[0]);
    if (format === 'spki') continue;
    if (format === 'raw' && isPublicEcAlgorithm(args[2]) && /^\[\s*\]$/.test(args[4] ?? '')) continue;
    offenders.push(`importKey(${args.join(', ')})`);
  }
  for (const args of callArguments(clean, 'generateKey')) {
    if (args[1] !== 'false') offenders.push(`generateKey(${args.join(', ')})`);
  }
  return offenders;
}

/**
 * Every production source under `web/src/` (`.ts` and `.svelte`), excluding tests (`*.test.ts`),
 * ambient declarations (`*.d.ts`), generated wasm bindings (`web/src/lib/core/pkg`), and the
 * test-only vector adapter (`web/src/lib/seal/raw.ts`, unless `includeRaw` is set).
 */
function productionSources(options: { includeRaw?: boolean } = {}): { path: string; source: string }[] {
  const src = fileURLToPath(new URL('../../', import.meta.url)); // web/src/
  const pkgDir = resolve(dir, '../core/pkg');
  const rawFile = resolve(dir, 'raw.ts');
  const files: { path: string; source: string }[] = [];
  const walk = (at: string): void => {
    for (const entry of readdirSync(at, { withFileTypes: true })) {
      const path = join(at, entry.name);
      const resolved = resolve(path);
      if (entry.isDirectory()) {
        if (resolved === pkgDir) continue;
        walk(path);
      } else if (
        /\.(ts|svelte)$/.test(entry.name) &&
        !entry.name.endsWith('.test.ts') &&
        !entry.name.endsWith('.d.ts') &&
        (options.includeRaw || resolved !== rawFile)
      ) {
        files.push({ path, source: readFileSync(path, 'utf8') });
      }
    }
  };
  walk(src);
  return files;
}

describe('no production file exports a private key (§4.10)', () => {
  it('names exactly one exception, the vector adapter', () => {
    const offenders = productionSources({ includeRaw: true })
      .filter((f) => exportKeyCalls(f.source).length > 0)
      .map((f) => resolve(f.path));
    expect(offenders).toEqual([resolve(dir, 'raw.ts')]);
  });

  it('imports no private key extractable outside the adapter', () => {
    const offenders = productionSources()
      .flatMap((f) => extractablePrivateCalls(f.source).map((call) => `${f.path}: ${call}`));
    expect(offenders).toEqual([]);
  });

  it('catches extractable private imports with nested expressions, double quotes, and extractable generateKey', () => {
    // the old `[^)]*` pattern stopped at the `)` in `unb64(...)` and never saw the `true`
    for (const source of [
      `crypto.subtle.importKey('pkcs8', unb64(k), { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign'])`,
      `crypto.subtle.importKey("pkcs8", k, alg, true, ['deriveBits'])`,
      'crypto.subtle.importKey(`jwk`, k, alg, true, [])',
      `crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits'])`,
    ]) {
      expect(extractablePrivateCalls(source).length, source).toBeGreaterThan(0);
    }
    // the same quote styles for a private export, and the two the old regex missed: a comment
    // between the name and `(`, and a format the call reads from a variable
    for (const source of [
      'exportKey("jwk", key)',
      "exportKey('pkcs8', key)",
      'exportKey(`jwk`, key)',
      "exportKey(/* §4.10 */ 'pkcs8', key)",
      "crypto.subtle.exportKey /* comment */ ('pkcs8', key)",
      'crypto.subtle.exportKey(fmt, key)',
      'crypto.subtle.exportKey(\n  // §4.10\n  fmt,\n  key\n)',
    ]) {
      expect(exportKeyCalls(source).length, source).toBeGreaterThan(0);
    }
    // and neither guard flags a public export or a non-extractable private import
    for (const source of [
      "crypto.subtle.exportKey('spki', key)",
      "crypto.subtle.exportKey(`raw`, point)",
      "crypto.subtle.exportKey /* comment */ ('spki', key)",
    ]) {
      expect(exportKeyCalls(source), source).toEqual([]);
    }
    // and neither guard flags a public import or a non-extractable private one
    expect(extractablePrivateCalls(`crypto.subtle.importKey('pkcs8', k, alg, false, ['sign'])`)).toEqual([]);
    expect(extractablePrivateCalls(`crypto.subtle.importKey("spki", k, alg, true, ['verify'])`)).toEqual([]);
    expect(extractablePrivateCalls(`crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, [])`)).toEqual([]);
  });

  it('catches extractable raw symmetric imports, variable formats, and commented importKey calls', () => {
    for (const source of [
      `crypto.subtle.importKey('raw', raw, 'AES-GCM', true, ['encrypt', 'decrypt'])`,
      `crypto.subtle.importKey('raw', raw, { name: 'HMAC', hash: 'SHA-256' }, true, ['sign'])`,
      `crypto.subtle.importKey(fmt, k, alg, true, ['sign'])`,
      `crypto.subtle.importKey(spki, k, alg, true, ['verify'])`,
      `crypto.subtle.importKey(\n  // the device's key\n  'pkcs8', k, alg, true, ['sign']\n)`,
      `crypto.subtle.importKey(/* §4.10 */ 'pkcs8', k, alg, true, ['sign'])`,
      `crypto.subtle.importKey('raw', point, { name: 'ECDH', namedCurve: 'P-256' }, true, usages)`,
    ]) {
      expect(extractablePrivateCalls(source).length, source).toBeGreaterThan(0);
    }
    expect(
      extractablePrivateCalls(`crypto.subtle.importKey('raw', point, { name: 'ECDH', namedCurve: 'P-256' }, true, [])`),
    ).toEqual([]);
  });

  it('covers the whole module, not an empty file list', () => {
    // a moved or renamed file must not make the two checks above pass over nothing
    const all = productionSources();
    expect(all.some((f) => f.path.endsWith(join('seal', 'crypto.ts')))).toBe(true);
    expect(all.some((f) => f.path.endsWith(join('seal', 'device.ts')))).toBe(true);
    expect(all.some((f) => f.path.endsWith(join('seal', 'envelope.ts')))).toBe(true);
    expect(all.filter((f) => f.path.includes(join('lib', 'seal'))).length).toBeGreaterThanOrEqual(10);
    expect(all.some((f) => f.path.endsWith(join('sync', 'device.ts')))).toBe(true);
    // recursive web/src walk excludes tests, ambient declarations, generated wasm bindings, and raw.ts (r7 finding 6)
    expect(all.some((f) => f.path.endsWith('.test.ts'))).toBe(false);
    expect(all.some((f) => f.path.endsWith('.d.ts'))).toBe(false);
    expect(all.some((f) => resolve(f.path).startsWith(resolve(dir, '../core/pkg')))).toBe(false);
    expect(all.some((f) => resolve(f.path) === resolve(dir, 'raw.ts'))).toBe(false);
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
    for (const file of productionSources()) {
      expect(file.source, file.path).not.toMatch(/aes(Seal|Open)Raw|importAesKey/);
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
const INSTANCEOF_CRYPTO_KEY =
  /\binstanceof\s+(?:(?:globalThis|self|window)\.)?CryptoKey\b|CryptoKey\.prototype\.isPrototypeOf\b/;

describe('one answer to "is this a real CryptoKey" (laneB F7, Opus nit 2)', () => {
  // `boundary.ts`'s `isCryptoKey` asks WebIDL's `type` getter, which reads the object's own internal
  // slot: a real key answers, a Proxy over one throws, and no trap runs. `instanceof` asks the
  // Proxy's `getPrototypeOf` trap instead (and a global's prototype chain, so it differs across
  // realms): a Proxy over a real key passes it, and WebCrypto refuses it later with its own
  // TypeError. D-443 allows one answer, so every site asks `isCryptoKey`.
  it('catches globalThis/self/window and isPrototypeOf', () => {
    for (const source of [
      'k instanceof CryptoKey',
      'k instanceof globalThis.CryptoKey',
      'k instanceof self.CryptoKey',
      'k instanceof window.CryptoKey',
      'CryptoKey.prototype.isPrototypeOf(k)',
    ]) {
      expect(INSTANCEOF_CRYPTO_KEY.test(source), source).toBe(true);
    }
    for (const source of ['k instanceof Uint8Array', 'aKey instanceof CryptoKeyPair', 'window.CryptoKey']) {
      expect(INSTANCEOF_CRYPTO_KEY.test(source), source).toBe(false);
    }
  });

  it('no production file under web/src asks it with instanceof', () => {
    const files = productionSources();
    // a moved or renamed boundary must not make the scan pass over nothing
    const boundary = files.find((f) => f.path.endsWith(join('seal', 'boundary.ts')));
    expect(boundary?.source).toMatch(/export function isCryptoKey/);
    expect(files.length).toBeGreaterThan(10);
    // the one file allowed to name the class is the boundary that defines the answer
    const allowed = new Set([resolve(dir, 'boundary.ts')]);
    const offenders = files
      .filter((f) => !allowed.has(resolve(f.path)) && INSTANCEOF_CRYPTO_KEY.test(f.source))
      .map((f) => f.path);
    expect(offenders).toEqual([]);
  });
});

/**
 * Inspecting a `CryptoKey`'s internal slots directly (`.extractable`, `.usages`, `.algorithm`,
 * `key.type`, or `CryptoKey.prototype`) outside `boundary.ts` violates D-443 and reads own
 * shadowing properties instead of WebIDL prototype getters.
 */
const CRYPTO_KEY_SLOTS =
  /\bCryptoKey\.prototype\b|(?:\.|\?\.)(?:extractable|usages|algorithm)\b|\.type\s*[!=]==?\s*['"`](?:private|public|secret)['"`]|['"`](?:private|public|secret)['"`]\s*[!=]==?\s*[a-zA-Z0-9_$.?]+\.type\b|\b[a-zA-Z0-9_$]*[Kk]ey\??\.type\b/;

describe("one answer to \"is this a real CryptoKey's shape\" (D-443)", () => {  it('catches direct CryptoKey slot reads and ignores unrelated .type reads', () => {
    for (const source of [
      'if (key.extractable) throw err;',
      'if (value?.usages.includes("sign")) {}',
      'const alg = k.algorithm;',
      'if (k.type !== "private") {}',
      'if (value.type === "secret") {}',
      'Object.getOwnPropertyDescriptor(CryptoKey.prototype, "extractable")',
    ]) {
      expect(CRYPTO_KEY_SLOTS.test(source), source).toBe(true);
    }
    for (const source of [
      'if (file.type.startsWith("image/")) {}',
      'if (entity.type === "mention") {}',
      'if (who.type !== "member") {}',
    ]) {
      expect(CRYPTO_KEY_SLOTS.test(source), source).toBe(false);
    }
  });

  it('no production file under web/src outside boundary.ts inspects CryptoKey slots', () => {
    const files = productionSources();
    const boundary = files.find((f) => f.path.endsWith(join('seal', 'boundary.ts')));
    expect(boundary?.source).toMatch(/export function checkKeyShape/);
    expect(files.length).toBeGreaterThan(10);
    const allowed = new Set([resolve(dir, 'boundary.ts')]);
    const offenders = files
      .filter((f) => !allowed.has(resolve(f.path)) && CRYPTO_KEY_SLOTS.test(stripCodeComments(f.source)))
      .map((f) => f.path);
    expect(offenders).toEqual([]);
  });
});

/**
 * A second copy of §3.6's sealed file-key rule: page code that names one of the sealed file-key
 * paths (`file_key`, `avatar_key`, `banner_key`) in order to judge the value at it. Core answers
 * "may this value stand at this path" (`api::seal_op_value_problem`, reached through
 * `layout.sealOpValueProblemJson`), so the page never needs those names — and naming one is how an
 * equivalent rule gets written again (laneB E1 fix-r2 F6, fix-r3 R10, D-443).
 */
const FILE_KEY_PATH = /['"`](?:file_key|avatar_key|banner_key)['"`]/g;

/**
 * The same rule reached through a member name: a card carries its avatar key *inside* its own value
 * (§4.5), so a validator read `(value as Record<string, unknown>).avatar_key` and judged its decoded
 * length — which the quoted-path pattern cannot see. The value is the member read itself
 * (`card.avatar_key`, `value?.avatar_key`, `node["avatar_key"]`) or a name it was bound to first: a
 * destructuring with or without a rename (`const { avatar_key: avatar } = card`) or an assignment
 * from the read. A name bound one level inside another destructuring (`const { card: { avatar_key } }
 * = op`) is followed too, and so is a name assigned from an expression that uses one of these
 * (`const bytes = unb64(avatar_key)`), a few steps deep. Naming the value is not the rule by itself,
 * so the scan flags it only where it is judged — decoded, its length read, or compared with the 32
 * bytes a file key decodes to. An ordinary read forwarded elsewhere stays page code (laneB E1 fix-r4
 * F8, fix-r5 F7, r5 review nit 6).
 *
 * Every pattern is bounded (`{0,300}` windows; the one nested group's alternatives start with
 * different characters, so it cannot backtrack) because this runs over every production source, the
 * generated ones included.
 */
const FILE_KEY_MEMBER =
  /\b([A-Za-z0-9_$]+)\s*(?:\?\.|\.)\s*(file_key|avatar_key|banner_key)\b|\b([A-Za-z0-9_$]+)\s*\[\s*['"`](file_key|avatar_key|banner_key)['"`]\s*\]/g;
/** A destructuring's `{…}`, one nested `{…}` included: the names it binds. */
const FILE_KEY_DESTRUCTURE = /(?:const|let|var)\s*\{((?:[^{}\n]|\{[^{}\n]{0,300}\}){0,300})\}\s*=/g;
/** A name a value is assigned to, and the value's own text. */
const FILE_KEY_ASSIGNED = /(?:const|let|var)\s+([A-Za-z0-9_$]+)\s*=\s*([^;\n]{0,300})/g;
/** A member read of a file-key name, inside a destructuring's braces or an assignment's value. */
const FILE_KEY_READ = /(?:\?\.|\.)\s*(?:file_key|avatar_key|banner_key)\b|\[\s*['"`](?:file_key|avatar_key|banner_key)['"`]\s*\]/;
/** One name a destructuring binds: the file-key name, or the local one it is renamed to. */
const FILE_KEY_BOUND = /\b(file_key|avatar_key|banner_key)\b\s*(?::\s*([A-Za-z0-9_$]+))?/g;
/** What judging a value at a sealed path looks like: the length the card rule compared with 32. */
const JUDGED_TAIL = '[^;\\n]{0,24}(?:\\.length|(?:!==|===|!=|==)\\s*32)\\b';

const escapeRegex = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** The sealed file-key path strings, member reads and judged aliases a source names in its code. */
function fileKeyRuleCopies(source: string): string[] {
  const code = stripCodeComments(source);
  const found: string[] = [];
  for (const match of code.matchAll(FILE_KEY_PATH)) {
    // a quoted name inside an index (`card["avatar_key"]`) is a member read, judged by the rule
    // below; only a quoted path standing on its own names the sealed path
    let before = match.index - 1;
    while (before >= 0 && /\s/.test(code[before])) before--;
    if (code[before] !== '[') found.push(match[0]);
  }
  // the values that hold what a file-key member read: the member expression itself, and any name it
  // is bound to
  const values = new Set<string>();
  for (const match of code.matchAll(FILE_KEY_MEMBER)) {
    const expression = match[1] ? `${match[1]}.${match[2]}` : `${match[3]}["${match[4]}"]`;
    values.add(expression.replace(/\s+/g, ''));
  }
  for (const match of code.matchAll(FILE_KEY_DESTRUCTURE)) {
    for (const name of match[1].matchAll(FILE_KEY_BOUND)) values.add(name[2] ?? name[1]);
  }
  const assigned = [...code.matchAll(FILE_KEY_ASSIGNED)];
  for (const match of assigned) {
    if (FILE_KEY_READ.test(match[2])) values.add(match[1]);
  }
  // a name assigned from an expression that uses one of these (`const bytes = unb64(avatar_key)`)
  // holds the value too: followed a few steps, so a decode into a new name is judged where it is
  // judged (r5 review nit 6)
  for (let step = 0; step < 3; step++) {
    const before = values.size;
    for (const match of assigned) {
      if (values.has(match[1])) continue;
      const uses = [...values].some((value) =>
        new RegExp(`(?<![A-Za-z0-9_$.])${escapeRegex(value)}(?![A-Za-z0-9_$])`).test(match[2]),
      );
      if (uses) values.add(match[1]);
    }
    if (values.size === before) break;
  }
  for (const value of values) {
    // the rule is the decoded length compared with the key's size, however the value is spelled; a
    // bare read, a decode to use the key or a forward to another caller is not the rule again
    const notAName = '(?![A-Za-z0-9_$])';
    if (new RegExp(`\\b${escapeRegex(value)}${notAName}${JUDGED_TAIL}`).test(code)) found.push(value);
  }
  return found;
}

describe('one answer to "may this value stand at this sealed path" (D-443, R10)', () => {
  it('catches a copied file-key rule and leaves path-free code alone', () => {
    for (const source of [
      "if (path === 'file_key' && value.length !== 43) throw bad;",
      'const KEY_PATHS = ["avatar_key", "banner_key"];',
      'if (node.path === `file_key`) {}',
      'const wrong = path !== "banner_key" && value.length !== 43;',
      // the former card branch: the rule reached through the card's own member, not a path string
      'const avatar = (value as Record<string, unknown>).avatar_key;\n' +
        'if (avatar !== undefined && unb64(avatar as string).length !== 32) throw bad;',
      'if (card.avatar_key !== undefined && unb64(card.avatar_key).length !== 32) throw bad;',
      'if (node["avatar_key"] !== undefined && unb64(node["avatar_key"]).length !== 32) throw bad;',
    ]) {
      expect(fileKeyRuleCopies(source), source).not.toEqual([]);
    }
    for (const source of [
      'interface FileSealInput { file_key: string; }',
      'const key = unb64(file_key); key32(key);',
      '// a sealed file_key is b64(F) for 32 bytes, and core judges it',
      'const problem = await sealOpValueProblemJson(slot.path, value);',
      'const ok = path === otherPath;',
      // ordinary member reads are not the card's avatar key
      'const name = card.name; const color = card.color;',
      'if (value.length !== 32) throw bad;',
      'const { name, color } = card as Record<string, unknown>;',
      // an ordinary read of the card's own member, forwarded: naming the value is not the rule
      'const avatar = (value as Record<string, unknown>).avatar_key as string;\nrender(avatar);',
      'const avatar = card?.avatar_key ?? null;\nreturn avatar;',
      'const avatar = card["avatar_key"] as string;\nrender(avatar);',
      'if (card.avatar_key === undefined) return;',
      'const { avatar_key } = card;\nrender(avatar_key);',
    ]) {
      expect(fileKeyRuleCopies(source), source).toEqual([]);
    }
  });

  it('catches the rule through a destructured alias, whatever the local name is', () => {
    // the card branch's validator with the member destructured instead of read twice: the name the
    // check runs on (`avatar`) is what the scan must follow (laneB E1 fix-r5 F7)
    expect(
      fileKeyRuleCopies(
        'const { avatar_key: avatar } = card;\n' +
          'if (avatar !== undefined && unb64(avatar as string).length !== 32) throw bad;',
      ),
    ).not.toEqual([]);
    // the name kept, and a computed member under a name of its own
    expect(fileKeyRuleCopies('const { avatar_key } = card;\nif (unb64(avatar_key).length !== 32) throw bad;')).not.toEqual(
      [],
    );
    expect(
      fileKeyRuleCopies('const { banner_key: banner } = value as never;\nif (banner.length !== 86) throw bad;'),
    ).not.toEqual([]);
    // a forwarded alias is not the rule, however it is spelled
    expect(fileKeyRuleCopies('const { avatar_key: avatar } = card;\nrender(avatar);')).toEqual([]);
  });

  it('follows a decode into a new name, and a nested destructuring (laneB E1 r5 review nit 6)', () => {
    for (const source of [
      // decoded into a name of its own, then the length judged there
      'const { avatar_key } = card;\nconst bytes = unb64(avatar_key);\nif (bytes.length !== 32) throw bad;',
      'const avatar = card.avatar_key;\nconst raw = unb64(avatar as string);\nif (raw.length !== 32) throw bad;',
      // the member destructured from inside another, kept or renamed
      'const { card: { avatar_key } } = op;\nif (unb64(avatar_key).length !== 32) throw bad;',
      'const { card: { avatar_key: avatar } } = op;\nconst raw = unb64(avatar);\nif (raw.length !== 32) throw bad;',
    ]) {
      expect(fileKeyRuleCopies(source), source).not.toEqual([]);
    }
    for (const source of [
      // the same names forwarded, or decoded to be used: not the rule
      'const { avatar_key } = card;\nconst bytes = unb64(avatar_key);\nuse(bytes);',
      'const { card: { avatar_key } } = op;\nrender(avatar_key);',
      'const { card: { name } } = op;\nif (name.length !== 32) throw bad;',
    ]) {
      expect(fileKeyRuleCopies(source), source).toEqual([]);
    }
  });

  it('no production file under web/src names a sealed file-key path', () => {
    const files = productionSources();
    expect(files.length).toBeGreaterThan(10);
    const offenders = files
      .filter((f) => fileKeyRuleCopies(f.source).length > 0)
      .map((f) => `${f.path}: ${fileKeyRuleCopies(f.source).join(', ')}`);
    expect(offenders).toEqual([]);
  });

  it('asks core instead, from the one place that judges a value', () => {
    const layout = readFileSync(dir + 'layout.ts', 'utf8');
    expect(layout).toMatch(/export async function sealOpValueProblemJson/);
    // the page's whole-op opener is the only caller, and it asks core rather than re-deriving
    const op = readFileSync(dir + 'op.ts', 'utf8');
    expect(op).toMatch(/sealOpValueProblemJson\(/);
  });
});
