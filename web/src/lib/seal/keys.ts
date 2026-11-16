// A held symmetric key as the document says a browser keeps one (ENCRYPTION.md §4.10, §4.9): the
// key id beside two non-extractable AES-256-GCM handles derived from the secret, `seal` and `wrap`.
//
// `importSecret` is the only place in this module that sees a raw symmetric secret, and it does not
// keep it: the secret goes to HKDF, the two derived keys are imported non-extractable, and the bytes
// are dropped. Everything else works on the handle, so an app can keep a key across reloads by
// structured-cloning the handle into IndexedDB (`CryptoKey` is cloneable) without ever storing a
// secret it could export.

import { b64 } from './bytes';
import type { Bytes } from './bytes';
import { hkdf, importAesKey, key32 } from './crypto';

/**
 * A held symmetric key (§4.10): what a device keeps for one key id.
 *
 * - `seal` is `HKDF(S, "chorus/v1/seal")`: it creates and opens a `k` envelope's ciphertext, and
 *   opens a `w` envelope's content key.
 * - `wrap` is `HKDF(S, "chorus/v1/wrap")`: the key of the symmetric wraps this key appears in.
 *
 * Both are non-extractable and usable for encrypt and decrypt, so a handle seals as well as opens.
 * The shape is a plain object, so a structured clone (IndexedDB, a service worker message) carries
 * the two `CryptoKey`s and the id, not their bytes.
 */
export interface SealKey {
  /** `kid(S)`: 22 base64url characters (§4.9). The only identity an envelope names. */
  readonly kid: string;
  readonly seal: CryptoKey;
  readonly wrap: CryptoKey;
}

/**
 * A held key from its 32-byte secret: the one place a raw symmetric secret is seen, and it is not
 * kept. `bad_length` for anything but 32 bytes (§4.9).
 */
export async function importSecret(secret: Bytes): Promise<SealKey> {
  key32(secret);
  const [sealBits, wrapBits, kidBits] = await Promise.all([
    hkdf(secret, 'chorus/v1/seal'),
    hkdf(secret, 'chorus/v1/wrap'),
    hkdf(secret, 'chorus/v1/kid'),
  ]);
  const [seal, wrap] = await Promise.all([
    importAesKey(sealBits, ['encrypt', 'decrypt']),
    importAesKey(wrapBits, ['encrypt', 'decrypt']),
  ]);
  return { kid: b64(kidBits.slice(0, 16)), seal, wrap };
}

/**
 * The `seal` key of a 32-byte secret, without the `wrap` handle or the key id: what opening a `w`
 * envelope needs of the content key it just unwrapped. A writer's handle carries all three; an
 * opener that used `importSecret` would derive a kid and a wrap key it never reads.
 */
export async function sealKeyOf(secret: Bytes): Promise<CryptoKey> {
  return importAesKey(await hkdf(key32(secret), 'chorus/v1/seal'), ['decrypt']);
}

/**
 * The kid a 32-byte secret has, without building a handle: identity only, no key material leaves
 * here either (`kid` is public by design, §4.9).
 */
export async function kidOf(secret: Bytes): Promise<string> {
  return b64((await hkdf(key32(secret), 'chorus/v1/kid')).slice(0, 16));
}
