// The uploader must not retry what the server refused for good (a quota, a suspension): that file
// is set aside with its reason, keeps its bytes, and the files behind it still go.

import { beforeEach, describe, expect, it, vi } from 'vitest';

const store = { uploads: [] as Upload[] };

interface Upload {
  hash: string;
  blob: Blob;
  mime: string;
  account_id: string;
  blocked?: { code: string; message: string; at: number };
}

vi.mock('./persist', () => ({
  pendingBlobs: async () => store.uploads,
  queueBlob: async () => {},
  uploadedBlob: async () => {},
  blockBlob: async (hash: string, code: string, message: string, at: number) => {
    const u = store.uploads.find((x) => x.hash === hash);
    if (u) u.blocked = { code, message, at };
  },
  retryBlob: async (hash: string) => {
    const u = store.uploads.find((x) => x.hash === hash);
    if (u) delete u.blocked;
  },
  blockedBlobs: async () => store.uploads.filter((u) => u.blocked),
}));
vi.mock('./blobs', () => ({ keepBlob: async () => {} }));
vi.mock('./device', () => ({ apiBase: () => 'http://server/api/v1' }));

const answers: Response[] = [];
vi.mock('../http', () => ({
  apiFetch: async () => {
    const next = answers.shift();
    if (!next) throw new Error('no answer left');
    return next;
  },
  RateLimitedError: class RateLimitedError extends Error {},
}));

const { flushUploads } = await import('./uploads');
const persist = await import('./persist');

const file = (hash: string): Upload => ({ hash, blob: new Blob([new Uint8Array(4)]), mime: 'image/png', account_id: 'a' });
const device = { account_id: 'a', session: 'token' } as never;
const refusal = (status: number, code: string, message: string) =>
  new Response(JSON.stringify({ error: { code, message, retry: false } }), { status });

beforeEach(() => {
  store.uploads = [];
  answers.length = 0;
});

describe('uploads the server refuses for good', () => {
  it('are set aside with the reason and do not hold up the files behind them', async () => {
    const big = file('a'.repeat(64));
    const small = file('b'.repeat(64));
    store.uploads = [big, small];
    // the big one: HEAD says start a new upload, the PUT is refused by quota
    answers.push(new Response(null, { status: 404 }), refusal(507, 'quota', 'over quota'));
    // the small one, behind it: HEAD then a completed PUT
    answers.push(new Response(null, { status: 404 }), new Response(null, { status: 201 }));

    await flushUploads(device);

    expect(big.blocked?.code).toBe('quota');
    expect(big.blocked?.message).toBe('over quota');
    expect(small.blocked).toBeUndefined();
  });

  it('are not sent again until the person retries them', async () => {
    const one = file('c'.repeat(64));
    one.blocked = { code: 'quota', message: 'over quota', at: 1 };
    store.uploads = [one];

    await flushUploads(device);
    expect(answers).toHaveLength(0); // nothing was asked of the server

    await persist.retryBlob(one.hash);
    answers.push(new Response(null, { status: 404 }), new Response(null, { status: 201 }));
    await flushUploads(device);
    expect(one.blocked).toBeUndefined();
  });

  it('a 409 is a race with another tab, not a refusal: it is retried, not set aside', async () => {
    const one = file('d'.repeat(64));
    store.uploads = [one];
    answers.push(new Response(null, { status: 404 }), new Response(JSON.stringify({ error: { code: 'conflict', retry: false } }), { status: 409 }));

    await flushUploads(device);
    expect(one.blocked).toBeUndefined();
  });
});
