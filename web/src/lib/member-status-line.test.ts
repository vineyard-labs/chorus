import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { statusLineFor, type MemberStatus } from './fronting-display';
import { PRIVATE } from './profile-audience';
import { lastLeaves, stretchStarts, statusLines } from './member-status-line';
import { sync, type Projection } from './sync/client';
import { ACCOUNT, NOON, accountProjection, ids, signedIn, signedOut } from './testing/status-line-fixture';

beforeEach(signedIn);
afterEach(() => { vi.restoreAllMocks(); signedOut(); });

const state = (over: Partial<MemberStatus> = {}): MemberStatus => ({ tags: ['low_spoons'], note: 'Typing only', at: 1_000_000, clearOnLeave: false, audience: PRIVATE, ...over });

it('is the existing label, shown only while the state still shows', () => {
  expect(statusLineFor(state(), [], null)).toBe('Low spoons · Typing only');
  expect(statusLineFor(state({ tags: ['state:b1'], note: null }), [{ id: 'b1', name: 'Blurry' }], undefined)).toBe('Blurry');
  expect(statusLineFor(null, [], 5)).toBeNull();
  expect(statusLineFor(undefined, [], 5)).toBeNull();
  // a state meant to clear on leave is gone once they left after it was set (a minute of slack)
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
  expect(lines.has(ids.rin)).toBe(false); // cleared on leave: they left after setting it, and came back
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

it('clears when they leave, not when they come in (D-527)', () => {
  const kai = { tags: ['tired'], at: NOON - 3 * 3_600_000, clear_on_leave: true };
  expect(statusLines(accountProjection({ kai })).get(ids.kai)).toBe('Tired'); // set while away
  expect(statusLines(accountProjection({ kai, kaiFronting: true })).get(ids.kai)).toBe('Tired'); // came in since
  expect(statusLines(accountProjection({ kai, kaiLeft: NOON - 3_600_000 })).has(ids.kai)).toBe(false); // and left again
  // the toggle off: it stays
  expect(statusLines(accountProjection({ kai: { ...kai, clear_on_leave: false }, kaiLeft: NOON - 3_600_000 })).get(ids.kai)).toBe('Tired');
});

const HOUR = 3_600_000;
/** An account with six named fronts where core says these members last left then, and `states` (member -> set at). */
function named(left: Record<string, number>, states: Record<string, number>) {
  const pref = Object.fromEntries(Object.entries(states).map(([id, at]) => [`${ACCOUNT}||member_status:${id}`, { exists: true, fields: { value: { tags: ['busy'], at, clear_on_leave: true } }, clocks: {} }]));
  const projection = { rows: { pref }, sets: {}, fronts: {}, opaque: 0,
    front_systems: { [ACCOUNT]: { system: { layers: {}, fronts: Object.fromEntries([ACCOUNT, 'a', 'b', 'c', 'd', 'e'].map((id) => [id, { id }])) }, resolved: {} } } } as unknown as Projection;
  const ask = vi.spyOn(sync, 'lastLeaves').mockImplementation(() => new Map(Object.entries(left)));
  const history = vi.spyOn(sync, 'frontHistory');
  return { projection, ask, history };
}

it("takes core's answer over all of our fronts", () => {
  const at = NOON;
  const { projection } = named({ rin: at + 2 * HOUR, sol: at - HOUR }, { kai: at, rin: at, sol: at });
  expect([...statusLines(projection).keys()].sort()).toEqual(['kai', 'sol']);
});

it('asks core once per front change, however many fronts, members and renders, and folds no front for it', () => {
  const many = Array.from({ length: 500 }, (_, i) => `m${i}`);
  const { projection, ask, history } = named({}, Object.fromEntries(many.map((m) => [m, NOON])));
  for (let i = 0; i < 20; i++) expect(statusLines({ ...projection }).size).toBe(500); // typing and chat traffic bring new projections too
  expect(ask).toHaveBeenCalledTimes(1);
  const system = projection.front_systems![ACCOUNT];
  statusLines({ ...projection, front_systems: { [ACCOUNT]: { ...system } } }); // a front delta
  expect(ask).toHaveBeenCalledTimes(2);
  expect(history).not.toHaveBeenCalled();
});

it('holds back a state that may have cleared until the history can be read, and asks nothing when nothing could clear', () => {
  const { projection, ask } = named({}, { kai: NOON });
  ask.mockImplementation(() => null);
  expect(statusLines(projection).size).toBe(0);
  ask.mockImplementation(() => new Map());
  expect(statusLines(projection).get('kai')).toBe('Busy'); // not remembered as unreadable
  ask.mockClear();
  expect(statusLines(named({}, {}).projection).size).toBe(0);
  expect(ask).not.toHaveBeenCalled();
});

it('holds back a state that may have cleared while no front has arrived at all, and shows one that never clears', () => {
  const kai = { tags: ['tired'], at: NOON, clear_on_leave: true };
  const p = accountProjection({ kai });
  p.fronts = {};
  expect(lastLeaves(p)).toBeNull();
  expect(statusLines(p).has(ids.kai)).toBe(false);
  expect(statusLines(p).get(ids.sol)).toBe('Blurry · back soon');
});
