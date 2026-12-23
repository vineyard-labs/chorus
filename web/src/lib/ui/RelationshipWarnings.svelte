<script lang="ts">
  import { onMount } from 'svelte';
  import { sync } from '../sync/client';

  let { plan }: { plan: () => unknown[] } = $props();
  let me = $state.raw<unknown>();
  onMount(() => {
    // Offline or an older server: this is advisory and never gates Save.
    if (sync.enabledCaps?.includes('ident4')) {
      snapshot = sync.newId();
      void sync.relationshipDevices().then((result) => (me = result), () => {});
    }
  });
  let snapshot: string;
  let lines = $state<string[]>([]);
  $effect(() => {
    const devices = me;
    if (!devices) return;
    // Read reactive draft inputs here, then coalesce changes before crossing into wasm.
    let ops: unknown[];
    try { ops = plan(); }
    catch { lines = []; return; }
    const timer = setTimeout(() => {
      try { lines = sync.relationshipWarnings(devices, ops, snapshot); }
      catch { lines = []; } // A partially edited batch can be invalid.
    }, 180);
    return () => clearTimeout(timer);
  });
</script>

{#each lines as line}<p role="status">{line}</p>{/each}

<style>
  p { color: var(--warn); overflow-wrap: anywhere; }
</style>
