# Identity step 2 — custom relationships, effects, holds and release

Companion specification to [IDENTITY.md](IDENTITY.md) §13.2 for **D-533 to D-540** (owner,
2026-12-13/14). Owns the step 2 slice table (invariants, owning functions, named tests, dependencies,
merge sequence, reader matrices, deploy pairings), D-443 choke points and staged scans, the
effect-change preview contract, the exact owner-facing copy (web and Android), and the wasm budget
baseline.

---

## 1. Scope and decisions

- **D-533:** Custom relationships are the universal abstraction for parts; Duals and subsystems are
  templates (UI sugar) over one engine (`IDENTITY.md` §5). Step 2 makes the engine act for every
  type and adds a custom relationship type editor (name-only in Basic; effects behind Advanced).
- **D-534:** Creating and editing a named, name-only relationship type (every effect off) stays in
  Basic (extending the existing Types sheet). Effects, priority and row conditions sit behind
  Advanced, with a plain-sentence preview of who will see and speak before saving.
- **D-535:** Changing an effect on a type that has relationships previews how many rows use it and,
  in plain sentences, who gains or loses access; on save it applies to every row of that type while
  per-row overrides (§5.2) stay intact.
- **Settled rules retained unchanged:**
  - **D-441 & D-452:** Subsystem profile posts list active **direct** members (one level down) on
    our own devices only; other accounts see only the subsystem's own readable posts.
  - **D-188 & §3.2:** Conditions sit on each **relationship row** (`relationship.set`), not on the
    type (`reltype.set`).
  - **DESIGN §6:** Basic keeps pair-of-members name-only types (name, symmetric / inverse name,
    colour, icon); group arity, group ends, transitivity, reciprocity, exclusivity, priority and
    effects live behind Advanced; "Effects and rules" is hidden unless Advanced is enabled.
  - **Delete disabled for types in use:** Deleting a relationship type remains disabled while any
    non-deleted relationship row references it (matching `ProfileRelationships.svelte:203`).
  - **No `identity.hold_late` in step 2:** Late offline switch clash holds remain in **I6 (`ident6`)**.
  - **D-262 erase scope (owner ruling):** Covers **only** proven never-applied held ops (`IDENTITY.md`
    §8.7); never touches follower history, space views, notifications, or any applied state.
  - **Fixed point (D-181):** Only I6 layer following iterates; every relation closure in step 2 is
    monotone (zero rounds even on deep cyclic relations, scope-specific `off` and overlapping
    pairs), `one_shown` is a finite suppression pass, the pre-I6 whole-front cycle cut stays
    unchanged, and `check_write` starts with I5/I6 when cycles can unsettle.

### Step 2 decisions (`docs/DECISIONS.md` D-536 to D-540)

| Decision | Title & summary |
| --- | --- |
| **D-536** | **Exact-name capabilities, frozen versions & atomic per-release activation (amends D-185, D-191; `IDENTITY.md` §3.1, §11.1–§11.2).** `hello.caps` and `account.needs` use exact names (`needs ⊆ caps`, `chorus_core::sync::gates_met`), never numeric level comparisons. Capability names and op kind payload versions `v` are frozen at first client release (`front.change` v2 = I2 `history_only` `replaces` under `ident3`; I6 multi-layer/locks/blends = `front.change` v3 under `ident6`; maintainer = `ident4m`). For already-shipped `reltype.set`/`relationship.set` v2 (deploy 5, where `op::validate` degrades unrecognized v2 patches to `Known::Opaque`, `op.rs:766-770`), step 2 unlocks reserved §3.2 v2 encodings (`see_messages`, `condition`, starter `template` names) while the genuinely new `"inherit"` override-reset encoding (D-537) takes **`relationship.set` v3** under `ident4`. Each capability enters the server's enabled set and is backfilled **atomically in the deploy that supports it** (preserving prior `account.needs` on replay); client writers activate **only after** server `welcome` acknowledges that capability. |
| **D-537** | **Four-state sparse per-row effect overrides (`IDENTITY.md` §1.4, §3.2, §5.2).** On `relationship.set` (v2–v3; `"inherit"` uses v3, refused on v2 and on `reltype.set`): **absent** key = unchanged in LWW-F (an untouched row inherits from its type); explicit **`"inherit"`** (top-level, direction, or purpose) = reset that effect/direction/purpose back to following the type; explicit **`null`** = defer to lower-priority relations (ignoring the type's value); explicit **`false`/`"off"`** = veto lower-priority relations. Because LWW-F merges per top-level effect key, writing a nested directed object or `present` map replaces that key as a whole with explicit subkey states (`"inherit"`/`null`/value). SQLite and both clients preserve absent/`"inherit"` vs `null` vs `false`/`"off"` distinctly across rebuilds. |
| **D-538** | **Generalize D-532 co-heir non-suppression to every `one_shown` type (`IDENTITY.md` §5.4.1).** Skipping pairs whose ids came from one expanded **member** end (split or shared remap) applies to every `one_shown` row (Dual and any custom type), not only Dual. Distinct members expanded from a **group** end still compete normally. |
| **D-539** | **Step 2 ships ahead of E3/E4 (owner, 2026-12-14; amends D-203, parallel to D-520; `IDENTITY.md` §13).** Approved ("Yes, ship ahead"): **all 23 step-2 slices are unblocked** because all new step-2 fields are structurally plain even after E3 (§3.2), and names/notes/Journal posts reuse existing v1 fields sealed later by E3/E6; `remap.create.note`, front `annotation`s (I6), `view.rule` (I7) and sealed E4 `card.set` selectors still wait for E3/E4. |
| **D-540** | **Four starter relationship templates (owner, 2026-12-14; answers Q72; amends D-188; `IDENTITY.md` §5.4, §5.4.1).** Step 2 ships four built-in starter templates — **Dual**, **Equivalent**, **Overseer**, and **Contains** — with no separate built-in Duality template; a pair-only non-`present` type is made in the custom type editor. |

---

## 2. Prerequisite bridge (I3f) and borderline placements

Step 2 starts after **I3f** (access through lineage: server half + client half) merges. Step 2
builds on I3f's `Config.lineage` loader & `timed_bounds`, `lineage::resolve_current`/`ancestors`,
`Counted.at`, lineage-aware `expand.rs`/`access.rs` (`closed_for_us`, `no_longer_present`),
`access::identity::{resolve_current, member_notify_rule, sticky_speakers}`, `ChatReader`, synthetic
`now` threading through `ingest::accept` → `perms::write_decision_at` and `CurrentView::new_at`,
`access/reference` & `access_differential` with remaps, I3f's D-443 scans, and client chat/speaker
routing.

| Item | Placement | Reason |
| --- | --- | --- |
| **Per-subsystem switches (`S1a`, `ident1`)** | **Step 2** | D-533 makes subsystems templates over the one engine; Contains overrides must work alongside custom row overrides. Includes D-260 `identity.fronting_layers` and keeps 1-level own-device `posts` (D-441, D-452). Built 2026-12-28 as D-559 has it: 0 migrations, no row before a switch is turned, no effect preview beside the switches. |
| **Maintainer for ended remaps (`I3m`, `ident4m`)** | **Step 2** | Zero migrations (`remap.maintainer_id` exists in 0042), zero external release work; distinct frozen capability `ident4m` deploys independently without mutating `ident4`. Built 2026-12-28 with the narrow meaning of D-560 (private chats that would close, nothing else). |
| **Merged tallies & reaction counts (`I3g`, §4.9)** | **After step 2** (reactions on our own devices are built, D-564; the rest is about polls) | Needs server-derived per-viewer open-poll tally views, closed-poll external partition freezing (D-136) and `merged_heirs` in the release journal; orthogonal to D-533..D-535. |
| **Sharing a remap with friends (`I3x`, §4.8)** | **After step 2** (the first version, simple names from a server register, is built, D-565 to D-567; the rest is about the later design) | Reuses `R2f2a`/`R2f2b`'s `identity_release` journal to add dated `(read × written)` plain selectors on external surfaces and closure notices. |

---

## 3. Slices, invariants, waves, merge sequence and deploy pairings

Step 2 consists of **23 single-round slices across 7 waves** (every row = 1 writer round; **all 23
slices are unblocked** under **D-539**). Migration numbers (`0044+`) are reserved from `NUMBERS.md`
when each branch opens.

| # | Slice | Brief | Size | Needs | Core scope, invariants, owning function & named tests | Deploy / Gate |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | **R2a1** | `identity-r2a1.txt` | M–L | I3f | Core engine fixes (reciprocal units on unexpanded keys before greedy exclusivity; discard ended member ends at eligibility; `inseparable: false` priority resolution before closure; 1-level `access::profile_posts` per D-441; D-538 generalizing D-532 to all `one_shown` member ends); four-state sparse overrides (D-537: `Effects::merged_over` + `relationship.set` v3 `"inherit"`, SQLite/device distinction); unlock reserved v2 `see_messages` & the four starter templates (D-540: Dual, Equivalent, Overseer, Contains); widen `acting()` to `Acting::All` **only when `sync::ENABLED_CAPS_FOR_RELEASE` holds `ident4`** (until R2a2 flips it with its loader and backfill, the step-1 set holds exactly as on deploy 5; tests run All through `Config::release_caps`, R2a1 r2); replay-derived creation/link provenance (`created_seq`, `created_hlc`, `link_hlc`, `link_op_id`, `pref.op_id`) persisting **explicit** legacy Contains targets (`explicit_ends`/`explicit_deleted`) separately from `migration_source` writes (`relations::fold_legacy_contains_link`, `project::project_relationship_link`); single `chorus_core::sync::needs_for(ops_with_prefix, enabled_caps)` (D-536) with per-release enabled set, prefix context for sparse row overrides, converting `remap.rs:40,96` & `accounts.rs:362` and installing `add_need(` + numeric-gating scans; `PROJECTION_VERSION` bump (D-195), migration `M_rel_prov`. **Tests:** `sparse_override_roundtrip_override_inherit_type_edit_after_rebuild`, `relations_v2_decode_and_previously_opaque_replay_plus_v3_inherit`, `delayed_migration_cannot_overwrite_explicit_contains_target`, `needs_for_out_of_order_patches_with_prefix`, `needs_for_release_activation_and_backfill_preserves_prior_needs`. | Core + Server; `ident4` (Deploy #1) |
| 2 | **I2a1** | `identity-i2a1.txt` | M–L | I3f | Pure core `identity/held.rs` (`held::fold`) account-prefix ingest ledger (concurrent & late remaps, old-id `lineage` front ops, `never_applied` D-262 test, immutable account-scoped `T_held` via `identity.holds_on = true` ignoring later `false`, pre-cutover evidence rule where late splits after `T_held` never retroactively hold pre-cutover switches); explicit event-version dispatch in `op.rs` (D-536: frozen `front.change` v2 for `history_only` `replaces`, I6 takes v3; v1 smuggling refused); held mask & selected replacements in `front_history`/`front_projection`, per-device `AppendGuard`; `PROJECTION_VERSION` bump; `fixtures/identity/held/`. **Tests:** `late_split_over_pre_cutover_switch_not_retroactively_held`, `event_version_explicit_dispatch_and_old_core_replay`. | Core; `ident3` (Deploy #3) |
| 3 | **R2a2** | `identity-r2a2.txt` | M–L | R2a1 | Server `access/identity.rs` loads types, relations, `relation_end` (with provenance & explicit Contains columns, deciding a row's deletion through `RelationshipProvenance::row_deleted` exactly as `device_config` does: the stable bridge with a link clock follows its winning explicit link control both ways, R2a1 r2) & `member_subsystem:` op id; **positive legacy fast-path equivalence** (`access::identity::uses_legacy_fast_path`: true ONLY when zero active remaps, unchanged default Contains template, zero non-Contains acting rows, zero timed/conditional/extra/overridden Contains rows, default `fronting_layers` AND unchanged `access` pool, zero `chat_exclude:`) across all three `ChatReader`/`CurrentView` paths (keeping 4b/4c strictly for `policy_on`); isolate `profiles.rs:428,647` behind narrow helpers until `R2f2b`; route `activity`, `fronts`, `messages`, `reading`, `perms`; atomic `ident4` backfill via `sync::needs_for` (preserving prior `account.needs`); `access/reference` + `access_differential` + cross-account `see_messages` (a63); `seal/classes.rs`. **Tests:** `legacy_fast_path_matches_rust_before_limit_on_counterexamples`, `needs_for_old_accounts_exclusions_restore_exempt_writes`, `a63_cross_account_see_messages_denied`. | Server; `ident4` (Deploy #1) |
| 4 | **R2b** | `identity-r2b.txt` | M | R2a1 | `system.set` v2 (`time_rules: {version, tz, tz_clock?, transitions, covered_until}`, D-200) + migration `M_time_rules` + `PROJECTION_VERSION` bump; `identity/condition.rs` (`condition::eval`, `condition::next_time_bounds`, `condition::merge_time_rules` binding renewals to winning `system.timezone`, rejecting stale-zone renewals & preserving historical transitions, no `state` ends until I6); `ingest::foreign_reference` on condition ids; `access/reference` + `access_differential` + `seal/classes.rs`. **Tests:** `time_rules_stale_zone_renewal_rejected_preserves_history`, `fixtures/identity/effects/conditions.json`. | Core + Server; `ident4` (Deploy #1) |
| 5 | **R2r** | `identity-r2r.txt` | M | R2a1, R2b | Device resolver bindings in `chorus-wasm` and `chorus-ffi`: `identityResolve(cfg, moment)` returning DTO `{counted, chatAccess, maySpeak, side, profilePosts, audience, listed, shown, hiddenLists, hiddenFronts, dualGroups, closedCycles, nextExpiryMs}`, `relationTemplates(account)`, `needsForOps(prefix, opsJson, enabledCaps)` (same prefix context as server); 3-runtime fixtures; **mandatory checkpoint: re-measure shipped `chorus_wasm_bg.wasm` gz size** vs D-524 (560 KB gz) — gates `R2p` and `I2a2a`'s integration. **Tests:** `wasm_and_ffi_resolver_conformance`, `wasm_size_under_560kb_gz`. | Core + Wasm + FFI (Deploy #1) |
| 6 | **R2f1** | `identity-r2f1.txt` | M | R2a1, R2b | Core `expand::one_shown_external(r, surface)` (viewer-eligible released structure only, private remaps excluded before claims, hidden-end/hidden-condition filtering, D-538) + pure `identity::release::plan` (last-row deletion/expiry/privatization cleanup, per-cause/per-front floors & persisted draws, time-only boundaries, latest-due path join, D-531 loss-only preservation); `fixtures/identity/effects/release_plan.json`. **Tests:** `one_shown_external_privacy_and_hidden_ends`, `release_plan_last_row_time_boundary_and_loss_only`. | Core; `ident4` (Deploy #1) |
| 7 | **I2a2a** | `identity-i2a2a.txt` | M | I2a1, R2a2 *(integration gated on `R2r` wasm check)* | Server held projection & lineage hooks: migration `M_identity_held` (`front_held` + `identity_ledger_checkpoint` + preserved original `seq`/verdict evidence in `project::DERIVED` + `data_locations.rs`); filter **all** lineage loaders (`remap::load`, `lineage::from_projection`, `from_device`) through `held::filter_lineage` + install raw-lineage bypass scan; `front.review_resolve` → `Touch::ConfigAndPresence`; `fronts.rs` `CACHE_VERSION` 1→2; released-cause list in `ingest.rs` (ban `Event::from_op` on `front.review_resolve`); `held::restore_evidence` keeping unprovable restored records out of erase/publication; wasm/UniFFI `heldItems`/`canEraseHeld` (**`R2r`'s wasm measurement gates `I2a2a`'s integration**); `access/reference` + `access_differential`. **Tests:** `held_reverse_order_multi_device_restore_across_t_held`, `held_lineage_filter_bypass_scan`, `a50_held_ops_hidden_from_followers`. | Server + Wasm + FFI; `ident3` (Deploy #3) |
| 8 | **R2c** | `identity-r2c.txt` | M | R2a2, R2r | Chat exclusions (§5.7, D-189, D-264): `pref.set chat_exclude:<channel>` validation (own members, `null` reset) & `ident4` via `needs_for`; hard D-098 & D-264 space enforcement (`inseparable` closure, thread inheritance, recorded-`here`-only); soft internal hiding; Chat info › Advanced exclusion editor (web + Android) via `R2r` (writer active only after server `welcome` acknowledges `ident4`); `access/reference` + `access_differential` + `access_callers`. **Tests:** `chat_exclude_hard_space_and_thread_inheritance`, `a55_chat_exclude_never_leaks`. | Core + Server + Web + Android; `ident4` (Deploy #1) |
| 9 | **R2p** | `identity-r2p.txt` | M | R2b, R2r | Core `identity/explain.rs` (terminology-aware sentences) + `identity::preview::impact` + `validate_shape_compatibility` (wasm/UniFFI `identityPreviewType`, `identityPreviewRelation`): situational synthetic scenarios (joint presence, absence, impossible conditions flagged, virtual pref-only Contains counted once before `S1a`, shape compatibility validation before preview), separate counts (total/active/conditional-or-future/partial/full overrides), updated `remap::preview`; 3-runtime fixtures. **Tests:** `preview_joint_presence_and_absence_scenarios`, `preview_impossible_condition_flagged`, `preview_virtual_pref_contains_counted_once`, `preview_shape_edit_incompatibility_and_overridden_effects`. | Core + Wasm + FFI (Deploy #1) |
| 10 | **R2f2a** | `identity-r2f2a.txt` | M | R2a2, R2b, R2f1 | Migration `M_identity_release` (`identity_release_viewer`, `identity_release_space`, `identity_companion_stage`, registered in `data_locations.rs`, NOT `project::DERIVED`); `crates/chorus-server/src/identity_release.rs` owning staging, atomic commit (snapshot + views + validators before emission), per-cause floors/draws, time-only trigger scheduling in `app/jobs`, and backup/restore verification. **Tests:** `identity_release_atomic_commit_before_emission`, `identity_release_time_only_job_and_restart`. | Server; `ident4` (Deploy #1) |
| 11 | **I3m** | `identity-i3m.txt` | S–M | I3f, R2a2, R2r | Maintainer for ended remaps (§4.5): core + server + web + Android `remap.maintainer` on private chats that would close (`Reason::Maintainer`; not lists, sticky speakers or notify rules, never relation ends or compositions, D-560); one answer in core, `lineage::stand_in`, which `access::identity::chat_heirs` asks, + `maintainer_id` scan; atomic activation & backfill of **`CAP_IDENT4M`** via `sync::needs_for` (D-536); remap sheet optional temporary maintainer picker & Chat info line. **Tests:** `maintainer_access_and_non_relation_inheritance`, `ident4m_atomic_activation_and_backfill`. | Core + Server + Web + Android; `ident4m` (Deploy #4 or #1) |
| 12 | **R2f2b** | `identity-r2f2b.txt` | M | R2f2a | Wire ONE external relation/profile reader (`identity_release::visible_relations` / `released_view`) across all 6 external surfaces (`profiles`, `posts`, `spaces`, `blobs`, `notifier`, `space_fronts` — removing the temporary `profiles.rs:428,647` helpers); install the strict `FROM relationship*` ban outside `access/identity.rs` + `identity_release.rs`; privacy audit a48 (hidden-end hides relation), a54, a56 & reveal property test. **Tests:** `external_release_reader_matrix` (all 6 surfaces), `privacy_audit_a48_a54_a56`, `follower_surfaces_only_change_at_reveal_times`. | Server; `ident4` (Deploy #1) |
| 13 | **S1a** | `identity-s1a.txt` | M | R2a2, R2r, R2p | Per-subsystem switches & atomic `ident1` activation/backfill: §3.6 `member_subsystem:` → `contains:<m>` written by the first switch turned, whole and always with `migration_source` (D-559), preserving separate `explicit_ends` from `R2a1`; `SubsystemSheet` › Advanced › "More" switches (no preview beside them); `Settings › Advanced` (D-260 `identity.fronting_layers`, accepting `null` reset) + Android `Counted.fronting`; 1-level own-device `posts` tabs/counts (D-441, D-452); web + Android state `CAP_IDENT1` and enable writers only after `welcome` ack. **Tests:** `split_dual_write_explicit_link_survives_stale_migration`, `ident1_atomic_activation_and_backfill`, `subsystem_posts_one_level_own_device_only`. | Core + Server + Web + Android; `ident1` (Deploy #2) |
| 14 | **I2a2b** | `identity-i2a2b.txt` | M | I2a2a, R2f2a | Held-remap companion manifest staging & legacy outbox replay: durable staging in `identity_companion_stage` (up to 5,000 ids, chunk-split & missing-header safe) via `identity_release::stage_manifest`; safe legacy replay path for retained step-1 outboxes (companions before header, preserving ids, payloads, timestamps, `seen_seq`); discard choices (`keep staged`, `companion_action: "release"`, compensation inverse edits); server-acknowledged `holds_on` activation barrier before draining queued switches; privacy a51–a53. **Tests:** `manifest_partial_5000_ids_and_missing_header`, `legacy_outbox_companion_before_header_replay`, `holds_on_ack_barrier_before_queued_switch`, `held_remap_discard_keep_release_compensate`, `privacy_audit_a51_a52_a53`. | Server; `ident3` (Deploy #3) |
| 15 | **I2a2c** | `identity-i2a2c.txt` | M | I2a2a | Scoped D-262 never-applied held erase: indivisible erase group in sync pump (`sync::chunk_push_batches`, never split across slot 500) + atomic server admission (`ingest::admit_erase_group`); dedicated `purge::erase_never_applied_held_op` / `data_locations::PurgeTarget::NeverAppliedHeldOp` rewriting ONLY O's payload to `{"purged":true}`, clearing only held/digest caches, **never touching** follower history, space views, notifications, or applied state; resumable D-462 after-commit `data/purge.log` + export cleanup + `VACUUM`; D-463 tombstone invalidation across stale replicas & restores; atomic `ident3` activation & backfill. **Tests:** `held_erase_preserves_applied_history_and_notifications`, `held_erase_indivisible_at_slot_500`, `held_erase_lost_ack_idempotent`, `held_erase_invalidates_stale_replica_and_restore`. | Core + Server; `ident3` (Deploy #3) |
| 16 | **R2d1** | `identity-r2d1.txt` | M | R2a2, R2b, R2c, R2r, R2p, R2f2b | **Web** acting effects wiring, schedule maintenance & `ident4`: route chat lists, search, speakers, default speaker, `@front`, read marks, `side`, `see_messages` (+ Message info), `shown`, `listed`, 1-level `posts` (D-441) and `nextExpiryMs` timer/resume refresh through `R2r`; Dual sheet dynamic summary via `R2p`; **initial `time_rules` write & `< 90 d` automatic renewal** bound to winning timezone (`schedule::maybe_renew_time_rules`, active only after `welcome` acks `ident4`); state `CAP_IDENT4`. **Tests:** `web_acting_effects_and_expiry_refresh`, `time_rules_offline_dst_and_expiry_resume`. | Web; states `ident4` (Deploy #1) |
| 17 | **R2e1** | `identity-r2e1.txt` | M | R2a2, R2b, R2c, R2r, R2p, R2f2b | **Android** acting effects wiring, schedule maintenance & `ident4`: parity with `R2d1` via UniFFI `R2r`/`R2p`, `nextExpiryMs` timer/resume refresh, `time_rules` initial write & `< 90 d` renewal bound to winning timezone (active after `welcome` acks `ident4`), Dual sheet dynamic summary; state `CAP_IDENT4`. **Tests:** `android_acting_effects_and_expiry_refresh`, `android_time_rules_renewal_timezone_bound`. | Android; states `ident4` (Deploy #1) |
| 18 | **I2b** | `identity-i2b.txt` | M | I2a2a, I2a2b, I2a2c | **Web** held changes UI: Fronting › History "Waiting for you" + badge + notification (concurrent/late remaps, `lineage` placement auto-configuring legacy Body `front.define` before `history_only` `front.change` v2 `replaces`, Apply all / Apply \<Device\>'s / Discard all, discard companion choices); Trash › "Set-aside changes" (Restore, indivisible D-262 Delete forever); header-first remap batch + server-acked `identity.holds_on = true` barrier; state `CAP_IDENT3`. **Tests:** `web_held_waiting_trash_erase_and_holds_on_barrier`. | Web; states `ident3` (Deploy #3) |
| 19 | **I2c** | `identity-i2c.txt` | M | I2a2a, I2a2b, I2a2c | **Android** held changes UI: parity with `I2b` (Fronting › History "Waiting for you", legacy Body `front.define` placement, Trash › "Set-aside changes", indivisible D-262 Delete forever, header-first remap batch + `holds_on` barrier); state `CAP_IDENT3`. **Tests:** `android_held_waiting_trash_erase_and_holds_on_barrier`. | Android; states `ident3` (Deploy #3) |
| 20 | **R2d2a** | `identity-r2d2a.txt` | M | R2d1, R2p | **Web** custom type editor (Basic extends Types sheet: name, symmetric/inverse, colour, icon, Delete disabled while any non-deleted row uses it, "Effects and rules" hidden unless Advanced on; Advanced `Members › Advanced › Relationships` & Type editor: four starter templates per D-540, shape validation, effects + `see_messages` warning, priority, live `identityPreviewType` confirmation sheet for D-534/D-535 with qualified privacy footer). **Tests:** `web_type_editor_basic_advanced_and_d535_preview`. | Web; uses `ident4` |
| 21 | **R2d2b** | `identity-r2d2b.txt` | M | R2d1, R2p | **Web** row "More" editor: presence/system-time condition builder (triggers `time_rules` write if missing), D-261 uncertain warning, 4-state per-row overrides (D-537: `Follows type` emitting v3 `"inherit"` / `Clear (defer)` emitting `null` / `Off` / direction or purpose), live `identityPreviewRelation`, technical vs. semantic save + optional Journal post (§5.5). **Tests:** `web_row_more_conditions_v3_inherit_and_semantic_save`. | Web; uses `ident4` |
| 22 | **R2e2a** | `identity-r2e2a.txt` | M | R2e1, R2p | **Android** custom type editor: parity with `R2d2a` (Basic Types sheet, Delete disabled while non-deleted rows use it, Advanced four starter templates per D-540, shape validation, effects, priority, `identityPreviewType` confirmation sheet). **Tests:** `android_type_editor_basic_advanced_and_d535_preview`. | Android; uses `ident4` |
| 23 | **R2e2b** | `identity-r2e2b.txt` | M | R2e1, R2p | **Android** row "More" editor: parity with `R2d2b` (condition builder, D-261 warning, 4-state overrides with v3 `"inherit"`, `identityPreviewRelation`, technical/semantic save + Journal post). **Tests:** `android_row_more_conditions_v3_inherit_and_semantic_save`. | Android; uses `ident4` |

### Waves (23 single-round slices across 7 waves — all unblocked under D-539)

- **Wave 1** *(after I3f)*: `R2a1` ∥ `I2a1`
- **Wave 2:** `R2a2` ∥ `R2b`
- **Wave 3:** `R2r` ∥ `R2f1` ∥ `I2a2a`
- **Wave 4:** `R2p` ∥ `R2f2a` ∥ `R2c` ∥ `I3m`
- **Wave 5:** `R2f2b` ∥ `S1a` ∥ `I2a2b` ∥ `I2a2c`
- **Wave 6:** `R2d1` ∥ `R2e1` ∥ `I2b` ∥ `I2c`
- **Wave 7:** `R2d2a` ∥ `R2d2b` ∥ `R2e2a` ∥ `R2e2b`

### Shared merge sequence, perf gates & reader matrices (self-contained in repo)

- **Shared merge points:**
  - **Migrations (`0044+`, reserved in `NUMBERS.md`):** `M_rel_prov` (`R2a1`, adds provenance + separate explicit Contains link columns), `M_time_rules` (`R2b`), `M_identity_release` (`R2f2a`), `M_identity_held` (`I2a2a`).
  - **`op.rs` & `PROJECTION_VERSION` (15 on R2b, from 14):** bump once per merged slice changing recognition/projection (`R2a1`, `I2a1`, `R2b`); update `docs/DATA_MODEL.md` catalogue + `scripts/projection-check.py` `HANDLED` in the same commit as each migration.
  - **`sync::ENABLED_CAPS_FOR_RELEASE`:** `R2a1`/`R2a2` enable `ident4` only; `S1a` adds `ident1`; `I2a2c` adds `ident3` (**mandatory I2a2c startup order, Opus M4:** backfill `identity_ledger_checkpoint` for any pre-existing `identity.holds_on = true` ops **before** `held::validate_all` runs, in addition to refusing live `identity.holds_on = true` while `ident3` is off; since D-556 the release before it refuses everything that only held review understands, restore copies too, and refuses data that has `server_meta.held_activated_seq`, so there is nothing to backfill: since D-558 `held::begin` refuses to start if there is such an op after all, and otherwise writes the needs and the key in one transaction before `validate_all`); `I3m` adds `ident4m` (each with atomic deploy backfill preserving prior `account.needs`).
- **Performance gates (`python scripts/verify.py --perf`):** `resolve_500_members` (+300 general relation rows in `R2a1`/`R2b`): cold ≤ 10 ms, warm presence-only ≤ 2 ms (through `resolve_reusing`'s `GraphCache`, R2a1 r3), warm `may_speak` ≤ 0.2 ms, wasm ≤ 3× native; `chorus_wasm_bg.wasm` ≤ 560 KB gz (measured after `R2r`); server ingestion ≥ 2,000 ops/s including ledger & release updates.
- **External release reader matrix (`R2f2b`, `external_release_reader_matrix`):** every surface (`profiles.rs` member/group cards & relation lists, `posts.rs` author/profile posts, `spaces.rs` member rosters & cards, `blobs.rs` avatar/attachment grants, `notifier.rs` follower front views & pings, `space_fronts.rs` space status) tested for: (1) private relation hidden, (2) public relation with hidden end hidden (a48), (3) `one_shown` `others` changes only at scheduled reveal, (4) last-row deletion/expiry/privatization cleanup, (5) time-only boundary without switch, (6) D-531 loss-only pending row preserved.

### Deploy pairings (authoritative — matches `IDENTITY.md` §13.2; unblocked under D-539)

1. **Deploy #1 (`ident4` — acting Duals, custom engine, conditions, exclusions, external release & a48):**
   Server `R2a1` + `R2a2` + `R2b` + `R2c` + `R2f1` + `R2f2a` + `R2f2b` + bindings `R2r` + `R2p` **together with** Web `R2d1` and Android `R2e1` (both stating `CAP_IDENT4` and running `time_rules` renewal). Editors (`R2d2a`, `R2d2b`, `R2e2a`, `R2e2b`) ride in Deploy #1 or follow as a pure UI deploy with no capability change.
2. **Deploy #2 (`ident1` — per-subsystem switches & D-260 `fronting_layers`):**
   `S1a` server + Web + Android stating `CAP_IDENT1` together. In the same release as #4, after #3 (D-562).
3. **Deploy #3 (`ident3` — I2 held changes & scoped D-262 erase):**
   Server `I2a1` + `I2a2a` + `I2a2b` + `I2a2c` **together with** Web `I2b` and Android `I2c` stating `CAP_IDENT3`.
4. **Deploy #4 (`ident4m` — maintainer for ended remaps):**
   `I3m` server + Web + Android stating `CAP_IDENT4M` together (or bundled into Deploy #1).

---

## 4. D-443 choke points, staged scans and caller matrices

Every scan lands **in the exact slice that converts its callers**, with a planted-bypass negative
test and a caller matrix:

| Rule | Single choke point | Staged in | Concrete scan patterns banned outside it | Caller matrix |
| --- | --- | --- | --- | --- |
| Capability derivation & gating | `chorus_core::sync::needs_for` (`accounts::sync_needs`) + `sync::gates_met` | **`R2a1`** *(after converting `remap.rs:40,96` & `accounts.rs:362`)* | `add_need(` outside `accounts::sync_needs`; numeric capability level comparisons (`ident` level `>=`/`<` parsing, e.g. `reference/gates.rs:2360-2361` style) anywhere | `tests/version_gate.rs` (projection, rebuild, backfill, warnings, reference evaluator) |
| Acting set | `chorus_core::identity::acting` | **`R2a1`** | Existing `acting_is_decided_only_at_live_rows` + `reltype:dual`/`reltype:contains` type-id checks for effects outside `relations.rs`/`expand.rs` | `chorus-core/tests/identity.rs` |
| Condition evaluation & time rules | `chorus_core::identity::condition::{eval, next_time_bounds, merge_time_rules}` | **`R2b`** | `.condition` / `["condition"]` evaluation reads outside `identity/condition.rs`, `op.rs`, `project.rs`, `ingest.rs`, `preview.rs`; `chrono`/OS tz in `chorus-core` | `fixtures/identity/effects/conditions.json` (Rust, wasm, UniFFI, server) |
| Legacy fast-path equivalence | `access::identity::uses_legacy_fast_path` | **`R2a2`** | Ad-hoc `has_remaps`/`no_contains` SQL shortcuts in `access/read.rs`, `perms.rs`, `activity.rs` (planted-bypass test) | `legacy_fast_path_matches_rust_before_limit_on_counterexamples` |
| Server relation, exclusion & maintainer access | `access::identity` (`ChatReader`, `policy_walked`, `present_pool`, `audience_readers`, `chat_heirs`) + `identity_release::visible_relations` | **`R2f2b`** *(relations; `R2a2` isolates `profiles.rs:428,647` first)*, **`R2c`** *(exclusions)*, **`I3m`** *(maintainer)* | `FROM relationship` / `FROM relationship_type` / `FROM relation_end` outside `access/identity.rs`, `identity_release.rs`, `ingest.rs`, `project.rs`, `exports.rs`, `data_locations.rs` (**zero `profiles.rs` exemption once `R2f2b` lands**); `"chat_exclude:"` outside `access/identity.rs`/`ingest.rs`/`project.rs`; `maintainer_id` outside `access/identity.rs`/`remap.rs`/`project.rs`/`exports.rs` | `tests/access_callers.rs` + `external_release_reader_matrix` |
| External `others` visibility | `identity_release::{visible_relations, released_view}` + `expand::one_shown_external` | **`R2f2b`** | Reading `one_shown` or raw `relationship` rows in `profiles.rs`, `posts.rs`, `spaces.rs`, `blobs.rs`, `notifier.rs`, `space_fronts.rs` | `tests/privacy_audit.rs` (a48, a54, a56) + reveal property test |
| Client effect & preview logic | Core exports `identityResolve` & `identity::preview::impact` | **`R2d1`/`R2e1`** | Reading `.see` / `.act` / `.present` / `.see_messages` / `.inseparable` on relationship rows in `web/src` and `android/app/src` outside the thin identity bridge & type/row editor form state | Web Vitest + Android JVM conformance suites |
| Held ledger, lineage filtering & scoped erase | `identity::held::{fold, filter_lineage}` + server `held.rs` + `purge::erase_never_applied_held_op` | **`I2a2a`** *(ledger/lineage)*, **`I2a2c`** *(erase)* | Unfiltered `remap::load` / `lineage::from_projection` outside `held::filter_lineage`; `FROM front_held` status checks outside `held.rs`/`project.rs`/`exports.rs`; `Event::from_op` on `"front.review_resolve"` in `ingest.rs` | `tests/identity_held.rs` (ingest, projection, `remap::load`, `CurrentView`, `notifier`, `space_fronts`, `erase`) |
| Plain-key & table registry | `seal/classes.rs` + `data_locations.rs` + `project::DERIVED` | Each slice | Existing schema & `seal/classes` exhaustiveness tests cover every new pref, op version, column & table | `tests/purge_stores.rs` + `backup::verify_rebuild` |

---

## 5. Effect-change preview contract (`identity::preview::impact`)

One pure core function `chorus_core::identity::preview::impact(cfg, moment, chats, change, names,
terminology) -> ImpactPreview` (exported as `identityPreviewType` and `identityPreviewRelation` in
wasm and UniFFI):

1. **Shape compatibility preflight (`validate_shape_compatibility`):** Before previewing a type
   change to `arity`, `directional`, or allowed `ends`, validates every non-deleted row of that type.
   Incompatible edits (e.g. changing a symmetric type with `peer` ends to directional, or changing a
   group type with >2-end rows to `pair`) return a structured incompatibility error listing the
   blocking rows rather than mis-previewing stranded ends.
2. **Exhaustive-or-warn decision procedure (D-535, D-545):** Diffs before vs. after across:
   - stage-3 resolved edges and reachability graphs (`see`, `act`, `see_messages`, `inseparable`,
     `side`, `shown`, `listed`, `posts`, all five `present` purposes, `one_shown` scopes),
   - **exhaustive enumeration over a scoped supported-input gate, restricted sub-config, and
     deterministic work budget (`ATOM_CAP = 8`, 256 assignments, unified row/edge/front/chat/fact/stage-4
     budgets)**: collects all non-expired effective rows (any type, via `expand::preview_rows`,
     skipping non-edited effectless non-exclusive non-reciprocal rows) in the connected component
     of the edited rows (including loaded chat membership/exclusions/parent chains and
     non-reversed remaps), and restricts resolution to only that component's rows (plus any
     legacy stable Contains bridge rows competing with kept `member_subsystem` entries),
     members, groups, remaps, and chats.
     A scoped supported-input gate verifies every relevant row and member uses only constructs
     the atoms represent faithfully (Body-front `present(member)` resolving to at most one active
     member — including finished 1-to-1 / many-to-1 remaps — with no explicit layers, an active
     non-following Body front with no multi-target past-remap entry hitting an atom, valid
     conditions with no recurring `time` windows, and no future or expiring non-reversed remaps
     touching the component or relevant condition members); any unsupported construct or budget
     hit (including single-assignment edits and transitive fact explosions) marks all relevant
     rows `incomplete` without sampling (warning on, `no_access_change` withheld). Within the
     gate and budget (where `ATOM_CAP = 8` counts both presence atoms and future
     `since_at`/`until_at` boundaries), preview diffs before vs. after on every assignment while
     keeping non-atom members at their real state `"now"` and clearing all Body entries (any
     layer, including old past-remapped ids) resolving to an off atom. Every changed fact's exact
     change-set — and exact per-line affected chat annotation — is summarized as a sound union of
     §6.3 forms (`unconditional`, `When <summary>`, `Starting <date>`, `Starting <date>, when
     <summary>`), rendering `"Starting <date>"` only for the first exact local midnight of a
     later civil day covered by `cfg.time_rules` (rejecting mid-day boundaries, repeated DST
     fall-back midnights, and missing timezone coverage). Any fact or chat split without an exact
     §6.3 cover marks its causing rows `incomplete`. Within the gate and budget, edited rows
     whose condition never holds in any assignment are flagged as `impossible_conditions`. Actual
     chat-visibility deltas are also recorded for `"now"` and work-budgeted `"while A is here"`
     probes (up to 32) without suppressing exact lines when cut. (The debug invariant checks both
     fact-level and chat-level soundness and completeness over all enumerated assignments; the
     gate guarantees those assignments cover the supported space.)
   - **Virtual pref-only Contains links:** when previewing Contains before `S1a` materializes
     `member_subsystem:` prefs, effective pref-backed links are counted **once** alongside stored
     rows (never double-counted with migrated `contains:<m>` rows).
3. **Separate row counts (never conflated):** `total_rows` (all non-deleted rows, plus virtual
   pref-only Contains links where applicable), `active_now`, `conditional_or_future` (false condition,
   future `since_at`, or set aside by exclusivity — each explained separately),
   `partially_overridden` (included in diffs for inherited directions/purposes), `fully_overridden`
   (untouched by the save), and `impossible_conditions`.
4. **Terminology-aware:** Takes the account's terminology substitutions (`member`, `system`,
   `front`, `fronting`, `switch`, `subsystem`, `DESIGN.md`) alongside names.

---

## 6. Owner-facing text catalogue (web and Android, exact parity)

Copy follows [DESIGN.md](DESIGN.md) (warm, short, plain; errors say what happens next; no guilt or
urgency; terminology substitutions apply everywhere).

### 6.1 Basic — Name-only custom relationship types (D-534, extending existing Types sheet)

- **Sheet title:** `New relationship type` / `Edit relationship type`
- **Subtitle (new type):** `Name-only by default. Everyone's chats and fronting stay as they are.`
- **Fields:**
  - `Name` (placeholder: `e.g. Caretaker, Sibling, Co-host`)
  - Switch: `Same both ways` (default off; helper when off: `Use different names each way, like Mentor and Apprentice.`)
  - `Inverse name` (when `Same both ways` is off; optional; placeholder: `e.g. Apprentice`)
  - `Colour` (optional swatch) · `Icon` (optional)
- **Advanced disclosure row** (*hidden completely in Basic unless Advanced is enabled*):
  `Effects and rules` — subtitle when all effects off: `Off`, when on: `<short summary, e.g. Sees chats · Speaks · Priority 20>`
- **Built-in template note (Dual and Contains):**
  `Built-in template. You can change how it works, but it can't be deleted.`
- **Delete button (disabled while any non-deleted relationship row references this type):**
  `In use by <N> relationships. Remove or change those relationships before deleting this type.`
- **Primary buttons:** `Create type` / `Save` · `Cancel`

### 6.2 Advanced — Starter templates, Shape, Effects, Priority (D-533, D-534)

- **Starter templates** (`Members › Advanced › Relationships`, D-540 — four built-in editable starter templates; a pair-only non-`present` type can be created in the custom type editor):
  - **Dual** — `Alternates of one another. Only one shows at a time; they share chats, speaking, @front, reads and alerts.`
  - **Contains** — `A subsystem and the members inside it. Parts see and speak in the subsystem's chats.`
  - **Equivalent** — `Treated as the same member everywhere, including chats, @front, reads, alerts and exclusions.`
  - **Overseer** — `Looks over another member or group. Sees their chats and is listed beside them, without speaking for them.`
- **Shape section:**
  - `Who it connects`: `Pair (two ends)` · `Group (two or more)`
  - `Direction`: `Same both ways` · `One way (from → to)`
  - `Allowed ends`: `Members` · `Groups` (per `From` / `To` role when directional)
  - `Applies along chains` (`transitive`): `If A connects to B and B to C, A also reaches C.`
  - `Both sides must list each other` (`reciprocal`, directional only): `Only acts when a relationship exists in both directions.`
  - `One per member` (`exclusive`: `Off` · `Every end` · `From end only` · `To end only`): `If two rows claim the same end, the older one wins and the newer one is set aside.`
- **Effects section** (directional: `Off` / `<From> → <To>` / `<To> → <From>` / `Both ways`; symmetric: `Off` / `Both ways`):
  - **Chats & speaking**
    - `See private chats` (`see`) — `<A> sees <B>'s private chats while <A> is here.`
    - `Speak in private chats` (`act`) — `<A> can speak in private chats kept to <B>.`
    - `Read messages kept to them` (`see_messages`, D-265) — `<A> can read messages restricted to <B> while <A> is fronting or co-conscious.`
      - Warning (warn tint, when on): `Opens messages restricted to specific members. Only applies inside your system.`
    - `Excluded together` (`inseparable`) — `Excluding one from a chat also excludes the other.`
  - **Fronting & presence**
    - `Count as present for…` (`present`, chips): `Private chats` · `@front mentions` · `Read marks` · `Chat alerts` · `Default speaker` (helper: `Never changes what friends see or when switch alerts go out.`)
    - `Show only one at a time` (`one_shown`, chips): `Our front card and switcher` · `Our member lists` · `Friends and shared spaces` (helper when `Friends and shared spaces` is checked: `Updates at your next normal reveal, never right when you switch.`)
    - `Show as fronting with them` (`shown`) — `Shows <A> beside <B> on your own front card ("with <B>"). Friends never see this.`
  - **Display**
    - `Same side in chat` (`side`) — `<A>'s messages sit on your side when <B> is speaking.`
    - `List beside their name` (`listed`) — `Shows "<Type>: <A>" on <B>'s profile and front card.`
    - `Show their posts on profile` (`posts`) — `<A>'s profile lists <B>'s posts beside its own on your devices.`
- **Priority section:** `Priority` (`-1000` to `1000`, default `0`; helper: `When two relationships disagree on an effect, the higher number wins. Equivalent is 30, Dual is 25, Overseer is 10, Contains is 0.`)

#### 6.2.1 Editor wording the catalogue left open (web `R2d2a`, `web/src/lib/type-editor.ts`; Android matches)

- **Group ends.** Choose `Advanced` in a member's `Add relationship` drawer, or open
  `Members › Groups`, a group's card, `Relationships` and choose `Add relationship`. Pick a type and one or more
  members or groups. The current member or group counts towards the limit of 32.
  Directional types show `From` or `To` and offer `Swap direction` when both work.
  Only direct ends list the relationship. `Ended` keeps its history.
  “Friends can see a group here only if they can see the group and everyone in it.” shows only
  where the type takes a group (adding) or a group is an end (editing).
  A row reads from the end it is opened from: the opposite side, then who is beside you, as
  `Dawn (with Hill)`. `More` is titled `A and B`, or `A → B and C` for a directional row of more
  than two. Members read as who they are now (§4.4); one whose lineage ended keeps their name.
  Two members make an ordinary pair, with `Message`, however the row was stored.
  Only writes that need `ident4` wait for it: `Remove`, edits of a first-form row and group rows
  of a type without effects do not.

- **Where:** `Members › Advanced` row `Relationships` (sub: `Types, effects and rules`); the page lists
  `Starter templates` (the four above, name + description) and `Your types`, then `New relationship type`.
  The Basic Types sheet (profile › Add relationship › Types) lists each type with `Edit` and ends with
  `New relationship type`; "Effects and rules" appears only when the editor is opened from the Advanced page.
- **"Effects and rules" summary words**, in this order, joined with ` · ` and followed by `Priority <N>`:
  `Sees chats`, `Speaks`, `Reads kept messages`, `Excluded together`, `Counts as present`,
  `One shown at a time`, `Shown fronting`, `Same side`, `Listed`, `Shows posts`.
- **Effect helpers** in the type editor read `<A>` as `From` and `<B>` as `To` (`<Type>` is the name being typed).
  Direction choices: `Off` · `From → To` · `To → From` · `Both ways` (directional), `Off` · `Both ways` (otherwise).
- **Allowed ends** rows: `Allowed ends · From` / `Allowed ends · To` (directional) or `Allowed ends`.
- **`Count as present for…`** is one direction choice per purpose (`Private chats`, `@front mentions`, `Read marks`,
  `Chat alerts`, `Default speaker`), not shared chips: a type may count different purposes in different directions,
  and editing one purpose never rewrites another's (`present` is one LWW field, so the editor writes it whole with
  every untouched purpose exactly as stored: absent stays absent; it never collapses to `"off"`, which would veto
  untouched purposes, D-537).
- **Saving** is planned against the type as it is at that moment: only fields edited since the sheet opened are
  written over the current type; any change to how it works (Same both ways included) runs core's preview, whose
  `total_rows` (stored rows and pref-only Contains links) decides the review; Apply plans again and asks again if
  the result changed. An unsaved starter template shows no `Name-only by default…` subtitle.
- **Changed elsewhere:** when the owner edited the shape (Same both ways, inverse name, direction, allowed ends,
  one per member, both sides must list each other) and another device changed it differently meanwhile, nothing
  is saved; the sheet stays open on the type as it now is and says
  `This type changed on another device. Check your changes and save again.` On that retry the owner keeps
  only the fields they edited; every untouched field, shown or hidden, is the other device's.
  In Basic, when the owner's edit and the other device's change both move hidden shape (direction, allowed
  ends, one per member, both sides must list each other) and disagree, Basic offers no retry: it says
  `This type changed on another device. Open it in Advanced to check it.` and refuses to save until the
  type is opened from `Members › Advanced › Relationships`.
- **Shape conflict** (core's `blocking_rows` from `validate_shape_compatibility`):
  `<N> relationships don't fit this shape. Change or remove them first.` (singular:
  `1 relationship doesn't fit this shape. Change or remove it first.`)
- **Singulars:** `In use by 1 relationship.` · `Apply to 1 relationship`.
- **Not writable yet** (server has not acknowledged `ident4`): the Effects and rules controls are disabled
  without a sentence, as Chat exclusions do.

### 6.3 Plain-sentence preview before saving (D-534 & D-535)

#### New type (0 existing non-deleted rows) — inline preview card
- **Card title:** `What this type will do`
- **All effects off:** `Name only. Adding this relationship won't change who sees, speaks or fronts.`
- **With effects on** (rendered by `identity::explain`, terminology-substituted):
  - `"<From> sees <To>'s private chats while <From> is here."`
  - `"<From> can speak in private chats kept to <To>."`
  - `"<From> can read messages restricted to <To> while <From> is fronting or co-conscious."`
  - `"When <To> counts for @front, reads or chat alerts, <From> counts too."`
  - `"Only one of them shows at a time on your front card and in your member lists."` (adds `", and to friends at your next normal reveal (if shared)"` when `others` is checked)
  - `"Excluding one from a chat also excludes the other."`
  - `"<From> shows as fronting with <To> on your own screens."`
  - `"<From>'s messages sit on your side when <To> is speaking."`
  - `"<From> is listed as \"<Type>\" on <To>'s profile and front card."`
  - `"<From>'s profile lists <To>'s posts on your devices."`
- **Privacy footer:**
  - When `others` suppression is **off**: `Effects apply inside your system only. Friends never see private relationships or hidden members.`
  - When `others` suppression is **on**: `Access and presence effects apply inside your system only. Shared relationships may hide one end from friends at your next normal reveal.`

#### Editing a type with ≥ 1 non-deleted row (D-535) — confirmation sheet
- **Title:** `Review changes to "<Type>"`
- **Row-count banner** (uses separate counts from `ImpactPreview`):
  - All rows inherit: `Applies to <N> relationships.` (singular: `Applies to 1 relationship.`)
  - With partial or full overrides: `Applies to <A> of <N> relationships (<P> partially overridden, <F> kept by their own overrides).` (omitting zero clauses)
  - If conditional / future / set-aside rows exist: `Includes <C> conditional or future relationships.`
  - If impossible conditions exist: `<I> relationships have a condition that can never match.`
- **Who gains access** (omitted if empty; always phrased situationally):
  - `"While <Ember> is here, <Ember> will see <Kai>'s private chats (<3> chats: <#quiet>, <DM with @sam>, +1 more)."`
  - `"<Ember> will be able to speak in <1> private DM (<DM with @sam>)."`
  - `"While <Ember> is fronting or co-conscious, <Ember> will read messages kept to <Kai>."`
  - `"When <Kai> counts for @front, reads or chat alerts, <Ember> will count too."`
- **Who loses access** (omitted if empty):
  - `"<Dawn> will no longer see <Luna>'s private chats (<2> chats)."`
  - `"<Dawn> will no longer be able to speak in <1> private DM (<DM with @y>)."`
  - `"<Lune> and <Luna> will both be excluded from chats where either is excluded (<1> chat: <#general>)."`
- **Conditional or future changes** (omitted if empty):
  - `"When <condition summary>: <base sentence>"`
  - `"Starting <date>: <base sentence>"`
  - `"Starting <date>, when <condition summary>: <base sentence>"`
  - Use the unconditional gain, loss or display sentence with its original capital, omitting the leading `While <A> is here, ` clause.
- **Immediately after conditional changes** (whenever `incomplete` is nonempty, even if the section is empty), show `incomplete_warning`:
  - Partial result (some lines shown, uncovered conditional/timed facts): `Some conditional changes weren't fully checked (<N> relationships). They may change access too.`
  - Full gate or work-budget bailout (all lines withheld): `Some changes weren't fully checked (<N> relationships). They may change access.`
  - Use `(1 relationship)` for one.
- **Display and lists** (omitted if empty):
  - `"Only one of <Sol> and <Luna> will show at a time on your front card and in your member lists."`
  - `"Only one of <Sol> and <Luna> will show to friends (at your next normal reveal, if shared)."`
  - `"<Dawn> will be listed as \"<Overseer>\" on <Luna>'s profile."`
- **No access change line** (only when there are no access gains or losses):
  - Ignore display-only changes, whether unconditional, conditional or future.
  - `No member's chat or speaking access changes.`
  - Omit this line when `incomplete` is nonempty because an unchecked scenario could change access.
- **Below-`ident4` device warning** (only when `sync::needs_for` with prefix reports `ident4` newly added and devices lack it):
  - `<Phone> will be read-only until it updates Chorus.`
- **Buttons:** `Apply to <N> relationships` (or `Save changes`) · `Back`

### 6.4 Row Advanced ("More"), Dual sheet, Exclusions, Subsystems, Waiting for you, Maintainer

- **Row Advanced ("More"):**
  - Uncertain warning (D-261, when uncertain AND row has any active effect): `Marked uncertain, but it still changes who sees and speaks: <sentences>. Turn off its effects below if you only want a label.`
  - Condition builder: `Only active when…` (`<Member/Group> is in <Front> (<Layers>)`; `Between <HH:MM> and <HH:MM> on <Days> (system time)`).
  - Per-row overrides: `Effect overrides for this relationship` (`Follows "<Type>"` [emits `"inherit"` in v3 when resetting a stored override] / `Clear (defer to lower priority)` [emits `null`] / `Off` [emits `false`/`"off"`] / direction or purpose override).
  - Save mode (§5.5): `Update in place` (`Fixes a mistake. History reads as the updated relationship.`) vs. `Record a change from now` (`Ends the current relationship now and starts a new one, keeping earlier history as it was.`) + optional `Share a note to Journal` (default off; audience `Only us`).
- **Row "More" on the web (R2d2b), words beyond the catalogue above** (Android's row editor uses
  the same): the sheet is titled `<A> and <B>` under the type's name; a switch `Uncertain` (the
  profile row then reads `Uncertain`); the condition's controls `Who`, `Is in` (fronts), `Any
  layer` and the layers, `Between` / `And` with day chips `Mon`…`Sun`, `Always active.` when
  there is none, `All of these have to be true.` for several, buttons `Add who is here` / `Add a
  time` / `Remove condition`, and for a stored condition with `any`, `not` or `anyone`: `This
  condition has parts that can't be changed here. It stays as it is unless you remove it.`
  Problems: `Choose who has to be here.` · `Choose both times.` · `Choose at least one day.`
  Override choices beyond the four: `Choose where` (`one_shown` scopes), `Choose for each`
  (`present`, one four-state choice per purpose), and a stored value the list has no name for
  shows as `Different each way` (kept unless changed). Effect groups are headed `Chats &
  speaking`, `<Fronting> & presence`, `Display`. The live preview (§6.3 sections, headed `What
  this relationship does` for `sentences`) shows `incomplete_warning` and `uncertain_warning`
  exactly as core returns them. Other states: `This relationship doesn't fit its type, so it
  does nothing. Change the type first.` (`blocking_rows`), `Couldn't work out what this changes,
  so it can't be saved yet. Close this and try again.`, `This relationship changed on another
  device. Open it again.`, `This can't be changed right now. Connect to your server and try
  again.` (no `ident4` grant). `Record a change from now` is offered only while the row is in
  force; when the row started or ended between the screen opening and Save, Save writes nothing
  and says `This relationship started or ended while this was open. Open it again.`. A change too
  large to send in one piece (a unit over `sync::UNIT_MAX_BYTES`, refused by `createUnit` before
  anything is added, `too_large`, SYNC §6.5) says core's `sync::UNIT_TOO_LARGE_TEXT` exactly: `This
  change is too large to send in one piece. Make the text in it shorter and try again.` The sheet
  stays open with the draft. A recorded change keeps the row's explicit clears (`null`) on the new
  row, as a dual replacement does. The Journal note is drafted as `<A> and <B>'s relationship changed: <Type>.` A
  relationship that ended is listed under `Ended` with its dates. "More" is offered only for a
  relationship between two of the account's own members.
- **Dual sheet:** derives its active-effects summary dynamically from the Dual type's current effects via `R2p`'s `identity::explain`, replacing step 1's `"Coming in a later update"` banner. Web (R2d2b): a disclosure `What this dual does` lists core's sentences, `incomplete_warning` when set, and the footer, and nothing of its own (D-443): core's sentences for a row name its first and last end, so with three or more alternates the sheet's list of who is in the dual is what names the rest. The row it reads is the one Save writes: a replacement keeps the leading row's condition and its explicit clears (`null`), which a later "follows the type" would otherwise widen. Because it carries them, a replacement waits for the `ident4` grant: without it Save is off and the sheet says `This can't be changed right now. Connect to your server and try again.` (web and Android alike; a new dual and End do not wait). A replacement too large to send in one piece says the same sentence as More above.
- **Chat info › Advanced › Exclude members (§5.7, D-264):**
  - DM / shared space helper: `Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list.`
  - Internal chat helper: `Hides this chat from your lists while any excluded member is here.`
  - Inseparable / thread notes: `Also excludes <Luna> (excluded together with <Lune>).` · `Also inherits exclusions from #<parent>: <names>.`
- **Subsystem sheet › Advanced › More (§5.6):** the 7 switches of `IDENTITY.md` §5.6 (default on: side, parts see/speak in subsystem's chats, 1-level profile posts on own devices; default off: parts' chats come with subsystem, subsystem speaks in parts' chats, shown as fronting with subsystem, parts count for purposes).
  - Another relationship decides: `<M>'s relationship with <Group> decides this. Remove it to use these switches.` + `Open relationship`. `<Group>` is the row's explicit target first, then its ends.
  - Unlinked meanwhile: `<M> isn't linked to <Group> right now. Choose the subsystem again to use these switches.`
- **Settings › Advanced › What counts as fronting (D-260):** the account's layers, 1 to 16. Before saving a value without Fronting or Co-conscious, one line per device that lacks `ident1`: `<Phone> will be read-only and keep showing these chats until it updates Chorus.`
- **Waiting for you & Trash (I2, §8.5–§8.7, D-262):**
  - Notification: `<N> changes from <Device> are waiting for you`
  - Reasons:
    - Concurrent remap: `Sent offline at the same time as another remap touching <names>.`
    - Late remap: `Sent offline for <date>, before <N> switches naming <names>.`
    - Lineage: `Recorded as <Kit> after <Kit> became <Kb and Kc>.` / `Recorded as <Kai> after <Kai>'s lineage ended.`
  - Actions: `Apply all` · `Apply <Device>'s` · `Discard all` (`Keep the last online state and set these aside in Trash?`) · `Apply` · `Apply up to this remap` · `Place this change` · `Set aside` (for a held remap with companions: `Keep companion edits staged` / `Release companion edits` / `Undo companion edits`) · `Delete forever` (`Delete this unsaved change forever? This can't be undone. It was never part of your history.`).
  - Trash section: `Set-aside changes` (`Restore` returns to `Waiting for you`).
- **Maintainer (`I3m`, §4.5):**
  - Remap sheet (when an entry is `ended`): `Temporary maintainer (optional)` — `Keeps private chats open instead of closing them. Doesn't take over relationships.`
  - Chat info: `Kept open by <Maintainer> after <Kai>'s remap.`

---

## 7. Wasm budget baseline (D-524: 560 KB gz; raised to 640 KB by D-542)

Measured from existing deploy-5 build artifacts on disk (no build run):

- Shipped `chorus_wasm_bg.wasm` (post-`wasm-bindgen`/`wasm-opt`, `web/dist/assets/chorus_wasm_bg-Za5XmdIV.wasm`): **1,704,556 B raw (1,664.6 KB), 524,322 B gz9 (512.0 KB)** — **~48.0 KB gz headroom** under D-524's 560 KB gz (573,440 B) limit.
- Pre-bindgen Rust target (`chorus_wasm.wasm`, deploy 5): **1,939,242 B raw (1,893.8 KB), 545,995 B gz9 (533.2 KB)** (`chorus-target-i3f`: 524.5 KB gz9).
- **Required checkpoint:** Re-measure shipped `chorus_wasm_bg.wasm` gzip size at the end of **`R2r`** (before designing `R2p` and `I2a2a` bindings), sharing JSON structs and avoiding extra serde monomorphizations or regex dependencies.
