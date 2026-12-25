<script lang="ts">
  // Sync issues (Figma F10.4; REMAP_SHEET §10; I2b S1W): what the server refused, why, and the text
  // so nothing is lost. A refused *upload* keeps its bytes and can be retried here; held/remap
  // issues come through `syncIssueCards` (D-443) so grouped unit refusals show as one card.
  import Button from '../kit/Button.svelte';
  import Icon from '../Icon.svelte';
  import ConfirmSheet from '../kit/ConfirmSheet.svelte';
  import EmptyState from '../kit/EmptyState.svelte';
  import PageHeader from '../kit/PageHeader.svelte';
  import { groups } from '../../data';
  import { remapPlans } from '../../remap-input';
  import { memberNames } from '../../remap-words';
  import { syncIssueCards, type SyncIssueCard } from '../../sync-issues';
  import { sync, type Projection } from '../../sync/client';
  import { blockedBlobs } from '../../sync/persist';
  import { retryUpload } from '../../sync/uploads';

  let { projection }: { projection: Projection } = $props();
  const cards = $derived.by(() => {
    if (!projection) return [];
    const names = Object.fromEntries(memberNames(projection, sync.accountId));
    const groupMap = Object.fromEntries(groups(projection).map((g) => [g.id, g.name]));
    return syncIssueCards({
      issues: sync.syncIssues(),
      names,
      groups: groupMap,
      remaps: remapPlans(sync),
      held_ops: sync.heldView?.()?.ops ?? {},
    });
  });

  let confirming = $state<SyncIssueCard | null>(null);
  let expanded = $state(new Set<string>());
  let uploads = $state<{ hash: string; code: string; message: string }[]>([]);
  const load = async () => {
    uploads = (await blockedBlobs()).map((u) => ({
      hash: u.hash,
      code: u.blocked!.code,
      message: u.blocked!.message,
    }));
  };
  $effect(() => {
    void load();
  });
  const retry = async (hash: string) => {
    await retryUpload(hash, sync.device);
    sync.flushFiles();
    await load();
  };
  const copy = (text: string) => void navigator.clipboard?.writeText(text);
  const dismissAll = (ids: string[]) => {
    void (async () => {
      for (const id of ids) await sync.dismissIssue(id).catch(() => {});
    })();
  };
  const onDismiss = (card: SyncIssueCard) => {
    if (card.confirm) confirming = card;
    else dismissAll(card.ids);
  };
  const cardKey = (card: SyncIssueCard) => card.ids.join(',');
  const visibleLines = (card: SyncIssueCard) => {
    if (card.allChangeLines && card.prefixLines && expanded.has(cardKey(card))) {
      return [...card.prefixLines, ...card.allChangeLines];
    }
    return card.lines;
  };
  const totalCount = $derived(cards.length + uploads.length);
</script>

<section class="page">
  <PageHeader title="Sync issues" sub={totalCount ? `${totalCount} ${totalCount === 1 ? 'issue' : 'issues'}` : null} />
  {#each uploads as upload (upload.hash)}
    <div class="card">
      <div class="head">
        <span class="tile"><Icon name="target" size={20} /></span>
        <div class="titles"><strong>A file could not be sent</strong><span>{upload.message}</span></div>
      </div>
      <div class="actions">
        <span class="grow"></span>
        <Button size="sm" class="pill" onclick={() => void retry(upload.hash)}><Icon name="swap" size={16} />Retry</Button>
      </div>
    </div>
  {/each}
  {#each cards as card (cardKey(card))}
    {@const key = cardKey(card)}
    {@const lines = visibleLines(card)}
    <div class="card">
      <div class="head">
        <span class="tile"><Icon name="target" size={20} /></span>
        <div class="titles">
          <strong>{card.title}</strong>
          {#each lines as line, idx (idx)}<span>{line}</span>{/each}
          {#if card.allChangeLines && card.allChangeLines.length > 4 && !expanded.has(key)}
            <button class="more" onclick={() => (expanded = new Set([...expanded, key]))}>Show all {card.allChangeLines.length}</button>
          {/if}
        </div>
      </div>
      {#if card.copyText}<blockquote>{card.copyText}</blockquote>{/if}
      <div class="actions">
        {#if card.copyText}<Button size="sm" class="pill" onclick={() => copy(card.copyText!)}><Icon name="copy" size={16} />Copy text</Button>{/if}
        <span class="grow"></span>
        <Button variant="danger-soft" size="sm" class="pill danger" onclick={() => onDismiss(card)}>{card.dismissLabel ?? 'Dismiss'}</Button>
      </div>
    </div>
  {:else}
    {#if uploads.length === 0}<EmptyState icon="check" label="Everything is saved" />{/if}
  {/each}
</section>

{#if confirming?.confirm}
  <ConfirmSheet
    title={confirming.confirm[0]}
    message={confirming.confirm[1]}
    confirm="Discard"
    danger
    onconfirm={() => { dismissAll(confirming!.ids); confirming = null; }}
    onclose={() => (confirming = null)}
  />
{/if}

<style>
  .page { display: grid; gap: var(--s-3); max-width: 720px; align-content: start; }
  .card { display: grid; gap: var(--s-3); padding: 14px; border-radius: var(--r-md); background: var(--surface-2); }
  .head { display: flex; align-items: center; gap: var(--s-3); }
  .tile { display: grid; place-items: center; width: 40px; height: 40px; border-radius: var(--r-row); flex: none; color: var(--danger); background: color-mix(in srgb, var(--danger) 16%, transparent); }
  .titles { display: grid; gap: 2px; min-width: 0; }
  .titles span { color: var(--danger); font-size: var(--fs-sm); overflow-wrap: anywhere; }
  .more { justify-self: start; border: 0; background: none; padding: 4px 0; color: var(--accent); font: inherit; font-size: var(--fs-sm); font-weight: 500; cursor: pointer; }
  blockquote { margin: 0; padding: 10px var(--s-3); border-radius: var(--r-sm); border-left: 3px solid var(--accent); background: var(--surface); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 9em; overflow: hidden; }
  .actions { display: flex; gap: var(--s-2); }
  .grow { flex: 1; }
</style>
