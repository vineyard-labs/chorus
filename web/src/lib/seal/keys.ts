// A held symmetric key as the document says a browser keeps one (ENCRYPTION.md §4.10, §4.9): the
// key id beside two non-extractable AES-256-GCM handles derived from the secret, `seal` and `wrap`,
// each carrying its purpose (`handles.ts`).
//
// `importSecret` is the only place in this module that sees a raw symmetric secret, and it does not
// keep it: the secret goes to HKDF, the derived keys are imported non-extractable, and the bytes
// are dropped. Everything else works on the handles, so an app can keep a key across reloads by
// structured-cloning the handle into IndexedDB (`CryptoKey` is cloneable) without ever storing a
// secret it could export.

import { b64 } from './bytes';
import type { Bytes } from './bytes';
import { hkdf, key32 } from './crypto';
import { aesHandle } from './handles';
import type { ContentHandle, SealHandle, WrapHandle } from './handles';

/**
 * A held symmetric key (§4.10): what a device keeps for one key id.
 *
 * - `seal` is `HKDF(S, "chorus/v1/seal")`: it creates and opens a `k` envelope's ciphertext, and
 *   opens a `w` envelope's content key.
 * - `wrap` is `HKDF(S, "chorus/v1/wrap")`: the key of the symmetric wraps this key appears in.
 *
 * Both are non-extractable and usable for encrypt and decrypt, so a handle seals as well as opens.
 * The shape is a plain object, so a structured clone (IndexedDB, a service worker message) carries
 * the two handles and the id, not their bytes — and the handles carry their purpose with them.
 */
export interface SealKey {
  /** `kid(S)`: 22 base64url characters (§4.9). The only identity an envelope names. */
  readonly kid: string;
  readonly seal: SealHandle;
  readonly wrap: WrapHandle;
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
    aesHandle('seal', sealBits, ['encrypt', 'decrypt']),
    aesHandle('wrap', wrapBits, ['encrypt', 'decrypt']),
  ]);
  return { kid: b64(kidBits.slice(0, 16)), seal, wrap };
}

/**
 * The `seal` handle of a 32-byte secret, without the `wrap` handle or the key id: what opening a
 * `w` envelope needs of the content key it just unwrapped. A writer's handle carries all three; an
 * opener that used `importSecret` would derive a kid and a wrap key it never reads.
 */
export async function sealKeyOf(secret: Bytes, usage: 'encrypt' | 'decrypt' = 'decrypt'): Promise<SealHandle> {
  return aesHandle('seal', await hkdf(key32(secret), 'chorus/v1/seal'), [usage]);
}

/**
 * A `w` envelope's content key as a one-use handle: `HKDF(D, "chorus/v1/seal")` with `encrypt` when
 * sealing and `decrypt` when opening. It is not an audience key: it has no kid and no wrap half, so
 * it can neither be listed as one nor wrap anything.
 */
export async function contentKey(secret: Bytes, usage: 'encrypt' | 'decrypt'): Promise<ContentHandle> {
  return aesHandle('content', await hkdf(key32(secret), 'chorus/v1/seal'), [usage]);
}

/**
 * The kid a 32-byte secret has, without building a handle: identity only, no key material leaves
 * here either (`kid` is public by design, §4.9).
 */
export async function kidOf(secret: Bytes): Promise<string> {
  return b64((await hkdf(key32(secret), 'chorus/v1/kid')).slice(0, 16));
}
