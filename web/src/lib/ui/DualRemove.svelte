<script lang="ts">
  // "Remove this dual?" (IDENTITY §5.4.1, slice D1b): only the rows of the dual on screen go. The duals
  // it took the place of are named, ticked, and come back with it; unticked they stay under Ended.
  import { blockedBy, changedSince, removeDual, writerOf } from '../dual-edit';
  import { dualsOf, endName, sameRows, type Dual } from '../duals';
  import { andNames } from '../lineage';
  import { sync, type Projection } from '../sync/client';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import FormCard from './kit/FormCard.svelte';
  import Switch from './kit/Switch.svelte';

  let { projection, dual, name, layer = 0, onclose, ondone }: {
    projection: Projection; dual: Dual; name: (id: string) => string; layer?: number; onclose: () => void; /** after it is written */ ondone: () => void;
  } = $props();

  const duals = $derived(dualsOf(projection, sync.accountId));
  const before = $derived(duals?.before(dual) ?? []);
  let left = $state<Dual[]>([]);
  let error = $state('');
  const names = (d: Dual) => andNames(d.ends.filter((e) => !e.twin).map((e) => endName(e, name)));

  function remove() {
    const back = before.filter((b) => !left.some((l) => sameRows(l, b)));
    error = changedSince(duals, [dual, ...back]) ?? blockedBy(duals, back, dual.until, dual, name) ?? '';
    if (error) return;
    try { sync.createBatch(removeDual(writerOf(projection, sync.accountId, () => sync.newId()), dual, back)); ondone(); } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
</script>

<ConfirmSheet danger {layer} title="Remove this dual?" message="It goes as if it was never recorded. Their switches, posts and messages don't change." confirm="Remove" onconfirm={remove} {onclose}>
  {#each before as b (b.rows[0].id)}
    {@const on = !left.some((l) => sameRows(l, b))}
    <FormCard><Switch label="Bring back the dual of {names(b)}" checked={on} onchange={(v) => (left = v ? left.filter((l) => !sameRows(l, b)) : [...left, b])} /></FormCard>
  {/each}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</ConfirmSheet>

<style>
  .error { margin: 0; padding-inline: var(--s-1); color: var(--danger); font-size: var(--fs-md); overflow-wrap: anywhere; }
</style>
