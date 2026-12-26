// What waits for the person, as core said last (`held-watch.ts`); null until it has. The app starts the watch.
import type { HeldView } from './sync/client';

export const held = new (class { view = $state.raw<HeldView | null>(null); })();
