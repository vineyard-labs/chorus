// What a tab may say about the held changes it lists (IDENTITY §8.5): core's answer, but a tab that doesn't sync has no
// connection of its own, so there the syncing tab's counts and what is saved says the rest.
import { expect, it, vi } from 'vitest';
import type { HeldView } from './client';
import { browser } from './browser.test.kit';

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
