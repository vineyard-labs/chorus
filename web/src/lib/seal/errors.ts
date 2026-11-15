// Stable error codes of track E (ENCRYPTION.md §3, §4.9; fixtures/crypto/README.md).
//
// Core reports an `Error::code` string and the vectors match it exactly; the web does the same so
// a caller can switch on one vocabulary whether the answer came from wasm or from WebCrypto.
// Nothing here ever carries key material: a `SealError`'s message is its code.

export const SEAL_CODES = [
  'bad_base64',
  'bad_input',
  'bad_length',
  'bad_padding',
  'bad_envelope',
  'newer_version',
  'typo',
  'bad_code',
  'no_key',
  'open_failed',
  'bad_key',
  'bad_point',
  'redraw',
  'bad_signature',
  'bad_file',
  'bad_header',
  'bad_size',
  'not_enough',
  'no_subset',
  'unknown_label',
  'unknown_purpose',
  'too_long',
] as const;

export type SealCode = (typeof SEAL_CODES)[number];

const KNOWN = new Set<string>(SEAL_CODES);

export class SealError extends Error {
  readonly code: SealCode;

  constructor(code: SealCode) {
    super(code);
    this.name = 'SealError';
    this.code = code;
  }
}

/** Whether a string is one of the documented codes. */
export function isSealCode(text: string): text is SealCode {
  return KNOWN.has(text);
}

/**
 * Turn anything thrown into a `SealError`: a wasm binding throws a JS `Error` whose message is the
 * code, WebCrypto throws a `DOMException`, and this module throws `SealError` itself. A failure
 * that is not a documented code is a programming error, so it is rethrown rather than masked.
 */
export function toSealError(e: unknown): SealError {
  if (e instanceof SealError) return e;
  if (e instanceof Error && isSealCode(e.message)) return new SealError(e.message);
  throw e;
}

/** Decode a base64url argument, mapping the decode refusal to `bad_base64`. */
export function fail(code: SealCode): never {
  throw new SealError(code);
}
