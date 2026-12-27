<script lang="ts">
  import { frontingLayers, FRONTING_LAYERS } from '../../duals';
  import { frontLayers } from '../../front-view';
  import { sync, type Projection } from '../../sync/client';
  import RelationshipWarnings from '../RelationshipWarnings.svelte';
  import FormCard from '../kit/FormCard.svelte';
  import SectionLabel from '../kit/SectionLabel.svelte';
  import Switch from '../kit/Switch.svelte';
  import Button from '../kit/Button.svelte';

  let { projection }: { projection: Projection } = $props();
  let enabled = $state(sync.mayWriteCapability('ident1'));
  $effect(() => sync.subscribe(() => { enabled = sync.mayWriteCapability('ident1'); }));
  const defaults = ['front', 'cocon'];
  const stored = $derived(frontingLayers(projection, sync.accountId));
  const layers = $derived.by(() => {
    const known = frontLayers(projection, sync.accountId);
    const missing = (stored ?? []).filter(id => !known.some(l => l.id === id));
    return [...known, ...missing.map(id => ({ id, name: 'Unavailable layer (' + id + ')' }))];
  });
  let selected = $derived(stored ?? defaults);
  const dirty = $derived(JSON.stringify(selected) !== JSON.stringify(stored ?? defaults));
  const valid = $derived(selected.length > 0 && selected.length <= 16);
  let ready = $state(false);
  let error = $state('');
  function change(ids: string[]) {
    ready = false;
    error = '';
    selected = ids;
  }
  const plan = $derived.by(() => {
    if (!dirty || !valid) return null;
    const value = selected.length === 2 && defaults.every(id => selected.includes(id)) ? null : selected;
    return { id: sync.newId(), kind: 'pref.set', scope: sync.accountScope, entity_id: null,
      payload: { device: '', key: FRONTING_LAYERS, value } };
  });
  function save() {
    if (!plan || !ready || !sync.mayWriteCapability('ident1')) return;
    try { sync.createBatch([plan]); ready = false; }
    catch (e) { error = String(e); }
  }
</script>

{#if enabled}
  <SectionLabel label="What counts as fronting" />
  <p>These layers count in Members. Private chats and chat alerts use them unless a front has its own settings.</p>
  <FormCard>
    {#each layers as l (l.id)}
      <Switch label={l.name} checked={selected.includes(l.id)}
        onchange={on => change(layers.filter(x => x.id === l.id ? on : selected.includes(x.id)).map(x => x.id))} />
    {/each}
  </FormCard>
  <Button variant="quiet" onclick={() => change(defaults)}>Use default</Button>
  {#if !valid}<p role="status">Choose between 1 and 16 layers.</p>{/if}
  {#if dirty}
    {#if plan}
      {#key plan}<RelationshipWarnings plan={() => [plan]} onready={() => ready = true} />{/key}
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
    <Button variant="primary" disabled={!plan || !ready} onclick={save}>Save</Button>
  {/if}
{/if}

<style>
  p { color: var(--ink-2); margin: 0; font-size: var(--fs-sm); }
</style>
