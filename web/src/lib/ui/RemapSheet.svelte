<script lang="ts">
  // New remap (IDENTITY §4.11, slice I3b): what changed, who, when, the preview, an export, and one
  // batch. Nothing is written before "Record remap"; the words and the order of the steps are shared
  // with Android (docs/REMAP_SHEET.md).
  import { tick, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { core } from '../core';
  import { spaces, type MemberRow } from '../data';
  import { eligible } from '../member-directory';
  import {
    batchTrashCount, changeLine, dateProblem, entryProblem, HALF_DATE, hasHeirs, maintainerChoices, MODES, names, opCount, pastDefault, problem, recordBatch, remapPlanMode, remapSaved, settleMaintainer, STALE, stillToName, withCounts,
    type Answers, type BatchInput, type Draft, type Entry, type Mode,
  } from '../remap';
  import { previewBase, previewInput, recordedFronts, switchesByMember, type Preview, type PreviewBase } from '../remap-input';
  import { groupOffers } from '../remap-preview';
  import { holders, insideOf, memberNames, spanText, wordsFor } from '../remap-words';
  import { authorCards, spaceTitle } from '../spaces';
  import { sync, type Projection } from '../sync/client';
  import ExportBundle from './ExportBundle.svelte';
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  import RemapMaintainer from './RemapMaintainer.svelte';
  import RemapMembers from './RemapMembers.svelte';
  import RemapPreview from './RemapPreview.svelte';
  import Icon from './Icon.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import TextField from './kit/TextField.svelte';

  let { projection, dark = false, onclose, onrecorded }: { projection: Projection; dark?: boolean; onclose: () => void; onrecorded: (hasPlan: boolean) => void } = $props();

  type Step = 'what' | 'who' | 'pick' | 'mode' | 'heirs' | 'when' | 'check' | 'export' | 'confirm';
  const account = untrack(() => sync.accountId);
  const remapId = sync.newId();
  let step = $state<Step>('what');
  let error = $state('');
  let leaving = $state(false);

  // ── the draft ──
  let draft = $state<Draft>({ scope: 'partial', root: null, effective_at: null, until_at: null, entries: [], new_members: [] });
  let answers = $state<Answers>({ archive: {}, groups: [], trash: [] });
  let swappedToo = $state(false);
  /** The change being made or edited; the list keeps the old one until Done. */
  let editing = $state<Entry | null>(null);
  let fresh = $state<{ id: string; name: string }[]>([]);
  let newName = $state('');
  let anotherTime = $state(false);
  let fromText = $state('');
  let untilText = $state('');

  const active = $derived(eligible(projection, account, false));
  const archived = $derived(eligible(projection, account, true));
  const known = $derived(memberNames(projection, account));
  const people = $derived<BatchInput['members']>(Object.fromEntries([
    ...active.map((m) => [m.id, { name: known.get(m.id) ?? m.name, active: true }] as const),
    ...archived.map((m) => [m.id, { name: known.get(m.id) ?? m.name, active: false }] as const),
  ]));
  const roots = $derived(holders(projection, account));
  const inside = $derived(draft.scope === 'local' && draft.root ? insideOf(projection, account, draft.root) : []);
  const freshNames = $derived(new Map([...draft.new_members, ...fresh].map((n) => [n.id, n.name.trim()])));
  const nameOf = (id: string) => freshNames.get(id) || known.get(id) || 'Someone';
  const left = $derived(draft.scope === 'full' ? stillToName(draft, people) : []);
  const taken = $derived(new Set(draft.entries.filter((e) => e.id !== editing?.id).flatMap((e) => e.from)));
  const claimed = $derived<Record<string, string[]>>(Object.fromEntries([...active, ...archived].filter((m) => m.handles?.length).map((m) => [m.id, m.handles!])));

  const free = (list: MemberRow[]) => list.filter((m) => !taken.has(m.id));
  const pickable = $derived(draft.scope === 'local' ? free(inside.map((i) => active.find((m) => m.id === i.id)).filter((m) => !!m)) : free(active));
  const also = (id: string) => {
    const others = inside.find((i) => i.id === id)?.also ?? [];
    return others.length ? `Also inside ${names(others.map(nameOf))}` : null;
  };

  // §4.5: the maintainer. Without `ident4m` nobody is offered and none is written.
  const mayKeep = () => sync.mayWriteCapability('ident4m');
  let keeping = $state(false);
  $effect(() => {
    const look = () => { keeping = mayKeep(); };
    look();
    return sync.subscribe(look);
  });
  const keepers = $derived.by(() => { const ids = keeping ? maintainerChoices(draft, people) : []; return active.filter((m) => ids.includes(m.id)); });
  /** The draft as it can be written at this moment. */
  const asWritten = (): Draft => {
    const d = $state.snapshot(draft) as Draft;
    return settleMaintainer(mayKeep() ? d : { ...d, maintainer: null }, people);
  };

  // ── moving between the steps ──
  const go = (to: Step) => { error = ''; step = to; };
  const TITLES: Record<Step, () => string> = {
    what: () => 'What changed?', who: () => 'Who changed?', pick: () => 'Who changed?',
    mode: () => `What happened to ${names(editing?.from.map(nameOf) ?? [])}?`,
    heirs: () => (editing?.mode === 'recreated' ? 'Who are they now?' : editing?.mode === 'shared' ? 'Who shares with them?' : 'Who takes over?'),
    when: () => 'When?', check: () => 'Check it over', export: () => 'Save an export first?', confirm: () => 'Record this remap?',
  };
  const BACK: Partial<Record<Step, Step>> = { who: 'what', mode: 'pick', heirs: 'mode', when: 'who', check: 'when', export: 'check', confirm: 'export' };
  function back() {
    if (step === 'what') close();
    else if (step === 'pick') { editing = null; fresh = []; go(draft.entries.length ? 'who' : 'what'); }
    else go(BACK[step]!);
  }
  function close() {
    if (recording) return;
    if (draft.entries.length || editing?.from.length) leaving = true;
    else onclose();
  }

  // ── 1 and 2: what, and who ──
  function toWho() {
    if (draft.scope === 'local' && !draft.root) { error = 'Pick a subsystem.'; return; }
    if (draft.scope !== 'local') draft.root = null;
    if (draft.entries.length) go('who');
    else add();
  }
  function add() {
    editing = { id: sync.newId(), from: [], to: [], mode: null, past: 'keep', counts: 'merged', handles: 'keep' };
    fresh = [];
    newName = '';
    go('pick');
  }
  function edit(e: Entry) {
    editing = $state.snapshot(e) as Entry;
    fresh = draft.new_members.filter((n) => e.to.includes(n.id)).map((n) => ({ ...n }));
    newName = '';
    go('pick');
  }
  const prune = (d: Draft): Draft => ({ ...d, new_members: d.new_members.filter((n) => d.entries.some((e) => e.to.includes(n.id))) });
  function remove(id: string) {
    draft = settleMaintainer(prune({ ...draft, entries: draft.entries.filter((e) => e.id !== id) }), people);
    resetAnswers();
  }
  const flip = (list: string[], id: string) => (list.includes(id) ? list.filter((x) => x !== id) : [...list, id]);
  function picked() {
    if (!editing?.from.length) error = 'Pick who changed.';
    else go('mode');
  }
  function choose(mode: Mode) {
    if (editing && editing.mode !== mode) editing = { ...editing, mode, past: pastDefault(mode), ...(hasHeirs(mode) ? {} : { to: [], handles: 'keep' as const }) };
    error = '';
  }
  function moded() {
    if (!editing?.mode) { error = `Choose what happened to ${names(editing?.from.map(nameOf) ?? [])}.`; return; }
    if (!hasHeirs(editing.mode)) { done(); return; }
    editing.to = editing.to.filter((id) => !editing!.from.includes(id));
    go('heirs');
  }
  function addNew() {
    const name = newName.trim();
    if (!name || !editing) return;
    const id = sync.newId();
    fresh = [...fresh, { id, name }];
    editing.to = [...editing.to, id];
    newName = '';
    error = '';
  }
  function done() {
    if (!editing) return;
    if (hasHeirs(editing.mode)) addNew(); // a name typed but not added yet is meant
    const entry = $state.snapshot(editing) as Entry;
    const next: Draft = {
      ...draft,
      new_members: [...draft.new_members.filter((n) => !fresh.some((f) => f.id === n.id)), ...fresh], // prune keeps the ones some change still names
      entries: draft.entries.some((e) => e.id === entry.id) ? draft.entries.map((e) => (e.id === entry.id ? entry : e)) : [...draft.entries, entry],
    };
    const why = entryProblem({ members: people, inside: inside.map((i) => i.id), draft: next }, entry, draft.entries.filter((e) => e.id !== entry.id));
    if (why) { error = why; return; }
    draft = settleMaintainer(prune(next), people);
    editing = null;
    fresh = [];
    resetAnswers();
    go('who');
  }
  /** A changed list asks its questions again, and counts everyone as one until told otherwise. */
  function resetAnswers() {
    answers = { archive: {}, groups: [], trash: [] };
    swappedToo = false;
    draft.entries = draft.entries.map((e) => ({ ...e, counts: 'merged' }));
  }
  function toWhen() {
    const why = problem({ members: people, inside: inside.map((i) => i.id), handles: claimed, draft: { ...draft, effective_at: 0, until_at: null } });
    if (why) error = why;
    else go('when');
  }

  // ── 3: when ──
  const local = (t: number) => new Date(t - new Date(t).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  const timeOf = (text: string): number | null => { const t = new Date(text).getTime(); return text && Number.isFinite(t) ? t : null; };
  let whenBox = $state<HTMLElement>();
  async function toCheck() {
    // a half-typed date reads as empty, and an empty end means it never ends
    if ([...(whenBox?.querySelectorAll('input') ?? [])].some((i) => i.validity.badInput)) { error = HALF_DATE; return; }
    const next = { ...draft, effective_at: anotherTime ? timeOf(fromText) : Date.now(), until_at: timeOf(untilText) };
    const why = dateProblem(next);
    if (why) { error = why; return; }
    draft = next;
    answers = { ...answers, trash: [] };
    stale = false;
    go('check');
    await look();
  }

  // ── 4: the preview ──
  type Gathered = { base: PreviewBase; switches: BatchInput['switches'] };
  let preview = $state.raw<Preview | null>(null);
  let gathered = $state.raw<Gathered | null>(null);
  let failed = $state('');
  let working = $state(false);
  let openedAt = $state(Date.now());
  let stale = $state(false);

  // friends' member names, for the titles of private chats in DMs; offline, the chat's own name
  const cards = new SvelteMap<string, MemberRow>();
  const dmTitles = new SvelteMap<string, string>();
  const dms = $derived(spaces(projection).filter((s) => s.kind === 'dm').map((s) => s.id).sort().join(','));
  $effect(() => {
    for (const id of dms ? dms.split(',') : [])
      authorCards(id).then((c) => {
        for (const m of c.members) cards.set(m.id, m);
        dmTitles.set(id, spaceTitle({ id, kind: 'dm', name: '' }, { accounts: c.accounts } as never, account));
      }).catch(() => {});
  });
  const remaps = $derived.by(() => { void projection; return sync.remaps(); });
  const words = $derived(wordsFor(projection, account, freshNames, remaps, cards, (id) => dmTitles.get(id)));
  const passed = $derived(draft.entries.filter((e) => e.handles === 'pass' && e.to.length).flatMap((e) =>
    e.from.flatMap((from) => (claimed[from] ?? []).map((handle) => ({ handle, from, to: e.pass_to && e.to.includes(e.pass_to) ? e.pass_to : e.to[0] })))));

  function gather(): Gathered {
    const switches = switchesByMember(recordedFronts(projection, account, (front) => sync.frontHistory(front)));
    return { base: previewBase(projection, account, sync.remaps(), switches, openedAt), switches };
  }
  const ask = (g: Gathered): Preview =>
    core.remapPreview(previewInput(g.base, remapId, asWritten(), $state.snapshot(answers) as Answers, swappedToo)) as unknown as Preview;
  const reason = (e: unknown) => (e instanceof Error ? e.message : String(e));
  /** Let a line show before a long front history is read. */
  const breathe = async () => { await tick(); await new Promise((r) => setTimeout(r)); };

  async function look() {
    working = true;
    failed = '';
    preview = null;
    openedAt = Date.now();
    await breathe();
    try {
      gathered = gather();
      preview = ask(gathered);
    } catch (e) { failed = reason(e); }
    working = false;
  }
  function again() {
    if (!gathered) return;
    failed = '';
    try { preview = ask(gathered); } catch (e) { failed = reason(e); }
  }
  function answer(patch: Partial<Answers> & { swapped?: boolean }) {
    const { swapped, ...more } = patch;
    if (swapped !== undefined) swappedToo = swapped;
    answers = { ...answers, ...more };
    if (swapped !== undefined || more.archive) again();
  }
  function counts(heir: string, merged: boolean) {
    draft.entries = withCounts($state.snapshot(draft.entries) as Entry[], heir, merged ? 'merged' : 'split');
    again();
  }
  const blocked = $derived(!preview || !preview.settled || preview.conflicts.some((c) => c.kind === 'missing'));

  // ── 5 and 6: the export, and the one batch ──
  let exporting = $state(false);
  let exported = $state<'running' | 'ready' | 'saved' | 'failed'>('running');
  let exportTry = $state(0);
  let recording = $state(false);
  const ticked = $derived(preview ? preview.members.flatMap((m) => m.archive).filter((a) => a.ticked).map((a) => a.member) : []);
  const created = $derived(preview?.members.flatMap((m) => m.create) ?? []);

  function batch(p: Preview, switches: BatchInput['switches']) {
    const offers = groupOffers(p);
    const plan_mode = remapPlanMode(sync.heldView()?.on ?? false, sync.mayWriteCapability('ident3'));
    const whole = $state.snapshot({
      account_id: account, remap_id: remapId, plan_mode, members: people, inside: inside.map((i) => i.id), draft: asWritten(), handles: claimed, preview: p, switches,
      answers: { ...answers, groups: answers.groups.filter((g) => offers.some((o) => o.group === g.group && o.member === g.member)) },
    }) as Omit<BatchInput, 'op_ids'>;
    return recordBatch({ ...whole, op_ids: Array.from({ length: opCount(whole) }, () => sync.newId()) });
  }
  const moving = $derived.by(() => {
    if (step !== 'confirm' || !preview || !gathered || !answers.trash.length) return 0;
    const b = batch(preview, gathered.switches);
    return 'ops' in b ? batchTrashCount(b.ops) : 0;
  });

  /** The remap alone, for the devices that would have to update before they can read it. */
  function planned(): unknown[] {
    const b = preview && gathered ? batch(preview, gathered.switches) : { error: '' };
    return 'ops' in b ? b.ops.filter((o) => o.kind === 'remap.create') : [];
  }

  async function record() {
    if (!preview || recording) return;
    recording = true;
    error = '';
    await breathe();
    try {
      if (remapSaved(remapId, sync.remaps(), sync.heldView())) { onrecorded(false); return; }
      // what is written is what was shown: anything new since then is shown first
      const now = gather();
      const fresher = ask(now);
      const b = JSON.stringify(fresher) === JSON.stringify(preview) ? batch(fresher, now.switches) : { error: STALE };
      if ('ops' in b) {
        sync.createBatch(b.ops);
        const hasPlan = b.ops.some((o) => o.kind === 'remap.create' && o.payload.plan != null);
        onrecorded(hasPlan);
      } else if (b.error === STALE) {
        gathered = now;
        preview = fresher;
        go('check');
        stale = true;
      } else error = `Nothing was changed. ${b.error}`;
    } catch (e) { error = `Nothing was changed. ${reason(e)}`; }
    recording = false;
  }
  function startExport() { exporting = true; exported = 'running'; exportTry++; }
</script>

{#snippet choice(on: boolean, label: string, line: string | null, pick: () => void)}
  <button role="radio" aria-checked={on} onclick={pick}><strong>{label}</strong>{#if line}<span>{line}</span>{/if}</button>
{/snippet}

<Sheet title="New remap" subtitle={TITLES[step]()} onclose={close}>
  {#if step === 'what'}
    {@const pick = (scope: Draft['scope']) => () => { draft.scope = scope; error = ''; }}
    <div class="choices" role="radiogroup" aria-label="What changed?">
      {@render choice(draft.scope === 'partial', 'Some members', 'One or more members changed.', pick('partial'))}
      {@render choice(draft.scope === 'local', 'Inside a subsystem', 'Only members inside one subsystem changed.', pick('local'))}
      {@render choice(draft.scope === 'full', 'Everyone', 'The whole system changed. Every member is named.', pick('full'))}
    </div>
    {#if draft.scope === 'local' && !roots.length}<p class="quiet">No one here has a subsystem yet.</p>
    {:else if draft.scope === 'local'}
      <SectionLabel label="Which subsystem?" />
      <RemapMembers label="Which subsystem?" {dark} members={active.filter((m) => roots.some((r) => r.id === m.id))} chosen={draft.root ? [draft.root] : []}
        sub={(id) => { const n = roots.find((r) => r.id === id)?.count ?? 0; return `${n} ${n === 1 ? 'member' : 'members'} inside`; }}
        ontoggle={(id) => { draft.root = id; error = ''; }} />
      {#if draft.root}
        <SectionLabel label="Inside {nameOf(draft.root)}" />
        <ul class="plain">{#each inside as i (i.id)}<li>{nameOf(i.id)}{#if also(i.id)}<span>{also(i.id)}</span>{/if}</li>{/each}</ul>
      {/if}
    {/if}
  {:else if step === 'who'}
    {#each draft.entries as e (e.id)}
      {@const who = names(e.from.map(nameOf))}
      <div class="change">
        <p>{changeLine(e, nameOf)}</p>
        <div>
          <Button size="sm" aria-label="Edit {who}'s change" onclick={() => edit(e)}>Edit</Button>
          <Button size="sm" variant="quiet" aria-label="Remove {who}'s change" onclick={() => remove(e.id)}>Remove</Button>
        </div>
      </div>
    {/each}
    {#if left.length && !error}<p class="quiet">Still to name: {names(left.map(nameOf))}.</p>{/if}
    <Button variant="soft" onclick={add}>Add a change</Button>
    {#if keepers.length}<RemapMaintainer {dark} members={keepers} chosen={draft.maintainer ?? null} onchoose={(id) => (draft.maintainer = id)} />{/if}
  {:else if step === 'pick' && editing}
    <p class="quiet">Pick several only if the same thing happened to all of them.</p>
    {#if draft.scope === 'full' && left.length > 1}
      <div><Button size="sm" onclick={() => { if (editing) editing.from = [...new Set([...editing.from, ...left])]; }}>Pick everyone left</Button></div>
    {/if}
    <RemapMembers label="Who changed?" {dark} members={pickable} archived={draft.scope === 'local' ? [] : free(archived)} chosen={editing.from}
      sub={draft.scope === 'local' ? also : undefined} ontoggle={(id) => { if (editing) editing.from = flip(editing.from, id); error = ''; }} />
  {:else if step === 'mode' && editing}
    <div class="choices" role="radiogroup" aria-label={TITLES.mode()}>
      {#each MODES as m (m.mode)}{@render choice(editing.mode === m.mode, m.label, m.line, () => choose(m.mode))}{/each}
    </div>
  {:else if step === 'heirs' && editing}
    <SectionLabel label="New member" />
    <form class="add" onsubmit={(e) => { e.preventDefault(); addNew(); }}>
      <TextField style="flex: 1" bind:value={newName} placeholder="Name" aria-label="New member's name" maxlength={100} />
      <Button variant="primary" disabled={!newName.trim()}>Add</Button>
    </form>
    {#if fresh.length}
      <FormCard label="New member">
        {#each fresh as f (f.id)}
          {@const on = editing.to.includes(f.id)}
          <button class="fresh" role="checkbox" aria-checked={on} onclick={() => { if (editing) editing.to = flip(editing.to, f.id); }}>
            <span><strong>{f.name}</strong><small>New, visible to only us</small></span><i class:on aria-hidden="true">{#if on}<Icon name="check" size={16} />{/if}</i>
          </button>
        {/each}
      </FormCard>
    {/if}
    <SectionLabel label="Or someone who is here" />
    <RemapMembers label="Or someone who is here" {dark} members={active.filter((m) => !editing!.from.includes(m.id))} chosen={editing.to}
      ontoggle={(id) => { if (editing) editing.to = flip(editing.to, id); error = ''; }} />
    {#if editing.to.length}
      {@const heirs = editing.to.map(nameOf)}
      {@const owners = editing.from.filter((id) => claimed[id]?.length)}
      {@const past = (p: Entry['past']) => () => { if (editing) editing.past = p; }}
      {@const passTo = editing.pass_to && editing.to.includes(editing.pass_to) ? editing.pass_to : editing.to[0]}
      <details>
        <summary>More</summary>
        <SectionLabel label="Earlier records show" />
        <div class="choices tight" role="radiogroup" aria-label="Earlier records show">
          {@render choice(editing.past === 'keep', 'As recorded', null, past('keep'))}
          {#if editing.mode === 'shared'}
            {@render choice(editing.past !== 'keep', `As ${names([...editing.from.map(nameOf), ...heirs])}`, null, past('both'))}
          {:else}
            {@render choice(editing.past === 'heirs', `As ${names(heirs)}`, null, past('heirs'))}
            {@render choice(editing.past === 'both', 'Both', null, past('both'))}
          {/if}
        </div>
        {#if owners.length}
          <SectionLabel label="Handles" />
          <p class="quiet">{owners.flatMap((id) => claimed[id]).map((h) => `@${h}`).join(', ')}</p>
          <div class="choices tight" role="radiogroup" aria-label="Handles">
            {@render choice(editing.handles === 'keep', `Keep on ${names(owners.map(nameOf))}`, null, () => { if (editing) editing.handles = 'keep'; })}
            {#each editing.to as id (id)}
              {@render choice(editing.handles === 'pass' && passTo === id, `Pass to ${nameOf(id)}`, null, () => { if (editing) editing = { ...editing, handles: 'pass', pass_to: id }; })}
            {/each}
          </div>
        {/if}
      </details>
    {/if}
  {:else if step === 'when'}
    <div class="when" bind:this={whenBox}>
    <div class="choices" role="radiogroup" aria-label="When?">
      {@render choice(!anotherTime, 'Now', null, () => { anotherTime = false; error = ''; })}
      {@render choice(anotherTime, 'Another time', 'It can be in the past.', () => { anotherTime = true; if (!fromText) fromText = local(Date.now()); error = ''; })}
    </div>
    {#if anotherTime}<TextField tall type="datetime-local" bind:value={fromText} aria-label="Date and time" />{/if}
    <details>
      <summary>More</summary>
      <SectionLabel label="Ends on" />
      <TextField tall type="datetime-local" bind:value={untilText} aria-label="Ends on" />
      <p class="quiet">Leave it empty if it doesn't end.</p>
    </details>
    </div>
  {:else if step === 'check'}
    {#if stale}<FormNote warning icon="alert" text={STALE} />{/if}
    {#if working}<p class="quiet" role="status">Working out what changes…</p>
    {:else if failed}
      <FormNote warning icon="alert" title="The preview didn't work" text="Nothing was changed. Try again, or go back and check the changes." />
      <Button onclick={look}>Try again</Button>
      <p class="quiet">{failed}</p>
    {:else if preview}
      <RemapPreview {preview} {words} from={draft.effective_at ?? 0} until={draft.until_at} now={openedAt} {answers} archiveSwapped={swappedToo} {passed} onanswer={answer} oncounts={counts} />
    {/if}
  {:else if step === 'export'}
    <p class="text">A full export is a copy of everything, kept outside Chorus. It's there if you ever want to look back.</p>
    {#if !exporting && sync.status !== 'live'}<p class="quiet">The export needs a connection. You can continue without it.</p>{/if}
  {:else}
    <ul class="plain strong">{#each draft.entries as e (e.id)}<li>{changeLine(e, nameOf)}</li>{/each}</ul>
    <p class="text">{spanText(draft.effective_at ?? 0, draft.until_at)}</p>
    <ul class="plain">
      {#if created.length}<li>{names(created.map(nameOf))} will be created.</li>{/if}
      {#if ticked.length}<li>{names(ticked.map(nameOf))} will be archived.</li>{/if}
      {#if moving}<li>{moving} {moving === 1 ? 'switch' : 'switches'} will move to Trash.</li>{/if}
    </ul>
    <p class="quiet">You can reverse a remap later.</p>
    {#if keeping && draft.maintainer}<RelationshipWarnings plan={planned} />{/if}
  {/if}
  {#if exporting}
    <!-- kept while the steps around it show, so coming back doesn't start another export -->
    <div class="when" hidden={step !== 'export'}>
      {#key exportTry}<ExportBundle startNow onstate={(s) => (exported = s)} />{/key}
      <p class="quiet">{exported === 'failed' ? "The export didn't finish. Nothing was changed." : 'You can go on when the export is saved.'}</p>
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  {#snippet footer()}
    {#if step === 'export'}
      <div class="stack">
        {#if exporting && exported !== 'failed'}<Button variant="primary" disabled={exported !== 'saved'} onclick={() => go('confirm')}>Next</Button>
        {:else}<Button variant="primary" disabled={sync.status !== 'live'} onclick={startExport}>{exporting ? 'Try again' : 'Save a full export first'}</Button>{/if}
        <Button onclick={() => go('confirm')}>Continue without</Button>
        <Button variant="quiet" onclick={back}>Back</Button>
      </div>
    {:else}
      <Button variant="quiet" disabled={recording} onclick={back}>{step === 'what' ? 'Cancel' : 'Back'}</Button>
      {#if step === 'what'}<Button variant="primary" grow disabled={draft.scope === 'local' && !roots.length} onclick={toWho}>Next</Button>
      {:else if step === 'who'}<Button variant="primary" grow onclick={toWhen}>Next</Button>
      {:else if step === 'pick'}<Button variant="primary" grow onclick={picked}>Next</Button>
      {:else if step === 'mode'}<Button variant="primary" grow onclick={moded}>{editing?.mode && !hasHeirs(editing.mode) ? 'Done' : 'Next'}</Button>
      {:else if step === 'heirs'}<Button variant="primary" grow onclick={done}>Done</Button>
      {:else if step === 'when'}<Button variant="primary" grow onclick={toCheck}>Preview</Button>
      {:else if step === 'check'}{#if !blocked}<Button variant="primary" grow onclick={() => { stale = false; go('export'); }}>Next</Button>{/if}
      {:else}<Button variant="primary" grow disabled={recording} onclick={record}>{recording ? 'Recording…' : 'Record remap'}</Button>{/if}
    {/if}
  {/snippet}
</Sheet>

{#if leaving}
  <ConfirmSheet danger layer={1} title="Discard this remap?" message="Nothing has been recorded." confirm="Discard" cancel="Keep editing" onconfirm={onclose} onclose={() => (leaving = false)} />
{/if}

<style>
  p { margin: 0; }
  .when { display: contents; }
  .when[hidden] { display: none; }
  .quiet, .text { padding-inline: var(--s-1); }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; overflow-wrap: anywhere; }
  .text { font-size: var(--fs-md); line-height: 21px; }
  .error { color: var(--danger); font-size: var(--fs-md); }
  .choices { display: grid; gap: var(--s-2); }
  .choices button { display: grid; gap: 2px; min-height: 52px; align-content: center; padding: 10px 14px; border: 1px solid var(--line); border-radius: var(--r-row);
    background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .choices strong { font-size: var(--fs-base); font-weight: 600; }
  .choices span { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .choices button[aria-checked='true'] { background: var(--accent-soft); border-color: var(--accent); }
  .choices button[aria-checked='true'] strong { color: var(--accent); }
  .tight button { min-height: 44px; padding-block: 6px; }
  .tight strong { font-size: var(--fs-md); font-weight: 500; }
  .plain { margin: 0; padding: 0 var(--s-1); list-style: none; display: grid; gap: 6px; font-size: var(--fs-md); line-height: 21px; overflow-wrap: anywhere; }
  .plain span { display: block; color: var(--ink-3); font-size: var(--fs-sm); }
  .strong { font-weight: 600; }
  .change { display: grid; gap: var(--s-2); padding: 12px 14px; border-radius: var(--r-md); background: var(--surface-2); }
  .change p { font-size: var(--fs-md); line-height: 21px; font-weight: 500; overflow-wrap: anywhere; }
  .change div { display: flex; gap: var(--s-2); }
  .change :global(.neutral) { background: var(--surface-3); }
  .add { display: flex; gap: var(--s-2); }
  .fresh { display: flex; align-items: center; gap: var(--s-3); min-height: 52px; padding: 6px 14px; border: 0; background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .fresh span { flex: 1; display: grid; }
  .fresh strong { font-weight: 400; font-size: var(--fs-md); }
  .fresh small { color: var(--ink-3); font-size: var(--fs-xs); }
  .fresh i { display: grid; place-items: center; width: 22px; height: 22px; border: 2px solid var(--line); border-radius: 50%; color: var(--on-accent); }
  .fresh i.on { background: var(--accent); border-color: var(--accent); }
  summary { padding: var(--s-2) var(--s-1); color: var(--ink-2); cursor: pointer; }
  details[open] { display: grid; gap: var(--s-2); }
  .stack { display: grid; gap: 6px; width: 100%; }
</style>
