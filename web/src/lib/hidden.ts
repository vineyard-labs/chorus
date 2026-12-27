import { useResolver } from './duals';
import { audienceReaders, purposePool } from './identity-device';
import type { Projection } from './sync/client';
import type { MessageRow } from './data';
import type { Lineage } from './lineage';

/** Member visibility is a soft local view rule, not an account security boundary.
 * When `lineage` is provided, listed audiences resolve through `Current` lineage (`identity::access::audience`)
 * and an empty resolved set lets nobody in; `viewingAs` is a live member ID compared directly. */
export function memberVisible(
  message: Pick<MessageRow, 'visibility'>,
  spaceKind: string | undefined,
  active: Iterable<string>,
  viewingAs: string | null,
  lineage: Lineage | null = null,
  own?: (id: string) => boolean,
  p?: Projection, account?: string,
): boolean {
  if (message.visibility?.mode !== 'members' || spaceKind !== 'internal') return true;
  const raw = message.visibility.member_ids ?? [];
  const listed = own ? raw.filter(own) : raw;
  const allowed = p && account && useResolver(p, account) ? audienceReaders(p, account, listed) : lineage ? lineage.currentIds(listed) : listed;
  if (!allowed.length) return false;
  return (viewingAs !== null && allowed.includes(viewingAs)) || [...active].some((id) => allowed.includes(id));
}

export function filterOlderMessages<T extends Pick<MessageRow, 'visibility'>>(
  items: readonly T[],
  lockedOut: boolean,
  canSee: (item: T) => boolean,
): T[] {
  return lockedOut ? [] : items.filter(canSee);
}

export function activeViewers(
  front: { subject_type: string; subject_id: string; level: string }[],
  lineage: Lineage | null = null, p?: Projection, account?: string,
): string[] {
  if (p && account && useResolver(p, account)) return purposePool(p, account, account, 'access').map(e => e.member);
  const out = new Set<string>();
  for (const entry of front) {
    if (entry.subject_type !== 'member' || (entry.level !== 'front' && entry.level !== 'cocon')) continue;
    if (!lineage) out.add(entry.subject_id);
    else for (const id of lineage.current(entry.subject_id)) out.add(id);
  }
  return [...out];
}
