//! R2f2b (IDENTITY_STEP2 row 12, §4): the one external relation reader. Another account is shown
//! relations and directory `others` only from its last released identity revision
//! (`identity_release::visible_relations` / `released_others`); current restrictions take away at
//! once and nothing is added before a release. The matrix runs the six checks of IDENTITY_STEP2's
//! "External release reader matrix" over all six surfaces: `profiles` (cards, directory, relation
//! lists) is where relations are shown, and every other surface (posts, spaces, blobs, the
//! notifier's follower view and space front status) is held to leaking none of it at every step.

use crate::common;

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
    /// Kai's own subsystem, with June inside.
    fn subsystem_of_kai(&mut self) -> String {
        self.w.caps.extend(["ident1", "ident4m"].map(String::from));
        let (a, kai, june) = (self.a.clone(), self.kai.clone(), self.june.clone());
        let group = self.w.group(&a, "Attic", "subsystem");
        self.w.group_member(&a, &group, &june);
        self.w.subsystem(&a, &kai, &group);
        group
    }
    /// A switch of that subsystem, as the apps write it.
    fn flip(&mut self, group: &str, effects: Value) -> String {
        let (a, scope) = (self.a.clone(), self.scope());
        let (ty, patches) = chorus_core::identity::template_patches(&a, "contains").unwrap();
        for patch in patches {
            self.w.push(&a, "reltype.set", &scope, &ty, patch).expect("reltype.set");
        }
        let source: String = self
            .w
            .c
            .query_row("SELECT op_id FROM pref WHERE key = ?1", [format!("member_subsystem:{}", self.kai)], |r| {
                r.get(0)
            })
            .unwrap();
        let mut row = json!({"form": "v2", "type_id": ty, "visibility": {"mode": "private"}, "migration_source": source,
            "ends": [{"role": "from", "kind": "member", "id": self.kai}, {"role": "to", "kind": "group", "id": group}]});
        row.as_object_mut().unwrap().extend(effects.as_object().unwrap().clone());
        let id = chorus_core::identity::legacy_contains_id(&a, &self.kai);
        self.w.push(&a, "relationship.set", &scope, &id, row).expect("relationship.set");
        id
    }
    fn layers(&mut self, layers: Value) {
        let (a, scope) = (self.a.clone(), self.scope());
        let pref = json!({"device": "", "key": "identity.fronting_layers", "value": layers});
        let id = self.w.id();
        self.w.push(&a, "pref.set", &scope, &id, pref).expect("pref.set");
    }
    fn release(&self, now: i64) -> usize {
        identity_release::tick(&self.w.c, now).unwrap().len()
    }
    /// Deploy R2f2b over what is stored now: before it the release journal had not begun (no
    /// relation staged or released, no activation), then the server starts and activates.
    fn deploy(&mut self) -> bool {
        self.w.c.execute("DELETE FROM identity_release_viewer", []).unwrap();
        self.w.c.execute("DELETE FROM server_meta WHERE key=?1", [identity_release::BASELINE_KEY]).unwrap();
        let at = self.w.at();
        identity_release::activate(&self.w.c, at).unwrap()
    }
    /// The relation ids `viewer`'s profile view lists for Kai, sorted.
    fn ids_to(&self, viewer: &str) -> Vec<String> {
        let mut ids: Vec<String> = self.shown_to(viewer).into_iter().map(|(id, _, _)| id).collect();
        ids.sort();
        ids
    }
    /// What robin's profile view lists for Kai: (relation id, target id or label, note).
    fn shown(&self) -> Vec<(String, String, String)> {
        self.shown_to(&self.b)
    }
    fn shown_to(&self, viewer: &str) -> Vec<(String, String, String)> {
        let v = profiles::relationships(&self.w.c, viewer, &self.a, &self.kai).unwrap();
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let target = r["target"]["id"].as_str().or(r["target"]["name"].as_str()).unwrap_or_default();
                (r["id"].as_str().unwrap().into(), target.into(), r["note"].as_str().unwrap_or_default().into())
            })
            .collect()
    }
    /// Robin's view of the source's directory: its member list, which the target directory
    /// (`GET /relationships/targets`) must list exactly as well (one listing rule for both).
    fn directory(&self) -> BTreeSet<String> {
        let v = profiles::members(&self.w.c, &self.b, &self.a).unwrap();
        let members: BTreeSet<String> =
            v["items"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap().to_string()).collect();
        let v = profiles::targets(&self.w.c, &self.b).unwrap();
        let targets: BTreeSet<String> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["account_id"] == json!(self.a))
            .map(|m| m["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(targets, members, "the target directory lists what the member list lists");
        members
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
        assert!(
            released.actions.iter().all(|v| v.observable.relations.get("rows").is_none_or(|r| r == &json!([]))),
            "(4) {how}: revision emptied"
        );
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

    // (7) A pre-activation baseline: what the profile showed before the journal began is shown at
    // once after activation, with no release; a private or hidden-end baseline row reaches no
    // surface, and a tick changes nothing.
    let mut f = fix();
    let (june, fox) = (f.june.clone(), f.fox.clone());
    let public = f.relate(&june, "note-base-public", json!({"mode": "server"}), json!({}));
    f.relate(&june, "note-base-private", json!({"mode": "private"}), json!({}));
    f.relate(&fox, "note-base-fox", json!({"mode": "server"}), json!({}));
    assert!(f.deploy());
    assert_eq!(f.ids_to(&f.b), vec![public.clone()], "(7) kept at once");
    f.no_leak(&["note-base-private", "note-base-fox", fox.as_str()], "(7)");
    f.release(LATER);
    assert_eq!(f.ids_to(&f.b), vec![public], "(7) a tick changes nothing");
    f.no_leak(&["note-base-private", "note-base-fox", fox.as_str()], "(7) after a tick");

    // (8) S1a: the row a subsystem's switches write, whatever they are, is no relation to anybody else, not even
    // when its type and both ends may be seen; nothing waits because of it, and a change of layers stages nothing.
    let mut f = fix();
    let group = f.subsystem_of_kai();
    let public = f.relate(&f.june.clone(), "note-public", json!({"mode": "server"}), json!({}));
    f.release(LATER);
    let (before, staged) = (f.surfaces(), f.staged());
    for see in [json!(true), json!(null), json!("inherit")] {
        let row = f.flip(
            &group,
            json!({"see": {"forward": see, "back": "inherit"}, "shown": {"forward": "inherit", "back": see}}),
        );
        f.layers(json!(["front"]));
        assert_eq!((f.surfaces(), f.staged()), (before.clone(), staged.clone()), "(8) at once");
        f.release(LATER);
        assert_eq!(f.surfaces(), before, "(8) after a release");
        assert_eq!(f.ids_to(&f.b), vec![public.clone()], "(8)");
        f.no_leak(&[row.as_str(), group.as_str()], "(8)");
    }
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

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// (a) Deploying takes no relation away (§15.25: only new facts wait): right after activation a
/// non-follower and a follower see exactly what the pre-R2f2b profile rule showed them, and a
/// restart, a backup check or a worker tick changes none of it.
#[test]
fn deploy_takes_no_relation_away() {
    let mut f = fix();
    let wren = f.w.account("person", "wren");
    let june = f.june.clone();
    let public = f.relate(&june, "note-public", json!({"mode": "server"}), json!({}));
    let followers = f.relate(&june, "note-followers", json!({"mode": "followers"}), json!({}));
    f.relate(&june, "note-private", json!({"mode": "private"}), json!({}));
    f.relate(&f.fox.clone(), "note-fox", json!({"mode": "server"}), json!({}));
    assert!(f.deploy(), "activation seeds the baseline");
    let check = |f: &Fix, step: &str| {
        assert_eq!(f.ids_to(&wren), vec![public.clone()], "{step}: a non-follower keeps the public relation");
        assert_eq!(f.ids_to(&f.b), sorted(vec![public.clone(), followers.clone()]), "{step}: a follower keeps both");
        assert_eq!(f.directory(), BTreeSet::from([f.kai.clone(), f.june.clone()]), "{step}");
        f.no_leak(&["note-private", "note-fox", f.fox.as_str()], step);
    };
    check(&f, "after activation");
    let at = f.w.at();
    assert!(!identity_release::activate(&f.w.c, at).unwrap(), "a restart does not seed again");
    check(&f, "after a restart");
    assert_eq!(identity_release::verify(&f.w.c).unwrap(), 0, "the baseline passes the backup check");
    f.release(LATER);
    check(&f, "after a tick");
    let own = profiles::relationships(&f.w.c, &f.a, &f.a, &f.kai).unwrap();
    assert_eq!(own.as_array().unwrap().len(), 4, "the owner still reads its rows live");
}

/// The server's start seeds the baseline (deploying over a database from before R2f2b), and only
/// once: a restart after relations were added changes nothing, so they stay new facts.
#[test]
fn server_start_activates_the_baseline_once() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("release-baseline-{}-{nonce:x}", std::process::id()));
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = dir.clone();
    let start = || {
        let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
        let c = chorus_server::open_for_server(&cfg, &lock).unwrap();
        drop(lock);
        c
    };
    let baselines = |c: &rusqlite::Connection| -> i64 {
        c.query_row("SELECT count(*) FROM identity_release_viewer WHERE audience_id='*baseline'", [], |r| r.get(0))
            .unwrap()
    };
    let relate = |c: &rusqlite::Connection, id: &str| {
        c.execute(
            "INSERT INTO relationship(id,account_id,from_member_id,to_kind,to_id,type_id,note,visibility,created_at)
             VALUES (?1,'acct','m1','member','m2','t','n','{\"mode\":\"server\"}',0)",
            [id],
        )
        .unwrap();
    };
    {
        let c = start();
        // a database from before R2f2b: relations, and no activation yet
        c.execute("DELETE FROM server_meta WHERE key=?1", [identity_release::BASELINE_KEY]).unwrap();
        c.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('acct','system','acct',0)", []).unwrap();
        for m in ["m1", "m2"] {
            c.execute(
                "INSERT INTO member(id,account_id,name,visibility,created_at) VALUES (?1,'acct',?1,'{\"mode\":\"server\"}',0)",
                [m],
            )
            .unwrap();
        }
        c.execute("INSERT INTO relationship_type(id,account_id,name) VALUES ('t','acct','partner')", []).unwrap();
        relate(&c, "r1");
    }
    let c = start();
    assert!(chorus_server::db::meta(&c, identity_release::BASELINE_KEY).unwrap().is_some(), "activated at start");
    assert_eq!(baselines(&c), 1, "the existing relation is in the baseline");
    let seeded: String = c
        .query_row("SELECT released FROM identity_release_viewer WHERE audience_id='*baseline'", [], |r| r.get(0))
        .unwrap();
    relate(&c, "r2");
    drop(c);
    let c = start();
    let after: String = c
        .query_row("SELECT released FROM identity_release_viewer WHERE audience_id='*baseline'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after, seeded, "a restart seeds nothing new");
    assert!(!after.contains("\"r2\""));
    drop(c);
    let _ = std::fs::remove_dir_all(dir);
}

/// (b) A relation added after activation is a new fact: a follower sees it only at its reveal, a
/// viewer with no reveal path never does; the baseline stays as it was for both.
#[test]
fn a_relation_added_after_deploy_waits_for_a_reveal() {
    let mut f = fix();
    let wren = f.w.account("person", "wren");
    let june = f.june.clone();
    let base = f.relate(&june, "note-base", json!({"mode": "server"}), json!({}));
    f.deploy();
    let new = f.relate(&june, "note-new", json!({"mode": "server"}), json!({}));
    assert_eq!(f.ids_to(&wren), vec![base.clone()]);
    assert_eq!(f.ids_to(&f.b), vec![base.clone()], "not before its reveal");
    let due = f.due().expect("the new relation waits for a reveal");
    f.release(due - 1);
    assert_eq!(f.ids_to(&f.b), vec![base.clone()], "not before its due");
    f.release(due);
    assert_eq!(f.ids_to(&f.b), sorted(vec![base.clone(), new.clone()]), "at its reveal");
    f.release(LATER);
    assert_eq!(f.ids_to(&wren), vec![base], "never to a viewer without a reveal path");
    let text = profiles::profile(&f.w.c, &wren, &f.a, &f.kai).unwrap().unwrap_or_default().to_string();
    assert!(!text.contains("note-new"), "{text}");
}

/// (c) A restriction on a baseline relation removes it at once for everyone; giving it back is a
/// new fact. The same for an edited note (the old text is withdrawn, the new one waits) and for a
/// narrowed member audience (a gate: widening it back returns nothing to a non-follower).
#[test]
fn a_restricted_baseline_relation_goes_at_once_and_waits_to_return() {
    for how in ["privatize", "note", "member"] {
        let mut f = fix();
        let wren = f.w.account("person", "wren");
        let june = f.june.clone();
        let rel = f.relate(&june, "note-base", json!({"mode": "server"}), json!({}));
        f.deploy();
        assert_eq!(f.ids_to(&wren), vec![rel.clone()], "{how}: baseline");
        let (a, kai) = (f.a.clone(), f.kai.clone());
        match how {
            "privatize" => f.edit(&rel, json!({"visibility": {"mode": "private"}})),
            "note" => f.edit(&rel, json!({"note": "note-edited"})),
            _ => f.w.visible(&a, &kai, json!({"mode": "followers"}), json!({})),
        }
        assert!(f.ids_to(&wren).is_empty(), "{how}: gone at once for a non-follower");
        if how != "member" {
            assert!(f.ids_to(&f.b).is_empty(), "{how}: gone at once for a follower");
        }
        match how {
            "privatize" => f.edit(&rel, json!({"visibility": {"mode": "server"}})),
            "member" => f.w.visible(&a, &kai, json!({"mode": "server"}), json!({})),
            _ => {}
        }
        assert!(f.ids_to(&wren).is_empty(), "{how}: giving it back adds nothing at once");
        if how != "member" {
            assert!(f.ids_to(&f.b).is_empty(), "{how}: not to a follower either");
            let due = f.due().expect("the returned relation waits for a reveal");
            f.release(due - 1);
            assert!(f.ids_to(&f.b).is_empty(), "{how}: not before its due");
            f.release(due);
            assert_eq!(f.ids_to(&f.b), vec![rel.clone()], "{how}: back at its reveal");
        }
        f.release(LATER);
        assert!(f.ids_to(&wren).is_empty(), "{how}: never back without a reveal path");
        let text = profiles::profile(&f.w.c, &wren, &f.a, &f.kai).unwrap().unwrap_or_default().to_string();
        assert!(!text.contains("note-base") && !text.contains("note-edited"), "{how}: {text}");
        if how == "note" {
            assert_eq!(f.shown()[0].2, "note-edited", "the follower has the new note at its reveal");
        }
    }
}

/// (d) A baseline relation whose end is another account's member: when that account hides the
/// member (privatizes or archives it) and shows it again, the row does not come back from the
/// baseline. Its return is a new fact: a non-follower never gets it, a follower only at a reveal.
#[test]
fn a_baseline_relation_to_another_accounts_hidden_end_waits_to_return() {
    for how in ["privatize", "archive"] {
        let mut f = fix();
        let wren = f.w.account("person", "wren");
        let zed = f.w.account("system", "zed");
        let sol = f.w.member(&zed, "Sol");
        f.w.visible(&zed, &sol, json!({"mode": "server"}), json!({}));
        let rel = f.relate(&sol, "note-foreign", json!({"mode": "server"}), json!({}));
        f.deploy();
        assert_eq!(f.ids_to(&wren), vec![rel.clone()], "{how}: baseline for a non-follower");
        assert_eq!(f.ids_to(&f.b), vec![rel.clone()], "{how}: baseline for a follower");
        let scope = format!("account:{zed}");
        match how {
            "privatize" => f.w.visible(&zed, &sol, json!({"mode": "private"}), json!({})),
            _ => f.w.archive(&zed, &sol),
        }
        assert!(f.ids_to(&wren).is_empty(), "{how}: hidden at once for a non-follower");
        assert!(f.ids_to(&f.b).is_empty(), "{how}: hidden at once for a follower");
        match how {
            "privatize" => f.w.visible(&zed, &sol, json!({"mode": "server"}), json!({})),
            _ => {
                f.w.op(&zed, "member.unarchive", &scope, &sol, json!({}));
            }
        }
        assert!(f.ids_to(&wren).is_empty(), "{how}: showing the end again returns nothing at once");
        assert!(f.ids_to(&f.b).is_empty(), "{how}: not to a follower either");
        let due = f.due().expect("the returned relation waits for a reveal");
        f.release(due - 1);
        assert!(f.ids_to(&f.b).is_empty(), "{how}: not before its due");
        f.release(due);
        assert_eq!(f.ids_to(&f.b), vec![rel.clone()], "{how}: back for a follower at its reveal");
        f.release(LATER);
        assert!(f.ids_to(&wren).is_empty(), "{how}: never back without a reveal path");
        let text = profiles::profile(&f.w.c, &wren, &f.a, &f.kai).unwrap().unwrap_or_default().to_string();
        assert!(!text.contains("note-foreign"), "{how}: {text}");
    }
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

/// Over random timelines of edits and worker ticks, starting from a random pre-activation
/// baseline: right after activation robin and wren see every baseline row the old rule showed
/// them; what robin is shown only ever grows at a tick that released something; an edit can only
/// take away (a restriction), and a tick that released nothing changes nothing. Wren, who has no
/// reveal path, only ever loses rows and never sees one created after activation.
#[test]
fn follower_surfaces_only_change_at_reveal_times() {
    for seed in 1..=12u64 {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let mut f = fix();
        let wren = f.w.account("person", "wren");
        let mut rels: Vec<String> = Vec::new();
        let mut legacy = Vec::new();
        for i in 0..rng.below(4) {
            let hidden_end = rng.below(4) == 0;
            let to = if hidden_end { f.fox.clone() } else { f.june.clone() };
            let public = rng.below(3) != 0;
            let vis = if public { json!({"mode": "server"}) } else { json!({"mode": "private"}) };
            let rel = f.relate(&to, &format!("b{i}"), vis, json!({}));
            if public && !hidden_end {
                legacy.push(rel.clone());
            }
            rels.push(rel);
        }
        f.deploy();
        let legacy = sorted(legacy);
        assert_eq!(f.ids_to(&f.b), legacy, "seed {seed}: the follower keeps the baseline");
        assert_eq!(f.ids_to(&wren), legacy, "seed {seed}: the non-follower keeps the baseline");
        let mut seen = f.shown();
        let mut dir = f.directory();
        let mut wren_seen = f.ids_to(&wren);
        let mut clock = common::identity::NOW;
        let group = f.subsystem_of_kai();
        for step in 0..40 {
            let ctx = format!("seed {seed} step {step}");
            let wren_now = f.ids_to(&wren);
            for id in &wren_now {
                assert!(wren_seen.contains(id), "{ctx}: wren was shown {id}, not in the baseline left");
            }
            wren_seen = wren_now;
            match rng.below(8) {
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
                5 => {
                    // S1a: our own settings, which may neither show nor move anything
                    let on = [json!(true), json!(null), json!("inherit")][rng.below(3) as usize].clone();
                    match rng.below(3) {
                        0 => f.layers(json!(["front"])),
                        1 => f.layers(json!(["front", "cocon"])),
                        _ => {
                            f.flip(
                                &group,
                                json!({"see": {"forward": on, "back": on}, "shown": {"forward": on, "back": on}}),
                            );
                        }
                    }
                    assert_eq!(f.shown(), seen, "{ctx}: a switch or the layers changed the view");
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

#[test]
fn baseline_membership_foreign_bucket() {
    membership_round_trip("buckets");
}

#[test]
fn baseline_membership_foreign_followers() {
    membership_round_trip("followers");
}

#[test]
fn baseline_membership_owner_following() {
    membership_round_trip("following");
}

#[test]
fn baseline_membership_foreign_friends() {
    membership_round_trip("friends");
}

#[test]
fn baseline_foreign_account_profile() {
    membership_round_trip("account");
}

#[test]
fn baseline_deleted_bucket_reopens() {
    membership_round_trip("reopen");
}

fn membership_round_trip(case: &str) {
    let mode = match case {
        "account" => "followers",
        "reopen" => "buckets",
        other => other,
    };
    let mut f = fix();
    let viewer = f.b.clone();
    let peer = f.w.account("person", "wren");
    let profile = case == "account";
    let foreign = f.w.account(if profile { "person" } else { "system" }, "zed");
    let sol = f.w.member_with(&foreign, json!({"name":"Sol","is_self":profile}));
    let owner = if mode == "following" { &f.a } else { &foreign };
    let bucket = f.w.bucket(owner, "close", json!({}));
    let stranger = f.w.account("person", "finch");
    if mode == "buckets" {
        f.w.follow(&stranger, owner);
        f.w.bucket_assign(owner, &bucket, &stranger);
    }
    let mut follow = String::new();
    for v in [&peer, &viewer] {
        if mode != "following" {
            follow = f.w.follow(v, owner);
        }
        if matches!(mode, "friends" | "following") {
            follow = f.w.follow(owner, v);
        }
        if mode == "buckets" {
            f.w.bucket_assign(owner, &bucket, v);
        }
    }
    let server = json!({"mode":"server"});
    let gate = if mode == "buckets" { json!({"mode":mode,"bucket_ids":[bucket]}) } else { json!({"mode":mode}) };
    let owner = owner.clone();
    let (row, end) = if mode == "following" { (gate, server) } else { (server, gate) };
    f.w.visible(&foreign, &sol, json!({"mode":"server"}), json!({}));
    let rel = if profile {
        f.relate(&foreign, "foreign", row, json!({"to_kind":"account"}))
    } else {
        f.relate(&sol, "foreign", row, json!({}))
    };
    f.w.visible(&foreign, &sol, end, json!({}));
    f.deploy();
    if mode == "buckets" {
        assert_eq!(f.ids_to(&stranger), std::slice::from_ref(&rel));
        f.w.op(
            &owner,
            "bucket.unassign",
            &format!("account:{owner}"),
            &bucket,
            json!({"follower_account_id":stranger}),
        );
        // No intermediate read and no reveal path from A.
        f.w.bucket_assign(&owner, &bucket, &stranger);
        assert!(f.ids_to(&stranger).is_empty());
    }
    assert_eq!(f.ids_to(&viewer), std::slice::from_ref(&rel));
    assert_eq!(f.ids_to(&peer), std::slice::from_ref(&rel));
    let (follower, target) =
        if matches!(mode, "friends" | "following") { (&owner, &viewer) } else { (&viewer, &owner) };
    if case == "reopen" {
        f.w.op(&owner, "bucket.delete", &format!("account:{owner}"), &bucket, json!({}));
    } else if mode == "buckets" {
        f.w.op(&owner, "bucket.unassign", &format!("account:{owner}"), &bucket, json!({"follower_account_id":viewer}));
    } else {
        f.w.op(target, "follow.end", &format!("account:{target}"), &follow, json!({}));
    }
    assert!(f.ids_to(&viewer).is_empty(), "lost access");
    if case == "reopen" {
        assert!(f.ids_to(&peer).is_empty());
        let set = f.w.op(&owner, "bucket.set", &format!("account:{owner}"), &bucket, json!({"name":"again"}));
        assert!(f.ids_to(&peer).is_empty());
        // A set does not clear a deletion tombstone today. Simulate a reopen with
        // assignments retained, then run the real post-projection staging path.
        f.w.c.execute("UPDATE bucket SET deleted_at=NULL WHERE id=?1", [&bucket]).unwrap();
        identity_release::on_op(&f.w.c, &set, set.time()).unwrap();
    } else if mode == "buckets" {
        f.w.bucket_assign(&owner, &bucket, &viewer);
    } else {
        f.w.follow(follower, target);
    }
    assert!(f.ids_to(&viewer).is_empty(), "membership alone cannot restore the baseline");
    if case != "reopen" {
        assert_eq!(f.ids_to(&peer), std::slice::from_ref(&rel));
    }
    let due = f.due().expect("A stages the return");
    f.release(due - 1);
    assert!(f.ids_to(&viewer).is_empty());
    f.release(due);
    assert_eq!(identity_release::verify(&f.w.c).unwrap(), 0);
    assert_eq!(f.ids_to(&viewer), std::slice::from_ref(&rel));
    if mode == "buckets" {
        assert!(f.ids_to(&stranger).is_empty());
        f.w.follow(&stranger, &f.a);
        assert!(f.ids_to(&stranger).is_empty());
        f.release(LATER);
        assert_eq!(f.ids_to(&stranger), [rel]);
    }
}

#[test]
fn baseline_membership_pending_follow_at_deploy() {
    let mut f = fix();
    let viewer = f.w.account("person", "wren");
    let foreign = f.w.account("system", "zed");
    let sol = f.w.member(&foreign, "Sol");
    f.w.visible(&foreign, &sol, json!({"mode":"server"}), json!({}));
    let rel = f.relate(&sol, "foreign", json!({"mode":"server"}), json!({}));
    f.w.visible(&foreign, &sol, json!({"mode":"followers"}), json!({}));
    let request = f.w.id();
    let scope = format!("account:{foreign}");
    f.w.server_op(
        &foreign,
        "follow.request",
        &scope,
        &request,
        json!({"follower_account_id":viewer, "target_account_id":foreign}),
    );
    f.deploy();
    assert!(f.ids_to(&viewer).is_empty());
    f.w.server_op(&foreign, "follow.accept", &scope, &request, json!({}));
    assert!(f.ids_to(&viewer).is_empty(), "accepting a pending request cannot widen the baseline");
    f.release(LATER);
    assert!(f.ids_to(&viewer).is_empty(), "no reveal path from the source");
    f.w.follow(&viewer, &f.a);
    f.release(LATER);
    assert_eq!(f.ids_to(&viewer), [rel]);
}

#[test]
fn purging_a_viewer_preserves_other_viewers_baseline() {
    use chorus_server::data_locations::{self, TargetKind};
    let mut f = fix();
    let peer = f.w.account("person", "wren");
    let other = f.w.account("person", "finch");
    f.w.follow(&peer, &f.a);
    let rel = f.relate(&f.june.clone(), "local", json!({"mode":"followers"}), json!({}));
    f.deploy();
    let baseline = |f: &Fix| {
        f.w.c
            .query_row("SELECT released FROM identity_release_viewer WHERE audience_id='*baseline'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap()
    };
    let original = baseline(&f);
    let third = f.w.account("person", "linnet");
    for viewer in [&other, &third] {
        f.w.follow(viewer, &f.a);
    }
    let purge = |id: &str| {
        data_locations::select(&f.w.c, &[], Some(id)).unwrap();
        for t in data_locations::TABLES.iter().filter(|t| t.name.starts_with("identity_")) {
            data_locations::erase_table(&f.w.c, t, TargetKind::Account, Some(id), "{}").unwrap();
        }
    };
    let drops = || {
        f.w.c
            .query_row("SELECT count(*) FROM identity_baseline_hidden WHERE source_id=?1", [&f.a], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(drops(), 2);
    purge(&other);
    assert_eq!(drops(), 1);
    assert_eq!(baseline(&f), original);
    assert_eq!(f.ids_to(&peer), [rel]);
    purge(&f.a);
    assert_eq!(drops(), 0);
}

#[test]
fn incoming_relation_probes_use_relationship_to() {
    // Explain the production statement itself, keeping the SQL inside the audited function.
    let body = include_str!("../../src/identity_release.rs").split_once("fn relations_ending_at(").unwrap().1;
    let sql = body.split('"').nth(1).unwrap();
    let w = World::new();
    let mut explain = w.c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    for member in [None, Some("member")] {
        let plan = explain
            .query_map(rusqlite::params!["owner", member], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            plan.iter().filter(|step| step.contains("SEARCH relationship USING INDEX relationship_to")).count(),
            3,
            "{plan:?}"
        );
    }
}
