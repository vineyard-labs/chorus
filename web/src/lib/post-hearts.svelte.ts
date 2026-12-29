// The heart of a post, ours (PostCard) or another account's (RemotePostActions): its count, whose it
// is, a tap, several members at once (D-142) and the question asked once before a name is shown to
// the post's readers.
import { lineageOf } from './lineage';
import { actors, type MemberChange } from './many-members';
import { countedName, countOf, countsOf, reactionChips, recordedIn, stillOpen, tapChange, type Served } from './reaction-count';
import { reactToPost } from './reaction-write';
import { sync, type Projection } from './sync/client';

const HEART = '💜';
const NAME_NOTICE = 'chorus.journal.name-notice';
interface About {
  projection?: Projection; post: string; speaker: string | null;
  /** What the server lists for it. */
  served?: Served | null;
  /** Somebody outside this account can read who reacted. */
  shared: boolean;
  name: (id: string) => string;
}

export class PostHearts {
  readonly #about: () => About;
  readonly #dialog: () => HTMLDialogElement | undefined;
  constructor(about: () => About, dialog: () => HTMLDialogElement | undefined) {
    this.#about = about;
    this.#dialog = dialog;
  }

  readonly #chips = $derived.by(() => {
    const { projection, post, served } = this.#about();
    return projection ? reactionChips(projection, lineageOf(projection))(post, served) : [];
  });
  readonly counts = $derived(countsOf(this.#chips, HEART));
  /** A tap takes a count away. */
  readonly on = $derived.by(() => !!countOf(this.counts, this.#about().speaker));
  /** Every emoji with who it says reacted. */
  readonly who = $derived.by(() => this.#chips.map(({ emoji, counts }) => [emoji, counts.map((c) => countedName(c, this.#about().name))] as const));
  readonly writers = $derived.by(() => { const { projection, speaker } = this.#about(); return projection && speaker ? actors(projection, sync.accountId) : []; });
  readonly had = $derived(new Set(recordedIn(this.counts).filter((id) => this.writers.some((m) => m.id === id))));
  /** The several-members sheet is open. */
  many = $state(false);
  /** What was asked for when the question came up; one member's is a tap. */
  asked = $state<{ change: MemberChange; tap: boolean } | null>(null);
  notice = $state('');

  tap = () => {
    const { speaker } = this.#about();
    if (speaker) this.#ask(tapChange(this.counts, speaker), true);
  };
  several = (change: MemberChange) => {
    this.many = false;
    this.#ask(change, false);
  };
  hold = (e?: Event) => {
    if (this.writers.length < 2) return;
    e?.preventDefault();
    this.many = true;
  };
  /** Yes: what was asked for, as far as it is still to be done. It never takes anything away instead. */
  confirm = () => {
    const asked = this.asked;
    this.asked = null;
    localStorage.setItem(NAME_NOTICE, '1');
    this.#dialog()?.close();
    if (!asked) return;
    if (!asked.tap) this.#write(stillOpen(asked.change, this.counts), false);
    else if (!countOf(this.counts, asked.change.add[0])) this.#write(asked.change, true);
  };
  cancel = () => { this.asked = null; };

  #ask(change: MemberChange, tap: boolean) {
    if (change.add.length && this.#about().shared && !localStorage.getItem(NAME_NOTICE)) {
      this.asked = { change, tap };
      this.#dialog()?.showModal();
    } else this.#write(change, tap);
  }
  #write(change: MemberChange, tap: boolean) {
    const { projection, post } = this.#about();
    if (projection) this.notice = reactToPost(projection, post, HEART, change, tap) ?? '';
  }
}
