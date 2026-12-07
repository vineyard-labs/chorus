import { describe, expect, it } from 'vitest';
import fixture from '../../../fixtures/ui_profile_audience.json';
import { audienceLabel, audienceOf, effectiveAudience, isPrivate, liveAudience, ownAudience, possiblyWidens, replyAudience, replyVisibilityWarning, replyWarningFromFollows, sameAudience, withAudience, type Audience } from './profile-audience';

const names = new Map(Object.entries(fixture.buckets));
const live = new Set(Object.keys(fixture.buckets));

describe('profile audiences (shared fixture)', () => {
  for (const c of fixture.cases) {
    it(c.name, () => {
      const a = effectiveAudience(c.profile, c.parts, c.key, 'default' in c ? c.default : undefined);
      expect(a).toEqual(c.audience);
      expect(audienceLabel(a, names)).toBe(c.label);
      expect(isPrivate(a, live)).toBe(c.label === 'Only us');
    });
  }
});

describe("a new post's default audience (shared fixture)", () => {
  for (const c of fixture.post_default) {
    it(c.name, () => expect(liveAudience(audienceOf(c.value), live)).toEqual(c.audience));
  }
});

describe('editing audiences', () => {
  it('sets and clears one part without touching the others', () => {
    const parts = { pronouns: { mode: 'private' }, banner: { mode: 'followers' } };
    expect(withAudience(parts, 'birthday', { mode: 'server' })).toEqual({ ...parts, birthday: { mode: 'server' } });
    expect(withAudience(parts, 'pronouns', null)).toEqual({ banner: { mode: 'followers' } });
    expect(withAudience(null, 'pronouns', { mode: 'followers' })).toEqual({ pronouns: { mode: 'followers' } });
    // a wrong-shaped map starts over rather than spreading junk
    expect(withAudience([1], 'pronouns', null)).toEqual({});
    // and a bad entry is normalised (to private), never widened
    expect(withAudience({ x: { mode: 'everyone' } }, 'y', null)).toEqual({ x: { mode: 'private' } });
  });

  it('reads stored audiences strictly', () => {
    expect(audienceOf({ mode: 'buckets', bucket_ids: ['a', 3] })).toEqual({ mode: 'buckets', bucket_ids: ['a'] });
    expect(audienceOf('followers')).toEqual({ mode: 'private' });
    expect(ownAudience({}, 'pronouns')).toBeNull();
    expect(ownAudience({ pronouns: null }, 'pronouns')).toBeNull();
    expect(sameAudience({ mode: 'buckets', bucket_ids: ['a', 'b'] }, { mode: 'buckets', bucket_ids: ['b', 'a'] })).toBe(true);
    expect(sameAudience({ mode: 'followers' }, { mode: 'server' })).toBe(false);
  });
});

describe('changing a post audience', () => {
  it('warns when more people may read it, as Android does', () => {
    const b = (...ids: string[]) => ({ mode: 'buckets' as const, bucket_ids: ids });
    expect(possiblyWidens({ mode: 'server' }, { mode: 'followers' })).toBe(true);
    expect(possiblyWidens({ mode: 'private' }, { mode: 'server' })).toBe(false);
    expect(possiblyWidens(b('a'), b('a', 'c'))).toBe(false);
    expect(possiblyWidens(b('a', 'd'), b('a', 'c'))).toBe(true);
    expect(possiblyWidens(b('a'), { mode: 'followers' })).toBe(false);
    // friends are inside both directions; the two directions can't be compared
    expect(possiblyWidens({ mode: 'friends' }, { mode: 'followers' })).toBe(false);
    expect(possiblyWidens({ mode: 'friends' }, { mode: 'following' })).toBe(false);
    expect(possiblyWidens({ mode: 'followers' }, { mode: 'friends' })).toBe(true);
    expect(possiblyWidens({ mode: 'following' }, { mode: 'followers' })).toBe(true);
    expect(possiblyWidens({ mode: 'followers' }, { mode: 'following' })).toBe(true);
    expect(possiblyWidens(b('a'), { mode: 'following' })).toBe(true);
  });
});

describe('reply starting audience (D-440, shared table with Android)', () => {
  const live = new Set(['close', 'family']);
  const cases: { name: string; own: boolean; parent: unknown; expected: Audience }[] = [
    { name: 'own private -> private', own: true, parent: { mode: 'private' }, expected: { mode: 'private' } },
    { name: 'own friends -> friends', own: true, parent: { mode: 'friends' }, expected: { mode: 'friends' } },
    { name: 'own followers -> followers', own: true, parent: { mode: 'followers' }, expected: { mode: 'followers' } },
    { name: 'own following -> following', own: true, parent: { mode: 'following' }, expected: { mode: 'following' } },
    { name: 'own server -> server', own: true, parent: { mode: 'server' }, expected: { mode: 'server' } },
    { name: 'own live buckets kept', own: true, parent: { mode: 'buckets', bucket_ids: ['close', 'family'] }, expected: { mode: 'buckets', bucket_ids: ['close', 'family'] } },
    { name: 'own buckets drop deleted ids', own: true, parent: { mode: 'buckets', bucket_ids: ['close', 'deleted'] }, expected: { mode: 'buckets', bucket_ids: ['close'] } },
    { name: 'own buckets all deleted -> private', own: true, parent: { mode: 'buckets', bucket_ids: ['deleted'] }, expected: { mode: 'private' } },
    { name: 'own empty buckets -> private', own: true, parent: { mode: 'buckets', bucket_ids: [] }, expected: { mode: 'private' } },
    { name: 'own null -> private', own: true, parent: null, expected: { mode: 'private' } },
    { name: 'own unknown mode -> private', own: true, parent: { mode: 'public' }, expected: { mode: 'private' } },
    { name: 'own malformed -> private', own: true, parent: 'server', expected: { mode: 'private' } },
    { name: 'other private -> private', own: false, parent: { mode: 'private' }, expected: { mode: 'private' } },
    { name: 'other friends -> friends', own: false, parent: { mode: 'friends' }, expected: { mode: 'friends' } },
    { name: 'other followers -> followers', own: false, parent: { mode: 'followers' }, expected: { mode: 'followers' } },
    { name: 'other following -> following', own: false, parent: { mode: 'following' }, expected: { mode: 'following' } },
    { name: 'other server -> server', own: false, parent: { mode: 'server' }, expected: { mode: 'server' } },
    { name: 'other buckets -> friends', own: false, parent: { mode: 'buckets', bucket_ids: ['their-bucket'] }, expected: { mode: 'friends' } },
    { name: 'other empty buckets -> friends', own: false, parent: { mode: 'buckets', bucket_ids: [] }, expected: { mode: 'friends' } },
    { name: 'other null -> server', own: false, parent: null, expected: { mode: 'server' } },
    { name: 'other unknown mode -> server', own: false, parent: { mode: 'public' }, expected: { mode: 'server' } },
    { name: 'other missing mode -> server', own: false, parent: {}, expected: { mode: 'server' } },
    { name: 'other malformed string -> server', own: false, parent: 'followers', expected: { mode: 'server' } },
    { name: 'other malformed array -> server', own: false, parent: [], expected: { mode: 'server' } },
  ];
  for (const c of cases) {
    it(c.name, () => expect(replyAudience(c.own, c.parent, live)).toEqual(c.expected));
  }
});

describe('reply visibility warning (D-440)', () => {
  const live = new Set(['close', 'family']);
  const assignments = new Map([['close', new Set(['friend-acct'])], ['family', new Set(['other-acct'])]]);
  const base = {
    ownAccountId: 'me', targetAccountId: 'friend-acct', targetHandle: 'stars',
    followsKnown: true, weFollowTarget: true, targetFollowsUs: true,
    bucketAssignments: assignments, liveBuckets: live,
  };

  it('never warns for own posts or server audience', () => {
    expect(replyVisibilityWarning({ mode: 'private' }, { ...base, targetAccountId: 'me' })).toBeNull();
    expect(replyVisibilityWarning({ mode: 'private' }, { ...base, targetAccountId: null })).toBeNull();
    expect(replyVisibilityWarning({ mode: 'server' }, { ...base, weFollowTarget: false, targetFollowsUs: false })).toBeNull();
  });

  it('warns for private replies even before follows load, and strips leading @', () => {
    expect(replyVisibilityWarning({ mode: 'private' }, { ...base, followsKnown: false, targetHandle: '@stars' })).toBe("@stars won't see this reply");
  });

  it('checks follows for friends, followers and following when follows are known', () => {
    expect(replyVisibilityWarning({ mode: 'friends' }, base)).toBeNull();
    expect(replyVisibilityWarning({ mode: 'friends' }, { ...base, targetFollowsUs: false })).toBe("@stars won't see this reply");
    expect(replyVisibilityWarning({ mode: 'friends' }, { ...base, weFollowTarget: false })).toBe("@stars won't see this reply");
    expect(replyVisibilityWarning({ mode: 'friends' }, { ...base, followsKnown: false, weFollowTarget: false, targetFollowsUs: false })).toBeNull();
    expect(replyVisibilityWarning({ mode: 'followers' }, { ...base, weFollowTarget: false })).toBeNull();
    expect(replyVisibilityWarning({ mode: 'followers' }, { ...base, targetFollowsUs: false })).toBe("@stars won't see this reply");
    expect(replyVisibilityWarning({ mode: 'following' }, { ...base, targetFollowsUs: false })).toBeNull();
    expect(replyVisibilityWarning({ mode: 'following' }, { ...base, weFollowTarget: false })).toBe("@stars won't see this reply");
  });

  it('checks local bucket assignments and active follower status for buckets', () => {
    expect(replyVisibilityWarning({ mode: 'buckets', bucket_ids: ['close'] }, base)).toBeNull();
    expect(replyVisibilityWarning({ mode: 'buckets', bucket_ids: ['family'] }, { ...base, followsKnown: false })).toBe("@stars won't see this reply");
    expect(replyVisibilityWarning({ mode: 'buckets', bucket_ids: ['deleted'] }, { ...base, followsKnown: false })).toBe("@stars won't see this reply");
    expect(replyVisibilityWarning({ mode: 'buckets', bucket_ids: ['close'] }, { ...base, targetFollowsUs: false })).toBe("@stars won't see this reply");
  });
});

describe('reply warning from the known follows (D-440)', () => {
  const person = (id: string, handle: string | null) => ({ id, handle, display_name: null, kind: 'system' });
  const follow = (id: string, handle: string | null, status = 'active') => ({ id: `f-${id}`, account: person(id, handle), status, created_at: 0 });
  const ctx = { ownAccountId: 'me', targetAccountId: 'friend-acct', bucketAssignments: new Map(), liveBuckets: new Set<string>() };

  it("names the parent's account by its own handle, from the follows", () => {
    const follows = { following: [follow('friend-acct', 'starfield')], followers: [] };
    expect(replyWarningFromFollows({ mode: 'friends' }, { ...ctx, follows })).toBe("@starfield won't see this reply");
    expect(replyWarningFromFollows({ mode: 'following' }, { ...ctx, follows })).toBeNull();
  });

  it("names nobody when the account isn't in the follows (an author card's handle is a member's, D-126)", () => {
    expect(replyWarningFromFollows({ mode: 'private' }, { ...ctx, follows: null })).toBe("They won't see this reply");
    expect(replyWarningFromFollows({ mode: 'friends' }, { ...ctx, follows: null })).toBeNull();
    expect(replyWarningFromFollows({ mode: 'friends' }, { ...ctx, follows: { following: [], followers: [] } })).toBe("They won't see this reply");
  });

  it('a requested follow is not an active one', () => {
    const follows = { following: [follow('friend-acct', 'starfield')], followers: [follow('friend-acct', 'starfield', 'requested')] };
    expect(replyWarningFromFollows({ mode: 'followers' }, { ...ctx, follows })).toBe("@starfield won't see this reply");
  });
});
