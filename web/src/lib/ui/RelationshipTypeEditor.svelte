<script lang="ts">
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  import { untrack } from 'svelte';
  // New / Edit relationship type (IDENTITY_STEP2 §6.1–§6.3; D-534, D-535, D-540). Basic is a
  // name-only type: name, Same both ways or an inverse name, colour and icon. "Effects and rules"
  // (shape, effects, priority and core's preview) is there only when opened from Advanced. A change
  // that alters how a type in use works is reviewed first (TypeChangeReview), and any v2 change
  // waits for the server to acknowledge ident4 (D-536). Form state and its rules: lib/type-editor.ts.
  import Button from './kit/Button.svelte';
  import Chip from './kit/Chip.svelte';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Segmented from './kit/Segmented.svelte';
  import Swatches from './kit/Swatches.svelte';
  import Switch from './kit/Switch.svelte';
  import TextField from './kit/TextField.svelte';
  import ValueRow from './kit/ValueRow.svelte';
  import Sheet from './Sheet.svelte';
  import TypeChangeReview from './TypeChangeReview.svelte';
  import { core, type RelationTemplate, type TypePreview } from '../core';
  import { sync, type Projection } from '../sync/client';
  import {
    ADVANCED, BUILT_IN_NOTE, cardFor, CHAINS_HELP, confirmApply, deleteBlock, dirOfRow, dirOptions, directionalOf, EFFECT_GROUPS, effectsSummary,
    EXCLUSIVE_HELP, formOf, hasScope, helpWords, INVERSE_PLACEHOLDER, isBuiltIn, KIND_LABELS, NAME_PLACEHOLDER, newForm,
    OTHERS_HELP, othersOn, planSave, resume, PRIORITY_HELP, purposeDir, PURPOSES, RECIPROCAL_HELP, rowOn, SAME_HELP, SAME_LABEL,
    SCOPES, SEE_MESSAGES_WARNING, seeMessagesOn, starters, SUBTITLE_NEW, TITLE_EDIT, TITLE_NEW, toggleKind,
    toggleScope, withBool, withDir, withDirectional, withPurpose, withSame, type Exclusive, type SavePlan, type StarterKey, type TypeForm, type TypeOp,
  } from '../type-editor';

  let { projection, typeId = null, template: starter = null, advanced = false, open = false, layer = 0, onclose }: {
    projection: Projection;
    /** null: a new custom type */
    typeId?: string | null;
    /** a starter template, written as shipped the first time it is saved */
    template?: StarterKey | null;
    /** opened from Members › Advanced › Relationships: "Effects and rules" is offered */
    advanced?: boolean;
    /** "Effects and rules" starts open */
    open?: boolean;
    layer?: number;
    onclose: () => void;
  } = $props();

  const account = $derived(sync.accountId);
  // what the sheet opened on: a type, a starter template, or a new id, fixed while it is open
  const id = untrack(() => typeId) ?? sync.newId();
  const template: RelationTemplate | null = untrack(() => (starter ? core.relationTemplates(sync.accountId)[starter] : null));
  // the type as the sheet opened on it: Save writes only what was edited since, over the type as it is then
  let opened = $state<TypeForm>(untrack(() => formOf(projection, id) ?? (starter ? starters(projection, sync.accountId).find((x) => x.key === starter)!.form : newForm())));
  let form = $state<TypeForm>(structuredClone($state.snapshot(untrack(() => opened))));
  /** plain copies for the planner (state proxies don't clone) */
  const plain = () => ({ o: $state.snapshot(opened) as TypeForm, f: $state.snapshot(form) as TypeForm });
  let expanded = $state(untrack(() => open));
  let conflict = $state<string | null>(null);
  let review = $state<TypePreview | null>(null);
  const exists = $derived(!!formOf(projection, id));
  const blocked = $derived(exists ? deleteBlock(projection, account, id) : null);
  const builtIn = $derived(isBuiltIn(account, id));
  const canWrite = $derived(sync.mayWriteCapability?.('ident4') === true);
  const directional = $derived(directionalOf(form));
  const words = $derived(helpWords(form));
  // the card of §6.3 for a type no relationship uses yet, live as the form changes
  const card = $derived(advanced && expanded ? cardFor(projection, account, id, $state.snapshot(opened) as TypeForm, $state.snapshot(form) as TypeForm, template) : null);
  const exclusiveOptions = $derived<{ id: Exclusive; label: string }[]>([
    { id: 'off', label: 'Off' }, { id: 'all', label: 'Every end' },
    ...(directional ? [{ id: 'from' as const, label: 'From end only' }, { id: 'to' as const, label: 'To end only' }] : []),
  ]);
  const roles = $derived<{ id: 'from' | 'to' | 'peer'; label: string }[]>(directional ? [{ id: 'from', label: 'From' }, { id: 'to', label: 'To' }] : [{ id: 'peer', label: 'Allowed ends' }]);

  function write(ops: TypeOp[]) {
    sync.createBatch(ops.map((o) => ({ ...o, id: sync.newId() })));
    onclose();
  }
  /** Both Save and Apply plan against the projection as it is at that moment (lib/type-editor.ts). */
  function act(plan: SavePlan) {
    conflict = null;
    if (plan.kind === 'none') { if (form.name.trim()) onclose(); return; }
    if (plan.kind === 'refused') { review = null; return; }
    if (plan.kind === 'changed') {
      review = null;
      conflict = plan.message;
      // hidden fields clashed: no retry from Basic; Advanced (Members › Advanced › Relationships) shows them
      if (plan.hidden) return;
      // otherwise start again from the type as it is now, keeping only what the owner edited
      const { o, f } = plain();
      ({ opened, form } = resume(projection, id, template, o, f));
      return;
    }
    if (plan.kind === 'blocked') { review = null; conflict = plan.message; return; }
    if (plan.kind === 'review') { review = plan.preview; return; }
    review = null;
    write(plan.ops);
  }
  function plannedOps() {
    const { o, f } = plain();
    const plan = planSave(projection, account, id, o, f, template, canWrite, advanced);
    return plan.kind === 'write' || plan.kind === 'review' ? plan.ops.map((op) => ({ ...op, id: sync.newId() })) : [];
  }
  function save(e?: SubmitEvent) {
    e?.preventDefault();
    const { o, f } = plain();
    act(planSave(projection, account, id, o, f, template, canWrite, advanced));
  }
  function apply() {
    const { o, f } = plain();
    if (review) act(confirmApply(projection, account, id, o, f, template, canWrite, $state.snapshot(review) as TypePreview, advanced));
  }
  function remove() {
    if (blocked) return;
    sync.create('reltype.delete', sync.accountScope, id, {});
    onclose();
  }
</script>

<Sheet title={exists ? TITLE_EDIT : TITLE_NEW} subtitle={exists || template ? null : SUBTITLE_NEW} {layer} {onclose}>
  <form class="editor" onsubmit={save}>
    {#if builtIn}<FormNote quiet text={BUILT_IN_NOTE} />{/if}
    <label>Name <TextField bind:value={form.name} required maxlength={60} placeholder={NAME_PLACEHOLDER} /></label>
    <FormCard><Switch label={SAME_LABEL} sub={form.same ? null : SAME_HELP} checked={form.same} onchange={(on) => { const { o, f } = plain(); form = withSame(f, on, advanced ? undefined : o); }} /></FormCard>
    {#if !form.same}<label>Inverse name <TextField bind:value={form.inverse} maxlength={60} placeholder={INVERSE_PLACEHOLDER} /></label>{/if}
    <div class="field"><span>Colour</span><Swatches value={form.color} onpick={(c) => (form.color = c)} custom /></div>
    <label>Icon <TextField bind:value={form.icon} maxlength={16} /></label>

    {#if advanced}
      <ValueRow label={ADVANCED} sub={effectsSummary(form)} onclick={() => (expanded = !expanded)} />
      {#if expanded}
        <fieldset class="rules" disabled={!canWrite}>
          <SectionLabel label="Shape" />
          <div class="field"><span>Who it connects</span>
            <Segmented label="Who it connects" value={form.arity} options={[{ id: 'pair', label: 'Pair (two ends)' }, { id: 'group', label: 'Group (two or more)' }]} onchange={(v) => (form.arity = v)} /></div>
          <div class="field"><span>Direction</span>
            <Segmented label="Direction" value={directional ? 'one' : 'same'}
              options={form.same ? [{ id: 'same', label: 'Same both ways' }] : [{ id: 'same', label: 'Same both ways' }, { id: 'one', label: 'One way (from → to)' }]}
              onchange={(v) => (form = withDirectional(form, v === 'one'))} /></div>
          {#each roles as role (role.id)}
            <div class="field"><span>{role.id === 'peer' ? role.label : `Allowed ends · ${role.label}`}</span>
              <div class="chips">{#each KIND_LABELS as k (k.id)}<Chip label={k.label} on={form.ends[role.id].includes(k.id)} onclick={() => (form = toggleKind(form, role.id, k.id))} />{/each}</div></div>
          {/each}
          <FormCard>
            <Switch label="Applies along chains" sub={CHAINS_HELP} checked={form.transitive} onchange={(on) => (form.transitive = on)} />
            {#if directional}<Switch label="Both sides must list each other" sub={RECIPROCAL_HELP} checked={form.reciprocal} onchange={(on) => (form.reciprocal = on)} />{/if}
          </FormCard>
          <div class="field"><span>One per member</span>
            <Segmented label="One per member" value={form.exclusive} options={exclusiveOptions} onchange={(v) => (form.exclusive = v)} />
            <small>{EXCLUSIVE_HELP}</small></div>

          <SectionLabel label="Effects" />
          {#each EFFECT_GROUPS as group (group.title)}
            <h3>{group.title}</h3>
            {#each group.rows as r (r.key)}
              <div class="field effect">
                {#if r.kind === 'bool'}
                  <FormCard><Switch label={r.label} sub={r.help(words)} checked={rowOn(form, r)} onchange={(on) => (form = withBool(form, on))} /></FormCard>
                {:else}
                  <span>{r.label}</span>
                  {#if r.kind === 'dir'}
                    <Segmented label={r.label} value={dirOfRow(form, r)} options={dirOptions(form)} onchange={(d) => (form = withDir(form, r, d))} />
                    <small>{r.help(words)}</small>
                  {:else if r.kind === 'present'}
                    {#each PURPOSES as x (x.id)}
                      <div class="field purpose"><span>{x.label}</span>
                        <Segmented label={x.label} value={purposeDir(form, x.id)} options={dirOptions(form)} onchange={(d) => (form = withPurpose(form, x.id, d))} /></div>
                    {/each}
                    <small>{r.help(words)}</small>
                  {:else}
                    <div class="chips">{#each SCOPES as x (x.id)}<Chip label={x.label} on={hasScope(form, x.id)} onclick={() => (form = toggleScope(form, x.id))} />{/each}</div>
                    {#if othersOn(form)}<small>{OTHERS_HELP}</small>{/if}
                  {/if}
                  {#if r.key === 'see_messages' && seeMessagesOn(form)}<FormNote warning icon="alert" text={SEE_MESSAGES_WARNING} />{/if}
                {/if}
              </div>
            {/each}
          {/each}

          <SectionLabel label="Priority" />
          <label>Priority <TextField type="number" min={-1000} max={1000} step={1} value={form.priority} oninput={(e) => (form.priority = Number((e.currentTarget as HTMLInputElement).value) || 0)} /></label>
          <small>{PRIORITY_HELP}</small>
        </fieldset>
        {#if card}
          <section class="card" aria-label={card.title}>
            <strong>{card.title}</strong>
            {#each card.sentences as line (line)}<p>{line}</p>{/each}
            <small>{card.footer}</small>
          </section>
        {/if}
      {/if}
    {/if}
    {#if !review && advanced}<RelationshipWarnings plan={plannedOps} />{/if}
    {#if conflict}<p class="error" role="alert">{conflict}</p>{/if}
    {#if exists && !builtIn}
      <Button variant="danger-soft" type="button" disabled={!!blocked} onclick={remove}>Delete</Button>
      {#if blocked}<small>{blocked}</small>{/if}
    {/if}
  </form>
  {#snippet footer()}
    <Button variant="quiet" onclick={onclose}>Cancel</Button>
    <Button variant="primary" grow disabled={!form.name.trim()} onclick={() => save()}>{exists ? 'Save' : 'Create type'}</Button>
  {/snippet}
</Sheet>
{#if review}
  <TypeChangeReview plan={plannedOps} preview={review} onback={() => (review = null)} onapply={apply} />
{/if}

<style>
  .editor { display: grid; gap: var(--s-3); }
  label, .field { display: grid; gap: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); }
  .rules { display: grid; gap: var(--s-3); margin: 0; padding: 0; border: 0; min-width: 0; }
  .rules:disabled { opacity: 0.65; }
  .chips { display: flex; flex-wrap: wrap; gap: var(--s-1); }
  h3 { margin: var(--s-2) 0 0; color: var(--ink-2); font-size: var(--fs-sm); font-weight: 600; }
  small { color: var(--ink-3); font-size: var(--fs-sm); }
  .card { display: grid; gap: var(--s-1); padding: var(--s-3); border: 1px solid var(--line); border-radius: var(--r-md); background: var(--surface); }
  .card p { margin: 0; color: var(--ink); }
  .error { color: var(--danger); margin: 0; }
</style>
