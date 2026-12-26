<script lang="ts">
  // A screen most visits never open, fetched the first time it is shown, so the script that opens the
  // app stays inside SPEC §9's budget (D-156). main.ts fetches them all once the page is idle, and the
  // service worker keeps them, so the wait only shows on a cold first visit. A failed fetch is a new
  // version having replaced the files under an open page, or no network before they were saved.
  // `atOnce`: what was fetched already shows in the same turn; `pending` stands where it will be until then.
  import type { Snippet } from 'svelte';
  import { fetchedScreen, fetchScreen, type LoadScreen } from '../fetched-screens';
  import EmptyState from './kit/EmptyState.svelte';

  let { load, atOnce = false, pending, ...rest }: { load: LoadScreen; atOnce?: boolean; pending?: Snippet; [prop: string]: unknown } = $props();
  const Here = $derived(atOnce ? fetchedScreen(load) : undefined);
  const screen = $derived(Here ? null : fetchScreen(load));
</script>

{#if Here}
  <Here {...rest} />
{:else if screen}
  {#await screen}{@render pending?.()}{:then loaded}
    <loaded.default {...rest} />
  {:catch}
    <EmptyState icon="cloud-off" label="Couldn't open this" action="Reload" onaction={() => location.reload()} />
  {/await}
{/if}
