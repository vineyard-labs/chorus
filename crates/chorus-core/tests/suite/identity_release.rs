//! R2f1 (`docs/IDENTITY_STEP2.md` row 6): core external `one_shown` and the pure release planner.
//!
//! The JSON fixtures are hand-derived from IDENTITY §1.6 (`others`), §5.3/§5.4.1 and §10.2 /
//! D-531; these tests are their dedicated runner (the resolver conformance runner skips both
//! files, as it skips `held/` and `lineage/records/`).
use chorus_core::front::SubjectType;
use chorus_core::identity::{self, Released, Surface, expand, release};
use chorus_core::notify::{Draws, LayeredView, Seen, SeenEntry, SeenLayer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn seen(id: &str) -> Seen {
    Seen::Subject {
        subject_type: SubjectType::Member,
        subject_id: id.to_string(),
        level: "front".to_string(),
        is_primary: false,
    }
}

fn someone(level: &str) -> Seen {
    Seen::Someone { level: level.to_string() }
}

#[derive(Deserialize)]
struct OneShownFile {
    #[allow(dead_code)]
    description: String,
    cases: Vec<OneShownCase>,
}

#[derive(Deserialize)]
struct OneShownCase {
    name: String,
    #[allow(dead_code)]
    why: String,
    config: identity::Config,
    #[serde(default)]
    rows: Vec<String>,
    #[serde(default)]
    at: i64,
    #[serde(default)]
    front: BTreeMap<String, Vec<Seen>>,
    surface: SurfaceSpec,
    expect: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SurfaceSpec {
    Reveal { front: String, candidates: Vec<Seen> },
    Directory { open: Vec<String> },
}

fn one_shown_cases() -> Vec<OneShownCase> {
    let file: OneShownFile =
        serde_json::from_str(include_str!("../../../../fixtures/identity/effects/one_shown_external.json")).unwrap();
    file.cases
}

fn run_one_shown_case(case: &OneShownCase) -> Vec<String> {
    assert!(case.config.relations.is_sorted_by(|a, b| a.id < b.id), "unsorted rows in {}", case.name);
    for (id, ty) in &case.config.types {
        assert_eq!(id, &ty.id, "wrong type key in {}", case.name);
    }
    let rows: BTreeSet<String> = case.rows.iter().cloned().collect();
    let r = Released { cfg: &case.config, rows: &rows, front: &case.front, at: case.at };
    let got = match &case.surface {
        SurfaceSpec::Reveal { front, candidates } => {
            expand::one_shown_external(&r, Surface::Reveal { front: front.as_str(), candidates: candidates.as_slice() })
        }
        SurfaceSpec::Directory { open } => expand::one_shown_external(&r, Surface::Directory { open: open.as_slice() }),
    };
    got.into_iter().collect()
}

fn run_one_shown_named(names: &[&str]) {
    let cases = one_shown_cases();
    for name in names {
        let case = cases
            .iter()
            .find(|c| c.name.as_str() == *name)
            .unwrap_or_else(|| panic!("missing one_shown_external fixture case {name:?}"));
        assert_eq!(run_one_shown_case(case), case.expect, "{name}");
    }
}

#[test]
fn one_shown_external_fixtures_pass() {
    for case in one_shown_cases() {
        assert_eq!(run_one_shown_case(&case), case.expect, "{}", case.name);
    }
}

/// The core privacy boundary for R2f2b: viewer-eligible released rows only, hidden ends and
/// hidden condition names excluded before priority/claims, and raw non-public audiences fail
/// closed (the release builder normalizes viewer-visible audiences to a public mode).
#[test]
fn one_shown_external_privacy_and_hidden_ends() {
    run_one_shown_named(&[
        "private row and private remap excluded before claims",
        "hidden ends exclude row before claims",
        "hidden condition reads only released presence",
        "hidden condition names hidden member and unknown layer fail closed",
        "reveal own front condition reads planned candidates",
    ]);

    let mut cfg: identity::Config = serde_json::from_value(json!({
        "account_id": "acct",
        "members": {
            "a": {"id": "a", "visibility": {"mode": "server"}},
            "b": {"id": "b", "visibility": {"mode": "friends"}}
        },
        "types": {
            "t": {
                "id": "t",
                "is_symmetric": true,
                "directional": false,
                "ends": {"peer": ["member"]},
                "effects": {"one_shown": {"scopes": ["others"]}}
            }
        },
        "relations": [{
            "id": "r",
            "type_id": "t",
            "ends": [
                {"role": "peer", "kind": "member", "id": "a"},
                {"role": "peer", "kind": "member", "id": "b"}
            ]
        }]
    }))
    .unwrap();
    let rows: BTreeSet<String> = ["r".to_string()].into_iter().collect();
    let front = BTreeMap::new();
    let r = Released { cfg: &cfg, rows: &rows, front: &front, at: 10 };
    let open = vec!["a".to_string(), "b".to_string()];
    // A raw follower/friend/bucket audience is never treated as visible in a released snapshot.
    assert!(
        expand::one_shown_external(&r, Surface::Directory { open: &open }).is_empty(),
        "raw non-public audience must fail closed as a hidden end"
    );
    // Once the snapshot normalizes both visible ends to the public marker, the row suppresses b.
    cfg.members.get_mut("b").unwrap().visibility = json!({"mode": "server"});
    let r = Released { cfg: &cfg, rows: &rows, front: &front, at: 10 };
    let hidden: Vec<String> = expand::one_shown_external(&r, Surface::Directory { open: &open }).into_iter().collect();
    assert_eq!(hidden, vec!["b".to_string()]);
}

/// D-538 applies to every `one_shown` type, not only the Dual template: co-heirs of one
/// expanded member end never suppress each other, while distinct members of a group end compete
/// normally; a degenerate single-group-end row claims nothing.
#[test]
fn one_shown_external_d538_coheir_non_dual_and_group_end_compete() {
    run_one_shown_named(&[
        "coheir non-dual split never suppresses within one member end",
        "coheir non-dual split with another member suppresses only that member",
        "group-end members compete normally",
        "degenerate single group end claims nothing",
    ]);
}

/// H1/H2: canonical row eligibility precedes claims (exclusive set-aside, reciprocal units,
/// degenerate rows), and connected Dual components fold under their leader with cross-row pairs.
#[test]
fn one_shown_external_canonical_eligibility_and_dual_components() {
    run_one_shown_named(&[
        "exclusive type sets newer overlapping row aside",
        "unreciprocated reciprocal row claims nothing",
        "connected dual rows leading off keeps all visible",
        "connected dual rows leading on form cross-row pair",
    ]);
}

/// Surface::Directory picks the expanded end order lead half; Surface::Reveal picks by primary
/// then reveal order, so the same row answers differently for the two surfaces.
#[test]
fn one_shown_external_reveal_vs_directory_lead_half() {
    run_one_shown_named(&[
        "directory picks expanded end order lead half",
        "reveal picks reveal order and primary",
        "reveal prefers the first primary",
        "M3 reveal recorded id expands through released lineage before D-538 pairs",
        "M3 reveal recorded id preserves primary across co-heirs",
    ]);
}

/// M2: an anonymous `Someone` presence satisfies `present(anyone)` (including its negation),
/// without inventing a member id. M3: Reveal candidates read through the filtered released
/// lineage and preserve recorded order/primary across D-538 co-heir siblings.
#[test]
fn one_shown_external_m2_anonymous_anyone_and_m3_reveal_lineage() {
    run_one_shown_named(&[
        "M2 anonymous presence satisfies present anyone",
        "M2 negated anyone present is false when only Someone is shown",
        "M3 reveal recorded id expands through released lineage before D-538 pairs",
        "M3 reveal recorded id preserves primary across co-heirs",
    ]);
}

#[derive(Deserialize)]
struct PlanFile {
    #[allow(dead_code)]
    description: String,
    cases: Vec<PlanCase>,
}

#[derive(Deserialize)]
struct PlanCase {
    name: String,
    #[allow(dead_code)]
    why: String,
    input: release::PlanInput,
    expect: Value,
}

fn release_cases() -> Vec<PlanCase> {
    let file: PlanFile =
        serde_json::from_str(include_str!("../../../../fixtures/identity/effects/release_plan.json")).unwrap();
    file.cases
}

fn run_release_named(names: &[&str]) -> Vec<release::PlanOutput> {
    let cases = release_cases();
    let mut outputs = Vec::new();
    for name in names {
        let case = cases
            .iter()
            .find(|c| c.name.as_str() == *name)
            .unwrap_or_else(|| panic!("missing release_plan fixture case {name:?}"));
        let out = release::plan(&case.input);
        assert_eq!(serde_json::to_value(&out).unwrap(), case.expect, "{name}");
        outputs.push(out);
    }
    outputs
}

#[test]
fn release_plan_fixtures_pass() {
    for case in release_cases() {
        let out = release::plan(&case.input);
        // No due is ever shorter than acceptance + settle + applicable delays, and a stored
        // journal due/floor is never shortened.
        for action in &out.releases {
            assert!(action.due_at >= action.floor, "{}: due {} < floor {}", case.name, action.due_at, action.floor);
            assert!(
                action.floor >= action.accepted_floor.saturating_add(case.input.settle_ms),
                "{}: floor below acceptance + settle",
                case.name
            );
            for path in &action.paths {
                assert!(path.permitted, "{}: unpermitted path in output", case.name);
                assert!(
                    path.due_at >= action.accepted_floor.saturating_add(case.input.settle_ms),
                    "{}: path {} due {} below acceptance + settle",
                    case.name,
                    path.path,
                    path.due_at
                );
            }
        }
        assert_eq!(serde_json::to_value(&out).unwrap(), case.expect, "{}", case.name);
    }
}

/// Last-row deletion, expiry and privatization still schedule cleanup because old and pending
/// eligibility are tracked; a future UTC boundary is the acceptance floor; D-531 pending rows
/// are preserved loss-only in typed form, and an empty result against a non-empty `before` is a
/// `Keep` removal rather than a `Drop`.
#[test]
fn release_plan_last_row_time_boundary_and_loss_only() {
    let outputs = run_release_named(&[
        "last-row deletion schedules cleanup",
        "last-row expiry cleanup uses explicit UTC boundary",
        "last-row privatization cleanup tracks old and pending eligibility",
        "time-only local boundary uses explicit UTC instant as acceptance floor",
        "D-531 loss-only pending row preserved and additions scheduled separately",
        "D-531 empty narrowing distinguishes empty removal from drop",
    ]);
    // The first three are the cleanup cases; the fourth is the time-only case, not cleanup.
    for out in &outputs[..3] {
        assert_eq!(out.releases.len(), 1);
        assert!(out.releases[0].cleanup);
        assert!(out.releases[0].eligible.is_empty());
        assert!(out.releases[0].observable.entries.is_empty());
    }
    let expiry = &outputs[1].releases[0];
    assert_eq!(expiry.accepted_floor, 5_000_000, "explicit UTC boundary is the acceptance floor");
    assert_eq!(expiry.due_at, 5_075_000);
    let time_only = &outputs[3].releases[0];
    assert!(!time_only.cleanup, "the time-only boundary case is not a cleanup");
    assert_eq!(time_only.eligible, BTreeSet::from(["r1".to_string()]));
    assert_eq!(time_only.accepted_floor, 32_400_000);
    assert_eq!(time_only.due_at, 32_475_000);

    // D-531: p1 keeps only planned∩allowed (a, with its planned primary flag), never adds c
    // (scheduled separately by f-add), preserves its due/floor/constraints/draws; p2 drops;
    // p3/p4 never accelerate; p5 keeps an empty removal because its already-released before=[a].
    let d531 = &outputs[4];
    assert_eq!(d531.releases.len(), 1);
    assert_eq!(d531.releases[0].id.as_str(), "f-add");
    assert_eq!(d531.releases[0].due_at, 175_000);
    assert_eq!(d531.releases[0].eligible, BTreeSet::from(["a".to_string(), "c".to_string()]));
    assert_eq!(d531.releases[0].observable.entries, vec![seen("a"), seen("c")]);
    let cases = release_cases();
    let input = &cases
        .iter()
        .find(|c| c.name.as_str() == "D-531 loss-only pending row preserved and additions scheduled separately")
        .unwrap()
        .input;
    let p1 = input.pending.iter().find(|p| p.id.as_str() == "p1").unwrap();
    match &d531.pending[0] {
        release::PendingAction::Keep { id, view, due_at, floor, constraints, draws, .. } => {
            assert_eq!(id.as_str(), "p1");
            let expected_a = Seen::Subject {
                subject_type: SubjectType::Member,
                subject_id: "a".to_string(),
                level: "front".to_string(),
                is_primary: true,
            };
            assert_eq!(view, &vec![expected_a]);
            assert_eq!(*due_at, 500_000);
            assert_eq!(*floor, 420_000);
            assert_eq!(constraints, &p1.constraints);
            assert_eq!(*draws, p1.draws);
        }
        other => panic!("p1 should be kept, got {other:?}"),
    }
    assert!(matches!(&d531.pending[1], release::PendingAction::Drop { id, .. } if id.as_str() == "p2"));
    match &d531.pending[2] {
        release::PendingAction::Keep { id, view, due_at, removes_released, .. } => {
            assert_eq!(id.as_str(), "p3");
            assert_eq!(view, &vec![seen("a"), seen("b")]);
            assert_eq!(*due_at, 500_000, "a smaller schedule floor never accelerates the due");
            assert!(!*removes_released);
        }
        other => panic!("p3 should be kept, got {other:?}"),
    }
    match &d531.pending[3] {
        release::PendingAction::Keep { id, due_at, floor, .. } => {
            assert_eq!(id.as_str(), "p4");
            assert_eq!(*due_at, 700_000, "an edit only moves a due later");
            assert_eq!(*floor, 250_000, "the original floor is preserved");
        }
        other => panic!("p4 should be kept, got {other:?}"),
    }
    match &d531.pending[4] {
        release::PendingAction::Keep { id, view, removes_released, due_at, floor, .. } => {
            assert_eq!(id.as_str(), "p5");
            assert!(view.is_empty());
            assert!(*removes_released, "before=[a] narrowed to [] is a removal, not a drop");
            assert_eq!(*due_at, 550_000);
            assert_eq!(*floor, 510_000);
        }
        other => panic!("p5 should be kept with empty removal, got {other:?}"),
    }

    let removal = &outputs[5];
    assert!(matches!(
        &removal.pending[0],
        release::PendingAction::Drop { id, .. } if id.as_str() == "q-cancel"
    ));
    match &removal.pending[1] {
        release::PendingAction::Keep { id, view, removes_released, due_at, floor, draws, .. } => {
            assert_eq!(id.as_str(), "q-remove");
            assert!(view.is_empty());
            assert!(*removes_released);
            assert_eq!(*due_at, 600_000);
            assert_eq!(*floor, 480_000);
            assert_eq!(*draws, Draws { delay: 111, extra: 22, late: 3, jitter: 4 });
        }
        other => panic!("q-remove should be a Keep removal, got {other:?}"),
    }
}

/// Typed D-531 narrowing: layered and Someone views narrow loss-only per layer, names become
/// Someone when allowed, statuses drop tags but never gain them or change note.
#[test]
fn release_plan_d531_typed_layers_and_someone_narrowing() {
    let out = run_release_named(&["D-531 typed layers and Someone narrowing"]).remove(0);
    assert!(out.releases.is_empty());
    match &out.pending[0] {
        release::PendingAction::Keep { view, layers, statuses, .. } => {
            assert_eq!(view, &vec![someone("front")]);
            assert_eq!(
                layers,
                &LayeredView {
                    layers: vec![SeenLayer { layer_id: "front".to_string(), entries: vec![SeenEntry::Someone] }],
                }
            );
            // H1: a Someone entry carries no status, even when allowed_statuses still names a.
            assert!(statuses.is_empty(), "Someone carries no member state: {statuses:?}");
        }
        other => panic!("p-layers should be kept, got {other:?}"),
    }
}

/// H1/H2: statuses are intersected with the named members actually shown in the narrowed flat
/// view before equality/removal (so an empty or only-Someone view drops them and an empty
/// removal is still detected), and per-planned-entry provenance keeps an unrelated `Someone` or
/// a wrong-layer verdict from anonymizing a different planned entry.
#[test]
fn release_plan_h1_statuses_and_h2_provenance() {
    let outputs = run_release_named(&[
        "H1 statuses intersect narrowed named members before equality and removal",
        "H2 per-planned provenance keeps unrelated Someone and wrong layers out",
    ]);
    let h1 = &outputs[0].pending;
    match &h1[0] {
        release::PendingAction::Keep { id, view, statuses, removes_released, .. } => {
            assert_eq!(id.as_str(), "p-empty-remove");
            assert!(view.is_empty());
            assert!(statuses.is_empty());
            assert!(*removes_released, "empty view with before=[a] must still be a removal Keep");
        }
        other => panic!("p-empty-remove should be a Keep removal, got {other:?}"),
    }
    match &h1[1] {
        release::PendingAction::Keep { id, view, statuses, removes_released, .. } => {
            assert_eq!(id.as_str(), "p-mixed-view");
            assert_eq!(view, &vec![seen("b")]);
            assert_eq!(statuses.keys().cloned().collect::<Vec<_>>(), vec!["b".to_string()]);
            assert!(!*removes_released);
        }
        other => panic!("p-mixed-view should be kept, got {other:?}"),
    }
    match &h1[2] {
        release::PendingAction::Keep { id, view, statuses, removes_released, .. } => {
            assert_eq!(id.as_str(), "p-only-someone");
            assert_eq!(view, &vec![someone("front")]);
            assert!(statuses.is_empty());
            assert!(!*removes_released);
        }
        other => panic!("p-only-someone should be kept, got {other:?}"),
    }
    let h2 = &outputs[1].pending;
    match &h2[0] {
        release::PendingAction::Keep { id, view, layers, .. } => {
            assert_eq!(id.as_str(), "h2-flat");
            assert_eq!(view, &vec![seen("b")], "gone a must not become an unrelated Someone");
            assert!(layers.layers.is_empty());
        }
        other => panic!("h2-flat should be kept, got {other:?}"),
    }
    match &h2[1] {
        release::PendingAction::Keep { id, view, layers, .. } => {
            assert_eq!(id.as_str(), "h2-layered");
            assert_eq!(view, &vec![seen("b")]);
            assert_eq!(
                layers,
                &LayeredView {
                    layers: vec![SeenLayer {
                        layer_id: "front".to_string(),
                        entries: vec![SeenEntry::Subject {
                            subject_type: SubjectType::Member,
                            subject_id: "b".to_string(),
                            is_primary: false,
                            stuck: false,
                        }],
                    }],
                }
            );
        }
        other => panic!("h2-layered should be kept, got {other:?}"),
    }
    assert!(matches!(
        &h2[2],
        release::PendingAction::Keep { id, view, .. }
            if id.as_str() == "h2-wrong-layer" && view == &vec![seen("b")]
    ));
}

/// H4: state-only, stuck-only, layered-only and same-members order changes all release despite
/// unchanged subject-id sets, and space-path observables survive no-op detection too.
#[test]
fn release_plan_observable_changes_and_space_paths() {
    let outputs = run_release_named(&[
        "state-only change releases with unchanged subject ids",
        "stuck-only change releases on the follower path",
        "stuck-only change releases on the space path",
        "layered-view-only change releases with the same flat entries",
        "same member ids with changed entry order releases",
    ]);
    let state = &outputs[0].releases[0];
    assert_eq!(state.eligible, BTreeSet::from(["a".to_string()]));
    assert_eq!(state.observable.states["front"], "present");
    let stuck = &outputs[1].releases[0];
    assert_eq!(stuck.observable.stuck["front"], vec!["a".to_string()]);
    let space = &outputs[2].releases[0];
    assert!(space.observable.stuck.is_empty());
    assert_eq!(space.space_observables["hive"].stuck["front"], vec!["a".to_string()]);
    let layered = &outputs[3].releases[0];
    assert_eq!(layered.observable.entries, vec![seen("a"), someone("front")]);
    assert_eq!(
        layered.observable.layered,
        LayeredView {
            layers: vec![SeenLayer {
                layer_id: "front".to_string(),
                entries: vec![
                    SeenEntry::Someone,
                    SeenEntry::Subject {
                        subject_type: SubjectType::Member,
                        subject_id: "a".to_string(),
                        is_primary: false,
                        stuck: false,
                    }
                ],
            }],
        }
    );
    let order = &outputs[4].releases[0];
    assert_eq!(order.observable.entries, vec![seen("b"), seen("a")]);
}

#[test]
fn release_plan_persisted_draws_and_latest_due_join() {
    let outputs = run_release_named(&[
        "per-cause and per-front floors with persisted draws",
        "latest-due join across follow and space paths",
        "stored schedule is never shortened and persisted draws decide",
        "persisted stored draws override mismatched fact draws before path dues",
        "no due shorter than acceptance plus settle and applicable delays",
    ]);
    let per_cause = &outputs[0].releases;
    assert_eq!(per_cause[0].id.as_str(), "f-now-switch");
    assert_eq!(per_cause[0].due_at, 15_000, "switch notify now allowed only where allow_now");
    assert_eq!(per_cause[1].id.as_str(), "f-now-fact");
    assert_eq!(per_cause[1].due_at, 105_000, "identity fact never bypasses the delay");
    assert_eq!(per_cause[2].id.as_str(), "f-fronts");
    assert_eq!(per_cause[2].due_at, 316_000, "per-front join at the latest permitted front");

    let join = &outputs[1].releases[0];
    assert_eq!(join.due_at, 915_000, "follow/space paths join at the latest due");
    assert_eq!(join.paths.len(), 2);
    assert_eq!(join.paths[0].due_at, 75_000);
    assert_eq!(join.paths[1].due_at, 915_000);

    let stored = &outputs[2].releases;
    assert_eq!(stored[0].due_at, 75_000, "draw 0");
    assert_eq!(stored[1].due_at, 105_000, "draw 30000");
    let kept = stored.iter().find(|a| a.id.as_str() == "f-stored").unwrap();
    assert_eq!(kept.floor, 105_000);
    assert_eq!(kept.due_at, 500_000, "persisted due is a lower bound");
    assert_eq!(kept.draws.delay, 30000, "mismatched Fact.draws is overridden by stored draws");
    assert_eq!(kept.paths[0].delay_ms, 90000);
    assert_eq!(kept.paths[0].due_at, 105000);

    let mismatch = &outputs[3].releases[0];
    assert_eq!(mismatch.due_at, 105_000);
    assert_eq!(mismatch.paths[0].due_at, 105_000);
    assert_eq!(mismatch.paths[0].delay_ms, 90_000);
    assert_eq!(mismatch.draws.delay, 30000, "persisted draw selected before path due");

    let floor = &outputs[4].releases[0];
    assert_eq!(floor.due_at, 235_000);
    assert_eq!(floor.floor, 235_000);
    assert!(floor.due_at >= floor.accepted_floor + 15_000 + 120_000 + 60_000 + 30_000);
}

/// H3/H4: a permitted follow beside an ineligible space releases the follower but withholds
/// only that space's revision (no space observable, no space path, explicit space withheld).
/// Persisted per-fact/path/space/reader draws, floors and dues are authoritative before dues are
/// computed and survive a rebuild; the strictest reader's persisted due is in the space maximum.
#[test]
fn release_plan_h3_space_withholding_and_h4_persisted_dues() {
    let cases = release_cases();
    let outputs = run_release_named(&[
        "H3 permitted follow beside an ineligible space withholds only that space",
        "H4 space readers keep distinct persisted dues and space draws through rebuild",
        "H4 fact path and reader path schedules persist draws floors and dues on rebuild",
    ]);
    let mixed = &outputs[0];
    assert_eq!(mixed.releases.len(), 1);
    let action = &mixed.releases[0];
    assert!(action.space_observables.is_empty(), "ineligible Hive must not receive an observable");
    assert!(action.paths.iter().all(|p| p.kind.as_str() != "space" && p.path.as_str() != "hive"));
    assert_eq!(action.paths.len(), 1);
    assert_eq!(action.paths[0].path, "follow-body");
    assert_eq!(
        mixed.withheld,
        vec![release::Withheld {
            id: "f-mixed".to_string(),
            space: Some("hive".to_string()),
            reason: "ineligible_reader".to_string(),
        }]
    );

    let readers = &outputs[1].releases[0];
    assert_eq!(readers.due_at, 900_000, "strictest reader's persisted due wins");
    assert_eq!(readers.floor, 850_000, "persisted floors are never shortened");
    assert_eq!(readers.space_observables.len(), 1);
    assert_eq!(readers.paths[1].path, "hive");
    assert_eq!(readers.paths[1].kind, "space");
    assert_eq!(readers.paths[1].due_at, 900_000);
    assert_eq!(readers.paths[1].delay_ms, 60_000, "persisted space draw is selected");
    assert_eq!(readers.paths[0].due_at, 105_000);
    assert_eq!(readers.paths[0].delay_ms, 90_000, "persisted fact draw is selected");

    let paths = &outputs[2].releases[0];
    assert_eq!(paths.due_at, 950_000, "persisted old-path due still bounds a rebuild");
    assert_eq!(paths.floor, 900_000);
    assert_eq!(paths.paths[0].due_at, 900_000);
    assert_eq!(paths.paths[0].delay_ms, 90_000, "fact path persisted draw is selected");
    assert_eq!(paths.paths[1].due_at, 950_000);
    assert_eq!(paths.paths[1].delay_ms, 60_000, "space own persisted draw is selected");
    // Replanning with the same persisted schedules is deterministic and never shortens a due.
    let input = &cases
        .iter()
        .find(|c| c.name.as_str() == "H4 fact path and reader path schedules persist draws floors and dues on rebuild")
        .unwrap()
        .input;
    let first = release::plan(input);
    let replay = release::plan(input);
    assert_eq!(first, replay);
}

/// M1: switch follow paths use the shared `notify::due_at` occurred-time/late-arrival rule,
/// while identity facts and space paths keep their acceptance-based floors and never honour
/// `notify: now` or a switch's late spread.
#[test]
fn release_plan_m1_switch_occurred_late_and_acceptance_floors() {
    let outputs = run_release_named(&[
        "M1 switch due uses occurred time and late spread while identity keeps acceptance floor",
        "M1 space path keeps acceptance floor never switch occurred or notify now",
    ]);
    let releases = &outputs[0].releases;
    assert_eq!(releases[0].id.as_str(), "f-switch-late");
    assert_eq!(releases[0].due_at, 10_865_000, "occurred 0 + past-on-arrival late spread");
    assert_eq!(releases[0].paths[0].delay_ms, 60_000);
    assert_eq!(releases[1].id.as_str(), "f-identity-now");
    assert_eq!(releases[1].due_at, 10_875_000, "identity fact keeps acceptance + settle + delay");
    assert_eq!(releases[1].paths[0].delay_ms, 60_000);
    let space = &outputs[1].releases[0];
    assert_eq!(space.due_at, 10_875_000, "space path stays on acceptance floor");
    assert_eq!(space.paths[0].due_at, 10_875_000);
    assert_eq!(space.paths[0].kind, "space");
}

/// Parent timing regression adapted to revised typed types: replanning under a different
/// ceiling keeps the journal's persisted draw for every path, and neither a stale journal nor a
/// stale pending-row schedule can pull a waiting reveal forward (both stale schedule floors are
/// maxed with the row's own due/floor).
#[test]
fn replan_uses_journal_draw_and_never_shortens_a_waiting_reveal() {
    let mut input = release_cases()
        .into_iter()
        .find(|case| case.name == "stored schedule is never shortened and persisted draws decide")
        .unwrap()
        .input;
    input.facts.retain(|f| f.id == "f-stored");
    input.facts[0].draws.delay = 0;
    // The old policy was shorter. The new 60-120 s range uses the original 30 s draw.
    input.stored[0].due_at = 50_000;
    input.stored[0].floor = 45_000;
    let result = release::plan(&input);
    assert_eq!(result.releases[0].due_at, 105_000);
    assert_eq!(result.releases[0].paths[0].delay_ms, 90_000);
    assert_eq!(result.releases[0].draws, input.stored[0].draws);

    let mut pending = release::PendingReveal {
        id: "waiting".into(),
        due_at: 500_000,
        floor: 420_000,
        planned: vec![seen("a")],
        planned_allowed: vec![release::PlannedAllowed { planned: seen("a"), allowed: Some(seen("a")) }],
        ..Default::default()
    };
    input.stored[0].id = pending.id.clone();
    pending.stored = Some(input.stored[0].clone());
    input.pending = vec![pending];
    input.stored[0].due_at = 600_000;
    for expected in [600_000, 500_000] {
        let result = release::plan(&input);
        assert!(
            matches!(&result.pending[0], release::PendingAction::Keep {
                due_at, floor: 420_000, ..
            } if *due_at == expected),
            "expected due {expected}, got {:?}",
            result.pending[0]
        );
        input.stored.clear();
    }
}

#[test]
fn late_follow_sets_the_shared_space_floor() {
    run_release_named(&["A shared switch waits for a reader's late follow"]);
}

#[test]
fn a_waiting_switch_cannot_clear_a_displayed_state_early() {
    run_release_named(&["A displayed state has its own due"]);
}

#[test]
fn condition_layer_access_is_local_to_each_front() {
    run_one_shown_named(&[
        "Layer on H only, testing not present on G",
        "Layer on H only, testing present on G",
        "Layer on H only, testing present on H",
    ]);
}
