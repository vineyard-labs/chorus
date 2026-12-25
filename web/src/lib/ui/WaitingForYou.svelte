<script lang="ts">
  // Fronting › History › Waiting for you (IDENTITY §8.5; slice S2W; D-443).
  // Every answer about what waits comes from core's `heldView()` through `held-ui.ts`.
  import { tick } from 'svelte';
  import { frontLayers } from '../front-view';
  import {
    buildApplyAllOps, buildApplyDeviceOps, buildApplyOpOps, buildApplyUpToOps,
    buildDiscardAllOps, buildDiscardOpOps, buildEraseOpOps, DELETE_FOREVER_CONFIRM,
    heldOpHeading, heldUi, nonErasableReason, shouldShowWaitingSection,
    type HeldCardModel, type HeldGroupModel,
  } from '../held-ui';
  import { dateText, dateTimeText, memberNames } from '../remap-words';
  import { sync, type Projection } from '../sync/client';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import MenuRow from './kit/MenuRow.svelte';
  import MenuSheet from './kit/MenuSheet.svelte';

  let { projection, deepLinked = false, onback, onplace }: {
    projection: Projection;
    dark?: boolean;
    deepLinked?: boolean;
    onback?: () => void;
    /** S3W wires PlaceHeldSheet here; optional while S2W stands on its own. */
    onplace?: (card: HeldCardModel) => void;
  } = $props();

  const view = $derived.by(() => { void projection; return sync.heldView?.() ?? null; });
  const visible = $derived(shouldShowWaitingSection(view, deepLinked));
  const names = $derived(Object.fromEntries(memberNames(projection, sync.accountId)));
  const devices = $derived(Object.fromEntries(Object.entries(projection.rows.device ?? {}).map(([id, row]) => [id, String(row.fields.name ?? '')])));
  const layerMap = $derived(new Map(frontLayers(projection, sync.accountId).map((l) => [l.id, l.name])));
  const nameOf = (id: string) => names[id] ?? 'Someone';
  const layerName = (id: string) => layerMap.get(id) ?? id;

  const model = $derived(heldUi({
    accountId: sync.accountId,
    view,
    status: sync.status,
    isLeader: sync.isLeader ?? true,
    names,
    devices,
    myDeviceId: sync.device?.device_id,
    formatDate: dateText,
    canErase: (itemId) => sync.canEraseHeld?.(itemId) ?? false,
  }));

  let sectionEl = $state<HTMLElement | null>(null);
  let headingEl = $state<HTMLElement | null>(null);
  let announcement = $state('');
  let error = $state('');
  let expandedEntries = $state(new Set<string>());
  let moreCard = $state<HeldCardModel | null>(null);
  let planCard = $state<HeldCardModel | null>(null);
  let discardCard = $state<HeldCardModel | null>(null);
  let discardChoice = $state(0);
  let applyUpToCard = $state<HeldCardModel | null>(null);
  let eraseCard = $state<HeldCardModel | null>(null);
  let discardAllOpen = $state(false);

  const allCardIds = () => model.groups.flatMap((g) => g.cards.map((c) => c.op_id));

  async function focusAfter(leavingIds: Set<string>, spoken: string) {
    const before = allCardIds();
    const firstIdx = before.findIndex((id) => leavingIds.has(id));
    const remaining = before.filter((id) => !leavingIds.has(id));
    const nextId = firstIdx >= 0 ? (remaining[Math.min(firstIdx, remaining.length - 1)] ?? null) : null;
    announcement = spoken;
    await tick();
    const nextEl = nextId ? sectionEl?.querySelector<HTMLElement>(`[data-op-id="${CSS.escape(nextId)}"]`) : null;
    if (nextEl) nextEl.focus();
    else headingEl?.focus();
  }

  function runBatch(ops: { id: string; kind: string; scope: string; entity_id: string | null; payload: Record<string, unknown> }[], leavingIds: Set<string>, spoken: string, toast: string | null) {
    if (!ops.length) return;
    error = '';
    try {
      sync.createBatch(ops);
      void focusAfter(leavingIds, toast ?? spoken);
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not save the change. Try again.';
    }
  }

  function applyCard(card: HeldCardModel) {
    if (card.disabled) return;
    const res = buildApplyOpOps(sync.accountId, card, sync.status, () => sync.newId());
    runBatch(res.ops, new Set([card.op_id]), 'Change applied.', res.toast);
  }

  function setAsideCard(card: HeldCardModel) {
    if (card.disabled) return;
    if (card.discardSheet) {
      discardChoice = 0;
      discardCard = card;
      return;
    }
    const res = buildDiscardOpOps(sync.accountId, card, 0, sync.status, () => sync.newId());
    runBatch(res.ops, new Set([card.op_id]), 'Change set aside.', res.toast);
  }

  function confirmDiscardCard() {
    if (!discardCard) return;
    const card = discardCard;
    const choice = discardChoice;
    discardCard = null;
    const res = buildDiscardOpOps(sync.accountId, card, choice, sync.status, () => sync.newId());
    runBatch(res.ops, new Set([card.op_id]), 'Change set aside.', res.toast);
  }

  function confirmApplyUpTo() {
    if (!applyUpToCard) return;
    const card = applyUpToCard;
    applyUpToCard = null;
    const res = buildApplyUpToOps(sync.accountId, card, sync.status, () => sync.newId());
    runBatch(res.ops, new Set([card.op_id]), 'Remap applied.', res.toast);
  }

  function applyAll() {
    const res = buildApplyAllOps(sync.accountId, model, sync.status, () => sync.newId());
    const leaving = new Set(model.groups.flatMap((g) => g.cards.filter((c) => !c.hasLineage).map((c) => c.op_id)));
    runBatch(res.ops, leaving, 'Changes applied.', res.toast);
  }

  function applyDevice(group: HeldGroupModel) {
    const res = buildApplyDeviceOps(sync.accountId, group, sync.status, () => sync.newId());
    const leaving = new Set(group.cards.filter((c) => !c.hasLineage).map((c) => c.op_id));
    runBatch(res.ops, leaving, `${group.device}'s changes applied.`, res.toast);
  }

  function confirmDiscardAll() {
    discardAllOpen = false;
    const res = buildDiscardAllOps(sync.accountId, model, sync.status, () => sync.newId());
    runBatch(res.ops, new Set(allCardIds()), 'Waiting changes set aside.', res.toast);
  }

  function confirmEraseCard() {
    if (!eraseCard) return;
    const card = eraseCard;
    eraseCard = null;
    // M7: re-check canEraseHeld on confirm press
    const freshView = sync.heldView?.() ?? null;
    const stillOk =
      !!freshView?.on &&
      !freshView.quarantined &&
      !freshView.paused &&
      sync.status === 'live' &&
      (sync.isLeader ?? true) &&
      card.eraseItemIds.length > 0 &&
      card.eraseItemIds.every((id) => sync.canEraseHeld?.(id) ?? false);
    if (!stillOk) {
      announcement = nonErasableReason(card.op, freshView, sync.status, sync.isLeader ?? true);
      return;
    }
    error = '';
    try {
      const { ops, unit } = buildEraseOpOps(sync.accountId, card.eraseItemIds, () => sync.newId());
      if (unit) sync.createUnit(ops);
      else sync.createBatch(ops);
      void focusAfter(new Set([card.op_id]), 'Change deleted forever.');
    } catch (e) {
      error = e instanceof Error ? e.message : 'Could not delete the change.';
    }
  }

  function openPlace(card: HeldCardModel) {
    if (card.disabled) return;
    if (onplace) onplace(card);
    else announcement = 'Place this change opens from its sheet.';
  }
</script>

{#if visible}
  <section class="waiting" aria-labelledby="waiting-for-you-heading" bind:this={sectionEl}>
    <h2 id="waiting-for-you-heading" tabindex="-1" bind:this={headingEl}>Waiting for you</h2>

    <p class="status" class:sr-only={!announcement} role="status" aria-live="polite">{announcement}</p>
    {#if error}<p class="error" role="alert">{error}</p>{/if}

    {#each model.banners as line, i (i)}
      <p class="banner" role="status">{line}</p>
    {/each}

    {#if model.empty}
      <div class="empty">
        <p>{model.empty}</p>
        {#if onback}<Button size="sm" onclick={onback}>Back to Front history</Button>{/if}
      </div>
    {/if}

    {#if model.bulk}
      <div class="bulk">
        <div class="bulk-actions">
          <Button size="sm" variant="primary" disabled={!model.bulk.apply_all} onclick={applyAll}>Apply all</Button>
          <Button size="sm" variant="danger-soft" disabled={!model.bulk.discard_all} onclick={() => (discardAllOpen = true)}>Discard all</Button>
        </div>
        {#if model.bulk.note}<p class="quiet">{model.bulk.note}</p>{/if}
      </div>
    {/if}

    {#each model.groups as group (group.device)}
      <div class="group">
        <div class="group-head">
          <h3>{group.device}</h3>
          {#if group.apply}<Button size="sm" onclick={() => applyDevice(group)}>{group.apply}</Button>{/if}
        </div>
        {#each group.cards as card (card.op_id)}
          {@const heading = heldOpHeading(card.op, nameOf, layerName, dateText)}
          {@const shownEntries = heading.entries && heading.entries.length > 4 && !expandedEntries.has(card.op_id)
            ? heading.entries.slice(0, 4)
            : heading.entries}
          {@const hasMoreMenu = card.more.length > 0 || (heading.planDetails?.length ?? 0) > 4}
          <article class="card" tabindex="-1" data-op-id={card.op_id} aria-label={heading.title}>
            <div class="card-head">
              <strong>{heading.title}</strong>
              <span class="meta">{group.device} · {dateTimeText(card.op.at)}</span>
            </div>
            {#if shownEntries?.length}
              <ul class="entries">{#each shownEntries as line, idx (idx)}<li>{line}</li>{/each}</ul>
              {#if heading.entries && shownEntries.length < heading.entries.length}
                <button class="link" onclick={() => (expandedEntries = new Set([...expandedEntries, card.op_id]))}>
                  Show all {heading.entries.length}
                </button>
              {/if}
            {/if}
            {#if heading.planSummary}<p class="quiet">{heading.planSummary}</p>{/if}
            <div class="reasons">
              {#each card.reasons as line, idx (idx)}<p>{line}</p>{/each}
            </div>
            <div class="actions">
              {#if card.hasLineage}
                <Button size="sm" variant="primary" disabled={card.disabled} onclick={() => openPlace(card)}>Place this change</Button>
              {:else}
                <Button size="sm" variant="primary" disabled={card.disabled} onclick={() => applyCard(card)}>Apply</Button>
              {/if}
              <Button size="sm" disabled={card.disabled} onclick={() => setAsideCard(card)}>Set aside</Button>
              {#if hasMoreMenu}
                <Button size="sm" variant="quiet" disabled={card.disabled} aria-haspopup="menu" onclick={() => (moreCard = card)}>More</Button>
              {/if}
            </div>
          </article>
        {/each}
      </div>
    {/each}
  </section>
{/if}

{#if moreCard}
  {@const card = moreCard}
  {@const heading = heldOpHeading(card.op, nameOf, layerName, dateText)}
  <MenuSheet title="More" onclose={() => (moreCard = null)}>
    {#if card.more.includes('Apply up to this remap')}
      <MenuRow icon="swap" label="Apply up to this remap" onclick={() => { moreCard = null; applyUpToCard = card; }} />
    {/if}
    {#if (heading.planDetails?.length ?? 0) > 4}
      <MenuRow icon="doc" label="View full plan ({heading.planDetails!.length})" onclick={() => { moreCard = null; planCard = card; }} />
    {/if}
    {#if card.more.includes('Delete forever')}
      <MenuRow icon="delete" label="Delete forever" danger onclick={() => { moreCard = null; eraseCard = card; }} />
    {/if}
  </MenuSheet>
{/if}

{#if planCard}
  {@const heading = heldOpHeading(planCard.op, nameOf, layerName, dateText)}
  <Sheet title="Remap plan" onclose={() => (planCard = null)}>
    <ul class="plan-list">
      {#each heading.planDetails ?? [] as line, i (i)}<li>{line}</li>{/each}
    </ul>
    {#snippet footer()}<Button variant="quiet" onclick={() => (planCard = null)}>Close</Button>{/snippet}
  </Sheet>
{/if}

{#if discardCard?.discardSheet}
  {@const sheet = discardCard.discardSheet}
  {#if sheet.choices.length > 0}
    <Sheet title={sheet.title} onclose={() => (discardCard = null)}>
      <div class="choices" role="radiogroup" aria-label={sheet.title}>
        {#each sheet.choices as label, idx (idx)}
          <button role="radio" aria-checked={discardChoice === idx} onclick={() => (discardChoice = idx)}>
            <strong>{label}</strong>
            {#if sheet.lines[idx]}<span>{sheet.lines[idx]}</span>{/if}
          </button>
        {/each}
      </div>
      {#snippet footer()}
        <Button variant="quiet" onclick={() => (discardCard = null)}>Cancel</Button>
        <Button variant="primary" grow onclick={confirmDiscardCard}>Set aside</Button>
      {/snippet}
    </Sheet>
  {:else}
    <ConfirmSheet
      title={sheet.title}
      message={sheet.lines.join(' ')}
      confirm="Set aside"
      onconfirm={confirmDiscardCard}
      onclose={() => (discardCard = null)}
    />
  {/if}
{/if}

{#if applyUpToCard?.applyUpToConfirm}
  <ConfirmSheet
    icon="swap"
    title={applyUpToCard.applyUpToConfirm[0]}
    message={applyUpToCard.applyUpToConfirm[1]}
    confirm="Apply up to this remap"
    onconfirm={confirmApplyUpTo}
    onclose={() => (applyUpToCard = null)}
  />
{/if}

{#if eraseCard}
  <ConfirmSheet
    title={DELETE_FOREVER_CONFIRM[0]}
    message={DELETE_FOREVER_CONFIRM[1]}
    confirm="Delete forever"
    danger
    onconfirm={confirmEraseCard}
    onclose={() => (eraseCard = null)}
  />
{/if}

{#if discardAllOpen}
  <ConfirmSheet
    title={model.discardAllConfirm[0]}
    message={model.discardAllConfirm[1]}
    confirm="Discard all"
    danger
    onconfirm={confirmDiscardAll}
    onclose={() => (discardAllOpen = false)}
  />
{/if}

<style>
  .waiting { display: grid; gap: var(--s-3); margin-bottom: var(--s-2); }
  h2 { margin: 0; font-size: var(--fs-md); font-weight: 700; color: var(--ink); outline: none; }
  h3 { margin: 0; font-size: var(--fs-sm); font-weight: 600; color: var(--ink-2); }
  p { margin: 0; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; }
  .status:not(.sr-only) { padding: 10px var(--s-3); border-radius: var(--r-row); background: var(--accent-soft); color: var(--ink); font-size: var(--fs-sm); }
  .error { padding: 10px var(--s-3); border-radius: var(--r-row); background: color-mix(in srgb, var(--danger) 14%, var(--surface)); color: var(--danger); font-size: var(--fs-sm); }
  .banner { padding: 10px var(--s-3); border-radius: var(--r-row); border: 1px solid color-mix(in srgb, var(--warn) 40%, var(--line)); background: color-mix(in srgb, var(--warn) 10%, var(--surface)); color: var(--ink); font-size: var(--fs-sm); line-height: 19px; }
  .empty { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--s-2); padding: 12px 14px; border-radius: var(--r-md); background: var(--surface); border: 1px solid var(--line); color: var(--ink-2); font-size: var(--fs-md); }
  .bulk { display: grid; gap: var(--s-1); }
  .bulk-actions { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .group { display: grid; gap: var(--s-2); }
  .group-head { display: flex; align-items: center; justify-content: space-between; gap: var(--s-2); }
  .card { display: grid; gap: var(--s-2); padding: 14px; border-radius: var(--r-md); border: 1px solid var(--line); background: var(--surface); outline: none; }
  .card:focus-visible { outline: 2px solid color-mix(in srgb, var(--accent) 60%, transparent); outline-offset: 2px; }
  .card-head { display: grid; gap: 2px; }
  .card-head strong { font-size: var(--fs-md); font-weight: 600; overflow-wrap: anywhere; }
  .meta, .quiet { color: var(--ink-3); font-size: var(--fs-xs); line-height: 17px; }
  .entries { margin: 0; padding: 0; list-style: none; display: grid; gap: 3px; font-size: var(--fs-sm); line-height: 19px; overflow-wrap: anywhere; }
  .link { justify-self: start; border: 0; background: none; padding: 2px 0; color: var(--accent); font: inherit; font-size: var(--fs-sm); font-weight: 500; cursor: pointer; }
  .reasons { display: grid; gap: 4px; color: var(--ink-2); font-size: var(--fs-sm); line-height: 19px; overflow-wrap: anywhere; }
  .actions { display: flex; flex-wrap: wrap; gap: var(--s-2); padding-top: var(--s-1); }
  .choices { display: grid; gap: var(--s-2); }
  .choices button { display: grid; gap: 2px; min-height: 52px; align-content: center; padding: 10px 14px; border: 1px solid var(--line); border-radius: var(--r-row);
    background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .choices strong { font-size: var(--fs-md); font-weight: 600; }
  .choices span { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .choices button[aria-checked='true'] { background: var(--accent-soft); border-color: var(--accent); }
  .choices button[aria-checked='true'] strong { color: var(--accent); }
  .plan-list { margin: 0; padding: 0 var(--s-1); list-style: none; display: grid; gap: 6px; font-size: var(--fs-sm); line-height: 19px; }
</style>
