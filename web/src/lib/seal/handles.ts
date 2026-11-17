// A held symmetric key as ENCRYPTION.md §4.10 keeps one: the `CryptoKey` beside the purpose it was
// derived for.
//
// The purpose is a field of the object, not something a caller infers, because two AES-256-GCM
// handles from the same secret — `seal` (HKDF "chorus/v1/seal") and `wrap` ("chorus/v1/wrap") —
// have the same type, the same algorithm and the same usages, so nothing else tells them apart. A
// swap would produce a `k` envelope no compliant reader can open (the ciphertext is under the wrong
// label); with the purpose carried here, `aesSeal` refuses the wrap handle and `wrapWith` refuses
// the seal one.
//
// The object is plain (`purpose` and `key`), so it survives the structured clone into IndexedDB
// next to its purpose, and a handle read back cannot be mistaken for the other kind. A `CryptoKey`
// itself still carries everything the run-time checks need: `aesSeal`/`aesOpen`/`wrapWith`/
// `unwrapWith` require AES-GCM, 256 bits, non-extractable and the usage they are about to use.

import type { Bytes } from './bytes';
import { SealError } from './errors';

/** What a held symmetric key is for (§4.10). No handle is usable for another purpose. */
export type KeyPurpose = 'seal' | 'wrap' | 'content';

/** A key handle: the purpose, and the non-extractable key itself. */
export interface PurposeHandle<P extends KeyPurpose> {
  readonly purpose: P;
  readonly key: CryptoKey;
}

/** `HKDF(S, "chorus/v1/seal")`: a `k` envelope's ciphertext, and a `w` envelope's content key. */
export type SealHandle = PurposeHandle<'seal'>;
/** `HKDF(S, "chorus/v1/wrap")`: the wraps a key appears in. */
export type WrapHandle = PurposeHandle<'wrap'>;
/** A `w` envelope's fresh content key: one use only, encrypt or decrypt. */
export type ContentHandle = PurposeHandle<'content'>;

/**
 * An AES-256-GCM handle from its 32 derived bytes, non-extractable, for `usages` only. This is the
 * one constructor: a handle built here always has an AES-256 key that cannot be exported.
 */
export async function aesHandle<P extends KeyPurpose>(
  purpose: P,
  raw: Bytes,
  usages: KeyUsage[],
): Promise<PurposeHandle<P>> {
  // core's api refuses a key that is not 32 bytes with `bad_length`, before any crypto
  if (raw.length !== 32) throw new SealError('bad_length');
  const key = await crypto.subtle.importKey('raw', raw, 'AES-GCM', false, usages);
  return { purpose, key };
}
