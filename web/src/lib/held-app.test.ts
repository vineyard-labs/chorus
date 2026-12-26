// What the cards read from the app: a name for everybody and everything they can mention (IDENTITY §8.5).
import { expect, it, vi } from 'vitest';
import type { Projection } from './sync/client';

vi.mock('./sync/client', () => ({ sync: { accountId: 'acct', device: { device_id: 'me' }, syncIssues: vi.fn(() => [{ id: 'b', code: 'forbidden' }, { id: 'c', code: 'already_erased' }]) } }));
const { heldApp, heldWords } = await import('./held-app');
const { sync } = await import('./sync/client');

const row = (fields: Record<string, unknown>) => ({ exists: true, fields });
const projection = { rows: { member: { kit: row({ name: 'Kit', deleted_at: 5 }) } }, sets: {}, fronts: {}, opaque: 0 } as unknown as Projection;

it('someone deleted keeps their name, and what has none is not given a wrong one', () => {
  const words = heldWords(projection);
  expect([words.name('kit'), words.subject('member', 'kit')]).toEqual(['Kit', 'Kit']);
  expect([words.subject('member', 'nobody'), words.subject('group', 'gone'), words.subject('state', 'gone')]).toEqual(['Someone', 'a group', 'Someone']);
  expect([words.layer('front'), words.layer('gone')]).toEqual(['Fronting', 'gone']);
});

it('refusals are read once for a press of many ops', () => {
  const app = heldApp(() => heldWords(projection));
  expect(app.refused(['a', 'b', 'c'])).toEqual(['forbidden', 'already_erased']);
  expect(sync.syncIssues).toHaveBeenCalledOnce();
});
