<script lang="ts">
  // "Share this remap" sheet (I3x A13, M5): exact five explanation lines, one audience choice
  // (sent as a list for buckets), Save / Stop sharing, and explicit offline / no-answer states.
  // What it knows lives in the page's RemapSharePage, so closing and reopening loses nothing.
  import { untrack } from 'svelte';
  import type { BucketRow } from '../data';
  import { audienceLabel, type Audience } from '../profile-audience';
  import { readersNoneNote, SHARE_COPY, shareFiveLines } from '../remap-share';
  import type { RemapSharePage, ShareNames } from '../remap-share-page.svelte';
  import AudienceMenuSheet from './AudienceMenuSheet.svelte';
  import RemapShareNotice from './RemapShareNotice.svelte';
  import RemapShareStop from './RemapShareStop.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import ValueRow from './kit/ValueRow.svelte';

  let { page, remapId, names, buckets, ontoast, onclose }: {
    page: RemapSharePage;
    remapId: string;
    names: ShareNames;
    buckets: BucketRow[];
    ontoast: (text: string) => void;
    onclose: () => void;
  } = $props();

  const item = $derived(page.item(remapId));
  const shared = (): Audience | null => (item?.audience && item.audience.mode !== 'private' ? item.audience : null);
  let audience = $state<Audience>(untrack(() => shared() ?? { mode: 'friends' }));
  let picking = $state(false);
  let confirmStop = $state(false);
  let saved = $state(false);

  const busy = $derived(page.busy(remapId));
  const canSave = $derived(page.canSave(remapId));
  const bucketNames = $derived(new Map(buckets.map((b) => [b.id, b.name])));
  const lines = $derived(shareFiveLines(names.from, names.to));

  // another revision came (saved, a conflict, a check): show who it is shared with now
  let seen = untrack(() => item?.expect);
  $effect.pre(() => {
    if (item?.expect === seen) return;
    seen = item?.expect;
    audience = shared() ?? untrack(() => audience);
  });

  async function save() {
    saved = false;
    const res = await page.save(remapId, audience, names);
    if (!res?.ok) return;
    saved = true;
    ontoast(SHARE_COPY.sheet.saved);
  }
</script>

<Sheet title={SHARE_COPY.sheet.title} onclose={() => { if (!busy) onclose(); }}>
  <ol class="lines">
    {#each lines as line, i (i)}<li>{line}</li>{/each}
  </ol>

  <FormCard label={SHARE_COPY.sheet.audience_label}>
    <ValueRow
      label={SHARE_COPY.sheet.audience_label}
      value={audienceLabel(audience, bucketNames)}
      disabled={!!busy || !canSave}
      onclick={() => (picking = true)}
    />
  </FormCard>

  {#if saved && item?.state === 'on'}
    <FormNote icon="check" text={SHARE_COPY.sheet.saved} />
  {/if}
  {#if item?.state === 'on' && item.readers === 'none'}
    <FormNote warning icon="alert" text={readersNoneNote(names.from, names.to)} />
  {/if}
  {#if item && !item.can_share && item.reason && !page.notice(remapId)}
    <p class="reason">{item.reason}</p>
  {/if}
  <RemapShareNotice {page} {remapId} />

  {#snippet footer()}
    <div class="actions">
      {#if canSave}
        <Button variant="primary" disabled={!!busy} onclick={save}>{SHARE_COPY.sheet.save_button}</Button>
      {/if}
      {#if page.canStop(remapId)}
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
  <RemapShareStop {page} {remapId} {names} layer={1} onclose={() => { confirmStop = false; saved = false; }}
    onstopped={() => { ontoast(SHARE_COPY.stop.stopped); onclose(); }} />
{/if}

<style>
  .lines { margin: 0; padding: 0 0 0 20px; display: grid; gap: var(--s-2); font-size: var(--fs-md); line-height: 21px; color: var(--ink); }
  .reason { margin: 0; padding-inline: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .actions { display: grid; gap: 6px; width: 100%; }
</style>
