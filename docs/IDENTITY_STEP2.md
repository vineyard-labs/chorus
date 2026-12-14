# Identity step 2 — custom relationships, effects, holds and release

Companion specification to [IDENTITY.md](IDENTITY.md) §13.2 for **D-533 to D-535** (owner,
2026-12-13). Owns the step 2 slice table, dependencies, deploy pairings, D-443 choke points and
scans, the effect-change preview contract, the exact owner-facing copy (web and Android), and the
`D?` / `Q72` placeholders awaiting reservation.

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
    live relationship uses it (matching `ProfileRelationships.svelte:203`).
  - **No `identity.hold_late` in step 2:** Late offline switch clash holds remain in **I6 (`ident6`)**.
  - **Fixed point (D-181):** Only I6 layer following iterates; every relation closure in step 2 is
    monotone (zero rounds even on deep cyclic relations, scope-specific `off` and overlapping
    pairs), `one_shown` is a finite suppression pass, the pre-I6 whole-front cycle cut stays
    unchanged, and `check_write` starts with I5/I6 when cycles can unsettle.

### Decisions to reserve (`D?` placeholders — orchestrator assigns numbers)

| Placeholder | Title & text |
| --- | --- |
| **`D?_exact_caps`** | **Exact-name capabilities and frozen meanings (amends D-185; `IDENTITY.md` §11.1–§11.2).** `hello.caps` and `account.needs` use exact capability names (`needs ⊆ caps`, `chorus_core::sync::gates_met`), not a cumulative single-highest level, because track I slices ship out of numerical order (`ident2` in step 1; `ident4`, `ident1`, `ident3`, `ident4m` independently in step 2). **Frozen rule:** a capability name and an op kind's payload version `v` are frozen at their first client release; any feature shipped in a later deploy takes a new capability name or a new `v` (`front.change` v2 = I2 `history_only` `replaces` under `ident3`; I6 multi-layer/locks/blends takes `front.change` v3 under `ident6`; maintainer takes `ident4m`). Safe for deploy-5 clients, which already state exact `ident2`. |
| **`D?_sparse_override`** | **Sparse per-row effect overrides wire contract (`IDENTITY.md` §1.4, §5.2).** In `relationship.set` v2, an **absent** effect key (or absent direction/purpose key inside it) inherits from the row's type; an explicit **`null`** defers that direction/purpose to lower-priority relations (ignoring the type's value); explicit **`false`** vetoes lower-priority relations (`off`). Directed effects merge per direction (`forward` / `back`); `present` merges per purpose (and per direction inside each purpose), with `present: "off"` vetoing all five purposes unless a row explicitly overrides a single purpose over a type-wide `off`. No deployed client writes row effect overrides today, so no stored data changes; pinned by cross-language fixtures. |
| **`D?_d532_all_one_shown`** | **Generalize D-532 co-heir non-suppression to every `one_shown` type (`IDENTITY.md` §5.4.1).** Skipping pairs whose ids came from one expanded **member** end (split or shared remap) applies to every `one_shown` row (Dual, custom types, and Duality if kept), not only Dual. Distinct members expanded from a **group** end are unrelated members and still compete normally under `one_shown`. |
| **`D?_step2_before_e3`** | **Step 2 ships ahead of E3/E4 (amends D-203, parallel to D-520; `IDENTITY.md` §13).** Every new field step 2 introduces (relation flags/effects/priority/conditions, `time_rules`, exclusions, held-op resolutions, `holds_on`, per-subsystem overrides, provenance) is structurally plain even after E3 (§3.2); names, notes and Journal announcements reuse existing v1 fields sealed later by E3/E6. `remap.create.note`, front `annotation`s (I6), `view.rule` (I7) and sealed E4 `card.set` selectors still wait for E3/E4. |

### Open owner question

- **Q72 (already in `docs/OPEN_QUESTIONS.md`):** Keep **Duality** beside **Dual**, or ship **Dual**,
  **Equivalent**, **Overseer** and **Contains** as the four starter templates?
  - **Recommended default:** Ship the four templates (Dual, Equivalent, Overseer, Contains) and
    drop Duality as a separate built-in template (a pair-only non-`present` duality is easy to make
    in the custom type editor).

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
| **Per-subsystem switches (`S1a`, `ident1`)** | **Step 2** | D-533 makes subsystems templates over the one engine; Contains overrides must work alongside custom row overrides. Includes D-260 `identity.fronting_layers` and keeps 1-level own-device `posts` (D-441, D-452). |
| **Maintainer for ended remaps (`I3m`, `ident4m`)** | **Step 2** | Zero migrations (`remap.maintainer_id` exists in 0042), zero external release work; distinct frozen capability `ident4m` lets it deploy with or after `ident4` without mutating `ident4`. |
| **Merged tallies & reaction counts (`I3g`, §4.9)** | **After step 2** | Needs server-derived per-viewer open-poll tally views, closed-poll external partition freezing (D-136) and `merged_heirs` in the release journal; orthogonal to D-533..D-535. Step 1 already stores `counts`. |
| **Sharing a remap with friends (`I3x`, §4.8)** | **After step 2** | Reuses `R2f2`'s `identity_release` journal to add dated `(read × written)` plain selectors on every external card/post/message/search/export/notification surface and external closure notices. |

---

## 3. Slices, dependencies, waves and deploy pairings

Each slice is sized for **one writer round**. Migration numbers (`0044+`) are reserved from the
orchestrator's ledger when each branch opens.

| Slice | Brief | Size | What | Sections | Needs | Parallel with | Split & Gate |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **R2a1** | `identity-r2a1.txt` | M–L | Core engine fixes (reciprocal units before greedy exclusivity; discard ended member ends at eligibility; `inseparable: false` priority resolution before closure; 1-level `access::profile_posts` per D-441), sparse `Effects::merged_over` (`D?_sparse_override`), D-532 on all `one_shown` member ends (`D?_d532_all_one_shown`), replay-derived creation/link provenance (`created_seq`, `created_hlc`, `link_hlc`, `link_op_id`, `pref.op_id`), single `sync::needs_for` choke point + `CAP_IDENT1`/`3`/`4`/`4M`, unlock `see_messages` & templates (`Equivalent`, `Overseer`, `Duality` if Q72), widen `acting()` to `Acting::All`, `PROJECTION_VERSION` bump (D-195) | §1.4, §3.2, §3.6, §5.1–§5.4.1, §11.1 | I3f | I2a1 | Core + Server migration `M_rel_prov`; `ident4` |
| **I2a1** | `identity-i2a1.txt` | M–L | Pure core `identity/held.rs` account-prefix ingest ledger (concurrent & late remaps, old-id `lineage` front ops, `never_applied` D-262 test, immutable account-scoped `T_held` via `identity.holds_on = true` with later `false` ignored, pre-cutover evidence rule without re-judging, prior-split cutover), explicit event-version dispatch in `op.rs` (never generic `patch_version` on `front.review_resolve` or `front.change`: v2 frozen to `held:` / `history_only` single-layer `replaces`; I6 takes `front.change` v3; v1 smuggling refused), held mask + selected replacements in `front_history`/`front_projection`, per-device `AppendGuard`, `PROJECTION_VERSION` bump, `fixtures/identity/held/` | §1.6, §3.1–§3.2, §4.3, §4.10–§4.11, §8 | I3f | R2a1 | Core; `ident3` |
| **R2a2** | `identity-r2a2.txt` | M–L | Server `access/identity.rs` loads types, relations, `relation_end` (with provenance) & `member_subsystem:` op id; **one legacy-equivalence proof** across all three `ChatReader`/`CurrentView` paths (`visible`, `kept_chat_rule`, `front_and_audience_front`/`audience_readers`, covering Dual, `see_messages`, Contains overrides & narrowed `fronting_layers`, keeping 4b/4c strictly for `policy_on`); route `activity`, `fronts`, `messages`, `reading`, `perms`; `access/reference` + `access_differential` + cross-account `see_messages` fixture (a63); full replay-predicate `ident4` backfill via `sync::needs_for`; `seal/classes.rs` & D-443 scans + caller matrix | §2, §5.8, §10.1 (a47, a49, a55, a63), §11.1 | R2a1 | R2r, R2b | Server; `ident4` |
| **R2r** | `identity-r2r.txt` | M | Device resolver exports in `chorus-wasm` and `chorus-ffi`: `identityResolve` (stages 1–4: `counted`, `chatAccess`, `maySpeak`, `side`, 1-level `profilePosts`, `audience`, `listed`, `shown`, `hidden_lists`, `hidden_fronts`, `dualGroups`, `closedCycles`, `nextExpiryMs`), `relationTemplates`, `needsForOps`; 3-runtime fixtures; **measure shipped `chorus_wasm_bg.wasm` gzip size** vs D-524 (560 KB gz) before R2p/I2a2 | §1.3, §5.4.1, §11.5 | R2a1 | R2a2, R2b | Core + Wasm + FFI |
| **R2b** | `identity-r2b.txt` | M | `system.set` v2 (`time_rules`, D-200) + migration `M_time_rules` + `PROJECTION_VERSION` bump; `identity/condition.rs` (presence & system-time AST/validator/evaluator, no `state` ends until I6, `next_time_bounds` for `identity_cache` + client expiry + release jobs); `time_rules` written on every timezone edit & auto-extended when < 90 d remain before `covered_until`; `ingest::foreign_reference` on condition ids; `access/reference` + `access_differential` + `seal/classes.rs` | §1.2, §1.7, §3.2–§3.3, §5.2–§5.3, §9.2 | R2a1 | R2a2, R2r | Core + Server; `ident4` |
| **R2c** | `identity-r2c.txt` | M | Chat exclusions (§5.7, D-189, D-264): `pref.set chat_exclude:<channel>` validation (own members, `null` reset accepted) & `ident4` via `needs_for`; hard D-098 & D-264 space enforcement (`inseparable` closure, thread inheritance, recorded-`here`-only); soft internal hiding; Chat info › Advanced exclusion editor (web + Android) routed through `R2r`'s `identityResolve`; `access/reference` + `access_differential` + `access_callers` | §2, §5.7–§5.8, §10.1 (a55), §11.1 | R2a2, R2r | R2p, R2f1 | Core + Server + Web + Android; `ident4` |
| **R2p** | `identity-r2p.txt` | M | Core `identity/explain.rs` (terminology-aware sentences) + `identity::preview::impact` (`preview_type_change`, `preview_relation_change` in wasm/UniFFI): hypothetical "while A is here" + edge/reach + per-member kept/speaker/audience eligibility + purpose pools; separate counts for all non-deleted / active / conditional-or-future / partial / full overrides; covers shape changes; updated `remap::preview`; 3-runtime fixtures | §1.5, §4.6, §5.2–§5.4.1 (D-534, D-535) | R2b, R2r | R2c, R2f1 | Core + Wasm + FFI |
| **R2f1** | `identity-r2f1.txt` | M | Core `expand::one_shown_external(r, surface)` (`Reveal` & `Directory` lead half, viewer-eligible released structure only, private remaps excluded before claims, hidden-end/hidden-condition filtering, D-532) + pure `identity::release::plan` (last-row deletion/expiry/privatization cleanup, per-cause/per-front floors & persisted draws, time-only boundaries, latest-due path join, D-531 loss-only preservation); fixtures | §1.6, §5.2, §5.4.1, §10.2 | R2a1, R2b | R2c, R2p | Core; `ident4` |
| **R2f2** | `identity-r2f2.txt` | M–L | Migration `M_identity_release` (`identity_release_viewer`, `identity_release_space` + held-remap companion staging, registered in `data_locations.rs`, NOT `project::DERIVED`); single `identity_release.rs` module owning staging, atomic commit (snapshot + views + validators before emission) & the ONE external relation/profile reader (`visible_relations` / `released_view`) for `profiles`, `posts`, `spaces`, `blobs`, `notifier`, `space_fronts`, `app/jobs` (no broad `profiles.rs` allow-list!); privacy a48, a54, a56 & reveal property test | §1.6, §5.2, §10.1–§10.2 | R2a2, R2b, R2f1 | S1a, I3m | Server; `ident4` |
| **R2d1** / **R2e1** | `identity-r2d1.txt` / `identity-r2e1.txt` | M each | Acting effects wiring & `ident4` statement on **Web** (`R2d1`) / **Android** (`R2e1`): route chat lists, local search, composer speakers, default speaker, `@front`, read marks, bubble `side`, `see_messages` (with Message info reason), `shown` ("with Y"), `listed` (`"Overseer: Dawn"`), 1-level `posts` (D-441) and client `nextExpiryMs` timer/resume refresh through `R2r`; Dual sheet dynamically describes active effects; clients state `CAP_IDENT4` | §1.4, §5.4.1, §5.8, §11.1 | R2a2, R2b, R2c, R2r, R2f2 | each other, I2a2 | Web ∥ Android; state `ident4` (**Deploy #1**) |
| **R2d2** / **R2e2** | `identity-r2d2.txt` / `identity-r2e2.txt` | M–L each | Custom type editor & row editor on **Web** (`R2d2`) / **Android** (`R2e2`): Basic extends existing Types sheet (name, symmetric/inverse, colour, icon; Delete disabled while in use; "Effects and rules" hidden unless Advanced is on); Advanced (`Members › Advanced › Relationships`, Type editor › "Effects and rules", Row › "More"): starter templates, shape, effects (`see_messages` warning), priority, live `impact` preview (D-534/D-535, terminology-aware, conditional/future/partial overrides, qualified privacy footer when `others` selected), row condition builder + automatic `time_rules` write/renewal (<90d), D-261 uncertain warning, per-row overrides, technical/semantic save + optional Journal post (§5.5) | §5.1–§5.5, §13 (D-533..D-535) | R2d1/R2e1, R2p | each other, I2b, I2c | Web ∥ Android; uses `ident4` |
| **S1a** | `identity-s1a.txt` | M | Per-subsystem switches & `ident1`: §3.6 lazy `member_subsystem:` → `contains:<m>` materialization (ONLY pref copies carry `migration_source`; explicit link/unlink dual-writes WITHOUT `migration_source`); `CAP_IDENT1` via `sync::needs_for` (Contains overrides, non-legacy Contains rows, `identity.limit`, narrowed `identity.fronting_layers` accepting `null` reset); `SubsystemSheet` › Advanced › "More" switches (with `preview_relation_change`); `Settings › Fronting` › "What counts as fronting" (D-260) + Android `Counted.fronting` unification; 1-level own-device `posts` wired to Posts/Replies tabs & counts (D-441, D-452); web + Android state `CAP_IDENT1` | §1.4 (D-260), §3.6, §5.6, §5.9, §11.1 | R2a2, R2r, R2p | R2f2, I3m | Core + Server + Web + Android; `ident1` (**Deploy #2**) |
| **I2a2** | `identity-i2a2.txt` | M–L | Server held framework: migration `M_identity_held` (`front_held` + `identity_ledger_checkpoint`, in `project::DERIVED` + `data_locations.rs`); filter **all** lineage inputs (`remap::load`, `lineage::from_projection`, `from_device`) through the held ledger; header-first companion staging in `identity_release` (closing a51–a53 on held remaps, supporting `companion_action: "release"`); `front.review_resolve` → `Touch::ConfigAndPresence`; `fronts.rs` `CACHE_VERSION` 1 → 2; released-cause list in `ingest.rs`; whole-group transactional D-262 `erase` reusing `purge.rs` + `data_locations.rs` + scrub (`D-457`/`458`/`462`); wasm/UniFFI `heldItems`/`canEraseHeld`; `access/reference` + `access_differential` | §4.10, §8.3–§8.7, §10.1 (a50–a53) | I2a1, R2a2, R2f2 | R2d1, R2e1 | Server + Wasm + FFI; `ident3` |
| **I2b** / **I2c** | `identity-i2b.txt` / `identity-i2c.txt` | M each | Held changes UI on **Web** (`I2b`) / **Android** (`I2c`): Fronting › History "Waiting for you" + badge + notification (concurrent/late remaps, `lineage` placement auto-configuring legacy Body `front.define` if needed before `history_only` `replaces`, Apply all / Apply \<Device\>'s / Discard all); Trash › "Set-aside changes" (Restore, D-262 Delete forever); remap sheet writes header-first batch + `identity.holds_on = true` (and `ident3` client writes `identity.holds_on = true` before its first write on a prior-split account); web + Android state `CAP_IDENT3` | §4.10, §8.5–§8.7 (D-262) | I2a2 | each other, R2d2, R2e2 | Web ∥ Android; state `ident3` (**Deploy #3**) |
| **I3m** | `identity-i3m.txt` | S–M | Maintainer for ended remaps (§4.5): core + server + web + Android `remap.maintainer` on chats, member lists, sticky speakers & notify rules (`Reason::Maintainer`, never relation ends or compositions); single `access::identity::maintainer_for` choke point; gated on its own frozen capability **`CAP_IDENT4M`**; optional temporary maintainer picker on remap sheet when an entry is `ended`; Chat info line | §4.5, §4.6, §11.1 | I3f, R2a2, R2r | R2f2, S1a | Core + Server + Web + Android; `ident4m` (**Deploy #4** or bundled with #1) |

### Waves

- **Wave 1** (after I3f): `R2a1` ∥ `I2a1`
- **Wave 2:** `R2a2` ∥ `R2r` ∥ `R2b`
- **Wave 3:** `R2c` ∥ `R2p` ∥ `R2f1`
- **Wave 4:** `R2f2` ∥ `S1a` ∥ `I3m`
- **Wave 5:** `R2d1` ∥ `R2e1` ∥ `I2a2`
- **Wave 6:** `R2d2` ∥ `R2e2` ∥ `I2b` ∥ `I2c`

### Deploy pairings (authoritative — must match `IDENTITY.md` §13.2)

Because capabilities are exact names with frozen meanings (`D?_exact_caps`), step 2 ships in up to
**four clean, independent deploys** (never enabling a new client writer before the server supports
its capability):

1. **Deploy #1 (`ident4` — acting Duals, custom engine, conditions, exclusions, external `others` release & a48):**
   Server `R2a1` + `R2a2` + `R2b` + `R2c` + `R2f1` + `R2f2` **together with** Web `R2d1` and
   Android `R2e1` (both stating `CAP_IDENT4`). Editors (`R2d2` + `R2e2`) can ride in Deploy #1 or
   ship immediately after as a pure client/UI follow-up with no capability change.
2. **Deploy #2 (`ident1` — per-subsystem switches & D-260 `fronting_layers`):**
   `S1a` server + Web + Android stating `CAP_IDENT1` together.
3. **Deploy #3 (`ident3` — I2 held changes):**
   Server `I2a1` + `I2a2` **together with** Web `I2b` and Android `I2c` stating `CAP_IDENT3`.
4. **Deploy #4 (`ident4m` — maintainer for ended remaps):**
   `I3m` server + Web + Android stating `CAP_IDENT4M` together (may also bundle into Deploy #1).

---

## 4. D-443 choke points, concrete scans and caller matrices

Every rule below has **one** function, **one** concrete source-scan test with a planted-bypass
assertion, and a **caller matrix**:

| Rule | Single choke point | Concrete scan patterns banned outside it | Caller matrix |
| --- | --- | --- | --- |
| Capability derivation | `chorus_core::sync::needs_for` (server wrapper `accounts::sync_needs`) | `add_need(` outside `accounts::sync_needs` | `tests/version_gate.rs` (projection, rebuild, backfill migration, upgrade warnings, reference evaluator) |
| Acting set | `chorus_core::identity::acting` | Existing `acting_is_decided_only_at_live_rows` + ban `reltype:dual`/`reltype:contains` type-id checks for effects outside `relations.rs`/`expand.rs` | `chorus-core/tests/identity.rs` |
| Condition evaluation & time bounds | `chorus_core::identity::condition::{eval, next_time_bounds}` | `.condition` / `["condition"]` evaluation reads outside `identity/condition.rs`, `op.rs`, `project.rs`, `ingest.rs`, `preview.rs`; ban `chrono`/OS tz in `chorus-core` | `fixtures/identity/effects/conditions.json` (Rust, wasm, UniFFI, server) |
| Server relation & exclusion access | `crates/chorus-server/src/access/identity.rs` (`ChatReader`, `policy_walked`, `present_pool`, `audience_readers`, `maintainer_for`) | `FROM relationship` / `FROM relationship_type` / `FROM relation_end` / `"chat_exclude:"` outside `access/identity.rs`, `identity_release.rs`, `ingest.rs`, `project.rs`, `exports.rs`, `data_locations.rs` (**no broad `profiles.rs` exemption!**); `maintainer_id` outside `access/identity.rs`, `remap.rs`, `project.rs`, `exports.rs` | `tests/access_callers.rs` (search, context, cards, blobs, writes, pings, `@front`, default author, sticky speakers, maintainer, D-264 space exclusion) |
| External relation & `others` visibility | `crates/chorus-server/src/identity_release.rs` (`visible_relations`, `released_view`) + core `expand::one_shown_external` | Reading `one_shown` or raw `relationship` rows in `profiles.rs`, `posts.rs`, `spaces.rs`, `blobs.rs`, `notifier.rs`, `space_fronts.rs` | `tests/privacy_audit.rs` (a48, a54, a56) + `follower_surfaces_only_change_at_reveal_times` |
| Client effect & preview logic | Core exports `identityResolve` & `identity::preview::impact` | Reading `.see` / `.act` / `.present` / `.see_messages` / `.inseparable` on relationship rows in `web/src` and `android/app/src` outside the thin identity bridge & type/row editor form state | Web Vitest + Android JVM conformance suites |
| Held ledger & lineage filtering | `chorus_core::identity::held::{fold, filter_lineage}` + server `held.rs` | Direct `FROM front_held` status checks outside `held.rs` / `project.rs` / `exports.rs`; `Event::from_op` on `"front.review_resolve"` in `ingest.rs` | `tests/identity_held.rs` (ingest, projection, `remap::load`, `CurrentView`, `notifier`, `space_fronts`, `erase`) |
| Plain-key & table registry | `seal/classes.rs` + `data_locations.rs` + `project::DERIVED` | Existing schema & `seal/classes` exhaustiveness tests cover `chat_exclude:`, `identity.fronting_layers`, `identity.limit`, `identity.holds_on`, `system.time_rules`, `front.review_resolve` v2, `front.change` v2 `replaces`, `identity_release_*`, `front_held`, `identity_ledger_checkpoint` | `tests/purge_stores.rs` + `backup::verify_rebuild` |

---

## 5. Effect-change preview contract (`identity::preview::impact`)

One pure core function `chorus_core::identity::preview::impact(cfg, moment, chats, change, names,
terminology) -> ImpactPreview` (exported as `identityPreviewType` and `identityPreviewRelation` in
wasm and UniFFI):

1. **Situational, not "right now" (D-535):** Computes before vs. after diffs over:
   - stage-3 resolved edges and reachability graphs (`see`, `act`, `see_messages`, `inseparable`,
     `side`, `shown`, `listed`, `posts`, all five `present` purposes, `one_shown` scopes),
   - **per-member potential chat eligibility** (evaluating `kept`, `speakers`, and `audience` as if
     each affected member were here — so turning on `see` for Ember → Kai reports that Ember will
     see Kai's chats *while Ember is here* even if Ember is currently away or Kai is already here!),
   - **currently active purpose pools** at `moment` (noting if anyone currently here immediately
     changes).
2. **Row accounting (separate counts, never conflated):**
   - `total_rows`: all non-deleted rows using the type,
   - `active_now`: rows currently in force with true conditions and not set aside,
   - `conditional_or_future`: rows with a currently false condition, future `since_at`, or currently
     set aside by exclusivity (each explained separately, e.g. `"When <condition> holds, ..."` or
     `"Starting <date>, ..."`),
   - `partially_overridden`: rows that override some changed directions/purposes while still
     inheriting others (included in affected diffs for the inherited parts!),
   - `fully_overridden`: rows whose overrides cover every changed effect (untouched by the save).
3. **Covers shape changes too:** Changing `arity`, `directional`, `reciprocal`, `transitive`, or
   `exclusive` runs through the exact same `impact` function before saving.
4. **Terminology-aware:** Takes the account's terminology substitutions (`member`, `system`,
   `front`, `fronting`, `switch`, `subsystem`, `DESIGN.md`) alongside names so generated sentences
   never hard-code words the account renamed.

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
- **Delete button (when any live relationship uses this type):** disabled, with helper text:
  `In use by <N> relationships. End or change those relationships before deleting this type.`
- **Primary buttons:** `Create type` / `Save` · `Cancel`

### 6.2 Advanced — Starter templates, Shape, Effects, Priority (D-533, D-534)

- **Starter templates** (`Members › Advanced › Relationships`):
  - **Dual** — `Alternates of one another. Only one shows at a time; they share chats, speaking, @front, reads and alerts.`
  - **Contains** — `A subsystem and the members inside it. Parts see and speak in the subsystem's chats.`
  - **Equivalent** — `Treated as the same member everywhere, including chats, @front, reads, alerts and exclusions.`
  - **Overseer** — `Looks over another member or group. Sees their chats and is listed beside them, without speaking for them.`
  - *(If Q72 keeps Duality)* **Duality** — `Two halves of one whole. Only one shows at a time; they share chats and speaking, while each fronts as themselves.`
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
    - `Read messages kept to them` (`see_messages`, D-265) — `<A> can read messages restricted to <B> while <A> is in a fronting layer.`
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

### 6.3 Plain-sentence preview before saving (D-534 & D-535)

#### New type (0 existing non-deleted rows) — inline preview card
- **Card title:** `What this type will do`
- **All effects off:** `Name only. Adding this relationship won't change who sees, speaks or fronts.`
- **With effects on** (rendered by `identity::explain`, terminology-substituted):
  - `"<From> sees <To>'s private chats while <From> is here."`
  - `"<From> can speak in private chats kept to <To>."`
  - `"<From> can read messages restricted to <To> while <From> is in a fronting layer."`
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
- **Who gains access** (omitted if empty; always phrased situationally):
  - `"While <Ember> is here, <Ember> will see <Kai>'s private chats (<3> chats: <#quiet>, <DM with @sam>, +1 more)."`
  - `"<Ember> will be able to speak in <1> private DM (<DM with @sam>)."`
  - `"While <Ember> is in a fronting layer, <Ember> will read messages kept to <Kai>."`
  - `"When <Kai> counts for @front, reads or chat alerts, <Ember> will count too."`
- **Who loses access** (omitted if empty):
  - `"<Dawn> will no longer see <Luna>'s private chats (<2> chats)."`
  - `"<Dawn> will no longer be able to speak in <1> private DM (<DM with @y>)."`
  - `"<Lune> and <Luna> will both be excluded from chats where either is excluded (<1> chat: <#general>)."`
- **Conditional or future changes** (omitted if empty):
  - `"When <condition summary> holds, <A> will see <B>'s private chats (<2> chats)."`
  - `"Starting <date>, <A> will see <B>'s private chats (<2> chats)."`
- **Display and lists** (omitted if empty):
  - `"Only one of <Sol> and <Luna> will show at a time on your front card and in your member lists."`
  - `"Only one of <Sol> and <Luna> will show to friends (at your next normal reveal, if shared)."`
  - `"<Dawn> will be listed as \"<Overseer>\" on <Luna>'s profile."`
- **No access change line** (only when gains, losses and conditional changes are all empty):
  - `No member's chat or speaking access changes.`
- **Below-`ident4` device warning** (only when `sync::needs_for` reports `ident4` newly added and devices lack it):
  - `<Phone> will be read-only until it updates Chorus.`
- **Buttons:** `Apply to <N> relationships` (or `Save changes`) · `Back`

### 6.4 Row Advanced ("More"), Dual sheet, Exclusions, Subsystems, Waiting for you, Maintainer

- **Row Advanced ("More"):**
  - Uncertain warning (D-261, when uncertain AND row has any active effect): `Marked uncertain, but it still changes who sees and speaks: <sentences>. Turn off its effects below if you only want a label.`
  - Condition builder: `Only active when…` (`<Member/Group> is in <Front> (<Layers>)`; `Between <HH:MM> and <HH:MM> on <Days> (system time)`).
  - Per-row overrides: `Effect overrides for this relationship` (`Follows "<Type>"` / `Clear (defer to lower priority)` / `Off` / direction or purpose override).
  - Save mode (§5.5): `Update in place` (`Fixes a mistake. History reads as the updated relationship.`) vs. `Record a change from now` (`Ends the current relationship now and starts a new one, keeping earlier history as it was.`) + optional `Share a note to Journal` (default off; audience `Only us`).
- **Dual sheet:** derives its active-effects summary dynamically from the Dual type's current effects (e.g. `Active effects: <sentences from identity::explain>. Edit in Advanced ›`), replacing step 1's `"Coming in a later update"` banner.
- **Chat info › Advanced › Exclude members (§5.7, D-264):**
  - DM / shared space helper: `Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list.`
  - Internal chat helper: `Hides this chat from your lists while any excluded member is here.`
  - Inseparable / thread notes: `Also excludes <Luna> (excluded together with <Lune>).` · `Also inherits exclusions from #<parent>: <names>.`
- **Subsystem sheet › Advanced › More (§5.6):** the 7 switches of `IDENTITY.md` §5.6 (default on: side, parts see/speak in subsystem's chats, 1-level profile posts on own devices; default off: parts' chats come with subsystem, subsystem speaks in parts' chats, shown as fronting with subsystem, parts count for purposes).
- **Waiting for you & Trash (I2, §8.5–§8.7, D-262):**
  - Notification: `<N> changes from <Device> are waiting for you`
  - Reasons:
    - Concurrent remap: `Sent offline at the same time as another remap touching <names>.`
    - Late remap: `Sent offline for <date>, before <N> switches naming <names>.`
    - Lineage: `Recorded as <Kit> after <Kit> became <Kb and Kc>.` / `Recorded as <Kai> after <Kai>'s lineage ended.`
  - Actions: `Apply all` · `Apply <Device>'s` · `Discard all` (`Keep the last online state and set these aside in Trash?`) · `Apply` · `Apply up to this remap` · `Place this change` · `Set aside` · `Delete forever` (`Delete this unsaved change forever? This can't be undone. It was never part of your history.`).
  - Trash section: `Set-aside changes` (`Restore` returns to `Waiting for you`).
- **Maintainer (`I3m`, §4.5):**
  - Remap sheet (when an entry is `ended`): `Temporary maintainer (optional)` — `Keeps private chats and lists open instead of closing them. Doesn't take over relationships.`
  - Chat info: `Kept open by <Maintainer> after <Kai>'s remap.`

---

## 7. Wasm budget baseline (D-524: 560 KB gz)

Measured from existing deploy-5 build artifacts on disk (no build run):

- Shipped `chorus_wasm_bg.wasm` (post-`wasm-bindgen`/`wasm-opt`, `web/dist/assets/chorus_wasm_bg-Za5XmdIV.wasm`): **1,704,556 B raw (1,664.6 KB), 524,322 B gz9 (512.0 KB)** — **~48.0 KB gz headroom** under D-524's 560 KB gz (573,440 B) limit.
- Pre-bindgen Rust target (`chorus_wasm.wasm`, deploy 5): **1,939,242 B raw (1,893.8 KB), 545,995 B gz9 (533.2 KB)** (`chorus-target-i3f`: 524.5 KB gz9).
- **Required checkpoint:** Re-measure shipped `chorus_wasm_bg.wasm` gzip size at the end of **`R2r`** (before designing `R2p` and `I2a2` bindings), sharing JSON structs and avoiding extra serde monomorphizations or regex dependencies.
