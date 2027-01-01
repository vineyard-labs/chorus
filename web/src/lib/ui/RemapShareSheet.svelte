<script lang="ts">
  // "Share this remap" sheet (I3x A13, M5): exact five explanation lines, one audience choice
  // (sent as a list for buckets), Save / Stop sharing, and explicit offline / no-answer states.
  import { untrack } from 'svelte';
  import type { BucketRow } from '../data';
  import { audienceLabel, type Audience } from '../profile-audience';
  import {
    deleteRemapSharing,
    fetchRemapSharing,
    putRemapSharing,
    readersNoneNote,
    SHARE_COPY,
    shareFiveLines,
    stopBody,
    stopStillNeeded,
    type ShareApiDeps,
    type ShareItem,
  } from '../remap-share';
  import AudienceMenuSheet from './AudienceMenuSheet.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import ValueRow from './kit/ValueRow.svelte';

  export type ShareSheetNotice = {
    kind: 'offline' | 'no_answer' | 'conflict' | 'error';
    message: string;
  };

  let {
    remapId,
    fromName,
    toName,
    item,
    buckets,
    apiDeps,
    initialError = null,
    initialSaved = false,
    onupdated,
    onclose,
  }: {
    remapId: string;
    fromName: string;
    toName: string;
    item: ShareItem;
    buckets: BucketRow[];
    apiDeps?: ShareApiDeps;
    initialError?: ShareSheetNotice | null;
    initialSaved?: boolean;
    onupdated: (updated: ShareItem, toast?: string) => void;
    onclose: () => void;
  } = $props();

  let current = $state<ShareItem>(untrack(() => item));
  let audience = $state<Audience>(
    untrack(() => (item.audience && item.audience.mode !== 'private' ? item.audience : { mode: 'friends' })),
  );
  let picking = $state(false);
  let confirmStop = $state(false);
  let busy = $state<'save' | 'stop' | 'check' | null>(null);
  let notice = $state<ShareSheetNotice | null>(untrack(() => initialError));
  let uncertain = $state(untrack(() => initialError?.kind === 'no_answer'));
  function report(error: ShareSheetNotice | null) {
    uncertain = stopStillNeeded(uncertain, error?.kind ?? null);
    notice = error;
  }
  let saved = $state(untrack(() => initialSaved));

  const bucketNames = $derived(new Map(buckets.map((b) => [b.id, b.name])));
  const lines = $derived(shareFiveLines(fromName, toName));
  const pickedLabel = $derived(audienceLabel(audience, bucketNames));
  const canStop = $derived(current.state === 'on' || uncertain);
  const showReadersNone = $derived(current.state === 'on' && current.readers === 'none');

  async function save() {
    busy = 'save';
    saved = false;
    notice = null;
    const res = await putRemapSharing(remapId, current.expect, audience, apiDeps);
    busy = null;
    if (res.ok) {
      current = res.data;
      if (res.data.audience && res.data.audience.mode !== 'private') audience = res.data.audience;
      report(null);
      saved = true;
      onupdated(res.data, SHARE_COPY.sheet.saved);
      return;
    }
    if (res.kind === 'conflict' && res.item) {
      current = res.item;
      if (res.item.audience && res.item.audience.mode !== 'private') audience = res.item.audience;
      onupdated(res.item);
    }
    report({ kind: res.kind, message: res.message });
  }

  async function checkAgain() {
    busy = 'check';
    const res = await fetchRemapSharing(apiDeps);
    busy = null;
    if (!res.ok) {
      report({ kind: res.kind, message: res.message });
      return;
    }
    const found = res.data.items.find((x) => x.remap_id === remapId);
    if (found) {
      current = found;
      if (found.audience && found.audience.mode !== 'private') audience = found.audience;
      report(null);
      onupdated(found);
    } else {
      report({ kind: 'no_answer', message: SHARE_COPY.errors.no_answer });
    }
  }

  async function stop() {
    busy = 'stop';
    saved = false;
    const res = await deleteRemapSharing(remapId, toName, apiDeps);
    busy = null;
    confirmStop = false;
    if (res.ok) {
      current = res.data;
      report(null);
      onupdated(res.data, SHARE_COPY.stop.stopped);
      onclose();
      return;
    }
    report({ kind: res.kind, message: res.message });
  }
</script>

<Sheet title={SHARE_COPY.sheet.title} onclose={() => { if (!busy) onclose(); }}>
  <ol class="lines">
    {#each lines as line, i (i)}<li>{line}</li>{/each}
  </ol>

  <FormCard label={SHARE_COPY.sheet.audience_label}>
    <ValueRow
      label={SHARE_COPY.sheet.audience_label}
      value={pickedLabel}
      disabled={!!busy}
      onclick={() => (picking = true)}
    />
  </FormCard>

  {#if saved}
    <FormNote icon="check" text={SHARE_COPY.sheet.saved} />
  {/if}
  {#if showReadersNone}
    <FormNote warning icon="alert" text={readersNoneNote(fromName, toName)} />
  {/if}
  {#if !current.can_share && current.reason && !notice}
    <p class="reason">{current.reason}</p>
  {/if}
  {#if notice}
    <div class="notice" role="alert">
      <p>{notice.message}</p>
      {#if uncertain}
        <Button size="sm" disabled={!!busy} onclick={checkAgain}>{SHARE_COPY.errors.check_again}</Button>
      {/if}
    </div>
  {/if}

  {#snippet footer()}
    <div class="actions">
      <Button variant="primary" disabled={!!busy || (!current.can_share && current.state !== 'on')} onclick={save}>
        {SHARE_COPY.sheet.save_button}
      </Button>
      {#if canStop}
        <Button variant="danger" disabled={busy === 'stop'} onclick={() => (confirmStop = true)}>
          {SHARE_COPY.stop.confirm}
        </Button>
      {/if}
    </div>
  {/snippet}
</Sheet>

{#if picking}
  <AudienceMenuSheet
    title={SHARE_COPY.sheet.audience_label}
    value={audience}
    own={true}
    allowPrivate={false}
    {buckets}
    layer={1}
    onpick={(a) => { if (a && a.mode !== 'private') audience = a; }}
    onclose={() => (picking = false)}
  />
{/if}

{#if confirmStop}
  <ConfirmSheet
    danger
    layer={1}
    title={SHARE_COPY.stop.title}
    message={stopBody(fromName, toName)}
    confirm={SHARE_COPY.stop.confirm}
    cancel={SHARE_COPY.stop.cancel}
    busy={busy === 'stop'}
    onconfirm={stop}
    onclose={() => (confirmStop = false)}
  />
{/if}

<style>
  .lines { margin: 0; padding: 0 0 0 20px; display: grid; gap: var(--s-2); font-size: var(--fs-md); line-height: 21px; color: var(--ink); }
  .reason { margin: 0; padding-inline: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .notice { display: grid; gap: var(--s-2); justify-items: start; padding: 10px var(--s-3); border-radius: var(--r-row); border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--line)); background: color-mix(in srgb, var(--danger) 10%, var(--surface)); color: var(--ink); font-size: var(--fs-md); }
  .notice p { margin: 0; }
  .actions { display: grid; gap: 6px; width: 100%; }
</style>
