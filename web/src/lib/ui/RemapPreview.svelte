<script lang="ts">
  // "Check it over" (IDENTITY §4.6, §4.11; slice I3b): what a remap would change, before anything is
  // written, and the questions only the preview can ask. Core worked it all out; every answer goes
  // back through `onanswer`, and the sheet previews again.
  import type { Answers } from '../remap';
  import type { Preview } from '../remap-input';
  import { archives, changeLines, countLine, endLines, frontLine, groupOffers, joins, leaves, missing, nobodyLeft, notes, pastChoices, refusal, rest, swapLine, type Words } from '../remap-preview';
  import { isOneToOnePreview, SHARE_COPY } from '../remap-share';
  import { names } from '../remap';
  import FormCard from './kit/FormCard.svelte';
  import FormNote from './kit/FormNote.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';
  import Segmented from './kit/Segmented.svelte';
  import Switch from './kit/Switch.svelte';

  let { preview, words, from, until, now, answers, archiveSwapped, passed = [], onanswer, oncounts }: {
    preview: Preview; words: Words; from: number; until: number | null; now: number; answers: Answers; archiveSwapped: boolean;
    passed?: { handle: string; from: string; to: string }[];
    onanswer: (patch: Partial<Answers> & { swapped?: boolean }) => void; oncounts: (heir: string, merged: boolean) => void;
  } = $props();

  const refused = $derived(refusal(preview, words));
  const gains = $derived(joins(preview, words));
  const losses = $derived(leaves(preview, words));
  const gone = $derived(nobodyLeft(preview, words));
  const ticks = $derived(archives(preview, words));
  const swap = $derived(swapLine(preview, words));
  const past = $derived(pastChoices(preview, from, words));
  const created = $derived(preview.members.flatMap((m) => m.create));
  const left = $derived(missing(preview.conflicts));
  const info = $derived([...(frontLine(preview, words) ? [frontLine(preview, words)!] : []), ...notes(preview.conflicts, from, until, words)]);
  const ends = $derived(endLines(preview, from, words));
  const more = $derived(rest(preview, words, passed));
  const offers = $derived(groupOffers(preview));
  const SHOWN = 6;
  let all = $state(new Set<string>());

  const offered = (o: { group: string; member: string }) => answers.groups.some((g) => g.group === o.group && g.member === o.member);
  const offer = (o: { group: string; member: string }, on: boolean) =>
    onanswer({ groups: on ? [...answers.groups, o] : answers.groups.filter((g) => g.group !== o.group || g.member !== o.member) });
  const trash = (member: string, on: boolean) => onanswer({ trash: [...answers.trash.filter((m) => m !== member), ...(on ? [member] : [])] });
</script>

{#if !preview.settled}
  <FormNote warning icon="alert" title="This remap can't be recorded" text="Chorus can't work out who is who after it. Nothing was changed." />
  <ul class="lines">{#each refused as line, i (i)}<li>{line}</li>{/each}</ul>
{:else}
  <p class="quiet">Nothing is changed yet.</p>
  {#if left.length}<p class="error" role="alert">Still to name: {names(left.map(words.member))}.</p>{/if}

  <SectionLabel label="Who changes" />
  <ul class="lines">
    {#each changeLines(preview, words) as line, i (i)}<li><strong>{line}</strong></li>{/each}
    {#each created as id (id)}<li>{words.member(id)} is new and starts visible to only us.</li>{/each}
    {#if from > now}<li>This date is in the future. New members and archiving happen as soon as you confirm; the rest starts on {words.date(from)}.</li>{/if}
  </ul>

  {#if gains.length}
    <SectionLabel label="Chats they join" />
    {#each gains as g (g.member)}
      {@const shown = all.has(g.member) || g.chats.length <= SHOWN ? g.chats : g.chats.slice(0, SHOWN - 1)}
      <div class="block">
        <p>{words.member(g.member)} will see:</p>
        <ul class="chats">
          {#each shown as c (c.id)}<li><strong>{c.title}</strong><span>{c.kind}</span></li>{/each}
        </ul>
        {#if shown.length < g.chats.length}<button class="link" onclick={() => (all = new Set([...all, g.member]))}>Show all {g.chats.length}</button>{/if}
      </div>
    {/each}
  {/if}

  {#if losses.length || gone.length}
    <SectionLabel label="Chats they leave" />
    <ul class="lines">
      {#each losses as l (l.member)}<li>{words.member(l.member)} will stop seeing: {l.chats.join(', ')}.</li>{/each}
      {#each gone as line, i (i)}<li>{line}</li>{/each}
    </ul>
  {/if}

  {#if ticks.length || swap}
    <SectionLabel label="Archive" />
    {#if swap}
      <div class="block">
        <p>{swap}</p>
        <p><strong>Archive the swapped members?</strong></p>
        <Segmented label="Archive the swapped members?" value={archiveSwapped ? 'archive' : 'keep'}
          options={[{ id: 'keep', label: 'Keep them' }, { id: 'archive', label: 'Archive them' }]} onchange={(v) => onanswer({ swapped: v === 'archive' })} />
      </div>
    {/if}
    {#if ticks.length}
      <FormCard label="Archive">
        {#each ticks as a (a.member)}
          <div class="tick">
            <Switch label="Archive {words.member(a.member)}" checked={a.ticked} onchange={(on) => onanswer({ archive: { ...answers.archive, [a.member]: on } })} />
            {#if a.friends}<p>{a.friends}</p>{/if}
            {#if a.chats}<p>{a.chats}</p>{/if}
          </div>
        {/each}
      </FormCard>
    {/if}
  {/if}

  {#if past.length}
    <SectionLabel label="Switches after the date" />
    {#each past as c (c.member)}
      {@const moved = answers.trash.includes(c.member)}
      <div class="block">
        {#each c.lines as line, i (i)}<p>{line}</p>{/each}
        <div class="choices" role="radiogroup" aria-label="Switches that name {words.member(c.member)}">
          <button role="radio" aria-checked={!moved} onclick={() => trash(c.member, false)}>{c.keep}</button>
          <button role="radio" aria-checked={moved} onclick={() => trash(c.member, true)}>Move them to Trash</button>
        </div>
        {#if moved}<p class="sub">You can bring them back in Front history, under Saved entries. A switch that names several people moves as a whole.</p>{/if}
      </div>
    {/each}
  {/if}

  {#if preview.converging.length}
    <SectionLabel label="Counting" />
    <FormCard label="Counting">
      {#each preview.converging as c (c.heir)}
        <div class="tick">
          <p class="first">{countLine(c, words)}</p>
          <Switch label="Count as one in polls and reactions?" checked={c.counts === 'merged'} onchange={(on) => oncounts(c.heir, on)} />
          {#if c.counts === 'merged'}<p>Reactions count as one on your devices. Polls still count each vote, and friends see separate counts.</p>{/if}
        </div>
      {/each}
    </FormCard>
  {/if}

  {#if ends.length}
    <SectionLabel label="When it ends" />
    <ul class="lines">{#each ends as line, i (i)}<li>{line}</li>{/each}</ul>
  {/if}

  {#if info.length}
    <SectionLabel label="Good to know" />
    <ul class="lines">{#each info as line, i (i)}<li>{line}</li>{/each}</ul>
  {/if}

  <FormNote icon="friends" text="Friends keep seeing the names as they were recorded." />
  {#if isOneToOnePreview(preview)}<p class="quiet">{SHARE_COPY.companions.preview_note}</p>{/if}

  {#if more.length || offers.length}
    <details>
      <summary>More</summary>
      {#if more.length}<ul class="lines">{#each more as line, i (i)}<li>{line}</li>{/each}</ul>{/if}
      {#if offers.length}
        <p class="quiet">Counting as in a group doesn't change the group's own list. Tick to add them there too.</p>
        <FormCard label="Groups">
          {#each offers as o (`${o.group}|${o.member}`)}
            <Switch label="Add {words.member(o.member)} to “{words.group(o.group)}” too" checked={offered(o)} onchange={(on) => offer(o, on)} />
          {/each}
        </FormCard>
      {/if}
    </details>
  {/if}
{/if}

<style>
  p { margin: 0; }
  .quiet, .lines, .block > p { padding-inline: var(--s-1); }
  .quiet, .sub { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .error { color: var(--danger); font-size: var(--fs-sm); }
  ul { margin: 0; padding: 0; list-style: none; display: grid; gap: 6px; }
  .lines li { font-size: var(--fs-md); line-height: 21px; overflow-wrap: anywhere; }
  .lines strong { font-weight: 600; }
  .block { display: grid; gap: var(--s-2); font-size: var(--fs-md); line-height: 21px; }
  .chats { border-radius: var(--r-md); background: var(--surface-2); padding: var(--s-2) 14px; }
  .chats li { display: grid; overflow-wrap: anywhere; }
  .chats strong { font-weight: 500; }
  .chats span, .tick p { color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; }
  .tick p { padding: 0 14px 10px; }
  .tick p.first { padding: 10px 14px 0; color: var(--ink); font-size: var(--fs-md); line-height: 21px; }
  .choices { display: grid; gap: 6px; }
  .choices button { min-height: 44px; padding: 8px 14px; border: 1px solid var(--line); border-radius: var(--r-row); background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .choices button[aria-checked='true'] { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); font-weight: 600; }
  .link { justify-self: start; border: 0; background: none; padding: 4px 0; color: var(--accent); font: inherit; font-weight: 500; cursor: pointer; }
  summary { padding: var(--s-2) var(--s-1); color: var(--ink-2); cursor: pointer; }
  details > :global(*) { margin-top: var(--s-2); }
  details > summary { margin-top: 0; }
</style>
