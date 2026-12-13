<script lang="ts">
  // Picking members in the remap sheet (slice I3b): faces with a check, a search once the list is
  // long, and the archived ones folded under it.
  import { fuzzy, type MemberRow } from '../data';
  import MemberPickRow from './MemberPickRow.svelte';
  import FormCard from './kit/FormCard.svelte';
  import TextField from './kit/TextField.svelte';

  let { members, archived = [], chosen, sub, ontoggle, dark = false, label }: {
    members: MemberRow[]; archived?: MemberRow[]; chosen: string[]; sub?: (id: string) => string | null;
    ontoggle: (id: string) => void; dark?: boolean; label: string;
  } = $props();
  let query = $state('');
  const long = $derived(members.length + archived.length > 8);
  const match = (list: MemberRow[]) => (query.trim() ? list.filter((m) => fuzzy(query, [m.name, m.display_name].filter(Boolean).join(' ')) !== null) : list);
  const here = $derived(match(members));
  const away = $derived(match(archived));
</script>

{#snippet rows(list: MemberRow[])}
  {#each list as m (m.id)}
    <MemberPickRow member={m} {dark} on={chosen.includes(m.id)} sub={sub?.(m.id)} onclick={() => ontoggle(m.id)} />
  {/each}
{/snippet}

{#if long}<TextField type="search" placeholder="Search members" aria-label="Search members" bind:value={query} />{/if}
{#if here.length}<FormCard {label}>{@render rows(here)}</FormCard>{/if}
{#if away.length}
  <details open={!!query.trim() || away.some((m) => chosen.includes(m.id))}>
    <summary>Archived</summary>
    <FormCard label="Archived">{@render rows(away)}</FormCard>
  </details>
{/if}
{#if query.trim() && !here.length && !away.length}<p class="none">No one matches.</p>{/if}

<style>
  summary { padding: var(--s-2) var(--s-1); color: var(--ink-2); font-size: var(--fs-md); cursor: pointer; }
  .none { margin: 0; padding: var(--s-3) var(--s-1); color: var(--ink-3); }
</style>
