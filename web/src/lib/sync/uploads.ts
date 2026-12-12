// Blobs are persisted before the message op is queued. HEAD gives the resume offset after a
// reload or server restart; the server verifies the content hash on the last PUT.
import { apiBase } from './device';
import { apiFetch, RateLimitedError } from '../http';
import { keepBlob } from './blobs';
import {
  blockBlob,
  fenceHolds,
  onBehalf,
  pendingBlobs,
  queueBlob,
  releaseUpgradedBlobs,
  retryBlob,
  uploadedBlob,
  type BlobUpload,
  type DeviceRecord,
} from './persist';

const CHUNK = 4 * 1024 * 1024;
interface Queue {
  device: DeviceRecord;
  writable: boolean;
  welcome: boolean;
  /** asked again while it was sending: the queue is read once more */
  again?: boolean;
  running?: Promise<void>;
  retry?: ReturnType<typeof setTimeout>;
}
const queues = new Map<string, Queue>();

/** A refusal the uploader must not retry by itself: the server answered `retry: false` (a quota, a
 * suspension, a file too large). {@link flushUploads} sets the upload aside, keeps its bytes and
 * goes on with the others; Sync issues shows it with Retry. */
export class UploadRefused extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = 'UploadRefused';
  }
}

/** Why the server refused, when retrying cannot help: its `error.retry` is false. A 409 is another
 * tab advancing the same upload (the offset is re-read next time), a 408 or a 429 is worth waiting
 * for — those and 5xx come back as `null` and are retried as before. */
async function refused(response: Response): Promise<UploadRefused | null> {
  if (response.status === 409 || response.status === 408 || response.status === 429) return null;
  const body = (await response.json().catch(() => null)) as
    | { error?: { code?: string; message?: string; retry?: boolean } }
    | null;
  const error = body?.error;
  if (!error || error.retry !== false) return null;
  return new UploadRefused(error.code ?? `http_${response.status}`, error.message ?? `Blob PUT: ${response.status}`);
}

export async function hashBlob(blob: Blob): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer()));
  return [...digest].map((b) => b.toString(16).padStart(2, '0')).join('');
}

export async function imageThumbnail(file: File): Promise<Blob | null> {
  if (!file.type.startsWith('image/')) return null;
  try {
    const image = await createImageBitmap(file);
    const scale = Math.min(1, 480 / Math.max(image.width, image.height));
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(image.width * scale));
    canvas.height = Math.max(1, Math.round(image.height * scale));
    canvas.getContext('2d')?.drawImage(image, 0, 0, canvas.width, canvas.height);
    image.close();
    return await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, 'image/webp', 0.8));
  } catch {
    return null; // a file attachment still works when this browser cannot decode its image
  }
}

/** Stage a file for `accountId`'s upload. The fence is taken now, before the bytes are read: a file
 * whose staging began before the copy was erased is not put into what replaced it (FenceLost). */
export async function stageBlob(blob: Blob, mime: string, accountId: string): Promise<BlobUpload> {
  const fence = onBehalf('upload', { account: accountId });
  const upload = { hash: await hashBlob(blob), blob, mime: mime || 'application/octet-stream', account_id: accountId };
  await queueBlob(upload, fence);
  return upload;
}

async function send(upload: BlobUpload, dev: DeviceRecord, queue: Queue): Promise<boolean> {
  const url = `${apiBase()}/blobs/${upload.hash}`;
  const auth = { authorization: `Bearer ${dev.session}` };
  const head = await apiFetch(url, { method: 'HEAD', headers: auth });
  // 200: stored and readable - the caller uploaded it or holds it, including a re-send after a
  // restore (SYNC.md §7.3). A 403 is not an answer this endpoint gives any more; treating it as
  // done dropped a file the server had refused.
  if (head.status === 200) return true;
  // A HEAD carries no body, so a refusal's reason cannot be read from it: a 507 is the quota (the
  // server has already dropped the refused upload), so set the file aside instead of stalling the
  // queue for ten seconds and sending a chunk that can only be refused again.
  if (head.status === 507) throw new UploadRefused('quota', 'over quota');
  if (head.status !== 404 && head.status !== 206) {
    const why = await refused(head);
    if (why) throw why;
    throw new Error(`Blob HEAD: ${head.status}`);
  }
  const resume = head.status === 206 ? head.headers.get('upload-offset') : '0';
  if (resume === null) throw new Error('Blob HEAD: no upload offset');
  let offset = Number(resume);
  if (!Number.isSafeInteger(offset) || offset < 0 || offset > upload.blob.size) throw new Error('Invalid upload offset');
  // An offset at the end of the file is not proof the upload finished: the server's row reaches the
  // size when the last chunk is claimed, before it is written, hashed and promoted, and a crash
  // between those leaves the file unfinished while HEAD answers the size. Beginning again from zero
  // is always allowed (the server truncates the part and verifies it this time); treating the 206 as
  // done dropped the file from the queue with nothing stored.
  if (head.status === 206 && offset === upload.blob.size) offset = 0;
  while (offset < upload.blob.size) {
    if (!queue.writable) return false;
    const end = Math.min(offset + CHUNK, upload.blob.size);
    const response = await apiFetch(url, {
      method: 'PUT',
      headers: { ...auth, 'content-range': `bytes ${offset}-${end - 1}/${upload.blob.size}`, 'content-type': upload.mime },
      body: upload.blob.slice(offset, end),
    });
    if (response.status === 409) {
      // Another tab may have advanced this upload. Re-read its offset on the next attempt.
      throw new Error('Blob upload offset changed');
    }
    if (response.status !== 202 && response.status !== 201 && response.status !== 200) {
      const why = await refused(response);
      if (why) throw why;
      throw new Error(`Blob PUT: ${response.status}`);
    }
    offset = end;
  }
  return true;
}

/** Send what waits. `mayWrite`: the server has just welcomed this device without `read_only`, so a
 * file it refused only because this browser's Chorus was out of date goes by itself, as the core
 * sends again what was written then (IDENTITY §11.2). Other refusals wait for the person's Retry. */
export async function flushUploads(dev: DeviceRecord | null, mayWrite?: boolean): Promise<void> {
  if (!dev) return;
  const key = JSON.stringify([dev.account_id, dev.device_id]);
  const queue: Queue = queues.get(key) ?? { device: dev, writable: false, welcome: false };
  if (mayWrite === false) {
    queue.writable = queue.welcome = false;
    clearTimeout(queue.retry);
    if (!queue.running) queues.delete(key);
    return;
  }
  if (mayWrite === undefined && !queue.writable) return;
  queues.set(key, queue);
  queue.device = dev;
  if (mayWrite !== undefined) {
    queue.writable = mayWrite;
    queue.welcome = mayWrite;
  }
  if (queue.running) {
    queue.again = true;
    return queue.running;
  }
  clearTimeout(queue.retry);
  queue.running = drain(queue, key);
  return queue.running;
}

async function drain(queue: Queue, key: string): Promise<void> {
  try {
    do {
      queue.again = false;
      const dev = queue.device;
      const fence = onBehalf('upload', { account: dev.account_id, device: dev.device_id });
      if (queue.welcome) {
        queue.welcome = false;
        try {
          await releaseUpgradedBlobs(dev.account_id, fence);
        } catch (error) {
          queue.welcome = queue.writable;
          throw error;
        }
      }
      if (!(await fenceHolds(fence))) return;
      for (const upload of await pendingBlobs()) {
        if (!queue.writable || queue.welcome) break;
        if (upload.account_id !== dev.account_id || upload.blocked) continue;
        try {
          if (!(await send(upload, dev, queue))) break;
        } catch (error) {
          if (error instanceof UploadRefused) {
            // nothing waiting will help: set it aside with the reason, keep the bytes, and let the
            // files behind it go (Sync issues offers Retry once the quota or the suspension changes)
            await blockBlob(upload.hash, error.code, error.message, Date.now(), fence);
            continue;
          }
          throw error;
        }
        // keep this browser's copy for offline viewing before the queued one goes (the offline cache
        // is not IndexedDB: the fence is read right before, so an erased copy gets no file back)
        if (!(await fenceHolds(fence))) break;
        await keepBlob(upload.hash, upload.blob, upload.mime);
        await uploadedBlob(upload.hash, fence);
      }
    } while (queue.writable && (queue.welcome || queue.again));
  } catch (error) {
    console.warn('Blob upload paused; will retry', error);
    // a rate-limited chunk waits as long as the server asked, if that's longer
    const wait = error instanceof RateLimitedError ? Math.max(10_000, error.retryAfterMs) : 10_000;
    if (queue.writable) queue.retry = setTimeout(() => void flushUploads(queue.device), wait);
  } finally {
    queue.running = undefined;
    if (!queue.writable) queues.delete(key);
  }
}

/** Try a refused upload again (the person's Retry in Sync issues). Only the syncing tab sends:
 * `sync.flushFiles` next. */
export async function retryUpload(hash: string, dev: DeviceRecord | null): Promise<void> {
  await retryBlob(hash, onBehalf('upload', dev ? { account: dev.account_id } : {}));
}
