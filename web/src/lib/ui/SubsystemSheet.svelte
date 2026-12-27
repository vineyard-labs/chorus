<script lang="ts">
  // "Make X a subsystem" and "Inside X" (D-092): a member linked to a subsystem group, whose members
  // are inside them. The link is the account pref `member_subsystem:<member>`; the parts are ordinary
  // group membership. Nobody can be put inside themselves, or inside someone they hold. Any number of
  // members may share one subsystem group (D-521): "Existing" lists every one, naming who has it.
  import TextField from './kit/TextField.svelte';
  import Button from './kit/Button.svelte';
  import { fuzzy, groupPath, groups, membership, type MemberRow } from '../data';
  import { sync, type Projection } from '../sync/client';
  import { candidates, groupLine, groupMembers, linkLoops, membershipOp, nameList, partsOf, subsystemOf, subsystemOwners } from '../member-directory';
  import GroupTile from './GroupTile.svelte';
  import Icon from './Icon.svelte';
  import MemberPickRow from './MemberPickRow.svelte';
  import Sheet from './Sheet.svelte';
  import FormCard from './kit/FormCard.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Lazy from './Lazy.svelte';
  import { screens } from '../lazy-screens';
  import { mayTurnSwitches } from '../subsystem-switches';

  let { projection, member, dark, onclose, layer = 0 }: { projection: Projection; member: MemberRow; dark: boolean; onclose: () => void; layer?: number } = $props();
  const account = $derived(sync.accountId);
  const name = $derived(member.display_name ?? member.name);
  const group = $derived(subsystemOf(projection, account, member.id));
  const gs = $derived(groups(projection));
  const link = (groupId: string | null) => sync.create('pref.set', sync.accountScope, null, { device: '', key: `member_subsystem:${member.id}`, value: groupId });

  const loops = $derived(linkLoops(projection, account, member.id));
  const existing = $derived(gs.filter((g) => g.kind === 'subsystem').map((g) => ({ g, owners: subsystemOwners(projection, account, g.id).filter((m) => m.id !== member.id), blocked: loops(g.id) })));
  function make() {
    const id = sync.newId();
    const inside = gs.filter((g) => g.kind === 'subsystem' && membership(projection).get(g.id)?.has(member.id));
    sync.create('group.create', sync.accountScope, id, { name, kind: 'subsystem', color: member.color, can_front: false, ...(inside.length === 1 ? { parent_id: inside[0].id } : {}) });
    link(id);
  }

  let switches = $state(mayTurnSwitches(sync));
  $effect(() => sync.subscribe(() => { switches = mayTurnSwitches(sync); }));
  let advanced = $state(false);

  let query = $state('');
  const all = $derived(group ? candidates(projection, account, group) : []);
  const shown = $derived(query.trim() ? all.filter((c) => fuzzy(query, `${c.member.name} ${c.member.display_name ?? ''}`) !== null) : all);
</script>

<Sheet title={group ? `Inside ${name}` : `Make ${name} a subsystem`} subtitle={group ? groupLine(partsOf(projection, account, member.id).length, undefined) : null} {onclose} {layer}>
  {#if !group}
    {#if existing.length}
      <SectionLabel label="Existing" />
      <FormCard>
        {#each existing as { g, owners, blocked } (g.id)}
          <button class="existing" disabled={blocked} onclick={() => link(g.id)}>
            <GroupTile group={g} size={36} />
            <span><strong>{groupPath(g, gs)}</strong><span>{blocked ? `${name} is inside someone in it` : `${groupLine(groupMembers(projection, g.id).filter((m) => m.id !== member.id).length, undefined)}${owners.length ? ` · Shared with ${nameList(owners)}` : ''}`}</span></span>
          </button>
        {/each}
      </FormCard>
    {/if}
  {:else}
    {#if all.length > 8 || query}<TextField bind:value={query} placeholder="Search members" aria-label="Search members" />{/if}
    <FormCard>
      {#each shown as c (c.member.id)}
        <MemberPickRow member={c.member} {dark} on={c.inside} disabled={c.loops} sub={c.loops ? `${name} is inside them` : null}
          onclick={() => sync.create(membershipOp(c.inside), sync.accountScope, group.id, { member_id: c.member.id })} />
      {/each}
    </FormCard>
    {#if switches}
      <details class="advanced" bind:open={advanced}>
        <summary>Advanced</summary>
        <SectionLabel label="More" />
        {#if advanced}{#key member.id}<Lazy load={screens.subsystemSwitches} {projection} {member} {layer} />{/key}{/if}
      </details>
    {/if}
    <button class="stop" onclick={() => link(null)}><Icon name="close" size={20} />Stop being a subsystem</button>
  {/if}
  {#snippet footer()}
    {#if group}<Button variant="primary" grow class="go" onclick={onclose}>Done</Button>{:else}<Button variant="primary" grow class="go" onclick={make}>New subsystem</Button>{/if}
  {/snippet}
</Sheet>

<style>
  .existing { display: flex; align-items: center; gap: var(--s-3); min-height: 56px; padding: var(--s-2) 14px; border: 0; background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .existing:disabled { cursor: default; color: var(--ink-3); }
  .existing span { display: grid; }
  .existing span span { color: var(--ink-3); font-size: var(--fs-xs); }
  summary { min-height: 44px; display: list-item; align-content: center; cursor: pointer; color: var(--accent); font-weight: 600; }
  .advanced[open] { display: grid; gap: var(--s-3); }
  .stop { display: flex; align-items: center; gap: var(--s-3); min-height: 48px; border: 0; background: none; color: var(--danger); font: inherit; cursor: pointer; padding: 0 var(--s-1); }
</style>
