//! The stage 1 key records on the server (ENCRYPTION.md §4.8: `key.root`, `key.wrap`,
//! `key.device`, `key.recovery`; E2a).
//!
//! **Server checks use plain fields only** (§4.8, "Server checks use plain fields only"): every
//! check is core's [`chorus_core::keys::records`] — the access reference asks the same functions —
//! against [`Sql`], this module's view of what the server has applied and registered. MACs,
//! signatures and anything that needs a private key are the devices' (§4.11), but for a root's `self`
//! and `chain`, public statements checked with public keys (§4.8, §8.2, D-508). Each refusal becomes a
//! `access::write::WriteDenial` from a declared site (`refusal_sites!`): shape `KeyShape` (G0),
//! author `KeyAuthor` (G1), references, `stale_key` and `conflict` `KeyReference`, `KeyStale`,
//! `KeyConflict` (G5). All stand in a restore replay too.
//!
//! The projection ([`project`]) is the only writer of `key_root`, `key_roster`, `key_wrap`, `key_device` and
//! `key_recovery`, and with [`crate::accounts`] of `account.sealed_at`/`needs`. It tolerates a stored
//! record the checks would refuse: such a row is skipped, never an error, so a rebuild never fails on
//! one. Before E2a the server stored `key.*` as unknown kinds, unchecked; however well shaped, none of
//! those ever counts ([`ADMITTED_AFTER`]).

use std::cell::RefCell;

use anyhow::Context as _;
use chorus_core::keys::records::{self, DeviceView, KeyState, Record, RecoveryView};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};

use crate::access::write::WriteDenial;

/// The account's applied and registered key state, read from the projection tables and `device`. A
/// read that fails answers "nothing there" and is remembered: [`against`] then fails the push, which the
/// device retries, rather than judge a record on an answer nobody gave.
struct Sql<'a> {
    conn: &'a Connection,
    failed: RefCell<Option<rusqlite::Error>>,
}

impl Sql<'_> {
    fn new(conn: &Connection) -> Sql<'_> {
        Sql { conn, failed: RefCell::new(None) }
    }

    /// The first read that failed since the last call: nothing may be decided on its answer.
    fn answered(&self) -> rusqlite::Result<()> {
        self.failed.take().map_or(Ok(()), Err)
    }

    fn one<T>(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
        row: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Option<T> {
        let read = self.conn.prepare_cached(sql).and_then(|mut st| st.query_row(params, row).optional());
        read.unwrap_or_else(|e| {
            self.failed.borrow_mut().get_or_insert(e);
            None
        })
    }
}

impl KeyState for Sql<'_> {
    fn latest_epoch(&self, account: &str) -> u32 {
        self.one("SELECT coalesce(max(epoch), 0) FROM key_root WHERE account_id = ?1", [account], |r| r.get(0))
            .unwrap_or(u32::MAX)
    }
    fn root_sign_alg(&self, account: &str, epoch: u32) -> Option<String> {
        self.one("SELECT sign_alg FROM key_root WHERE account_id = ?1 AND epoch = ?2", params![account, epoch], |r| {
            r.get(0)
        })
    }
    fn root_sign_public(&self, account: &str, epoch: u32) -> Option<String> {
        self.one(
            "SELECT sign_public FROM key_root WHERE account_id = ?1 AND epoch = ?2",
            params![account, epoch],
            |r| r.get(0),
        )
    }
    fn root_kid(&self, account: &str, kid: &str) -> bool {
        self.one("SELECT 1 FROM key_root WHERE account_id = ?1 AND kid = ?2", params![account, kid], |_| Ok(()))
            .is_some()
    }
    fn in_roster(&self, account: &str, name: &str) -> bool {
        self.one(
            "SELECT 1 FROM key_roster WHERE account_id = ?1 AND to_name = ?2 LIMIT 1",
            params![account, name],
            |_| Ok(()),
        )
        .is_some()
    }
    fn device(&self, device_id: &str) -> Option<DeviceView> {
        self.one(
            "SELECT account_id, revoked_at IS NULL, seal_alg, seal_key FROM device WHERE id = ?1",
            [device_id],
            |r| {
                let seal = r.get::<_, Option<String>>(2)?.zip(r.get::<_, Option<String>>(3)?);
                Ok(DeviceView { account: r.get(0)?, active: r.get(1)?, seal })
            },
        )
    }
    fn key_device(&self, account: &str, device_id: &str) -> bool {
        self.one(
            "SELECT 1 FROM key_device WHERE account_id = ?1 AND device_id = ?2",
            params![account, device_id],
            |_| Ok(()),
        )
        .is_some()
    }
    fn recovery(&self, account: &str, rid: &str) -> Option<RecoveryView> {
        self.one(
            "SELECT alg, public_key FROM key_recovery WHERE account_id = ?1 AND rid = ?2",
            params![account, rid],
            |r| Ok(RecoveryView { alg: r.get(0)?, public: r.get(1)? }),
        )
    }
    fn revoked_since_reset(&self, account: &str, name: &str) -> bool {
        // the roots from the newest reset up (from 1 when there is none), each `revoked` a JSON array
        self.one(
            "SELECT 1 FROM key_root r, json_each(r.revoked) j
             WHERE r.account_id = ?1 AND j.value = ?2
               AND r.epoch >= (SELECT coalesce(max(epoch), 1) FROM key_root WHERE account_id = ?1 AND reason = 'reset')
             LIMIT 1",
            params![account, name],
            |_| Ok(()),
        )
        .is_some()
    }
    fn holds(&self, account: &str, device: &str, epoch: u32) -> bool {
        self.one(
            "SELECT 1 FROM key_roster WHERE account_id = ?1 AND to_name = 'device:' || ?2 AND epoch = ?3
             UNION ALL
             SELECT 1 FROM key_device WHERE account_id = ?1 AND device_id = ?2 AND epoch = ?3
             LIMIT 1",
            params![account, device, epoch],
            |_| Ok(()),
        )
        .is_some()
    }
}

/// G0: the record alone (D-504's algorithm fields first), parsed once for [`against`]. `None` for any
/// other kind.
pub fn shape(o: &Op) -> Result<Option<Record>, WriteDenial> {
    records::parse_checked(&o.kind, o.scope.strip_prefix("account:").unwrap_or(""), &o.payload)
        .map_err(WriteDenial::key_record)
}

/// G1: a device session of the owning account, in its own scope (§4.8). `devices` are the session's
/// device and, in a restore replay, the op's original device.
pub fn author(o: &Op, account: &str, devices: &[&str]) -> Option<WriteDenial> {
    records::author(&o.kind, &o.scope, account, devices).err().map(WriteDenial::key_record)
}

/// G5: the record against what the server applied and registered (`records::Push` says what a restore
/// replay asks). An error is the database's, never an answer about the record.
pub fn against(conn: &Connection, record: &Record, push: records::Push<'_>) -> anyhow::Result<Option<WriteDenial>> {
    let state = Sql::new(conn);
    let judged = records::record_against(record, push, &state);
    state.answered()?;
    Ok(judged.err().map(WriteDenial::key_record))
}

/// `server_meta`: the last `op.seq` of the log when migration 0040 ran. Key records after it passed
/// this module's checks to be stored; a `key.*` op up to it was stored as an unknown kind, unchecked.
/// It belongs to the log, so it goes where the log goes: a swap and a backup copy `server_meta`, and the
/// SQLite export carries it over ([`carry_admission`]).
pub const ADMITTED_AFTER: &str = "key_records_after_seq";

/// Whether a stored key record was admitted by the checks of its time ([`ADMITTED_AFTER`]). A record
/// is judged once, when it is stored, and never again against today's devices: this is the memory of
/// that judgement a rebuild needs. A database without the line admits nothing.
pub(crate) fn admitted(conn: &Connection, o: &Op) -> anyhow::Result<bool> {
    let after: Option<i64> = conn
        .prepare_cached("SELECT CAST(value AS INTEGER) FROM server_meta WHERE key = ?1")?
        .query_row([ADMITTED_AFTER], |r| r.get(0))
        .optional()?;
    Ok(after.is_some_and(|after| o.seq.is_some_and(|seq| seq > after)))
}

/// The ids of `account`'s live key records this server admitted ([`ADMITTED_AFTER`]), in seq order:
/// what the export bundle states (`manifest.json` `keys_admitted`), so that `import-account`, which
/// gives every op a new seq, keeps this server's judgement (DATA_MODEL §4.1b). None without the
/// line. A purged record is not listed: it is a tombstone, which travels and imports as every
/// purged op does, never checked and never applied (E2a r4).
pub fn admitted_records(conn: &Connection, account: &str) -> anyhow::Result<Vec<String>> {
    let Some(after) = crate::db::meta(conn, ADMITTED_AFTER)? else { return Ok(Vec::new()) };
    let after: i64 = after.parse().context("server_meta key_records_after_seq")?;
    let mut st = conn.prepare(&format!(
        "SELECT id, kind FROM op WHERE {} AND seq > ?2 AND kind LIKE 'key.%' AND NOT {} ORDER BY seq",
        crate::access::export::AUTHORED_OPS,
        crate::data_locations::is_purged_sql("op")
    ))?;
    let rows = st.query_map(params![account, after], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind) = row?;
        if records::is_key_record(&kind) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Give `target`, a copy of some of `source`'s log with its seqs, the same admission line.
pub fn carry_admission(source: &Connection, target: &Connection) -> anyhow::Result<()> {
    if let Some(after) = crate::db::meta(source, ADMITTED_AFTER)? {
        crate::db::set_meta(target, ADMITTED_AFTER, &after)?;
    }
    Ok(())
}

/// Project one accepted key record (`project::special`), inside the op's transaction. A record that
/// does not parse, or whose root is not applied, is skipped: a row stored before E2a checked
/// nothing, and a rebuild must replay it without failing (§4.8, "Arms must tolerate").
///
/// - `key.root`: applied only at epoch = latest + 1 (read from the table, first wins); its
///   `recovery` entries become `key_recovery` rows; the account is sealed (`sealed_at` first wins,
///   `needs` gains `seal1`, never loses it). What a root does to the account's Links is not a
///   projection ([`applied`]).
/// - `key.wrap`: a `key_wrap` row of an applied root (first wins).
/// - `key.device`: the device's `key_device` row (a later epoch replaces it); an `approval` is also
///   that device's `key_wrap` of the root of `epoch`, with its `proof` (§4.8).
/// - `key.recovery`: a `key_recovery` row of an applied root (records never overwrite each other).
pub fn project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(()) };
    if !admitted(conn, o)? {
        return Ok(());
    }
    let Ok(Some(record)) = records::parse(&o.kind, account, &o.payload) else { return Ok(()) };
    let state = Sql::new(conn);
    match record {
        Record::Root(r) => {
            let latest = state.latest_epoch(account);
            state.answered()?;
            if u64::from(r.epoch) != u64::from(latest) + 1 {
                return Ok(());
            }
            let kid_prev: Option<String> = if r.chain.is_some() {
                conn.prepare_cached("SELECT kid FROM key_root WHERE account_id = ?1 AND epoch = ?2")?
                    .query_row(params![account, r.epoch - 1], |row| row.get(0))
                    .optional()?
            } else {
                None
            };
            let revoked = serde_json::to_string(&r.revoked.iter().map(|(n, _)| n).collect::<Vec<_>>())?;
            conn.prepare_cached(
                "INSERT INTO key_root (account_id, epoch, scope, op_id, kid, p, reason, at, kid_prev, exchange_alg,
                   exchange_public, sign_alg, sign_public, revoked)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                account,
                r.epoch,
                o.scope,
                o.id,
                r.kid,
                r.p,
                r.reason,
                r.at,
                kid_prev,
                r.exchange_alg.name(),
                r.exchange_public,
                r.sign_alg.name(),
                r.sign_public,
                revoked
            ])?;
            let mut named = conn
                .prepare_cached("INSERT INTO key_roster (account_id, to_name, epoch, kid) VALUES (?1, ?2, ?3, ?4)")?;
            for (to, kid) in &r.roster {
                named.execute(params![account, to, r.epoch, kid])?;
            }
            for e in &r.recovery {
                insert_recovery(conn, account, e, &o.id)?;
            }
            crate::accounts::mark_sealed(conn, account, o)?;
        }
        Record::Wrap(w) => {
            let applied = state.root_kid(account, &w.kid);
            state.answered()?;
            if applied {
                conn.prepare_cached(
                    "INSERT INTO key_wrap (account_id, kid, to_name, c, proof, op_id) VALUES (?1, ?2, ?3, ?4, NULL, ?5)
                     ON CONFLICT DO NOTHING",
                )?
                .execute(params![account, w.kid, w.to, w.c, o.id])?;
            }
        }
        Record::Device(d) => {
            let Some(kid) = conn
                .prepare_cached("SELECT kid FROM key_root WHERE account_id = ?1 AND epoch = ?2")?
                .query_row(params![account, d.epoch], |row| row.get::<_, String>(0))
                .optional()?
            else {
                return Ok(());
            };
            conn.prepare_cached(
                "INSERT INTO key_device (account_id, device_id, epoch, seal_alg, seal_public, link, mac, op_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(account_id, device_id) DO UPDATE SET epoch = excluded.epoch, seal_alg = excluded.seal_alg,
                   seal_public = excluded.seal_public, link = excluded.link, mac = excluded.mac, op_id = excluded.op_id
                 WHERE excluded.epoch >= key_device.epoch",
            )?
            .execute(params![
                account,
                d.device_id,
                d.epoch,
                d.seal_alg.name(),
                d.seal_public,
                d.link,
                d.mac,
                o.id
            ])?;
            if let Some((c, proof)) = &d.approval {
                conn.prepare_cached(
                    "INSERT INTO key_wrap (account_id, kid, to_name, c, proof, op_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT DO NOTHING",
                )?
                .execute(params![account, kid, format!("device:{}", d.device_id), c, proof, o.id])?;
            }
        }
        Record::Recovery(r) => {
            let applied = state.root_sign_alg(account, r.epoch).is_some();
            state.answered()?;
            if applied {
                insert_recovery(conn, account, &r, &o.id)?;
            }
        }
    }
    Ok(())
}

/// A key record was just accepted and projected (`ingest::store_and_project`, the same savepoint):
/// an applied root expires the account's pending Links, whose wrap is of a root it replaces (§5.2 step
/// 6). Links are operational state, not a projection: a rebuild (in place, swapped, a purge's, an
/// export's) replays old roots and must leave a Link made after them alone, so this never runs there.
pub fn applied(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    if o.kind != "key.root" {
        return Ok(());
    }
    conn.prepare_cached(
        "UPDATE device_link SET state = 'expired' WHERE state = 'pending'
           AND account_id = (SELECT account_id FROM key_root WHERE op_id = ?1 AND account_id = ?2)",
    )?
    .execute(params![o.id, o.scope.strip_prefix("account:").unwrap_or_default()])?;
    Ok(())
}

/// On a restored copy, before it is served (`backup`): no Link of the snapshot is offered again. Since
/// the snapshot one may have been redeemed, or expired by a root, and the server can't tell; whoever
/// kept its whole URL could otherwise enroll a device and open a root that was rotated away from it.
/// They read `expired`, so the person makes a new one. An ordinary rebuild knows its Links are current
/// and leaves them alone.
pub fn expire_restored_links(conn: &Connection) -> anyhow::Result<()> {
    conn.execute("UPDATE device_link SET state = 'expired' WHERE state = 'pending'", [])?;
    Ok(())
}

fn insert_recovery(conn: &Connection, account: &str, r: &records::Recovery, op_id: &str) -> anyhow::Result<()> {
    conn.prepare_cached(
        "INSERT INTO key_recovery (account_id, rid, kind, alg, public_key, epoch, mac, op_id)
         VALUES (?1, ?2, 'code', ?3, ?4, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
    )?
    .execute(params![account, r.rid, r.alg.name(), r.public, r.epoch, r.mac, op_id])?;
    Ok(())
}

// ─── devices' seal keys and Links (§4.1, §5.2) ───────────────────────────────

/// Why a seal-key registration or a Link was refused: the wire code (all `400` but `conflict`,
/// `409`) and the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub code: &'static str,
    pub message: String,
}

impl Refused {
    fn bad(message: impl Into<String>) -> Self {
        Refused { code: "bad_request", message: message.into() }
    }
}

/// `PUT /devices/seal-key {seal_key, seal_alg, seal_sig, approve?}` (§4.1) for `device`, whose
/// enrolment key is `public_key` (as `POST /auth/redeem` stored it). In §4.9's order ("Algorithm
/// checks", steps 1 to 3; an HTTP call has no gate): `seal_alg` missing, `null` or not a string
/// `bad_request`, another string `unsupported_alg`, `seal_key` not a key of it `bad_point`; then
/// `seal_sig` by the enrolment key (core `keys::device::SealSig::verifies`, which accepts either
/// `s`), else `bad_request`; then the registration: a device with no seal key stores the three
/// together; the same `seal_key` and `seal_alg` again may add or replace `approve` (absent keeps
/// it, `null` clears it); a different key on a device that has one is `conflict` (§4.1: a lost key
/// means signing the device out and linking it again).
pub fn register_seal(
    conn: &Connection,
    device: &str,
    public_key: &str,
    body: &serde_json::Value,
) -> anyhow::Result<Result<(), Refused>> {
    use chorus_core::keys::alg::{Alg, Slot};
    let checked = (|| -> Result<_, Refused> {
        let o = body.as_object().ok_or_else(|| Refused::bad("the body must be a JSON object"))?;
        let alg = Alg::parse(Slot::Seal, o.get("seal_alg")).map_err(|e| match e {
            chorus_core::seal::Error::UnsupportedAlg => Refused {
                code: "unsupported_alg",
                message: "seal_alg names an algorithm this server does not accept".into(),
            },
            other => Refused::bad(other.to_string()),
        })?;
        let seal_key = o
            .get("seal_key")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Refused::bad("seal_key must be a string"))?;
        alg.parse_key_text(seal_key)
            .map_err(|_| Refused { code: "bad_point", message: "seal_key is not a key of its algorithm".into() })?;
        if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "seal_key" | "seal_alg" | "seal_sig" | "approve")) {
            return Err(Refused::bad(format!("unknown field {k}")));
        }
        let seal_sig = o
            .get("seal_sig")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| Refused::bad("seal_sig must be a string"))?;
        let approve = match o.get("approve") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(t))
                if t.len() == 43 && chorus_core::seal::enc::unb64(t, "approve").is_ok() =>
            {
                Some(Some(t.clone()))
            }
            Some(_) => return Err(Refused::bad("approve must be a 43-character tag or null")),
        };
        let spki = chorus_core::seal::enc::unb64(seal_key, "seal_key")
            .map_err(|_| Refused::bad("seal_key is not base64url"))?;
        let enrolment = crate::auth::decode_b64(public_key)
            .map(|der| chorus_core::seal::enc::b64(&der))
            .ok_or_else(|| Refused::bad("this device's enrolment key can't be read"))?;
        let sig = chorus_core::keys::device::SealSig { device_id: device, seal_spki: &spki };
        if !sig.verifies(&enrolment, seal_sig).unwrap_or(false) {
            return Err(Refused::bad("seal_sig is not this device's signature over the seal key"));
        }
        Ok((alg, seal_key, seal_sig, approve))
    })();
    let (alg, seal_key, seal_sig, approve) = match checked {
        Ok(checked) => checked,
        Err(refused) => return Ok(Err(refused)),
    };
    let stored: Option<(Option<String>, Option<String>)> = conn
        .prepare_cached("SELECT seal_key, seal_alg FROM device WHERE id = ?1")
        .and_then(|mut st| st.query_row([device], |r| Ok((r.get(0)?, r.get(1)?))).optional())?;
    match stored {
        None => return Ok(Err(Refused { code: "forbidden", message: "unknown device".into() })),
        Some((Some(k), Some(a))) if k != seal_key || a != alg.name() => {
            return Ok(Err(Refused {
                code: "conflict",
                message: "this device already registered another seal key: sign it out and link it again".into(),
            }));
        }
        _ => {}
    }
    let r = match approve {
        None => conn.execute(
            "UPDATE device SET seal_key = ?2, seal_alg = ?3, seal_sig = ?4 WHERE id = ?1",
            params![device, seal_key, alg.name(), seal_sig],
        ),
        Some(tag) => conn.execute(
            "UPDATE device SET seal_key = ?2, seal_alg = ?3, seal_sig = ?4, approve = ?5 WHERE id = ?1",
            params![device, seal_key, alg.name(), seal_sig, tag],
        ),
    };
    // a database failure keeps its source, so `app::failure` can tell a busy database (D-519)
    r?;
    Ok(Ok(()))
}

/// The optional body of `POST /devices/invite` (§5.2 step 1): `link` = the root wrapped under the
/// Link secret (a symmetric wrap, 80 characters), `link_kid` = its root's kid (22). Both or none.
pub fn parse_link(body: &[u8]) -> Result<Option<(String, String)>, Refused> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let v: serde_json::Value = serde_json::from_slice(body).map_err(|_| Refused::bad("the body must be JSON"))?;
    let o = v.as_object().ok_or_else(|| Refused::bad("the body must be a JSON object"))?;
    if let Some(k) = o.keys().find(|k| !matches!(k.as_str(), "link" | "link_kid")) {
        return Err(Refused::bad(format!("unknown field {k}")));
    }
    let text = |k: &str, len: usize| -> Result<Option<String>, Refused> {
        match o.get(k) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(t))
                if t.len() == len && chorus_core::seal::enc::unb64(t, "link").is_ok() =>
            {
                Ok(Some(t.clone()))
            }
            Some(_) => Err(Refused::bad(format!("{k} must be {len} characters of base64url"))),
        }
    };
    match (text("link", 80)?, text("link_kid", 22)?) {
        (None, None) => Ok(None),
        (Some(link), Some(kid)) => Ok(Some((link, kid))),
        _ => Err(Refused::bad("link and link_kid come together")),
    }
}

/// `POST /devices/invite` (§5.2 steps 1 and 2): a device invite of `account` made by `device` (one use,
/// `ttl_ms`), and its Link `(link, link_kid)` kept `pending`, both or neither. The Link must be of the
/// account's current root, asked in the same transaction: an applied root expires the Links before it
/// ([`applied`]), and one that arrives after it would hand a new device the root just rotated away.
/// `stale_key`: the device takes the newer root and makes a new Link. Returns the invite's code.
pub fn device_invite(
    conn: &mut Connection,
    account: &str,
    device: &str,
    link: Option<&(String, String)>,
    ttl_ms: i64,
    now: i64,
) -> anyhow::Result<Result<String, Refused>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if let Some((_, kid)) = link {
        let current: Option<String> = tx
            .prepare_cached("SELECT kid FROM key_root WHERE account_id = ?1 ORDER BY epoch DESC LIMIT 1")?
            .query_row([account], |r| r.get(0))
            .optional()?;
        if current.as_ref() != Some(kid) {
            return Ok(Err(Refused {
                code: "stale_key",
                message: "link_kid is not the account's current root: make a new link".into(),
            }));
        }
    }
    let code = crate::auth::create_invite(&tx, crate::auth::InviteKind::Device, Some(account), device, ttl_ms, 1, now)?;
    if let Some((link, kid)) = link {
        tx.execute(
            "INSERT INTO device_link (code_hash, account_id, link, link_kid, state, created_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
            params![crate::auth::hash(&code), account, link, kid, now],
        )?;
    }
    tx.commit()?;
    Ok(Ok(code))
}

/// In the redeem transaction of a device invite (§5.2 steps 4 and 6): a `pending` Link is echoed and
/// becomes `redeemed` by `device`; an `expired` one (a root was applied first) echoes nothing.
pub fn redeem_link(conn: &Connection, code_hash: &str, device: &str) -> anyhow::Result<Option<(String, String)>> {
    let link: Option<(String, String)> = conn
        .prepare_cached("SELECT link, link_kid FROM device_link WHERE code_hash = ?1 AND state = 'pending'")?
        .query_row([code_hash], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if link.is_some() {
        conn.execute(
            "UPDATE device_link SET state = 'redeemed', device_id = ?2 WHERE code_hash = ?1 AND state = 'pending'",
            params![code_hash, device],
        )?;
    }
    Ok(link)
}

/// The asking account's Links (§5.2 step 6, API.md §2.1): each invite's id (its code hash), state,
/// the device that redeemed it, the root it wraps, when it was made and when its invite expires.
/// A `pending` Link whose invite's day has passed reads `expired`.
pub fn links(conn: &Connection, account: &str, now: i64) -> anyhow::Result<Vec<serde_json::Value>> {
    let mut st = conn.prepare(
        "SELECT l.code_hash, l.state, l.device_id, l.link_kid, l.created_at, i.expires_at
         FROM device_link l LEFT JOIN invite i ON i.code_hash = l.code_hash
         WHERE l.account_id = ?1 ORDER BY l.created_at, l.code_hash",
    )?;
    let rows = st.query_map([account], |r| {
        let state: String = r.get(1)?;
        let expires_at: Option<i64> = r.get(5)?;
        let state =
            if state == "pending" && expires_at.is_none_or(|e| e < now) { "expired".to_string() } else { state };
        Ok(serde_json::json!({
            "id": r.get::<_, String>(0)?,
            "state": state,
            "device_id": r.get::<_, Option<String>>(2)?,
            "link_kid": r.get::<_, String>(3)?,
            "created_at": r.get::<_, i64>(4)?,
            "expires_at": expires_at,
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_core::keys::crypto;
    use chorus_core::seal::enc::{b64, unb64};
    use serde_json::{Value, json};

    const NOW: i64 = 1_790_000_000_000;
    const ACCOUNT: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000a";

    /// E1's reference vector (`fixtures/crypto/seal_sig.json`): the device key, its seal key and a
    /// stored signature, as both platforms send it (`r ‖ s`; Android converts its Keystore's DER).
    fn vector() -> (String, String, String, String) {
        let v: Value = serde_json::from_str(include_str!("../../../fixtures/crypto/seal_sig.json")).unwrap();
        let args: Value = serde_json::from_str(v["args"][0].as_str().unwrap()).unwrap();
        let d = crypto::secret_from_pkcs8(&unb64(args["device_pkcs8"].as_str().unwrap(), "k").unwrap()).unwrap();
        let device_spki = b64(&crypto::spki(&d.public_key()));
        (
            args["device_id"].as_str().unwrap().to_string(),
            device_spki,
            args["seal_spki"].as_str().unwrap().to_string(),
            v["expect"]["sig"].as_str().unwrap().to_string(),
        )
    }

    fn db(device: &str, public_key: &str) -> Connection {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        c.execute("INSERT INTO account (id, kind, created_at) VALUES (?1, 'system', 0)", [ACCOUNT]).unwrap();
        c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES (?1, ?2, 's', 'n', 'web', ?3, 0)",
            params![device, ACCOUNT, public_key],
        )
        .unwrap();
        c
    }

    /// An applied root of the account, as the projection leaves it.
    fn root(c: &Connection, epoch: u32, kid: &str) {
        c.execute(
            "INSERT INTO key_root (account_id, epoch, scope, op_id, kid, p, reason, at, exchange_alg, exchange_public,
               sign_alg, sign_public, revoked)
             VALUES (?1, ?2, 'account:' || ?1, 'op' || ?2, ?3, 'p', 'setup', 'at', 'p256', 'x', 'p256', 'g', '[]')",
            params![ACCOUNT, epoch, kid],
        )
        .unwrap();
    }

    fn code(r: anyhow::Result<Result<(), Refused>>) -> &'static str {
        r.expect("no database failure").err().map_or("ok", |e| e.code)
    }

    fn stored(c: &Connection, device: &str) -> (Option<String>, Option<String>, Option<String>) {
        c.query_row("SELECT seal_key, seal_alg, approve FROM device WHERE id = ?1", [device], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap()
    }

    /// §4.1 and §4.9 "Algorithm checks" (no gate over HTTP): steps 1 to 3, then the signature,
    /// then the registration. Either `s` is accepted (the low-s and the high-s form of one
    /// signature), and the DER form a Keystore returns is converted to `r ‖ s` by the client: the
    /// server takes only that.
    #[test]
    fn a_seal_key_registers_in_the_algorithm_checks_order() {
        let (device, device_spki, seal, sig) = vector();
        let c = db(&device, &device_spki);
        let body = |alg: Value, key: &str, sig: &str| json!({"seal_key": key, "seal_alg": alg, "seal_sig": sig});
        // step 1: malformed
        let mut missing = body(json!("p256"), &seal, &sig);
        missing.as_object_mut().unwrap().remove("seal_alg");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &missing)), "bad_request");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &body(Value::Null, &seal, &sig))), "bad_request");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &body(json!(256), &seal, &sig))), "bad_request");
        // step 2: unknown, even over a key that is not one
        for unknown in ["p384", "P256", "", "p256-mlkem768"] {
            assert_eq!(
                code(register_seal(&c, &device, &device_spki, &body(json!(unknown), "AAAA", &sig))),
                "unsupported_alg"
            );
        }
        // step 3: not a key of p256 (a point off the curve keeps the canonical framing)
        let mut off = unb64(&seal, "s").unwrap();
        let last = off.len() - 1;
        off[last] ^= 1;
        assert_eq!(code(register_seal(&c, &device, &device_spki, &body(json!("p256"), &b64(&off), &sig))), "bad_point");
        // the signature: the DER form as such, and another device's text, are refused
        let raw = unb64(&sig, "sig").unwrap();
        let der = p256::ecdsa::Signature::from_slice(&raw).unwrap().to_der();
        assert_eq!(
            code(register_seal(&c, &device, &device_spki, &body(json!("p256"), &seal, &b64(der.as_bytes())))),
            "bad_request"
        );
        assert_eq!(
            code(register_seal(&c, "dev_other", &device_spki, &body(json!("p256"), &seal, &sig))),
            "bad_request"
        );
        assert_eq!(stored(&c, &device), (None, None, None), "nothing refused was stored");
        // accepted: the DER converted back to r ‖ s (Android), and the other `s` of the same signature
        let from_der = p256::ecdsa::Signature::from_der(der.as_bytes()).unwrap().to_bytes();
        assert_eq!(b64(&from_der), sig, "the client's conversion gives the raw vector");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &body(json!("p256"), &seal, &b64(&from_der)))), "ok");
        let high_s = crypto::negate_s(&raw).unwrap();
        assert_eq!(code(register_seal(&c, &device, &device_spki, &body(json!("p256"), &seal, &b64(&high_s)))), "ok");
        assert_eq!(stored(&c, &device), (Some(seal.clone()), Some("p256".into()), None));
    }

    /// The shared registration cases (`fixtures/keys/alg.json`, §11.2), each on a device of its own.
    #[test]
    fn the_alg_fixture_answers_at_registration() {
        let fx: Value = serde_json::from_str(include_str!("../../../fixtures/keys/alg.json")).unwrap();
        let reg = &fx["registration"];
        let (device, key) = (reg["device_id"].as_str().unwrap(), reg["enrolment_key"].as_str().unwrap());
        let cases = reg["cases"].as_array().unwrap();
        assert!(cases.len() >= 19);
        for case in cases {
            let mut body = reg["base"].clone();
            for set in case["set"].as_array().unwrap() {
                let (name, value) = (set["path"][0].as_str().unwrap(), set["value"].clone());
                if value == json!({"$missing": true}) {
                    body.as_object_mut().unwrap().remove(name);
                } else {
                    body[name] = value;
                }
            }
            let c = db(device, key);
            let got = code(register_seal(&c, device, key, &body));
            assert_eq!(got, case["expect"].as_str().unwrap(), "{}", case["description"]);
            assert_eq!(stored(&c, device).0.is_some(), got == "ok", "{}", case["description"]);
        }
    }

    /// The same seal key again may add or replace (or clear) the approval tag; another key on a
    /// device that has one is refused (§4.1: a lost key means signing out and linking again).
    #[test]
    fn the_same_key_again_changes_only_the_tag_and_another_key_is_refused() {
        let (device, device_spki, seal, sig) = vector();
        let c = db(&device, &device_spki);
        let with = |approve: Value| json!({"seal_key": seal, "seal_alg": "p256", "seal_sig": sig, "approve": approve});
        let tag1 = "A".repeat(43);
        let tag2 = "Q".repeat(42) + "A";
        assert_eq!(code(register_seal(&c, &device, &device_spki, &with(json!(tag1)))), "ok");
        assert_eq!(stored(&c, &device).2.as_deref(), Some(tag1.as_str()));
        assert_eq!(code(register_seal(&c, &device, &device_spki, &with(json!(tag2)))), "ok");
        assert_eq!(stored(&c, &device).2.as_deref(), Some(tag2.as_str()), "replaced");
        let mut keep = with(Value::Null);
        keep.as_object_mut().unwrap().remove("approve");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &keep)), "ok");
        assert_eq!(stored(&c, &device).2.as_deref(), Some(tag2.as_str()), "absent keeps it");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &with(Value::Null))), "ok");
        assert_eq!(stored(&c, &device).2, None, "null clears it");
        assert_eq!(code(register_seal(&c, &device, &device_spki, &with(json!("short")))), "bad_request");
        // another (valid, signed) key on the registered device
        let other = crypto::secret_from_scalar(&[7u8; 32]).unwrap();
        let other_spki = crypto::spki(&other.public_key());
        let v: Value = serde_json::from_str(include_str!("../../../fixtures/crypto/seal_sig.json")).unwrap();
        let args: Value = serde_json::from_str(v["args"][0].as_str().unwrap()).unwrap();
        let pkcs8 = unb64(args["device_pkcs8"].as_str().unwrap(), "k").unwrap();
        let other_sig =
            chorus_core::keys::device::SealSig { device_id: &device, seal_spki: &other_spki }.sign(&pkcs8).unwrap();
        let changed = json!({"seal_key": b64(&other_spki), "seal_alg": "p256", "seal_sig": other_sig});
        assert_eq!(code(register_seal(&c, &device, &device_spki, &changed)), "conflict");
        assert_eq!(stored(&c, &device).0.as_deref(), Some(seal.as_str()), "the registered key stays");
    }

    /// §5.2 steps 1, 4 and 6: an invite's Link is `pending`; redeeming it echoes `{link, link_kid}`
    /// and marks it `redeemed` by the new device in the redeem transaction; an `expired` one echoes
    /// nothing (the device enrolls without keys); the account reads every state.
    #[test]
    fn a_link_goes_pending_redeemed_or_expired() {
        let (device, device_spki, _, _) = vector();
        let mut c = db(&device, &device_spki);
        let (link, kid) = ("A".repeat(80), "A".repeat(22));
        assert_eq!(parse_link(b"").unwrap(), None);
        assert_eq!(parse_link(br#"{"link": "x"}"#).unwrap_err().code, "bad_request");
        assert_eq!(parse_link(br#"{"link_kid": "AAAAAAAAAAAAAAAAAAAAAA"}"#).unwrap_err().code, "bad_request");
        let body = json!({"link": link, "link_kid": kid}).to_string();
        assert_eq!(parse_link(body.as_bytes()).unwrap(), Some((link.clone(), kid.clone())));
        root(&c, 1, &kid);
        let pair = (link.clone(), kid.clone());
        let invite =
            |c: &mut Connection| device_invite(c, ACCOUNT, &device, Some(&pair), 86_400_000, NOW).unwrap().unwrap();
        let first = invite(&mut c);
        let second = invite(&mut c);
        let states = |c: &Connection, now: i64| -> Vec<String> {
            links(c, ACCOUNT, now).unwrap().iter().map(|l| l["state"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!(states(&c, NOW), ["pending", "pending"]);
        let new_device =
            crate::auth::DeviceIn { name: "phone".into(), platform: "web".into(), public_key: device_spki.clone() };
        let e = crate::auth::redeem(&mut c, &first, &new_device, None, NOW, 60_000).unwrap();
        assert_eq!((e.link.as_deref(), e.link_kid.as_deref()), (Some(link.as_str()), Some(kid.as_str())));
        let row: (String, Option<String>) = c
            .query_row(
                "SELECT state, device_id FROM device_link WHERE code_hash = ?1",
                [crate::auth::hash(&first)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, ("redeemed".into(), Some(e.device_id.clone())));
        // a root applied before the second was redeemed expired it (keys::project)
        c.execute("UPDATE device_link SET state = 'expired' WHERE code_hash = ?1", [crate::auth::hash(&second)])
            .unwrap();
        let e2 = crate::auth::redeem(&mut c, &second, &new_device, None, NOW, 60_000).unwrap();
        assert_eq!((&e2.link, &e2.link_kid), (&None, &None), "an expired Link is not echoed; the device still enrolls");
        let json = serde_json::to_value(&e2).unwrap();
        assert!(json.get("link").is_none(), "absent, not null: {json}");
        // a pending Link whose invite's day has passed reads expired
        let third = invite(&mut c);
        let state_of = |c: &Connection, now: i64, code: &str| -> String {
            let id = crate::auth::hash(code);
            let all = links(c, ACCOUNT, now).unwrap();
            all.iter().find(|l| l["id"] == json!(id)).unwrap()["state"].as_str().unwrap().to_string()
        };
        assert_eq!(state_of(&c, NOW, &third), "pending");
        assert_eq!(state_of(&c, NOW + 86_400_001, &third), "expired");
        assert_eq!(state_of(&c, NOW, &first), "redeemed");
        let read = links(&c, ACCOUNT, NOW).unwrap();
        let first_row = read.iter().find(|l| l["id"] == json!(crate::auth::hash(&first))).unwrap();
        assert_eq!(first_row["device_id"], json!(e.device_id));
    }

    /// Astra 8 (E2a r2): a Link is of the current root or it is not made, whichever of it and a
    /// rotation comes first, and the invite and its Link are stored together or not at all.
    #[test]
    fn a_link_of_a_retired_root_is_refused_and_an_invite_never_outlives_its_link() {
        let (device, device_spki, _, _) = vector();
        let mut c = db(&device, &device_spki);
        let (old, new) = ("A".repeat(22), format!("{}A", "B".repeat(21)));
        let rows = |c: &Connection| -> (i64, i64) {
            c.query_row("SELECT (SELECT count(*) FROM invite), (SELECT count(*) FROM device_link)", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
        };
        let ask = |c: &mut Connection, kid: Option<&String>| {
            let link = kid.map(|k| ("A".repeat(80), k.clone()));
            device_invite(c, ACCOUNT, &device, link.as_ref(), 86_400_000, NOW)
        };
        assert_eq!(ask(&mut c, Some(&old)).unwrap().unwrap_err().code, "stale_key", "a plain account has no root");
        assert_eq!(rows(&c), (0, 0));
        ask(&mut c, None).unwrap().unwrap();
        assert_eq!(rows(&c), (1, 0), "a plain account's invite has no Link");
        // the Link first, then the rotation: expired by it
        root(&c, 1, &old);
        let before = ask(&mut c, Some(&old)).unwrap().unwrap();
        root(&c, 2, &new);
        let rotation = Op { scope: format!("account:{ACCOUNT}"), ..op("op2") };
        applied(&c, &rotation).unwrap();
        let new_device = crate::auth::DeviceIn { name: "p".into(), platform: "web".into(), public_key: device_spki };
        let e = crate::auth::redeem(&mut c, &before, &new_device, None, NOW, 60_000).unwrap();
        assert_eq!(e.link, None);
        // the rotation first, then a Link delayed across it: never made
        assert_eq!(ask(&mut c, Some(&old)).unwrap().unwrap_err().code, "stale_key");
        assert_eq!(rows(&c), (2, 1));
        ask(&mut c, Some(&new)).unwrap().unwrap();
        assert_eq!(rows(&c), (3, 2));
        // the second insert fails: the first goes with it
        c.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON device_link BEGIN SELECT RAISE(ABORT, 'disk'); END")
            .unwrap();
        assert!(ask(&mut c, Some(&new)).is_err());
        assert_eq!(rows(&c), (3, 2), "no invite without its Link");
    }

    fn op(id: &str) -> Op {
        serde_json::from_value(json!({
            "id": id, "kind": "key.root", "v": 1, "scope": "", "hlc": "019a1b2c3d4e-0007-00000001",
            "device_at": NOW, "tz_offset_min": 0, "time_source": "auto", "seen_seq": 0, "payload": {}
        }))
        .unwrap()
    }
}
