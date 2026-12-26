// What the cards read from the app: a name for everybody and everything they can mention (IDENTITY §8.5).
import { readFileSync } from 'node:fs';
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
  expect(words.layer('front')).toBe('Fronting');
});

it('a layer that was deleted, or that this device does not know, is never shown as its id', () => {
  const layer = (id: string, deleted: boolean) => ({ id, name: `Name of ${id}`, level: 0, deleted });
  const configured = { ...projection, front_systems: { acct: { resolved: {}, system: { fronts: {}, layers: { mine: layer('mine', false), old: layer('old', true) } } } } } as unknown as Projection;
  const words = heldWords(configured);
  expect(['mine', 'old', '0190a000-0000-7000-8000-000000000000'].map(words.layer)).toEqual(['Name of mine', 'Removed layer', 'Removed layer']);
  expect(heldWords(projection).layer('gone')).toBe('Removed layer');
  // the words another screen has for one
  expect(readFileSync(new URL('./ui/RelationMore.svelte', import.meta.url), 'utf8')).toContain('label={REMOVED_LAYER}');
});

it('refusals are read once for a press of many ops', () => {
  const app = heldApp(() => heldWords(projection));
  expect(app.refused(['a', 'b', 'c'])).toEqual(['forbidden', 'already_erased']);
  expect(sync.syncIssues).toHaveBeenCalledOnce();
});
