// One consistent head read (SYNC §6.5, CLIENTS §4.3): a tab opening reads the device, the metadata,
// the clock and the snapshot in ONE IndexedDB transaction, and the snapshot it shows at once is
// checked against the metadata read in the same transaction as the display, right before it. What the
// syncing tab commits while the tab opens is heard (never dropped) and applied once it has opened:
// a snapshot the commit made stale is taken off the screen at once (Kimi r11 finding 3). The real
// core, the real persist.ts over a fake IndexedDB, two tabs of one browser (browser.test.kit.ts).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { browser, FakeSocket, fromDisk, seededBrowser, settle, tab, welcome, type Client, type FakeIdb, type Op, type Req } from './browser.test.kit';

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

/** Every frame `c` shows: the messages of its projection each time it tells the UI something changed. */
function watch(c: Client): string[][] {
  const frames: string[][] = [];
  const look = () => frames.push(messages(c));
  c.subscribe(look);
  c.subscribeProjection(look);
  return frames;
}

const changes = [
  ['a restore demotes another account’s message', () => welcome('e2', true)],
  ['the account loses the space', () => welcome('e1', false, [])],
] as const;

/** A syncing tab A with a snapshot saved that shows M3 (another account's). */
async function syncingWithSnapshot(): Promise<{ idb: FakeIdb; m3: Op; sa: FakeSocket }> {
  const { idb, m } = await seededBrowser();
  const a = await tab('A', idb);
  await a.start();
  await settle();
  const sa = FakeSocket.all[0];
  sa.frame(welcome('e1', false));
  await settle();
  await vi.advanceTimersByTimeAsync(11_000); // the snapshot is written
  await settle();
  expect(idb.read('kv', 'snapshot')).toBeDefined();
  expect(messages(a)).toContain(m[2].entity_id);
  return { idb, m3: m[2], sa };
}

describe('a tab opening while the syncing tab commits (finding 3)', () => {
  it.each(changes)('cold_start_does_not_show_snapshot_when_restore_or_scope_changes_after_head_read: %s', async (_what, change) => {
    const { idb, m3, sa } = await syncingWithSnapshot();
    // B opens; its head read is slow (the result comes late), and A commits the change meanwhile
    let first = true;
    const release = idb.gate((r: Req) => r.tab === 'B' && r.kind === 'get' && r.key === 'device' && first && !(first = false));
    const b = await tab('B', idb);
    const frames = watch(b);
    void b.start();
    await settle();
    sa.frame(change());
    await settle(20);
    release();
    await settle(30);
    expect(frames.filter((f) => f.includes(m3.entity_id!))).toEqual([]); // no frame shows M3
    expect(frames.length).toBeGreaterThan(0);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });

  it.each(changes)('a snapshot shown while the ops load is taken back when a commit makes it stale: %s', async (_what, change) => {
    const { idb, m3, sa } = await syncingWithSnapshot();
    // B opens from the snapshot (still right when it is shown); its op slices load slowly
    const release = idb.gate((r: Req) => r.tab === 'B' && r.kind === 'getAll' && r.store === 'ops');
    const b = await tab('B', idb);
    const frames = watch(b);
    void b.start();
    await settle();
    expect(messages(b)).toContain(m3.entity_id);
    // A commits the change while B reads its ops
    frames.length = 0;
    sa.frame(change());
    await settle(20);
    expect(messages(b)).not.toContain(m3.entity_id);
    release();
    await settle(30);
    // no frame after the commit shows M3: not while the ops load, nor once they are in and adopted
    expect(frames.filter((f) => f.includes(m3.entity_id!))).toEqual([]);
    expect(messages(b)).toEqual((await fromDisk(idb)).messages);
  });
});
