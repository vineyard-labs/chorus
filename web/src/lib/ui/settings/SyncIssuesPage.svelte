<script lang="ts">
  // Sync issues (Figma F10.4; REMAP_SHEET §10): what the server refused, why, and the text so nothing is lost. What a
  // card says is `syncIssueCards`'. Retry needs a core export the web build does not have yet for ops; Copy text and
  // Discard are here. A refused *upload* (a quota, a suspension) keeps its bytes and can be retried
  // here instead of the uploader retrying it every ten seconds.
  import Button from '../kit/Button.svelte';
  import Icon from '../Icon.svelte';
  import ConfirmSheet from '../kit/ConfirmSheet.svelte';
  import EmptyState from '../kit/EmptyState.svelte';
  import PageHeader from '../kit/PageHeader.svelte';
  import { groups } from '../../data';
  import { held } from '../../held-state.svelte';
  import { remapPlans } from '../../remap-input';
  import { memberNames } from '../../remap-words';
  import { folded, syncIssueCards, type SyncIssueCard } from '../../sync-issues';
  import { sync, type Projection } from '../../sync/client';
  import { blockedBlobs } from '../../sync/persist';
  import { retryUpload } from '../../sync/uploads';
  import { showAll } from '../show-all';

  let { projection }: { projection: Projection } = $props();
  const cards = $derived.by(() => {
    if (!projection) return [];
    const names = Object.fromEntries(memberNames(projection, sync.accountId));
    const issues = sync.syncIssues();
    if (!issues.length) return [];
    // only a remap's card needs to look its plan up
    return syncIssueCards({
      issues, names, groups: Object.fromEntries(groups(projection).map((g) => [g.id, g.name])),
      remaps: issues.some((i) => i.code === 'remap_unpacked') ? remapPlans(sync) : [], held_ops: held.view?.ops ?? {}, held_on: held.view?.on ?? false,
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
  {#each cards as card (card.ids[0])}
    {@const list = folded(card.more, expanded.has(card.ids[0]))}
    <div class="card">
      <div class="head">
        <span class="tile"><Icon name="target" size={20} /></span>
        <div class="titles">
          <strong>{card.title}</strong>
          {#each card.lines as line, i (i)}<span>{line}</span>{/each}
          {#each list.visible as line, i (i)}<span data-line tabindex="-1">{line}</span>{/each}
          {#if list.all}
            <button class="more" onclick={(e) => showAll(e, '.card', () => (expanded = new Set([...expanded, card.ids[0]])))}>Show all {list.all}</button>
          {/if}
        </div>
      </div>
      {#if card.copyText}<blockquote>{card.copyText}</blockquote>{/if}
      <div class="actions">
        {#if card.copyText}<Button size="sm" class="pill" onclick={() => copy(card.copyText!)}><Icon name="copy" size={16} />Copy text</Button>{/if}
        <span class="grow"></span>
        <Button variant="danger-soft" size="sm" class="pill danger" onclick={() => onDismiss(card)}>{card.button}</Button>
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
  .page { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--s-3); max-width: 720px; align-content: start; }
  .card { display: grid; gap: var(--s-3); padding: 14px; border-radius: var(--r-md); background: var(--surface-2); }
  /* the words go under the icon where there is no room beside it: a phone with large text */
  .head { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-3); }
  .tile { display: grid; place-items: center; width: 40px; height: 40px; border-radius: var(--r-row); flex: none; color: var(--danger); background: color-mix(in srgb, var(--danger) 16%, transparent); }
  .titles { flex: 1 1 100px; display: grid; gap: 2px; min-width: 0; overflow-wrap: anywhere; }
  .titles span { color: var(--danger); font-size: var(--fs-sm); }
  .more { justify-self: start; border: 0; background: none; padding: 4px 0; color: var(--accent); font: inherit; font-size: var(--fs-sm); font-weight: 500; cursor: pointer; }
  blockquote { margin: 0; padding: 10px var(--s-3); border-radius: var(--r-sm); border-left: 3px solid var(--accent); background: var(--surface); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 9em; overflow: hidden; }
  .actions { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .grow { flex: 1; }
</style>
