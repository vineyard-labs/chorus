# Chorus — the access model

Status: **design, round 2, 2026-11-23** (D-445 to D-454). Round 1 (`2c288711`) was reviewed by Neon
and Hydrogen; neither signed off, and both converged on the direction this round adopts (§10 maps
every finding to its change). Owner request, 2026-11-22: "orchestrators keep breaking permissions;
make it strictly tested while still performant; spend time now to save later." The owner answered
Q48–Q52 the same day (D-449, D-450, D-453, D-454).

Designed against D3 (`t3/identity-core-resolver`) at `1db574a0`, where `ancestry.rs` is already
the single thread-parent walk with the D-442 cap.

Read with: [AGENTS.md](../AGENTS.md) (D-443), [DECISIONS.md](DECISIONS.md), [IDENTITY.md](IDENTITY.md)
§1.3, §5.7, §5.8, [NOTIFICATIONS.md](NOTIFICATIONS.md) §5, [SPEC.md](SPEC.md) §9, [SYNC.md](SYNC.md) §4.2.

---

## 0. In plain words

Every time the server lets someone see, hear about or change something, it answers one question:
**may this person do this to this thing, now?** Today that answer is spread over about fifteen
modules, each with its own copy of the rules. Three review rounds on D3 found 41 places where one
copy was right and another wrong. None of those bugs came from the server being slow; all came
from copies drifting apart and from having no independent answer to test against.

So this design does three things, in this order, and only adds speed tricks if a measurement says
it must:

1. **One definition.** The rules are written down once as nine gates checked in a fixed order
   ("may they reach the channel?", "is everything above this thread visible to them?", "is the
   chat closed?", …). The answer is yes only if every gate says yes. Every rule that opens
   something up (admins, guests, a channel allowing what the space denies, a subsystem's chat
   including everyone inside) lives inside exactly one gate, so no gate can be skipped by another
   gate's exception. That definition is a small, slow, obvious program in `chorus-core`, the
   **reference evaluator**: it reads the whole world from the op log, with plain loops and no SQL.
2. **One implementation.** Every check the server makes today moves into one server module,
   `access/`, with exactly one function or one SQL generator per question. Sync, digests, REST,
   search, blobs, receipts, typing, notifications (queued and delivered), polls, exports, SSE,
   webhooks and ingest all call it. A test scans the source and fails if any other module answers
   an access question. No new tables are needed for this.
3. **One test that never sleeps.** A deterministic property test builds random small worlds —
   spaces, threads nested to the cap, asides, every kind of override, joins, guests, fronts,
   private chats, subsystems, deletes, erasures, two devices per account with skewed clocks, ops
   arriving out of order, forged ops — and after every step compares the server's answers with
   the reference's. A difference fails the build with a seed and shrinks to the smallest world
   that shows it. Every past review finding is a named case. Differences found on the first run
   go on a list that may only shrink.

Only if a named SPEC §9 benchmark fails after step 2 does the server precompute anything, and then
in the smallest shape that fixes it (§5).

What users will notice: nothing, except the owner's two answers. **Losing view of a channel hides
everything in it, your own messages included** (your own export still has your words), and your
devices are told "no longer available since …" and hide it without deleting anything (D-453).
**A guest let into one channel sees it from when they were let in**, unless an admin also allows
them its history (D-454).

---

## 1. The question

```text
can(subject, action, object, now) -> Allow | Deny(code, text) | Pending(code, retry_after)
judge_write(subject, op, now)     -> the same, for an op (§2.11)
```

### 1.1 Subject

| Part | What it is | Source |
| --- | --- | --- |
| `account` | the account acting or reading | session or token |
| `principal` | `Device { device_id, ident_level }` (`hello.caps`, D-185), `ServerDevice` (`SERVER_DEVICE`: tallies, follow ops), or `Token { scopes, own_only }` (`read:messages` tokens read only their own messages, ancestors included) | `auth`, `hello` |
| `is_admin` | operator admin of this server (writes to the `server` scope, `emoji.*`) | `account.is_admin` |
| `members` | for a write, the members it attributes **as the projector will store them** (§2.11) | the op folded on its entity's history |
| `front` | the account's **recorded** fronts, as a history keyed by server time, so `now` selects the state: Body's `here` (exclusions), `present[access]` (inclusions), `present[chat_alerts]` (pings) | IDENTITY §1.3 stages 2–3 |

Another account's members never narrow or widen what we see (IDENTITY §1.2).

### 1.2 Actions (closed list)

| Action | Meaning | Asked by |
| --- | --- | --- |
| `exist` | may learn the object exists (listed, named, or told apart from an unknown id) | lists, guests' space name, every refusal |
| `receive` | its ops reach the account's devices | live fan-out, catch-up, backfill, both digest paths, SSE `op` events |
| `fetch` | the server returns it on a direct read | REST reads, SSE `message` events, poll reads, the receipt clamp, `reply_to` links |
| `find` | the server shows it through a front-aware surface | search, context, cards, blob reads, "All chats" (D-114) |
| `notify` | a notification about it may be queued, and later delivered | `activity::on_op`, nudges, handover, `process_due` |
| `live` | live typing or read frames about it may flow | `app/typing.rs`, `app/reads.rs`, `receipts.rs` |
| `export` | it goes into this account's export bundle | `exports.rs`, `export_job.rs` |
| `speak` | words attributed to members: send, forward, edit own; modifiers `attach`, `poll`, `aside`, `refer` (a `reply_to`/`forward_of_id`) | ingest |
| `react` | add or remove a reaction | ingest |
| `thread` | open a thread under a message | ingest |
| `pin` | pin or unpin | ingest |
| `moderate` | delete or restore others' items, archive, channel settings and permissions (`manage`) | ingest |
| `vote` | `poll.vote`; `poll_close` and `poll.nudge` map to `moderate`-like rules in G8 (§2.10) | ingest, `polls.rs` |
| `invite` | bring an account into a space | ingest, `POST /spaces/{id}/members` |
| `administer` | space name, roles, space-wide permissions, delete | ingest |
| `join_leave` | join, leave, `space.set_sharing` (each account's own) | ingest |

Appendix A maps every op kind of `op::CATALOGUE` to its action(s) and object, or to "not access"
with the reason. Appendix B maps every reader module.

### 1.3 Objects

```text
Space ─ Channel (root) ─ Message ─ Thread ─ Message ─ … (≤ 32 thread levels, D-442)
                          ├─ Attachment ─ Blob          ├─ Reaction   ├─ Poll ─ Vote, Tally
                          └─ ReadMark (own only)
Account ─ Member ─ Part         Account ─ Post ─ quoted Post …         Server (emoji, settings)
Unknown(id)    -- an id the log has never seen
Erased(id)     -- an id the log has seen and purge erased
```

A thread channel's chain runs through its parent message to the parent's channel and on to a root
channel. **The root is fixed when the thread is created** (`parent_message_id` and a message's
channel never change, D-123) and is recorded as `channel.root_channel_id` (§4.6), so it stays known
after the parent message is erased.

`Space`, `Attachment` and `Blob` are first-class: a space has its own reach (owner, present member,
guest); an attachment is visible through any visible item that links it (`item_attachment`); a blob
is readable through the paths of §2.10's blob rule.

### 1.4 Now

`now` is the committed server state when the question is asked. A notification is asked twice:
when queued and inside the delivery transaction (D-449). Catch-up asks at the time of the catch-up.
The reference takes a `World` built from the log up to a server sequence plus `now`; it never
reads the future and never reads projections (§3.2).

### 1.5 Answers and codes

`Allow`; `Deny(code, text)` with the first failing gate's code and text; `Pending(code,
retry_after)` for a hold. Codes in use (unchanged from today): `bad_request`, `forbidden`,
`upgrade_required`, `suspended`, `chat_read_only` (D-271's four texts), `thread_too_deep`,
`unknown_parent` and `blob_pending` (holds, 30 s), `conflict` (handles), and the non-access answers
of F4 (`slow_mode`, `nudge_cooldown`, `rate_limited`, `quota`, `too_large`, `unprocessable`), which
stay where they are.

---

## 2. The gates

### 2.1 Order

```text
G0 Shape → G1 Standing → G2 Reach → G3 Chain → G4 Item → G5 Ownership → G6 State → G7 Identity → G8 Right
```

The first gate that denies gives the answer. The order is today's (`ingest::accept` then
`perms::write_decision` on D3 `1db574a0`), written down:

- **G2–G4 first**: nothing about a hidden thing (its state, its author, its speakers, its depth)
  can be learned before the subject may know it exists (D-271, r6 Hydrogen 4, r7 Opus 5).
- **G5 Ownership before G6 State**: an edit of someone else's message in an archived chat says
  "only its author can edit a message" (today's order).
- **G6 State before G7 and G8**: a `read_only`-role member, or a member excluded as a speaker,
  sending into an archived chat gets D-271's `chat_read_only` with its reason, never "you don't
  have the send permission" or D-264's "closed to some of your members" (D-271's text says so).
- **G8 Right last**: the action's own permission bit and action rules.

**The top level only narrows.** Alternatives live inside a gate (owner *or* admin *or* an account
override); no gate's answer can turn another gate's `Deny` into `Allow`. §2.14 lists every current
rule with its gate; §2.15 the ones that need a flag.

Which gates apply to which action:

| | exist | receive | fetch | find | notify | live | export | writes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| G0 Shape | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| G1 Standing | ✓ | ✓ | ✓ (token) | ✓ (token) | ✓ | ✓ | ✓ | ✓ (+ suspension, version, server-only kinds) |
| G2 Reach | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | — (own rule) | ✓ |
| G3 Chain | ✓ | ✓ | ✓ | ✓ (+ find item rules) | ✓ | ✓ | — | ✓ |
| G4 Item | ✓ | ✓ | ✓ (+ live) | ✓ (+ live, audience, cutoff) | ✓ (+ live) | ✓ | own authored only | ✓ (target) |
| G5 Ownership | — | — | — | — | — | — | — | ✓ |
| G6 State | — | — | deleted chain | archived/deleted chain | archived/deleted chain | — | — | ✓ (D-271) |
| G7 Identity | — | — | — | ✓ (kept, exclusions) | ✓ (closed, exclusions) | — | — | ✓ (speakers) |
| G8 Right | — | — | — | — | — | opt-ins | — | ✓ |

`exist` is G0–G4. **`export` is its own rule**: the account's own authored ops, messages and posts,
whatever G2–G4 say, plus the blobs it uploaded or holds; never another account's items (today's
`exports.rs`; D-453 keeps it). It never goes through the read generators.

### 2.2 Two modes

- **Live** (every push and every read): all gates.
- **Restore replay** (D-057, D-123: the restore window is open, the op is `preserved`, i.e. it
  carries its original `account_id` and `occurred_at`): G0 with `op::validate` instead of
  `validate_new` and without `subject_mismatch`; G1's scope writability for the **original**
  author; the D-123/D-119 ownership checks (`foreign_scope`, `foreign_reference`,
  `related_write_allowed`, `fronts::write_denied`, `relationship_write_allowed`, handles). G4 holds,
  G5 create-only and authorship, G6, G7 and G8 are skipped, as today, because a replayed op was
  judged when it was first written and refusing it now would lose data on restore. Replay is a
  named mode of `judge_write`, never a flag a caller passes around.

### 2.3 The hold rule (one rule for hidden and unknown)

Some writes point at a **target** that may legitimately arrive later from the same causal history:
`message.edit`, `message.delete`/`restore`/`pin`/`unpin`, `reaction.add`/`remove`,
`message.poll_close`, `poll.vote`, `poll.nudge`, `channel.create` with `parent_message_id`,
`handover.ack`, `checklist.set`. For these **hold-eligible** writes:

| Target, for this subject | Answer |
| --- | --- |
| visible (passes G2–G4 for the subject) | go on to G5 |
| never seen by the log, **or** seen but not visible to the subject | if the subject is the owner or a present member of the op's space: `Pending(unknown_parent, 30 s)`; otherwise `Deny(forbidden, "no such message")` |
| erased, and the erased item was authored by the subject's account | `Deny(forbidden, "that message was erased")` |
| erased, authored by another account | the "never seen" row |

The answer depends only on who the subject is in the space, never on the target, so a hidden
target and an unknown one are indistinguishable (K5). An honest client never sends a
hold-eligible op on something it cannot see (it never received it), so holds on hidden targets
come only from forged or stale ops, and the device's hold cap ends them in Sync issues (D3
`64734a03`). An owner's early `reaction.add` (r7 Hydrogen 5) is held and applies on retry
instead of being accepted ahead of its message; nothing user-visible changes.

Two other holds stay as they are, outside this rule: `blob_pending` (an attachment or avatar naming
a blob its author has not proven, D-119; G0) and the generic causal hold for ops whose own entity
is unknown to the projector.

### 2.4 G0 Shape — well formed, about what, and owned

- `op::validate_new` (replay: `op::validate`); malformed → `bad_request`. Payload only, no world.
- **Subject of the op**, once, by `access::subject(op)` (wrapping core's `op::message_subject` as
  tightened on D3 `2ffe8e30`): the entity for entity-keyed kinds, the projector's key for set kinds
  (a reaction's `target_type`/`target_id`, a read mark's `message_id`), no fallback; a payload id
  that disagrees is `bad_request` (`op::subject_mismatch`, D-123). Historical ops are judged by
  their entity.
- **Create-only**: a `message.send`/`forward` with a new op id on an existing entity is refused
  (exact retries are answered by op id first). **Immutable structure**: a channel's `space_id`,
  `kind`, `parent_message_id`, `special` and root never change (`perms.rs` checks on D3).
- **Ownership at ingest** (D-119, D-123): the entity lives in its first scope; payload ids of other
  accounts' members, fields, attachments are refused; front writes are `account:<author>` scope with
  owned subjects (`fronts::write_denied`, a `remove` of a foreign subject allowed); relationship
  targets (`relationship_write_allowed`); handle claims (`conflict`); a blob hash needs having it,
  else `Pending(blob_pending)`.
- **Damaged rows fail closed**: a channel with NULL `space_id`, a thread with no
  `parent_message_id`, an ancestor channel missing, a cross-space hop, a cycle, a pre-existing chain
  deeper than 32, malformed `member_ids`/`visibility`/`roles` JSON. All answer as `Unknown`.

### 2.5 G1 Standing

- The session or token is valid; a token reaches only its scopes, and `own_only` marks every read
  as "own items only, ancestors included" (G3, G4).
- Writes: `suspended` (D-167); `upgrade_required` below the account's identity level except read
  marks and the device's own prefs (D-185); `SERVER_DEVICE`-only kinds (`*.poll_tally`,
  `follow.request`, `follow.set_prefs`); the `server` scope only for `is_admin`; the op's scope must
  be writable and accessible to the session (`can_write`, `can_access`).

### 2.6 G2 Reach — in the place, with `view` on the root

For a **space**: owner; present member (`space_member.is_present`); guest (not a present member,
but an account override allowing `view` on some channel in it). A guest's `exist(space)` is its name
only (`space.create`/`space.set`), never its member list or other channels. Internal spaces: the
owning account only.

For a **channel, thread or message**: `chorus_core::perms::resolve` for `view` on the chain's
**root** channel, first level that speaks wins, deny beats allow within a level (D-160):

1. space owner → allow; special channels (Handover, Notes, D-132) → the owner only;
2. DM participant → allow; `admin` → allow;
3. channel override for the account;
4. not a present member → deny (a guest has only level 3);
5. space account override; channel role; space role; channel `everyone`; space `everyone`;
6. the role's base set (D-133's implied permissions).

**Widenings here, and only here:** owner, admin, DM participants, channel allow over space deny,
guests, the implied base permissions. **No own-content widening** (D-453: losing `view` hides your
own messages too). `receive` of an account's own ops follows the same rule: an own op returns to its
devices only if the account may `receive` its subject (own `account:*` scope ops always do; an own
`space.leave` does, being the last op of the scope).

### 2.7 The item rule, shared by G3 and G4

One function, `item_ok(subject, action, message, role)` with `role` = `Leaf` or `Ancestor`:

1. **Aside rule** (D-010, D-160): public (`visibility` null or `mode: all`), or authored by the
   subject's account. `system_only` and a `members` audience are not public.
2. **Token own-only**: if the principal is `own_only`, authored by the subject's account.
3. **History window**: `received_at ≥ floor(subject, space, channel)`, or authored by the subject's
   account. `floor` is: no floor with `history` (space levels for members; the channel account
   override also, for anyone, D-454); otherwise for a present member the current join (earliest
   join received after the latest leave, D-160); for a guest the **let-in time** (D-454, §4.4);
   unknown → fail closed.
4. **Liveness**: `Leaf` for `fetch`, `find`, `notify`: not soft-deleted (D-149); `receive` still
   carries delete and restore ops. `Ancestor`: soft-deleted is fine (D-273).
5. **Front-aware parts, `find` only**: a `members`-audience message needs a listed member, read
   through lineage and widened only by `see_messages`, in the recorded front (`access::audience`,
   D-265); and the message is after the account's clear-chat cutoff for its channel
   (`chat_hidden:<channel>`, D-097: `occurred_at > cutoff`).

G4 applies `item_ok(…, Leaf)` to the object. G3 applies `item_ok(…, Ancestor)` to every ancestor
message, so asides, `members` audiences, history windows, cutoffs and token own-only all protect
every thread below them, at any depth (r6 Astra 3, Hydrogen 3, both round-2 reviews).

### 2.8 G3 Chain

Walk from the object to its root (the one walk, `ancestry::walk` on D3; `chain` in the reference):
every hop in the starting channel's space, no repeated channel, at most 32 thread hops (D-442),
every ancestor message passing `item_ok(…, Ancestor)`. Outcomes:

| Walk outcome | Reads | Writes |
| --- | --- | --- |
| reaches the root, all ancestors pass | pass | pass |
| an ancestor fails `item_ok` | `Unknown` | `Unknown` (the hold rule for hold-eligible kinds, else `forbidden`) |
| an ancestor message **erased** (seen in the log, no row) | `Unknown` | **pass to G6** if G2 passed on the recorded root; G6 refuses with "The message this thread belongs to was deleted" |
| an ancestor message **not yet arrived** (never seen) | `Unknown` | the hold rule |
| damaged (NULL ids, cross-space, cycle, too deep) | `Unknown` | `Unknown` |

The erased row is how D-271's reason reaches only people who could see the chat: G2 has already
checked `view` on the **recorded** root (§1.3), so a member without `view` on `#secret` still gets
`forbidden`, never the read-only reason. D3's `WalkOutcome::MissingParentMessage` conflates erased
and not-yet-arrived; the consolidated walk tells them apart with the log's seen set.

### 2.9 G5 Ownership (writes)

- **Authorship**: only the author edits a message (D-073). Deleting your own message needs only
  `view`; deleting others' needs `manage` (G8). **Restore** is the creator's or the latest
  deleter's (`chorus_core::restore::allowed`), never the owner's or a moderator's by role, for
  `message.restore`, `post.restore`, `member.restore`, `group.restore`, `channel.restore`.
- **Moderation targets** must pass G2–G4 for the moderator (an aside of another account is
  `Unknown`, r6 Astra 8).
- **DM `member_ids`** (D-098): on `channel.create`/`channel.set` in a DM they may name only
  members of the space's accounts, and an account can change only its own side's listed members.
- **D-003**: a person account's self member is never archived or deleted.
- **Poll close**: the poll's author only, in the poll's own scope and channel.

### 2.10 G6 State, G7 Identity, G8 Right

**G6 State** (writes that speak or react; reads as marked in §2.1):

- D-271: refused for everyone, owner included, with `chat_read_only` and the reason, when the space
  is deleted, the chat or any channel above it is archived or deleted, or an ancestor message was
  erased. Soft-deleted parents leave it open (D-273). Internal spaces keep their rules.
- State is a **set** of independent facts per chain (archived, deleted, space deleted, parent
  erased), so restoring one of them never clears another.
- `poll.vote`, `poll.nudge`, `poll_close`, pins and moderation are not "speaking writes" in D-271;
  they keep today's rule (refused in deleted chats, allowed in archived ones).

**G7 Identity** — the resolver, called, never re-derived (`identity::access`, IDENTITY §5.8), only for
the subject's own members:

- `find`: hidden when `ChatAccess.visible` is false (`access::chat(…, reader: None)`: kept chats show
  while a kept member is in `present[access]`, D-098, D-110 downward, D-155 DM spaces only; an
  excluded member in recorded `here` hides it, D-189, D-264).
- `notify`: silent when `ChatPolicy.kept` is `Closed` or an excluded member is in recorded `here`.
  **It never reads `ChatAccess.visible`**: whether a kept chat pings now is the member's DM rule
  (`notify_member:<id>.dms`: always / while fronting / never) evaluated on `present[chat_alerts]`
  (D-085), which is the notifier's "wants" step (F6), not access (Neon 1.3).
- writes: `ChatPolicy.speakers` and `may_speak` for every attributed unit the projector will store;
  nobody (an empty or unknown member id) is allowed only under `Speakers::Open` (D-272). Writes
  that do not speak (`pin`, `delete`, `restore`, `channel.create`, `poll.vote`, `handover.*`) are
  not speaker-restricted (`chat_target` on D3).
- Devices only, never the server: Read as, `chat.hide_private`, view conditions (IDENTITY §9.7).

**G8 Right** — the action's own bit and rules:

- Channel bits on the root, via `perms::resolve`: `send` (speak), `react`, `thread`, `pin`,
  `manage` (moderate, channel settings), plus `attach`, `poll`, `aside` when the effect adds files, a
  poll or a non-public visibility (D-160). Space bits: `invite`, `history`.
- `refer`: a `reply_to` or `forward_of_id` must be fetchable by the author (the referenced message
  passes G2–G4 for them, **including `view`**; D3 `related_write_allowed` skips `view`, a drift
  item).
- Root `channel.create` needs owner or admin; a thread needs `thread` on the parent's root and
  depth ≤ 32 (`thread_too_deep`, D-442).
- Space ops: `space.*` other than the below need owner or admin, **and DM participants may not**
  (`perms.rs` on D3); `space.leave` of yourself: any present member except the owner and never in an
  internal space; `space.join` of another account: `invite` (admins have it) and a follow connection
  to them (`spaces::connected`), shared spaces only; `space.join` on an internal space: never by
  anyone but its owner; `space.set_sharing`: any present member of a **shared** space (D-133).
- D-132 special channels: one live Handover and one live Notes per space; no
  `channel.set_permission` on them; a handover message only in the Handover channel;
  `handover.ack`/`checklist.set` only by a live own member on an existing item.
- `vote`: poll open, voter's account eligible by the parent's audience (D-081, D-086); `poll.nudge`:
  any account that may `fetch` the poll, naming its own live unarchived members.
- `live`: typing needs the sender's `share_typing` and draft audience `all`; receipts need both
  accounts' `share_reads` and count reading after the later switch-on (NOTIFICATIONS §5.7, §5.9).
- `notify` does not read channel notification levels here; levels are wants (F6).

### 2.11 Writes are judged on their subject first, then on their effect

```text
judge_write(s, op):
  G0, G1 on the op                                   -- shape, standing
  t = subject(op)                                    -- the one target
  G2..G4 on t (hold rule if hold-eligible)           -- unconditionally, before any diff
  G5 on t                                            -- authorship, create-only, restore, member_ids
  world' = fold(world, op)  using t's whole op history (LWW clocks, implicit segments)
  effects = diff(world, world')                      -- only ADDS checks: attach, poll, aside, refer,
                                                     -- attributed members, new thread depth
  G6 on t's chain; G7 for each stored attributed unit; G8 for the action and each effect
```

The subject checks run whether or not the op changes anything, so an LWW-losing or no-op write on
a hidden or closed target is still refused (Hydrogen H3). The fold uses the entity's history, the
same `model::fold_message` devices run (D3), so a field whose clock loses is judged as lost and an
authors-only edit regenerates the implicit segment (r6 Astra 5). The reference computes `diff`
generically over the whole folded world; the server's `access::effects(kind, history, op)` is per
kind; the differential test compares them.

`receive` of an op is the reverse: a reader gets an op if it may `receive` the op's subject **as
stored now**, never by its payload's `channel_id` or `visibility` (r7 Opus 4).

### 2.12 Field redaction

Object-level `can` is not enough where one row names another object. One function,
`access::redact`, scrubs output rows: a `reply_to` / `forward_of_id` / `reply_to_channel_id` the
reader may not `fetch` is removed (`messages.rs`, `search_view.rs` today); author cards and avatars
for an account with `space.set_sharing.member_names = false` (D-133, `spaces::authors`,
`author_avatar_visible`); poll voter identities except the reader's own (D-086); pronouns by the
profile rule (D-147 point 3); on journal rows, `reply_to`/`repost_of` and reaction names (D-154,
slice 4).

### 2.13 Journal objects

Posts, profiles and parts have an account root. G2 is the **audience** (`posts::audience_sql`,
`profiles::Viewer`): `private` · `friends` · `followers` · `following` · `buckets` · `server`, an
ended follow removing follower and bucket reach, malformed failing closed (D-101, D-115, D-129).
G3 is the quote chain (D-127: a quote borrows the quoted audience, only narrows, its author always
reads it). G4 is `member.visibility` then the part's `field_visibility` (parts only narrow). Post
alerts re-judge `fetch` at delivery (D-106, D-147 point 2). A subsystem's profile lists parts' posts
only on its own devices; other accounts see only the subsystem member's own readable posts there
(D-452). Feeds (`feeds.rs`), lists (`api_journal.rs`), relationships (`profiles.rs`), post
references (`reply_to`, `repost_of`, `quote`), `highlight.add` and `post.react` are slice 4
(Appendix B).

### 2.14 Every current rule and its gate

"W" marks a widening rule; each sits inside one gate.

| Rule | Decision | Gate | W |
| --- | --- | --- | --- |
| Internal, shared and DM spaces; messages sent as members | D-006 | G2 | |
| Asides only the sending system sees | D-010, D-160 | item rule; G8 `aside` | |
| Chosen-member audience on a message | D-010, D-265 | item rule (account; `find` audience) | W (`see_messages`) |
| Roles, channel and space overrides | D-047, D-160 | G2, G8 | W (channel over space) |
| Guests of one channel | D-047, D-160 | G2 | W |
| Guests see from when they were let in, unless allowed history on the channel | D-454 | item rule | W (channel `history`) |
| Owner, admins, DM participants | D-047, D-160 | G2, G8 | W |
| DM participants never change `space.*` | `perms.rs` | G8 | |
| Owner and admins read-only in closed chats | D-271 | G6 | |
| Only the author edits; `manage` moderates | D-073 | G5, G8 | |
| Restore by creator or latest deleter | D-053, `restore.rs` | G5 | |
| Threads inherit the root's permissions; the root is recorded | D-047, D-442 | G2 | |
| A thread is as private as every message above it | D-147 (1), D-133 | G3 | |
| History before joining | D-133, D-160 | item rule | W (`history`) |
| Losing view hides your own messages too; export keeps them | D-453 | G2; `export` | |
| Devices told "no longer available since T" | D-453 | §4.5 notices | |
| Space permissions attach, poll, aside, invite, history | D-133, D-160 | G8 | W (implied defaults) |
| Fronting status shared with a space | D-133 | reveal pipeline (F3) | |
| Member names display | D-133 | redaction | |
| Kept chats; DM spaces only; subsystems downward | D-098, D-155, D-110 | G7 | W (D-110; nobody listed = open) |
| Members' private chats in own space by the recorded front | D-097, D-155 | G7 | |
| Clear chat cutoff | D-097 | item rule (`find`) | |
| Exclusions, hard where declared | D-189, D-264 | G7 | |
| Relation effects, blends, lineage | D-186–D-188, D-265, D-269, D-270 | G7 / resolver | W |
| Unattributed speech needs an open chat | D-272 | G7 | |
| Closed chats read-only, with a reason; soft-deleted parent open | D-271, D-273 | G6 (G3 passes erased to it) | |
| Threads nest at most 32 levels | D-442 | G0 (damaged), G8 (create) | |
| Notifications follow current visibility, re-judged at delivery | D-147, D-449 | all, twice | |
| Post alerts re-judged at delivery | D-106, D-147 (2) | journal G2, G4 | |
| Author cards, pronouns | D-101, D-147 (3), D-176 | redaction, derived (F2) | |
| Ownership at ingest; payload ids own; blobs need having | D-119, D-123 | G0 | |
| Restore-window replay | D-057, D-123 | replay mode | |
| Special channels | D-132, D-162 | G2, G8 | |
| Polls: parent audience; votes account-scoped; tallies server-only | D-081, D-086 | G4, G8, G1 | |
| Typing opt-in; receipts both ways | D-087, D-131, D-157 | G8 `live`; redaction | |
| Read marks never leave the account | SYNC §4.2 | G4 | |
| Scoped search by the recorded Body front | D-114 | G7 | |
| Post audiences, quotes, parts | D-101, D-115, D-127, D-129 | journal G2–G4 | W (modes) |
| Subsystem profile lists parts' posts (own devices) | D-183, D-441, D-452 | G7 (own), journal (others) | |
| Suspension; version gate; server-only kinds; server scope | D-167, D-185 | G1 | |
| Person self member stays | D-003 | G5 | |
| `space.join` connected; `space.set_sharing` any member | D-133, D-160 | G8 | |
| Windowed replicas | D-075 | delivery, not access | |

### 2.15 Flags — rules that do not fit cleanly

- **F2 Derived objects are existential.** A blob is readable through any of eleven paths in
  `blobs::can_read` (uploader or holder; custom emoji; `account.avatar_blob` for co-members and
  follow connections; `channel.avatar_blob`; revealed `follower_front_view` avatars;
  `author_avatar_visible`; `profiles::blob_visible`; post attachments via `posts::readable_sql`;
  message attachments via `find`). That is an OR over objects, not over gates. It lives in one
  function, `access::blob`, whose eleven branches each call the object's own `can`. Slice 1 moves
  `blobs::can_read` into `access/` as is; only its chat branch changes to `find`.
- **F3 Reveals are time-shifted.** Follower front views, space front views (D-133,
  `space_fronts::list`: present members of shared, non-deleted spaces; guests 404) and member states
  reach viewers at reveal times (NOTIFICATIONS §5). `access` answers who may call those routes;
  when stays with the reveal pipeline and its own property test.
- **F4 Rates are not access**: slow mode, nudge cooldowns, rate limits, quotas.
- **F5 Pending is the sync engine's.** `can` returns it; the engine owns retries and the cap.
- **F6 Wants are not access**: notification prefs, mutes, levels, `inbox.shows`, the kept-chat
  member DM rule. They run after `can(notify)` and only narrow.
- **F7 Devices-only views** never reach the server.
- **F8 Encryption** (track E) changes what the server can read, not who receives. Space key epochs
  (E5) follow `receive`: an account losing `receive` on a space rotates its epoch.

---

## 3. The reference evaluator

### 3.1 What it is

`chorus_core::access::reference`: pure Rust, no IO, clock, randomness, SQL or cache. Written for
obviousness, not speed: one function per gate, plain loops, the AND at the top. It is the
definition; when the server disagrees, the server is wrong unless a D- row changes the reference
first, in its own commit.

```rust
pub struct World { /* everything below, folded from the log up to `seq` */ }
pub struct Subject { pub account: String, pub principal: Principal, pub is_admin: bool }
pub enum Principal { Device { device_id: String, ident_level: u8 }, ServerDevice, Token { scopes: Vec<String>, own_only: bool } }
pub enum Object { Space(String), Channel(String), Message(String), Attachment(String), Blob(String),
                  Poll(String), ReadMark(String), Post(String), Profile(String), Part(String, String),
                  Server, Unknown(String), Erased(String) }

pub fn can(w: &World, s: &Subject, a: Action, o: &Object, now: i64) -> Answer;   // gates in §2.1 order
pub fn judge_write(w: &World, s: &Subject, op: &Op, mode: Mode, now: i64) -> Answer;  // §2.11; Mode = Live | Replay
pub fn receives(w: &World, account: &str, op: &Op, now: i64) -> bool;             // can(receive, subject(op))
pub fn notify_payload(w: &World, recipient: &str, source: &Op, now: i64) -> Option<Payload>; // title, named members, reply_as
pub fn export_set(w: &World, account: &str) -> ExportSet;                         // own authored ops/messages/posts + held blobs
pub fn gone(w_before: &World, w_after: &World, account: &str) -> Vec<(String, i64)>;  // Q51 notices (§4.5)
```

`Answer` carries a trace (which gate decided, and why), printed on every test failure.

Writing rules: one function per gate under ~80 lines with its D- rows in the doc comment; the chain
is a `loop` with a `BTreeSet` and a hop counter, never recursion; no early-outs for speed; every
`Deny` carries the exact code and text. Shared with the server only: data types, `op` (validation,
`message_subject`, `subject_mismatch`), `model` (the fold devices run), `perms::resolve` (the
permission levels, already the clients' mirror), `restore::allowed`, and the identity resolver
(stages 1–4). Everything else is written again.

### 3.2 How the World is built

**From the accepted op log only**, never from the server's projection tables, so a projection bug
in `project.rs` shows up as a difference. `World::from_log(ops, facts)` folds the ops in server
order with core's `model` and derives:

- `seen` (every entity id the log has carried) and `erased` (purge records), so erased and
  not-yet-arrived differ;
- join times (earliest join received after the latest leave), guest let-in times (§4.4), role and
  override histories in server order;
- recorded fronts as a history keyed by server time, so `can(…, now)` picks the state at `now`;
- each entity's op history for the LWW fold of §2.11.

`facts` are only what the log cannot carry: each op's server `received_at` and sequence, purge
events, and the session or token of each push. Notification enqueue and delivery at different
times are two calls with two `now`s on the same World (fronts are a history), never a snapshot
swap.

### 3.3 Clients (slice 3)

Clients get **scoped** exports, not the whole World: `access::can_channel(chain, own, config)` and
`access::can_message(chain, message, own, config)` taking one channel chain, the account's own
identity config and the needed flags, through wasm and UniFFI. They answer only the account's own
questions (which controls to show, which chats to list). A client may cache answers, never compute
them.

---

## 4. Slice 1: one access module, no new tables

### 4.1 The module

`crates/chorus-server/src/access/`, the only place in the server that answers an access question:

| Question | One function / generator | Replaces on D3 |
| --- | --- | --- |
| What is this op about? | `subject::of(op)` (core `op::message_subject`) | `perms::message_target`, `visibility::visible_with` keys, `backfill_for_public_send` keys, `read.*` ad-hoc subject |
| What is this thread's chain? | `chain::walk` (iterative) and `chain::sql` (bounded CTE), with seen/erased told apart | `ancestry.rs` (moved in whole) |
| Does the account reach this space / root channel, and with which rights? | `rights::space`, `rights::channel_sql(account, root, perm)` | `perms::can_sql`, `one_sql`, `can_space_sql`, `is_member`, `role` |
| Is this message item-visible (leaf or ancestor)? | `item::sql(subject, m, action, role)` | `PUBLIC_MESSAGE_SQL`, `visible_message_sql`, `history_sql`, `history_cutoff_sql`, `search_view`'s audience and cutoff, token own-only |
| May the account read this message / channel / space / attachment / blob? | `read::message_sql`, `read::channel_sql`, `read::space_sql`, `read::attachment_sql`, `blob::can_read` | `messages::readable`, `visible_channel_sql`, `channel_visible`, `visible_attachment_sql`, `search_view::CurrentView`, `blobs::can_read`, `receipts::eligible_space`, `typing::channel` |
| Does this op reach this reader? | `read::receives(account, op)` and its batched form for pages and digests | `visibility::visible_with`, `visible_page`, `op_visible_to` |
| Is the chat closed, kept, excluding, who may speak? | `identity::policy(account, channel, now)` (calls `identity_load` + `server_chat_policy`), with the restricted-chat probe of §4.3 | `perms::kept_answer`, `private_chat`, `kept_to`, `identity_load::chat_policy` callers |
| Is the chain's state closed? | `state::of(chain)` (a set of facts) | `perms::read_only`, `identity_load::SHARED_WRITE_TARGET`/`THREAD_PARENT` |
| May this write be accepted? | `write::judge(conn, session, op, mode)` (gates in order, hold rule, effects) | `perms::write_decision`, `related_write_allowed`, `foreign_space`, `special_denied`, `polls::*_denied`, `restore` check, `fronts::write_denied`, the access parts of `ingest::accept` |
| May this notification be queued / delivered, and with what payload? | `notify::may(conn, recipient, source, now)` and `notify::payload` | the checks in `activity::on_op`, `poll_nudge`, `handovers_after_front`, `process_due`, `post_alerts::still_deliverable` |
| What goes into this account's export? | `export::set(account)` | the filters in `exports.rs`, `export_job.rs` |
| What must be scrubbed from this row? | `redact::row` | `messages::link_replies`, `CurrentView::card`, `spaces::authors` name rules, `author_avatar_visible` |
| Which scopes does the account hold? | `scope::refresh(account, space)` — the only writer of `scope_access` for `space:*` | `project::space_access`, `perms::refresh_guest` |

`scope_access` keeps one writer: `access::scope` recomputes an account's `space:*` row whenever
membership, roles or account overrides change (owner, present member, or guest with some `view`),
and the differential test checks it against the reference's reach (Neon 3.5).

### 4.2 Every reader and writer calls it

Appendix B lists every module; the summary:

| Surface | Calls |
| --- | --- |
| Ingest (`ingest::accept`) | `write::judge` once, after op-id idempotency; nothing else in ingest decides access |
| Live fan-out, catch-up, backfill (`app/sync.rs`, `visibility`) | `read::receives` (batched per page) |
| Digests (`digests.rs`) | the batched `receives` |
| REST messages, channels, threads, revisions (`messages.rs`, `api_data.rs`) | `read::message_sql(fetch)`, `channel_sql(exist)`, `redact::row` |
| Spaces list and members (`spaces::list`, `accounts_in`) | `read::space_sql(exist)`; a guest gets the space's name, **not its member list** (D3 returns it today: a leak for slice 1a) |
| Author cards (`spaces::authors`) | `read::space_sql` + `redact` (`member_names`, DM `member_ids` listed before any message) |
| Search, context, cards (`search.rs`, `search_view.rs`) | `read::message_sql(find)` + `redact` |
| Blobs (`blobs.rs`) | `blob::can_read` (F2) |
| Receipts, typing (`receipts.rs`, `app/reads.rs`, `app/typing.rs`) | `read::channel_sql(live)` + G8 opt-ins; the clamp via `message_sql(fetch)` |
| Notifications (`activity.rs`, `post_alerts.rs`, `handover.rs`) | `notify::may` at enqueue **and** in `process_due`, `notify::payload` at delivery |
| SSE (`app/http.rs` events), webhooks (`webhooks.rs`) | `read::receives` / `message_sql(fetch)` with the token's scopes |
| Polls (`polls.rs`) | `write::judge` for votes, closes, nudges; `message_sql(fetch)` for reads |
| Space fronts (`space_fronts.rs`) | `read::space_sql` (present members of shared spaces), then the reveal pipeline (F3) |
| Exports (`exports.rs`, `export_job.rs`) | `export::set` |
| Front writes (`fronts.rs`) | `write::judge` (G0 ownership) |
| Journal (`posts`, `profiles`, `feeds`, `api_journal`, `follows`, `post_alerts`) | today's code, moved behind `access::journal` in slice 4 |

### 4.3 Restricted chats without a table

G7 is evaluated **on demand**, never materialized (Hydrogen's alternative; Neon's sparse table is
kept in reserve, §5). Most chats are open, so every G7 call first runs one indexed probe:

```text
restricted(account, channel) =
     channel's chain has a DM-space channel whose member_ids names one of the account's members
  OR the account has a chat_exclude:<c> pref for any c in the chain
  OR (find only) the account has a chat_hidden:<c> pref for any c in the chain
  OR the chain is in the account's internal space with member_ids (D-097, for find)
```

Only when it is true does `identity::policy` call `identity_load` and the resolver. Consequences:

- **A front change does no access work at all.** Nothing is cached, so nothing goes stale; the
  next `find`, enqueue or delivery reads the recorded front then. That is the O(1) short-circuit
  for `front.*` the reviewers asked for, by construction.
- Pending notifications are **not** re-judged at front-change time; `process_due` re-judges inside
  its writer transaction, which SQLite orders after any committed front change (Neon 7, Hydrogen M2).

### 4.4 Q49: the let-in time, from the log

A guest's history floor is the **let-in time** for (channel, account):

- In server order, each `channel.set_permission` for that account target either lets them view
  (the projected override, after LWW, allows `view`) or not. **Let-in** is the `received_at` of the
  op that moved it from "not" to "lets view"; a move back to "not" clears it; a re-grant counts from
  the re-grant.
- **Member turned guest**: leaving the space while an override still lets them view counts as being
  let in at the leave (`space.leave`'s `received_at`): the member path ended and the guest share
  starts then. Joining the space makes them a member (member floors apply); leaving again starts a
  new let-in.
- **History for a guest**: `history` becomes allowed on **account-target** channel overrides
  (`channel.set_permission` for an account; today `SPACE_ONLY` refuses it, `op.rs` and
  `perms::resolve` change in slice 1c). The channel account override is the most specific level, so
  it decides for that account in that channel whether member or guest; with no such override the
  space levels decide for members as today. Clients offer it only when sharing a channel with a
  guest.
- **Storage**: one new column, `channel_permission.let_in_at`, maintained by the projector in
  server order (so `project::rebuild`, which replays in sequence order, reproduces it). The
  reference derives the same from the log. Unknown → fail closed.

### 4.5 Q48 and Q51: losing access

- **Hide everything** (D-453): with `view` lost, or the chain hidden, the channel's ops stop
  reaching the account, its own included; REST, search, notifications, previews, SSE and webhooks
  show none of it. Own ops outside channels (account scope, `space.leave`) still return.
- **Export keeps your words**: `export::set` is the account's authored ops, messages and posts
  wherever they are, plus blobs it uploaded or holds; never others' items.
- **Notices (Q51)**: on an op that changes reach (membership, roles, overrides, archive/delete
  of a channel or space, an ancestor's visibility, deletion or erasure), `access::notices` evaluates,
  for the accounts the op can affect, the channels whose `receive` went from yes to no, and the
  reverse. Losses are written to a small notice log `access_notice(account_id, channel_id, kind,
  at, seq)` (`kind` = `gone` | `back`) and sent live:

  ```json
  {"t":"access","channel":"<id>","space":"<id>","state":"gone","since":1764000000000}
  {"t":"access","channel":"<id>","space":"<id>","state":"back"}
  ```

  Catch-up sends the notices after the device's cursor before the ops (`welcome.access`). A device
  hides the channel and its threads, keeps everything it has, and says "No longer available since
  <time>"; `back` shows it again and the ordinary catch-up fills the gap. A notice is only ever
  written for a channel the account could receive just before (never for a channel it never saw),
  so it leaks nothing. The log is not access state (nothing reads it to decide access); it is
  registered in the data-location registry (ids only) and purged with the account.

### 4.6 One column for the root, and the indexes

- `channel.root_channel_id` (with `depth`), written when a thread is created, filled when its parent
  arrives late (a `message.send` probes the existing `channel_parent_message` index: one empty
  lookup for nearly every message), never changed after (D-123 makes the parent and its channel
  immutable). Migration backfills existing threads by the walk; chains it cannot place stay NULL
  and fail closed. This makes G2 work on the recorded root after the parent is erased.
- Indexes the consolidated SQL relies on, each asserted with `EXPLAIN QUERY PLAN` in a test:
  `channel(parent_message_id)` (exists), `channel(root_channel_id)`, `space_member(space_id,
  account_id)`, `channel_permission(channel_id, target_type, target_id)`, `space_permission(space_id,
  target_type, target_id)`, `pref(account_id, key)`, `message(channel_id, received_at)`.
- `messages::page` keeps its verified-channel fast path: once `read::channel_sql` passed for the
  page's channel, rows are filtered by the leaf `item::sql` only, not the chain again.

### 4.7 Cost of slice 1 and the benchmark gate

Slice 1 changes where the SQL lives, not how much runs: the generators are today's (D3's bounded
CTE walk, `one_sql`'s override levels, the history and audience clauses), deduplicated. Two
changes reduce work: G7 runs only for restricted chats (§4.3), and front changes do none. One adds
work: notices on reach-changing ops (rare, admin-driven; bounded by accounts in the space × root
channels).

The **gate for materializing anything** is SPEC §9, measured with the existing `perf.rs` and the
2 M-op seed load run after slice 1b:

| SPEC §9 budget | Measured by | If it fails after slice 1 |
| --- | --- | --- |
| Server ingestion ≥ 2,000 ops/s | `perf.rs ingest_rate` (3 % switches), load step c | §5.2 `thread_meta`, then §5.3 `channel_access` |
| Reconnect after 7 days, 5,000 ops, ≤ 10 s | catch-up bench at depth 0 and 32 | §5.2, then §5.3 |
| Rebuild all projections from a 1 M-op log ≤ 60 s | `perf.rs rebuild` | none needed (slice 1 adds one column and the notice log) |
| Switch visible on other devices ≤ 1 s | `perf.rs front_change` | nothing to materialize (front changes do no access work) |

Diagnostic benches (not budgets) report where time goes: `access_probe_depth32`,
`fanout_50_accounts`, `notify_kept_chat`, `blob_can_read`.

---

## 5. Conditional materialization (only after a failing benchmark)

Nothing in this section is built unless §4.7 says so, and each table comes with its own slice, its
own differential coverage (the test compares table answers with the reference exactly as it
compares readers) and its own rebuild equality check. Round 1's per-(account, thread) table is
dropped: it multiplied accounts by threads on every permission change.

### 5.1 Common rules

- Derived, rebuildable from projections; registered as derived in the data-location registry;
  rows of a purged account, channel or message deleted by purge (`purge --account` included).
- Maintained by `access::maintain` in the projector's transaction, **switched off during
  `project::rebuild`**, which runs one set-based `access::maintain::rebuild` at the end.
- `access::maintain` classifies **every** op kind of `op::CATALOGUE` as "touches table X" or "never
  touches access tables"; a unit test fails when a kind is unclassified (Neon 3).
- Every row carries `rule` (`ACCESS_RULE_VERSION`). At boot a mismatch rebuilds in one transaction
  before serving; on a read-only handle (exports, the backup verifier) a mismatch is an **error**,
  never an empty answer.
- Digest invalidation is batched per distinct (scope, account) after `maintain` writes.

### 5.2 First: thread ancestry, account-independent

```sql
CREATE TABLE thread_meta (
  channel_id TEXT PRIMARY KEY, space_id TEXT NOT NULL, root_id TEXT, depth INTEGER,
  complete INTEGER NOT NULL,            -- every ancestor message known
  state_mask INTEGER NOT NULL,          -- archived | deleted | space_deleted | parent_erased, over the chain
  min_ancestor_received_at INTEGER,     -- for the history floor
  restricted_ancestor INTEGER NOT NULL, -- any ancestor non-public (aside, members audience)
  rule INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE thread_ancestor (
  thread_id TEXT NOT NULL, depth INTEGER NOT NULL, message_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  PRIMARY KEY (thread_id, depth)
) WITHOUT ROWID;
CREATE INDEX thread_ancestor_message ON thread_ancestor(message_id);
```

The common thread (public ancestors, all after the reader's floor, a device session) is one probe:
`complete AND state_mask = 0 AND NOT restricted_ancestor AND min_ancestor_received_at >= floor`.
Anything else (an aside or `members` ancestor, an ancestor before the floor, a token, a `find`
with a cutoff in the chain) reads the ≤ 32 `thread_ancestor` rows by primary key and applies the
item rule to each: no recursion.

Triggers (by kind family): `channel.create` (thread) writes 1 + depth rows; `message.send` whose id
is a waiting parent (probe) completes the waiting threads' rows; `message.edit` changing
`visibility`, `message.delete`/`restore` and purge of a message that is an ancestor
(`thread_ancestor_message` probe) rewrite the subtree's `thread_meta`; `channel.archive` /
`unarchive` / `delete` / `restore`, `space.delete` / `restore` rewrite `state_mask` for the subtree.
Membership, roles, overrides and fronts touch nothing here.

**Write amplification.** Seed: few threads, negligible. Heavy world (2,000 threads in one channel,
depth ≤ 4): a permission change writes 0 rows; a thread creation ≤ 33; a visibility change on a
message with a subtree of k threads writes k rows; archiving a channel writes its thread count.

### 5.3 Second, only if still failing: rights on root channels

```sql
CREATE TABLE channel_access (
  account_id TEXT NOT NULL, root_channel_id TEXT NOT NULL, space_id TEXT NOT NULL,
  rights INTEGER NOT NULL,        -- view send react thread pin manage attach poll aside history
  space_rights INTEGER NOT NULL,  -- invite history
  floor INTEGER,                  -- history floor (member join or guest let-in; NULL = none)
  state_mask INTEGER NOT NULL, rule INTEGER NOT NULL,
  PRIMARY KEY (account_id, root_channel_id)
) WITHOUT ROWID;
CREATE INDEX channel_access_space ON channel_access(space_id, account_id);
CREATE INDEX channel_access_fanout ON channel_access(root_channel_id, account_id, floor)
  WHERE (rights & 1) <> 0 AND state_mask = 0;
```

Root channels only: a thread creation writes nothing here. Rows exist only for accounts with
reach (owner, present members, guests with an account override), and only while they have it.

Triggers: `space.join`/`leave`/`set_role` (that account × root channels of the space);
`space.set_permission`, `space.set_roles`, `space.set` (roles, owner) (accounts × root channels);
`channel.set_permission` (accounts in reach × that root; guests gaining or losing reach);
`channel.create` root (accounts × 1); `channel.archive`/`unarchive`/`delete`/`restore`,
`space.delete`/`restore` (`state_mask`); `space.create` (the owner). Nothing else.

**Write amplification.** Seed (corrected per Neon: internal spaces have 3 channels each with
Handover and Notes): ≈ 3,300 rows, ≈ 300 KB; total writes over the whole 2 M-op history ≈ setup
ops × members, a few thousand. Heavy world (50-account space, 40 root channels): a
`space.set_permission` writes 2,000 rows (≈ 5–10 ms), a `channel.set_permission` ≤ 50, a join 40,
a thread creation 0, a front change 0, a message 0.

### 5.4 Not built: a chat-state table

Neon's sparse `access_chat` stays a documented fallback, built only if `notify_kept_chat` or `find`
on restricted chats blows a budget. If built it holds kept, speakers, exclusion and cutoff per
restricted (account, chat), is touched by every `front.*`, `member.*`, `group.*`, `pref.set` of
`chat_exclude:`/`chat_hidden:`/`member_subsystem:`/`identity.*`/`notify_member:`, relation,
composition and remap op of that account, and short-circuits in O(1) for accounts without one.

---

## 6. Strict testing

The point of the design. Everything here is deterministic: fixed case counts and seeds, no
wall-clock cutoffs, so a run passes or fails the same way on any machine.

### 6.1 The differential property test

`crates/chorus-server/tests/access_differential.rs`, `proptest` (pinned `"1"`). Each case builds a
world, then runs a sequence of steps against the real server (`ingest::accept`, the real readers)
and against the reference on `World::from_log` of what the server accepted.

**Generator dimensions.**

| Dimension | Range |
| --- | --- |
| Accounts | 2–4: a system (3–6 members, a subsystem with a nested subsystem), a person, optionally a guest and a stranger; **two devices per account with HLC offsets of −5 s … +5 s** |
| Principals | device sessions; a `read:messages` token (own-only); the server device; a suspended account; a device below the identity level |
| Spaces | each account's internal space (with its Handover and Notes), 1–2 shared, 0–1 DM |
| Channels and threads | 1–3 per space; chains usually 0–4 deep; a **forced-depth strategy** builds chains of exactly 31, 32 and 33 levels (creation at 33 must be `thread_too_deep`) |
| Messages | public, `system_only`, `members` audience; with attachments, polls, `reply_to`, `forward_of_id` across channels and asides |
| Overrides and roles | every D-160 level × allow / deny / both; `member`, `read_only`, `admin`, a custom role; channel `history` for guests (D-454) |
| Membership | joins, leaves, rejoins, role changes, guest grants, removals, re-grants, member-turned-guest |
| Identity | front changes (Body, co-conscious, layers), D-098 chats naming a member or a subsystem, DM `member_ids` edits by either side, `chat_exclude:`, a D-264 exclusion rule, `chat_hidden:` cutoffs, `notify_member:<id>.dms` always / fronting / never |
| Sharing | `share_typing`, `share_reads`, `space.set_sharing` (`member_names`, `fronts`) |
| State | soft delete and restore (by creator, deleter, owner, moderator), archive, channel and space delete and restore, purge of a message, a channel, an account |
| Arrival | each device's ops are causal; the server receives them interleaved and permuted (edits before sends, reactions before messages, threads before parents, children before ancestors) |
| Hostile | payload ids that disagree with the entity, empty or foreign authors, repeat sends with new ids, LWW-losing and no-op edits on hidden or closed targets, ops on hidden and never-seen ids, restore-window replays of old shapes |
| Notification steps | explicit `Deliver(now)` and `AdvanceClock(dt)` steps; nothing is delivered except at a `Deliver` |

**What is checked, in three tiers.**

- **Every step (tier A):**
  1. the ack (code, text, retry) equals `judge_write`;
  2. the **read matrix**: for every account × every object (all ids, erased ids, two never-seen ids)
     × each read action (`exist`, `receive`, `fetch`, `find`, `notify`, `live`), the module's
     generators (`read::*_sql`, `receives`, `notify::may`), batched one query per (account, action,
     object kind), equal `can`;
  3. the **write matrix** for the objects this step touched and a rotating eighth of the rest:
     `write::judge` on a synthetic op per (account, write action, object) in a rolled-back
     `SAVEPOINT`, equal to `judge_write`, code and text;
  4. **hidden equals unknown**: for each hold-eligible kind and each object the subject may not
     `exist`, the answer equals the answer for a never-seen id;
  5. **notifications** queued by this step, with their payloads (title, named members, `reply_as`),
     equal `notify_payload`; at a `Deliver` step, delivered and cancelled rows and payloads equal
     the reference at that `now`;
  6. one **reader family** in rotation (by step index and seed): sync catch-up and digests; live
     fan-out and backfill; REST lists, one, thread, revisions, channels, spaces, authors; search,
     context, cards; blobs; typing and receipts; polls; SSE and webhooks; `scope_access` parity.
     Ten families, thirty steps: each family runs at least twice per case.
- **End of every case (tier B):** every reader family, the full write matrix, exports
  (`export::set` == `export_set`), Q51 notices (`gone`), rebuild equality (and, once §5 tables
  exist, table equality with the reference).
- **Separate suites (tier C):** `access_damaged.rs` corrupts projection rows of a built world (NULL
  `space_id`, missing parents, cycles, depth 33 already stored, malformed `member_ids`,
  `visibility`, `roles` JSON, empty entity ids, stale `rule` stamps) and asserts **fail closed**:
  every answer touching the damaged object is `Unknown`/`Deny`, nothing panics, every other answer
  still equals the reference. Core's own tests carry the device hold cap (`ClientEngine`,
  `dismiss_issue`, the store trait's default; r7 Opus 3, Hydrogen 4).

**Shrinking and seeds.** proptest shrinks the sequence and the world, capped at 2,000 shrink
iterations (a count, not a time). A failure prints the seed, the minimal sequence as JSON, the
first differing (account, object, action) and both gate traces. Failures persist to
`tests/access_differential.proptest-regressions` and `fixtures/access/regressions/<name>.json`;
both replay first, always.

### 6.2 The budget arithmetic

Measured costs on D3 today's test worlds are not available; these are estimates from the shape
(SQLite in memory, ≤ 4 accounts, ≤ 45 objects, release build), to be replaced by measured numbers
in slice 1a's log:

| Per step | Count | Cost |
| --- | --- | --- |
| ack + reference `judge_write` | 1 | 1 ms |
| read matrix, fast path | 4 accounts × 6 actions × ~4 object kinds ≈ 96 batched queries × 0.2 ms | 19 ms |
| read matrix, reference | 4 × 45 × 6 ≈ 1,100 evaluations × 5 µs | 6 ms |
| write matrix (touched + 1/8) | ≈ 150 dry runs × 60 µs, plus reference | 12 ms |
| hidden = unknown, notifications | | 3 ms |
| one reader family | | 10 ms |
| **step total** | | **≈ 51 ms** |

| Run | Cases × steps | Time |
| --- | --- | --- |
| Random cases in `verify.py` (full, and `--changed` when access code changes; `--profile gate`) | 24 × 30 steps = 720 steps × 51 ms + 24 × (tier B 300 ms + setup 50 ms) | 37 + 8 = **45 s** |
| Named regression cases (§6.6), each ≤ 6 steps on a tiny world | ≈ 100 × 20 ms | **2 s** |
| Damaged-DB suite | 24 worlds × 0.2 s | **5 s** |
| Forced-depth cases | 3 × 33 levels | **3 s** |
| **verify total** | | **≈ 55 s** (Q52 accepted ~60 s) |
| `--quick` (debug, ~6× slower) | regressions + 2 cases × 10 steps | ≈ 12 + 6 = **18 s** |
| Nightly (`scripts/access-nightly.py`, the owner schedules it; agents don't install services) | 500 cases × 60 steps (larger worlds: 6 accounts, 4 spaces) | **≈ 30 min** |

If slice 1a's measured step cost is higher, the case count in `verify.py` drops (never below 12)
and the change is recorded with the measurement; the gate never trades a fixed count for a timer.

### 6.3 Drift triage

Slice 1a runs the test against today's server. Each difference:

| Class | Meaning | What happens |
| --- | --- | --- |
| Leak | the server allows what the reference denies | fixed in slice 1a, never listed; becomes a named case |
| Over-denial | the server denies what the reference allows | fixed, or listed in `fixtures/access/known_drift.json` with a reason and the slice that removes it |
| Reference wrong | the reference misreads a decision | the reference is fixed in its own commit citing the D- row |
| Undecided | no decision covers it | the narrower answer, an `OPEN_QUESTIONS.md` row (ledger number), a D- row for the default |
| Product change | D-453 (Q48), D-454 (Q49) | listed as drift in 1a, removed by their own commits in 1c |

The list can only shrink: the test fails on any unlisted difference and on any listed one that no
longer reproduces. Expected entries already known: guests see a space's member list
(`spaces::accounts_in`; a leak), `related_write_allowed` skips `view` for `reply_to` (a leak),
search uses `api_data::current_front` rather than `present[access]` (drift to settle against
IDENTITY §5.8), own messages after losing `view` (D-453), guest history (D-454).

### 6.4 Fixtures

`fixtures/access/*.json` (`{world, queries, answers}`) are generated by the reference for every
gate's boundaries and every named case, plus `fixtures/validate/` cases for `subject_mismatch` and
non-empty authors (D3 `2ffe8e30` added some). In slice 3 the wasm and UniFFI suites load them
through the **scoped** exports (§3.3). Fixtures alone only prove binding parity, so slice 3 also
extends the source scan to the clients (§6.5).

### 6.5 The D-443 source scan and the caller matrix

`tests/access_choke_point.rs` scans `crates/chorus-server/src` and `crates/chorus-core/src` (and, from
slice 3, `web/src` and `android/app/src`) and fails when a pattern appears outside its allow-list:

| Pattern | Allowed in |
| --- | --- |
| `channel_permission`, `space_permission` in a read; `space_member` with `is_present`/`joined_at`/`role` in a read | `access/`; `project.rs` (writes); `spaces.rs` membership writes; migrations |
| message `visibility` / `'$.mode'`, `received_at` compared with a join or let-in | `access/item.rs` |
| `parent_message_id` walks, `WITH RECURSIVE` over channels | `access/chain.rs`, the reference |
| `server_chat_policy`, `may_speak`, `Kept::`, `Speakers::`, `chat_exclude:`, `chat_hidden:` | `access/identity.rs`, `identity/` |
| `scope_access` writes | `access/scope.rs` |
| `restore::allowed`, `subject_mismatch`, `message_subject` | `access/write.rs`, `access/subject.rs`, core |
| `audience_sql`, `bucket_assignment` in a read | `posts.rs`, `profiles.rs` until slice 4, then `access/journal.rs` |
| clients: `member_ids`, `system_only`, `"mode"`, `chat_exclude` in access decisions | the client's access adapter only |

Patterns that are not access (a membership count in metrics, `space_member` in `spaces::add`)
are listed by file and line in the allow-list with a reason, so the list is explicit, not a blanket
exemption. The **caller matrix** (`tests/access_callers.rs`) has one row per surface in Appendix B
with a closure that drives it; the scan also lists every HTTP route, socket frame handler and job
loop, and fails if one has no row.

### 6.6 Named regression cases

Mechanisms: **K1** one `subject(op)`; **K2** judge subject first, then effects from the entity's
history; **K3** one chain with the item rule at every ancestor, no recursion, the recorded root;
**K4** `notify` re-judged in the delivery transaction with the payload rebuilt; **K5** the hold
rule (hidden = unknown); **K6** seen, erased and never-seen told apart; **K7** rule stamps on any
derived row; **K8** the generator distinguishes delete, archive, restore, erase; **K9** typed
policies; **K10** fixtures; **K11** caller matrix and scan; **K12** batched paths keyed by subject;
**K13** explicit notification and delivery steps; **K14** multi-device HLC skew.

D3 rounds 5–7 (41 findings):

| Finding | Killed by | Case |
| --- | --- | --- |
| r5 Astra 1 edit authorized on payload id | K1 | `reg_r5a1_edit_judged_on_entity` |
| r5 Astra 2 ignored attribution field authorizes | K2 | `reg_r5a2_ignored_field_never_authorizes` |
| r5 Astra 3 nested thread loses root denial | K3 | `reg_r5a3_nested_thread_keeps_root_denial` |
| r5 Astra 4 nudge from an excluded chat | K4, G7 | `reg_r5a4_nudge_silent_in_excluded_chat` |
| r5 Astra 5 delivery after the chat closed | K4, K13 | `reg_r5a5_delivery_rejudges_closure` |
| r5 Astra 6 empty speaker list = open | K9 | `reg_r5a6_empty_list_is_nobody` |
| r6 Astra 1 historical mismatched edit synced | K1 | `reg_r6a1_historical_mismatch_by_entity` |
| r6 Astra 2 lost `view` before delivery | K4, K13 | `reg_r6a2_revoke_between_queue_and_delivery` |
| r6 Astra 3 private ancestor stops protecting | K3 | `reg_r6a3_aside_ancestor_any_depth` |
| r6 Astra 4 edit before send adds a speaker | K5, K2 | `reg_r6a4_edit_before_send_held` |
| r6 Astra 5 LWW loser words under excluded author | K2, K14 | `reg_r6a5_lww_loser_judged_as_lost` (two devices, skewed clocks) |
| r6 Astra 6 repeat send in read-only chat | G0 | `reg_r6a6_repeat_send_refused` |
| r6 Astra 7 nudge names a removed member | K4 (payload) | `reg_r6a7_nudge_payload_current` |
| r6 Astra 8 moderator touches an aside | K1, G5 | `reg_r6a8_moderator_cannot_touch_aside` |
| r6 Astra 9 tests removed rows, not soft delete | K8 | `reg_r6a9_soft_vs_erased_parent` |
| r6 Astra 10 33 levels lose root | K3, D-442 | `reg_r6a10_depth_cap_refuses_create` (forced depth) |
| r6 Astra 11 stale digests after a rule change | K7 | `reg_r6a11_rule_version_invalidates` |
| r6 Hydrogen 1 `poll_close`/restore id mismatch | K1 | `reg_r6h1_poll_close_by_entity` |
| r6 Hydrogen 2 empty-string author | G7, G0 | `reg_r6h2_empty_author_is_nobody` |
| r6 Hydrogen 3 one-hop history and aside | K3 | `reg_r6h3_history_ancestor_any_depth` |
| r6 Hydrogen 4 read-only before view | gate order | `reg_r6h4_hidden_closed_is_forbidden` |
| r6 Hydrogen 5 out-of-order edit in a kept chat | K5, K2 | `reg_r6h5_edit_before_send_kept_chat` |
| r7 Opus 1 search recursion overflow | K3 | `reg_r7o1_deep_chain_no_recursion` |
| r7 Opus 2 uncapped hot-path walks | K3, §4.7 | `perf.rs access_probe_depth32` |
| r7 Opus 3 edit after purge held forever | K6, hold cap | `reg_r7o3_edit_after_purge_refused` + core `hold_cap` |
| r7 Opus 4 repeat send judged on payload in sync | K2 (stored state), G0 | `reg_r7o4_repeat_send_receive_by_stored` |
| r7 Opus 5 refusal order tells hidden from unknown | K5, gate order | `reg_r7o5_hidden_equals_unknown` |
| r7 Opus 6 no validation fixtures | K10 | `fixtures/validate/subject_mismatch.json` |
| r7 Opus 7 `message_subject` fallback | K1 | `reg_r7o7_empty_entity_no_fallback` |
| r7 Opus 8 rule stamp fooled by rollback | K7 per row | `reg_r7o8_rollback_rows_untrusted` (only with §5 tables; digests today) |
| r7 Hydrogen 1 repeat send aside leak | G0, K2 | `reg_r7h1_repeat_send_aside_and_channel` |
| r7 Hydrogen 2 search overflow | K3 | `reg_r7o1_deep_chain_no_recursion` |
| r7 Hydrogen 3 receipts, typing skip ancestors | K11 | `reg_r7h3_live_frames_respect_chain` |
| r7 Hydrogen 4 holds forever | K6, hold cap | `reg_r7h4_hold_ends` (core) |
| r7 Hydrogen 5 backfill misses `target_id` reaction | K12, K5 | `reg_r7h5_early_reaction_held_then_synced` |
| r7 Hydrogen 6 O(N × depth) | K3 | `perf.rs fanout_50_accounts` |
| r7 Hydrogen 7.1 `read.*` subject | K1 | `reg_r7h7a_read_mark_subject` |
| r7 Hydrogen 7.2 NULL `space_id` | G0, tier C | `access_damaged.rs null_space` |
| r7 Hydrogen 7.3 stale nudge title | K4 (payload), K13 | `reg_r7h7c_nudge_title_current` |
| r7 Hydrogen 7.4 no core fixtures | K10 | `fixtures/access/*` |
| r7 Hydrogen 7.5 matrix gaps | K11 | `access_callers.rs` |

From the round-2 design reviews (new cases):

| Finding | Case |
| --- | --- |
| Neon 1.1 `members` audience, leaf and ancestor, in `find` | `reg_n1_members_audience_ancestor_find` |
| Neon 1.2, Hydrogen B3.4 clear-chat cutoff, leaf and ancestor | `reg_n1_clear_chat_cutoff_ancestor` |
| Neon 1.3 kept-chat `notify` with `dms: always` and `chat_alerts` ≠ access | `reg_n1_kept_notify_follows_member_rule` |
| Neon 1.4, Hydrogen B3.3 token own-only across the chain | `reg_n1_token_own_only_chain` |
| Neon 2.1, Hydrogen B2 Q48 hide own, export keeps own only | `reg_q48_lost_view_hides_own`, `reg_q48_export_own_only` |
| Neon 2.2, Hydrogen H1 Q49 let-in, re-grant, member turned guest, channel history | `reg_q49_guest_from_let_in`, `reg_q49_regrant_counts_from_regrant`, `reg_q49_member_turned_guest`, `reg_q49_channel_history_for_guest` |
| Neon 3.1, Hydrogen H4.1 thread before its parent | `reg_n3_late_parent_completes_thread` |
| Neon 3.2 child before ancestor channel, op before `space.create` | `reg_n3_late_ancestor_channel` |
| Neon 3.4, Hydrogen M3 notice only for channels once received | `reg_q51_no_notice_for_never_viewed`, `reg_q51_gone_then_back` |
| Neon 3.5 `scope_access` parity | caller matrix row `scope_access` |
| Neon 4.1, Hydrogen B4.2 `read_only` role into an archived chat; edit author first | `reg_n4_readonly_role_archived_is_chat_read_only`, `reg_n4_edit_author_before_read_only` |
| Neon 4.2, Hydrogen B4.1 erased parent: reason only with `view` on the root | `reg_n4_erased_parent_forbidden_without_view`, `reg_n4_erased_parent_read_only_with_view` |
| Neon 4.3, Hydrogen B1 hidden vs unknown for members, non-members, guests, moderators | `reg_n4_hold_rule_matrix` |
| Neon 4.4 restore replay keeps historic ops; early unprojected ops | `reg_n4_replay_skips_g5_g8`, `reg_n4_early_ops_held` |
| Hydrogen H3 no-op or LWW-losing write on a hidden or closed target | `reg_h3_noop_write_on_hidden_refused` |
| Neon 5.1 guest gets no member list | `reg_n5_guest_no_member_list` |
| Neon 5.2, Hydrogen H2 D-132 special channels, handover, checklist | `reg_n5_special_channels` |
| Neon 5.3, Hydrogen H2 `reply_to`/`forward_of_id` need `view`; scrubbed on read | `reg_n5_refer_needs_view`, `reg_n5_reply_to_scrubbed` |
| Neon 5.4, Hydrogen H2.1 restore by creator or deleter; own delete needs `view` only | `reg_n5_restore_creator_or_deleter`, `reg_n5_own_delete_view_only` |
| Neon 5.5 DM `member_ids` own side only | `reg_n5_dm_member_ids_own_side` |
| Neon 5.6, Hydrogen H2 leave, join (connected), `set_sharing` | `reg_n5_space_self_ops` |
| Neon 5.7, Hydrogen H2 DM participants and `space.*` | `reg_n5_dm_no_space_ops` |
| Neon 5.8, Hydrogen H2.3 server scope, `SERVER_DEVICE`, D-003, version gate | `reg_n5_standing` |
| Neon 5.9, Hydrogen H2.4 SSE, webhooks, live events | caller matrix rows `sse`, `webhooks`, `live_events` |
| Neon 5.10, Hydrogen B3.5 blob paths, attachments, `blob_pending` | `reg_n5_blob_paths`, `reg_n5_attachment_via_item`, `reg_n5_blob_pending` |
| Neon 5.11, Hydrogen H2 space fronts (guests 404), `member_names` off | `reg_n5_space_fronts_guest_404`, `reg_n5_member_names_off` |
| Neon 5.12 poll close author-only; nudges; archived chats | `reg_n5_poll_rules` |
| Neon 5.13 front write ownership | `reg_n5_front_ownership` |
| Hydrogen H2 deleted ancestor channel or space hides on `fetch`; state as a set | `reg_h2_deleted_chain_fetch`, `reg_h2_state_set_restore` |

---

## 7. Migration

Each slice ships alone and leaves the server no worse.

**Now: merge D3.** Round 8 is finished (`1db574a0`); merge it to the integration branch when its
gate passes. Its `ancestry.rs` is the walk slice 1b moves into `access/chain.rs`. No further D3 rounds
for access-class findings: they become named cases here (D-451).

**Slice 1a — the reference and the test, against today's server.** `chorus-core/src/access/`
(reference, World from the log, `effects`), `access_differential.rs` with tiers A–C,
`access_damaged.rs`, the named cases, `known_drift.json`, the source scan with today's allow-list.
Leaks found are fixed here. No migration; no behaviour change for honest use.

**Slice 1b — one access module.** Move every check into `crates/chorus-server/src/access/` (§4.1),
one reader per commit, **read paths first** (typing, receipts, REST, search and blobs, sync and
digests, notifications enqueue and delivery, polls, exports, SSE and webhooks), **ingest last**
(`write::judge`). Each commit keeps the differential test green and shrinks the scan's allow-list.
Migration: `channel.root_channel_id` and `depth` (number from the ledger at the time). Then the
2 M-op load run and the §4.7 benchmarks.

**Slice 1c — the owner's product changes, one commit each.** D-453 (Q48: hide own on losing view;
export keeps own; Q51 notices, the `access_notice` log and the `access` frame), D-454 (Q49: let-in
time, `channel_permission.let_in_at`, `history` on account channel overrides in core `perms` and
`op.rs`). Each removes its entries from the drift list.

**Slice 2 — only if §4.7 fails.** §5.2, then (if still failing) §5.3, each in its own slice with its
benchmark before and after.

**Slice 3 — clients.** Scoped `access` exports through wasm and UniFFI (§3.3), the fixtures run by
web and Android, the source scan extended to `web/src` and `android/app/src`, and replica adapter
tests on both clients. Kept out of slice 1 because touching the bindings triggers the full web and
Android verify before `can()`'s shape has settled.

**Slice 4 — journal.** Posts, profiles, parts, follows, buckets, feeds, lists, relationships, post
alerts, post references, the remaining blob paths (F2) into the reference and `access/journal.rs`.

Track E consumes `receive` for space key epochs (F8).

---

## 8. The owner's answers (2026-11-22)

| # | Answer | Recorded |
| --- | --- | --- |
| Q48 | No own-message exception: losing view of a channel hides every message in it, the account's own included, on every surface. The account's own export still includes its own messages. | D-453 |
| Q49 | A guest sees only messages from when they were let in (the earliest `view` grant after the latest removal; a re-grant counts from the re-grant), unless the admin also allows `history` for that account on that channel. | D-454 (with the member-turned-guest reading of §4.4) |
| Q50 | No settle wait before kept-chat pings; delivery re-checks the server's current front. | D-449 |
| Q51 | Hide, don't delete: devices are told "no longer available since T". | D-453 (wire format §4.5) |
| Q52 | Yes: about 60 s in a full verify, a 30-minute nightly run. | D-450 |
| Q47 | Other accounts see only a subsystem's own posts on its profile. | D-452 |

No new questions this round.

---

## 9. Decisions recorded with this design

D-445 (the question and the reference), D-446 (nine gates, order, the hold rule, replay mode),
D-447 (subject first, then effects from the entity's history), D-448 (slice 1: one module, no new
tables; tables only after a failing benchmark, in the §5 shapes), D-449 (notifications at enqueue and
delivery; Q50), D-450 (deterministic testing; Q52), D-451 (migration; D3 first), D-452 (Q47), D-453
(Q48, Q51), D-454 (Q49).

---

## 10. Round-2 review findings and where each is answered

| Finding | Change (section) |
| --- | --- |
| Neon 1 / Hydrogen B3: fast path contradicts the reference (members audience, cutoffs, kept `notify`, tokens, Space, Attachment, blobs) | per-(account, thread) table dropped; item rule shared by leaf and ancestors with token, audience and cutoff (§2.7); `find` and `notify` separated in G7 (§2.10); Space, Attachment, Blob objects (§1.3) and generators (§4.1); blob paths in one function, journal branches stay until slice 4 (F2) |
| Neon 2 / Hydrogen B2, H1: Q48, Q49 | own-content widening removed (§2.6); `export` its own rule (§2.1, §4.5); let-in time, member turned guest, channel `history` for guests, `let_in_at` from server order (§4.4); D-453, D-454 |
| Neon 3 / Hydrogen H4: missing triggers, `until`, `scope_access` | slice 1 has no access tables, so no triggers; conditional tables classify every op kind with an exhaustiveness test (§5.1) and list their triggers (§5.2, §5.3); late parents complete threads (§4.6, §5.2); notices only for channels once received (§4.5); one writer of `scope_access` (§4.1) |
| Neon 4 / Hydrogen B1, B4: gate order, erased parents, K5 vs Pending, restore window | nine gates in today's order with G5 before G6 before G7 and G8 (§2.1); recorded root and the erased row of the walk table (§1.3, §2.8, §4.6); one hold rule (§2.3); replay mode (§2.2) |
| Neon 5 / Hydrogen H2: fourteen missed surfaces and rules | G0–G8 rules (§2.4–§2.10), redaction (§2.12), §4.2, Appendices A and B, named cases (§6.6) |
| Neon 6 / Hydrogen B5, H5: test budget, determinism, generator gaps, payloads, clients | fixed counts and the arithmetic (§6.1, §6.2), sampled write matrix and rotating readers, explicit `Deliver` steps, payload checks, two devices with skewed clocks, tokens, damaged-DB suite, hold cap in core, forced depth; `effects` folds the entity's history (§2.11); World from the log only (§3.2); scoped client exports and client scan (§3.3, §6.5) |
| Neon 7 / Hydrogen M1, M2: front-change cost, indexes, rebuild, `blob_ref`, read-only handles | front changes do no access work (§4.3); indexes with plan assertions (§4.6, §5.3); maintenance off during rebuild, atomic boot rebuild, loud mismatch on read-only handles (§5.1); `blob_ref` dropped (F2) |
| Neon 8: migration coupling | client exports to slice 3; slice 1a baseline, 1b consolidation reads first and ingest last, 1c product changes; purge of account rows (§5.1, §4.5) (§7) |
| Neon 9 / Hydrogen alternative: smaller shape | adopted: no tables in slice 1; Neon's `thread_meta`/`thread_ancestor` and root-only `channel_access` as the conditional shapes; Hydrogen's on-demand restricted-chat evaluation instead of `access_chat` (§4.3, §5) |
| Neon 10.1 / Hydrogen L4: `can` vs ops, `World` vs `at` | `can` and `judge_write` separated (§1, §3.1); fronts as a history, `now` explicit (§1.4, §3.2) |
| Neon 10.3: codes | full list (§1.5) |
| Neon 10.4: `ChatPolicy` vs `ChatAccess.visible` | named per action (§2.10) |
| Neon 10.5: scan false positives | file-and-line allow-list with reasons (§6.5) |
| Hydrogen M3: Q51 wire | `access` frame, `welcome.access`, the notice log (§4.5) |
| Hydrogen M4: digest batching, caller scan | batched per (scope, account) (§5.1); scan lists routes, frames and jobs (§6.5) |
| Hydrogen L1: channel creation rights, immutability | §2.4, §2.10 |
| Hydrogen L2: iterative walks | the reference loops; the SQL walk is D3's bounded CTE; no recursion on read paths (§3.1, §4.1) |
| Hydrogen L3: notification levels | moved to wants (F6, §2.10) |
| Hydrogen N1: promote answers | D-449, D-450, D-453, D-454; OPEN_QUESTIONS cleared |

---

## Appendix A. Op kinds

| Family | Kinds | Action and object (gates beyond G0–G1) |
| --- | --- | --- |
| `space.*` | `create` | the creator's own; `administer` thereafter |
| | `set`, `set_roles`, `set_role`, `set_permission`, `delete`, `restore` | `administer` (owner, admin; never a DM participant) |
| | `join` | `invite` + connected for another account; own join by invite flow; never on internal spaces |
| | `leave` | `join_leave` (self, not owner, not internal); removing another account: owner |
| | `set_sharing` | `join_leave` (any present member of a shared space) |
| `channel.*` | `create` (root) | `administer`-like (owner, admin) |
| | `create` (thread) | `thread` on the parent's root, depth ≤ 32; hold-eligible |
| | `set`, `archive`, `unarchive`, `delete`, `set_permission` | `moderate` (`manage`); special channels: no `set_permission`; DM `member_ids` own side |
| | `restore` | creator or latest deleter |
| `message.*` | `send`, `forward` | `speak` (+ `attach`, `poll`, `aside`, `refer`); create-only |
| | `edit` | `speak` as author; hold-eligible |
| | `delete` | own: `view`; others': `moderate`; hold-eligible |
| | `restore` | creator or latest deleter; hold-eligible |
| | `pin`, `unpin` | `pin`; hold-eligible |
| | `poll_close` | poll author, own scope and channel; hold-eligible |
| | `poll_tally` | server device only |
| `reaction.*` | `add`, `remove` | `react`; hold-eligible |
| `poll.*` | `vote` | `vote`; hold-eligible |
| | `nudge` | `fetch` the poll + own live members; hold-eligible; cooldown is F4 |
| `handover.ack`, `checklist.set` | | owner's space, live own member, existing item; hold-eligible |
| `attachment.*` | `create`, `set` | the account's own; visible through a linked item |
| `read.*` | `mark`, `set` | own account only; never received by others |
| `front.*` | `switch`, `add`, `remove`, `update`, `retract`, `unretract`, `amend`, `review_resolve`, `define`, `layer`, `change` | G0 ownership (`fronts::write_denied`); **no access work** (§4.3) |
| `member.*`, `group.*`, `field.*`, `state.*`, `system.set`, `account.set` | | the account's own scope (D-119); D-003 self member stays |
| `pref.set` | | own scope; `chat_exclude:`, `chat_hidden:`, `notify_member:`, `share_*` are read by G7/G8 on demand |
| `post.*`, `highlight.*`, `list.*`, `feed.*`, `bucket.*`, `relationship.*`, `reltype.*` | | journal (slice 4); `post.poll_tally` server only |
| `follow.*` | | `request`, `set_prefs` server device only (through `/follows`); others own |
| `emoji.*` | | `server` scope, `is_admin` (D-054) |
| `draft.*`, `stage.*` | | own scope; never leave the account |
| identity records (`remap.*`, relations, compositions, `front.lock`) | | own scope; read by G7 through the resolver |

## Appendix B. Surfaces

| Module | Surface | Slice |
| --- | --- | --- |
| `ingest.rs`, `perms.rs`, `polls.rs` (write half), `fronts.rs`, `restore` | `write::judge` | 1b (last) |
| `app/sync.rs` (fan-out, catch-up, `welcome`, `scope`), `visibility.rs`, `digests.rs` | `read::receives` | 1b |
| `messages.rs`, `api_data.rs`, `api_reads.rs` | `read::message_sql(fetch)`, `channel_sql`, `redact` | 1b |
| `spaces.rs` (`list`, `accounts_in`, `authors`) | `read::space_sql`, `redact` | 1b |
| `search.rs`, `search_view.rs` | `read::message_sql(find)`, `redact` | 1b |
| `blobs.rs` | `blob::can_read` (chat branch `find`; others moved as is) | 1b, 4 |
| `receipts.rs`, `app/reads.rs`, `app/typing.rs` | `read::channel_sql(live)` | 1b |
| `activity.rs`, `handover.rs`, `post_alerts.rs` | `notify::may`, `notify::payload` | 1b |
| `app/http.rs` SSE events, `webhooks.rs` | `read::receives`, `message_sql(fetch)` | 1b |
| `polls.rs` (reads) | `message_sql(fetch)` | 1b |
| `space_fronts.rs` | `read::space_sql`; reveal pipeline (F3) | 1b |
| `exports.rs`, `export_job.rs` | `export::set` | 1b |
| `project.rs` (`space_access`), `perms::refresh_guest` | `access::scope` | 1b |
| `posts.rs`, `profiles.rs`, `feeds.rs`, `api_journal.rs`, `follows.rs`, `notifier.rs` | `access::journal` | 4 |
| web, Android | scoped exports, client scan | 3 |
