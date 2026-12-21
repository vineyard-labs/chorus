<script lang="ts">
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  // One relationship's "More" (IDENTITY §5.2, §5.5; IDENTITY_STEP2 §6.4, slice R2d2b): when it is
  // active, which effects it changes for itself, what that does, and whether saving corrects it or
  // records a change from now. Nothing is written before Save, which writes one batch (relation-edit.ts).
  import { untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  // the one test of whether this device may write what needs ident4 (D-536)
  import { canWriteExclusions as mayWrite } from '../chat-exclusions';
  import { buckets, groups, relationshipTypes, spaces, storedRelationship, type MemberRow } from '../data';
  import { bodyAuthors, frontLayers, frontList } from '../front-view';
  import { previewRelation } from '../identity-device';
    import { PRIVATE, type Audience } from '../profile-audience';
  import {
    CHANGED, MOVED, changesOf, choiceOf, conditionProblem, DAY_NAMES, draftOf, effectGroups, EVERY_DAY, inForce, MAX_CLAUSES, options, proposed,
    PURPOSES, recordChange, sameRow, scopes, updateInPlace, usesTime, valueOf, writeCondition,
    type Choice, type Clause, type EffectRow, type Fields, type Hours, type Here, type StoredRow,
  } from '../relation-edit';
  import { previewWords } from '../relation-words';
  import { ownMembers } from '../remap-input';
  import { maybeRenewTimeRules } from '../schedule';
  import { authorCards, spaceTitle } from '../spaces';
  import { sync, type Projection } from '../sync/client';
  import { parseWords } from '../words';
  import AudienceChip from './AudienceChip.svelte';
  import Icon from './Icon.svelte';
  import RelationImpact from './RelationImpact.svelte';
  import Sheet from './Sheet.svelte';
  import Button from './kit/Button.svelte';
  import Chip from './kit/Chip.svelte';
  import FormCard from './kit/FormCard.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Switch from './kit/Switch.svelte';
  import TextField from './kit/TextField.svelte';

  let { projection, id, onclose }: { projection: Projection; /** the relationship */ id: string; onclose: () => void } = $props();

  const account = untrack(() => sync.accountId);
  const start: StoredRow = untrack(() => storedRelationship(projection, id))!;

  let canWrite = $state(mayWrite(sync));
  $effect(() => sync.subscribe(() => { canWrite = mayWrite(sync); }));

  // ── names ──
  const own = $derived(ownMembers(projection, account).filter((m) => !m.deleted));
  const cards = new SvelteMap<string, MemberRow>();
  const dmTitles = new SvelteMap<string, string>();
  const dms = $derived(spaces(projection).filter((s) => s.kind === 'dm').map((s) => s.id).sort().join(','));
  $effect(() => {
    // friends' names for private chats; offline, the chat's own name
    for (const dm of dms ? dms.split(',') : [])
      authorCards(dm).then((c) => {
        for (const m of c.members) cards.set(m.id, m);
        dmTitles.set(dm, spaceTitle({ id: dm, kind: 'dm', name: '' }, { accounts: c.accounts } as never, account));
      }).catch(() => {});
  });
  const names = $derived(previewWords(projection, account, cards, (dm) => dmTitles.get(dm)));
  const nameOf = (x: string) => names.names[x] ?? 'Someone';
  const words = $derived(parseWords(projection.rows.system?.[account]?.fields.terminology as Parameters<typeof parseWords>[0]));
  const type = $derived(relationshipTypes(projection).find((t) => t.id === start.fields.type_id));
  const typeName = $derived(type?.name ?? 'Relationship');
  const endIds = Array.isArray(start.fields.ends) ? (start.fields.ends as { id: string }[]).map((e) => e.id) : [start.fields.from_member_id as string, start.fields.to_id as string];
  import { andNames } from '../lineage';
  const title = $derived(andNames(endIds.map(nameOf)));
  function side(role: string, fallbackId: string) {
    const ids = Array.isArray(start.fields.ends) ? (start.fields.ends as {role:string;id:string}[]).filter(e => e.role === role).map(e => e.id) : [];
    return ids.length ? andNames(ids.map(nameOf)) : nameOf(fallbackId);
  }
  const authors = $derived.by(() => {
    const fronting = bodyAuthors(projection, account).filter(id => own.some(m => m.id === id));
    return fronting.length ? fronting : endIds.filter(id => own.some(m => m.id === id)).slice(0, 1);
  });
  const oneWay = $derived.by(() => {
    const set = projection.rows.relationship_type?.[start.fields.type_id as string]?.fields.directional;
    return set == null ? !type?.is_symmetric : !!set;
  });
  const ends = $derived(oneWay ? { from: side('from', endIds[0]), to: side('to', endIds.at(-1)!) } : null);

  // ── the draft ──
  let draft = $state(untrack(() => draftOf(start, account)));
  let fresh = $state(false);
  let share = $state(false);
  let noteText = $state('');
  let audience = $state<Audience>(PRIVATE);
  let error = $state('');

  const groupsOfEffects = $derived(effectGroups(words));
  const override = (key: string) => draft.overrides[key];
  function setOverride(key: string, value: unknown) { draft.overrides = { ...draft.overrides, [key]: value }; error = ''; }
  const inside = (key: string) => (override(key) ?? {}) as Fields;
  const scopesOn = (key: string) => (inside(key).scopes as string[] | undefined) ?? [];

  const layers = $derived(frontLayers(projection, account));
  const fronts = $derived(frontList(projection, account));
  const whoOptions = $derived([...own.filter((m) => !m.archived).map((m) => ({ id: `member:${m.id}`, name: m.display_name ?? m.name })),
    ...groups(projection).map((g) => ({ id: `group:${g.id}`, name: g.name }))]);
  function setClauses(clauses: Clause[]) { draft.condition = { clauses }; error = ''; }
  const add = (c: Clause) => setClauses([...draft.condition.clauses, c]);
  const change = (i: number, patch: Partial<Here> | Partial<Hours>) => setClauses(draft.condition.clauses.map((c, n) => (n === i ? { ...c, ...patch } as Clause : c)));
  const toggled = <T,>(list: T[], x: T) => (list.includes(x) ? list.filter((y) => y !== x) : [...list, x]);

  // ── what it does, live ──
  const plain = $derived($state.snapshot(draft) as typeof draft);
  const unfinished = $derived(conditionProblem(plain.condition));
  const changes = $derived(changesOf(start, plain, account));
  const dirty = $derived(Object.keys(changes).length > 0);
  const now = $derived.by(() => { void projection; void draft; return Date.now(); });
  const current = $derived(inForce(start, now));
  const semantic = $derived(fresh && current);
  const seen = $derived.by(() => {
    if (unfinished) return null;
    try { return { preview: previewRelation(projection, account, proposed(start, changes, semantic), names) }; }
    catch { return { failed: true as const }; }
  });
  const preview = $derived(seen && 'preview' in seen ? seen.preview! : null);
  const fits = $derived(!preview?.blocking_rows.length);

  function startNote(on: boolean) {
    share = on;
    if (on && !noteText) noteText = `${title}'s relationship changed: ${typeName}.`;
  }

  function plannedOps(at = Date.now()) {
    const w = { account, newId: () => sync.newId() };
    const note = share && authors.length ? { text: noteText, authors, audience: $state.snapshot(audience) as Audience } : null;
    return semantic ? recordChange(w, start, changes, at, note) : updateInPlace(w, start, changes);
  }
  function save() {
    if (!mayWrite(sync)) { canWrite = false; return; }
    error = unfinished ?? '';
    if (error || !dirty || !preview || !fits) return;
    if (!sameRow(start, storedRelationship(projection, id))) { error = CHANGED; return; }
    const at = Date.now();
    // the way to save was chosen against the row as it stood when the screen last looked: if it has
    // started or ended since, either way would now write something other than what was shown
    if (inForce(start, at) !== current) { error = MOVED; return; }
    try {
      // hours count in the system's own time zone: its schedule is written first when there is none
      if (usesTime(writeCondition(plain.condition, account)) && !projection.rows.system?.[account]?.fields.time_rules) maybeRenewTimeRules(sync, projection, at, true);
      // a recorded change is one unit: the old row's end, the new row and its note arrive together
      // or not at all, never split across sync batches (SYNC §6.5)
      if (semantic) sync.createUnit(plannedOps(at));
      else sync.createBatch(plannedOps(at));
      onclose();
    } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
</script>

{#snippet pick(label: string, shape: EffectRow['shape'], value: unknown, onpick: (v: unknown) => void)}
  {@const choice = choiceOf(value)}
  <label class="pick"><span>{label}</span>
    <select aria-label={label} value={choice} disabled={!canWrite} onchange={(e) => onpick(valueOf(e.currentTarget.value as Choice, shape))}>
      {#each options(typeName, shape, ends, choice) as o (o.id)}<option value={o.id} disabled={o.id === 'mixed'}>{o.label}</option>{/each}
    </select>
  </label>
{/snippet}

<Sheet {title} subtitle={typeName} {onclose}>
  {#if preview?.uncertain_warning}<p class="warn" role="status">{preview.uncertain_warning}</p>{/if}
  <FormCard><Switch label="Uncertain" disabled={!canWrite} bind:checked={() => !draft.certain, (on) => { draft.certain = !on; }} /></FormCard>

  <SectionLabel label="Only active when…" />
  {#if draft.condition.other !== undefined}
    <p class="quiet">This condition has parts that can't be changed here. It stays as it is unless you remove it.</p>
    <Button variant="quiet" type="button" disabled={!canWrite} onclick={() => setClauses([])}>Remove condition</Button>
  {:else}
    {#each draft.condition.clauses as c, i (i)}
      <div class="clause" role="group" aria-label="Condition {i + 1}">
        <div class="fields">
          {#if c.kind === 'here'}
            <label class="pick"><span>Who</span><select aria-label="Who" value={c.who} disabled={!canWrite} onchange={(e) => change(i, { who: e.currentTarget.value })}>
              <option value="" disabled>Choose someone</option>
              {#each whoOptions as o (o.id)}<option value={o.id}>{o.name}</option>{/each}
              {#if c.who && !whoOptions.some((o) => o.id === c.who)}<option value={c.who}>{nameOf(c.who.slice(c.who.indexOf(':') + 1))}</option>{/if}
            </select></label>
            <label class="pick"><span>Is in</span><select aria-label="Is in" value={c.front} disabled={!canWrite} onchange={(e) => change(i, { front: e.currentTarget.value })}>
              {#each fronts as f (f.id)}<option value={f.id}>{f.name}</option>{/each}
              {#if !fronts.some((f) => f.id === c.front)}<option value={c.front}>Removed</option>{/if}
            </select></label>
            <div class="chips" role="group" aria-label="Layers">
              <Chip label="Any layer" on={!c.layers.length} disabled={!canWrite} onclick={() => change(i, { layers: [] })} />
              {#each layers as l (l.id)}<Chip label={l.name} on={c.layers.includes(l.id)} disabled={!canWrite} onclick={() => change(i, { layers: toggled(c.layers, l.id) })} />{/each}
              {#each c.layers.filter((x) => !layers.some((l) => l.id === x)) as gone (gone)}<Chip label="Removed layer" on disabled={!canWrite} onclick={() => change(i, { layers: toggled(c.layers, gone) })} />{/each}
            </div>
          {:else}
            <div class="times">
              <label class="pick"><span>Between</span><TextField type="time" value={c.from} disabled={!canWrite} oninput={(e) => change(i, { from: e.currentTarget.value })} /></label>
              <label class="pick"><span>And</span><TextField type="time" value={c.to} disabled={!canWrite} oninput={(e) => change(i, { to: e.currentTarget.value })} /></label>
            </div>
            <div class="chips" role="group" aria-label="Days">
              {#each EVERY_DAY as d (d)}<Chip label={DAY_NAMES[d - 1]} on={c.days.includes(d)} disabled={!canWrite} onclick={() => change(i, { days: toggled(c.days, d) })} />{/each}
            </div>
            <p class="quiet">({words.system} time)</p>
          {/if}
        </div>
        <button type="button" class="out" aria-label="Remove condition {i + 1}" disabled={!canWrite} onclick={() => setClauses(draft.condition.clauses.filter((_, n) => n !== i))}><Icon name="close" size={18} /></button>
      </div>
    {:else}<p class="quiet">Always active.</p>{/each}
    {#if draft.condition.clauses.length > 1}<p class="quiet">All of these have to be true.</p>{/if}
    {#if draft.condition.clauses.length < MAX_CLAUSES}
      <div class="adds">
        <Button variant="soft" size="sm" type="button" disabled={!canWrite} onclick={() => add({ kind: 'here', who: '', front: account, layers: [] })}>Add who is here</Button>
        <Button variant="soft" size="sm" type="button" disabled={!canWrite} onclick={() => add({ kind: 'hours', from: '', to: '', days: [...EVERY_DAY] })}>Add a time</Button>
      </div>
    {/if}
  {/if}

  <SectionLabel label="Effect overrides for this relationship" />
  {#each groupsOfEffects as g (g.label)}
    <details>
      <summary>{g.label}</summary>
      <div class="effects">
        {#each g.effects as e (e.key)}
          {@render pick(e.label, e.shape, override(e.key), (v) => setOverride(e.key, v))}
          {#if choiceOf(override(e.key)) === 'own'}
            {#if e.shape === 'scopes'}
              <div class="chips" role="group" aria-label={e.label}>
                {#each scopes(words) as [s, label] (s)}<Chip {label} on={scopesOn(e.key).includes(s)} disabled={!canWrite} onclick={() => setOverride(e.key, { scopes: toggled(scopesOn(e.key), s) })} />{/each}
              </div>
              {#if scopesOn(e.key).includes('others')}<p class="quiet">Updates at your next normal reveal, never right when you switch.</p>{/if}
            {:else}
              <div class="each" role="group" aria-label={e.label}>
                {#each PURPOSES as [p, label] (p)}{@render pick(label, 'direction', inside(e.key)[p], (v) => setOverride(e.key, { ...inside(e.key), [p]: v }))}{/each}
                <p class="quiet">Never changes what friends see or when switch alerts go out.</p>
              </div>
            {/if}
          {/if}
          {#if e.key === 'see_messages' && ['forward', 'back', 'both', 'mixed'].includes(choiceOf(override(e.key)))}
            <p class="warn">Opens messages restricted to specific members. Only applies inside your {words.system}.</p>
          {/if}
        {/each}
      </div>
    </details>
  {/each}

  {#if dirty && preview && fits}<RelationshipWarnings plan={plannedOps} />{/if}
  {#if preview && fits}<RelationImpact {preview} />
  {:else if preview}<p class="warn" role="status">This relationship doesn't fit its type, so it does nothing. Change the type first.</p>
  {:else if seen}<p class="error" role="alert">Couldn't work out what this changes, so it can't be saved yet. Close this and try again.</p>{/if}

  {#if dirty && current}
    <div class="ways" role="radiogroup" aria-label="How to save">
      {#each [{ on: false, label: 'Update in place', sub: 'Fixes a mistake. History reads as the updated relationship.' },
        { on: true, label: 'Record a change from now', sub: 'Ends the current relationship now and starts a new one, keeping earlier history as it was.' }] as w (w.label)}
        <button type="button" role="radio" aria-checked={fresh === w.on} onclick={() => (fresh = w.on)}>
          <span class="text"><span>{w.label}</span><span class="quiet">{w.sub}</span></span><span class="dot" class:on={fresh === w.on} aria-hidden="true"></span>
        </button>
      {/each}
    </div>
    {#if semantic}
      <FormCard><Switch label="Share a note to Journal" disabled={!authors.length} bind:checked={() => share, startNote} /></FormCard>
      {#if share}
        <TextField multiline rows={2} bind:value={noteText} maxlength={500} aria-label="Note" />
        <AudienceChip label="Note" value={audience} own buckets={buckets(projection)} up onchange={(a) => (audience = a ?? PRIVATE)} />
      {/if}
    {/if}
  {/if}
  {#if !canWrite}<p class="quiet" role="status">This can't be changed right now. Connect to your server and try again.</p>{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}

  {#snippet footer()}
    <Button variant="quiet" onclick={onclose}>Cancel</Button>
    <Button variant="primary" grow disabled={!canWrite || !dirty || (!unfinished && !(preview && fits))} onclick={save}>Save</Button>
  {/snippet}
</Sheet>

<style>
  p { margin: 0; overflow-wrap: anywhere; }
  .quiet { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .warn { color: var(--warn); font-size: var(--fs-sm); line-height: 18px; }
  .error { color: var(--danger); font-size: var(--fs-md); }
  .clause { display: flex; align-items: flex-start; gap: var(--s-2); padding: var(--s-3); border-radius: var(--r-md); background: var(--surface-2); }
  .fields { flex: 1; min-width: 0; display: grid; gap: var(--s-2); }
  .clause select, .clause :global(.field), .clause :global(.chip:not(.on)) { background: var(--surface); }
  .pick { display: grid; gap: var(--s-1); min-width: 0; color: var(--ink-2); font-size: var(--fs-sm); }
  .pick :global(.field) { width: 100%; }
  select { box-sizing: border-box; width: 100%; min-width: 0; min-height: 44px; padding: 0 14px; border: 0; border-radius: var(--r-row); background: var(--surface-2); color: var(--ink); font: inherit; font-size: var(--fs-md); }
  .times { display: grid; grid-template-columns: 1fr 1fr; gap: var(--s-2); }
  .chips, .adds { display: flex; flex-wrap: wrap; gap: var(--s-2); }
  .out { display: grid; place-items: center; width: 44px; height: 44px; flex: none; border: 0; background: none; color: var(--ink-3); cursor: pointer; }
  summary { padding: var(--s-2) var(--s-1); color: var(--ink-2); font-size: var(--fs-md); cursor: pointer; }
  .effects, .each { display: grid; gap: var(--s-3); }
  .each { padding-left: var(--s-3); border-left: 2px solid var(--line); }
  .ways { display: grid; border-radius: var(--r-md); background: var(--surface-2); overflow: hidden; }
  .ways button { display: flex; align-items: center; gap: var(--s-3); min-height: 52px; padding: var(--s-2) 14px; border: 0; background: none; color: var(--ink); font: inherit; font-size: var(--fs-md); text-align: left; cursor: pointer; }
  .ways button + button { border-top: 1px solid var(--line); }
  .text { flex: 1; min-width: 0; display: grid; }
  .dot { box-sizing: border-box; width: 20px; height: 20px; flex: none; border: 2px solid var(--line); border-radius: 50%; }
  .dot.on { border: 6px solid var(--accent); }
</style>
