<script lang="ts">
  // What the last answer about a share said, with Check again while a write has none (I3x A13).
  import { SHARE_COPY } from '../remap-share';
  import type { RemapSharePage } from '../remap-share-page.svelte';
  import Button from './kit/Button.svelte';

  let { page, remapId }: { page: RemapSharePage; remapId: string } = $props();
  const notice = $derived(page.notice(remapId));
</script>

{#if notice}
  <div class="notice" role="alert">
    <p>{notice.message}</p>
    {#if page.isUnresolved(remapId) || notice.kind === 'no_answer'}
      <Button size="sm" disabled={!!page.busy(remapId)} onclick={() => page.check(remapId)}>{SHARE_COPY.errors.check_again}</Button>
    {/if}
  </div>
{/if}

<style>
  .notice { display: grid; gap: var(--s-2); justify-items: start; padding: 10px var(--s-3); border-radius: var(--r-row); border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--line)); background: color-mix(in srgb, var(--danger) 10%, var(--surface)); color: var(--ink); font-size: var(--fs-md); }
  .notice p { margin: 0; }
</style>
