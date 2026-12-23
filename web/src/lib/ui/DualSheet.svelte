<script lang="ts">
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  // Making, changing and ending a dual (IDENTITY §5.4.1, slice D1b): who the alternates are, who is
  // usually shown, one subsystem for all of them. Nothing is written before Save, End or Remove, and
  // each writes one batch (dual-edit.ts). The words are shared with Android.
  import { untrack } from 'svelte';
  import { members as memberRows } from '../data';
  import {
    changedSince, changeOf, dateProblem, endDual, MAX_ENDS, PICK_ONE, proposedDual, replaceText, shareOne, sharesText, subsystemOffer, TOO_MANY, writeDual, writerOf, type Draft, type DualOp,
  } from '../dual-edit';
  import { dualsOf, endName as nameEnd, endNote, sameRows, twins, type Dual, type End } from '../duals';
  import { andNames } from '../lineage';
  import { previewRelation } from '../identity-device';
  import { eligible } from '../member-directory';
  import { faceOf } from '../many-members';
  import { previewWords } from '../relation-words';
  import { HALF_DATE } from '../remap';
  import { sync, type Projection } from '../sync/client';
  // the one test of whether this device may write what needs ident4 (D-536), as More asks it
  import { canWriteExclusions as mayWrite } from '../chat-exclusions';
  import DualRemove from './DualRemove.svelte';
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

  // ── the draft: every stored end it keeps, the duals it takes the place of, and who was picked
  //    whose dual came along. The picker works on a copy; Back puts the copy back. ──
  interface Kept { list: End[]; from: Dual[]; brought: string[] }
  let list = $state.raw<End[]>(untrack(() => (start ? start.ends : [{ id, now: [id] }])));
  let from = $state.raw<Dual[]>(untrack(() => (start ? [start] : [])));
  let brought = $state.raw<string[]>([]);
  let kept = $state.raw<Kept>(untrack(() => ({ list, from, brought })));
  let step = $state<'pick' | 'settle'>(start ? 'settle' : 'pick');
  let picked = $state<string[]>([]);
  let usual = $state(untrack(() => (start ? (start.ends.find((e) => !e.twin && e.now.includes(start.members[0])) ?? start.ends[0]).id : id)));
  let share = $state(true);
  let dateText = $state('');
  let endText = $state('');
  let ending = $state(false);
  let removing = $state(false);
  let error = $state('');
  // a replacement carries the old row's condition and overrides (ident4 fields): Save waits for the
  // grant, as on Android and in More
  let canWrite = $state(mayWrite(sync));
  $effect(() => sync.subscribe(() => { canWrite = mayWrite(sync); }));
  let box = $state<HTMLElement>();
  let endBox = $state<HTMLElement>();

  const ends = $derived(twins(list));
  const endName = (e: End) => nameEnd(e, nameOf);
  const can = (e: End) => !e.twin && e.now.length > 0;
  const first = $derived(ends.find((e) => e.id === usual && can(e)) ?? ends.find(can) ?? ends[0]);
  const ordered = $derived([first, ...ends.filter((e) => e !== first)]);
  const everyone = $derived(ends.filter((e) => !e.twin).map(endName));
  const change = $derived(changeOf({ from, ends: ordered.map((e) => e.id) }));
  const joined = $derived(from.filter((d) => d !== start));
  const already = $derived(brought.filter((m) => ends.some((e) => e.now.includes(m))));

  // ── picking ──
  const taken = $derived(new Set(kept.list.flatMap((e) => [e.id, ...e.now])));
  const choices = $derived(step === 'pick' ? eligible(projection, account, false).filter((m) => !taken.has(m.id)) : []);
  const dualOf = (m: string) => {
    const others = (duals?.of(m) ?? []).flatMap((d) => d.members).filter((x) => x !== m);
    return others.length ? `Dual of ${andNames([...new Set(others)].map(nameOf))}` : null;
  };
  function settle() {
    if (!picked.length) { error = PICK_ONE; return; }
    const l = [...kept.list], f = [...kept.from], b = [...kept.brought];
    const here = (now: string[]) => now.length > 0 && now.every((m) => l.some((e) => e.now.includes(m)));
    for (const m of picked) {
      for (const d of duals?.of(m) ?? []) {
        if (f.some((x) => sameRows(x, d))) continue;
        f.push(d);
        b.push(m);
        for (const e of d.ends) if (!l.some((o) => o.id === e.id)) l.push({ id: e.id, now: e.now });
      }
      if (!here([m]) && !l.some((o) => o.id === m)) l.push({ id: m, now: [m] });
    }
    if (l.length > MAX_ENDS) { error = TOO_MANY; return; }
    error = '';
    [list, from, brought] = [l, f, b];
    step = 'settle';
  }
  function addMore() { error = ''; kept = { list, from, brought }; picked = []; step = 'pick'; }
  function back() {
    error = '';
    if (step === 'settle' && !start) { [list, from, brought] = [kept.list, kept.from, kept.brought]; step = 'pick'; }
    else if (step === 'pick' && start) { [list, from, brought] = [kept.list, kept.from, kept.brought]; picked = []; step = 'settle'; }
    else onclose();
  }
  /** One end out; a dual that came along goes from the draft only when none of it is left. */
  function takeOut(e: End) {
    list = list.filter((x) => x.id !== e.id);
    from = from.filter((d) => d === start || d.ends.some((x) => list.some((o) => o.id === x.id)));
  }

  // ── one subsystem for all (D-521) ──
  const active = $derived([...new Set(ends.flatMap((e) => e.now))]);
  const before = untrack(() => new Set(start?.members ?? []));
  const offer = $derived(subsystemOffer(projection, account, active, start ? active.filter((m) => !before.has(m)) : active));
  const together = $derived(shareOne(projection, account, active));

  // ── what it does, from the type as the account has it and this dual's own overrides ──
  let about = $state(false);
  const does = $derived.by(() => {
    if (!about || ordered.length < 2) return null;
    const { row, type } = proposedDual(projection, account, { from, ends: ordered.map((e) => e.id), since: given, at: given ?? Date.now() });
    const { names, terminology } = previewWords(projection, account);
    try { return previewRelation(projection, account, row, { names: { [type.id]: 'Dual', ...names }, terminology }, type); } catch { return null; }
  });

  // ── writing: nothing unless the rows are still as they were on screen ──
  const local = (t: number) => new Date(t - new Date(t).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  const timeOf = (text: string): number | null => { const t = new Date(text).getTime(); return text && Number.isFinite(t) ? t : null; };
  const given = $derived(timeOf(dateText));
  function half(): boolean {
    // a half-typed date reads as empty, which would mean now
    if (![...(box?.querySelectorAll('input') ?? []), ...(endBox?.querySelectorAll('input') ?? [])].some((i) => i.validity.badInput)) return false;
    error = HALF_DATE;
    return true;
  }
  /** `unit`: the ops arrive together or not at all (D-547), as a replacement's do. */
  function write(ops: DualOp[], unit = false) {
    try { if (ops.length) (unit ? sync.createUnit(ops) : sync.createBatch(ops)); onclose(); } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
  function plannedOps(now = Date.now()) {
    const draft: Draft = {
      from, ends: ordered.map((e) => e.id), since: given, at: given ?? now,
      share: offer?.kind === 'share' && share && offer.members.length ? { group: offer.group, members: offer.members } : null,
    };
    return writeDual(writerOf(projection, account, () => sync.newId()), draft);
  }
  function save() {
    if (half()) return;
    if (ordered.length < 2) { error = PICK_ONE; return; }
    const now = Date.now();
    const wrong = changedSince(duals, from, active) ?? (given === null ? null : dateProblem(given, change === 'replace' ? from : [], now));
    if (wrong) { error = wrong; return; }
    if (change === 'replace' && !mayWrite(sync)) { canWrite = false; return; }
    // a replacement ends the old rows and starts a new one: one unit, never split across batches
    write(plannedOps(now), change === 'replace');
  }
  function end() {
    if (!start || half()) return;
    const now = Date.now(), at = timeOf(endText) ?? now;
    const wrong = changedSince(duals, [start]) ?? dateProblem(at, [start], now);
    if (wrong) { error = wrong; return; }
    write(endDual(writerOf(projection, account, () => sync.newId()), start, at));
  }
  const title = $derived(start ? `Dual of ${andNames(start.ends.filter((e) => !e.twin).map(endName))}` : `${nameOf(id)}'s dual`);
</script>

<Sheet {title} subtitle={step === 'pick' ? 'Who are the alternates?' : null} onclose={() => { if (!ending && !removing) onclose(); /* Escape belongs to the question over it */ }}>
  {#if step === 'pick'}
    <RemapMembers label="Who are the alternates?" {dark} members={choices} chosen={picked} sub={dualOf}
      ontoggle={(m) => { picked = picked.includes(m) ? picked.filter((x) => x !== m) : [...picked, m]; error = ''; }} />
  {:else}
    <p class="quiet">Lists and the front card show one of them: whoever is fronting, or else the one usually shown. History always shows who it really was.</p>
    {#if already.length}
      {@const others = [...new Set(joined.flatMap((d) => d.members))].filter((m) => !already.includes(m) && active.includes(m))}
      <FormNote quiet icon="swap" text="{andNames(already.map(nameOf))} already {already.length === 1 ? 'has' : 'have'} a dual{others.length ? ` with ${andNames(others.map(nameOf))}` : ''}. {everyone.length === 2 ? 'Both' : everyone.length === 3 ? 'All three' : 'All of them'} become alternates of each other." />
    {/if}
    <SectionLabel label="Usually shown" />
    <div class="card" role="radiogroup" aria-label="Usually shown">
      {#each ends as e (e.id)}
        {@const m = rows.get(e.twin || !e.now.length ? e.id : e.now[0])}
        {@const note = endNote(e, nameOf, (x) => !!rows.get(x)?.archived)}
        <div class="alt">
          <button class="usual" role="radio" aria-checked={e === first} disabled={!can(e)} onclick={() => (usual = e.id)}>
            <Face who={m ? faceOf(m) : undefined} size={36} {dark} />
            <span class="text"><span class="name">{endName(e)}</span>{#if note}<span class="sub">{note}</span>{/if}</span>
            <span class="dot" class:on={e === first} aria-hidden="true"></span>
          </button>
          {#if ends.length > 2 && (start || e.id !== id)}<button class="out" aria-label="Take {endName(e)} out of the dual" onclick={() => takeOut(e)}><Icon name="close" size={18} /></button>{/if}
        </div>
      {/each}
    </div>
    {#if start}<button class="line" onclick={addMore}><Icon name="plus" size={20} />Add an alternate</button>{/if}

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
    <details bind:open={about}>
      <summary>What this dual does</summary>
      {#if does}<div class="about">
        <ul>{#each does.sentences as line (line)}<li>{line}</li>{/each}</ul>
        {#if does.incomplete_warning}<p class="warn" role="status">{does.incomplete_warning}</p>{/if}
        <p class="quiet">{does.footer}</p>
      </div>{/if}
    </details>
    {#if start}
      <div class="ways">
        <button class="line" onclick={() => { error = ''; ending = true; }}><Icon name="clock" size={20} />End this dual</button>
        <button class="line danger" onclick={() => { error = ''; removing = true; }}><Icon name="delete" size={20} />Remove it, it was a mistake</button>
      </div>
    {/if}
    {#if change === 'replace'}<p class="text" role="status">{replaceText(everyone, given)}</p>{/if}
    {#if change === 'replace' && !canWrite}<p class="quiet" role="status">This can't be changed right now. Connect to your server and try again.</p>{/if}
  {/if}
  {#if ordered.length >= 2 && !ending && !removing}<RelationshipWarnings plan={plannedOps} />{/if}
  {#if error && !ending}<p class="error" role="alert">{error}</p>{/if}

  {#snippet footer()}
    <Button variant="quiet" onclick={back}>{step === 'pick' ? (start ? 'Back' : 'Cancel') : start ? 'Cancel' : 'Back'}</Button>
    {#if step === 'pick'}<Button variant="primary" grow onclick={settle}>Next</Button>
    {:else}<Button variant="primary" grow disabled={change === 'replace' && !canWrite} onclick={save}>Save</Button>{/if}
  {/snippet}
</Sheet>

{#if ending && start}
  <ConfirmSheet icon="clock" layer={1} title="End this dual?" confirm="End dual" onconfirm={end} onclose={() => { ending = false; error = ''; }}
    message="{andNames(start.ends.filter((e) => !e.twin).map(endName))} are listed separately again. That they were a dual until then stays in their records.{together ? ' They still share a subsystem.' : ''}">
    <div class="dual-end" bind:this={endBox}>
      <SectionLabel label="Ended on" />
      <TextField tall type="datetime-local" bind:value={endText} max={local(Date.now())} aria-label="Ended on" />
      <p class="quiet">Leave it empty for now.</p>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </div>
  </ConfirmSheet>
{/if}
{#if removing && start}<DualRemove {projection} dual={start} name={nameOf} layer={1} onclose={() => (removing = false)} ondone={onclose} />{/if}

<style>
  p { margin: 0; }
  .quiet, .text, .error { padding-inline: var(--s-1); overflow-wrap: anywhere; }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  p.text { font-size: var(--fs-md); line-height: 21px; }
  .error { color: var(--danger); font-size: var(--fs-md); }
  .warn { padding-inline: var(--s-1); color: var(--warn); font-size: var(--fs-sm); line-height: 18px; }
  ul { display: grid; gap: var(--s-1); margin: 0; padding: 0 var(--s-1) 0 var(--s-5); color: var(--ink-2); font-size: var(--fs-sm); line-height: 18px; overflow-wrap: anywhere; }
  .about { display: grid; gap: var(--s-2); }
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
