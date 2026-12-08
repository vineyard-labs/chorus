<script lang="ts">
  // What this browser's storage can't do right now, wherever the app is (the shell, and setup, r19):
  // a newer Chorus took it over, saving is failing, or a change is held by neither IndexedDB nor the
  // page-close journal yet (r18).
  import { sync } from '../../sync/client';
  import { STORAGE_NEWER_TEXT } from '../../notices';

  const read = () => ({ newer: sync.storageWait === 'newer', full: sync.storageFull, risk: sync.atRisk });
  let s = $state(read());
  $effect(() => sync.subscribe(() => { s = read(); }));
</script>

{#if s.newer}
  <p class="storage-note" role="alert">{STORAGE_NEWER_TEXT}</p>
{/if}
{#if s.full}
  <p class="storage-note" role="alert">
    This browser's storage is full, so changes made here aren't saved on this device yet, and
    they don't sync until they are. Free some space and keep this tab open: they save and sync then.
  </p>
{:else if s.risk}
  <!-- r18: neither IndexedDB nor the page-close journal holds a change yet -->
  <p class="storage-note" role="status">
    A change made here isn't saved on this device yet. Keep this tab open until this note goes away.
  </p>
{/if}

<style>
  .storage-note { margin: 0; padding: var(--s-3) var(--s-6); font-size: var(--fs-sm); background: var(--accent-soft); }
</style>
