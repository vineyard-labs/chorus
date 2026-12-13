# Switching the server onto the identity resolver (I1's server half)

This is the migration map for the server call sites in IDENTITY.md §2: one row per site, the question
it decides, the resolver answer that replaces it, what changes under D-260 to D-270 (and for whom),
the test that pins it, and the order. Core call sites (§2's `front_system`, `speaker`, `reading`,
`notify`, `poll`, `front_history`, `handles` rows) and the Android/web rows are not server switches;
clients are separate work.

**How a switch is made.** `identity_load::chat_policy(conn, account, at, channel)` builds `Config`,
`Chats` and stage 3 once for a call and returns stage 4's typed `ChatPolicy`, and the site keeps every non-identity rule it already has (space
permissions, message visibility, the create-only `member_ids` rule, delivery ceilings) while the
identity question is answered by stage 3/4. Nothing new is stored.

**Cost.** There is no `identity_cache` (§3.3) yet. The loader measures 2.1 ms on §13's
500-member/400-chat shape and much less on real accounts, but a per-call load on the send or
notification path is a cost the budgets did not have before. Rows marked **HOT** are switched only
after `identity_cache` lands (a follow-up), or are switched here with that cost named in the report.
The gate's load test is ignored, so the gate cannot catch this: the report says it.

**Order (owner's rule).** 1: answers that do not change under D-260..D-270. 2: privacy-narrowing
changes. 3: anything that can widen who sees something, flagged. 4: sites that cannot be switched
until a later input exists (the moment, records, I2/I5/I6), listed rather than forced.

## Batch 1 — the first five sites

| # | Site | Question | Resolver call | Under D-260..D-270 | Test | Tier |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | `perms::kept_answer` | who a D-098 chat is kept to (pings, title, `reply_as`) | `access::server_chat_policy(...).kept` | none for the kept member ids themselves (D-260 is `access`, not `kept`). `kept_answer` adds D-264's notification half (D3 r3 finding 3): a non-internal chat with an excluded member in recorded `here` answers `Closed`, so it queues no `member_dm`, DM, mention or message reason (§5.7) — a narrowing. The existing malformed-list difference narrows and is already pinned | `identity_agreement` (kept comparison), `identity_consumers_perms` | 1 — unchanged |
| 2 | `perms::private_chat` (through `perms::write_denied`) | who may speak in a D-098 chat / a D-264 space chat | `access::server_chat_policy(...).speakers` | D-264 narrows: an excluded member is refused in a non-internal chat whose `chat_exclude:` names one (today only DM spaces are checked at all); the notification half is applied by row 1's `kept_answer` (a chat hidden by an exclusion queues nothing), not left to row 7. Malformed lists and archived/deleted channels narrow (already pinned differences); a chat the loader did not load (a soft-deleted space) or a thread with no resolvable parent is refused wherever a rule can exist (D3 r3 finding 1). Outside a DM with no `chat_exclude:` row, an indexed channel-chain check answers without the resolve (Hyd-3) | `identity_agreement` (may_speak), `identity_switch_perms`, `identity_consumers_activity` | 2 — narrowing |
| 3 | `messages::default_author` | the default author on send | stage 3 `present[authorship]`, the person's self member, then today's own-member fallback | D-003 changes one answer: a person account with something fronting now drafts as its own member, not the fronting member. Nothing in D-260..D-270 changes it; the lone-member fallback is kept, so that pinned difference does not become a server change | new D-003 test in `messages` | 2 — changed identity, not widening |
| 4 | `search_view::CurrentView::channel` (non-thread path; `blobs.rs` inherits) | is a chat visible (search, context, cards, blob reads) | `access::chat(...).visible` over Body's `present[access]`, after the existing `view` permission and thread-message checks | D-260 changes it for an account that sets `identity.fronting_layers`: narrower when the value omits `front`/`cocon`, **wider when it names extra layers** — flagged. D-264 narrows (exclusions). Malformed and archived/deleted narrow (already today's answers) | `identity_consumers_search`, new D-260/D-264 test | 3 — can widen (flagged) |
| 5 | `search_view::CurrentView::audience` (message `members` audiences; `message_inner`, `card` and `message_sql` guards inherit) | who a message kept to `members` reaches | `access::audience`, matched against the recorded front/cocon (never `present`) | D-265 widens only when the account wrote `see_messages` on a type or row; no such record reaches the server until I4's record side, so today it is unchanged. Flagged as a widening row | `identity_consumers_search`, `identity_agreement` | 3 — can widen (flagged) |

A thread's non-thread path is unchanged by #4: `CurrentView` keeps its message-based parent checks
(a thread is as private as its parent's channel, and its message audience/cutoff/history checks are
not identity). `CurrentView::new` keeps today's recorded front/cocon set for audiences, because
message audiences never read `present[access]` (§1.4).

## The rest of §2's server sites

| # | Site | Question | Resolver call | Under D-260..D-270 | Test | Gate |
| --- | --- | --- | --- | --- | --- | --- |
| 6 | `fronts::purpose_members` | D-085 pools at a time | stage 3 `present[purpose]` | D-260 changes `chat_alerts` for an account that sets the pref (narrower, or wider when it names extra layers — flagged); unchanged otherwise, and the configured pools equal stage 3 today | `identity_agreement` (purpose pools) | **HOT** (per message); waits for `identity_cache` |
| 7 | `activity::fronting`, `fronting_at`, `mentioned` | `member_dm` pings, `@front` at message time | stage 3 at `at`; D-264's suppression of our notifications for an excluded chat is already applied through row 1's `kept_answer` (now-time `here`) | D-260 as #6; D-264 narrows (notification suppression is a server rule around the answer) | `identity_consumers_activity` | **HOT**; waits for `identity_cache` |
| 8 | `activity::kept_to(...).first()` | title "· for Kai", `reply_as` | first kept member through lineage | lineage is I3 (the moment) | `identity_consumers_activity` | waits for I3 |
| 9 | `activity::own_kind` (with `load_channel_meta`) | which ping a member-DM gets | kept + `member_rule` (#6/#7) | as #6/#7 | `identity_consumers_activity` | **HOT**; waits for `identity_cache` |
| 10 | `activity::legacy_front_text` | own switch notification text | stage 2 own display (held-filtered) | none in this slice; I6 wording | `identity_consumers_activity` | waits for I6 |
| 11 | `notifier::front_presence`, `queue_front_change`, `policies`, `changes_policy` | follower views and reveals | stage 3 `one_shown_external(r, Reveal)`, `view_layered` (D-267) | D-267 adds the layered view; no answer change in the flat list | fixture `presence_v2/`, notifier tests | waits for I6 (released revisions) |
| 12 | `space_fronts::view_now`, `on_change`, `process_due`, `list` | space front views | as #11, per-space revision | D-267 keeps space views flat | space_fronts tests | waits for I6 |
| 13 | `profiles::Viewer`, `members`, `profile`, `relationships` | directories, profiles, relationships | blend audience, `one_shown_external(r, Directory)` | D-269 (blend defaults) matters once blends are read; no server record yet | profiles tests | waits for I5/I6 |
| 14 | `profiles::names_for`, `pronouns_for`, `reaction_name_for`, `visible_card`, `targets`, `blob_visible`; `posts::for_viewer` | names, cards, blobs, post authors for another account | the viewer's released revision | none of D-260..D-270 changes these before release exists | profiles/posts tests | waits for I5/E4 |
| 15 | `spaces::public_author_source`, `spaces::authors` | author cards | heir cards (§4.8) | D-270's Record reading matters once remaps exist | spaces tests | waits for I3 |
| 16 | `polls::recount` | tallies | merged groups (§4.9) | none here; D-270's Record reading for ballots | poll tests | waits for I3/I5 |
| 17 | `ingest::foreign_reference` | payload ids must be the author's | also relation ends, parts, remap members, exclusions, `follow_layers` | D-264/D-265 add no new foreign-reference case; the record side must still be checked | ingest tests | waits for the record side (I1) |
| 18 | `ingest::accept_op`, `store_and_project` | ingest order and the held fold | gate `upgrade_required`, held fold | D-262's erase and "never applied" live here (I2), not in the resolver | ingest/review tests | waits for I2 |
| 19 | `handover.rs` `body_intervals` (and core `delivered_at`, `last_fronted`, `acked`) | next-switch delivery | held-filtered effective Body intervals, exact `front`/`cocon` | none of D-260..D-270; delivery times are D-132 | handover tests | waits for I2/I6 |
| 20 | `feeds.rs` `Fronts::any` | own/revealed `fronting:` filter | own stage 2 history, lineage-read authors | D-260 does **not** change it: the filter is exactly the `front` layer (D-069), not the fronting setting | feeds tests | waits for I3/I6 |
| 21 | `api_data::current_front`, `api_fronts::switches`, `intervals`, `daily`, `reviews` | owner current and history | the identity fold and any-layer helper | D-260 does not change `current_front` (all effective layers, not `access`) | `api_fronts` tests | waits for I6 |
| 22 | `app/http.rs` front routes, `app/sync.rs` live front SSE, `webhooks.rs` front events, `app/jobs.rs` due jobs | current/front delivery | owner current through `api_data`; scheduled releases | D-267's layered view is stored by I6; D-264 does not reach other accounts | http/sync tests | waits for I6 |
| 23 | `activity::poll_nudge`, `named_front_text`, `own_switch_text`, inline `reply_as_mentioned` | reminders, own switch text, suggested reply | lineage/count grouping, held-filtered stage 2, mapped reply member only if `may_speak` | D-264's refusal applies to the suggested reply once the reply member is resolved (I3) | activity tests | waits for I3/I6 |
| 24 | `search_view::CurrentView::selection`, `message_sql`; `search.rs` author filter | message `from:` and context | author ids use Record at message time | D-270's Record reading matters once remaps exist | identity_consumers_search | waits for I3 |
| 25 | `search_view::CurrentView::new`'s front set | the recorded front/cocon match for audiences | stays `front`/`cocon` (§1.4: audiences keep recorded presence; D-260's setting changes `access`, not audiences) | none | identity_consumers_search | unchanged by design |
| 26 | `polls::nudge_denied` | a nudge is from and to own members | no identity question (payload member ids, own-membership gate) | none | poll tests | not a consumer |
| 27 | `exports::named_rows` | whether named-front export tables are empty | `fronts::current` presence check | none (owner export) | export tests | not a consumer |
| 28 | `api_reads::groups`, `api_journal::lists` | owner group and member-list ids | no identity question (configuration read) | none | none | not a consumer |

## Sites that wait for the moment (I3), and why

`IDENTITY.md` §1.3's stage-4 signatures carry no `at`; adding one is out of scope here, so a site
whose answer needs a time-dependent reading cannot be switched yet:

- `perms::kept_to` and `perms::private_chat` when a remap applies to the listed ids (their Current
  reading needs the moment); #1/#2 switch the identity part with ids as stored, which is today's
  answer, and the lineage reading lands with I3.
- `search_view::CurrentView::audience` for the same reason (the listed ids' Current reading).
- `activity::kept_to(...).first()`, `spaces::public_author_source`, `polls::recount`,
  `api_data`/`api_fronts` history, and `search.rs` author filters (Record at message time).
- `activity::fronting_at` is the opposite case: it has its `at`, but the resolver's stage-3 pool for
  an unconfigured account replays at `at` while today's fallback ignores `at` but never sees a past
  front; the switch is unchanged and only blocked by `identity_cache`.

## Review findings and holds (2026-11-20)

- **Site 4 is HELD** (orchestrator, 2026-11-20): `identity.fronting_layers` can widen `access` when
  it names extra layers, so `CurrentView::channel` is not switched until the owner decides on that
  widening. The plan's tier 3 row stays flagged.
- **Astra-9 — the pref's shape and its reader gate.** `pref.set` validates
  `identity.fronting_layers` (null, or 1–16 unique non-empty layer ids; an empty list is refused).
  The **`ident1` gate** for a value omitting `front`/`cocon` is part of the version gate (§11.1,
  `hello.caps`) and is not built; until it lands, an old device keeps its broad hard-coded access
  rule after a narrowing write. The write must be gated before Site 4's narrowing path is used.
- **Astra-7 — the search switch's two extra requirements.** Server search needs a kept member to be
  present even with `chat.hide_private` off (`search_view.rs:160`), and a thread must satisfy both
  its own identity answer and its parent-message checks. Site 4's implementation must keep the
  server's presence restriction and the parent checks; the plan's row is amended by this note.
- **Astra-8 / GLM-1 — the hot path.** Sites 1 and 2 run one cold resolve per call on the
  send/notification path; row 1 was not marked HOT and should be. `identity_cache` (§3.3) or a
  per-op resolve once per account is required before the next deploy; the orchestrator has paused
  that work.
- **Astra-11 — a legacy exclusivity narrowing in `kept_to`.** Two legacy `member_subsystem:` prefs
  can claim the same group; the old SQL expanded the member whose pref won the walk, while stage 3
  sets one link aside and drops it from the kept set. This changes speaking and member-DM
  eligibility on an active channel and is a migration subject of its own (not reverted here); the
  agreement test compares the resolver with itself for this case until a legacy reference is
  added.
- **Astra-12 — audiences and search must switch together.** `CurrentView::audience` (direct
  cards/neighbours) and `search.rs`/`message_sql`'s stored-audience intersection must change in one
  step, or a D-265 grant opens a card that search still hides. Site 5's note gains this.
- **Astra-13 — `activity::fronting` moving to message-time presence can widen delivery** for a
  delayed message on a legacy account; row 7 is flagged as widening-capable independently of
  D-260.
- **Astra-14 — the D-263 fixture supplies its own template values.** Core ships no Equivalent
  template (templates are records devices write; only Contains is synthesized). A canonical
  Equivalent template and its test are I4 record work; tracked here.
- **Astra-15 — the fixture runner has no Record-lineage, layered-view or composition-policy
  query.** Those rules are pinned by Rust unit tests only (`lineage.rs`, `notify.rs`, the
  composition defaults); adding runner vectors and query kinds is remaining fixture work.

## Round-three re-review (opus, 2026-11-21): fixed and held

Fixed at the switched sites (rows 1 and 2): a chat the loader did not load, or a thread with no
resolvable parent, is refused on the write path (finding 1); a shared write with no `chat_exclude:`
row skips the resolve (finding 2); a chat an exclusion hides queues no notification (finding 3);
an unreadable `member_ids` in a shared space closes no notification and refuses only the excluded
(finding 4); a shared-space exclusion has its own refusal text, "this chat is closed to some of
your members" (finding 6). Held, each because the fix would widen a resolver answer:

- **Finding 4, core half — HELD.** Stage 4's `may_speak` stays fail-closed for a malformed list in
  any space, a shared one included. The Astra-10 fixture (`fixtures/identity/access/private_chats.json`,
  "a thread with a malformed list is hidden even under a visible parent", a shared-space thread)
  pins `may_speak = false` as the cross-language contract, and clients read it. Only the server
  write site reads D-155 there, and it does so only for a chat whose sole problem is the unreadable
  list. Treating malformed lists as indeterminate only in spaces where member lists have effect
  would change that fixture and widen what clients allow.
- **Finding 5a, `inseparable` ignores priority — HELD.** `inseparable_classes` unions every row
  whose merged effects say `inseparable: true` (`expand.rs`, `edges`), without §5.3 step 4's
  per-pair priority, so a higher-priority `inseparable: false` does not separate the pair. The only
  consumer is `access::exclusions`, where a larger class excludes more members, so today's error
  narrows. Resolving it through `resolve_claims` would shrink some exclusions, which widens, and
  the loader supplies no relation rows yet (record side, I1/I4). This lands with the I4 relation
  records and their fixture.
- **Finding 5b, a non-directional `reciprocal` row never stands alone — HELD.** `reciprocal_kept`
  short-circuits on `row.symmetric` only. A non-directional, non-symmetric row lists both
  directions itself, yet it is dropped unless another row of the same unit exists. Self-completing
  it (`symmetric || !directional`) would grant effects that are refused today, which widens, and no
  template is reciprocal and no relation row is loaded. Fix it with I4, with a fixture naming the
  unit rule.

## Round-four re-review fixes (Hydrogen, round five)

The server loader returns `ChatPolicy` to both switched sites. `Kept` distinguishes open,
non-empty member membership and closed. `Speakers` distinguishes open, a non-empty exclusion set,
a non-empty allowlist and closed. An unattributed send, forward or reaction needs an open speaker
policy. An edit is judged by the attribution the message has after it: what it names, and the
stored `message_author`/segment speakers for what it leaves out, so a text-only edit is refused when
the stored speakers may no longer speak there (Opus r5 M2). Attribution is read per op kind exactly
as each projector reads it (Astra r5 2).
The notification queue checks closure for every recipient, including the author of an internal
message. Its title uses the first kept member. An inline reply suggestion requires an allowed speaker.

The resolver visits the full parent chain. Missing, archived, deleted, cross-space and cyclic
ancestors stop the policy. A shared write without exclusion preferences skips the cold resolve but
still checks the same channel availability through indexed lookups. This refuses broken shared
threads and deleted shared spaces even when the account has no exclusions. D-271 (owner,
2026-11-22) makes this the rule for every account in DM and shared spaces, with its own ack code
(`chat_read_only`) and a reason naming what happened; `perms::read_only` answers it first at
ingest, so neither path gives the exclusion text for an archived or deleted chat. D-155's shared-space
policy still applies to valid chains, and the strict device fixture for malformed lists stays in
force. A nested malformed shared thread with an applicable exclusion keeps its narrower server
speaker policy.

## What batch 1 does not do

- No `identity_cache`; the hot sites (#6-#9) stay on the SQL path.
- No record side: types, relations, remaps, compositions and exclusions' lineage still load empty, so
  D-263/D-265/D-269 answers are not reachable through server data yet.
- No client (Kotlin/TypeScript) switches.
- No signature changes: every resolver call uses the documented signatures.
