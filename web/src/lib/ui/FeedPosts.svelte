<script lang="ts">
  // A saved feed's posts as a Journal tab (F6.8): its query run over what this device holds.
  import { core } from '../core';
  import { members, type MemberRow } from '../data';
  import { feedCandidates, feedContext, filterFeed, type FeedRow } from '../feeds';
  import { posts } from '../posts';
  import { postSpeaker } from '../many-members';
  import { journalUi } from '../journal-ui.svelte';
  import { sync, type Projection } from '../sync/client';
  import { quoteView } from '../post-threads';
  import { savedPosts, socialIndex } from '../journal-social';
  import { router } from '../router.svelte';
  import PostCard from './PostCard.svelte';
  import EmptyState from './kit/EmptyState.svelte';

  let { projection, dark, feed }: { projection: Projection; dark: boolean; feed: FeedRow } = $props();
  const configured = $derived(!!projection.front_systems?.[sync.accountId]);
  const named = $derived.by(() => { projection.front_systems; return configured ? sync.frontHistory() : null; });
  const candidates = $derived(feedCandidates(projection, Date.now(), configured ? named?.effective.intervals ?? [] : undefined));
  const rows = $derived.by(() => {
    try {
      const ast = core.feedParse(feed.query);
      return filterFeed(candidates, ast, feedContext(projection, ast)).filter((r) => r.post).slice(0, 50);
    } catch { return []; }
  });
  const people = $derived(new Map(members(projection).map((m) => [m.id, m] as [string, MemberRow])));
  const social = $derived(socialIndex(posts(projection)));
  const saved = $derived(savedPosts(projection.rows.pref ?? {}, sync.accountId));
  const postById = $derived(new Map(posts(projection).map((p) => [p.id, p])));
  const speaker = $derived(journalUi.as || postSpeaker(projection, sync.accountId));
  const memberName = (m: string) => people.get(m)?.display_name ?? people.get(m)?.name ?? 'Someone';
</script>

<div class="feed-posts">
  {#each rows as result (result.id)}
    {@const post = result.post!}
    <PostCard {projection} {post} quote={quoteView(post.quote_post_id, postById, memberName)} {people} {dark} {speaker} compactEntry {social} {saved}
      replyCount={social.replies.get(post.id) ?? 0} onreply={() => router.go(`/journal/post/${encodeURIComponent(post.id)}`)} />
  {:else}<EmptyState icon="journal" label="Nothing yet" />{/each}
</div>

<style>
  .feed-posts { display: grid; }
</style>
