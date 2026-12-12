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
type Stay = [member: string, start: number, end: number | null, layer?: string];
/** An account with named fronts whose effective histories are these, and `states` (member -> set at). */
function named(fronts: Record<string, Stay[]>, states: Record<string, number>) {
  const pref = Object.fromEntries(Object.entries(states).map(([id, at]) => [`${ACCOUNT}||member_status:${id}`, { exists: true, fields: { value: { tags: ['busy'], at, clear_on_leave: true } }, clocks: {} }]));
  const projection = { rows: { pref }, sets: {}, fronts: {}, opaque: 0,
    front_systems: { [ACCOUNT]: { system: { layers: {}, fronts: Object.fromEntries(Object.keys(fronts).map((id) => [id, { id }])) }, resolved: {} } } } as unknown as Projection;
  const read = vi.spyOn(sync, 'frontHistory').mockImplementation((id = ACCOUNT) => ({ effective: { intervals: (fronts[id] ?? []).map(([subject_id, start_at, end_at, layer_id = 'front']) =>
    ({ subject_type: 'member', subject_id, layer_id, start_at, end_at })) } }) as never);
  return { projection, read };
}

it('looks at all of our fronts together: leaving one while in another is not a leave', () => {
  const at = NOON;
  const { projection } = named({
    [ACCOUNT]: [['kai', at - HOUR, at + HOUR], ['rin', at - HOUR, at + HOUR], ['sol', at - HOUR, at + HOUR], ['sol', at + HOUR, null, 'cocon']],
    work: [['kai', at - 2 * HOUR, null], ['rin', at - HOUR, at + 2 * HOUR]],
  }, { kai: at, rin: at, sol: at, ash: at });
  expect([...lastLeaves(projection)!]).toEqual([['rin', at + 2 * HOUR]]);
  expect([...statusLines(projection).keys()].sort()).toEqual(['ash', 'kai', 'sol']);
});

it('reads each front once per front change, however many members and renders', () => {
  const many = Array.from({ length: 500 }, (_, i) => `m${i}`);
  const { projection, read } = named({ [ACCOUNT]: many.map((m) => [m, NOON, null]), work: [], home: [] }, Object.fromEntries(many.map((m) => [m, NOON])));
  for (let i = 0; i < 20; i++) expect(statusLines({ ...projection }).size).toBe(500); // typing and chat traffic bring new projections too
  expect(read).toHaveBeenCalledTimes(3);
  const system = projection.front_systems![ACCOUNT];
  statusLines({ ...projection, front_systems: { [ACCOUNT]: { ...system } } }); // a front delta
  expect(read).toHaveBeenCalledTimes(6);
});

it('holds back a state that may have cleared until the history can be read, and reads none when nothing could clear', () => {
  const { projection, read } = named({ [ACCOUNT]: [] }, { kai: NOON });
  read.mockImplementation(() => null);
  expect(statusLines(projection).size).toBe(0);
  read.mockImplementation(() => ({ effective: { intervals: [] } }) as never);
  expect(statusLines(projection).get('kai')).toBe('Busy'); // not remembered as unreadable
  read.mockClear();
  expect(statusLines(named({ [ACCOUNT]: [] }, {}).projection).size).toBe(0);
  expect(read).not.toHaveBeenCalled();
});
