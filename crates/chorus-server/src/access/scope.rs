//! `access::scope` (`docs/ACCESS.md` §4.1 "Scopes held", Neon 3.5): the only writer of
//! `scope_access`. An account holds a scope's ops exactly while it may reach it: its own `account:*`
//! scope and every space it owns or is present in ([`grant`], [`revoke`]), and a space it is a guest
//! of while some channel there has an account override allowing it `view` ([`refresh`]). Formerly
//! `ingest::grant`, `access::scope::refresh` and the delete in `project::space_access`.

use rusqlite::{Connection, params};

use crate::access::rights::is_member;

/// The account holds `scope` (enrolment, a space it creates or joins, the server's own grants).
pub fn grant(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<()> {
    conn.execute("INSERT OR IGNORE INTO scope_access(account_id, scope) VALUES (?1, ?2)", params![account, scope])?;
    Ok(())
}

/// The account no longer holds `scope` (it left the space, or was removed from it). A guest's
/// standing is asked again right after by [`refresh`].
pub fn revoke(conn: &Connection, account: &str, scope: &str) -> rusqlite::Result<()> {
    conn.prepare_cached("DELETE FROM scope_access WHERE account_id = ?1 AND scope = ?2")?
        .execute(params![account, scope])?;
    Ok(())
}

/// What a purge erases for an erased account (`data_locations`' `scope_access` rule, D-443 r4 f5):
/// its own rows, its account scope, and the scopes of the spaces it owned.
pub const ERASE_ACCOUNT_SQL: &str = "DELETE FROM scope_access WHERE account_id = ?1 OR scope = 'account:' || ?1
                    OR scope IN (SELECT 'space:' || id FROM space WHERE owner_account_id = ?1)";

/// Keep a guest's scope in step with its overrides: an account that isn't in the space has the
/// space's scope exactly while some channel of it has an account override allowing it `view`
/// (and not denying it). Members and the owner are left alone ([`grant`]/[`revoke`] from `project::space_access`).
/// Formerly `access::scope::refresh`.
pub fn refresh(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<()> {
    if is_member(conn, account, space)? {
        return Ok(());
    }
    let guest: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM channel_permission cp JOIN channel c ON c.id = cp.channel_id
               WHERE c.space_id = ?2 AND c.special IS NULL AND coalesce(c.kind,'') <> 'thread'
                 AND c.deleted_at IS NULL
                 AND cp.target_type = 'account' AND cp.target_id = ?1
                 AND EXISTS (SELECT 1 FROM json_each(cp.allow) WHERE value = 'view')
                 AND NOT EXISTS (SELECT 1 FROM json_each(cp.deny) WHERE value = 'view'))",
        )?
        .query_row(params![account, space], |r| r.get(0))?;
    let scope = format!("space:{space}");
    if guest {
        conn.execute("INSERT OR IGNORE INTO scope_access(account_id, scope) VALUES (?1, ?2)", params![account, scope])?;
    } else {
        conn.execute("DELETE FROM scope_access WHERE account_id = ?1 AND scope = ?2", params![account, scope])?;
    }
    Ok(())
}
