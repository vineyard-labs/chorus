// The held view as the screens get it: read once for all of them, only when it can have changed, and again when only the
// connection did (docs/IDENTITY.md §8.5): a list that says nothing waits must not outlive the connection it knew that by.
import { expect, it } from 'vitest';
import { heldWatch } from './held-watch';
import type { HeldView } from './sync/client';

const view = (more: Partial<HeldView> = {}) => ({ on: true, checking: false, settling: false, quarantined: false, paused: false, waiting_remaps: 0, items: [], outcomes: {}, ops: {}, ...more }) as HeldView;

function tab() {
  const listeners = new Set<() => void>();
  const shown: (HeldView | null)[] = [];
  const t = {
    reads: 0, text: '', kept: null as HeldView | null, answer: view() as HeldView | null, shape: {} as object | null, status: 'live', isLeader: true,
    projection() { return this.shape as never; },
    // as `SyncClient.heldView`: the same object while it says the same
    heldView() {
      this.reads++;
      const text = JSON.stringify(this.answer);
      if (this.answer && text !== this.text) { this.text = text; this.kept = structuredClone(this.answer); }
      return this.answer && this.kept;
    },
    subscribe(fn: () => void) { listeners.add(fn); return () => listeners.delete(fn); },
    emit() { for (const l of listeners) l(); },
  };
  return { t, shown, stop: heldWatch(t as never, (v) => shown.push(v)) };
}

it('held_watch_reads_once_for_each_change', () => {
  const { t, shown, stop } = tab();
  expect([t.reads, shown.length]).toEqual([1, 1]);
  for (let i = 0; i < 5; i++) t.emit(); // someone is typing
  expect(t.reads).toBe(1);
  t.shape = {}; // a message arrived: it is read, and says what it said
  t.emit();
  expect([t.reads, shown.length]).toEqual([2, 1]);
  t.answer = view({ waiting_remaps: 1 });
  t.shape = {};
  t.emit();
  expect(shown.at(-1)?.waiting_remaps).toBe(1);
  stop();
  t.shape = {};
  t.emit();
  expect(t.reads).toBe(3);
});

it('held_watch_follows_the_connection_and_the_syncing_tab', () => {
  const { t, shown } = tab();
  t.status = 'offline';
  t.answer = view({ checking: true });
  t.emit();
  expect(shown.at(-1)?.checking).toBe(true);
  t.isLeader = false;
  t.answer = view({ settling: true, checking: true });
  t.emit();
  expect(shown.at(-1)?.settling).toBe(true);
});

it('held_watch_keeps_the_last_answer_while_the_store_opens_again', () => {
  const { t, shown } = tab();
  t.answer = null;
  t.shape = {};
  t.emit();
  expect(shown).toEqual([view()]);
  t.answer = view({ paused: true }); // open now, over the projection it was already showing
  t.emit();
  expect(shown.at(-1)?.paused).toBe(true);
});
