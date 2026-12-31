//! Durable groups. A group's recorded deadline is a floor, even after a reader leaves.
use super::rights::{ReaderRights, Snapshot};
use super::*;
use chorus_core::{
    front::Notify,
    notify::{self, DelayRange, Draws},
};

pub fn minute_pass(conn: &Connection, now: i64) -> anyhow::Result<()> {
    let keys = conn
        .prepare_cached("SELECT account_id,remap_id FROM remap_share WHERE state='on'")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (owner, id) in keys {
        if let Err(error) = one(conn, &owner, &id, now) {
            tracing::error!(%error, account_id=%owner, remap_id=%id, "remap sharing settlement failed");
        }
    }
    Ok(())
}

fn one(conn: &Connection, owner: &str, id: &str, now: i64) -> anyhow::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let row = tx
        .query_row(
            "SELECT from_id,to_id,audience FROM remap_share
        WHERE account_id=?1 AND remap_id=?2 AND state='on'",
            [owner, id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?;
    if let Some((from, to, raw)) = row {
        let audience = serde_json::from_str(&raw)?;
        settle(&tx, &Live { owner, id, from: &from, to: &to, audience: &audience }, now)?;
    }
    tx.commit()?;
    Ok(())
}

fn valid(conn: &Connection, share: &Live<'_>, now: i64) -> anyhow::Result<bool> {
    let lineage = crate::remap::load(conn, share.owner)?;
    let pair = lineage.remaps.iter().find(|r| r.id == share.id).and_then(|r| endpoints(r, None, now).ok());
    if !pair.is_some_and(|(from, to)| from == share.from && to == share.to) {
        return Ok(false);
    }
    let audience = parse_audience(share.audience).map_err(|_| anyhow::anyhow!("invalid sharing audience"))?;
    if let Some(ids) = audience["bucket_ids"].as_array() {
        for id in ids {
            if bucket_exists(conn, share.owner, id.as_str().unwrap())? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    Ok(true)
}

struct Group {
    draws: Draws,
    due: i64,
    added: Vec<String>,
}

impl Group {
    fn include(&mut self, at: i64, rights: ReaderRights, extras: &[DelayRange]) {
        for (delay, extra) in rights.delays {
            let parts = notify::delay_parts(Notify::Default, false, delay, extra, extras, self.draws);
            self.due = self.due.max(at + notify::DEFAULT_SETTLE_MS + parts.total());
        }
    }
}

/// None means the share ended. PUT rolls that case back, the minute pass commits it.
pub(super) fn settle(conn: &Transaction<'_>, share: &Live<'_>, now: i64) -> anyhow::Result<Option<&'static str>> {
    let key = [share.owner, share.id];
    let snapshot = if valid(conn, share, now)? { Snapshot::load(conn, share, None)? } else { None };
    let Some(snapshot) = snapshot else {
        end_live(conn, share.owner, share.id, now)?;
        return Ok(None);
    };
    let extras = snapshot.extras();
    let mut allowed = BTreeMap::new();
    for reader in snapshot.readers() {
        if let Some(r) = rights(conn, &snapshot, reader)? {
            allowed.insert(reader.clone(), r);
        }
    }
    let readers = if allowed.is_empty() { "none" } else { "some" };
    let mut groups = BTreeMap::<i64, Group>::new();
    let existing = conn
        .prepare_cached(
            "SELECT reader_id,accepted_at,draws,due_at,released_at
        FROM remap_share_reader WHERE account_id=?1 AND remap_id=?2",
        )?
        .query_map(key, |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (reader, at, raw, due, released) in existing {
        let Some(r) = allowed.remove(&reader) else {
            conn.prepare_cached("DELETE FROM remap_share_reader WHERE account_id=?1 AND remap_id=?2 AND reader_id=?3")?
                .execute([share.owner, share.id, &reader])?;
            continue;
        };
        // Two edits in the same millisecond admit one group with one draw.
        if released.is_none() && (due <= now || at == now) {
            let draws = serde_json::from_str(&raw)?;
            let group = groups.entry(at).or_insert_with(|| Group { draws, due, added: vec![] });
            group.include(at, r, &extras);
        }
    }
    for (reader, r) in allowed {
        let group = groups.entry(now).or_insert_with(|| Group {
            draws: crate::notifier::fresh_draws(),
            due: now,
            added: vec![],
        });
        group.include(now, r, &extras);
        group.added.push(reader);
    }
    for (at, g) in groups {
        let raw = serde_json::to_string(&g.draws)?;
        for reader in g.added {
            conn.prepare_cached(
                "INSERT INTO remap_share_reader(account_id,remap_id,reader_id,accepted_at,draws,due_at)
                VALUES (?1,?2,?3,?4,?5,?6)",
            )?
            .execute(params![share.owner, share.id, reader, at, raw, g.due])?;
        }
        let released = (g.due <= now).then_some(now);
        conn.prepare_cached(
            "UPDATE remap_share_reader SET due_at=?4,released_at=?5
            WHERE account_id=?1 AND remap_id=?2 AND accepted_at=?3 AND released_at IS NULL",
        )?
        .execute(params![share.owner, share.id, at, g.due, released])?;
    }
    Ok(Some(readers))
}
