<script lang="ts">
  // An ended dual on a member's page (IDENTITY §5.4.1, slice D1b): bring back the whole set of rows
  // that ended together, or remove it. Each checks the rows on screen against the latest first.
  import { blockedBy, changedSince, reviveDual, writerOf } from '../dual-edit';
  import { dualsOf, type Past } from '../duals';
  import { dateText } from '../lineage';
  import { sync, type Projection } from '../sync/client';
  import DualRemove from './DualRemove.svelte';
  import MenuRow from './kit/MenuRow.svelte';
  import MenuSheet from './kit/MenuSheet.svelte';

  let { projection, past, title, name, onclose }: {
    projection: Projection; past: Past; /** "Dual with San Tiago" */ title: string; name: (id: string) => string; onclose: () => void;
  } = $props();

  let removing = $state(false);
  let error = $state('');
  function revive() {
    const dual = past.dual;
    if (!dual) return;
    const latest = dualsOf(projection, sync.accountId);
    error = changedSince(latest, [dual]) ?? blockedBy(latest, [dual], null, null, name) ?? '';
    if (error) return;
    try { sync.createBatch(reviveDual(writerOf(projection, sync.accountId, () => sync.newId()), dual)); onclose(); } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
</script>

{#if removing && past.dual}
  <DualRemove {projection} dual={past.dual} {name} onclose={onclose} ondone={onclose} />
{:else}
  <MenuSheet {title} subtitle="until {dateText(past.until)}" {onclose}>
    <MenuRow icon="history" label="Bring it back" sub="As if it had not ended" onclick={revive} />
    <MenuRow icon="delete" danger label="Remove it, it was a mistake" onclick={() => { error = ''; removing = true; }} />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </MenuSheet>
{/if}

<style>
  .error { margin: 0; padding: var(--s-2) var(--s-1) 0; color: var(--danger); font-size: var(--fs-md); overflow-wrap: anywhere; }
</style>
