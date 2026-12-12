import { afterEach, beforeEach, expect, it } from 'vitest';
import { statusLineFor, type MemberStatus } from './fronting-display';
import { PRIVATE } from './profile-audience';
import { stretchStarts, statusLines } from './member-status-line';
import { accountProjection, ids, signedIn, signedOut } from './testing/status-line-fixture';

beforeEach(signedIn);
afterEach(signedOut);

const state = (over: Partial<MemberStatus> = {}): MemberStatus => ({ tags: ['low_spoons'], note: 'Typing only', at: 1_000_000, clearOnLeave: false, audience: PRIVATE, ...over });

it('is the existing label, shown only while the state still shows', () => {
  expect(statusLineFor(state(), [], null)).toBe('Low spoons · Typing only');
  expect(statusLineFor(state({ tags: ['state:b1'], note: null }), [{ id: 'b1', name: 'Blurry' }], undefined)).toBe('Blurry');
  expect(statusLineFor(null, [], 5)).toBeNull();
  expect(statusLineFor(undefined, [], 5)).toBeNull();
  // a state meant to clear on leave is gone once they left and came back after it was set (a minute of slack)
  const clears = state({ clearOnLeave: true });
  expect(statusLineFor(clears, [], 1_000_000 + 60_000)).toBe('Low spoons · Typing only');
  expect(statusLineFor(clears, [], 1_000_000 + 60_001)).toBeNull();
  expect(statusLineFor(clears, [], null)).toBe('Low spoons · Typing only');
  expect(statusLineFor(state({ tags: [], note: null }), [], null)).toBeNull();
});

it('starts a stretch at the earliest open interval of the front', () => {
  const since = stretchStarts(accountProjection(), 'acct');
  expect([...since.keys()]).toEqual([ids.rin]);
});

it('gives each of our members the line that still shows, and nobody else one', () => {
  const lines = statusLines(accountProjection());
  expect(lines.get(ids.kai)).toBe('Low spoons · Typing only'); // away: nothing to clear yet
  expect(lines.get(ids.sol)).toBe('Blurry · back soon'); // a custom state's name, a note that never clears
  expect(lines.has(ids.rin)).toBe(false); // cleared on leave: she left and came back after setting it
  expect(lines.has(ids.ash)).toBe(false); // none at all
  expect(lines.size).toBe(2);
});

it('drops the line when the state is cleared', () => {
  expect(statusLines(accountProjection({ kai: null })).has(ids.kai)).toBe(false);
  expect(statusLines(accountProjection({ kai: { tags: [], at: 1 } })).has(ids.kai)).toBe(false);
});

it('reads a pending local change over the stamped state', () => {
  const p = accountProjection();
  (p.rows.pref as Record<string, unknown>)[`||member_status:${ids.kai}`] = { exists: true, fields: { value: { tags: ['busy'], at: 1, clear_on_leave: false } }, clocks: {} };
  expect(statusLines(p).get(ids.kai)).toBe('Busy');
  (p.rows.pref as Record<string, unknown>)[`||member_status:${ids.kai}`] = { exists: true, fields: { value: null }, clocks: {} };
  expect(statusLines(p).has(ids.kai)).toBe(false);
});
