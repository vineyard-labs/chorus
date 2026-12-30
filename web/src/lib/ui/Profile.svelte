<script lang="ts">
  import './journal/feed.css';
  import AvatarImage from './AvatarImage.svelte';
  import RichText from './RichText.svelte';
  import Icon from './Icon.svelte';
  import EmptyState from './kit/EmptyState.svelte';
  import { ageOf } from '../field-age';
  import { channels, fieldDefs, fieldValues, members, messages, type MemberRow } from '../data';
  import { canWriteAs, highlightedPostIds, memberPosts, posts } from '../posts';
  import { profilePostAuthors } from '../subsystems';
  import { frontDaily, namedFrontDays, windowStart } from '../insights';
  import { sync, type Projection } from '../sync/client';
  import PostCard from './PostCard.svelte';
  import Lazy from './Lazy.svelte';
  import { screens } from '../lazy-screens';
  import { composerFor } from '../journal-composer.svelte';
  import { openComposer } from '../journal-compose.svelte';
  import { quoteView } from '../post-threads';
  import { savedPosts, socialIndex } from '../journal-social';
  import { router } from '../router.svelte';
  import { listedBeside, shownBody } from '../identity-device';
  import ProfileHeader from './ProfileHeader.svelte';
  import UnderlineTabs from './kit/UnderlineTabs.svelte';
  import { openMemberDm } from '../member-dm';
  import { memberHandles } from '../handles';
  import { bodyAuthors } from '../front-view';
  import { postSpeaker } from '../many-members';
  import { statusLines } from '../member-status-line';
  import { authorIds, lineageOf } from '../lineage';
  import { whoKey, whoMap } from '../fronting-subjects';
  import MemberState from './MemberState.svelte';

  let { projection, id, dark }: { projection: Projection; id: string; dark: boolean } = $props();
  const people = $derived(new Map(members(projection).map((m) => [m.id, m] as [string, MemberRow])));
  const member = $derived(people.get(id));
  const handle = $derived(memberHandles(projection, sync.accountId).get(id)?.shown);
  // the status line (IDENTITY §5.9) and "Set status": the state editor works for any of our members, fronting or not
  const status = $derived(statusLines(projection).get(id) ?? null);
  const who = $derived(whoMap(projection).get(whoKey('member', id)));
  let stating = $state(false);
  const own = $derived(canWriteAs(projection, id, sync.accountId));
  /** Reacting to a post is whoever speaks everywhere else, not whose page it is on. */
  const speaker = $derived(postSpeaker(projection, sync.accountId));
  const writeAs = $derived(own ? id : members(projection).find((m) => canWriteAs(projection, m.id, sync.accountId))?.id ?? null);
  // Message: our chat with this member, written from whoever fronts (else another of ours)
  const dmFrom = $derived.by(() => {
    if (!own) return null;
    const writers = members(projection).filter((m) => m.id !== id && canWriteAs(projection, m.id, sync.accountId));
    return writers.find((m) => bodyAuthors(projection, sync.accountId).includes(m.id))?.id ?? writers[0]?.id ?? null;
  });
  const all = $derived(posts(projection));
  const social = $derived(socialIndex(all));
  const saved = $derived(savedPosts(projection.rows.pref ?? {}, sync.accountId));
  const postById = $derived(new Map(all.map((p) => [p.id, p])));
  const memberName = (m: string) => people.get(m)?.display_name ?? people.get(m)?.name ?? 'Someone';
  let tab = $state<'posts' | 'replies' | 'journal' | 'media' | 'highlights' | 'about'>('posts');
  const highlighted = $derived(highlightedPostIds(projection, id));
  // D-441: a subsystem's own profile Posts and Replies tabs also list its direct members' posts (one level down)
  const postAuthors = $derived(profilePostAuthors(projection, sync.accountId, id));
  const authored = $derived(all.filter((post) => !post.deleted && !post.repost_of && post.authors.includes(id)));
  const entries = $derived(authored.filter((post) => post.kind === 'entry' && !post.reply_to));
  const photos = $derived(authored.flatMap((post) => (post.attachments ?? [])
    .filter((file) => file.mime.startsWith('image/')).map((file) => ({ post, file }))));
  const pinned = $derived(all.find((post) => post.id === member?.pinned_post_id && !post.deleted));
  const feed = $derived(memberPosts(all, postAuthors, false).filter((post) => !post.repost_of));
  const shown = $derived.by(() => {
    if (tab === 'journal') return entries;
    if (tab === 'highlights') return all.filter((post) => highlighted.has(post.id) && !post.deleted);
    if (tab === 'replies') return memberPosts(all, postAuthors, true).filter((post) => !post.repost_of);
    return pinned ? [pinned, ...feed.filter((post) => post.id !== pinned?.id)] : feed;
  });
  const empty = { posts: 'No posts yet', replies: 'No replies yet', journal: 'No entries yet', highlights: 'No highlights yet' };
  const custom = $derived(fieldDefs(projection).map((def) => ({
    name: def.name, value: def.type === 'date' && def.options.show_age ? (ageOf(fieldValues(projection).get(id)?.get(def.id), new Date()) ?? undefined) : fieldValues(projection).get(id)?.get(def.id),
  })).filter((field) => field.value !== undefined && field.value !== null && field.value !== '' && !(Array.isArray(field.value) && !field.value.length)));
  const shownValue = (value: unknown) => Array.isArray(value) ? value.join(', ') : typeof value === 'boolean' ? (value ? 'Yes' : 'No') : String(value);
  const bioEntities = $derived(projection.rows.member?.[id]?.fields.description_entities);
  const now = Date.now();
  const lineage = $derived(lineageOf(projection));
  const timeZone = $derived(typeof projection.rows.system?.[sync.accountId]?.fields.timezone === 'string' ? projection.rows.system[sync.accountId].fields.timezone as string : undefined);
  // Body's Fronting layer by its exact ID; a configured account reads its canonical history
  const configured = $derived(!!projection.front_systems?.[sync.accountId]);
  const named = $derived.by(() => { projection.front_systems; return configured ? sync.frontHistory() : null; });
  const stretches = $derived(configured
    ? (named?.effective.intervals ?? []).filter((i) => i.layer_id === 'front').map((i) => ({ ...i, level: i.layer_id }))
    : (projection.fronts[sync.accountId]?.intervals ?? []).filter((i) => i.level === 'front'));
  const intervals = $derived(lineage ? lineage.spans<(typeof stretches)[number]>(stretches) : stretches);
  const mine = $derived(intervals.filter((row) => row.subject_type === 'member' && row.subject_id === id));
  const hours = (from: number) => ((configured
    ? namedFrontDays(lineage ? lineage.spans(named?.effective.intervals ?? []) : named?.effective.intervals ?? [], sync.accountId, 'front', from, now, timeZone)
    : frontDaily(mine, from, now, timeZone)
  ).filter((row) => row.subject_type === 'member' && row.subject_id === id && row.level === 'front')
    .reduce((total, row) => total + row.seconds, 0) / 3600).toFixed(1);
  const monthHours = $derived(hours(windowStart(now, 28, timeZone)));
  const weekHours = $derived(hours(windowStart(now, 7, timeZone)));
  const lastFront = $derived(mine.reduce((latest, row) => Math.max(latest, row.end_at ?? now), 0));
  const messageCount = $derived(channels(projection).reduce((count, channel) => count + messages(projection, channel.id).filter((message) => !message.deleted && authorIds(lineage, message).includes(id)).length, 0));
  function pin(postId: string | null) {
    if (own) sync.create('member.set', sync.accountScope, id, { pinned_post_id: postId });
  }
  function highlight(postId: string) {
    if (!own) return;
    const payload = { profile_member_id: id, post_id: postId };
    sync.create(highlighted.has(postId) ? 'highlight.remove' : 'highlight.add', sync.accountScope, id, payload);
  }
</script>

<section class="profile feed-column">
  {#if member}
    <ProfileHeader banner={member.banner_blob} avatar={member.avatar_blob} glyph={member.sigils[0] ?? member.name[0]} name={member.display_name ?? member.name}
      {handle} color={member.color} {status} marker={lineage?.marker(id)} subtitle={[member.pronouns, member.sigils.join(' ')].filter(Boolean).join(' · ')} {dark}>
      {#snippet actions()}
        {#if own}
          {#if dmFrom}<button class="action" onclick={() => openMemberDm(projection, dmFrom, id)}>Message</button>{/if}
          {#if who}<button class="action" onclick={() => (stating = true)}>Set status</button>{/if}
          <a class="action" href="#/members/{id}">Edit profile</a>
        {/if}
      {/snippet}
      {#if member.description}<p class="bio"><RichText text={member.description} entities={Array.isArray(bioEntities) ? bioEntities : []} /></p>{/if}
    </ProfileHeader>
    <div class="summary">
      {#if own}
        {@const via = shownBody(projection, sync.accountId).via.get(id)}
        {#if via}<p>Fronting with {memberName(via)}</p>{/if}
        {#each listedBeside(projection, sync.accountId, id) as link}
          <p>{link.name}: {memberName(link.member)}</p>
        {/each}
      {/if}
      <div class="counts">
        <button onclick={() => (tab = 'posts')}><strong>{feed.length}</strong> {feed.length === 1 ? 'post' : 'posts'}</button>
        <button onclick={() => (tab = 'journal')}><strong>{entries.length}</strong> {entries.length === 1 ? 'entry' : 'entries'}</button>
        <span><strong>{messageCount}</strong> {messageCount === 1 ? 'message' : 'messages'}</span>
      </div>
    </div>
    <div class="feed-head">
      <UnderlineTabs label="Profile sections" bind:value={tab} tabs={[
        { id: 'posts', label: 'Posts' }, { id: 'replies', label: 'Replies' }, { id: 'journal', label: 'Journal' },
        { id: 'media', label: 'Media' }, { id: 'highlights', label: 'Highlights' }, { id: 'about', label: 'About' },
      ]} />
    </div>
    {#if writeAs && tab === 'posts'}
      <Lazy load={screens.composer} c={composerFor('main')} {projection} {dark} surface="quick" authors={[writeAs]} onexpand={() => openComposer({ inline: true })} />
    {/if}
    {#if tab === 'about'}
      <div class="about">
        {#if custom.length}<dl class="fields">{#each custom as field (field.name)}<div><dt>{field.name}</dt><dd>{shownValue(field.value)}</dd></div>{/each}</dl>{/if}
        <div class="stats" aria-label="Member stats">
          <span>Front: {weekHours} h this week · {monthHours} h in 28 days</span>
          <span>{lastFront ? `Last fronted ${new Date(lastFront).toLocaleDateString()}` : 'No front recorded'}</span>
        </div>
        {#if lineage?.touching(id).length}<Lazy load={screens.lineage} {lineage} {id} nameOf={memberName} />{/if}
        <h2>Relationships</h2>
        <Lazy load={screens.relationships} {projection} {id} {own} {dark} />
      </div>
    {:else if tab === 'media'}
      {#if photos.length}
        <div class="photos">
          {#each photos as { post, file }}
            <a href="#/journal/post/{encodeURIComponent(post.id)}">
              {#if post.cw || file.is_spoiler}
                <span>{post.cw || 'Spoiler'}</span>
              {:else}
                <AvatarImage hash={file.thumb_blob_hash ?? file.blob_hash} glyph="Photo" name={file.alt_text || file.filename} />
              {/if}
            </a>
          {/each}
        </div>
      {:else}<EmptyState icon="image" label="No photos" />{/if}
    {:else}
      {#each shown as post (post.id)}
        {@const isPinned = member.pinned_post_id === post.id}
        {#if tab === 'posts' && isPinned}<div class="pin"><Icon name="pin" size={15} />Pinned</div>{/if}
        <PostCard {projection} {post} quote={quoteView(post.quote_post_id, postById, memberName)} {people} {dark}
          {speaker} {social} {saved} replyCount={social.replies.get(post.id) ?? 0}
          profileActions={own ? { pinned: isPinned, highlighted: highlighted.has(post.id),
            pin: () => pin(isPinned ? null : post.id), highlight: () => highlight(post.id) } : undefined}
          onreply={() => router.go(`/journal/post/${encodeURIComponent(post.id)}`)} />
      {:else}<EmptyState icon="journal" label={empty[tab]} />{/each}
    {/if}
  {:else}<p>This member is unavailable.</p>{/if}
</section>
{#if stating && who}<MemberState {projection} {dark} {who} onclose={() => (stating = false)} />{/if}

<style>
  .profile { max-width: 720px; margin: 0 auto; min-height: calc(100dvh - 76px); border-inline: 1px solid var(--line); }
  .summary, .about { padding: var(--s-2) var(--s-5); overflow-wrap: anywhere; }
  .about { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--s-4); padding-block: var(--s-5); }
  .about h2 { margin: 0; font-size: var(--fs-lg); }
  .counts, .pin { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-4); color: var(--ink-3); font-size: var(--fs-sm); }
  .counts button { border: 0; padding: 0; background: none; font: inherit; color: var(--ink-2); cursor: pointer; min-height: 36px; }
  .counts strong { color: var(--ink); }
  .counts button:hover { text-decoration: underline; }
  .pin { padding: var(--s-3) var(--s-5) 0; gap: var(--s-2); font-weight: 600; }
  .photos { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 3px; }
  .photos a { aspect-ratio: 1; display: grid; grid-template: minmax(0, 1fr) / minmax(0, 1fr); place-items: center; background: var(--surface); overflow: hidden; color: var(--ink-2); text-decoration: none; }
  .photos span { padding: var(--s-2); overflow-wrap: anywhere; }
  p { margin: 0; }
  .action { display: inline-flex; align-items: center; min-height: 44px; background: var(--bg); font: inherit; font-size: var(--fs-sm); cursor: pointer; padding: 0 var(--s-4); border: 1px solid var(--line); border-radius: var(--r-full); color: var(--ink); font-weight: 600; text-decoration: none; }
  .action:hover { background: var(--surface-2); }
  a.action { background: var(--ink); color: var(--bg); }
  a.action:hover { background: var(--ink-2); }
  .fields, .stats { display: grid; gap: var(--s-2); color: var(--ink-2); margin: 0; }
  .fields div { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  dt { font-weight: 600; } dd { margin: 0; }
  .stats { font-size: var(--fs-sm); }
  @media (max-width: 640px) {
    .profile { border: 0; }
    .action { padding-inline: var(--s-3); }
  }
</style>
