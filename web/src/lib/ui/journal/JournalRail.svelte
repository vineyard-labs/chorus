<script lang="ts">
  import { members, selfMember } from '../../data';
  import { posts } from '../../posts';
  import { asRead, lineageOf } from '../../lineage';
  import { trendingTags, tagLine } from '../../journal-rail';
  import type { Projection } from '../../sync/client';
  import { openComposer } from '../../journal-compose.svelte';
  import Icon from '../Icon.svelte';

  let { projection, section, tabs, tag, onsection }: { projection: Projection; section: string; tabs: { id: string; label: string }[]; tag: string; onsection: (id: string, filter?: string) => void } = $props();

  const singlet = $derived(!!selfMember(projection));
  const names = $derived(new Map(members(projection).map((m) => [m.id, m.display_name ?? m.name] as [string, string])));
  const trends = $derived(trendingTags(asRead(lineageOf(projection), posts(projection)), Date.now()));
</script>

<aside class="journal-context" aria-label="Journal">
  <button class="write" onclick={() => openComposer({ kind: section === 'entries' ? 'entry' : 'note' })}><Icon name="edit" size={19} />New post</button>
  <a class="search" href="#/search/posts"><Icon name="search" size={18} />Search journal</a>

  <nav aria-label="Journal shortcuts">
    {#each tabs as tab (tab.id)}
      <button class="row" aria-current={!tag && section === tab.id ? 'page' : undefined} onclick={() => onsection(tab.id)}>
        <Icon name={tab.id === 'friends' ? 'members' : tab.id === 'entries' ? 'book' : tab.id === 'timeline' ? 'journal' : 'hash'} size={19} />
        <span class="name">{tab.label}</span>
      </button>
    {/each}
    <div class="tools">
      {#each [{ id: 'feeds', name: 'All feeds', icon: 'hash' }, { id: 'saved', name: 'Saved', icon: 'bookmark' }, { id: 'lists', name: 'Lists', icon: 'members' }] as tool}
        <button class="row" aria-current={section === tool.id ? 'page' : undefined} onclick={() => onsection(tool.id)}>
          <Icon name={tool.icon} size={19} />{tool.name}
        </button>
      {/each}
    </div>
  </nav>

  {#if trends.length}
    <section aria-labelledby="rail-tags">
      <h2 id="rail-tags">{singlet ? 'Your tags' : 'Trending in our system'}</h2>
      {#each trends as t (t.tag.toLowerCase())}
        {@const selected = tag.toLowerCase() === t.tag.toLowerCase()}
        <button class="row trend" aria-pressed={selected} onclick={() => onsection('timeline', selected ? '' : t.tag)}>
          <span class="name">#{t.tag}</span>
          <span class="line">{tagLine(t, t.newestBy ? names.get(t.newestBy) ?? null : null)}</span>
        </button>
      {/each}
    </section>
  {/if}
  <details>
    <summary>Formatting</summary>
    <p>Use <strong>bold</strong>, <em>italic</em>, <code>code</code>, lists and spoilers. Select Show more to read a long post.</p>
  </details>
</aside>

<style>
  .journal-context { align-self: start; position: sticky; top: 0; max-height: 100dvh; overflow-y: auto; scrollbar-width: thin; min-width: 0; padding: var(--s-4) var(--s-1); }
  button, a { display: flex; align-items: center; gap: var(--s-3); width: 100%; min-height: 44px; padding: 0 var(--s-4); border: 0; border-radius: var(--r-row); font: inherit; background: none; color: var(--ink-2); cursor: pointer; text-align: left; text-decoration: none; }
  .write { justify-content: center; border-radius: var(--r-full); background: var(--accent); color: var(--on-accent); font-weight: 600; gap: var(--s-2); }
  .search { background: var(--surface); border: 1px solid var(--line); border-radius: var(--r-full); color: var(--ink-2); margin-block: var(--s-3) var(--s-4); font-size: var(--fs-sm); }
  .row { font-size: var(--fs-md); }
  .name, .line { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .row:hover, .search:hover { background: var(--surface-2); color: var(--ink); }
  .row[aria-current], .trend[aria-pressed=true] { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .tools, section, details { border-top: 1px solid var(--line); margin-top: var(--s-3); padding-top: var(--s-3); }
  h2 { color: var(--ink); font-size: var(--fs-base); margin: var(--s-2) var(--s-4); }
  .trend { display: grid; grid-template-columns: minmax(0, 1fr); gap: 2px; padding-block: var(--s-2); color: var(--accent); }
  .line { font-size: var(--fs-sm); color: var(--ink-3); font-weight: 400; }
  details { font-size: var(--fs-sm); color: var(--ink-2); padding-inline: var(--s-4); }
  summary { cursor: pointer; padding-block: var(--s-2); }
  p { margin: var(--s-1) 0; line-height: 1.5; }
  :focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
