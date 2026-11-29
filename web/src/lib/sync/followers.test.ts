// Followers derive from disk (SYNC §6.5, CLIENTS §4.1, D-481): after every change the syncing tab
// commits — metadata-only ones included (a restore demotion, a refusal, a dismissal, a lost scope) —
// it tells the other tabs the new commit count, and a tab that doesn't sync builds its replica again
// with the one builder (D-468) from what is saved. Nothing is applied to a follower from a delta, so
// what it shows is always what a cold start from the same disk shows (Kimi r11 finding 1). The real
// core, the real persist.ts over a fake IndexedDB, two tabs of one browser (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, FakeSocket, fromDisk, seededBrowser, settle, SPACE, CHANNEL, tab, welcome, type Client, type Op } from './browser.test.kit';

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

const messages = (c: Client) => Object.keys(c.projection()?.rows.message ?? {}).sort();
const issues = (c: Client) => c.syncIssues().map((i) => i.id).sort();
const no = (id: string) => ({ id, error: { code: 'forbidden', message: 'not yours to restore', retry: false } });

/** The latest restore push the syncing tab sent and nobody answered yet. */
function openRestorePush(acked: Set<string>): { batch: string; ops: Op[] } | undefined {
  const s = FakeSocket.all.at(-1)!;
  return s.sent.filter((f) => f.t === 'push' && f.restore && !acked.has(f.batch as string)).at(-1) as { batch: string; ops: Op[] } | undefined;
}

describe('a tab that does not sync shows what is saved (finding 1)', () => {
  it('a_refused_restore_copy_of_another_account_is_not_shown_in_a_second_tab', async () => {
    const { idb, m } = await seededBrowser();
    const [m1, , m3] = m;
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const b = await tab('B', idb);
    await b.start();
    await settle();
    expect(messages(b)).toContain(m3.entity_id);
    expect(b.revisions(m3.entity_id!).length).toBeGreaterThan(0);
    const hidden = () => {
      expect(messages(b)).not.toContain(m3.entity_id);
      expect(b.revisions(m3.entity_id!)).toEqual([]);
      expect(issues(b)).not.toContain(m3.id);
      expect(JSON.stringify(b.syncIssues())).not.toContain('m3');
    };
    // A reconciles with a restored server: another account's M3 is demoted (hidden, kept on disk)
    const sa = FakeSocket.all[0];
    sa.frame(welcome('e2', true));
    await settle(80);
    expect((idb.read('kv', 'meta') as { restoring: string[] }).restoring).toContain(m3.id);
    hidden();
    // then the server refuses the restore copies for good: a metadata-only change
    const push = openRestorePush(new Set())!;
    expect(push.ops.map((o) => o.id)).toContain(m3.id);
    sa.frame({ t: 'ack', batch: push.batch, results: push.ops.map((o) => no(o.id)) });
    await settle(80);
    hidden();
    expect(issues(b)).toContain(m1.id); // this account's own refusal is listed in B too
    expect(idb.read('ops', m3.id)).toBeDefined(); // hidden, not deleted
    // and B shows exactly what a cold start from the same disk shows
    const cold = await fromDisk(idb);
    expect(messages(b)).toEqual(cold.messages);
    expect(issues(b)).toEqual(cold.issues);
    expect(b.revisions(m3.entity_id!)).toEqual(cold.revisions(m3.entity_id!));
  });

  // An incremental apply would have to equal a full rebuild for every kind of commit; the follower
  // rebuilds instead, and this checks the result against a cold start over random sequences of the
  // syncing tab's commits (ops made in either tab, reconciles, refusals, dismissals, a lost space).
  it.each([1, 2, 3, 4, 5])('a_follower_equals_a_cold_start_after_every_commit: seed %i', async (seed) => {
    let x = seed * 7919;
    const rand = (n: number) => { x = (x * 1103515245 + 12345) % 2147483648; return x % n; };
    const { idb } = await seededBrowser();
    const a = await tab('A', idb);
    await a.start();
    await settle();
    const b = await tab('B', idb);
    await b.start();
    await settle();
    FakeSocket.all[0].frame(welcome('e1', false));
    await settle();
    const acked = new Set<string>();
    let epoch = 1;
    let made = 0;
    const steps = ['a-create', 'b-create', 'reconcile', 'refuse', 'dismiss'] as const;
    for (let i = 0; i < 12; i++) {
      const step = i === 11 ? 'revoke' : steps[rand(steps.length)];
      const entity = () => `0190a000-0000-7000-8000-${String(100000000000 + seed * 1000 + made++).padStart(12, '0')}`;
      if (step === 'a-create') a.create('message.send', SPACE, entity(), { channel_id: CHANNEL, text: `a${i}`, authors: [] });
      if (step === 'b-create') b.create('message.send', SPACE, entity(), { channel_id: CHANNEL, text: `b${i}`, authors: [] });
      if (step === 'reconcile') FakeSocket.all.at(-1)!.frame(welcome(`e${++epoch}`, true));
      if (step === 'refuse') {
        const push = openRestorePush(acked);
        if (push) {
          acked.add(push.batch);
          FakeSocket.all.at(-1)!.frame({ t: 'ack', batch: push.batch, results: push.ops.map((o) => no(o.id)) });
        }
      }
      if (step === 'dismiss') {
        const first = b.syncIssues()[0];
        if (first) {
          const done = b.dismissIssue(first.id).catch(() => false);
          await settle(80);
          await done;
        }
      }
      if (step === 'revoke') FakeSocket.all.at(-1)!.frame(welcome(`e${epoch}`, false, []));
      await settle(80);
      const cold = await fromDisk(idb);
      expect({ step, messages: messages(b) }).toEqual({ step, messages: cold.messages });
      expect({ step, issues: issues(b) }).toEqual({ step, issues: cold.issues });
    }
  });
});
