<script lang="ts">
  // What a relationship does and what saving changes (IDENTITY_STEP2 §6.3), in core's sentences and
  // core's order. The warning that something wasn't checked is shown as it comes, always (D-545).
  import type { ImpactPreview } from '../core';
  import SectionLabel from './kit/SectionLabel.svelte';

  let { preview }: { preview: ImpactPreview } = $props();
</script>

{#snippet part(label: string, lines: string[])}
  {#if lines.length}<SectionLabel {label} /><ul>{#each lines as line (line)}<li>{line}</li>{/each}</ul>{/if}
{/snippet}

<section class="impact" aria-label="What this relationship does">
  {@render part('What this relationship does', preview.sentences)}
  {#each preview.banner as line (line)}<p>{line}</p>{/each}
  {@render part('Who gains access', preview.gains)}
  {@render part('Who loses access', preview.losses)}
  {@render part('Conditional or future changes', preview.conditional)}
  {#if preview.incomplete_warning}<p class="warn" role="status">{preview.incomplete_warning}</p>{/if}
  {@render part('Display and lists', preview.display)}
  {#if preview.no_access_change}<p>{preview.no_access_change}</p>{/if}
  <p class="quiet">{preview.footer}</p>
</section>

<style>
  .impact { display: grid; gap: var(--s-2); padding: var(--s-3); border-radius: var(--r-md); background: var(--surface-2); overflow-wrap: anywhere; }
  p, ul { margin: 0; font-size: var(--fs-sm); line-height: 19px; }
  ul { display: grid; gap: var(--s-1); padding: 0 0 0 var(--s-4); }
  .quiet { color: var(--ink-3); }
  .warn { color: var(--warn); }
</style>
