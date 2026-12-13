# Chorus — progress & handoff board

This file is the baton. Two agents (Claude Opus 5.5 and GPT-6-sol) take turns on this repo, and
either may run out of usage mid-task. **Read [AGENTS.md](AGENTS.md) first**, then
[docs/NOTES.md](docs/NOTES.md) (environment and traps) before building anything.

Rules (short form):

1. Before starting a task, set **Now** to that task (id, who, when, next concrete step).
2. After each atomic accomplishment: tick it on the board, add a line to the log, commit.
3. If you stop mid-task, leave **Now** pointing at it with enough notes that a cold agent can finish it.
4. Only one task is "in progress" at a time unless the notes say why.

`scripts/board.py` rewrites only the four bullets under *Now* and appends to the end of the log;
keep standing instructions in the sections below them, not on those lines.

History: this file and `docs/NOTES.md` were compacted on 2026-11-05. The full log (2026-09-23 →
2026-11-04), the old notes and the finished batch handoffs are in git:
`git show a9c3c2e:PROGRESS.md`, `git show a9c3c2e:docs/NOTES.md`, `git show a9c3c2e:docs/handoff/<file>`.

---

## Now

- **In progress:** deploy 5 is live on ns2 (integration dbc1689c = duals on web and Android + Android 0.1.2945, 2026-12-13). Orchestration is paused by the owner. I3f (access through lineage) server half is built on `t3/identity-i3f` (f1bdb973, from deploy 4), gated, not reviewed or merged.
- **Owner:** the orchestrator (claude-opus-5.5), 2026-12-13 — paused
- **Next concrete step:** when the owner resumes: I3f reviews (two families), merge it with integration, then its client half; then the identity step 2 plan (D-533..D-535: custom relationship types, the type editor, effects for every type). Orchestrator state: F:/DunBuild/revisit-scratch/STATE.md and ORCHESTRATOR-HANDOFF.md.
- **Notes:** Wave 8 built 2026-11-14/15: D-137, D-138 (D-159), D-133 (D-160), D-132 (D-162), custom emoji and the tablet panes on Android. Known follow-ups: a REST page from before a join is slow with history denied (a floor in messages::list would fix it); opaque member ids still reach other accounts with member names off (D-160); Android draws animated custom emoji as their first frame; chorus_core::emoji::valid_name is exported via chorus-core::api to web wasm and Android FFI. Before a gate or deploy from the main checkout: dot-source F:/DunBuild/chorus-env.ps1 first. Plan: docs/archive/handoff/ui21-plan.md. Current orchestrator state, every lane and the merge plan live in F:/DunBuild/revisit-scratch/STATE.md (read with ORCHESTRATOR-README.md; ORCHESTRATOR-HANDOFF.md is the log).
- **D7 notes:** D-496 is retired by D-516. D7 is the simplified model (D-515..D-517): self-contained snapshots with hard-linked attachments, one lock, an auto-adopted marker; first-deploy checks, the ns2 audit and the rehearsals are in F:/DunBuild/revisit-scratch/ (d7-simple-report.md, ns2-audit-20261207.txt, deploy2-rehearsal-report.md, deploy2-android-check-report.md). Preserve `.d7-round7-split/`.
- **E2a notes:** migration 0040_key_root (reserved as 0041; renamed to 0040 when E2a merged before ACCESS-1b, which now takes 0041; a database an E2a-branch build migrated is refused, NOTES). Digest option B (RULE_VERSION stays 3; gated hello 97 ms at 50k ops, 396 ms at 200k). D-503 recorded (standing gate). Merge report: F:/DunBuild/revisit-scratch/merge-e2a-report.md.
- **E1 notes:** Round 9 reader/refill, payload preflight and copied attachment bindings verified with targeted Rust, Web and Android checks. Evidence is in F:/DunBuild/revisit-scratch/e1-r9-sol-report.md. E1 remains open pending independent review and the shared gate. Round 9 was approved by Astra for the shared gate (2026-12-03); lane E's gate --android -Perf passed at 83cfa301.


> Compacted historical summaries and 2026-11..12-12 log entries live in [docs/archive/PROGRESS-2026-11-to-12.md](docs/archive/PROGRESS-2026-11-to-12.md).
> Cold-start docs: [docs/DECISIONS_INDEX.md](docs/DECISIONS_INDEX.md) ([full ledger](docs/DECISIONS.md)), [docs/REPO_MAP.md](docs/REPO_MAP.md), [docs/OPEN_QUESTIONS.md](docs/OPEN_QUESTIONS.md).

### State (checked 2026-12-13)

- **Live** on `ns2-up-net-nz` (`https://chorus.vayne.garden`): deploy 5 (`dbc1689c`, schema 43, duals on web & Android, Android **0.1.2945**, deployed 2026-12-13). Do not push or deploy without explicit owner request.
- **Checkouts:** main checkout; active unmerged revisit branch `t3/identity-i3f` (`f1bdb973`). Worktree/disk details live in [docs/NOTES.md § Disks](docs/NOTES.md#disks-owners-pc).

### Owner's standing instructions

- Ship in slices: commit → full gate (`verify.py --android`) → `pwsh scripts/deploy-linux.ps1
  [-Android] [-NoBuild]` → log line with the Android version. Phones update on next app start.
- No release (`v*` tag) until the owner says so. Spec changes that alter user-visible behaviour
  go through `docs/OPEN_QUESTIONS.md` (none open; Q21–Q23 are D-161).
- Production checks use the test account `claudetest` (its device is the owner's Chrome
  profile), never the owner's account. Mutations go to the emulator or an isolated demo server
  (`docs/OPS.md` §8 "Demo data"; `F:/DunBuild/ui8-demo` is a seeded two-account demo on 5283).
- Parked by the owner: **D-096 step 3, tighten ntfy** (Settings → Notifications "how this phone
  gets them", ntfy vs Google choice, ntfy.sh/login/refused endpoints, guide for Google-free
  friends); PluralSpec implementation M14.5–M14.9; Chorus Home M13.5.

### Branches holding unmerged work (kept for reference; everything else is merged or superseded)

| Branch | What |
| --- | --- |
| `wip/privacy-audit` | the audit test, now on main (SEC1); can be deleted |
| `wip/push-transport-choice` | Android "Notifications arrive by" choice (unfinished; its D-098 number is taken — renumber) |
| `wip/ui7-slice3` | UI7 slice 3 Journal composer, partial |
| `wip/ui7-slice1` | UI7 slice 1 chat feel, mostly redone in UI8 slice 6 |
| `integrate/local-search-on-redesign` + `stash@{0}` | local-search WIP (D-078), deferred by the owner |
| `feat/links`, `t3/journal-singlet-search-privacy` | Sol's uncommitted UI11a/UI11c work as `wip:` commits, superseded by main |

---

## Board

- [x] DOC-REVISIT Owner decision worksheet: docs/DECISIONS_REVISIT.md (2026-11-12). Linked from OPEN_QUESTIONS; UI21 Now handoff preserved.
- [~] REVISIT Rearchitecture from the worksheet (owner, 2026-11-14; told to build 2026-11-15, D-163). Plan `docs/handoff/revisit-plan.md`, four tracks in the owner's order; automation (R07) parked. Branch `t3/decisions-revisit-rearchitecture` (worktree `C:/Users/pcuser/.t3/worktrees/Chorus/t3-3804a7ea-b3108edbfb0de0fa`; build env `F:/DunBuild/chorus-env-revisit.ps1`). Each phase writes its D-entries first; deploys and anything touching live data wait for the owner. Rows below.

### REVISIT — track G groundwork (R12, D-164 to D-167)

- [x] G1 `/metrics` and a many-devices load mode in the chaos harness; a baseline run recorded in NOTES (plan §2).
- [x] G2 `Db` handle: one writer plus a pool of read-only WAL connections; `app.rs` split into sync, HTTP and jobs modules.
- [~] G3 Incremental digests per (scope, account), fan-out indexed by scope, bounded socket queue with paged catch-up, streamed blob downloads, concurrent pushes with a timeout; G1's numbers recorded again.
- [~] G4 Offsite encrypted backups with a monthly restore check (D-165); per-account file quotas, disk alarm, `LimitNOFILE`, account suspension (D-167).
- [ ] G5 Cold archive for superseded read marks and prefs (D-166): `scope.compact`, `archive/ops-<year>.db`, rebuild equality.
- [ ] G6 Cold blob tier in S3-compatible storage (R2) for large and old files, served by signed redirects (D-168). After track E (E6): every blob is device-sealed by then.

### REVISIT — track E encryption (R10)

- [x] E0 `docs/ENCRYPTION.md`: threat model, field table, key tree, the honest claim; D-170 to D-179. Its §0 lists sixteen places where plan §3 was wrong against the code; §13 lists eighteen open points with the default built for, all for the owner to confirm.
- [~] E0b `docs/ENCRYPTION.md` revised for its 2026-11-15 review (`docs/handoff/encryption-review-triage.md`): forged structure driving key grants, unverifiable key changes, uncertified recovery keys, grindable comparison codes, old files and freed pages left plain by the seal, spaces held plain; the revision reviewed again. Before E1. **Narrowed 2026-11-16 to stage 1 (roots, devices, recovery with the code, account-private data), which is what E2 and E3 need; the later stages are E0c to E0e.**
- [ ] E0c Stage 2 of the design (audiences and whose word counts in an account: §4.3, §4.5 to §4.7, §4.11's account half, §5.3, §5.4) rewritten on the direction in `docs/handoff/encryption-review-triage.md` and passed by two independent reviewers. Before E4.
- [~] E0d Stage 3 of the design (the space key chain: §4.4, §4.11's space half, §5.5) rewritten on that direction and passed by two independent reviewers. Before E5. *Draft written 2026-11-29 by claude-opus-5.5 (all rules in ENCRYPTION §4.4; D-470 to D-478; §13 points 26 to 31; Q55 to Q57). Revision 2, 2026-11-30, answers a provisional review (e0d-kimi.md: 1 high, 3 medium, 1 low; D-470 to D-474 revised, §13 point 32, Q59; triage "Stage 3 revision 2"). Revision 3, 2026-12-01 (Hydrogen), answers `e0d-hydrogen.md` (1 blocker, 6 high, 4 medium, 1 low; D-470 to D-478 and D-327 amended in place, collided D-260 renumbered to D-486; triage "Stage 3 revision 3"), reviewed by Opus (`e0d-r3-opus.md`: 1 blocker, 2 high, 3 medium, 4 low, nits; not signed off). Revision 4, 2026-12-04 (claude-opus-5.5), answers it with the owner's answers D-490 (sign-out marks), D-491 (DMs) and D-492 (member roles), and revises D-470, D-472, D-473, D-474 and D-477 (triage "E0d r3 Opus review"); ready for re-review. Report: `F:\DunBuild\revisit-scratch\e0d-stage3-report.md`, r4: `F:\DunBuild\revisit-scratch\e0d-r4-report.md`; departures from the direction: triage file, "Stage 3 draft (E0d)". Stage 2 (E0c) text brought in at bc85e1a0 as signed off at f57633e3.* **Revision 5 was reviewed by Opus without sign-off. Revision 6 (GPT-6.2-astra, 2026-12-04) addresses that review, including E5 carry amendment D-493. Awaiting two independent reviews before E5. See triage “E0d r5 Opus review” and F:/DunBuild/revisit-scratch/e0d-r6-report.md.** **Revision 6 was reviewed by Opus without sign-off (`e0d-r6-opus.md`: 3 High, 3 Medium, 3 Low). Revision 7 (Claude Opus 5.5, 2026-12-05) answers it with D-494 (only positive evidence makes a key change due). Awaiting two independent reviews before E5. See triage “E0d r6 Opus review” and F:/DunBuild/revisit-scratch/e0d-r7-report.md.** **R7 reviewed without sign-off at 814f974e. Revision 8 (GPT-6.2-astra) addresses H1–H4 and M1–M2 in the r7 Astra review. Opus withheld r8 sign-off at efee36a6. Revision 9 records D-495/D-497 and addresses the r8 findings. Two independent reviews of r9 remain before E5.**
- [ ] E0e Stage 4 of the design (sealing in place, friends, tokens: §9.3 to §9.5, §5.8, §6.9) re-reviewed by two independent reviewers. Before E6.
- [~] E1 Core: envelope, key derivation, wrap and unwrap; test vectors through Rust, wasm, UniFFI and WebCrypto.
  - Lane B (`t3/revisit-lane-e`): **open, E1d fixed through review round 3 and in fix round 4.** The page opens whole sealed ops: core's keyless pair (`seal_op_open_plan`, `seal_op_open_finish`) names each slot's envelope, rule, field and AD, WebCrypto fills them and `open_finish` puts the values back (`web/src/lib/seal/op.ts`); every `seal_op_open` vector runs on the web, with no pending list, and the Android runner dispatches the refill too. Round 4's findings (writer/file-key agreement, wire text at the split reader and the worker, default-feature fixtures, linear mismatch diagnostics) are in; the round-4 gate is the evidence. See `fixtures/crypto/README.md`.
- [ ] E2 Root key, device wraps, Link a device, recovery phrase, the version gate.
- [x] E2a Server contract, schema and the version gate (no UI): migration 0040 (key tables, device seal key, account sealed_at/needs), core `CAP_SEAL1`/`gates_met`/`hello.caps`/`keys::alg` (D-504), the four key kinds and their plain-field checks (`keys.rs`), seal-key/invite/redeem routes, the `seal1` gate on pushes, welcome and reads (D-487, D-503). Brief F:/DunBuild/revisit-scratch/reviews/briefs/e2a.txt; report F:/DunBuild/revisit-scratch/e2a-report.md.
- [ ] E3 Account-private data sealed for new writes; device-side exports.
- [ ] E4 Views on devices (SYNC §4.3) plus audience keys; notifications rendered on the device.
- [ ] E5 Space keys: DMs and shared spaces, epochs on removal, files.
- [ ] E6 Seal in place; FTS removed; old plain backups deleted by the owner after a sealed backup is verified.
- [ ] E7 Trusted-friend recovery.
- [ ] E8 Tokens with content access and the helper.

### REVISIT — track I identity (R01–R06, R08, R09)

- [x] I0 `docs/IDENTITY.md`: the resolver contract and record shapes; D-entries.
- [x] I0b The I0 draft (branch `t3/identity-model-design-i0`) revised for its 2026-11-15 review (`docs/handoff/identity-review-triage.md`, 29 findings, 13 rated blocking and 9 of those confirmed), the revision reviewed again in parts, then merged and its D-entries recorded. Before I0 is ticked.
- [ ] I1 Resolver skeleton with containment; per-subsystem effect switches; a subsystem's profile lists its parts' posts; status line beside names.
- [ ] I2 Version gate and the held list.
- [ ] I3 Remap: lineage in core, preview, export prompt, maintainer, reverse, tallies.
- [x] D1a Relations v2 and Dual groups (I-S1, D-523, D-532) — round 2 review fixes
- [x] D1b Duals on web (I-S1, D-522, D-523; IDENTITY §5.4.1).
- [x] D1c Duals on Android (I-S1, D-522, D-523; IDENTITY §5.4.1), the same words and rules as D1b round 2.
- [x] NR531 Pending reveals and upload recovery (D-531).
- [x] I3c Android remap sheet (I-S1, D-520, IDENTITY §4.11).
- [~] I3f Access through lineage (IDENTITY §4, Q73/D-523): server half done on `t3/identity-i3f` (f1bdb973; chat access, presence, speakers, reference evaluator and every server consumer through one lineage choke point; D-443 scans) — reviews, merge, then the client half (web + Android chat lists, speaker pickers, "no longer present" notice).
- [ ] I-S2 Identity step 2 (D-533..D-535): custom relationship types as the one abstraction for parts; effects act for every type; type editor (Basic: name-only types; Advanced: effects with a plain-sentence preview); an effect change previews affected rows and who gains or loses access, then applies to all. Plan first (Neon), two-family review, then slices.
- [~] I-S1 Identity step 1 (D-520, D-521, D-522; `docs/IDENTITY.md` §13.1; owner priority 2026-12-11: the system plans a remap soon): record remaps and duals accurately, web and Android together. Slices C1 (shared subsystem groups), I3a (remap records, migration 0042), I3p (preview and readers), I3b/I3c (remap sheet web/Android), I3d/I3e (lineage in history and lists web/Android), I3f (access through lineage), D1a (relations v2 + Dual template, migration 0043), D1b/D1c (duals web/Android). I3u (out-of-date devices: the level gate's exceptions and the upgrade recovery). Briefs: `F:/DunBuild/revisit-scratch/reviews/briefs/identity-*.txt`; plan `F:/DunBuild/revisit-scratch/identity-step1-plan.md`. Owner questions Q68-Q73 (defaults stand meanwhile).
- [ ] I4 Relations with effects, wired into the server.
- [ ] I5 Blends.
- [ ] I6 Multi-layer presence, locks, per-layer following, held offline switches, the widget.
- [ ] I7 View conditions.
- [ ] I-D3a Refusal parity (left by D3 for ACCESS.md, docs/NOTES.md "What D3 leaves for ACCESS.md"): a message hidden from the author and an unknown id still get different refusals (`forbidden` "you don't have the view permission…" vs an `unknown_parent` hold; a repeat send on a hidden id vs a fresh one). Needs ACCESS.md's one "may see" function on the stored channel.
- [ ] I-D3b `perms::target_erased` is not scoped (left by D3 for ACCESS.md): anyone naming a purged message id, from any space, learns "erased" instead of "no such message". Before the purge `foreign_space` already said "in another space", so nothing new leaks; a scope filter is not a one-liner (a vote's scope is `account:`, the poll's send `space:`).
- [ ] I-D3c Held dependents across batches (r9 Opus 2, predates D3 r9): a reaction, a pin or a new thread on the device's own slow-mode-held (or upload-held) message is refused for good (`forbidden`, *Sync issues*) instead of waiting; only `message.edit` and poll vote/close/nudge answer `unknown_parent`. Also the owner's reply in a thread on a held parent is told "The message this thread belongs to was deleted". Fix: one `perms::missing_target` (erased → refuse; space member → `later("unknown_parent")`; else "no such message") for the edit, reaction, pin and thread-parent branches, and `read_only` answering `unknown_parent` for a missing parent that is not `target_erased`. Do before ACCESS.md.
- [ ] I-D3d Fan-out identity_cache gap (SPEC §9, docs/NOTES.md "Notification fan-out: the identity_cache gap"): a recipient that is not answered by the shared-space shortcut pays one cold load + resolve, and on §13's world that is **3.7–3.8 ms** (`tests/identity_cost.rs`, release: load 2.1–2.2 ms of it), against SPEC §9's 0.5 ms for the whole op. The worst case is that cost × the number of such recipients of one message: a DM is about 3.8 ms/op (≈7.5× the budget), 9 such recipients about 34 ms/op (≈70×). The bench's 1.4–1.7 ms/op (`tests/perf.rs::fanout_identity_cache_gap`, strict, ignored) is the bench's tiny accounts, not a real one. Who pays: at the merge (`d3b8aec3`) every DM recipient, and every recipient of an account with **any** `chat_exclude:` row (one row on any channel of any space, even a cleared one) in every shared space it is in, **whether or not it was notified**. Since review finding 4 (a, b) on the merged tree: every DM recipient, and outside a DM only a recipient that is notified **and** has an exclusion row on this message's own chain (bench: off-chain exclusions 1.54–1.77 → 0.39–0.42 ms/op at depth 32, quiet recipients 1.30–1.85 → 0.26–0.32; on-chain 1.62–1.67, unchanged). The larger DM shortcut (finding 4c) is not done. **Any deploy containing D3 waits** until it meets 0.5 ms/op or the owner accepts the numbers. Closes with `identity_cache` (IDENTITY.md §3.3) or the ACCESS.md tables.
- [ ] I-D3e The five remaining copies of chain visibility, to merge in ACCESS.md slice 1: SQL `ancestry::visible_channel_sql` (digest pages, REST, the delivery recheck), Rust `ancestry::chain_admits` (sync per op and fan-out), `visibility::channel_accessible` / `message_accessible` (related writes), `search_view::CurrentView::channel_visible`, and (since the D3 merge) `search_view::CurrentView::kept_chat_visible` — integration's D-098 kept-chat check for REST reads (`messages`, `receipts`), now one `ancestry::walk` with the root's list judged by the shared `kept_chat_rule`. `tests/fanout_agreement.rs` pins the first two against each other; `ancestry_invariants::rest_reads_reach_every_thread_depth_up_to_the_cap` pins the fifth to D-442's cap.
- [ ] I-D3f Core has no thread depth cap (D3 r10 review finding 6; pre-existing, devices only): `chorus_core::identity::access::chat_at` recurses once per thread level with no cap, and `exclusions`' loop has none either, so on wasm / UniFFI (`access::chat`, `may_speak`) a chain deeper than D-442's 32 levels already in a local store renders open with the composer offered, then the server refuses the write (`chat_read_only`, "This thread's chat can't be found"); a chain thousands deep can exhaust wasm's stack. No privacy effect (the server never syncs past 32: `chain_admits` needs `Root`); unreachable on the server, which gates on `ancestry::walk` first. Fix: `MAX_THREAD_DEPTH` in core (the server re-exports it), `chat_at` counts levels and answers `Answer::unknown(Reason::Default { rule: "too_deep" })` past 32, bound `exclusions`, a conformance fixture at 32 and 33; then `identity_load::resolved` can be bare core.
- [ ] I-D3g Leftover D3 nits (rounds 8–10 reviews, none blocking): (1) `ancestry::log_too_deep`'s doc says one very deep chain is "one line whichever thread under it is asked about"; it is one line per channel where the cap is hit. (2) `ClientStore::parent_state` (`chorus-core/src/sync.rs`) scans the whole store on every `unknown_parent` ack. (3) The first paragraph above `perms::target_erased` still describes the old "any op on the id in the log" check. (4) `dismissed_parents` (`chorus-core` replica/sync) is never trimmed. (5) Rust and SQL still differ on the `''` space id. (6) Review r10 finding 5: the ancestry guard's loop rule can be bypassed by name (an aliasing `use`, a one-line wrapper, `iter::successors` / `from_fn`, `repeat(()).take(n)`); no such site exists. Fix: allow each `ONE_HOP_READERS` name in its one file only (`thread_parent_meta` activity.rs, `thread_parent_id` project.rs, `channel_structure` perms.rs, `ACCOUNT_CHATS` identity_load.rs), treat `successors`/`from_fn` as loops, fixtures for shapes 1 and 3. (7) Review r10 nits: `fanout_agreement`'s shortcut count still counts non-`Root` walks and missing spaces as shortcut answers; no world has a space kind other than shared/dm/internal (core `SpaceKind::Other`); `identity_load::policy` could answer `CLOSED` for an unreadable space or an archived/deleted hop before the kind test, for every kind (saves a cold resolve when the delivery worker checks a DM the account left); the fan-out checks never see a ringing recipient through a thread under a kept chat (a reply by `others[0]` there would cover it).

### REVISIT — access model (`docs/ACCESS.md`, D-445..D-454)

- [ ] ACCESS-0 Slice 0 (track I, closes I-D3d; gates any deploy containing D3; reserves migration `0039`+ in `NUMBERS.md`): `identity_cache` (`config_seq`, `config_op_id`, `presence_seq`, `presence_op_id`, `version`, `config`) + fresh random 128-bit `server_meta.generation` (rotated on rebuild, purge, restore, migration), rollback-safe LRU keyed on `(generation, account_id, config_seq, config_op_id, presence_seq, presence_op_id)` allowing fills in `SAVEPOINT accept_op` & `Db::read()` (`no_cache_fill` guard for synthetic test dry runs only; `Db::read()` never writes DB `config`), `[valid_from, valid_until)` bounded by both presence boundaries (`FRONT_LATER` incl. `'front.unretract'` / `front_interval`; historical configured calls bypass cache) and config timed boundaries, `space.(chats_seq, chats_op_id)` read in `SPACE_FOR_POLICY` (bumped on `channel.*`/late-parent; reset on rebuild), `identity_cache` in `project::DERIVED` + `data_locations` (`backup::verify_rebuild` skips `identity_cache` and `space.(chats_seq, chats_op_id)`), `state.*` & `chat_exclude:`/`chat.hide_private`/`identity.*`/`member_subsystem:` bump `config_seq` (classified in `identity_load.rs`, called by `project.rs`), 4c DM shortcut (strict `"dm"`, all `member` rows incl. archived/deleted, JSON `"null"` malformed, `excluded_on_chain`) + exactness worlds, `identity_cache_equals_cold_resolve_after_every_op` (incl. `at1 < front_time < at2` in both orders for configured & legacy + hits inside `ingest::accept`), `perf.rs fanout_identity_cache_gap` extended with a §13-sized recipient covering on- and off-chain exclusions plus `Dm` and `DmKept` (`member_ids = [mem1]`) and asserting hits inside `ingest::accept`.
- [ ] ACCESS-1a Slice 1a: `chorus_core::access::reference` (`World::from_log`, nine gates, `effects`), `tests/access_differential.rs` through D3's public entry points (synthetic clock before wall clock; full read matrix every 3rd step, A.4 rotated every 4 steps; A.5 subset check universally + ring-all/test wants equality), `tests/access_damaged.rs`, `fixtures/access/`, `known_drift.json` (leaks fixed at once), `tests/access_choke_point.rs` extending `ancestry_invariants` + `chat_policy_choke_point`. First commit measures step cost and sets `ACCESS_CASES` (≥ 12 / 100).
- [ ] ACCESS-core-deps Pre-1b blocker (closes I-D3c client half; MUST land before slice 1b's ingest commit): core `ClientStore::parent_state` (`crates/chorus-core/src/sync.rs`) evaluates the `Rejected > Pending > Unknown > Confirmed` lattice across `deps(op)` (non-creating `op.entity()` and `op::message_subject`, `parent_message_id`, `reply_to`, `forward_of_id`, `channel_id`, excluding `creating.id == op.id`); `ClientEngine::pump` / `ClientStore::pending` closes `in_flight ∪ held` transitively (cycle-safe via visited set) over local unconfirmed non-rejected creating ops (`Action::Create | Action::Append`, `creating.id != op.id`); server `app/sync.rs` same-batch `held` loop propagates creating dependents' `entity_id` into `held` before `continue;` (both offline batch & >30 s still-held retry covered). Client-against-server cases: `reg_id3c_reply_to_own_uploading_message`, `reg_id3c_thread_and_reply_on_slow_mode_message`, `reg_id3c_transitive_hold_3op`, and `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown`.
- [~] ACCESS-1b Slice 1b: `crates/chorus-server/src/access/` (read paths first, ingest `write::judge` last — after `ACCESS-core-deps`; threads `now` through `identity::policy`), `channel.root_channel_id` + `depth` migration with whole-subtree late fill (including late thread `channel.create` and purged parent `channel_id` from op row per D-463), `tests/access_callers.rs` matrix, strict release micro-benches and load gate (`1b ≤ 1a baseline + 5%`).
- [ ] ACCESS-1c Slice 1c: D-453 (Q48/Q51 hide-own on losing view, export keeps own, `access_notice` log and `access` frame, one commit) and D-454 (Q49/Q54) (Q49 guest `let_in_at`, channel account-override `history` scoped to guest floor, earliest applicable floor when guest joins without `history`, one commit).
- [ ] ACCESS-2 Conditional §5 tables (`thread_meta`/`thread_ancestor`, then root-channel `channel_access`; `access_chat` fallback behind `identity_cache`), built only when an `access::*` timer blames access for a failing gate or >5% load regression.
- [ ] ACCESS-core-cap Pre-slice 3 blocker (closes I-D3f): `MAX_THREAD_DEPTH` (32) in core `chorus_core::identity::access::chat_at` and `exclusions`, conformance fixtures at 32 and 33, before slice 3 exports to clients.
- [ ] ACCESS-3 Slice 3: scoped client exports (`access::can_channel`, `access::can_message`) through wasm/UniFFI, client fixtures, scan over `web/src` and `android/app/src`, replica adapter tests.
- [ ] ACCESS-4 Slice 4: journal objects (`posts.rs`, `profiles.rs`, `feeds.rs`, `api_journal.rs`, `follows.rs`, `notifier.rs`, remaining blob paths) into `access::journal`.

- [x] W11-FENCE Serialize socket push authorization with hello publication.
- [x] W11-SNAPSHOT Tie the web fast-start snapshot to the save that produced it.
- [x] W11-ROLE Use the core projection for the reference world's role assignments.
- [~] W11-RESTORE-AUTH Authenticate server-authored restore records with an older-backup compatibility path (D-488). The [Phase 1 format](docs/RESTORE_AUTH.md) uses ML-DSA-65 (D-489). Reader and relay work comes next.

### REVISIT — track F federation (R11)

- [ ] F0 `docs/FEDERATION.md`, a two-server demo harness, D-entries.
- [ ] F1 Portable identity and account moves.
- [ ] F2 Peering: operator list, per-account allowlist, signed server-to-server requests.
- [ ] F3 Remote follows.
- [ ] F4 Remote DMs and shared spaces.
- [ ] F5 Re-homing a space.

Legend: `[x]` done · `[~]` in progress · `[ ]` to do · `[-]` dropped (say why in log)

Done and collapsed (details in git history): S1–S12 spec; A1 audit; M0.1–M0.5; M1.1–M1.10;
M2.1–M2.6, M2.8; M3.1–M3.5; M4.1–M4.2; M5.1–M5.7, M5.9–M5.13; M6.1–M6.3; M7.2d, M7.4, M7.5;
M8.3; M9.1–M9.4; M10.1–M10.3; M11.1; M12.1; M13.1–M13.4, M13.6; M14.1–M14.3, M14.11; L6; UI1,
UI4, UI5, UI8, UI9, UI10, UI11a–c, UI12a–d, UI13.

### Security

- [x] SEC1 Cross-account writes and reads found by the privacy audit and Gemini's review (`docs/handoff/gemini-review-triage.md`).

### CI

- [x] CI1 GitHub CI green again (owner, 2026-11-07). The web job failed on a timezone-dependent Insights test since 2026-10-30 (fixed). The e2e job fails since D-093 (2026-10-31): enrol is fixed, but the suite still walks the September screens (Add member on Home, `form.add`, `button.member`, "Change who's here"); 9 tests fail at their first member step and 20 behind them haven't run. Rewrite each spec's walkthrough against the current UI (UI8–UI17), run locally with `CHORUS_E2E_CHANNEL=chrome CARGO_TARGET_DIR='F:\DunBuild\chorus-target' bash scripts/e2e-web.sh --no-build` (36 min when everything times out; pass `-- e2e/<spec>.ts` for one).

### UI — Owner's Figma redesign

- [x] UI24 Journal on web feels like Android's (owner, 2026-11-13): one composer model as a quick box, a full composer (F6.2) and a reply box; drafts kept; keys; feed feel (pencil button, new-posts pill, right rail F6.13). Plan: `docs/handoff/journal-feel.md`.
- [x] UI23 Hold to act as several members (owner, 2026-11-09, D-142): hold a heart, a message reaction or a poll option for a drawer/sheet of our members (Everyone · Fronting · Nobody, Save) on Android and web; each member's part is its own ordinary op. Branch `t3/multi-member-action-drawer`; web checked on an isolated demo, Android compiled and unit-tested but not seen on a device.
- [x] UI22 Lock Members list banner backgrounds to two-thirds of each row panel, anchored bottom-right (owner, 2026-11-08), on web and Android.
- [~] UI21 Figma parity pass, Android then web (owner, 2026-11-08): every current Flows frame (F0–F11) checked against both apps; missing features and looks built; screens without a frame get the same styling; trim explanatory text, cut taps. Reference images: `F:/DunBuild/figma-cache` (no Figma connector needed). Audits in `docs/handoff/ui21-*.md`.
- [~] UI20 Friends as the Figma F7 screens (owner, 2026-11-07, D-128): Friends list with Around right now (F7.1), a friend's page for a system or a person (F7.2, F7.3, F7.5), a person's Following / Followers / Requests (F7.4), Requests with an accept drawer (F7.7), Sharing with buckets (F7.8), sharing with one friend (F7.9, new `GET /follows/{id}/view`), a bucket's page (F7.10), notifications from one friend (F7.12). Android, server and web deployed 2026-11-08 (b212f83, web `index-DK_ZDRUV.js`, Android 0.1.808); checked on the emulator and in Chrome (1360 and 400 px) against an isolated demo (`F:/DunBuild/ui20-demo`, server 5299, vite 5300, `shot.cjs`). Left: a look on the owner's phone (inspect only); Q24 (hidden-member count); F7.6/F7.13/F7.14 not built (D-128).
- [x] UI19 Notifications screen and Journal replies (owner, 2026-11-07, D-127): the Figma F11 Notifications inbox (web + Android, a bottom-bar tab with a badge; Needs you / Today / Earlier; chips; hold for options; read as another member; web side panel); Journal › Friends shows replies to our posts and what friends' replies answer; own posts count friends' replies and hearts; one action row everywhere with unavailable actions disabled; quoting another account's post, the quote readable only by who can read both. Server + Android deployed 2026-11-07 (8222e4f, Android 0.1.795); checked on the emulator against an isolated demo (`F:/DunBuild/ui19-demo`, port 5297). Web deployed too (0d436de), checked at 1360 and 400 px against the demo. Left: a look on the owner's phone (inspect only).
- [~] UI18 Member handles and private full names (owner, 2026-11-07, D-126): default `@member.subsystem.system` from core, claimable handles unique with account handles, shown in profiles, Journal and chat (web + Android); full names private unless shared, display names follow the profile. Merged (4268dee) and deployed (Android 0.1.791). Checked on web against an isolated demo copy (`F:/DunBuild/handles-demo`). Left: an Android emulator look (member editor Handles section, profile line, Journal rows); Android shared-chat mentions of another account's members by handle (web has them).
- [x] UI17 Owner's fix-and-polish batch (2026-11-07): Android chat icon differs between the list and the chat header; web sidebar squished on wide screens; web chat repaints and icons flashing; web swipe-to-reply cancelling on a hard/long swipe (iOS); Android form controls too large (compact); web Journal width jumping between sections; more transitions on web and Android.
- [~] UI16 Android drawers and forms (owner, 2026-11-07, D-124; deployed cd87097, Android 0.1.751): every dialog, dropdown and date/time picker is a drawer (`ui/Drawers.kt`; layered when opened from a drawer); forms and displays in the Figma style (filled fields, grouped cards, value rows, notes, wide buttons); singlets see no system words. Checked on the emulator (demo): front menu, switch sheet → date/time drawer (layered), chat row menu, delete question, message actions, message edit, new channel → space choice (layered). Left: a singlet account on a device (DM picker straight to friends); a pass over the remaining older sheets with their own headers (Switcher, Journal authors, PK import, subsystem sheet, chat attach/forward/reader sheets) to use `Drawer`.
- [~] UI15 Fronting as the Figma F3 screens (owner, 2026-11-06, D-122; deployed 9911350, Android 0.1.744): Fronting, switch sheet, member sheet + state, Fronts, Layers & display, Front history with lanes/sentences/reviews, Log a past switch (web + Android), Android front widget. Reviewed by a separate Opus agent against the Figma; its high/medium findings fixed (b6911fa, 28fca66). Checked on the emulator and the web demo at 400 px. Left: device check of the front widget on a home screen; F3.8's unread widget and lock-screen chip (not possible on phones); F3.3's rename/+ on separate layers; Fronts card blurb without the "since" time; web drag-to-reorder doesn't work on touch (arrange mode does).
- [x] UI14 Chat list, menus and profiles (owner, 2026-11-06, D-120): one Telegram-style list on every width with shared spaces as forum entries (web + Android); web channel names as written; web right-click / hold menus on messages and rows; faces in chat open the profile; one Twitter-like profile for our members and friends' (web + Android). Deployed 31f8b14 (server, web, Android 0.1.737); not yet seen on a phone (web checked at 1280 and 400 px on the demo).
- [~] UI2 Independent named fronts and layers (D-080, `docs/FRONTS.md`). Code complete and live. Left: a native/live visual check; Home shows no review cards for configured accounts (they are on History); follower revealed-front reads stay Body-only by design (D-084).
- [~] UI3 Polls (D-081/D-086, `docs/POLLS.md`). Complete; web live suite passes. Left: an Android device check.
- [~] UI6 Android feature pass: slices 1/2/7/8/9/10 done; 3 (members containing members), 4 (real handles), 5 (per-member restrictions), 6 (channel sides), 11 (per-chat wallpaper) open. `docs/handoff/ui6-implementation.md`.
- [~] UI7 Android polish (Telegram-level chat, Twitter-class Journal). Open slices in `docs/handoff/ui7-android-polish.md`.
- Known gaps and small follow-ups: web chat timeline still reads legacy Body history and group subject naming differs web/Android (from UI8); "preview as a friend" on one's own profile and formatted friend bios on Android (UI10); Android member editor edits only Location/websites among custom fields (UI9); drag to reorder chat folders on web (UI12); no way to set or change a handle after joining (UI6 slice 4); the web thread composer has no "Also send to <channel>" (Android does; D-161); `blobs.rs` follower avatar rule reads only Body's view (`fv.front_id = ''`), so a member revealed only through a granted named front (D-084) can't have their picture fetched.

### M — v1 milestones still open

- [~] M2.7 Read API (REST) + follower views — most reads done (API.md is checked by `api-check.py`); re-check what's missing against API.md before ticking.
- [~] M4.3 Onboarding via invite link / QR — QR on web; in-app camera scanning not needed while the phone camera opens the link.
- [~] M4.4 Members, groups, switcher, front history on Android — implemented; device audit pending.
- [~] M4.5 Quick-switch widget (RemoteViews, D-058) — built + unit-tested; needs placing on a home screen for a device check.
- [~] M4.6 Search launcher + app shortcuts — basic launcher device-checked 2026-09-24; newer actions await a device audit.
- [~] M5.8 Search — server FTS, web + Android local search, scoped search (D-114) live; device audit pending.
- [~] M7.1 Profile page — done on both clients through UI7/UI10/UI13; tick after a device check.
- [~] M7.2 Journal web/Android parity — slices 1–6 deployed. Left (web): a "new posts" pill when the timeline grows while scrolled; Android's "posting as"/offline subtitle under the Journal title; check whether UI13 (a144b61) closed "another account's focused post lacks the large action row". Both clients: friends' posts aren't kept offline (server reads).
- [~] M7.3 Highlights, relationships + relationship types — web done; Android parity unverified.
- [~] M8.1 Push plumbing — FCM is the default and live (D-096); UnifiedPush/ntfy works when picked; D-096 step 3 parked (above).
- [~] M8.2 Rule resolution — core + server scheduler done; delivery via M8.1.
- [~] M8.4 Chat notifications + inline reply — done; inline reply device-checked with a debug push; real-push device check pending.
- [~] M12.2 Disclosure card, screenshots, README, publish — published at github.com/vineyard-labs/chorus; push main after each commit.
- [~] M12.3 In-app APK updates + silent OTA (D-060) — working on the owner's phone; first update after an `adb install` needs "Install unknown apps" (NOTES §Android).
- [ ] M13.5 Chorus Home Android: pinned self-signed certificate from `#pin=` invites; mDNS rediscovery (paused until the owner's designs).
- [~] M14.4 PluralSpec owner decisions — D10 (enums vs vocabularies) and D13 (chat scope) still proposed (`spec/DESIGN_NOTES.md`).
- [-] M14.5–M14.10 PluralSpec crate, fixtures, validator, converters, Chorus import/export, PluralPort proposals — paused by the owner until the spec is pinned down (`docs/handoff/opus-remote-5.md`).

### Later (not v1)

- [ ] L1 Voice messages, video messages
- [ ] L2 Link embeds / previews
- [ ] L3 Render stage to PNG in-app
- [ ] L4 Quick Settings tile, Wear OS
- [ ] L5 Sealed (client-encrypted) member-private entries

---

## Log

Newest last. Format: `YYYY-MM-DD agent — what happened (commit)`. Entries before 2026-11-03 are in
`git show a9c3c2e:PROGRESS.md`.

- 2026-12-12 claude-opus-5.5 — I-S1 I3d (lineage in history and lists, web; IDENTITY §4.1, §4.2, §13.1; I-S1 stays [~]): our own messages, posts, switches, lanes, Insights time and mentions read through core's Record reading, with "recorded as Wren" (and "before the remap reached this device" for a write with the old id after a recreated or replaced change); member rows and profiles say "dormant since", "unknown since", "lineage ended", and a profile's More has Lineage, each line opening its remap. One module asks: `web/src/lib/lineage.ts`, with a source scan; no remaps, no work. Words shared with I3e: the last section of `docs/REMAP_SHEET.md`. Still by the recorded id: tallies (I3g), who may speak and chat visibility (I3f), a friend's view (I3x), a profile's post list, search matching.
- 2026-12-12 claude-opus-5.5 — I-S1 I3u (an out-of-date device after a remap, IDENTITY §11.2, D-528): below the identity level a device receives everything, and its read marks, manual unreads and own-device prefs land; every other push is refused `upgrade_required` with "Update Chorus to keep switching and posting" (`accounts::gate`, `LevelGate`; the seal gate still refuses everything and wins). Once a welcome has no `read_only`, the core sends again exactly what was refused `upgrade_required`, as it was written, from refusals an older build saved too (`fixtures/upgrade_recovery/`, written by the 60da0ba6 core, run by Rust, web and Android). Web sends files refused that way again by itself. No host screen changed. Wasm 557.7 KB gz.
- 2026-12-12 GPT-6.3-astra — NR531 D-531 keeps unchanged pending reveals intact and narrows changed ones per friend and front. The web uploader releases all upgrade refusals on a writable welcome and pauses on read-only. Report F:/DunBuild/revisit-scratch/notifier-replan-report.md.
- 2026-12-13 claude-opus-5.5 — NR531 round 2 (D-531): someone not yet shown comes in only through a real switch on that front, on accounts with and without named fronts (`notifier::How`); an undo gives back the reveal the mistake replaced; sharing edits no longer depend on their order; hiding someone with a state does not hold back the others; Retry in a second tab sends. Report F:/DunBuild/revisit-scratch/notifier-replan-report.md (Round 2).
- 2026-12-13 claude-opus-5.5 — NR531 round 3 (D-531): a waiting reveal keeps its plan and is judged once more when it falls due (`Sharing::seen_now`), so sharing edits no longer rewrite what waits; a member's extra delay ignores the friend's alert filter; an undo follows links between rows and ends at a lost grant; with `sequence`, going back to who the friend sees is told too. Report F:/DunBuild/revisit-scratch/notifier-replan-report.md (Round 3).
- 2026-12-13 claude-opus-5.5 — NR531 round 4 (D-531): a layer taken out of a front's notification selection is out of what waits there too; rows an older build queued get the owner's whole delay at server start; the worker reads an account's rules and states once per tick.
- 2026-12-12 GPT-6.3 Astra — I3c Android Members › Advanced › Remap (D-520, D-525, IDENTITY §4.11). Preview and record offline, export first, reverse and apply again. All 46 shared batch fixtures and isolated emulator sync checked. Ship with I3b and update every device before the first remap.
- 2026-12-12 claude-opus-5.5 — wasm size (D-524's budget, branch t3/wasm-maps): core's ordered maps and sets are `chorus_core::map`'s, compact on wasm (a `Vec` plus one shared index), `BTreeMap`/`BTreeSet` elsewhere; the web core is 504.3 KB gz, from 559.8 KB, with the same output and timings. Write `use crate::map::{Map as BTreeMap, Set as BTreeSet};` in core: `tests/choke_points.rs` fails on the std ones (NOTES "Compact maps").
- 2026-12-12 claude-opus-5.5 — I-S1 I3e (lineage in history and lists on Android): `data/Lineage.kt` is the one Android reader of remaps (a scan test holds it, D-443) and asks core twice for every named member, or never when the account has no remaps. Chat, Journal, Home, Insights, front history, the member list and the profile read our records as whoever they belong to, with "recorded as" (D-530: none on a record written after a shared remap). A profile's Lineage line opens the Remap list at that remap (I3c merged).
- 2026-12-13 — Claude Opus 5.5: **deploy 4 live on ns2** (50dc3a81 + Android 0.1.2909): copy test on ns2, pre-deploy backup pre-deploy4-20261213, first start schema 39 with one pre-migrate copy; a verified backup was kept afterwards; site and API answer. main merged up to it and pushed.
- 2026-12-13 Claude — D1b D1b duals on web: one reader (web/src/lib/duals.ts), the dual sheet, one shown with ⇄ in lists and on fronts, remap words; core dualTemplate for D1c. Words and choices in F:/DunBuild/revisit-scratch/identity-dual-words.md and identity-d1b-report.md.
- 2026-12-13 Claude — D1b D1b round 2 (review identity-d1b-astra.md): Remove takes only the dual on screen and brings back the ones it replaced where ticked; End and Bring it back act on one set; every write checks the rows on screen against the latest; stored ends kept; dates per person; picker Back restores the draft; focus stays in the top sheet (Sheet.svelte); Select and search count everyone.
- 2026-12-13 Gemini 4 Hydrogen — D1b D1b round 3 (review identity-d1b-r2-astra.md): DualRemove freezes offered predecessors and choices by row ids so synced edits cannot re-tick or bypass stale checks; spans track combined-dual intervals across consolidation; ended successors reopen earlier taken-out actions (`continues`); Sheet carries opener return chain across synchronous replacements.
- 2026-12-13 Gemini 4 Hydrogen — D1b D1b round 4 (review identity-d1b-r3-astra.md): `past(id)` builds Ended entries from every completed pair interval in `spans(id)` grouped by `until`, keeping displayed membership and dates distinct from the member's own equal-end stored row set (`Past.dual: Dual | null`) so Remove/Bring it back never widen to unrelated rows.
- 2026-12-13 Claude Opus 5.5 — D1c D1c duals on Android: one reader (data/Duals.kt), the ops (DualEdit.kt) with D1b round 2's rules, the dual sheet, one shown with ⇄ in lists, on fronts, Home, the chat strip, lock card and widgets, remap words. Report F:/DunBuild/revisit-scratch/identity-d1c-report.md.
- 2026-12-13 Claude Opus 5.5 — D1c round 2 (Astra H1/H2/M1/M2/L1, Hydrogen 1–5): the dual sheet's draft is data/DualDraft.kt (web round 2's list/from/brought): Next takes in every stored end and holds the picked duals as they were, Save refuses them if they changed, taking someone out leaves who came along; combined-only alternates dated by the later start (Duals.joint); Members counts everyone while searching or selecting. Report F:/DunBuild/revisit-scratch/identity-d1c-report.md, Round 2.
- 2026-12-13 Claude Opus 5.5 — D1c round 3 (web D1b rounds 3 and 4, 93612a88/26dd6dfc): Duals.spans is a sweep over combined rows with touching intervals joined; Ended keeps every pair interval, Past.dual only the member's own rows (null: no actions); wentOn only while a successor is in force; Remove holds what it offered (DualEdit.Removal); the ended menu and its Remove question give focus back to the line (5c280219). Report F:/DunBuild/revisit-scratch/identity-d1c-report.md, Round 3.
- 2026-12-13 Gemini 4 Hydrogen — D1c round 4 (Astra partial re-check): DualDraft holds the picker snapshot without `usual` (`keep()`/`back()`), so Back keeps "Usually shown"; Drawers' `returnFocus`/`DelayedFocusGuard` (shared with RemapList) cancels the delayed screen-reader second move if input focus leaves the target, view/window focus moves, or the screen/target changes (04a1348c). Report F:/DunBuild/revisit-scratch/identity-d1c-report.md, Round 4.
- 2026-12-13 Claude Opus 5.5 — **deploy 5 live on ns2** (dbc1689c: duals on web and Android, + Android 0.1.2945): combined gate --android -Perf and native Linux on 4e92c606, upgrade rehearsal on the 500k copy (first start rebuilds once for PROJECTION_VERSION 2), Android in-place upgrade on the emulator, copy test on ns2, pre-deploy backup pre-deploy5-20261213; first start applied 0043 and rebuilt 4055 ops in 635 ms; a verified backup was kept afterwards. Orchestration paused by the owner.
