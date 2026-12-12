<script lang="ts">
  // Making, changing and ending a dual (IDENTITY §5.4.1, slice D1b): who the alternates are, who is
  // usually shown, one subsystem for all of them. Nothing is written before Save, End or Remove, and
  // each writes one batch (dual-edit.ts). The words are shared with Android.
  import { untrack } from 'svelte';
  import { core } from '../core';
  import { members as memberRows } from '../data';
  import {
    changeOf, dateProblem, endDual, laterText, MAX_ENDS, PICK_ONE, removeDual, replaceText, shareOne, sharesText, subsystemOffer, TOO_MANY, writeDual, type Draft, type DualOp,
  } from '../dual-edit';
  import { dualsOf, type Dual } from '../duals';
  import { andNames } from '../lineage';
  import { eligible } from '../member-directory';
  import { faceOf } from '../many-members';
  import { HALF_DATE } from '../remap';
  import { sync, type Projection } from '../sync/client';
  import Face from './Face.svelte';
  import Icon from './Icon.svelte';
  import RemapMembers from './RemapMembers.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Switch from './kit/Switch.svelte';
  import TextField from './kit/TextField.svelte';

  let { projection, id, dual = null, dark = false, onclose }: {
    projection: Projection; /** the member whose page it is */ id: string; /** the dual to change; none makes one */ dual?: Dual | null; dark?: boolean; onclose: () => void;
  } = $props();

  const account = untrack(() => sync.accountId);
  const start = untrack(() => dual);
  const duals = $derived(dualsOf(projection, account));
  const rows = $derived(new Map(memberRows(projection).map((m) => [m.id, m])));
  const nameOf = (m: string) => rows.get(m)?.display_name ?? rows.get(m)?.name ?? 'Someone';

  let step = $state<'pick' | 'settle'>(start ? 'settle' : 'pick');
  let picked = $state<string[]>([]);
  let removed = $state<string[]>([]);
  let usual = $state(untrack(() => (start ? (start.ends.find((e) => e.now.includes(start.members[0])) ?? start.ends[0]).id : id)));
  let share = $state(true);
  let dateText = $state('');
  let endText = $state('');
  let ending = $state(false);
  let removing = $state(false);
  let error = $state('');
  let box = $state<HTMLElement>();
  let endBox = $state<HTMLElement>();

  // ── who is in it: what it had, whoever was picked, and the alternates they already had ──
  const joined = $derived(picked.flatMap((m) => duals?.of(m) ?? []).filter((d, i, all) => all.indexOf(d) === i && d.rows[0].id !== start?.rows[0].id));
  const from = $derived<Dual[]>(start ? [start, ...joined] : joined);
  const ends = $derived.by(() => {
    const out = start ? [...start.ends] : [{ id, now: [id] }];
    const here = (now: string[]) => now.length > 0 && now.every((m) => out.some((e) => e.now.includes(m)));
    for (const e of joined.flatMap((d) => d.ends)) if (!here(e.now) && !out.some((o) => o.id === e.id)) out.push(e);
    for (const m of picked) if (!here([m])) out.push({ id: m, now: [m] });
    return out.filter((e) => !removed.includes(e.id));
  });
  const endName = (e: { id: string; now: string[] }) => andNames((e.now.length ? e.now : [e.id]).map(nameOf));
  const first = $derived(ends.find((e) => e.id === usual) ?? ends.find((e) => e.now.length) ?? ends[0]);
  const ordered = $derived([first, ...ends.filter((e) => e !== first)]);
  const everyone = $derived(ends.map(endName));
  const change = $derived(changeOf({ from, ends: ordered.map((e) => e.id) }));
  const already = $derived(joined.filter((d) => picked.some((m) => d.members.includes(m))));

  // ── picking ──
  const taken = $derived(new Set(step === 'pick' ? (start ? ends.filter((e) => !picked.includes(e.id)).flatMap((e) => e.now) : [id]) : []));
  const choices = $derived(eligible(projection, account, false).filter((m) => !taken.has(m.id)));
  const dualOf = (m: string) => {
    const others = (duals?.of(m) ?? []).flatMap((d) => d.members).filter((x) => x !== m);
    return others.length ? `Dual of ${andNames([...new Set(others)].map(nameOf))}` : null;
  };
  function settle() {
    if (!start && !picked.length) { error = PICK_ONE; return; }
    if (ends.length > MAX_ENDS) { error = TOO_MANY; return; }
    error = '';
    step = 'settle';
  }
  function back() {
    error = '';
    if (step === 'settle' && !start) step = 'pick';
    else if (step === 'pick' && start) { picked = []; step = 'settle'; }
    else onclose();
  }
  function takeOut(e: { id: string }) { picked = picked.filter((m) => m !== e.id); if (start?.ends.some((x) => x.id === e.id) || joined.some((d) => d.ends.some((x) => x.id === e.id))) removed = [...removed, e.id]; }

  // ── one subsystem for all (D-521) ──
  const active = $derived(ends.flatMap((e) => e.now));
  const offer = $derived(subsystemOffer(projection, account, active, start ? picked : active));
  const together = $derived(shareOne(projection, account, active));

  // ── writing ──
  const local = (t: number) => new Date(t - new Date(t).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  const timeOf = (text: string): number | null => { const t = new Date(text).getTime(); return text && Number.isFinite(t) ? t : null; };
  const given = $derived(timeOf(dateText));
  function half(): boolean {
    // a half-typed date reads as empty, which would mean now
    if (![...(box?.querySelectorAll('input') ?? []), ...(endBox?.querySelectorAll('input') ?? [])].some((i) => i.validity.badInput)) return false;
    error = HALF_DATE;
    return true;
  }
  const writer = () => {
    const template = core.dualTemplate(account);
    return { account, template, hasType: !!projection.rows.relationship_type?.[template.id]?.exists, newId: () => sync.newId() };
  };
  function write(ops: DualOp[]) {
    try { if (ops.length) sync.createBatch(ops); onclose(); } catch (e) { error = e instanceof Error ? e.message : String(e); ending = removing = false; }
  }
  function save() {
    if (half()) return;
    const now = Date.now();
    const wrong = given === null ? null : dateProblem(given, change === 'replace' ? from : [], now);
    if (wrong) { error = wrong; return; }
    const draft: Draft = {
      from, ends: ordered.map((e) => e.id), since: given, at: given ?? now,
      share: offer?.kind === 'share' && share && offer.members.length ? { group: offer.group, members: offer.members } : null,
    };
    write(writeDual(writer(), draft));
  }
  function end() {
    if (!start || half()) return;
    const now = Date.now(), at = timeOf(endText) ?? now;
    const wrong = dateProblem(at, [start], now);
    if (wrong) { error = wrong; return; }
    write(endDual(writer(), start, at));
  }
  const title = $derived(start ? `Dual of ${andNames(start.ends.map(endName))}` : `${nameOf(id)}'s dual`);
</script>

<Sheet {title} subtitle={step === 'pick' ? 'Who are the alternates?' : null} onclose={() => { if (!ending && !removing) onclose(); /* Escape belongs to the question over it */ }}>
  {#if step === 'pick'}
    <RemapMembers label="Who are the alternates?" {dark} members={choices} chosen={picked} sub={dualOf}
      ontoggle={(m) => { picked = picked.includes(m) ? picked.filter((x) => x !== m) : [...picked, m]; removed = removed.filter((x) => x !== m); error = ''; }} />
  {:else}
    <p class="quiet">Lists and the front card show one of them: whoever is fronting, or else the one usually shown. History always shows who it really was.</p>
    {#if already.length}
      {@const who = picked.filter((m) => already.some((d) => d.members.includes(m)))}
      {@const others = [...new Set(already.flatMap((d) => d.members))].filter((m) => !who.includes(m))}
      <FormNote quiet icon="swap" text="{andNames(who.map(nameOf))} already {who.length === 1 ? 'has' : 'have'} a dual{others.length ? ` with ${andNames(others.map(nameOf))}` : ''}. {ends.length === 2 ? 'Both' : ends.length === 3 ? 'All three' : 'All of them'} become alternates of each other." />
    {/if}
    <SectionLabel label="Usually shown" />
    <div class="card" role="radiogroup" aria-label="Usually shown">
      {#each ends as e (e.id)}
        {@const m = rows.get(e.now[0] ?? e.id)}
        <div class="alt">
          <button class="usual" role="radio" aria-checked={e === first} disabled={!e.now.length} onclick={() => (usual = e.id)}>
            <Face who={m ? faceOf(m) : undefined} size={36} {dark} />
            <span class="text"><span class="name">{endName(e)}</span>{#if !e.now.length}<span class="sub">Archived</span>{/if}</span>
            <span class="dot" class:on={e === first} aria-hidden="true"></span>
          </button>
          {#if start && ends.length > 2}<button class="out" aria-label="Take {endName(e)} out of the dual" onclick={() => takeOut(e)}><Icon name="close" size={18} /></button>{/if}
        </div>
      {/each}
    </div>
    {#if start}<button class="line" onclick={() => { error = ''; step = 'pick'; }}><Icon name="plus" size={20} />Add an alternate</button>{/if}

    {#if offer?.kind === 'share'}
      {#if offer.members.length}<FormCard><Switch label={sharesText(offer.members.map(nameOf), nameOf(offer.owner))} bind:checked={share} /></FormCard>{/if}
      {#each offer.blocked as m (m)}<p class="quiet">{nameOf(m)} can't share {nameOf(offer.owner)}'s subsystem: {nameOf(m)} is inside someone in it.</p>{/each}
    {:else if offer}<p class="quiet">Each keeps their own subsystem.</p>{/if}

    {#if change === 'new' || change === 'replace'}
      <details bind:this={box}>
        <summary>More</summary>
        <SectionLabel label={change === 'new' ? 'Since' : 'Changes on'} />
        <TextField tall type="datetime-local" bind:value={dateText} max={local(Date.now())} aria-label={change === 'new' ? 'Since' : 'Changes on'} />
        <p class="quiet">{change === 'new' ? 'Leave it empty if they always were.' : 'Leave it empty for now.'}</p>
      </details>
    {/if}
    <details>
      <summary>Coming in a later update</summary>
      <p class="quiet">{laterText(everyone)}</p>
    </details>
    {#if start}
      <div class="ways">
        <button class="line" onclick={() => { error = ''; ending = true; }}><Icon name="clock" size={20} />End this dual</button>
        <button class="line danger" onclick={() => { error = ''; removing = true; }}><Icon name="delete" size={20} />Remove it, it was a mistake</button>
      </div>
    {/if}
    {#if change === 'replace'}<p class="text" role="status">{replaceText(everyone, given)}</p>{/if}
  {/if}
  {#if error && !ending}<p class="error" role="alert">{error}</p>{/if}

  {#snippet footer()}
    <Button variant="quiet" onclick={back}>{step === 'pick' ? (start ? 'Back' : 'Cancel') : start ? 'Cancel' : 'Back'}</Button>
    {#if step === 'pick'}<Button variant="primary" grow onclick={settle}>Next</Button>
    {:else}<Button variant="primary" grow onclick={save}>Save</Button>{/if}
  {/snippet}
</Sheet>

{#if ending && start}
  <ConfirmSheet icon="clock" layer={1} title="End this dual?" confirm="End dual" onconfirm={end} onclose={() => { ending = false; error = ''; }}
    message="{andNames(start.ends.map(endName))} are listed separately again. That they were a dual until then stays in their records.{together ? ' They still share a subsystem.' : ''}">
    <div class="dual-end" bind:this={endBox}>
      <SectionLabel label="Ended on" />
      <TextField tall type="datetime-local" bind:value={endText} max={local(Date.now())} aria-label="Ended on" />
      <p class="quiet">Leave it empty for now.</p>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </div>
  </ConfirmSheet>
{/if}
{#if removing && start}
  <ConfirmSheet danger layer={1} title="Remove this dual?" message="It goes as if it was never recorded. Their switches, posts and messages don't change." confirm="Remove"
    onconfirm={() => write(removeDual(writer(), start))} onclose={() => (removing = false)} />
{/if}

<style>
  p { margin: 0; }
  .quiet, .text, .error { padding-inline: var(--s-1); overflow-wrap: anywhere; }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  p.text { font-size: var(--fs-md); line-height: 21px; }
  .error { color: var(--danger); font-size: var(--fs-md); }
  .card { display: grid; border-radius: var(--r-md); background: var(--surface-2); overflow: hidden; }
  .alt { display: flex; align-items: center; }
  .alt + .alt { border-top: 1px solid var(--line); }
  .usual { display: flex; align-items: center; gap: var(--s-3); flex: 1; min-width: 0; min-height: 52px; padding: 6px 14px; border: 0; background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .usual:disabled { cursor: default; color: var(--ink-3); }
  .usual > .text { flex: 1; min-width: 0; display: grid; }
  .name { font-size: var(--fs-md); overflow-wrap: anywhere; }
  .sub { color: var(--ink-3); font-size: var(--fs-xs); }
  .dot { width: 20px; height: 20px; flex: none; border: 2px solid var(--line); border-radius: 50%; }
  .dot.on { border: 6px solid var(--accent); }
  .usual:disabled .dot { opacity: .4; }
  .out { display: grid; place-items: center; width: 44px; height: 44px; flex: none; border: 0; background: none; color: var(--ink-3); cursor: pointer; }
  .line { display: flex; align-items: center; gap: var(--s-3); min-height: 44px; padding: 0 var(--s-1); border: 0; background: none; color: var(--accent); font: inherit; font-size: var(--fs-md); text-align: left; cursor: pointer; }
  .line.danger { color: var(--danger); }
  .ways { display: grid; border-top: 1px solid var(--line); padding-top: var(--s-2); }
  .ways .line:not(.danger) { color: var(--ink-2); }
  details { display: grid; gap: var(--s-2); }
  summary { padding: var(--s-2) var(--s-1); color: var(--ink-2); font-size: var(--fs-md); cursor: pointer; }
  .dual-end { display: grid; gap: var(--s-2); }
</style>
