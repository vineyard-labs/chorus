<script lang="ts">
  // The profile's Lineage (IDENTITY §4.2, slice I3d), folded under More: what each remap did to this
  // member, oldest first, each opening that remap in the remap list.
  import type { Lineage } from '../lineage';
  import { lineageLine } from '../lineage-words';
  import Icon from './Icon.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';

  let { lineage, id, nameOf }: { lineage: Lineage; id: string; nameOf: (id: string) => string } = $props();
  const lines = $derived(lineage.touching(id).flatMap((e) => {
    const text = lineageLine(e, id, nameOf);
    return text ? [{ key: `${e.remap}:${e.entry}`, remap: e.remap, text }] : [];
  }));
</script>

{#if lines.length}
  <details>
    <summary>More</summary>
    <SectionLabel label="Lineage" />
    <ul>{#each lines as l (l.key)}<li><a href="#/members/remap/{encodeURIComponent(l.remap)}"><span>{l.text}</span><Icon name="chevron-right" size={18} /></a></li>{/each}</ul>
  </details>
{/if}

<style>
  summary { padding: var(--s-2) 0; color: var(--ink-2); font-size: var(--fs-sm); font-weight: 600; cursor: pointer; }
  ul { margin: 0; padding: 0; list-style: none; border-radius: var(--r-md); background: var(--surface); overflow: hidden; }
  li + li { border-top: 1px solid var(--line); }
  a { display: flex; align-items: center; gap: var(--s-2); min-height: 44px; padding: 10px var(--s-3); color: var(--ink); font-size: var(--fs-md); text-decoration: none; }
  a:hover { background: var(--surface-2); }
  span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
</style>
