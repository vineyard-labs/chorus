//! Sealing and opening a whole op (ENCRYPTION.md §3.3, §8.2, §8.3).
//!
//! [`plan`] says what has to be encrypted and with which associated data; the caller seals each
//! slot with the key its rule names and [`finish`] puts the envelopes back into the op. [`open`]
//! reads an op back, and [`check`] is the server's keyless view of a sealed op at ingest.
//!
//! None of these decides which key seals a value: that policy (§4) is the caller's, so plan is
//! pure and `check` needs no keys at all. [`plan`] is also the definition of the associated data:
//! [`open`] and [`check`] build exactly the paths and AD it would, so a value can only be opened
//! where it was sealed.
//!
//! A sealed path whose value is `null` is absent, not sealed: §3.6 says a null file key is never
//! sealed, and the same reading keeps an empty `cw` out of every message. Everything else at a
//! sealed path must be an envelope (§2.1).

use serde_json::Value;

#[cfg(feature = "seal")]
use super::cipher;
use super::classes::{self, KeyRule, OpParts, OwnedCoordinates};
use super::{ad, envelope, pad};

/// One value to seal: where it lives, what its envelope binds, its associated data and its padded
/// plaintext (the value's canonical JSON text, §3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub path: String,
    pub rule: KeyRule,
    pub coordinates: OwnedCoordinates,
    /// The plain values the envelope binds, in §3.3's order, as `(name, canonical JSON text)`.
    pub bound: Vec<(String, String)>,
    /// `seal::ad::ad` over the coordinates and the bound values (§3.3).
    pub ad: Vec<u8>,
    /// The padded plaintext to encrypt (§3.4). `cipher::seal_k`/`seal_w` pad their own input, so a
    /// caller that seals *these bytes* must not use them; pass the value's canonical JSON text
    /// (or unpad this first, as the property test does).
    pub plain: Vec<u8>,
}

/// The sealed paths of this payload that hold a value, in classify's order (§2.2). A `null` is
/// absent (§3.6).
fn present(kind: &str, classified: &classes::Classified, payload: &Value) -> Result<Vec<(String, KeyRule)>, String> {
    let mut out = Vec::with_capacity(classified.sealed.len());
    for (path, rule) in &classified.sealed {
        let Some(value) = at(payload, path) else {
            // a path a consumer cannot find is exactly how a value would stay plain: refuse it
            return Err(format!("{kind}: the sealed path {path} cannot be resolved in the payload"));
        };
        if !value.is_null() {
            out.push((path.clone(), *rule));
        }
    }
    Ok(out)
}

/// What to seal in this op: a slot for every sealed path present (§3.3). `created` is the creating
/// op's payload for an edit, whose values its envelopes bind ([`classes::bound_values_opt`]).
pub fn plan(op: OpParts<'_>, created: Option<&Value>) -> Result<Vec<Slot>, String> {
    let classified = classes::classify(op.kind, op.payload)?;
    let mut slots = Vec::with_capacity(classified.sealed.len());
    for (path, rule) in present(op.kind, &classified, op.payload)? {
        let value = at(op.payload, &path).ok_or_else(|| format!("{}: {path} is not in the payload", op.kind))?;
        let coordinates = classes::coordinates(op, &path)?;
        let bound = classes::bound_values_opt(op.kind, op.account_id, op.payload, &path, created)?;
        let ad = ad::ad(&coordinates.borrow(), &bound).map_err(|e| e.code().to_string())?;
        let plain = pad::pad(envelope::canonical(value).as_bytes()).map_err(|e| e.code().to_string())?;
        slots.push(Slot { path, rule, coordinates, bound, ad, plain });
    }
    Ok(slots)
}

/// Put each envelope at its path (a value in §3.1's form) and return the payload. Refuses a slot
/// list that does not name exactly the paths [`plan`] returned for this payload: a sealed value
/// can never be left plain by mistake, and no envelope can be put at a path that is not sealed.
pub fn finish(kind: &str, payload: &Value, sealed: &[(String, Value)]) -> Result<Value, String> {
    let classified = classes::classify(kind, payload)?;
    let want = present(kind, &classified, payload)?;
    let mut seen: Vec<&str> = Vec::with_capacity(sealed.len());
    for (path, envelope) in sealed {
        if seen.contains(&path.as_str()) {
            return Err(format!("{kind}: {path} is sealed twice"));
        }
        seen.push(path);
        envelope::Envelope::from_value(envelope).map_err(|e| format!("{kind}: {path}: {}", e.code()))?;
    }
    seen.sort_unstable();
    let mut expected: Vec<&str> = want.iter().map(|(path, _)| path.as_str()).collect();
    expected.sort_unstable();
    if seen != expected {
        let missing: Vec<&str> = expected.iter().copied().filter(|p| !seen.contains(p)).collect();
        let extra: Vec<&str> = seen.iter().copied().filter(|p| !expected.contains(p)).collect();
        return Err(format!("{kind}: slots do not match the sealed paths (missing {missing:?}, extra {extra:?})"));
    }
    let mut out = payload.clone();
    for (path, envelope) in sealed {
        if !set(&mut out, path, envelope.clone()) {
            return Err(format!("{kind}: {path} is not in the payload"));
        }
    }
    Ok(out)
}

/// Open every sealed value of an op: parse the envelope, ask `resolve` for the keys the rule names
/// and open it with the associated data [`plan`] builds (§8.3). Every failure is reported as
/// `(path, code)` and nothing is changed unless every value opens. A sealed path holding a plain
/// value is [`Error::MustSeal`]; a plain path holding something shaped like an envelope is
/// `bad_envelope` (§3.1). An empty path in a failure means the op itself could not be classified.
#[cfg(feature = "seal")]
pub fn open(
    op: OpParts<'_>,
    created: Option<&Value>,
    resolve: impl Fn(KeyRule, Option<&'static str>, &[[u8; envelope::KID_LEN]]) -> Vec<[u8; 32]>,
) -> Result<Value, Vec<(String, &'static str)>> {
    let classified = match classes::classify(op.kind, op.payload) {
        Ok(c) => c,
        Err(_) => return Err(vec![(String::new(), "bad_input")]),
    };
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    let mut opened: Vec<(String, Value)> = Vec::new();
    for (path, _) in present(op.kind, &classified, op.payload).map_err(|_| vec![(String::new(), "bad_input")])? {
        let Some(value) = at(op.payload, &path) else { continue };
        if !envelope::looks_sealed(value) {
            failures.push((path, "must_seal"));
            continue;
        }
        let env = match envelope::Envelope::from_value(value) {
            Ok(env) => env,
            Err(e) => {
                failures.push((path, e.code()));
                continue;
            }
        };
        let coordinates = match classes::coordinates(op, &path) {
            Ok(c) => c,
            Err(_) => {
                failures.push((path, "bad_input"));
                continue;
            }
        };
        let bound = match classes::bound_values_opt(op.kind, op.account_id, op.payload, &path, created) {
            Ok(b) => b,
            Err(_) => {
                failures.push((path, "bad_input"));
                continue;
            }
        };
        let ad = match ad::ad(&coordinates.borrow(), &bound) {
            Ok(ad) => ad,
            Err(e) => {
                failures.push((path, e.code()));
                continue;
            }
        };
        let kids: Vec<[u8; envelope::KID_LEN]> = match &env.sealer {
            envelope::Sealer::Key(kid) => vec![*kid],
            envelope::Sealer::Wraps(wraps) => wraps.iter().map(|(kid, _)| *kid).collect(),
        };
        let keys = resolve(rule_of(&classified, &path), field_of(&classified, &path), &kids);
        let plain = match cipher::open(&env, cipher::held_in(&keys), &ad) {
            Ok(plain) => plain,
            Err(e) => {
                failures.push((path, e.code()));
                continue;
            }
        };
        match serde_json::from_slice::<Value>(&plain) {
            Ok(value) => opened.push((path, value)),
            Err(_) => failures.push((path, "open_failed")),
        }
    }
    // §3.1: a plain value must not look sealed; the server refuses such an op as a new write
    for path in &classified.plain {
        if at(op.payload, path).is_some_and(envelope::looks_sealed) {
            failures.push((path.clone(), "bad_envelope"));
        }
    }
    if !failures.is_empty() {
        crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
        return Err(failures);
    }
    let mut out = op.payload.clone();
    for (path, value) in opened {
        set(&mut out, &path, value);
    }
    Ok(out)
}

#[cfg(feature = "seal")]
fn rule_of(classified: &classes::Classified, path: &str) -> KeyRule {
    classified.sealed.iter().find(|(p, _)| p == path).map_or(KeyRule::Private, |(_, rule)| *rule)
}

#[cfg(feature = "seal")]
fn field_of(classified: &classes::Classified, path: &str) -> Option<&'static str> {
    rule_of(classified, path).field()
}

/// The server's keyless view of a sealed op (§8.2): every sealed path present holds a well-formed
/// envelope with a Padmé-size ciphertext (`must_seal`, `bad_envelope`, `bad_size`), and no plain
/// path holds an object with `$s` (`bad_envelope`). Every failure as `(path, code)`; empty passes.
pub fn check(kind: &str, payload: &Value) -> Vec<(String, &'static str)> {
    let Ok(classified) = classes::classify(kind, payload) else {
        return vec![(String::new(), "bad_input")];
    };
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    for (path, _) in match present(kind, &classified, payload) {
        Ok(p) => p,
        Err(_) => return vec![(String::new(), "bad_input")],
    } {
        let Some(value) = at(payload, &path) else { continue };
        if !envelope::looks_sealed(value) {
            failures.push((path, "must_seal"));
            continue;
        }
        match envelope::Envelope::from_value(value) {
            Err(e) => failures.push((path, e.code())),
            // §3.4: the server refuses a ciphertext that is not a padded size, so an honest writer
            // who forgot to pad is caught
            Ok(env) if !pad::is_padded_len((env.ct.len() - envelope::TAG_LEN) as u64) => {
                failures.push((path, "bad_size"))
            }
            Ok(_) => {}
        }
    }
    for path in &classified.plain {
        if at(payload, path).is_some_and(envelope::looks_sealed) {
            failures.push((path.clone(), "bad_envelope"));
        }
    }
    crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
    failures
}

/// The value at a dotted path, where an array element is named by its `id` or its index (§2.1).
fn at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for segment in path.split('.') {
        cur = match cur {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => item(items, segment)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn item<'a>(items: &'a [Value], segment: &str) -> Option<&'a Value> {
    items
        .iter()
        .find(|v| v.get("id").and_then(Value::as_str) == Some(segment))
        .or_else(|| segment.parse::<usize>().ok().and_then(|i| items.get(i)))
}

/// Put `value` at a dotted path in place; `false` when the path does not resolve.
fn set(root: &mut Value, path: &str, value: Value) -> bool {
    let segments: Vec<&str> = path.split('.').collect();
    let mut cur = root;
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        let next: &mut Value = match cur {
            Value::Object(map) => match map.get_mut(*segment) {
                Some(v) => v,
                None => return false,
            },
            Value::Array(items) => {
                let found = items
                    .iter()
                    .position(|v| v.get("id").and_then(Value::as_str) == Some(segment))
                    .or_else(|| segment.parse::<usize>().ok().filter(|i| *i < items.len()));
                match found {
                    Some(i) => &mut items[i],
                    None => return false,
                }
            }
            _ => return false,
        };
        if last {
            *next = value;
            return true;
        }
        cur = next;
    }
    false
}

#[cfg(all(test, feature = "seal"))]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: [u8; 32] = [0x11; 32];

    fn parts<'a>(kind: &'a str, scope: &'a str, entity: Option<&'a str>, payload: &'a Value) -> OpParts<'a> {
        OpParts { kind, scope: Some(scope), entity_id: entity, account_id: Some("acc"), payload }
    }

    /// Seal every slot under one key, with nonces derived from the slot's position (§3.2: the
    /// caller supplies them). `cipher::seal_k` pads its input, so the slot's already-padded
    /// plaintext is unpadded first (§3.4); the ciphertext then covers exactly `slot.plain`.
    fn seal_all(slots: &[Slot]) -> Vec<(String, Value)> {
        slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let nonce = [i as u8 + 1; 12];
                let plain = pad::unpad(&slot.plain).expect("a slot's plaintext is padded");
                let env = cipher::seal_k(&KEY, &nonce, &slot.ad, plain).expect("a test key seals");
                (slot.path.clone(), env.to_value())
            })
            .collect()
    }

    fn resolve_all(_rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]) -> Vec<[u8; 32]> {
        vec![KEY]
    }

    #[test]
    fn plan_finish_open_round_trip_a_message() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"Morning, all.","entities":[],
            "attachments":["a1"],"quote":{"message_id":"m0","offset":0,"length":7,"text":"Morning","entities":[]}});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "quote.entities", "quote.text", "text"]);
        assert!(slots[0].ad.starts_with(b"chorus-seal/1\0"));
        assert_eq!(slots[0].plain, pad::pad(b"[]").unwrap());
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        assert!(envelope::looks_sealed(&sealed["text"]));
        assert_eq!(sealed["channel_id"], json!("ch1"));
        assert!(check("message.send", &sealed).is_empty(), "{:?}", check("message.send", &sealed));
        let opened = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap();
        assert_eq!(opened, payload);
    }

    #[test]
    fn a_null_sealed_value_stays_absent() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw":null});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        assert_eq!(slots.len(), 2, "{slots:?}");
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        assert_eq!(sealed["cw"], Value::Null);
        assert!(check("message.send", &sealed).is_empty());
    }

    #[test]
    fn finish_refuses_a_slot_list_that_does_not_match() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let mut sealed = seal_all(&slots);
        assert!(finish("message.send", &payload, &sealed).is_ok());
        // missing one
        let short = vec![sealed[0].clone()];
        let err = finish("message.send", &payload, &short).unwrap_err();
        assert!(err.contains("missing"), "{err}");
        // an envelope at a plain path
        sealed.push(("channel_id".into(), sealed[0].1.clone()));
        let err = finish("message.send", &payload, &sealed).unwrap_err();
        assert!(err.contains("extra"), "{err}");
        // the same path twice
        let twice = vec![sealed[0].clone(), sealed[0].clone()];
        assert!(finish("message.send", &payload, &twice).unwrap_err().contains("twice"));
        // not an envelope
        let not = vec![(slots[0].path.clone(), json!("plain"))];
        assert!(finish("message.send", &payload, &not).is_err());
    }

    #[test]
    fn check_refuses_plain_sealed_and_unpadded() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        // a plain op is not sealed at all
        let failures = check("message.send", &payload);
        assert_eq!(failures, vec![("entities".into(), "must_seal"), ("text".into(), "must_seal")]);
        // an envelope where a plain value belongs (§3.1)
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let mut sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        sealed["channel_id"] = sealed["text"].clone();
        assert_eq!(check("message.send", &sealed), vec![("channel_id".into(), "bad_envelope")]);
        // a ciphertext that is not a Padmé size (§3.4)
        let mut unpadded = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        let mut ct = super::super::enc::unb64(unpadded["text"]["c"].as_str().unwrap(), "c").unwrap();
        ct.push(0);
        unpadded["text"]["c"] = json!(super::super::enc::b64(&ct));
        assert_eq!(check("message.send", &unpadded), vec![("text".into(), "bad_size")]);
        // a malformed envelope
        let mut bad = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        bad["text"] = json!({"$s":1});
        assert_eq!(check("message.send", &bad), vec![("text".into(), "bad_envelope")]);
    }

    #[test]
    fn open_reports_every_failing_path_and_changes_nothing() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        // a wrong key: every path fails, and the closed op is untouched
        let wrong = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![[0x22; 32]];
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, wrong).unwrap_err();
        assert_eq!(failures, vec![("entities".into(), "no_key"), ("text".into(), "no_key")]);
        // a plain value in a sealed path (§2.1) and an envelope in a plain one (§3.1)
        let mut mixed = sealed.clone();
        mixed["text"] = json!("plain");
        mixed["channel_id"] = sealed["text"].clone();
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &mixed), None, resolve_all).unwrap_err();
        assert_eq!(
            failures,
            vec![
                ("channel_id".into(), "bad_envelope"),
                ("entities".into(), "open_failed"),
                ("text".into(), "must_seal")
            ]
        );
    }

    #[test]
    fn several_audiences_open_with_any_held_key() {
        let payload = json!({"device":"","key":"member_status:m1","value":{"at":1,
            "audience":{"mode":"friends"},"sealed":"env"}});
        let slots = plan(parts("pref.set", "account:acc", None, &payload), None).unwrap();
        assert_eq!(slots.len(), 1);
        let a = [0x33u8; 32];
        let b = [0x44u8; 32];
        let audiences =
            [cipher::Audience { key: &a, wrap_nonce: &[7; 12] }, cipher::Audience { key: &b, wrap_nonce: &[8; 12] }];
        let env = cipher::seal_w(&[0x55; 32], &[9; 12], &audiences, &slots[0].ad, pad::unpad(&slots[0].plain).unwrap())
            .unwrap();
        let sealed = finish("pref.set", &payload, &[(slots[0].path.clone(), env.to_value())]).unwrap();
        assert!(check("pref.set", &sealed).is_empty());
        for key in [a, b] {
            let held = move |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![key];
            let opened = open(parts("pref.set", "account:acc", None, &sealed), None, held).unwrap();
            assert_eq!(opened, payload);
        }
        let none = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| Vec::new();
        let failures = open(parts("pref.set", "account:acc", None, &sealed), None, none).unwrap_err();
        assert_eq!(failures, vec![("value.sealed".into(), "no_key")]);
    }

    #[test]
    fn an_edit_binds_the_creating_op() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
        let edit = json!({"message_id":"msg1","text":"hi!","entities":[]});
        let slots = plan(parts("message.edit", "space:s1", Some("msg1"), &edit), Some(&created)).unwrap();
        let bound: Vec<&str> = slots[0].bound.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(bound, vec!["account", "channel_id", "authors", "attachments"]);
        let sealed = finish("message.edit", &edit, &seal_all(&slots)).unwrap();
        // opened with the same created payload
        let opened =
            open(parts("message.edit", "space:s1", Some("msg1"), &sealed), Some(&created), resolve_all).unwrap();
        assert_eq!(opened, edit);
        // without it the AD differs, so the value does not open
        let failures = open(parts("message.edit", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err();
        assert_eq!(failures.len(), 2);
        assert!(failures.iter().all(|(_, code)| *code == "open_failed"), "{failures:?}");
    }

    /// A key that aliases a sealed path (a literal dot) must never become a slot that cannot be
    /// resolved and is silently dropped: the op is refused instead.
    #[test]
    fn an_aliased_sealed_path_is_refused_not_dropped() {
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote.text":"secret",
            "quote":{"message_id":"m0","offset":0,"length":1,"text":"x","entities":[]}});
        assert!(classes::classify("message.send", &aliased).is_err());
        assert!(plan(parts("message.send", "space:s1", Some("msg1"), &aliased), None).is_err());
        assert!(finish("message.send", &aliased, &[]).is_err());
        assert_eq!(check("message.send", &aliased), vec![(String::new(), "bad_input")]);
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &aliased), None, resolve_all).unwrap_err();
        assert_eq!(failures, vec![(String::new(), "bad_input")]);
        // the same alias nested inside a forward snapshot
        let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "forward_of_id":"m0","forward_snapshot":[{"message_id":"m0","authors":[],"occurred_at":1,
            "text":"a","entities":[],"text.x":"secret"}]});
        assert!(plan(parts("message.forward", "space:s1", Some("msg2"), &snapshot), None).is_err());
    }

    #[test]
    fn paths_named_by_an_element_id_resolve() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],"multiple":false}});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "poll.options.a.text", "poll.options.b.text", "text"]);
    }
}
