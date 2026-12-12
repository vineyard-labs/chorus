//! The stage 1 key records as the server checks them (ENCRYPTION.md §4.8, rows `key.root`,
//! `key.wrap`, `key.device`, `key.recovery`; D-504's algorithm fields, §4.9 "Algorithm names").
//!
//! **Server checks use plain fields only** (§4.8): shapes, lengths, references to what the server
//! has applied, and first-wins epochs. MACs, signatures and anything that needs a private key are
//! the devices' business (§4.11), with one exception: a `key.root`'s `self` and `chain`, public
//! statements the server verifies with public keys (§4.8, §8.2; stage 4 amendment of stage 1, D-508). One module, so the server (`chorus-server/src/keys.rs`, over SQL)
//! and the access reference (`access::reference`, over its world) ask the same questions and give
//! the same answers; each answer carries the gate class it belongs to (`ACCESS.md` §2.2):
//!
//! - [`shape`]: the record alone (G0, both modes). D-504's ordered check comes first: every
//!   algorithm field of the record malformed → `bad_request`, then unknown → `unsupported_alg`,
//!   then each key by its algorithm → `bad_point`; a root's `self` last.
//! - [`author`]: who wrote it (G1, both modes): a device session of the owning account, in that
//!   account's own scope, never the server or a token.
//! - [`against`]: the record against the account's applied state ([`KeyState`]; G5, both modes):
//!   `conflict` for an epoch race or a used rid, `stale_key` for an epoch whose root is not applied,
//!   `forbidden` for a name that is not the account's (or not live), `bad_request` for a record that
//!   disagrees with what the server registered. A restore replay asks the same of the log and less of
//!   the registrations a restore lost ([`Push::replay`]).
//!
//! Wrap and signature lengths come from the recipient's or signer's algorithm (§4.9), which is
//! always `p256`'s 167 and 86 today. `token:` names are refused until E8 (no content token exists);
//! recovery with friends (`kind: shares`) until E7, and with it every `friends` root (D-508, D-511):
//! its reason is checked as §4.8 states, but before E7 it has no split to make or turn off.
//!
//! Pure: no IO, no clock, no randomness.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde_json::{Map, Value};

use super::alg::{Alg, Slot};
use super::code::kid_public;
#[cfg(feature = "seal")]
use super::root::RootRecord;
use super::root::Signer;
use crate::hlc::Hlc;
use crate::seal::enc::unb64;
use crate::seal::error::Error;

/// The four stage 1 key kinds (§4.8), all `Action::Special` in the account scope.
pub const KINDS: [&str; 4] = ["key.root", "key.wrap", "key.device", "key.recovery"];

/// Whether `kind` is one of [`KINDS`].
pub fn is_key_record(kind: &str) -> bool {
    KINDS.contains(&kind)
}

/// A root's six plain `reason`s (§4.8), `code` a new recovery code made on its own (§5.7). The
/// seventh form is [`FRIENDS_PREFIX`] and a tag ([`reason_ok`]).
pub const REASONS: [&str; 6] = ["setup", "signout", "token", "recovery", "code", "reset"];

/// A `friends` root's reason (stage 4, D-508, D-511; §4.8, §5.8): `friends:` and a 43-character tag of
/// canonical base64url (32 bytes), the new split's `rid` or, turning recovery with friends off, a
/// random tag (§4.9 "The split's id").
pub const FRIENDS_PREFIX: &str = "friends:";

/// The characters of a `friends` root's tag: canonical base64url of 32 bytes (§4.9).
const FRIENDS_TAG_LEN: usize = 43;

/// Whether `reason` is one of [`REASONS`] or `friends:` and a 43-character tag of canonical base64url
/// (§4.8, E0e r11): another length, a character outside the alphabet or a last symbol with spare bits
/// set is no tag.
pub fn reason_ok(reason: &str) -> bool {
    match reason.strip_prefix(FRIENDS_PREFIX) {
        Some(tag) => tag.len() == FRIENDS_TAG_LEN && crate::seal::enc::unb64_arr::<32>(tag, "tag").is_ok(),
        None => REASONS.contains(&reason),
    }
}

/// Whether a root's reason makes it a `friends` root (stage 4, D-508).
pub fn is_friends(reason: &str) -> bool {
    reason.starts_with(FRIENDS_PREFIX)
}

/// The pseudo-device of server-made ops (`SERVER_DEVICE`): never the author of a key record.
const SERVER_DEVICE: &str = crate::server_auth::SERVER_DEVICE;

/// The characters of a key id (`kid`, 16 bytes) and of a MAC (32 bytes), §4.9.
const KID_LEN: usize = 22;
const MAC_LEN: usize = 43;
/// A symmetric wrap of 32 bytes (`prev`, a token's wrap), §4.9.
const SYM_WRAP_LEN: usize = 80;
/// A bound on the texts the server does not otherwise measure (wrapped private keys, the recovery
/// secret): far above what a P-256 record carries, so a record can't make the server store junk.
const MAX_BLOB: usize = 4096;
/// What AES-GCM adds to a wrapped plaintext: its nonce and its tag (§4.9).
const NONCE_AND_TAG: usize = 12 + 16;
/// A bound on a name's id part (`device:<id>`, `recovery:<rid>`).
const MAX_ID: usize = 64;

/// The gate class of a refusal (`ACCESS.md` §2.2), so a caller builds its denial from the right
/// declared site: [`Class::Shape`] G0, [`Class::Author`] G1, the rest G5.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Shape,
    Author,
    Reference,
    Stale,
    Conflict,
}

/// A refused key record: its class, the wire code and the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub class: Class,
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(class: Class, code: &'static str, message: impl Into<String>) -> Self {
        Refusal { class, code, message: message.into() }
    }
    fn bad(message: impl Into<String>) -> Self {
        Refusal::new(Class::Shape, "bad_request", message)
    }
    fn forbidden(message: impl Into<String>) -> Self {
        Refusal::new(Class::Reference, "forbidden", message)
    }
    fn mismatch(message: impl Into<String>) -> Self {
        Refusal::new(Class::Reference, "bad_request", message)
    }
    /// A `seal` error from the algorithm check, as the wire says it.
    fn alg(field: &str, e: &Error) -> Self {
        match e {
            Error::UnsupportedAlg => Refusal::new(
                Class::Shape,
                "unsupported_alg",
                format!("{field} names an algorithm this server does not accept"),
            ),
            Error::BadPoint => {
                Refusal::new(Class::Shape, "bad_point", format!("{field} is not a key of its algorithm"))
            }
            other => Refusal::bad(other.to_string()),
        }
    }
}

type Checked<T> = Result<T, Refusal>;

/// A device as the server knows it (`device` table): whose it is, whether it is active (not signed
/// out) and its registered seal key `(seal_alg, seal_key)`, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceView {
    pub account: String,
    pub active: bool,
    pub seal: Option<(String, String)>,
}

/// A recovery key as the server holds it (`key_recovery`): its algorithm and public key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryView {
    pub alg: String,
    pub public: String,
}

/// What [`against`] reads about one account: what the server has applied and registered.
pub trait KeyState {
    /// The highest applied root epoch of the account, 0 when it has none.
    fn latest_epoch(&self, account: &str) -> u32;
    /// The signing algorithm of the account's applied root of `epoch`, if applied.
    fn root_sign_alg(&self, account: &str, epoch: u32) -> Option<String>;
    /// The signing key (`sign_public`, base64url SPKI) of the account's applied root of `epoch`: what
    /// the next root's `chain` verifies by (§4.8, §8.2).
    fn root_sign_public(&self, account: &str, epoch: u32) -> Option<String>;
    /// Whether an applied root of the account has this `kid`.
    fn root_kid(&self, account: &str, kid: &str) -> bool;
    /// Whether any applied root of the account names `name` in its roster.
    fn in_roster(&self, account: &str, name: &str) -> bool;
    /// The device, whoever's it is (active or not): not the account's and not known at all are
    /// different answers to a restore replay.
    fn device(&self, device_id: &str) -> Option<DeviceView>;
    /// Whether the account has a `key.device` record for the device.
    fn key_device(&self, account: &str, device_id: &str) -> bool;
    /// The account's recovery key `rid`, if one was applied.
    fn recovery(&self, account: &str, rid: &str) -> Option<RecoveryView>;
    /// Whether an applied root of the account since its newest `reset` (that reset included; since
    /// its setup if it has none) names `name` in its `revoked` (§4.8, D-508).
    fn revoked_since_reset(&self, account: &str, name: &str) -> bool;
    /// Whether `device` holds the account's root of `epoch` as the server can tell (§4.8, D-508):
    /// named in that root's roster, or added under it by an applied `key.device` of that epoch.
    fn holds(&self, account: &str, device: &str, epoch: u32) -> bool;
}

// ─── shape (G0) ──────────────────────────────────────────────────────────────

/// The record alone (G0): D-504's algorithm fields first, then every other field. `account` is the
/// account whose scope the record is in: a root's signatures name it (`by`, §4.9). `Ok` for a kind
/// that is not a key record.
pub fn shape(kind: &str, account: &str, payload: &Value) -> Checked<()> {
    parse_checked(kind, account, payload).map(|_| ())
}

/// [`parse`], then a root's `self` verified by its own `sign_public` (§4.8, stage 4 amendment of stage
/// 1, E0e r10, r11: a public statement the server checks with a public key, last, once everything it
/// covers is well formed): what a push is asked (G0). [`parse`] alone is the projection's and the
/// reference fold's, which replay stored records and never judge them again.
pub fn parse_checked(kind: &str, account: &str, payload: &Value) -> Checked<Option<Record>> {
    let record = parse(kind, account, payload)?;
    if let Some(Record::Root(r)) = &record
        && !verifies(r, account, Signer::SelfKey, &r.sign_public, &r.self_sig)
    {
        return Err(Refusal::bad("key.root: self does not verify by the record's sign_public"));
    }
    Ok(record)
}

/// A name a root or wrap addresses (§4.2).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Name {
    Device(String),
    Recovery(String),
    Token(String),
}

impl Name {
    /// `device:<id>`, `recovery:<rid>` or `token:<id>`.
    pub fn parse(s: &str) -> Option<Name> {
        let (kind, id) = s.split_once(':')?;
        if id.is_empty()
            || id.len() > MAX_ID
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        match kind {
            "device" => Some(Name::Device(id.into())),
            "recovery" => Some(Name::Recovery(id.into())),
            "token" => Some(Name::Token(id.into())),
            _ => None,
        }
    }
}

/// A parsed `key.recovery` (standalone, or an entry of a root's `recovery`).
#[derive(Clone, Debug)]
pub struct Recovery {
    pub rid: String,
    pub alg: Alg,
    pub public: String,
    pub epoch: u32,
    pub mac: String,
}

/// A parsed `key.root`: what the checks and the projection need.
#[derive(Clone, Debug)]
pub struct Root {
    pub epoch: u32,
    pub kid: String,
    pub p: String,
    pub exchange_alg: Alg,
    pub exchange_public: String,
    pub sign_alg: Alg,
    pub sign_public: String,
    pub reason: String,
    pub at: String,
    /// `chain.s`, when the root has a root below it (`chain.e` is that root's epoch).
    pub chain: Option<String>,
    /// `self.s`, by the root's own signing key.
    pub self_sig: String,
    pub wraps: Vec<(String, Name, String)>,
    pub roster: Vec<(String, String)>,
    pub revoked: Vec<(String, Name)>,
    pub recovery: Vec<Recovery>,
}

/// A parsed `key.wrap`.
#[derive(Clone, Debug)]
pub struct Wrap {
    pub kid: String,
    pub to: String,
    pub name: Name,
    pub c: String,
}

/// A parsed `key.device`.
#[derive(Clone, Debug)]
pub struct DeviceRecord {
    pub device_id: String,
    pub epoch: u32,
    pub seal_alg: Alg,
    pub seal_public: String,
    pub link: Option<String>,
    /// `approval.c`, `approval.proof`.
    pub approval: Option<(String, String)>,
    pub mac: String,
}

/// One parsed stage 1 key record.
#[derive(Clone, Debug)]
pub enum Record {
    Root(Root),
    Wrap(Wrap),
    Device(DeviceRecord),
    Recovery(Recovery),
}

/// Parse a key record by [`shape`]'s rules. `Ok(None)` for a kind that is not a key record.
pub fn parse(kind: &str, account: &str, payload: &Value) -> Checked<Option<Record>> {
    if !is_key_record(kind) {
        return Ok(None);
    }
    let o = payload.as_object().ok_or_else(|| Refusal::bad(format!("{kind}: the payload must be an object")))?;
    algorithms(kind, o)?;
    Ok(Some(match kind {
        "key.root" => Record::Root(root(o, account)?),
        "key.wrap" => Record::Wrap(wrap(o)?),
        "key.device" => Record::Device(device(o)?),
        _ => Record::Recovery(recovery(o, account, "key.recovery")?),
    }))
}

/// D-504's one ordered check over every algorithm field of a record and its keys (a root's two and
/// its `recovery` entries' `alg`): all malformed fields first (`bad_request`), then unknown values
/// (`unsupported_alg`), then each key by its algorithm (`bad_point`). So a record with an unknown
/// algorithm and a key no P-256 parser accepts says `unsupported_alg`.
fn algorithms(kind: &str, o: &Map<String, Value>) -> Checked<()> {
    let mut fields: Vec<(Slot, Option<&Value>, Option<&Value>, String)> = Vec::new();
    match kind {
        "key.root" => {
            fields.push((Slot::Exchange, o.get("exchange_alg"), o.get("exchange_public"), "exchange_public".into()));
            fields.push((Slot::Sign, o.get("sign_alg"), o.get("sign_public"), "sign_public".into()));
            if let Some(Value::Array(entries)) = o.get("recovery") {
                for (i, e) in entries.iter().enumerate() {
                    fields.push((Slot::Recovery, e.get("alg"), e.get("public"), format!("recovery[{i}].public")));
                }
            }
        }
        "key.device" => fields.push((Slot::Seal, o.get("seal_alg"), o.get("seal_public"), "seal_public".into())),
        "key.recovery" => fields.push((Slot::Recovery, o.get("alg"), o.get("public"), "public".into())),
        _ => {}
    }
    for (slot, alg, _, _) in &fields {
        if !matches!(alg, Some(Value::String(_))) {
            return Err(Refusal::bad(format!("{kind}: {} is required and must be a string", slot.field())));
        }
    }
    let mut algs = Vec::with_capacity(fields.len());
    for (slot, alg, _, _) in &fields {
        algs.push(Alg::parse(*slot, *alg).map_err(|e| Refusal::alg(slot.field(), &e))?);
    }
    for ((_, _, key, field), alg) in fields.iter().zip(algs) {
        let text = key.and_then(Value::as_str).ok_or_else(|| Refusal::bad(format!("{kind}: {field} is required")))?;
        alg.parse_key_text(text).map_err(|e| Refusal::alg(field, &e))?;
    }
    Ok(())
}

fn only(kind: &str, o: &Map<String, Value>, allowed: &[&str]) -> Checked<()> {
    match o.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(Refusal::bad(format!("{kind}: unknown field {k}"))),
        None => Ok(()),
    }
}

fn text<'a>(kind: &str, o: &'a Map<String, Value>, key: &str) -> Checked<&'a str> {
    o.get(key).and_then(Value::as_str).ok_or_else(|| Refusal::bad(format!("{kind}: {key} must be a string")))
}

/// A strict base64url text of exactly `len` characters (§4.9: kids 22, MACs 43, wraps 167 or 80,
/// signatures 86).
fn b64_of(kind: &str, what: &str, s: &str, len: usize) -> Checked<()> {
    if s.len() != len || unb64(s, "field").is_err() {
        return Err(Refusal::bad(format!("{kind}: {what} must be {len} characters of base64url")));
    }
    Ok(())
}

/// A private half or a recovery secret wrapped under a symmetric key (§4.9 "well formed"): strict
/// base64url of a nonce (12 bytes), the ciphertext of at least `least` bytes and the GCM tag (16), not
/// over [`MAX_BLOB`] characters. Its exact length is its encoder's; whether it opens is the devices'.
fn wrapped(kind: &str, what: &str, s: &str, least: usize) -> Checked<()> {
    let bytes = if s.len() <= MAX_BLOB { unb64(s, "field").ok() } else { None };
    if bytes.is_none_or(|b| b.len() < NONCE_AND_TAG + least) {
        return Err(Refusal::bad(format!("{kind}: {what} is not a wrapped key")));
    }
    Ok(())
}

/// The fewest bytes of a recovery secret (§4.9, `"chorus-recovery-key/1"`): the purpose and its zero
/// byte, the account, the epoch of the anchor, the anchor's SPKI and the private half, each text and key
/// with its 2-byte length.
fn recovery_secret_min(account: &str, alg: Alg) -> usize {
    super::recovery::SECRET_LABEL.len() + 1 + (2 + account.len()) + 4 + (2 + alg.spki_len()) + (2 + alg.pkcs8_min())
}

fn epoch_of(kind: &str, v: Option<&Value>, what: &str) -> Checked<u32> {
    v.and_then(Value::as_u64)
        .and_then(|e| u32::try_from(e).ok())
        .filter(|e| *e >= 1)
        .ok_or_else(|| Refusal::bad(format!("{kind}: {what} must be an integer from 1 to 2^32-1")))
}

fn rid_ok(rid: &str) -> bool {
    !rid.is_empty() && rid.len() <= MAX_ID && rid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `{"by", "e", "s"}`, exactly as §4.9 carries a signature: by `account`'s signing key of epoch `e`.
/// Both of a root's signatures are by the root's own account. `s`'s length is the signer's
/// algorithm's, checked by the caller that knows it.
fn signature(kind: &str, what: &str, v: Option<&Value>, account: &str, epoch: u32) -> Checked<String> {
    let o = v.and_then(Value::as_object).ok_or_else(|| Refusal::bad(format!("{kind}: {what} must be {{by, e, s}}")))?;
    only(kind, o, &["by", "e", "s"])?;
    if account.is_empty() || o.get("by").and_then(Value::as_str) != Some(account) {
        return Err(Refusal::bad(format!("{kind}: {what}.by must be the account")));
    }
    if o.get("e").and_then(Value::as_u64) != Some(u64::from(epoch)) {
        return Err(Refusal::bad(format!("{kind}: {what}.e must be {epoch}")));
    }
    Ok(text(kind, o, "s").map_err(|_| Refusal::bad(format!("{kind}: {what}.s must be a string")))?.to_string())
}

fn root(o: &Map<String, Value>, account: &str) -> Checked<Root> {
    const K: &str = "key.root";
    only(
        K,
        o,
        &[
            "epoch",
            "kid",
            "p",
            "exchange_alg",
            "exchange_public",
            "exchange_private",
            "sign_alg",
            "sign_public",
            "sign_private",
            "reason",
            "at",
            "prev",
            "chain",
            "self",
            "mac",
            "wraps",
            "roster",
            "revoked",
            "recovery",
        ],
    )?;
    let epoch = epoch_of(K, o.get("epoch"), "epoch")?;
    let kid = text(K, o, "kid")?;
    b64_of(K, "kid", kid, KID_LEN)?;
    let p = text(K, o, "p")?;
    b64_of(K, "p", p, KID_LEN)?;
    let exchange_alg =
        Alg::parse(Slot::Exchange, o.get("exchange_alg")).map_err(|e| Refusal::alg("exchange_alg", &e))?;
    let sign_alg = Alg::parse(Slot::Sign, o.get("sign_alg")).map_err(|e| Refusal::alg("sign_alg", &e))?;
    wrapped(K, "exchange_private", text(K, o, "exchange_private")?, exchange_alg.pkcs8_min())?;
    wrapped(K, "sign_private", text(K, o, "sign_private")?, sign_alg.pkcs8_min())?;
    let reason = text(K, o, "reason")?;
    if !reason_ok(reason) {
        return Err(Refusal::bad(format!(
            "key.root: reason must be one of {} or {FRIENDS_PREFIX} and 43 characters of base64url",
            REASONS.join(", ")
        )));
    }
    // §4.8 (E0e r9): the account's first root is its setup, and only the first
    if (reason == "setup") != (epoch == 1) {
        return Err(Refusal::bad("key.root: reason is setup at epoch 1 and only there"));
    }
    let at = text(K, o, "at")?;
    if at.parse::<Hlc>().is_err() {
        return Err(Refusal::bad("key.root: at must be a 26-character HLC"));
    }
    let own = signature(K, "self", o.get("self"), account, epoch)?;
    b64_of(K, "self.s", &own, sign_alg.sig_len())?;
    let below = epoch == 1 || reason == "reset";
    let member = |k: &str| o.get(k).ok_or_else(|| Refusal::bad(format!("key.root: {k} is required (null or set)")));
    let (prev, chain) = (member("prev")?, member("chain")?);
    let chain = if below {
        if !prev.is_null() || !chain.is_null() {
            return Err(Refusal::bad("key.root: prev and chain are null at epoch 1 and at a reset"));
        }
        None
    } else {
        let prev = prev.as_str().ok_or_else(|| Refusal::bad("key.root: prev and chain are set above epoch 1"))?;
        b64_of(K, "prev", prev, SYM_WRAP_LEN)?;
        if chain.is_null() {
            return Err(Refusal::bad("key.root: prev and chain are set above epoch 1"));
        }
        Some(signature(K, "chain", Some(chain), account, epoch - 1)?)
    };
    b64_of(K, "mac", text(K, o, "mac")?, MAC_LEN)?;
    let wraps = pairs(K, "wraps", o.get("wraps"))?;
    let mut wrap_names = Vec::with_capacity(wraps.len());
    for (to, c) in &wraps {
        let name = Name::parse(to).ok_or_else(|| Refusal::bad(format!("key.root: wraps names {to:?}")))?;
        wrap_names.push((to.clone(), name, c.clone()));
    }
    ascending(K, "wraps", wraps.iter().map(|(to, _)| to.as_str()))?;
    let roster = pairs(K, "roster", o.get("roster"))?;
    if roster.len() != wraps.len() || roster.iter().zip(&wraps).any(|(r, w)| r.0 != w.0) {
        return Err(Refusal::bad("key.root: roster must name exactly the wraps' recipients, in their order"));
    }
    for (_, kid) in &roster {
        b64_of(K, "a roster kid", kid, KID_LEN)?;
    }
    let revoked_texts: Vec<String> = o
        .get("revoked")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(|v| v.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
        .ok_or_else(|| Refusal::bad("key.root: revoked must be an array of names"))?;
    ascending(K, "revoked", revoked_texts.iter().map(String::as_str))?;
    let mut revoked = Vec::with_capacity(revoked_texts.len());
    for name in revoked_texts {
        let parsed = Name::parse(&name).ok_or_else(|| Refusal::bad(format!("key.root: revoked names {name:?}")))?;
        revoked.push((name, parsed));
    }
    let retired: BTreeSet<&str> = revoked.iter().map(|(n, _)| n.as_str()).collect();
    if let Some((to, _, _)) = wrap_names.iter().find(|(to, _, _)| retired.contains(to.as_str())) {
        return Err(Refusal::bad(format!("key.root: wraps names {to}, which revoked retires")));
    }
    let entries = o
        .get("recovery")
        .and_then(Value::as_array)
        .ok_or_else(|| Refusal::bad("key.root: recovery must be an array"))?;
    let mut recovery = Vec::with_capacity(entries.len());
    for e in entries {
        let e = e.as_object().ok_or_else(|| Refusal::bad("key.root: a recovery entry must be an object"))?;
        let r = self::recovery(e, account, "key.root recovery entry")?;
        if r.epoch != epoch {
            return Err(Refusal::bad("key.root: a recovery entry's epoch must be the root's"));
        }
        let name = format!("recovery:{}", r.rid);
        if wraps.binary_search_by(|(to, _)| to.as_bytes().cmp(name.as_bytes())).is_err() {
            return Err(Refusal::bad(format!("key.root: {name} is not in wraps")));
        }
        recovery.push(r);
    }
    ascending(K, "recovery", recovery.iter().map(|r| r.rid.as_str()))?;
    if is_friends(reason) {
        friends_shape(&revoked, &recovery)?;
    }
    let root = Root {
        epoch,
        kid: kid.into(),
        p: p.into(),
        exchange_alg,
        exchange_public: text(K, o, "exchange_public")?.into(),
        sign_alg,
        sign_public: text(K, o, "sign_public")?.into(),
        reason: reason.into(),
        at: at.into(),
        chain,
        self_sig: own,
        wraps: wrap_names,
        roster,
        revoked,
        recovery,
    };
    Ok(root)
}

/// Whether `sig` is the root's `self` or `chain` (`signer`) by `signing_spki` (base64url SPKI), over
/// the root fields of §4.9 in `account`'s frame. These two signatures are the only ones the server
/// verifies (§8.2): public statements, checked with public keys. A record whose keys or signature do
/// not even parse does not verify.
#[cfg(feature = "seal")]
fn verifies(r: &Root, account: &str, signer: Signer, signing_spki: &str, sig: &str) -> bool {
    let (Ok(x), Ok(g)) = (unb64(&r.exchange_public, "exchange_public"), unb64(&r.sign_public, "sign_public")) else {
        return false;
    };
    let record = RootRecord {
        account,
        epoch: r.epoch,
        kid: &r.kid,
        p: &r.p,
        exchange_spki: &x,
        sign_spki: &g,
        reason: &r.reason,
        at: &r.at,
    };
    record.sig_verifies(signer, signing_spki, sig).unwrap_or(false)
}

/// Without the ciphers no signature can be checked, as no point is (`Alg::parse_key`): core's default
/// build frames records only. The server always builds with `seal`.
#[cfg(not(feature = "seal"))]
fn verifies(_: &Root, _: &str, _: Signer, _: &str, _: &str) -> bool {
    true
}

/// Sign a root payload as its writing device does (§4.9): `self` by `own`, the PKCS#8 of the root's
/// signing key (whose public half is the payload's `sign_public`), and, when the payload's `chain` is
/// set, `chain` by `below`, the root below's. For tests and tools that build records; a device signs
/// with its platform's own code.
#[cfg(feature = "seal")]
pub fn sign_root(payload: &mut Value, account: &str, own: &[u8], below: Option<&[u8]>) -> Result<(), Error> {
    let field = |k: &str| {
        payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::BadInput(format!("the root payload has no text {k}")))
    };
    let epoch = payload
        .get("epoch")
        .and_then(Value::as_u64)
        .and_then(|e| u32::try_from(e).ok())
        .ok_or_else(|| Error::BadInput("epoch".into()))?;
    let (kid, p, reason, at) = (field("kid")?, field("p")?, field("reason")?, field("at")?);
    let x = unb64(&field("exchange_public")?, "exchange_public")?;
    let g = unb64(&field("sign_public")?, "sign_public")?;
    let record =
        RootRecord { account, epoch, kid: &kid, p: &p, exchange_spki: &x, sign_spki: &g, reason: &reason, at: &at };
    let signed = |signer: Signer, key: &[u8]| -> Result<Value, Error> {
        Ok(serde_json::json!({"by": account, "e": signer.epoch(epoch)?, "s": record.sign(signer, key)?}))
    };
    let own_sig = signed(Signer::SelfKey, own)?;
    let chain = match (payload.get("chain").is_some_and(|c| !c.is_null()), below) {
        (true, Some(key)) => Some(signed(Signer::Previous, key)?),
        (true, None) => return Err(Error::BadInput("a root with a chain needs the key of the root below".into())),
        (false, _) => None,
    };
    payload["self"] = own_sig;
    if let Some(chain) = chain {
        payload["chain"] = chain;
    }
    Ok(())
}

/// A `friends` root alone (§4.8, D-508, D-511): its `revoked` names the previous root's split, if
/// there is one, and nothing else (no device, token or code key); its `recovery` holds a new split
/// and no `kind: code` entry; with no new split it must have one to revoke. A split (`kind: shares`)
/// is refused until E7 ([`recovery`]), so here a `friends` root can only turn a split off, and
/// [`root_against`] finds none to turn off: no `friends` root applies before E7.
fn friends_shape(revoked: &[(String, Name)], recovery: &[Recovery]) -> Checked<()> {
    if let Some((name, _)) = revoked.iter().find(|(_, n)| !matches!(n, Name::Recovery(_))) {
        return Err(Refusal::bad(format!("key.root: a friends root revokes only the previous split, not {name}")));
    }
    if !recovery.is_empty() {
        return Err(Refusal::bad("key.root: a friends root carries no recovery code"));
    }
    if revoked.is_empty() {
        return Err(Refusal::bad("key.root: a friends root makes a new split or turns the current one off"));
    }
    Ok(())
}

/// A JSON array of `[text, text]` pairs.
fn pairs(kind: &str, what: &str, v: Option<&Value>) -> Checked<Vec<(String, String)>> {
    let bad = || Refusal::bad(format!("{kind}: {what} must be an array of [text, text] pairs"));
    v.and_then(Value::as_array)
        .ok_or_else(bad)?
        .iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([Value::String(a), Value::String(b)]) => Ok((a.clone(), b.clone())),
            _ => Err(bad()),
        })
        .collect()
}

/// Sorted by ASCII text with none twice (§4.8).
fn ascending<'a>(kind: &str, what: &str, mut xs: impl Iterator<Item = &'a str>) -> Checked<()> {
    let Some(mut last) = xs.next() else { return Ok(()) };
    for x in xs {
        if x.as_bytes() <= last.as_bytes() {
            return Err(Refusal::bad(format!("{kind}: {what} must be sorted with none twice")));
        }
        last = x;
    }
    Ok(())
}

fn wrap(o: &Map<String, Value>) -> Checked<Wrap> {
    const K: &str = "key.wrap";
    if o.contains_key("proof") {
        return Err(Refusal::bad(
            "key.wrap: a wrap has no proof (an approved device's first wrap is its key.device's approval)",
        ));
    }
    only(K, o, &["kid", "to", "c"])?;
    let kid = text(K, o, "kid")?;
    b64_of(K, "kid", kid, KID_LEN)?;
    let to = text(K, o, "to")?;
    let name = Name::parse(to).ok_or_else(|| Refusal::bad(format!("key.wrap: to names {to:?}")))?;
    let c = text(K, o, "c")?;
    if c.is_empty() || unb64(c, "c").is_err() {
        return Err(Refusal::bad("key.wrap: c must be base64url"));
    }
    Ok(Wrap { kid: kid.into(), to: to.into(), name, c: c.into() })
}

fn device(o: &Map<String, Value>) -> Checked<DeviceRecord> {
    const K: &str = "key.device";
    only(K, o, &["device_id", "epoch", "seal_alg", "seal_public", "link", "approval", "mac"])?;
    let device_id = text(K, o, "device_id")?;
    if !matches!(Name::parse(&format!("device:{device_id}")), Some(Name::Device(_))) {
        return Err(Refusal::bad("key.device: device_id is not a device id"));
    }
    let epoch = epoch_of(K, o.get("epoch"), "epoch")?;
    let seal_alg = Alg::parse(Slot::Seal, o.get("seal_alg")).map_err(|e| Refusal::alg("seal_alg", &e))?;
    let seal_public = text(K, o, "seal_public")?;
    let link = match o.get("link") {
        None | Some(Value::Null) => None,
        Some(Value::String(l)) => {
            b64_of(K, "link", l, MAC_LEN)?;
            Some(l.clone())
        }
        Some(_) => return Err(Refusal::bad("key.device: link must be a string")),
    };
    let approval = match o.get("approval") {
        None | Some(Value::Null) => None,
        Some(Value::Object(a)) => {
            only(K, a, &["c", "proof"])?;
            let c = text(K, a, "c")?;
            b64_of(K, "approval.c", c, seal_alg.wrap_len())?;
            let proof = text(K, a, "proof")?;
            b64_of(K, "approval.proof", proof, MAC_LEN)?;
            Some((c.to_string(), proof.to_string()))
        }
        Some(_) => return Err(Refusal::bad("key.device: approval must be {c, proof}")),
    };
    let mac = text(K, o, "mac")?;
    b64_of(K, "mac", mac, MAC_LEN)?;
    Ok(DeviceRecord {
        device_id: device_id.into(),
        epoch,
        seal_alg,
        seal_public: seal_public.into(),
        link,
        approval,
        mac: mac.into(),
    })
}

fn recovery(o: &Map<String, Value>, account: &str, kind: &str) -> Checked<Recovery> {
    match o.get("kind").and_then(Value::as_str) {
        Some("code") => {}
        Some("shares") => {
            return Err(Refusal::bad(format!("{kind}: recovery with friends (shares) is not accepted yet")));
        }
        _ => return Err(Refusal::bad(format!("{kind}: kind must be code"))),
    }
    only(kind, o, &["rid", "kind", "alg", "public", "private", "epoch", "mac"])?;
    let rid = text(kind, o, "rid")?;
    if !rid_ok(rid) {
        return Err(Refusal::bad(format!("{kind}: rid is not a recovery id")));
    }
    let alg = Alg::parse(Slot::Recovery, o.get("alg")).map_err(|e| Refusal::alg("alg", &e))?;
    let public = text(kind, o, "public")?;
    alg.parse_key_text(public).map_err(|e| Refusal::alg("public", &e))?;
    wrapped(kind, "private", text(kind, o, "private")?, recovery_secret_min(account, alg))?;
    let epoch = epoch_of(kind, o.get("epoch"), "epoch")?;
    let mac = text(kind, o, "mac")?;
    b64_of(kind, "mac", mac, MAC_LEN)?;
    Ok(Recovery { rid: rid.into(), alg, public: public.into(), epoch, mac: mac.into() })
}

// ─── author (G1) ─────────────────────────────────────────────────────────────

/// Who wrote it (G1, §4.8 "written by a device session of the owning account, never by the
/// server or a token"): every device that speaks for the op (`devices`: the session's, and in a
/// restore replay the op's original device) is a device, and the scope is the author's own account.
pub fn author(kind: &str, scope: &str, account: &str, devices: &[&str]) -> Checked<()> {
    if !is_key_record(kind) {
        return Ok(());
    }
    if devices.iter().any(|d| *d == SERVER_DEVICE || d.starts_with("token:")) {
        return Err(Refusal::new(Class::Author, "forbidden", "key records are written by a device of the account"));
    }
    if scope.strip_prefix("account:") != Some(account) {
        return Err(Refusal::new(Class::Author, "forbidden", "key records live in their own account's scope"));
    }
    Ok(())
}

// ─── against the account's state (G5) ────────────────────────────────────────

/// Who is pushing a record, and how it is judged.
#[derive(Clone, Copy, Debug)]
pub struct Push<'a> {
    /// The owning account (the record's scope and author).
    pub account: &'a str,
    /// The writing device: the session's, or the op's own in a restore replay.
    pub device: &'a str,
    /// A device handing back what the server stored and a restore lost (SYNC §7.3, only inside the
    /// restore window). **What the log says is asked as ever; what the server registered outside the
    /// log is asked only as far as it still knows it.** Enrolments, sign-outs and seal-key
    /// registrations since the snapshot are gone and no op brings them back, while the record was
    /// judged with them when it was first stored: refusing it now would lose the root for good, and
    /// every epoch after it. So a device the server has no row or no seal key for is taken on the
    /// record's own word, and one signed out since still counts; a device of another account, or a
    /// seal key that is not the registered one, could never have been accepted and is refused.
    pub replay: bool,
}

/// [`parse`], then [`record_against`] (the caller asked [`shape`] first).
pub fn against(kind: &str, payload: &Value, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    match parse(kind, push.account, payload)? {
        Some(record) => record_against(&record, push, state),
        None => Ok(()),
    }
}

/// The record against what the server has applied and registered for its account (G5).
pub fn record_against(record: &Record, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    let account = push.account;
    match record {
        Record::Root(r) => root_against(r, push, state),
        Record::Wrap(w) => wrap_against(w, push, state),
        Record::Device(d) => device_against(d, push, state),
        Record::Recovery(r) => {
            if state.root_sign_alg(account, r.epoch).is_none() {
                return Err(stale(r.epoch));
            }
            if state.recovery(account, &r.rid).is_some() {
                return Err(Refusal::new(Class::Conflict, "conflict", format!("recovery:{} is already used", r.rid)));
            }
            Ok(())
        }
    }
}

fn stale(epoch: u32) -> Refusal {
    Refusal::new(Class::Stale, "stale_key", format!("the root of epoch {epoch} is not applied"))
}

/// The registered seal key of a recipient device: live, it must be an active device of the account with
/// one; in a replay `None` when the server no longer knows it ([`Push::replay`]).
fn recipient(state: &dyn KeyState, push: Push<'_>, id: &str) -> Checked<Option<(Alg, String)>> {
    let not =
        || Refusal::forbidden(format!("device:{id} is not an active device of the account with a registered seal key"));
    let device = state.device(id);
    if device.as_ref().is_some_and(|d| d.account != push.account) {
        return Err(not());
    }
    let seal = match device.filter(|d| push.replay || d.active).and_then(|d| d.seal) {
        Some((alg, key)) => Some((Alg::named(&alg).map_err(|_| not())?, key)),
        None => None,
    };
    if seal.is_none() && !push.replay {
        return Err(not());
    }
    Ok(seal)
}

/// Whether `id` is a device of the account (live), or not known to be anyone else's (replay).
fn accounts_device(state: &dyn KeyState, push: Push<'_>, id: &str) -> bool {
    state.device(id).map_or(push.replay, |d| d.account == push.account)
}

/// A wrap's length for its recipient's algorithm; for a recipient whose registration is lost, for any
/// algorithm a record may name.
fn wrap_len_ok(what: &str, c: &str, alg: Option<Alg>) -> Checked<()> {
    let known = alg.map_or_else(|| Alg::ALL.to_vec(), |a| vec![a]);
    if unb64(c, "c").is_err() || !known.iter().any(|a| a.wrap_len() == c.len()) {
        let lengths: Vec<String> = known.iter().map(|a| a.wrap_len().to_string()).collect();
        return Err(Refusal::mismatch(format!("{what} must be {} characters", lengths.join(" or "))));
    }
    Ok(())
}

fn root_against(r: &Root, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    let account = push.account;
    let latest = state.latest_epoch(account);
    if u64::from(r.epoch) != u64::from(latest) + 1 {
        return Err(Refusal::new(
            Class::Conflict,
            "conflict",
            format!("epoch {} is not the next root of the account (first wins)", r.epoch),
        ));
    }
    root_author(r, push, state)?;
    if let Some(s) = &r.chain {
        let alg = state.root_sign_alg(account, r.epoch - 1).and_then(|a| Alg::named(&a).ok()).unwrap_or(Alg::P256);
        if s.len() != alg.sig_len() || unb64(s, "s").is_err() {
            // its signer is the root below, so this is a check against state (G5), not shape
            return Err(Refusal::mismatch(format!("key.root: chain.s must be {} characters", alg.sig_len())));
        }
        // §4.8 (stage 4 amendment of stage 1, E0e r10, r11): the root below's signing key authorized
        // this root's public statement. It shows nothing about the pushing device, nor that the MAC,
        // roster, wraps or recovery are right: those are outside both signatures, and the devices'.
        let below = state.root_sign_public(account, r.epoch - 1);
        if !below.is_some_and(|g| verifies(r, account, Signer::Previous, &g, s)) {
            return Err(Refusal::mismatch(format!(
                "key.root: chain does not verify by the signing key of the root of epoch {}",
                r.epoch - 1
            )));
        }
    }
    let own: BTreeMap<&str, &Recovery> = r.recovery.iter().map(|e| (e.rid.as_str(), e)).collect();
    for (to, name, c) in &r.wraps {
        match name {
            Name::Device(id) => {
                let alg = recipient(state, push, id)?.map(|(alg, _)| alg);
                wrap_len_ok(&format!("the wrap to {to}"), c, alg)?;
            }
            Name::Recovery(rid) => {
                let alg = match own.get(rid.as_str()) {
                    Some(e) => e.alg,
                    None => state
                        .recovery(account, rid)
                        .and_then(|v| Alg::named(&v.alg).ok())
                        .ok_or_else(|| Refusal::forbidden(format!("{to} is not a recovery key of the account")))?,
                };
                wrap_len_ok(&format!("the wrap to {to}"), c, Some(alg))?;
            }
            Name::Token(_) => return Err(token(to)),
        }
    }
    for ((to, kid), (_, name, _)) in r.roster.iter().zip(&r.wraps) {
        let public = match name {
            Name::Device(id) => match recipient(state, push, id)? {
                Some((_, key)) => key,
                None => continue, // a replay: the roster's kid is all that is left of its key
            },
            Name::Recovery(rid) => match own.get(rid.as_str()) {
                Some(e) => e.public.clone(),
                None => state.recovery(account, rid).map(|v| v.public).unwrap_or_default(),
            },
            Name::Token(_) => return Err(token(to)),
        };
        let expected = unb64(&public, "key").ok().and_then(|spki| kid_public(&spki).ok());
        if expected.as_deref() != Some(kid.as_str()) {
            return Err(Refusal::mismatch(format!("the roster's kid for {to} is not the kid of its key")));
        }
    }
    for (name, parsed) in &r.revoked {
        let known = match parsed {
            Name::Device(id) => accounts_device(state, push, id),
            Name::Recovery(rid) => state.recovery(account, rid).is_some(),
            Name::Token(_) => return Err(token(name)),
        };
        if !known {
            return Err(Refusal::forbidden(format!("revoked names {name}, which is not the account's")));
        }
        // §4.8 (D-508): a friends root revokes only the previous root's split. Every recovery key the
        // server holds before E7 is a code key (`key_recovery.kind`), so none is a split to turn off.
        if is_friends(&r.reason) && matches!(parsed, Name::Recovery(_)) {
            return Err(Refusal::mismatch(format!(
                "a friends root revokes only a split, and {name} is a recovery code"
            )));
        }
    }
    for e in &r.recovery {
        if state.recovery(account, &e.rid).is_some() {
            return Err(Refusal::new(Class::Conflict, "conflict", format!("recovery:{} is already used", e.rid)));
        }
    }
    Ok(())
}

/// Who may write a root (§4.8, stage 4 amendment of stage 1, D-508, E0e r9): the pushing device is
/// active and named in no applied root's `revoked` since the newest reset (that reset's own
/// included), and, other than at `setup` and `reset`, holds the root below. Else `conflict`: from the
/// moment a root that revokes a device applies, before its session ends (D-307), that device writes
/// no root, a reset included. A restore replay asks the log's part as ever (revocations, rosters,
/// `key.device`s) and takes the device's registration on the record's word ([`Push::replay`]).
fn root_author(r: &Root, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    let refused = |why: &str| Refusal::new(Class::Conflict, "conflict", format!("device:{} {why}", push.device));
    let active =
        state.device(push.device).map_or(push.replay, |d| d.account == push.account && (d.active || push.replay));
    if !active {
        return Err(refused("is not an active device of the account, so it writes no root"));
    }
    let name = format!("device:{}", push.device);
    if state.revoked_since_reset(push.account, &name) {
        return Err(refused("was revoked by a root since the newest reset, so it writes no root"));
    }
    // `chain` is set exactly when the root has a root below: neither at setup nor at a reset
    if r.chain.is_some() && !state.holds(push.account, push.device, r.epoch - 1) {
        return Err(refused(&format!("does not hold the root of epoch {}", r.epoch - 1)));
    }
    Ok(())
}

/// A `token:` name: content tokens are stage 4 (E8), so none is live yet.
fn token(name: &str) -> Refusal {
    Refusal::forbidden(format!("{name}: content tokens are not accepted yet"))
}

fn wrap_against(w: &Wrap, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    let account = push.account;
    if !state.root_kid(account, &w.kid) {
        return Err(Refusal::new(Class::Stale, "stale_key", "the wrap's root is not applied"));
    }
    let alg = match &w.name {
        Name::Device(id) => {
            let alg = recipient(state, push, id)?.map(|(alg, _)| alg);
            if !state.key_device(account, id) && !state.in_roster(account, &w.to) {
                return Err(Refusal::forbidden(format!(
                    "{} has no key.device and is in no applied root's roster",
                    w.to
                )));
            }
            alg
        }
        Name::Recovery(rid) => Some(
            state
                .recovery(account, rid)
                .and_then(|v| Alg::named(&v.alg).ok())
                .ok_or_else(|| Refusal::forbidden(format!("{} is not a recovery key of the account", w.to)))?,
        ),
        Name::Token(_) => return Err(token(&w.to)),
    };
    wrap_len_ok("c", &w.c, alg)
}

fn device_against(d: &DeviceRecord, push: Push<'_>, state: &dyn KeyState) -> Checked<()> {
    let view = state.device(&d.device_id);
    let known = view.as_ref().map_or(push.replay, |v| v.account == push.account && (v.active || push.replay));
    if !known {
        return Err(Refusal::forbidden(format!("device:{} is not an active device of the account", d.device_id)));
    }
    let registered = view.and_then(|v| v.seal);
    let same =
        registered.as_ref().map(|(a, k)| (a.as_str(), k.as_str()) == (d.seal_alg.name(), d.seal_public.as_str()));
    if !same.unwrap_or(push.replay) {
        return Err(Refusal::mismatch("seal_alg and seal_public must be the device's registered seal key"));
    }
    if state.root_sign_alg(push.account, d.epoch).is_none() {
        return Err(stale(d.epoch));
    }
    if d.link.is_some() && push.device != d.device_id {
        return Err(Refusal::forbidden("a link is written by the device that redeemed it"));
    }
    if d.approval.is_some() && (push.device == d.device_id || !accounts_device(state, push, push.device)) {
        return Err(Refusal::forbidden("an approval is written by another device of the account"));
    }
    Ok(())
}

// ─── an in-memory state ──────────────────────────────────────────────────────

/// An applied root as [`KeyBook`] keeps it: its kid, its signing algorithm, its reason and the names
/// of its roster and its `revoked`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BookRoot {
    pub kid: String,
    pub sign_alg: String,
    pub sign_public: String,
    pub reason: String,
    pub roster: BTreeSet<String>,
    pub revoked: BTreeSet<String>,
}

/// [`KeyState`] folded from key ops in server order, plus the devices the server registered: the
/// access reference's view (its world has no SQL) and core's tests. The fold is the server's
/// projection rule: a root applies at epoch = latest + 1 (first wins), its `recovery` entries with
/// it; a device or recovery record applies when it parses and its root is applied (a wrap adds
/// nothing a check reads). A record that does not parse or whose root is not applied is skipped,
/// never an error. Which ops reach the fold is the caller's: the server projects only the records it
/// admitted (`server_meta.key_records_after_seq`), so the access reference feeds only those
/// (`Facts::key_record_admitted`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyBook {
    /// account → epoch → its applied root
    pub roots: BTreeMap<String, BTreeMap<u32, BookRoot>>,
    /// (account, device id) → the epoch of its newest `key.device` (a later epoch replaces it)
    pub key_devices: BTreeMap<(String, String), u32>,
    /// (account, rid) → view
    pub recoveries: BTreeMap<(String, String), RecoveryView>,
    /// device id → view
    pub devices: BTreeMap<String, DeviceView>,
}

impl KeyBook {
    /// Fold one accepted op of `account`'s scope (`account` from the scope): the server's projection
    /// rule (`chorus-server/src/keys.rs`, `project`), so both hold the same state after one log.
    pub fn apply(&mut self, account: &str, kind: &str, payload: &Value) {
        let Ok(Some(record)) = parse(kind, account, payload) else { return };
        match record {
            Record::Root(r) => {
                if r.epoch != self.latest_epoch(account) + 1 {
                    return;
                }
                let names = r.wraps.iter().map(|(to, _, _)| to.clone()).collect();
                let revoked = r.revoked.iter().map(|(n, _)| n.clone()).collect();
                let root = BookRoot {
                    kid: r.kid,
                    sign_alg: r.sign_alg.name().into(),
                    sign_public: r.sign_public,
                    reason: r.reason,
                    roster: names,
                    revoked,
                };
                self.roots.entry(account.into()).or_default().insert(r.epoch, root);
                for e in r.recovery {
                    self.recoveries
                        .entry((account.into(), e.rid))
                        .or_insert(RecoveryView { alg: e.alg.name().into(), public: e.public });
                }
            }
            Record::Wrap(_) => {}
            Record::Device(d) => {
                if self.root_sign_alg(account, d.epoch).is_some() {
                    let epoch = self.key_devices.entry((account.into(), d.device_id)).or_insert(d.epoch);
                    *epoch = (*epoch).max(d.epoch);
                }
            }
            Record::Recovery(r) => {
                if self.root_sign_alg(account, r.epoch).is_some() {
                    self.recoveries
                        .entry((account.into(), r.rid))
                        .or_insert(RecoveryView { alg: r.alg.name().into(), public: r.public });
                }
            }
        }
    }

    /// Whether the account has an applied root: it is sealed, and its devices need `seal1` (§9.1).
    pub fn sealed(&self, account: &str) -> bool {
        self.latest_epoch(account) > 0
    }
}

impl KeyState for KeyBook {
    fn latest_epoch(&self, account: &str) -> u32 {
        self.roots.get(account).and_then(|r| r.keys().next_back().copied()).unwrap_or(0)
    }
    fn root_sign_alg(&self, account: &str, epoch: u32) -> Option<String> {
        self.roots.get(account)?.get(&epoch).map(|r| r.sign_alg.clone())
    }
    fn root_sign_public(&self, account: &str, epoch: u32) -> Option<String> {
        self.roots.get(account)?.get(&epoch).map(|r| r.sign_public.clone())
    }
    fn root_kid(&self, account: &str, kid: &str) -> bool {
        self.roots.get(account).is_some_and(|r| r.values().any(|root| root.kid == kid))
    }
    fn in_roster(&self, account: &str, name: &str) -> bool {
        self.roots.get(account).is_some_and(|r| r.values().any(|root| root.roster.contains(name)))
    }
    fn device(&self, device_id: &str) -> Option<DeviceView> {
        self.devices.get(device_id).cloned()
    }
    fn key_device(&self, account: &str, device_id: &str) -> bool {
        self.key_devices.contains_key(&(account.to_string(), device_id.to_string()))
    }
    fn recovery(&self, account: &str, rid: &str) -> Option<RecoveryView> {
        self.recoveries.get(&(account.to_string(), rid.to_string())).cloned()
    }
    fn revoked_since_reset(&self, account: &str, name: &str) -> bool {
        let Some(roots) = self.roots.get(account) else { return false };
        let newest_reset =
            roots.iter().rev().find(|(_, r)| r.reason == super::root::RESET_REASON).map_or(1, |(e, _)| *e);
        roots.range(newest_reset..).any(|(_, r)| r.revoked.contains(name))
    }
    fn holds(&self, account: &str, device: &str, epoch: u32) -> bool {
        let in_roster = self
            .roots
            .get(account)
            .and_then(|r| r.get(&epoch))
            .is_some_and(|r| r.roster.contains(&format!("device:{device}")));
        in_roster || self.key_devices.get(&(account.to_string(), device.to_string())) == Some(&epoch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ACCOUNT: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the fixture's

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap()
    }

    /// `base` with each `{path, value}` of `sets` applied (`{"$missing": true}` removes the field).
    fn with(base: &Value, sets: &Value) -> Value {
        let mut out = base.clone();
        for set in sets.as_array().unwrap() {
            let path = set["path"].as_array().unwrap();
            let mut at = &mut out;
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
        out
    }

    /// The fixture's registered device and the base root of epoch 1 applied.
    fn book(fx: &Value) -> KeyBook {
        let mut book = KeyBook::default();
        let r = &fx["registered"];
        book.devices.insert(
            r["device_id"].as_str().unwrap().into(),
            DeviceView {
                account: ACCOUNT.into(),
                active: true,
                seal: Some((r["seal_alg"].as_str().unwrap().into(), r["seal_key"].as_str().unwrap().into())),
            },
        );
        book.apply(ACCOUNT, "key.root", &fx["bases"]["key.root"]);
        assert!(book.sealed(ACCOUNT), "the base root applies");
        book
    }

    fn live(device: &str) -> Push<'_> {
        Push { account: ACCOUNT, device, replay: false }
    }

    fn answer(r: Result<(), Refusal>) -> String {
        r.map_or_else(|e| e.code.to_string(), |()| "ok".into())
    }

    /// `fixtures/keys/alg.json` (D-504, §11.2): every algorithm-field case answers as written. The
    /// point-on-the-curve cases need the ciphers (`seal`); without them the framing is all core checks.
    #[test]
    fn the_alg_fixture_answers_as_written() {
        let fx = fixture();
        let book = book(&fx);
        let device = fx["registered"]["device_id"].as_str().unwrap();
        let mut ran = 0;
        for case in fx["cases"].as_array().unwrap() {
            let desc = case["description"].as_str().unwrap();
            if !cfg!(feature = "seal") && desc.contains("off the curve") {
                continue;
            }
            let kind = case["kind"].as_str().unwrap();
            let payload = with(&fx["bases"][kind], &case["set"]);
            let got = match case["phase"].as_str().unwrap() {
                "shape" => answer(shape(kind, ACCOUNT, &payload)),
                _ => answer(shape(kind, ACCOUNT, &payload).and_then(|()| against(kind, &payload, live(device), &book))),
            };
            assert_eq!(got, case["expect"].as_str().unwrap(), "{desc}");
            ran += 1;
        }
        assert!(ran > 50, "the fixture ran ({ran} cases)");
    }

    fn root_fixture() -> Value {
        serde_json::from_str(include_str!("../../../../fixtures/keys/root.json")).unwrap()
    }

    /// `root.json`'s world: its devices registered and alg.json's base root applied.
    fn root_book(fx: &Value, alg: &Value) -> KeyBook {
        let mut book = KeyBook::default();
        for d in fx["devices"].as_array().unwrap() {
            book.devices.insert(
                d["id"].as_str().unwrap().into(),
                DeviceView {
                    account: ACCOUNT.into(),
                    active: d["active"].as_bool().unwrap(),
                    seal: Some((d["seal_alg"].as_str().unwrap().into(), d["seal_key"].as_str().unwrap().into())),
                },
            );
        }
        book.apply(ACCOUNT, "key.root", &alg["bases"]["key.root"]);
        book
    }

    /// `fixtures/keys/root.json` (D-508, D-511; §4.8, §11.2): the stage 1 amendments to `key.root`'s
    /// server checks answer as written, every `before` root accepted and applied first.
    #[test]
    fn the_root_fixture_answers_as_written() {
        let (fx, alg) = (root_fixture(), fixture());
        assert_eq!(fx["account"], alg["account"]);
        let base = &alg["bases"]["key.root"];
        let mut ran = 0;
        for case in fx["cases"].as_array().unwrap() {
            let desc = case["description"].as_str().unwrap();
            if !cfg!(feature = "seal") && case.get("unsigned").is_some() {
                continue; // without the ciphers no signature is checked
            }
            let mut book = root_book(&fx, &alg);
            for b in case["before"].as_array().into_iter().flatten() {
                let kind = b["kind"].as_str().unwrap_or("key.root");
                let mut r = with(&alg["bases"][kind], &b["set"]);
                if kind == "key.root" {
                    signed(&mut r, &alg, &json!([]));
                }
                let device = b["device"].as_str().unwrap();
                let got = answer(shape(kind, ACCOUNT, &r).and_then(|()| against(kind, &r, live(device), &book)));
                assert_eq!(got, "ok", "{desc}: a {kind} before it");
                book.apply(ACCOUNT, kind, &r);
            }
            let mut r = with(base, &case["set"]);
            signed(&mut r, &alg, &case["unsigned"]);
            let got = match case["phase"].as_str().unwrap() {
                "shape" => answer(shape("key.root", ACCOUNT, &r)),
                _ => {
                    let device = case["device"].as_str().unwrap();
                    answer(shape("key.root", ACCOUNT, &r).and_then(|()| against("key.root", &r, live(device), &book)))
                }
            };
            assert_eq!(got, case["expect"].as_str().unwrap(), "{desc}");
            ran += 1;
        }
        assert!(ran >= 29, "the fixture ran ({ran} cases)");
    }

    /// §4.8, §8.2 (D-508, E0e r10, r11): the server verifies a root's `self` by its own `sign_public`
    /// and its `chain` by the applied root below's, with real keys that differ from epoch to epoch: a
    /// chain by the new root's own key, or a self by the key below, is refused. The projection's parse
    /// never judges a stored record again, so it reads a root whose `self` does not verify.
    #[cfg(feature = "seal")]
    #[test]
    fn the_server_verifies_self_and_chain_with_public_keys() {
        use super::super::crypto;
        use crate::seal::enc::b64;
        let (fx, alg) = (root_fixture(), fixture());
        let key = |n: u8| crypto::secret_from_scalar(&[n; 32]).unwrap();
        let (g1, g2) = (key(31), key(32));
        let (p1, p2) = (crypto::pkcs8(&g1), crypto::pkcs8(&g2));
        let mut setup = alg["bases"]["key.root"].clone();
        setup["sign_public"] = json!(b64(&crypto::spki(&g1.public_key())));
        sign_root(&mut setup, ACCOUNT, &p1, None).unwrap();
        let mut book = root_book(&fx, &alg);
        book.roots.clear();
        book.recoveries.clear();
        assert_eq!(answer(shape("key.root", ACCOUNT, &setup)), "ok");
        book.apply(ACCOUNT, "key.root", &setup);
        assert!(book.sealed(ACCOUNT));
        let mut next = setup.clone();
        next["epoch"] = json!(2);
        next["reason"] = json!("signout");
        next["prev"] = json!("A".repeat(80));
        next["chain"] = json!({"by": ACCOUNT, "e": 1, "s": ""});
        next["recovery"] = json!([]);
        next["wraps"] = json!([["device:dev_alpha", "A".repeat(167)]]);
        next["roster"] = json!([["device:dev_alpha", alg["bases"]["key.root"]["roster"][0][1]]]);
        next["sign_public"] = json!(b64(&crypto::spki(&g2.public_key())));
        let judged = |own: &[u8], below: &[u8]| {
            let mut r = next.clone();
            sign_root(&mut r, ACCOUNT, own, Some(below)).unwrap();
            let code = shape("key.root", ACCOUNT, &r)
                .and_then(|()| against("key.root", &r, live("dev_alpha"), &book))
                .map_err(|e| (e.class, e.code));
            (code, r)
        };
        assert_eq!(judged(&p2, &p1).0, Ok(()), "self by its own key, chain by the root below's");
        assert_eq!(judged(&p2, &p2).0, Err((Class::Reference, "bad_request")), "a chain by its own new key");
        let (code, by_below) = judged(&p1, &p1);
        assert_eq!(code, Err((Class::Shape, "bad_request")), "a self by the key below");
        assert!(matches!(parse("key.root", ACCOUNT, &by_below), Ok(Some(Record::Root(_)))), "the projection reads it");
    }

    /// A root signed as its writing device signs it (`root.json`): `self` and, when set, `chain` by the
    /// key of alg.json's `root_sign_scalar`, but for the signatures `unsigned` names. Without the
    /// ciphers nothing is signed (nor checked).
    fn signed(r: &mut Value, alg: &Value, unsigned: &Value) {
        #[cfg(feature = "seal")]
        {
            let scalar = crate::seal::enc::unb64_arr::<32>(alg["root_sign_scalar"].as_str().unwrap(), "s").unwrap();
            let key = super::super::crypto::pkcs8(&super::super::crypto::secret_from_scalar(&scalar).unwrap());
            let kept = r.clone();
            sign_root(r, ACCOUNT, &key, Some(&key)).unwrap();
            for name in unsigned.as_array().into_iter().flatten() {
                let name = name.as_str().unwrap();
                r[name] = kept[name].clone();
            }
        }
        #[cfg(not(feature = "seal"))]
        let _ = (r, alg, unsigned);
    }

    /// §4.8 (D-508, E0e r9): the writing device must be an active device of the account. Live, one
    /// signed out or unknown is `conflict`; a restore replay takes an unknown or signed-out device on the
    /// record's word (`Push::replay`) but still refuses another account's, and asks the log's part
    /// (rosters, revocations) as ever.
    #[test]
    fn a_root_is_written_by_an_active_device_that_holds_the_root_below() {
        let (fx, alg) = (root_fixture(), fixture());
        let mut book = root_book(&fx, &alg);
        let mut rotation = alg["bases"]["key.root"].clone();
        rotation["epoch"] = json!(2);
        rotation["reason"] = json!("signout");
        rotation["prev"] = json!("A".repeat(80));
        rotation["chain"] = json!({"by": ACCOUNT, "e": 1, "s": "A".repeat(86)});
        rotation["self"]["e"] = json!(2);
        rotation["recovery"] = json!([]);
        rotation["wraps"] = json!([["device:dev_alpha", "A".repeat(167)]]);
        rotation["roster"] = json!([["device:dev_alpha", alg["bases"]["key.root"]["roster"][0][1]]]);
        signed(&mut rotation, &alg, &json!([]));
        fn push(device: &str, replay: bool) -> Push<'_> {
            Push { account: ACCOUNT, device, replay }
        }
        let refused =
            |book: &KeyBook, p: Push<'_>| against("key.root", &rotation, p, book).err().map(|e| (e.class, e.code));
        let conflict = Some((Class::Conflict, "conflict"));
        assert_eq!(refused(&book, push("dev_alpha", false)), None);
        for replay in [false, true] {
            assert_eq!(refused(&book, push("dev_beta", replay)), conflict, "not in the roster of epoch 1");
        }
        book.devices.get_mut("dev_alpha").unwrap().active = false;
        assert_eq!(refused(&book, push("dev_alpha", false)), conflict, "signed out");
        assert_eq!(refused(&book, push("dev_alpha", true)), None, "a replay: signed out since");
        book.devices.remove("dev_alpha");
        assert_eq!(refused(&book, push("dev_alpha", false)), conflict, "unknown");
        assert_eq!(refused(&book, push("dev_alpha", true)), None, "a replay: a registration the restore lost");
        book.devices.insert("dev_alpha".into(), DeviceView { account: "another".into(), active: true, seal: None });
        assert_eq!(refused(&book, push("dev_alpha", true)), conflict, "another account's device");
    }

    /// §4.8 (E0e r11): a `friends` root's tag is 43 characters of canonical base64url, and the six plain
    /// reasons are exact.
    #[test]
    fn reasons_are_the_six_or_friends_and_a_tag() {
        let tag = format!("{}A", "Ff".repeat(21));
        for ok in ["setup", "signout", "token", "recovery", "code", "reset"] {
            assert!(reason_ok(ok), "{ok}");
        }
        assert!(reason_ok(&format!("friends:{tag}")));
        assert!(reason_ok(&format!("friends:{}", crate::seal::enc::b64(&[0xff; 32]))), "any 32 bytes");
        for bad in [
            String::new(),
            "friends".into(),
            "friends:".into(),
            format!("friends:{}", &tag[..42]),
            format!("friends:{tag}A"),
            format!("friends:{}B", &tag[..42]),
            format!("friends:={}", &tag[1..]),
            format!("friends: {}", &tag[1..]),
            format!("FRIENDS:{tag}"),
            "Setup".into(),
        ] {
            assert!(!reason_ok(&bad), "{bad:?}");
        }
    }

    /// §4.9 "Where it is bound": the algorithm field is in no statement. A root parsed with its
    /// fields present builds E1's root-fields vector byte for byte.
    #[test]
    fn a_root_with_its_algorithm_fields_keeps_e1s_statement() {
        let v: Value = serde_json::from_str(include_str!("../../../../fixtures/crypto/root_fields.json")).unwrap();
        let args: Value = serde_json::from_str(v["args"][0].as_str().unwrap()).unwrap();
        let s = |k: &str| args[k].as_str().unwrap().to_string();
        let filler = |n: usize| "A".repeat(n);
        let payload = json!({"epoch": args["epoch"], "kid": s("kid"), "p": s("p"), "exchange_alg": "p256",
            "exchange_public": s("exchange_spki"), "exchange_private": filler(128), "sign_alg": "p256",
            "sign_public": s("sign_spki"), "sign_private": filler(128), "reason": s("reason"), "at": s("at"),
            "prev": filler(80), "chain": {"by": s("account"), "e": 4, "s": filler(86)},
            "self": {"by": s("account"), "e": 5, "s": filler(86)},
            "mac": filler(43), "wraps": [], "roster": [], "revoked": [], "recovery": []});
        let Some(Record::Root(root)) = parse("key.root", &s("account"), &payload).unwrap() else { panic!("a root") };
        let exchange = unb64(&root.exchange_public, "x").unwrap();
        let sign = unb64(&root.sign_public, "g").unwrap();
        let record = super::super::root::RootRecord {
            account: args["account"].as_str().unwrap(),
            epoch: root.epoch,
            kid: &root.kid,
            p: &root.p,
            exchange_spki: &exchange,
            sign_spki: &sign,
            reason: &root.reason,
            at: &root.at,
        };
        assert_eq!(crate::seal::enc::b64(&record.fields().unwrap()), v["expect"].as_str().unwrap());
    }

    /// §4.9: the private halves and the recovery secret are at least as long as the shortest thing they
    /// wrap (real ones, made by E1's code, included); shorter, over the bound or not base64url is refused.
    #[cfg(feature = "seal")]
    #[test]
    fn wrapped_private_values_have_room_for_what_they_wrap() {
        use super::super::{crypto, recovery::RecoverySecret};
        use crate::seal::enc::b64;
        let fx = fixture();
        let key = crypto::secret_from_scalar(&[7; 32]).unwrap();
        let pkcs8 = crypto::pkcs8(&key);
        let spki = crypto::spki(&key.public_key());
        let secret = RecoverySecret { account: ACCOUNT, anchor_epoch: 1, sign_spki: &spki, private_pkcs8: &pkcs8 }
            .encode()
            .unwrap();
        let pkcs8_min = NONCE_AND_TAG + Alg::P256.pkcs8_min();
        let secret_min = NONCE_AND_TAG + recovery_secret_min(ACCOUNT, Alg::P256);
        for (kind, path, least, real) in [
            ("key.root", &["exchange_private"][..], pkcs8_min, NONCE_AND_TAG + pkcs8.len()),
            ("key.root", &["sign_private"], pkcs8_min, NONCE_AND_TAG + pkcs8.len()),
            ("key.root", &["recovery", "private"], secret_min, NONCE_AND_TAG + secret.len()),
            ("key.recovery", &["private"], secret_min, NONCE_AND_TAG + secret.len()),
        ] {
            let with = |text: String| {
                let mut r = fx["bases"][kind].clone();
                match path {
                    [a, b] => r[a][0][b] = json!(text),
                    _ => r[path[0]] = json!(text),
                }
                answer(shape(kind, ACCOUNT, &r))
            };
            assert_eq!(with(b64(&vec![7; real])), "ok", "{kind} {path:?}: a real one");
            assert_eq!(with(b64(&vec![7; least])), "ok", "{kind} {path:?}: the shortest");
            assert_eq!(with(b64(&vec![7; least - 1])), "bad_request", "{kind} {path:?}: a byte short");
            for bad in ["", "AAAA", &"!".repeat(1000), &"A".repeat(MAX_BLOB + 4)] {
                assert_eq!(with(bad.to_string()), "bad_request", "{kind} {path:?}");
            }
        }
    }

    /// §4.8: `prev` and `chain` are members of every root, null at epoch 1 and at a reset and set
    /// otherwise; each left out, or the wrong one of the two, is malformed.
    #[test]
    fn a_root_always_has_prev_and_chain() {
        let fx = fixture();
        let setup = fx["bases"]["key.root"].clone();
        let of = |epoch: u32, reason: &str, set: bool| {
            let mut r = setup.clone();
            r["epoch"] = json!(epoch);
            r["reason"] = json!(reason);
            r["self"]["e"] = json!(epoch);
            r["recovery"][0]["epoch"] = json!(epoch);
            if set {
                r["prev"] = json!("A".repeat(80));
                r["chain"] = json!({"by": ACCOUNT, "e": epoch - 1, "s": "A".repeat(86)});
            }
            signed(&mut r, &fx, &json!([]));
            r
        };
        for (name, root, other) in [
            ("setup", of(1, "setup", false), of(2, "signout", true)),
            ("reset", of(3, "reset", false), of(3, "signout", true)),
            ("rotation", of(3, "signout", true), of(1, "setup", false)),
        ] {
            assert_eq!(answer(shape("key.root", ACCOUNT, &root)), "ok", "{name}");
            for member in ["prev", "chain"] {
                let mut r = root.clone();
                r.as_object_mut().unwrap().remove(member);
                assert_eq!(answer(shape("key.root", ACCOUNT, &r)), "bad_request", "{name} without {member}");
                r[member] = other[member].clone();
                assert_eq!(answer(shape("key.root", ACCOUNT, &r)), "bad_request", "{name} with another's {member}");
            }
        }
    }

    /// §4.9's wire form of a signature, `{"by", "e", "s"}`, at setup and at a rotation, with real
    /// signatures made by E1's code: the records are accepted as carried, and what they carry
    /// verifies. A signature without its signer, or by another account, is refused in each place.
    #[cfg(feature = "seal")]
    #[test]
    fn root_signatures_are_carried_as_by_e_s() {
        use super::super::crypto;
        use super::super::root::{RootRecord, Signer};
        use crate::seal::enc::b64;
        let fx = fixture();
        let key = |n: u8| crypto::secret_from_scalar(&[n; 32]).unwrap();
        let (g1, g2) = (key(21), key(22));
        let signed = |epoch: u32, reason: &str, own: &p256::SecretKey, below: Option<&p256::SecretKey>| -> Value {
            let mut r = fx["bases"]["key.root"].clone();
            r["epoch"] = json!(epoch);
            r["reason"] = json!(reason);
            r["recovery"][0]["epoch"] = json!(epoch);
            r["sign_public"] = json!(b64(&crypto::spki(&own.public_key())));
            let spki = |k: &str| unb64(r[k].as_str().unwrap(), "k").unwrap();
            let (x, g) = (spki("exchange_public"), spki("sign_public"));
            let rec = RootRecord {
                account: ACCOUNT,
                epoch,
                kid: r["kid"].as_str().unwrap(),
                p: r["p"].as_str().unwrap(),
                exchange_spki: &x,
                sign_spki: &g,
                reason,
                at: r["at"].as_str().unwrap(),
            };
            let carried = |signer: Signer, by: &p256::SecretKey| {
                let sig = rec.sign(signer, &crypto::pkcs8(by)).unwrap();
                assert!(rec.sig_verifies(signer, &b64(&crypto::spki(&by.public_key())), &sig).unwrap());
                json!({"by": ACCOUNT, "e": signer.epoch(epoch).unwrap(), "s": sig})
            };
            let own = carried(Signer::SelfKey, own);
            let chain = below.map(|k| carried(Signer::Previous, k));
            r["self"] = own;
            if let Some(chain) = chain {
                r["chain"] = chain;
                r["prev"] = json!("A".repeat(80));
            }
            r
        };
        let setup = signed(1, "setup", &g1, None);
        let rotation = signed(2, "signout", &g2, Some(&g1));
        for (name, record) in [("setup", &setup), ("rotation", &rotation)] {
            assert_eq!(answer(shape("key.root", ACCOUNT, record)), "ok", "{name}");
            assert_eq!(answer(shape("key.root", "another-account", record)), "bad_request", "{name} in another scope");
        }
        for (name, record, at) in
            [("setup self", &setup, "self"), ("self", &rotation, "self"), ("chain", &rotation, "chain")]
        {
            let changed = |f: &dyn Fn(&mut Map<String, Value>)| {
                let mut r = record.clone();
                f(r[at].as_object_mut().unwrap());
                answer(shape("key.root", ACCOUNT, &r))
            };
            assert_eq!(changed(&|s| drop(s.remove("by"))), "bad_request", "{name} without its signer");
            assert_eq!(
                changed(&|s| drop(s.insert("by".into(), json!("another-account")))),
                "bad_request",
                "{name} by another"
            );
            assert_eq!(changed(&|s| drop(s.insert("by".into(), Value::Null))), "bad_request", "{name} by null");
            assert_eq!(
                changed(&|s| drop(s.insert("alg".into(), json!("p256")))),
                "bad_request",
                "{name} with an extra member"
            );
        }
    }

    /// The same for E1's `device` and `recovery` MACs: the parsed record's bytes make the vectors.
    #[cfg(feature = "seal")]
    #[test]
    fn device_and_recovery_records_keep_e1s_macs() {
        let load = |text: &str| -> (Value, Value) {
            let v: Value = serde_json::from_str(text).unwrap();
            let args: Value = serde_json::from_str(v["args"][0].as_str().unwrap()).unwrap();
            (v, args)
        };
        let kmac = |args: &Value| crate::seal::enc::unb64_arr::<32>(args["kmac"].as_str().unwrap(), "kmac").unwrap();
        let (v, args) = load(include_str!("../../../../fixtures/crypto/device_mac.json"));
        let payload = json!({"device_id": args["device_id"], "epoch": 1, "seal_alg": "p256",
            "seal_public": args["seal_spki"], "mac": "A".repeat(43)});
        let Some(Record::Device(d)) = parse("key.device", args["account"].as_str().unwrap(), &payload).unwrap() else {
            panic!("a device")
        };
        let spki = unb64(&d.seal_public, "s").unwrap();
        let st = super::super::device::SealKeyStatement { device_id: &d.device_id, seal_spki: &spki };
        assert_eq!(st.mac(&kmac(&args), args["account"].as_str().unwrap()).unwrap(), v["expect"].as_str().unwrap());

        let (v, args) = load(include_str!("../../../../fixtures/crypto/recovery_mac.json"));
        // the vector's `private` is a short stand-in no record may carry: the MAC is over the vector's
        let payload = json!({"rid": args["rid"], "kind": "code", "alg": "p256", "public": args["public_spki"],
            "private": fixture()["bases"]["key.recovery"]["private"], "epoch": 1, "mac": "A".repeat(43)});
        let Some(Record::Recovery(r)) = parse("key.recovery", args["account"].as_str().unwrap(), &payload).unwrap()
        else {
            panic!("a recovery")
        };
        let spki = unb64(&r.public, "r").unwrap();
        let private = args["private"].as_str().unwrap();
        let rec = super::super::recovery::RecoveryRecord {
            rid: &r.rid,
            kind: super::super::recovery::Kind::Code,
            public_spki: &spki,
            private,
            threshold: None,
            holders: &[],
        };
        assert_eq!(rec.mac(&kmac(&args), args["account"].as_str().unwrap()).unwrap(), v["expect"].as_str().unwrap());
    }

    #[test]
    fn authors_are_devices_of_the_account_in_its_own_scope() {
        let code = |r: Result<(), Refusal>| r.map_err(|e| (e.class, e.code));
        assert_eq!(code(author("key.root", "account:acc", "acc", &["dev"])), Ok(()));
        assert_eq!(code(author("key.root", "account:acc", "acc", &["server"])), Err((Class::Author, "forbidden")));
        assert_eq!(
            code(author("key.wrap", "account:acc", "acc", &["dev", "token:t1"])),
            Err((Class::Author, "forbidden"))
        );
        assert_eq!(code(author("key.device", "account:other", "acc", &["dev"])), Err((Class::Author, "forbidden")));
        assert_eq!(code(author("message.send", "space:s", "acc", &["server"])), Ok(()), "not a key record");
    }

    #[test]
    fn epochs_go_first_wins_and_records_name_applied_roots() {
        let fx = fixture();
        let mut book = book(&fx);
        let root = &fx["bases"]["key.root"];
        let device = "dev_alpha";
        let refused = |r: Result<(), Refusal>| r.err().map(|e| (e.class, e.code));
        // the same epoch again: a race the first root won
        assert_eq!(refused(against("key.root", root, live(device), &book)), Some((Class::Conflict, "conflict")));
        // a chain signature's length is its signer's, the root below: judged against state
        let mut short = root.clone();
        short["epoch"] = json!(2);
        short["reason"] = json!("signout");
        short["prev"] = json!("A".repeat(80));
        short["chain"] = json!({"by": ACCOUNT, "e": 1, "s": "A".repeat(80)});
        short["self"]["e"] = json!(2);
        short["recovery"] = json!([]);
        signed(&mut short, &fx, &json!(["chain"]));
        assert_eq!(answer(shape("key.root", ACCOUNT, &short)), "ok");
        assert_eq!(refused(against("key.root", &short, live(device), &book)), Some((Class::Reference, "bad_request")));
        // a recovery record under an epoch with no applied root
        let mut rec = fx["bases"]["key.recovery"].clone();
        rec["epoch"] = json!(2);
        assert_eq!(refused(against("key.recovery", &rec, live(device), &book)), Some((Class::Stale, "stale_key")));
        rec["epoch"] = json!(1);
        assert_eq!(refused(against("key.recovery", &rec, live(device), &book)), None);
        book.apply(ACCOUNT, "key.recovery", &rec);
        assert_eq!(refused(against("key.recovery", &rec, live(device), &book)), Some((Class::Conflict, "conflict")));
        // a wrap to a roster-named device that has no key.device
        let wrap = json!({"kid": root["kid"], "to": "device:dev_alpha", "c": "A".repeat(167)});
        assert_eq!(refused(against("key.wrap", &wrap, live(device), &book)), None);
        let stale = json!({"kid": "Q".repeat(22), "to": "device:dev_alpha", "c": "A".repeat(167)});
        assert_eq!(refused(against("key.wrap", &stale, live(device), &book)), Some((Class::Stale, "stale_key")));
        let token = json!({"kid": root["kid"], "to": "token:t1", "c": "A".repeat(80)});
        assert_eq!(refused(against("key.wrap", &token, live(device), &book)), Some((Class::Reference, "forbidden")));
    }
}
