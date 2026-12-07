// The file layout of ENCRYPTION.md §3.6 and its cipher: a padded plain file cut into 65 536-byte
// chunks, each AES-256-GCM under `prefix ‖ u32be(index) ‖ last`, with `"CHF1"` as associated data.
//
// The plan and the parse live here rather than coming back from wasm: a file can be many megabytes
// and the blob is already in memory, so shuttling base64 across the boundary would double it. The
// `file_plan_*`, `file_seal_*` and `file_open_*` vectors hold this to the same bytes as core, and
// `seal.test.ts` compares the plan with the wasm export for the same inputs.

import { b64, clearBytes, u32be, unb64, unb64Len, utf8 } from './bytes';
import type { Bytes } from './bytes';
import { aesOpen, aesSeal, deriveAesHandle, key32, sha256Text } from './crypto';
import { isPaddedLen, MAX_PADDED, pad, paddedLen, unpad } from './pad';
import { SealError } from './errors';

export const CHUNK = 65_536;
const PREFIX_LEN = 7;
const HEADER_LEN = 4 + PREFIX_LEN;
const TAG_LEN = 16;
const MAGIC = utf8('CHF1');
const MAX_CHUNKS = 2 ** 32;
export { MAX_PADDED };

export interface FileChunkPlan {
  index: number;
  last: boolean;
  nonce: Bytes;
  plain: [number, number];
  blob: [number, number];
}

export interface FilePlan {
  padded_len: number;
  blob_len: number;
  chunks: FileChunkPlan[];
}

/** The 12-byte nonce of chunk `i`: the 7-byte prefix, `u32be(i)`, the last flag. */
function chunkNonce(prefix: Bytes, i: number, last: boolean): Bytes {
  const nonce = new Uint8Array(12);
  nonce.set(prefix);
  nonce.set(u32be(i), PREFIX_LEN);
  nonce[11] = last ? 1 : 0;
  return nonce;
}

/** The chunk plan of a padded file of `padded` bytes; the padded length is never empty. */
export function chunkPlan(padded: number, prefix: Bytes): FilePlan {
  if (prefix.length !== PREFIX_LEN) throw new SealError('bad_length');
  // a length that is negative, fractional, NaN or over 4 GiB is refused before any allocation
  if (!Number.isSafeInteger(padded) || padded <= 0 || padded > MAX_PADDED) throw new SealError('bad_size');
  const count = Math.ceil(padded / CHUNK);
  if (count === 0 || count > MAX_CHUNKS) throw new SealError('bad_size');
  const chunks: FileChunkPlan[] = [];
  for (let i = 0; i < count; i++) {
    const last = i + 1 === count;
    const start = i * CHUNK;
    const end = last ? padded : start + CHUNK;
    const bstart = HEADER_LEN + start + i * TAG_LEN;
    chunks.push({
      index: i,
      last,
      nonce: chunkNonce(prefix, i, last),
      plain: [start, end],
      blob: [bstart, bstart + (end - start) + TAG_LEN],
    });
  }
  return { padded_len: padded, blob_len: HEADER_LEN + padded + TAG_LEN * count, chunks };
}

/** The plan for sealing a plain file of `len` bytes: pad it, then cut it in chunks. */
export function filePlan(len: number, prefix: Bytes): FilePlan {
  // a plain-file length is a count of bytes: a negative, fractional or NaN length is `bad_size`,
  // not a request to plan a 32-byte file (padding a negative length would round it up to 32)
  if (!Number.isSafeInteger(len) || Object.is(len, -0) || len < 0) throw new SealError('bad_size');
  return chunkPlan(paddedLen(len), prefix);
}

export interface FileSealInput {
  file_key: string;
  thumb: boolean;
  prefix: string;
  plain: string;
}

export interface FileSealed {
  blob: string;
  size: number;
  hash: string;
}

/** Seal a whole file: pad, chunk, encrypt; `hash` is the SHA-256 of the blob (§3.6). */
export async function fileSeal(input: FileSealInput): Promise<FileSealed> {
  const { file_key, thumb, prefix: prefixB64, plain: plainB64 } = input;
  const key = unb64(file_key);
  let plain: Bytes | undefined;
  let padded: Bytes | undefined;
  try {
    key32(key);
    // the thumbnail flag is read before the next input is decoded (F4 stage 0, core's order)
    if (typeof thumb !== 'boolean') throw new SealError('bad_input');
    // judged by its text's length before its alphabet, as core's `unb64_arr` (lbf4 H1)
    const prefix = unb64Len(prefixB64, PREFIX_LEN);
    plain = unb64(plainB64);
    const plan = filePlan(plain.length, prefix);
    const k = await deriveAesHandle('content', key, thumb ? 'chorus/v1/thumb' : 'chorus/v1/file', ['encrypt']);
    key.fill(0);
    padded = pad(plain);
    plain.fill(0);
    plain = undefined;
    const blob = new Uint8Array(plan.blob_len);
    blob.set(MAGIC, 0);
    blob.set(prefix, MAGIC.length);
    for (const chunk of plan.chunks) {
      const ct = await aesSeal(k, chunk.nonce, padded.subarray(chunk.plain[0], chunk.plain[1]), MAGIC);
      blob.set(ct, chunk.blob[0]);
    }
    return { blob: b64(blob), size: blob.length, hash: await sha256Text(blob) };
  } finally {
    clearBytes(key, plain, padded);
  }
}

export interface FileOpenInput {
  file_key: string;
  thumb: boolean;
  blob: string;
}

/** Cut a blob into its chunks; the last flag goes to the last chunk the blob holds. */
function parseBlob(blob: Bytes): { prefix: Bytes; plan: FilePlan } {
  if (blob.length < HEADER_LEN) throw new SealError('bad_header');
  for (let i = 0; i < MAGIC.length; i++) {
    if (blob[i] !== MAGIC[i]) throw new SealError('bad_header');
  }
  const prefix = blob.slice(4, HEADER_LEN);
  const body = blob.length - HEADER_LEN;
  const sealed = CHUNK + TAG_LEN;
  const count = Math.ceil(body / sealed);
  const tail = body - (count - 1) * sealed;
  if (count === 0 || tail <= TAG_LEN) throw new SealError('bad_file');
  const padded = body - count * TAG_LEN;
  if (!isPaddedLen(padded)) throw new SealError('bad_size');
  return { prefix, plan: chunkPlan(padded, prefix) };
}

/** Open a whole file: `open_failed` when a chunk does not open (§3.6). */
export async function fileOpen(input: FileOpenInput): Promise<string> {
  const { file_key, thumb, blob: blobB64 } = input;
  const key = unb64(file_key);
  let padded: Bytes | undefined;
  let plain: Bytes | undefined;
  try {
    key32(key);
    // the thumbnail flag is read before the next input is decoded (F4 stage 0, core's order)
    if (typeof thumb !== 'boolean') throw new SealError('bad_input');
    const blob = unb64(blobB64);
    const { plan } = parseBlob(blob);
    const k = await deriveAesHandle('content', key, thumb ? 'chorus/v1/thumb' : 'chorus/v1/file', ['decrypt']);
    key.fill(0);
    padded = new Uint8Array(plan.padded_len);
    for (const chunk of plan.chunks) {
      const chunkPlain = await aesOpen(k, chunk.nonce, blob.subarray(chunk.blob[0], chunk.blob[1]), MAGIC);
      padded.set(chunkPlain, chunk.plain[0]);
      chunkPlain.fill(0);
    }
    plain = unpad(padded);
    return b64(plain);
  } finally {
    clearBytes(key, padded, plain);
  }
}
