// Every vector in `fixtures/crypto/` through the web implementation (E1b).
//
// The folder is read at test time — the file list is never written down, so a vector added by the
// Rust side is a case here on the next run. Each `fn` maps explicitly to the implementation that
// runs it: a wasm layout export, the WebCrypto module, or the service worker's own code. A `fn`
// with no entry fails; at the end the number of cases run must equal the number of files found,
// so a silently skipped file is a failure too.
//
// Two deviations, both in the table with their reason: `seal_sign` (WebCrypto's ECDSA is
// randomised, so its bytes are checked by verifying them) and `seal_keypair` (WebCrypto has no
// "key from a scalar", so the vector's JWK is imported and exported instead).

import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { beforeAll, describe, expect, it } from 'vitest';
import { loadCore } from '../core';
import { b64, unb64, utf8 } from './bytes';
import { isSealCode, SealError } from './errors';
import * as seal from './index';
import { decodeRecoveryCode, recoveryCode } from './recovery-code';
import * as raw from './raw';
import { SwError, swFixtureApi } from './sw';

interface Fixture {
  description: string;
  fn: string;
  args: unknown[];
  expect: unknown;
}

const dir = fileURLToPath(new URL('../../../../fixtures/crypto/', import.meta.url));
const files = readdirSync(dir)
  .filter((f) => f.endsWith('.json'))
  .sort();

const obj = (fixture: Fixture): Record<string, unknown> => JSON.parse(String(fixture.args[0])) as Record<string, unknown>;

beforeAll(async () => {
  await loadCore(readFileSync(fileURLToPath(new URL('../core/pkg/chorus_wasm_bg.wasm', import.meta.url))));
});

type Impl = 'wasm' | 'webcrypto';

interface Entry {
  impl: Impl;
  run: (fixture: Fixture) => Promise<unknown> | unknown;
}

const table: Record<string, Entry> = {
  // Layouts: the wasm exports of chorus_core::api, re-exported through ./layout.
  seal_padded_len: { impl: 'wasm', run: (f) => seal.sealPaddedLen(f.args[0] as number) },
  seal_is_padded_len: { impl: 'wasm', run: (f) => seal.sealIsPaddedLen(f.args[0] as number) },
  seal_pad: { impl: 'wasm', run: (f) => seal.sealPad(f.args[0] as string) },
  seal_unpad: { impl: 'wasm', run: (f) => seal.sealUnpad(f.args[0] as string) },
  seal_ad: { impl: 'wasm', run: (f) => seal.sealAd(obj(f) as unknown as seal.SealAdInput) },
  seal_envelope_check: { impl: 'wasm', run: (f) => seal.sealEnvelopeCheck(JSON.parse(String(f.args[0]))) },
  seal_wrap_ad: {
    impl: 'wasm',
    run: (f) => seal.sealWrapAd(f.args[0] as string, f.args[1] as string, f.args[2] as string),
  },
  seal_mac_statement: {
    impl: 'wasm',
    run: (f) => seal.sealMacStatement(f.args[0] as string, f.args[1] as string, f.args[2] as string),
  },
  seal_sig_statement: {
    impl: 'wasm',
    run: (f) => seal.sealSigStatement(f.args[0] as string, f.args[1] as string, f.args[2] as number, f.args[3] as string),
  },
  seal_kid_public: { impl: 'wasm', run: (f) => seal.sealKidPublic(f.args[0] as string) },
  // the word list loads only with the setup/recovery screen (§4.9, D-342), so these two run the
  // lazy web module rather than wasm: `index.ts` does not export them, by design
  seal_recovery_code: { impl: 'webcrypto', run: (f) => recoveryCode(unb64(f.args[0] as string)) },
  seal_recovery_code_decode: {
    impl: 'webcrypto',
    run: async (f) => b64(await decodeRecoveryCode(f.args[0] as string)),
  },
  seal_shamir_split: {
    impl: 'wasm',
    run: (f) =>
      seal.sealShamirSplit(f.args[0] as string, f.args[1] as number, f.args[2] as number, f.args[3] as string),
  },
  seal_shamir_combine: { impl: 'wasm', run: (f) => seal.sealShamirCombine(JSON.parse(String(f.args[0])) as string[]) },
  seal_file_plan: { impl: 'wasm', run: (f) => seal.sealFilePlan(f.args[0] as number, f.args[1] as string) },
  // §2.1's classes, §2.2's classification and §3.3's coordinates and bound values: layouts too.
  seal_classes: { impl: 'wasm', run: (f) => seal.sealClasses(f.args[0] as string) },
  seal_classify: {
    impl: 'wasm',
    run: (f) => seal.sealClassify(JSON.parse(String(f.args[0])) as seal.SealOpInput),
  },
  seal_coordinates: {
    impl: 'wasm',
    run: (f) => seal.sealCoordinates(JSON.parse(String(f.args[0])) as seal.SealOpInput, f.args[1] as string),
  },
  seal_bound: {
    impl: 'wasm',
    run: (f) =>
      seal.sealBound(
        JSON.parse(String(f.args[0])) as seal.SealOpInput,
        f.args[1] as string,
        String(f.args[2]) === '' ? null : (JSON.parse(String(f.args[2])) as seal.SealCreatedOp),
      ),
  },

  // Ciphers: ./index on WebCrypto. `seal_file_seal`/`seal_file_open` use the plan in ./file (the
  // chunk offsets a blob already in memory needs) and the same AES-GCM and padding as the rest.
  seal_hkdf: { impl: 'webcrypto', run: (f) => raw.hkdfLabel(f.args[0] as string, f.args[1] as string) },
  seal_kid: { impl: 'webcrypto', run: (f) => raw.kid(f.args[0] as string) },
  // Native-only parts: see runKeypair's note. The check imports the vector's JWK instead.
  seal_keypair: { impl: 'webcrypto', run: (f) => runKeypair(f) },
  seal_seal: { impl: 'webcrypto', run: (f) => raw.seal(obj(f) as unknown as raw.SealInput) },
  seal_seal_multi: { impl: 'webcrypto', run: (f) => raw.sealMulti(obj(f) as unknown as raw.SealMultiInput) },
  seal_open: { impl: 'webcrypto', run: (f) => raw.open(obj(f) as unknown as raw.OpenInput) },
  seal_wrap: { impl: 'webcrypto', run: (f) => raw.wrap(obj(f) as unknown as raw.WrapInput) },
  seal_unwrap: { impl: 'webcrypto', run: (f) => raw.unwrap(obj(f) as unknown as raw.UnwrapInput) },
  seal_ecies_wrap: { impl: 'webcrypto', run: (f) => raw.eciesWrap(obj(f) as unknown as raw.EciesWrapInput) },
  seal_ecies_unwrap: {
    impl: 'webcrypto',
    run: (f) => runEciesUnwrap(f),
  },
  seal_mac: { impl: 'webcrypto', run: (f) => raw.mac(f.args[0] as string, f.args[1] as string) },
  seal_mac_verify: {
    impl: 'webcrypto',
    run: (f) => raw.macVerify(f.args[0] as string, f.args[1] as string, f.args[2] as string),
  },
  // WebCrypto's ECDSA is randomised, so the bytes differ from core's RFC 6979 signature; the check
  // verifies the vector's signature with this module's verify, then signs and verifies its own.
  seal_sign: { impl: 'webcrypto', run: (f) => runSign(f) },
  seal_verify: {
    impl: 'webcrypto',
    run: (f) => raw.verify(f.args[0] as string, f.args[1] as string, f.args[2] as string),
  },
  seal_file_seal: { impl: 'webcrypto', run: (f) => raw.fileSeal(obj(f) as unknown as raw.FileSealInput) },
  seal_file_open: { impl: 'webcrypto', run: (f) => raw.fileOpen(obj(f) as unknown as raw.FileOpenInput) },

  // Stage 1's records (§4.1, §4.2, §4.8, §4.9): ./stage1 on WebCrypto. The statements are the same
  // bytes core builds; the MACs, tags and signatures are WebCrypto's here and p256's there.
  seal_root_fields: { impl: 'wasm', run: (f) => seal.sealRootFields(JSON.parse(String(f.args[0]))) },
  seal_root_mac: { impl: 'webcrypto', run: (f) => seal.sealRootMac(rootArgs(f) as never) },
  seal_root_mac_check: { impl: 'webcrypto', run: (f) => seal.sealRootMacCheck(rootArgs(f) as never) },
  seal_root_sig: { impl: 'webcrypto', run: (f) => runRootSig(f) },
  seal_root_sig_check: { impl: 'webcrypto', run: (f) => seal.sealRootSigCheck(rootArgs(f) as never) },
  seal_device_mac: { impl: 'webcrypto', run: (f) => seal.sealDeviceMac(obj(f) as never) },
  seal_device_mac_check: { impl: 'webcrypto', run: (f) => seal.sealDeviceMacCheck(obj(f) as never) },
  seal_linked_statement: { impl: 'wasm', run: (f) => seal.sealLinkedStatement(obj(f) as never) },
  seal_linked: { impl: 'webcrypto', run: (f) => seal.sealLinked(obj(f) as never) },
  seal_linked_check: { impl: 'webcrypto', run: (f) => seal.sealLinkedCheck(obj(f) as never) },
  seal_seal_sig_input: { impl: 'wasm', run: (f) => seal.sealSealSigInput(obj(f) as never) },
  seal_seal_sig: { impl: 'webcrypto', run: (f) => runSealSig(f) },
  seal_seal_sig_check: { impl: 'webcrypto', run: (f) => seal.sealSealSigCheck(obj(f) as never) },
  seal_token_mac: { impl: 'webcrypto', run: (f) => seal.sealTokenMac(obj(f) as never) },
  seal_token_mac_check: { impl: 'webcrypto', run: (f) => seal.sealTokenMacCheck(obj(f) as never) },
  seal_recovery_mac: { impl: 'webcrypto', run: (f) => seal.sealRecoveryMac(obj(f) as never) },
  seal_recovery_mac_check: { impl: 'webcrypto', run: (f) => seal.sealRecoveryMacCheck(obj(f) as never) },
  seal_recovery_secret: { impl: 'wasm', run: (f) => seal.sealRecoverySecret(obj(f) as never) },
  seal_recovery_secret_decode: { impl: 'wasm', run: (f) => seal.sealRecoverySecretDecode(f.args[0] as string) },
  seal_approve_code: { impl: 'wasm', run: (f) => seal.sealApproveCode(obj(f) as never) },
  seal_approve_code_decode: { impl: 'wasm', run: (f) => seal.sealApproveCodeDecode(f.args[0] as string) },
  seal_approve: { impl: 'webcrypto', run: (f) => seal.sealApprove(obj(f) as never) },
  seal_approve_check: { impl: 'webcrypto', run: (f) => seal.sealApproveCheck(obj(f) as never) },
  seal_request: { impl: 'webcrypto', run: (f) => seal.sealRequest(obj(f) as never) },
  seal_request_check: { impl: 'webcrypto', run: (f) => seal.sealRequestCheck(obj(f) as never) },
  seal_proof: { impl: 'webcrypto', run: (f) => seal.sealProof(obj(f) as never) },
  seal_proof_check: { impl: 'webcrypto', run: (f) => seal.sealProofCheck(obj(f) as never) },
  seal_fingerprint: { impl: 'wasm', run: (f) => seal.sealFingerprint(obj(f) as never) },
  // §3.3 and §8.2's whole-op entry points (b3-r3 A4): planning, finishing and the keyless check
  // need no cipher, so wasm exports them
  seal_op_plan: {
    impl: 'wasm',
    run: (f) =>
      seal.sealOpPlan(
        JSON.parse(String(f.args[0])),
        String(f.args[1]) === '' ? null : (JSON.parse(String(f.args[1])) as seal.SealCreatedOp),
      ),
  },
  seal_op_finish: {
    impl: 'wasm',
    run: (f) =>
      seal.sealOpFinish(JSON.parse(String(f.args[0])), JSON.parse(String(f.args[1])) as { path: string; envelope: unknown }[]),
  },
  seal_op_check: { impl: 'wasm', run: (f) => seal.sealOpCheck(JSON.parse(String(f.args[0]))) },
};

/**
 * The vectors the web cannot run yet, by name (laneB F5, Astra 7), each counted as pending rather
 * than passed. `seal_op_open` (ENCRYPTION.md §8.3) opens every sealed value of a whole op: it must
 * resolve each sealed path to its value in the payload (an object key, an array element by its id,
 * or by its index: `classes::Segment`), build that value's associated data, open the envelope with
 * the cipher, and put the opened value back at the same path. wasm cannot run it: the build has no
 * cipher (D-173: `chorus-core`'s ciphers sit behind the `seal` feature, which `chorus-wasm` does
 * not enable, and the web's cipher is WebCrypto), and none of its keyless exports resolves or
 * refills a sealed path for a payload (`sealClassify` names the paths, `sealOpFinish` puts back only
 * envelopes). The page's own op opener is E1d: it needs a keyless core pair that hands WebCrypto
 * each path's envelope, rule and AD and puts the opened values back. Until then the Rust run and
 * Android (`SealConformanceTest`, through UniFFI) execute these eight; the gate below fails if a
 * ninth vector, or any other `fn`, has no web entry point, or if one of these gains one.
 */
const PENDING_ON_THE_WEB = new Set([
  'ops_aliased_open.json',
  'ops_open_attachment.json',
  'ops_open_member.json',
  'ops_open_member_state.json',
  'ops_open_message.json',
  'ops_open_message_edit.json',
  'ops_open_post.json',
  'ops_open_wrong_key.json',
]);

const swTable: Record<string, (fixture: Fixture) => Promise<unknown> | unknown> = {
  seal_ad: (f) => swFixtureApi.ad(obj(f) as unknown as Parameters<typeof swFixtureApi.ad>[0]),
  seal_envelope_check: (f) => swFixtureApi.checkEnvelope(JSON.parse(String(f.args[0]))),
  seal_open: (f) => {
    const o = obj(f) as { envelope: unknown; keys: string[]; ad: string };
    return swFixtureApi.open(o.envelope, o.keys, o.ad);
  },
  seal_unwrap: (f) => {
    const o = obj(f) as { key: string; wrapped: string; what: string; to: string; context?: string | null };
    return swFixtureApi.unwrap(o.key, o.wrapped, o.what, o.to, o.context ?? '');
  },
};

function expectedError(value: unknown): string | null {
  if (value && typeof value === 'object' && (value as { error?: unknown }).error === true) {
    return String((value as { message?: unknown }).message);
  }
  return null;
}

function codeOf(e: unknown): string {
  if (e instanceof SealError) return e.code;
  if (e instanceof SwError) return e.code;
  if (e instanceof Error && isSealCode(e.message)) return e.message;
  throw e;
}

async function expectCode(run: () => Promise<unknown>, code: string): Promise<void> {
  try {
    await run();
  } catch (e) {
    expect(codeOf(e)).toBe(code);
    return;
  }
  throw new Error(`expected ${code}, but the call succeeded`);
}

const ECDSA = { name: 'ECDSA', namedCurve: 'P-256' } as const;

/**
 * The SPKI of a key pair from its private key: WebCrypto exports no SPKI for a private key, so the
 * public JWK is rebuilt from `x` and `y` and exported.
 */
async function spkiOfPrivate(key: CryptoKey): Promise<string> {
  const jwk = (await crypto.subtle.exportKey('jwk', key)) as { x?: string; y?: string };
  const publicKey = await crypto.subtle.importKey(
    'jwk',
    { kty: 'EC', crv: 'P-256', x: jwk.x, y: jwk.y },
    ECDSA,
    true,
    ['verify'],
  );
  return b64(new Uint8Array(await crypto.subtle.exportKey('spki', publicKey)));
}

/** `seal_keypair`: import the vector's JWK, export SPKI, and compare the private numbers. */
async function runKeypair(fixture: Fixture): Promise<void> {
  const error = expectedError(fixture.expect);
  if (error) {
    // Native-only, by design: core refuses a scalar that is zero or at or above the curve order
    // with `redraw` and draws again. WebCrypto has no "key from a scalar" — a browser generates
    // its own keys — so there is no web code that could produce this refusal. The Rust fixture
    // run (`cargo test -p chorus-core --features seal`) covers `keypair_scalar_zero`.
    expect(error).toBe('redraw');
    return;
  }
  const want = fixture.expect as {
    jwk: { d: string; x: string; y: string };
    jwk_public: { x: string; y: string };
    spki: string;
  };
  const privateKey = await crypto.subtle.importKey('jwk', { ...want.jwk, kty: 'EC', crv: 'P-256' }, ECDSA, true, [
    'sign',
  ]);
  expect(await spkiOfPrivate(privateKey)).toBe(want.spki);
  const exported = (await crypto.subtle.exportKey('jwk', privateKey)) as { d?: string; x?: string; y?: string };
  expect({ d: exported.d, x: exported.x, y: exported.y }).toEqual({ d: want.jwk.d, x: want.jwk.x, y: want.jwk.y });
  const publicKey = await crypto.subtle.importKey(
    'jwk',
    { ...want.jwk_public, kty: 'EC', crv: 'P-256' },
    ECDSA,
    true,
    ['verify'],
  );
  expect(b64(new Uint8Array(await crypto.subtle.exportKey('spki', publicKey)))).toBe(want.spki);
}

/** `seal_sign`: the vector's signature verifies, and a fresh one from WebCrypto verifies too. */
async function runSign(fixture: Fixture): Promise<void> {
  const [privatePkcs8, statement] = fixture.args as [string, string];
  const expected = fixture.expect as string;
  const privateKey = await crypto.subtle.importKey('pkcs8', unb64(privatePkcs8), ECDSA, true, ['sign']);
  const spki = await spkiOfPrivate(privateKey);
  expect(await raw.verify(spki, statement, expected)).toBe(true);
  const mine = await raw.sign(privatePkcs8, statement);
  expect(unb64(mine).length).toBe(64);
  expect(await raw.verify(spki, statement, mine)).toBe(true);
}

/** A stage 1 root case: the record's fields and whatever else the entry point reads. */
interface RootCase extends seal.RootInput {
  kmac?: string;
  roster?: seal.Roster;
  revoked?: string[];
  /** The `mac` of the root below: absent (or empty) at epoch 1 and at a reset (§4.9). */
  below?: string | null;
  tag?: string;
  signer?: seal.Signer;
  signing_pkcs8?: string;
  signing_spki?: string;
  sig?: string;
}

const rootArgs = (fixture: Fixture): RootCase => JSON.parse(String(fixture.args[0])) as RootCase;

/** The SPKI of a key pair from its PKCS#8 (the vector's form of a signing key). */
async function spkiOfPkcs8(pkcs8B64: string): Promise<string> {
  const key = await crypto.subtle.importKey('pkcs8', unb64(pkcs8B64), ECDSA, true, ['sign']);
  return spkiOfPrivate(key);
}

/**
 * `seal_root_sig`: core's `p256` signs deterministically (RFC 6979), WebCrypto's ECDSA is
 * randomised, so the statement must be equal and both signatures must verify under the vector's
 * signing key.
 */
async function runRootSig(fixture: Fixture): Promise<void> {
  const o = rootArgs(fixture);
  const want = fixture.expect as { statement: string; sig: string } | { error: true; message: string };
  if (expectedError(want)) return expectCode(async () => seal.sealRootSig(o as Parameters<typeof seal.sealRootSig>[0]), String((want as { message: string }).message));
  const mine = await seal.sealRootSig(o as Parameters<typeof seal.sealRootSig>[0]);
  expect(mine.statement).toBe((want as { statement: string }).statement);
  const spki = await spkiOfPkcs8(String(o.signing_pkcs8));
  expect(await raw.verify(spki, (want as { statement: string }).statement, (want as { sig: string }).sig)).toBe(true);
  expect(await raw.verify(spki, mine.statement, mine.sig)).toBe(true);
}

/** `seal_seal_sig`: the same, over the text the device signs (§4.1). */
async function runSealSig(fixture: Fixture): Promise<void> {
  const o = obj(fixture) as { device_id: string; seal_spki: string; device_pkcs8: string };
  const want = fixture.expect as { statement: string; sig: string };
  const mine = await seal.sealSealSig(o);
  expect(mine.statement).toBe(want.statement);
  const spki = await spkiOfPkcs8(o.device_pkcs8);
  expect(await raw.verify(spki, b64(utf8(want.statement)), want.sig)).toBe(true);
  expect(await raw.verify(spki, b64(utf8(mine.statement)), mine.sig)).toBe(true);
}
const ECDH = { name: 'ECDH', namedCurve: 'P-256' } as const;

/**
 * `seal_ecies_unwrap`: a vector carries only the recipient's PKCS#8, so this adapter derives the
 * public point here and passes it, which is what the app does (it has the point from the key it
 * made). Test-only: nothing in the module exports a private key to learn its point.
 */
async function runEciesUnwrap(fixture: Fixture): Promise<unknown> {
  const o = obj(fixture) as {
    private_pkcs8: string;
    wrapped: string;
    what: string;
    to: string;
    context?: string | null;
  };
  const key = await crypto.subtle.importKey('pkcs8', unb64(o.private_pkcs8), ECDH, true, ['deriveBits']);
  const jwk = (await crypto.subtle.exportKey('jwk', key)) as { x?: string; y?: string };
  const point = new Uint8Array(65);
  point[0] = 0x04;
  point.set(unb64(String(jwk.x)), 1);
  point.set(unb64(String(jwk.y)), 33);
  return raw.eciesUnwrap({
    private_pkcs8: o.private_pkcs8,
    public_point: b64(point),
    wrapped: o.wrapped,
    what: o.what,
    to: o.to,
    context: o.context,
  });
}

const counts: Record<string, number> = { wasm: 0, webcrypto: 0, sw: 0 };

/** The `fn`s whose `run` does its own comparison instead of deep-equalling `expect`. */
const SPECIAL = new Set(['seal_keypair', 'seal_sign', 'seal_root_sig', 'seal_seal_sig']);

/** Every vector's declared `fn`, read once. */
const fnOf = new Map<string, string>(
  files.map((f) => [f, (JSON.parse(readFileSync(dir + f, 'utf8')) as Fixture).fn]),
);

describe('fixtures/crypto through the web module', () => {
  for (const file of files) {
    const fixture = JSON.parse(readFileSync(dir + file, 'utf8')) as Fixture;
    // pending is visible as pending, never counted as a pass (Astra 7)
    if (PENDING_ON_THE_WEB.has(file)) {
      it.skip(`${file}: pending on the web (no op opener until E1d): ${fixture.description}`, () => {});
      continue;
    }
    it(`${file}: ${fixture.description}`, async () => {
      const entry = table[fixture.fn];
      if (!entry) throw new Error(`no implementation for fn ${fixture.fn}`);
      counts[entry.impl]++;
      // The deviations do their own checking (and their own error handling): a key that cannot be
      // made from a scalar, an ECDSA signature WebCrypto randomises, and the two stage 1
      // signatures whose bytes differ from core's for the same reason.
      if (SPECIAL.has(fixture.fn)) return entry.run(fixture);
      const error = expectedError(fixture.expect);
      if (error) return expectCode(async () => entry.run(fixture), error);
      expect(await entry.run(fixture)).toEqual(fixture.expect);
    });
  }

  it('ran every vector the web supports, and pends exactly the named ones', () => {
    // the files with no web entry point are exactly the pending list, and none of those has one
    expect(files.filter((f) => !table[fnOf.get(f)!])).toEqual([...PENDING_ON_THE_WEB].sort());
    expect([...PENDING_ON_THE_WEB].every((f) => fnOf.get(f) === 'seal_op_open')).toBe(true);
    // and every other file ran through its implementation: run = supported
    expect(counts.wasm + counts.webcrypto).toBe(files.length - PENDING_ON_THE_WEB.size);
  });
});

// §5's cross-check: the service worker, which cannot load wasm, must agree on its own. Every vector
// whose declared `fn` the worker implements runs here: chosen by `fn`, never by file name, which
// silently left out eight it supports (Astra 6).
const swFiles = files.filter((f) => Object.hasOwn(swTable, fnOf.get(f)!));

describe('fixtures/crypto through the service worker code', () => {
  for (const file of swFiles) {
    const fixture = JSON.parse(readFileSync(dir + file, 'utf8')) as Fixture;
    it(`${file}: ${fixture.description}`, async () => {
      const run = swTable[fixture.fn];
      if (!run) throw new Error(`no service worker implementation for fn ${fixture.fn}`);
      counts.sw++;
      const error = expectedError(fixture.expect);
      if (error) return expectCode(async () => run(fixture), error);
      expect(await run(fixture)).toEqual(fixture.expect);
    });
  }

  it('ran every vector whose fn the worker supports', () => {
    const supported = files.filter((f) => ['seal_ad', 'seal_envelope_check', 'seal_open', 'seal_unwrap'].includes(fnOf.get(f)!));
    expect(Object.keys(swTable).sort()).toEqual(['seal_ad', 'seal_envelope_check', 'seal_open', 'seal_unwrap']);
    expect(swFiles).toEqual(supported);
    expect(counts.sw).toBe(supported.length);
  });
});
