<script lang="ts">
  import { onMount } from 'svelte';
  import { sync } from '../sync/client';

  let { plan, onready }: { plan: () => unknown[]; /** the device check is over, and what it said */ onready?: (lines: string[]) => void } = $props();
  let me = $state.raw<unknown>();
  onMount(() => {
    let gone = false; // a late answer to a request nobody waits for any more says nothing
    const settle = (result?: unknown) => {
      if (gone) return;
      if (result) me = result;
      else onready?.([]);
    };
    // Offline or an older server: this is advisory and never gates Save.
    if (sync.enabledCaps?.some(cap => ['ident1', 'ident4', 'ident4m'].includes(cap))) {
      snapshot = sync.newId();
      void sync.relationshipDevices().then(settle, () => settle());
    } else settle();
    return () => { gone = true; };
  });
  let snapshot: string;
  let lines = $state<string[]>([]);
  $effect(() => {
    const devices = me;
    if (!devices) return;
    // Read reactive draft inputs here, then coalesce changes before crossing into wasm.
    let ops: unknown[];
    try { ops = plan(); }
    catch { lines = []; onready?.([]); return; }
    const timer = setTimeout(() => {
      try { lines = sync.relationshipWarnings(devices, ops, snapshot); }
      catch { lines = []; } // A partially edited batch can be invalid.
      onready?.(lines);
    }, 180);
    return () => clearTimeout(timer);
  });
</script>

{#each lines as line}<p role="status">{line}</p>{/each}

<style>
  p { color: var(--warn); overflow-wrap: anywhere; }
</style>
