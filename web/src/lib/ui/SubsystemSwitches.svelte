<script lang="ts">
  // A subsystem's seven switches (IDENTITY §5.6). Opening this writes nothing; a press writes at once,
  // except the first one an older device of ours can't follow: that asks, with its line, before it saves.
  import { untrack } from 'svelte';
  import type { MemberRow } from '../data';
  import { PURPOSES } from '../relation-edit';
  import { decidingRelationship, flipOf, mayTurnSwitches, planFlip, purposeOn, SWITCHES, switchesOf, turnedStates, turnSwitch, type Turn } from '../subsystem-switches';
  import { sync, type Projection } from '../sync/client';
  import RelationshipSheet from './RelationshipSheet.svelte';
  import RelationshipWarnings from './RelationshipWarnings.svelte';
  import Button from './kit/Button.svelte';
  import FormCard from './kit/FormCard.svelte';
  import Switch from './kit/Switch.svelte';

  let { projection, member, layer = 0 }: { projection: Projection; member: MemberRow; layer?: number } = $props();
  const account = untrack(() => sync.accountId);
  const uid = $props.id();
  let enabled = $state(mayTurnSwitches(sync));
  $effect(() => sync.subscribe(() => { enabled = mayTurnSwitches(sync); }));

  const name = $derived(member.display_name ?? member.name);
  let asOf = $state(Date.now());
  const read = $derived.by(() => { void projection; return switchesOf(projection, account, member.id, Math.max(asOf, Date.now())); });
  const blocked = $derived(read?.blocked);
  const groupName = $derived(String(projection.rows.member_group?.[read?.group ?? '']?.fields.name ?? ''));
  const deciding = $derived(blocked && !('unlinked' in blocked) ? { id: blocked.relationship, ...decidingRelationship(projection, account, member.id, blocked.relationship, Date.now()) } : null);

  /** Presses not written yet, in order. They and their question are for `target`: another group, or none that can
   *  be turned, and they are forgotten, also when the link comes back. */
  let waiting = $state<Turn[]>([]);
  const target = $derived(read && !blocked ? read.group : null);
  let ready = $state(false);
  let agreed = $state(false);
  let error = $state('');
  let opened = $state<{ id: string; name: string } | null>(null);
  const states = $derived(read && turnedStates(read.states, waiting));

  function forget() { waiting = []; ready = false; error = ''; }
  $effect.pre(() => {
    void target;
    untrack(() => { forget(); agreed = false; });
  });

  function press(turn: Turn) {
    if (!read || blocked || !enabled) return;
    error = '';
    if (!waiting.length) ready = false;
    const next = [...waiting, turn];
    // pressed back again before anything was written
    waiting = JSON.stringify(turnedStates(read.states, next)) === JSON.stringify(read.states) ? [] : next;
    if (agreed) write();
  }
  function write() {
    while (waiting.length && target) {
      try {
        if (!turnSwitch(sync, account, member.id, target, waiting[0])) { waiting = []; asOf = Date.now(); return; }
      } catch (e) { error = e instanceof Error ? e.message : String(e); ready = true; return; }
      agreed = true;
      waiting = waiting.slice(1);
    }
  }
  function plan() {
    if (!read || !waiting.length) return [];
    const p = planFlip(projection, account, member.id, flipOf(read.states, waiting[0]), Date.now(), () => sync.newId());
    return p && 'ops' in p ? p.ops : [];
  }
</script>

{#if enabled && read && states}
  {#if deciding}
    <p id="{uid}-why" role="status">{name}'s relationship with {deciding.name} decides this. Remove it to use these switches.</p>
    {#if deciding.opens}<Button variant="soft" type="button" onclick={() => (opened = { id: deciding.id, name: deciding.name })}>Open relationship</Button>{/if}
  {:else if blocked}
    <p id="{uid}-why" role="status">{name} isn't linked to {groupName} right now. Choose the subsystem again to use these switches.</p>
  {/if}
  <FormCard>
    {#each SWITCHES as s (s.id)}
      {@const label = s.label.replace('{member}', name)}
      {#if s.id === 'present'}
        <div role="group" aria-labelledby="{uid}-present">
          <p class="of" id="{uid}-present">{label}</p>
          {#each PURPOSES as [purpose, words] (purpose)}
            <Switch label={words} disabled={!!blocked} bind:checked={() => purposeOn(states, purpose), (on) => press({ switch: 'present', purpose, on })} />
          {/each}
        </div>
      {:else}
        {@const id = s.id}
        <Switch {label} disabled={!!blocked} bind:checked={() => states[id], (on) => press({ switch: id, on })} />
      {/if}
    {/each}
  </FormCard>
  {#if waiting.length}
    {#if !agreed}<RelationshipWarnings {plan} onready={(lines) => { if (lines.length) ready = true; else write(); }} />{/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="ask">
      <Button variant="quiet" type="button" onclick={forget}>Cancel</Button>
      <Button variant="primary" grow type="button" disabled={!ready} onclick={write}>Save</Button>
    </div>
  {/if}
{/if}
{#if opened}<RelationshipSheet {projection} id={opened.id} title={opened.name} layer={layer + 1} onclose={() => (opened = null)} />{/if}

<style>
  p { margin: 0; color: var(--ink-2); font-size: var(--fs-sm); overflow-wrap: anywhere; }
  .of { padding: var(--s-3) 14px 0; color: var(--ink); font-size: var(--fs-md); line-height: 20px; }
  .error { color: var(--danger); }
  .ask { display: flex; gap: var(--s-2); }
</style>
