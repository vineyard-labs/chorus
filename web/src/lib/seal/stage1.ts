// Stage 1's records on the web (ENCRYPTION.md §4.1, §4.2, §4.8, §4.9): the root, device, token,
// recovery, approval and link statements, their MACs and signatures, the comparison code's text,
// the recovery secret's framing and the fingerprint.
//
// Written from the document, not from the Rust code: `keys/root.rs` and its siblings in core build
// the same bytes with the same primitives, and `fixtures/crypto/`'s stage 1 vectors are what proves
// the two agree. A statement is pure bytes (§4.9's `lp`, `ls`, the frames); a MAC, a signature or a
// tag uses WebCrypto here and `p256`/`hmac` there.
//
// Nothing here keeps a key: the caller passes the key it holds (32 raw bytes for a MAC's key, the
// PKCS#8 of a signing key for a signature), and the module derives what it needs per call.

import { b64, checkText, clearBytes, concat, concatAll, fromUtf8, lp, lpText, ls, u16be, u32be, u8, unb64, unb64Len, utf8 } from './bytes';
import type { Bytes } from './bytes';
import {
  canonicalSpki,
  hkdf,
  hmacSha256,
  importHmacKey,
  importExchangePublic,
  importSigningPrivate,
  importSigningPublic,
  key32,
  macMatches,
  signatureShape,
  signWith,
  sigStatement,
  verifyWith,
  macStatement,
} from './crypto';
import { inputs } from './boundary';
import { SealError } from './errors';
import { compareText } from './json';

/** The root fields of a statement (§4.9): what `self`, `chain` and the MAC all cover first. */
export interface RootInput {
  account: string;
  epoch: number;
  kid: string;
  p: string;
  /** base64url of `SPKI(Xₑ)`. */
  exchange_spki: string;
  /** base64url of `SPKI(Gₑ)`. */
  sign_spki: string;
  reason: string;
  /** The writing device's HLC, its 26-character text. */
  at: string;
}

/** `u32be(epoch) lp(kid) lp(p) lp(SPKI(Xₑ)) lp(SPKI(Gₑ)) lp(reason) lp(at)`. */
export function rootFields(o: RootInput): Bytes {
  return encodeRootFields(o, readRootFields(o));
}

function readRootFields(o: RootInput): { epoch: Bytes; exchange: Bytes; sign: Bytes } {
  // §4.8's epochs start at 1: no record at epoch 0 has a statement, and `u32be` covers the rest. A
  // non-number is refused before it is compared: the JSON snapshot of an object is a null-prototype
  // copy, which `<` cannot convert (a raw TypeError, laneB F6)
  if (typeof o.epoch !== 'number' || o.epoch < 1) throw new SealError('bad_input');
  const epoch = u32be(o.epoch);
  checkText(o.account);
  checkText(o.kid);
  checkText(o.p);
  // Rust's `fields()` judges each key before it length-prefixes a text, so a compressed key and an
  // overlong kid together are bad_point, not too_long (F4 A5)
  const exchange = canonicalSpki(unb64(o.exchange_spki));
  const sign = canonicalSpki(unb64(o.sign_spki));
  checkText(o.reason);
  checkText(o.at);
  return { epoch, exchange, sign };
}

function encodeRootFields(o: RootInput, { epoch, exchange, sign }: ReturnType<typeof readRootFields>): Bytes {
  return concat(epoch, lpText(o.kid), lpText(o.p), lp(exchange), lp(sign), lpText(o.reason), lpText(o.at));
}

/** A roster entry: the name a root is wrapped to and the id of the key its wrap is addressed to. */
export type Roster = [string, string][];

/**
 * The root MAC statement (§4.9): the fields, then the roster **in the record's order**, then
 * `revoked` **in the record's order**, then `lp(below)` — the 43-character `mac` of the root below,
 * empty at epoch 1 and at a reset. Both lists must already be sorted by ASCII text with no name
 * twice (§4.2: a device refuses a record whose lists are not), so this builds the order it is
 * given: the successor's MAC commits to its predecessor's exact `mac`, and a variant of that record
 * with a revocation left out is another text.
 */
export function rootMacStatement(o: RootInput, roster: Roster, revoked: string[], below?: string | null): Bytes {
  const root = readRootFields(o);
  if (!Array.isArray(roster) || !Array.isArray(revoked)) throw new SealError('bad_input');
  for (const pair of roster) {
    if (!Array.isArray(pair) || pair.length !== 2) throw new SealError('bad_input');
    checkText(pair[0]);
    checkText(pair[1]);
  }
  for (const name of revoked) checkText(name);
  if (below != null) checkText(below);
  const fields = encodeRootFields(o, root);
  // §4.9's count is u16be, so a longer roster is `too_long`, never a wrapped count of 0
  if (roster.length > 0xffff) throw new SealError('too_long');
  const entries = roster.map(([to, kid]) => concat(lpText(to), lpText(kid)));
  const revokedBytes = ls(revoked);
  // the root below is a MAC's text (§4.9): 43 *bytes* of canonical base64url of 32 bytes, and only
  // epoch 1 and a reset have none. `utf8` refuses a lone surrogate and its length is the byte count.
  const chain = utf8(below ?? '');
  if (chain.length > 0) {
    if (chain.length !== 43) throw new SealError('bad_length');
    key32(unb64(below as string)); // not canonical base64url of 32 bytes is bad_base64
    if (o.epoch === 1 || o.reason === 'reset') throw new SealError('bad_input');
  } else if (o.epoch !== 1 && o.reason !== 'reset') {
    throw new SealError('bad_input');
  }
  const head = concatAll([u16be(roster.length), ...entries, revokedBytes, lp(chain)]);
  return macStatement('root', o.account, concat(fields, head));
}

/**
 * Bytewise ascending, as §4.9's `ls(…, sorted)` means, through `./json`'s `compareText` — the one
 * UTF-8 / code-point comparator of the page (D-443), the same one the whole-op opener sorts its
 * failure paths with. Not JS's `<`, which compares UTF-16 code units and so puts an astral character
 * (a `0xd800..` surrogate pair) before `U+E000..U+FFFF`; UTF-8's bytes put it after every code point
 * below `U+10000`, which is what Rust's `str` order does — and a `revoked` or `holders` list sorted
 * the other way is another MAC. `checkText` refuses a lone surrogate, which has no bytes at all.
 */
function sortedTexts(xs: string[]): string[] {
  for (const s of xs) checkText(s);
  return [...xs].sort(compareText);
}

/** The comparison code's 16 Crockford characters, grouped `XXXX-XXXX-XXXX-XXXX` (§4.9). */
export function codeText(a: Bytes): string {
  if (a.length !== 10) throw new SealError('bad_length');
  return group4(crockford(a));
}

/** A typed comparison code back to its 10 secret bytes; `bad_code` when it is not one. */
export function codeBytes(typed: string): Bytes {
  return uncrockford(typed, 10);
}

const CROCKFORD = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';

/** Crockford base32, bits most significant first (§4.9). */
function crockford(x: Bytes): string {
  let bits = '';
  for (const b of x) bits += b.toString(2).padStart(8, '0');
  bits += '0'.repeat((5 - (bits.length % 5)) % 5);
  let out = '';
  for (let i = 0; i < bits.length; i += 5) out += CROCKFORD[Number.parseInt(bits.slice(i, i + 5), 2)];
  return out;
}

/** Decode what a person types: case, spaces and hyphens ignored, `I`/`L` as 1 and `O` as 0. */
function uncrockford(typed: string, n: number): Bytes {
  const symbols: number[] = [];
  // ASCII only, as Rust's `to_ascii_uppercase`: `'ß'.toUpperCase()` is 'SS', `'ı'.toUpperCase()` is
  // 'I' and `'ſ'.toUpperCase()` is 'S', which would turn a character outside the alphabet into one
  for (const ch of typed) {
    const upper = ch.length === 1 && ch >= 'a' && ch <= 'z' ? ch.toUpperCase() : ch;
    if (upper === ' ' || upper === '-') continue;
    const c = upper === 'I' || upper === 'L' ? '1' : upper === 'O' ? '0' : upper;
    const v = CROCKFORD.indexOf(c);
    if (v < 0) throw new SealError('bad_code');
    symbols.push(v);
  }
  if (symbols.length !== Math.ceil((n * 8) / 5)) throw new SealError('bad_code');
  let bits = '';
  for (const v of symbols) bits += v.toString(2).padStart(5, '0');
  if (bits.slice(n * 8).includes('1')) throw new SealError('bad_code'); // the spare bits must be zero
  const out = new Uint8Array(n);
  for (let i = 0; i < n; i++) out[i] = Number.parseInt(bits.slice(i * 8, i * 8 + 8), 2);
  return out;
}

/** `XXXX-XXXX-…`: a hyphen every four characters. */
function group4(s: string): string {
  return (s.match(/.{1,4}/g) ?? []).join('-');
}

/** `"chorus-fingerprint/1" 0x00 lp(account id) lp(SPKI(G))`, hashed by SHA-512 (§4.7). */
export async function sealFingerprint(o: { account: string; sign_spki: string }): Promise<string[]> {
  o = record(o);
  // core's order (`api::seal_fingerprint`): the key's text is decoded, then the account is read as
  // text, then `root::fingerprint` judges the key (a compressed one is `bad_point` whatever the
  // account's length) before the account's length (lbf4 H5)
  const raw = unb64(o.sign_spki);
  checkText(o.account);
  const sign = canonicalSpki(raw);
  const input = concat(utf8('chorus-fingerprint/1'), u8(0), lpText(o.account), lp(sign));
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-512', input));
  const out: string[] = [];
  for (let i = 0; i < 12; i++) {
    let n = 0n;
    for (const b of digest.subarray(5 * i, 5 * i + 5)) n = (n << 8n) | BigInt(b);
    out.push((n % 100000n).toString().padStart(5, '0'));
  }
  return out;
}

/** The recovery secret of §4.9: `"chorus-recovery-key/1" 0x00 lp(account) u32be(e₀) lp(SPKI) lp(PKCS#8)`. */
export function recoverySecret(o: {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}): string {
  // Rust's `api::seal_recovery_secret`: the anchor epoch first (a value `u32be` cannot write is
  // bad_input), then the signing key (bad_point), then the private half (bad_length when empty),
  // then the frame (F4 A4)
  const epoch = u32be(o.anchor_epoch);
  checkText(o.account);
  const sign = canonicalSpki(unb64(o.sign_spki));
  const pkcs8 = unb64(o.private_pkcs8);
  if (pkcs8.length === 0) throw new SealError('bad_length');
  return b64(
    concat(
      utf8('chorus-recovery-key/1'),
      u8(0),
      lpText(o.account),
      epoch,
      lp(sign),
      lp(pkcs8),
    ),
  );
}

/**
 * A recovery secret back to its four parts. The refusals come in the order Rust's
 * `RecoverySecret::decode` uses, so two simultaneous bad arguments give the same code on both
 * sides: the whole label (a truncation inside it is `bad_length`, not a byte-by-byte `bad_input`),
 * then each field as it is read — a non-canonical `sign_spki` is `bad_point` before the private
 * half is read — then the end of the input, then the empty PKCS#8.
 */
export function recoverySecretDecode(secretB64: string): {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
} {
  const b = unb64(secretB64);
  let at = 0;
  const take = (n: number): Bytes => {
    if (at + n > b.length) throw new SealError('bad_length');
    const out = b.subarray(at, at + n);
    at += n;
    return out;
  };
  const len16 = (): number => {
    const v = take(2);
    return (v[0] << 8) | v[1];
  };
  const label = utf8('chorus-recovery-key/1');
  // the whole label first, as Rust's `Reader::label` takes it: a cut inside it is `bad_length`
  const got = take(label.length);
  for (let i = 0; i < label.length; i++) if (got[i] !== label[i]) throw new SealError('bad_input');
  if (take(1)[0] !== 0) throw new SealError('bad_input');
  const accountBytes = take(len16());
  // `fromUtf8` is Rust's `from_utf8`: exact, so a leading U+FEFF stays a character (it does not
  // strip it as a byte-order mark) and invalid UTF-8 is `bad_input`
  const account = fromUtf8(accountBytes);
  const e = take(4);
  const sign = take(len16());
  canonicalSpki(sign); // before the private half is read: Rust checks it as it reads it
  const pkcs8 = take(len16());
  // as Rust: the empty private half is refused before the end of the input is judged
  if (pkcs8.length === 0) throw new SealError('bad_length');
  if (at !== b.length) throw new SealError('bad_input');
  return {
    account,
    // §4.9's `u32be`: the high bit is a value, not a sign, so the shift's result is made unsigned
    anchor_epoch: ((e[0] << 24) | (e[1] << 16) | (e[2] << 8) | e[3]) >>> 0,
    sign_spki: b64(sign),
    private_pkcs8: b64(pkcs8),
  };
}

/** The text `seal_sig` signs (§4.1): `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))`. */
export function sealSigInput(o: { device_id: string; seal_spki: string }): string {
  return sealSigText(checkText(o.device_id), unb64(o.seal_spki));
}

function sealSigText(deviceId: string, sealSpki: Bytes): string {
  return `chorus-seal-key\n${deviceId}\n${b64(canonicalSpki(sealSpki))}`;
}

/** The tag of a statement under an HMAC key, 43 characters. */
async function tagOf(key: Bytes, statement: Bytes): Promise<string> {
  // `key` is always this module's own buffer (a decoded `Kmac` or an HKDF output): cleared once
  // WebCrypto has imported it (lbf4 H3)
  try {
    return b64(await hmacSha256(await importHmacKey(key), statement));
  } finally {
    key.fill(0);
  }
}

/**
 * A check's answer: the statement (the caller's, already built, so its inputs were refused first),
 * then the tag's 32 bytes, then the key. That order is the point — a wrong-length tag, or a
 * statement that cannot be built, never reaches an HKDF or an HMAC with a secret.
 */
async function checkTag(statement: Bytes, key: () => Promise<Bytes>, tagB64: string): Promise<boolean> {
  // a tag is judged by its text's length before its alphabet, as core's `unb64_arr` (lbf4 H1)
  const tag = unb64Len(tagB64, 32);
  let secret: Bytes | undefined;
  try {
    secret = await key();
    return await macMatches(await importHmacKey(secret), statement, tag);
  } finally {
    clearBytes(secret, tag);
  }
}

/** `HKDF(L, "chorus/v1/link")` from a Link secret's text; the decoded secret is cleared. */
async function linkKey(text: string): Promise<Bytes> {
  const secret = linkSecretOf(text);
  try {
    return await hkdf(secret, 'chorus/v1/link');
  } finally {
    secret.fill(0);
  }
}

/** A signing key from a PKCS#8's text; the decoded private key is cleared once imported. */
async function signingKeyOf(text: string): Promise<CryptoKey> {
  const pkcs8 = unb64(text);
  try {
    return await importSigningPrivate(pkcs8);
  } finally {
    pkcs8.fill(0);
  }
}

/** A 32-byte `Kmac` argument, `bad_length` otherwise (not a shorter secret). */
function kmacOf(text: string): Bytes {
  return decodedSecret(text, 32);
}

/** A Link secret: 16 bytes (§4.2), `bad_length` otherwise. */
function linkSecretOf(text: string): Bytes {
  return decodedSecret(text, 16);
}

/**
 * A secret decoded from its text, `bad_length` unless it is `length` bytes. The length is judged
 * inside the `try` whose refusal zeroes the decoded bytes: a 33-byte `Kmac` is still a secret's
 * bytes, and nothing else could reach them to clear them (laneB F6, Opus 3). An accepted secret is
 * the caller's to clear (`tagOf`, `checkTag`, `linkKey`).
 */
function decodedSecret(text: string, length: number): Bytes {
  const raw = unb64(text);
  try {
    if (raw.length !== length) throw new SealError('bad_length');
    return raw;
  } catch (e) {
    raw.fill(0);
    throw e;
  }
}

// ---- the entry points, one per `chorus_core::api` function (same arguments, same answers) ----
//
// Each reads its options object through the seal modules' boundary first (laneB F5): a snapshot of
// plain JSON data, so a getter is never called, a member is read once, a lone surrogate in any text
// (a base64url field included) is `bad_input` as core's JSON parser answers, and nothing the caller
// changes after the call starts can reach a statement, a key or a tag.

/** The options object of an entry point, as the boundary snapshots it. */
function record<T>(o: T): T {
  return inputs().jsonRecord(o) as T;
}

/** `seal_root_fields`: the root fields, base64url (§4.9). */
export async function sealRootFields(o: RootInput): Promise<string> {
  o = record(o);
  return b64(rootFields(o));
}

/** `seal_root_mac`: the `root` MAC over the fields, the roster, `revoked` and the root below (§4.9). */
export async function sealRootMac(o: RootInput & {
  kmac: string;
  roster: Roster;
  revoked: string[];
  below?: string | null;
}): Promise<string> {
  o = record(o);
  const statement = rootMacStatement(o, o.roster, o.revoked, o.below);
  return tagOf(kmacOf(o.kmac), statement);
}

/** `seal_root_mac_check`: whether a tag is this root's MAC under that key. */
export async function sealRootMacCheck(
  o: RootInput & { kmac: string; roster: Roster; revoked: string[]; below?: string | null; tag: string },
): Promise<boolean> {
  o = record(o);
  const statement = rootMacStatement(o, o.roster, o.revoked, o.below);
  return checkTag(statement, async () => {
    const kmac = await kmacOf(o.kmac);
    // §4.9: acceptance refuses a record whose embedded keys are not points on the curve, even with
    // a genuine MAC (laneB E1 A9)
    await importExchangePublic(canonicalSpki(unb64(o.exchange_spki)));
    await importSigningPublic(canonicalSpki(unb64(o.sign_spki)));
    return kmac;
  }, o.tag);
}

/** The two signature purposes of a root statement (§4.9). */
export type Signer = 'self' | 'chain';

function signerPurpose(signer: Signer, epoch: number): { purpose: string; e: number } {
  // §4.9 has exactly two signers, and §4.8's epochs start at 1; anything else is not a statement
  if (signer !== 'self' && signer !== 'chain') throw new SealError('bad_input');
  if (!Number.isInteger(epoch) || epoch < 1 || epoch > 0xffff_ffff) throw new SealError('bad_input');
  if (signer === 'self') return { purpose: 'root-self', e: epoch };
  if (epoch < 2) throw new SealError('bad_input');
  return { purpose: 'root', e: epoch - 1 };
}

/** `seal_root_sig`: `{statement, sig}` for `self` or `chain` (§4.9). */
export async function sealRootSig(
  o: RootInput & { signer: Signer; signing_pkcs8: string },
): Promise<{ statement: string; sig: string }> {
  o = record(o);
  const { purpose, e } = signerPurpose(o.signer, o.epoch);
  const statement = sigStatement(purpose, o.account, e, rootFields(o));
  const key = await signingKeyOf(o.signing_pkcs8);
  return { statement: b64(statement), sig: b64(await signWith(key, statement)) };
}

/** `seal_root_sig_check`: whether a signature is this record's under that key. */
export async function sealRootSigCheck(
  o: RootInput & { signer: Signer; signing_spki: string; sig: string },
): Promise<boolean> {
  o = record(o);
  const { purpose, e } = signerPurpose(o.signer, o.epoch);
  const root = readRootFields(o);
  // everything the answer depends on is read before the first `await`: the caller may reuse its
  // object while a key import is pending, and that must not change the answer for this statement
  const signingSpki = checkText(o.signing_spki);
  const sigText = checkText(o.sig);
  const statement = sigStatement(purpose, o.account, e, encodeRootFields(o, root));
  // §4.7: `self` is a signature by the record's own signing key, so another key — however valid
  // its signature — is not this root's `self`
  const otherKey = o.signer === 'self' && signingSpki !== o.sign_spki;
  // one refusal order, as Rust's `sig_verifies`: the statement, then the signature's own shape,
  // then the key (canonical, and importable — so a point off the curve is `bad_point`), and only
  // then the `self` rule. A malformed signature or key is never answered `false`.
  const sig = signatureShape(unb64(sigText));
  const key = await importSigningPublic(canonicalSpki(unb64(signingSpki)));
  if (otherKey) return false;
  // §4.9: both embedded keys are points on the curve; a valid signature over a record whose
  // exchange or signing key is not one cannot make it usable, because ECIES refuses the key
  // (laneB E1 A9)
  await importExchangePublic(canonicalSpki(unb64(o.exchange_spki)));
  await importSigningPublic(canonicalSpki(unb64(o.sign_spki)));
  return verifyWith(key, statement, sig);
}

/** `seal_device_mac`: the `device` MAC over the device id and the seal key's SPKI (§4.9). */
export async function sealDeviceMac(o: {
  account: string;
  device_id: string;
  seal_spki: string;
  kmac: string;
}): Promise<string> {
  o = record(o);
  // the seal key before the id's length prefix, as `SealKeyStatement::mac_fields` has it: a
  // compressed key and an overlong id together are bad_point, not too_long (F4 A5)
  const statement = deviceMacStatement(o);
  return tagOf(kmacOf(o.kmac), statement);
}

/** `seal_device_mac_check`: whether a tag is this record's MAC. */
export async function sealDeviceMacCheck(o: {
  account: string;
  device_id: string;
  seal_spki: string;
  kmac: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = deviceMacStatement(o);
  return checkTag(statement, async () => kmacOf(o.kmac), o.tag);
}

function deviceMacStatement(o: { account: string; device_id: string; seal_spki: string }): Bytes {
  checkText(o.account);
  checkText(o.device_id);
  const seal = canonicalSpki(unb64(o.seal_spki));
  return macStatement('device', o.account, concat(lpText(o.device_id), lp(seal)));
}

/** The statement the `link` tag covers (§4.9), without the link key. */
export function linkedStatement(o: { account: string; device_id: string; seal_spki: string }): Bytes {
  checkText(o.account);
  checkText(o.device_id);
  // `LinkTag::statement` judges the seal key before it writes any text (F4 A5)
  const seal = canonicalSpki(unb64(o.seal_spki));
  return concat(utf8('chorus-linked/1'), u8(0), lpText(o.account), lpText(o.device_id), lp(seal));
}

/** `seal_linked_statement`: those bytes, base64url. */
export async function sealLinkedStatement(o: { account: string; device_id: string; seal_spki: string }): Promise<string> {
  o = record(o);
  return b64(linkedStatement(o));
}

/** `seal_linked`: the tag under `HKDF(L, "chorus/v1/link")` (§4.9). */
export async function sealLinked(o: {
  account: string;
  device_id: string;
  seal_spki: string;
  link_secret: string;
}): Promise<string> {
  o = record(o);
  const statement = linkedStatement(o);
  return tagOf(await linkKey(o.link_secret), statement);
}

/** `seal_linked_check`: whether that Link secret made the tag. */
export async function sealLinkedCheck(o: {
  account: string;
  device_id: string;
  seal_spki: string;
  link_secret: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = linkedStatement(o);
  return checkTag(statement, () => linkKey(o.link_secret), o.tag);
}

/** `seal_seal_sig_input`: the text the device key signs (§4.1). */
export async function sealSealSigInput(o: { device_id: string; seal_spki: string }): Promise<string> {
  o = record(o);
  return sealSigInput(o);
}

/** `seal_seal_sig`: `{statement, sig}` for the device's seal key (§4.1). */
export async function sealSealSig(o: {
  device_id: string;
  seal_spki: string;
  device_pkcs8: string;
}): Promise<{ statement: string; sig: string }> {
  o = record(o);
  const statement = sealSigInput(o);
  const key = await signingKeyOf(o.device_pkcs8);
  return { statement, sig: b64(await signWith(key, utf8(statement))) };
}

/** `seal_seal_sig_check`: whether the device's own key made it. */
export async function sealSealSigCheck(o: {
  device_id: string;
  seal_spki: string;
  device_spki: string;
  sig: string;
}): Promise<boolean> {
  o = record(o);
  // Rust's `SealSig::verifies` order, as `sealRootSigCheck` has it: the text (which refuses a bad
  // seal key is `bad_point`), then the signature's own shape, then the device key's text and point
  const deviceId = checkText(o.device_id);
  const sealSpki = unb64(o.seal_spki);
  const deviceSpki = checkText(o.device_spki);
  const sigText = checkText(o.sig);
  const statement = utf8(sealSigText(deviceId, sealSpki));
  const sig = signatureShape(unb64(sigText));
  const key = await importSigningPublic(unb64(deviceSpki));
  return verifyWith(key, statement, sig);
}

/** The `token` MAC statement (§4.9). */
export function tokenMacStatement(o: {
  account: string;
  token_id: string;
  root: string;
  ring: string;
  revoked: boolean;
}): Bytes {
  checkText(o.account);
  checkText(o.token_id);
  checkText(o.root);
  checkText(o.ring);
  if (typeof o.revoked !== 'boolean') throw new SealError('bad_input');
  return macStatement('token', o.account, concat(lpText(o.token_id), lpText(o.root), lpText(o.ring), u8(o.revoked ? 1 : 0)));
}

/** `seal_token_mac`: id, root kid, the wrapped ring and the revoked byte (§4.9). */
export async function sealTokenMac(o: {
  account: string;
  token_id: string;
  root: string;
  ring: string;
  revoked: boolean;
  kmac: string;
}): Promise<string> {
  o = record(o);
  // the statement before the secret, as Rust's `seal_token_mac` has it (F3 A6)
  const statement = tokenMacStatement(o);
  return tagOf(kmacOf(o.kmac), statement);
}

/** `seal_token_mac_check`: whether a tag is this record's MAC. */
export async function sealTokenMacCheck(o: {
  account: string;
  token_id: string;
  root: string;
  ring: string;
  revoked: boolean;
  kmac: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = tokenMacStatement(o);
  return checkTag(statement, async () => kmacOf(o.kmac), o.tag);
}

/** The `recovery` MAC statement (§4.9). */
export function recoveryMacStatement(o: {
  account: string;
  rid: string;
  kind: string;
  public_spki: string;
  private: string;
  threshold?: number | null;
  holders?: string[] | null;
}): Bytes {
  if (o.kind !== 'code' && o.kind !== 'shares') throw new SealError('bad_input');
  const holders = o.holders ?? [];
  const threshold = o.threshold ?? null;
  if (threshold !== null) u8(threshold);
  if (!Array.isArray(holders)) throw new SealError('bad_input');
  const sorted = sortedTexts(holders);
  // §4.8's rules for the kind, as core's `RecoveryRecord::check_kind`: a code has no threshold and
  // no holders; a split has 2 <= threshold <= holders <= 10, and distinct holders — one account
  // holding two shares would be "two of them" (§1.1) alone
  if (o.kind === 'code') {
    if (threshold !== null || holders.length > 0) throw new SealError('bad_input');
  } else {
    if (threshold === null || threshold < 2) throw new SealError('bad_input');
    if (sorted.length > 10 || threshold > sorted.length) throw new SealError('bad_input');
    for (let i = 1; i < sorted.length; i++) if (sorted[i] === sorted[i - 1]) throw new SealError('bad_input');
  }
  // the kind's rules, then the public key, then the id's length prefix: `RecoveryRecord::mac_fields`
  // judges the key before it writes any text, so the pair is bad_point, not too_long (F4 A5)
  checkText(o.account);
  checkText(o.rid);
  const spki = unb64(o.public_spki);
  checkText(o.private);
  const publicKey = canonicalSpki(spki);
  return macStatement(
    'recovery',
    o.account,
    concat(
      lpText(o.rid),
      lpText(o.kind),
      lp(publicKey),
      lpText(o.private),
      u8(threshold ?? 0),
      ls(sorted),
    ),
  );
}

/** `seal_recovery_mac`: a recovery record's MAC (§4.9). */
export async function sealRecoveryMac(o: {
  account: string;
  rid: string;
  kind: string;
  public_spki: string;
  private: string;
  threshold?: number | null;
  holders?: string[] | null;
  kmac: string;
}): Promise<string> {
  o = record(o);
  // the statement before the secret, as Rust's `seal_recovery_mac` has it (F3 A6)
  const statement = recoveryMacStatement(o);
  return tagOf(kmacOf(o.kmac), statement);
}

/** `seal_recovery_mac_check`: whether a tag is this record's MAC. */
export async function sealRecoveryMacCheck(o: {
  account: string;
  rid: string;
  kind: string;
  public_spki: string;
  private: string;
  threshold?: number | null;
  holders?: string[] | null;
  kmac: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = recoveryMacStatement(o);
  return checkTag(statement, async () => kmacOf(o.kmac), o.tag);
}

/** `seal_recovery_secret`: the recovery secret of §4.9, base64url. */
export async function sealRecoverySecret(o: {
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}): Promise<string> {
  o = record(o);
  return recoverySecret(o);
}

/** `seal_recovery_secret_decode`: the four parts back. */
export async function sealRecoverySecretDecode(secretB64: string): Promise<{
  account: string;
  anchor_epoch: number;
  sign_spki: string;
  private_pkcs8: string;
}> {
  return recoverySecretDecode(inputs().text(secretB64));
}

/** `seal_approve_code`: the 10 secret bytes as a person reads them (§4.9). */
export async function sealApproveCode(o: { a: string }): Promise<string> {
  o = record(o);
  return codeText(unb64Len(o.a, 10));
}

/** `seal_approve_code_decode`: a typed code back to its bytes. */
export async function sealApproveCodeDecode(typed: string): Promise<string> {
  return b64(codeBytes(inputs().text(typed)));
}

/** `Ka = HKDF(a, "chorus/v1/approve")` (§4.9), where `a` is the code's 10 bytes. */
async function approveKey(a: string): Promise<Bytes> {
  const code = unb64Len(a, 10);
  try {
    return await hkdf(code, 'chorus/v1/approve');
  } finally {
    code.fill(0);
  }
}

/** The `approve` statement (§4.9). */
function approveStatement(o: { account: string; device_id: string; seal_spki: string }): Bytes {
  checkText(o.account);
  checkText(o.device_id);
  // the seal key before the texts, as `ApproveTag::statement` has it (F4 A5)
  const seal = canonicalSpki(unb64(o.seal_spki));
  return concat(utf8('chorus-approve/1'), u8(0), lpText(o.account), lpText(o.device_id), lp(seal));
}

/** `seal_approve`: the tag under that code (§4.9). */
export async function sealApprove(o: { a: string; account: string; device_id: string; seal_spki: string }): Promise<string> {
  o = record(o);
  const statement = approveStatement(o);
  return tagOf(await approveKey(o.a), statement);
}

/** `seal_approve_check`: whether that code made the tag. */
export async function sealApproveCheck(o: {
  a: string;
  account: string;
  device_id: string;
  seal_spki: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = approveStatement(o);
  return checkTag(statement, () => approveKey(o.a), o.tag);
}

/** The `request` statement, the holder's account id last (§4.9). */
function requestStatement(o: { account: string; device_id: string; seal_spki: string; holder: string }): Bytes {
  checkText(o.account);
  checkText(o.device_id);
  checkText(o.holder);
  const seal = canonicalSpki(unb64(o.seal_spki));
  return concat(
    utf8('chorus-recovery-request/1'),
    u8(0),
    lpText(o.account),
    lpText(o.device_id),
    lp(seal),
    lpText(o.holder),
  );
}

/** `seal_request`: the tag one holder checks (§4.9). */
export async function sealRequest(o: {
  a: string;
  account: string;
  device_id: string;
  seal_spki: string;
  holder: string;
}): Promise<string> {
  o = record(o);
  const statement = requestStatement(o);
  return tagOf(await approveKey(o.a), statement);
}

/** `seal_request_check`: whether it is this holder's tag under that code. */
export async function sealRequestCheck(o: {
  a: string;
  account: string;
  device_id: string;
  seal_spki: string;
  holder: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = requestStatement(o);
  return checkTag(statement, () => approveKey(o.a), o.tag);
}

/** The `proof` statement: the approved root's kid and signing key (§4.9). */
function proofStatement(o: { account: string; device_id: string; root_kid: string; sign_spki: string }): Bytes {
  checkText(o.account);
  checkText(o.device_id);
  checkText(o.root_kid);
  // `ProofTag::statement` judges the signing key before the texts (F4 A5)
  const sign = canonicalSpki(unb64(o.sign_spki));
  return concat(
    utf8('chorus-approved/1'),
    u8(0),
    lpText(o.account),
    lpText(o.device_id),
    lpText(o.root_kid),
    lp(sign),
  );
}

/** `seal_proof`: the tag written beside the root wrap (§4.9). */
export async function sealProof(o: {
  a: string;
  account: string;
  device_id: string;
  root_kid: string;
  sign_spki: string;
}): Promise<string> {
  o = record(o);
  const statement = proofStatement(o);
  return tagOf(await approveKey(o.a), statement);
}

/** `seal_proof_check`: whether the code made it for that root. */
export async function sealProofCheck(o: {
  a: string;
  account: string;
  device_id: string;
  root_kid: string;
  sign_spki: string;
  tag: string;
}): Promise<boolean> {
  o = record(o);
  const statement = proofStatement(o);
  return checkTag(statement, () => approveKey(o.a), o.tag);
}
