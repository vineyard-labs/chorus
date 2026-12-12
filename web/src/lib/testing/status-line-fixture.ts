// A small account for the status-line tests (IDENTITY §5.9): Kai and Rin, Rin fronting since 10:00,
// and one `member_status:` pref per member in each of the shapes the line has to tell apart.
import { sync, type Projection } from '../sync/client';

export const ACCOUNT = 'acct';
export const NOON = Date.parse('2026-12-12T12:00:00Z');
export const ids = { kai: 'kai', rin: 'rin', sol: 'sol', ash: 'ash' } as const;

const member = (name: string) => ({ exists: true, fields: { name, color: '#C0694E', sigils: [], created_by_account_id: ACCOUNT }, clocks: {} });
const pref = (id: string, value: Record<string, unknown>) => ({ [`${ACCOUNT}||member_status:${id}`]: { exists: true, fields: { value }, clocks: {} } });

export interface Shape {
  /** Kai's state; the others are fixed: Rin's clears on leave but she came back after setting it, Sol's does not clear, Ash has none. */
  kai?: Record<string, unknown> | null;
  /** Kai also fronts, since 10:00 (before his state was set at 11:00, so a clear on leave still lets it show). */
  kaiFronting?: boolean;
}

export function accountProjection(shape: Shape = {}): Projection {
  const kai = shape.kai === undefined ? { tags: ['low_spoons'], note: 'Typing only', at: NOON - 3_600_000, clear_on_leave: true } : shape.kai;
  const prefs = {
    ...(kai ? pref(ids.kai, kai) : {}),
    // Rin set hers at 09:00, left and came back at 10:00: a state meant to clear on leave is gone
    ...pref(ids.rin, { tags: ['busy'], at: NOON - 3 * 3_600_000, clear_on_leave: true }),
    ...pref(ids.sol, { tags: ['state:blur'], note: 'back soon', at: NOON - 3 * 3_600_000, clear_on_leave: false }),
  };
  const fronting = shape.kaiFronting ? [ids.rin, ids.kai] : [ids.rin];
  return {
    rows: {
      member: { [ids.kai]: member('Kai'), [ids.rin]: member('Rin'), [ids.sol]: member('Sol'), [ids.ash]: member('Ash') },
      custom_state: { blur: { exists: true, fields: { name: 'Blurry' }, clocks: {} } },
      pref: prefs,
    },
    sets: {},
    // legacy fronts (no named systems): Rin's current stretch began at 10:00, Kai is away unless the shape says he fronts
    fronts: { [ACCOUNT]: { current: fronting.map((subject_id) => ({ subject_type: 'member', subject_id, level: 'front', is_primary: true })), switches: [],
      intervals: fronting.map((subject_id) => ({ subject_type: 'member', subject_id, level: 'front', is_primary: true, start_at: NOON - 2 * 3_600_000, end_at: null })) } },
    opaque: 0,
  } as unknown as Projection;
}

export function signedIn() { Object.assign(sync, { device: { account_id: ACCOUNT } }); }
export function signedOut() { Object.assign(sync, { replica: null, cached: null, device: null }); }
