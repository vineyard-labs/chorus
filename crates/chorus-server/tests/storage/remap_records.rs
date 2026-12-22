//! IDENTITY §3.2/§3.3, step 1 slice I3a (D-520): remap records on the server, through the real
//! ingest path (`ingest::accept`): what ingest refuses beyond `op::validate_new`, what the projection
//! writes, that the server's loader reads the rows as a device's projection does (both through
//! `lineage::from_rows`), that a rebuild derives the same rows and needs, and that the account's
//! needs gain `ident2` once, which puts a device that does not state it below the gate (§11.1).

use crate::common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::lineage::{self, FOREIGN_MEMBER, FULL_NAMES_EVERY_MEMBER, SHARING_LATER};
use chorus_core::op::Op;
use chorus_core::sync::CAP_IDENT2;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{accounts, ingest, project, remap};
use common::identity::World;
use serde_json::{Value, json};

/// Push as `who`'s device stating `caps`: the result's error, or the accepted op.
fn push(
    w: &mut World,
    who: &str,
    caps: &[&str],
    kind: &str,
    entity: &str,
    payload: Value,
) -> Result<Op, (String, String)> {
    let at = w.at();
    let n = (at / 1000 % 0xffff) as u32;
    let o = Op {
        id: new_id(at as u64, [(n % 251) as u8; 10]),
        kind: kind.into(),
        v: 1,
        scope: format!("account:{who}"),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(at as u64, 0, n),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let s = ingest::Session {
        caps: caps.iter().map(|c| c.to_string()).collect(),
        account_id: who.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    };
    let (r, new) = ingest::accept(&w.c, &s, o, at, false).unwrap();
    match (r.error, new) {
        (None, Some(new)) => Ok(new.op),
        (Some(e), _) => Err((e.code, e.message)),
        (None, None) => Err(("duplicate".into(), String::new())),
    }
}

const NEW: &[&str] = &[CAP_IDENT2];

fn replaced(from: &str, to: &str) -> Value {
    json!({"id": "e1", "from": [from], "to": [to], "mode": "replaced", "past": "heirs"})
}

fn partial(entries: Value) -> Value {
    json!({"effective_at": 100, "scope": "partial", "entries": entries})
}

fn count(w: &World, sql: &str, id: &str) -> i64 {
    w.c.query_row(sql, [id], |r| r.get(0)).unwrap()
}

/// The rows a remap projects, read back by the loader as a device reads them from its own
/// projection; the needs gain `ident2` once; a device that does not state it is then read-only.
#[test]
fn a_remap_projects_its_rows_and_the_account_needs_ident2_once() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let fern = w.member(&a, "Fern");
    assert!(accounts::needs(&w.c, &a).unwrap().is_empty(), "no remap, no need");
    let rm = w.id();
    let entries = json!([
        replaced(&wren, &ember),
        {"id": "e2", "from": [fern], "to": [], "mode": "unknown", "past": "keep"},
    ]);
    let mut payload = partial(entries);
    payload["companion_ids"] = json!([w.id()]);
    let create = push(&mut w, &a, &[], "remap.create", &rm, payload).expect("the first remap");
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), [CAP_IDENT2]);
    assert_eq!(count(&w, "SELECT count(*) FROM remap_entry WHERE remap_id = ?1", &rm), 2);
    assert_eq!(count(&w, "SELECT count(*) FROM remap_member WHERE remap_id = ?1", &rm), 3);

    // The device that wrote it does not state ident2: it is now below the gate (D-520, §4.11).
    let (code, _) = push(&mut w, &a, &[], "member.set", &wren, json!({"name": "W"})).expect_err("read-only");
    assert_eq!(code, "upgrade_required");

    // A reversal and a re-apply, from a device that states it.
    let reverse = push(&mut w, &a, NEW, "remap.reverse", &rm, json!({"reversed": true})).expect("reverse");
    let reversed: Option<i64> =
        w.c.query_row("SELECT reversed_at FROM remap WHERE id = ?1", [&rm], |r| r.get(0)).unwrap();
    assert!(reversed.is_some());
    let again = push(&mut w, &a, NEW, "remap.reverse", &rm, json!({"reversed": false})).expect("re-apply");
    let second = w.id();
    let other = push(&mut w, &a, NEW, "remap.create", &second, partial(json!([replaced(&ember, &fern)]))).unwrap();
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), [CAP_IDENT2], "once, sorted, never twice");

    // The server's loader and a device's projection read the same lineage (`lineage::from_rows`).
    let ops = [&create, &reverse, &again, &other];
    let device = lineage::from_projection(&chorus_core::model::project(ops), &a);
    let server = remap::load(&w.c, &a).unwrap();
    assert_eq!(server, device);
    assert_eq!(server.remaps.len(), 2);
    assert!(!server.remaps[0].reversed, "the re-apply won");
    assert_eq!(server.remaps[0].companion_ids.len(), 1);
    assert_eq!(lineage::resolve(&server, &wren, 50, 150, lineage::Reading::Record).ids, std::slice::from_ref(&fern));

    // A rebuild derives the same rows and the same needs from the log.
    let before = (
        count(&w, "SELECT count(*) FROM remap WHERE account_id = ?1", &a),
        count(&w, "SELECT count(*) FROM remap_member m JOIN remap r ON r.id = m.remap_id WHERE r.account_id = ?1", &a),
    );
    project::rebuild(&mut w.c).unwrap();
    assert_eq!(remap::load(&w.c, &a).unwrap(), server);
    assert_eq!(accounts::needs(&w.c, &a).unwrap(), [CAP_IDENT2]);
    assert_eq!(
        (
            count(&w, "SELECT count(*) FROM remap WHERE account_id = ?1", &a),
            count(
                &w,
                "SELECT count(*) FROM remap_member m JOIN remap r ON r.id = m.remap_id WHERE r.account_id = ?1",
                &a
            ),
        ),
        before
    );
}

/// What ingest refuses (§3.2, D-119), one rule at a time, with the texts a screen may show.
#[test]
fn ingest_refuses_what_the_records_do_not_allow() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("system", "b");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let robin = w.member(&b, "Robin");
    // made before the first remap: the World's own pushes state no caps, so they go read-only then
    let fern = w.member(&a, "Fern");
    let gone = w.member(&a, "Gone");
    w.archive(&a, &gone);
    let refused = |w: &mut World, who: &str, kind: &str, entity: &str, payload: Value| -> String {
        push(w, who, NEW, kind, entity, payload).expect_err("refused").1
    };

    // Another account's member anywhere in it: from, to, root, maintainer.
    for payload in [
        partial(json!([replaced(&robin, &ember)])),
        partial(json!([replaced(&wren, &robin)])),
        json!({"effective_at": 100, "scope": "local", "root": robin, "entries": [replaced(&wren, &ember)]}),
        json!({"effective_at": 100, "scope": "partial", "maintainer": robin, "entries": [replaced(&wren, &ember)]}),
    ] {
        let rm = w.id();
        assert_eq!(refused(&mut w, &a, "remap.create", &rm, payload), FOREIGN_MEMBER);
    }
    // An id the server does not know yet passes (made offline, on its way).
    let rm = w.id();
    let unknown = w.id();
    push(&mut w, &a, NEW, "remap.create", &rm, partial(json!([replaced(&wren, &unknown)]))).expect("unknown heir");

    // A companion op that belongs to another account.
    let theirs = push(&mut w, &b, NEW, "member.set", &robin, json!({"name": "Rob"})).unwrap();
    let mut payload = partial(json!([replaced(&wren, &ember)]));
    payload["companion_ids"] = json!([theirs.id]);
    let rm2 = w.id();
    assert_eq!(refused(&mut w, &a, "remap.create", &rm2, payload), remap::FOREIGN_COMPANION);

    // A second create for the same id, by its own account (immutable, like a message).
    assert_eq!(
        refused(&mut w, &a, "remap.create", &rm, partial(json!([replaced(&ember, &wren)]))),
        remap::ALREADY_EXISTS
    );

    // A reversal of another account's remap.
    let why = refused(&mut w, &b, "remap.reverse", &rm, json!({"reversed": true}));
    assert_eq!(why, "that remap belongs to another account");

    // Step 1 shares no remap (§4.11); the core's refusal is the one the server gives.
    let mut shared = partial(json!([replaced(&wren, &ember)]));
    shared["visibility"] = json!({"mode": "friends"});
    let rm3 = w.id();
    assert!(refused(&mut w, &a, "remap.create", &rm3, shared).contains(SHARING_LATER));

    // A full remap names every live member the server knows, in a from or a to; an archived or
    // deleted member is not live.
    let full = |entries: Value| json!({"effective_at": 100, "scope": "full", "entries": entries});
    let rm4 = w.id();
    let missing = full(json!([replaced(&wren, &ember)]));
    assert_eq!(refused(&mut w, &a, "remap.create", &rm4, missing), FULL_NAMES_EVERY_MEMBER);
    let every = full(json!([
        replaced(&wren, &ember),
        {"id": "e2", "from": [fern], "to": [], "mode": "dormant", "past": "keep"},
    ]));
    push(&mut w, &a, NEW, "remap.create", &rm4, every).expect("every live member named");
}
