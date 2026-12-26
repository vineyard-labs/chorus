<script lang="ts">
  // What a press on a held change asks before anything is written (IDENTITY §8.5): one sheet at a time, about the
  // change as it was when it opened. `held-desk.ts` decides; this only shows it.
  import { off, type HeldAsk, type HeldDesk } from '../held-desk';
  import * as ui from '../held-ui';
  import type { Projection } from '../sync/client';
  import Button from './kit/Button.svelte';
  import PlaceHeldSheet from './PlaceHeldSheet.svelte';
  import Sheet from './Sheet.svelte';

  let { desk, ask, words, projection }: { desk: HeldDesk; ask: HeldAsk; words: ui.HeldWords; projection: Projection } = $props();
  const close = () => desk.close();
</script>

{#if ask.kind === 'place'}
  <PlaceHeldSheet {ask} {words} {projection} onchoose={(a) => desk.choose(a)} onclose={close} onconfirm={() => desk.confirm()} />
{:else if ask.kind === 'more'}
  {@const card = ask.card}
  <Sheet title={card.title} subtitle={card.meta} onclose={close}>
    {#if card.planAll.length}<ul>{#each card.planAll as line, i (i)}<li>{line[0].toUpperCase() + line.slice(1)}</li>{/each}</ul>{/if}
    {#each ui.more(card) as label (label)}
      <Button block variant={label === ui.ERASE ? 'danger-soft' : 'neutral'} disabled={off(card) || (label === ui.ERASE && card.eraseOff)}
        onclick={() => desk.press(label, card)}>{label}</Button>
    {/each}
    {#if card.whyNot}<p>{card.whyNot}</p>{/if}
  </Sheet>
{:else}
  {@const q = ask.kind === 'aside' ? ask.question : ask.kind === 'discardAll' ? ui.DISCARD_ASK : ask.kind === 'erase' ? ui.ERASE_ASK : ui.upToAsk(ask.card)}
  {@const label = ask.kind === 'aside' ? ui.SET_ASIDE : ask.kind === 'discardAll' ? ui.DISCARD_ALL : ask.kind === 'erase' ? ui.ERASE : ui.APPLY}
  <Sheet title={q.title} onclose={close}>
    {#if ask.kind === 'aside' && q.choices.length}
      {@const aside = ask}
      <fieldset aria-label={q.title}>
        {#each q.choices as choice, i (choice)}
          <label><input type="radio" name="held-aside" checked={aside.release === (i === 1)} onchange={() => desk.choose({ ...aside, release: i === 1 })} />
            <span><strong>{choice}</strong><span>{q.lines[i]}</span></span></label>
        {/each}
      </fieldset>
    {:else}
      {#each q.lines as line (line)}<p>{line}</p>{/each}
    {/if}
    {#snippet footer()}
      <div class="buttons">
        <Button variant={ask.kind === 'erase' || ask.kind === 'discardAll' ? 'danger' : 'primary'} onclick={() => desk.confirm()}>{label}</Button>
        <Button variant="quiet" onclick={close}>Cancel</Button>
      </div>
    {/snippet}
  </Sheet>
{/if}

<style>
  p, ul { margin: 0; padding: 0 var(--s-1); color: var(--ink-2); font-size: var(--fs-md); line-height: 1.4; overflow-wrap: anywhere; }
  ul { list-style: none; display: grid; gap: 6px; color: var(--ink); }
  fieldset { display: grid; gap: var(--s-1); margin: 0; padding: 0; border: 0; }
  label { display: flex; align-items: flex-start; gap: var(--s-3); padding: var(--s-3); border-radius: var(--r-row); background: var(--surface-2); cursor: pointer; }
  label > span { display: grid; gap: 2px; min-width: 0; }
  label span span { color: var(--ink-2); font-size: var(--fs-sm); }
  strong { font-weight: 600; }
  .buttons { display: grid; gap: 6px; width: 100%; }
</style>
