import { projectionSnapshotCompatible, snapshotShows } from '../core/pkg/chorus_wasm.js';
import type { Projection } from './client';
import type { Snapshot } from './persist';

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

/**
 * A saved projection is disposable. Before it is shown, the core checks its schema and the one
 * device-side read rule (SYNC §6.5): the snapshot carries the key of what that rule depended on when
 * it was taken (`shown`: this account, the scope list, the restoring list, the refusals, the
 * tombstones), and `meta`, the saved metadata, must give the same key. A snapshot taken before a
 * restore demoted another account's copies, or before a space was lost, is never shown; the app
 * waits for the ops instead. The one reader of a saved snapshot.
 */
export function readSnapshot(snapshot: Snapshot | null, meta: unknown): Projection | null {
  if (!snapshot) return null;
  try {
    if (!projectionSnapshotCompatible(snapshot.digest)) return null;
    if (!snapshotShows(meta ? JSON.stringify(meta) : '', snapshot.shown ?? '')) return null;
    const p: unknown = JSON.parse(snapshot.projection);
    if (!record(p) || !record(p.rows) || !record(p.sets) || !record(p.fronts) ||
      (p.front_systems !== undefined && !record(p.front_systems)) ||
      typeof p.opaque !== 'number' || !Number.isSafeInteger(p.opaque) || p.opaque < 0) return null;
    return p as unknown as Projection;
  } catch {
    return null;
  }
}
