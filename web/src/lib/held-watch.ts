// The held view for every screen that shows a part of it, read once for all of them.
import type { HeldView, SyncClient } from './sync/client';

type Source = Pick<SyncClient, 'heldView' | 'projection' | 'status' | 'isLeader' | 'subscribe'>;

/** Tells `publish` core's held view now and whenever it says something else. Core is asked again only when it can: after a
 *  change or a frame (a new projection), and when the connection or the tab that syncs changed, which no projection shows.
 *  While the store opens the last answer stands. */
export function heldWatch(source: Source, publish: (view: HeldView) => void): () => void {
  let seen: unknown[] = [];
  let last: HeldView | null = null;
  const look = () => {
    const now = [source.projection(), source.status, source.isLeader];
    if (seen.length && now.every((v, i) => v === seen[i])) return;
    const view = source.heldView();
    if (!view) return;
    seen = now;
    if (view === last) return; // the same object while core says the same
    last = view;
    publish(view);
  };
  look();
  return source.subscribe(look);
}
