<script lang="ts">
  // The action row on another account's post (a friend's card, a thread), the same five actions as
  // our own (D-127): reply, repost/quote, heart, save, share. The post isn't in this replica, so it
  // can't be reposted or saved (shown disabled); it can be quoted, and the quote borrows its audience.
  import Button from './kit/Button.svelte';
  import { sync, type Projection } from '../sync/client';
  import { longPress } from '../long-press';
  import { frontingIds } from '../many-members';
  import ManyMembersSheet from './ManyMembersSheet.svelte';
  import { router } from '../router.svelte';
  import { shareText } from '../journal-social';
  import { openComposer } from '../journal-compose.svelte';
  import { keepRemote } from '../remote-posts.svelte';
  import type { ThreadPost } from '../post-threads';
  import { members } from '../data';
  import { PostHearts } from '../post-hearts.svelte';
  import Icon from './Icon.svelte';

  let { post, speaker, speakerName, onreply, projection }: {
    post: ThreadPost; speaker: string | null; speakerName: string;
    /** Our members and what they reacted with here. */
    projection: Projection;
    /** What Reply does; it opens the post by default. */
    onreply?: () => void;
  } = $props();
  let notice = $state('');
  let repostMenu = $state(false);
  // a pointer or Escape outside the menu closes it
  function outside(node: HTMLElement) {
    const down = (e: PointerEvent) => { if (!node.contains(e.target as Node)) repostMenu = false; };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape') repostMenu = false; };
    document.addEventListener('pointerdown', down);
    document.addEventListener('keydown', key);
    return { destroy() { document.removeEventListener('pointerdown', down); document.removeEventListener('keydown', key); } };
  }
  function quote() {
    repostMenu = false;
    keepRemote(post);
    openComposer({ quote: post.id });
  }
  let disclose = $state<HTMLDialogElement | undefined>();
  const people = $derived(new Map(members(projection).map((m) => [m.id, m])));
  const nameOf = (id: string) => people.get(id)?.display_name ?? people.get(id)?.name ?? 'Someone';
  // another account's readers see who reacted
  const hearts = new PostHearts(() => ({ projection, post: post.id, speaker, served: post.reactions, shared: true, name: nameOf }), () => disclose);
  const count = $derived(hearts.counts.length);
  const reactedBy = $derived(hearts.who.find(([emoji]) => emoji === '💜')?.[1].join(' · ') ?? '');
  const share = $derived(shareText(post.title ?? undefined, post.cw ?? undefined, post.text));

  async function shareOut() {
    if (!share) return;
    try {
      if (navigator.share) { await navigator.share({ title: post.title ?? undefined, text: share }); return; }
    } catch (e) { if ((e as Error).name === 'AbortError') return; }
    try { await navigator.clipboard.writeText(share); notice = 'Copied'; } catch { notice = 'Could not copy'; }
    setTimeout(() => (notice = ''), 2000);
  }
</script>

<div class="actions">
  <button class="act" onclick={() => (onreply ? onreply() : router.go(`/journal/post/${encodeURIComponent(post.id)}`))} aria-label={post.reply_count ? `Reply (${post.reply_count})` : 'Reply'}><Icon name="reply" size={18} />{#if post.reply_count}<span>{post.reply_count}</span>{/if}</button>
  <span class="pop-anchor">
    <button class="act" aria-haspopup="menu" aria-expanded={repostMenu} aria-label="Repost or quote" onclick={() => (repostMenu = !repostMenu)}><Icon name="repost" size={18} /></button>
    {#if repostMenu}<div class="menu" role="menu" use:outside><button role="menuitem" disabled title="Only your own system’s posts can be reposted"><Icon name="repost" size={18} />Repost</button><button role="menuitem" onclick={quote}><Icon name="edit" size={18} />Quote</button></div>{/if}
  </span>
  <button class="act heart" class:on={hearts.on} disabled={!speaker} title={reactedBy || undefined}
    oncontextmenu={hearts.hold} use:longPress={{ enabled: hearts.writers.length > 1, onpress: () => hearts.hold() }}
    aria-label={speaker ? `${hearts.on ? 'Remove heart' : 'Heart'} as ${speakerName}${count ? ` (${count})` : ''}` : `${count} hearts`}
    onclick={hearts.tap}><Icon name={hearts.on ? 'heart-filled' : 'heart'} size={18} />{#if count}<span>{count}</span>{/if}</button>
  <button class="act" aria-label="Save (only your system’s posts)" disabled><Icon name="bookmark" size={18} /></button>
  <button class="act last" aria-label={share ? 'Share' : 'Share (nothing to share)'} disabled={!share} onclick={shareOut}><Icon name="share" size={18} /></button>
  {#if hearts.notice || notice}<span class="notice" role="status">{hearts.notice || notice}</span>{/if}
</div>

{#if hearts.many}
  <ManyMembersSheet title="Heart as…" subtitle="Post readers see each name" members={hearts.writers}
    had={hearts.had} fronting={frontingIds(projection, sync.accountId)}
    onclose={() => (hearts.many = false)} onapply={hearts.several}>
    {#snippet extra()}{#if reactedBy}<p class="also">{reactedBy}</p>{/if}{/snippet}
  </ManyMembersSheet>
{/if}

<dialog bind:this={disclose} class="disclose" aria-labelledby="heart-disclose-{post.id}" onclose={hearts.cancel}>
  <h2 id="heart-disclose-{post.id}">React as {hearts.asked?.tap ? nameOf(hearts.asked.change.add[0]) : hearts.asked ? `${hearts.asked.change.add.length} ${hearts.asked.change.add.length === 1 ? 'member' : 'members'}` : speakerName}?</h2>
  <p>Post readers can see {hearts.asked && !hearts.asked.tap ? 'each member’s' : 'this member’s'} name with the reaction. You’ll only be asked once on this device.</p>
  <div class="dialog-actions"><Button size="sm" variant="quiet" onclick={() => disclose?.close()}>Cancel</Button><Button size="sm" variant="primary" onclick={hearts.confirm}>Heart</Button></div>
</dialog>

<style>
  .also { margin: 0 var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .actions { display: flex; align-items: center; margin: 0 -8px; }
  .actions > .act, .actions > .pop-anchor { flex: 1; }
  .pop-anchor { position: relative; display: inline-flex; }
  .menu { position: absolute; z-index: 20; top: 100%; left: 0; min-width: 160px; display: grid; padding: 6px; border-radius: var(--r-row); background: var(--surface); box-shadow: var(--shadow-pop); }
  .menu button { display: flex; align-items: center; gap: 10px; border: 0; border-radius: 8px; background: none; color: var(--ink); padding: var(--s-2) 10px; font: inherit; text-align: left; cursor: pointer; }
  .menu button:hover:not(:disabled) { background: var(--surface-2); }
  .menu button:disabled { color: var(--ink-3); cursor: default; }
  .actions > .act.last { flex: none; }
  .act { display: inline-flex; align-items: center; gap: var(--s-1); min-height: 36px; padding: 0 var(--s-2); border: 0; background: none; color: var(--ink-3); font: inherit; font-size: var(--fs-sm); cursor: pointer; }
  .act:hover:not(:disabled) { color: var(--accent); }
  .act:disabled { cursor: default; opacity: .4; }
  .act.heart.on, .act.heart:hover:not(:disabled) { color: var(--danger); }
  .notice { color: var(--ink-3); font-size: var(--fs-xs); margin-left: var(--s-2); }
  .disclose { max-width: 360px; border: 1px solid var(--line); border-radius: var(--r-md); background: var(--surface); color: var(--ink); padding: var(--s-5); }
  .disclose::backdrop { background: var(--scrim); }
  .disclose h2 { margin: 0 0 var(--s-2); font-size: var(--fs-lg); }
  .disclose p { margin: 0; color: var(--ink-2); font-size: var(--fs-sm); line-height: 1.5; }
  .dialog-actions { display: flex; justify-content: flex-end; gap: var(--s-2); margin-top: var(--s-4); }
</style>
