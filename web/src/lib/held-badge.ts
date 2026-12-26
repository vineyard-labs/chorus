// How many held changes wait, and from where: what the script that opens the app says of them (the tab's badge, the row over
// the front, the one in Notifications). The list itself is `held-ui.ts`, fetched later (`lazy-screens.ts`, SPEC §9), which
// has all of this too; so nothing here may import from it.
import { deviceName, OTHER_DEVICE, THIS_DEVICE } from './front-reviews';
import type { HeldView } from './sync/client';

export const TITLE = 'Waiting for you';

export const stateOf = (view: HeldView | null, id: string): string | undefined => view?.outcomes?.[id]?.state;
const within = (view: HeldView | null, state: string): string[] =>
  (view?.on ? Object.keys(view.outcomes ?? {}).filter((id) => stateOf(view, id) === state).sort() : []);

/** The changes that wait, as core says; none without held review. */
export const waiting = (view: HeldView | null): string[] => within(view, 'waiting');
/** Those that were set aside. */
export const trashed = (view: HeldView | null): string[] => within(view, 'trash');
/** The list has something to say by itself, not only to someone a link led there (`appears`). */
export const speaks = (view: HeldView | null): boolean => !!view?.on && (view.quarantined || waiting(view).length > 0);

const count = (n: number): string => `${n} ${n === 1 ? 'change' : 'changes'}`;
export const badge = (n: number): string | null => (n <= 0 ? null : n > 99 ? '99+' : String(n));
export const badgeLabel = (n: number): string | null => (n <= 0 ? null : `Fronting, ${n} waiting for you`);
export const frontBanner = (n: number): string | null => (n <= 0 ? null : `${count(n)} waiting for you`);

/** A name of ours in the middle of a sentence. */
const quiet = (device: string): string => (device === THIS_DEVICE || device === OTHER_DEVICE ? device.toLowerCase() : device);

/** The one row in Notifications: how many, and from which device when it is one. No names of members. */
export function notification(view: HeldView | null, words: { devices: ReadonlyMap<string, string>; me: string | undefined }): string | null {
  const ids = waiting(view);
  if (!ids.length) return null;
  const devices = new Set(ids.map((id) => view?.ops?.[id]?.device_id ?? null));
  const from = devices.size === 1 ? ` from ${quiet(deviceName(words.devices, [...devices][0], words.me))}` : '';
  return `${count(ids.length)}${from} ${ids.length === 1 ? 'is' : 'are'} waiting for you`;
}

/** When the newest of them counts, to order the row by. */
export const newest = (view: HeldView | null): number => Math.max(0, ...waiting(view).map((id) => view?.ops?.[id]?.at ?? 0));

export function heldBadge(view: HeldView | null) {
  const count = waiting(view).length;
  return count ? { count, badge: badge(count)!, label: badgeLabel(count)! } : null;
}
export const heldFrontBanner = (view: HeldView | null) => frontBanner(waiting(view).length);
export function heldNotification(view: HeldView | null, devices: ReadonlyMap<string, string> | Record<string, string>, me?: string) {
  const title = notification(view, { devices: devices instanceof Map ? devices : new Map(Object.entries(devices)), me });
  return title ? { title, at: newest(view) } : null;
}
