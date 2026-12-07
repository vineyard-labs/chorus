// A held symmetric key as the document says a browser keeps one (ENCRYPTION.md §4.10, §4.9): the
// key id beside two AES-256-GCM handles derived from the secret, `seal` and `wrap`, each one an
// opaque handle of its purpose (`handles.ts`).
//
// `importSecret` is the only place in this module that sees a raw symmetric secret, and it does not
// keep it: the secret goes to HKDF, the derived keys are imported non-extractable, and the bytes
// are dropped. Everything else works on the handles; the keyring keeps the key beside its purpose
// (§4.10) and rebuilds the handle on every read, because a structured clone of a handle is a handle
// no constructor made.

import type { Bytes } from './bytes';
import { deriveAesHandle, kidSecret, key32 } from './crypto';
import { inputs } from './boundary';
import { issueHeld } from './handles';
import type { ContentHandle, SealHandle, WrapHandle } from './handles';

/**
 * A held symmetric key (§4.10): what a device keeps for one key id.
 *
 * - `seal` is `HKDF(S, "chorus/v1/seal")`: it creates and opens a `k` envelope's ciphertext, and
 *   opens a `w` envelope's content key.
 * - `wrap` is `HKDF(S, "chorus/v1/wrap")`: the key of the symmetric wraps this key appears in.
 *
 * Both are non-extractable and usable for encrypt and decrypt, so a handle seals as well as opens.
 * The two handles are opaque: their keys are not reachable from outside the module, so a caller can
 * hold a key and use it for exactly what its purpose allows.
 *
 * The three parts are one object, frozen and registered when it is issued (by `importSecret`, or by
 * the keyring when it reads a validated record back): a handle shows its purpose but not its
 * secret, so every operation and the keyring take only an issued key, never one assembled from the
 * parts of two (`bad_key`; `bad_input` on the keyring's `putKey`).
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
  // the secret is copied inside the scope that clears it, before anything awaits (laneB F5)
  const i = inputs();
  try {
    const owned = key32(i.bytes(secret));
    const [seal, wrap, kid] = await Promise.all([
      deriveAesHandle('seal', owned, 'chorus/v1/seal', ['encrypt', 'decrypt']),
      deriveAesHandle('wrap', owned, 'chorus/v1/wrap', ['encrypt', 'decrypt']),
      kidSecret(owned),
    ]);
    return issueHeld(kid, seal, wrap);
  } finally {
    i.clear();
  }
}

/**
 * The `seal` handle of a 32-byte secret, without the `wrap` handle or the key id: what opening a
 * `w` envelope needs of the content key it just unwrapped. A writer's handle carries all three; an
 * opener that used `importSecret` would derive a kid and a wrap key it never reads.
 */
export async function sealKeyOf(secret: Bytes, usage: 'encrypt' | 'decrypt' = 'decrypt'): Promise<SealHandle> {
  return deriveAesHandle('seal', key32(secret), 'chorus/v1/seal', [usage]);
}

/**
 * A `w` envelope's content key as a one-use handle: `HKDF(D, "chorus/v1/seal")` with `encrypt` when
 * sealing and `decrypt` when opening. It is not an audience key: it has no kid and no wrap half, so
 * it can neither be listed as one nor wrap anything.
 */
export async function contentKey(secret: Bytes, usage: 'encrypt' | 'decrypt'): Promise<ContentHandle> {
  const i = inputs();
  try {
    const owned = key32(i.bytes(secret));
    const use = i.text(usage);
    if (use !== 'encrypt' && use !== 'decrypt') throw i.fail();
    return await deriveAesHandle('content', owned, 'chorus/v1/seal', [use]);
  } finally {
    i.clear();
  }
}

/**
 * The kid a 32-byte secret has, without building a handle: identity only, no key material leaves
 * here either (`kid` is public by design, §4.9).
 */
export async function kidOf(secret: Bytes): Promise<string> {
  const i = inputs();
  try {
    return await kidSecret(i.bytes(secret));
  } finally {
    i.clear();
  }
}
