<script lang="ts">
  // Chat info › Advanced › Exclude members (IDENTITY §5.7, D-264; R2c). Account preference only:
  // available for all own accounts, channels and threads, never manager-gated. The service worker
  // and offline outbox keep writes ordinary pref.set ops once the server acknowledged ident4.
  import { untrack } from 'svelte';
  import Button from './kit/Button.svelte';
  import { sync, type Projection } from '../sync/client';
  import {
    EXCLUSION_COPY,
    canWriteExclusions,
    deviceInseparable,
    exclusionChoices,
    exclusionCopy,
    exclusionNameOf,
    exclusionNotes,
    exclusionSelection,
    inheritedExclusions,
    saveExclusions,
  } from '../chat-exclusions';
  import { lineageOf } from '../lineage';
  import type { ChannelRow, SpaceRow } from '../data';

  let { projection, channel, space }: {
    projection: Projection;
    channel: ChannelRow | undefined;
    space: SpaceRow | undefined;
  } = $props();

  const initialAccount = sync.accountId;
  const initialStored = untrack(() => channel ? exclusionSelection(projection, initialAccount, channel.id) : []);
  let accountId = $state(initialAccount);
  let canWrite = $state(canWriteExclusions(sync));
  $effect(() => {
    const refresh = () => {
      accountId = sync.accountId;
      canWrite = canWriteExclusions(sync);
    };
    refresh();
    return sync.subscribe(refresh);
  });

  const stored = $derived(channel ? exclusionSelection(projection, accountId, channel.id) : []);
  const storedKey = $derived(stored.join('\u0000'));
  const choices = $derived(channel ? exclusionChoices(projection, accountId, channel.id) : []);
  const inherited = $derived(channel ? inheritedExclusions(projection, accountId, channel.id, lineageOf(projection, accountId)) : null);
  let selected = $state<string[]>(initialStored);
  let dirty = $state(false);
  let synced = '';
  $effect(() => {
    const key = storedKey;
    if (key !== synced) {
      synced = key;
      selected = [...stored];
      dirty = false;
    }
  });
  const chosen = $derived([...new Set(selected)]);
  const inseparable = $derived(chosen.length ? deviceInseparable(projection, accountId) : {});
  const notes = $derived(exclusionNotes({
    selected: chosen,
    nameOf: exclusionNameOf(projection, accountId),
    inseparable,
    inherited,
  }));

  function toggle(id: string, checked: boolean) {
    if (!canWrite) return;
    const next = checked ? [...new Set([...selected, id])] : selected.filter((x) => x !== id);
    selected = next;
    dirty = [...new Set(next)].sort().join('\u0000') !== [...stored].sort().join('\u0000');
  }

  function save() {
    if (!channel || !canWrite) return;
    if (saveExclusions(sync, channel.id, selected)) dirty = false;
  }
</script>

{#if channel}
  <details class="chat-advanced">
    <summary>{EXCLUSION_COPY.advanced}</summary>
    <section class="exclusion-editor" aria-label={EXCLUSION_COPY.heading}>
      <h3>{EXCLUSION_COPY.heading}</h3>
      <p class="hint">{exclusionCopy(space?.kind)}</p>
      <fieldset class="members" disabled={!canWrite}>
        <legend class="sr-only">{EXCLUSION_COPY.heading}</legend>
        {#each choices as choice (choice.id)}
          <label class="member-row" class:muted={choice.deleted || choice.archived}>
            <input type="checkbox" checked={selected.includes(choice.id)} disabled={!canWrite}
              onchange={(e) => toggle(choice.id, e.currentTarget.checked)} />
            <span>{choice.name}</span>
            {#if choice.archived && !choice.deleted}<small>Archived</small>{/if}
          </label>
        {:else}
          <p class="hint">No members.</p>
        {/each}
      </fieldset>
      {#each notes as note, i (i)}<p class="note">{note}</p>{/each}
      <div class="actions">
        <Button variant="primary" size="sm" disabled={!canWrite || !dirty} onclick={save}>Save</Button>
      </div>
    </section>
  </details>
{/if}

<style>
  .chat-advanced { padding: 0 var(--s-4) var(--s-2); border-bottom: 1px solid var(--line); }
  .chat-advanced summary { cursor: pointer; color: var(--accent); font-weight: 600; font-size: var(--fs-sm); padding: var(--s-3) 0; }
  .exclusion-editor { display: grid; gap: var(--s-2); padding: 0 0 var(--s-3); text-align: left; }
  h3 { margin: 0; font-size: var(--fs-sm); font-weight: 600; color: var(--accent); }
  .hint { margin: 0; color: var(--ink-2); font-size: var(--fs-sm); line-height: 18px; }
  .members { display: grid; gap: 1px; margin: 0; padding: 0; border: 0; min-width: 0; }
  .member-row { display: flex; align-items: center; gap: var(--s-2); min-height: 36px; padding: 4px 0; color: var(--ink); font-size: var(--fs-sm); cursor: pointer; }
  .member-row.muted { color: var(--ink-3); }
  .member-row input { width: 18px; height: 18px; accent-color: var(--accent); }
  .member-row small { color: var(--ink-3); font-size: var(--fs-xs); }
  .members:disabled .member-row { cursor: default; opacity: 0.65; }
  .note { margin: 0; color: var(--ink-3); font-size: var(--fs-xs); line-height: 17px; }
  .actions { display: flex; justify-content: flex-end; padding-top: var(--s-1); }
  .sr-only { position: absolute; width: 1px; height: 1px; padding: 0; margin: -1px; overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0; }
</style>
