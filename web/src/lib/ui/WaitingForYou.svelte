<script lang="ts">
  import { tick } from 'svelte';
  import { held } from '../held-state.svelte';
  import { heldApp, heldWords } from '../held-app';
  import { HeldDesk, off, type HeldScreen } from '../held-desk';
  import * as ui from '../held-ui';
  import { sync, type Projection } from '../sync/client';
  import Button from './kit/Button.svelte';
  import Sheet from './Sheet.svelte';

  let { projection, deepLinked = false, onback }: {
    projection: Projection; dark?: boolean; deepLinked?: boolean; onback?: () => void;
  } = $props();
  const words = $derived(heldWords(projection));
  const desk = new HeldDesk(heldApp(() => words), false, s => screen = s);
  let screen = $state.raw<HeldScreen>(desk.screen);
  const section = $derived(screen.section);
  const ask = $derived(screen.ask);
  let heading = $state<HTMLElement>();
  let expanded = $state<string[]>([]);
  let reach = $state('');
  $effect(() => sync.subscribe(() => { reach = sync.status + sync.isLeader; }));
  $effect(() => {
    void reach;
    desk.show(held.view);
  });
  let visit = 0;
  $effect(() => desk.linked(deepLinked ? ++visit : 0));
  $effect(() => {
    const focus = screen.focus;
    if (!focus) return;
    void tick().then(() => {
      if (focus !== desk.screen.focus) return;
      const target = (focus.card && document.getElementById('waiting-' + focus.card)) || heading;
      target?.focus({ preventScroll: true });
      target?.scrollIntoView({ block: focus.top ? 'start' : 'nearest' });
      desk.focused();
    });
  });
  const said = $derived(screen.said);
  $effect(() => {
    if (!said) return;
    const timer = said === ui.SAVING ? setInterval(() => void desk.follow(), 1000) : setTimeout(() => desk.quiet(), 10000);
    return () => clearTimeout(timer);
  });
  $effect(() => () => desk.leave());
</script>

{#if section && ui.appears(section, deepLinked || screen.acted)}
  <section class="waiting" aria-labelledby="held-heading">
    <h2 id="held-heading" tabindex="-1" bind:this={heading}>{ui.TITLE}</h2>
    {#each section.banners as line}<p class="notice">{line}</p>{/each}
    <div role="status">{screen.said ?? ''}</div>
    <div role="alert">{screen.error ?? ''}</div>
    {#if section.empty}<p>{section.empty}</p>{/if}
    {#if section.bulk}
      <div class="actions">
        {#if section.bulk.applyAll}<Button size="sm" variant="soft" onclick={() => desk.press(ui.APPLY_ALL, null, ui.cardsOf(section))}>{ui.APPLY_ALL}</Button>{/if}
        <Button size="sm" variant="quiet" onclick={() => desk.press(ui.DISCARD_ALL, null, ui.cardsOf(section))}>{ui.DISCARD_ALL}</Button>
      </div>
      {#if section.bulk.note}<p>{section.bulk.note}</p>{/if}
    {/if}
    {#each section.groups as group}
      <div class="actions">
        <h3>{group.device}</h3>
        {#if group.apply}<Button size="sm" aria-label={group.apply + ' · ' + group.device} onclick={() => desk.press(group.apply!, null, group.cards)}>{group.apply}</Button>{/if}
      </div>
      {#each group.cards as card (card.id)}
        <article id={'waiting-' + card.id} tabindex="-1" aria-label={card.title}>
          <strong>{card.title}</strong>
          <p class="meta">{card.meta}</p>
          {#each card.changes.slice(0, expanded.includes(card.id) ? undefined : 4) as line}<p>{line}</p>{/each}
          {#if card.changes.length > 4 && !expanded.includes(card.id)}
            <Button size="sm" onclick={() => expanded = [...expanded, card.id]}>Show all {card.changes.length}</Button>
          {/if}
          {#if card.plan}<p>{card.plan}</p>{/if}
          {#each card.reasons as line}<p>{line}</p>{/each}
          {#if card.deleting || card.problem}<p role="status">{card.problem ?? ui.DELETING}</p>{/if}
          <div class="actions">
            {#each ui.actions(card) as label, i}
              <Button size="sm" variant={i ? 'neutral' : 'soft'} disabled={off(card)} onclick={() => desk.press(label, card)}>{label}</Button>
            {/each}
            {#if ui.hasMore(card)}<Button size="sm" variant="quiet" disabled={card.deleting} onclick={() => desk.press(ui.MORE, card)}>More</Button>{/if}
          </div>
        </article>
      {/each}
    {/each}
    {#if deepLinked || (screen.acted && section.empty)}<Button variant="quiet" onclick={() => { desk.leave(); onback?.(); }}>Back to Front history</Button>{/if}
  </section>
{/if}

{#if ask?.kind === 'more'}
  {@const card = ask.card}
  <Sheet title={card.title} onclose={() => desk.close()}>
    {#each card.planAll as line}<p>{line}</p>{/each}
    {#if card.whyNot}<p>{card.whyNot}</p>{/if}
    {#each ui.more(card) as label}
      <Button block variant={label === ui.ERASE ? 'danger-soft' : 'neutral'} disabled={off(card) || (label === ui.ERASE && card.eraseOff)}
        onclick={() => desk.press(label, card)}>{label}</Button>
    {/each}
  </Sheet>
{:else if ask && ask.kind !== 'place'}
  {@const q = ask.kind === 'aside' ? ask.question : ask.kind === 'discardAll' ? ui.DISCARD_ASK : ask.kind === 'erase' ? ui.ERASE_ASK : ui.upToAsk(ask.card)}
  {@const label = ask.kind === 'aside' ? ui.SET_ASIDE : ask.kind === 'discardAll' ? ui.DISCARD_ALL : ask.kind === 'erase' ? ui.ERASE : ui.APPLY}
  <Sheet title={q.title} onclose={() => desk.close()}>
    {#if ask.kind === 'aside' && q.choices.length}
      {@const aside = ask}
      {#each q.choices as choice, i}
        <label><input type="radio" name="aside" checked={aside.release === !!i} onchange={() => desk.choose({ ...aside, release: !!i })} /> {choice}<br />{q.lines[i]}</label>
      {/each}
    {:else}
      {#each q.lines as line}<p>{line}</p>{/each}
    {/if}
    {#snippet footer()}
      <div class="actions">
        <Button onclick={() => desk.close()}>Cancel</Button>
        <Button variant={label === ui.ERASE || label === ui.DISCARD_ALL ? 'danger' : 'primary'} onclick={() => desk.confirm()}>{label}</Button>
      </div>
    {/snippet}
  </Sheet>
{/if}

<style>
  .waiting, article { display: grid; gap: var(--s-2); min-width: 0; overflow-wrap: anywhere; }
  article { background: var(--surface); border: 1px solid var(--line); border-radius: var(--r-md); padding: var(--s-4); }
  h2, h3, p { margin: 0; }
  h2, article { scroll-margin-block: 5rem; }
  h2 { font-size: var(--fs-lg); }
  h3 { font-size: var(--fs-md); }
  .actions { display: flex; align-items: center; gap: var(--s-2); flex-wrap: wrap; }
  .actions :global(.btn) { max-width: 100%; white-space: normal; overflow-wrap: anywhere; }
  .meta { color: var(--ink-2); font-size: var(--fs-sm); }
  .notice { color: var(--warn); }
  [role=alert] { color: var(--danger); }
  [role]:empty { display: none; }
  label { display: block; padding: var(--s-3); }
</style>
