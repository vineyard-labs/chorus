<script module lang="ts">
  /** The open sheets, the one on top last, each with where focus goes back to when it closes: the
   *  control that opened it, or, when that was in a sheet that has gone since, what opened that one. */
  const open: { el: HTMLElement; layer: number; backs: HTMLElement[] }[] = [];
  /** Return chain carried across a synchronous sheet replacement (e.g. a menu replaced by a confirm). */
  let handoff: HTMLElement[] | null = null;
  /** The sheet on top: the highest layer, the last opened of those. */
  const top = () => open.reduce<(typeof open)[number] | undefined>((t, s) => (!t || s.layer >= t.layer ? s : t), undefined);
  const FOCUSABLE = 'a[href], button, input, select, textarea, summary, [tabindex]';
  const focusables = (el: HTMLElement) => [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((x) =>
    x.tabIndex >= 0 && !x.matches(':disabled') && !x.closest('[inert]') &&
    x.getClientRects().length > 0 && getComputedStyle(x).visibility === 'visible');
</script>

<script lang="ts">
  // A bottom sheet (a centred dialog on wide screens), as the Friends screens use them (F7.7): a
  // title and a line under it, a close button, the body, and an optional footer of buttons.
  // Focus moves into the sheet on top, stays there with Tab, and goes back when it closes; only that
  // sheet hears Escape.
  import { untrack, type Snippet } from 'svelte';
  import Icon from './Icon.svelte';

  let { title, label, subtitle, onclose, children, footer, actions, layer = 0 }: {
    /** no title: no header (a menu of actions), and `label` names the dialog */
    title?: string; label?: string; subtitle?: string | null; onclose: () => void; children: Snippet; footer?: Snippet;
    /** icon buttons beside Close (a search, say) */
    actions?: Snippet;
    /** a sheet opened from a sheet lies over it */
    layer?: number;
  } = $props();

  let el = $state<HTMLElement>();
  let me: (typeof open)[number] | null = null;
  $effect(() => {
    if (!el) return;
    const sheet = el;
    const active = document.activeElement;
    const from = active instanceof HTMLElement && active !== document.body && !sheet.contains(active) ? active : null;
    const under = from ? open.findLast((s) => s.el.contains(from)) : undefined;
    const inherited = handoff;
    handoff = null;
    const self = { el: sheet, layer: untrack(() => layer), backs: from ? [from, ...(under?.backs ?? [])] : (inherited ?? []) };
    me = self;
    open.push(self);
    queueMicrotask(() => { if (top() === self && !sheet.contains(document.activeElement)) sheet.focus(); });
    return () => {
      open.splice(open.indexOf(self), 1);
      handoff = self.backs;
      queueMicrotask(() => {
        if (handoff === self.backs) handoff = null;
        const now = document.activeElement;
        const over = top();
        if (now && now !== document.body && now.isConnected && (!over || over.el.contains(now))) return;
        // A save or sync can disable or hide the opener while the question is up.
        for (const b of self.backs) {
          if (!b.isConnected || (over && !over.el.contains(b))) continue;
          b.focus();
          if (document.activeElement === b) return;
        }
        over?.el.focus();
      });
    };
  });

  function key(e: KeyboardEvent) {
    if (!el || top() !== me || e.defaultPrevented || e.isComposing) return;
    if (e.key !== 'Tab' && e.key !== 'Escape') return;
    // showModal() makes the sheet inert without adding an aria-modal attribute.
    if (document.querySelector('dialog:modal')) return;
    const now = document.activeElement;
    const modal = now?.closest('[aria-modal="true"]');
    if (modal && !open.some((s) => s.el === modal)) return; // a dialog of another kind is over it
    if (e.key === 'Escape') { e.preventDefault(); onclose(); return; }
    const all = focusables(el);
    const inside = !!now && el.contains(now);
    if (!all.length) { e.preventDefault(); el.focus(); }
    else if (!inside || (e.shiftKey ? now === all[0] || now === el : now === all.at(-1))) { e.preventDefault(); (e.shiftKey ? all.at(-1)! : all[0]).focus(); }
  }
</script>

<svelte:window onkeydown={key} />
<div class="scrim" onclick={onclose} role="presentation" style="z-index: {40 + layer * 2}"></div>
<div class="sheet" bind:this={el} tabindex="-1" role="dialog" aria-modal="true" aria-label={title ?? label} style="z-index: {41 + layer * 2}; --lower: {layer * 28}px">
  <div class="handle" aria-hidden="true"></div>
  {#if title}
    <header>
      <div class="titles"><h2>{title}</h2>{#if subtitle}<p>{subtitle}</p>{/if}</div>
      {#if actions}{@render actions()}{/if}
      <button class="close" aria-label="Close" onclick={onclose}><Icon name="close" size={20} /></button>
    </header>
  {/if}
  <div class="body">{@render children()}</div>
  {#if footer}<footer>{@render footer()}</footer>{/if}
</div>

<style>
  .scrim { position: fixed; inset: 0; background: var(--scrim); }
  .sheet { position: fixed; inset: auto 0 0 0; margin: 0 auto; max-width: 560px; max-height: calc(92vh - var(--lower)); overflow: auto; background: var(--surface);
    border-radius: 20px 20px 0 0; box-shadow: var(--shadow-pop); padding-bottom: env(safe-area-inset-bottom); display: grid; align-content: start; }
  @media (min-width: 641px) { .sheet { inset: calc(6vh + var(--lower)) 0 auto 0; border-radius: 20px; } }
  .sheet:focus { outline: none; }
  .handle { width: 36px; height: 4px; border-radius: 2px; background: var(--line); margin: var(--s-2) auto var(--s-1); }
  header { display: flex; align-items: center; gap: var(--s-1); padding: var(--s-2) var(--s-2) var(--s-3) var(--s-5); }
  .titles { flex: 1; min-width: 0; padding-right: var(--s-2); }
  h2 { margin: 0; font-size: 19px; line-height: 24px; font-weight: 600; }
  .titles p { margin: 2px 0 0; color: var(--ink-3); font-size: var(--fs-sm); }
  .close { width: 44px; height: 44px; display: grid; place-items: center; border: 0; background: none; color: var(--ink-2); border-radius: 50%; cursor: pointer; }
  .body { display: grid; gap: 10px; padding: 0 var(--s-4) var(--s-4); }
  footer { display: flex; gap: 10px; padding: var(--s-1) var(--s-4) var(--s-4); position: sticky; bottom: 0; background: var(--surface); }
</style>
