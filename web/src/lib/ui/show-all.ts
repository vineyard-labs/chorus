// "Show all N" of a folded list goes when it is pressed, so the focus goes to the first line it brought.
import { tick } from 'svelte';
import { FOLD } from '../sync-issues';

/** `open` shows the whole list; its lines carry `data-line` and can take the focus. */
export async function showAll(e: MouseEvent, card: string, open: () => void): Promise<void> {
  const on = (e.currentTarget as HTMLElement).closest(card);
  open();
  await tick();
  on?.querySelectorAll<HTMLElement>('[data-line]')[FOLD]?.focus();
}
