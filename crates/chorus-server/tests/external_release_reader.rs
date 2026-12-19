//! R2f2b (IDENTITY_STEP2 row 12, §4): the one external relation reader. Another account is shown
//! relations and directory `others` only from its last released identity revision
//! (`identity_release::visible_relations` / `released_others`); current restrictions take away at
//! once and nothing is added before a release. The matrix runs the six checks of IDENTITY_STEP2's
//! "External release reader matrix" over all six surfaces: `profiles` (cards, directory, relation
//! lists) is where relations are shown, and every other surface (posts, spaces, blobs, the
//! notifier's follower view and space front status) is held to leaking none of it at every step.

mod common;

use chorus_server::{identity_release, notifier, posts, profiles, space_fronts, spaces};
use common::identity::World;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const LATER: i64 = i64::MAX / 4;

struct Fix {
    w: World,
    /// the source account (lanterns) and the viewer that follows it (robin)
    a: String,
    b: String,
    kai: String,
    june: String,
    /// a private member of `a`: a hidden end
    fox: String,
    ty: String,
    space: String,
}

fn fix() -> Fix {
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let fox = w.member(&a, "Foxglove");
    for m in [&kai, &june] {
        w.visible(&a, m, json!({"mode": "server"}), json!({}));
    }
    w.c.execute("UPDATE member SET avatar_blob='avatar-fox' WHERE id=?1", [&fox]).unwrap();
    w.follow(&b, &a);
    let ty = w.id();
    let scope = format!("account:{a}");
    w.op(&a, "reltype.set", &scope, &ty, json!({"name": "partner"}));
    let space = w.space(&a, "shared", "Den");
    w.join(&a, &space, &b);
    w.post_at(&a, &[kai.as_str()], "hello from kai", common::identity::NOW + 5_000);
    Fix { w, a, b, kai, june, fox, ty, space }
}

impl Fix {
    fn scope(&self) -> String {
        format!("account:{}", self.a)
    }
    fn relate(&mut self, to: &str, note: &str, visibility: Value, extra: Value) -> String {
        let id = self.w.id();
        let mut payload = json!({"from_member_id": self.kai, "to_kind": "member", "to_id": to, "type_id": self.ty,
                                 "note": note, "visibility": visibility});
        if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        let (a, scope) = (self.a.clone(), self.scope());
        self.w.push(&a, "relationship.set", &scope, &id, payload).expect("relationship.set");
        id
    }
    fn edit(&mut self, rel: &str, patch: Value) {
        let (a, scope) = (self.a.clone(), self.scope());
        self.w.push(&a, "relationship.set", &scope, rel, patch).expect("relationship.set");
    }
    /// A sparse edit of a v2 (ends) row, which names its form.
    fn edit_v2(&mut self, rel: &str, mut patch: Value) {
        patch["form"] = json!("v2");
        self.edit(rel, patch);
    }
    fn release(&self, now: i64) -> usize {
        identity_release::tick(&self.w.c, now).unwrap().len()
    }
    /// What robin's profile view lists for Kai: (relation id, target id or label, note).
    fn shown(&self) -> Vec<(String, String, String)> {
        let v = profiles::relationships(&self.w.c, &self.b, &self.a, &self.kai).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let target = r["target"]["id"].as_str().or(r["target"]["name"].as_str()).unwrap_or_default();
                (r["id"].as_str().unwrap().into(), target.into(), r["note"].as_str().unwrap_or_default().into())
            })
            .collect()
    }
    fn directory(&self) -> BTreeSet<String> {
        let v = profiles::members(&self.w.c, &self.b, &self.a).unwrap();
        v["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect()
    }
    /// Every surface's answer to robin, by surface.
    fn surfaces(&self) -> Vec<(&'static str, String)> {
        let c = &self.w.c;
        let (a, b) = (self.a.as_str(), self.b.as_str());
        vec![
            (
                "profiles",
                format!(
                    "{} {} {}",
                    profiles::members(c, b, a).unwrap(),
                    profiles::profile(c, b, a, &self.kai).unwrap().unwrap_or_default(),
                    profiles::targets(c, b).unwrap()
                ),
            ),
            ("posts", posts::list(c, b, &Default::default()).unwrap().to_string()),
            ("spaces", spaces::list(c, b).map(|v| v.to_string()).unwrap_or_default()),
            ("blobs", profiles::blob_visible(c, b, "avatar-fox").unwrap().to_string()),
            (
                "notifier",
                notifier::follower_view_at(c, b, a, LATER).unwrap().map(|v| v.to_string()).unwrap_or_default(),
            ),
            ("space_fronts", space_fronts::list(c, b, &self.space).map(|v| v.to_string()).unwrap_or_default()),
        ]
    }
    /// None of `secrets` reaches robin through any surface.
    fn no_leak(&self, secrets: &[&str], step: &str) {
        for (surface, text) in self.surfaces() {
            for s in secrets {
                assert!(!text.contains(s), "{step}: {surface} leaked {s}: {text}");
            }
            if surface == "blobs" {
                assert_eq!(text, "false", "{step}: the hidden end's avatar is never granted");
            }
        }
    }
    fn staged(&self) -> Option<String> {
        self.w
            .c
            .query_row(
                "SELECT staged FROM identity_release_viewer WHERE source_id=?1 AND audience_id=?2",
                [&self.a, &self.b],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
    }
    fn due(&self) -> Option<i64> {
        self.w
            .c
            .query_row(
                "SELECT due_at FROM identity_release_viewer WHERE source_id=?1 AND audience_id=?2",
                [&self.a, &self.b],
                |r| r.get::<_, Option<i64>>(0),
            )
            .ok()
            .flatten()
    }
}

/// A `one_shown` pair between Kai and June, stored end order June then Kai: the directory keeps the
/// lead half (June) and hides Kai (§1.6, a54).
fn one_shown_pair(f: &mut Fix, visibility: Value) -> String {
    let (a, scope) = (f.a.clone(), f.scope());
    let ty = f.w.id();
    f.w.op(&a, "reltype.set", &scope, &ty, json!({"name": "dual", "is_symmetric": true}));
    f.w.push(
        &a,
        "reltype.set",
        &scope,
        &ty,
        json!({"directional": false, "priority": 25, "ends": {"peer": ["member"]},
               "one_shown": {"scopes": ["others"]}}),
    )
    .expect("reltype.set v2");
    let rel = f.w.id();
    let ends =
        json!([{"role": "peer", "kind": "member", "id": f.june}, {"role": "peer", "kind": "member", "id": f.kai}]);
    f.w.push(
        &a,
        "relationship.set",
        &scope,
        &rel,
        json!({"form": "v2", "type_id": ty, "ends": ends, "visibility": visibility}),
    )
    .expect("relationship.set v2");
    rel
}

#[test]
fn external_release_reader_matrix() {
    // (1) A private relation is hidden, before and after its release, on every surface.
    let mut f = fix();
    f.relate(&f.june.clone(), "note-private", json!({"mode": "private"}), json!({}));
    f.release(LATER);
    assert!(f.shown().is_empty(), "(1) private");
    f.no_leak(&["note-private"], "(1)");

    // (2) a48: a public relation whose other end is hidden is hidden, and grants nothing of that end.
    let mut f = fix();
    f.relate(&f.fox.clone(), "note-hidden-end", json!({"mode": "server"}), json!({}));
    f.release(LATER);
    assert!(f.shown().is_empty(), "(2) a48");
    f.no_leak(&["note-hidden-end", f.fox.as_str(), "Foxglove"], "(2)");

    // (3) one_shown `others` changes only at a release: not at the edit, not at a switch.
    let mut f = fix();
    let both: BTreeSet<String> = [f.kai.clone(), f.june.clone()].into();
    let rel = one_shown_pair(&mut f, json!({"mode": "server"}));
    assert_eq!(f.directory(), both, "(3) nothing before the release");
    assert!(f.release(LATER) > 0);
    assert_eq!(f.directory(), BTreeSet::from([f.june.clone()]), "(3) the lead half after it");
    let (a, kai, june) = (f.a.clone(), f.kai.clone(), f.june.clone());
    f.w.legacy_switch(&a, json!([World::entry("front", &kai), World::entry("front", &june)]));
    assert_eq!(f.directory(), BTreeSet::from([f.june.clone()]), "(3) a switch moves nothing");
    f.edit_v2(&rel, json!({"visibility": {"mode": "private"}}));
    assert_eq!(f.directory(), BTreeSet::from([f.june.clone()]), "(3) a widening waits for its release");
    f.release(LATER);
    assert_eq!(f.directory(), both, "(3) released");
    f.no_leak(&[f.fox.as_str()], "(3)");

    // (4) last-row cleanup: deletion and privatization are restrictions, so the row leaves the
    // released revision at once (§10.2: a removal of access cancels immediately) and nothing waits
    // to be released; giving it back is a new fact. Expiry, a clock passing, is a scheduled
    // cleanup release: (5).
    for how in ["delete", "privatize"] {
        let mut f = fix();
        let rel = f.relate(&f.june.clone(), "note-cleanup", json!({"mode": "server"}), json!({}));
        f.release(LATER);
        assert_eq!(f.shown().len(), 1, "(4) {how}: shown once released");
        match how {
            "delete" => {
                let (a, scope) = (f.a.clone(), f.scope());
                f.w.op(&a, "relationship.delete", &scope, &rel, json!({}));
            }
            _ => f.edit(&rel, json!({"visibility": {"mode": "private"}})),
        }
        assert!(f.shown().is_empty(), "(4) {how}: a restriction removes at once");
        let released =
            identity_release::released_view(&f.w.c, &f.a, identity_release::Audience::Viewer(&f.b)).unwrap().unwrap();
        assert!(released.actions.iter().all(|v| v.observable.relations.is_null()), "(4) {how}: revision emptied");
        assert!(f.staged().is_none(), "(4) {how}: nothing left to release");
        if how == "privatize" {
            f.edit(&rel, json!({"visibility": {"mode": "server"}}));
            assert!(f.shown().is_empty(), "(4) giving it back waits for a release");
            f.release(LATER);
            assert_eq!(f.shown().len(), 1, "(4) back at its release");
            f.edit(&rel, json!({"visibility": {"mode": "private"}}));
        }
        f.no_leak(&["note-cleanup"], "(4)");
    }

    // (5) A time-only boundary without a switch: a timed `one_shown` row (only v2 rows carry time
    // bounds) starts hiding Kai at its start and stops at its end (a last-row expiry), each only at
    // a release after the bound; a clock passing changes nothing by itself.
    let mut f = fix();
    let both: BTreeSet<String> = [f.kai.clone(), f.june.clone()].into();
    let start = common::identity::NOW + 3_600_000;
    let end = start + 3_600_000;
    let rel = one_shown_pair(&mut f, json!({"mode": "server"}));
    f.edit_v2(&rel, json!({"since_at": start, "until_at": end}));
    f.release(start - 1);
    assert_eq!(f.directory(), both, "(5) not in force yet");
    let due = f.due().expect("(5) the start bound is scheduled");
    assert!(due >= start, "(5) never before the bound: {due} < {start}");
    f.release(due - 1);
    assert_eq!(f.directory(), both, "(5) not before its due");
    f.release(due);
    assert_eq!(f.directory(), BTreeSet::from([f.june.clone()]), "(5) at the start bound's release");
    let due = f.due().expect("(5) the end bound is scheduled");
    assert!(due >= end);
    assert!(f.staged().unwrap().contains("\"last_row_expired\""), "(5) a last-row expiry");
    f.release(due - 1);
    assert_eq!(f.directory(), BTreeSet::from([f.june.clone()]), "(5) a clock passing changes nothing");
    f.release(due);
    assert_eq!(f.directory(), both, "(5) expired at its release");
    let switches: i64 = f.w.c.query_row("SELECT count(*) FROM op WHERE kind LIKE 'front.%'", [], |r| r.get(0)).unwrap();
    assert_eq!(switches, 0, "(5) no switch");

    // (6) D-531: a loss while a revision waits only loses. The rest of the waiting revision is
    // kept, never sooner than planned.
    let mut f = fix();
    let keep = f.relate(&f.june.clone(), "note-keep", json!({"mode": "server"}), json!({}));
    let lose = f.relate(&f.june.clone(), "note-lose", json!({"mode": "server"}), json!({}));
    let planned = f.due().unwrap();
    f.edit(&lose, json!({"visibility": {"mode": "private"}}));
    let replanned = f.due().unwrap();
    assert!(replanned >= planned, "(6) never sooner: {replanned} < {planned}");
    assert!(f.shown().is_empty(), "(6) nothing before the release");
    f.release(replanned);
    let ids: Vec<String> = f.shown().into_iter().map(|(id, _, _)| id).collect();
    assert_eq!(ids, vec![keep], "(6) the kept row is released, the lost one is not");
    f.no_leak(&["note-lose"], "(6)");
}

/// An account with no relation rows: nothing is staged, nothing is released, and every surface
/// answers exactly as before any of this.
#[test]
fn accounts_without_relations_see_no_change() {
    let f = fix();
    let before = f.surfaces();
    let rows: i64 = f.w.c.query_row("SELECT count(*) FROM identity_release_viewer", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "no relation, no journal row");
    assert_eq!(f.release(LATER), 0);
    assert_eq!(f.surfaces(), before);
    assert_eq!(f.directory(), BTreeSet::from([f.kai.clone(), f.june.clone()]));
    assert!(f.shown().is_empty());
}

/// The owner sees its own rows live, private ones and hidden ends included, with no release.
#[test]
fn the_owner_reads_its_own_rows_live() {
    let mut f = fix();
    f.relate(&f.june.clone(), "mine", json!({"mode": "private"}), json!({}));
    f.relate(&f.fox.clone(), "mine too", json!({"mode": "private"}), json!({}));
    let own = profiles::relationships(&f.w.c, &f.a, &f.a, &f.kai).unwrap();
    assert_eq!(own.as_array().unwrap().len(), 2, "{own}");
}

/// A viewer who lost their reveal path keeps what was released, but a restriction still takes it
/// away for good: giving it back reaches nobody without a path (§10.2, §15.25).
#[test]
fn a_former_follower_keeps_only_what_restrictions_leave() {
    let mut f = fix();
    let rel = f.relate(&f.june.clone(), "note-public", json!({"mode": "server"}), json!({}));
    f.release(LATER);
    assert_eq!(f.shown().len(), 1);
    let follow: String = f
        .w
        .c
        .query_row("SELECT id FROM follow WHERE follower_account_id=?1 AND target_account_id=?2", [&f.b, &f.a], |r| {
            r.get(0)
        })
        .unwrap();
    let (a, scope) = (f.a.clone(), f.scope());
    f.w.op(&a, "follow.end", &scope, &follow, json!({}));
    assert_eq!(f.shown().len(), 1, "a server-wide row released before stays");
    let status: String = f.w.c.query_row("SELECT status FROM follow WHERE id=?1", [&follow], |r| r.get(0)).unwrap();
    assert_eq!(status, "ended");
    f.edit(&rel, json!({"visibility": {"mode": "private"}}));
    assert!(f.shown().is_empty());
    let released: String =
        f.w.c
            .query_row("SELECT coalesce(released,'') FROM identity_release_viewer WHERE audience_id=?1", [&f.b], |r| {
                r.get(0)
            })
            .unwrap();
    assert!(!released.contains("note-public"), "taken out of the released revision: {released}");
    f.edit(&rel, json!({"visibility": {"mode": "server"}}));
    f.release(LATER);
    assert!(f.shown().is_empty(), "never given back without a reveal path");
}

/// A tiny deterministic generator for the property test.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Over random timelines of edits and worker ticks: what robin is shown only ever grows at a tick
/// that released something; an edit can only take away (a restriction), and a tick that released
/// nothing changes nothing.
#[test]
fn follower_surfaces_only_change_at_reveal_times() {
    for seed in 1..=12u64 {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut f = fix();
        let mut rels: Vec<String> = Vec::new();
        let mut seen = f.shown();
        let mut dir = f.directory();
        let mut clock = common::identity::NOW;
        for step in 0..40 {
            let ctx = format!("seed {seed} step {step}");
            match rng.below(7) {
                0 | 1 => {
                    let to = if rng.below(4) == 0 { f.fox.clone() } else { f.june.clone() };
                    let vis = if rng.below(3) == 0 { json!({"mode": "private"}) } else { json!({"mode": "server"}) };
                    rels.push(f.relate(&to, &format!("n{step}"), vis, json!({})));
                }
                2 if !rels.is_empty() => {
                    let r = rels[rng.below(rels.len() as u64) as usize].clone();
                    let vis = if rng.below(2) == 0 { json!({"mode": "private"}) } else { json!({"mode": "server"}) };
                    f.edit(&r, json!({"visibility": vis}));
                }
                3 if !rels.is_empty() => {
                    let r = rels[rng.below(rels.len() as u64) as usize].clone();
                    f.edit(&r, json!({"note": format!("edited {step}")}));
                }
                4 if !rels.is_empty() => {
                    let r = rels.remove(rng.below(rels.len() as u64) as usize);
                    let (a, scope) = (f.a.clone(), f.scope());
                    f.w.op(&a, "relationship.delete", &scope, &r, json!({}));
                }
                _ => {
                    clock = clock.max(f.w.at()) + rng.below(4) as i64 * 600_000;
                    let released = f.release(clock);
                    let now = f.shown();
                    let now_dir = f.directory();
                    if released == 0 {
                        assert_eq!(now, seen, "{ctx}: a tick without a release changed the view");
                        assert_eq!(now_dir, dir, "{ctx}");
                    }
                    seen = now;
                    dir = now_dir;
                    continue;
                }
            }
            let now = f.shown();
            for item in &now {
                assert!(seen.contains(item), "{ctx}: an edit added {item:?} before its release");
            }
            assert_eq!(f.directory(), dir, "{ctx}: the directory moved without a release");
            seen = now;
        }
    }
}

/// The per-request cost the R2f2b brief asks for: 500 members, 300 relation rows, one follower.
/// A directory read adds one keyed journal read (and one JSON parse) per request, never one per
/// member; a profile read adds that plus one keyed relationship read for the member. Run with
/// `--ignored --nocapture` for the numbers.
#[test]
#[ignore]
fn reader_cost_500_members_300_rows() {
    let mut w = World::new();
    let a = w.account("system", "big");
    let b = w.account("person", "reader");
    w.c.execute("INSERT INTO relationship_type(id,account_id,name) VALUES ('t',?1,'partner')", [&a]).unwrap();
    let ids: Vec<String> = (0..500).map(|i| format!("m{i:03}")).collect();
    for (i, id) in ids.iter().enumerate() {
        w.c.execute(
            "INSERT INTO member(id,account_id,name,visibility,created_at) VALUES (?1,?2,?3,'{\"mode\":\"server\"}',0)",
            rusqlite::params![id, a, format!("Member {i}")],
        )
        .unwrap();
    }
    for i in 0..300 {
        w.c.execute(
            "INSERT INTO relationship(id,account_id,from_member_id,to_kind,to_id,type_id,note,visibility,created_at)
             VALUES (?1,?2,?3,'member',?4,'t','n','{\"mode\":\"server\"}',0)",
            rusqlite::params![format!("r{i:03}"), a, ids[i % 50], ids[(i + 1) % 500]],
        )
        .unwrap();
    }
    w.c.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,created_at) VALUES ('f',?1,?2,'active',0)",
        [&b, &a],
    )
    .unwrap();
    let t = std::time::Instant::now();
    identity_release::stage_relations(&w.c, &a, 0).unwrap();
    let stage = t.elapsed();
    identity_release::tick(&w.c, LATER).unwrap();
    let time = |f: &dyn Fn()| {
        f();
        let t = std::time::Instant::now();
        for _ in 0..20 {
            f();
        }
        t.elapsed() / 20
    };
    let with = time(&|| {
        profiles::members(&w.c, &b, &a).unwrap();
    });
    let profile = time(&|| {
        profiles::profile(&w.c, &b, &a, &ids[0]).unwrap();
    });
    let shown = profiles::relationships(&w.c, &b, &a, &ids[0]).unwrap().as_array().unwrap().len();
    // the same directory read with no journal row, for comparison
    w.c.execute("DELETE FROM identity_release_viewer", []).unwrap();
    let without = time(&|| {
        profiles::members(&w.c, &b, &a).unwrap();
    });
    println!(
        "stage (1 viewer, 300 rows): {stage:?}; directory 500 members: {with:?} released vs {without:?} without; \
         profile with {shown} relations: {profile:?}"
    );
    assert_eq!(shown, 6);
}
