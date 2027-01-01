<script lang="ts">
  // Members › Advanced › Remap (IDENTITY §4.7, §4.11; slice I3b; I3x A13, M6): every remap in the
  // order they apply, Reverse and Apply again, optional sharing controls, and the way into a new one.
  import { onMount, untrack } from 'svelte';
  import { buckets } from '../data';
  import {
    changeLine, emptyRemaps, names, remapAppliedArchives, remapAppliedMoves, remapRecordedToast, remapWaitingEdits, reverseBatch, STALE, waitingRemapsLine,
  } from '../remap';
  import { held } from '../held-state.svelte';
  import { oneToOneRemap } from '../lineage';
  import { ownMembers, type RecordedRemap } from '../remap-input';
  import {
    deleteRemapSharing,
    fetchRemapSharing,
    SHARE_COPY,
    sharedWithLine,
    type ShareApiDeps,
    type ShareItem,
    type ShareListResponse,
  } from '../remap-share';
  import { dateText, memberNames, spanText } from '../remap-words';
  import { sync, type Projection } from '../sync/client';
  import RemapShareSheet from './RemapShareSheet.svelte';
  import RemapSheet from './RemapSheet.svelte';
  import Button from './kit/Button.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import EmptyState from './kit/EmptyState.svelte';
  import FormCard from './kit/FormCard.svelte';
  import Pill from './kit/Pill.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Switch from './kit/Switch.svelte';

  let { projection, dark = false, at, initialSharing = null, shareApiDeps }: {
    projection: Projection;
    dark?: boolean;
    /** The remap a profile's Lineage line points at. */
    at?: string;
    initialSharing?: ShareListResponse | null;
    shareApiDeps?: ShareApiDeps;
  } = $props();
  /** Takes the reader, and the keyboard, to that remap: once when it opens, and again for another. */
  function pointed(node: HTMLElement, here: boolean) {
    let was = false;
    const update = (is: boolean) => {
      if (is && !was) { node.focus({ preventScroll: true }); node.scrollIntoView({ block: 'center' }); }
      was = is;
    };
    update(here);
    return { update };
  }
  const remaps = $derived.by(() => { void projection; return sync.remaps(); });
  const remapIds = $derived(new Set(remaps.map((r) => r.id)));
  const waiting = $derived(waitingRemapsLine(held.view));
  const empty = $derived(remaps.length ? null : emptyRemaps(held.view));
  const known = $derived(memberNames(projection, sync.accountId));
  const name = (id: string) => known.get(id) ?? 'Someone';
  const rows = $derived(new Map(ownMembers(projection, sync.accountId).map((m) => [m.id, m])));
  const bucketRows = $derived(buckets(projection));
  const bucketNames = $derived(new Map(bucketRows.map((b) => [b.id, b.name])));
  /** As core's preview reads it: anything but "only us". */
  const beyondUs = (id: string) => {
    const v = projection.rows.member?.[id]?.fields.visibility;
    return v != null && (v as { mode?: unknown }).mode !== 'private';
  };

  let creating = $state(false);
  let said = $state('');
  let all = $state(new Set<string>());
  let asking = $state.raw<RecordedRemap | null>(null);
  let unarchive = $state<string[]>([]);
  let error = $state('');

  // I3x M6: ask GET /remaps/sharing once when the Remap page opens.
  let sharingMode = $state<'on' | 'off' | null>(untrack(() => initialSharing?.mode ?? null));
  let shareItems = $state<ShareItem[]>(untrack(() => initialSharing?.items ?? []));
  let shareOpen = $state.raw<{ remap: RecordedRemap; item: ShareItem; from: string; to: string } | null>(null);
  let stopOtherError = $state('');
  let stoppingOther = $state<string | null>(null);

  const shareById = $derived(new Map(shareItems.map((item) => [item.remap_id, item])));
  const otherShares = $derived(
    sharingMode === 'on'
      ? shareItems.filter((item) => item.state === 'on' && !remapIds.has(item.remap_id))
      : [],
  );

  onMount(() => {
    if (initialSharing !== null) return;
    let cancelled = false;
    void fetchRemapSharing(shareApiDeps).then((res) => {
      if (cancelled) return;
      if (res.ok && res.data.mode === 'on') {
        sharingMode = res.data.mode;
        shareItems = res.data.items;
      } else {
        sharingMode = null;
        shareItems = [];
      }
    });
    return () => { cancelled = true; };
  });

  function updateShareItem(updated: ShareItem, toast?: string) {
    const next = shareItems.filter((x) => x.remap_id !== updated.remap_id);
    shareItems = [...next, updated];
    if (toast) said = toast;
    if (shareOpen && shareOpen.remap.id === updated.remap_id) {
      shareOpen = { ...shareOpen, item: updated };
    }
  }

  function openShare(r: RecordedRemap, item: ShareItem) {
    const pair = oneToOneRemap(r);
    const from = pair ? name(pair.from) : name(r.entries[0]?.from[0] ?? '');
    const to = pair ? name(pair.to) : name(r.entries[0]?.to[0] ?? '');
    shareOpen = { remap: r, item, from, to };
  }

  async function stopOther(item: ShareItem) {
    stoppingOther = item.remap_id;
    stopOtherError = '';
    const res = await deleteRemapSharing(item.remap_id, 'the new name', shareApiDeps);
    stoppingOther = null;
    if (res.ok) {
      updateShareItem(res.data, SHARE_COPY.stop.stopped);
    } else {
      stopOtherError = res.message;
    }
  }

  const what = (r: RecordedRemap) => (r.scope === 'full' ? 'Everyone' : r.scope === 'local' ? `Inside ${name(r.root ?? '')}` : 'Some members');
  const made = (r: RecordedRemap, kind: string) => r.companions.filter((c) => c.kind === kind && c.entity_id && rows.has(c.entity_id)).map((c) => c.entity_id!);
  const stillArchived = (r: RecordedRemap) => remapAppliedArchives(r).filter((id) => rows.get(id)?.archived && !rows.get(id)?.deleted);
  const moved = (r: RecordedRemap) => remapAppliedMoves(r);

  function start() { said = ''; creating = true; }
  function ask(r: RecordedRemap) {
    asking = r;
    error = '';
    shown = asked(r);
    unarchive = r.reversed ? [] : stillArchived(r).filter((id) => !beyondUs(id));
  }
  /** What the question said: who can be unarchived, and who friends would see again. */
  const asked = (r: RecordedRemap) => JSON.stringify([r.reversed, stillArchived(r).map((id) => [id, beyondUs(id)])]);
  let shown = '';
  function confirm() {
    if (!asking) return;
    const now = remaps.find((r) => r.id === asking!.id) ?? asking;
    if (asked(now) !== shown) { // another device changed it meanwhile: ask again, with fresh ticks
      ask(now);
      error = STALE;
      return;
    }
    try {
      const op_ids = Array.from({ length: unarchive.length + 1 }, () => sync.newId());
      sync.createBatch(reverseBatch({ account_id: sync.accountId, remap_id: asking.id, op_ids, unarchive: [...unarchive] }, !asking.reversed));
      asking = null;
    } catch (e) { error = `Nothing was changed. ${e instanceof Error ? e.message : String(e)}`; }
  }
  function recorded(hasPlan: boolean) {
    creating = false;
    said = remapRecordedToast(sync.status === 'live', hasPlan);
  }
</script>

<section class="page">
  <header>
    <a class="back" href="#/members" aria-label="Back to members">‹</a>
    <h1>Remap</h1>
    {#if empty === null}<Button variant="primary" size="sm" onclick={start}>New remap</Button>{/if}
  </header>
  <p class="quiet">Record when members change: who went dormant, who was created again, who took over. Nothing already written is changed.</p>
  {#if waiting}<a class="waiting" href="#/history?waiting=1">{waiting} · Review</a>{/if}
  {#if said}<p class="said" role="status">{said}</p>{/if}
  {#if empty}<EmptyState icon="swap" label={empty} action="New remap" onaction={start} />{/if}
  {#each remaps as r (r.id)}
    {@const shown = all.has(r.id) || r.entries.length <= 5 ? r.entries : r.entries.slice(0, 4)}
    {@const share = sharingMode === 'on' ? shareById.get(r.id) : undefined}
    <article aria-label="Remap, {dateText(r.effective_at)}" class:at={r.id === at} tabindex="-1" use:pointed={r.id === at}>
      <div class="head">
        <strong>{spanText(r.effective_at, r.until_at)}</strong>
        {#if remapWaitingEdits(r)}<Pill>Waiting to apply edits</Pill>{/if}
        {#if r.reversed}<Pill>Reversed</Pill>{/if}
      </div>
      <p class="quiet">{what(r)}</p>
      <ul>{#each shown as e (e.id)}<li>{changeLine(e as never, name)}</li>{/each}</ul>
      {#if shown.length < r.entries.length}<button class="link" onclick={() => (all = new Set([...all, r.id]))}>Show all {r.entries.length}</button>{/if}
      {#if share?.state === 'on'}
        <p class="share-line">{sharedWithLine(share.audience, bucketNames)}</p>
      {/if}
      <div class="actions">
        <Button size="sm" onclick={() => ask(r)}>{r.reversed ? 'Apply again' : 'Reverse'}</Button>
        {#if share?.state === 'on'}
          <Button size="sm" onclick={() => openShare(r, share)}>{SHARE_COPY.list.sharing_button}</Button>
        {:else if share?.can_share}
          <Button size="sm" onclick={() => openShare(r, share)}>{SHARE_COPY.list.share_button}</Button>
        {/if}
      </div>
    </article>
  {/each}

  {#if otherShares.length}
    <SectionLabel label={SHARE_COPY.list.other_heading} />
    {#if stopOtherError}<p class="error" role="alert">{stopOtherError}</p>{/if}
    {#each otherShares as item (item.remap_id)}
      <article aria-label="{SHARE_COPY.list.other_heading}, {sharedWithLine(item.audience, bucketNames)}">
        <p class="share-line">{sharedWithLine(item.audience, bucketNames)}</p>
        <div class="actions">
          <Button size="sm" variant="danger" disabled={stoppingOther === item.remap_id} onclick={() => stopOther(item)}>
            {SHARE_COPY.list.stop_button}
          </Button>
        </div>
      </article>
    {/each}
  {/if}
</section>

{#if creating}<RemapSheet {projection} {dark} onclose={() => (creating = false)} onrecorded={recorded} />{/if}

{#if shareOpen}
  <RemapShareSheet
    remapId={shareOpen.remap.id}
    fromName={shareOpen.from}
    toName={shareOpen.to}
    item={shareOpen.item}
    buckets={bucketRows}
    apiDeps={shareApiDeps}
    onupdated={updateShareItem}
    onclose={() => (shareOpen = null)}
  />
{/if}

{#if asking?.reversed}
  <ConfirmSheet icon="swap" title="Apply this remap again?" message="Members read the way it says again, from {dateText(asking.effective_at)}. Nothing else changes."
    confirm="Apply again" onconfirm={confirm} onclose={() => (asking = null)}>
    <p class="line">{SHARE_COPY.companions.apply_again_note}</p>
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </ConfirmSheet>
{:else if asking}
  {@const created = made(asking, 'member.create')}
  {@const back = stillArchived(asking)}
  <ConfirmSheet icon="swap" title="Reverse this remap?" message="Everyone reads as they did before it. Nothing written since is lost." confirm="Reverse" onconfirm={confirm} onclose={() => (asking = null)}>
    {#if created.length}<p class="line">{names(created.map(name))} {created.length === 1 ? 'stays, as an ordinary member' : 'stay, as ordinary members'}.</p>{/if}
    {#if moved(asking)}<p class="line">Passed handles and group changes stay as they are.</p>{/if}
    <p class="line">{SHARE_COPY.companions.reverse_note}</p>
    {#if back.length}
      <FormCard label="Unarchive">
        {#each back as id (id)}
          <div class="tick">
            <Switch label="Unarchive {name(id)}" checked={unarchive.includes(id)} onchange={(on) => (unarchive = on ? [...unarchive, id] : unarchive.filter((x) => x !== id))} />
            {#if beyondUs(id)}<p>Friends who can see {name(id)} will see {name(id)} again as soon as you confirm.</p>{/if}
          </div>
        {/each}
      </FormCard>
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </ConfirmSheet>
{/if}

<style>
  .page { display: grid; gap: var(--s-3); align-content: start; }
  header { display: flex; align-items: center; gap: var(--s-2); }
  .back { display: grid; place-items: center; width: 40px; height: 40px; font-size: var(--fs-2xl); color: var(--ink); text-decoration: none; }
  h1 { flex: 1; margin: 0; font-size: 20px; }
  p { margin: 0; }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .said { padding: 10px var(--s-3); border-radius: var(--r-row); background: var(--accent-soft); font-size: var(--fs-md); }
  .waiting { display: block; padding: 10px var(--s-3); border-radius: var(--r-row); border: 1px solid color-mix(in srgb, var(--warn) 45%, var(--line)); background: color-mix(in srgb, var(--warn) 12%, var(--surface)); color: var(--ink); font-size: var(--fs-md); text-decoration: none; }
  .waiting:hover { background: color-mix(in srgb, var(--warn) 18%, var(--surface)); }
  article { display: grid; gap: var(--s-2); padding: 14px; border: 1px solid var(--line); border-radius: var(--r-md); background: var(--surface); }
  article.at { border-color: var(--accent); }
  .head { display: flex; align-items: center; gap: var(--s-2); }
  .head strong { flex: 1; font-weight: 600; }
  ul { margin: 0; padding: 0; list-style: none; display: grid; gap: 4px; font-size: var(--fs-md); line-height: 21px; overflow-wrap: anywhere; }
  .share-line { color: var(--ink-2); font-size: var(--fs-sm); line-height: 18px; }
  .actions { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .link { justify-self: start; border: 0; background: none; padding: 4px 0; color: var(--accent); font: inherit; font-weight: 500; cursor: pointer; }
  .line { padding: 0 var(--s-1); color: var(--ink-2); font-size: var(--fs-md); line-height: 21px; }
  .tick p { padding: 0 14px 10px; color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .error { color: var(--danger); }
</style>
