# Chorus — the access model

Status: **design, round 5, 2026-11-24** (D-445 to D-454). Round 1 (`2c288711`) was reviewed by
Neon and Hydrogen, round 2 (`2900bccf`) and round 3 (`169a5000`) by Opus, and round 4 (`160e9160`)
by Neon; §10 maps every finding to its change. Owner request, 2026-11-22: "orchestrators keep
breaking permissions; make it strictly tested while still performant; spend time now to save later."
The owner answered Q48–Q52 the same day (D-449, D-450, D-453, D-454).

Designed against D3 merged into integration (`d3b8aec3..d859c6f6`, including `f98d016b` 4a/4b and
`c9bf22d9` chat-policy guard), and against D-457 / D-463 on `t3/rehearse-d1-purge-merge` (`ecf5a573` / `e09eb42f`+`1196c478`,
`chorus_core::op::TOMBSTONE_KEYS`, re-exported as `data_locations::TOMBSTONE_KEYS`). Every server
function this document names exists there.

Read with: [AGENTS.md](../AGENTS.md) (D-443), [DECISIONS.md](DECISIONS.md), [IDENTITY.md](IDENTITY.md)
§1.3, §1.7, §3.3, §5.7, §5.8, [NOTIFICATIONS.md](NOTIFICATIONS.md) §5, [SPEC.md](SPEC.md) §9,
[SYNC.md](SYNC.md) §4.2.

---

## 0. In plain words

Every time the server lets someone see, hear about or change something, it answers one question:
**may this person do this to this thing, now?** Today that answer is spread over about fifteen
modules, each with its own copy of the rules. Three review rounds on D3 found 41 places where one
copy was right and another wrong. None of those bugs came from the server being slow; all came
from copies drifting apart and from having no independent answer to test against.

So this design does three things, in this order, and only adds speed tricks if a measurement says
it must:

1. **One definition.** The rules are written once as nine gates checked in a fixed order ("may
   they reach the channel?", "is everything above this thread visible to them?", "is the chat
   closed?", …); the answer is yes only if every gate says yes. Every rule that opens something up
   (admins, guests, a channel allowing what the space denies, a subsystem's chat including everyone
   inside) lives inside exactly one gate. The definition is a small, slow, obvious program in
   `chorus-core`, the **reference evaluator**, reading the whole world from the op log.
2. **One implementation.** Every check the server makes moves into one module, `access/`, with one
   function or one SQL generator per question; every reader and ingest call it, and a test fails if
   any other module answers an access question. No new tables are needed for this.
3. **One test that never sleeps.** A deterministic property test builds random small worlds (nested
   threads, asides, overrides, guests, fronts, private chats, deletes, erasures, skewed clocks,
   out-of-order and forged ops) and after every step compares the server with the reference. A
   difference fails the build with a seed and a shrunk example; every past review finding is a
   named case; differences found on the first run go on a list that may only shrink.

Only if a named SPEC §9 benchmark fails after step 2 does the server precompute anything (§5). One
benchmark fails already: `fanout_identity_cache_gap` (**measured** 1.62–1.67 ms/op at depth 32 on
tiny accounts for 9 on-chain `chat_exclude:` recipients; **estimated** ~3.8 ms/op in DM or ~34 ms/op
for 9 §13-sized recipients from `identity_cost.rs`'s **measured** 3.7–3.8 ms cold resolve, vs a
0.5 ms budget). Remedy: `identity_cache` (IDENTITY.md §1.7, §3.3) + 4c DM shortcut in slice 0 (§4.3, §4.7).

What users will notice: nothing, except the owner's two answers. **Losing view of a channel hides
everything in it, your own messages included** (your own export still has your words), and your
devices are told "no longer available since …" and hide it without deleting anything (D-453).
**A guest let into one channel sees it from when they were let in**, unless an admin also allows
them `history` on that channel (D-454); if they later join the space without `history`, they keep
the earliest applicable floor (Q54, confirmed).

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
channel never change, D-123) and is recorded as `channel.root_channel_id` (§4.6). It is derived
from structural ids a purge keeps (D-463 and amended D-457: `chorus_core::op::TOMBSTONE_KEYS` —
re-exported as `data_locations::TOMBSTONE_KEYS` — keeps `channel_id`, `reply_to`, `visibility`
mode only, `thread_id`, `parent_message_id`, `space_id`), so the projector, rebuild and late fill read a purged parent's `channel_id` from its purged op row and the root stays known after erasure.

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

The first gate that denies gives the answer. The order is D3's (`95b0a0c6`), written down;
`access::write::judge` keeps it (§4.1):

- **G2–G4 first**: nothing about a hidden thing (its state, its author, its speakers, its depth)
  can be learned before the subject may know it exists (D-271, r6 Hydrogen 4, r7 Opus 5).
- **G5 Ownership before G6 State**: every world-dependent check on a target (create-only, same
  space, references, authorship) runs in G5, after G2–G4, never in G0 (D3 r8's view-first order,
  §2.3); an edit of someone else's message in an archived chat says "only its author can edit a
  message" (today's order).
- **G6 State before G7 and G8**: a `read_only`-role member, or a member excluded as a speaker,
  sending into an archived chat gets D-271's `chat_read_only` with its reason, never "you don't
  have the send permission" or D-264's "closed to some of your members" (D-271's text says so).
- **G8 Right last**: the action's own permission bit and action rules, restore included (today
  `restore::allowed` runs last in `judge`).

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
- **Restore replay** (D-057, D-123: the window is open and the op is `preserved`, carrying its
  original `account_id` and `occurred_at`): G0 with `op::validate` and without `subject_mismatch`
  plus its account-entity ownership; G1's scope writability for the **original** author; G5's
  same-space and reference checks (`foreign_scope`, `foreign_reference`, `replay_refusal`).
  Holds, create-only, authorship and G6–G8 are skipped, as today: a replayed op was judged when first
  written, and refusing it now would lose data. **A refusal of a skipped gate is skipped with the
  gate** — a reach, state, speaker or right rule that denied live is not asked again
  (`WriteDenial::live`, `owner::replay_refusal`) — while a refusal that stands in both modes
  (G0, G1, G5) stands. Replay is a named mode of `judge_write`.

**D-488 (pending enforcement).** For an unseen protected replay, G1 will also require verified
same-lineage evidence before looking up protected targets. The original author still needs scope
writability and the device retains its own standing and scope visibility checks. The live writer's
local origin and a replay's verified evidence are separate inputs. Implementations and the
reference evaluator must agree on the protected forms and dispositions in the
[restore evidence contract](RESTORE_AUTH.md#3-restore-acceptance-and-recovery-limits).

**The two refusal classes (round 10).** Every refusal the server builds on the write path names its
class where it is built: `WriteDenial::standing(StandingSite::…)` (G0, G1 or G5: asked in live
*and* in a replay) or `WriteDenial::live(LiveSite::…)` (a rule
a replay skips). The site enums are the registry: one `refusal_sites!` list in `access::write::denial` declares each
site once with its class, `WriteDenial` is sealed (a private field) so nothing else can build one,
ingest turns a denial into an ack in one place (`ingest::denial_ack`), and a §6.5 scan fails on an
unclassified constructor, a `WriteDenial { … }` literal or a bare `AckResult::err` anywhere else.
`every_refusal_site_answers_like_the_reference_in_replay` iterates `RefusalSite::ALL` through an
exhaustive `match`, so a new site without a replay row does not compile. In a replay the G5 checks
are **raw**: the live suppressions that answer a hidden target's space as unknown
(`channel_lacks_view`, `read_target_reachable`) stay live-only, so a replayed write into a hidden
channel of another space is refused "in another space", as the reference's
`check_foreign_space`/`check_foreign_scope` refuse it.

In the table, `owner`, `target`, `rules` and `poll` are the modules of `access::write`.

| Site | Class | Server rule | Reference rule |
| --- | --- | --- | --- |
| `Validate` | standing G0 | `op::validate` (`validate_new` live) | `g0_write_shape` `validate` |
| `ForeignSpeaker` | standing G0 | `owner::foreign_speaker` | `check_foreign_speaker` |
| `FrontOwnership` | standing G0 | `owner::foreign_front` | `check_front_write_ownership` |
| `RelationshipTarget` | standing G0 | `profiles::relationship_write_allowed` | `check_relationship_target` |
| `HandleConflict` | standing G0 | `handles::refused` (collision and `valid_claim`) | `check_handle_conflict` (both, since round 10; one text, `handles::INVALID_CLAIM`) |
| `ForeignReference` | standing G0 | `owner::foreign_reference` | `check_account_entity_refs` (relationship `type_id` since round 10) |
| `KeyShape` | standing G0 | `keys::shape` (E2a: a key record's shape, D-504's algorithm checks first) | `g0_write_shape` `key_shape` (the same core `keys::records::shape`) |
| `ScopeWritable` | standing G1 | `access::scope::can_write`/`can_access` | `g1_write_standing` |
| `ServerOnlyFollow` | standing G1 | `follow.request`/`set_prefs` from a device | `g1_write_standing` |
| `ServerOnlyTally` | standing G1 | a poll tally from a device | `g1_write_standing` |
| `ServerOnlyMarker` | standing G1 | a `remap.unpacked` from a device (D-548; a preserved restore copy of the server's own passes); a held change's marked tombstone from anyone (IDENTITY §8.7) | `g1_write_standing` `server_only_marker` |
| `SealGate` | standing G1 | `accounts::gate_of` (`Gate::Seal`) at the top of `write::judge`, first after a suspension's hold (ENCRYPTION §9.1, D-487, D-503) | `g1_seal_gate`, top of `eval_write` |
| `KeyAuthor` | standing G1 | `keys::author` (a key record from the server, a token, or another scope) | `g1_write_standing` `key_author` (core `keys::records::author`) |
| `ForeignScope` | standing G5 | `owner::foreign_scope` (raw in a replay) | `check_foreign_scope` |
| `ForeignSpace` | standing G5 | `owner::foreign_space` via `replay_refusal` (raw in a replay) | `g5_replay_checks` `check_foreign_space` |
| `ReferPrivate` | standing G5 | `owner::replay_refusal` | `g5_replay_checks` `refer_private` |
| `KeyReference`, `KeyStale`, `KeyConflict` | standing G5 | `keys::against` (a name not the account's or not live, a record against the registered seal key; `stale_key`; `conflict`) | `g5_keys` (core `keys::records::against` over `World::keys`, folded from the log's admitted key records (`Facts::key_records_after_seq`) and `Facts::devices`) |
| `HeldErase` | standing G5 | `ingest::erase`: "Delete forever" of what is not the account's, and a restore copy of one where it was not deleted; live, what `admit_erase_group` refuses (IDENTITY §8.7) | `g5_replay_checks` `delete_forever`, the part that needs no ledger |
| `LevelGate` | live | `accounts::gate_of` (`Gate::Level`) and `accounts::below_level_may_push` at the top of `write::judge`, beside `SealGate` (IDENTITY §11.2, D-185, D-528); also `held::waits_for_held_review` there, which with held review off judges a restore replay too (D-556) | `below_level`, `below_level_may_write`, top of `eval_write` |
| `SubjectMismatch` | live | `op::subject_mismatch` | `g0_write_shape`, `!preserved` |
| `SelfMember` | live | D-003 self member | `d003_self_member`, `!preserved` |
| `ForeignItem` | live | `owner::foreign_item` | `check_foreign_item_owner`, `!preserved` |
| `TargetHold` | live | `target::target_hold`'s permanent half | `apply_hold_rule` (G2–G4) |
| `PreRelatedChannel` | live | `target::pre_related_channel_denial` | `g2_to_g4_write_targets` |
| `RelatedReach` | live | `target::related_write_refusal` | `g2_to_g4_write_targets` |
| `WriteDecision` | live | `rules::write_decision` (bar its G5 pair) | G4, `g6_state_write`, `g7_identity_write`, `g8_right_write` |
| `ReadOnly` | live | `access::state::of` (D-271) | `g6_state_write` |
| `RestoreAllowed` | live | `restore::allowed` (D-053) | `g8_right_write` |
| `PollVote` | live | `poll::denied` (vote, close) | `g8_right_write` |
| `PollNudge` | live | `poll::denied` (nudge) | `g8_right_write` |
| `EmojiName` | live | the emoji name pre-check | `g8_right_write` (emoji name); a replayed collision is stored and renamed to the first free `name_2` (D-485) |
| `ReplacesErased` | live | `ingest::erase::replaces_erased`: a placement for a change deleted for good (IDENTITY §8.7) | `g5_ownership` `replaces_erased` |

Not refusals, and outside the registry: the holds (`WriteDenial::hold`, `blob_pending`, `slow_mode`,
all live-only), the D-167 suspension hold (a device push of a suspended account waits, in both
modes), and `ingest::unprocessable` (the projection could not apply an op the gates allowed).

Every site is asked by one function, `access::write::judge` (since ACCESS-1b stage C, 2026-12-29; D-548's
`ingest::refusal_of` was its middle). Ingest calls it once, after op-id idempotency and before it stamps and
stores, and so does the server's unpack of a remap's plan, for each entry. A new check goes there, in its place
in the order; the table test `judge_answers_as_accept_does` pins each row's answer and the order of six pairs of
sites. One answer is ingest's own, right after it: whether a "Delete forever" may be taken
(`ingest::admit_erase_group`), which needs the op's whole unit. With `HeldErase` and `ReplacesErased`
there are 34 sites, 20 standing.

### 2.3 The hold rule: one answer for hidden and unknown

A write names **targets**: the message or poll it changes, the channel it writes into with that
channel's chain, and any message it refers to (`reply_to`, `forward_of_id`, a new thread's parent).
Every world-dependent check about a target (create-only, same space, payload message ids,
references, authorship) runs in G5, **after** G2–G4 said the subject may see that target (§2.9). If
the subject may not see a target, or the log has never seen it, the answer depends only on the op's
kind and the subject's standing in **the op's space**, the space in the op's own `scope`
(`space:<id>`), never the target's:

| Write | Subject | Answer, the same for a hidden and a never-seen target |
| --- | --- | --- |
| hold-eligible kind, `space:` scope | owner or present member of the op's space | `Pending(unknown_parent, 30 s)` |
| hold-eligible kind, `space:` scope | anyone else | `Deny(forbidden, "no such message")` |
| hold-eligible kind, `account:` scope (`poll.vote`, `poll.nudge` have no op's space) | anyone | `Pending(unknown_parent, 30 s)` (today's unknown-poll answer) |
| `message.send`/`message.forward` into a destination channel, including a thread whose chain has a hidden or never-seen ancestor (D-480) | anyone | `Pending(unknown_parent, 30 s)`, carrying the text below, so an honest early-arriving send waits instead of being lost; a device that gives up at the hold cap files that text. The hidden and never-seen halves answer alike at every step |
| any other write into a channel (`channel.*`) | anyone | `Deny(forbidden, "you don't have the <perm> permission in this channel")` (D3 r8's view-first text) |

**Hold-eligible kinds**: `message.edit`, `message.delete`/`restore`/`pin`/`unpin`,
`reaction.add`/`remove`, `message.poll_close`, `poll.vote`, `poll.nudge`, `channel.create` with
`parent_message_id`, `handover.ack`, `checklist.set`, and any write whose `reply_to` or
`forward_of_id` names a target it may not see.

Rows that depend on the target, all about the subject's own items, so they reveal nothing:

| Target | Answer |
| --- | --- |
| authored by the subject's account, no longer visible to it (lost view, D-453) | `Deny(forbidden, "you don't have the <perm> permission in this channel")` at once, as today: an honest offline edit is refused with a reason, never held |
| erased, authored by the subject's account | `Deny(forbidden, "that message was erased")` |
| erased, authored by another account | the never-seen row |
| authored by the subject's account, in a channel that has not arrived, in a space the subject owns | the target passes and the later gates decide: a restore may bring a delete back before the channel |

A chat that is not all here or is damaged (§2.4: its channel or a parent message missing, a parent in another space,
no recorded root) shows nobody another account's message, whichever space the write names. In a thread whose parent
message is in **another space** nobody writes at all, its space's owner included: `channel.*` and `read.*` get the
permission text above, a send its hold, a write on the author's own message there D-271's "This thread's chat can't
be found". No answer depends on the foreign message.

**Accepted oracles** (D-446). *Create-only*: a `message.send`/`forward` naming an existing id whose
message is hidden from the sender, a `channel.create` naming an existing hidden channel's id, or a
`channel.*` op (set, archive, delete, restore, permission) sent by the space's owner naming another
space's channel, into a channel or space the sender may write, is refused while a fresh id is
accepted (a `channel.*` op on a channel the log never saw is how a create-then-set batch converges). The check runs after
`view` on the **stored** channel (D3 r8), so the text is the generic permission text, but
refused-versus-accepted still says the id exists. Closing it would mean accepting the op and
dropping it, losing a device's words silently. The prober must already hold an 80-bit random id
whose only sources (quotes, forwards) already showed the content (NOTES, I-D3a). *First scope*:
D-119's check on another account's entity id (G0) is the same kind. Test A.4 excludes all three by
name (`create_only_collision_on_hidden_id`, `create_only_channel_on_hidden_id`, `first_scope_collision`).

An honest device acting on its own uploading (`blob_pending`) or slow-mode-held op — a reaction, new
thread, `reply_to`/`forward_of_id`, or send into a held thread (`I-D3c`) — hits `Pending(unknown_parent)`
(or `Deny(forbidden)` for the unaccepted thread). Core's `ClientStore::parent_state` (`Rejected > Pending
> Unknown > Confirmed` over `deps(op)`) and `ClientEngine::pump` (typed `(table, entity)` send ordering:
a dependent waits for the op that creates what it names, in flight, held or still pending — restore
copies included) and the server's transitive same-batch `held` propagation (`app/sync.rs:1386-1420`,
over `sync::deps` + `sync::stored_dep`) (`ACCESS-core-deps`, §3.1, §7) must land before slice 1b's ingest
commit so honest flows wait uncapped instead of hitting *Sync issues*'s 5-retry cap (D3 `64734a03`).
Remaining capped holds are forged ops plus an owner's early `reaction.add` (r7 Hydrogen 5). Outside this
rule: `blob_pending` (G0) and causal holds for an op whose own entity the projector does not know.

### 2.4 G0 Shape — well formed, owned, not damaged

G0 reads the payload and the op's own scope; it never looks at a message or channel the op names
(those checks are G5's, after G2–G4, §2.3).

- `op::validate_new` (replay: `op::validate`); malformed → `bad_request`.
- **Subject of the op**, once, by `access::subject(op)` (core `op::message_subject` as tightened on
  D3 `2ffe8e30`): the entity for entity-keyed kinds, the projector's key for set kinds (a reaction's
  `target_type`/`target_id`, a read mark's `message_id`), no fallback; a payload id that disagrees
  is `bad_request` (`op::subject_mismatch`, D-123). Historical ops are judged by their entity.
- **Ownership of account entities** (D-119): a member, group, field, state, follow, bucket, list or
  feed lives in its first scope (`owner::foreign_scope`; for message and channel entities the same
  check runs in G5); payload ids of other accounts' members, fields and attachments are refused;
  front writes are `account:<author>` with owned subjects (`owner::foreign_front`; a `remove` of a
  foreign subject is allowed); relationship targets (`profiles::relationship_write_allowed`); handle
  claims (`conflict`); a blob hash needs having it, else `Pending(blob_pending)`.
- **Damaged rows fail closed**: NULL `space_id`, a thread with no `parent_message_id`, a missing
  ancestor channel, a cross-space hop, a cycle, a stored chain deeper than 32, malformed
  `member_ids`/`visibility`/`roles` JSON. All answer as `Unknown`.

### 2.5 G1 Standing

- The session or token is valid; a token reaches only its scopes, and `own_only` marks every read
  as "own items only, ancestors included" (G3, G4).
- Writes: `suspended` (D-167); `upgrade_required` below the account's identity level except read
  marks and the device's own prefs (D-185), asked right after the `seal1` gate and before any shape
  check, live only (`LevelGate`). Those exceptions are then judged as any device's are, and a
  final refusal of one is answered `upgrade_required` too, whichever rule gave it (D-528; a hold
  stays a hold); `SERVER_DEVICE`-only kinds (`*.poll_tally`,
  `follow.request`, `follow.set_prefs`, `remap.unpacked`; core's `SERVER_ONLY_KINDS`); the `server` scope only for `is_admin`; the op's scope must
  be writable and accessible to the session (`can_write`, `can_access`).
- The `seal1` version gate (ENCRYPTION §9.1, D-487, D-503; E2a): a device of a sealed account whose
  `hello.caps` lacks what `account.needs` names writes **nothing** — every push is refused
  `upgrade_required` (`retry: false`), plain spaces, read marks and its own prefs included (no
  `identN`-style exceptions), and in a restore replay too (a standing site, `SealGate`, unlike the
  identity gate's replay pass). It is asked first, right after the duplicate check and a
  suspension's hold, before any shape check (ENCRYPTION §4.9 "Algorithm checks" step 0); the
  reference asks it at the top of `eval_write` (`g1_seal_gate`, `Principal::Device { caps }`, the
  account sealed once `World::keys` holds a root). A REST write (stored as the server's op, so
  ingest can't see who asked) is judged by the caps of the device's latest hello (`device.caps`)
  through `accounts::write_bar`, the one answer every route and the upload admission ask;
  `tests/version_gate.rs` lists every mutating route with what it answers, and why the few outside
  the gate are (`PUT /devices/seal-key`, signing a device out, revoking a token, exports).
- Stage 1's key records (E2a): a device of the owning account in its own scope, never the server or a
  token (`KeyAuthor`); their shape is G0 (`KeyShape`) and their references to applied state G5
  (`KeyReference`, `KeyStale`, `KeyConflict`), all through core's `keys::records`.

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
   account. `floor` is an OR (earliest applicable floor) inside G4:
   - for a present member: no floor with space-level `history` (`space` account override, role,
     `everyone`, base set), else the current join (earliest join received after the latest leave,
     D-160);
   - for an account with a `view`-allowing channel account override (`let_in_at`, §4.4): no floor
     if that channel account override allows `history` (D-454, scoped strictly to the guest floor;
     members' space-level `history` stays untouched), else `let_in_at`;
   - when both apply (a guest at `let_in_at = G` who joins the space without space `history` at
     `J > G`): **D-454 (Q54, confirmed)** — the **earliest** applicable floor
     (`min(member_floor, guest_floor)`), so joining never hides pre-join guest messages;
   - unknown → fail closed: also for a message with no channel and in a chat with no recorded root (§4.6),
     for everybody but the author. One list of floors (`item::floors_sql`) gives the server's two forms, the
     per-message test and the chain walk's cutoff, so live delivery and the digests cannot answer differently.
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

Walk from the object to its root (`ancestry::walk`, moved into `access/chain.rs`; `chain` in the
reference): every hop in the starting channel's space, no repeated channel, at most 32 thread hops
(D-442), every ancestor message passing `item_ok(…, Ancestor)`.

| Walk outcome | Reads | Writes |
| --- | --- | --- |
| reaches the root, all ancestors pass | pass | pass |
| an ancestor hidden from the subject (fails `item_ok`) **or** never seen | `Unknown` | the hold rule (§2.3): one answer for both, for every write kind |
| an ancestor **erased**, its tombstone saying where it was (D-463; its creating op is in the log, purged: `chain::message_erased`) | `Unknown` | pass to G6 if G2 passed on the recorded root and the erased message passes the aside, token and history parts of `item_ok` on its kept fields; G6 refuses with "The message this thread belongs to was deleted" |
| damaged (NULL ids, cross-space, cycle, too deep, or an ancestor purged before D-463) | `Unknown` | `Unknown` (the hold rule) |

D3's `WalkOutcome::MissingParentMessage` covers erased and not arrived; `access/chain.rs` splits it
with `target_erased`. An erased message keeps its op row's `account_id` and `received_at` and, under
D-463 / amended D-457 (`chorus_core::op::TOMBSTONE_KEYS`, re-exported as `data_locations::TOMBSTONE_KEYS`),
payload `channel_id`, parent/thread ids, and **only** `visibility.mode` (never `member_ids`/`bucket_ids`);
a purged public `message.send`/`message.forward` that omitted `visibility` writes `{"mode":"all"}` so
threads below stay open. That satisfies G2 on the recorded root plus aside/history checks, sending
D-271's reason only to those who could see the chat (`#secret` non-viewers get `forbidden`). Pre-D-463
purges left a bare `{"purged":true}` tombstone, without `channel_id` or `visibility`: the chain ends there, the thread has
no recorded root, and it is a damaged chat like any other. Nobody is shown it, and a write on another account's message in it
gets the hold rule's answer. The author's own message there is refused (delete too): with D-271's reason if the purged parent
was theirs, else "that item is private".

### 2.9 G5 Ownership and target checks (writes)

Run only on targets that passed G2–G4 (§2.3 answers the others):

- **Create-only**: a `message.send`/`forward` (or `channel.create`) with a new op id on an
  existing entity is refused ("that message already exists", "a message's channel cannot be
  changed", "that message belongs to another account"), after `view` on the stored channel (D3 r8),
  in whichever space that is (ACCESS-1c: before, an id used in another space's hidden chat was answered
  "in another space" when public and "that item is private" when not).
  Exact retries are answered by op id first. A channel's `space_id`, `kind`, `parent_message_id`,
  `special` and root never change.
- **Same space**: a target in another space is refused (`owner::foreign_space`); a message or
  channel entity in another scope (`owner::foreign_scope`); payload message ids of another account
  (`foreign_reference`).
- **References (`refer`)**: `reply_to` and `forward_of_id` must name a message the author may
  `fetch` (`view` included); a hidden or never-seen one takes §2.3, for an owner or member too (since
  ACCESS-1b stage C).
- **Authorship**: only the author edits a message (D-073). Deleting your own message needs only
  `view`; deleting others' needs `manage` (G8). Moderation targets passed G2–G4 for the moderator, so
  another account's aside is `Unknown` (r6 Astra 8).
- **DM `member_ids`** (D-098): on `channel.create`/`channel.set` in a DM they name only members of
  the space's accounts, and an account changes only its own side's listed members.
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
  poll or a non-public visibility (D-160). Space bits: `invite`, `history`; `history` also on
  account-target channel overrides for the guest floor only (D-454).
- Root `channel.create` needs the owner, an admin or a DM participant (D3 treats DM participants as
  managers); a thread needs `thread` on the parent's root and depth ≤ 32 (`thread_too_deep`, D-442).
- **Restore** (`message`, `post`, `member`, `group`, `channel`): the creator or the latest deleter
  (`chorus_core::restore::allowed`), never the owner or a moderator by role; here, after G6, as today.
- Space ops: `space.*` other than the below need owner or admin, **and DM participants may not**
  (`rules::write_decision`); `space.leave` of yourself: any present member except the owner and never in an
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
judge_write(s, op, now):
  G0, G1 on the op                                   -- shape, standing
  targets = §2.3 targets(op)                         -- target channel (+ chain), stored channel if entity exists, references
  G2..G4 on targets (§2.3 if hidden or never seen)   -- unconditionally, before any diff
  G5 on subject(op) and targets                      -- create-only (on new entity id), same space, `refer`, authorship
  world' = fold(world, op)  using subject(op)'s whole op history (LWW clocks, implicit segments)
  effects = diff(world, world')                      -- only ADDS checks: attach, poll, aside,
                                                     -- attributed members, new thread depth
  G6 on chain; G7 for each stored attributed unit at now; G8 for the action and each effect
```

G2–G4 run on §2.3's targets (the channel written into, the stored channel when the entity exists, and
any references); a brand-new entity id of `message.send`/`forward` or `channel.create` feeds only
create-only in G5, never G2–G4 (otherwise every new send would trigger §2.3). The target checks run
whether or not the op changes anything, so an LWW-losing or no-op write on a hidden or closed target
is still refused (Hydrogen H3). The fold uses the entity's history, the same `model::fold_message`
devices run (D3), so a field whose clock loses is judged as lost. An edit can't change a message's
`authors` or `attachments` (D-227; ENCRYPTION §3.3 binds them into every sealed field), so the fold
keeps the creating op's `authors` and their implicit segment, and an edit attributes words only
through `segments`. (r6 Astra 5 had an authors-only edit regenerate the implicit segment; the E1
merge reconciled that with D-227, which takes precedence.) The reference computes `diff` generically over the whole folded
world; the server's `access::effects(kind, history, op)` is per kind; the differential test compares
them.

`receive` of an op is the reverse: a reader gets an op if it may `receive` the op's subject **as
stored now**, never by its payload's `channel_id` or `visibility` (r7 Opus 4).

### 2.12 Field redaction

Object-level `can` is not enough where one row names another object. One function,
`access::redact`, scrubs output rows: a `reply_to` / `forward_of_id` / `reply_to_channel_id` the
reader may not `fetch` is removed (`access::redact`: `link_replies`, `CurrentView::card`); author cards and avatars
for an account with `space.set_sharing.member_names = false` (D-133, `spaces::authors`,
`author_avatar_visible`); poll voter identities except the reader's own (D-086); pronouns by the
profile rule (D-147 point 3); on journal rows, `reply_to`/`repost_of` and reaction names (D-154,
slice 4).

### 2.13 Journal objects

Posts, profiles and parts have an account root. G2 is the **audience** (`posts::audience_sql`,
`profiles::Viewer`: `private` · `friends` · `followers` · `following` · `buckets` · `server`; an ended
follow removes follower and bucket reach; malformed fails closed; D-101, D-115, D-129). G3 is the
quote chain (D-127: a quote borrows the quoted audience). G4 is `member.visibility`, then the part's
`field_visibility`. Post alerts re-judge `fetch` at delivery (D-106, D-147). A subsystem profile
shows parts' posts only on its own devices (D-452). Feeds, lists, relationships, post references,
`highlight.add` and `post.react` are slice 4 (Appendix B).

### 2.14 Every current rule and its gate

"W" marks a widening rule; each sits inside one gate.

| Rule | Decision | Gate | W |
| --- | --- | --- | --- |
| Internal, shared and DM spaces; messages sent as members | D-006 | G2 | |
| The `seal1` version gate: a sealed account's device below it writes nothing (every push, plain spaces, read marks and own prefs included; live and in a restore replay) and is sent no op holding an envelope (a device filter beside `read::receives`, §4.1, not an access rule) | D-487, D-503 (ENCRYPTION §9.1) | G1 (`SealGate`) | |
| Stage 1's key records: shape, a device of the owning account, references to its applied state | ENCRYPTION §4.8, D-504 | G0, G1, G5 (`Key*`) | |
| Asides only the sending system sees | D-010, D-160 | item rule; G8 `aside` | |
| Chosen-member audience on a message | D-010, D-265 | item rule (account; `find` audience) | W (`see_messages`) |
| Roles, channel and space overrides | D-047, D-160 | G2, G8 | W (channel over space) |
| Guests of one channel | D-047, D-160 | G2 | W |
| Guests see from when they were let in, unless allowed history on the channel (+ earliest floor when joining without `history`) | D-454 (Q49, Q54) | item rule | W (channel `history` for guest floor; earliest floor) |
| Owner, admins, DM participants | D-047, D-160 | G2, G8 | W |
| DM participants never change `space.*` | `rules::write_decision` | G8 | |
| Owner and admins read-only in closed chats | D-271 | G6 | |
| Only the author edits; `manage` moderates; `refer` checks `fetch` | D-073 | G5, G8 | |
| Restore by creator or latest deleter | D-053, `restore.rs` | G8 (after G6, as today) | |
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
| Ownership at ingest; payload ids own; blobs need having | D-119, D-123 | G0 (account entities), G5 (message and channel targets) | |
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
- **F4, F5, F7 Not access**: rates (slow mode, nudge cooldowns, rate limits, quotas); retrying a
  `Pending` (the sync engine owns retries, the cap and `parent_state`/`pump` dependency waits, §3.1,
  §7); devices-only views (never on the server).
- **F6 Wants are not access**: notification prefs, mutes, levels, `inbox.shows`, the kept-chat
  member DM rule. They only narrow, so outside DMs cheap wants (`channel_level`, `kind_wanted`)
  skip quiet recipients **before** `identity::policy` (saving `SPACE_FOR_POLICY` and
  `EXCLUDED_CHANNELS` too, as on `f98d016b`), and `identity::policy` runs the shortcut before
  `identity_cache`/resolve (§4.3).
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
`notify_payload` models access (`can(notify)`) only, never wants (§2.15 F6, §6.1 A.5).

Writing rules: one function per gate under ~80 lines with D- rows in its doc comment; the chain is a
`loop` with a `BTreeSet` and hop counter, never recursion; no early-outs; every `Deny` carries exact
code and text. Shared with server only: data types, `op` (validation, `message_subject`,
`subject_mismatch`), `model`, `perms::resolve`, `restore::allowed`, and the identity resolver
(stages 1–4). Two core changes have board rows in `PROGRESS.md`:

- **`ACCESS-core-deps`** (closes I-D3c client half; **must land before slice 1b's ingest commit**):
  - **`deps(op)`:** union of non-empty `op.entity()` and `op::message_subject(op)` (omitting `op`'s
    own entity when `op` is `Action::Create | Action::Append` so a creating op's new id never reads
    `Unknown`, while non-creating `channel.set`/`archive`/`delete`/`set_permission`, `post.edit`/`delete`,
    `member.set`, `group.add_member`, `attachment.set` keep `op.entity()` tracking), `payload.parent_message_id`,
    `payload.reply_to`, `payload.forward_of_id`, and `payload.channel_id` (`creating.id != op.id`).
  - **`parent_state(id)` lattice across `deps(op)`:** **`Rejected > Pending > Unknown > Confirmed`**
    — `Rejected` if any dep has a rejected creating op (`o.id != op.id`) or is in `dismissed_parents`;
    else `Pending` if any dep has a local unconfirmed/restoring creating op; else `Unknown` if any
    dep is `Unknown` or `deps` is empty; `Confirmed` **only** when `deps` is non-empty and all are `Confirmed`.
  - **Typed send ordering in `pump` (`(table, entity)` pairs, D-443):** a dependent never rides with —
    or overtakes — the op that creates what it names. `hard` is the set of `(table, entity)` pairs
    created by ops in flight or held; `soft` every pending op's. `fill_batch` walks the outbox, skips
    an op whose `deps(op)` names a pending pair (its own created pair excluded), remembers it in
    `blocked_pending` (a head of blocked ops cannot starve the outbox, and `waiting()` can show "N
    waiting"), and `hard` grows with each chosen batch, so a dependent always waits one round trip per
    level (`a_dependent_never_rides_in_the_same_batch_as_what_it_names`, P-3). A walk cut short by
    `PUMP_SCAN` is never taken for a cycle: only a full scan with no `hard` blocker sends the earliest
    member of a synthetic cycle (following "waits for" links, never a dependent of it), so the pump
    cannot deadlock and the outbox order cannot decide a chain
    (`a_scan_cut_short_by_the_bound_is_not_a_cycle`, `a_cycle_of_two_pending_ops_does_not_deadlock`,
    `a_cycle_behind_a_long_head_sends_a_member_of_the_cycle`). A walk cut short with nothing in
    flight is resumed in the same pump, so the pump never goes idle with no event to wake it
    (`a_welcome_sends_a_creator_behind_a_long_blocked_head`).
    Creating entities are classified only by `op::creates` (+ `op::set_upserts` for upsert-only tables,
    through `op::creates_for_send`), never by a payload walk, and the `(table, entity)` pair they make
    is built in exactly one place, `sync::created_dep` (`sync::stored_dep` is its `op::creates`-only
    wrapper), so the pump and `parent_state` agree: `pending_creates` walks the new outbox every
    pump, `restoring_creates` is indexed once per connection (`ClientEngine`'s `Creators`, checked
    against `ClientStore::unaccepted` on every hit), so a large restore is classified once
    (`a_large_restore_is_classified_once_not_once_per_pump`) and restore copies obey the rule among
    themselves (`a_restoring_reaction_waits_across_a_batch_boundary`), and a refused upsert-only parent reads
    `Rejected` at once (`an_upsert_only_parent_holds_and_reads_rejected_like_a_create`,
    `a_held_restore_copy_holds_a_new_op_that_names_it`). Keying by `(table, entity)` means a thread
    sharing its parent message's UUID never collides. Rejected/dismissed ops leave `in_flight`/`held`
    (`rejected` lets dependents push and fail via `parent_state`), so `pump` never waits forever.
    Cases: `reg_id3c_reply_to_own_uploading_message`, `reg_id3c_thread_and_reply_on_slow_mode_message`,
    `reg_id3c_transitive_hold_3op`, `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown`.
  - **Server same-batch transitive `held` (`crates/chorus-server/src/app/sync.rs:1386-1420`):** when a
    single `Frame::Push` batch holds a dependent op `o` whose `chorus_core::sync::deps` match an
    earlier held `(table, entity)` and `o` creates an entity (`sync::stored_dep` = `op::creates` +
    `sync::created_dep`), also push `(table, entity, code, wait)` into `held` (if absent) before
    `continue;`, so offline reconnect batches `[M1, T1, M3]` and >30 s upload retries hold `M3`
    instead of rejecting it with `Deny(forbidden)`. `reg_id3c_transitive_hold_3op` and the raw-batch
    half of the cases above cover both single-batch offline push and online retry while `M1` is held.
- **`ACCESS-core-cap`** (closes I-D3f; before slice 3 exports to clients — done 2026-11-27):
  `MAX_THREAD_DEPTH` (32) is defined once in `identity::access` and re-exported by the server's
  `ancestry`; `chat_at` answers `Answer::unknown(Reason::Default { rule: "too_deep" })` past 32
  thread levels and `exclusions` reads at most 32 parents, cycle check first as the walk does, so a
  device holding a deeper chain matches the server's refusal instead of offering a composer.
  `fixtures/identity/access/depth.json` pins depths 32 and 33, including a `chat_exclude:` row on
  the root channel read across the 32 hops (the 5,000-level chain and the `exclusions` hop count are
  Rust tests). Everything else is written again.

### 3.2 How the World is built

**From the accepted op log only**, never from projection tables, so a bug in `project.rs` shows up as
a difference. `World::from_log(ops, facts)` folds the ops in server order with core's `model` and
derives: `seen` and `erased` (so erased and not-yet-arrived differ); join times, guest let-in times
(§4.4), role and override histories; thread roots from the structural ids a purge keeps (§4.6);
recorded fronts as a history keyed by server time, so `can(…, now)` picks the state at `now`; and
each entity's op history for the LWW fold of §2.11. `facts` are only what the log cannot carry: each
op's `received_at` and sequence, purge events, and the session or token of each push. Enqueue and
delivery are two calls with two `now`s on the same World, never a snapshot swap.

### 3.3 Clients (slice 3)

Clients get **scoped** exports, not the whole World: `access::can_channel(chain, own, config)` and
`access::can_message(chain, message, own, config)` taking one channel chain, the account's own
identity config and the needed flags, through wasm and UniFFI. They answer only the account's own
questions (which controls to show, which chats to list). A client may cache answers, never compute
them.

---

## 4. Slice 1: one access module, no new tables

### 4.1 The module

`crates/chorus-server/src/access/`, the only place in the server that answers an access question.
The right column is where the answer used to be (names of D3 merge `d859c6f6`; `perms.rs`,
`visibility.rs` and `ancestry.rs` are gone):

| Question | One function / generator | Replaces |
| --- | --- | --- |
| What is this op about? | `subject::of(op)` (core `op::message_subject`) | `perms::message_target`, the keys in `visibility::visible_with` and `backfill_for_public_send` |
| What is this thread's chain? | `chain::walk`, `chain::sql`; erased and never seen told apart | `ancestry.rs` whole (`walk`, `chain_admits`, `root_channel_sql`, `visible_channel_sql`, `thread_parent_meta`, `thread_parent_id`, `channel_structure`, `descendant_threads_and_messages`, `check_new_thread_depth`), `perms::target_erased` |
| Rights on a space or root channel | `rights::space`, `rights::channel_sql` | `perms::can_sql`, `can`, `can_space_sql`, `can_space`, `is_member` |
| Item visibility, leaf or ancestor | `item::sql`, `item::ok` | `visibility::PUBLIC_MESSAGE_SQL`, `visible_message_sql`, `history_sql`, `history_cutoff`; `CurrentView`'s `audience`, `cutoff` |
| Read a message, channel, space, attachment, blob | `read::message_sql`, `channel_sql`, `space_sql`, `attachment_sql`, `blob::can_read` | `messages::readable`, `visibility::channel_visible`, `visible_attachment_sql`, `CurrentView::message`/`channel_visible`, `blobs::can_read`, `receipts::eligible_space`, `app/typing::channel` |
| Does this op reach this reader? | `read::receives` (Rust, per op) and `read::receives_sql` (batched): one rule, two forms | `visibility::op_recipients` with `Chains`, `op_visible_to`, `visible_page`, `visible_digest_in`, `filtered_digest` |
| Chat closed, kept, who may speak? | `identity::policy(conn, account, channel, now)` (§4.3) | `identity_load::chat_policy`, `chat_policy_after`, `perms::kept_answer`, `private_chat`, `attribution`, `chat_target` |
| Chain state | `state::of` | `perms::read_only` |
| May this write be accepted? | `write::judge(conn, session, op, mode, now)` | `perms::write_decision`, `foreign_space`, `special_denied`, `visibility::related_write_allowed`, `channel_accessible`, `message_accessible`, `polls::vote_denied`, `close_denied`, `nudge_denied`, `fronts::write_denied`, the access parts of `ingest::accept` |
| Notification: queue, deliver, payload | `notify::may(..., now)`, `notify::payload` | the access parts of `activity::on_op`, `recipients`, `poll_nudge`, `handovers_after_front`, `source_accessible_for_delivery`, `refresh_poll_nudge`, `process_due`; `post_alerts::still_deliverable` |
| Export contents | `export::set` | the filters in `exports.rs`, `export_job.rs` |
| Field scrubbing | `redact::row` | `messages::link_replies`, `CurrentView::card`, `spaces::names_hidden`, `author_avatar_visible`, `authors` |
| Scopes held | `scope::refresh`, the only writer of `space:*` `scope_access` | `project.rs` space access, `perms::refresh_guest` |

`write::judge` (stage C, 2026-12-29) holds the gates in their order and asks its four parts:
`write::owner` (whose the entity, the scope and the named ids are), `write::target` (what the author may
see, act on and refer to; §2.3's holds), `write::rules` (what it may do in a chat it sees) and
`write::poll`; `write::denial` is the refusal type and its site registry (§2.2). Its `now` reaches
`identity::policy`. The parts are private modules, so nothing outside `access::write` can ask one; tests do through
`write::for_tests`. A scan (§6.5) fails when anything but ingest and the remap unpacker asks `judge`, when anything else
builds a refusal, and when an op is stored by a function that is not on its list. An import asks only whether its ops
touch what is another account's here (`write::imports_anothers`).

The version gate (ENCRYPTION §9.1, E2a) is **not an access rule**: it is a filter on the reading
*device*, applied beside the access answer. Since the ACCESS-1b merge (2026-12-08) it lives in
`access::read`: `Reader { account, gated }` carries it and `receives(conn, reader, op)` =
`gate_passes(reader, op)` (no op holding an envelope, core `seal::op::holds_envelope`, for a gated
reader) and `op_visible_to`; every sync reader (per-op delivery, pages, digests, the fan-out and its
two memos, the backfill) takes a `Reader`. The batched `read::receives_sql` form, when it lands,
keeps the account-level answer and the `Reader` keeps the device filter, one call per site.

**One rule, two forms.** Sync and fan-out need a per-op answer in Rust; digest pages and REST need it
in SQL. They are one rule written twice inside `access/`, declared so, and pinned by D3's
`tests/fanout_agreement.rs` (whole and windowed), which moves with them and grows a case for each
item-rule part. No other module may hold either form.

**History of the copies.** D3 left four copies of chain visibility (`I-D3e`): (a) SQL
`ancestry::visible_channel_sql`; (b) Rust `ancestry::chain_admits` behind `visibility::op_recipients`;
(c) `visibility::channel_accessible`/`message_accessible`; (d) `CurrentView::channel_visible`.
Integration had a fifth (`CurrentView::kept_chat_uncached`, capped at 8); the D3 merge (`d3b8aec3`)
already rewrote it over `ancestry::walk` as `CurrentView::kept_chat_visible` (sharing `kept_chat_rule`,
capped at 32). Slice 1b moved (c) under `write::judge` (`write::target`) and (d)/(e) into `access::read`;
(a) and (b) are the declared twin. All of them ask for a recorded root.

`scope_access` keeps one writer: `access::scope` recomputes an account's `space:*` row whenever
membership, roles or account overrides change (owner, present member, or guest with some `view`),
and the differential test checks it against the reference's reach (Neon 3.5).

### 4.2 Every reader and writer calls it

Appendix B lists every module and the `access/` function it calls, and the caller matrix (§6.5) has
a row for each. Ingest calls `write::judge` once, after op-id idempotency; nothing else in ingest
decides access (`ingest::admit_erase_group` judges a unit, not one write: §2.2). A reader of many
messages of one chat asks where the reader's history starts once (`item::channel_history_cutoff`:
`messages::page`, `CurrentView`), not per row. A guest gets a space's name from `read::space_sql`, never its member list (D3's
`spaces::accounts_in` returns it today: a leak for slice 1a).

### 4.3 Identity policy: D3's shortcut, then `identity_cache`

G7 goes through one function, `identity::policy(conn, account, channel, now)` (slice 1b threads
`now` instead of `crate::now_ms()`), in two steps:

1. **The proven shortcut.** D3's `identity_load::chat_policy_after` (with finding **4b** on `f98d016b`)
   answers without load/resolve when the chain's space is shared and has no `chat_exclude:` pref on
   any hop (`SPACE_FOR_POLICY` + `EXCLUDED_CHANNELS`): open, or closed if a hop is archived/deleted or
   space unreadable, pinned by `fanout_agreement::the_chat_policy_shortcut_equals_the_full_resolve`.
   **Slice 0 adds 4c**: for `space.kind == Some("dm")` strictly (`NULL` is `SpaceKind::Internal`, never
   DM), where no hop's `member_ids` names an account member (`MEMBERS` checks **all** `member` rows for
   `account_id`, including archived/deleted, matching `cfg.members.contains_key(id)`), every list is
   well formed (SQL `NULL` is empty; JSON `"null"`, non-arrays, and non-string items are malformed and
   never shortcut), **and** `excluded_on_chain` is false (D-264 hard DM exclusions), pinned by new
   exactness worlds in that test. `restricted` means "not answered by the shortcut". Malformed
   `member_ids` never shortcuts (fails closed); `find` in an internal space never shortcuts.
2. **`identity_cache`** (IDENTITY §1.7, §3.3; D-180; slice 0, reserving `0039`+ in `NUMBERS.md`):
   - **Storage, registration, and `backup::verify_rebuild`.** `identity_cache(account_id PK, version,
     config_seq, config_op_id, presence_seq, presence_op_id, config)` (`*_seq` default `0`, `*_op_id`
     default `''`; missing row = `(0, "", 0, "")`) + DB-wide `server_meta.generation`, initialized to a
     **fresh random 128-bit token/UUID** at DB creation/migration and rotated on every `project::rebuild`
     (incl. `rebuild_within`), `purge::run`, `backup::restore`, and migration (never `+1`, which also
     isolates parallel in-memory test DBs). The projector updates `(config_seq, config_op_id)` and
     `(presence_seq, presence_op_id)` in the op's tx. `identity_cache` is in `project::DERIVED` and
     `data_locations` (via `projections()`) and **skipped** in `backup::verify_rebuild` (`backup.rs`,
     like `scope_digest`); **`Db::read()` (`PRAGMA query_only = ON`) never writes `identity_cache.config`**
     (LRU fills on reads; DB `config` is `NULL` in Slice 0 or writer-only). The token is written in the
     final migration's own transaction, and a database that has no token at all (migrated by an older
     build, or with that write lost) has no usable cache key: `chat_policy` then bypasses all four LRUs
     and answers from the cold resolve, never from a collapsed `("", 0, "", 0, "")` entry.
   - **Rollback-safe cache key and tx-snapshot fills.** Do **not** forbid fills inside `SAVEPOINT
     accept_op` or `Db::read()` (`BEGIN DEFERRED`). The LRU keys on `(generation, account_id, config_seq,
     config_op_id, presence_seq, presence_op_id)` and stores `(Config, Presence, Resolution)` with
     `[valid_from, valid_until)`. Each `*_op_id` is a **chained revision id**, `rev = H(prev_rev ‖
     digest(op as stored))` (`chained_rev`/`stored_op_digest` in `access/identity.rs`, formerly `identity_load.rs`), not the op id:
     the key names the counter's whole history, so a fill can only ever be reused by the same
     history. The digest covers every field of the stored row a counter's reader folds — `id`, `kind`,
     `v`, `scope`, `entity_id`, `member_id`, `hlc`, `occurred_at`, `device_at`, `account_id` (the pref
     projection keys on it) and the canonical payload — and leaves out, because no such reader folds
     them (ACCESS-0 r4 N1): `seq` (a rolled-back rowid is reused), `received_at` (readers order by
     `occurred_at`/`hlc`), `device_id` (a device pref names its device in the payload), `tz_offset_min`,
     `mono`, `boot_id`, `time_source`, `time_suspect` (clock evidence already folded into
     `occurred_at`), `seen_seq` (never projected) and `restored` (a replay stores the op as first
     written); a reader that starts folding another op column must add it to the digest. It is
     computed once per bump, once for all the spaces a late parent message bumps (N2). It is needed because an
     op id alone does **not** determine a stored row: the server re-stamps `occurred_at` on every
     attempt (`ingest::accept` → `time::correct`, from the receive time and the session's clock
     sample), and a client outbox can resend a queued id with a coalesced payload, so the same id can
     be stored twice with another time or content (Opus r4 M1′). That is the stronger guarantee
     Opus r3 M1 asked for: `op.seq` is a SQLite rowid without AUTOINCREMENT, so a rolled-back seq is
     handed out again and the same `(seq, op_id)` can come back after a *different* committed prefix
     (a `SAVEPOINT` rollback, a whole-batch rollback, and a retry that reuses the rowid); with
     chaining that is a different revision id and a miss, while production `message.send` fan-out
     inside `accept_op` safely warms recipients' entries. Keep an optional `no_cache_fill` guard
     **only** for synthetic test dry-run `SAVEPOINT`s (§6.1 A.3) to avoid LRU churn.
   - **Timed and presence bounds (`[valid_from, valid_until)`).** Reconciled with IDENTITY §1.7 (cache
     **current**, non-historical presence only): `valid_from = max(latest_front_boundary_le_at,
     prev_timed_boundary)` and `valid_until = min(next_future_front_boundary_gt_at, next_timed_boundary)`
     (from `since_at`/`until_at`, `TimeRules`). Configured accounts: `latest_front_boundary_le_at` is
     `max(coalesce(occurred_at, device_at))` over applied `front.*` ops `<= at` (slice 0 added the
     missing `'front.unretract'` to the one front-op predicate, `front_ops_where!` in
     `identity_load.rs`, shared by the cold bounds and the cached times — L1), and historical calls
     (`front_ops_later
     == true`) **bypass cache without reading or filling** (`+∞` presence bound when `false`). Legacy
     accounts (`front_interval`): `max({start_at <= at} ∪ {end_at <= at})` and `min({start_at > at} ∪
     {end_at > at})`.
   - **`Chats` cache.** Scoped per call to the chain's space only, read after `SPACE_FOR_POLICY` (live
     space in `scope_access`). Store `(chats_seq INTEGER NOT NULL DEFAULT 0, chats_op_id TEXT NOT NULL
     DEFAULT '')` on `space` and read them in `SPACE_FOR_POLICY` at zero extra queries; update in the op's
     tx on `channel.*` and late parent fills (`message.send`/`forward` resolving a thread's
     `parent_message_id`); key the `Chats` LRU on `(generation, space_id, chats_seq, chats_op_id)`.
     The key carries no account because the rows are account-independent **only after** the
     readability gate: `chats_for` takes a `ReadableSpace` proof that only `identity_load::policy`
     constructs, after `SPACE_FOR_POLICY` said "readable", so a caller that skips the gate does not
     compile (Opus r3 N1).
     `rebuild` clears `DERIVED` (resetting `space.(chats_seq, chats_op_id)` to `(0, '')` where single-op
     fast paths skip `after_insert`) and rotates `generation`; `backup::verify_rebuild` (`backup.rs`, like
     `front_review` and `read_state`) compares `space`'s authoritative columns excluding `chats_seq, chats_op_id`.
   - **Lazy invalidation.** Front ops bump `(presence_seq, presence_op_id)` only (warm re-resolve
     from the cached `Config` and the entry's stage-3 `GraphCache`, keyed on
     `(generation, account, config_seq, config_op_id)`, the release and `identity::timed_bounds`
     (R2a1 r3), **estimated** ~1.6 ms before the graph was reused; `process_due` re-judges in its writer tx, D-449). Config ops (`member.*`,
     `group.*`, **`state.*`**, `pref.set` of **`chat_exclude:*`**, **`chat.hide_private`**,
     **`identity.fronting_layers`**, **`identity.limit`**, **`member_subsystem:*`**, relations,
     compositions, remaps, `front.lock`, `system.set` time rules) bump `(config_seq, config_op_id)`
     (cold resolve, **measured** 3.7–3.8 ms on §13 world; the op/pref classifier incl. `chat_exclude:` lives
     in `identity_load.rs` and is called by `project.rs` so `chat_policy_choke_point.rs` stays green). Ordinary messages touch nothing unless
     late-parent fill bumps `space.(chats_seq, chats_op_id)`. `space.create`/`space.set` bump the same
     chats revision as `channel.*`: both are LWW upserts of the space's own row, so a later one can
     change `space.kind` — and with it every chat's `SpaceKind` and the D-098/D-264 branch — without
     touching a channel row (Neon r2 finding 3). Every `op::CATALOGUE` kind is classified
     with an exhaustiveness test (§5.1); `identity_cache_equals_cold_resolve_after_every_op` proves
     invalidation after every op kind, `purge::run`, `rebuild`, rolled-back `SAVEPOINT`,
     `at1 < front_time < at2` in both orders (configured & legacy), and hits **inside `ingest::accept`**
     (batch tx + `SAVEPOINT accept_op`).

**Cheap wants skip quiet recipients before `identity::policy`; shortcut before cache/resolve** (4a on
`f98d016b`). Outside DMs, `activity::on_op` runs `mentioned` (on `others` from G2–G6), `channel_level`,
and `kind_wanted` **before** calling `policies.of` (`identity::policy`), skipping quiet recipients
without running `SPACE_FOR_POLICY` + `EXCLUDED_CHANNELS` (`others` and G6 already excluded non-members /
archived / deleted channels, so the shortcut never returns `CLOSED` there). Inside `identity::policy`,
4b/4c runs before `identity_cache`/resolve; in a DM with `channel_level != "none"` where 4c does not
shortcut, `identity::policy` hits `identity_cache` so the member DM rule has `Kept::Members`.

### 4.4 Q49: the let-in time, from the log, and Q54

The owner's rule, literally (D-454): a guest sees messages received at or after **the earliest `view`
grant after the latest removal**; a re-grant counts from the re-grant.

- **Grants and removals** are `channel.set_permission` ops for that account target, in server order:
  an op after which the projected override (LWW applied) lets the account view, when it did not
  before, is a grant; an op after which it does not is a removal. Let-in is the grant's
  `received_at`; a removal clears it.
- **Membership changes neither.** Joining or leaving the space grants and removes no override, so
  `space.join`/`space.leave` leave `let_in_at` alone; they change which floor applies. A member who
  joined at `J > G` after receiving a channel override at `G` and later leaves becomes a guest at
  `let_in_at = G` (keeping `[G, J)` onward). Conversely, a member who joined at `J < G`, received an
  override at `G`, and then leaves loses `[J, G)` (as a guest they read from `let_in_at = G`).
- **Guest who joins without `history` (D-454, Q54 confirmed).** If a guest let in at `G`
  joins the space at `J > G` without space-level `history`, the floor is the **earliest** applicable
  floor (`min(member_floor, guest_floor)` = `G`), an alternative inside G4 so joining never hides
  messages the guest could already see (§2.7 item 3, §8).
- **History for a guest**: `history` becomes valid on account-target channel overrides (`core perms`
  and `op.rs` change in slice 1c) and scopes strictly to **the guest floor** (clearing `let_in_at`
  for that account in that channel, per the owner's Q49 words). A present member's `history` stays
  governed by the space levels as today, so a channel override cannot remove a member's space-level
  `history`. Clients offer it only when sharing a channel with a guest.
- **Storage**: `channel_permission.let_in_at`, written by the projector in server order on
  `channel.set_permission` only (so `project::rebuild` reproduces it). The reference derives it from
  the log. Unknown → fail closed.
- **As built (`ACCESS-1c`, 2026-12-29).** `access::let_in` keeps the time (one step per op, the same step
  for the projector and for the fill), `access::item` alone compares a message with it. Migration `0052_let_in`
  adds the column and fills it from the log in its own transaction, so the guests of an existing server get the
  time a rebuild would give them; `PROJECTION_VERSION` stays. `digests::RULE_VERSION` 5 drops the stored digests
  of the old rule, so a guest's devices repair once and let go of what is now hidden (the server keeps it).

Round 2's leave-time rule for member-turned-guest stays withdrawn (D-454); the reverse guest-who-joins
edge is settled as the earliest applicable floor (Q54, 2026-11-24).

### 4.5 Q48 and Q51: losing access

- **Hide everything** (D-453): with `view` lost, or the chain hidden, the channel's ops stop
  reaching the account, its own included; REST, search, notifications, previews, SSE and webhooks
  show none of it. Own ops outside channels (account scope, `space.leave`) still return.
- **Export keeps your words**: `export::set` is the account's authored ops, messages and posts
  wherever they are, plus blobs it uploaded or holds; never others' items.
- **Notices (Q51)**: `access::notices` runs on every op that can change `receive` for a chain
  (membership, roles, overrides, archive, delete or restore of a channel or space, and a visibility
  change, deletion or erasure of a message that is an ancestor). It works **per affected chain,
  whole thread subtree included**, for the accounts the op can affect: which channels and threads
  went from `receive` to not, and back. A purge compares receive sets around its rebuild in the same transaction, including
  changes to permissions and membership outside a purged message's subtree. Archive and soft
  deletion alone leave `Receive` unchanged (§2.6). Changes are written to a small notice log `access_notice(account_id, channel_id,
  space_id, kind, at, seq)` (`kind` = `gone` | `back`) and sent live; because `purge::run` runs from the CLI,
  purge notices are not live and reach devices at their next catch-up (`welcome.access`):

  ```json
  {"t":"access","channel":"<id>","space":"<id>","state":"gone","since":1764000000000}
  {"t":"access","channel":"<id>","space":"<id>","state":"back","since":1764000100000}
  ```

  `since` is on both states: a device hears them live and again in a welcome, and the newest counts. Send
  them only to a device that stated `access1` (an older core stops at an unknown frame), `gone` before the
  `caught` and the `scope` it leads to. Name **every thread** that goes or comes back with a chat, not only the
  chat: a device with a window may not hold the message a thread hangs under, and then can't place the thread
  itself. A `reconcile` welcome carries **every** chat the account can't view
  now, since the device drops what it knew. The device's side is built (SYNC §6.5 "A lost chat").

  Catch-up sends the latest notice per chat before the ops (`welcome.access`), even if the
  op cursor has passed it. A purge has no new op sequence and a lost space may have no cursor.
  The writer checks again at the handoff to live sync so a change during paging reaches the
  device before the final digests. The first grant needs no notice. Only a prior loss can
  produce a `back`. A rebuild alone never changes this log. A device
  hides the channel and its threads, keeps everything it has, and says "No longer available since
  <time>" in the chat list and in the opened chat, which has no composer (DESIGN "Layout", SYNC §6.5; a person may take the
  row off one device's list, D-568); `back` shows it again and the ordinary catch-up fills the gap. A notice is only ever
  written for a channel the account could receive just before (never for a channel it never saw),
  so it leaks nothing. A loss the log lacks (older than the log, or than the backup it came from) is answered in
  the welcome only, for the chats the device lists (`notices::welcome`, SYNC §6.5 "A loss
  the log does not know"); a hello never writes the log. The log is not access state (nothing reads it to decide access); it is
  registered in the data-location registry (ids only) and purged with the account.

### 4.6 The recorded root, and the indexes

- `channel.root_channel_id` and `depth` for every thread, from structural ids only: the thread's
  `channel.create` (`parent_message_id`) and the parent's `message.send`/`forward` (`channel_id`),
  kept by purge (D-463 / amended D-457: `chorus_core::op::TOMBSTONE_KEYS`, re-exported as
  `data_locations::TOMBSTONE_KEYS`; registered as structural ids, not content). After purge, no
  `message` row exists (`target_erased` checks the op log while `ancestry::walk` and `ACCOUNT_CHATS`
  read `message`), so projector, `project::rebuild`, and late fill read a purged parent's `channel_id`
  from its **purged op row**, matching `World::from_log` and keeping tier B rebuild equality across purges.
- **Late fill, the whole subtree.** A thread whose parent message or ancestor channel has not arrived
  has a NULL root. When a late `message.send`/`forward` arrives, the projector finds the threads
  waiting on it (`channel(parent_message_id)`, the existing index: one empty probe for nearly every
  message), sets their root and depth, then repeats for threads under messages in each filled thread
  (`message(channel_id)` joined with `channel(parent_message_id)`), breadth first, at most 32 levels.
  A late root `channel.create` **and a late thread `channel.create`** (possible through replay, once
  its own `parent_message_id` resolves to a root) run the same breadth-first cascade for threads
  waiting below them. Nothing else ever changes a root.
- The migration fills existing threads by the walk; chains it cannot place (including parents purged
  before D-463, §6.3) stay NULL and fail closed.
- Indexes, each asserted with `EXPLAIN QUERY PLAN`: `channel(parent_message_id)` (exists),
  `channel(root_channel_id)`, `message(channel_id, received_at)`, `space_member(space_id,
  account_id)`, `channel_permission(channel_id, target_type, target_id)`, `space_permission(space_id,
  target_type, target_id)`, `pref(account_id, key)`.
- `messages::page` keeps its verified-channel fast path (`readable_in_verified_channel`).

### 4.7 Cost of slice 1 and the benchmark gate

Slice 1 moves the SQL, it does not add work: the generators are D3's, deduplicated. G7 goes through
the shortcut and `identity_cache` (§4.3); front changes do no eager work; notices cost only on rare,
admin-driven reach changes.

**Gating benchmarks** (release; `tests/perf.rs` and the `tests/load.rs` seed load run):

| SPEC §9 budget | Gating bench | Baseline / D3 `d859c6f6` | Gate & remedy |
| --- | --- | --- | --- |
| Ingestion ≥ 2,000 ops/s and rebuild of 1 M ops ≤ 60 s | `perf.rs ingest_and_rebuild_budgets` (strict micro-bench); `tests/load.rs` seed & steady | **Measured (G3b NOTES `90324d05`)**: 500k seed 319 ops/s w/ notifier, ~658 w/o (`run5`); steady writer 6.3–13.1 ms/op on 1 core (leases/notifier, not access); 1 M rebuild ~27 s | Micro-bench strict; load run gated on **`1b ≤ 1a baseline + 5%`**. Build §5.2 then §5.3 only if an `access::*` timer blames access |
| Fan-out ≤ 0.5 ms/op, shared chat, depth 32 | `perf.rs deep_thread_chain_32_budgets` | **Measured (D3 r10)**: meets it at 0.382–0.480 ms/op (flat 0.250–0.266 ms/op), thin | Strict; §5.2 if regressed |
| Fan-out ≤ 0.5 ms/op with real identity data | `perf.rs fanout_identity_cache_gap`, extended in slice 0 with a §13-sized recipient (500 members, 400 chats) covering exclusions **on and off** the chain, quiet/ringing, open `Dm` and `DmKept` (`member_ids = [mem1]`), asserting cache hits inside `ingest::accept` | **Measured on D3 merge `f98d016b` (tiny accounts, d32/flat, 3 runs)**: `SharedExcludingHere` (on chain, 9 ring) **1.62–1.67 / 0.41–0.44 ms/op (fails)**; `SharedExcludingHereQuiet` (0 ring) 0.26–0.32 / 0.14–0.17 (4a); `SharedExcluding` (off chain) 0.39–0.42 / 0.26 (4b); `Dm` 0.17–0.21 / 0.05 (tiny only). **Estimated (§13 recipient, from `identity_cost.rs` measured 3.7–3.8 ms)**: ~3.8 ms/op DM, ~34 ms/op for 9 on-chain exclusions | **`identity_cache` + 4c DM shortcut** (§4.3), slice 0 (§7); §5.4 fallback if still failing |
| Reconnect after 7 days, 5,000 ops, ≤ 10 s | `tests/load.rs` reconnect wave (`e`); depth 0/32 reconnect micro-bench | **Measured (G3b NOTES `90324d05`)**: reconnect storm p95 **55.2 s** (56.27 s wall; 5 catch-up leases/device, not access; pre-lease `run11-vps` 4.19 s). Page during catch-up 44.3 ms (≤ 150 ms) | Micro-bench strict; load run gated on **`1b ≤ 1a baseline + 5%`**. Build §5.2 then §5.3 only if an `access::*` timer blames access |
| Switch visible on other devices ≤ 1 s | `perf.rs front_change_visible` (added in 1a) | Not yet measured (`—`; lazy only) | None (no eager work) |

**What `identity_cache` costs** (`identity_cost.rs`, §13's world):

| Event | Without the cache | With it |
| --- | --- | --- |
| a restricted message, per recipient | cold load + resolve, **3.7–3.8 ms (measured**, load 2.1–2.2 ms) | **~20 µs (estimated**, one stage-4 answer) |
| a front change, per account | — | one warm resolve lazily at next use, **~1.6 ms (estimated** from 3.7–3.8 minus 2.1–2.2 ms load) |
| a config change, per account | — | one cold resolve lazily, **3.7–3.8 ms (measured** baseline) |
| storage and memory | — | one `identity_cache` row per account (`version`, `config_seq`, `config_op_id`, `presence_seq`, `presence_op_id`, `config`) + random 128-bit `server_meta.generation` + `space.(chats_seq, chats_op_id)`; in memory a few hundred KB per §13 account (**estimated**), LRU-bounded |

**Estimated** with `identity_cache`, 4c, and wants-before-policy (4a): open `Dm` ~0.05–0.17 ms/op (4c
shortcuts load/resolve), `DmKept` ~0.17 ms/op via `identity_cache`; 9 on-chain exclusion recipients
at depth 32 ~0.4–0.65 ms/op, near the 0.5 ms budget, so slice 0 measures both; §5.4 is the fallback
if either fails. The bench stays strict, and any deploy containing D3 waits on slice 0 (I-D3d, NOTES).

Diagnostics, not budgets (added in 1a): `access_probe_depth32`, `fanout_50_accounts`,
`notify_kept_chat`, `blob_can_read`.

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

Two tables, one row set per thread, never per account. `thread_meta(channel_id PK, space_id,
root_id, depth, complete, state_mask, min_ancestor_received_at, restricted_ancestor, rule)`:
`complete` = every ancestor message known; `state_mask` = archived | deleted | space deleted |
parent erased over the chain; `restricted_ancestor` = some ancestor is not public.
`thread_ancestor(thread_id, depth, message_id, channel_id; PK (thread_id, depth))`, indexed on
`message_id`. Both `WITHOUT ROWID`.

The common thread (public ancestors after the reader's floor, a device session) is one probe:
`complete AND state_mask = 0 AND NOT restricted_ancestor AND min_ancestor_received_at >= floor`.
Anything else (an aside or `members` ancestor, one before the floor, a token, a `find` with a
cutoff on the chain) reads the ≤ 32 `thread_ancestor` rows by key and applies the item rule to
each: no recursion.

Triggers: `channel.create` (thread) writes 1 + depth rows; a `message.send` that is a waiting parent
completes the waiting subtree (§4.6's fill); `message.edit` of `visibility`, `message.delete` /
`restore` and purge of an ancestor (`message_id` probe) rewrite the subtree's `thread_meta`;
`channel.archive`/`unarchive`/`delete`/`restore` and `space.delete`/`restore` rewrite `state_mask`
for the subtree. Membership, roles, overrides and fronts touch nothing here.

**Write amplification.** Seed: few threads, negligible. Heavy world (2,000 threads in one channel,
depth ≤ 4): a permission change 0 rows; a thread creation ≤ 33; a visibility change on a message
with k threads below it k rows; archiving a channel its thread count.

### 5.3 Second, only if still failing: rights on root channels

`channel_access(account_id, root_channel_id, space_id, rights, space_rights, floor, state_mask,
rule; PK (account_id, root_channel_id))`, `WITHOUT ROWID`; `rights` = view send react thread pin
manage attach poll aside history, `space_rights` = invite history, `floor` = member join or guest
let-in (NULL = none). Indexes `(space_id, account_id)` and the partial fan-out index
`(root_channel_id, account_id, floor) WHERE (rights & 1) <> 0 AND state_mask = 0`. Root channels
only, so a thread creation writes nothing; rows exist only for accounts with reach, while they have
it.

Triggers: `space.join`/`leave`/`set_role` (that account × the space's root channels);
`space.set_permission`, `space.set_roles`, `space.set` (accounts × root channels);
`channel.set_permission` (accounts in reach × that root, guests gaining or losing reach); root
`channel.create` (accounts × 1); `channel.archive`/`unarchive`/`delete`/`restore`,
`space.delete`/`restore` (`state_mask`); `space.create` (the owner). Nothing else.

**Write amplification.** Seed (internal spaces have 3 channels with Handover and Notes): ≈ 3,300
rows, ≈ 300 KB; a few thousand writes over the whole 2 M-op history. Heavy world (50 accounts, 40
root channels): a `space.set_permission` 2,000 rows (≈ 5–10 ms), a `channel.set_permission` ≤ 50, a
join 40, a thread creation, a front change or a message 0.

### 5.4 Fallback only: a chat-state table

`identity_cache` is the remedy for G7's cost (§4.3, §4.7). Neon's sparse `access_chat` stays a
documented fallback in case `fanout_identity_cache_gap` still fails with the cache and wants-first.
If built, it holds kept, speakers, exclusion and cutoff per restricted (account, chat), written by
every `front.*`, `member.*`, `group.*`, `pref.set` of `chat_exclude:`/`chat_hidden:`/
`member_subsystem:`/`identity.*`/`notify_member:`, relation, composition and remap op of that
account: the eager front-change writes the cache avoids.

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
| Membership | joins, leaves, rejoins, role changes, guest grants, removals, re-grants, member-turned-guest, guest-joins-space (Q54) |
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
     `SAVEPOINT` (using the optional `no_cache_fill` guard to avoid LRU churn, §4.3), equal to `judge_write`,
     code and text;
  4. **hidden equals unknown**: rotating write kinds so **all run every four steps** × {hidden,
     never-seen} × each standing (owner, present member, guest, stranger; any account for `account:`
     kinds), and for writes into a thread under a hidden or never-seen ancestor, the answer (code,
     text, retry) equals the never-seen one; §2.3's own-target rows are checked on their own; the
     three accepted oracles (`create_only_collision_on_hidden_id`, `create_only_channel_on_hidden_id`,
     `first_scope_collision`) are excluded by name;
  5. **notifications**: (i) **every step**, `queued ⊆ {r : can(notify)}` at enqueue and
     `delivered ⊆ {r : can(notify)}` at that `Deliver`'s `now` (wants-independent, catches every
     leak); (ii) **equality and payloads** (`title`, named members, `reply_as`, cancelled rows)
     checked for recipients whose wants are forced to ring (`ring_all` + `notify_member:<id>.dms:
     always`, as in `fanout_agreement`) or via a test-only wants model inside the test;
  6. one **reader family** in rotation (by step index and seed): sync catch-up and digests; live
     fan-out and backfill; REST lists, one, thread, revisions, channels, spaces, authors; search,
     context, cards; blobs; typing and receipts; polls; SSE and webhooks; `scope_access` parity.
     Nine families, thirty steps: each runs at least three times per case.
- **End of every case (tier B):** every reader family, the full write matrix, exports
  (`export::set` == `export_set`), Q51 notices (`gone`), rebuild equality (and, once §5 tables
  exist, table equality with the reference).
- **Separate suites (tier C):** `access_damaged.rs` corrupts projection rows of a built world (NULL
  `space_id`, missing parents, cycles, depth 33 already stored, malformed `member_ids`,
  `visibility`, `roles` JSON, empty entity ids, stale `rule` stamps) and asserts **fail closed**:
  every answer touching the damaged object is `Unknown`/`Deny`, nothing panics, every other answer
  still equals the reference. Core's own tests carry the device hold cap and dependency waits
  (`ClientEngine` + `parent_state`/`pump` + server batch `held`: `reg_id3c_reply_to_own_uploading_message`,
  `reg_id3c_thread_and_reply_on_slow_mode_message`, `reg_id3c_transitive_hold_3op`,
  `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown`, `dismiss_issue`, r7 Opus 3, Hydrogen 4).

**Slice 1a's entry points.** Tier A runs in 1a, before `access/` exists, through D3's public entry
points; each row is replaced in 1b by the module function as its reader moves:

| (action, object kind) | Entry point in 1a (D3 merge `d859c6f6`) | In 1b |
| --- | --- | --- |
| `receive` | `crate::access::read::op_visible_to` (`pub`, wraps `pub(crate)` `op_recipients`); `visible_digest_in` (`pub`) | `read::receives`, `receives_sql` |
| `exist`/`fetch` (channel, message) | `messages::channels`, `list`, `one`, `thread`, `revisions` (`pub`) | `read::channel_sql`, `message_sql` |
| `exist` (space) | `spaces::list`, `spaces::authors` (`pub`) | `read::space_sql` |
| `find` | `CurrentView::message`, `channel_visible`, `card` (`pub`); `search::messages` (`pub`) | `read::message_sql(find)` |
| `fetch` (blob, attachment) | HTTP route `GET /blobs/{hash}` (`blobs::can_read` is private) | `blob::can_read`, `attachment_sql` |
| `live` | `receipts::eligible_space` and `receipts::reads` (`pub`; or `#[doc(hidden)] pub visibility::channel_visible`), plus opt-ins | `read::channel_sql(live)` |
| `notify` | `activity::on_op` (queued rows), `activity::process_due` at `Deliver(now)` (A.5 wants split) | `notify::may`, `notify::payload` |
| `export` | `exports::ops_jsonl` (`pub`) | `export::set` |
| every write | `ingest::accept` (`pub`) in a rolled-back `SAVEPOINT` | `write::judge` |

In 1a the read matrix asks these per (account, object), unbatched, so it runs the **full** matrix
every **3rd** step and **touched objects** every step (§6.2).

**What 1a drives, and its known gaps (1a review r3).** Driven and compared both ways with the
reference: A.1 every generated write; A.3 for every account (the space's owner too) and each probed
message `message.edit`/`delete`/`restore`/`pin`, `reaction.add`, `read.mark`, a reply, a
`message.forward` and a thread naming it, plus a send into each touched channel; A.4 the
hand-listed kinds (the hold-eligible ones with a real `message.forward`, `read.mark`/`read.set`,
the `@own`/`@ownch` variants) **plus the catalogue-derived set of round 7** (§6.1, round 7);
A.5 the enqueue and delivery sets of forced-wants recipients (`notify_channel:<root>` = `all` for
every account) with title, text and `reply_as`; the reader families (sync over every op of the log,
`messages::one`/`list`/`channels`, `spaces::list`/`authors`, `search::messages` and
`CurrentView::message`, blobs over HTTP, receipts and typing, `scope_access`); and at case end the
full read and write matrices and every family for every account before the rebuild snapshot.
**Known gaps**, each closed by the slice that moves its reader into `access/`: digest equality
(`visible_digest_in` is called, not compared with a digest of `receives`: slice 1b, `receives_sql`);
live fan-out, backfill, SSE and webhooks (no socket in the harness: slice 1b's caller matrix,
`tests/access_callers.rs`); REST `thread`, `revisions`, cards and search context (slice 1b);
`channel.*` and `space.*` writes as probes, and a send into a thread under a hidden or never-seen
ancestor as a generated probe (named case `reg_r3f1_…` only: slice 1b, `write::judge` over the
full action table); search results the reference finds but the server omits are checked through
`CurrentView::message`, not through `search::messages` pages (slice 1b, `read::message_sql(find)`);
the leaving author's own `space.leave`, which §2.6 returns as the scope's last op while today's sync
drops the scope with it, so the harness cannot see it return (slice 1b, `receives_sql`). In 1a the test's synthetic clock must
stay **before** the wall clock (`crate::now_ms()`), because `perms.rs` (`:626`, `:734`) and
`activity.rs` (`:485`) pass `crate::now_ms()` to `identity_load`'s front-boundary check
(`front_boundaries`/`bounds_in`, a front op after `at`); slice 1b
threads `now` through `identity::policy`.

**Round 4 (1a review r4, Astra).** What the harness now also compares, and its one new bound:

- **Listings both ways.** Reader family 2 compares `messages::channels` and `messages::list` with the
  reference's sets, not only the entries the server returned: a message or channel the account may
  `fetch` must be listed (within the page's 100-row bound), and nothing else may be; family 1
  requires every live space the account holds a `scope_access` row for and may `exist` in to be
  listed. Two plants (`PageShowsPrivate`, `PageOmitsVisible`) prove the page checks catch an extra
  private item and a missing visible one. The space list's completeness is bounded by the account's
  own scope rows because the server's guest rule (`refresh_guest`) counts no thread or special
  channel while the reference's reach does; that difference is not this slice's and the extras-only
  half still holds. The scope list itself stays extras-only for the same reason.
- **Sender cards.** `notify_payload` now carries `sender_avatar`, and A.5 compares the sender's name
  and avatar as well as title, text and `reply_as`; A.5's set comparison keys on the row (queued
  with wants forced), not on the recipient's state at delivery, so a ping cancelled between enqueue
  and delivery is judged too (`Plant::PrematureCancel`).
- **Classifiers in the op's own terms.** `compare_answers` passes the subject and mode the op was
  judged by into every alternative judgement, so a level-1 device (negative control:
  `InitConfig.identity_level`) and a restore replay are not explained by an owner-subject or
  live-mode answer; D-453's entry is the decision's exact condition (own op, a row G0 accepts,
  refused at or after reach).
- **The page and the poll path.** Tier C's cut `space_id` channel shape and the malformed-visibility
  rows are asserted on the page as well as on `messages::one` and the poll lookup.
- `read.*` into a space the reader cannot enter answers as an unknown id through the read-side reach
  rule, and a thread whose parent row is absent (no D-463 tombstone) takes 2.3's permission text,
  never the deletion reason.

**Round 5 (1a review r4, Opus).**

- **Owners outside their own space.** The seed world gives Delta an internal space too (every
  account owns one), and A.4 also probes `read.mark`/`read.set` sent in a space the actor owns at a
  target in another space (with a fresh entity, so §6.1's accepted first-scope oracle does not
  answer first). The owner's `view` shortcut holds only inside the op's own space.
- **Staged principal.** "A device below its account's identity level" is checked by a direct
  classifier control (the reference refuses it `upgrade_required`; a synthesized acceptance is no
  entry's), not by the property run: `spec_strategy` keeps `identity_level: false` until the
  server's version gate (D-178/D-185) exists, since today's ingest has no source for that refusal.
- D-453's classifier asks G1 read standing (the account exists) of the author's own tombstones and
  erased targets as of live rows (a tombstone may keep nothing that names its target, so the
  standing is the author's own), and the `space.leave` skip is one function (`own_leave_unobserved`) pinned to its one op,
  one account and one direction.

**Round 6 (1a review r5, Kimi).**

- **A channel, not only a message.** `owner_here` requires `channel_space(channel) == Some(space)`:
  a channel-only `read.*` (no `message_id`) is a write target in its own right
  (`access/reference/gates.rs`, `ChannelSubject`), so a channel the log never saw answered as the
  owner's before while a foreign public channel took the view text. A.4 gains
  `read.mark@ownch`/`read.set@ownch` — a channel the account may not see vs a fresh channel id —
  and the offline flow the shortcut was there for stays green: the owner's read mark on a channel
  created earlier in the same batch (the batch loop projects each op before the next) and in an
  earlier batch (`reg_r5_owner_read_mark_on_its_own_new_channel_still_passes`).

**Round 7 (1a review r6, Kimi).** A.4's probe set is now derived, not hand-listed:

- **One construction.** `chorus_core::access::reference::named_targets(&op)` returns every object a
  write names by id (`field`, the object kind, the id) — the payload field list the reference's
  G2–G4 targets are built from (`write_targets` consumes it) and the list the probes are generated
  from. It is pure (no `World`), so the suite can ask it about any op.
  `every_catalogue_kind_that_names_an_object_has_an_a4_probe` fails when a catalogue kind reports
  a named object and `PROBE_KINDS` has no probe for it, when a catalogue `*_id`/`*_ids` field is
  neither reported nor declared in `NOT_NAMED_FIELDS` with a reason, or when a probe kind is not a
  catalogue kind. `PROBE_SKIPPED` names, with reasons, the only slots not paired (a fresh id the
  author itself creates — §6.1's accepted create-only oracle, D-446 — and the author's own member).
- **What runs.** For a quarter of the kinds per pass (so every kind within four passes) and each
  author role the world offers — owner of the op's space, present member of the shared space,
  outsider (the target's own space) — two ops that differ only in one named id (an existing object
  the author cannot see, a fresh id, fresh entities otherwise) must answer alike; each half must
  equal the reference; a split the reference does not make is a leak unless a listed entry explains
  each half (`known_drift.json`).
- **Post references are targets.** `post.create`'s `reply_to`/`repost_of`/`quote.post_id`,
  `highlight.add`'s `post_id`, `post.react`/`unreact` and a post-targeted `reaction.add`/`remove`,
  and `post.poll_close`'s parent are `Reference` targets in the reference. A post the author may
  not read and one the log never saw get one account-scoped `unknown_parent` hold — a space-scoped
  post reaction holds for the space's owner or a present member and answers "no such message" for
  anyone else, the same pair `target_hold` gives a message. The server answers the same
  (`access::write::target::post_readable` now distinguishes *unreadable* from *absent*, and
  `target::related_refusal_denial` makes both a hold). This changes user-visible behaviour for an
  honest offline reference (a quote or highlight of a post that has not arrived waits instead of
  failing), which the owner's brief for round 7 asked for; the round-7 report records it for the
  owner to confirm.
- **Send destinations and channel ops.** A `message.send`/`forward` destination the log never saw
  takes the send-permission text before the owner's shortcut (`target::destination_hidden`), and an
  owner's `channel.*` write reaches the target rules for a channel the server placed in another
  space (the manage text, never a cross-space write), while a channel the log never saw keeps the
  owner's shortcut so a create-then-set batch converges (§2.3's accepted create-only oracle). `owner::foreign_space` and
  `owner::foreign_scope` apply the reach-first rule (a channel it cannot see is not named as "in
  another space"), and the reference gains `Action::Speak` (G8's channel `send`), asked for a
  referenced send before the reference is judged, matching the server's
  `target::pre_related_channel_denial`.
- **Poll parents.** `poll::close_denied` asks `polls::can_read` right after loading the parent, before
  authorship and scope, as vote and nudge already did.

**Bounds.** A member, group, field or highlight row is the account's own payload id (D-119,
first scope): the pair can split on existence in both server and reference, because ownership is
visibility-independent, so §2.3's hold rule does not reach it (the coverage test names those kinds
in `PROBE_KIND_SKIPPED` with that reason). A `space.*` op's entity is the place it is sent in, and
scope access refuses an unwritable one before any target rule (D-119, §2.4). `post.attachment`'s
entity is the attachment row, not a post. `pinned_post_id`, `short_id`, `pk_id`, `parent_id`,
`space_id`, `member_ids` and `type_id` are not named object targets (`NOT_NAMED_FIELDS`, with
reasons).

**Round 8 (1a review r7, Kimi).** The pair rule, the extraction and D-480:

- **Hidden equals unknown, checked on the server's own answers.** Both A.4 passes now assert
  `hidden == unknown` for the server alone, then each half against the reference; before, a split
  was skipped whenever the reference made the same one, so two implementations agreeing on a leak
  passed (the new `Plant::SharedSplit` control plants exactly that and must fail). Only named slots
  may differ: the D-446 first-scope slots are listed by kind and field in `PROBE_SKIPPED`, any
  known drift in `A4_ACCEPTED_SPLITS` (the pre-1b `reply_to`/`forward_of_id` one is gone), and a split is accepted only when
  each half is explained by one of those entries on its exact
  condition. The derived pass records every `(kind, role, field)` it offers and fails at tier B if
  one never ran a pair.
- **The probe asks the question the rule asks.** A pair's "may not see" half is chosen with `Fetch`
  for a reference or a poll target and `Exist` for a direct target (§2.9): an aside hidden to
  `Fetch` but visible to `Exist` is not a hidden *target*, and pairing it with a fresh id reported a
  split both implementations share.
- **Every id a write names.** `named_targets` also reports `read.*`'s `message_id` **and**
  `channel_id`, the special-op payload ids (`space.set_role.account_id`, `space.set_permission` and
  `channel.set_permission` `target_id`, `list.add`/`remove` and `bucket.assign`/`unassign` entities
  and payload rows) and the ids nested in arrays (`attachments[].blob`, `authors[]`,
  `member_ids[]`). `write_targets` maps fields explicitly, so an extraction-only field is never a
  G2–G4 target. `reader_id_fields` lists the payload ids the readers read; the completeness test
  asserts every one is reported or explained, with two controls (a `read.*` op carrying both ids,
  and a special op whose `target_id` the extraction must not miss).
- **D-480 sends hold.** A `message.send`/`forward` into a destination channel that is hidden or never
  seen is a live `unknown_parent` hold carrying the send text (§2.3's row), one answer for both
  halves, so an honest early-arriving send waits instead of being lost.
- **Holds are live-only.** `WriteDenial::hold(preserved, …)` is the one constructor of a
  retryable denial; `target_hold` reads the mode itself, the reference-graph door passes a
  destination that only holds, and a §6.5 scan fails on an `unknown_parent` built anywhere else. A
  restore replay of a preserved post reference or of a send into a channel that is now hidden is
  accepted (`reg_r7_restore_replay_never_holds_post_reference`,
  `reg_r7_restore_replay_never_holds_a_send_destination`, `every_hold_site_answers_live_only`).

**Round 9 (1a review r8, Kimi).** Live-only refusals, and the pair A.4 was skipping:

- **A permanent refusal of a skipped gate is skipped too.** §2.2 skips G2–G4, holds, authorship and
  G6–G8 in a replay, so the *refusal* of any of those gates is live-only; only G0, G1 and G5's
  same-space and reference checks stand. `WriteDenial::live(preserved, …)` is the second
  mode-reading constructor (with `hold`): the poll nudge's closed-poll, own-member, unreadable and
  no-such/erased-poll refusals all answer through it, and the reference-graph door
  (`target::related_write_refusal`, the channel/item/reference/post reach checks) now returns
  before any of them in a replay. The one refusal a replay still asks there is the reference's
  `refer_private`: `owner::replay_refusal` answers §2.2's G5 pair — `foreign_space` ("that
  channel/message is in another space") and a send's `reply_to`/`forward_of_id` naming another
  account's message that is not public (§2.3's never-seen text) — in one
  place, so a replay never re-decides a reach rule. `every_hold_site_answers_live_only` and the new
  `every_refusal_site_answers_like_the_reference_in_replay` compare the replay answer with
  `judge_write(..., Mode::Replay)` exactly (code, text, retry), and a row per site proves its live
  answer first, so a row that stops reaching its site fails.
- **`post.react`/`post.unreact` `target_id` is a G2–G4 target.** The two ids are the post being
  reacted to (the reference's `TargetKind::Reference`), not the author's own reaction row (that is
  the op's `entity`, still skipped), so they left `PROBE_SKIPPED` and their pair runs; the new
  `Plant::SharedSplitPostTarget` negative control plants the same wrong hidden/unknown split in
  server and reference on exactly that slot and must fail with `ORACLE LEAK`.

**Round 10 (1a review r9, Kimi).** The refusal classes are declared where a refusal is built:

- **Every refusal names its class.** `WriteDenial::standing(StandingSite::…)` or
  `WriteDenial::live(LiveSite::…)`; the struct is sealed, the old `forbidden`/`read_only`/`with_code`
  constructors are gone, and the §6.5 scan fails on them, on a literal and on a bare
  `AckResult::err` (planted bypasses for both). 30 sites: 18 standing (G0 7, G1 5, G5 6), 12 live
  (§2.2's table). The replay table iterates the registry (one row per site at least; the handle
  site has two, the nudge four) and compares each with `judge_write(..., Mode::Replay)` exactly.
- **The reference gained two standing G0 rules the server already had**: a handle claim's shape
  (`handles::valid_claim`, one text `handles::INVALID_CLAIM`) and relationship-type ownership
  (`check_account_entity_refs`, the world's `relationship_types`). A preserved invalid claim or a
  `relationship.set` naming another account's type is refused on both sides in a replay.
- **Replay's G5 checks are raw.** `owner::foreign_scope` and `owner::foreign_space` take the mode;
  their `channel_lacks_view`/`read_target_reachable` suppressions are live-only, so a preserved
  `channel.set` or `read.*` naming a hidden channel of another space is refused "that channel is in
  another space" on both sides (`reg_r9_restore_replay_hidden_foreign_channel_is_refused`); live
  still answers a hidden channel exactly like a never-seen one.
- **The emoji name rule is live-only (G8)**, but the projection's unique index cannot store two live
  emoji with one name, so a replayed collision is still refused at the projection. How the restored
  one is kept and shown is owner question Q60 (answered in round 11: D-485).

**Round 11 (D-485, answers Q60).** A restore replay of a custom emoji whose name a live emoji took
meanwhile is accepted (the reference's `Mode::Replay` answer) and stored under the first free
`name_2`, `name_3`, … (`chorus_core::emoji::suffixed`, trimmed to stay a valid name). The emoji the
server received first keeps the name: the projection writes rows in the log's order and gives a row
whose name another live row holds the free name (`project::emoji_name_in_force`), and ingest records
the rename in the same transaction as a server-authored `emoji.set {name}`, a derived op, so web,
Android, an export and a rebuild all fold the same name. The `EmojiName` row now compares equal
(no owner question is left in the table); a live create of a taken name, the new name included, is
still refused `conflict`. Messages are unaffected: a `:name:` in a message carries the emoji id it
was written with (D-054), so it keeps drawing that emoji under whatever name it has now. Cases:
`reg_r9_restore_replay_emoji_name_collision_matches_reference` (un-ignored), `d485_*` in
`access_damaged.rs`, core `emoji::tests`, and the client pickers (`CustomEmojiTest`, `data.test.ts`).

**Seeds and shrinking.** The test builds its own `ProptestConfig`: `cases` from `ACCESS_CASES`
(default 18), `rng_seed: RngSeed::Fixed(ACCESS_SEED)` (nightly passes a date seed and prints it),
and `failure_persistence` pointing at the regression file (which stores the **pre-shrink** seed,
keeping determinism across machines). `verify.py`'s global `PROPTEST_CASES` does not change it.
Shrinking is bounded in verify by `max_shrink_iters = 100` and `max_shrink_time = 60_000` (ms in
proptest 1.11; nightly 2,000 / `600_000`): the verdict is fixed before shrinking starts. Failures
print seed, minimal JSON sequence, first mismatch and both gate traces, persisting to
`tests/access_differential.proptest-regressions` and `fixtures/access/regressions/<name>.json`.

### 6.2 The budget arithmetic

Corrected for A.4 rotation and G7 (release build, SQLite in memory, ≤ 4 accounts, ≤ 45 objects):

| Per step | Count | Cost |
| --- | --- | --- |
| ack + reference `judge_write` | 1 | 1 ms |
| read matrix, fast path | ≈ 96 batched queries × 0.2 ms | 19 ms |
| read matrix, G7 for restricted pairs | load + resolve on both sides, 0.05–0.15 ms each | 12 ms |
| read matrix, reference | ≈ 1,100 evaluations × 5 µs | 6 ms |
| write matrix (touched objects + one eighth) | ≈ 130 dry runs × 150 µs, plus reference | 20 ms |
| hidden = unknown (A.4 rotated every 4 steps: ≈ 50 dry runs; round 7's derived probes add a quarter of their kinds per pass, ≈ 30 more) + notifications | | 13 ms |
| one reader family | | 12 ms |
| **step total** | | **≈ 80 ms** |

| Run | Arithmetic | Time |
| --- | --- | --- |
| random cases in `verify.py` (full, and `--changed` when access code changes; `--profile gate`) | 18 cases × (30 steps × 80 ms + tier B 0.35 s + setup 0.05 s) = 18 × 2.8 s | **50 s** |
| named regression cases (≈ 120, each ≤ 6 steps on a tiny world) | 120 × 20 ms | **2.4 s** |
| damaged-DB suite | 24 worlds × 0.2 s | **5 s** |
| forced-depth cases (31, 32, 33) | 3 × 1 s | **3 s** |
| **verify total** | | **≈ 60 s** (Q52) |
| `--quick` (debug, ≈ 6× slower) | regressions 120 × 0.12 s + 2 cases × 10 steps × 0.5 s | **≈ 24 s** |
| nightly (`scripts/access-nightly.py`, the owner schedules it) | worlds of 6 accounts, 4 spaces, ≈ 70 objects: ≈ 2.3× per step, ≈ 185 ms; 150 cases × (60 × 0.185 s + 1 s) = 150 × 12.1 s | **≈ 30 min** |

**Slice 1a's first commit measures** the real step cost (higher in 1a, where the read matrix is
unbatched — full every 3rd step, touched every step) and sets `ACCESS_CASES` for verify and nightly
from it, recording the measurement in NOTES. Verify never drops below 12 cases, nightly never below
100 (if that overruns 30 minutes, the owner is told). The counts are fixed numbers, never a timer.

### 6.3 Drift triage

Slice 1a runs the test against today's server. Each difference:

| Class | Meaning | What happens |
| --- | --- | --- |
| Leak | the server allows what the reference denies | fixed in slice 1a, never listed; becomes a named case |
| Over-denial | the server denies what the reference allows | fixed, or listed in `fixtures/access/known_drift.json` with a reason and the slice that removes it |
| Reference wrong | the reference misreads a decision | the reference is fixed in its own commit citing the D- row |
| Undecided | no decision covers it | the narrower answer, an `OPEN_QUESTIONS.md` row (ledger number), a D- row for the default |
| Product change | D-453 (Q48), D-454 (Q49) + Q54 | listed as drift in 1a, removed by their own commits in 1c (D-454 removed 2026-12-29) |

The list can only shrink: the test fails on any unlisted difference and on any listed one that no
longer reproduces. Two entries are left (2026-12-29): own messages after losing `view`
(`d453_own_message_visible`, until D-453 lands) and `pre1b_scope_before_unproven_blob`: the server says
"you can't write there" before "that file isn't here yet", the reference the other way round. It tells
nobody anything new, so stage C, which moved the checks without changing an answer, kept it.

**Intended answer changes** (recorded as drift in 1a, removed in 1b):
- **`reply_to` / `forward_of_id` naming an unarrived or hidden message** takes §2.3
  (`Pending(unknown_parent, 30 s)`, one answer for a hidden and a never-seen one, for the space's owner and
  members too; it used to be stored). What an honest device sees: a reply to its own message that is still
  uploading or held by slow mode waits behind it without a cap (`ACCESS-core-deps`); a reply to a message
  neither the server nor the device has is sent again five times, then kept in *Sync issues* with its words
  and "that message isn't here yet" (`sync_e2e::a_reply_waits_for_a_message_the_restored_server_lost`).
- **Half-arrived and damaged chats** (stage C): on a message whose channel has not arrived only its author
  writes, and public, aside and unknown are one answer; in a thread whose parent message is in another space
  every write of the space's owner gets the damaged chain's refusal, whatever the foreign message is.
- **Forged, damaged, or pre-D-463 inputs:** hidden polls are `Pending` like unknown ones (today "you
  can't vote on a poll you can't read"); writes into an unknown channel get the permission text (today
  "no such channel"); owner early reactions are held; D3's fifth read-only text ("This thread's chat
  can't be found", `GONE`) becomes `Unknown`; threads whose parent was purged **before D-463 / amended
  D-457** (tombstones lacking `channel_id`) keep NULL `root_channel_id` and answer like any damaged chat (§2.8).
- **Post references** (round 7): a private or not-yet-arrived post named by `post.create`'s
  `reply_to`/`repost_of`/`quote`, `highlight.add`, `post.react` or a post reaction is
  `Pending(unknown_parent, 30 s)` for an `account:`-scoped op (a space-scoped post reaction holds
  for the space's owner or a present member and says "no such message" to anyone else), where the
  server used to answer `forbidden` "that item is private" for a hidden post and accept a fresh id.

### 6.4 Fixtures

`fixtures/access/*.json` (`{world, queries, answers}`) are generated by the reference for every
gate's boundaries and every named case, plus `fixtures/validate/` cases (D3 `2ffe8e30` added some).
From slice 3 the wasm and UniFFI suites load them through the scoped exports (§3.3); fixtures prove
only binding parity, so slice 3 also extends the scan to the clients (§6.5).

### 6.5 The D-443 source scan and the caller matrix

`tests/access_choke_point.rs` extends D3's `tests/ancestry_invariants.rs` and
`tests/chat_policy_choke_point.rs` (`c9bf22d9`) guards rather than starting a third one. It scans
`crates/chorus-server/src` and `crates/chorus-core/src` (from slice 3 also `web/src` and
`android/app/src`) and fails when a pattern appears outside its allow-list. Function patterns match
by call site (an allow-list of the callers of each named function, D3 r10 Opus 5), not by loop
shape, which an alias or a wrapper would get past:

| Pattern | Allowed in |
| --- | --- |
| `channel_permission`, `space_permission` in a read; `space_member` with `is_present`/`joined_at`/`role` in a read | `access/`; `project.rs` (writes); `spaces.rs` membership writes; migrations |
| message `visibility` / `'$.mode'`, `received_at` compared with a join or let-in; `chat_hidden:` (`find`'s clear-chat cutoff, `CurrentView::cutoff`) | `access/item.rs` |
| `parent_message_id` walks, `WITH RECURSIVE` over channels | `access/chain.rs`, the reference |
| `server_chat_policy`, `may_speak`, `Kept::`, `Speakers::`, `chat_exclude:`, `excluded_on_chain`, `identity_cache` | `access/identity.rs` (formerly `identity_load.rs`), `access/notify.rs` (a closed chat cancels, a kept chat names its members), `identity/` (seq writes: `project.rs`; rebuild skip: `backup.rs`) |
| `scope_access` writes | `access/scope.rs` |
| `restore::allowed`, `subject_mismatch`, `message_subject` | `access/write.rs`, `access/subject.rs`, core |
| `judge` (the word, so an alias or a bare import too) | `ingest::accept_op`, `remap::plan::judged` |
| `write::for_tests` (the judge's parts are private) | nowhere |
| `WriteDenial`: who can build a refusal | `access/write/`, `keys.rs`, `ingest/erase.rs`; named functions that hand one on |
| `oplog::insert*`, `INSERT INTO op`, `ingest::store_unpacked`, `close_unpacked`, `poll_tally`: storing an op | named functions only: `ingest`'s store and the server's own records, the remap unpacker, `import_account` |
| `audience_sql`, `bucket_assignment` in a read | `posts.rs`, `profiles.rs` until slice 4, then `access/journal.rs` |
| clients: `member_ids`, `system_only`, `"mode"`, `chat_exclude` in access decisions | the client's access adapter only |

Patterns that are not access (a membership count in metrics, `space_member` in `spaces::add`)
are listed by file and line in the allow-list with a reason, so the list is explicit, not a blanket
exemption. A rule about one predicate (space membership, the guest roster) allows it only inside
**named functions** (`FnAllow`: file + function + reason), never a whole file, so a second copy in
the same file still fails (1a review r3); membership rebuilt in Rust from the role row
(`role(..).is_some()`) is its own rule. The **caller matrix** (`tests/access_callers.rs`) has one row per surface in Appendix B
with a closure that drives it, and one per kind of write that names a message (hidden, aside, foreign and
unknown ones answer alike, damaged chats included, to a member, a guest, the owner of another space and a former member); the scan also lists every HTTP route, socket frame handler and job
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

From the round-2 re-review (Opus):

| Finding | Case |
| --- | --- |
| F1 purge loses the recorded root | `reg_o1_root_survives_purge` (incremental and rebuilt after purging the parent of a 3-deep subtree), `reg_o1_late_parent_fills_subtree` |
| F2 `identity_cache` gap | `perf.rs fanout_identity_cache_gap` with a §13-sized recipient (on- and off-chain exclusions + DM, gating); `the_chat_policy_shortcut_equals_the_full_resolve` (shortcut vs resolve, incl. 4b/4c) + `identity_cache_equals_cold_resolve_after_every_op` (invalidation) |
| F3a create-only and world checks before view | `reg_o3_create_only_after_view`, `reg_o3_foreign_space_on_hidden_target` |
| F3b account-scoped votes and nudges | `reg_o3_hidden_poll_vote_is_pending`, `reg_o3_hidden_poll_nudge_is_pending` |
| F3c send under a hidden or unknown ancestor | `reg_o3_send_under_hidden_or_unknown_ancestor` |
| F3d A.4 over every write kind | tier A.4 (§6.1) |
| F4 honest offline edit after losing view | `reg_o4_own_edit_after_lost_view_refused_now` |
| F6 malformed `member_ids`; shortcut extensions | shortcut-equals-resolve worlds: exclusions on and off the chain, malformed DM and internal hops, an empty internal `member_dm` for `find` |
| F8 member turned guest | `reg_q49_member_turned_guest_literal` |
| F10 notices for subtrees and purges | `reg_q51_subtree_gone`, `reg_q51_purge_gone` |
| F11 DM participant creates a channel | `reg_o11_dm_participant_creates_channel` |
| F12 restore after G6 | `reg_o12_restore_in_deleted_chat_is_chat_read_only` |

From the round-3 re-review (Opus):

| Finding | Case |
| --- | --- |
| R3-1 `identity_cache` tx snapshot, `generation`, rollback safety, `Chats`, timed + presence bounds | `identity_cache_equals_cold_resolve_after_every_op` (warm every `(account, channel)`, apply every classified op kind incl. `state.*` & `chat_exclude:`, front switches incl. `front.unretract`, `at1 < front_time < at2` in both orders for configured & legacy, `channel.*`, joins/leaves/guests, late parents, `purge::run`, `rebuild`, rolled-back `SAVEPOINT`, and hits inside `ingest::accept` batch tx + `SAVEPOINT accept_op`, vs `identity_load::resolved`) |
| R3-2 `I-D3c` client dependency holds, lattice, transitive `pump`, server batch `held` | `reg_id3c_reply_to_own_uploading_message`, `reg_id3c_thread_and_reply_on_slow_mode_message`, `reg_id3c_transitive_hold_3op`, `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown` (`ClientEngine` vs server) |
| R3-3 4b/4c + exclusions on/off chain | `the_chat_policy_shortcut_equals_the_full_resolve` (4c DM worlds incl. archived/deleted members & JSON `"null"`), `perf.rs fanout_identity_cache_gap` (§13 recipient, on- and off-chain exclusions + `Dm` + `DmKept`) |
| R3-4 A.5 wants vs access | `reg_r3_notify_subset_with_wants`, `reg_r3_notify_ring_all_equality` |
| R3-5 Q54 guest joins; J < G leaves | `reg_q54_guest_joins_keeps_earlier_floor`, `reg_q49_member_before_grant_leaves_loses_pre_grant` |
| R3-9 pre-D-463 purges & late thread create | `reg_r3_pre_d463_purged_parent_is_forbidden`, `reg_r3_late_thread_create_fills_subtree` |
| R3-10 wall clock in `identity::policy` | `reg_r3_policy_uses_passed_now` |
| R3-11 guest-scoped `history` override; 4c + exclusion | `reg_r3_member_keeps_space_history_against_channel_override`, `reg_r3_4c_dm_with_exclusion_not_shortcut` |
| R3 Nit 3 hidden channel id oracle | `create_only_channel_on_hidden_id` (excluded by name in A.4, §2.3) |

From the round-4 re-review (Astra):

| Finding | Killed by | Case |
| --- | --- | --- |
| r4-1 read marks reveal a message in another space | read-side reach rule before the space mismatch | `reg_r4f1_read_mark_on_a_foreign_spaces_public_message_answers_as_unknown` |
| r4-1 a thread's absent parent told as deleted | deletion reason only with a purge tombstone | `reg_r4f1_thread_with_an_unarrived_parent_answers_as_unknown` |
| r4-5 a withdrawn member name and avatar delivered | payload decided at delivery (`ShownSender`) | `withdrawn_member_names_are_redacted_at_delivery_not_at_enqueue` (+ A.5 sender/avatar comparison) |
| r4-4 a device-standing or restore failure filed as D-454 | the op's own subject and mode in every classifier | `InitConfig.identity_level` and the replay negative controls |
| r4-4 D-453 accepted any extra own sync | the decision's exact condition (`d453_explains`) | the same controls, D-453 entry |
| r4-6 the page showed a row `one` hides | one G0 row-shape predicate | the damaged suite's page assertions |
| r4-6 a NULL `space_id` parent decoded on the poll path | damaged parents filtered before decoding | `reg_r3f6_damaged_null_author_row_answers_as_unknown_everywhere` (orphan-channel poll) |
| r4 an ignored `reply_to_id` changed the answer | one reference-key list (`op::REFERENCE_KEYS`) | `reg_r4f7_an_ignored_reply_field_does_not_change_the_access_answer` |
| r4-7 an empty or leaking page compared equal | both-ways listing comparison | reader family 2, `PageShowsPrivate` / `PageOmitsVisible` |
| r4 medium find missed the cutoff on an erased hop | occurrence time on the tombstone | core `find_hides_a_descendant_of_an_erased_parent_cleared_at_or_after_it` |
| r4 medium two exclusion decisions in one module | `exclusion_on_chain` for fan-out and search | `one_exclusion_answer_serves_the_fanout_and_search` |

From the round-4 re-review (Opus), answered in round 5:

| Finding | Killed by | Case |
| --- | --- | --- |
| High 1 an owner's read mark on another space's public message accepted | the owner's `view` shortcut only inside the op's space | `reg_r4f1_owner_read_mark_on_a_foreign_spaces_public_message_answers_as_unknown`; A.4's `read.*@own` probes |
| High 2 the round-4 choke points unscanned; search's own row-shape copy | three D-443 scans (reference keys, the mode list, the chain exclusion); search asks `message_row_shape_sql` | `access_choke_points_hold_across_server_and_core`, planted copies in `choke_point_catches_planted_bypasses_and_ignores_tests_and_comments` |
| Low 1 the sender rebuilt per recipient at ingest | one sender per message, the per-recipient rule picks a variant | `a_message_builds_its_sender_once_whatever_its_recipient_count` |
| Low 2 the identity-level control depended on a missing gate | the classifier asked directly | `access_differential_catches_planted_leaks` (control 1) |
| Nit 3 D-453 for an own tombstone skipped the standing check | G1 read standing for every own op | `d453_never_explains_a_standing_refusal_of_an_own_tombstone` |
| Nit 4 the `space.leave` skip unpinned | `own_leave_unobserved` | `the_own_leave_skip_is_one_op_to_one_account_one_way` |

From the round-5 re-review (Kimi), answered in round 6:

| Finding | Killed by | Case |
| --- | --- | --- |
| High 1 a channel-only `read.set` split hidden from unknown for an owner | the owner's `view` shortcut needs the channel projected in the op's own space; A.4's `read.*@ownch` probes | `reg_r5_owner_channel_only_read_set_foreign_and_unknown_answer_alike`, `reg_r5_owner_read_mark_on_its_own_new_channel_still_passes` |

From the round-6 re-review (Kimi), answered in round 7:

| Finding | Killed by | Case |
| --- | --- | --- |
| High 1 an owner split a hidden destination channel from an unknown one with `message.send`/`forward` | the send-permission answer for a destination the log never saw, before the owner's shortcut; A.4's derived channel probes | `reg_r6_owner_send_to_foreign_and_unknown_channel_answer_alike` |
| High 2 a private post reference refused while a fresh id was accepted | post references are `Reference` targets in the reference; one account-scoped `unknown_parent` hold for both (`visibility::post_readable`, `perms::related_refusal_denial`); A.4's derived post probes | `reg_r6_private_and_unknown_post_references_answer_alike` |
| High 3 `post.poll_close` checked authorship before readability | `can_act` before the author and scope checks, as vote and nudge already did | `reg_r6_post_poll_close_private_and_unknown_answer_alike` |
| (found by the derived probes) an owner's `channel.*` write on another space's channel was accepted, and answered "in another space" where a fresh id was accepted | the owner's shortcut needs the channel in the op's own space (a never-seen id keeps it, §2.3's accepted create-only oracle); reach-first in `foreign_space` and `foreign_scope` | `reg_r7_owner_channel_op_on_a_foreign_spaces_channel_is_refused` |

From the round-7 re-review (Kimi), answered in round 8:

| Finding | Killed by | Case |
| --- | --- | --- |
| High 1 a post reference's hold also ran in restore replay | `perms::WriteDenial::hold(preserved, …)`, the one mode gate every hold path goes through; `target_hold` reads the mode itself; the reference-graph door passes a target that only holds; a §6.5 scan fails on an `unknown_parent` built elsewhere | `reg_r7_restore_replay_never_holds_post_reference`, `reg_r7_restore_replay_never_holds_a_send_destination`, `every_hold_site_answers_live_only` |
| Medium 1 A.4 accepted a split whenever the reference made it | the pair rule is the server's own (`hidden == unknown`), named slots only (`PROBE_SKIPPED`, `A4_ACCEPTED_SPLITS`), every offered slot must run, and `Plant::SharedSplit` proves a shared split fails | `every_catalogue_kind_that_names_an_object_has_an_a4_probe`, `access_differential_catches_planted_leaks` |
| Medium 2 `named_targets` omitted whole field families | `named_targets` now reports every id a write names (both `read.*` ids, special-op payload ids, nested array ids) and `write_targets` stays field-explicit; `reader_id_fields` drives the completeness test, with a read-with-both-ids and a special-op control | `every_catalogue_kind_that_names_an_object_has_an_a4_probe` |
| (D-480, owner) a send into a hidden or never-seen destination channel was refused | the destination-channel hold, before the owner's shortcut and any reference read; `perms::destination_hidden` is the one predicate | `reg_r6_owner_send_to_foreign_and_unknown_channel_answer_alike` |

From the round-8 re-review (Kimi), answered in round 9:

| Finding | Killed by | Case |
| --- | --- | --- |
| High 1 restore replay permanently refused previously accepted poll nudges | every permanent refusal of a skipped gate answers through `perms::WriteDenial::live(preserved, …)` (the nudge's closed-poll, own-member, unreadable and no-such/erased-poll branches), and the reference-graph door returns before its reach refusals in a replay; `perms::replay_refusal` asks only §2.2's G5 pair (`foreign_space`, a send's private reference); the table compares the replay answer with the reference's `Mode::Replay` exactly | `reg_r8_restore_replay_skips_permanent_nudge_refusals`, `every_refusal_site_answers_like_the_reference_in_replay` |
| Medium 1 A.4 skipped `post.react`/`post.unreact` `target_id` as first scope | the post being reacted to is a G2–G4 target: both `PROBE_SKIPPED` rows are gone, the pair runs, and `Plant::SharedSplitPostTarget` requires `ORACLE LEAK` on that slot | `access_differential_catches_planted_leaks` |

From the round-9 re-review (Kimi), answered in round 10:

| Finding | Killed by | Case |
| --- | --- | --- |
| Medium 3 "every refusal site" was a hand list, and missed standing G0 rules | the `refusal_sites!` registry and the sealed `WriteDenial`: every refusal names `StandingSite`/`LiveSite` where it is built, a §6.5 scan fails on any other construction or a bare refusal ack, and the replay table iterates `RefusalSite::ALL` through an exhaustive `match`; the reference gained the handle-shape and relationship-type rules | `every_refusal_site_answers_like_the_reference_in_replay`, `choke_point_catches_planted_bypasses_and_ignores_tests_and_comments`, `gate_g0_handle_shape_and_relationship_type_stand_in_a_replay` |
| High 1 replay wrote into a hidden channel of another space | the replay's G5 checks are raw: `foreign_scope`/`foreign_space` take the mode and keep their reach suppressions live-only | `reg_r9_restore_replay_hidden_foreign_channel_is_refused` |
| High 2 the emoji name collision was a permanent replay refusal | the pre-check is live-only (G8); round 11 (D-485, answering Q60) stores the restored emoji under the first free `name_2` and records the rename as a server `emoji.set` | `reg_r9_restore_replay_emoji_name_collision_matches_reference`, `d485_*`, the table's `EmojiName` row |

---

## 7. Migration

Each slice ships alone and leaves the server no worse; each maps to a row in `PROGRESS.md`.

- **Merged baseline (`d3b8aec3..d859c6f6`)**: D3 (`t3/identity-core-resolver`) has 4a (`on_op` skips unnotified outside DMs), 4b (`excluded_on_chain`), `CurrentView::kept_chat_visible`, and `tests/chat_policy_choke_point.rs`; access D3 findings live here (D-451) and merging drops Q47 (D-452).
- **Slice 0 — `identity_cache` + 4c (`ACCESS-0`, closes I-D3d; IDENTITY §1.7, §3.3; migration `0039`+ reserved from `NUMBERS.md`).** Per-account `identity_cache` (`config_seq`, `config_op_id`, `presence_seq`, `presence_op_id`, `version`, `config`) + random 128-bit `server_meta.generation` (rotated on rebuild, purge, restore, migration), tx-snapshot LRU fills allowed in `accept_op` & `Db::read()` (`no_cache_fill` guard only for synthetic test dry runs; `Db::read()` never writes DB `config`), presence + config `[valid_from, valid_until)` bounds (historical configured calls bypass cache; `'front.unretract'` in the one `front_ops_where!` predicate), `space.(chats_seq, chats_op_id)` read in `SPACE_FOR_POLICY` (bumped on `channel.*`, `space.create`/`space.set` and late-parent fills), `project::DERIVED` + `data_locations` (skipped in `backup::verify_rebuild`), exact 4c DM shortcut (all `member` rows, strict `"dm"`, JSON `"null"` malformed, `excluded_on_chain`), `identity_cache_equals_cold_resolve_after_every_op`, `fanout_identity_cache_gap` (§13 recipient: on/off-chain exclusions + `Dm` + `DmKept`, asserting hits inside `ingest::accept`). Gates any deploy containing D3.
- **With purge (`ecf5a573`, D-457 amended + D-463):** already keeps `chorus_core::op::TOMBSTONE_KEYS` (`channel_id`, `reply_to`, `visibility` mode only with `{"mode":"all"}` for omitted public visibility, `thread_id`, `parent_message_id`, `space_id`; re-exported by `data_locations`); 1b reads purged parent `channel_id` from the op row.
- **Slice 1a (`ACCESS-1a`) — reference + tests on merged tree:** `chorus-core/src/access/` (reference, `World::from_log`, `effects`), `access_differential.rs` via D3's public entry points (§6.1; synthetic then wall clock; full matrix every 3rd step, A.4 rotated every 4 steps, A.5 subset + ring-all/test wants), `access_damaged.rs`, named cases, `known_drift.json`, `tests/access_choke_point.rs` (extending `ancestry_invariants` + `chat_policy_choke_point`). First commit sets `ACCESS_CASES` (§6.2). Leaks fixed at once. No migration.
- **Pre-1b core dependency fix (`ACCESS-core-deps`, closes I-D3c client half):** `ClientStore::parent_state` (`sync.rs`) evaluates the `Rejected > Pending > Unknown > Confirmed` lattice over `deps(op)` (a typed `(table, entity)` union: non-creating `op.entity()`/`op::message_subject`, `parent_message_id`, `reply_to`, `forward_of_id`, `channel_id`, `attachments`, `repost_of`/`quote.post_id`, own-account member targets and post-reaction `member_id`, excluding a creating op's own new entity), and `ClientEngine::pump` holds a dependent behind the op that creates what it names — in flight, held or still pending, keyed by `(table, entity)` and one round trip per level — plus server `app/sync.rs` transitive same-batch `held` propagation over those same `deps` when holding a creating dependent (`reg_id3c_reply_to_own_uploading_message`, `reg_id3c_thread_and_reply_on_slow_mode_message`, `reg_id3c_transitive_hold_3op`, `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown`, each with a raw single-batch half). **Must land before slice 1b's ingest commit.**
- **Slice 1b (`ACCESS-1b`) — one access module (done: stages A to C, 2026-12-29).** Move checks into `crates/chorus-server/src/access/` (§4.1), reads first and ingest (`write::judge`) last (after `ACCESS-core-deps`), threading `now` through `identity::policy`; `channel.root_channel_id` + `depth` migration with whole-subtree late fill (late thread `channel.create` and purged parent `channel_id` from op row); `access_callers.rs`; strict micro-benches and load gate (`1b ≤ 1a baseline + 5%`, §4.7).
- **Slice 1c (`ACCESS-1c`) — owner's product changes, one commit each.** D-453 (Q48/Q51: hide own, export keeps own, `access_notice` log + `access` frame) and D-454 (Q49/Q54) (Q49: `let_in_at`, guest-scoped `history` on channel account overrides, earliest applicable floor when guest joins).
- **Slice 2 (`ACCESS-2`):** §5.2 then §5.3 only if an `access::*` timer blames access for a failing gate or >5% load regression.
- **Slice 3 (`ACCESS-3`, after `ACCESS-core-cap` / I-D3f depth cap in `chat_at` and `exclusions`):** scoped `access` exports via wasm/UniFFI (§3.3), client fixtures, client scan, adapter tests.
- **Slice 4 (`ACCESS-4`):** journal objects, post alerts, post references, remaining blob paths. Track E consumes `receive` for space key epochs (F8).

---

## 8. The owner's answers (2026-11-22, 2026-11-24)

| # | Answer / Question | Recorded / Default |
| --- | --- | --- |
| Q48 | No own-message exception: losing view of a channel hides every message in it, the account's own included, on every surface. The account's own export still includes its own messages. | D-453 (own-edit refusal and per-chain/purge notice derivation by claude-opus-5.5) |
| Q49 | A guest sees only messages from when they were let in (the earliest `view` grant after the latest removal; a re-grant counts from the re-grant), unless the admin also allows `history` for that account on that channel (scoped to the guest floor). | D-454 (literal rule, §4.4) |
| Q50 | No settle wait before kept-chat pings; delivery re-checks the server's current front. | D-449 |
| Q51 | Hide, don't delete: devices are told "no longer available since T". | D-453 (wire format §4.5) |
| Q52 | Yes: about 60 s in a full verify, a 30-minute nightly run. | D-450 |
| Q47 | Other accounts see only a subsystem's own posts on its profile. | D-452 |
| Q54 | A guest let into `#plans` at `G` who later joins the space at `J > G` without space-level `history` keeps the earliest applicable floor (`min(member_floor, let_in_at)`), none with channel account-override `history` (confirmed 2026-11-24). | D-454 (§2.7, §4.4) |

---

## 9. Decisions recorded with this design

D-445 (the question and the reference), D-446 (nine gates, order, the hold rule, replay mode),
D-447 (subject first, then effects from the entity's history), D-448 (slice 1: one module, no new
tables; `identity_cache` + 4c in slice 0; tables only if an `access::*` timer blames access), D-449
(notifications at enqueue and delivery; Q50), D-450 (deterministic testing; Q52), D-451 (migration;
D3 merged, slice 0, 1a, `ACCESS-core-deps`, 1b, 1c), D-452 (Q47), D-453 (Q48, Q51; writer readings
credited), D-454 (Q49, Q54, guest-scoped `history` and earliest applicable floor).

---

## 10. Review findings and where each is answered

### Round 1 (Neon, Hydrogen)

Answered in round 2; the finding-by-finding table is in `2900bccf` §10. Every row still holds except
those the round-2 re-review reopened, which the next table answers: Neon 3 and 4 and Hydrogen B4
(the erased root, now F1), Neon 4.3 and Hydrogen B1 (K5, now F3 and F4), Neon 6 and Hydrogen B5
(the 1a callee and the budget, now F5 and F9) and Neon 7 (G7's cost, now F2).

### Round 2 re-review (Opus), answered in round 3

| Finding | Change (section) |
| --- | --- |
| F1 recorded root lost on purge | root from structural ids a purge keeps (D-463 / amended D-457); whole-subtree late fill; rebuild equality kept (§1.3, §2.8, §4.6, §7) |
| F2 identity_cache gap | `fanout_identity_cache_gap` with a §13 recipient gating; remedy `identity_cache` with its costs, slice 0; lazy invalidation (§4.3, §4.7, §5.4, §7) |
| F3a world checks in G0 | moved to G5 after G2–G4; G0 is payload and account entities only (§2.1, §2.3, §2.4, §2.9) |
| F3b account-scoped kinds | "the op's space" defined; hidden and unknown polls both `Pending` (§2.3) |
| F3c §2.8 rows 2 and 4 | one answer for every write kind (§2.8) |
| F3d A.4; the irreducible oracle | A.4 over every write kind × hidden/unseen × standing; create-only and first-scope oracles recorded in D-446 and excluded by name (§2.3, §6.1) |
| F4 honest offline edit after D-453 | own-target row: immediate `forbidden`, today's text (§2.3) |
| F5 no callee in 1a | 1a entry-point table (§6.1) |
| F6 inexact probe | `restricted` = not answered by `chat_policy_after`'s shortcut, extended by r10 4b/4c with exactness worlds; malformed fails closed (§4.3) |
| F7 stale names, fifth copy, twin | §4.1 on `d859c6f6`; copy history with `CurrentView::kept_chat_visible`; `receives` one rule, two forms, pinned by `fanout_agreement`; scan extends `ancestry_invariants` + `chat_policy_choke_point`, by call site (§4.1, §6.5) |
| F8 Q49 reading | literal rule + Q54 for guest-who-joins; join and leave rewrite nothing (§4.4, §8) |
| F9 budget | 80 ms per step, 18 cases, nightly 150 × 60 in 30 min, shrink bounded by count and time, `RngSeed::Fixed` (§6.1, §6.2) |
| F10 notices | per chain with its subtree; purge diffs around its rebuild (§4.5) |
| F11 DM participants create channels | §2.10, Appendix A |
| F12 restore order, `GONE` | restore in G8 after G6; `GONE` an intended change (§2.1, §2.10, §6.3) |
| F13 uncapped `chat_at` | named in §3.1; core cap (`ACCESS-core-cap`) before slice 3 (§7) |
| Nits | nine reader families; `history` bit; Q47 row on merge; §2.3 wording |
| I-D3a–e | a: §2.3 and its accepted oracle; b: §2.3's erased rows (author only); c: §2.3 holds, §2.8, `ACCESS-core-deps`; d: §4.3, §4.7, slice 0; e: §4.1 |

### Round 3 re-review (Opus), answered in round 4

| Finding | Change & test case |
| --- | --- |
| 1 slice 0 `identity_cache` exactness & invalidation | `config_seq`/`presence_seq` in `identity_cache` row + DB-wide `generation`; tx-snapshot PK reads; no fill inside potentially rolling-back savepoints/txs; timed bounds `[valid_from, valid_until)` (IDENTITY §1.7 reconciled); `Chats` scoped to chain's space after `SPACE_FOR_POLICY` bumped on `channel.*`/late-parent/`generation`; `project::DERIVED` + `data_locations`; op-driven `identity_cache_equals_cold_resolve_after_every_op` (§4.3, §6.1 A.3, §6.6, §7, D-448) |
| 2 `I-D3c` client dependency holds & departure (c) | `ACCESS-core-deps` board blocker before 1b ingest (`parent_state` reads dependency, `pump` holds dependents of held ops); §2.3/§6.3/D-446 drop false "none visible to honest clients"; `reg_id3c_reply_to_own_uploading_message`, `reg_id3c_thread_and_reply_on_slow_mode_message` (§2.3, §3.1, §6.3, §6.6, §7, `PROGRESS.md`, D-446) |
| 3 slice 0 bench & figures | 4a/4b reflected on D3 merge `f98d016b`; 4c moved to slice 0; bench extended with §13 recipient across on- and off-chain exclusions + DM; §4.7 figures labelled **measured** vs **estimated** with `d3-merge-notes.md` numbers (§0, §4.3, §4.7, §6.6, §7, D-448, D-451) |
| 4 A.5 notifications & wants | A.5 split: `(i)` `queued`/`delivered ⊆ {r : can(notify)}` universally; `(ii)` equality and payloads under `ring_all` + `dms: always` or test-only wants model; `notify_payload` noted access-only; `reg_r3_notify_*` (§3.1, §6.1 A.5, §6.6, D-450) |
| 5 guest who joins space (Q54) | Q54 filed (`NUMBERS.md`, `OPEN_QUESTIONS.md`, §8) with earliest-applicable-floor default inside G4; §4.4 fixed for `J < G` leave case; `reg_q54_guest_joins_keeps_earlier_floor`, `reg_q49_member_before_grant_leaves_loses_pre_grant` (§2.7, §4.4, §6.6, §8, D-454) |
| 6 load-run gate rows | G3b NOTES figures quoted (319/658 ops/s, 6.3–13.1 ms/op, 55.2 s reconnect p95); load run gated on `1b ≤ 1a + 5%`; §5 tables triggered only when an `access::*` timer blames access (§4.7, D-448) |
| 7 step budget & shrinking | A.4 rotates every 4 steps (`≈ 50` dry runs/step, step total 80 ms); 1a full read matrix every 3rd step, touched every step; `max_shrink_time = 60_000` ms + `RngSeed::Fixed` pre-shrink seed (§6.1, §6.2, D-450) |
| 8 three 1a entry points | `crate::access::read::op_visible_to`, `receipts::eligible_space` (or `#[doc(hidden)] pub visibility::channel_visible`), `GET /blobs/{hash}` (§6.1 table) |
| 9 purged root details | purged parent's `channel_id` read from purged op row (`TOMBSTONE_KEYS`, D-463); late-fill cascade covers late thread `channel.create`; pre-D-463 purges (`forbidden` instead of D-271 text) listed in §6.3; `reg_r3_pre_d463_purged_parent_is_forbidden`, `reg_r3_late_thread_create_fills_subtree` (§1.3, §2.8, §4.6, §6.3, §6.6) |
| 10 wall clock in 3 paths | 1a synthetic clock stays before wall clock (`perms.rs:626,:734`, `activity.rs:485`); 1b threads `now` through `identity::policy`; `reg_r3_policy_uses_passed_now` (§4.1, §4.3, §6.1, §6.6, §7) |
| 11 precision gaps | 4c includes 4b's `excluded_on_chain`; §2.11 runs G2–G4 on §2.3 targets (not new `message.send`/`channel.create` ids); `refer` in G5 only; D-454 channel `history` scoped to guest floor; all concrete board rows added to `PROGRESS.md` (§2.7, §2.9, §2.10, §2.11, §4.3, §4.4, §6.6, §7, `PROGRESS.md`) |
| Nits (4) | D-453 writer readings credited (`DECISIONS.md`, §8); purge notices catch-up only (§4.5); `create_only_channel_on_hidden_id` named in §2.3/A.4; 4a wants order (corrected in R5-5.4) |

### Round 4 re-review (Neon), answered in round 5

| Finding | Change & verification |
| --- | --- |
| 1 rollback-safe `identity_cache` key & production fills | `(config_seq, config_op_id, presence_seq, presence_op_id)` + random 128-bit `server_meta.generation` in LRU key; fills allowed inside `accept_op` and `Db::read()`; `no_cache_fill` guard for §6.1 A.3 synthetic dry runs only; hits inside `ingest::accept` asserted (§4.3, §6.1 A.3, §6.6, §7, D-448) |
| 2 presence time bounds in `[valid_from, valid_until)` | Reconciled with IDENTITY §1.7: current presence only; `valid_from`/`valid_until` bounded by both presence boundaries (the one `front_ops_where!` predicate incl. `'front.unretract'`, / `front_interval`) and timed rules; historical configured calls bypass cache; `at1 < front_time < at2` in both orders tested for configured & legacy (§4.3, §6.6, D-448) |
| 3 `ACCESS-core-deps` `deps(op)`, lattice, typed `pump` | `deps(op)` keeps non-creating `op.entity()`/`message_subject`, `parent_message_id`, `reply_to`, `forward_of_id`, `channel_id`, `attachments`, `repost_of`/`quote.post_id` and member targets (`creating.id != op.id`), keyed `(table, entity)`; `Rejected > Pending > Unknown > Confirmed` lattice; `pump` never rides a dependent with the op that creates what it names (in flight, held or pending), cycle-safe after a full scan; server same-batch `held` over the same deps; `reg_id3c_transitive_hold_3op` + `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown` (§2.3, §3.1, §6.6, §7, `PROGRESS.md`, D-446) |
| 4 Slice 0 buildability gaps | `space.(chats_seq, chats_op_id)` read in `SPACE_FOR_POLICY`; `backup::verify_rebuild` skips `identity_cache` and `space.(chats_seq, chats_op_id)`; `Db::read()` never writes DB `config`; random 128-bit `generation` isolates test DBs; `state.*` & `chat_exclude:`/`chat.hide_private`/`identity.*`/`member_subsystem:` explicit in §4.3 & Appendix A; migration `0039`+ from `NUMBERS.md`; `IDENTITY.md` §1.2/§3.3 reconciled (§4.3, §4.7, §7, Appendix A, `IDENTITY.md`, D-448) |
| 5 precision (4c, `DmKept`, D-463, `f98d016b` 4a order) | 4c checks all `member` rows (incl. archived/deleted), strict `"dm"`, JSON `"null"` malformed; `DmKept` (`member_ids = [mem1]`) added in `fanout_identity_cache_gap`; D-463 tombstones write `{"mode":"all"}` when public `visibility` omitted & `TOMBSTONE_KEYS` in `chorus-core`; `f98d016b` 4a accurately described as cheap wants skipping quiet recipients before `identity::policy` (§1.3, §2.8, §2.15, §4.3, §4.6, §4.7, §6.6, §7, D-448, D-449, D-451) |

---

## Appendix A. Op kinds

| Family | Kinds | Action and object (gates beyond G0–G1) |
| --- | --- | --- |
| `space.*` | `create` | the creator's own; `administer` thereafter |
| | `set`, `set_roles`, `set_role`, `set_permission`, `delete`, `restore` | `administer` (owner, admin; never a DM participant) |
| | `join` | `invite` + connected for another account; own join by invite flow; never on internal spaces |
| | `leave` | `join_leave` (self, not owner, not internal); removing another account: owner |
| | `set_sharing` | `join_leave` (any present member of a shared space) |
| `channel.*` | `create` (root) | owner, admin or DM participant; create-only; bumps `space.(chats_seq, chats_op_id)` |
| | `create` (thread) | `thread` on the parent's root, depth ≤ 32; hold-eligible; create-only; bumps `space.(chats_seq, chats_op_id)` |
| | `set`, `archive`, `unarchive`, `delete`, `set_permission` | `moderate` (`manage`); special channels: no `set_permission`; DM `member_ids` own side; bumps `space.(chats_seq, chats_op_id)` |
| | `restore` | creator or latest deleter (G8); bumps `space.(chats_seq, chats_op_id)` |
| `message.*` | `send`, `forward` | `speak` (+ `attach`, `poll`, `aside`; `refer` in G5); create-only; bumps `space.(chats_seq, chats_op_id)` only on late parent fill |
| | `edit` | `speak` as author; hold-eligible |
| | `delete` | own: `view`; others': `moderate`; hold-eligible |
| | `restore` | creator or latest deleter (G8); hold-eligible |
| | `pin`, `unpin` | `pin`; hold-eligible |
| | `poll_close` | poll author, own scope and channel; hold-eligible |
| | `poll_tally` | server device only |
| `reaction.*` | `add`, `remove` | `react`; hold-eligible |
| `poll.*` | `vote` | `vote`; hold-eligible |
| | `nudge` | `fetch` the poll + own live members; hold-eligible; cooldown is F4 |
| `handover.ack`, `checklist.set` | | owner's space, live own member, existing item; hold-eligible |
| `attachment.*` | `create`, `set` | the account's own; visible through a linked item |
| `read.*` | `mark`, `set` | own account only; never received by others |
| `front.*` | `switch`, `add`, `remove`, `update`, `retract`, `unretract`, `amend`, `review_resolve`, `define`, `layer`, `change` | G0 ownership (`fronts::write_denied`); bumps `identity_cache.(presence_seq, presence_op_id)` only (no eager access work, §4.3) |
| `member.*`, `group.*`, `state.*`, `system.set` (time rules) | | the account's own scope (D-119); D-003 self member stays; bumps `identity_cache.(config_seq, config_op_id)` (§4.3) |
| `field.*`, `account.set`, `system.set` (other fields) | | the account's own scope (D-119); not read by `identity_load`, so no `config_seq` bump |
| `pref.set` | | own scope; `chat_exclude:*`, `chat.hide_private`, `identity.fronting_layers`, `identity.limit`, `member_subsystem:*` bump `identity_cache.(config_seq, config_op_id)` (§4.3); `chat_hidden:`, `notify_member:`, `share_*` read on demand (no `config_seq` bump) |
| `post.*`, `highlight.*`, `list.*`, `feed.*`, `bucket.*`, `relationship.*`, `reltype.*` | | journal (slice 4); `post.poll_tally` server only |
| `follow.*` | | `request`, `set_prefs` server device only (through `/follows`); others own |
| `emoji.*` | | `server` scope, `is_admin` (D-054) |
| `draft.*`, `stage.*` | | own scope; never leave the account |
| identity records (`remap.*`, relations, compositions, `front.lock`) | | own scope; bumps `config_seq`; read by G7 through the resolver |

## Appendix B. Surfaces

| Module | Surface | Slice |
| --- | --- | --- |
| `ingest.rs`, `remap/plan.rs` (each entry it unpacks) | `write::judge(..., now)`, which asks `identity::policy(..., now)` | 1b (done, stage C) |
| `import.rs` (ops it brings in unjudged) | `write::owner::foreign_*` | 1b (done, stage C) |
| `app/sync.rs` (fan-out, catch-up, `welcome`, `scope`), `digests.rs` | `read::receives` | 1b |
| `messages.rs`, `api_data.rs`, `api_reads.rs` | `read::message_sql(fetch)`, `channel_sql`, `redact` | 1b |
| `spaces.rs` (`list`, `accounts_in`, `authors`) | `read::space_sql`, `redact` | 1b |
| `search.rs`, `search_view.rs` (moved into `access::read`, stage B) | `read::message_sql(find)`, `redact` | 1b |
| `blobs.rs` | `blob::can_read` (chat branch `find`; others moved as is) | 1b, 4 |
| `receipts.rs`, `app/reads.rs`, `app/typing.rs` | `read::channel_sql(live)` | 1b |
| `activity.rs`, `handover.rs`, `post_alerts.rs` | `notify::may(..., now)`, `notify::payload` | 1b |
| `app/http.rs` SSE events, `webhooks.rs` | `read::receives`, `message_sql(fetch)` | 1b |
| `polls.rs` (reads) | `message_sql(fetch)` | 1b |
| `space_fronts.rs` | `read::space_sql`; reveal pipeline (F3) | 1b |
| `exports.rs`, `export_job.rs` | `export::set` | 1b |
| `project.rs` (`space_access`) | `access::scope` | 1b |
| `posts.rs`, `profiles.rs`, `feeds.rs`, `api_journal.rs`, `follows.rs`, `notifier.rs` | `access::journal` | 4 |
| web, Android | scoped exports, client scan | 3 |
