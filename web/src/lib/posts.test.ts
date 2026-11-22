import { describe, expect, it } from 'vitest';
import { canWriteAs, highlightedPostIds, memberPosts, postReaction, posts } from './posts';
import type { Projection } from './sync/client';

describe('journal projection', () => {
  it('keeps posts, replies and tombstones distinct for a member profile', () => {
    const p = { rows: { post: {
      a: { exists: true, fields: { kind: 'entry', authors: ['kai'], title: 'Morning', text: 'A day', occurred_at: 4 } },
      b: { exists: true, fields: { kind: 'note', authors: ['kai', 'rin'], text: 'Reply', reply_to: 'a', occurred_at: 5 } },
      c: { exists: true, fields: { kind: 'note', authors: ['kai'], text: 'Gone', deleted_at: 6, occurred_at: 6 } },
      d: { exists: true, fields: { kind: 'note', authors: ['rin'], text: 'Other', occurred_at: 7 } },
    } }, sets: {}, fronts: {}, opaque: 0 } as unknown as Projection;
    const all = posts(p);
    expect(all.map((post) => post.id)).toEqual(['d', 'c', 'b', 'a']);
    expect(memberPosts(all, 'kai', false).map((post) => post.id)).toEqual(['a']);
    expect(memberPosts(all, 'kai', true).map((post) => post.id)).toEqual(['b']);
    expect(all.find((post) => post.id === 'a')?.visibility).toEqual({ mode: 'private' });
  });

  it('lists a subsystem and its direct members’ posts and replies newest first, deduplicating co-authored posts (D-441)', () => {
    const p = { rows: { post: {
      p1: { exists: true, fields: { kind: 'note', authors: ['garden'], text: 'Own', occurred_at: 10 } },
      p2: { exists: true, fields: { kind: 'note', authors: ['kai'], text: 'Direct member', occurred_at: 30 } },
      p3: { exists: true, fields: { kind: 'note', authors: ['wren'], text: 'Nested subsystem direct', occurred_at: 20 } },
      p4: { exists: true, fields: { kind: 'note', authors: ['garden', 'kai'], text: 'Co-authored', occurred_at: 25 } },
      p5: { exists: true, fields: { kind: 'note', authors: ['moss'], text: 'Grandchild excluded', occurred_at: 40 } },
      r1: { exists: true, fields: { kind: 'note', authors: ['garden'], text: 'Own reply', reply_to: 'x', occurred_at: 15 } },
      r2: { exists: true, fields: { kind: 'note', authors: ['kai'], text: 'Direct reply', reply_to: 'x', occurred_at: 35 } },
      r3: { exists: true, fields: { kind: 'note', authors: ['moss'], text: 'Grandchild reply', reply_to: 'x', occurred_at: 50 } },
    } }, sets: {}, fronts: {}, opaque: 0 } as unknown as Projection;
    const all = posts(p);
    const authors = new Set(['garden', 'kai', 'wren']);
    expect(memberPosts(all, authors, false).map((post) => post.id)).toEqual(['p2', 'p4', 'p3', 'p1']);
    expect(memberPosts(all, authors, true).map((post) => post.id)).toEqual(['r2', 'r1']);
  });

  it('uses one reaction element for add and remove', () => {
    expect(postReaction('p', '💜', 'kai')).toEqual({ target_type: 'post', target_id: 'p', emoji: '💜', member_id: 'kai' });
  });

  it('does not offer a foreign or archived member as a post author', () => {
    const p = { rows: { member: {
      own: { exists: true, fields: { created_by_account_id: 'a' } },
      other: { exists: true, fields: { created_by_account_id: 'b' } },
      archived: { exists: true, fields: { created_by_account_id: 'a', archived_at: 1 } },
    } } } as unknown as Projection;
    expect(canWriteAs(p, 'own', 'a')).toBe(true);
    expect(canWriteAs(p, 'other', 'a')).toBe(false);
    expect(canWriteAs(p, 'archived', 'a')).toBe(false);
  });

  it('only shows present highlights attached to the requested profile', () => {
    const p = { sets: { highlight: {
      'kai|{"post_id":"a","profile_member_id":"kai"}': true,
      'kai|{"post_id":"b","profile_member_id":"kai"}': false,
      'rin|{"post_id":"c","profile_member_id":"rin"}': true,
      'kai|broken': true,
    } } } as unknown as Projection;
    expect([...highlightedPostIds(p, 'kai')]).toEqual(['a']);
  });
});
