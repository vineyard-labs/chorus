//! Where user data lives (D-443, D-457): every table, column, file and directory that can hold
//! user content, declared once, with how a purge erases it and whether a backup or an export
//! takes it.
//!
//! Purge ([`crate::purge`]), backup and restore ([`crate::backup`]), the backup verifier and the
//! single-account SQLite export ([`crate::exports::sqlite_copy`]) iterate these lists instead of
//! keeping their own. A test walks the schema after every migration and fails on a table or a
//! text/blob column that is not declared here (each column that holds no user content says why);
//! another walks the files a running server writes and fails on a path no [`Location`] covers.
//! `tests/purge_stores.rs` is the matrix: every entry × every purge target kind, checked in the
//! live database, its free pages and WAL, the next backup and every export bundle.
//!
//! Every table `project::DERIVED` lists is a projection of the op log: a purge rewrites the
//! target's ops and rebuilds them all, so every column of those tables is covered by the op log's
//! entry and needs no rule of its own. The search index (`message_fts`, `post_fts` and their
//! shadow tables) is made again by the same rebuild.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use rusqlite::{Connection, OptionalExtension};

use crate::config::Config;

/// What a purge is about, as the erase rules see it (see [`crate::purge::Target`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetKind {
    Op,
    Message,
    Account,
    /// One held change of an account that never applied, deleted for good by its owner in the app (D-262,
    /// IDENTITY §8.7): [`crate::purge::erase_never_applied_held_op`], and no other purge, has this kind. It
    /// never applied, so nobody but its account was ever told of it: what others were shown is not its.
    NeverAppliedHeldOp,
}

const EVERY: &[TargetKind] =
    &[TargetKind::Op, TargetKind::Message, TargetKind::Account, TargetKind::NeverAppliedHeldOp];
/// The purges an operator runs.
const OPERATOR: &[TargetKind] = &[TargetKind::Op, TargetKind::Message, TargetKind::Account];
const ACCOUNT: &[TargetKind] = &[TargetKind::Account];
/// The held ledger's rows go with the op they are about. (The checkpoint stays: it is signed again.)
const HELD_ROWS: &[TargetKind] = &[TargetKind::Op, TargetKind::NeverAppliedHeldOp];
/// Why a deleted held change is in no copy of what others were shown.
const NEVER_SHOWN: &str = "a held change that never applied was never shown to anybody";
/// A message target never names a post, so post history only goes with an op or an account.
const POSTS: &[TargetKind] = &[TargetKind::Op, TargetKind::Account];

/// One statement a purge runs in its transaction, for the target kinds named. `?1` is the
/// account of an account target (NULL otherwise). The purge's selection is in three temp tables:
/// `temp.purge_op` (the op ids rewritten), `temp.purge_entity` (what those ops created: a
/// message, post, member…) and `temp.purge_author` (the accounts that wrote them). A rule for
/// [`TargetKind::NeverAppliedHeldOp`] has the op and its author alone ([`select_held`]).
pub struct Rule {
    pub targets: &'static [TargetKind],
    pub sql: &'static str,
}

pub enum Erase {
    /// The op log itself: the target's payloads become `{"purged":true}`.
    OpLog,
    /// Rows deleted or changed by these rules.
    Rules(&'static [Rule]),
    /// Erased by the code that owns it (named), not by these rules.
    Elsewhere(&'static str),
}

/// A table that is not a projection: who writes it, what in it is user content, how a purge
/// erases it, and which rows of an account the SQLite export copies.
pub struct Table {
    pub name: &'static str,
    /// Columns that can hold user content (what people wrote, names, files and their names) or
    /// an account's own secrets.
    pub content: &'static [&'static str],
    /// Every other text or blob column, with why it holds none.
    pub plain: &'static [(&'static str, &'static str)],
    pub erase: Erase,
    /// For a target kind whose purge does not erase this table's content: why it cannot reach it.
    /// Every content table is decided for every kind — a rule ([`Erase::Rules`]) or an entry here
    /// — and a table that says neither fails `every_content_table_is_decided_for_every_purge_kind`
    /// (D-461).
    pub unreached: &'static [(TargetKind, &'static str)],
    /// The account's own rows (`?1`) for the single-account SQLite export, if it takes any.
    pub export: Option<&'static str>,
}

const ID: &str = "an identifier";
const ACCOUNT_ID: &str = "an account id";
const CLOCKS: &str = "hybrid clock stamps";

/// What a purge rewrites an op's payload to (DATA_MODEL.md §2): an op that is no longer valid, so
/// every projection drops it. Declared once here because both the purge and the one "may this
/// stored file go" rule (`blobs::destination_may_go`) read it.
pub const PURGED_PAYLOAD: &str = "{\"purged\":true}";

/// SQL: is this op's payload a purge tombstone? The tombstone also keeps the structural fields
/// (TOMBSTONE_KEYS), so an exact comparison with [`PURGED_PAYLOAD`] would stop recognising a
/// purged op after the first round. `alias` is the op table's alias.
pub fn is_purged_sql(alias: &str) -> String {
    format!("(json_valid({alias}.payload) AND coalesce(json_extract({alias}.payload, '$.purged'), 0) = 1)")
}

/// The structural payload fields a purged op's tombstone KEEPS (addendum 2/3; D-457): where the
/// content was and who could see it, never what it said. A projection rebuild keeps the channel and
/// thread structure that depends on them, and the aside check can still evaluate an erased ancestor
/// (a thread under a purged aside stays hidden from accounts that could not see the aside).
/// Everything else in the payload - text, names, notes, entities, attachments' ids - goes. The one
/// list lives in core, so the tombstone core recognises and the one this registry writes agree
/// (D-443).
pub use chorus_core::op::TOMBSTONE_KEYS;

/// Whole-word match of `n.name` at SQLite's first `instr(hay, n.name)` position.
macro_rules! word_match {
    ($hay:expr) => {
        concat!(
            "(instr(",
            $hay,
            ", n.name) > 0",
            " AND (instr(",
            $hay,
            ", n.name) = 1 OR substr(",
            $hay,
            ", instr(",
            $hay,
            ", n.name) - 1, 1) NOT GLOB '[A-Za-z0-9_]')",
            " AND (instr(",
            $hay,
            ", n.name) + length(n.name) > length(",
            $hay,
            ") OR substr(",
            $hay,
            ", instr(",
            $hay,
            ", n.name) + length(n.name), 1) NOT GLOB '[A-Za-z0-9_]'))"
        )
    };
}

/// Whole-word match of `n.name` in the tail after the first occurrence of `delim` in `title`.
macro_rules! after_delim {
    ($t:expr, $delim:expr) => {
        concat!(
            "(instr(",
            $t,
            ", ",
            $delim,
            ") > 0 AND ",
            word_match!(concat!("substr(", $t, ", instr(", $t, ", ", $delim, ") + length(", $delim, "))")),
            ")"
        )
    };
}

/// Exact suffix match of `n.name` at the end of `title` with a non-word left boundary.
macro_rules! suffix_match {
    ($t:expr) => {
        concat!(
            "(length(",
            $t,
            ") >= length(n.name)",
            " AND substr(",
            $t,
            ", length(",
            $t,
            ") - length(n.name) + 1) = n.name",
            " AND (length(",
            $t,
            ") = length(n.name) OR substr(",
            $t,
            ", length(",
            $t,
            ") - length(n.name), 1) NOT GLOB '[A-Za-z0-9_]'))"
        )
    };
}

/// The non-derived tables, in the order a purge erases them (sessions before their devices,
/// devices before their account). Plus `post_revision`, a projection the rebuild keeps (D-107).
pub const TABLES: &[Table] = &[
    Table {
        name: "remap_share",
        content: &[],
        plain: &[
            ("account_id", ACCOUNT_ID),
            ("remap_id", ID),
            ("revision", "opaque random revision token"),
            ("state", "share state ('on' or 'off')"),
            ("from_id", ID),
            ("to_id", ID),
            ("audience", "audience mode and bucket ids; no names or user text"),
        ],
        erase: Erase::Rules(&[
            Rule { targets: ACCOUNT, sql: crate::remap::share::PURGE_SHARE_ACCOUNT },
            Rule { targets: &[TargetKind::Op], sql: crate::remap::share::PURGE_SHARE_OP },
            Rule { targets: &[TargetKind::Op], sql: crate::remap::share::PURGE_SHARE_BUCKET },
            Rule { targets: &[TargetKind::NeverAppliedHeldOp], sql: crate::remap::share::PURGE_SHARE_HELD },
        ]),
        unreached: &[],
        // Server-only sharing register (D-567, A10): a moved account starts private.
        export: None,
    },
    Table {
        name: "remap_share_reader",
        content: &[],
        plain: &[
            ("account_id", ACCOUNT_ID),
            ("remap_id", ID),
            ("reader_id", ACCOUNT_ID),
            ("draws", "random delay draws"),
        ],
        erase: Erase::Rules(&[
            Rule { targets: ACCOUNT, sql: crate::remap::share::PURGE_READER_ACCOUNT },
            Rule { targets: &[TargetKind::Op, TargetKind::NeverAppliedHeldOp], sql: crate::remap::share::PURGE_READER_OP },
        ]),
        unreached: &[],
        // Private per-reader release state (D-567, A10): never exported.
        export: None,
    },
    Table {
        name: "identity_baseline_hidden",
        content: &[],
        plain: &[("source_id", ACCOUNT_ID), ("row_key", ID), ("viewer_id", ACCOUNT_ID)],
        erase: Erase::Rules(&[Rule { targets: &[TargetKind::Account], sql: crate::identity_release::PURGE_HIDDEN }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "identity_release_viewer",
        content: &["staged", "released"],
        plain: &[("source_id", ACCOUNT_ID), ("audience_id", ID)],
        erase: Erase::Rules(&[Rule { targets: &[TargetKind::Op, TargetKind::Account], sql: crate::identity_release::PURGE_VIEWER }]),
        unreached: &[
            (TargetKind::Message, "identity revisions and companion manifests contain no message content"),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        // Private delivery state, like follower_front_view. Exporting it would reveal other readers.
        export: None,
    },
    Table {
        name: "identity_release_space",
        content: &["staged", "released"],
        plain: &[("source_id", ACCOUNT_ID), ("audience_id", ID)],
        erase: Erase::Rules(&[Rule { targets: &[TargetKind::Op, TargetKind::Account], sql: crate::identity_release::PURGE_SPACE }]),
        unreached: &[
            (TargetKind::Message, "identity revisions and companion manifests contain no message content"),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        // Private delivery state, like follower_front_view. Exporting it would reveal other readers.
        export: None,
    },
    Table {
        name: "identity_companion_stage",
        content: &["manifest"],
        plain: &[("source_id", ACCOUNT_ID), ("revision", ID)],
        erase: Erase::Rules(&[Rule { targets: &[TargetKind::Op, TargetKind::Account], sql: crate::identity_release::PURGE_COMPANION }]),
        unreached: &[
            (TargetKind::Message, "identity revisions and companion manifests contain no message content"),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        // Private delivery state, like follower_front_view. Exporting it would reveal other readers.
        export: None,
    },
    Table {
        name: "identity_ledger_checkpoint",
        content: &[],
        plain: &[
            ("account_id", ACCOUNT_ID),
            ("t_held_op", ID),
            ("integrity_hash", "SHA-256 digest of held-evidence rows and provenance tuples"),
        ],
        // Single-op purge must never clear the checkpoint (keeps t_held pinned); Account purge deletes it.
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: crate::held::PURGE_CHECKPOINT_ACCOUNT }]),
        unreached: &[],
        // with `front_held`: without its checkpoint the copy's ledger would count as damaged
        export: Some("account_id = ?1"),
    },
    Table {
        name: "front_held",
        content: &[],
        plain: &[
            ("account_id", ACCOUNT_ID),
            ("item_id", ID),
            ("op_id", ID),
            ("kind", "the op kind"),
            ("front_id", ID),
            ("reason", "the held reason enum"),
            ("detail", "JSON list of op or member ids"),
            ("decided_by", ID),
            ("resolution", "the held resolution enum"),
            ("resolution_op", ID),
            ("by", "JSON list of replacement op ids"),
            ("resolved_hlc", CLOCKS),
        ],
        erase: Erase::Rules(&[
            Rule { targets: ACCOUNT, sql: crate::held::PURGE_FRONT_HELD_ACCOUNT },
            Rule { targets: HELD_ROWS, sql: crate::held::PURGE_FRONT_HELD_OP },
        ]),
        unreached: &[],
        export: Some("account_id = ?1"),
    },
    Table {
        name: "identity_ledger_win",
        content: &[],
        plain: &[("account_id", ACCOUNT_ID), ("op_id", ID)],
        erase: Erase::Rules(&[
            Rule { targets: ACCOUNT, sql: crate::held::PURGE_WIN_ACCOUNT },
            Rule { targets: HELD_ROWS, sql: crate::held::PURGE_WIN_OP },
        ]),
        unreached: &[],
        export: Some("account_id = ?1"),
    },
    Table {
        name: "op",
        content: &["payload"],
        plain: &[
            ("id", ID),
            ("scope", "the scope's name: an account or space id"),
            ("kind", "the op kind"),
            ("entity_id", ID),
            ("hlc", CLOCKS),
            ("account_id", ACCOUNT_ID),
            ("device_id", ID),
            ("member_id", ID),
            ("boot_id", "a device boot identifier"),
            ("time_source", "how the time was taken"),
            ("status", "applied or rejected"),
        ],
        erase: Erase::OpLog,
        unreached: &[],
        export: Some(crate::access::export::AUTHORED_OPS),
    },
    Table {
        name: "post_revision",
        content: &["title", "text", "entities"],
        plain: &[("post_id", ID), ("hlc", CLOCKS)],
        // legacy history no op can rebuild: a rebuild keeps it, so a purge drops the target's -
        // and a purged `post.edit` takes its own retained revision with it, which no rebuild would
        // (the reconstruction is incomplete without the edit, so `post_history::write` keeps it)
        erase: Erase::Rules(&[
            Rule {
                targets: POSTS,
                sql: "DELETE FROM post_revision WHERE post_id IN (SELECT id FROM temp.purge_entity)",
            },
            Rule {
                targets: POSTS,
                sql: "DELETE FROM post_revision WHERE (post_id, hlc) IN
                        (SELECT entity_id, hlc FROM op WHERE id IN (SELECT id FROM temp.purge_op) AND kind = 'post.edit')",
            },
        ]),
        unreached: &[
            (TargetKind::Message, "a message target names no post: `ops_for` selects ops on the message, never a post op"),
            (TargetKind::NeverAppliedHeldOp, "a held change is a front or remap op, never a post's"),
        ],
        export: Some(
            "post_id IN (SELECT id FROM post WHERE account_id=?1)
             AND post_id IN (SELECT entity_id FROM op WHERE kind='post.create' AND status='applied' AND account_id=?1)",
        ),
    },
    Table {
        name: "notification",
        content: &["payload"],
        plain: &[
            ("id", ID),
            ("recipient_account_id", ACCOUNT_ID),
            ("kind", "the notification kind"),
            ("source_op_id", ID),
            ("collapsed_into", ID),
        ],
        // The one answer to "which notification rows copy this purge's content": rows about a
        // purged op or what it created (chat and handover text, poll questions, post text), and
        // for an account also rows sent to it or naming it (switches, post alerts). Other
        // recipients' rows included (D-457). A purged member, state or front op also takes the
        // author's switch rows, whose payload snapshot the names and states (D-461); a purged
        // member's ids go from every row that names them, including a co-authored message or post
        // (round 4 finding 5). A name-only snapshot has two owners (round 6 finding 1): a kept
        // chat's "· for <name>" title suffix and a poll nudge's names are the *recipient's* own
        // members, so those branches never let another account's live message spare them; a
        // `sender.name` or a base title is the *sender's* snapshot and is matched only for the
        // purge author's own content, so an unrelated account's member with the same name survives
        // and a live message another account wrote keeps its snapshot in a shared space (round 5
        // finding 5).
        erase: Erase::Rules(&[Rule {
            targets: OPERATOR,
            sql: concat!(
                "DELETE FROM notification WHERE recipient_account_id = ?1",
                " OR source_op_id IN (SELECT id FROM temp.purge_op UNION ALL SELECT id FROM temp.purge_entity UNION ALL SELECT id FROM temp.purge_member_nudge)",
                " OR (kind IN ('switch', 'own_switch') AND (",
                "      recipient_account_id IN (SELECT id FROM temp.purge_front_author)",
                "   OR json_extract(payload, '$.target_account_id') IN (SELECT id FROM temp.purge_front_author)))",
                " OR (json_valid(payload) AND (",
                "      json_extract(payload, '$.message_id') IN (SELECT id FROM temp.purge_entity)",
                "   OR json_extract(payload, '$.message_id') IN (SELECT id FROM temp.purge_member_message)",
                "   OR json_extract(payload, '$.post_id') IN (SELECT id FROM temp.purge_entity)",
                "   OR json_extract(payload, '$.post_id') IN (SELECT id FROM temp.purge_member_post)",
                "   OR json_extract(payload, '$.switch_id') IN (SELECT id FROM temp.purge_op)",
                "   OR json_extract(payload, '$.member_id') IN (SELECT id FROM temp.purge_member)",
                "   OR json_extract(payload, '$.reply_as') IN (SELECT id FROM temp.purge_member)",
                "   OR json_extract(payload, '$.sender.id') IN (SELECT id FROM temp.purge_member)",
                "   OR json_extract(payload, '$.account_id') = ?1",
                "   OR json_extract(payload, '$.target_account_id') = ?1",
                "   OR (",
                // (a) the recipient's own name snapshots: a kept chat's " · for <name>" suffix
                // always names the recipient's kept member, and every member named in a
                // `poll_nudge` is the recipient's own (D-136), so another account's live message
                // must never spare these rows.
                "        (recipient_account_id IN (SELECT id FROM temp.purge_author)",
                "     AND (",
                "        (kind = 'poll_nudge' AND (",
                "            json_extract(payload, '$.sender.name') IN (SELECT name FROM temp.purge_member_name)",
                "         OR EXISTS (SELECT 1 FROM temp.purge_member_name n",
                "                     WHERE json_type(payload, '$.title') = 'text'",
                "                       AND (",
                word_match!("json_extract(payload, '$.title')"),
                "                         OR ",
                suffix_match!("json_extract(payload, '$.title')"),
                "                         OR ",
                after_delim!("json_extract(payload, '$.title')", "' nudged '"),
                "                         OR ",
                after_delim!("json_extract(payload, '$.title')", "' and '"),
                "                         OR ",
                after_delim!("json_extract(payload, '$.title')", "' & '"),
                "                       )))",
                "     OR EXISTS (SELECT 1 FROM temp.purge_member_name n",
                "                 WHERE json_type(payload, '$.title') = 'text'",
                "                   AND ",
                after_delim!("json_extract(payload, '$.title')", "' · for '"),
                "        )))",
                "    )",
                // (b) the sender's snapshot, and only for the author's own content: a live message
                // another account wrote keeps its snapshot in a shared space, whatever a
                // same-named member of the author is called (round 5 finding 5)
                "   OR (",
                "        (recipient_account_id IN (SELECT id FROM temp.purge_author)",
                "      OR json_extract(payload, '$.account_id') IN (SELECT id FROM temp.purge_author)",
                "      OR json_extract(payload, '$.target_account_id') IN (SELECT id FROM temp.purge_author)",
                "      OR json_extract(payload, '$.scope') IN (SELECT 'space:' || id FROM temp.purge_author_space))",
                "     AND NOT EXISTS (SELECT 1 FROM message m",
                "                      WHERE m.id = json_extract(payload, '$.message_id')",
                "                        AND m.account_id NOT IN (SELECT id FROM temp.purge_author))",
                "     AND (",
                "        json_extract(payload, '$.sender.name') IN (SELECT name FROM temp.purge_member_name)",
                "      OR EXISTS (SELECT 1 FROM temp.purge_member_name n",
                "                  WHERE json_type(payload, '$.title') = 'text'",
                "                    AND (",
                word_match!("json_extract(payload, '$.title')"),
                "                      OR ",
                suffix_match!("json_extract(payload, '$.title')"),
                "                      OR ",
                after_delim!("json_extract(payload, '$.title')", "' · for '"),
                "                      OR ",
                after_delim!("json_extract(payload, '$.title')", "' nudged '"),
                "                      OR ",
                after_delim!("json_extract(payload, '$.title')", "' and '"),
                "                      OR ",
                after_delim!("json_extract(payload, '$.title')", "' & '"),
                "                    )))",
                "   ))",
                "))"
            ),
        }]),
        unreached: &[(
            TargetKind::NeverAppliedHeldOp,
            "a held change that never applied rang nobody: ingest queues nothing for an op it holds",
        )],
        export: None,
    },
    Table {
        name: "export_job",
        content: &["file_name"],
        plain: &[
            ("id", ID),
            ("account_id", ACCOUNT_ID),
            ("kind", "the export kind"),
            ("status", "the job's state"),
            ("phase", "the job's step"),
            ("error", "the server's reason a job failed"),
            ("download_key", "a random download credential"),
        ],
        // A bundle holds its account's ops, tables and files as they were when it was built:
        // every bundle of an account that wrote a purged op goes, finished or not (D-458). The
        // files go after the commit (`export_job::sweep`).
        erase: Erase::Rules(&[
            Rule {
                targets: EVERY,
                sql: "UPDATE export_job SET status = CASE status WHEN 'done' THEN 'expired' ELSE 'cancelled' END,
                        download_key = NULL, finished_at = coalesce(finished_at, CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER))
                      WHERE status IN ('queued', 'running', 'done') AND account_id IN (SELECT id FROM temp.purge_author)",
            },
            Rule { targets: ACCOUNT, sql: "DELETE FROM export_job WHERE account_id = ?1" },
        ]),
        // whose bundle it was stays the account's own record; the file it named is gone (D-458)
        unreached: &[
            (
                TargetKind::Op,
                "the row keeps the account's own file name; the bundle file it named is discarded (D-458)",
            ),
            (
                TargetKind::Message,
                "the row keeps the account's own file name; the bundle file it named is discarded (D-458)",
            ),
            (
                TargetKind::NeverAppliedHeldOp,
                "the row keeps the account's own file name; the bundle file it named is discarded (D-458)",
            ),
        ],
        export: None,
    },
    Table {
        name: "session",
        content: &[],
        plain: &[("token_hash", "a hash of a credential"), ("device_id", ID)],
        erase: Erase::Rules(&[Rule {
            targets: ACCOUNT,
            sql: "DELETE FROM session WHERE device_id IN (SELECT id FROM device WHERE account_id = ?1)",
        }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "auth_nonce",
        content: &[],
        plain: &[("nonce", "a random challenge"), ("device_id", ID)],
        erase: Erase::Rules(&[Rule {
            targets: ACCOUNT,
            sql: "DELETE FROM auth_nonce WHERE device_id IN (SELECT id FROM device WHERE account_id = ?1)",
        }]),
        unreached: &[],
        export: None,
    },
    // E2a (ENCRYPTION §5.2 step 6): a device invite's Link, before the invite it is keyed by.
    Table {
        name: "device_link",
        content: &["link"],
        plain: &[
            ("code_hash", "the device invite's code hash (a hash of a credential)"),
            ("account_id", ACCOUNT_ID),
            ("link_kid", "the id of the root key the link wraps: a hash, not the key"),
            ("state", "pending, redeemed or expired"),
            ("device_id", ID),
            ("created_at", "a clock"),
        ],
        erase: Erase::Rules(&[
            Rule { targets: ACCOUNT, sql: "DELETE FROM device_link WHERE account_id = ?1" },
            Rule {
                targets: ACCOUNT,
                sql: "DELETE FROM device_link WHERE code_hash IN (SELECT code_hash FROM invite WHERE account_id = ?1)",
            },
        ]),
        unreached: &[
            (TargetKind::Op, "a link belongs to its account's device invite; purging one op leaves it"),
            (TargetKind::Message, "a link belongs to its account's device invite; purging one message leaves it"),
            (TargetKind::NeverAppliedHeldOp, "a link belongs to its account's device invite; deleting a held change leaves it"),
        ],
        // the account's own Links (a wrap only the URL fragment's secret opens)
        export: Some("account_id=?1"),
    },
    Table {
        name: "invite",
        content: &[],
        plain: &[
            ("code_hash", "a hash of a credential"),
            ("kind", "the invite kind"),
            ("account_id", ACCOUNT_ID),
            ("created_by", ID),
        ],
        erase: Erase::Rules(&[Rule {
            targets: ACCOUNT,
            sql: "DELETE FROM invite WHERE account_id = ?1 OR created_by IN (SELECT id FROM device WHERE account_id = ?1)",
        }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "api_token",
        content: &["name"],
        plain: &[
            ("id", ID),
            ("account_id", ACCOUNT_ID),
            ("token_hash", "a hash of a credential"),
            ("scopes", "permission names"),
        ],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM api_token WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::Op, "a token belongs to its account; purging one op leaves it"),
            (TargetKind::Message, "a token belongs to its account; purging one message leaves it"),
            (TargetKind::NeverAppliedHeldOp, "a token belongs to its account; deleting a held change leaves it"),
        ],
        export: None,
    },
    Table {
        name: "webhook",
        content: &["url", "secret"],
        plain: &[
            ("id", ID),
            ("account_id", ACCOUNT_ID),
            ("events", "event names"),
            ("last_error", "the server's delivery error"),
        ],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM webhook WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::Op, "a webhook belongs to its account; purging one op leaves it"),
            (TargetKind::Message, "a webhook belongs to its account; purging one message leaves it"),
            (TargetKind::NeverAppliedHeldOp, "a webhook belongs to its account; deleting a held change leaves it"),
        ],
        export: None,
    },
    Table {
        name: "post_alert",
        content: &[],
        plain: &[
            ("subscriber_account_id", ACCOUNT_ID),
            ("member_id", ID),
            ("owner_account_id", ACCOUNT_ID),
            ("status", "the request's state"),
        ],
        erase: Erase::Rules(&[Rule {
            targets: ACCOUNT,
            sql: "DELETE FROM post_alert WHERE subscriber_account_id = ?1 OR owner_account_id = ?1",
        }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "follower_front_view",
        content: &["front_name", "entries"],
        plain: &[("follower_account_id", ACCOUNT_ID), ("target_account_id", ACCOUNT_ID), ("front_id", ID)],
        // What a follower is allowed to see of the account right now: the account's own rows go
        // with it, and a purge of a member, state or front op takes the author's rows too - the
        // entries and the front's name are snapshots nothing else can rebuild (D-461).
        erase: Erase::Rules(&[
            Rule {
                targets: ACCOUNT,
                sql: "DELETE FROM follower_front_view WHERE follower_account_id = ?1 OR target_account_id = ?1",
            },
            Rule {
                targets: &[TargetKind::Op],
                sql: "DELETE FROM follower_front_view WHERE target_account_id IN (SELECT id FROM temp.purge_front_author)",
            },
        ]),
        unreached: &[
            (
                TargetKind::Message,
                "a message target names no member, state or front, so no follower's snapshot of one is in it",
            ),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        export: None,
    },
    Table {
        name: "follower_front_log",
        content: &["displayed", "entries"],
        plain: &[("follower_account_id", ACCOUNT_ID), ("target_account_id", ACCOUNT_ID), ("front_id", ID)],
        erase: Erase::Rules(&[
            Rule {
                targets: ACCOUNT,
                sql: "DELETE FROM follower_front_log WHERE follower_account_id = ?1 OR target_account_id = ?1",
            },
            Rule {
                targets: &[TargetKind::Op],
                sql: "DELETE FROM follower_front_log WHERE target_account_id IN (SELECT id FROM temp.purge_front_author)",
            },
        ]),
        unreached: &[
            (
                TargetKind::Message,
                "a message target names no member, state or front, so no revealed history holds one",
            ),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        export: None,
    },
    Table {
        name: "space_front_view",
        content: &["entries", "pending", "waits"],
        plain: &[("space_id", ID), ("account_id", ACCOUNT_ID)],
        // what a shared space was shown of the account's front, and every view of a space it
        // owned (the space goes with it); a purged front op takes the author's rows (D-461)
        erase: Erase::Rules(&[
            Rule {
                targets: ACCOUNT,
                sql: "DELETE FROM space_front_view WHERE account_id = ?1
                        OR space_id IN (SELECT id FROM space WHERE owner_account_id = ?1)",
            },
            Rule {
                targets: &[TargetKind::Op],
                sql: "DELETE FROM space_front_view WHERE account_id IN (SELECT id FROM temp.purge_front_author)",
            },
        ]),
        unreached: &[
            (
                TargetKind::Message,
                "a message target names no member, state or front, so no space's view holds one",
            ),
            (TargetKind::NeverAppliedHeldOp, NEVER_SHOWN),
        ],
        export: None,
    },
    Table {
        name: "access_notice",
        content: &[],
        plain: &[("account_id", ACCOUNT_ID), ("channel_id", ID), ("space_id", ID), ("kind", "gone or back")],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM access_notice WHERE account_id = ?1" }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "scope_access",
        content: &[],
        plain: &[("account_id", ACCOUNT_ID), ("scope", "a scope name")],
        erase: Erase::Rules(&[Rule {
            targets: ACCOUNT,
            sql: crate::access::scope::ERASE_ACCOUNT_SQL,
        }]),
        unreached: &[],
        export: None,
    },
    Table {
        name: "blob",
        content: &["hash"],
        plain: &[("mime", "a media type"), ("uploaded_by", ACCOUNT_ID)],
        erase: Erase::Elsewhere("purge::drop_unused_blob, after the commit (file ownership: blobs.rs)"),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "a front or remap op names no file, and one that does is not deleted"),
            (
                TargetKind::Op,
                "the row goes with its file through purge::drop_unused_blob, the one \"may this stored file go\" rule",
            ),
            (
                TargetKind::Message,
                "the row goes with its file through purge::drop_unused_blob, the one \"may this stored file go\" rule",
            ),
            (
                TargetKind::Account,
                "the row goes with its file through purge::drop_unused_blob, the one \"may this stored file go\" rule",
            ),
        ],
        export: None,
    },
    Table {
        name: "blob_holder",
        content: &["hash"],
        plain: &[("account_id", ACCOUNT_ID)],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM blob_holder WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "a front or remap op names no file, and one that does is not deleted"),
            (
                TargetKind::Op,
                "a surviving holder's row keeps the hash: its proof is why the file is kept (D-456, D1 round 7 H1)",
            ),
            (
                TargetKind::Message,
                "a surviving holder's row keeps the hash: its proof is why the file is kept (D-456, D1 round 7 H1)",
            ),
        ],
        export: None,
    },
    Table {
        name: "blob_upload",
        content: &["hash"],
        plain: &[("account_id", ACCOUNT_ID), ("mime", "a media type"), ("state", "the upload's step")],
        // An unfinished upload is the account's: its rows, its reservation and its part files go
        // with it. The files are inventoried from these rows before they are erased
        // (`blobs::upload_inventory`) and removed after the commit.
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM blob_upload WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "deleting a held change erases no upload state"),
            (TargetKind::Op, "an op purge erases no upload state; every purge's file phase takes the upload lock after its commit"),
            (TargetKind::Message, "a message purge erases no upload state; every purge's file phase takes the upload lock after its commit"),
        ],
        export: None,
    },
    Table {
        name: "blob_promotion",
        content: &["hash"],
        plain: &[("account_id", ACCOUNT_ID), ("mime", "a media type")],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM blob_promotion WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "deleting a held change erases no upload state"),
            (TargetKind::Op, "an op purge erases no upload state; every purge's file phase takes the upload lock after its commit"),
            (TargetKind::Message, "a message purge erases no upload state; every purge's file phase takes the upload lock after its commit"),
        ],
        export: None,
    },
    Table {
        name: "blob_cleanup",
        content: &["hash", "name"],
        plain: &[("account_id", ACCOUNT_ID)],
        // A part file whose unlink failed, kept for the expiry sweep. A purge records the purged
        // account's parts here in its own transaction and removes them after it (a file that will
        // not unlink yet stays for the sweep) - deleting these rows would leak the file.
        erase: Erase::Elsewhere("purge::run records and removes the target's parts; a stuck one is the sweep's"),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "a cleanup record is a file to unlink; its rows are the sweep's, not a rule's"),
            (TargetKind::Op, "a cleanup record is a file to unlink; its rows are the sweep's, not a rule's"),
            (TargetKind::Message, "a cleanup record is a file to unlink; its rows are the sweep's, not a rule's"),
            (
                TargetKind::Account,
                "a cleanup record is a file to unlink; its rows are the sweep's, and deleting them would leak the file",
            ),
        ],
        export: None,
    },
    Table {
        name: "account_operator",
        content: &["suspend_reason"],
        plain: &[
            ("account_id", ACCOUNT_ID),
            ("suspended_at", "when the account was suspended"),
            ("quota_bytes", "a file quota"),
            ("quota_set_at", "when the quota was written"),
        ],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM account_operator WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "operator records are about the account, not one op"),
            (TargetKind::Op, "operator records are about the account, not one op"),
            (TargetKind::Message, "operator records are about the account, not one message"),
        ],
        export: None,
    },
    Table {
        name: "operator_log",
        content: &["detail"],
        plain: &[("account_id", ACCOUNT_ID), ("action", "the operator action's name")],
        // What the operator did to the account, with the reason: it names the account and the
        // reason may name what was purged, so it goes with the account.
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM operator_log WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "what the operator did to the account is about the account, not one op"),
            (TargetKind::Op, "what the operator did to the account is about the account, not one op"),
            (TargetKind::Message, "what the operator did to the account is about the account, not one message"),
        ],
        export: None,
    },
    Table {
        name: "device",
        content: &["name", "push_endpoint", "push_p256dh", "push_auth"],
        plain: &[
            ("id", ID),
            ("account_id", ACCOUNT_ID),
            ("short_id", ID),
            ("platform", "the platform's name"),
            ("public_key", "the device's public key"),
            // E2a (ENCRYPTION §4.1)
            ("seal_key", "the device's seal key: a public key"),
            ("seal_alg", "the seal key's algorithm name (D-504)"),
            ("seal_sig", "a signature by the device key over the seal key"),
            ("approve", "a comparison tag the account's other devices read; not secret by design (§4.9)"),
            ("caps", "capability names the device stated in its latest hello"),
        ],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM device WHERE account_id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "a device belongs to its account; deleting a held change leaves it"),
            (TargetKind::Op, "a device belongs to its account; purging one op leaves it"),
            (TargetKind::Message, "a device belongs to its account; purging one message leaves it"),
        ],
        export: Some("account_id=?1"),
    },
    Table {
        name: "account",
        content: &["handle", "display_name", "avatar_blob", "settings"],
        plain: &[
            ("id", ID),
            ("kind", "the account kind"),
            ("clocks", CLOCKS),
            // E2a (ENCRYPTION §9.1)
            ("sealed_at", "a clock: when the account's first root was applied"),
            ("needs", "the capability names a device must state to write (`seal1`)"),
        ],
        erase: Erase::Rules(&[Rule { targets: ACCOUNT, sql: "DELETE FROM account WHERE id = ?1" }]),
        unreached: &[
            (TargetKind::NeverAppliedHeldOp, "the account stays; only the held change's content goes"),
            (
                TargetKind::Op,
                "the author account stays when one of its ops is purged; only the op's content goes",
            ),
            (
                TargetKind::Message,
                "the authors stay when a message is purged; only the message's content goes",
            ),
        ],
        export: Some("id=?1"),
    },
    Table {
        name: "server_meta",
        content: &[],
        plain: &[
            ("key", "a setting's name"),
            (
                "value",
                "server settings and counters: instance id, epoch, schema version, projection version, \
                 since which op number held review has run (held_activated_seq), its pause (held_paused), \
                 VAPID key, last error, and the identity cache's generation token (ACCESS-0, D-448) \
                 (no content); legacy keys \
                 from the parked offsite uploader (D-466) - `offsite_receipts`, \
                 `offsite_last_failure_at`, `offsite_last_failure_kind` and `offsite_publishing_since` - keep \
                 only object keys, sizes, digests and times, and a purge clears them; obsolete \
                 integration-era shared-pool keys are forgotten on start (D-515); \
                 `branch_id` and `restored_from_branch` are random ids a \
                 restore writes (the history branch the database is on, and the one it was restored \
                 from: round 7 item 2, D-466); `key_records_after_seq` is the last op number stored before \
                 key records were checked (E2a); `remap_unpack_waits` names the remaps whose plan is still to \
                 be unpacked, by op and account id (D-548); \
                 `access_notice_at` is the time the last notice of a lost chat was given (D-453); \
                 `held_erase_audit` holds the deleted held changes that `purge.log` does not have yet, by op id, \
                 seq and account id (D-262); `held_erase_deny:<op id>` names a held change that was deleted for \
                 good after the backup this database was restored from, and holds its account id",
            ),
        ],
        // D-466: the offsite uploader is parked, but a database from a build that ran it may still
        // keep its receipts and failure record (they name copies of what a purge erases). Any purge
        // clears them, so an old receipt cannot outlive the content it describes.
        erase: Erase::Rules(&[Rule {
            targets: EVERY,
            sql: "DELETE FROM server_meta WHERE key IN ('offsite_receipts', 'offsite_last_failure_at', \
                  'offsite_last_failure_kind', 'offsite_publishing_since')",
        }]),
        unreached: &[],
        export: None,
    },
];

/// Columns a rebuild derives from the log in a table that is no projection: the rebuild resets them
/// before it replays, and a restore's check compares them by row key (`backup::compare_rebuild`).
/// `account`: the sealed state its roots give it (E2a, `accounts::reset_sealed`, `mark_sealed`).
pub const DERIVED_COLUMNS: &[(&str, &str)] = &[("account", "id, sealed_at, needs")];

/// The full-text search indexes: virtual tables (with their shadow tables) the rebuild drops
/// and makes again.
pub const SEARCH: &[&str] = &["message_fts", "post_fts"];

/// SQLite's own statistics tables. They are not user tables, but `sqlite_stat4` keeps sampled index
/// keys (an account handle, a custom emoji name) and `VACUUM INTO` copies them, so a purge clears
/// them in its transaction (round 2 L3).
pub const STATISTICS: &[&str] = &["sqlite_stat1", "sqlite_stat4"];

/// Clear SQLite's statistics tables when they exist. `PRAGMA optimize` (run by `chorus-server
/// migrate`) fills them, and they are the one place outside the schema a value can sit in a form no
/// erase rule reaches.
pub fn clear_statistics(conn: &Connection) -> anyhow::Result<()> {
    for table in STATISTICS {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [table],
            |r| r.get(0),
        )?;
        if exists {
            conn.execute(&format!("DELETE FROM {table}"), [])?;
        }
    }
    Ok(())
}

/// Every projection of the op log (cleared and replayed by `project::rebuild`).
pub fn projections() -> &'static [&'static str] {
    crate::project::DERIVED
}

/// Projection content a purge deliberately does not reach, with the decision that settles it
/// (D-443: declared here, not only in a review). Quotes and forwards are the quoter's own copy of
/// what they quoted (D-048): purging A's message does not rewrite B's message, so B's `quote` and
/// `forward_snapshot` keep its text (D-460).
pub const OUT_OF_REACH: &[(&str, &str, &str)] = &[
    ("message", "quote", "another account's quotation is the quoter's own copy (D-048, D-460)"),
    ("message", "forward_snapshot", "a forwarded copy is the forwarder's own message (D-048, D-460)"),
];

/// Is `table` declared here (a [`Table`], a projection, a search index or one of its shadows)?
pub fn declared(table: &str) -> bool {
    TABLES.iter().any(|t| t.name == table)
        || projections().contains(&table)
        || SEARCH.iter().any(|s| table == *s || table.strip_prefix(s).is_some_and(|r| r.starts_with('_')))
        || STATISTICS.contains(&table)
}

// ─── files and directories ───────────────────────────────────────────────────────────────────

/// Which paths a [`Location`] covers.
pub enum Shape {
    /// The file itself and the named siblings (`<file><suffix>`).
    File(&'static [&'static str]),
    /// Everything under the directory.
    Tree,
    /// Files directly in the directory whose names end with one of these.
    Files(&'static [&'static str]),
    /// Subdirectories directly in the directory (and all under them).
    Dirs,
    /// Entries directly in the directory whose names start with this.
    Named(&'static str),
    /// An owner-private scratch tree named with its prefix and 16 lowercase hex digits.
    Scratch(&'static str),
    /// A snapshot tree named by the backup protocol's parser.
    SnapshotDirectory(fn(&str) -> bool),
}

/// How a purge erases what a location holds.
pub enum FileErase {
    /// The database: after the purge commits it is rewritten whole (`VACUUM`) and its WAL
    /// emptied, so no free page or old frame keeps an erased row (D-457).
    Scrub,
    /// Export bundles of every account that wrote a purged op (D-458): the job rows are expired
    /// in the transaction, their files removed after (`export_job::sweep`).
    Bundles,
    /// Exports the operator wrote with `chorus-server export` into the default place
    /// (`exports/<account>-<ms>-<hex>/`): those of every account that wrote a purged op, and every one that is not
    /// finished (`exports/.unfinished-export-<hex>/`), with the working database of a SQLite one.
    CliExports,
    /// Short-lived working copies: all removed (an export reading one fails and can be asked
    /// for again).
    Scratch,
    /// Erased by the code that owns it (named).
    Elsewhere(&'static str),
    /// A purge does not reach it, and why.
    OutOfReach(&'static str),
    /// It holds no user content, and why.
    NoContent(&'static str),
}

/// What a backup does with a location.
pub enum InBackup {
    /// Copied as a consistent, compacted copy (`db::backup_to`).
    Database,
    /// The complete files the database copy names, by hash.
    Blobs,
    No(&'static str),
}

pub struct Location {
    pub name: &'static str,
    /// Where it is for this configuration; `None` for places outside the data and backup
    /// directories (described, not walked).
    pub path: Option<fn(&Config) -> PathBuf>,
    pub shape: Shape,
    pub erase: FileErase,
    pub backup: InBackup,
}

fn database(cfg: &Config) -> PathBuf {
    cfg.db_path()
}
fn blobs(cfg: &Config) -> PathBuf {
    cfg.blob_dir()
}
fn exports_dir(cfg: &Config) -> PathBuf {
    crate::export_job::dir(cfg)
}
fn export_work(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join("export-work")
}
fn purge_log(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join("purge.log")
}
/// What a restore told the operator, in the directory it made.
pub const RESTORE_REPORT: &str = "restore-report.txt";
fn restore_report(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join(RESTORE_REPORT)
}
fn upload_lock(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join(crate::blobs::UploadPurgeGuard::FILE)
}
fn purge_finish_lock(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join(crate::blobs::PurgeFinishGuard::FILE)
}
fn server_lock(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join(crate::server_lock::FILE)
}
fn tls(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join("tls")
}
fn backups(cfg: &Config) -> PathBuf {
    cfg.backup_dir()
}
fn rotation_work(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.clone()
}
fn old_data_dir(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new(".")).to_path_buf()
}
fn rebuild_files(cfg: &Config) -> PathBuf {
    cfg.db_path().with_extension("db.rebuild")
}

const NOT_KEPT: &str = "a copy made for its account on request; asked for again after a restore";
const BEFORE: &str =
    "copies made before a purge keep its content until rotation removes them (D-053); a purge never writes them";

/// Every place on disk the server keeps something, in the order a backup takes them.
pub const FILES: &[Location] = &[
    Location {
        name: "database",
        path: Some(database),
        shape: Shape::File(&["-wal", "-shm"]),
        erase: FileErase::Scrub,
        backup: InBackup::Database,
    },
    Location {
        name: "files (attachments, avatars, emoji; uploads in progress)",
        path: Some(blobs),
        shape: Shape::Tree,
        erase: FileErase::Elsewhere("purge::drop_unused_blob; partial uploads: blobs.rs"),
        backup: InBackup::Blobs,
    },
    Location {
        name: "export bundles",
        path: Some(exports_dir),
        shape: Shape::Files(&[".zip", ".zip.part"]),
        erase: FileErase::Bundles,
        backup: InBackup::No(NOT_KEPT),
    },
    Location {
        name: "CLI exports",
        path: Some(exports_dir),
        shape: Shape::Dirs,
        erase: FileErase::CliExports,
        backup: InBackup::No(NOT_KEPT),
    },
    Location {
        name: "CLI exports elsewhere",
        path: None,
        shape: Shape::Named(crate::exports::UNFINISHED),
        erase: FileErase::OutOfReach(
            "`chorus-server export --to <dir>` writes where the operator says, first into an owner-only .unfinished-export-<id>/ beside <dir>; the command names that folder before it writes and removes it unless it is killed; what it wrote is the operator's to delete",
        ),
        backup: InBackup::No("the operator's own copy"),
    },
    Location {
        name: "export scratch",
        path: Some(export_work),
        shape: Shape::Tree,
        erase: FileErase::Scratch,
        backup: InBackup::No("working copies of an app's SQLite export being made"),
    },
    Location {
        name: "upload/purge lock",
        path: Some(upload_lock),
        shape: Shape::File(&[]),
        erase: FileErase::NoContent(
            "an empty cross-process lock; every upload shares it, and every purge's file phase holds it exclusively",
        ),
        backup: InBackup::No("made again on start"),
    },
    Location {
        name: "purge finisher lock",
        path: Some(purge_finish_lock),
        shape: Shape::File(&[]),
        erase: FileErase::NoContent(
            "an empty cross-process lock: one finisher of a committed purge's record at a time",
        ),
        backup: InBackup::No("made again when a purge finishes"),
    },
    Location {
        name: "server lock",
        path: Some(server_lock),
        shape: Shape::File(&[]),
        erase: FileErase::NoContent("an empty advisory lock: the running server holds it, the purge CLI asks it"),
        backup: InBackup::No("made again on start"),
    },
    Location {
        name: "purge log",
        path: Some(purge_log),
        shape: Shape::File(&[]),
        erase: FileErase::NoContent(
            "what was asked, op ids and file hashes, and the op ids of a purge a restore found unfinished: the audit D-053 keeps",
        ),
        backup: InBackup::No("an audit beside the data"),
    },
    Location {
        name: "restore report",
        path: Some(restore_report),
        shape: Shape::File(&[]),
        erase: FileErase::NoContent("what the restore that made this directory told the operator: op ids and run ids"),
        backup: InBackup::No("about the restore, not the data"),
    },
    Location {
        name: "TLS certificate",
        path: Some(tls),
        shape: Shape::Tree,
        erase: FileErase::NoContent("the server's own certificate and key (Chorus Home)"),
        backup: InBackup::No("made again on start"),
    },
    Location {
        name: "rebuild in progress",
        path: Some(rebuild_files),
        shape: Shape::File(&["-journal"]),
        erase: FileErase::OutOfReach(
            "exists only while `chorus-server rebuild` holds the database locked; no purge runs then",
        ),
        backup: InBackup::No("temporary"),
    },
    Location {
        name: "database set aside by a rebuild",
        path: Some(rotation_work),
        shape: Shape::Named("chorus.db.before-rebuild"),
        erase: FileErase::OutOfReach(
            "an interrupted swap's `chorus.db.before-rebuild` is put back before a purge opens the database, \
             while archived `chorus.db.before-rebuild-<ms>` copies keep pre-purge content until the operator \
             deletes them; the purge command counts them",
        ),
        backup: InBackup::No("temporary while a swap runs, or kept aside after an interrupted swap until deleted"),
    },
    Location {
        name: "backup snapshots",
        path: Some(backups),
        shape: Shape::Named("chorus-"),
        // each holds its own chorus.db, manifest.json, verified.json and blobs/ (hard links to the
        // same bytes where the filesystem allows; D-515): an attachment's bytes leave the disk with
        // the last snapshot that links them
        erase: FileErase::OutOfReach(BEFORE),
        backup: InBackup::No("it is the backup"),
    },
    Location {
        name: "backup directory marker",
        path: Some(backups),
        shape: Shape::Named(crate::backup::MARKER),
        erase: FileErase::NoContent(
            "a format number and a random folder id: marks a directory Chorus keeps backups in",
        ),
        backup: InBackup::No("made again by the next backup"),
    },
    Location {
        name: "backup directory lock",
        path: Some(backups),
        shape: Shape::Named(crate::backup::LOCK),
        erase: FileErase::NoContent("an empty lock file: every change in the backup directory holds it (D-515)"),
        backup: InBackup::No("made again when needed"),
    },
    Location {
        name: "backup restore record",
        path: Some(backups),
        shape: Shape::Named(crate::backup::RESTORES),
        erase: FileErase::NoContent(
            "one appended JSON line per restore from a snapshot in this directory: when, the new history branch's random id, the branch it was restored from and the snapshot's name - ids and times only (round 7 item 2, D-466); it tells the owner why copies from before a restore stay until they remove them",
        ),
        backup: InBackup::No("a record beside the backups"),
    },
    Location {
        name: "backup being written",
        path: Some(backups),
        shape: Shape::Named(crate::backup::STAGING),
        erase: FileErase::OutOfReach(
            "a snapshot or pre-migration copy being written (.staging-…): published by one rename once whole and checked; what an interrupted run left is removed the next time the directory's lock is taken, and the purge command counts it with the copies that predate a purge",
        ),
        backup: InBackup::No("it is a backup in progress"),
    },
    Location {
        name: "backup being removed",
        path: Some(backups),
        shape: Shape::Named(crate::backup::DELETING),
        erase: FileErase::OutOfReach(
            "a snapshot rotation has decided to remove (.deleting-…): removed at once, or the next time the directory's lock is taken; the purge command counts it",
        ),
        backup: InBackup::No("it is a backup being removed"),
    },
    Location {
        name: "older build's parked snapshot copies",
        path: Some(backups),
        shape: Shape::SnapshotDirectory(crate::backup::is_legacy_recovery_name),
        erase: FileErase::OutOfReach(
            "a snapshot copy an integration-era build parked (.retiring-…, .unfinished-chorus-…): never removed automatically - the owner checks and deletes it; its manifest keeps its attachments in the old shared pool, and the purge command counts it",
        ),
        backup: InBackup::No("it holds a previously captured copy"),
    },
    Location {
        name: "older build's shared attachment pool",
        path: Some(backups),
        shape: Shape::Named(crate::backup::BLOB_POOL),
        erase: FileErase::OutOfReach(
            "the legacy shared blobs directory beside the snapshots, written by builds before D-515: a file stays only while a snapshot without its own blobs directory (an older build's), or a snapshot in a folder the owner made (that folder, or one level down) without its own copy, names it; rotation removes the other Chorus attachment files (blobs/<aa>/<bb>/<sha256>), and the pool once it is empty. A missing or unreadable manifest of such a snapshot stops the sweep, and files of any other shape are left in place. Snapshots this build writes hard-link what they take from it, so its removal frees no bytes they still hold",
        ),
        backup: InBackup::No("it is the backup"),
    },
    Location {
        name: "pre-migration snapshots",
        path: Some(backups),
        shape: Shape::Named(crate::backup::PRE_MIGRATION),
        erase: FileErase::OutOfReach(
            "taken before a migration and rotated to the newest two per installation once a snapshot on the current schema exists (D-457); a purge refuses an unmigrated database (D-458)",
        ),
        backup: InBackup::No("it is a backup"),
    },
    Location {
        name: "pre-migration copy state",
        path: Some(backups),
        shape: Shape::Named(crate::backup::PRE_MIGRATION_META),
        erase: FileErase::NoContent(
            "size, mtime, schema/projection version and op count of the live database when the last pre-migration copy was taken so repeated failed starts reuse it (no user content)",
        ),
        backup: InBackup::No("made again on the next pre-migration copy"),
    },
    Location {
        name: "older build's restore check",
        path: Some(backups),
        shape: Shape::Named(crate::private_fs::RESTORE_SCRATCH),
        erase: FileErase::OutOfReach(
            "owner-only chorus-restore-<id>/ an integration-era Windows writer left in the backup directory: removed when the directory's lock is taken once it is a day old, and the purge command counts it with the copies that predate a purge",
        ),
        backup: InBackup::No("a working copy of a backup"),
    },
    Location {
        name: "backup verification scratch",
        path: Some(rotation_work),
        shape: Shape::Scratch(crate::private_fs::RESTORE_SCRATCH),
        erase: FileErase::OutOfReach(
            "the owner-only chorus-restore-<id>/ under the server data directory where a backup and rotation run the restore's check on a staged copy: removed by the run, reported by purge, and swept by a later check after a day",
        ),
        backup: InBackup::No("temporary verification of a backup"),
    },
    Location {
        name: "catch-up spools",
        path: None,
        shape: Shape::Tree,
        erase: FileErase::OutOfReach(
            "unlinked temporary files holding a page of ops for one socket; gone when it closes, like ops a device already synced",
        ),
        backup: InBackup::No("temporary"),
    },
    Location {
        name: "server logs",
        path: None,
        shape: Shape::Tree,
        erase: FileErase::NoContent(
            "Chorus Home's chorus.log beside chorus.toml, and journald on a Linux service: no handler logs a payload, and FCM logs only Google's reply (round 2 L3)",
        ),
        backup: InBackup::No("an operational log beside the data"),
    },
    Location {
        name: "data directory left by install.sh --replace-data",
        path: Some(old_data_dir),
        shape: Shape::Named("data.before-import-"),
        erase: FileErase::OutOfReach(
            "`deploy/linux/install.sh --replace-data` moves the old directory beside the new one and keeps it for good, with its WAL and free pages; the operator deletes it (OPS §5), no purge can",
        ),
        backup: InBackup::No("the previous install's data"),
    },
    Location {
        name: "recovery scratch",
        path: None,
        shape: Shape::Named("chorus-restore-"),
        erase: FileErase::OutOfReach(
            "owner-only chorus-restore-<id>/ (the restore's staged copy) in the destination's parent, wherever the owner runs it; the run removes it, and the next restore in that directory removes one an interrupted run left once it is a day old (OPS §5). Legacy, kept until the owner deletes it (D-466): a `chorus-offsite-<id>/` an older build's offsite check or restore left in its --work directory",
        ),
        backup: InBackup::No("a working copy of a backup"),
    },
    Location {
        name: "installer import staging",
        path: Some(old_data_dir),
        shape: Shape::Named("import-work"),
        erase: FileErase::OutOfReach(
            "`deploy/linux/install.sh --import` copies the snapshot to import-work/in and restores it to import-work/restored (0700, the chorus user); install.sh removes it when the import ends, on any exit, and a leftover at its next start; only a run stopped between its two moves of the data directories leaves it, with import-swap beside it, and the next run says what to do",
        ),
        backup: InBackup::No("a copy of a backup being imported"),
    },
    Location {
        name: "installer packing stage",
        path: None,
        shape: Shape::Tree,
        erase: FileErase::OutOfReach(
            "`scripts/pack-linux.ps1 -WithData` writes a plaintext snapshot to the bundle's import/ while packing, on the packing machine; the script removes it once the bundle exists (a failed run leaves it for the operator)",
        ),
        backup: InBackup::No("it is a backup"),
    },
    Location {
        name: "installer bundle",
        path: None,
        shape: Shape::Tree,
        erase: FileErase::OutOfReach(
            "the chorus-linux-<version>.tar.gz the operator carries to the server holds the same plaintext snapshot with -WithData; the operator keeps it and deletes it themselves, outside any automatic deletion",
        ),
        backup: InBackup::No("it is a backup"),
    },
    Location {
        name: "installer import input",
        path: None,
        shape: Shape::Named("import"),
        erase: FileErase::OutOfReach(
            "`deploy/linux/install.sh --import` reads the snapshot from import/ beside the unpacked bundle; it copies it into import-work/in (owner-only) and never deletes this operator-held copy: delete the unpacked bundle after a successful import",
        ),
        backup: InBackup::No("it is a backup"),
    },
    Location {
        name: "in-memory copies (webhook retries, socket queues)",
        path: None,
        shape: Shape::Tree,
        erase: FileErase::OutOfReach(
            "the webhook retry queue keeps a body for about 14 h and per-socket queues hold a page of ops until delivered or the socket closes; like the catch-up spools, a purge reaches neither",
        ),
        backup: InBackup::No("in memory"),
    },
];

impl Location {
    /// Does this location cover `path` (for this configuration)?
    pub fn covers(&self, cfg: &Config, path: &Path) -> bool {
        let Some(at) = self.path.map(|f| f(cfg)) else { return false };
        match self.shape {
            Shape::File(siblings) => {
                path == at || siblings.iter().any(|s| path == PathBuf::from(format!("{}{s}", at.display())).as_path())
            }
            Shape::Tree => path.starts_with(&at) && path != at,
            Shape::Files(suffixes) => {
                path.parent() == Some(at.as_path())
                    && path.is_file()
                    && path.file_name().is_some_and(|n| suffixes.iter().any(|s| n.to_string_lossy().ends_with(s)))
            }
            Shape::Dirs => path.strip_prefix(&at).ok().and_then(|r| r.components().next()).is_some_and(|first| {
                let top = at.join(first);
                top.is_dir()
            }),
            Shape::Scratch(prefix) => path
                .strip_prefix(&at)
                .ok()
                .and_then(|r| r.components().next())
                .and_then(|entry| entry.as_os_str().to_str())
                .is_some_and(|name| crate::private_fs::is_scratch_name(prefix, name)),
            Shape::SnapshotDirectory(matches) => path
                .strip_prefix(&at)
                .ok()
                .and_then(|r| r.components().next())
                .and_then(|entry| entry.as_os_str().to_str())
                .is_some_and(matches),
            Shape::Named(prefix) => path
                .strip_prefix(&at)
                .ok()
                .and_then(|r| r.components().next())
                .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with(prefix)),
        }
    }
}

// ─── what a purge runs ───────────────────────────────────────────────────────────────────────

/// The purge's temp tables, empty.
fn clear_selection(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE IF NOT EXISTS purge_op(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_entity(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_author(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_front_author(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_member(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_member_name(name TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_member_message(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_member_post(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_member_nudge(id TEXT PRIMARY KEY);
         CREATE TEMP TABLE IF NOT EXISTS purge_author_space(id TEXT PRIMARY KEY);
         CREATE TEMP VIEW IF NOT EXISTS purge_surviving_op AS
             SELECT * FROM op WHERE id NOT IN (SELECT id FROM temp.purge_op) AND NOT {};
         DELETE FROM temp.purge_op; DELETE FROM temp.purge_entity; DELETE FROM temp.purge_author;
         DELETE FROM temp.purge_front_author; DELETE FROM temp.purge_member; DELETE FROM temp.purge_member_name;
         DELETE FROM temp.purge_member_message; DELETE FROM temp.purge_member_post;
         DELETE FROM temp.purge_member_nudge; DELETE FROM temp.purge_author_space;",
        is_purged_sql("op")
    ))?;
    Ok(())
}

/// [`select`] for [`TargetKind::NeverAppliedHeldOp`]: the op and its account, which is all its rules read. It
/// runs in a person's push, under the write lock, so it looks for nothing else.
pub fn select_held(conn: &Connection, op: &str, account: &str) -> anyhow::Result<()> {
    clear_selection(conn)?;
    conn.execute("INSERT INTO temp.purge_op(id) VALUES (?1)", [op])?;
    conn.execute("INSERT INTO temp.purge_author(id) VALUES (?1)", [account])?;
    Ok(())
}

/// Fill the purge's temp tables (see [`Rule`]) from the op ids it rewrites. Run before the
/// rewrite, in the purge transaction.
pub fn select(conn: &Connection, ids: &[String], account: Option<&str>) -> anyhow::Result<()> {
    clear_selection(conn)?;
    {
        let mut st = conn.prepare("INSERT OR IGNORE INTO temp.purge_op(id) VALUES (?1)")?;
        for id in ids {
            st.execute([id])?;
        }
    }
    // what the ops created (their own content), not what they pointed at: a purged reaction
    // takes its own notification, not the message's. The kinds are the catalogue's creates and
    // appends - `message.send`, `message.forward`, every `*.create`, `post.attachment` - so a new
    // kind cannot be forgotten here (D-443; round 2 L2).
    let created: Vec<&str> =
        chorus_core::op::CATALOGUE.iter().filter(|k| chorus_core::op::creates_kind(k.kind)).map(|k| k.kind).collect();
    let marks = vec!["?"; created.len()].join(",");
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO temp.purge_entity(id) SELECT entity_id FROM op
             WHERE id IN (SELECT id FROM temp.purge_op) AND entity_id IS NOT NULL AND kind IN ({marks})"
        ),
        rusqlite::params_from_iter(created.iter()),
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_author(id) SELECT account_id FROM op
         WHERE id IN (SELECT id FROM temp.purge_op) AND account_id IS NOT NULL",
        [],
    )?;
    if let Some(a) = account {
        conn.execute("INSERT OR IGNORE INTO temp.purge_author(id) VALUES (?1)", [a])?;
    }
    // Whose snapshots of a member, a state or a front a follower's views and switch notifications
    // hold (D-461). The kinds come from the catalogue, not a kind-name pattern (D-443).
    let kinds = front_facing_kinds();
    let marks = vec!["?"; kinds.len()].join(",");
    let mut st = conn.prepare(&format!(
        "SELECT DISTINCT account_id FROM op
         WHERE id IN (SELECT id FROM temp.purge_op) AND account_id IS NOT NULL AND kind IN ({marks})"
    ))?;
    let accounts: Vec<String> =
        st.query_map(rusqlite::params_from_iter(kinds.iter()), |r| r.get(0))?.collect::<Result<_, _>>()?;
    {
        let mut put = conn.prepare("INSERT OR IGNORE INTO temp.purge_front_author(id) VALUES (?1)")?;
        for a in accounts {
            put.execute([a])?;
        }
    }
    // A member's state note (D-138) is snapshotted into followers' front views and switch
    // notifications, and no front-facing kind names `pref`: the note's author counts as a front
    // author too (round 3 finding 6).
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_front_author(id) SELECT account_id FROM op
          WHERE id IN (SELECT id FROM temp.purge_op) AND account_id IS NOT NULL AND kind = 'pref.set'
            AND json_valid(payload) AND json_extract(payload, '$.key') LIKE 'member_status:%'",
        [],
    )?;
    // The members a purge erases: notification rows name them by id (`member_id`) and a chat
    // notification's `sender` snapshots their name, which nothing else would take away (round 3
    // finding 6). The kinds come from the catalogue, not a kind-name pattern (D-443).
    let member_kinds: Vec<&str> =
        chorus_core::op::CATALOGUE.iter().filter(|k| k.table == "member").map(|k| k.kind).collect();
    let marks = vec!["?"; member_kinds.len()].join(",");
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO temp.purge_member(id) SELECT entity_id FROM op
              WHERE id IN (SELECT id FROM temp.purge_op) AND entity_id IS NOT NULL AND kind IN ({marks})"
        ),
        rusqlite::params_from_iter(member_kinds.iter()),
    )?;
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO temp.purge_member_name(name) SELECT n.value FROM op, json_each(op.payload) n
              WHERE op.id IN (SELECT id FROM temp.purge_op) AND op.kind IN ({marks}) AND json_valid(op.payload)
                AND n.key IN ('name', 'display_name') AND typeof(n.value) = 'text' AND n.value <> ''"
        ),
        rusqlite::params_from_iter(member_kinds.iter()),
    )?;
    // Round 4 finding 5: a chat, handover or post notification names a co-authored message or post
    // only by the message/post id, while its `sender`/`title` snapshot every author's name. Collect
    // those ids before the projections rebuild, so the notification rule can match by member id.
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_member_message(id)
         SELECT message_id FROM message_author WHERE member_id IN (SELECT id FROM temp.purge_member)
         UNION SELECT message_id FROM message_segment_author WHERE member_id IN (SELECT id FROM temp.purge_member)",
        [],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_member_post(id)
         SELECT post_id FROM post_author WHERE member_id IN (SELECT id FROM temp.purge_member)",
        [],
    )?;
    // Purge r5 finding 3: match `poll.nudge` notifications by exact member id on the source op so
    // prefix-shadowed titles (e.g. `"Kaitlyn nudged Kai"`) are cleared unambiguously.
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_member_nudge(id)
         SELECT id FROM op
         WHERE kind = 'poll.nudge' AND json_valid(payload)
           AND (json_extract(payload, '$.by_member_id') IN (SELECT id FROM temp.purge_member)
                OR (json_type(payload, '$.member_ids') = 'array'
                    AND EXISTS (SELECT 1 FROM json_each(payload, '$.member_ids')
                                WHERE value IN (SELECT id FROM temp.purge_member))))",
        [],
    )?;
    // The spaces whose name-only snapshots belong to the author (D-443, round 4 finding 5): an
    // account's own spaces and the spaces it is a present member of.
    conn.execute(
        "INSERT OR IGNORE INTO temp.purge_author_space(id)
         SELECT id FROM space WHERE owner_account_id IN (SELECT id FROM temp.purge_author)
         UNION SELECT space_id FROM space_member
                WHERE account_id IN (SELECT id FROM temp.purge_author) AND is_present",
        [],
    )?;
    Ok(())
}

/// The op kinds whose content followers see snapshotted in their front view, their history log and
/// their switch notifications: the catalogue's entries for the tables those copies are built from
/// (D-461). The one list of them, so a new member/state/front kind is covered by construction.
pub fn front_facing_kinds() -> Vec<&'static str> {
    chorus_core::op::CATALOGUE
        .iter()
        .filter(|k| matches!(k.table, "member" | "custom_state" | "switch" | "named_front" | "front_layer"))
        .map(|k| k.kind)
        .collect()
}

/// Erase the target's rows from every [`TABLES`] entry, in order, in the purge transaction
/// (after [`select`]). Projections are left to the rebuild that follows.
pub fn erase_rows(conn: &Connection, kind: TargetKind, account: Option<&str>, purged: &str) -> anyhow::Result<()> {
    for t in TABLES {
        erase_table(conn, t, kind, account, purged)?;
    }
    Ok(())
}

/// One entry's part of [`erase_rows`]; returns the rows it changed.
pub fn erase_table(
    conn: &Connection,
    t: &Table,
    kind: TargetKind,
    account: Option<&str>,
    purged: &str,
) -> anyhow::Result<usize> {
    let mut n = 0;
    match &t.erase {
        // nobody else was shown it, and it is no part of a thread: the marked tombstone keeps nothing
        Erase::OpLog if kind == TargetKind::NeverAppliedHeldOp => {
            n += conn.execute(
                &format!("UPDATE {} SET payload = ?1 WHERE id IN (SELECT id FROM temp.purge_op)", t.name),
                [purged],
            )?;
        }
        Erase::OpLog => {
            // The tombstone keeps the structural fields and nothing else (TOMBSTONE_KEYS). A
            // `visibility` is rebuilt as its mode alone: never `member_ids`, `bucket_ids` or a key
            // no rule validated (round 3 finding 2). A message whose payload omitted `visibility`
            // (the public default) writes `{"mode":"all"}` so its thread keeps the audience it had,
            // while a legacy bare `{"purged":true}` tombstone stays "unknown, so hidden".
            let keys = TOMBSTONE_KEYS.iter().map(|k| format!("'{k}'")).collect::<Vec<_>>().join(", ");
            let pref_key = chorus_core::op::PREF_TOMBSTONE_KEY;
            let object = "CASE WHEN json_valid(op.payload) AND json_type(op.payload) = 'object'
                               THEN op.payload ELSE '{}' END";
            let mode = "CASE WHEN json_valid(op.payload) AND json_type(op.payload, '$.visibility.mode') = 'text'
                           THEN json_extract(op.payload, '$.visibility.mode')
                         WHEN json_valid(op.payload) AND op.kind IN ('message.send', 'message.forward')
                           THEN 'all' END";
            // D-546: for `pref.set` tombstones only, keep the preference name (`key`, text only,
            // never its value) so only purges of `identity.holds_on` count as possible lost
            // activations. Never keep `key` on any other kind (e.g. `key.*`).
            n += conn.execute(
                &format!(
                    "UPDATE {} SET payload = json_patch(?1, json_patch(
                        coalesce((SELECT json_group_object(je.key, je.value) FROM json_each({object}) je
                                  WHERE (je.key IN ({keys}) AND je.key <> 'visibility')
                                     OR (op.kind = 'pref.set' AND je.key = '{pref_key}' AND je.type = 'text')), '{{}}'),
                        CASE WHEN {mode} IS NULL THEN '{{}}'
                             ELSE json_object('visibility', json_object('mode', {mode})) END))
                     WHERE id IN (SELECT id FROM temp.purge_op)",
                    t.name
                ),
                [purged],
            )?;
        }
        Erase::Rules(rules) => {
            for r in rules.iter().filter(|r| r.targets.contains(&kind)) {
                let mut st = conn.prepare(r.sql)?;
                n += if st.parameter_count() == 0 { st.execute([])? } else { st.execute([account])? };
            }
        }
        Erase::Elsewhere(_) => {}
    }
    Ok(n)
}

/// Does a purge of `kind` erase anything of `t` through [`erase_rows`]?
pub fn applies(t: &Table, kind: TargetKind) -> bool {
    match &t.erase {
        Erase::OpLog => true,
        Erase::Rules(rules) => rules.iter().any(|r| r.targets.contains(&kind)),
        Erase::Elsewhere(_) => false,
    }
}

/// The accounts that wrote a purged op (after [`select`]).
pub fn authors(conn: &Connection) -> anyhow::Result<Vec<String>> {
    let exists: bool = conn
        .query_row("SELECT 1 FROM temp.sqlite_master WHERE name = 'purge_author'", [], |_| Ok(true))
        .optional()?
        .unwrap_or(false);
    if !exists {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare("SELECT id FROM temp.purge_author ORDER BY id")?;
    Ok(st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

/// After the purge commits: erase what [`FILES`] holds for it outside the database (export
/// bundles, CLI exports and scratch copies of the accounts in `authors`). The database's own
/// scrub and the attachment files are the purge's last steps.
pub fn erase_files(cfg: &Config, conn: &Connection, authors: &[String]) -> anyhow::Result<()> {
    let all: Vec<(&str, Option<i64>)> = authors.iter().map(|a| (a.as_str(), None)).collect();
    erase_exports(cfg, conn, &all)?;
    clear_scratch(cfg)
}

/// The finished exports of `accounts`: bundles and CLI exports. With a time, a CLI export that was published after
/// it stays: it doesn't have what was deleted then ([`crate::exports::Export`]). One that is not published goes,
/// whoever's it is: a stop may have left it, and one that is still written says to run it again. A deletion in the app stops
/// here: a scratch copy has no account in its name, and on a running server it can be somebody else's
/// export. This account's own job is cancelled (`export_job`'s rule) and removes its copy when it ends.
pub fn erase_exports(cfg: &Config, conn: &Connection, accounts: &[(&str, Option<i64>)]) -> anyhow::Result<()> {
    for loc in FILES {
        let Some(at) = loc.path.map(|f| f(cfg)) else { continue };
        match loc.erase {
            FileErase::Bundles => {
                crate::export_job::sweep(conn, cfg)?;
            }
            FileErase::CliExports => {
                for name in folders_in(&at)? {
                    if name.starts_with(crate::exports::UNFINISHED) {
                        take_unfinished(&at, &name)?;
                        continue;
                    }
                    let of = |(account, until): &(&str, Option<i64>)| {
                        let Some(rest) = name.strip_prefix(account).and_then(|r| r.strip_prefix('-')) else {
                            return false;
                        };
                        let started = rest.split_once('-').and_then(|(ms, _)| ms.parse::<i64>().ok());
                        !matches!((started, until), (Some(started), Some(until)) if started > *until)
                    };
                    if accounts.iter().any(of) {
                        gone(std::fs::remove_dir_all(at.join(name)))?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The folders in `dir`. None if `dir` is not there; if it can't be told, that is an error: what must be removed
/// may be there.
fn folders_in(dir: &Path) -> anyhow::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("listing {}", dir.display()))?,
    };
    let mut out = Vec::new();
    for e in entries {
        let e = e.with_context(|| format!("listing {}", dir.display()))?;
        match std::fs::metadata(e.path()) {
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => {}
            is => {
                if is.with_context(|| format!("looking at {}", e.path().display()))?.is_dir() {
                    out.push(e.file_name().to_string_lossy().into_owned());
                }
            }
        }
    }
    Ok(out)
}

/// Remove an export that is not published. Its maker may be at work: the folder is taken from it in one move first,
/// so it can't publish what is half removed.
fn take_unfinished(dir: &Path, name: &str) -> anyhow::Result<()> {
    let mine = dir.join(format!("{}{:016x}", crate::exports::UNFINISHED, rand::random::<u64>()));
    match std::fs::rename(dir.join(name), &mine) {
        // published since, or given up
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        moved => {
            moved.with_context(|| format!("removing the unfinished export {name}"))?;
            gone(std::fs::remove_dir_all(mine))
        }
    }
}

fn gone(removed: std::io::Result<()>) -> anyhow::Result<()> {
    match removed {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Remove every scratch location's files (a purge; and at start, what a crash left).
pub fn clear_scratch(cfg: &Config) -> anyhow::Result<()> {
    for loc in FILES.iter().filter(|l| matches!(l.erase, FileErase::Scratch)) {
        if let Some(at) = loc.path.map(|f| f(cfg)) {
            clear(&at)?;
        }
    }
    Ok(())
}

fn clear(dir: &Path) -> anyhow::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
    for e in entries.flatten() {
        let p = e.path();
        let gone = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        if let Err(e) = gone
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table after every migration is declared, and every text or blob column of a
    /// non-projection table is either content or says why it is not.
    #[test]
    fn the_schema_holds_no_unregistered_user_content() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let tables: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut problems = Vec::new();
        for t in &tables {
            if !declared(t) {
                problems.push(format!("table {t} is not in data_locations (a projection, a search index or a Table)"));
                continue;
            }
            let Some(entry) = TABLES.iter().find(|e| e.name == t) else { continue };
            let cols: Vec<(String, String)> = c
                .prepare(&format!("SELECT name, upper(type) FROM pragma_table_xinfo('{t}')"))
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for (col, ty) in &cols {
                let texty = ty.is_empty()
                    || ty.contains("TEXT")
                    || ty.contains("CHAR")
                    || ty.contains("CLOB")
                    || ty.contains("BLOB");
                let known = entry.content.contains(&col.as_str()) || entry.plain.iter().any(|(p, _)| p == col);
                if texty && !known {
                    problems.push(format!("{t}.{col} ({ty}) is neither content nor a plain column with a reason"));
                }
            }
            for col in entry.content.iter().chain(entry.plain.iter().map(|(p, _)| p)) {
                if !cols.iter().any(|(c, _)| c == col) {
                    problems.push(format!("{t}.{col} is declared but not in the schema"));
                }
            }
        }
        for e in TABLES {
            if !tables.contains(&e.name.to_string()) {
                problems.push(format!("{} is declared but not in the schema", e.name));
            }
        }
        for p in projections() {
            if !tables.contains(&p.to_string()) {
                problems.push(format!("projection {p} is not in the schema"));
            }
        }
        // a projection column declared out of a purge's reach exists, and its reason is a decision
        for (table, column, reason) in OUT_OF_REACH {
            let present: bool = c
                .query_row(
                    &format!("SELECT count(*) FROM pragma_table_xinfo('{table}') WHERE name = '{column}'"),
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                > 0;
            if !present {
                problems.push(format!("{table}.{column} is declared out of reach but not in the schema"));
            }
            if !reason.contains("D-") {
                problems.push(format!("{table}.{column} says why it is out of reach but names no decision"));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// D-443 asks for a source-scan guard on each rule that has one home. D1 round 7 finding 2:
    /// "may the file at `<hash>` be removed now" is [`crate::blobs::destination_may_go`], and the
    /// account clauses over the four blob tables are written nowhere else; a new site that derives
    /// its own answer fails here (round 3 finding 7 tightened it: `purge.rs` re-derives nothing, and
    /// a sharded blob path is unlinked only in `blobs.rs`/`purge.rs`).
    #[test]
    fn the_destination_rule_is_answered_in_one_place() {
        let files: Vec<(String, String)> = sources()
            .into_iter()
            .map(|(path, text)| (path.file_name().unwrap_or_default().to_string_lossy().into_owned(), text))
            .collect();
        let problems = destination_rule_violations(&files);
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// The scanner above really catches a planted second site (round 3 finding 7): the guard is
    /// not just a test that always passes because a needle never matches.
    #[test]
    fn the_destination_rule_scan_catches_a_planted_violation() {
        let planted = vec![
            (
                "elsewhere.rs".to_string(),
                "conn.execute(\"DELETE FROM blob_upload WHERE hash = ?1\", [hash])?;\n\
                 conn.execute(\"DELETE FROM blob_promotion WHERE hash = ?1\", [hash])?;\n\
                 conn.execute(\"DELETE FROM blob_holder WHERE hash = ?1\", [hash])?;\n\
                 let no = \"SELECT 1 FROM blob_holder h WHERE h.hash = ?1\";\n\
                 let live = \"instr(payload, ?1)\";\n\
                 fs::remove_file(sharded(&cfg.blob_dir(), hash))?;\n"
                    .to_string(),
            ),
            ("blobs.rs".to_string(), "fs::remove_file(sharded(&root, hash))?;\n".to_string()),
        ];
        let problems = destination_rule_violations(&planted);
        for want in [
            "DELETE FROM blob_upload",
            "DELETE FROM blob_promotion",
            "DELETE FROM blob_holder",
            "re-derives the destination rule",
            "remove_file on a sharded path",
        ] {
            assert!(problems.iter().any(|p| p.contains(want)), "{want} was not caught: {problems:?}");
        }
        assert_eq!(problems.len(), 5, "one problem per planted site, and the owner is allowed: {problems:?}");
    }

    /// Round 4 finding 6: the scan catches a two-line or rustfmt-wrapped `sharded(...)` +
    /// `remove_file(...)`, not only both calls on one source line.
    #[test]
    fn the_destination_rule_scan_catches_a_two_line_unlink() {
        let planted = vec![
            (
                "elsewhere.rs".to_string(),
                "let p = crate::blobs::sharded(&cfg.blob_dir(), hash);\nfs::remove_file(&p)?;\n".to_string(),
            ),
            (
                "other.rs".to_string(),
                "fs::remove_file(\n    crate::blobs::sharded(&cfg.blob_dir(), hash),\n)?;\n".to_string(),
            ),
            ("blobs.rs".to_string(), "let p = sharded(&root, hash);\nremove_file(&p)?;\n".to_string()),
        ];
        let problems = destination_rule_violations(&planted);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("elsewhere.rs")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("other.rs")), "{problems:?}");
    }

    /// D-443 (D1 round 7 finding 2): the upload-state question - "what state is this upload in and
    /// how is it recovered" - is [`crate::blobs::UploadProbe::recovery`], read from
    /// `probe_upload`. No other module may re-derive the crash-after-the-rename predicate.
    #[test]
    fn the_upload_state_question_is_answered_in_one_place() {
        let mut problems = Vec::new();
        for (path, text) in sources() {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name == "blobs.rs" || name == "data_locations.rs" {
                continue;
            }
            for needle in ["PartState::Missing", "received >= ", "probe_upload("] {
                if text.contains(needle) {
                    problems.push(format!("{name}: re-derives the upload state ({needle})"));
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// Every non-test `.rs` under `crates/chorus-server/src`, with its text.
    fn sources() -> Vec<(std::path::PathBuf, String)> {
        fn is_external_test_module(path: &Path) -> bool {
            if path.file_name().and_then(|n| n.to_str()) != Some("tests.rs") {
                return false;
            }
            let Some(dir) = path.parent() else { return false };
            let mut candidates = vec![dir.join("mod.rs")];
            if let (Some(parent), Some(stem)) = (dir.parent(), dir.file_name().and_then(|n| n.to_str())) {
                candidates.push(parent.join(format!("{stem}.rs")));
            }
            candidates.into_iter().any(|p| {
                let Ok(raw) = std::fs::read_to_string(p) else { return false };
                let norm = raw.replace("\r\n", "\n");
                let lines: Vec<&str> = norm.lines().map(str::trim).collect();
                lines.iter().enumerate().any(|(i, l)| {
                    (*l == "mod tests;" || *l == "pub mod tests;")
                        && i > 0
                        && lines[..i]
                            .iter()
                            .rev()
                            .take_while(|p| p.is_empty() || p.starts_with("//") || p.starts_with("#["))
                            .any(|p| {
                                let c: String = p.chars().filter(|ch| !ch.is_whitespace()).collect();
                                c == "#[cfg(test)]" || c.starts_with("#[cfg(all(test,")
                            })
                })
            })
        }
        fn walk(dir: &Path, out: &mut Vec<(std::path::PathBuf, String)>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !is_external_test_module(&p) {
                    out.push((p.clone(), std::fs::read_to_string(&p).unwrap_or_default()));
                }
            }
        }
        let mut out = Vec::new();
        walk(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").as_path(), &mut out);
        out
    }

    /// The destination rule's source scan, over `(file name, text)` pairs: the account clauses over
    /// the four blob tables live in `blobs.rs` (and the purge's own deletes), and nothing else
    /// re-derives "who still needs these bytes" or unlinks a sharded blob path.
    fn destination_rule_violations(sources: &[(String, String)]) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, text) in sources {
            // the registry itself names the tables in its SQL; the scans are about other modules
            if name == "data_locations.rs" {
                continue;
            }
            for (needle, allowed) in [
                ("DELETE FROM blob_promotion", &["blobs.rs"][..]),
                ("DELETE FROM blob_holder", &["blobs.rs", "purge.rs"][..]),
                ("DELETE FROM blob WHERE", &["blobs.rs", "purge.rs"][..]),
                ("DELETE FROM blob_upload", &["blobs.rs"][..]),
            ] {
                if text.contains(needle) && !allowed.contains(&name.as_str()) {
                    problems.push(format!("{name}: {needle} outside {allowed:?}"));
                }
            }
            // a second "is there a live op naming the hash" / "does an account still claim it"
            if name != "blobs.rs"
                && (text.contains("instr(payload, ?1)")
                    || text.contains("uploaded_by NOT IN")
                    || text.contains("blob_holder h WHERE h.hash"))
            {
                problems.push(format!("{name}: re-derives the destination rule"));
            }
            // a second place that unlinks a sharded blob path, including the two-line and
            // rustfmt-wrapped forms (`let p = sharded(..)` then `remove_file(&p)`)
            if name != "blobs.rs" && name != "purge.rs" {
                let lines: Vec<&str> = text.lines().collect();
                let near_sharded = |i: usize| {
                    let end = (i + 3).min(lines.len());
                    lines[i.saturating_sub(2)..end].iter().any(|l| l.contains("sharded("))
                };
                if lines.iter().enumerate().any(|(i, l)| l.contains("remove_file(") && near_sharded(i)) {
                    problems.push(format!("{name}: remove_file on a sharded path outside blobs.rs"));
                }
            }
        }
        problems
    }

    /// D-466: offsite uploads are parked, so a bucket copy is no longer a location this build
    /// writes. What an older build could have left behind is still declared: the receipt and
    /// failure keys in `server_meta` (legacy, kept until purge) are cleared by every purge, so a
    /// receipt cannot outlive the content it describes.
    #[test]
    fn the_parked_offsite_uploads_leave_only_legacy_entries_that_a_purge_clears() {
        assert!(
            !FILES.iter().any(|loc| loc.name.contains("offsite")),
            "this build uploads nothing offsite (D-466), so no bucket location is declared"
        );
        let meta = TABLES.iter().find(|t| t.name == "server_meta").expect("server_meta is declared");
        assert!(meta.content.is_empty(), "a setting holds no message or post text");
        let described = meta.plain.iter().find(|(col, _)| *col == "value").map(|(_, what)| *what).unwrap_or("");
        for key in
            ["offsite_receipts", "offsite_last_failure_at", "offsite_last_failure_kind", "offsite_publishing_since"]
        {
            assert!(described.contains(key), "the legacy offsite key {key} is declared: {described}");
        }
        assert!(described.contains("legacy") && described.contains("D-466"), "{described}");
        for kind in EVERY {
            assert!(applies(meta, *kind), "a {kind:?} purge clears the legacy offsite keys");
        }
    }

    /// Round 7 finding 3 / D-515 (D-443): the plaintext copies a crash can leave in the backup
    /// directory and data directory are registered under the names this code writes them, with
    /// what cleans each up. An unregistered one is a copy no purge is told about and no sweep
    /// knows to remove.
    #[test]
    fn the_backup_directory_copies_an_interrupted_run_leaves_are_registered() {
        let mut cfg = Config::default();
        cfg.server.data_dir = "/srv/chorus/data".into();
        cfg.backup.dir = Some(PathBuf::from("/srv/chorus/backups"));
        let find =
            |name: &str| FILES.iter().find(|loc| loc.name == name).unwrap_or_else(|| panic!("{name} is registered"));

        // Staged snapshots and pre-migration copies live under `.staging-*` until published.
        let staged = find("backup being written");
        let FileErase::OutOfReach(staged_reason) = staged.erase else {
            panic!("a purge never writes a backup in progress")
        };
        assert!(staged_reason.contains(".staging-") && staged_reason.contains("lock"), "{staged_reason}");
        assert!(matches!(staged.backup, InBackup::No(_)));
        assert!(staged.covers(&cfg, &PathBuf::from("/srv/chorus/backups/.staging-pre-migrate-1790000000000.db")));
        assert!(
            staged
                .covers(&cfg, &PathBuf::from("/srv/chorus/backups/.staging-chorus-20260101-040000-00000001/chorus.db"))
        );
        assert!(!staged.covers(&cfg, &PathBuf::from("/srv/chorus/backups/pre-migrate-1790000000000.db")));

        // Snapshots being removed live under `.deleting-*` until removed.
        let deleting = find("backup being removed");
        assert!(matches!(deleting.erase, FileErase::OutOfReach(_)));
        assert!(matches!(deleting.backup, InBackup::No(_)));
        assert!(
            deleting.covers(
                &cfg,
                &PathBuf::from("/srv/chorus/backups/.deleting-chorus-20260101-040000-00000001/chorus.db")
            )
        );
        assert!(
            !deleting.covers(&cfg, &PathBuf::from("/srv/chorus/backups/chorus-20260101-040000-00000001/chorus.db"))
        );

        // Older build's restore check scratch in the backup directory.
        let old_check = find("older build's restore check");
        assert!(matches!(old_check.erase, FileErase::OutOfReach(_)));
        assert!(matches!(old_check.backup, InBackup::No(_)));
        assert!(
            old_check
                .covers(&cfg, &PathBuf::from("/srv/chorus/backups/chorus-restore-0123456789abcdef/tree/chorus.db"))
        );

        // Current verification scratch in the data directory.
        let verify = find("backup verification scratch");
        assert!(matches!(verify.backup, InBackup::No(_)));
        assert!(matches!(verify.erase, FileErase::OutOfReach(_)));
        assert!(verify.covers(&cfg, &cfg.server.data_dir.join("chorus-restore-0123456789abcdef/tree/chorus.db")));
        for name in ["chorus-restore-notes", "chorus-restore-0123456789ABCDEF", "chorus-restore-0123456789abcdeff"] {
            assert!(!verify.covers(&cfg, &cfg.server.data_dir.join(name)));
        }

        // Parked snapshot copies from older builds are registered strictly and never conflated with staging.
        let parked = find("older build's parked snapshot copies");
        assert!(matches!(parked.backup, InBackup::No(_)));
        assert!(matches!(parked.erase, FileErase::OutOfReach(_)));
        for name in [".retiring-chorus-20260101-040000-00000001", ".unfinished-chorus-20260101-040000-00000001"] {
            let contents = cfg.backup_dir().join(name).join("chorus.db");
            assert!(parked.covers(&cfg, &contents), "{name}");
            assert!(!staged.covers(&cfg, &contents), "{name}");
        }
        for name in
            [".retiring-chorus-notes", ".retiring-chorus-20260101-040000-0000000F", "chorus-20260101-040000-00000001"]
        {
            assert!(!parked.covers(&cfg, &cfg.backup_dir().join(name)), "{name}");
        }

        let set_aside = find("database set aside by a rebuild");
        assert!(set_aside.covers(&cfg, &cfg.server.data_dir.join("chorus.db.before-rebuild")));
        assert!(set_aside.covers(&cfg, &cfg.server.data_dir.join("chorus.db.before-rebuild-1790000000000")));
    }

    /// Astra R2-7: the recovery scratch and the installer's import staging hold a full plaintext
    /// database and its attachments. They are registered, and the registry names every prefix the
    /// code makes them under, so removing either entry (or adding a scratch prefix) fails here.
    #[test]
    fn recovery_and_import_staging_are_registered() {
        let scratch = FILES.iter().find(|loc| loc.name == "recovery scratch").expect("recovery scratch is registered");
        let FileErase::OutOfReach(reason) = scratch.erase else { panic!("a purge cannot reach a caller's directory") };
        assert!(reason.contains(crate::private_fs::RESTORE_SCRATCH), "the restore's scratch is named: {reason}");
        assert!(
            reason.contains("chorus-offsite-") && reason.contains("D-466"),
            "a leftover from the parked offsite check is still declared as legacy (D-466): {reason}"
        );
        assert!(matches!(scratch.backup, InBackup::No(_)));
        let import =
            FILES.iter().find(|loc| loc.name == "installer import staging").expect("import staging is registered");
        assert!(matches!(import.shape, Shape::Named("import-work")));
        let install = include_str!("../../../deploy/linux/install.sh");
        assert!(install.contains("work=\"$OPT/import-work\""), "the registry names the directory install.sh uses");
        // an interrupted import's leftover, under the data directory's parent as install.sh lays it out
        let mut cfg = Config::default();
        cfg.server.data_dir = PathBuf::from("/opt/chorus/data");
        let leftover = PathBuf::from("/opt/chorus/import-work/in/chorus-20261101-040000-00000001/chorus.db");
        assert!(import.covers(&cfg, &leftover));

        // Astra R6-14: the plaintext copies the installer path makes elsewhere are declared too:
        // the packing stage the script removes, the bundle the operator carries, and the extracted
        // import/ the script reads and never deletes.
        let find =
            |name: &str| FILES.iter().find(|loc| loc.name == name).unwrap_or_else(|| panic!("{name} is registered"));
        let packing = find("installer packing stage");
        let FileErase::OutOfReach(packing_reason) = packing.erase else { panic!("no purge reaches a packing machine") };
        assert!(packing_reason.contains("pack-linux.ps1") && packing_reason.contains("import/"), "{packing_reason}");
        let bundle = find("installer bundle");
        let FileErase::OutOfReach(bundle_reason) = bundle.erase else { panic!("no purge reaches a carried bundle") };
        assert!(bundle_reason.contains("operator") && bundle_reason.contains("-WithData"), "{bundle_reason}");
        let input = find("installer import input");
        assert!(matches!(input.shape, Shape::Named("import")));
        let FileErase::OutOfReach(input_reason) = input.erase else { panic!("no purge reaches an operator's bundle") };
        assert!(input_reason.contains("import-work/in"), "{input_reason}");
        assert!(
            install.contains("$HERE/import"),
            "the registry names the directory install.sh reads the snapshot from"
        );
        assert!(
            install.contains("Delete the unpacked bundle") || install.contains("delete the unpacked bundle"),
            "install.sh tells the operator about the plaintext copy it leaves"
        );
        let pack = include_str!("../../../scripts/pack-linux.ps1");
        assert!(
            pack.contains("Remove-Item -Recurse -Force (Join-Path $stage 'import')"),
            "pack-linux.ps1 removes its plaintext staging copy once the bundle exists"
        );
    }

    /// H1 (round 3): a snapshot archives a database location as `snapshot/chorus.db`, the one name
    /// `backup::database_member` answers (D-443 (a)). A second `InBackup::Database` location would
    /// pack two members under that one archive name, and every reader of an archive would then
    /// refuse the set with "a tar entry is a duplicate". Fail here, with the reason, when the
    /// location is added.
    #[test]
    fn exactly_one_database_location_is_backed_up() {
        let databases: Vec<&str> =
            FILES.iter().filter(|loc| matches!(loc.backup, InBackup::Database)).map(|loc| loc.name).collect();
        assert_eq!(
            databases.len(),
            1,
            "a snapshot archives every database location as `snapshot/chorus.db` (backup::database_member), \
             so a second one would give two members the same archive name and break every archive reader; \
             give each database location its own archive name there, then relax this test: {databases:?}"
        );
    }

    /// L1 (round 2): every table the rebuild keeps (`project::RETAINED`) is a registry entry, so a
    /// second retained table cannot exist as a projection that no rule would ever erase.
    #[test]
    fn every_retained_table_is_registered() {
        for table in crate::project::RETAINED {
            assert!(
                TABLES.iter().any(|t| t.name == *table),
                "{table} is retained by the rebuild but is not a registry entry with an erase rule"
            );
        }
    }

    /// L3 (round 2): SQLite's statistics tables are declared, and clearing them works whether they
    /// exist or not (a fresh database has none until `PRAGMA optimize`).
    #[test]
    fn the_statistics_tables_are_declared_and_cleared() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        for table in STATISTICS {
            assert!(declared(table), "{table} is not declared");
        }
        clear_statistics(&c).unwrap();
        c.execute_batch("ANALYZE").unwrap();
        let before: i64 =
            c.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_stat1'", [], |r| r.get(0)).unwrap();
        assert_eq!(before, 1, "ANALYZE made the statistics table");
        clear_statistics(&c).unwrap();
        let left: i64 = c.query_row("SELECT count(*) FROM sqlite_stat1", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "a purge clears it");
    }

    /// Every erase rule is valid SQL against the current schema (an empty selection).
    #[test]
    fn every_rule_runs() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        select(&c, &[], None).unwrap();
        for kind in EVERY {
            erase_rows(&c, *kind, Some("nobody"), "{\"purged\":true}").unwrap();
        }
    }

    /// H1 (round 2): every entry is decided for EVERY purge kind. A table whose columns hold user    /// content is erased by a rule for that kind or says why that kind cannot reach it; a content
    /// table that names neither fails here, so a new table - or a `Rules(&[])` - cannot pass unseen.
    #[test]
    fn every_content_table_is_decided_for_every_purge_kind() {
        let mut problems = Vec::new();
        for t in TABLES {
            for (kind, reason) in t.unreached {
                if reason.trim().is_empty() {
                    problems.push(format!("{}: the reason for {kind:?} is empty", t.name));
                }
            }
            if t.content.is_empty() {
                continue;
            }
            for kind in EVERY {
                let reached = applies(t, *kind);
                let reason = t.unreached.iter().any(|(k, r)| k == kind && !r.trim().is_empty());
                if !reached && !reason {
                    problems.push(format!(
                        "{} holds content and names neither an erase rule nor a reason for {kind:?}",
                        t.name
                    ));
                }
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    /// D-443 (round 4 findings 2/3/4): the purged-tombstone predicate and the "which channel is
    /// this message in" lookup each have one home. A raw `$.purged` lives only in this registry
    /// (which owns `is_purged_sql`); a parent-channel lookup by message id lives only in
    /// `access/chain.rs` (the walk and the structural SQL generators) and `access/write/target.rs`.
    fn purged_sql_violations(sources: &[(String, String)]) -> Vec<String> {
        sources
            .iter()
            .filter(|(name, text)| name != "data_locations.rs" && text.contains("$.purged"))
            .map(|(name, _)| format!("{name}: raw $.purged outside data_locations.rs"))
            .collect()
    }

    /// The one module that answers "which channel is this message in" (D-443): `access/write/target.rs`'s
    /// SQL generators, over both the live row and the purge tombstone, and `access/chain.rs`'s walk.
    /// `data_locations.rs` is here because this guard holds the fixtures.
    const PARENT_CHANNEL_MODULES: [&str; 3] = ["access/chain.rs", "access/write/target.rs", "data_locations.rs"];

    /// Live-message readers that may read one message's channel by id. Each proves the row readable
    /// in the same statement (`readable()`, a `poll`/`poll_nudge` still live, `deleted_at IS NULL`,
    /// `shared_message_sql`) and none of them answers the ancestry question for another write.
    /// `access/identity.rs` is deliberately absent: a raw `message`
    /// channel lookup there is always a violation (D-443, round 6 finding 4).
    const LIVE_MESSAGE_READERS: [(&str, &str); 10] = [
        ("activity.rs", "poll_nudge"),
        // a notification's delivery check: is this one message readable by the recipient?
        ("access/notify.rs", "source_readable"),
        ("access/redact.rs", "link_replies"),
        ("access/read.rs", "readable_by"),
        ("messages.rs", "one_impl"),
        ("polls.rs", "parent"),
        // the poll target rule: a poll (or any message) the caller can read now (finding 4)
        ("polls.rs", "readable"),
        ("access/write/rules.rs", "special_denied"),
        ("access/read.rs", "message"),
        ("access/redact.rs", "message_author_cards"),
    ];

    /// The parent-channel rule's source scan, over `(file name, whole text)` pairs (round 4
    /// finding 4, round 6 finding 4): the "which channel is this message in" lookup lives in
    /// [`PARENT_CHANNEL_MODULES`] alone. The scan reads SQL out of string literals (140-char-wide
    /// Rust strings included) with `//` and `/* */` comments, strings and char literals blanked,
    /// normalizes whitespace and ASCII case exactly as `tests/common/source_scan.rs` does, and
    /// flags a statement that reads `channel_id` from one message - `FROM message` (whatever the
    /// column order) or `JOIN message` - keyed by one message's `id`. A bulk read of a channel's
    /// own `channel_id` column is not a lookup. Only the [`LIVE_MESSAGE_READERS`] functions are
    /// exempt.
    fn parent_channel_rule_violations(sources: &[(String, String)]) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, text) in sources {
            if PARENT_CHANNEL_MODULES.contains(&name.as_str()) {
                continue;
            }
            let (code, literals) = blanked_source(text);
            for (at, literal) in literals {
                let sql = normalize_sql(&literal);
                if !looks_up_a_message_channel(&sql) {
                    continue;
                }
                let reader = enclosing_fn(&code, at);
                if LIVE_MESSAGE_READERS.contains(&(name.as_str(), reader.as_str())) {
                    continue;
                }
                problems.push(format!(
                    "{name}: {reader} looks up a message's channel outside {PARENT_CHANNEL_MODULES:?} ({sql})"
                ));
            }
        }
        problems
    }

    /// `s` lowercased with every whitespace run collapsed to one space (the scan normalization of
    /// `tests/common/source_scan.rs`).
    fn normalize_sql(s: &str) -> String {
        s.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Whether the normalized SQL `sql` resolves a channel from ONE message by its id: a
    /// `FROM message` (any column order, including `m.channel_id` after it) or a `JOIN message`,
    /// mentioning `channel_id`, filtered by `id = ?`. A statement that reads a channel's own
    /// `channel_id` column in bulk is not the parent-channel lookup.
    fn looks_up_a_message_channel(sql: &str) -> bool {
        let padded = format!("{sql} ");
        (padded.contains(" from message ") || padded.contains(" join message "))
            && sql.contains("channel_id")
            && filters_one_message_id(&padded)
    }

    /// Whether `sql` names one row by its `id` (`id = ?1`, `m.id=?`): a token `id`, then `=`, then
    /// a parameter.
    fn filters_one_message_id(sql: &str) -> bool {
        let chars: Vec<char> = sql.chars().collect();
        let word = |c: char| c.is_alphanumeric() || c == '_';
        (0..chars.len()).any(|i| {
            chars[i..].starts_with(&['i', 'd'])
                && chars.get(i.wrapping_sub(1)).is_none_or(|c| !word(*c))
                && chars.get(i + 2).is_none_or(|c| !word(*c))
                && {
                    let after: String = chars[(i + 2).min(chars.len())..].iter().collect();
                    let after = after.trim_start();
                    after.strip_prefix('=').is_some_and(|r| r.trim_start().starts_with('?'))
                }
        })
    }

    /// `text` split into (a) `code`, with every comment and the contents of every string literal
    /// blanked at the same positions (newlines kept) and (b) each string literal's
    /// `(content start, contents)`. Raw strings (`r"…"`, `r#"…"#`) are literals too, so a `"` in
    /// one is not read as code.
    fn blanked_source(text: &str) -> (Vec<char>, Vec<(usize, String)>) {
        let chars: Vec<char> = text.chars().collect();
        let mut code = chars.clone();
        let mut literals = Vec::new();
        let blank = |code: &mut [char], from: usize, to: usize| {
            let to = to.min(code.len());
            for c in code.iter_mut().take(to).skip(from) {
                if *c != '\n' {
                    *c = ' ';
                }
            }
        };
        let is_ident = |c: char| c.is_alphanumeric() || c == '_';
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '/' && chars.get(i + 1) == Some(&'/') {
                let start = i;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                blank(&mut code, start, i);
                continue;
            }
            if c == '/' && chars.get(i + 1) == Some(&'*') {
                let start = i;
                let mut depth = 0usize;
                while i < chars.len() {
                    if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                blank(&mut code, start, i);
                continue;
            }
            // a raw string: `r"…"`, `r#"…"#`, `br"…"` (the `r` must start a token)
            let starts_token =
                i == 0 || !is_ident(chars[i - 1]) || (chars[i - 1] == 'b' && (i < 2 || !is_ident(chars[i - 2])));
            if c == 'r' && starts_token {
                let mut j = i + 1;
                let mut hashes = 0;
                while j < chars.len() && chars[j] == '#' {
                    hashes += 1;
                    j += 1;
                }
                if j < chars.len() && chars[j] == '"' {
                    let start = j + 1;
                    let mut k = start;
                    while k < chars.len()
                        && !(chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#')))
                    {
                        k += 1;
                    }
                    let end = k.min(chars.len());
                    literals.push((start, chars[start..end].iter().collect()));
                    blank(&mut code, start, end);
                    i = (end + 1 + hashes).min(chars.len());
                    continue;
                }
            }
            if c == '"' {
                let start = i + 1;
                let mut k = start;
                while k < chars.len() && chars[k] != '"' {
                    if chars[k] == '\\' {
                        k += 1;
                    }
                    k += 1;
                }
                let end = k.min(chars.len());
                literals.push((start, chars[start..end].iter().collect()));
                blank(&mut code, start, end);
                i = end + 1;
                continue;
            }
            // a char or byte-char literal (`'x'`, `'"'`, `b'"'`, `'\"'`): its contents are not
            // code, and a `'` that starts one must not be read as an opening string quote (round 6
            // finding 4). A lifetime (`'a`, `'static`, `'_`) stays code.
            if c == '\'' {
                if chars.get(i + 1) == Some(&'\\') {
                    // every escape has at least one char after the `\`, so the closing quote is at
                    // least at i + 3 (stops on the escaped `'` of `'\''` itself)
                    let mut k = (i + 3).min(chars.len());
                    while k < chars.len() && chars[k] != '\'' {
                        k += 1;
                    }
                    blank(&mut code, i + 1, k);
                    i = k + 1;
                    continue;
                }
                if chars.get(i + 2) == Some(&'\'') {
                    blank(&mut code, i + 1, i + 2);
                    i += 3;
                    continue;
                }
            }
            i += 1;
        }
        (code, literals)
    }

    /// The name of the function whose body contains the char `at` in `code`, or `""` for a
    /// top-level item (a `const`/`static`) - including an item declared after a function's closing
    /// `}` (round 6 finding 4). `code` has comments, strings and char literals blanked, so a `fn`
    /// named in prose is never mistaken for a definition.
    fn enclosing_fn(code: &[char], at: usize) -> String {
        let is_ident = |c: char| c.is_alphanumeric() || c == '_';
        let at = at.min(code.len());
        let mut best = None;
        let mut i = 0;
        while i + 2 < at {
            if code[i] == 'f'
                && code[i + 1] == 'n'
                && code.get(i + 2).is_some_and(|c| c.is_whitespace())
                && (i == 0 || !is_ident(code[i - 1]))
            {
                best = Some(i);
            }
            i += 1;
        }
        let Some(fn_at) = best else { return String::new() };
        // the last `fn` before `at` only encloses it while its body's braces are still open
        let Some(open) = (fn_at..at).find(|&k| code[k] == '{') else { return String::new() };
        let mut depth = 0usize;
        for c in &code[open..at] {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return String::new();
                    }
                }
                _ => {}
            }
        }
        let mut k = fn_at + 2;
        while code.get(k).is_some_and(|c| c.is_whitespace()) {
            k += 1;
        }
        let start = k;
        while code.get(k).is_some_and(|c| is_ident(*c)) {
            k += 1;
        }
        code[start..k].iter().collect()
    }

    /// Each source by its path under `src/` with `/` separators (`access/chain.rs`, not `chain.rs`;
    /// Astra stage-A review, finding 6), so an exemption names one module and no namesake.
    fn named_sources() -> Vec<(String, String)> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        sources()
            .into_iter()
            .map(|(path, text)| {
                let rel = path.strip_prefix(&src).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                (rel, text)
            })
            .collect()
    }

    /// Purge r6 finding 5: the message SQL helpers and `thread_parent_meta` prefix their own table
    /// aliases (`vm_m`, `vm_m2`, `vm_t`, `vm_mp`, `vm_k`, `vm_e`, `th`), so a caller's outer alias
    /// (`t`, `m`, `m2`, `mp`) can never bind to an inner table by accident.
    #[test]
    fn the_message_sql_helpers_prefix_their_internal_aliases() {
        let sqls = [
            crate::access::chain::message_channel_sql("?1"),
            crate::access::chain::message_account_sql("?1"),
            crate::access::item::message_public_sql("?1"),
            crate::access::chain::message_known_sql("?1"),
            crate::access::chain::message_erased_sql("?1"),
            crate::access::item::message_history_sql("?2", "?1"),
        ];
        for sql in &sqls {
            let padded = format!(" {} ", sql);
            for bare in [
                " from message m ",
                " from message m)",
                " from message mp ",
                " from message m2 ",
                " from op t ",
                " op t ",
                " message m ",
            ] {
                assert!(!padded.contains(bare), "an internal alias leaks (`{bare}`) in: {sql}");
            }
            assert!(sql.contains("vm_"), "the helpers namespace their aliases: {sql}");
        }
        let ancestry = named_sources().into_iter().find(|(name, _)| name == "access/chain.rs").map(|(_, t)| t).unwrap();
        assert!(!ancestry.contains("FROM channel t "), "thread_parent_meta still binds its parent channel as `t`");
        assert!(ancestry.contains("FROM channel th "), "thread_parent_meta namespaces its parent channel as `th`");
    }

    /// Astra stage-A review, finding 6: the scans name a file by its path under `src/`, so a future
    /// module that is merely called `chain.rs` does not inherit `access/chain.rs`'s exemption.
    #[test]
    fn the_scans_name_a_file_by_its_path_under_src() {
        let names: Vec<String> = named_sources().into_iter().map(|(name, _)| name).collect();
        assert!(names.iter().any(|n| n == "access/chain.rs"), "{names:?}");
        assert!(names.iter().any(|n| n == "data_locations.rs"), "{names:?}");
        assert!(!names.iter().any(|n| n == "chain.rs" || n.contains('\\')), "{names:?}");
    }

    #[test]
    fn the_purged_predicate_is_answered_in_one_place() {
        let problems = purged_sql_violations(&named_sources());
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn the_purged_predicate_scan_catches_a_planted_violation() {
        let planted = vec![
            ("elsewhere.rs".to_string(), "json_extract(payload, '$.purged') = 1".to_string()),
            ("data_locations.rs".to_string(), "json_extract(payload, '$.purged')".to_string()),
        ];
        let problems = purged_sql_violations(&planted);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("elsewhere.rs"), "{problems:?}");
    }

    #[test]
    fn the_parent_channel_lookup_is_answered_in_one_place() {
        let problems = parent_channel_rule_violations(&named_sources());
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn the_parent_channel_lookup_scan_catches_a_planted_violation() {
        let planted = vec![
            // the exact pre-fix `perms::message_channel` query (round 4 finding 4)
            (
                "access/write/rules.rs".to_string(),
                "fn message_channel() {\n    let sql = \"SELECT channel_id, account_id FROM message WHERE id = ?1\";\n}"
                    .to_string(),
            ),
            // the same query, rustfmt-wrapped across lines
            (
                "access/write/rules.rs".to_string(),
                "fn f() {\n    let _ = \"SELECT\n        m.channel_id\n      FROM message m WHERE m.id = ?1\";\n}"
                    .to_string(),
            ),
            (
                "access/identity.rs".to_string(),
                "fn channels() {\n    let sql = \"SELECT account_id, visibility, channel_id FROM message WHERE id = ?1\";\n}"
                    .to_string(),
            ),
            // a join of `message` that resolves its channel
            (
                "elsewhere.rs".to_string(),
                "fn g() {\n    let sql = \"SELECT c.id FROM channel c JOIN message m ON m.channel_id = c.id WHERE m.id = ?1\";\n}"
                    .to_string(),
            ),
            // round 6 finding 4: a char literal holding a quote must not desync the lexer and
            // blind the rest of the file (this is how `app/http.rs` used to hide SQL)
            (
                "app/http.rs".to_string(),
                "fn export_sqlite() {\n    let _ = '\"';\n    let sql = \"SELECT channel_id FROM message WHERE id = ?1\";\n}"
                    .to_string(),
            ),
            // round 6 finding 4: a message's channel resolved by joining `channel` on `channel_id`
            (
                "access/write/rules.rs".to_string(),
                "fn g() {\n    let _ = '\"';\n    let sql = \"SELECT c.id FROM message m JOIN channel c ON c.id = m.channel_id WHERE m.id = ?1\";\n}"
                    .to_string(),
            ),
            // round 6 finding 4: an item after an exempted fn's closing brace is not that fn
            (
                "activity.rs".to_string(),
                "fn poll_nudge() {}\nconst SQL: &str = \"SELECT channel_id FROM message WHERE id = ?1\";"
                    .to_string(),
            ),
            // the two modules the rule lives in are allowed
            (
                "access/write/target.rs".to_string(),
                "fn f() {\n    let sql = \"SELECT channel_id FROM message WHERE id = ?1\";\n}".to_string(),
            ),
            (
                "access/chain.rs".to_string(),
                "fn f() {\n    let sql = \"SELECT channel_id FROM message WHERE id = ?1\";\n}".to_string(),
            ),
        ];
        let problems = parent_channel_rule_violations(&planted);
        assert_eq!(problems.len(), 7, "{problems:?}");
        assert_eq!(problems.iter().filter(|p| p.contains("access/write/rules.rs")).count(), 3, "{problems:?}");
        assert_eq!(problems.iter().filter(|p| p.contains("app/http.rs")).count(), 1, "{problems:?}");
        assert_eq!(problems.iter().filter(|p| p.contains("activity.rs")).count(), 1, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("access/identity.rs")), "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("elsewhere.rs")), "{problems:?}");
    }
}
