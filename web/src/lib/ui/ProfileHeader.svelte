<script lang="ts">
  // One profile header for every member, ours or a friend's (owner, 2026-11-06), the Journal's
  // Twitter-like one (Figma F6.1, Android's MemberProfile): the banner, the avatar overlapping its
  // lower edge with the profile's action beside it, then the name, the handle (D-126), a subtitle
  // and whatever the page adds (bio, fields).
  import type { Snippet } from 'svelte';
  import { core } from '../core';
  import AvatarImage from './AvatarImage.svelte';
  import StatusLine from './StatusLine.svelte';

  let { banner, avatar, glyph, name, handle, color, status = null, marker = null, subtitle = '', dark, actions, children }: {
    banner?: string | null; avatar?: string | null; glyph: string; name: string;
    /** The shown handle, without the `@`: only ever one (the editor lists the rest). */
    handle?: string | null; color?: string | null;
    /** The member's status line (IDENTITY §5.9), already checked against clear-on-leave; ours only. */
    status?: string | null;
    /** "dormant since 1 Dec 2026" (lineage.ts `marker`); ours only. */
    marker?: string | null;
    subtitle?: string; dark: boolean; actions?: Snippet; children?: Snippet;
  } = $props();
  const tone = $derived(color ? core.adaptColor(color, dark) : null);
</script>

<header class="profile-head" style="--ring: {tone?.ring ?? 'var(--surface-2)'}; --avatar-ink: {tone?.avatar_ink ?? 'var(--ink)'}">
  <div class="banner" class:empty={!banner} aria-label={banner ? 'Profile banner' : undefined} role={banner ? 'img' : undefined}>
    {#if banner}<AvatarImage hash={banner} glyph="" name="Profile banner" />{/if}
  </div>
  <div class="bar">
    <span class="avatar"><AvatarImage hash={avatar ?? undefined} {glyph} {name} /></span>
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
  <div class="identity">
    <h1 class="display" style="color: {tone?.name ?? 'inherit'}">{name}</h1>
    {#if handle}<p class="handle">@{handle}</p>{/if}
    <StatusLine text={status} class="status" />
    <StatusLine text={marker} class="status" />
    {#if subtitle}<p class="subtitle">{subtitle}</p>{/if}
    {@render children?.()}
  </div>
</header>

<style>
  .profile-head { --inset: var(--s-5); min-width: 0; }
  .identity { display: grid; gap: var(--s-1); padding: var(--s-3) var(--inset) 0; overflow-wrap: anywhere; }
  .identity :global(.bio) { margin: var(--s-2) 0 0; white-space: pre-wrap; line-height: 1.5; }
  @media (max-width: 640px) { .profile-head { --inset: var(--s-4); } }
  .banner { width: 100%; aspect-ratio: 3 / 1; min-height: 128px; overflow: hidden; background: var(--surface-2); }
  .banner.empty { aspect-ratio: 4 / 1; background: color-mix(in srgb, var(--ring) 35%, var(--surface)); }
  .banner :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .bar { display: flex; align-items: flex-end; justify-content: space-between; gap: var(--s-3); margin: 0 var(--inset); }
  .avatar { display: grid; place-items: center; width: clamp(84px, 10vw, 124px); aspect-ratio: 1; margin-top: clamp(-62px, -5vw, -42px); position: relative; flex: none; border-radius: 50%; overflow: hidden;
    background: var(--ring); color: var(--avatar-ink); font-size: var(--fs-3xl); font-weight: 700; box-shadow: 0 0 0 4px var(--bg); }
  .avatar :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--s-2); padding-top: var(--s-3); min-width: 0; }
  h1 { margin: 0; font-size: var(--fs-2xl); line-height: 1.2; overflow-wrap: anywhere; }
  @media (max-width: 560px) {
    .bar { flex-wrap: wrap; gap: 0; }
    .actions { margin-left: auto; }
  }
  .subtitle { margin: 0; color: var(--ink-3); }
  .profile-head :global(.status) { font-size: var(--fs-sm); }
  .handle { margin: calc(-1 * var(--s-1)) 0 0; color: var(--ink-2); overflow-wrap: anywhere; }
</style>
