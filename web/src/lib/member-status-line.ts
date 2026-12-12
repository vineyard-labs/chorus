// The status line beside a member's name (IDENTITY §5.9, slice I1): the member's own state note
// (D-122, D-138, D-159), one line, only while it still shows. The one place that turns the member
// states and the front history into lines; the member list, the switcher, the profile header, the
// front card and the place sheet all read it (D-443). The label and the clear-on-leave rule stay in
// `fronting-display` (`statusLine`, `statusShowing`; Android FrontingDisplay.kt).
//
// Display only, and only for our own members: `memberStatuses` reads the account's own prefs, so a
// friend's member never gets a line from here (a friend sees a state only where D-159 already
// delivers it, the follower front view).
import * as fd from './fronting-display';
import { sync, type Projection } from './sync/client';

/** When each of our members started their current stretch in [frontId] (the earliest open interval),
 * the `since` that `statusShowing` takes. A member not in that front has no entry. */
export function stretchStarts(projection: Projection, frontId: string): Map<string, number> {
  // a front delta (or the replica finishing its load) brings a new history to read
  void projection.front_systems;
  const configured = !!projection.front_systems?.[sync.accountId];
  const intervals = configured ? sync.frontHistory(frontId)?.effective.intervals ?? [] : projection.fronts[sync.accountId]?.intervals ?? [];
  const out = new Map<string, number>();
  for (const i of intervals) if (i.end_at === null) out.set(i.subject_id, Math.min(out.get(i.subject_id) ?? Infinity, i.start_at));
  return out;
}

/** The line to show for each of our members who has a state that still shows (Body's front, or
 * [frontId]'s). Members with no state, or one that cleared on leave, have no entry. */
export function statusLines(projection: Projection, frontId: string = sync.accountId, since: Map<string, number> = stretchStarts(projection, frontId)): Map<string, string> {
  const states = fd.customStates(projection.rows.custom_state);
  const out = new Map<string, string>();
  for (const [id, status] of fd.memberStatuses(projection.rows.pref, sync.accountId)) {
    const line = fd.statusLineFor(status, states, since.get(id));
    if (line) out.set(id, line);
  }
  return out;
}
