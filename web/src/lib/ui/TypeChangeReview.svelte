<script lang="ts">
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  // "Review changes to <Type>" (IDENTITY_STEP2 §6.3, D-535): core's preview of a change to a type
  // that relationships use, shown line for line as core worded it. Its warning is never hidden and
  // no line is derived here (D-545).
  import Button from './kit/Button.svelte';
  import FormNote from './kit/FormNote.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Sheet from './Sheet.svelte';
  import type { TypePreview } from '../core';

  let { plan, preview, onapply, onback, layer = 1 }: {
    plan?: () => unknown[];
    preview: Pick<TypePreview, 'title' | 'banner' | 'gains' | 'losses' | 'conditional' | 'display' | 'incomplete_warning' | 'no_access_change' | 'footer' | 'total_rows'>;
    onapply: () => void; onback: () => void; layer?: number;
  } = $props();
  const n = $derived(preview.total_rows);
  const sections = $derived([
    { label: 'Who gains access', lines: [...preview.gains] },
    { label: 'Who loses access', lines: [...preview.losses] },
    { label: 'Conditional or future changes', lines: [...preview.conditional] },
  ]);
</script>

<Sheet title={preview.title} onclose={onback} {layer}>
  <div class="review">
    {#each preview.banner as line (line)}<p class="banner">{line}</p>{/each}
    {#each sections as s (s.label)}{#if s.lines.length}
      <SectionLabel label={s.label} />
      <ul>{#each s.lines as line (line)}<li>{line}</li>{/each}</ul>
    {/if}{/each}
    {#if preview.incomplete_warning}<FormNote warning icon="alert" text={preview.incomplete_warning} />{/if}
    {#if preview.display.length}
      <SectionLabel label="Display and lists" />
      <ul>{#each [...preview.display] as line (line)}<li>{line}</li>{/each}</ul>
    {/if}
    {#if preview.no_access_change}<p>{preview.no_access_change}</p>{/if}
    {#if plan}<RelationshipWarnings {plan} />{/if}
    <p class="footer">{preview.footer}</p>
  </div>
  {#snippet footer()}
    <Button variant="quiet" onclick={onback}>Back</Button>
    <Button variant="primary" grow onclick={onapply}>{n > 0 ? `Apply to ${n} relationship${n === 1 ? '' : 's'}` : 'Save changes'}</Button>
  {/snippet}
</Sheet>

<style>
  .review { display: grid; gap: var(--s-2); }
  .banner { margin: 0; font-weight: 600; }
  ul { margin: 0; padding-left: var(--s-4); display: grid; gap: var(--s-1); }
  p { margin: 0; }
  .footer { color: var(--ink-3); font-size: var(--fs-sm); }
</style>
