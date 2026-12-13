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

const uploaded: string[] = [];

vi.mock('./persist', () => ({
  pendingBlobs: async () => store.uploads.map((u) => ({ ...u })), // what a read of IndexedDB gives
  queueBlob: async () => {},
  uploadedBlob: async (hash: string) => {
    uploaded.push(hash);
    store.uploads = store.uploads.filter((u) => u.hash !== hash);
  },
  blockBlob: async (hash: string, code: string, message: string, at: number) => {
    const u = store.uploads.find((x) => x.hash === hash);
    if (u) u.blocked = { code, message, at };
  },
  releaseUpgradedBlobs: vi.fn(async (account: string) => {
    for (const u of store.uploads) {
      if (u.account_id === account && u.blocked?.code === 'upgrade_required') delete u.blocked;
    }
  }),
  retryBlob: async (hash: string) => {
    const u = store.uploads.find((x) => x.hash === hash);
    if (u) delete u.blocked;
  },
  blockedBlobs: async () => store.uploads.filter((u) => u.blocked),
  onBehalf: () => ({ owner: 'upload', store: '' }),
  fenceHolds: async () => true,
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

const { flushUploads, retryUpload } = await import('./uploads');
const persist = await import('./persist');

const file = (hash: string): Upload => ({ hash, blob: new Blob([new Uint8Array(4)]), mime: 'image/png', account_id: 'a' });
const device = { account_id: 'a', session: 'token' } as never;
const refusal = (status: number, code: string, message: string) =>
  new Response(JSON.stringify({ error: { code, message, retry: false } }), { status });

beforeEach(async () => {
  store.uploads = [];
  answers.length = 0;
  uploaded.length = 0;
  await flushUploads(device, true);
});

describe('uploads the server refuses for good', () => {
  it('releases both files before the first network failure, with no second welcome', async () => {
    vi.useFakeTimers();
    try {
      store.uploads = ['photo', 'thumb'].map(hash => ({
        ...file(hash), blocked: { code: 'upgrade_required', message: 'update', at: 1 },
      }));
      answers.push(new Response(null, { status: 503 }), new Response(), new Response());
      await flushUploads(device, true);
      expect(store.uploads.map(u => u.blocked)).toEqual([undefined, undefined]);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(uploaded).toEqual(['photo', 'thumb']);
    } finally {
      vi.useRealTimers();
    }
  });

  it('drains a welcome received while another flush is reading the queue', async () => {
    store.uploads = [{ ...file('photo'), blocked: { code: 'upgrade_required', message: 'update', at: 1 } }];
    answers.push(new Response());
    await Promise.all([flushUploads(device), flushUploads(device, true)]);
    expect(uploaded).toEqual(['photo']);
  });

  it('a file retried while another is on its way goes in the same flush', async () => {
    store.uploads = [file('photo'), { ...file('big'), blocked: { code: 'quota', message: 'full', at: 1 } }];
    answers.push(new Response(), new Response());
    const first = flushUploads(device);
    for (let i = 0; i < 4; i++) await Promise.resolve(); // it has read the queue
    await retryUpload('big', device);
    void flushUploads(device);
    await first;
    expect(uploaded).toEqual(['photo', 'big']);
  });

  it('stops ordinary flushes too after a read-only welcome', async () => {
    store.uploads = [file('photo')];
    answers.push(new Response());
    await flushUploads(device, false);
    await flushUploads(device);
    expect(uploaded).toEqual([]);
    await flushUploads(device, true);
    expect(uploaded).toEqual(['photo']);
  });

  it('retries a failed release transaction before any send without another welcome', async () => {
    vi.useFakeTimers();
    try {
      store.uploads = [{ ...file('photo'), blocked: { code: 'upgrade_required', message: 'update', at: 1 } }];
      answers.push(new Response());
      vi.mocked(persist.releaseUpgradedBlobs).mockRejectedValueOnce(new Error('aborted'));
      await flushUploads(device, true);
      expect(answers).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(uploaded).toEqual(['photo']);
    } finally {
      vi.useRealTimers();
    }
  });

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
    expect(uploaded).toEqual([small.hash]); // the file behind it really went
    expect(answers).toHaveLength(0); // and every answer it needed was used
  });

  it('are not sent again until the person retries them', async () => {
    const one = file('c'.repeat(64));
    one.blocked = { code: 'quota', message: 'over quota', at: 1 };
    store.uploads = [one];

    await flushUploads(device);
    expect(answers).toHaveLength(0); // nothing was asked of the server

    await persist.retryBlob(one.hash, persist.onBehalf('upload'));
    answers.push(new Response(null, { status: 404 }), new Response(null, { status: 201 }));
    await flushUploads(device);
    expect(one.blocked).toBeUndefined();
  });

  it('for an out-of-date Chorus go by themselves once it is updated, and no other refusal does', async () => {
    const waited = file('1'.repeat(64));
    waited.blocked = { code: 'upgrade_required', message: 'Update Chorus to keep switching and posting', at: 1 };
    const big = file('2'.repeat(64));
    big.blocked = { code: 'quota', message: 'over quota', at: 1 };
    const another = { ...file('3'.repeat(64)), account_id: 'b', blocked: { code: 'upgrade_required', message: 'x', at: 1 } };
    store.uploads = [waited, big, another];

    await flushUploads(device); // still out of date: nothing is asked
    expect(waited.blocked?.code).toBe('upgrade_required');

    answers.push(new Response(null, { status: 404 }), new Response(null, { status: 201 }));
    await flushUploads(device, true);
    expect(uploaded).toEqual([waited.hash]);
    expect(big.blocked?.code).toBe('quota');
    expect(another.blocked?.code).toBe('upgrade_required');
    expect(answers).toHaveLength(0);
  });

  it('a 409 is a race with another tab, not a refusal: it is retried, not set aside', async () => {
    const one = file('d'.repeat(64));
    store.uploads = [one];
    answers.push(new Response(null, { status: 404 }), new Response(JSON.stringify({ error: { code: 'conflict', retry: false } }), { status: 409 }));

    await flushUploads(device);
    expect(one.blocked).toBeUndefined();
    expect(uploaded).toEqual([]); // the 409 was not a completion

    // and the queue really retries it: the next flush sends the bytes and finishes
    answers.push(new Response(null, { status: 404 }), new Response(null, { status: 201 }));
    await flushUploads(device);
    expect(uploaded).toEqual([one.hash]);
    expect(answers).toHaveLength(0);
  });

  it('a quota HEAD without a body is set aside and the queue moves on', async () => {
    const refused = file('a'.repeat(64));
    const next = file('b'.repeat(64));
    store.uploads = [refused, next];
    // a HEAD carries no body: the status alone says the quota refused it, and it is already dropped
    answers.push(new Response(null, { status: 507 }), new Response(null, { status: 404 }), new Response(null, { status: 201 }));

    await flushUploads(device);

    expect(refused.blocked?.code).toBe('quota');
    expect(next.blocked).toBeUndefined();
    expect(uploaded).toEqual([next.hash]); // the file behind it went in the same pass
    expect(answers).toHaveLength(0);
  });

  it('a refused HEAD is set aside with its reason, not counted as uploaded', async () => {
    const one = file('f'.repeat(64));
    store.uploads = [one];
    answers.push(refusal(403, 'suspended', 'suspended'));

    await flushUploads(device);

    expect(one.blocked?.code).toBe('suspended');
    expect(uploaded).toEqual([]); // nothing was finalized
    expect(answers).toHaveLength(0);
  });

  it('is not finished while the server reports an offset at the end it never stored', async () => {
    // the crash a HEAD can meet: the row reached the size, the part was never promoted, so 206 with
    // the end as the offset means "start again", not "done"
    const one = { hash: 'e'.repeat(64), blob: new Blob([new Uint8Array(8)]), mime: 'image/png', account_id: 'a' };
    store.uploads = [one];
    answers.push(new Response(null, { status: 206, headers: { 'upload-offset': '8' } }), new Response(null, { status: 201 }));

    await flushUploads(device);

    expect(uploaded).toEqual([one.hash]); // only after the whole file was sent
    expect(answers).toHaveLength(0); // the PUT happened
    expect(store.uploads).toHaveLength(0);
  });
});
