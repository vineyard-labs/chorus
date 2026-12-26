<script lang="ts">
  // "Waiting for you" at the top of Front history, or the "Set-aside changes" of Trash (IDENTITY §8.5; Android
  // WaitingForYou.kt). What it says comes from
  // `held-ui.ts`, what a press does from `held-desk.ts`; here are only the list, the focus and the timer.
  import { onDestroy, tick } from 'svelte';
  import { heldApp, heldWords } from '../held-app';
  import { HeldDesk, off, type HeldScreen } from '../held-desk';
  import { held } from '../held-state.svelte';
  import * as ui from '../held-ui';
  import { folded } from '../sync-issues';
  import { sync, type Projection } from '../sync/client';
  import HeldQuestions from './HeldQuestions.svelte';
  import Button from './kit/Button.svelte';
  import { showAll } from './show-all';

  let { projection, deepLinked = false, busy = () => false, onback, aside, onscreen }: {
    projection: Projection; deepLinked?: boolean; onback?: () => void;
    /** the person went on to something else while this was fetched: the link that led here doesn't take the focus from it */
    busy?: () => boolean;
    /** in Trash: what of it the page shows (`asideList`), from what `onscreen` told it */
    aside?: ReturnType<typeof ui.asideList>; onscreen?: (screen: HeldScreen) => void;
  } = $props();
  // svelte-ignore state_referenced_locally (one page never becomes the other)
  const trash = !!aside;
  const words = $derived(heldWords(projection));
  let screen = $state.raw<HeldScreen | null>(null);
  const desk = new HeldDesk(heldApp(() => words), trash, (s) => { screen = s; onscreen?.(s); },
    (id) => !!document.getElementById(`held-${id}`)?.contains(document.activeElement));
  const section = $derived(screen?.section ?? null);
  const cards = $derived(aside?.rows ?? ui.cardsOf(section));
  const groups = $derived(trash ? [{ device: null, apply: null, cards }] : section?.groups ?? []);
  const empty = $derived(aside ? aside.empty : section?.empty);
  const shown = $derived(aside ? aside.visible : ui.appears(section, deepLinked || !!screen?.acted));
  let heading = $state<HTMLElement>();
  let expanded = $state<string[]>([]);

  // the connection says why something can't be deleted, and no projection shows it
  let reach = $state('');
  $effect(() => {
    const look = () => { reach = `${sync.status} ${sync.isLeader}`; };
    look();
    return sync.subscribe(look);
  });
  $effect(() => { void reach; desk.show(held.view); });
  let visits = 0;
  $effect(() => desk.linked(deepLinked && !busy() ? ++visits : 0));
  onDestroy(() => desk.leave());

  // not under an open sheet: it keeps the focus, and gives it back when it goes
  const focus = $derived(screen?.ask ? null : screen?.focus ?? null);
  $effect(() => {
    if (!focus) return;
    const { card, top } = focus;
    void tick().then(() => {
      const target = (card && document.getElementById(`held-${card}`)) || heading;
      target?.focus({ preventScroll: true });
      target?.scrollIntoView({ block: top ? 'start' : 'nearest' });
      desk.focused();
    });
  });

  const said = $derived(screen?.said ?? null);
  const turn = $derived(screen?.turn.said);
  $effect(() => {
    void turn; // the same words again have their own ten seconds
    if (said === null) return;
    // what is stored changes a moment after the list does
    if (said === ui.SAVING) { const t = setInterval(() => void desk.follow(), 1000); return () => clearInterval(t); }
    const t = setTimeout(() => desk.quiet(), 10_000);
    return () => clearTimeout(t);
  });
</script>

{#if section && shown}
  <section class="held" aria-labelledby="held-heading">
    <h2 id="held-heading" tabindex="-1" bind:this={heading}>{trash ? ui.ASIDE : ui.TITLE}</h2>
    {#each section.banners as line (line)}<p class="note">{line}</p>{/each}
    {#if empty}<p class="quiet">{empty}</p>{/if}
    {#if !trash && !cards.length && !section.quarantined}
      <div class="actions"><Button size="sm" onclick={() => { desk.leave(); onback?.(); }}>Back to Front history</Button></div>
    {/if}
    {#if section.bulk}
      <div class="actions">
        {#if section.bulk.applyAll}<Button size="sm" variant="soft" onclick={() => desk.press(ui.APPLY_ALL, null, cards)}>{ui.APPLY_ALL}</Button>{/if}
        <Button size="sm" variant="danger-soft" onclick={() => desk.press(ui.DISCARD_ALL, null, cards)}>{ui.DISCARD_ALL}</Button>
      </div>
      {#if section.bulk.note}<p class="quiet">{section.bulk.note}</p>{/if}
    {/if}
    {#each groups as group (group.cards[0]?.id)}
      {#if group.device}<h3>{group.device}</h3>{/if}
      {#if group.apply}
        <div class="actions"><Button size="sm" aria-label="{group.apply}, {group.device}" onclick={() => desk.press(group.apply!, null, group.cards)}>{group.apply}</Button></div>
      {/if}
      {#each group.cards as card (card.id)}
        {@const list = folded(card.changes, expanded.includes(card.id))}
        <article id="held-{card.id}" tabindex="-1" aria-label={card.title}>
          <strong>{card.title}</strong>
          <p class="quiet">{card.meta}</p>
          {#each list.visible as line, i (i)}<p data-line tabindex="-1">{line}</p>{/each}
          {#if list.all}<div class="actions"><Button size="sm" variant="quiet" aria-label="Show all {list.all}, {card.title}" onclick={(e: MouseEvent) => showAll(e, 'article', () => (expanded = [...expanded, card.id]))}>Show all {list.all}</Button></div>{/if}
          {#if card.plan}<p>{card.plan}</p>{/if}
          {#each card.reasons as line (line)}<p>{line}</p>{/each}
          {#if card.deleting}<p>{ui.DELETING}</p>{:else if card.problem}<p class="problem">{card.problem}</p>{/if}
          <div class="actions">
            {#each ui.actions(card) as label, i (label)}
              <Button size="sm" variant={i || trash ? 'neutral' : 'soft'} disabled={off(card)} aria-label="{label}, {card.title}" onclick={() => desk.press(label, card)}>{label}</Button>
            {/each}
            {#if ui.hasMore(card)}<Button size="sm" variant="quiet" disabled={card.deleting} aria-label="{ui.MORE}, {card.title}" onclick={() => desk.press(ui.MORE, card)}>{ui.MORE}</Button>{/if}
          </div>
        </article>
      {/each}
    {/each}
    <!-- over the list, wherever in it one is; there before the words are, or a screen reader would not hear them come -->
    <div class="said">
      <div role="status">{#key screen?.turn.said}{screen?.said ?? ''}{/key}</div>
      <div role="alert" class="problem">{#key screen?.turn.error}{screen?.error ?? ''}{/key}</div>
    </div>
  </section>
{/if}

{#if screen?.ask}<HeldQuestions {desk} {words} {projection} ask={screen.ask} />{/if}

<style>
  .held { display: grid; gap: var(--s-2); min-width: 0; overflow-wrap: anywhere; }
  .held > * { min-width: 0; }
  h2, h3, p { margin: 0; }
  h2 { font-size: var(--fs-lg); scroll-margin-top: var(--s-4); }
  h3 { margin-top: var(--s-1); color: var(--accent); font-size: var(--fs-sm); font-weight: 600; }
  article { display: grid; gap: 6px; padding: 14px; border: 1px solid var(--line); border-radius: var(--r-md); background: var(--surface); scroll-margin-block: 6rem; }
  p { font-size: 14px; line-height: 1.4; }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); }
  .note { padding: 10px var(--s-3); border-radius: var(--r-row); background: color-mix(in srgb, var(--warn) 12%, var(--surface)); }
  .problem { color: var(--danger); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .actions :global(.btn) { max-width: 100%; padding-block: var(--s-1); overflow-wrap: anywhere; }
  .said { position: fixed; left: 50%; bottom: calc(76px + env(safe-area-inset-bottom)); transform: translateX(-50%); z-index: 20; width: max-content; max-width: min(420px, calc(100vw - 32px)); pointer-events: none; }
  .said > :not(:empty) { padding: 10px var(--s-4); border-radius: 19px; background: var(--surface-3); box-shadow: var(--shadow-pop); font-size: 14px; line-height: 1.4; }
</style>
