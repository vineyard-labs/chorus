<script lang="ts">
  // One stored relationship: its note, who sees it, and Remove. A subsystem's own link row and one that
  // is over can only be removed here: their other fields are written by the subsystem sheet, or by nobody.
  import { buckets, relationshipTypes, storedRelationship } from '../data';
  import { canWriteExclusions } from '../chat-exclusions';
  import { screens } from '../lazy-screens';
  import { audienceOf } from '../profile-audience';
  import { isSubsystemLink, relationshipRows } from '../relationship-rows';
  import { sync, type Projection } from '../sync/client';
  import AudienceChip from './AudienceChip.svelte';
  import Lazy from './Lazy.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';

  let { projection, id, title, more = false, layer = 0, onclose }: {
    projection: Projection; id: string; title: string; /** its other settings can be opened from here */ more?: boolean; layer?: number; onclose: () => void;
  } = $props();
  const fields = $derived(storedRelationship(projection, id)?.fields);
  const view = $derived(relationshipRows(projection, sync.accountId, [id]).get(id));
  // the pref can link it again after a delete, so a deleted row still counts there
  const link = $derived(isSubsystemLink(projection, sync.accountId, id));
  const bare = $derived(link || (typeof fields?.until_at === 'number' && fields.until_at <= Date.now()));
  const type = $derived(relationshipTypes(projection).find((t) => t.id === fields?.type_id)?.name);
  let writable = $state(canWriteExclusions(sync));
  $effect(() => sync.subscribe(() => { writable = canWriteExclusions(sync); }));
  // only what needs `ident4` waits for it (core says which): never Remove, never a plain edit
  const locked = $derived(!!view?.needs.includes('ident4') && !writable);
  // svelte-ignore state_referenced_locally
  let note = $state(typeof fields?.note === 'string' ? fields.note : '');
  let moreOpen = $state(false);
  function patch(change: Record<string, unknown>) {
    if (view?.needs.includes('ident4') && !canWriteExclusions(sync)) return;
    sync.create('relationship.set', sync.accountScope, id, fields?.form === 'v2' ? { form: 'v2', ...change } : change);
  }
</script>

{#if moreOpen}
  <Lazy load={screens.relationMore} {projection} {id} {layer} {onclose} />
{:else if fields && view && (link || fields.deleted_at == null)}
  <Sheet {title} subtitle={bare ? type : null} {layer} {onclose}>
    {#if !bare}
      {#if view.groups}<small>Friends can see a group here only if they can see the group and everyone in it.</small>{/if}
      {#if locked}<p role="status">This can't be changed right now. Connect to your server and try again.</p>{/if}
      <label>Note <input bind:value={note} maxlength="300" /></label>
      <Button type="button" disabled={locked} onclick={() => { patch({ note: note.trim() || null }); onclose(); }}>Save</Button>
      <AudienceChip label="Relationship" value={audienceOf(fields.visibility ?? { mode: 'private' })} own={!locked} buckets={buckets(projection)} onchange={(a) => patch({ visibility: a ?? { mode: 'private' } })} />
      {#if more}<Button variant="quiet" block type="button" onclick={() => { moreOpen = true; }}>More</Button>{/if}
    {/if}
    <Button variant="danger-soft" type="button" class="danger" onclick={() => { sync.create('relationship.delete', sync.accountScope, id, {}); onclose(); }}>Remove</Button>
  </Sheet>
{/if}

<style>
  label { display: grid; gap: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); }
  input { box-sizing: border-box; width: 100%; min-width: 0; padding: var(--s-3) 14px; border: 0; border-radius: var(--r-row); background: var(--surface-2); color: var(--ink); font: inherit; font-size: var(--fs-md); }
</style>
