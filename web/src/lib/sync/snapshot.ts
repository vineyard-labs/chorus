import { projectionSnapshotCompatible, snapshotShows } from '../core/pkg/chorus_wasm.js';
import type { Projection } from './client';
import type { Head, Snapshot } from './persist';

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === 'object' && !Array.isArray(value);

/**
 * The one reader of a saved snapshot. The projection must come from the same durable commit,
 * including when a history repair changed only the saved ops. The core also checks its schema
 * and the device-side read rule (SYNC §6.5) against the metadata of that head.
 */
export function readSnapshot(snapshot: Snapshot | null, { commit, meta }: Pick<Head, 'commit' | 'meta'>): Projection | null {
  if (!snapshot || snapshot.commit !== commit) return null;
  try {
    if (!projectionSnapshotCompatible(snapshot.digest)) return null;
    // the saved metadata as the core's text (`Head.meta`: what it wrote, or an older object
    // serialised once), never read into a JavaScript object here
    if (!snapshotShows(meta, snapshot.shown ?? '')) return null;
    const p: unknown = JSON.parse(snapshot.projection);
    if (!record(p) || !record(p.rows) || !record(p.sets) || !record(p.fronts) ||
      (p.front_systems !== undefined && !record(p.front_systems)) ||
      typeof p.opaque !== 'number' || !Number.isSafeInteger(p.opaque) || p.opaque < 0) return null;
    return p as unknown as Projection;
  } catch {
    return null;
  }
}
