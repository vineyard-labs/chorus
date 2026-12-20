<script lang="ts">
  import Pill from './kit/Pill.svelte';
  import Button from './kit/Button.svelte';
  import FormCard from './kit/FormCard.svelte';
  import Switch from './kit/Switch.svelte';
  import TextField from './kit/TextField.svelte';
  import { buckets, members, relationshipTypes, relationships } from '../data';
  import AudienceChip from './AudienceChip.svelte';
  import { audienceOf, type Audience } from '../profile-audience';
  import { apiFetch } from '../http';
  import { apiBase } from '../sync/device';
  import { sync, type Projection } from '../sync/client';
  import Sheet from './Sheet.svelte';
  import Icon from './Icon.svelte';
  import EmptyState from './kit/EmptyState.svelte';
  import UnderlineTabs from './kit/UnderlineTabs.svelte';
  import { openMemberDm } from '../member-dm';
  import { core } from '../core';
  import { dualsOf, endName, type Dual, type Past, type With } from '../duals';
  import { andNames, dateText } from '../lineage';
  import { screens } from '../lazy-screens';
  import Lazy from './Lazy.svelte';
  import MenuRow from './kit/MenuRow.svelte';
  import MenuSheet from './kit/MenuSheet.svelte';

  let { projection, id, own, dark = false }: { projection: Projection; id: string; own: boolean; dark?: boolean } = $props();
  const people = $derived(members(projection).filter((m) => !m.deleted));
  let remote = $state<{id: string; account_id: string; name: string; display_name?: string}[]>([]);
  let targetError = $state('');
  async function loadTargets() {
    remote = []; targetError = '';
    try {
      const r = await apiFetch(`${apiBase()}/relationship-targets`, { headers: { authorization: `Bearer ${sync.device?.session ?? ''}` } });
      if (!r.ok) throw new Error('Connect to load shared profiles.');
      remote = (await r.json()).items;
    } catch (e) { targetError = e instanceof Error ? e.message : String(e); }
  }
  $effect(() => { if (own) void loadTargets(); });
  const candidates = $derived([...people.filter((m) => !m.archived).map((m) => ({ id: m.id, name: m.display_name ?? m.name })),
    ...remote.filter((m) => !people.some((p) => p.id === m.id)).map((m) => ({ id: m.id, name: m.display_name ?? m.name }))]);
  const byId = $derived(new Map(candidates.map((m) => [m.id, m.name])));
  const sharing = $derived(buckets(projection));
  // a dual is made in its own sheet (IDENTITY §5.4.1), never as a plain pair
  const dualType = $derived(own ? core.dualTemplate(sync.accountId).id : '');
  const types = $derived(relationshipTypes(projection).filter((t) => t.id !== dualType));
  const all = $derived(relationships(projection));
  const every = $derived(all.filter((r) => r.from_member_id === id || (r.to_kind === 'member' && r.to_id === id)));
  // one that ended stays as the record, folded with the ended duals (IDENTITY §5.5)
  const over = (r: (typeof every)[number]) => r.until_at !== null && r.until_at <= Date.now();
  const links = $derived(every.filter((r) => !over(r)));
  const gone = $derived(every.filter(over).sort((a, b) => b.until_at! - a.until_at!));
  const typeById = $derived(new Map(types.map((t) => [t.id, t])));

  let tab = $state<'inside' | 'friends'>('inside');
  let adding = $state(false);
  let typesOpen = $state(false);
  let editLink = $state('');
  let moreLink = $state('');
  /** Effects act between our own members only, so only those have "More" (IDENTITY §5.2). */
  const hasMore = (r: (typeof links)[number]) => r.to_kind === 'member' && ownIds.has(r.from_member_id) && ownIds.has(r.to_id ?? '');
  const ownIds = $derived(new Set(people.map((m) => m.id)));
  const otherId = (r: (typeof links)[number]) => (r.from_member_id === id ? (r.to_kind === 'member' ? r.to_id ?? '' : '') : r.from_member_id);
  const isInside = (r: (typeof links)[number]) => { const o = otherId(r); return !!o && ownIds.has(o); };
  const inside = $derived(links.filter(isInside));
  const outside = $derived(links.filter((r) => !isInside(r)));
  const viewHref = (r: (typeof links)[number]) => { const m = remote.find((x) => x.id === otherId(r)); return m ? '#/people/' + encodeURIComponent(m.account_id) + '/' + encodeURIComponent(m.id) : null; };
  // duals: one line each, naming the others, with since when each has been their alternate
  const duals = $derived(own ? dualsOf(projection) : null);
  const mine = $derived((duals?.of(id) ?? []).map((d) => ({ d, who: duals!.with(d, id) })));
  const ended = $derived(duals?.past(id) ?? []);
  const known = $derived(new Map(people.map((m) => [m.id, m.display_name ?? m.name])));
  const nameOf = (m: string) => known.get(m) ?? 'Someone';
  const whoText = (who: With[]) => andNames(who.map((w) => endName(w.end, nameOf)));
  /** One date when they all agree, else a line each ("San Tiago, since 1 Dec 2026"). */
  const oneDate = (who: With[]) => who.every((w) => w.since === who[0].since);
  const sinceText = (since: number | null) => (since === null ? '' : `since ${dateText(since)}`);
  const spanText = (since: number | null, until: number) => (since === null ? `until ${dateText(until)}` : `${dateText(since)} to ${dateText(until)}`);
  const resting = (who: With[]) => who.filter((w) => !w.end.now.length && known.has(w.end.id)).map((w) => nameOf(w.end.id));
  const readsAsMe = (who: With[]) => who.filter((w) => w.end.twin);
  let menu = $state(false);
  let dualOpen = $state<{ dual: Dual | null } | null>(null);
  let past = $state<Past | null>(null);
  let typeName = $state('');
  let inverseName = $state('');
  let symmetric = $state(false);
  let selectedType = $state('');
  let targetKind = $state<'member' | 'external'>('member');
  let targetMember = $state('');
  let targetLabel = $state('');
  let note = $state('');
  let error = $state('');
  let audience = $state<Audience>({ mode: 'private' });

  function createType(e: SubmitEvent) {
    e.preventDefault();
    const name = typeName.trim();
    if (!own || !name) return;
    sync.create('reltype.set', sync.accountScope, sync.newId(), {
      name, inverse_name: symmetric ? name : inverseName.trim() || null, is_symmetric: symmetric,
    });
    typeName = inverseName = '';
    symmetric = false;
  }

  function createLink(e: SubmitEvent) {
    e.preventDefault();
    const type = selectedType || types[0]?.id;
    const to = targetKind === 'member' ? targetMember || people.find((m) => m.id !== id)?.id : targetLabel.trim();
    if (!own || !type || !to || (targetKind === 'member' && to === id)) return;
    error = '';
    try {
      sync.create('relationship.set', sync.accountScope, sync.newId(), {
        from_member_id: id, to_kind: targetKind, to_id: targetKind === 'member' ? to : null,
        to_label: targetKind === 'external' ? to : null, type_id: type, note: note.trim() || null,
        visibility: audience,
      });
      targetLabel = note = '';
    } catch (cause) { error = cause instanceof Error ? cause.message : String(cause); }
  }

  const relatedName = (r: (typeof links)[number]) => r.from_member_id === id
    ? r.to_kind === 'member' ? byId.get(r.to_id ?? '') ?? 'Member' : r.to_label ?? r.to_id ?? 'Someone'
    : byId.get(r.from_member_id) ?? 'Member';
  const relatedType = (r: (typeof links)[number]) => {
    const type = typeById.get(r.type_id);
    return r.from_member_id === id || type?.is_symmetric ? type?.name ?? 'Relationship' : type?.inverse_name ?? `${type?.name ?? 'Relationship'} (incoming)`;
  };
</script>

<section class="relations" aria-label="Relationships">
  <UnderlineTabs label="Relationships" bind:value={tab} tabs={[{ id: 'inside', label: 'Inside', count: inside.length + mine.length }, { id: 'friends', label: 'Friends', count: outside.length }]} />
  <ul>
    {#if tab === 'inside'}{#each mine as { d, who } (d.rows[0].id)}
      <li class="link">
        <span class="who"><strong>{whoText(who)}</strong><Pill tone="accent">Dual</Pill>
          {#if oneDate(who)}{#if who[0]?.since != null}<small>{sinceText(who[0].since)}</small>{/if}
          {:else}{#each who as w (w.end.id)}<small>{endName(w.end, nameOf)}{w.since === null ? '' : `, ${sinceText(w.since)}`}</small>{/each}{/if}
          {#each readsAsMe(who) as w (w.end.id)}<small>{nameOf(w.end.id)} reads as {nameOf(id)} now</small>{/each}
          {#if resting(who).length}<small>{andNames(resting(who))} {resting(who).length === 1 ? 'is' : 'are'} archived</small>{/if}</span>
        <button type="button" class="more" aria-label="Edit the dual with {whoText(who)}" onclick={() => (dualOpen = { dual: d })}><Icon name="more" size={18} /></button>
      </li>
    {/each}{/if}
    {#each tab === 'inside' ? inside : outside as link (link.id)}
      {@const other = otherId(link)}
      <li class="link">
        <span class="who"><strong>{relatedName(link)}</strong><Pill tone="accent">{relatedType(link)}</Pill>{#if !link.certain}<small>Uncertain</small>{/if}{#if link.note}<small>{link.note}</small>{/if}</span>
        {#if tab === 'inside' && other && own}<button type="button" class="act" onclick={() => openMemberDm(projection, id, other)}>Message</button>
        {:else if tab === 'friends' && viewHref(link)}<a class="act" href={viewHref(link)}>View</a>{/if}
        {#if own}<button type="button" class="more" aria-label="Edit {relatedName(link)}" onclick={() => (editLink = link.id)}><Icon name="more" size={18} /></button>{/if}
      </li>
    {:else}{#if tab !== 'inside' || !mine.length}<EmptyState icon="members" label="No relationships yet" action={own ? 'Add relationship' : undefined} onaction={() => (menu = true)} />{/if}{/each}
  </ul>
  {#if tab === 'inside' && (ended.length || gone.length)}
    <details>
      <summary>Ended</summary>
      <ul>{#each ended as p (p.dual?.rows[0].id ?? `${p.until}:${p.who.map((w) => w.end.id).join()}`)}
        <li class="link">
          <span class="who"><strong>{whoText(p.who)}</strong><Pill>Dual</Pill>
            {#if oneDate(p.who)}<small>{spanText(p.who[0].since, p.until)}</small>
            {:else}{#each p.who as w (w.end.id)}<small>{endName(w.end, nameOf)}, {spanText(w.since, p.until)}</small>{/each}{/if}</span>
          {#if p.dual && !p.wentOn}<button type="button" class="more" aria-label="Edit the ended dual with {whoText(p.who)}" onclick={() => (past = p)}><Icon name="more" size={18} /></button>{/if}
        </li>
      {/each}{#each gone as link (link.id)}
        <li class="link"><span class="who"><strong>{relatedName(link)}</strong><Pill>{relatedType(link)}</Pill><small>{spanText(link.since_at, link.until_at!)}</small></span></li>
      {/each}</ul>
    </details>
  {/if}
  {#if own && (links.length || mine.length)}<button type="button" class="add" aria-haspopup="menu" onclick={() => (menu = true)}><Icon name="plus" size={20} />Add relationship</button>{/if}
</section>

{#snippet typeForm()}
  <form class="editor" onsubmit={createType}>
    <TextField bind:value={typeName} required maxlength={60} placeholder="New type, e.g. Friend" aria-label="New type" />
    <FormCard><Switch label="Same in both directions" bind:checked={symmetric} /></FormCard>
    {#if !symmetric}<TextField bind:value={inverseName} maxlength={60} placeholder="Reverse name, e.g. Friend of" aria-label="Reverse name" />{/if}
    <Button variant="primary" block class="primary">Add type</Button>
  </form>
{/snippet}

{#if menu}
  <MenuSheet title="Add" onclose={() => (menu = false)}>
    <MenuRow icon="swap" label="Dual" sub="Alternates of each other: one shows at a time" onclick={() => { menu = false; dualOpen = { dual: mine[0]?.d ?? null }; }} />
    <MenuRow icon="members" label="Relationship" sub="Someone here, a friend, or someone outside Chorus" onclick={() => { menu = false; adding = true; }} />
  </MenuSheet>
{/if}
{#if dualOpen}<Lazy load={screens.dual} {projection} {id} dual={dualOpen.dual} {dark} onclose={() => (dualOpen = null)} />{/if}
{#if past}<Lazy load={screens.dualEnded} {projection} {past} title="Dual with {whoText(past.who)}" name={nameOf} onclose={() => (past = null)} />{/if}
{#if adding}
  <Sheet title="Add relationship" onclose={() => (adding = false)}>
    {#if types.length}
      <form class="editor" onsubmit={(e) => { createLink(e); adding = false; }}>
        <label>Type <select bind:value={selectedType} required><option value="" disabled>Choose a type</option>{#each types as type (type.id)}<option value={type.id}>{type.name}</option>{/each}</select></label>
        <label>With <select bind:value={targetKind}><option value="member">Someone on Chorus</option><option value="external">Someone outside Chorus</option></select></label>
        {#if targetKind === 'member'}<label>Profile <select bind:value={targetMember} required><option value="" disabled>Choose a profile</option>{#each candidates.filter((m) => m.id !== id) as person (person.id)}<option value={person.id}>{person.name}</option>{/each}</select></label>
        {#if targetError}<p role="status">{targetError}</p><button type="button" onclick={loadTargets}>Refresh shared profiles</button>{/if}
        {:else}<label>Name <input bind:value={targetLabel} required maxlength="100" /></label>{/if}
        <label>Note <input bind:value={note} maxlength="300" /></label>
        <AudienceChip label="New relationship" value={audience} own buckets={sharing} onchange={(a) => (audience = a ?? { mode: 'private' })} />
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <Button variant="primary" block class="primary" disabled={!(selectedType || types.length === 1)}>Add relationship</Button>
        <Button variant="quiet" block type="button" onclick={() => { adding = false; typesOpen = true; }}>Types</Button>
      </form>
    {:else}
      {@render typeForm()}
    {/if}
  </Sheet>
{/if}
{#if typesOpen}
  <Sheet title="Types" onclose={() => (typesOpen = false)}>
    {@render typeForm()}
    {#each types as type (type.id)}<div class="type">{type.name}{#if !type.is_symmetric && type.inverse_name} / {type.inverse_name}{/if}
      <button type="button" disabled={all.some((l) => l.type_id === type.id)} onclick={() => sync.create('reltype.delete', sync.accountScope, type.id, {})}>Delete</button></div>{/each}
  </Sheet>
{/if}
{#if editLink}
  {@const link = links.find((l) => l.id === editLink)}
  {#if link}
    <Sheet title={relatedName(link)} onclose={() => (editLink = '')}>
      <AudienceChip label="Relationship" value={audienceOf(link.visibility)} own buckets={sharing} onchange={(a) => sync.create('relationship.set', sync.accountScope, link.id, { visibility: a ?? { mode: 'private' } })} />
      {#if hasMore(link)}<Button variant="quiet" block type="button" onclick={() => { moreLink = link.id; editLink = ''; }}>More</Button>{/if}
      <Button variant="danger-soft" type="button" class="danger" onclick={() => { sync.create('relationship.delete', sync.accountScope, link.id, {}); editLink = ''; }}>Remove</Button>
    </Sheet>
  {/if}
{/if}
{#if moreLink}<Lazy load={screens.relationMore} {projection} id={moreLink} onclose={() => (moreLink = '')} />{/if}

<style>
  .who { flex: 1; min-width: 0; display: grid; gap: 2px; }
  .act { padding: 6px 14px; border: 1px solid var(--line); border-radius: var(--r-full); color: var(--ink); text-decoration: none; background: none; font: inherit; font-weight: 600; font-size: var(--fs-sm); }
  .more { display: grid; place-items: center; width: 36px; height: 36px; padding: 0; border: 0; background: none; color: var(--ink-3); border-radius: 50%; }
  .add { display: flex; align-items: center; gap: var(--s-2); padding: var(--s-3); color: var(--accent); cursor: pointer; font: inherit; border: 1px dashed var(--line); border-radius: var(--r-row); background: none; justify-self: stretch; justify-content: center; }
  summary { padding: var(--s-2) 0; color: var(--ink-2); font-size: var(--fs-sm); font-weight: 600; cursor: pointer; }
  .type { display: flex; justify-content: space-between; align-items: center; padding: var(--s-1) 0; }
  .relations, .editor { display: grid; gap: var(--s-3); }
  .relations ul { list-style: none; display: grid; gap: var(--s-2); margin: 0; padding: 0; }
  .link { padding: var(--s-3); border: 1px solid var(--line); border-radius: var(--r-md); background: var(--surface); }
  .link { display: flex; justify-content: space-between; gap: var(--s-2); }
  .who :global(.pill) { justify-self: start; }
  .link small { color: var(--ink-3); }
  label { display: grid; gap: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); }
  input, select { box-sizing: border-box; width: 100%; min-width: 0; padding: var(--s-3) 14px; border: 0; border-radius: var(--r-row); background: var(--surface-2); color: var(--ink); font: inherit; font-size: var(--fs-md); }
  .type button { color: var(--accent); cursor: pointer; }
  .error { color: var(--danger); }
</style>
