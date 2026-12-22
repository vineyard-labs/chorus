//! Stage 1's key records at ingest and in the projection (ENCRYPTION.md §4.8 rows `key.root`,
//! `key.wrap`, `key.device`, `key.recovery`; D-504's algorithm fields, §4.9 "Algorithm checks";
//! E2a). Table-driven: one accepted and one refused row per check, then the projection.

use chorus_core::access::reference;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::keys::code::kid_public;
use chorus_core::op::Op;
use chorus_core::seal::enc::unb64;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{accounts, db, ingest, project};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

const NOW: i64 = 1_790_000_000_000;
const A: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000a";
const B: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000b";

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap()
}

/// The base records of the D-504 fixture: a setup root wrapping `dev_alpha` and the code key `r1`.
fn base(kind: &str) -> Value {
    fixture()["bases"][kind].clone()
}

/// `good`: the fixture's registered seal key of `dev_alpha`; `good2`: another P-256 key.
fn keys() -> (String, String) {
    let fx = fixture();
    (
        fx["registered"]["seal_key"].as_str().unwrap().to_string(),
        fx["bases"]["key.recovery"]["public"].as_str().unwrap().to_string(),
    )
}

/// Sign a root as its writing device does (D-508: the server verifies `self` and `chain`): both by
/// the key of the fixture's `root_sign_scalar`, the base root's signing key, which every root here
/// keeps; `account` is whose statement it is.
fn sign_for(account: &str, r: &mut Value) {
    let scalar = chorus_core::seal::enc::unb64_arr::<32>(fixture()["root_sign_scalar"].as_str().unwrap(), "s").unwrap();
    let key = chorus_core::keys::crypto::pkcs8(&chorus_core::keys::crypto::secret_from_scalar(&scalar).unwrap());
    chorus_core::keys::records::sign_root(r, account, &key, Some(&key)).unwrap();
}

/// [`sign_for`] Alpha.
fn sign(mut r: Value) -> Value {
    sign_for(A, &mut r);
    r
}

fn kid(spki_b64: &str) -> String {
    kid_public(&unb64(spki_b64, "spki").unwrap()).unwrap()
}

struct World {
    c: Connection,
    n: u32,
}

/// Alpha with `dev_alpha` (seal key `good`), `dev_beta` (seal key `good2`), `dev_plain` (no seal
/// key) and `dev_old` (signed out, seal key `good2`); Bravo with `dev_b`.
fn world() -> World {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    world_on(c)
}

fn world_on(c: Connection) -> World {
    let (good, good2) = keys();
    for a in [A, B] {
        c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [a]).unwrap();
        chorus_server::access::scope::grant(&c, a, &format!("account:{a}")).unwrap();
    }
    for (id, account, seal, revoked) in [
        ("dev_alpha", A, Some(good.as_str()), None),
        ("dev_beta", A, Some(good2.as_str()), None),
        ("dev_plain", A, None, None),
        ("dev_old", A, Some(good2.as_str()), Some(1)),
        ("dev_b", B, Some(good.as_str()), None),
    ] {
        c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at, revoked_at,
               seal_key, seal_alg, seal_sig)
             VALUES (?1, ?2, ?1, 'd', 'web', 'k', 0, ?3, ?4, CASE WHEN ?4 IS NULL THEN NULL ELSE 'p256' END,
               CASE WHEN ?4 IS NULL THEN NULL ELSE 'sig' END)",
            params![id, account, revoked, seal],
        )
        .unwrap();
    }
    World { c, n: 0 }
}

impl World {
    fn op(&mut self, kind: &str, account: &str, payload: Value) -> Op {
        self.n += 1;
        let n = self.n.to_be_bytes();
        Op {
            id: new_id(NOW as u64, [7, 7, 7, n[0], n[1], n[2], n[3], 7, 7, 7]),
            kind: kind.into(),
            v: 1,
            scope: format!("account:{account}"),
            entity_id: None,
            hlc: Hlc::new(NOW as u64, 0, 1),
            device_at: NOW,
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
        }
    }

    /// Push `payload` as `kind` from `device` of `account`: "ok" or the refusal's code.
    fn push_as(&mut self, account: &str, device: &str, kind: &str, payload: Value) -> String {
        let o = self.op(kind, account, payload);
        let s = ingest::Session {
            account_id: account.into(),
            device_id: device.into(),
            sample: ClockSample { server_time: NOW, mono: None, boot_id: None, offset_ms: 0 },
            // a device at its account's gate (ENCRYPTION §9.1): these tests are about the records
            caps: vec!["seal1".into()],
        };
        let (ack, _) = ingest::accept(&self.c, &s, o, NOW, false).unwrap();
        ack.error.map_or_else(|| "ok".to_string(), |e| e.code)
    }

    fn push(&mut self, kind: &str, payload: Value) -> String {
        self.push_as(A, "dev_alpha", kind, payload)
    }

    /// Push `o` from Alpha's `dev_alpha` with the hello's `caps`: "ok" or the refusal's code.
    fn push_caps(&mut self, caps: &[&str], o: Op) -> String {
        let s = ingest::Session {
            account_id: A.into(),
            device_id: "dev_alpha".into(),
            sample: ClockSample { server_time: NOW, mono: None, boot_id: None, offset_ms: 0 },
            caps: caps.iter().map(|c| (*c).to_string()).collect(),
        };
        let (ack, _) = ingest::accept(&self.c, &s, o, NOW, false).unwrap();
        ack.error.map_or_else(|| "ok".to_string(), |e| e.code)
    }

    fn count(&self, sql: &str) -> i64 {
        self.c.query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

/// The base root applied (epoch 1, setup): Alpha is sealed.
fn sealed() -> World {
    let mut w = world();
    assert_eq!(w.push("key.root", base("key.root")), "ok");
    w
}

/// A root of `epoch` > 1 (a sign-out) that otherwise is the base root.
fn next_root(epoch: u32) -> Value {
    let mut r = base("key.root");
    r["epoch"] = json!(epoch);
    r["reason"] = json!("signout");
    r["prev"] = json!("A".repeat(80));
    r["chain"] = json!({"by": A, "e": epoch - 1, "s": "A".repeat(86)});
    r["self"]["e"] = json!(epoch);
    r["kid"] = json!(format!("{}{}", "B".repeat(21), "A"));
    r["recovery"] = json!([]);
    r["wraps"] = json!([["device:dev_alpha", "A".repeat(167)]]);
    r["roster"] = json!([["device:dev_alpha", kid(&keys().0)]]);
    sign(r)
}

fn with(mut v: Value, f: impl FnOnce(&mut Value)) -> Value {
    f(&mut v);
    v
}

/// One row per §4.8 check: the world it starts from, the push, the answer.
#[test]
fn every_key_check_accepts_and_refuses() {
    let (good, good2) = keys();
    let root = base("key.root");
    let root_kid = root["kid"].as_str().unwrap().to_string();
    let device_beta =
        json!({"device_id": "dev_beta", "epoch": 1, "seal_alg": "p256", "seal_public": good2, "mac": "A".repeat(43)});
    type Row = (&'static str, bool, &'static str, &'static str, Value, &'static str);
    // (label, start sealed, device, kind, payload, expected)
    let rows: Vec<Row> = vec![
        // key.root
        (
            "root: the base setup root (its own kid need not be applied yet)",
            false,
            "dev_alpha",
            "key.root",
            root.clone(),
            "ok",
        ),
        (
            "root: a reason outside the six",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["reason"] = json!("lost")),
            "bad_request",
        ),
        (
            "root: self.e is not the epoch",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["self"]["e"] = json!(2)),
            "bad_request",
        ),
        (
            "root: self without its signer (§4.9 by/e/s)",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| drop(r["self"].as_object_mut().unwrap().remove("by"))),
            "bad_request",
        ),
        (
            "root: self by another account",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["self"]["by"] = json!(B)),
            "bad_request",
        ),
        (
            "root: chain by another account",
            true,
            "dev_alpha",
            "key.root",
            with(next_root(2), |r| r["chain"]["by"] = json!(B)),
            "bad_request",
        ),
        (
            "root: prev set at epoch 1",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["prev"] = json!("A".repeat(80))),
            "bad_request",
        ),
        (
            "root: mac of 42 characters",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["mac"] = json!("A".repeat(42))),
            "bad_request",
        ),
        (
            "root: at is no HLC",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["at"] = json!("yesterday")),
            "bad_request",
        ),
        (
            "root: wraps not sorted",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["wraps"] = json!([r["wraps"][1].clone(), r["wraps"][0].clone()]);
                r["roster"] = json!([r["roster"][1].clone(), r["roster"][0].clone()]);
            }),
            "bad_request",
        ),
        (
            "root: roster names other recipients than wraps",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["roster"][0][0] = json!("device:dev_beta")),
            "bad_request",
        ),
        (
            "root: a device wrap of 166 characters",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["wraps"][0][1] = json!("A".repeat(166))),
            "bad_request",
        ),
        (
            "root: a wrap to a signed-out device",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["wraps"][0][0] = json!("device:dev_old");
                r["roster"][0] = json!(["device:dev_old", kid(&keys().1)]);
            }),
            "forbidden",
        ),
        (
            "root: a wrap to a device with no seal key",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["wraps"][0][0] = json!("device:dev_plain");
                r["roster"][0][0] = json!("device:dev_plain");
            }),
            "forbidden",
        ),
        (
            "root: a wrap to another account's device",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["wraps"][0][0] = json!("device:dev_b");
                r["roster"][0][0] = json!("device:dev_b");
            }),
            "forbidden",
        ),
        (
            "root: token: refused until E8",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["wraps"] = json!([r["wraps"][0].clone(), r["wraps"][1].clone(), ["token:t1", "A".repeat(80)]]);
                r["roster"] = json!([r["roster"][0].clone(), r["roster"][1].clone(), ["token:t1", "A".repeat(22)]]);
            }),
            "forbidden",
        ),
        (
            "root: the roster's device kid is not its seal key's",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["roster"][0][1] = json!(kid(&keys().1))),
            "bad_request",
        ),
        (
            "root: the roster's recovery kid is not its public's",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["roster"][1][1] = json!(kid(&keys().0))),
            "bad_request",
        ),
        (
            "root: a wrap to a recovery rid nothing made",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| {
                r["recovery"] = json!([]);
            }),
            "forbidden",
        ),
        (
            "root: a recovery entry under another epoch",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["recovery"][0]["epoch"] = json!(2)),
            "bad_request",
        ),
        (
            "root: a recovery entry not in wraps",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["recovery"][0]["rid"] = json!("r9")),
            "bad_request",
        ),
        (
            "root: revoked naming a device nobody has",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["revoked"] = json!(["device:ghost"])),
            "forbidden",
        ),
        (
            "root: revoked naming a recipient",
            false,
            "dev_alpha",
            "key.root",
            with(root.clone(), |r| r["revoked"] = json!(["device:dev_alpha"])),
            "bad_request",
        ),
        ("root: the server writes a key record", false, "server", "key.root", root.clone(), "forbidden"),
        ("root: a token writes a key record", false, "token:t1", "key.root", root.clone(), "forbidden"),
        ("root: an epoch race (first wins)", true, "dev_alpha", "key.root", root.clone(), "conflict"),
        ("root: epoch 3 after 1", true, "dev_alpha", "key.root", next_root(3), "conflict"),
        (
            "root: epoch 2 after 1, revoking a signed-out device",
            true,
            "dev_alpha",
            "key.root",
            with(next_root(2), |r| r["revoked"] = json!(["device:dev_old"])),
            "ok",
        ),
        (
            "root: epoch 2 reusing rid r1",
            true,
            "dev_alpha",
            "key.root",
            with(next_root(2), |r| {
                r["recovery"] = json!([with(base("key.recovery"), |e| {
                    e["rid"] = json!("r1");
                    e["epoch"] = json!(2);
                })]);
                r["wraps"] = json!([r["wraps"][0].clone(), ["recovery:r1", "A".repeat(167)]]);
                r["roster"] = json!([r["roster"][0].clone(), ["recovery:r1", kid(&keys().1)]]);
            }),
            "conflict",
        ),
        // key.wrap
        (
            "wrap: to a roster-named device that has no key.device",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "device:dev_alpha", "c": "A".repeat(167)}),
            "ok",
        ),
        (
            "wrap: to a device neither in a roster nor added",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "device:dev_beta", "c": "A".repeat(167)}),
            "forbidden",
        ),
        (
            "wrap: to the code key",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "recovery:r1", "c": "A".repeat(167)}),
            "ok",
        ),
        (
            "wrap: to a recovery key nothing made",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "recovery:zz", "c": "A".repeat(167)}),
            "forbidden",
        ),
        (
            "wrap: of a root that is not applied (stale_key)",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": "Q".repeat(22), "to": "device:dev_alpha", "c": "A".repeat(167)}),
            "stale_key",
        ),
        (
            "wrap: a device wrap of 80 characters",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "device:dev_alpha", "c": "A".repeat(80)}),
            "bad_request",
        ),
        (
            "wrap: with a proof (approvals ride in key.device)",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "device:dev_alpha", "c": "A".repeat(167), "proof": "A".repeat(43)}),
            "bad_request",
        ),
        (
            "wrap: token: refused until E8",
            true,
            "dev_alpha",
            "key.wrap",
            json!({"kid": root_kid, "to": "token:t1", "c": "A".repeat(80)}),
            "forbidden",
        ),
        // key.device
        ("device: dev_beta added under epoch 1", true, "dev_alpha", "key.device", device_beta.clone(), "ok"),
        (
            "device: under an epoch with no applied root (stale_key)",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["epoch"] = json!(2)),
            "stale_key",
        ),
        (
            "device: not the registered seal key",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["seal_public"] = json!(good)),
            "bad_request",
        ),
        (
            "device: another account's device",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["device_id"] = json!("dev_b")),
            "forbidden",
        ),
        (
            "device: a signed-out device",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["device_id"] = json!("dev_old")),
            "forbidden",
        ),
        (
            "device: a link written by another device",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["link"] = json!("A".repeat(43))),
            "forbidden",
        ),
        (
            "device: a link written by the device itself",
            true,
            "dev_beta",
            "key.device",
            with(device_beta.clone(), |d| d["link"] = json!("A".repeat(43))),
            "ok",
        ),
        (
            "device: an approval by another device",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["approval"] = json!({"c": "A".repeat(167), "proof": "A".repeat(43)})),
            "ok",
        ),
        (
            "device: an approval written by the device itself",
            true,
            "dev_beta",
            "key.device",
            with(device_beta.clone(), |d| d["approval"] = json!({"c": "A".repeat(167), "proof": "A".repeat(43)})),
            "forbidden",
        ),
        (
            "device: an approval wrap of 80 characters",
            true,
            "dev_alpha",
            "key.device",
            with(device_beta.clone(), |d| d["approval"] = json!({"c": "A".repeat(80), "proof": "A".repeat(43)})),
            "bad_request",
        ),
        // key.recovery
        ("recovery: a new code key r2 under epoch 1", true, "dev_alpha", "key.recovery", base("key.recovery"), "ok"),
        (
            "recovery: under an epoch with no applied root (stale_key)",
            true,
            "dev_alpha",
            "key.recovery",
            with(base("key.recovery"), |r| r["epoch"] = json!(2)),
            "stale_key",
        ),
        (
            "recovery: rid r1 again (records never overwrite)",
            true,
            "dev_alpha",
            "key.recovery",
            with(base("key.recovery"), |r| r["rid"] = json!("r1")),
            "conflict",
        ),
        (
            "recovery: shares refused until E7",
            true,
            "dev_alpha",
            "key.recovery",
            with(base("key.recovery"), |r| r["kind"] = json!("shares")),
            "bad_request",
        ),
        (
            "recovery: private is no base64url",
            true,
            "dev_alpha",
            "key.recovery",
            with(base("key.recovery"), |r| r["private"] = json!("not base64!")),
            "bad_request",
        ),
        ("recovery: in another account's scope", true, "dev_b", "key.recovery", base("key.recovery"), "stale_key"),
    ];
    let mut failures = Vec::new();
    for (label, start_sealed, device, kind, payload, expected) in rows {
        let mut w = if start_sealed { sealed() } else { world() };
        let account = if device == "dev_b" { B } else { A };
        let got = w.push_as(account, device, kind, payload);
        if got != expected {
            failures.push(format!("{label}: expected {expected}, got {got}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// D-504's server-side cases (`fixtures/keys/alg.json`, §11.2) through ingest: the shape cases on
/// a plain account, the "against" cases with the base root applied and `dev_alpha` registered.
#[test]
fn the_alg_fixture_answers_at_ingest() {
    let fx = fixture();
    let mut failures = Vec::new();
    for case in fx["cases"].as_array().unwrap() {
        let kind = case["kind"].as_str().unwrap();
        let mut payload = fx["bases"][kind].clone();
        for set in case["set"].as_array().unwrap() {
            let path = set["path"].as_array().unwrap();
            let mut at = &mut payload;
            for step in &path[..path.len() - 1] {
                at = match step {
                    Value::String(k) => &mut at[k.as_str()],
                    n => &mut at[n.as_u64().unwrap() as usize],
                };
            }
            let last = path.last().unwrap();
            if set["value"] == json!({"$missing": true}) {
                at.as_object_mut().unwrap().remove(last.as_str().unwrap());
            } else {
                match last {
                    Value::String(k) => at[k.as_str()] = set["value"].clone(),
                    n => at[n.as_u64().unwrap() as usize] = set["value"].clone(),
                }
            }
        }
        // a key.device or key.recovery needs its root; a root needs the account to be plain
        let mut w = if kind == "key.root" { world() } else { sealed() };
        let got = w.push(kind, payload);
        let expect = case["expect"].as_str().unwrap();
        if got != expect {
            failures.push(format!("{}: expected {expect}, got {got}", case["description"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `base` with each `{path, value}` of a fixture case's `set` applied (`{"$missing": true}` removes).
fn patched(base: &Value, sets: &Value) -> Value {
    let mut payload = base.clone();
    for set in sets.as_array().unwrap() {
        let path = set["path"].as_array().unwrap();
        let mut at = &mut payload;
        for step in &path[..path.len() - 1] {
            at = match step {
                Value::String(k) => &mut at[k.as_str()],
                n => &mut at[n.as_u64().unwrap() as usize],
            };
        }
        let last = path.last().unwrap();
        if set["value"] == json!({"$missing": true}) {
            at.as_object_mut().unwrap().remove(last.as_str().unwrap());
        } else {
            match last {
                Value::String(k) => at[k.as_str()] = set["value"].clone(),
                n => at[n.as_u64().unwrap() as usize] = set["value"].clone(),
            }
        }
    }
    payload
}

/// The stage 1 amendments to `key.root`'s checks (`fixtures/keys/root.json`; D-508, D-511, §4.8)
/// through ingest: the shape cases on a plain account, the "against" cases after the base root and
/// each `before` root, pushed by the case's device. The fixture's devices are this world's.
#[test]
fn the_root_fixture_answers_at_ingest() {
    let fx: Value = serde_json::from_str(include_str!("../../../../fixtures/keys/root.json")).unwrap();
    assert_eq!(fx["account"], json!(A));
    let probe = world();
    for d in fx["devices"].as_array().unwrap() {
        let (active, seal): (bool, String) = probe
            .c
            .query_row(
                "SELECT revoked_at IS NULL, seal_key FROM device WHERE id = ?1 AND account_id = ?2",
                params![d["id"].as_str().unwrap(), A],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((json!(active), json!(seal)), (d["active"].clone(), d["seal_key"].clone()), "{}", d["id"]);
    }
    let alg = fixture();
    let base = base("key.root");
    let mut failures = Vec::new();
    for case in fx["cases"].as_array().unwrap() {
        let desc = case["description"].as_str().unwrap();
        let shape = case["phase"] == "shape";
        let mut w = if shape { world() } else { sealed() };
        for b in case["before"].as_array().into_iter().flatten() {
            let kind = b["kind"].as_str().unwrap_or("key.root");
            let mut r = patched(&alg["bases"][kind], &b["set"]);
            if kind == "key.root" {
                r = sign(r);
            }
            assert_eq!(w.push_as(A, b["device"].as_str().unwrap(), kind, r), "ok", "{desc}: a {kind} before it");
        }
        let device = case["device"].as_str().unwrap_or("dev_alpha");
        // signed as its device signs it, but for what `unsigned` names (root.json)
        let r = patched(&base, &case["set"]);
        let mut signed = sign(r.clone());
        for name in case["unsigned"].as_array().into_iter().flatten() {
            signed[name.as_str().unwrap()] = r[name.as_str().unwrap()].clone();
        }
        let got = w.push_as(A, device, "key.root", signed);
        let expect = case["expect"].as_str().unwrap();
        if got != expect {
            failures.push(format!("{desc}: expected {expect}, got {got}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{}",
        failures.join(
            "
"
        )
    );
}

/// The projection (§4.8, §5.2 step 6, §9.1): an applied root seals the account (`sealed_at`, `needs`
/// = `["seal1"]`), projects its `recovery` entries and marks the account's pending Links expired in
/// the same transaction (a redeemed one stays redeemed; another account's is untouched); an
/// approval is projected as the device's `key_wrap` with its proof.
#[test]
fn the_projection_seals_the_account_and_expires_its_pending_links() {
    let mut w = world();
    for (hash, account, state) in [("l1", A, "pending"), ("l2", A, "redeemed"), ("l3", B, "pending")] {
        w.c.execute(
            "INSERT INTO device_link (code_hash, account_id, link, link_kid, state, created_at) VALUES (?1, ?2, 'x', 'k', ?3, 0)",
            params![hash, account, state],
        )
        .unwrap();
    }
    assert_eq!(accounts::needs(&w.c, A).unwrap(), Vec::<String>::new());
    assert_eq!(w.push("key.root", base("key.root")), "ok");
    assert_eq!(accounts::needs(&w.c, A).unwrap(), vec!["seal1".to_string()]);
    let sealed_at = accounts::sealed_at(&w.c, A).unwrap().expect("sealed");
    let states: Vec<(String, String)> =
        w.c.prepare("SELECT code_hash, state FROM device_link ORDER BY code_hash")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(
        states,
        vec![("l1".into(), "expired".into()), ("l2".into(), "redeemed".into()), ("l3".into(), "pending".into())]
    );
    assert_eq!(
        w.count(
            "SELECT count(*) FROM key_recovery WHERE account_id = '0190a1b2-c3d4-7e5f-8a9b-00000000000a' AND rid = 'r1'"
        ),
        1
    );
    let (reason, kid_prev, ex_alg): (String, Option<String>, String) =
        w.c.query_row(
            "SELECT reason, kid_prev, exchange_alg FROM key_root WHERE account_id = ?1 AND epoch = 1",
            [A],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((reason.as_str(), kid_prev, ex_alg.as_str()), ("setup", None, "p256"));
    // a second root keeps sealed_at (first wins) and names the root below it
    assert_eq!(w.push("key.root", next_root(2)), "ok");
    assert_eq!(accounts::sealed_at(&w.c, A).unwrap(), Some(sealed_at));
    let kid_prev: Option<String> =
        w.c.query_row("SELECT kid_prev FROM key_root WHERE account_id = ?1 AND epoch = 2", [A], |r| r.get(0)).unwrap();
    assert_eq!(kid_prev.as_deref(), base("key.root")["kid"].as_str());
    // an approval is the approved device's wrap, with its proof
    let (_, good2) = keys();
    let approval = json!({"device_id": "dev_beta", "epoch": 2, "seal_alg": "p256", "seal_public": good2,
        "approval": {"c": "A".repeat(167), "proof": "P".repeat(42) + "A"}, "mac": "A".repeat(43)});
    assert_eq!(w.push("key.device", approval), "ok");
    let proof: Option<Option<String>> =
        w.c.query_row("SELECT proof FROM key_wrap WHERE account_id = ?1 AND to_name = 'device:dev_beta'", [A], |r| {
            r.get(0)
        })
        .optional()
        .unwrap();
    assert_eq!(proof.flatten().as_deref(), Some(&*("P".repeat(42) + "A")));
    assert_eq!(w.count("SELECT count(*) FROM key_device WHERE device_id = 'dev_beta' AND epoch = 2"), 1);
}

/// Before E2a the server stored `key.*` as unknown kinds, unchecked. A rebuild replays them through
/// the new arms: a row the checks would refuse is skipped, never an error, and the rest reproduces.
#[test]
fn a_rebuild_tolerates_stored_records_the_checks_would_refuse() {
    let mut w = sealed();
    assert_eq!(w.push("key.recovery", base("key.recovery")), "ok");
    // legacy rows, written straight into the log
    let mut junk = Vec::new();
    for (i, (kind, payload)) in [
        ("key.root", json!({"epoch": "one"})),
        ("key.root", with(base("key.root"), |r| r["exchange_alg"] = json!("p384"))),
        ("key.wrap", json!({"kid": "Q".repeat(22), "to": "device:dev_alpha", "c": "x"})),
        ("key.device", json!({"device_id": "dev_beta", "epoch": 9})),
        ("key.recovery", json!("not an object")),
    ]
    .into_iter()
    .enumerate()
    {
        let mut o = w.op(kind, A, payload);
        o.account_id = Some(A.into());
        o.device_id = Some("dev_alpha".into());
        o.occurred_at = Some(NOW + i as i64);
        o.received_at = Some(NOW + i as i64);
        chorus_server::oplog::insert(&w.c, &o, false, true).unwrap();
        junk.push(o.id);
    }
    let before: Vec<i64> = ["key_root", "key_roster", "key_wrap", "key_device", "key_recovery"]
        .iter()
        .map(|t| w.count(&format!("SELECT count(*) FROM {t}")))
        .collect();
    project::rebuild(&mut w.c).unwrap();
    let after: Vec<i64> = ["key_root", "key_roster", "key_wrap", "key_device", "key_recovery"]
        .iter()
        .map(|t| w.count(&format!("SELECT count(*) FROM {t}")))
        .collect();
    assert_eq!(after, before, "the legacy rows project nothing and the rebuild reproduces the rest");
    assert_eq!(accounts::needs(&w.c, A).unwrap(), vec!["seal1".to_string()]);
    assert!(accounts::sealed_at(&w.c, A).unwrap().is_some());
}

/// Every key table and the accounts' sealed state, as text, for comparing two databases.
/// The access reference's world over this database (D-445: the definition the server must agree
/// with): Alpha's log, the `device` rows, and the admission line from `server_meta` (none: admits
/// nothing, as `keys::admitted`).
fn reference(c: &Connection) -> reference::World {
    let ops = chorus_server::oplog::scope_after(c, &format!("account:{A}"), 0, usize::MAX).unwrap();
    let mut facts = reference::Facts {
        key_records_after_seq: Some(
            db::meta(c, chorus_server::keys::ADMITTED_AFTER).unwrap().map_or(i64::MAX, |l| l.parse().unwrap()),
        ),
        ..Default::default()
    };
    for a in [A, B] {
        facts.accounts.insert(
            a.into(),
            reference::AccountRecord { id: a.into(), kind: "system".into(), exists: true, ..Default::default() },
        );
    }
    let mut st = c.prepare("SELECT id, account_id, revoked_at IS NULL, seal_alg, seal_key FROM device").unwrap();
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                reference::DeviceFact {
                    account_id: r.get(1)?,
                    active: r.get(2)?,
                    seal_alg: r.get(3)?,
                    seal_key: r.get(4)?,
                },
            ))
        })
        .unwrap();
    facts.devices = rows.collect::<Result<_, _>>().unwrap();
    reference::World::from_log(&ops, &facts)
}

/// The reference's answer to `o` from Alpha's `dev_alpha` with `caps`: "ok" or the refusal's code.
fn reference_judges(w: &reference::World, caps: &[&str], o: &Op) -> String {
    let s = reference::Subject {
        account: A.into(),
        principal: reference::Principal::Device {
            device_id: "dev_alpha".into(),
            caps: caps.iter().map(|c| (*c).to_string()).collect(),
        },
        is_admin: false,
    };
    let d = reference::judge_write(w, &s, o, reference::Mode::Live, NOW);
    d.code().map_or_else(|| "ok".to_string(), str::to_string)
}

fn key_state(c: &Connection) -> Vec<String> {
    let mut out = Vec::new();
    for sql in [
        "SELECT account_id, epoch, kid, p, reason, at, kid_prev, exchange_alg, sign_alg, revoked, op_id FROM key_root ORDER BY 1, 2",
        "SELECT account_id, to_name, epoch, kid FROM key_roster ORDER BY 1, 2, 3",
        "SELECT account_id, kid, to_name, c, proof, op_id FROM key_wrap ORDER BY 1, 2, 3",
        "SELECT device_id, account_id, epoch, seal_alg, seal_public, link, mac, op_id FROM key_device ORDER BY 1",
        "SELECT account_id, rid, kind, alg, public_key, epoch, mac, op_id FROM key_recovery ORDER BY 1, 2",
        "SELECT id, sealed_at, needs FROM account ORDER BY 1",
        "SELECT code_hash, account_id, link, link_kid, state, device_id, created_at FROM device_link ORDER BY 1",
    ] {
        let mut st = c.prepare(sql).unwrap();
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                (0..n)
                    .map(|i| r.get::<_, rusqlite::types::Value>(i).map(|v| format!("{v:?}")))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap();
        for row in rows {
            out.push(row.unwrap().join("|"));
        }
    }
    out
}

/// A rebuild and a `rebuild_swap` (a fresh file, `account` copied as it is) both reproduce the key
/// tables, `sealed_at` and `needs` from the log (ENCRYPTION §4.8, §9.1).
#[test]
fn a_rebuild_and_a_rebuild_swap_reproduce_the_keys_and_the_sealed_state() {
    let dir =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("keys-ops-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chorus.db");
    let mut c = db::open(&path).unwrap();
    db::migrate(&mut c).unwrap();
    let mut w = world_on(c);
    assert_eq!(w.push("key.root", base("key.root")), "ok");
    assert_eq!(w.push("key.recovery", base("key.recovery")), "ok");
    let (_, good2) = keys();
    let approval = json!({"device_id": "dev_beta", "epoch": 1, "seal_alg": "p256", "seal_public": good2,
        "approval": {"c": "A".repeat(167), "proof": "A".repeat(43)}, "mac": "A".repeat(43)});
    assert_eq!(w.push("key.device", approval), "ok");
    assert_eq!(w.push("key.root", next_root(2)), "ok");
    // Links made after the last rotation: one still pending, one used (a rebuild replays the roots
    // before them and must not expire the first, Astra 4)
    for (hash, state, device) in [("after-1", "pending", None), ("after-2", "redeemed", Some("dev_beta"))] {
        w.c.execute(
            "INSERT INTO device_link (code_hash, account_id, link, link_kid, state, device_id, created_at)
             VALUES (?1, ?2, 'x', 'k', ?3, ?4, 0)",
            params![hash, A, state, device],
        )
        .unwrap();
    }
    let before = key_state(&w.c);
    assert!(before.iter().any(|r| r.contains("seal1")), "sealed: {before:?}");
    project::rebuild(&mut w.c).unwrap();
    assert_eq!(key_state(&w.c), before, "a rebuild reproduces them");
    drop(w);
    project::rebuild_swap(&path).unwrap();
    let c = db::open(&path).unwrap();
    assert_eq!(key_state(&c), before, "a rebuild_swap reproduces them");
    drop(c);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Astra 5: an op an older build stored as an unknown kind never gains authority from a rebuild,
/// however well shaped: not a root naming devices nobody registered, nor a device record. Migration,
/// rebuild, `rebuild_swap` and the SQLite export agree; a root admitted since counts through all of
/// them, judged once (its device signed out later changes nothing).
#[test]
fn records_stored_before_the_checks_never_count() {
    let dir =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("keys-old-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("chorus.db");
    let at = db::MIGRATIONS.iter().position(|(n, _)| *n == "0040_key_root").unwrap();
    let c = db::open(&path).unwrap();
    for (_, sql) in &db::MIGRATIONS[..at] {
        c.execute_batch(sql).unwrap();
    }
    db::set_meta(&c, "schema_version", &at.to_string()).unwrap();
    db::set_meta(&c, "last_migration", db::MIGRATIONS[at - 1].0).unwrap();
    let mut old = World { c, n: 1000 };
    let legacy = [
        ("key.root", with(base("key.root"), |r| r["kid"] = json!(format!("{}A", "L".repeat(21))))),
        ("key.device", base("key.device")),
    ];
    for (kind, payload) in legacy {
        let mut o = old.op(kind, A, payload);
        (o.account_id, o.device_id) = (Some(A.into()), Some("dev_gone".into()));
        (o.occurred_at, o.received_at) = (Some(NOW), Some(NOW));
        chorus_server::oplog::insert(&old.c, &o, false, false).unwrap();
    }
    db::migrate(&mut old.c).unwrap();
    let mut w = World { n: 0, ..world_on(old.c) };
    let plain = key_state(&w.c);
    assert!(!plain.iter().any(|r| r.contains("seal1")), "migration seals nobody: {plain:?}");
    project::rebuild(&mut w.c).unwrap();
    assert_eq!(key_state(&w.c), plain, "nor does a rebuild");
    // E2a r3 (DeepSeek 1): the reference, the definition (D-445), reads the same line. It seals
    // nobody, so a device without `seal1` writes on both sides; with every record folded it would not.
    let world = reference(&w.c);
    assert!(!world.keys.sealed(A), "the reference ignores the record the server ignores");
    assert!(accounts::needs(&w.c, A).unwrap().is_empty(), "and so does the server");
    let unfiltered = {
        let ops = chorus_server::oplog::scope_after(&w.c, &format!("account:{A}"), 0, usize::MAX).unwrap();
        reference::World::from_log(&ops, &reference::Facts::default())
    };
    assert!(unfiltered.keys.sealed(A), "the test's legacy root is one a fold without the line would apply");
    let mut member = w.op("member.create", A, json!({"name": "Kai"}));
    member.entity_id = Some(new_id(NOW as u64, [9; 10]));
    assert_eq!(reference_judges(&world, &[], &member), "ok", "the reference lets an old device write");
    assert_eq!(w.push_caps(&[], member), "ok", "and so does the server");
    // the account's real setup is epoch 1: the legacy root holds no place
    assert_eq!(w.push("key.root", base("key.root")), "ok");
    let world = reference(&w.c);
    let real: String =
        w.c.query_row("SELECT kid FROM key_root WHERE account_id = ?1 AND epoch = 1", [A], |r| r.get(0)).unwrap();
    assert_eq!(real, base("key.root")["kid"].as_str().unwrap());
    assert_eq!(world.keys.roots[A][&1].kid, real, "both hold the real root at epoch 1");
    let wrap = w.op("key.wrap", A, json!({"kid": real, "to": "device:dev_alpha", "c": "A".repeat(167)}));
    let legacy_wrap = w.op(
        "key.wrap",
        A,
        json!({"kid": format!("{}A", "L".repeat(21)), "to": "device:dev_alpha", "c": "A".repeat(167)}),
    );
    let mut old_device = w.op("member.create", A, json!({"name": "Rin"}));
    old_device.entity_id = Some(new_id(NOW as u64, [8; 10]));
    for (o, caps, answer) in
        [(&wrap, &["seal1"][..], "ok"), (&legacy_wrap, &["seal1"], "stale_key"), (&old_device, &[], "upgrade_required")]
    {
        assert_eq!(reference_judges(&world, caps, o), answer, "the reference on {} {caps:?}", o.kind);
        assert_eq!(w.push_caps(caps, o.clone()), answer, "the server on {} {caps:?}", o.kind);
    }
    w.c.execute("UPDATE device SET revoked_at = 1 WHERE id = 'dev_alpha'", []).unwrap();
    let sealed = key_state(&w.c);
    project::rebuild(&mut w.c).unwrap();
    assert_eq!(key_state(&w.c), sealed, "a root is judged once, when it is stored");
    let copy = dir.join("export.sqlite");
    std::fs::write(&copy, chorus_server::exports::sqlite_copy(&w.c, A, &dir).unwrap()).unwrap();
    let roots: Vec<String> = Connection::open(&copy)
        .unwrap()
        .prepare("SELECT kid FROM key_root")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(roots, [base("key.root")["kid"].as_str().unwrap()], "the export has the admitted root alone");
    drop(w);
    project::rebuild_swap(&path).unwrap();
    assert_eq!(key_state(&db::open(&path).unwrap()), sealed, "and a swap keeps the line");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Astra 7 (E2a r2): a backup, then enrolments, registrations and roots, then the backup restored. The
/// registrations are gone and are not ops; a device that holds the whole log replays it, whoever wrote
/// it, and every record it once had accepted applies again, the epochs that depend on them included.
#[test]
fn a_restore_replay_brings_back_roots_whose_registrations_were_lost() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("keys-replay-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("backup.db");
    let (good, good2) = keys();
    let mut w = world();
    // at the backup `dev_alpha` and `dev_beta` are enrolled without a seal key
    w.c.execute("UPDATE device SET seal_key = NULL, seal_alg = NULL, seal_sig = NULL WHERE id LIKE 'dev_%a'", [])
        .unwrap();
    w.c.execute("VACUUM INTO ?1", [path.to_str().unwrap()]).unwrap();
    // since: both register, a third device enrols
    for (id, key) in [("dev_alpha", &good), ("dev_beta", &good2)] {
        w.c.execute("UPDATE device SET seal_key = ?2, seal_alg = 'p256', seal_sig = 's' WHERE id = ?1", [id, key])
            .unwrap();
    }
    w.c.execute(
        "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at, seal_key, seal_alg,
           seal_sig) VALUES ('dev_new', ?1, 'dev_new', 'd', 'web', 'k', 0, ?2, 'p256', 's')",
        params![A, good2],
    )
    .unwrap();
    assert_eq!(w.push("key.root", base("key.root")), "ok");
    let device = |id: &str| {
        with(base("key.device"), |d| {
            d["device_id"] = json!(id);
            d["seal_public"] = json!(good2);
        })
    };
    let approved = with(device("dev_new"), |d| d["approval"] = json!({"c": "A".repeat(167), "proof": "A".repeat(43)}));
    assert_eq!(w.push_as(A, "dev_beta", "key.device", device("dev_beta")), "ok");
    assert_eq!(w.push("key.device", approved), "ok");
    let root = |epoch: u32, kid_of: &str, names: &[(&str, &str)], revoked: Value| {
        sign(with(next_root(epoch), |r| {
            r["kid"] = json!(format!("{}A", kid_of.repeat(21)));
            r["wraps"] = names.iter().map(|(n, _)| json!([format!("device:{n}"), "A".repeat(167)])).collect();
            r["roster"] = names.iter().map(|(n, k)| json!([format!("device:{n}"), kid(k)])).collect();
            r["revoked"] = revoked;
        }))
    };
    // the third device signs `dev_alpha` out, is signed out itself, and the last one goes on
    let two = root(2, "B", &[("dev_beta", &good2), ("dev_new", &good2)], json!(["device:dev_alpha"]));
    assert_eq!(w.push_as(A, "dev_new", "key.root", two), "ok");
    w.c.execute("UPDATE device SET revoked_at = 2 WHERE id IN ('dev_alpha', 'dev_new')", []).unwrap();
    let three = root(3, "C", &[("dev_beta", &good2)], json!(["device:dev_new"]));
    assert_eq!(w.push_as(A, "dev_beta", "key.root", three), "ok");
    let log = chorus_server::oplog::scope_after(&w.c, &format!("account:{A}"), 0, 100).unwrap();
    assert_eq!(log.len(), 5);

    let open = || {
        let c = db::open(&path).unwrap();
        chorus_server::reconcile::start(&c, NOW + 10).unwrap();
        c
    };
    let replay = |c: &Connection, account: &str, device: &str, caps: &[&str], o: &Op| {
        let s = ingest::Session {
            account_id: account.into(),
            device_id: device.into(),
            sample: ClockSample { server_time: NOW, mono: None, boot_id: None, offset_ms: 0 },
            caps: caps.iter().map(|c| c.to_string()).collect(),
        };
        let o = Op { seq: None, ..o.clone() };
        let (ack, _) = ingest::accept(c, &s, o, NOW + 20, true).unwrap();
        ack.error.map_or_else(|| "ok".to_string(), |e| e.code)
    };
    let c = open();
    // what could never have been accepted still isn't, and nobody else replays into the account
    assert_eq!(replay(&c, B, "dev_b", &["seal1"], &log[0]), "forbidden", "another account's session");
    let mut foreign = log[0].clone();
    foreign.payload["wraps"][0][0] = json!("device:dev_b");
    foreign.payload["roster"][0][0] = json!("device:dev_b");
    assert_eq!(replay(&c, A, "dev_beta", &["seal1"], &foreign), "forbidden", "another account's device");
    c.execute("UPDATE device SET seal_key = ?1, seal_alg = 'p256', seal_sig = 's' WHERE id = 'dev_alpha'", [&good2])
        .unwrap();
    assert_eq!(replay(&c, A, "dev_beta", &["seal1"], &log[0]), "bad_request", "not the registered key");
    c.execute("UPDATE device SET seal_key = NULL, seal_alg = NULL, seal_sig = NULL WHERE id = 'dev_alpha'", [])
        .unwrap();
    // the one device left hands back every record, its own and those of devices that never return
    for o in &log {
        assert_eq!(replay(&c, A, "dev_beta", &["seal1"], o), "ok", "{} {}", o.kind, o.payload["epoch"]);
    }
    assert_eq!(key_state(&c), key_state(&w.c), "the restored server holds the same keys");
    let mut c = c;
    project::rebuild(&mut c).unwrap();
    assert_eq!(key_state(&c), key_state(&w.c), "and so does a rebuild");
    // D-503: once the first root is back, a device below the gate replays nothing more
    let old = chorus_server::oplog::by_id(&c, &log[0].id).unwrap().unwrap();
    let again = Op { id: new_id(NOW as u64, [9; 10]), ..old };
    assert_eq!(replay(&c, A, "dev_beta", &[], &again), "upgrade_required");
    // a new write in the window is judged as ever: no row, no registration, no root
    let mut w2 = World { c, n: 500 };
    let four = root(4, "D", &[("dev_new", &good2)], json!([]));
    assert_eq!(w2.push_as(A, "dev_beta", "key.root", four), "forbidden");
    drop(w2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Astra 12 (E2a r2): what a long rotation history costs the one writer. An account rotates 2 000 times
/// with a roster of 12; then one thread pushes key records as fast as it can (a wrap to a device that
/// is in no roster, the lookup that finds nothing; now and then a rotation) while another pushes an
/// ordinary op, both through one locked connection, as the server's writer is. Run with
/// `--ignored --nocapture`; the numbers are in docs/NOTES.md (E2a). `CHORUS_KEY_EPOCHS` sets the length.
#[test]
#[ignore]
fn measure_key_checks_on_a_long_history() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let epochs: u32 = std::env::var("CHORUS_KEY_EPOCHS").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000);
    let dir =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("keys-cost-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut c = db::open(&dir.join("chorus.db")).unwrap();
    db::migrate(&mut c).unwrap();
    let mut w = world_on(c);
    let good2 = keys().1;
    let names: Vec<String> = (10..22).map(|i| format!("dev_r{i}")).collect();
    for id in &names {
        w.c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at, seal_key, seal_alg,
               seal_sig) VALUES (?1, ?2, ?1, 'd', 'web', 'k', 0, ?3, 'p256', 's')",
            params![id, A, good2],
        )
        .unwrap();
    }
    let root = |epoch: u32| {
        let mut r = if epoch == 1 { base("key.root") } else { next_root(epoch) };
        r["recovery"] = json!([]);
        r["kid"] = json!(chorus_core::seal::enc::b64(&[&epoch.to_be_bytes()[..], &[0; 12]].concat()));
        r["wraps"] = names.iter().map(|n| json!([format!("device:{n}"), "A".repeat(167)])).collect();
        r["roster"] = names.iter().map(|n| json!([format!("device:{n}"), kid(&good2)])).collect();
        sign(r)
    };
    w.c.execute_batch("BEGIN").unwrap();
    let rows: Vec<Value> = (1..=epochs + 200).map(root).collect();
    let built = Instant::now();
    // each root is written by a device of the roster below it (§4.8, D-508)
    for r in &rows[..epochs as usize] {
        assert_eq!(w.push_as(A, "dev_r10", "key.root", r.clone()), "ok");
    }
    let built = built.elapsed();
    w.c.execute_batch("COMMIT").unwrap();
    let last = rows[epochs as usize - 1]["kid"].clone();
    let pct = |mut v: Vec<Duration>, p: f64| {
        v.sort();
        v[((v.len() - 1) as f64 * p) as usize]
    };
    // an ordinary op alone, then beside the key records
    let member = |i: u32| json!({"display_name": format!("m{i}")});
    let ordinary = |w: &mut World, i: u32| {
        let mut o = w.op("member.create", A, member(i));
        o.entity_id = Some(new_id(NOW as u64, rand::random()));
        let s = ingest::Session {
            account_id: A.into(),
            device_id: "dev_alpha".into(),
            sample: ClockSample { server_time: NOW, mono: None, boot_id: None, offset_ms: 0 },
            caps: vec!["seal1".into()],
        };
        let (ack, _) = ingest::accept(&w.c, &s, o, NOW, false).unwrap();
        assert!(ack.error.is_none(), "{:?}", ack.error);
    };
    let alone: Vec<Duration> = (0..300)
        .map(|i| {
            let t = Instant::now();
            ordinary(&mut w, i);
            t.elapsed()
        })
        .collect();
    let w = std::sync::Mutex::new(w);
    let stop = AtomicBool::new(false);
    let (wraps, roots, beside) = std::thread::scope(|scope| {
        let pusher = scope.spawn(|| {
            let (mut wraps, mut roots, mut next) = (Vec::new(), Vec::new(), epochs as usize);
            while !stop.load(Ordering::Relaxed) {
                for _ in 0..20 {
                    let mut w = w.lock().unwrap();
                    let t = Instant::now();
                    let wrap = json!({"kid": last, "to": "device:dev_beta", "c": "A".repeat(167)});
                    assert_eq!(w.push("key.wrap", wrap), "forbidden");
                    wraps.push(t.elapsed());
                    drop(w);
                    std::thread::sleep(Duration::from_micros(200)); // let the other writer have its turn
                }
                if next < rows.len() {
                    let mut w = w.lock().unwrap();
                    let t = Instant::now();
                    assert_eq!(w.push_as(A, "dev_r10", "key.root", rows[next].clone()), "ok");
                    roots.push(t.elapsed());
                    next += 1;
                }
            }
            (wraps, roots)
        });
        let beside: Vec<Duration> = (1_000..1_300)
            .map(|i| {
                std::thread::sleep(Duration::from_millis(2));
                let t = Instant::now();
                ordinary(&mut w.lock().unwrap(), i);
                t.elapsed()
            })
            .collect();
        stop.store(true, Ordering::Relaxed);
        let (wraps, roots) = pusher.join().unwrap();
        (wraps, roots, beside)
    });
    println!("{epochs} roots of 12 applied in {built:?}");
    for (name, v) in
        [("ordinary op alone", alone), ("ordinary op beside", beside), ("wrap, no such name", wraps), ("root", roots)]
    {
        println!("{name}: n {} p50 {:?} p99 {:?}", v.len(), pct(v.clone(), 0.5), pct(v, 0.99));
    }
    drop(w);
    let _ = std::fs::remove_dir_all(&dir);
}
