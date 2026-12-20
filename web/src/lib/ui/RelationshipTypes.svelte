<script lang="ts">
  // Members › Advanced › Relationships (IDENTITY_STEP2 §6.2, D-540): the four starter templates
  // and the account's own types, each opening the type editor with "Effects and rules".
  import Button from './kit/Button.svelte';
  import MenuRow from './kit/MenuRow.svelte';
  import PageHeader from './kit/PageHeader.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import RelationshipTypeEditor from './RelationshipTypeEditor.svelte';
  import { relationshipTypes } from '../data';
  import { sync, type Projection } from '../sync/client';
  import { effectsSummary, formOf, starters, type StarterKey } from '../type-editor';

  let { projection }: { projection: Projection } = $props();
  const list = $derived(starters(projection, sync.accountId));
  const own = $derived(relationshipTypes(projection).filter((t) => !list.some((s) => s.id === t.id)));
  let editing = $state<{ id: string | null; template: StarterKey | null } | null>(null);
</script>

<section class="page">
  <PageHeader title="Relationships" />
  <SectionLabel label="Starter templates" />
  <div class="rows">
    {#each list as s (s.key)}<MenuRow label={s.name} sub={s.description} onclick={() => (editing = { id: s.id, template: s.key })} />{/each}
  </div>
  <SectionLabel label="Your types" />
  <div class="rows">
    {#each own as t (t.id)}
      {@const f = formOf(projection, t.id)}
      <MenuRow label={t.is_symmetric || !t.inverse_name ? t.name : `${t.name} / ${t.inverse_name}`} sub={f ? effectsSummary(f) : null} onclick={() => (editing = { id: t.id, template: null })} />
    {/each}
  </div>
  <Button variant="soft" block onclick={() => (editing = { id: null, template: null })}>New relationship type</Button>
</section>
{#if editing}
  <RelationshipTypeEditor {projection} typeId={editing.id} template={editing.template} advanced onclose={() => (editing = null)} />
{/if}

<style>
  .page { display: grid; gap: var(--s-3); max-width: 720px; align-content: start; }
  .rows { display: grid; }
</style>
