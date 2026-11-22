# Chorus — the access model

Status: **design, proposed 2026-11-22** (D-445 to D-452). Owner request the same day: "orchestrators
keep breaking permissions; make it strictly tested while still performant; spend time now to save
later." Nothing here changes what an honest user sees today, except where §7 asks the owner.

Read with: [AGENTS.md](../AGENTS.md) (D-443, one choke point per rule), [DECISIONS.md](DECISIONS.md),
[IDENTITY.md](IDENTITY.md) §1.3, §5.7, §5.8 (the resolver this model calls),
[NOTIFICATIONS.md](NOTIFICATIONS.md) §5 (privacy invariants), [SPEC.md](SPEC.md) §9 (budgets).

---

## 0. In plain words

Every time the server lets someone see, hear about or change something, it is answering one
question: **may this person do this to this thing, now?** Today that question is answered in about
a dozen places (sync, digests, REST reads, search, read receipts, typing, notifications when queued
and again when sent, polls, exports, blob reads, ingest). Each place has its own copy of the rules,
in SQL or Rust. Three review rounds on the identity branch (D3 r5 to r7, 41 findings from four
reviewers) found the same thing again and again: one copy got a rule right and another did not.
Fixing each copy is whack-a-mole, because the next new reader starts the drift again.

This design does four things:

1. **It writes the rules down once, as a list of gates.** Each gate is one plain question ("is this
   account in the space and allowed to view the channel?", "is every message above this thread
   visible to them?", "is the chat closed?"). The answer is yes only if every gate says yes. Rules
   that open things up (an admin can do anything, a guest of one channel, a channel that allows what
   the space denies, a subsystem's chat including everyone inside) each live *inside* one gate, so a
   gate can never be skipped by another gate's exception.
2. **It writes the rules a second time as a slow, obvious program** in `chorus-core`: the
   *reference evaluator*. It reads the whole world and checks every gate with plain loops, no SQL,
   no caching. It is the definition. If the server disagrees with it, the server is wrong.
3. **It makes the server fast by precomputing.** A table holds, for each account and each channel or
   thread, what that account may do there and from when. The server updates it when something that
   matters changes (someone joins, a permission changes, a thread is made, a front changes in a
   private chat). Every reader looks things up in that table plus one shared check per message. No
   reader decides on its own.
4. **It tests the fast server against the slow definition, all the time.** A test builds random small
   worlds (spaces, nested threads, asides, overrides, joins, fronts, private chats, subsystems,
   guests, deletes, ops arriving out of order), and after every step asks both programs about every
   account, every object and every action. Any difference fails the build, prints a seed, and
   shrinks to the smallest world that shows it. Every past review finding becomes a named case.

The cost is a new derived table, a migration path in three slices, and about a minute of extra test
time per full verify. The gain is that "one more site that answers the rule its own way" becomes a
test failure on the day it is written, not a review finding three rounds later.

---

## 1. The question

Every access decision is

```text
can(subject, action, object, at) -> Allow | Deny(code, text) | Pending(retry_after)
```

### 1.1 Subject

| Part | What it is | Where it comes from |
| --- | --- | --- |
| `account` | The account acting or reading | Device session or API token |
| `principal` | A device session, or a token with scopes (`read:messages`, …) | `auth` |
| `members` | For a write, the members the op attributes (message `authors`, segment `authors`, reaction `member_id`, vote `member_id`), **as the projector will store them**, never as the payload claims (§2.10) | The op folded into the world |
| `front` | The account's **recorded** front at `at`: Body's `here` pool (exclusions) and `present[access]` (inclusions), plus `present[chat_alerts]` for pings | `identity_cache`, IDENTITY §1.3 stages 2–3 |

The account's members are part of the subject only for the account's own surfaces. **Another
account's members never narrow or widen what we see** (IDENTITY §1.2: "other accounts' ids never
limit us").

### 1.2 Actions (closed list)

Adding an action is a decision (D- row) and a change to the reference, the table and the
generator together.

| Action | Plain meaning | Surfaces that ask it | Level |
| --- | --- | --- | --- |
| `exist` | May learn the object exists (it is listed, named, or a refusal tells it apart from an unknown id) | channel lists, space name for guests, refusal codes | account |
| `receive` | Its ops reach the account's devices | live fan-out, catch-up, backfill, both digest paths | account |
| `fetch` | The server returns it on a direct read | REST list, one, thread, revisions; poll read; receipt's named message | account |
| `find` | The server shows it through a front-aware surface | search, search context and cards, blob reads, "All chats" (D-114) | account + front |
| `notify` | A notification about it may be queued, and later delivered | `activity::on_op`, poll nudges, `process_due` | account + front |
| `live` | Live typing or read frames about it may flow | `app/typing.rs`, `app/reads.rs`, `receipts.rs` | account + opt-ins |
| `export` | It goes into an export bundle | `exports.rs`, `export_job.rs` | account |
| `speak` | Write words attributed to members: send, forward, edit own (modifiers: `attach`, `poll`, `aside`) | ingest | account + members |
| `react` | Add or remove a reaction | ingest | account + members |
| `thread` | Open a thread under a message | ingest (`channel.create` with `parent_message_id`) | account |
| `pin` | Pin or unpin | ingest | account |
| `moderate` | Delete or restore others' messages, archive, set channel permissions (`manage`) | ingest | account |
| `vote` | Vote in a poll | ingest (`poll.vote`), `polls.rs` | account + members |
| `invite` | Bring an account into a space | ingest, `POST /spaces/{id}/members` | account |
| `administer` | Space name, roles, space-wide permissions (owner, admins) | ingest | account |

"Read history" is not an action of its own: it is the join-history rule inside the item gate (G4)
of every read action. "Be notified" is `notify`. A write op maps to one or more `(action, object)`
pairs by its **effect** (§2.10).

### 1.3 Objects and the chain

```text
space ─ channel (root) ─ message ─ thread channel ─ message ─ thread channel ─ … ─ message
                                                                                    ├─ aside / members audience
                                                                                    ├─ attachment ─ blob
                                                                                    ├─ reaction
                                                                                    └─ poll ─ vote, tally
account ─ member ─ profile part        account ─ post ─ quoted post ─ … ;  post ─ reply, reaction, poll
```

Every object has exactly one **chain**: the path from it up to its root (a space, or an account for
journal objects). A thread channel's chain runs through its parent message to the parent's channel,
and so on to a root channel (D-442: at most 32 thread levels). The chain is computed from the
**projected** world: a message's channel is the stored `message.channel_id`, never a payload field.

Derived objects (a blob, an author card) have no single chain: they are reachable through any
object that refers to them (§2.13, flag F2).

### 1.4 At

`at` is the server's state when the question is asked: the projection after the last committed
transaction, the server's clock, the recorded fronts. For a notification, `at` is asked twice: when
it is queued and again inside the delivery transaction (D-449). For catch-up, `at` is now, so a
reader who lost access gets nothing new, and one who gained it gets the history the gates allow.

### 1.5 Answers

- `Allow`.
- `Deny(code, text)`: the code and text of the **first gate that fails**, in gate order (§2.1).
  Codes in use: `bad_request`, `upgrade_required`, `suspended`, `forbidden`, `thread_too_deep`,
  `chat_read_only`, plus the existing `forbidden` texts (D-264's "closed to some of your members").
- `Pending(retry_after)`: the op names an object the server has **never seen** (an edit that
  arrived before its send). It is held, and judged again in full when retried. An object the
  subject may not `exist` gets the same answer as one never seen (G2–G4, rule K5), so a hold never
  tells a hidden object apart from a missing one. A device stops retrying after its hold cap and
  moves the op to Sync issues (r7 finding, already fixed on D3: `64734a03`).

---

## 2. The gates

### 2.1 Order and the AND

```text
can = G0 Shape ∧ G1 Standing ∧ G2 Reach ∧ G3 Chain ∧ G4 Item ∧ G5 Right ∧ G6 State ∧ G7 Identity
```

1. Gates run in this order; the first `Deny` is the answer. This fixes the refusal order once:
   nothing about a hidden thing (its state, its owner, its speakers) can be learned before G2–G4
   say the subject may know it exists. It is the rule D-271 asks for ("`forbidden` first, then
   `chat_read_only`") and what r6 Hydrogen 4 and r7 Opus 5 found broken.
2. **The top level only narrows.** A gate may contain alternatives inside it (owner *or* admin *or*
   an account override), but no gate's result can turn another gate's `Deny` into `Allow`. A rule
   that would need that is a design error and is listed in §2.13.
3. Not every gate applies to every action; a gate that does not apply answers `Allow`. The matrix:

| Gate | exist | receive | fetch | find | notify | live | export | writes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| G0 Shape | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| G1 Standing | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ (suspension, version gate: writes only) |
| G2 Reach | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| G3 Chain | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| G4 Item | ✓ | ✓ | ✓ (+ live) | ✓ (+ live) | ✓ (+ live) | ✓ | ✓ | ✓ (target) |
| G5 Right | — | — | — | — | channel level | opt-ins | — | ✓ |
| G6 State | — | — | deleted channel | archived/deleted | archived/deleted | — | — | ✓ (D-271) |
| G7 Identity | — | — | — | ✓ | ✓ | — | — | ✓ (speakers) |

`exist` is G0–G4. Refusal texts never come from a gate the subject has no `exist` for.

### 2.2 G0 Shape — is the question well formed, and what is it about?

- The op passes `op::validate_new` (or `op::validate` inside the restore window, D-057, with the
  ownership checks D-123 keeps). Malformed → `bad_request`. This uses the payload only, never the
  world, so it leaks nothing.
- **The subject object is resolved once**, by `access::subject(op, world)`: for entity-keyed kinds
  the op's `entity_id` (the thing the projector changes), for set kinds the target the projector
  keys on (`target_type`/`target_id` of a reaction, `message_id` of a read mark), never a second
  payload field. A payload id that disagrees with the entity is `bad_request` on new writes
  (D-123, `op::subject_mismatch`); a stored historical op is judged by its entity (r6 Astra 1).
- **Create-only.** A `message.send`/`forward` with a new op id for an entity that already exists is
  refused (exact retries are answered by op id first). This is what `ca9fb6e6` does on D3.
- **Ownership at ingest** (D-119): an entity lives in the scope it was made in; ids of other
  accounts' members, fields, attachments in a payload are refused; a blob hash needs having it.
- A damaged world fails closed here: a channel with no `space_id`, a thread with no parent message,
  a cycle. They answer as unknown.

### 2.3 G1 Standing — may this subject act at all?

- The account exists and the principal is valid. An API token reaches only what its scopes say;
  `read:messages` tokens read own messages only (`messages::readable`, `?3`).
- Writes only: a suspended account (D-167) gets `suspended`; a device below the account's identity
  level gets `upgrade_required` (D-185), except read marks and its own device prefs.

### 2.4 G2 Reach — is the subject in the place, with `view` on the root?

This is today's `chorus_core::perms::resolve`, asked for `view` on the **root channel** of the
object's chain (a thread has its root's permissions, D-047, `perms::root_sql`). In order, the first
level that says anything decides, deny beating allow within a level (D-160):

1. Space owner → allow. Special channels (Handover, Notes, D-132) → the owner only, nothing else.
2. DM participant → allow. `admin` → allow.
3. Channel override for the account.
4. Not a present member of the space → deny (a guest has only step 3).
5. Space override for the account; channel override for the role; space override for the role;
   channel override for `everyone`; space override for `everyone`.
6. The role's base set (`member`, `read_only`, custom roles; D-133's implied permissions).

Plus, for spaces: `exist(space)` for a guest is the space's name only (`space.create`/`space.set`
ops reach guests). Internal spaces: only the owning account.

**Widening rules that live here, and only here:** owner and admin powers; DM participants; a channel
allow over a space deny (the channel levels sit above the space levels); guests of one channel; the
implied base permissions of D-133; the **own-content rule** — an author keeps `fetch` of their own
messages in a channel they can no longer view while they stay in the space (today's
`messages::readable`, `m.account_id = ?2 OR …`) and every op they wrote returns to their own
devices (`visible_with`'s first line). The own-content rule is the one widening that the later gates
must know about (G3 and G4 exempt the author's own items); it is flag F1 and question Q48.

### 2.5 G3 Chain — is everything above this object visible to the subject?

For a message or thread, walk up the chain (one walk: `ancestry.rs` on D3, `walk` in the
reference). At every **ancestor message** (the parent of each thread hop):

1. It must exist as a row. Soft-deleted (`deleted_at`, restorable) is fine (D-273); a missing row
   (erased by purge) breaks the chain: reads answer unknown, writes are refused by G6 with D-271's
   "The message this thread belongs to was deleted".
2. It must pass G4 for this subject: public or the subject's own (aside rule), and inside the
   subject's history window (D-133: "threads follow their parent").
3. Every hop stays in the starting channel's space; a repeated channel is a cycle; more than 32
   hops (D-442) fails closed. All three answer as unknown.

The root channel itself was judged by G2. A thread is as private as its parent (D-147 point 1).

### 2.6 G4 Item — is the object itself visible to the subject?

For a message (and, through it, its reactions, attachments metadata, poll, revisions):

1. **Aside rule** (D-010, D-160): public (`visibility` null or `mode: all`) or written by the
   subject's account. `system_only` and a `members` audience are non-public at account level.
2. **History window** (D-133, D-160 *chosen* readings): `received_at ≥` the subject's current join
   time (the earliest join received after the latest leave), unless the subject has the space-only
   `history` permission, or it is their own message, or they are a guest (Q49). Unknown join time
   fails closed.
3. For `fetch`, `find`, `notify`: the item is live (not soft-deleted; D-149 for notifications).
   `receive` still carries the delete and restore ops, so devices keep Trash (D-053).

For a poll: the parent message or post passes (D-081). For a read mark: only the subject's own
account, ever (NOTIFICATIONS §5 rule 8).

### 2.7 G5 Right — does the subject hold the right for this action here?

- The action's permission bit on the root channel by the same resolution as G2: `send` for speak,
  `react`, `thread`, `pin`, `manage` for moderate, plus `attach` / `poll` / `aside` when the effect
  adds attachments, a poll or a non-public visibility (D-160). Space-only: `invite`, `history`.
- **Authorship:** only a message's author edits it (D-073); `manage` and the space owner moderate
  (delete, restore, pin) but never edit. A moderator's target must pass G2–G4 for the moderator, so
  another account's private aside cannot be touched (r6 Astra 8).
- **Action rules:** a new thread whose chain would exceed 32 levels → `thread_too_deep` (D-442); a
  vote needs the poll open and the voter's account eligible (D-081, D-086).
- **Live opt-ins:** typing needs the sender's `share_typing` and draft audience `all`; receipts need
  both accounts' `share_reads`, only reading after the later switch-on (NOTIFICATIONS §5 rules 7, 9).
  These are consent, not identity; they sit here because they are per-action conditions.
- `notify` uses the channel's notification level here only as far as access goes (a level cannot
  ring what the gates hide). Preferences (`kind_wanted`, mutes) are "wants", applied by the
  notifier after `can`, and can only narrow (flag F6).

### 2.8 G6 State — is the place open?

- **Closed chats are read-only** (D-271): for speak and react, refused for everyone including the
  owner when the space is deleted, the chat or any channel above it is archived or deleted, or a
  thread's parent message was erased. A soft-deleted parent leaves it open (D-273). Code
  `chat_read_only` with D-271's texts. Internal spaces keep their rules.
- For `fetch`: a deleted channel is gone. For `find` and `notify`: archived or deleted channels and
  everything under them are silent (`CurrentView::channel`).

### 2.9 G7 Identity — which of our members, now?

This gate is the identity resolver, called, never re-derived (IDENTITY §1.3 stage 4, §5.8):
`access::server_chat_policy` → `ChatPolicy { kept: Kept, speakers: Speakers }`, `access::may_speak`,
`access::audience`. It applies only to the subject's own account's members.

- **Kept chats** (D-098): a `member_dm` in a `dm` space only (D-155); visible on front-aware
  surfaces while a kept member is here by the recorded front (`find`); pings under the member's DM
  rule (`notify`); only kept members speak (`speak`, `react`). An account with nobody listed is
  `Kept::Open`.
- **Subsystems** (D-110): a kept chat that lists a subsystem member includes everyone inside it,
  recursively, never upward. Inside the resolver (`Contains`, D-182).
- **Exclusions** (D-189, D-264): an excluded member who is here hides the chat (`find`, `notify`);
  hard in D-098 chats and in space chats with an explicit exclusion rule (they never speak there);
  soft elsewhere (devices only). The other account never learns them.
- **Unattributed speech** (D-272): a write attributed to nobody is allowed only under
  `Speakers::Open`. An empty or unknown member id is "nobody" (r6 Hydrogen 2).
- **Message audiences** (D-010 chosen members, D-265): `find` of a `members`-audience message needs
  a listed member (read through lineage, widened only by `see_messages`) in the recorded front.
- **Clear chat** (D-097 `chat_hidden:<channel>`): `find` hides what is before the cutoff.
- **Widening rules that live here, and only here:** D-110 inclusion downward; relation effects
  `see`, `act`, `see_messages` (D-188, D-265); blends widening (D-269); lineage through remaps
  (D-186, D-187). All are confined to the account's own members by IDENTITY §10.1 invariants 3, 7
  and 17, so no other account gains anything through them.
- Devices only, never the server: "Read as", `chat.hide_private`, view conditions (stage 5). They
  can hide, never show what stage 4 hides (IDENTITY §9.7).

### 2.10 Writes are judged on their effect

A write is not judged on what its payload asks. It is judged on **what the projector will store**:

```text
world' = fold(world, op)                       -- core's own fold, the one devices use
effects = diff(world, world')                  -- rows created or changed, field by field
for (action, object, members) in effects:      -- e.g. speak(M) with M's stored authors in world'
    require can(subject+members, action, object, at) in world  (and object's chain in world')
```

This one rule removes a whole family of findings: a payload field the projector ignores cannot
authorize anything (r5 Astra 2), a text-only edit is judged under the stored authors (D-272, Opus
M2), a field that loses its LWW clock is judged as lost (r6 Astra 5), a repeated send that keeps the
stored channel or visibility is seen to keep them (r7 Opus 4, r7 Hydrogen 1). An op whose effect
cannot be computed because its entity was never seen is `Pending` (r6 Astra 4); one whose entity
was seen and erased is refused (r7 Opus 3).

The reference computes `diff` generically over the whole folded world (slow, obvious). The fast
path computes it per kind with `access::effects(kind, stored_row, op)` in core (fast); the
differential test compares the two (§5).

Op **visibility** for `receive` follows the same idea in the other direction: an op reaches a reader
if the reader may `receive` its subject object **as stored now** (its projected channel, visibility
and chain), never by its payload's `channel_id` or `visibility` (r7 Opus 4 sequence B).

### 2.11 Journal objects

Posts, profiles and their parts are objects with an account root. The same gate order applies, with
G2 being the **audience** gate (`posts::audience_sql`, `profiles::Viewer`):

- **Post audience** (D-101, D-115, D-129): `private` · `friends` (both ways) · `followers` ·
  `following` · `buckets` (active follower in a live assigned bucket) · `server`. An ended follow
  removes follower and bucket reach. Malformed fails closed. The modes are alternatives inside G2.
- **Quotes borrow the quoted post's audience** (D-127): G3 chain for a post is its quote chain; a
  quote only narrows; its author always reads it.
- **Replies** are posts with their own audience; reply notifications need the parent's author to
  read the reply (D-127).
- **Profiles** (D-101): `member.visibility` is G2, `field_visibility` per part is G4 (parts only
  narrow). Member states (D-138, D-159) reach followers only through the reveal pipeline (F3).
- **Post alerts** (D-106, D-147 point 2): `notify` needs an active alert for an author and `fetch`
  of the post at delivery.
- **A subsystem's profile** (D-183, D-441): listing parts' posts is a G7 effect (`posts`) on the
  account's own devices; other accounts see a subsystem's profile list only posts they may `fetch`
  on their own, and (Q47, owner) only the subsystem's own posts there (D-452).
- **Polls** under posts: the post's audience decides voting (D-081); voter identities are a field
  readable only by the voter's own account (D-086).

Slices 1–3 (§6) cover the chat side, where every D3 finding sits. Journal objects join in slice 4.

### 2.12 Every current rule, and its gate

"W" marks a widening rule (it opens something); every W sits inside one gate.

| Rule | Decision | Gate | W |
| --- | --- | --- | --- |
| Messages always sent as members; internal, shared, DM spaces | D-006 | G2 (space kind) | |
| Asides: only the sending system sees them | D-010, D-160 `aside` | G4; G5 for writing one | |
| Chosen-member audience on a message (soft, in-system) | D-010, D-265 | G4 (account), G7 (members) | |
| Channel roles and overrides, guests of one channel | D-047, D-160 | G2, G5 | W (guest, channel allow) |
| Owner and admins do everything; DM participants too | D-047, D-160 | G2, G5 | W |
| Owner/admin are still read-only in a closed chat | D-271 | G6 | |
| Only the author edits; `manage` moderates | D-073 | G5 | |
| Threads inherit the root channel's permissions | D-047, `root_sql` | G2 via G3's root | |
| A thread is as private as its parent | D-147 (1) | G3 | |
| Notifications follow current visibility; re-judged at delivery | D-147, D-449 | all, twice | |
| Post alerts re-judged at delivery | D-106, D-147 (2) | G2 audience, G4 | |
| Author cards and pronouns | D-147 (3), D-101, D-176 | derived (F2) | |
| Space permissions F5.11: attach, poll, aside, invite, history | D-133, D-160 | G5 (bits) | W (implied defaults) |
| History before joining | D-133, D-160 | G4 (and G3 per ancestor) | W (`history` permission) |
| Member names display setting | D-133, D-160 | derived card (F10) | |
| Fronting status shared with a space | D-133, D-160 | reveal pipeline (F3) | |
| Kept chats for one member | D-098 | G7 | W (nobody listed = open) |
| Kept chats only in DM spaces | D-155 | G7 | |
| Subsystem inclusion downward | D-110 | G7 | W |
| Members' private chats in own space go by recorded front | D-097, D-155 | G7 (device + `CurrentView`) | |
| Clear chat cutoff | D-097 | G7 (`find`) | |
| Chat exclusions; hard where declared | D-189, D-264 | G7 | |
| Relations widen message audiences only via `see_messages` | D-265 | G7 | W |
| Relation effects `see`, `act`, `inseparable` | D-188 | G7 | W (`see`, `act`) |
| Blends widen by default | D-269 | G7 | W |
| Remaps and lineage | D-186, D-187, D-270 | G7 | W (heirs) |
| Unattributed speech needs an open chat | D-272 | G7 | |
| Closed chats are read-only, with a reason | D-271 | G6 | |
| Soft-deleted thread parent leaves it open | D-273 | G3, G6 | |
| Threads nest at most 32 levels | D-442 | G3 (read), G5 (create) | |
| Ownership at ingest; payload ids own | D-119, D-123 | G0 | |
| Blob reads need having or reading the file | D-119 | derived (F2) | W (any referencing object) |
| Restore window re-pushes | D-057, D-123 | G0 then all | |
| Special channels owner-only | D-132, D-162 | G2 | |
| Poll eligibility is the parent's audience; votes account-scoped | D-081, D-086 | G4, G5 | |
| Typing relay opt-in | D-087, NOTIFICATIONS §5.7 | G5 (`live`) | |
| Read receipts opt-in both ways | D-131, D-157 | G5 (`live`), G4 clamp | |
| Read marks never leave the account | SYNC §4.2, NOTIF §5.8 | G4 | |
| Scoped search uses the recorded Body front | D-114 | G7 (`find`) | |
| Post audiences incl. friends/following, buckets | D-101, D-115, D-129 | G2 (journal) | W (alternatives) |
| Quotes borrow the quoted audience | D-127 | G3 (journal) | |
| Profile parts only narrow | D-101 | G4 (journal) | |
| Subsystem profile lists parts' posts | D-183, D-441, D-452 | G7 (own), G2/G4 (others) | |
| Operator suspension | D-167 | G1 | |
| Identity version gate | D-185 | G1 | |
| Exports pack only what the account may read | D-119 | `export` = G0–G4 | |
| Windowed replicas leave the same ops out | D-075 | delivery, not access | |

### 2.13 Rules that do not fit cleanly (flags)

- **F1 Own content.** "Your own ops always come back to you" and "you can fetch your own messages
  in a channel you can't view" is a widening that G3 and G4 must also honour (an own aside, an own
  pre-join message). It is kept in G2 as an explicit `own` flag that G3/G4 read, and nowhere else.
  The product rule is Q48.
- **F2 Derived objects are existential.** A blob is readable if *any* object that references it is
  (or its uploader or holder, D-119); an author card shows where *any* surface already shows the
  name (D-176). That is an OR over objects, not over gates. It lives in one derived-object gate:
  `can(s, fetch, blob) = held(s, blob) ∨ ∃ o refs blob: can(s, find, o)`. The fast path keeps a
  `blob_ref` index; the differential test checks the OR.
- **F3 Reveals are time-shifted.** Follower front views, space front views (D-133) and member
  states reach viewers only at reveal times (NOTIFICATIONS §5). `can` answers "may this viewer ever
  see member X at this ceiling"; *when* stays with the reveal pipeline and its own property test
  (`follower_surfaces_only_change_at_reveal_times`). Not moved into the evaluator.
- **F4 Rates are not access.** Slow mode, rate limits and file quotas (D-167) answer "later" or
  "too much", not "may". They stay where they are.
- **F5 Pending is not Deny.** Holds are a sync-engine answer; the evaluator returns `Pending` and the
  engine owns retry caps (D3 `64734a03`).
- **F6 Wants are not access.** Notification preferences, mutes, `inbox.shows` filter after `can`.
- **F7 Devices-only views** (Read as, stage 5) never reach the server.
- **F8 Encryption** (track E) does not change who may receive what; it changes what the server can
  read. Space key epochs (E5) must follow this model: a lost `receive` on a space rotates its epoch.
- **F9 Typing and receipts consent** sit in G5 though they are not permissions; they are per-action
  conditions with no widening.
- **F10 Member-name display** is a card rendering choice, not access.

---

## 3. The reference evaluator

### 3.1 What it is

`chorus_core::access::reference` — pure Rust in `chorus-core`, no IO, no clock, no randomness, no
SQL, no caching. It is written for **obviousness, not speed**: whole-world input, one function per
gate, plain loops, and the AND at the top. It is THE definition of access. The server, the clients
and any fallback are tested against it; when they disagree, the reference is right unless a
decision says otherwise, and then the reference is changed first, in its own commit, with the D-
row.

```rust
pub struct World {                          // everything, as the projector would hold it
    pub accounts: BTreeMap<AccountId, Account>,       // kind, suspended, identity level
    pub spaces: BTreeMap<SpaceId, Space>,             // kind, owner, roles, deleted, sharing
    pub members_of: BTreeMap<(SpaceId, AccountId), Membership>, // role, present, joined_at (server clock)
    pub space_overrides: Vec<Override>,  pub channel_overrides: Vec<Override>,
    pub channels: BTreeMap<ChannelId, Channel>,       // space, kind, parent_message, special, member_ids, archived, deleted
    pub messages: BTreeMap<MessageId, Message>,       // channel, account, visibility, authors, segments, received_at, deleted
    pub erased: BTreeSet<String>,                     // ids the log has seen and purge erased
    pub seen: BTreeSet<String>,                       // every entity id the log has ever seen
    pub polls: …, pub reactions: …, pub attachments: …, pub blobs_held: …,
    pub posts: …, pub follows: …, pub buckets: …, pub profiles: …,
    pub identity: BTreeMap<AccountId, identity::Config>,  // fed to the resolver
    pub fronts: BTreeMap<AccountId, identity::Counted>,   // recorded, at `at`
    pub prefs: BTreeMap<(AccountId, String), Value>,      // chat_exclude:, chat_hidden:, share_typing, …
}

pub struct Subject<'a> { pub account: &'a str, pub principal: Principal, pub members: Members }
pub enum Object { Space(String), Channel(String), Message(String), Poll(String), Attachment(String),
                  Blob(String), Post(String), Profile(String), Part(String, String), ReadMark(String), Unknown(String) }

pub fn can(w: &World, s: &Subject, a: Action, o: &Object, at: i64) -> Answer {
    shape(w, s, a, o)?;          // G0
    standing(w, s, a)?;          // G1
    let own = reach(w, s, a, o)?;   // G2, returns the own-content flag (F1)
    chain(w, s, a, o, own)?;     // G3
    item(w, s, a, o, own)?;      // G4
    right(w, s, a, o)?;          // G5
    state(w, s, a, o)?;          // G6
    identity(w, s, a, o, at)?;   // G7: calls identity::access::{server_chat_policy, may_speak, audience}
    Answer::Allow
}

pub fn judge_write(w: &World, author: &str, op: &Op, at: i64) -> Answer;  // §2.10: fold, diff, can() per effect
pub fn receives(w: &World, account: &str, op: &Op, at: i64) -> bool;      // can(receive, subject(op))
```

Writing rules for the reference:

1. One function per gate, each under ~80 lines, each with a doc comment naming its D- rows.
2. No shared helper with the fast path except the data types, `op`, `model` (the fold devices use),
   `perms::resolve` (the permission levels, already the clients' mirror and property-tested
   against the SQL), and the identity resolver (stage 1–4). Everything else is written again.
3. No early-outs for speed. The chain walk is a `loop` over `w.channels`/`w.messages` with a
   `BTreeSet` for cycles and a hop counter for D-442.
4. Every `Deny` carries the code and text the server must send.

### 3.2 How the world is built

The reference must not trust the server's projection, or it would only re-check the server's own
mistakes. In tests the World is built **from the op log the server accepted**, folded with core's
`model` (the same fold every device runs), plus the facts only the server can know, passed in
explicitly: each op's server `received_at`, server join times, the recorded fronts at server time,
purge records. This keeps core pure (AGENTS.md) and means a projection bug in `project.rs` shows up
as a difference too.

### 3.3 Exports to clients

The clients already call core for permissions (`spacePerms`, `space_perms`) and the resolver. The
reference's `can` for the subject's own account (which controls to show, which chats to list) is
exported the same way (wasm `access`, UniFFI `access`), so a client never re-derives a rule either.
Clients may cache answers; they may not compute them.

---

## 4. The fast path

### 4.1 The effective-access table

A server table, derived (rebuildable from projections, never a source of truth), one row per
account that has any reach to a channel or thread:

```sql
CREATE TABLE access_grant (
  account_id   TEXT NOT NULL,
  channel_id   TEXT NOT NULL,          -- root channel or thread channel
  space_id     TEXT NOT NULL,
  root_id      TEXT NOT NULL,          -- the chain's root channel (G3)
  depth        INTEGER NOT NULL,       -- 0 for a root (D-442)
  reach        TEXT NOT NULL,          -- owner | admin | dm | member | guest   (G2, informative)
  rights       INTEGER NOT NULL,       -- bitmask: view send react thread pin manage attach poll aside (G2+G5)
  space_rights INTEGER NOT NULL,       -- invite history (space-only)
  chain_ok     INTEGER NOT NULL,       -- every ancestor message passes G4 for this account (G3)
  since        INTEGER NOT NULL,       -- history floor: received_at ≥ since (G4); i64::MIN with `history`
  until        INTEGER,                -- NULL while reach holds; the server time it ended (Q51)
  state        TEXT,                   -- NULL open | archived | deleted | space_deleted | parent_erased | gone (G6)
  rule         INTEGER NOT NULL,       -- ACCESS_RULE_VERSION that wrote the row (K7)
  PRIMARY KEY (account_id, channel_id)
) WITHOUT ROWID;
CREATE INDEX access_grant_channel ON access_grant(channel_id, account_id);
```

Rows with `until` set are kept (rights 0) so a later reader can tell "lost access at T" from "never
had it" for Q51, and so a digest invalidation can name who changed.

### 4.2 The chat view cache (G7, sparse)

```sql
CREATE TABLE access_chat (
  account_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  kept       TEXT NOT NULL,   -- open | members:<json> | closed   (ChatPolicy.kept)
  speakers   TEXT NOT NULL,   -- open | except:<json> | members:<json> | closed
  shown_now  INTEGER NOT NULL,-- ChatAccess.visible by the recorded front, for `find`
  alerts_now TEXT,            -- members whose `present[chat_alerts]` makes a kept ping ring now
  front_seq  INTEGER NOT NULL,-- the account's front revision it was computed at
  rule       INTEGER NOT NULL,
  PRIMARY KEY (account_id, channel_id)
) WITHOUT ROWID;
```

Only chats whose policy is not `Open/Open` have a row (D-098 chats, chats with an exclusion, a
thread under either). A missing row means open. This keeps a front change cheap: it touches only
the switching account's restricted chats.

### 4.3 Who maintains it, and when

The projector (`project.rs`) recomputes rows **in the same transaction** that applies the input op.
The recompute is done by one module, `access::maintain`, which takes "this input changed" and
rewrites the affected rows from projections:

| Input change | Rows recomputed |
| --- | --- |
| `space.join` / `space.leave` / `space.set_role` / guest grant (`refresh_guest`) | that account × every channel and thread in the space |
| `space.set_permission`, role definitions, space kind/owner | every account in reach × every channel in the space |
| `channel.set_permission` on C | every account in reach × C and its thread subtree |
| `channel.create` (root) | every account in reach × C |
| `channel.create` (thread under M) | every account in reach × the new thread (copy root rights, compute `chain_ok`) |
| message visibility change, delete/restore, erase of a message **that has threads under it** | every account in reach × that subtree |
| channel archive / delete / restore, space delete | `state` for the subtree |
| `front.change` (recorded) | `access_chat` rows of that account only |
| `chat_exclude:`, `member_subsystem:`, relation, composition, remap prefs | `access_chat` rows of that account |
| `channel.set` changing `member_ids` | `access_chat` rows of both accounts for C and its subtree |
| `share_typing` / `share_reads` | none (read directly; `live` checks them per frame) |

A plain message (send, edit, react) changes **no row**. Its own visibility and history are checked
per message (§4.4). Every row change also calls the one digest-invalidation hook for
(scope, account) (SCALING G3) and the re-scope frame sync already sends after permission ops
(SYNC §4.2).

### 4.4 The one SQL generator

What cannot be precomputed is the per-message part of G4 (the leaf message's aside rule and history
window, liveness). It is **one** generator, the only SQL in the server that may mention message
visibility, `received_at` against a join, `access_grant` or `access_chat`:

```rust
/// SQL boolean: may `account` take `action` on the message row aliased `m`?
pub fn message_sql(account: &str, m: &str, action: Action) -> String {
    // EXISTS (SELECT 1 FROM access_grant g
    //          WHERE g.account_id = {account} AND g.channel_id = {m}.channel_id
    //            AND g.until IS NULL AND (g.rights & VIEW) AND g.chain_ok AND g.rule = {RULE}
    //            {state clause for the action}                     -- G6
    //            AND ({m}.account_id = {account}                    -- own (F1)
    //                 OR (public({m}.visibility) AND {m}.received_at >= g.since)))   -- G4
    // {AND {m}.deleted_at IS NULL for fetch/find/notify}
    // {AND NOT EXISTS (SELECT 1 FROM access_chat k WHERE … AND NOT k.shown_now) for find/notify}
}
pub fn channel_sql(account: &str, c: &str, action: Action) -> String;   // the same without the leaf
```

Cost per message: one primary-key probe into `access_grant` and, for front-aware actions, one into
`access_chat`; no recursion anywhere on a read path. The chain walk exists only in
`access::maintain` (once per thread creation or ancestor change) and in the reference.

### 4.5 Every reader joins it

| Reader | Today | After |
| --- | --- | --- |
| Sync live fan-out, catch-up, backfill (`visibility::visible_with`, `backfill_for_public_send`) | per-kind payload rules, recursive CTEs | `receives(account, op)`: `subject(op)` then `message_sql`/`channel_sql` (`receive`) |
| Digests (`visible_digest_in`, `visible_page`) | the same rule, batched | same, batched by subject |
| REST (`messages::list/one/thread/revisions/channels`, `spaces::authors`) | `readable()`, `visible_message_sql` | `message_sql(fetch)`, `channel_sql(exist)` |
| Search, context, cards, blob reads (`search_view::CurrentView`, `blobs::can_read`) | Rust recursion with its own rules | `message_sql(find)`; blobs via `blob_ref` + `find` (F2) |
| Read receipts (`receipts::eligible_space`, `upto_for`) | `perms::can` + `visible_message_sql` | `channel_sql(live)` + `message_sql(fetch)` for the clamp |
| Typing (`app/typing.rs`) | `channel_visible` | `channel_sql(live)` |
| Notification enqueue (`activity::on_op`, poll nudges) | `op_visible_to` + `kept_answer` | one join over `access_grant` by channel for all recipients, `access_chat` for kept and excluded |
| Notification delivery (`activity::process_due`) | partial re-checks | the same predicate, in the delivery transaction (D-449) |
| Polls (`polls::vote_denied/close_denied/nudge_denied/can_read`) | own SQL | `judge_write` / `message_sql(fetch)` |
| Ingest (`perms::write_decision`, `read_only`, `private_chat`, `related_write_allowed`, `foreign_space`) | many functions, payload-keyed | `access::judge_write`: `subject`, `effects`, gates in order |
| Exports (`exports.rs`) | per-table filters | `message_sql(export)` |

### 4.6 Ordering: front changes, notifications and digests

- **Same transaction.** A `front.change` is projected, `access_chat` is rewritten for that account,
  and pending notifications it affects are re-judged, all in the ingest transaction. SQLite has one
  writer, so any delivery transaction that starts after the commit sees the new front.
- **Delivery is the decision point.** `process_due` re-runs the `notify` predicate inside its own
  writer transaction and marks a row delivered or cancelled there. A push already handed to the push
  service before a later front change is not recalled; that window is the length of one delivery
  transaction (milliseconds).
- **The recorded front is the server's.** A switch made offline counts from when it reaches the
  server (D-155, IDENTITY §1.2). A ping that rings before a late switch arrives is correct by the
  rules; whether kept-chat pings should wait a short settle time is Q50.
- **Digests and views.** A row change invalidates the (scope, account) digest in the same
  transaction; the version stamp (`rule`) on every derived row means a binary with a different
  `ACCESS_RULE_VERSION` never trusts rows it did not write (r7 Opus 8, applied to this table and to
  `scope_digest`).

### 4.7 Cost

**Size.** The 2 M-op seed (D-164 shape: 500 accounts, 1,500 devices, about 1,124 spaces: 500
internal, the rest clubs of a friend group, two-account DMs and three-account crews, one channel
each, few threads) gives about 500 + 1,900 ≈ **2,400 `access_grant` rows** (≈ 150 KB) and a few
hundred `access_chat` rows. A heavy realistic world (500 accounts × 15 spaces × 40 channels and
threads) is ≈ **300 k rows** (≈ 25 MB with the index), well inside one SQLite file.

**Write amplification.** In the seed, ≥ 95 % of the 2 M ops are messages, reactions and edits:
zero rows each. Over the seed's whole history, table writes are bounded by setup ops: about
1,124 space creations × members + joins ≈ **5 k row writes in total**, against 2 M message inserts
that already write ~6 rows each (message, authors, FTS, `message_time`, digest delta). Worst single
op in a heavy world: a `space.set_permission` in a 50-account space with 200 channels and threads =
10 k rows, about 20–40 ms in one transaction; rare and admin-only. A front change: 0–20 rows.
A thread creation: one row per account in reach (≤ 50).

**Reads.** Today a nested-thread check costs two recursive CTEs per question, inlined several times
per `one_sql` (r7 Opus 2, Hydrogen 6); after, one PK probe. Notification fan-out for a message
becomes one indexed scan of `access_grant_channel` for its channel.

**Rebuild.** After restore, migration or a rule-version change, `access::maintain::rebuild` walks
spaces and writes every row from projections (set-based per space). Seed: well under a second.
Heavy world: estimated ≤ 5 s, counted inside SPEC §9's "rebuild all projections from a 1 M-op log
≤ 60 s". At boot, a mismatched `ACCESS_RULE_VERSION` in `server_meta` triggers the rebuild **before
the server serves** (readers would otherwise deny everything, which fails closed but looks broken).
The table is registered in the data-location registry (D-443) as derived, holding ids only, no user
content; purge deletes rows for purged channels.

**Budgets (SPEC §9).**

| Budget | Effect | How it is checked |
| --- | --- | --- |
| Ingestion ≥ 2,000 ops/s | messages: no table writes; per-recipient enqueue checks get cheaper | `perf.rs` `ingest_rate` unchanged or better |
| Reconnect after 7 days, 5,000 ops, ≤ 10 s | catch-up filter is a probe per op instead of CTEs | `perf.rs` catch-up bench at depth 0 and 32 |
| Rebuild 1 M ops ≤ 60 s | + ≤ 5 s | `perf.rs` `rebuild_access` |
| Switch visible on other devices ≤ 1 s | front change + ≤ 20 rows in the same transaction | `perf.rs` `front_change_kept_chats` |
| New: any read check ≤ 50 µs p95 at 300 k rows, any depth ≤ 32 | the probe | `perf.rs` `access_probe_deep` |

---

## 5. Strict testing

This section is the point of the design. Four nets, each catching what the others miss.

### 5.1 (a) The differential property test

`crates/chorus-server/tests/access_differential.rs`, with `proptest` (already pinned, `"1"`).

**Worlds.** A generator builds a small world and a random op sequence:

| Dimension | Range |
| --- | --- |
| Accounts | 2–4: one system (3–6 members, one a subsystem with a nested subsystem), one person, optionally a guest and a stranger |
| Spaces | the internal space of each account, 1–2 shared, 0–1 DM |
| Channels | 1–3 per space, one special (Notes) sometimes |
| Threads | chains of length 0–4 usually, plus one strategy that builds to 31–33 levels (D-442 edge) |
| Messages | public, `system_only` aside, `members` audience; some with attachments, polls |
| Overrides | channel and space × account, role, `everyone` × allow, deny, both (every level of D-160) |
| Roles | `member`, `read_only`, `admin`, one custom role |
| Membership | joins, leaves, rejoins, role changes, guest grants and removals, `history` on and off |
| Fronts | `front.change` for the system (members in and out of Body, co-conscious) |
| Kept chats | `member_dm` with `member_ids` naming a member or a subsystem; `chat_exclude:` prefs; one explicit-exclusion space rule (D-264) |
| State | deletes, restores, archives, channel and space deletes, purges (erase) |
| Arrival | each device's ops are causal; the server receives them **interleaved and permuted** (edits before sends, reactions before messages) |
| Hostile ops | payload ids that disagree with the entity, empty-string or foreign authors, repeat sends with new ids, restore-window ops, ops on hidden objects, unknown ids |

**Steps.** For every op in the sequence: push it through the real `ingest::accept`; then, against the
reference World built from the accepted log (§3.2), assert:

1. **Ack:** the server's `Allow` / `Deny(code, text)` / `Pending` equals `judge_write` exactly,
   code and text included.
2. **Matrix:** for **every** account × **every** object (all ids in the world, plus erased ids and
   two never-seen ids) × **every** action of §1.2, the fast path's answer equals `can`. The fast
   path is asked through its own entry points (`message_sql`/`channel_sql` evaluated in one
   batched query per action), not through the reference.
3. **Surfaces, through the real readers** (the caller matrix, run on random worlds):
   - sync: the op ids a fresh catch-up sends each account, the live fan-out of this op, backfill
     after a late send, and both digest paths, each equal to `{op : receives(account, op)}`;
   - REST: `messages::list` per channel, `one`, `thread`, `revisions`, `spaces::authors`;
   - search: a search for a token planted in every message, context neighbours, cards, blob reads;
   - notifications: rows queued by this step, and `process_due` run at this step's clock, equal to
     `can(notify)` at enqueue and at delivery;
   - live: typing relay and receipts frames for a synthetic start and read in every channel;
   - polls: vote, close, nudge answers; exports: the bundle's message ids.
4. **Hidden equals unknown:** for each object a subject may not `exist`, every answer the subject
   can observe (ack code and text, REST status, search count, retry hint) equals the answer for a
   never-seen id (rule K5).
5. **Rebuild equality:** every 10th step, `access::maintain::rebuild` into a scratch table and
   compare row for row with the incrementally maintained one.

**Shrinking.** proptest shrinks the op sequence (drop ops, simplify payloads, shorten chains) and
the world (drop accounts, members, channels). The failure prints the seed, the minimal sequence as
JSON, and the first differing `(account, object, action)` with both answers and both gate traces
(the reference returns which gate decided).

**Seeds and budgets.** Failures persist to `tests/access_differential.proptest-regressions` and, as
JSON, to `fixtures/access/regressions/<name>.json`; both replay first, forever. In
`scripts/verify.py` (full and `--changed` when `chorus-core/src/access`, `identity`, `perms`,
`model`, or any reader in §4.5 changed): 64 cases × ≤ 40 steps, a hard 60 s wall budget (cases
stop when it runs out, at least 16 must complete). Nightly (`scripts/access-nightly.py`, the owner
runs it as a scheduled task, AGENTS.md: agents don't install services): 4,000 cases × ≤ 120 steps,
30 minutes, seed derived from the date and printed. Q52 asks the owner to accept the gate cost.

### 5.2 Drift: what the first run will find, and how it is triaged

Slice 1 runs this test against **today's** readers. It will disagree. Each difference is triaged:

| Class | Meaning | What happens |
| --- | --- | --- |
| Leak | the server allows what the reference denies | **fixed in the slice that finds it**, never listed; the finding becomes a named regression case |
| Over-denial | the server denies what the reference allows | fixed, or listed in `fixtures/access/known_drift.json` with a reason and a slice that will remove it |
| Reference wrong | the reference misreads a decision | the reference is fixed in its own commit citing the D- row |
| Undecided | the decisions don't say | the narrower answer is used, an `OPEN_QUESTIONS.md` row is added (number from the ledger), and a D- row records the default |

The known-drift list can only shrink: the test fails on any difference not listed **and** on any
listed entry that no longer reproduces (so a fix must delete its entry).

### 5.3 (b) Conformance fixtures

`fixtures/access/*.json`: `{world, queries: [{subject, action, object, at}], answers}` generated
by the reference (`cargo run -p chorus-core --example access_fixtures`), covering every gate's
boundaries and every regression case of §5.5, plus the validation cases r7 found missing
(`fixtures/validate/`: `subject_mismatch`, non-empty authors). The wasm and UniFFI test suites load
them and call the exported `access::can`; any Kotlin or TypeScript fallback would have to pass them
too (SYNC §9). A fixture is regenerated only with a D- row that changes the rule.

### 5.4 (c) The D-443 source scan, and the caller matrix

`crates/chorus-server/tests/access_choke_point.rs` scans `crates/chorus-server/src/**/*.rs` and
`crates/chorus-core/src/**/*.rs` and fails when any of these appears outside the allow-list:

| Pattern | Allowed in |
| --- | --- |
| `channel_permission`, `space_permission`, `space_member` with `is_present`/`joined_at` in a read | `access/`, `project.rs` (writes), migrations |
| `json_extract(…visibility…'$.mode')`, `PUBLIC_MESSAGE_SQL`, `received_at >=` against a join | `access/sql.rs` |
| `parent_message_id` walks, `WITH RECURSIVE` over channels | `access/maintain.rs`, the reference |
| `access_grant`, `access_chat` | `access/` |
| `perms::can`, `can_sql`, `visible_message_sql`, `op_visible_to`, `kept_answer`, `private_chat` | removed in slice 3; until then the allow-list names their current modules and shrinks |
| `server_chat_policy`, `may_speak`, `Kept::`, `Speakers::` | `access/`, `identity/` |
| `audience_sql`, `bucket_assignment` in a read | `access/` (slice 4) |

The caller matrix (`tests/access_callers.rs`) is a table naming every reader of §4.5 with a closure
that drives it, run on a fixed world and each regression world; adding a reader without a row fails
the scan, because new readers must import `access::` and the scan lists importers.

### 5.5 (d) Every D3 finding as a named regression case

The mechanisms:

- **K1** one `subject(op)`: the projected entity, never a second payload field (G0).
- **K2** judge the effect: fold, diff, check every effect with the stored attribution (§2.10).
- **K3** one chain gate, precomputed in `access_grant.chain_ok`; no recursion on any read path;
  depth cap at creation.
- **K4** `notify` re-judged inside the delivery transaction; the payload (title, names) rebuilt from
  current state at delivery.
- **K5** refusal = first failing gate; hidden answers exactly like unknown.
- **K6** `Pending` only for a never-seen subject; seen-and-erased is refused; device hold cap.
- **K7** every derived row stamped with its rule version.
- **K8** the generator distinguishes soft delete, archive, restore and erase.
- **K9** typed policies: no list where "empty" could mean "everyone".
- **K10** fixtures from the reference.
- **K11** caller matrix plus source scan: a reader that does not join the table cannot exist.
- **K12** batch paths (backfill, digests) index by subject, so every way of keying an op is found.

| Finding | What went wrong | Killed by | Named case (`access_differential` / fixture) |
| --- | --- | --- | --- |
| r5 Astra 1 | edit authorized against payload `message_id`, applied to entity | K1 | `reg_r5a1_edit_judged_on_entity` |
| r5 Astra 2 | an attribution field the projector ignores authorized a write | K2 | `reg_r5a2_ignored_field_never_authorizes` |
| r5 Astra 3 | second-level thread lost the root channel's denial | K3, G2 on root | `reg_r5a3_nested_thread_keeps_root_denial` |
| r5 Astra 4 | poll nudge rang from an excluded chat | K4, G7 | `reg_r5a4_nudge_silent_in_excluded_chat` |
| r5 Astra 5 | queued notification delivered after the chat closed | K4 | `reg_r5a5_delivery_rejudges_closure` |
| r5 Astra 6 | spec said an empty speaker list is unrestricted | K9 | `reg_r5a6_empty_list_is_nobody` |
| r6 Astra 1 | historical mismatched edit synced by payload message | K1 | `reg_r6a1_historical_mismatch_by_entity` |
| r6 Astra 2 | lost `view` between queue and delivery still delivered | K4 | `reg_r6a2_revoke_between_queue_and_delivery` |
| r6 Astra 3 | private ancestor stopped protecting deep threads | K3 | `reg_r6a3_aside_ancestor_any_depth` |
| r6 Astra 4 | edit before its send introduced an excluded speaker | K6, K2 | `reg_r6a4_edit_before_send_held` |
| r6 Astra 5 | LWW loser fields left words under an excluded author | K2 | `reg_r6a5_lww_loser_judged_as_lost` |
| r6 Astra 6 | repeat send changed a message in a read-only chat | G0 create-only | `reg_r6a6_repeat_send_refused` |
| r6 Astra 7 | queued nudge named a member no longer kept | K4 | `reg_r6a7_nudge_rejudged_members` |
| r6 Astra 8 | moderator's aside check used an unrelated `target_id` | K1, G5 | `reg_r6a8_moderator_cannot_touch_aside` |
| r6 Astra 9 | tests removed rows instead of soft-deleting parents | K8 | `reg_r6a9_soft_vs_erased_parent` |
| r6 Astra 10 | 33-level chain lost root permissions | K3, D-442 | `reg_r6a10_depth_cap_refuses_create` |
| r6 Astra 11 | digests from the old rule trusted after upgrade | K7 | `reg_r6a11_rule_version_invalidates` |
| r6 Hydrogen 1 | `poll_close`/restore mismatched id leaked through sync | K1 | `reg_r6h1_poll_close_by_entity` |
| r6 Hydrogen 2 | empty-string author bypassed an exclusion | G7 (nobody), G0 | `reg_r6h2_empty_author_is_nobody` |
| r6 Hydrogen 3 | one-hop aside and history checks under nested threads | K3 | `reg_r6h3_history_ancestor_any_depth` |
| r6 Hydrogen 4 | read-only answered before view, leaking hidden state | K5 | `reg_r6h4_hidden_closed_is_forbidden` |
| r6 Hydrogen 5 | out-of-order edit bypassed the speaker rule | K6, K2 | `reg_r6h5_edit_before_send_kept_chat` |
| r7 Opus 1 | search recursion: stack overflow on a deep chain | K3 (no read recursion; reference loops) | `reg_r7o1_deep_chain_no_recursion` |
| r7 Opus 2 | uncapped walks on hot paths | K3, budgets | `perf.rs access_probe_deep` |
| r7 Opus 3 | edit after purge held forever | K6 | `reg_r7o3_edit_after_purge_refused` |
| r7 Opus 4 | repeat send judged on its payload in sync | K2 (receive by stored state), G0 | `reg_r7o4_repeat_send_receive_by_stored` |
| r7 Opus 5 | refusal order told hidden from unknown | K5 | `reg_r7o5_hidden_equals_unknown` |
| r7 Opus 6 | no fixtures for new validation rules | K10 | `fixtures/validate/subject_mismatch.json` |
| r7 Opus 7 | `message_subject` fell back where the projector does not | K1 | `reg_r7o7_empty_entity_no_fallback` |
| r7 Opus 8 | digest rule stamp fooled by a rollback | K7 (per row) | `reg_r7o8_rollback_rows_untrusted` |
| r7 Hydrogen 1 | repeat send: aside leak, divergence, related-write bypass | G0, K2 | `reg_r7h1_repeat_send_aside_and_channel` |
| r7 Hydrogen 2 | search stack overflow (same as Opus 1) | K3 | `reg_r7o1_deep_chain_no_recursion` |
| r7 Hydrogen 3 | live receipts and typing skipped the ancestor walk | K11, one generator | `reg_r7h3_live_frames_respect_chain` |
| r7 Hydrogen 4 | `unknown_parent` forever (purge, dismissal, default trait) | K6, device cap | `reg_r7h4_hold_ends` |
| r7 Hydrogen 5 | backfill missed a reaction keyed by `target_id` | K12 | `reg_r7h5_backfill_by_subject` |
| r7 Hydrogen 6 | O(N × depth) recursion on hot paths | K3 | `perf.rs access_probe_deep` |
| r7 Hydrogen 7.1 | ad-hoc `read.*` subject | K1 | `reg_r7h7a_read_mark_subject` |
| r7 Hydrogen 7.2 | NULL `space_id` edges | G0 (damaged fails closed) | `reg_r7h7b_null_space_fails_closed` |
| r7 Hydrogen 7.3 | `Kept::Members → Open` nudge title stale | K4 (payload rebuilt) | `reg_r7h7c_nudge_title_current` |
| r7 Hydrogen 7.4 | no fixtures for new core rules | K10 | `fixtures/access/*` |
| r7 Hydrogen 7.5 | matrices skipped readers and kinds | K11, generator covers all kinds | `access_callers.rs` |

Most of these are already fixed on D3 by point fixes. Under this design each would have been a
differential-test failure on the commit that introduced it, and each stays a named case so it can
never come back.

---

## 6. Migration plan

Each slice ships on its own, keeps `verify.py` green, and leaves the server no worse.

**Before slice 1: merge D3.** Recommendation: finish D3's round-8 review and merge it on the
integration branch when it has no blocker; do **not** run further D3 rounds for access-class
findings. Reasons: D3 carries owner decisions (D-271, D-272, D-273, D-442) and real fixes users need;
its `ancestry.rs` is already one walk, which slice 2 replaces; building slice 1 on an unmerged branch
another lane is working in would fork the code twice. Any access-class finding after the merge is
written as a regression case in slice 1 instead of a point fix (D-451).

**Slice 1 — the reference and the differential test against today's server.**
- `chorus-core/src/access/` with `reference.rs` (gates, `can`, `judge_write`, `receives`),
  `subject.rs`, `effects.rs` (the fast per-kind effects, tested against the reference's generic
  diff), exports through wasm and UniFFI, `fixtures/access/`.
- `tests/access_differential.rs` driving today's readers through the real entry points, the
  known-drift list, the 41 named regression cases, the source scan with today's allow-list.
- Triage the drift (§5.2). Leaks are fixed here. Expected size: a few hundred lines of reference,
  a generator of similar size; the drift list is the slice's main output.
- No migration, no behaviour change for honest use.

**Slice 2 — the table and the readers, one at a time.**
- Migration (number reserved from the ledger when the slice starts): `access_grant`, `access_chat`,
  `blob_ref`; `access::maintain` in the projector; rebuild at boot on rule mismatch; registered in the
  data-location registry.
- Switch readers in this order, one commit each, the differential test green after each: ingest
  (`judge_write`), sync and both digests, notification enqueue and delivery, REST reads, search and
  blobs, receipts and typing, polls, exports. Each switch removes that reader's entry from the
  scan's allow-list.
- Benches of §4.7 added with the first switch; the 2 M seed load run repeated at the end.

**Slice 3 — delete the old copies.**
- Remove `perms::can_sql`/`one_sql` from readers (the permission levels stay in core), the
  `visibility.rs` rules, `search_view`'s walk, `receipts`' and `typing`'s checks, `perms::read_only`,
  `private_chat`, `related_write_allowed`, `foreign_space` (folded into G0), `identity_load`'s
  shared-write SQL. The allow-list shrinks to `access/`, `project.rs`, migrations.
- DATA_MODEL, SYNC, API and NOTIFICATIONS point at this document for every access rule.

**Slice 4 — journal objects.** Posts, profiles, parts, follows, buckets, post alerts, subsystem
profiles (D-452), blobs and cards fully (F2) into the reference and the table (`audience_grant`
per viewer × owner account for follow-derived modes). Same pattern: differential first, then switch.

**Track E (encryption)** consumes `access_grant` for space key epochs (F8): a row losing `receive`
is the trigger to rotate.

---

## 7. Questions for the owner

Each has a default the implementation uses until answered; none blocks slice 1. Numbers reserved
in the shared ledger.

| # | Question | Recommended default |
| --- | --- | --- |
| Q48 | If you can no longer view a channel (a permission changed) but are still in the space, can you still open **your own** messages there? Today: yes on REST and on your devices; the other surfaces each answer it their own way. | **Yes**, your own words stay readable to you (and exportable) while you are in the space; not after you leave it. Search follows the same rule. |
| Q49 | A guest of one channel (an outside account given that channel only): does the space's "history from when they joined" setting apply to them? Today: no, a guest sees the channel's whole history. | **Keep today's**: a guest share is a deliberate grant of that channel, history included. |
| Q50 | Private chats kept to one member ping only while that member fronts. A switch made on an offline phone reaches the server late, so a ping can ring for the old front. Wait a short settle time before such pings? | **No wait** (pings stay immediate; delivery always re-checks the front the server has). Offer a settle time later, in Advanced, if it bites. |
| Q51 | When an account loses access to a channel, what do its devices do with messages they already have? Today: nothing defined; they keep them. | **Hide, don't delete**: the server tells the devices "no longer available since T" (the table's `until`); the chat leaves the lists with a quiet note; nothing is erased from the device. |
| Q52 | The strict test costs time: about +60 s on a full `verify.py` (and on `--changed` when access code changes), plus a 30-minute nightly run on the PC. Accept? | **Yes**. |

Already answered and recorded here: Q47 (other accounts and a subsystem's profile: own profile
only, D-452).

---

## 8. Decisions recorded with this design

D-445 to D-452 in [DECISIONS.md](DECISIONS.md): the question and the reference (D-445), the gates
and refusal order (D-446), judging writes on their effect (D-447), the table and the one generator
(D-448), notifications at enqueue and delivery (D-449), the testing regime (D-450), the migration
and D3 (D-451), Q47's answer (D-452). D-453 and D-454 stay reserved and unused.
