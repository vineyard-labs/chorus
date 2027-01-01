//! `access::rights` (`docs/ACCESS.md` §4.1, G2 Reach):
//! rights on a space or a root channel. One rule, [`can_sql`], used by every path that lets an
//! account write to, receive, search or fetch something in a channel (M5.10, D-047, SPEC §5.1).
//!
//! - **Roles.** A space's owner (`space.owner_account_id`) can do everything, and so can an
//!   `admin`. The built-in `member` role may `view`, `send`, `react`, `thread` and `pin`;
//!   `read_only` may `view` and `react`; a custom role (`space.roles`, `{id, name, perms}`) has
//!   the perms it lists. In a DM every participant can do everything.
//! - **Overrides** (`channel_permission`, from `channel.set_permission`): per channel, for an
//!   account, for a role, or for the role `everyone` (every member of the space). The most
//!   specific level that says anything about a permission decides: account, then the account's
//!   role, then `everyone`, then the role's base. At one level, deny beats allow.
//! - **Every permission needs `view`.** A thread has its root channel's permissions: its parent
//!   message's channel's, up through every thread above it ([`root_sql`]).
//! - **Guests.** An account override that allows `view` works for an account that isn't in the
//!   space at all: that is how one internal channel is shared with a partner. The server grants
//!   such a guest the space's scope (`access::scope::refresh`) and the sync rule
//!   (`access::read::op_visible_to`) lets through only the channels it may view, plus the space's
//!   name. Guests have no role, so only account overrides apply to them.
//! - An unknown channel grants nothing (ops that name it wait until it arrives).
//! - **Special channels** (D-132: Handover, Notes to ourselves) are the space owner's alone,
//!   whatever any override or membership says (`access::write::rules` keeps them from being shared).

use rusqlite::{Connection, OptionalExtension, params};

use chorus_core::perms::{IMPLIED, PERMISSIONS as PERMS, SPACE_ONLY};

#[cfg(test)]
mod tests;

/// SQL: does an override at one level (`target_type`/`target_id` as SQL) allow or deny `perm`?
/// `table`/`key`/`place` say where: a channel's (`channel_permission`, `perm_c.id`) or the whole
/// space's (`space_permission`, the space's id). (Aliases start with `perm_`: the rule is nested in
/// queries with their own `c`, `m`, `s`…)
fn override_sql(
    table: &str,
    key: &str,
    place: &str,
    list: &str,
    target_type: &str,
    target_id: &str,
    perm: &str,
) -> String {
    format!(
        "EXISTS (SELECT 1 FROM {table} perm_o, json_each(perm_o.{list}) perm_x
                 WHERE perm_o.{key} = {place} AND perm_o.target_type = '{target_type}'
                   AND perm_o.target_id = {target_id} AND perm_x.value = '{perm}')"
    )
}

/// SQL boolean: the override row `o` (an alias) itself allows `perm` and doesn't deny it. For an account's override of
/// a channel, `view` is what makes an outside account a guest there, and `history` what lifts its floor (D-454).
pub(crate) fn grants_sql(o: &str, perm: &str) -> String {
    assert!(PERMS.contains(&perm), "not a permission: {perm}");
    format!(
        "(EXISTS (SELECT 1 FROM json_each({o}.allow) WHERE value = '{perm}')
          AND NOT EXISTS (SELECT 1 FROM json_each({o}.deny) WHERE value = '{perm}'))"
    )
}

/// SQL boolean: the role's base set has `perm` (`chorus_core::perms::base`), for the role in the
/// SQL expression `role` of the space whose `roles` column is `roles`.
fn base_sql(role: &str, roles: &str, perm: &str) -> String {
    let has = |r: &str| chorus_core::perms::base(r, &serde_json::Value::Null).contains(&perm);
    let listed = if IMPLIED.contains(&perm) { "" } else { "AND perm_rp.value = '{perm}'" }.replace("{perm}", perm);
    let perms = if IMPLIED.contains(&perm) { "" } else { ", json_each(perm_r.value, '$.perms') perm_rp" };
    format!(
        "CASE WHEN {role} = 'admin' THEN 1
              WHEN {role} = 'member' THEN {member}
              WHEN {role} = 'read_only' THEN {read_only}
              ELSE EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid({roles}) THEN {roles} ELSE '[]' END) perm_r{perms}
                           WHERE json_extract(perm_r.value, '$.id') = {role} {listed}) END",
        member = u8::from(has("member")),
        read_only = u8::from(has("read_only")),
    )
}

/// One permission, without the `view` requirement (DATA_MODEL §4.4, `chorus_core::perms::resolve`).
fn one_sql(account: &str, channel: &str, perm: &str) -> String {
    assert!(PERMS.contains(&perm) && !SPACE_ONLY.contains(&perm), "not a channel permission: {perm}");
    let ch = |list: &str, t: &str, id: &str| {
        override_sql("channel_permission", "channel_id", "perm_c.id", list, t, id, perm)
    };
    let sp =
        |list: &str, t: &str, id: &str| override_sql("space_permission", "space_id", "perm_s.id", list, t, id, perm);
    format!(
        "coalesce((SELECT CASE
            WHEN perm_s.owner_account_id = {account} THEN 1
            WHEN perm_c.special IS NOT NULL THEN 0
            WHEN perm_sm.role IS NOT NULL AND perm_s.kind = 'dm' THEN 1
            WHEN perm_sm.role = 'admin' THEN 1
            WHEN {acct_deny} THEN 0
            WHEN {acct_allow} THEN 1
            WHEN perm_sm.role IS NULL THEN 0
            WHEN {sp_acct_deny} THEN 0
            WHEN {sp_acct_allow} THEN 1
            WHEN {role_deny} THEN 0
            WHEN {role_allow} THEN 1
            WHEN {sp_role_deny} THEN 0
            WHEN {sp_role_allow} THEN 1
            WHEN {all_deny} THEN 0
            WHEN {all_allow} THEN 1
            WHEN {sp_all_deny} THEN 0
            WHEN {sp_all_allow} THEN 1
            ELSE {base}
          END
          FROM channel perm_c JOIN space perm_s ON perm_s.id = perm_c.space_id
          LEFT JOIN space_member perm_sm
            ON perm_sm.space_id = perm_s.id AND perm_sm.account_id = {account} AND perm_sm.is_present
          WHERE perm_c.id = {root}), 0)",
        root = root_sql(channel),
        acct_deny = ch("deny", "account", account),
        acct_allow = ch("allow", "account", account),
        sp_acct_deny = sp("deny", "account", account),
        sp_acct_allow = sp("allow", "account", account),
        role_deny = ch("deny", "role", "perm_sm.role"),
        role_allow = ch("allow", "role", "perm_sm.role"),
        sp_role_deny = sp("deny", "role", "perm_sm.role"),
        sp_role_allow = sp("allow", "role", "perm_sm.role"),
        all_deny = ch("deny", "role", "'everyone'"),
        all_allow = ch("allow", "role", "'everyone'"),
        sp_all_deny = sp("deny", "role", "'everyone'"),
        sp_all_allow = sp("allow", "role", "'everyone'"),
        base = base_sql("perm_sm.role", "perm_s.roles", perm),
    )
}

/// SQL: the channel whose permissions the channel (an SQL expression) has. Delegates to the single
/// bounded thread-ancestry SQL generator in [`crate::access::chain::root_channel_sql`] (D-442, D-443).
pub(crate) fn root_sql(channel: &str) -> String {
    crate::access::chain::root_channel_sql(channel)
}

/// SQL boolean: may the account (an SQL expression, e.g. `?2`) use `perm` in the channel (an SQL
/// expression, e.g. `m.channel_id`)? `perm` is a channel permission (not in `SPACE_ONLY`).
pub fn can_sql(account: &str, channel: &str, perm: &str) -> String {
    if perm == "view" {
        one_sql(account, channel, "view")
    } else {
        format!("({} AND {})", one_sql(account, channel, perm), one_sql(account, channel, "view"))
    }
}

/// [`can_sql`] for one account and channel.
pub fn can(conn: &Connection, account: &str, channel: &str, perm: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT {}", can_sql("?1", "?2", perm)))?
        .query_row(params![account, channel], |r| r.get(0))
}

/// SQL boolean: may the account use the whole-space permission `perm` (`invite`, `history`, or
/// space-level `view` when no channel row exists yet) in the space (SQL expressions)? Only the
/// space levels count; there is no `view` requirement. Aliases differ from [`can_sql`]'s so the
/// two can nest.
pub fn can_space_sql(account: &str, space: &str, perm: &str) -> String {
    assert!(SPACE_ONLY.contains(&perm) || perm == "view", "not a space permission: {perm}");
    let sp =
        |list: &str, t: &str, id: &str| override_sql("space_permission", "space_id", "perm_ss.id", list, t, id, perm);
    format!(
        "coalesce((SELECT CASE
            WHEN perm_ss.owner_account_id = {account} THEN 1
            WHEN perm_ssm.role IS NOT NULL AND perm_ss.kind = 'dm' THEN 1
            WHEN perm_ssm.role = 'admin' THEN 1
            WHEN perm_ssm.role IS NULL THEN 0
            WHEN {acct_deny} THEN 0
            WHEN {acct_allow} THEN 1
            WHEN {role_deny} THEN 0
            WHEN {role_allow} THEN 1
            WHEN {all_deny} THEN 0
            WHEN {all_allow} THEN 1
            ELSE {base}
          END
          FROM space perm_ss LEFT JOIN space_member perm_ssm
            ON perm_ssm.space_id = perm_ss.id AND perm_ssm.account_id = {account} AND perm_ssm.is_present
          WHERE perm_ss.id = {space}), 0)",
        acct_deny = sp("deny", "account", account),
        acct_allow = sp("allow", "account", account),
        role_deny = sp("deny", "role", "perm_ssm.role"),
        role_allow = sp("allow", "role", "perm_ssm.role"),
        all_deny = sp("deny", "role", "'everyone'"),
        all_allow = sp("allow", "role", "'everyone'"),
        base = base_sql("perm_ssm.role", "perm_ss.roles", perm),
    )
}

/// Space-level `view` eligibility for an account in `space` without a channel row (used by
/// `access::notices::welcome`, so members can bring back a channel a restored backup lacks while
/// guests cannot).
pub(crate) fn can_space_view(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<bool> {
    can_space(conn, account, space, "view")
}

/// [`can_space_sql`] for one account and space.
pub fn can_space(conn: &Connection, account: &str, space: &str, perm: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT {}", can_space_sql("?1", "?2", perm)))?
        .query_row(params![account, space], |r| r.get(0))
}

/// The space's owner, or an account present in it (not a guest of one of its channels).
pub fn is_member(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM space WHERE id = ?2 AND owner_account_id = ?1)
             OR EXISTS (SELECT 1 FROM space_member WHERE space_id = ?2 AND account_id = ?1 AND is_present)",
    )?
    .query_row(params![account, space], |r| r.get(0))
}

pub(crate) fn role(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT role FROM space_member WHERE space_id = ?1 AND account_id = ?2 AND is_present")?
        .query_row(params![space, account], |r| r.get(0))
        .optional()
}
