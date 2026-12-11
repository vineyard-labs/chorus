# ACCESS-1b — one access module: the stage plan

Owner of the plan: Claude Opus 5.5, 2026-11-28. Branch `t3/access-slice-1b`, created at `18747ff3`
(`t3/merge-wave11`). Specs: `docs/ACCESS.md` §4 (4.1 the module table, 4.2, 4.3, 4.6, 4.7), §6.5,
§7 "Slice 1b"; D-442..D-463. Migration **0040** was reserved for this slice in `NUMBERS.md`; E2a merged first with `0040_key_root`, so since the integration merge (2026-12-08) it is **`0041_channel_root`** (every "0040" below that names the recorded root means 0041).

Slice 1b moves every access check of the server into `crates/chorus-server/src/access/`, reads
first and ingest (`write::judge`) last (§7). It changes no answer: every move keeps the logic of the
function it moves, and `access_differential` (reference vs server) stays green at its default case
count after every stage. A new difference is a bug to fix, never a new drift entry unless ACCESS.md
names it.

## Stages

| Stage | What | Files | Guards that tighten |
| --- | --- | --- | --- |
| **A** (this task) | Skeleton + the **read** side: `access::{subject, chain, rights, item, read, state}`; migration 0040 (`channel.root_channel_id` + `depth`, whole-subtree late fill); `tests/access_callers.rs` for the read callers moved so far; ACCESS-0's two nits | new `access/{mod,subject,chain,rights,item,read,state}.rs`; `ancestry.rs` removed (all of it is `chain`); the read half of `visibility.rs` and the evaluator half of `perms.rs` removed; read callers in `messages.rs`, `search_view.rs`, `receipts.rs`, `app/typing.rs`, `spaces.rs`, `activity.rs`, `polls.rs`, `digests.rs`, `app/sync.rs`, `app/paged.rs`, `identity_load.rs`, `project.rs`; `db.rs` + `migrations/0040_channel_root.sql` (now `0041_channel_root.sql`); `identity_load.rs` (nits) | `access_choke_point`: every "until Slice 1b `access/`" entry of a file stage A empties is removed (the stale check forces it) and the moved generators are allowed only in their `access/` file; a new rule: the read entry points (`op_recipients`, `op_visible_to`, `visible_page`, `visible_digest_in`, `chain_admits`, `channel_visible`, `visible_channel_sql`, `visible_message_sql`, `history_sql`, `can_sql`, `can_space_sql`) are *defined* only in `access/`; `ancestry_invariants`' file names follow the move |
| **B** | `identity::policy(conn, account, channel, now)` (threads `now`), `notify::{may, payload}`, `export::set`, `redact::row`, `scope::refresh` (the one `space:*` `scope_access` writer), `blob::can_read` chat branch, `read::space_sql` for guests (no member list) | `access/{identity,notify,export,redact,scope,blob}.rs`; `identity_load.rs` (policy part), `activity.rs`, `handover.rs`, `post_alerts.rs`, `exports.rs`, `export_job.rs`, `spaces.rs`, `blobs.rs`, `project.rs` (`space_access`), `perms::refresh_guest`, `ingest::grant` | `chat_policy_choke_point` names `access/identity.rs`; `scope_access` write rule allows `access/scope.rs` only; callers matrix grows a row per notify/export/redact/scope surface |
| **C** (last, after ACCESS-core-deps, which has landed) | `write::judge(conn, session, op, mode, now)`: the access parts of `ingest::accept`, `perms::write_decision`, `foreign_space`, `special_denied`, `target_hold`, the write half of `visibility.rs` (`related_write_allowed(_in)`, `channel_accessible`, `message_accessible`, `referenced_message_accessible`, `write_target_visible`, `erased_target_told`), `polls::{vote,close,nudge}_denied` | `access/write.rs`; `ingest.rs`, `perms.rs` (removed), `visibility.rs` (removed), `polls.rs`, `fronts.rs` | `restore::allowed`/`subject_mismatch`/`message_subject` rule allows `access/{write,subject}.rs` only; `perms.rs`/`visibility.rs` leave every allow-list |
| **D** | Benches and load gate against the baseline below; NOTES/PROGRESS | — | — |

### Stage A, the order of moves (one commit each, each compiling with its targeted tests)

1. `access/mod.rs` + `access/chain.rs`: `ancestry.rs` moved whole (`walk`, `chain_admits`,
   `root_channel_sql`, `visible_channel_sql`, `live_channel_sql`, `channel_space(_sql)`,
   `thread_parent_meta`, `thread_parent_id`, `channel_structure`, `descendant_threads_and_messages`,
   `check_new_thread_depth`, `account_chats(_in_space)`), plus the erased/never-seen pair
   (`visibility::message_erased(_sql)`, `message_known_sql`, the structural `message_meta_sql` family
   — §4.1 "erased and never seen told apart"). `ancestry` is gone; callers name `access::chain`.
2. `access/rights.rs`: `perms::{can_sql, can, can_space_sql, can_space, is_member}` and their private
   SQL builders (`override_sql`, `base_sql`, `one_sql`, `root_sql`, `role`).
3. `access/item.rs`: `visibility::{PUBLIC_MESSAGE_SQL, is_public, visible_message_sql,
   message_public_sql, message_own_or_public_sql, message_history_sql, history_sql, history_cutoff(_sql),
   history_of_sql, history_hidden_sql}` and `ancestry::stored_public`.
4. `access/read.rs`: `visibility::{visible_channel_expr_sql, visible_channel_sql, message_visible_sql,
   live_channel_sql, channel_visible, visible_attachment_sql, Chains, op_recipients, op_visible_to,
   visible_page, visible_digest(_in), digest_between, filtered_digest, backfill_for_public_send}` (with
   the `Lookups` passes), `messages::readable(_by)`, `receipts::eligible_space`'s check and
   `app::typing::channel`'s check (both were `channel_visible` already; now one `read::live_channel`).
   `visible_message_sql` became `read::shared_message_sql`, so the callers (activity, polls, receipts,
   spaces) stop naming item-rule generators and leave the item rule's allow-list. `CurrentView`
   (`search_view.rs`, the front-aware `find` with `chat_hidden:` cutoffs and the D-098 kept-chat rule)
   stays where it is until stage B moves it with `access::identity`; it asks `chain`/`rights`/`item`.
5. `access/subject.rs`: `subject::of(op)` (`perms::message_target`; the keys `visible_with` and the
   write rules read). `access/state.rs`: `state::of` = `perms::read_only` and its texts.
6. Migration 0040 + projector placement and late fill + rebuild + registry + tests.
7. `tests/access_callers.rs`; `access_choke_point` tightened (definitions rule).
8. ACCESS-0 nits: §4.3 and the `stored_op_digest` comment list the fields the digest omits and why;
   the "a message's text is not on a bumping op" comment corrected (`ChatsIfParent` does hash a
   message payload); `stored_op_digest(o)` computed once before the per-space loop of `bump_chats`.

Not moved in stage A, by §4.1's table (a later stage moves them): the write half of `visibility.rs`
and `perms.rs` (stage C), `identity_load::chat_policy*`, `perms::kept_answer`/`private_chat` (stage B),
`perms::refresh_guest` (stage B, `scope`), `blobs::can_read` (stage B; §4.1 "1b, 4").

### The recorded root (migration 0040, ACCESS.md §4.6)

- `channel.root_channel_id`, `channel.depth`: a root channel (not `kind = 'thread'`, non-empty
  `space_id`) records `(id, 0)`; a thread records `(R, d + 1)` when its parent message's channel (row
  or D-463 tombstone, `chain::message_channel_sql`) is placed at `(R, d)`, is in the same non-empty
  space, and `d + 1 ≤ 32`; anything else stays `NULL` (fails closed). By induction this equals
  `chain::walk`'s `root_channel_id()`/`depth()` for every chain that reaches a root; a cycle can never
  be placed (placement only flows down from a root).
- Late fill, whole subtree: a `channel.*` create that places a channel, and a `message.send`/`forward`
  some thread waits on (`channel(parent_message_id)` probe, empty for nearly every message), run one
  settle loop over the space's unplaced threads (`channel(space_id, root_channel_id)` index), at most
  33 rounds. A purged parent's channel comes from its purged op row.
- The migration rebuilds `channel` (replayable, like 0039) and fills every thread by the walk
  (`db::migrate` hook, as 0013/0018 do). Chains it cannot place stay `NULL`.
- Stage A **records** the root and proves it equals the walk; readers keep walking (no answer
  changes). Switching `rights::root_sql` to the recorded column is a stage-D option, taken only if a
  bench blames the walk.

### Finding-6 parity (owner/member reply to an unarrived vs a hidden message)

D-446 lists `pre1b_owner_thread_unknown_parent` and `pre1b_reply_or_forward_unknown_parent` as drift
until ACCESS-core-deps lands; it has (merge wave 11). Both close in **stage C** (`write::judge`): an
unarrived target then gets §2.3's hold for an owner or present member, the same answer a hidden
target gets, and the two drift entries are deleted. Not touched in stage A.

## Benchmark baseline (measured before any change, release, `18747ff3`)

Command: `cargo test --release -p chorus-server --test perf <name> -- --ignored --nocapture --exact`,
three runs each; the load run with `CHORUS_LOAD_ACCOUNTS=60 DEVICES=150 OPS=60000 SECONDS=20 RATE=50
REST_TRIALS=2` (`load_full`, release). Log: `F:\DunBuild\revisit-scratch\access-1b-bench-baseline.log`.
The machine was **not quiet** (another worktree's `cargo` and a 4 GB `java` were running), so the
strict micro-bench assertions failed at the margin on the unchanged tree; 1b is gated on **after ≤
baseline + 5 %** measured the same way, not on the absolute budgets alone.

| Bench | Baseline (3 runs) |
| --- | --- |
| `deep_thread_chain_32_budgets` fan-out d32 / d0 (ms/op) | 0.456 / 0.304, 0.394 / 0.271, 0.433 / 0.313 |
| — sync `op_visible_to` (ms/op), REST page (ms), cold digest 5k ops (ms) | 0.079–0.091, 3.49–4.04, 31.3–36.2 |
| `fanout_identity_cache_gap` tiny d32: `Dm` / `DmKept` / `SharedExcludingHere` / quiet / `SharedExcluding` | 0.097–0.118 / 0.043–0.052 / 0.418–0.535 / 0.284–0.350 / 0.413–0.520 (runs 1–2 failed the 0.5 assert at 0.535 and 0.520; run 3 passed) |
| — §13 recipient d32 fan-out, same shapes | 0.106–0.128 / 0.297–0.394 / 0.419–0.501 / 0.273–0.311 / 0.434–0.498; 8 cache hits/op on `SharedExcludingHere` |
| `ingest_and_rebuild_budgets` (1 M ops) | ingest 2 072 ops/s overall, slowest 10k window 1 574 (assert ≥ 2 000 failed); rebuild in place 65.3 s |
| `load_full` 60 acc / 150 dev / 60k ops | seed 39.7 s (message.send 0.504 ms); cold p95 11 262 ms; a p95 524 ms; c p95 35.4 ms; b p95 300 ms; e (reconnect) p95 3 656 ms; total 94 s |

## Status

- [x] Plan, baseline (`3683a0f8`).
- [x] **Integration merged in (2026-12-08):** `60da0ba6` (Wave 11, D7, E2a, sync-busy) merged into this
  branch, not rebased. Migration renamed `0041_channel_root`; every rule integration changed in a function
  stage A moved is ported into `access/` (E2a `Reader`/`receives` in `read`, G0 row shape in `item`/`read`,
  `roster_for` in `redact`, the absent-parent text in `state::Closed`). Report:
  `F:/DunBuild/revisit-scratch/merge-access-1b-report.md`. Stage B starts from the merge commit.
- [x] Stage A steps 1-8: `608a9ecf` chain, `be7e1cf2` rights, `9e03e1ee` item, `592c4ee4` read + subject +
  state (steps 4 and 5 in one commit), `cbf200c7` migration 0040, `a0c377cc` caller matrix + definitions
  scan, `af593412` ACCESS-0 nits.
- [x] Stage A gate at `61985d32`: `✓ verify passed`, exit 0, 1561 s (`--android`, web stage ran: 699 tests).
- [~] Stage A after-benches (`F:\DunBuild\revisit-scratch\access-1b-bench-after.log`, `-after2.log`), machine **not quiet**
  (another worktree's cargo, two Gradle JVMs): ingest 2 148 ops/s (baseline 2 072), load seed 40.6 s (39.7),
  reconnect p95 3 339 ms (3 656), cold p95 9 470 ms (11 262); rebuild 80.9 s (65.3) with the whole delta in
  I/O steps (`clear` 1.6 to 10.8 s, `commit` 35 to 41 s; replay 16.2 to 15.2 s, `(channel roots)` 0.3 ms);
  fan-out d32 means +9 % on a path stage A only renamed, and a second run swung 0.44 to 0.66 ms/op. Not
  certifiable against +5 % on this machine: **re-measure both in a quiet window before stage D**.
  Report: `F:\DunBuild\revisit-scratch\access-1b-a-report.md`.
- [x] **Astra's stage-A review (`F:\DunBuild\revisit-scratch\reviews\access-1b-a-astra.md`, 8 findings) —
  all fixed, 2026-11-29; stage A is complete.** Fixed forward on `bb105805`, test first, one commit each:
  - [x] A-1 `a73b3b16`: the root hook runs in `project::after_insert` for every stored op, so a
    waited-on parent that arrives as a purged tombstone places its subtree
    (`late_parent_tombstone_places_waiting_subtree`).
  - [x] A-3 `2357b82b`: every waiting space is settled (`a_late_parent_places_its_waiter_whatever_space_waits_first`).
  - [x] A-2 `8ed0dc34`: `chain::structure_of` snapshots a channel's `(space, kind, parent)` / a message's
    `channel_id` before projection; a stored row whose links moved refills all roots
    (`a_replayed_structural_replacement_re_places_the_subtree`).
  - [x] A-7 `ae36fe54`: only a channel op that creates the row places it (moves go through A-2); a late
    fill cascades breadth first from what was just placed (`waiting_under`: `message(channel_id)` for
    rows, the new partial index `op_purged_send_channel` in 0040 for purged parents);
    `settle_roots` and `channel_unplaced` are gone; `chain::placement_probes_on_this_thread` pins it
    (`only_structural_ops_place_and_a_fill_advances_from_what_it_places`). The paired idle-machine
    bench with a threaded out-of-order fixture is **not done** (benches wait for stage D).
  - [x] A-8 `7759fc72`: validation refuses `root_channel_id`/`depth` as fields; a rebuild repairs
    seeded wrong values (`the_derived_columns_are_no_payload_field_and_a_rebuild_repairs_a_wrong_one`).
  - [x] A-4 `f4fe075c`: `read::device_message_sql` is the one device read rule; `polls::readable` calls
    it (`access_callers::a_poll_vote_reads_a_message_exactly_as_rest_does`).
  - [x] A-6 `a8d0e94d` + `a8e4544e` + `d414d333`: the definitions scan's search exceptions are one rule
    per name (`message_sql`, `channel_visible`) with a planted `op_visible_to` inside `search_view.rs`;
    `data_locations::named_sources` names files by their path under `src/` (`access/chain.rs`, never a
    bare `chain.rs`; `the_scans_name_a_file_by_its_path_under_src`), and `PARENT_CHANNEL_MODULES`,
    `LIVE_MESSAGE_READERS` and the planted fixtures use those paths. `a8e4544e` also moved the
    `access_choke_point` allow-list entries the redact WIP left on `spaces.rs` to `access/redact.rs` /
    `access/read.rs` (both known-red tests at `028abf27` are green; no scan widened).
  - [x] A-5 `9529cc84`: `tests/access_callers.rs` rows drive the production surfaces and assert what they
    return or send: the page's ids (`messages::page`), a delivered notification's listing
    (`notifier::source_available`), the typing relay through `typing::receive`
    (`app::typing_relay_frames`, `#[doc(hidden)]`), the live fan-out through `sync::fan_out`
    (`app::fan_out_op_ids`, `#[doc(hidden)]`, over a second build of the deterministic world).
    Coverage is keyed to `(file, fn)` call sites of `access::read` (grouped/renamed `use` imports,
    module imports and signatures included; `the_call_site_scan_sees_grouped_imports_and_a_second_caller_in_a_file`);
    each site has a row or a `COVERED_ELSEWHERE` entry naming its test. Red first: the call-site test
    listed 17 unregistered sites on the old rows. `a_caller_that_drops_its_check_fails_its_row` plants
    check-less rows; a manual mutation dropping the relay's recipient check failed the typing row
    (reverted). The paged catch-up (`app/paged.rs::visible`/`handoff`) stays covered by `sync_e2e`
    (named there), not driven by a row.
  Gate: `F:\DunBuild\revisit-scratch\access-1b-a-fix-gate.log`, report `F:\DunBuild\revisit-scratch\access-1b-a-fix-report.md`.
- [x] **Stage B — complete 2026-12-11** (Claude Opus 5.5; tip `3309136f` + docs; report
  `F:\DunBuild\revisit-scratch\access-1b-b-report.md`). Its history: paused 2026-11-28 by the orchestrator at
  `bbd07fb9`; Hydrogen landed blob (`233cd617`) on 2026-12-08 without a report; finished as below.
  Done, each with its targeted tests green (`access_differential` green, no drift added):
  - `a9e68bf2` **identity**: `identity_load.rs` moved whole to `access/identity.rs`; one entry
    `identity::policy(conn, account, channel, now)` (+ `policy_walked(.., walk, now)` for fan-out);
    `perms::{kept_answer → identity::kept(.., now), private_chat → identity::speaker_denial(.., now),
    attribution, with_parts}` moved in; `activity` threads the op's `now` (`Policies` carries it). The
    write side still passes `crate::now_ms()` to `speaker_denial` until stage C threads `now` through
    `write::judge`. `chat_policy_choke_point` allows only `access/identity.rs` and bans
    `identity::{load, resolved, has_exclusions, excluded_on_chain, resolve_policy}` outside it.
  - `4d096564` **scope**: `access/scope.rs` (`grant` = old `ingest::grant`, `revoke`, `refresh` = old
    `perms::refresh_guest`, `ERASE_ACCOUNT_SQL` for the purge registry); `access_choke_point`'s
    `scope_access` write rule allows only `access/scope.rs`.
  - `2c71ed23` **notify**: `access/notify.rs` (`recipients(_with)`, `Policies`, `may(conn, recipient,
    kind, p, now) -> Delivery`, `payload(conn, &mut p, &policy)`); `activity::process_due` asks them.
  - `55d38f75` **export**: `access/export.rs` (`AUTHORED_OPS`, `op_ids`, `op_totals`, `blobs`); also
    fixed `data_locations`' live-message reader list for `notify.rs::source_readable` (missed in
    `2c71ed23`, caught by the lib test).
  Half-done:
  - `bbd07fb9` **wip redact**: `access/redact.rs` holds `spaces::{names_hidden, message_author_cards,
    authors(_reference), author_avatar_visible(_reference), accounts_in_for, card_of, finish_cards,
    public/space_author_source}` and `messages::link_replies`; `read::SPACE_SQL` and
    `read::space_members_visible` serve `spaces::list` (a guest gets the name, never the member
    list). It **compiles**; nothing else was run on it.
  **Stage B starts with** (once the batch merge lands): `cargo test --no-fail-fast -p chorus-server --lib
  --test authors_scale --test privacy_audit --test identity_consumers_profiles --test private_chats
  --test activity --test access_damaged --test access_differential --test ancestry_invariants` on the
  redact WIP (`bbd07fb9`). Its allow-list and `LIVE_MESSAGE_READERS` fixes already landed in stage A
  (`a8e4544e`, `d414d333`), and the stage-A gate covers it; if green, redact is done (fix forward in a
  `refactor(server): access::redact …` commit only if something fails, never amending the wip). Then
  **blob**, and add a caller-matrix row (or `COVERED_ELSEWHERE` entry) for each new `access::read`
  call site the scan reports as later moves land.
  Still to do in stage B, in this order: **blob** (`blobs::can_read`'s chat branch → `access/blob.rs`,
  §4.1 "1b, 4"); **CurrentView** (`search_view.rs`: `channel_visible`/`message` → `read`,
  `audience`/`cutoff` → `item`, `card` → `redact`; `search_view::message_sql` leaves the
  definitions-rule exception); **handover** (`activity::handovers_after_front`'s access parts →
  `notify`, if any); **caller matrix** (`tests/access_callers.rs`: a row per notify, export, redact,
  scope and space surface; `COVERED_ELSEWHERE` shrinks); then ACCESS.md §6.5 table names
  `access/identity.rs` for the identity patterns; one gate to
  `F:\DunBuild\revisit-scratch\access-1b-b-gate.log` (holder `access-1b-b`), no benches; report
  `F:\DunBuild\revisit-scratch\access-1b-b-report.md`.
  **Finished 2026-12-11:**
  - `233cd617` **blob** (Hydrogen): `blobs::{can_read, holds}` moved verbatim to `access/blob.rs`. The
    redact set above plus blob's tests ran on it green (the one parallel-run failure,
    `a_page_of_uploads_in_flight_does_not_reset_the_sweep`, is on the timing list and passed alone);
    no fix-forward was needed.
  - `c2b3b03e` merge-review Low 1 (a stale `search_view.rs` comment).
  - `6b08f474` **CurrentView**: `search_view.rs` is gone. `CurrentView` and `find_message_sql` (was
    `search_view::message_sql`) are in `access::read`; `cutoff`, `audience`, `every_cutoff` (the one
    `chat_hidden:` reader) in `access::item`; `card` in `access::redact`; `kept_chat_rule` in
    `access::identity`. `message_sql`/`channel_visible` joined the definitions rule. `GET
    /search/messages/{id}` goes through `search::message_by_id`.
  - `bff065b6` merge-review Low 2: `ShownSender`'s D-133 question is `access::redact::SenderNames`;
    the rendering stays in `activity.rs`.
  - **handover**: nothing to move (no access question in `handover_waits`/`handovers_after_front`;
    delivery is `notify::may`; `post_alerts::still_deliverable` is the journal rule, slice 4).
  - `3309136f` **caller matrix**: rows for `on_op`/`queue`, `notify::may`, `message_author_cards`,
    `blob::can_read`, `SPACE_ROWS` (`spaces::list` and its roster, `scope::refresh`, `authors`), an
    export test; `COVERED_ELSEWHERE` lost `on_op`, `queue`, `spaces::list` and gained
    `messages::kept_chat_visible`.
  - ACCESS.md §6.5 already named `access/identity.rs`; `chat_hidden:` moved to the item row.
  - Gate `access-1b-b-gate.log`: `✓ verify passed`, exit 0 (`-Changed fe684d4d`, 2271 tests, 0 failed;
    an earlier run was cut off by the session ending, `access-1b-b-gate-interrupted.log`). Native
    Linux (`access-1b-b-linux.log`): ALL LINUX CHECKS PASSED, chorus-server 1083 passed / 0 failed.
  - **Benches, quiet (gate lock held), `access-1b-b-bench.log`:** every number within baseline + 5 %
    and every budget assert passed: fan-out d32/d0 0.403–0.420 / 0.270–0.293 ms/op (baseline
    0.394–0.456 / 0.271–0.313); sync 0.080–0.082 ms/op; REST page mean 3.90 ms (3.75, +4.0 %);
    identity-cache gap shapes all at or under baseline ranges, 8 cache hits/op kept; ingest 2 465 ops/s,
    slowest window 2 052 (2 072 / 1 574, the ≥ 2 000 assert now passes); rebuild 42.4 s (65.3);
    load seed 31.7 s (39.7), cold p95 9 894 ms (11 262), a 530 ms (524, +1.1 %), b 307 ms (300,
    +2.3 %), c 30 ms (35.4), e 3 228 ms (3 656), total 82 s (94). This also is the quiet re-measure
    stage A asked for (its rebuild 80.9 s was the noisy machine).
- [ ] Stage C (`write::judge`, finding-6 parity) after stage B.
