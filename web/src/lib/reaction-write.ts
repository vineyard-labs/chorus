// The one writer of reactions, on messages (behind chat-visible.ts `queueReactionNow`) and on posts.
// Taking a merged count away is one change of several records: one sync unit (SYNC §6.5), saved and
// sent together and refused together. What the sheet of several members changes stays one op each (D-142).
import { ownMemberIds } from './data';
import type { MemberChange } from './many-members';
import { canWriteAs, postReaction } from './posts';
import { sync, type Projection } from './sync/client';

export interface ReactionStore {
  create(kind: string, scope: string, entityId: string | null, payload: Record<string, unknown>): unknown;
  createUnit(ops: { id: string; kind: string; scope: string; entity_id: string | null; payload: Record<string, unknown> }[]): void;
  newId(): string;
}
type Kinds = readonly [add: string, remove: string];

/** Said when a tap changes nothing because it may not. */
export const REACTION_REFUSED = 'Nothing changed: not everyone in this reaction may react here now.';
const NOT_SAVED = 'Nothing changed: this reaction couldn’t be saved.';

/** Queues it all, or nothing. `together`: one unit. Null, or why nothing changed. */
export function writeReactions(store: ReactionStore, kinds: Kinds, scope: string, target: string,
  change: MemberChange, payload: (member: string) => Record<string, unknown>, together: boolean): string | null {
  const ops = [...change.add.map((id) => [kinds[0], id] as const), ...change.remove.map((id) => [kinds[1], id] as const)];
  try {
    if (together && ops.length > 1) store.createUnit(ops.map(([kind, id]) => ({ id: store.newId(), kind, scope, entity_id: target, payload: payload(id) })));
    else for (const [kind, id] of ops) store.create(kind, scope, target, payload(id));
    return null;
  } catch { return NOT_SAVED; }
}

/** React to a post as our members. Whoever adds must be able to write now; a reaction of somebody
 *  archived may still be taken back, one of somebody in Trash may not (the server's rule). */
export function reactToPost(p: Projection, post: string, emoji: string, change: MemberChange, together: boolean, store: ReactionStore = sync): string | null {
  const own = ownMemberIds(p, sync.accountId);
  const here = (id: string) => own.has(id) && p.rows.member[id].fields.deleted_at == null;
  if (!change.add.every((id) => here(id) && canWriteAs(p, id, sync.accountId)) || !change.remove.every(here)) return REACTION_REFUSED;
  return writeReactions(store, ['post.react', 'post.unreact'], sync.accountScope, post, change, (id) => postReaction(post, emoji, id), together);
}
