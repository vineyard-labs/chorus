<script lang="ts">
  import { onMount } from 'svelte';
  import { sync } from '../sync/client';

  let { plan }: { plan: () => unknown[] } = $props();
  let me = $state.raw<unknown>();
  onMount(() => {
    // Offline or an older server: this is advisory and never gates Save.
    if (sync.enabledCaps?.includes('ident4')) void sync.relationshipDevices().then((result) => (me = result), () => {});
  });
  const lines = $derived.by(() => {
    if (!me) return [];
    try { return sync.relationshipWarnings(me, plan()); }
    catch { return []; } // A partially edited batch can be invalid.
  });
</script>

{#each lines as line}<p role="status">{line}</p>{/each}

<style>
  p { color: var(--ink-2); overflow-wrap: anywhere; }
</style>
