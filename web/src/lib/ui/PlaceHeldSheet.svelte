<script lang="ts">
  // "Place this change" (IDENTITY §8.5; Android PlaceHeldDrawer.kt): who each of them was, with whoever they are now
  // picked already. What is asked, and what it writes, is in `held-place.ts`.
  import { fuzzy } from '../data';
  import { frontLayers } from '../front-view';
  import { ownMembers } from '../fronting-subjects';
  import type { HeldAsk } from '../held-desk';
  import * as place from '../held-place';
  import type { HeldAsked, HeldPicks } from '../held-place';
  import { PLACE, recorded, type HeldWords } from '../held-ui';
  import { sync, type Projection } from '../sync/client';
  import Button from './kit/Button.svelte';
  import FormCard from './kit/FormCard.svelte';
  import TextField from './kit/TextField.svelte';
  import Sheet from './Sheet.svelte';

  let { ask, words, projection, onchoose, onclose, onconfirm }: {
    ask: Extract<HeldAsk, { kind: 'place' }>; words: HeldWords; projection: Projection; onchoose: (ask: HeldAsk) => void; onclose: () => void; onconfirm: () => void;
  } = $props();
  const placing = $derived(ask.card.placing!);
  const problem = $derived(place.problem(placing, ask.picks));
  const primary = $derived(place.primary(placing, ask.picks));
  const kept = $derived(placing.ask.length ? place.kept(placing) : []);
  const layers = $derived(frontLayers(projection, sync.accountId));
  // those picked beside them keep their row when they are unticked, while the sheet is open
  let others = $state<Record<string, string[]>>({});
  const rows = (a: HeldAsked) => [...a.ids, ...(others[a.member] ?? [])];
  const picked = (picks: HeldPicks) => onchoose({ ...ask, picks });
  const toggle = (a: HeldAsked, id: string) => picked(place.toggle(placing, ask.picks, a.member, id, rows(a)));

  let picking = $state<HeldAsked | null>(null);
  let query = $state('');
  const found = $derived.by(() => {
    if (!picking) return [];
    const there = new Set(rows(picking));
    const all = ownMembers(projection).filter((m) => !there.has(m.id));
    if (!query.trim()) return all;
    return all.map((m) => ({ m, s: fuzzy(query.trim(), m.name) })).filter((x) => x.s !== null).sort((x, y) => x.s! - y.s!).map((x) => x.m);
  });
  function add(id: string) {
    const a = picking!;
    others = { ...others, [a.member]: [...(others[a.member] ?? []), id] };
    toggle(a, id);
    done();
  }
  const done = () => { picking = null; query = ''; };
</script>

<Sheet title={PLACE} {onclose}>
  <div class="about"><strong>{ask.card.title}</strong><p>{ask.card.meta}</p></div>
  {#if !placing.ask.length}<p>{place.NO_ONE_TO_PICK}</p>{/if}
  {#each placing.ask as a (a.member)}
    {@const picks = ask.picks[a.member] ?? []}
    <h3>{place.asks(a, words)}</h3>
    <p>{recorded(a, words)}</p>
    <FormCard label={place.asks(a, words)}>
      {#each rows(a) as id (id)}
        {@const pick = picks.find((k) => k.member === id)}
        <div class="row">
          <label><input type="checkbox" checked={!!pick} onchange={() => toggle(a, id)} />
            <span>{words.name(id)}{#if pick && primary?.type === 'member' && primary.id === id}<small>{place.PRIMARY}</small>{/if}</span></label>
          {#if pick && place.layered(placing) && layers.length > 1}
            <select aria-label={place.layerOf(id, words)} value={pick.layer} onchange={(e) => picked(place.onLayer(ask.picks, a.member, id, e.currentTarget.value))}>
              {#if !layers.some((l) => l.id === pick.layer)}<option value={pick.layer}>{words.layer(pick.layer)}</option>{/if}
              {#each layers as l (l.id)}<option value={l.id}>{l.name}</option>{/each}
            </select>
          {/if}
        </div>
      {/each}
      {#if a.ended}
        <div class="row"><label><input type="radio" checked={!picks.length} onchange={() => picked({ ...ask.picks, [a.member]: [] })} /><span>{place.leaves(a, words)}</span></label></div>
      {/if}
    </FormCard>
    <Button size="sm" aria-label="{place.SOMEONE_ELSE}, {place.asks(a, words)}" onclick={() => (picking = a)}>{place.SOMEONE_ELSE}</Button>
  {/each}
  {#if kept.length}
    <h3>{place.STAYS}</h3>
    <ul>{#each kept as k, i (i)}<li>{place.stays(k, primary, words)}</li>{/each}</ul>
  {/if}
  {#snippet footer()}
    <div class="buttons">
      <p role="status">{problem ?? ''}</p>
      <Button variant="primary" disabled={problem !== null} onclick={onconfirm}>{PLACE}</Button>
      <Button variant="quiet" onclick={onclose}>Cancel</Button>
    </div>
  {/snippet}
</Sheet>

{#if picking}
  <Sheet title={place.SOMEONE_ELSE} subtitle={place.asks(picking, words)} layer={1} onclose={done}>
    <TextField type="search" placeholder="Search members" aria-label="Search members" bind:value={query} />
    {#each found as m (m.id)}<button class="member" onclick={() => add(m.id)}>{m.name}</button>{:else}<p>No members match.</p>{/each}
  </Sheet>
{/if}

<style>
  p, h3, ul { margin: 0; padding: 0 var(--s-1); overflow-wrap: anywhere; }
  p { color: var(--ink-2); font-size: 14px; line-height: 1.4; }
  .about { display: grid; gap: 2px; padding: 0 var(--s-1); overflow-wrap: anywhere; }
  .about p { padding: 0; color: var(--ink-3); font-size: var(--fs-sm); }
  h3 { margin-top: var(--s-1); color: var(--accent); font-size: var(--fs-sm); font-weight: 600; }
  ul { list-style: none; display: grid; gap: 4px; }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--s-2); padding: 6px var(--s-3); min-width: 0; }
  label { flex: 1 1 8rem; display: flex; align-items: center; gap: var(--s-3); min-width: 0; min-height: 44px; cursor: pointer; }
  label span { min-width: 0; overflow-wrap: anywhere; }
  small { display: block; color: var(--ink-3); font-size: var(--fs-xs); }
  select { max-width: 100%; min-height: 44px; padding: var(--s-1) var(--s-2); border: 1px solid var(--line); border-radius: var(--r-sm); background: var(--surface); color: var(--ink); font: inherit; }
  .member { min-height: 44px; padding: var(--s-2) var(--s-3); border: 0; border-radius: var(--r-row); background: var(--surface-2); color: var(--ink); font: inherit; text-align: left; overflow-wrap: anywhere; cursor: pointer; }
  .buttons { display: grid; gap: 6px; width: 100%; }
</style>
