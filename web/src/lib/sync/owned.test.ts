// Every IndexedDB write is fenced (SYNC §6.5, CLIENTS §4.1; Kimi r12 finding 2): a write made on
// behalf of an account — the device record a renewal saves, a staged upload, a device setting —
// carries the copy of the database the tab opened (and the device or account it was for), and its
// transaction aborts if a wipe or a new enrolment moved it. Work begun before another tab erased the
// signed-out copy and a new device enrolled therefore puts nothing back: not the old device record
// over the new one, not the old account's bytes. The real persist.ts, device.ts and uploads.ts over
// a fake IndexedDB the tabs share (browser.test.kit.ts); the server is a fake `apiFetch`.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, device, seededBrowser, settle, type FakeIdb } from './browser.test.kit';

beforeEach(() => {
  vi.useFakeTimers({ now: 1_800_000_000_000 });
  browser();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.resetModules();
});

type Answer = (path: string, body: unknown) => Promise<unknown>;

/** The real sync modules of tab `name`: `persist`, `device`, `uploads`, `keep`, with the server
 * answering through `answer` (by path). */
async function modulesOf(name: string, idb: FakeIdb, answer: Answer) {
  vi.resetModules();
  vi.doMock('idb', () => ({ openDB: (n: string, v: number, o: never) => idb.open(name, n, v, o) }));
  vi.doUnmock('./persist');
  vi.doUnmock('./device');
  vi.doUnmock('./uploads');
  vi.doMock('../http', () => ({
    apiFetch: async (url: string, init?: { body?: string }) => {
      const body = await answer(new URL(url, 'http://chorus.test').pathname, init?.body ? JSON.parse(init.body) : null);
      return new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } });
    },
    ApiError: class ApiError extends Error {},
    RateLimitedError: class RateLimitedError extends Error {},
  }));
  vi.doMock('./blobs', () => ({ keepBlob: async () => {}, forgetBlobs: async () => {} }));
  const persist = await import('./persist');
  const dev = await import('./device');
  const uploads = await import('./uploads');
  const keep = await import('./keep');
  return { persist, device: dev, uploads, keep };
}

/** Another tab erases the signed-out copy, and account a9 enrols a new device d9 (the real enrol). */
async function wipeAndEnrol(idb: FakeIdb): Promise<void> {
  const w = await modulesOf('W', idb, async (path) => {
    if (path.endsWith('/auth/redeem')) return { account_id: 'a9', is_admin: false, device_id: 'd9', short_id: '0b', session: 's9', expires_at: 0 };
    throw new Error(`unexpected ${path}`);
  });
  await w.persist.loadHead();
  await w.persist.wipe();
  await w.device.enrol('code', null, 'New browser');
  await settle();
  expect((idb.read('kv', 'device') as { device_id: string }).device_id).toBe('d9');
}

describe('nothing begun before a wipe is written after it (r12 finding 2)', () => {
  it('wipe_then_reenrol_does_not_admit_old_renewal', async () => {
    const { idb } = await seededBrowser();
    let answerSession: (v: unknown) => void = () => {};
    const a = await modulesOf('A', idb, async (path) => {
      if (path.endsWith('/auth/challenge')) return { nonce: 'n1', instance_id: 'i1' };
      if (path.endsWith('/auth/session')) return new Promise((r) => { answerSession = r; });
      throw new Error(`unexpected ${path}`);
    });
    await a.persist.loadHead();
    const keys = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify'])) as CryptoKeyPair;
    // A renews d1's session; the server's answer is slow
    const renewal = a.device.renew({ ...device, keys }).then(() => 'renewed', () => 'refused');
    await settle(10);
    // meanwhile another tab erases the copy and a9 enrols d9
    await wipeAndEnrol(idb);
    // the old renewal's answer comes now
    answerSession({ session: 's1-late', expires_at: 9, is_admin: false });
    await settle(20);
    expect(await renewal).toBe('refused');
    const stored = idb.read('kv', 'device') as { device_id: string; account_id: string; session: string };
    expect(stored).toMatchObject({ device_id: 'd9', account_id: 'a9', session: 's9' });
  });

  it('wipe_does_not_admit_a_pre_wipe_blob_stage', async () => {
    const { idb } = await seededBrowser();
    const a = await modulesOf('A', idb, async (path) => { throw new Error(`unexpected ${path}`); });
    await a.persist.loadHead();
    // a1's file is staged; reading its bytes (to hash them) is slow
    let read: (b: ArrayBuffer) => void = () => {};
    const file = { size: 3, type: 'image/png', arrayBuffer: () => new Promise<ArrayBuffer>((r) => { read = r; }) } as unknown as Blob;
    const staged = a.uploads.stageBlob(file, 'image/png', 'a1').then(() => 'staged', () => 'refused');
    await settle(10);
    await wipeAndEnrol(idb);
    read(new Uint8Array([1, 2, 3]).buffer);
    await settle(20);
    expect(await staged).toBe('refused');
    expect(idb.keys('blob_uploads')).toEqual([]); // no old bytes back in the erased copy
  });

  it('a device setting from before the wipe is not written into the new copy', async () => {
    const { idb } = await seededBrowser();
    const a = await modulesOf('A', idb, async (path) => { throw new Error(`unexpected ${path}`); });
    await a.persist.loadHead();
    await wipeAndEnrol(idb);
    // A (still showing the old copy) turns "keep everything" on
    const saved = await a.keep.setKeepEverything(true).then(() => 'saved', () => 'refused');
    await settle();
    expect(saved).toBe('refused');
    expect(idb.read('kv', 'setting:keep_everything')).toBeUndefined();
  });

  it('releases only upgrade refusals in the welcomed device and account transaction', async () => {
    const { idb } = await seededBrowser();
    const { persist } = await modulesOf('A', idb, async () => ({}));
    await persist.loadHead();
    const fence = persist.onBehalf('upload', { account: device.account_id, device: device.device_id });
    for (const [hash, code] of [['photo', 'upgrade_required'], ['thumb', 'upgrade_required'], ['big', 'quota']]) {
      await persist.queueBlob({ hash, mime: 'image/png', blob: new Blob(['x']), account_id: device.account_id,
        blocked: { code, message: 'refused', at: 1 } }, fence);
    }
    const wrong = persist.onBehalf('upload', { account: device.account_id, device: 'other' });
    await expect(persist.releaseUpgradedBlobs(device.account_id, wrong)).rejects.toThrow();
    expect(await persist.blockedBlobs()).toHaveLength(3);
    await persist.releaseUpgradedBlobs(device.account_id, fence);
    expect((await persist.blockedBlobs()).map(row => row.hash)).toEqual(['big']);
    expect(await persist.pendingBlobs()).toHaveLength(3);
  });

  it('writes for the copy a tab opened still land', async () => {
    const { idb } = await seededBrowser();
    const a = await modulesOf('A', idb, async (path) => {
      if (path.endsWith('/auth/challenge')) return { nonce: 'n1', instance_id: 'i1' };
      if (path.endsWith('/auth/session')) return { session: 's2', expires_at: 9, is_admin: false };
      throw new Error(`unexpected ${path}`);
    });
    await a.persist.loadHead();
    const keys = (await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify'])) as CryptoKeyPair;
    await a.device.renew({ ...device, keys });
    expect((idb.read('kv', 'device') as { session: string }).session).toBe('s2');
    const file = new Blob([new Uint8Array([4, 5, 6])], { type: 'image/png' });
    const up = await a.uploads.stageBlob(file, 'image/png', 'a1');
    expect(idb.keys('blob_uploads')).toEqual([up.hash]);
    await a.keep.setKeepEverything(true);
    expect(idb.read('kv', 'setting:keep_everything')).toBe(true);
  });
});
