# IDENTITY.md review triage (2026-11-15, claude-fable-5.2, lane A)

Gemini 4 Argon (High, via Antigravity) reviewed the draft `docs/IDENTITY.md` (branch
`t3/identity-model-design-i0`, 4dc2dbc) read-only on 2026-11-15, in three parts. The full texts (29
findings) are not committed: `F:\DunBuild\revisit-scratch\reviews\identity-part1.md` (§0 to §3),
`identity-part2.md` (§4 to §6), `identity-part3.md` (§7 to §11, §13). A finding is named by part
and number, as `2.4`.

**Confirmed** = I read the section (and the code where one is named) and the finding follows.
**Partly** = some of it holds. **Not checked** = only the review says so; the revision checks it
first. I0b revision outcomes below replace the initial verdicts; build and runtime checks remain
for the implementing slices. Only the three permitted documentation checks run in this checkout.

## Rated "blocks building" by the review

| # | Finding | Verdict | Notes |
| --- | --- | --- | --- |
| 1.1 | Φ₃ (`one_shown`, §1.6) has an "unhide" step, so two ordinary rows sharing a member (A–B at a higher priority, B–C with C absent) flip B between hidden and shown every round and are reported `Unsettled` | Fixed in §1.6: held; one suppression pass over priority-resolved pairs, no unhide or false Unsettled | The same rule answers 2.5 and 2.7; finite ordered pairs prove termination |
| 1.2 | "Config ops are judged in `seq` order … at its `received_at`" (§1.6): presence at that time can be changed by a later backdated or amended switch; fields are won by HLC, not `seq`; `Config` includes chats from space scopes a windowed device may not hold | Fixed in §1.6: partly; complete account-prefix ingest ledger freezes presence, resolutions and LWW field winners | Seq is judgment order, not field precedence; chats excluded; missing stamps and tentative local ops specified |
| 1.3, 3.10 | "A v2 op carries only what is new in v2. `validate_new` refuses a v1 field in a v2 op" (§3.1) against `front.change` v2 and `front.review_resolve` v2 (§3.2), which carry their v1 fields. Also: an old core skips a v2 op as opaque, so §7.1's claim that old readers still see the switch through `layer_id` is false | Fixed in §§3.1/7.1: held; full v2 events exempt from sparse entity patches, no claim that an old core projects them | Also fixed annotation coordinates and view.active in §3.2; §§12–15 rederive examples, order gates and list amended decisions |
| 2.1 | `lineage::resolve` (§4.2) sets `recorded_as` inside the loop and only when `written_at ≥ effective_at`: a second remap overwrites it with the intermediate member, and a record from before a remap read as its heirs gets none. §4.4 promises "the original is always inspectable" | Partly: provenance bug held, fixed in §4.2 (original id after fold). until_at already explicitly bounded query time; retained, illustrated and flagged for owner | Chained and pre-remap reads retain original; no permanent epoch transfer inferred |
| 2.4 | §5.3 expands a group end to its members in step 1, before the `exclusive` test of step 2, and Contains is `exclusive` (§5.4): a part can be in one subsystem only, against R05. The per-member wording is also ambiguous on a chain of rows | Fixed in §5.3: held; greedy unexpanded-endpoint reservation before expansion, with creation-seq order and overlap-chain result | Parts may belong to several subsystems; a rejected row reserves nothing. Folded in 4c7f4df; its end wording alone still expanded groups too early |
| 3.1 | The `late` test (§8.2) has no time window, and ops the server makes for a token (`POST /front/switch`) carry `seen_seq: 0` (`ingest.rs:650`), so every token switch is held once any device has ever switched | Fixed in §8.2: held; serialized server/token creation takes current scope seq, not zero | Checked ingest.rs::make_op/op_as and existing SYNC §5.7 |
| 3.5 | A purpose-pool row keeps all of an entry's `layer_ids`, and a follower view shows the subject "in the first of its layers the ceiling allows" (§7.1): a follower sees someone appear in a granted layer when they in fact entered one that is not granted or not notified | Fixed in §§7.1/7.5: held for layer leakage; trim purpose memberships then viewer grants before assembly | The review overstates layer-specific primary: R01 makes it per front; hidden followed contributions nevertheless donate no metadata |
| 3.6 | The lock register is read "as of L's HLC" (§7.3): an offline removal written before a lock, arriving after it, removes the locked member, and the lock then guards nothing | Fixed in §§7.3/8.2: held; unseen active locks clash irrespective of old human time/HLC, then write-prefix controls guard ordinary edits | Per-item apply bypasses only its own key |
| 3.7 | A relationship's condition may use `time` with `"zone": "device"` (§9.2), and relationship conditions run on the server and decide `unsettled` holds. Neither `Config` nor `Moment` has a time zone | Fixed in §§1.2/9.2: held; explicit persisted account offset schedule, no device zone or derived Who in relationship conditions | Core consumes versioned integer transitions; no OS timezone/clock dependency |
| 3.8 | The gate: `ident4` excludes "the shipped templates' unchanged values", but Duality, Equivalent and Overseer set effects unchanged; `chat_exclude:*` is listed under `ident1` and built in I4; and "its outbox waits and is pushed unchanged after the update" (§11.2) is not what the client does with `retry: false` (it marks the op rejected and never sends it again, `sync.rs:677-688`) | Fixed in §§11.1–11.2: held; default functional templates and exclusions require ident4, minimal gate precedes I1 overrides, upgrade rejections are relisted after caps prove recovery | Checked sync.rs rejection and replica.rs relist_unsent, including persisted outboxes |
| 3.2 | Putting remaps in `notifier::changes_policy` replans a pending reveal from the earlier switch time (sooner than allowed), and updates nothing when no reveal is pending; `front.lock` runs the switch and handover hooks and is then dropped as no change | Fixed in §10.2: held; policy restrictions and new identity facts have separate paths and due floors; full staged/released state equality includes stuck | Checked ingest.rs broad dispatch, notifier policy/only_states paths, space_fronts no-op comparison; lock cannot fire handover hooks |
| 3.3 | Applying a held switch through `front.review_resolve` plans its reveal from now and loses the switch's own time, time zone and `notify` (silent, extra delay) | Fixed in §8.5: held; released-cause list loads target time, timezone and notify constraints, not resolution defaults | Followers retain late-arrival rule; space status deliberately remains acceptance-based under D-160 |
| 3.4 | Held changes: an offline op earlier in human time than a later delta is not held; `late` changes when an earlier op is later held or released; the append guard misses a clash in a two-op batch; `unsettled` can only ever be discarded; `ended` lineage has no heir to record as | Fixed in §§1.6/4.10/8.2–8.6: held; prefix-final ledger, earlier-delta effects, per-device guards, rechecked apply/edit, ended placement, targeted locks and retract/unretract Trash paths | No original op rewritten; later resolutions change applied state, not its original ingest verdict |

## Rated "fix before the slice that needs it" or minor

| # | Finding | Verdict |
| --- | --- | --- |
| 1.4 | The `member_subsystem:` migration stamps the current HLC on the migrated row and so beats a newer edit made on an old device (§3.6) | Fixed in §3.6: held; migration is a pref-backed materialization with source provenance, never a new user clock |
| 1.5, 1.6 | Call sites missing from §2: `handover` (core and server), `feeds::Fronts`, `api_data::current_front`, `api_fronts`, three `activity.rs` paths; Android `ChatPresentation`, `ChatVisibility`, `LockFront`, `Model.current` | Fixed in §2: held; verified and listed handovers, feeds, current/history APIs, activity branches and four Android consumers; current app/http.rs, app/sync.rs, app/jobs.rs cited |
| 1.7 | `resolve` recomputes stages 1 and 2 for every chat scope, and the server would load the whole `Config` from SQL on every send | Partly: cited Scope/per-send SQL design is absent; §§1.2–1.3 already cache Config and query stage 4 lazily. Clarified cache keys, timed expiry and per-account reuse in §1.7; no measured violation established |
| 1.8 | `search_view::CurrentView::audience` "unchanged" leaves member-only messages unreadable to a remapped member's heirs | Fixed in §2: held for raw SQL/member-id checks; lineage-read lists without relation expansion, author filters and pre-LIMIT guards listed. Preserved unconfigured activity fallback; suggested see expansion rejected |
| 1.9 | `Relation.clock` is one HLC while the row merges per field; `FrontDef.purpose_layers` against v1's separate fields | Wrong for this draft: neither Relation.clock nor FrontDef exists in §1.2. No conflicting purpose_layers shape or row-clock rule to fix; §3.2 already uses per-field LWW |
| 2.2 | Reversing a remap leaves its heir cards, passed handles and the closure message in place | Partly: fixed selector invalidation and derived closure notices in §§4.5/4.7–4.8. Ordinary handle/audience/member edits staying is R02 mapping-only reversal, not a rollback bug; compensation offered |
| 2.3 | An heir card has no dates or `past` mode, and writing it at remap time tells a shared space before the reveal | Fixed in §4.8: held; composed dated Record selectors, both/keep, released manifests, reversal and explicit E4/AD extension |
| 2.5 | Φ₃ walks rows, not priority-resolved pairs, so a higher row's `one_shown: off` does not suppress a lower one; tie order differs between §1.6 and §5.3 | Fixed in §§1.6/5.3: held; priority-resolved unordered pairs include off and consistent tie order before a finite suppression pass |
| 2.6 | A blend's widened audience is evaluated "when it reads", so it shows on the members list at the real time of the edit, against plan §4.10 rule 3 | Fixed in §§6.4/6.7: held; new/widened blend profile and directory access waits for identity release, own profile-field audiences specified |
| 2.7 | The "lead half" on other accounts' directories does not count only the ends the viewer may see | Fixed in §1.6: held; private rows or any hidden end suppress nobody externally; viewer eligibility precedes priority and lead selection |
| 2.8 | `present` with purpose `access` has no consumer: chat visibility reads recorded presence | Fixed in §§5.3/5.7: held for unused present[access]; inclusion consumes it, exclusions remain recorded; pings require visibility plus separate chat_alerts pool. One-N path rule was already explicit |
| 2.9 | A poll's converging group is defined on remap entries, not on what each vote resolves to | Fixed in §4.9: held; partition actual Record-resolved ballots by merged-heir tokens and connected components; deterministic latest policy and vote ties; external counts wait for release |
| 2.10 | Nested blends double-count a part when the inner blend is also present itself | Fixed in §6.5: held; stop nested traversal at a directly present composite; all-member attribution and 500/500 example specified |
| 3.9 | Per-layer following: how layers combine into one presence per subject, overrides on `remove`/`update`, mixing with front-level following | Fixed in §§1.6/7.5: held; combined front/layer graph, canonical metadata assembly, write-prefix touched layers and baseline copies, unavailable contributions excluded from purposes |
| 3.10 | `view.active` missing from §3.2; slices I1, I3, I4 test things later slices build; §14 does not list D-011, D-080, D-085, D-097, D-098/D-155, D-102, D-122, D-133/D-160 as amended; the sealed `annotation` has no stable path for its associated data | Fixed in §§3.2/11.5/12–14: held; full event exemption, canonical subject annotation AD, sealed view.active, I1 gate and staged fixture/slice prerequisites; E3 before content, I6 before state ends; checked amendment crosswalk and D-196–D-203. D-011 itself does not explicitly prescribe one primary |

## What the reviews checked and found sound

Not re-checked here. Historical review notes only: Part 1 said the code named in §0 and §2 exists and does what the draft says
(the `front_system`, `speaker`, `reading`, `notify`, `subsystems`, `perms` paths, and the web and
Android files). Its Φ₁/Φ₂ claim names algorithms absent from this draft; §1.6 now states the actual
termination and deterministic fallback rules. The runtime properties below remain slice gates. Part 2: swaps inside one remap; closing a private chat when
a lineage ends; late switches to Trash; the transitive path rule; chat exclusions; blend notify
policy under the ceiling. Part 3: view conditions cannot grant or remove access; any-layer
durations; the widget's five-second commit; the worked example of §7.9.

Revision handoff (GPT-6.1-sol, I0b): all 29 numbered findings checked against 4dc2dbc and current
code; 4c7f4df folded in, retaining its AGENTS spec row. The main non-findings are 1.9 (absent
types) and the per-send design quoted in 1.7; 2.1's until_at criticism and 2.2's ordinary-op rollback
claim were overstated. Sections 7.9/12 were re-derived; 12.5's unknown fallback was also corrected.
D-180–D-195 keep their numbers; D-196–D-203 and §15.23–32 record new mechanics/conservative choices.
No builds, runtime tests or benchmarks ran. Only the requested token, projection and API checks
ran before commits. Before building, integrate §14's amendments into DECISIONS, DATA_MODEL, SYNC,
NOTIFICATIONS, ENCRYPTION, FRONTS, POLLS, API, SPEC, DESIGN and CLIENTS, and update revisit-plan §4;
this task deliberately leaves those files untouched. A second independent review is still the
orchestrator's I0b gate, not claimed complete by this revision.

## Round two (2026-11-16)

The revised `docs/IDENTITY.md` (I0b) was re-reviewed in five parts: `identity-r2-partA.md` (§1),
`partB.md` (§3, §4, §12.1), `partC.md` (§5, §6, §12.2–§12.4), `partD.md` (§7, §8), `partE.md`
(§9–§11, §13, §12.5), all in `F:\DunBuild\revisit-scratch\reviews\` and not committed. Each
review gives a verdict on round one's findings for its sections and new findings, named here by
part and number (`A.1`). Claude Opus 5.5 checked every new finding and every round-one finding a
review left "partly" or "mostly" resolved, against the document and the code it cites, by working
its case by hand. Only the three permitted documentation checks ran; nothing was built.

### Part A (§1)

| # | Finding | Outcome |
| --- | --- | --- |
| A.1 | `Counted.hidden[others]` is one set, so it cannot hold a per-viewer answer, or a reveal and a directory answer side by side; `fronts`/`lists` do not say which front's order or candidates | Held (Sol/Luna with follower F, follower G who cannot see Luna: three different answers for one set). Fixed in §§1.3, 1.6: `Counted` carries `hidden_fronts` (per front, its entries and order) and `hidden_lists` (active members, Body order); `others` is a per-viewer, per-surface call `one_shown_external(Released, Surface)` on the released revision; §2 and §5.8 call it |
| A.2 | The ingest ledger holds o if the whole prefix is unsettled, so a disjoint closed cycle broken by a history-only correction holds every later config op; the held op lists in §1.6 and §8.1 differ | Held (F1↔F2 unsettled by a history-only correction, then an unrelated remap is held). Fixed in §1.6: o is held only if it **causes** unsettledness, U(S+o) ⊄ U(S) per dependency component, or closes a composition cycle; one judged-op list for `check_write`, the ledger and §8.1, now with lock, limit, I6 whole-front follow, Resume (which reactivates a link and was missing from both) and remap reversal. The order-flip of two concurrent locks in a closed cycle is held by this rule |
| A.3 | `Config::Group` has no `visibility`, and a `state` end has no external visibility rule | Held (`GROUP_FIELDS` carries `visibility`, `STATE_FIELDS` none). Fixed in §§1.2, 1.6, 5.2: `Group.visibility`; a group end is visible when the group and every expanded member are; a `state` end never is |
| A.4 | `Config.chats` sits in the account-seq-keyed `identity_cache` though channels are `space:` scope | Held (`channel.create`/`channel.set` are `Space` kinds, op.rs:312–313). Fixed in §§1.2, 1.3, 1.7: `Chats` leaves `Config` and is a separate stage 4 argument, cached by space scope revision |
| A.5 | Minor: F[*]'s tie-break key, where `LayerFollow`/`Locks` live, no upper bound on `TimeRules`, composition cycles over the union of epochs | Held, all four. Fixed in §§1.2, 1.6, 3.2: F[*] has no layer id and orders first; `Config.layer_follow`/`locks` (the register the presence fold used); `covered_until`; cycles are tested per instant at every `since_at` boundary |
| 1.2 (partly) | | Its remaining gap is A.2; fixed there |
| 1.7 (partly) | | Its remaining gap is A.4; fixed there |
| 2.7 (partly) | | Its remaining gap is A.1 and A.3; fixed there |

### Part B (§3, §4, §12.1)

| # | Finding | Outcome |
| --- | --- | --- |
| B.1 | A scalar `counts` on a `card.set` selector cannot carry mixed per-heir policies (A→[H,J] merged, later B→H split) and couples a visible selector to a later private remap | Held (worked: our devices give 3 ballots, a scalar gives 1 or 4; a private split R2 would flip Y's count or withhold R1's selector). Fixed in §§3.2, 4.8, 4.9: selectors carry no policy; each viewer's per-heir policy comes from released eligible entries only, served as `merged_heirs` |
| B.2 | `late` and `lineage` share `held:<op id>` and one reason, so applying the late item folds an op naming a two-heir member, or placing it hides the clash | Held. Fixed in §§8.1, 8.5: `lineage` is `held:<op>#lineage` (and `unsettled` `#unsettled`, since a late remap can also unsettle); the op folds only when every whole-op item is applied; one card per op, Place resolves all its waiting items |
| B.3 | Withdrawn (`choices: []`) or invalid votes enter the converging-group graph and can win a merged component | Held (`poll::tally` skips both, poll.rs:118; A2's withdrawal would erase A's tea). Fixed in §4.9: only active valid ballots enter the graph; §12.1 notes the case |
| B.4 | Minor: `past` other than `keep` on an `ended` entry reads earlier records as nobody; `card.set` selector fields not in §3.2; v2-only relation fields need a row lookup and omit `to_label` | Held, all three. Fixed in §§3.1, 3.2: `past: keep` for dormant, unknown and ended; a `card.set` selector row (variant key, intervals, `as_ids`, `source` provenance checked at release); a plain `form: "v2"` marker makes the v2-only field test op-local, with `to_label` |
| 2.3 (partly) | | Its remaining gap is B.1; fixed there |
| 2.9 (partly) | | Its remaining gaps are B.1 and B.3; fixed there |
| 3.4 (partly) | | Its remaining lineage gap is B.2; fixed there |

### Part C (§5, §6, §12.2–§12.4)

| # | Finding | Outcome |
| --- | --- | --- |
| C.1 | Group/state ends: viewer eligibility for `others` runs before expansion, so a hidden member inside a group end is not seen, or the row claims an endpoint before being discarded | Partly: groups do carry `visibility` (`GROUP_FIELDS`), but a hidden member inside a group was unaddressed and the order of eligibility and claims was unstated. Fixed in §§1.6, 5.2 (with A.3) and §5.3 step 1: eligibility expands group ends only to test that every member is visible, before claims; claims still use unexpanded keys; state ends are never eligible. §5.9's shared Contains row follows the same test |
| C.2 | Exclusive rows that expand to nothing, collapse under a merge, or are unreciprocated still claim endpoints | Partly. Held for the collapsed pair (Duality(A,B) read as H–H blocks a later Duality(H,C)) and for reciprocal+exclusive types, which could never keep any pair (the reverse row is always set aside). Fixed in §5.3: degenerate rows claim nothing; a reciprocal row and its reverse are one unit that claims only when both directions exist. Wrong for the empty-group case: claims deliberately depend on rows, not group contents, so adding a member never moves a subsystem; §5.3 now says why. Two Contains rows merged onto one heir are already a preview conflict |
| C.3 | Nested blends read a composite part's raw `visibility` and `notify_policy` | Held (Y private through B, X narrow over Y reads Y's raw `followers`). Fixed in §6.4: a composite part contributes its effective audience and policy, recursively, memoized over the acyclic graph in force |
| C.4 | `composition` is LWW-F on one field but read by a `since_at` fold; null has no `since_at`; ended or split parts undefined | Held, all three. Fixed in §§3.2, 3.3, 4.4, 6.2, 6.4, 6.5: one stored version per `since_at`; un-blend is empty `parts`; audience/policy operands are recorded parts (never moved by lineage, so a remap cannot widen a blend); time splits a part's share among heirs by integer division and leaves an ended part's share unattributed |
| C.5 | `profiles::{names_for, pronouns_for, reaction_name_for, visible_card, targets, blob_visible}` and `posts::for_viewer`'s `AUTHOR` query are missing from §2 and read live `member.visibility` | Held (all exist: profiles.rs:340–516, posts.rs:134–168, callers blobs.rs:109, spaces.rs:346–350, post_alerts.rs:138). Fixed in §§2, 6.4: one §2 row routes them through the released revision |
| C.6 | `Counted.here/shown/present` are `BTreeMap`s, losing seeds-first order | Held. Fixed in §§1.3, 5.3: ordered `Pool` lists |
| C.7 | Minor: `present` is resolved per effect, not per purpose, and `{dir, purposes}` cannot defer per direction | Held. Fixed in §§1.4, 3.2, 5.3: `present` is a direction per purpose, each purpose resolved by priority on its own |
| 2.4 (mostly) | | Its remaining gaps are C.1 and C.2; fixed there |
| 2.6 (incomplete helpers) | | Its remaining gaps are C.3 and C.5; fixed there |

### Part D (§7, §8)

| # | Finding | Outcome |
| --- | --- | --- |
| D.1 | The clash test picks its branch from unamended times while its folds apply prefix amendments; "subject/layer edits overlap" is undefined for multi-layer and metadata edits | Held (the orchestrator's check agrees: Moss added 09:30, amended to 10:30 in L's prefix, Kai added offline at 10:00 takes the wrong branch and is not held). Fixed in §8.2: `time(x)` is amended by L's prefix only, for the branch and both folds; overlap is a shared (subject, layer), a subject-wide action, or an entry-level field; worked example added |
| D.2 | A `[L_new, R]` replacement batch fires hooks on `L_new` with its own `notify`/offset before `R`, after which `R` is a no-op; dedup by target op id blocks a second `locked` item | Held (`store_and_project` runs `notifier::on_front_op` and `space_fronts::on_change` per `front.*` op, ingest.rs:290–313; `queue_front_change` takes the cause's own notify, notifier.rs:574–580). Fixed in §§3.2, 8.5: replacements carry `replaces` and fire no hook; the resolution plans once with the target's constraints when both are present, in either order; batches run hooks after storing; dedup key `(item, resolution op)` |
| D.3 | A whole-front override wakes dormant `follow_layers`, which overwrite the edit | Held. Fixed in §7.5: the override also marks every layer link of F overridden with the snapshot baseline |
| D.4 | Assembly by `(level, layer id)` reorders an independent front's subjects and `layer_ids`; unknown layers have no level | Held (also contradicts §7.5's own "stable in round 0"; `front_system::normalize` keeps a front's own order). Fixed in §7.5: assembly starts from own entries in own order and appends followed contributions; a missing layer takes the greatest level |
| D.5 | `front.lock` and `resume` missing from §8.1's `unsettled` | Held; fixed with A.2 in §§1.6, 8.1 (one judged-op list) |
| D.6 | `J[*]` copying `F[*]` cannot tell F's usable layers from its fallback layer: `ResolvedFront` has one front-wide state | Held (front_system.rs `ResolvedFront` has one `state` and `issue`). Fixed in §7.5: `Presence.fallback_layers` and `ResolvedFront.layer_issues`, carried through copies; filtering drops fallback memberships |
| 3.3 (partly) | | Its remaining gap is D.2; fixed there |
| 3.4 (partly) | | Its remaining gaps are D.1 and D.5 (and B.2); fixed there |
| 3.9 (partly) | | Its remaining gaps are D.3, D.4 and D.6; fixed there |

### Part E (§9–§11, §12.5, §13)

| # | Finding | Outcome |
| --- | --- | --- |
| E.1 | A `one_shown` row's condition is evaluated on recorded presence and so reaches a follower's reveal (a private front or hidden member can suppress a shown half) | Held (the orchestrator's check agrees). Fixed in §§1.6, 5.3: for other accounts a condition reads only what that viewer is shown (planned reveal, or released front); a row whose condition names anything hidden from the viewer is ineligible; the condition never leaves the account |
| E.2 | `space_front_view` is one shared row per (space, account), so per-viewer identity revisions and "latest due across follow and space paths" cannot both hold | Held (space_fronts.rs:141–145 keys the row by `(space_id, account_id)`; `list` serves it to every member). Fixed in §§2, 10.2: space surfaces get a per-space revision; a fact enters only if every reader is eligible and is due no sooner than the space delay and every reader's own due; §2 lists `space_fronts::{view_now, on_change, process_due, list}`, `notifier::process_due`, `app/jobs.rs`, `app/http.rs`. Conservative choice and alternatives in §15.33 |
| E.3 | Gate triggers overlap: a Contains override matches both ident1 and ident4; ident2 has no trigger; state ends set only ident4 | Held, all three. Fixed in §11.1: ident1 is Contains overrides only; ident2 is `front.review_resolve` v2; ident3 adds reversal and selectors; ident4 every other functional row or v2 field; ident6 adds state ends. §3.6's migration row now carries the `form: "v2"` marker (a member→group row has no v1 form: `to_kind` CHECK, DATA_MODEL:717) |
| E.4 | Minor: a stuck-only release can fall through `notifier`'s `state_only` test and reset `displayed_since` and log a switch | Held (notifier.rs:969 skips only `state_only && prev_view == view`; §10.2 forbids `only_states` for facts). Fixed in §10.2: a release with unchanged shown subjects and layers is delivered as state-only |
| 3.2 (residual) | | Its residual gaps are E.1, E.2 and E.4; fixed there |
| 3.8 (mostly) | | Its remaining gap is E.3; fixed there |

### What else changed, and what is left

- §14 adds D-204 to D-208, one per part; D-180 to D-203 keep their numbers. §15 adds 33 (identity
  facts in a shared space) and 34 (a blend's parts through a remap) for the owner.
- §§7.9 and 12.1–12.5 were re-derived where a rule changed: §12.1 (merged heirs per viewer,
  withdrawn ballots, the lineage item id), §12.2 (per-surface `one_shown`, unchanged answers), §12.3
  and §12.4 (no nested-blend, merge or reciprocal case; answers unchanged), §7.9 (Body has no
  following, so assembly is its own order; answers unchanged).
- Docs now out of step with IDENTITY (left untouched, as the brief says): DATA_MODEL (`to_kind`
  CHECK and NOT NULL `from_member_id` against v2-only relation rows; `composition_version`;
  `front_held` item ids), ENCRYPTION §2.2/§4.5 (`card.set` selector fields and `source`), NOTIFICATIONS
  §5 rules 10–11 (per-space identity revision, state-only delivery of stuck/identity releases),
  FRONTS (assembly order, `fallback_layers`, `replaces`), POLLS (active-ballot grouping,
  `merged_heirs`), SYNC §5.7 (amended clash times and overlap). The earlier list in round one's
  handoff still applies.
- Not settled here: the space-revision rule (§15.33) delays every member of a space to its
  strictest member; the owner may prefer today's switch-like timing. Nothing was built or run.

## Final check (2026-11-16)

A last review of the round-two revision (`identity-r3-AE.md`, `identity-r3-BC.md`,
`identity-r3-D.md`, not committed) found ten non-blocking points. Each was checked by hand
against the text and the code it cites; all ten hold. No worked example's answer changed; no
new decision number was needed (D-205, D-207 and D-208 were amended to match).

| # | Finding | Outcome |
| --- | --- | --- |
| AE.1 | The E.3 gate rewrite sends an account to ident4 when an I1 device writes the shipped Contains template or a Contains row with default effects | Held (a regression from E.3). Fixed in §§11.1, 11.2, 13: the unchanged template and the stable legacy link beside its pref set no level; Contains overrides or any other Contains row set ident1; ident4 is a changed Contains template, a Contains row with I4 fields, or any non-Contains functional type or row. The I1 gate must exist before any ident1 write |
| AE.2 | `Released.front` and `Surface::Reveal` carry no front id, so a `present` condition about one front is read against another; a blend state in a condition is not made ineligible | Held. Fixed in §§1.3, 1.6: `Released.front` is keyed by front, `Reveal` names its front; a test on front X reads the planned view when X is the revealed front, else X's released view; a condition naming a blend state makes the row ineligible externally |
| AE.3 | A space reader whose follow permits no reveal gives the space revision an infinite due | Held. Fixed in §10.2: only paths that permit a reveal count; such a follow adds no due, and a front-sharing space is itself a permitted path for its readers |
| AE.4 | Before the first I6 record U(S, t) could use D-080's cut while U(S + o, t) uses Φ₂, so the first I6 op is held for a pre-existing whole-front cycle | Held (an ambiguity). Fixed in §1.6: U is always Φ₂ over the mixed graph, for S and S + o |
| BC.1 | No precedence between `discard` and `replaced` (or two `by` lists) across one op's items; a lineage item can appear in Waiting for an op already in Trash | Held. Fixed in §§8.1, 8.3, 8.6: precedence discard > waiting/hold > replaced > apply, the greatest (resolution HLC, item id) choosing among `by` lists; a new item on a trashed op starts in Trash; Restore writes `hold` for every discarded item of the op |
| BC.2 | A selector is checked only against the remaps in its `source`, so a later remap leaves a stale selector released | Held. Fixed in §§3.2, 4.8: the check uses every applicable remap naming an id on A's path; no boundary may fall inside the rectangle, and the constant Record answer must equal `as_ids` with `source` exact |
| BC.3 | A directional group row can collapse to H→H after a merge; an unreciprocated unit of a reciprocal + exclusive type reaches step 3 | Held, both. Fixed in §5.3: fewer than two distinct keys is degenerate; directional pairs never x→x; a unit without each direction is set aside before step 3, whose reciprocity for exclusive types counts only the kept unit |
| BC.4 | §5.2's v1 mirror for a two-member pair contradicts refusing a v1 patch on a `form: "v2"` row | Held. Fixed in §5.2: the mirror applies only to rows without the marker; a marked row stays v2-only |
| D.1 | A v2 Update naming layers replaces the subject's whole layer list but is not subject-wide in the overlap rule | Held (§7.1: update "sets what is given"). Fixed in §8.2: any Update is subject-wide |
| D.2 | A `replaces` op folds on arrival, so a state, policy, space or `@front` path can reveal it before its resolution and without the target's constraints | Held (those paths read `current`: ingest.rs state/policy/space hooks). Fixed in §§8.1, 8.3, 8.5: a replacement stays out of every fold until §8.1's combination selects it |

## Owner answers (2026-11-17)

The owner answered §15 ("defaults fine, except"): D-260 to D-270 in DECISIONS.md. Claude Opus 5.5
applied them to `docs/IDENTITY.md` on `t3/identity-owner-answers`, changing each rule where it
lives, its fixtures (§11.5, §12) and §15 ("Decided (D-xxx)"); every other §15 point keeps its
default as the settled rule. D7's Android characterization tests (85c1a15b, b24609b7, 4ea98776)
found call sites §2 lacked; they are now §2 rows marked "(D7)". Only the two permitted checks
ran; nothing was built.

| Decision | Where | Rule chosen where the owner left it open |
| --- | --- | --- |
| D-260 what counts as fronting | intro words, §1.2 `Prefs`, §1.3 `Counted.fronting`, §1.4, §2, §3.2, §11.1, §11.5, §13, §15.35 | pref `identity.fronting_layers` (1–16 layer ids, null = Fronting and Co-conscious, `[]` refused, any account device, Advanced); it is the default of `chat_alerts` **and** `access` (D-098's "fronts or is co-conscious" is the same notion), an explicit per-front `purpose_layers` still wins; `mentions`, `reading`, `authorship` unchanged; a value narrower than the default sets `ident1` (review Sol 1, below) |
| D-261 uncertain relations act | §5.2, §5.3 step 1, §5.4, §11.1, §11.5, §15.1 | `certain` is a label the resolver never reads; editor warning lists the effects; `certain` alone no longer sets ident4 |
| D-262 a true discard | §3.2, §4.10, §8.1, §8.3, §8.5, new §8.7, §11.5, §13, §15.3 | "never applied" = held by its own ingest judgment (or an unselected replacement) and never folded at any point of its resolution replay, not a remap with companions, unreferenced; `resolution: erase` makes the server purge it as the CLI purge does; anything ever folded (incl. "apply up to" retracts, later lineage holds, locked items) is Trash only |
| D-263 Equivalent is present | §5.4, §12.2, §15.6 | `present` both ways for all five purposes; §12.2's chat answers unchanged |
| D-264 hard exclusions | §2, §5.7, §5.8, §11.5, §12.2 (s1), §15.7 | "a space chat whose rules include an explicit exclusion rule" = any chat outside the system's own space for which our `chat_exclude:` names a member (no other "rules" record exists); hard = `may_speak` refusal, no notifications to us and `CurrentView` hiding, for our account only |
| D-265 `see_messages` | §0.13, §1.3 (`access::audience`), §1.4, §2, §3.2, §3.3, §4.4, §5.3, §5.4, §5.8, §10.1 invariant 17 (a63), §11.1 (ident4), §11.5, §12.2, §13, §15.14 | off in every template; any account device may set it on a type or row; shown as its own editor switch with the members it widens to, and in Message info; same path rule as other effects; exclusions do not apply to audiences |
| D-266 widget idle time | §0.15, §7.8, §13, §15.16 | per widget 3, 5 or 8 s, default 5, device-local; capped at 8 s to fit `goAsync`; ops share the last tap's time |
| D-267 layered follower views | §2, §3.3, §7.1, §7.4, §7.9, §10.2, §11.5, §13, §15.18 | `LayeredView { layers: [SeenLayer { layer_id, entries: [Subject { subject_type, subject_id, is_primary, stuck } \| Someone] }] }` in `follower_front_view.layers`; pings, `Diff`, follower log and old clients keep the flat list; a layered-only change is state-only; space front views stay flat |
| D-268 E4 before I3 | §4.8, §13, §14 (D-203), §15.19 | author-card path removed; only I3 waits for E4 |
| D-269 blends widen | §6.2, §6.7, §10.1 invariants 1 and 12, §12.3, §14 (D-190), §15.21 | `loosen` defaults with `widen` ("permissions" read as the announce policy); invariant 1 names the blend as its one bounded exception |
| D-270 bounded remap | §4.2 (applicability, pseudocode, example), §4.6 (`Preview.bounded`), §4.8 (selector written-interval check), §11.5, §14 (D-186), §15.24 | Record applies a remap after `until_at` only to records written in `[effective_at, until_at)`; earlier records lose `past` then |

**For the resolver (`crates/chorus-core/src/identity/`, branch `t3/identity-core-resolver`).**
Rules changed here that it implements:

- §1.2 `Prefs.fronting_layers` and §1.4 (D-260): stage 2 passes the account's fronting layers as
  the legacy default of `chat_alerts` and `access` (not `mentions`, `reading`, `authorship`);
  §1.3 `Counted.fronting` = Body's recorded member entries in those layers, front order.
- §5.3 step 1 (D-261): drop the `certain` filter.
- §5.4 (D-263): the Equivalent template's `present` is `both` for every purpose.
- §5.7, §1.3 `access::may_speak`/`ChatAccess` (D-264): exclusions are hard for any chat whose
  `Chat.space` is not internal and whose `chat_exclude` is non-empty; a thread reads its parent
  channel's `chat_exclude` with its own and is hard exactly where the parent is.
- §1.3, §1.4, §3.2, §5.3 (D-265): the `see_messages` effect (directed, same path rule) and
  `access::audience(cfg, c, listed: Option<&[String]>) -> Readers`: `Any` only for no `members`
  audience; a `members` audience always gives `Only`, empty when it reads as nobody.
- §6.2 (D-269): a composition missing `audience`/`alerts` reads `widen`/`loosen`.
- §4.2 (D-270): `lineage::resolve` applicability for `Reading::Record` after `until_at`.
- §8.1, §8.7 (D-262): `held::fold` treats an erased (purged) op as absent; the "never applied"
  test replays item registers in `seq` order and fails on any fold of the op or a `replaced`
  with a non-empty winning `by`; replacements are never eligible; an `erase` batch must cover
  every whole-op item.
- §7.1 (D-267): `notify::view_layered` beside `view_layers` (I6, `notify.rs`), fed the same
  pool (granted layers, `one_shown_external` already applied); `stuck` false until `notifier`
  sets it; unlisted layer ids last by id. §10.2: a widened layered view is a new fact, and
  release equality compares `LayeredView`.

### Review of the owner-answers revision (2026-11-17)

Two independent reviews (`identity-owner-sol.md`, 2 findings; `identity-owner-h.md`, 9 findings;
in `F:\DunBuild\revisit-scratch\reviews\`, not committed). All eleven held and were fixed with
the smallest change; fixture rows in §11.5 were updated first where one applies.

| # | Finding | Fix |
| --- | --- | --- |
| Sol 1 | A narrower `identity.fronting_layers` narrows `access`, but an old device keeps its hard-coded rule and still shows the chats | Gated, keeping the owner's intent: a value omitting `front` or `cocon` sets `ident1` (§11.1, §3.2, §1.4, §15.35; one sentence added to D-260). This matches how §11 gates `chat_exclude:*`, the other setting that hides chats. Like every level it makes old devices read-only and asks them to update, and the settings screen names devices below `ident1` before saving. Per §0.20 nothing already held is withheld, the same residual `chat_exclude:*` has. Wider values and null set no level |
| Sol 2, H4 | Invariant 14's "one entry per subject" contradicts the layered view | Invariant 14: one entry per subject per granted layer in `LayeredView`, one per subject in the flat list, pings, `Diff` and log; a60 checks both shapes |
| H1 | §10.2 sends a layer-grant widening down the policy path (immediate) and equality omits `LayeredView` | Narrowing re-plans as a restriction; widening is a new fact with its release floor; equality compares `LayeredView`; invariant 10 and the `presence_v2/` row say so |
| H2 | `access::audience` returns a bare list, so an ended audience reads like "unrestricted" | Returns `Readers { Any, Only(Vec) }`; `Any` only without a `members` audience; §1.3, §4.4, §5.3; `access/` fixture for an ended listed member |
| H3 | `erase` and replacements: no `review_id` for a replacement; an op whose replacement folded could be erased; partial batches | Replacements are never eligible; a `replaced` with a non-empty winning `by` makes the op applied history; `replaces` naming an item names the op; the batch must erase every whole-op item (§8.7, §15.3, `held/` fixtures) |
| H5 | Stale "member audiences never relation-expanded" in the `access/` row | "never expanded without `see_messages`" |
| H6 | Invariant 9 omits D-264 | Invariant 9 covers D-264 space chats, other accounts unaffected |
| H7 | D-190's copy still says "Defaults narrow and tighten" | Removed |
| H8 | "Everyone else listed may still speak"; threads unstated | "Everyone else of ours"; a thread reads its parent's exclusion with its own, hard where the parent is (`access/` fixture) |
| H9 | `view_layered` inputs unstated; §2 omits it | §2 row names it; §7.1: same pre-trimmed pool as `view_layers`, `stuck` false until `notifier` sets it, unlisted layers last by id (`presence_v2/` fixture) |

**Docs now out of step with IDENTITY** (outside this task's permitted files): DATA_MODEL
(`follower_front_view.layers`, `see_messages` columns, `front_review` resolution `erase`, the new
pref), ENCRYPTION §2.2 (`identity.fronting_layers` is server-read), API (follower fronts return
`layers`), NOTIFICATIONS §5 (layered view, state-only delivery of layered-only changes), FRONTS
(fronting layers as the `chat_alerts`/`access` default), DESIGN/CLIENTS (widget idle time, fronting
setting, Delete forever, blend warning), and D-053 in DECISIONS (apps may erase never-applied held
ops).
