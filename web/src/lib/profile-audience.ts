// Who can see each part of a member's profile (D-101). `member.visibility` is who can open the
// profile; `member.field_visibility` maps a part key or custom field id to its own audience. An
// unset built-in part follows the profile; an unset custom field follows the field's
// `default_visibility`. The server applies the same rule (profiles.rs) and is what actually
// decides; this module only shows and edits the choices. Mirrors Android ProfileAudience.kt
// (shared fixture ui_profile_audience.json).

export type Audience =
  | { mode: 'private' }
  | { mode: 'friends' }
  | { mode: 'followers' }
  | { mode: 'following' }
  | { mode: 'buckets'; bucket_ids: string[] }
  | { mode: 'server' };

export const PRIVATE: Audience = { mode: 'private' };

/** The built-in parts with their own audience, in the order the editor shows them. The display
 *  name has none: it follows the profile (D-126). */
export const PARTS = ['name', 'pronouns', 'description', 'birthday', 'banner'] as const;
export type Part = (typeof PARTS)[number];

export const PART_LABELS: Record<Part, string> = {
  name: 'Full name',
  pronouns: 'Pronouns',
  description: 'Bio',
  birthday: 'Birthday',
  banner: 'Banner',
};

/** A stored audience, or private when it's missing or of the wrong shape (fails closed, as the server does). */
export function audienceOf(v: unknown): Audience {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return PRIVATE;
  const mode = (v as { mode?: unknown }).mode;
  if (mode === 'friends' || mode === 'followers' || mode === 'following' || mode === 'server') return { mode };
  if (mode === 'buckets') {
    const ids = (v as { bucket_ids?: unknown }).bucket_ids;
    return { mode, bucket_ids: Array.isArray(ids) ? ids.filter((x): x is string => typeof x === 'string') : [] };
  }
  return PRIVATE;
}

/** A part's or field's own audience, or `null` when it follows the profile (or the field's default). */
export function ownAudience(fieldVisibility: unknown, key: string): Audience | null {
  if (fieldVisibility == null) return null;
  if (typeof fieldVisibility !== 'object' || Array.isArray(fieldVisibility)) return PRIVATE;
  const v = (fieldVisibility as Record<string, unknown>)[key];
  return v == null ? null : audienceOf(v);
}

/** What a part or field is actually shared with, before the profile's own limit. */
export function effectiveAudience(profile: unknown, fieldVisibility: unknown, key: string, fieldDefault?: unknown): Audience {
  return ownAudience(fieldVisibility, key)
    ?? (fieldDefault !== undefined ? audienceOf(fieldDefault) : key === 'name' ? PRIVATE : audienceOf(profile));
}

/** The parts map with [key] set to [audience], or cleared back to "same as profile" with `null`. */
export function withAudience(fieldVisibility: unknown, key: string, audience: Audience | null): Record<string, Audience> {
  const base: Record<string, Audience> = {};
  if (fieldVisibility && typeof fieldVisibility === 'object' && !Array.isArray(fieldVisibility)) {
    for (const [k, v] of Object.entries(fieldVisibility as Record<string, unknown>)) if (v != null) base[k] = audienceOf(v);
  }
  if (audience) base[key] = audience;
  else delete base[key];
  return base;
}

/** A short label: "Only us", "Friends", "Followers", "Close friends" (one bucket), "2 buckets", "Everyone here". */
export function audienceLabel(a: Audience, bucketNames: Map<string, string> = new Map()): string {
  switch (a.mode) {
    case 'friends': return 'Friends';
    case 'followers': return 'Followers';
    case 'following': return 'Following';
    case 'server': return 'Everyone here';
    case 'buckets': {
      const named = a.bucket_ids.filter((id) => bucketNames.has(id));
      if (named.length === 0) return 'Only us';
      return named.length === 1 ? bucketNames.get(named[0])! : `${named.length} buckets`;
    }
    default: return 'Only us';
  }
}

/** Whether nobody outside the account can see it (buckets that no longer exist share with nobody). */
export function isPrivate(a: Audience, liveBuckets: Set<string>): boolean {
  return a.mode === 'private' || (a.mode === 'buckets' && !a.bucket_ids.some((id) => liveBuckets.has(id)));
}

/** Who a new Journal post starts out shared with (D-117), an account pref. */
export const POST_AUDIENCE = 'journal.default_audience';

/** Without buckets that no longer exist; with none left it reaches nobody, so it's private. */
export function liveAudience(a: Audience, liveBuckets: Set<string>): Audience {
  if (a.mode !== 'buckets') return a;
  const ids = a.bucket_ids.filter((id) => liveBuckets.has(id));
  return ids.length ? { mode: 'buckets', bucket_ids: ids } : PRIVATE;
}

export function sameAudience(a: Audience, b: Audience): boolean {
  if (a.mode !== b.mode) return false;
  if (a.mode === 'buckets' && b.mode === 'buckets') return [...a.bucket_ids].sort().join() === [...b.bucket_ids].sort().join();
  return true;
}

/** The modes each mode surely fits inside (D-129): friends are followers and followed both; a bucket
 * holds only followers. Followers and Following can't be compared, nor friends and a bucket. */
const WITHIN: Record<Audience['mode'], Audience['mode'][]> = {
  private: ['private', 'friends', 'buckets', 'followers', 'following', 'server'],
  friends: ['friends', 'followers', 'following', 'server'],
  buckets: ['followers', 'server'],
  followers: ['followers', 'server'],
  following: ['following', 'server'],
  server: ['server'],
};

/** Whether [next] may add readers over [previous] (Android `Audience.possiblyWidens`): a mode not
 * inside the old one does, and so does any bucket that wasn't chosen before, since bucket sets
 * can't be compared. */
export function possiblyWidens(next: Audience, previous: Audience): boolean {
  if (next.mode === 'buckets' && previous.mode === 'buckets') return next.bucket_ids.some((id) => !previous.bucket_ids.includes(id));
  return !WITHIN[next.mode].includes(previous.mode);
}

/** Starting audience for a Journal reply (D-440; identical table in Android `ProfileAudience.replyAudience`):
 * - Our own post: exact parent audience (filtering buckets to live ones; private if none remain).
 * - Another account's post: closest equivalent of parent mode (buckets -> friends; unknown/malformed -> server). */
export function replyAudience(own: boolean, parentVisibility: unknown, liveBuckets: ReadonlySet<string>): Audience {
  if (own) return liveAudience(audienceOf(parentVisibility), liveBuckets as Set<string>);
  if (!parentVisibility || typeof parentVisibility !== 'object' || Array.isArray(parentVisibility)) return { mode: 'server' };
  const mode = (parentVisibility as { mode?: unknown }).mode;
  if (mode === 'private' || mode === 'friends' || mode === 'followers' || mode === 'following' || mode === 'server') return { mode };
  if (mode === 'buckets') return { mode: 'friends' };
  return { mode: 'server' };
}

export interface ReplyWarningContext {
  ownAccountId: string | null | undefined;
  targetAccountId: string | null | undefined;
  targetHandle: string | null | undefined;
  followsKnown: boolean;
  weFollowTarget: boolean;
  targetFollowsUs: boolean;
  bucketAssignments: ReadonlyMap<string, ReadonlySet<string>>;
  liveBuckets: ReadonlySet<string>;
}

/** One quiet line when a reply's audience would not let the parent post's account read it (D-440).
 * Uses only what the client already knows about follows and local bucket assignments; never warns for own posts. */
export function replyVisibilityWarning(audience: Audience, ctx: ReplyWarningContext): string | null {
  const target = ctx.targetAccountId;
  if (!target || target === ctx.ownAccountId) return null;
  let cannotSee = false;
  switch (audience.mode) {
    case 'server': cannotSee = false; break;
    case 'private': cannotSee = true; break;
    case 'friends': cannotSee = ctx.followsKnown && !(ctx.weFollowTarget && ctx.targetFollowsUs); break;
    case 'followers': cannotSee = ctx.followsKnown && !ctx.targetFollowsUs; break;
    case 'following': cannotSee = ctx.followsKnown && !ctx.weFollowTarget; break;
    case 'buckets': {
      const inChosenBucket = audience.bucket_ids.some((id) => ctx.liveBuckets.has(id) && !!ctx.bucketAssignments.get(id)?.has(target));
      cannotSee = !inChosenBucket || (ctx.followsKnown && !ctx.targetFollowsUs);
      break;
    }
  }
  if (!cannotSee) return null;
  const handle = ctx.targetHandle?.trim().replace(/^@+/, '');
  return handle ? `@${handle} won't see this reply` : "They won't see this reply";
}

/** A `/follows` row as far as the warning needs it. */
interface KnownFollow { account: { id: string; handle: string | null }; status: string }

/** [replyVisibilityWarning] from the `/follows` response already loaded (null: not loaded). The line
 * names the parent's account by the account's own handle from those follows, never an author card's
 * (that is a member's handle, D-126), and names nobody when the account isn't among them. */
export function replyWarningFromFollows(audience: Audience, ctx: {
  ownAccountId: string | null | undefined;
  targetAccountId: string | null | undefined;
  follows: { following: readonly KnownFollow[]; followers: readonly KnownFollow[] } | null;
  bucketAssignments: ReadonlyMap<string, ReadonlySet<string>>;
  liveBuckets: ReadonlySet<string>;
}): string | null {
  const target = ctx.targetAccountId;
  const out = ctx.follows?.following.find((f) => f.account.id === target);
  const back = ctx.follows?.followers.find((f) => f.account.id === target);
  return replyVisibilityWarning(audience, {
    ownAccountId: ctx.ownAccountId,
    targetAccountId: target,
    targetHandle: out?.account.handle ?? back?.account.handle ?? null,
    followsKnown: ctx.follows !== null,
    weFollowTarget: out?.status === 'active',
    targetFollowsUs: back?.status === 'active',
    bucketAssignments: ctx.bucketAssignments,
    liveBuckets: ctx.liveBuckets,
  });
}
