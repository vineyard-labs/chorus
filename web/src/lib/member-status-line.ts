// The status line beside a member's name (IDENTITY §5.9, slice I1): the member's own state note
// (D-122, D-138, D-159), one line, only while it still shows. The one place that turns the member
// states and the front history into lines; the member list, the switcher, the profile header, the
// front card and the place sheet all read it (D-443), and it looks at all of our fronts together,
// so a member's line is the same on every one of them (D-527). The label and the clear-on-leave
// rule stay in `fronting-display` (`statusLine`, `lastLeave`, `statusShowing`; Android
// FrontingDisplay.kt).
//
// Display only, and only for our own members: `memberStatuses` reads the account's own prefs, so a
// friend's member never gets a line from here (a friend sees a state only where D-159 already
// delivers it, the follower front view).
import * as fd from './fronting-display';
import { sync, type Projection } from './sync/client';

/** When each of our members started their current stretch in [frontId] (the earliest open interval),
 * for "since 10:00" and the time in front. A member not in that front has no entry. */
export function stretchStarts(projection: Projection, frontId: string): Map<string, number> {
  // a front delta (or the replica finishing its load) brings a new history to read
  void projection.front_systems;
  const configured = !!projection.front_systems?.[sync.accountId];
  const intervals = configured ? sync.frontHistory(frontId)?.effective.intervals ?? [] : projection.fronts[sync.accountId]?.intervals ?? [];
  const out = new Map<string, number>();
  for (const i of intervals) if (i.end_at === null) out.set(i.subject_id, Math.min(out.get(i.subject_id) ?? Infinity, i.start_at));
  return out;
}

// one answer per front change: the projection keeps the account's front object until its fronts change
const leaves = new WeakMap<object, Map<string, number>>();

/** When each of our members last stopped fronting, over all of our fronts (a deleted one too: its
 * history still says when they left it); no entry for someone who never left. Null while that isn't
 * known: the front history can't be read yet, or no front has arrived at all. One core pass over all
 * the fronts per front change, never a history read per front, row or render. */
export function lastLeaves(projection: Projection): Map<string, number> | null {
  const system = projection.front_systems?.[sync.accountId];
  const legacy = projection.fronts[sync.accountId];
  const key = system ?? legacy;
  if (!key) return null;
  const known = leaves.get(key);
  if (known) return known;
  const out = system ? sync.lastLeaves() : legacyLeaves(legacy!.intervals);
  if (out) leaves.set(key, out);
  return out;
}

// an account with no named fronts: the one timeline is in the projection already
function legacyLeaves(intervals: Projection['fronts'][string]['intervals']): Map<string, number> {
  const spans = new Map<string, [number, number | null][]>();
  for (const i of intervals) {
    if (i.subject_type !== 'member') continue;
    const own = spans.get(i.subject_id);
    if (own) own.push([i.start_at, i.end_at]);
    else spans.set(i.subject_id, [[i.start_at, i.end_at]]);
  }
  const out = new Map<string, number>();
  for (const [id, own] of spans) {
    const left = fd.lastLeave(own);
    if (left !== null) out.set(id, left);
  }
  return out;
}

/** The line to show for each of our members who has a state that still shows. Members with no state, or
 * one that cleared on leave, have no entry; nor does one that clears on leave while the front history
 * can't be read yet, so a cleared state never flashes up. */
export function statusLines(projection: Projection): Map<string, string> {
  const states = fd.customStates(projection.rows.custom_state);
  const out = new Map<string, string>();
  let left: Map<string, number> | null | undefined; // the history is read only for a state that could have cleared
  for (const [id, status] of fd.memberStatuses(projection.rows.pref, sync.accountId)) {
    if (status.clearOnLeave && (left === undefined ? (left = lastLeaves(projection)) : left) === null) continue;
    const line = fd.statusLineFor(status, states, left?.get(id));
    if (line) out.set(id, line);
  }
  return out;
}
