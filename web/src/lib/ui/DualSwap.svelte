<script lang="ts">
  // "⇄ San Tiago" beside the alternate a list or a front shows (IDENTITY §5.4.1, slice D1b): opens
  // the others, so everyone stays reachable. `onpick` says what a name does; without it, their page.
  import type { Who } from '../fronting-subjects';
  import { andNames } from '../lineage';
  import Face from './Face.svelte';
  import Icon from './Icon.svelte';
  import MenuRow from './kit/MenuRow.svelte';
  import MenuSheet from './kit/MenuSheet.svelte';

  let { name, others, dark, sub, onpick }: {
    /** the one shown */ name: string; others: Who[]; dark: boolean; sub?: (w: Who) => string | null; onpick?: (w: Who) => void;
  } = $props();
  let open = $state(false);
</script>

{#if others.length}
  <button class="swap" aria-haspopup="menu" aria-label="{andNames(others.map((w) => w.name))}, {others.length === 1 ? 'alternate' : 'alternates'} of {name}" onclick={() => (open = true)}>
    <Icon name="swap" size={14} /><span>{others[0].name}{others.length > 1 ? ` +${others.length - 1}` : ''}</span>
  </button>
{/if}
{#if open}
  <MenuSheet title="{name}'s alternates" onclose={() => (open = false)}>
    {#each others as w (w.id)}
      <MenuRow label={w.name} sub={sub?.(w)} href={onpick ? undefined : `#/members/${encodeURIComponent(w.id)}`} onclick={() => { open = false; onpick?.(w); }}>
        {#snippet leading()}<Face who={w} size={36} {dark} />{/snippet}
      </MenuRow>
    {/each}
  </MenuSheet>
{/if}

<style>
  .swap { display: inline-flex; align-items: center; gap: var(--s-1); max-width: 100%; min-height: 28px; padding: 0 var(--s-2); border: 0; border-radius: var(--r-full); background: none; color: var(--ink-3); font: inherit; font-size: var(--fs-sm); cursor: pointer; justify-self: start; }
  .swap:hover { background: var(--surface-2); color: var(--ink-2); }
  .swap span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
