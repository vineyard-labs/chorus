//! `access::export` (`docs/ACCESS.md` §2.1 "export is its own rule", §4.5, D-453): what goes into an
//! account's export. Its own authored ops wherever they are, whatever G2-G4 say now (losing view of a
//! chat never takes your words out of your export), plus the blobs those ops name; never another
//! account's items. The bundle's own-row tables follow the data-location registry's `export`
//! filters (`data_locations::TABLES`), which are all `account_id = ?1`-shaped. Formerly the
//! filters in `exports.rs` and `export_job.rs`.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use serde_json::Value;

/// SQL predicate (`?1` = the account) for the ops an export contains: applied, authored by the
/// account, and not derived by the server for it (poll totals, D-086).
pub const AUTHORED_OPS: &str =
    "account_id = ?1 AND status = 'applied' AND kind NOT IN ('message.poll_tally', 'post.poll_tally')";

/// Payload keys that name a blob (attachments, avatars, banners, custom emoji).
pub(crate) const BLOB_KEYS: &[&str] = crate::ingest::BLOB_KEYS;

/// Every blob the account's own applied ops point at, with the names it was sent under.
pub fn blobs(conn: &Connection, account: &str) -> rusqlite::Result<BTreeMap<String, BTreeSet<String>>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut st = conn.prepare(&format!("SELECT payload FROM op WHERE {} ORDER BY seq", AUTHORED_OPS))?;
    let rows = st.query_map([account], |r| r.get::<_, String>(0))?;
    for payload in rows {
        let Ok(v) = serde_json::from_str::<Value>(&payload?) else { continue };
        for key in BLOB_KEYS {
            if let Some(h) = v.get(*key).and_then(Value::as_str).filter(|h| crate::blobs::valid_hash(h)) {
                let names = out.entry(h.to_string()).or_default();
                if *key == "blob_hash"
                    && let Some(name) = v.get("filename").and_then(Value::as_str).filter(|n| !n.is_empty())
                {
                    names.insert(name.to_string());
                }
            }
        }
    }
    Ok(out)
}

/// The ids of the ops an export contains ([`AUTHORED_OPS`]), in server sequence order.
pub fn op_ids(conn: &Connection, account: &str) -> rusqlite::Result<Vec<String>> {
    let mut st = conn.prepare(&format!("SELECT id FROM op WHERE {AUTHORED_OPS} ORDER BY seq"))?;
    st.query_map([account], |r| r.get(0))?.collect()
}

/// How many ops an export contains, and roughly how many bytes they take once written.
pub fn op_totals(conn: &Connection, account: &str) -> rusqlite::Result<(u64, u64)> {
    let count: i64 =
        conn.query_row(&format!("SELECT count(*) FROM op WHERE {AUTHORED_OPS}"), [account], |r| r.get(0))?;
    let bytes: i64 = conn.query_row(
        &format!("SELECT coalesce(sum(length(payload)), 0) + count(*) * 400 FROM op WHERE {AUTHORED_OPS}"),
        [account],
        |r| r.get(0),
    )?;
    Ok((count as u64, bytes as u64))
}
