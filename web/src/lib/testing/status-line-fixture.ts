// A small account for the status-line tests (IDENTITY §5.9): Kai and Rin, Rin fronting since 10:00
// (and 08:00 to 09:30 before that),
// and one `member_status:` pref per member in each of the shapes the line has to tell apart.
import { sync, type Projection } from '../sync/client';

export const ACCOUNT = 'acct';
export const NOON = Date.parse('2026-12-12T12:00:00Z');
export const ids = { kai: 'kai', rin: 'rin', sol: 'sol', ash: 'ash' } as const;

const member = (name: string, archived = false) => ({ exists: true, fields: { name, ...(archived ? { archived_at: NOON } : {}), color: '#C0694E', sigils: [], created_by_account_id: ACCOUNT }, clocks: {} });
const pref = (id: string, value: Record<string, unknown>) => ({ [`${ACCOUNT}||member_status:${id}`]: { exists: true, fields: { value }, clocks: {} } });

export interface Shape {
  /** Kai's state; the others are fixed: Rin's clears on leave and they left after setting it, Sol's does not clear, Ash has none. */
  kai?: Record<string, unknown> | null;
  /** Kai also fronts, since 10:00 (his state was set at 11:00, and he has not left since). */
  kaiFronting?: boolean;
  /** When Kai, in front since 10:00, left again. */
  kaiLeft?: number;
  /** Ids of archived members. */
  archived?: string[];
}

export function accountProjection(shape: Shape = {}): Projection {
  const kai = shape.kai === undefined ? { tags: ['low_spoons'], note: 'Typing only', at: NOON - 3_600_000, clear_on_leave: true } : shape.kai;
  const prefs = {
    ...(kai ? pref(ids.kai, kai) : {}),
    // Rin set theirs at 09:00, left at 09:30 and came back at 10:00: a state meant to clear on leave is gone
    ...pref(ids.rin, { tags: ['busy'], at: NOON - 3 * 3_600_000, clear_on_leave: true }),
    ...pref(ids.sol, { tags: ['state:blur'], note: 'back soon', at: NOON - 3 * 3_600_000, clear_on_leave: false }),
  };
  const fronting = shape.kaiFronting ? [ids.rin, ids.kai] : [ids.rin];
  const stay = (subject_id: string, start_at: number, end_at: number | null) => ({ subject_type: 'member', subject_id, level: 'front', is_primary: true, start_at, end_at });
  const away = (id: string) => !!shape.archived?.includes(id);
  return {
    rows: {
      member: { [ids.kai]: member('Kai', away(ids.kai)), [ids.rin]: member('Rin', away(ids.rin)), [ids.sol]: member('Sol', away(ids.sol)), [ids.ash]: member('Ash', away(ids.ash)) },
      custom_state: { blur: { exists: true, fields: { name: 'Blurry' }, clocks: {} } },
      pref: prefs,
    },
    sets: {},
    // legacy fronts (no named systems): Rin's current stretch began at 10:00, Kai is away unless the shape says he fronts
    fronts: { [ACCOUNT]: { current: fronting.map((subject_id) => ({ subject_type: 'member', subject_id, level: 'front', is_primary: true })), switches: [],
      intervals: [stay(ids.rin, NOON - 4 * 3_600_000, NOON - 2.5 * 3_600_000), ...fronting.map((id) => stay(id, NOON - 2 * 3_600_000, null)),
        ...(shape.kaiLeft ? [stay(ids.kai, NOON - 2 * 3_600_000, shape.kaiLeft)] : [])] } },
    opaque: 0,
  } as unknown as Projection;
}

export function signedIn() { Object.assign(sync, { device: { account_id: ACCOUNT } }); }
export function signedOut() { Object.assign(sync, { replica: null, cached: null, device: null }); }
