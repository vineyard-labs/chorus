//! The stage 1 key records on the server (ENCRYPTION.md §4.8: `key.root`, `key.wrap`,
//! `key.device`, `key.recovery`; E2a).
//!
//! **Server checks use plain fields only** (§4.8, "Server checks use plain fields only"): every
//! check is core's [`chorus_core::keys::records`] — the access reference asks the same functions —
//! against [`Sql`], this module's view of what the server has applied and registered. MACs,
//! signatures and anything that needs a private key are the devices' (§4.11). Each refusal becomes a
//! `perms::WriteDenial` from a declared site (`perms::refusal_sites!`): shape `KeyShape` (G0),
//! author `KeyAuthor` (G1), references, `stale_key` and `conflict` `KeyReference`, `KeyStale`,
//! `KeyConflict` (G5). All stand in a restore replay too.
//!
//! The projection ([`project`]) is the only writer of `key_root`, `key_wrap`, `key_device` and
//! `key_recovery`, and with [`crate::accounts`] of `account.sealed_at`/`needs`. It tolerates a stored
//! record the checks would refuse (before E2a the server stored `key.*` as unknown kinds, unchecked):
//! such a row is skipped, never an error, so a rebuild never fails on one.

use chorus_core::keys::records::{self, Class, DeviceView, KeyState, Record, RecoveryView, Refusal};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};

use crate::perms::{StandingSite, WriteDenial};

/// The account's applied and registered key state, read from the projection tables.
pub struct Sql<'a>(pub &'a Connection);

fn q<T>(r: rusqlite::Result<T>) -> Option<T> {
    // A read error here answers "not there": the record is refused (fail closed), never accepted.
    r.ok()
}

impl KeyState for Sql<'_> {
    fn latest_epoch(&self, account: &str) -> u32 {
        q(self
            .0
            .prepare_cached("SELECT coalesce(max(epoch), 0) FROM key_root WHERE account_id = ?1")
            .and_then(|mut st| st.query_row([account], |r| r.get::<_, i64>(0))))
        .and_then(|e| u32::try_from(e).ok())
        .unwrap_or(u32::MAX)
    }
    fn root_sign_alg(&self, account: &str, epoch: u32) -> Option<String> {
        q(self
            .0
            .prepare_cached("SELECT sign_alg FROM key_root WHERE account_id = ?1 AND epoch = ?2")
            .and_then(|mut st| st.query_row(params![account, epoch], |r| r.get(0)).optional()))
        .flatten()
    }
    fn root_kid(&self, account: &str, kid: &str) -> bool {
        q(self
            .0
            .prepare_cached("SELECT 1 FROM key_root WHERE account_id = ?1 AND kid = ?2")
            .and_then(|mut st| st.query_row(params![account, kid], |_| Ok(())).optional()))
        .flatten()
        .is_some()
    }
    fn in_roster(&self, account: &str, name: &str) -> bool {
        q(self
            .0
            .prepare_cached(
                "SELECT 1 FROM key_root, json_each(key_root.roster) AS r
                 WHERE key_root.account_id = ?1 AND json_extract(r.value, '$[0]') = ?2 LIMIT 1",
            )
            .and_then(|mut st| st.query_row(params![account, name], |_| Ok(())).optional()))
        .flatten()
        .is_some()
    }
    fn device(&self, account: &str, device_id: &str) -> Option<DeviceView> {
        q(self
            .0
            .prepare_cached(
                "SELECT revoked_at IS NULL, seal_alg, seal_key FROM device WHERE id = ?1 AND account_id = ?2",
            )
            .and_then(|mut st| {
                st.query_row(params![device_id, account], |r| {
                    let seal = match (r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?) {
                        (Some(a), Some(k)) => Some((a, k)),
                        _ => None,
                    };
                    Ok(DeviceView { active: r.get(0)?, seal })
                })
                .optional()
            }))
        .flatten()
    }
    fn key_device(&self, account: &str, device_id: &str) -> bool {
        q(self
            .0
            .prepare_cached("SELECT 1 FROM key_device WHERE device_id = ?1 AND account_id = ?2")
            .and_then(|mut st| st.query_row(params![device_id, account], |_| Ok(())).optional()))
        .flatten()
        .is_some()
    }
    fn recovery(&self, account: &str, rid: &str) -> Option<RecoveryView> {
        q(self
            .0
            .prepare_cached("SELECT alg, public_key FROM key_recovery WHERE account_id = ?1 AND rid = ?2")
            .and_then(|mut st| {
                st.query_row(params![account, rid], |r| Ok(RecoveryView { alg: r.get(0)?, public: r.get(1)? }))
                    .optional()
            }))
        .flatten()
    }
}

/// A core refusal as the server's typed denial, from the site of its class (always `Some`).
fn denial(r: Refusal) -> Option<WriteDenial> {
    let site = match r.class {
        Class::Shape => StandingSite::KeyShape,
        Class::Author => StandingSite::KeyAuthor,
        Class::Reference => StandingSite::KeyReference,
        Class::Stale => StandingSite::KeyStale,
        Class::Conflict => StandingSite::KeyConflict,
    };
    Some(WriteDenial::standing_with_code(site, r.code, r.message))
}

/// G0: the record alone (D-504's algorithm fields first). `None` for any other kind.
pub fn shape(o: &Op) -> Option<WriteDenial> {
    records::shape(&o.kind, &o.payload).err().and_then(denial)
}

/// G1: a device session of the owning account, in its own scope (§4.8). `devices` are the session's
/// device and, in a restore replay, the op's original device.
pub fn author(o: &Op, account: &str, devices: &[&str]) -> Option<WriteDenial> {
    records::author(&o.kind, &o.scope, account, devices).err().and_then(denial)
}

/// G5: the record against what the server applied and registered for `account`.
pub fn against(conn: &Connection, o: &Op, account: &str, device: &str) -> Option<WriteDenial> {
    records::against(&o.kind, &o.payload, account, device, &Sql(conn)).err().and_then(denial)
}

/// Project one accepted key record (`project::special`), inside the op's transaction. A record that
/// does not parse, or whose root is not applied, is skipped: a row stored before E2a checked
/// nothing, and a rebuild must replay it without failing (§4.8, "Arms must tolerate").
///
/// - `key.root`: applied only at epoch = latest + 1 (read from the table, first wins); its
///   `recovery` entries become `key_recovery` rows; the account is sealed (`sealed_at` first wins,
///   `needs` gains `seal1`, never loses it); the account's pending Link invites are marked
///   `expired` (§5.2 step 6), all in this transaction.
/// - `key.wrap`: a `key_wrap` row of an applied root (first wins).
/// - `key.device`: the device's `key_device` row (a later epoch replaces it); an `approval` is also
///   that device's `key_wrap` of the root of `epoch`, with its `proof` (§4.8).
/// - `key.recovery`: a `key_recovery` row of an applied root (records never overwrite each other).
pub fn project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(()) };
    let Ok(Some(record)) = records::parse(&o.kind, &o.payload) else { return Ok(()) };
    let state = Sql(conn);
    match record {
        Record::Root(r) => {
            if u64::from(r.epoch) != u64::from(state.latest_epoch(account)) + 1 {
                return Ok(());
            }
            let kid_prev: Option<String> = if r.chain.is_some() {
                conn.prepare_cached("SELECT kid FROM key_root WHERE account_id = ?1 AND epoch = ?2")?
                    .query_row(params![account, r.epoch - 1], |row| row.get(0))
                    .optional()?
            } else {
                None
            };
            let roster = serde_json::to_string(&r.roster.iter().map(|(t, k)| [t, k]).collect::<Vec<_>>())?;
            let revoked = serde_json::to_string(&r.revoked.iter().map(|(n, _)| n).collect::<Vec<_>>())?;
            conn.prepare_cached(
                "INSERT INTO key_root (account_id, epoch, scope, op_id, kid, p, reason, at, kid_prev, exchange_alg,
                   exchange_public, sign_alg, sign_public, roster, revoked)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                roster,
                revoked
            ])?;
            for e in &r.recovery {
                insert_recovery(conn, account, e, &o.id)?;
            }
            crate::accounts::mark_sealed(conn, account, o.time())?;
            conn.prepare_cached(
                "UPDATE device_link SET state = 'expired' WHERE account_id = ?1 AND state = 'pending'",
            )?
            .execute([account])?;
        }
        Record::Wrap(w) => {
            if state.root_kid(account, &w.kid) {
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
                "INSERT INTO key_device (device_id, account_id, epoch, seal_alg, seal_public, link, mac, op_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(device_id) DO UPDATE SET epoch = excluded.epoch, seal_alg = excluded.seal_alg,
                   seal_public = excluded.seal_public, link = excluded.link, mac = excluded.mac, op_id = excluded.op_id
                 WHERE key_device.account_id = excluded.account_id AND excluded.epoch >= key_device.epoch",
            )?
            .execute(params![
                d.device_id,
                account,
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
            if state.root_sign_alg(account, r.epoch).is_some() {
                insert_recovery(conn, account, &r, &o.id)?;
            }
        }
    }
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
