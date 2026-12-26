// What a tab may say about the held changes it lists (IDENTITY §8.5): core's answer, but a tab that doesn't sync has no
// connection of its own, so there the syncing tab's counts and what is saved says the rest.
import { expect, it, vi } from 'vitest';
import type { HeldView } from './client';
import { browser } from './browser.test.kit';
import { HeldDesk, type HeldApp } from '../held-desk';
import { cardsOf } from '../held-ui';
import { heldWatch } from '../held-watch';

it.each([
  // [this tab syncs, status, core's checking, core's settling] → checking
  [true, 'live', false, false, false],
  [true, 'live', true, false, true], // catching up
  [true, 'offline', true, false, true],
  [false, 'live', true, false, false], // the other tab is connected, and what it saved is whole
  [false, 'live', true, true, true], // what it saved is not
  [false, 'offline', true, false, true],
] as const)('held_view_checking: syncs %s, %s, core %s/%s', async (leader, status, checking, settling, want) => {
  browser();
  const { SyncClient } = await import('./client');
  const answer = { on: true, checking, settling, items: [] };
  const tab = Object.assign(Object.create(SyncClient.prototype), {
    leader, status, opening: false, replica: { heldView: () => JSON.stringify(answer) },
  }) as InstanceType<typeof SyncClient>;
  expect(tab.heldView()).toEqual({ ...answer, checking: want } as unknown as HeldView);
  Object.assign(tab, { opening: true });
  expect(tab.heldView()).toBeNull();
  vi.unstubAllGlobals();
});

/** A real `heldView` over a stand-in core, with the watch and an open list on it, as in the app. */
async function listed(n: number, on = true) {
  browser();
  const { SyncClient } = await import('./client');
  const ids = Array.from({ length: n }, (_, i) => `c${i}`);
  const answer = {
    on, checking: false, settling: false, quarantined: false, paused: false, waiting_remaps: 0,
    items: ids.map((id) => ({ op_id: id, item_id: `held:${id}`, reason: 'unsettled', detail: [], resolution: null })),
    outcomes: Object.fromEntries(ids.map((id) => [id, { state: 'waiting' }])),
    ops: Object.fromEntries(ids.map((id, at) => [id, { id, kind: 'front.change', entity_id: 'f', device_id: 'phone', at, payload: {}, change: { action: 'remove', subject_type: 'member', subject_id: id } }])),
  };
  const listeners = new Set<() => void>();
  let shape = {};
  const count = { asked: [] as string[], words: 0, parses: vi.spyOn(JSON, 'parse') };
  const tab = Object.assign(Object.create(SyncClient.prototype), {
    leader: true, status: 'live', opening: false, replica: { heldView: () => JSON.stringify(answer) },
    projection: () => shape, subscribe: (f: () => void) => { listeners.add(f); return () => listeners.delete(f); },
  }) as InstanceType<typeof SyncClient>;
  const desk = new HeldDesk({
    account: 'acct', view: () => tab.heldView(), reach: () => ({ live: true, leader: true }), remapTimes: () => [],
    words: () => { count.words++; return { name: String, subject: (_: string, id: string) => id, layer: String, front: () => null, devices: new Map(), me: undefined, date: String, time: String }; },
    canErase: (item) => { count.asked.push(item); return true; }, configured: () => true, refused: () => [], taken: async () => true, newId: () => 'op',
    batch: (ops) => { for (const o of ops) answer.outcomes[String(o.payload.review_id).slice(5)] = { state: 'applied' }; }, unit: () => {},
  } satisfies HeldApp);
  heldWatch(tab, (v) => desk.show(v));
  // a new projection each time, as a message or an ack makes one
  return { tab, desk, count, message: () => { shape = {}; for (const f of listeners) f(); } };
}

it('what core says word for word again is not parsed again, and nothing is asked again', async () => {
  const { tab, desk, count, message } = await listed(5);
  expect([count.parses.mock.calls.length, count.asked.length]).toEqual([1, 5]);
  const before = tab.heldView();
  for (let i = 0; i < 4; i++) message();
  expect(tab.heldView()).toBe(before);
  expect([count.parses.mock.calls.length, count.asked.length]).toEqual([1, 5]);
  // a press is a new answer: one parse, and each that still waits once, however often it is read until the next
  count.asked = [];
  desk.press('Apply', cardsOf(desk.screen.section)[0]);
  message();
  await desk.follow();
  message();
  expect(desk.screen.said).toBe('Applied.');
  expect([count.parses.mock.calls.length, count.asked]).toEqual([2, ['held:c1', 'held:c2', 'held:c3', 'held:c4']]);
  vi.restoreAllMocks(); vi.unstubAllGlobals();
});

it('the same words are another answer once the tab that syncs is another', async () => {
  const { tab } = await listed(1);
  const mine = tab.heldView();
  Object.assign(tab, { leader: false, replica: { heldView: () => JSON.stringify({ ...mine, checking: true }) } });
  const other = tab.heldView();
  expect(other?.checking).toBe(false);
  Object.assign(tab, { status: 'offline' });
  expect([tab.heldView()?.checking, other?.checking]).toEqual([true, false]); // and what was handed out stays as it was
  vi.restoreAllMocks(); vi.unstubAllGlobals();
});

it('without held review no names are made for the cards there are none of', async () => {
  const { desk, count, message } = await listed(2, false);
  message();
  expect([desk.screen.section?.groups, count.words, count.asked]).toEqual([[], 0, []]);
  vi.restoreAllMocks(); vi.unstubAllGlobals();
});
