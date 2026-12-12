<script lang="ts">
  // "recorded as Wren", small, under a name that reads as someone else (IDENTITY §4.2, §13.1; slice
  // I3d). The recorded member can always be opened.
  import { between, LATE, type Byline } from '../lineage';

  let { by, nameOf }: { by: Byline; nameOf: (id: string) => string } = $props();
</script>

<span class="recorded-as">recorded as {#each by.recorded as id, i (id)}{between(i, by.recorded.length)}<a href="#/profile/{encodeURIComponent(id)}">{nameOf(id)}</a>{/each}{by.late ? LATE : ''}</span>

<style>
  .recorded-as { display: block; min-width: 0; color: var(--ink-3); font-size: var(--fs-xs); font-weight: 400; line-height: 1.35; overflow-wrap: anywhere; }
  a { color: inherit; }
</style>
