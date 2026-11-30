// One device-side read rule (SYNC §6.5, D-468 C): one function in core (`MemStore::shown`) decides
// whether a stored op may be shown on this device, and every reader goes through it — projection,
// revisions, search, Sync issues, and the cold-start snapshot (Kimi r8–r10 findings 3 and 4). The
// real core, the real persist.ts over a fake IndexedDB (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, FakeLocks, FakeSocket, seededBrowser, settle, tab, welcome, type Client, type Op } from './browser.test.kit';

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

const messages = (c: Client) => Object.keys(c.projection()?.rows.message ?? {});

describe('the cold-start snapshot (finding 3)', () => {
  it.each([
    ['a restore demotes another account’s message', (m3: Op) => [welcome('e2', true), m3] as const],
    ['the account loses the space', (m3: Op) => [welcome('e1', false, []), m3] as const],
  ])('cold_start_does_not_show_stale_snapshot_during_restore_or_scope_revocation: %s', async (what, frames) => {
    const { idb, m } = await seededBrowser();
    const [, , m3] = m;
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e1', false));
    await settle();
    await vi.advanceTimersByTimeAsync(11_000); // the snapshot is written
    await settle();
    expect(idb.read('kv', 'snapshot')).toBeDefined();
    expect(messages(a)).toContain(m3.entity_id);
    // then the saved metadata changes what may be shown, and the tab is gone before the snapshot
    // is written again
    const [frame] = frames(m3);
    sa.frame(frame);
    await settle();
    const meta = idb.read('kv', 'meta') as { restoring?: string[]; scopes?: string[] };
    if (what.startsWith('a restore')) expect(meta.restoring).toContain(m3.id);
    else expect(meta.scopes).toEqual([]);
    expect(messages(a)).not.toContain(m3.entity_id); // what the tab showed, before it went
    // a cold start, its ops read slowly: the first thing it shows
    vi.stubGlobal('navigator', { onLine: true, locks: new FakeLocks() });
    const release = idb.gate((r) => r.tab === 'C' && r.kind === 'getAll' && r.store === 'ops');
    const c = await tab('C', idb);
    void c.start();
    await settle();
    expect(messages(c)).not.toContain(m3.entity_id);
    if (!what.startsWith('a restore')) expect(messages(c)).toEqual([]);
    release();
    await settle(20);
    expect(messages(c)).not.toContain(m3.entity_id);
  });
});

describe('Sync issues (finding 4)', () => {
  it('a_refused_restore_copy_of_another_account_is_not_in_sync_issues', async () => {
    const { idb, m } = await seededBrowser();
    const [m1, , m3] = m;
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e2', true));
    await settle();
    const push = sa.sent.find((f) => f.t === 'push' && f.restore) as { batch: string; ops: Op[] } | undefined;
    expect(push?.ops.map((o) => o.id)).toContain(m3.id);
    // the server refuses another account's copy for good, and this account's own too
    const no = (id: string) => ({ id, error: { code: 'forbidden', message: 'not yours to restore', retry: false } });
    sa.frame({ t: 'ack', batch: push!.batch, results: push!.ops.map((o) => no(o.id)) });
    await settle();
    const issues = a.syncIssues();
    expect(issues.map((i) => i.id)).toContain(m1.id); // this account's own refusal is shown
    expect(issues.map((i) => i.id)).not.toContain(m3.id);
    expect(JSON.stringify(issues)).not.toContain('m3');
    expect(messages(a)).not.toContain(m3.entity_id);
    expect(a.revisions(m3.entity_id!)).toEqual([]);
    expect(idb.read('ops', m3.id)).toBeDefined(); // hidden, not deleted
  });
});
