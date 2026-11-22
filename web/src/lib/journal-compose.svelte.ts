// The app-wide opener of the full Journal composer (UI24): the pencil, New post, Quote, Home's
// "Write something" and a box's expand button all call `openComposer`; App.svelte hosts the dialog once.
import type { Audience } from './profile-audience';
import type { JournalDraft } from './journal-draft';

/** The parent post's account; the warning names it by the handle in the known follows (D-440). */
export interface ReplyTarget {
  accountId: string;
}

export interface ComposeOptions {
  kind?: JournalDraft['kind'];
  /** a post to quote (Quote on a card) */
  quote?: string;
  /** answer this post: the dialog opens that thread's reply draft */
  replyTo?: string;
  /** "Replying to …" as the thread page names it */
  replyNames?: string;
  /** a reply's starting audience (D-440: mapped from the parent post's audience) */
  replyAudience?: Audience;
  /** parent post's account when replying to another account's post (for the visibility warning) */
  replyTarget?: ReplyTarget | null;
  author?: string;
  audience?: Audience;
  /** opened from an inline box (its expand button): closing hands the draft back to it without asking */
  inline?: boolean;
}

export const journalCompose = $state<{ open: boolean; seq: number; options: ComposeOptions }>({ open: false, seq: 0, options: {} });

export function openComposer(options: ComposeOptions = {}) {
  journalCompose.options = options;
  journalCompose.seq++;
  journalCompose.open = true;
}

// when a post last went out from a box or the dialog: the feed scrolls to our own new post instead of showing a pill
let sentAt = 0;
export const noteSent = () => { sentAt = Date.now(); };
export const sentRecently = (ms = 15_000) => Date.now() - sentAt < ms;

export function closeComposer() {
  journalCompose.open = false;
}
