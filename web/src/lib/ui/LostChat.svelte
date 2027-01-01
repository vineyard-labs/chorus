<script lang="ts">
  // A chat this account can't view any more (D-453), opened: since when, and nothing to read, write or mark here.
  import { lostLine } from '../lost-chats';
  import Icon from './Icon.svelte';

  let { title, since, back = '#/chat', onremove }: {
    title: string; since: number; back?: string;
    /** Off this device's list (D-568); absent where there is no row to take off. */
    onremove?: () => void;
  } = $props();
  let menuOpen = $state(false);
</script>

<section class="lost" aria-label={title}>
  <header>
    <a class="round list-back" href={back} aria-label="Back to chats"><span aria-hidden="true">‹</span></a>
    <h1>{title}</h1>
    {#if onremove}
      <details bind:open={menuOpen}>
        <summary class="round" aria-label="Channel menu"><Icon name="more" size={22} /></summary>
        <div class="menu"><button onclick={() => { menuOpen = false; onremove(); }}><Icon name="close" size={18} />Remove from list</button></div>
      </details>
    {/if}
  </header>
  <p role="status">{lostLine(since)}</p>
</section>

<style>
  .lost { display: flex; flex-direction: column; min-width: 0; min-height: 0; background: var(--bg); }
  header { display: flex; align-items: center; gap: var(--s-1); min-height: 57px; padding: var(--s-2) var(--s-1) var(--s-2) var(--s-3); border-bottom: 1px solid var(--line); }
  h1 { flex: 1; min-width: 0; margin: 0; color: var(--ink-3); font-size: var(--fs-md); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .round { width: 40px; height: 40px; display: grid; place-items: center; border-radius: 50%; color: var(--ink-2); cursor: pointer; list-style: none; text-decoration: none; }
  .round:hover, details[open] .round { background: var(--surface-2); color: var(--ink); }
  .list-back { display: none; font-size: 26px; line-height: 1; }
  @media (max-width: 1023px) { .list-back { display: grid; } }
  summary::-webkit-details-marker { display: none; }
  details { position: relative; }
  .menu { position: absolute; right: 0; top: 44px; z-index: 6; min-width: 200px; padding: var(--s-1); border-radius: var(--r-md); background: var(--surface-2); box-shadow: var(--shadow-menu); }
  .menu button { display: flex; align-items: center; gap: var(--s-2); width: 100%; padding: var(--s-2) 10px; border: 0; border-radius: var(--r-sm); background: none; color: var(--ink); font: inherit; text-align: left; cursor: pointer; }
  .menu button:hover { background: var(--surface-3); }
  p { margin: auto; padding: var(--s-5); color: var(--ink-3); text-align: center; }
</style>
