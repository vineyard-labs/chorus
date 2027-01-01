//! D-443 §6.5 source scan & caller choke-point guard (`docs/ACCESS.md` §6.5).
//!
//! Extends `tests/ancestry_invariants.rs` and `tests/chat_policy_choke_point.rs` across both
//! `crates/chorus-server/src` and `crates/chorus-core/src`. Fails if any §6.5 access pattern,
//! SQL table/column probe, or security choke-point helper is introduced outside its explicit,
//! reason-annotated Slice-1a allow-list, or if any allow-listed file goes stale without updating
//! this table.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use common::source_scan::{
    Lexed, block_end, collect_rs_files, is_ident, keyword_at, lex, preceded_by_path, skip_ws, test_module_ranges,
    use_items,
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root above crates/chorus-server")
        .to_path_buf()
}

#[derive(Clone, Copy)]
struct AllowEntry {
    file: &'static str,
    reason: &'static str,
}

#[derive(Clone, Copy)]
enum MatchKind {
    /// Whole-word SQL/string literal match inside non-test string literals.
    StringWord(&'static str),
    /// Exact substring inside non-test string literals (e.g. `'$.mode'`, `'chat_exclude:'`).
    StringSubstr(&'static str),
    /// String literal contains `anchor` word AND at least one of `companions` words/tokens.
    StringWordWithAny { anchor: &'static str, companions: &'static [&'static str] },
    /// One non-test string literal holding every listed word (whole word, case-sensitive).
    StringWordsAll(&'static [&'static str]),
    /// Case-insensitive multi-word sequence inside non-test string literals (e.g. `WITH RECURSIVE`).
    StringSqlPhrase(&'static [&'static str]),
    /// `scope_access` written (`INSERT`/`DELETE`/`UPDATE`) inside a single non-test SQL string.
    ScopeAccessWrite,
    /// Whole-word identifier match in non-test executable Rust code (`lexed.code`).
    CodeWord(&'static str),
    /// Qualified token/path in non-test executable Rust code (`lexed.code`, e.g. `Kept::`, `restore::allowed`).
    CodePath(&'static str),
    /// Code line contains both whole words `a` and `b` in non-test executable Rust code.
    CodeLineBoth(&'static str, &'static str),
    /// A non-test function definition `fn <name>` (any visibility): who *answers* a question, not
    /// who asks it (slice 1b: a read answered outside `access/` fails).
    FnDef(&'static str),
    /// A string literal that is exactly `second`, with one that is exactly any of `first` starting
    /// within `within` characters of it: a list of these field names (e.g. `["reply_to",
    /// "forward_of_id"]`), not one field read on its own.
    StringsNear { first: &'static [&'static str], second: &'static str, within: usize },
    /// A string literal testing `json_extract(…, '$.mode') IN (…)`: a list of message modes.
    ModeInList,
    /// One of `names` from `module` (its trailing path segments, e.g. `lineage` or
    /// `identity::access`) in non-test code, however it is reached: `…::module::name`, through a
    /// local alias of the module (`use …::identity::access as id`, then `id::name`), or bare after
    /// importing the name (`use …::module::{name as n}`, then `n(…)`), a glob import of the module
    /// included (I3f r2 F7). The `use` items themselves are not hits; their uses are, and so is a `pub use`.
    Imported { module: &'static str, names: &'static [&'static str] },
    /// Numeric capability parsing (e.g. `strip_prefix("ident")...parse()`), banned by D-536.
    NumericCapLevel,
}

/// A hit allowed only inside one named function (or `const` item) of one file (review r3 medium 2):
/// the rest of the file is scanned as anywhere else, so a second copy of the rule in the same file
/// still fails.
#[derive(Clone, Copy)]
struct FnAllow {
    file: &'static str,
    func: &'static str,
    reason: &'static str,
}

struct Rule {
    name: &'static str,
    patterns: &'static [MatchKind],
    /// Whole files the pattern may appear in.
    allow: &'static [AllowEntry],
    /// Single functions the pattern may appear in.
    fn_allow: &'static [FnAllow],
}

const RULES: &[Rule] = &[
    Rule {
        name: "D-531: no raw notification reads in exports, sync or other follower surfaces",
        patterns: &[
            MatchKind::StringSqlPhrase(&["FROM", "notification"]),
            MatchKind::StringSqlPhrase(&["JOIN", "notification"]),
        ],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/notifier.rs", reason: "queue and explicit follower DTOs" },
            AllowEntry { file: "crates/chorus-server/src/activity.rs", reason: "non-switch deliveries" },
            AllowEntry { file: "crates/chorus-server/src/health.rs", reason: "queue depth only" },
            AllowEntry { file: "crates/chorus-server/src/data_locations.rs", reason: "purge" },
        ],
        fn_allow: &[],
    },
    Rule {
        name: "D-531: what of a waiting reveal a follower may see now is answered in the notifier only",
        patterns: &[
            MatchKind::FnDef("seen_now"),
            MatchKind::CodePath("notify::narrow"),
            MatchKind::CodePath("notify::plan"),
        ],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/notifier.rs",
            reason: "Sharing::seen_now, the one judgement of a waiting row",
        }],
        fn_allow: &[],
    },
    // Slice 1b stage A (ACCESS.md §4.1, §6.5): the read side's answers are defined in `access/` only.
    // A caller may name them (`access::read::op_visible_to`), never define a second one.
    Rule {
        name: "read-side access answers defined outside access/",
        fn_allow: &[],
        patterns: &[
            MatchKind::FnDef("op_recipients"),
            MatchKind::FnDef("op_visible_to"),
            MatchKind::FnDef("visible_page"),
            MatchKind::FnDef("visible_digest"),
            MatchKind::FnDef("visible_digest_in"),
            MatchKind::FnDef("digest_between"),
            MatchKind::FnDef("filtered_digest"),
            MatchKind::FnDef("chain_admits"),
            MatchKind::FnDef("live_channel"),
            MatchKind::FnDef("readable_by"),
            MatchKind::FnDef("visible_channel_sql"),
            MatchKind::FnDef("visible_channel_expr_sql"),
            MatchKind::FnDef("shared_message_sql"),
            MatchKind::FnDef("message_visible_sql"),
            MatchKind::FnDef("history_sql"),
            MatchKind::FnDef("history_cutoff"),
            MatchKind::FnDef("channel_history_cutoff"),
            MatchKind::FnDef("history_from_sql"),
            MatchKind::FnDef("can_sql"),
            MatchKind::FnDef("can_space_sql"),
            MatchKind::FnDef("is_member"),
            MatchKind::FnDef("message_sql"),
            MatchKind::FnDef("channel_visible"),
        ],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/access/read.rs", reason: "the read answers (§4.1 `read`)" },
            AllowEntry { file: "crates/chorus-server/src/access/item.rs", reason: "the item rule (§4.1 `item`)" },
            AllowEntry {
                file: "crates/chorus-server/src/access/chain.rs",
                reason: "the chain's two forms (§4.1 `chain`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/rights.rs",
                reason: "the permission evaluator (§4.1 `rights`)",
            },
        ],
    },
    Rule {
        name: "channel_permission / space_permission SQL access or projection",
        fn_allow: &[],
        patterns: &[MatchKind::StringWord("channel_permission"), MatchKind::StringWord("space_permission")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/rights.rs",
                reason: "the one channel/space permission evaluator (`can_sql`, `can_space_sql`, ACCESS.md §4.1)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/scope.rs",
                reason: "`scope::refresh`: a guest holds a space while a channel override lets it `view`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/let_in.rs",
                reason: "when an account's override let it in: its row, and the time's fill from the log (§4.4)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/project.rs",
                reason: "projector writes & `refresh_channel_guests` table maintenance",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/read.rs",
                reason: "`read::SPACE_SQL`: a guest of one of a space's channels may know the space exists (§2.6)",
            },
            AllowEntry { file: "crates/chorus-core/src/model.rs", reason: "pure core op projection model table map" },
            AllowEntry { file: "crates/chorus-core/src/op.rs", reason: "op kind catalogue table names" },
        ],
    },
    Rule {
        name: "space_member read/write with is_present / joined_at / role",
        fn_allow: &[],
        patterns: &[MatchKind::StringWordWithAny {
            anchor: "space_member",
            companions: &["is_present", "joined_at", "role"],
        }],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/rights.rs",
                reason: "the membership and role joins of the one permission evaluator, `is_member`, `role`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/item.rs",
                reason: "the item rule's join-history floor (D-133, ACCESS.md §2.7 item 3)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/project.rs",
                reason: "membership & role projection writes (`space.join`, `space.leave`, `space.set_role`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/spaces.rs",
                reason: "membership writes & `present`/`accounts_in`/`existing_dm`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/redact.rs",
                reason: "DM-member authors of author cards and avatars (`public_author_source`, `space_author_source`, `author_avatar_visible`, moved from `spaces.rs`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/digests.rs",
                reason: "Slice 1a digest invalidation member set until RuleVersion digest stamps",
            },
            AllowEntry {
                file: "crates/chorus-server/src/activity.rs",
                reason: "`chat_visual` DM peer handle/avatar UI lookup (non-access metadata)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/blob.rs",
                reason: "shared-space member avatar access check (blobs::can_read moved to access/blob.rs; Slice 4 splits journal/profile branches)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/space_fronts.rs",
                reason: "`space_fronts` shared-space member filter until Slice 4 `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/data_locations.rs",
                reason: "purge r6: `purge_author_space` seeds the author's own + present-member spaces (D-443 r4 f5)",
            },
        ],
    },
    // D-443, review r2 finding 3 and r3 medium 2: "is this account a member of the space" (its
    // owner, or present in it) has one answer, `access::rights::is_member`. The wider `space_member` rule
    // above allows whole files, so this rule names the predicate itself and allows it only in
    // named functions: a second copy anywhere else, the permissions file included, fails.
    Rule {
        name: "space membership predicate (owner OR present member): only `access::rights::is_member`",
        fn_allow: &[
            FnAllow { file: "crates/chorus-server/src/access/rights.rs", func: "is_member", reason: "the one answer" },
            FnAllow {
                file: "crates/chorus-server/src/access/rights.rs",
                func: "one_sql",
                reason: "the channel-permission SQL generator: the owner has every permission, a present member its role's",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/rights.rs",
                func: "can_space_sql",
                reason: "the space-permission SQL generator: the owner has every permission, a present member its role's",
            },
            FnAllow {
                file: "crates/chorus-server/src/data_locations.rs",
                func: "select",
                reason: "purge r6: the set of spaces an erased author owns or is present in (a set, not a check)",
            },
            FnAllow {
                file: "crates/chorus-server/src/digests.rs",
                func: "invalidate",
                reason: "digest invalidation: the set of accounts a space's rules apply to (a set, not a check)",
            },
        ],
        patterns: &[MatchKind::StringWordsAll(&["owner_account_id", "space_member", "is_present"])],
        allow: &[],
    },
    // r3 medium 2: membership rebuilt in Rust from the role row (`role(..).is_some()`, `role.is_none()`)
    // instead of asking `access::rights::is_member`. The reference evaluator keeps its own (§3).
    Rule {
        name: "space membership from a role lookup: ask `access::rights::is_member`",
        fn_allow: &[],
        patterns: &[MatchKind::CodeLineBoth("role", "is_some"), MatchKind::CodeLineBoth("role", "is_none")],
        allow: &[AllowEntry {
            file: "crates/chorus-core/src/access/reference/gates.rs",
            reason: "the reference evaluator's own G8 role and membership reading (ACCESS.md §3)",
        }],
    },
    // r3 medium 2: the space's account roster is released in one function (`access::redact::roster_for`).
    Rule {
        name: "space account roster release: only `access::redact::roster_for`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/access/redact.rs",
                func: "roster_for",
                reason: "the one release decision (owner or present member)",
            },
            FnAllow {
                file: "crates/chorus-server/src/spaces.rs",
                func: "accounts_in",
                reason: "the roster query itself, called only by `roster_for`",
            },
        ],
        patterns: &[MatchKind::CodeWord("accounts_in")],
        allow: &[],
    },
    Rule {
        name: "message visibility SQL / '$.mode' / visible_message_sql / history floor",
        fn_allow: &[],
        patterns: &[
            MatchKind::StringSubstr("'$.mode'"),
            MatchKind::StringSqlPhrase(&["visibility", "IS", "NULL"]),
            MatchKind::StringSubstr(".visibility)"),
            MatchKind::StringSubstr("(visibility)"),
            MatchKind::StringWordWithAny { anchor: "received_at", companions: &["joined_at", "let_in_at", "cutoff"] },
            MatchKind::CodeWord("PUBLIC_MESSAGE_SQL"),
            MatchKind::CodeWord("visible_message_sql"),
            MatchKind::CodeWord("history_sql"),
            MatchKind::CodeWord("history_cutoff_sql"),
            MatchKind::CodeWord("history_from_sql"),
            MatchKind::CodeLineBoth("received_at", "min_at"),
        ],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/item.rs",
                reason: "the item rule itself: `PUBLIC_MESSAGE_SQL`, `history_sql`, the history floor (ACCESS.md §2.7)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/chain.rs",
                reason: "the bounded chain CTE applies the item rule at every ancestor (G3, ACCESS.md §2.8)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/read.rs",
                reason: "the read compositions over the item rule (`shared_message_sql`, `message_sql`, the receive rule)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/posts.rs",
                reason: "journal `audience_sql` `'$.mode'` filter until Slice 4 `access/journal.rs`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                reason: "reference oracle `item_ok` and `erased_passes_kept_item` history floor",
            },
        ],
    },
    Rule {
        name: "WITH RECURSIVE / parent_message_id thread walk or schema link",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/seal/classes.rs",
                func: "PLAIN_PATHS",
                reason: "E1 seal class table: `channel.create`'s `parent_message_id` is a plain payload path (ENCRYPTION §2.2), a classification row, not a walk",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync/kept.rs",
                func: "about",
                reason: "what `Lost::has` asks of an op, the device's one answer to \"is this op of a lost chat\" (D-453, SYNC §6.5): a thread goes with the message it hangs under",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync/mem_access.rs",
                func: "of",
                reason: "the simulator's server, which works out where an op belongs apart from the device's rule on purpose",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync/mem_access.rs",
                func: "above",
                reason: "the simulator's server, which works out where an op belongs apart from the device's rule on purpose",
            },
        ],
        patterns: &[MatchKind::StringSqlPhrase(&["WITH", "RECURSIVE"]), MatchKind::StringWord("parent_message_id")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/chain.rs",
                reason: "sole bounded thread-ancestry CTE and iterative walk",
            },
            AllowEntry {
                file: "crates/chorus-server/src/digests.rs",
                reason: "digest invalidation check for threads targeting a message",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/identity.rs",
                reason: "ACCESS-0: `BUMP_CHATS_BY_PARENT` finds a waiting thread's parent through `channel(parent_message_id)` for the `Chats` revision, not a visibility walk",
            },
            AllowEntry {
                file: "crates/chorus-server/src/messages.rs",
                reason: "`messages::channels` read DTO column/key `parent_message_id`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/write/owner.rs",
                reason: "`foreign_space`'s create-only guard: the payload field against the stored one",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/write/rules.rs",
                reason: "a new thread's rules: the payload field that names its parent",
            },
            AllowEntry { file: "crates/chorus-server/src/project.rs", reason: "projector thread-link projection" },
            AllowEntry {
                file: "crates/chorus-server/src/seed_demo.rs",
                reason: "dev demo fixture op generator (`channel.create` payload key `parent_message_id`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/write/target.rs",
                reason: "a write's targets: the payload fields that name them, not a walk",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/subject.rs",
                reason: "`subject::thread_parent`: the one read of a `channel.*` op's `parent_message_id` key (K1)",
            },
            AllowEntry { file: "crates/chorus-core/src/op.rs", reason: "core op schema field & thread validation" },
            AllowEntry {
                file: "crates/chorus-core/src/sync.rs",
                reason: "ACCESS-core-deps: `sync::deps` payload field extraction (`parent_message_id`, `reply_to`, `forward_of_id`, `channel_id`) for the parent-state lattice",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/effects.rs",
                reason: "reference effects model",
            },
            AllowEntry { file: "crates/chorus-core/src/access/reference/gates.rs", reason: "reference gate oracle" },
            AllowEntry { file: "crates/chorus-core/src/access/reference/world.rs", reason: "reference world builder" },
        ],
    },
    Rule {
        name: "identity policy callers, Kept::/Speakers::, chat_exclude:/chat_hidden:, excluded_on_chain, identity_cache",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/identity/relations.rs",
                func: "device_config",
                reason: "the device projection loader reads chat_exclude: just as the server loader does",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/conformance.rs",
                func: "run",
                reason: "the test-only full graph fixture runner asserts may_speak outcomes",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync.rs",
                func: "needs_of",
                reason: "D-536/§11.1 capability derivation checks chat_exclude: pref key for ident4",
            },
            FnAllow {
                file: "crates/chorus-core/src/seal/classes.rs",
                func: "SERVER_READ_PREF_PREFIXES",
                reason: "E (§2.4): `chat_exclude:` prefs stay plain because the server loader reads them (R2a2)",
            },
        ],
        patterns: &[
            MatchKind::CodeWord("server_chat_policy"),
            MatchKind::CodeWord("may_speak"),
            MatchKind::CodeWord("excluded_on_chain"),
            MatchKind::CodeWord("identity_cache"),
            MatchKind::StringSubstr("identity_cache"),
            MatchKind::CodePath("Kept::"),
            MatchKind::CodePath("Speakers::"),
            MatchKind::StringSubstr("chat_exclude:"),
            MatchKind::StringSubstr("chat_hidden:"),
        ],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/identity.rs",
                reason: "`access::identity`: the one loader and chat policy (`policy`, `policy_walked`, `kept`, `speaker_denial`, ACCESS.md §4.3)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/activity.rs",
                reason: "notification fan-out & delivery recheck consuming `Kept::*`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/notify.rs",
                reason: "`notify::may`/`payload`: a closed chat cancels, a kept chat names its members (D-098, D-449)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/backup.rs",
                reason: "ACCESS-0: `verify_rebuild` skips `identity_cache` (counters a rebuild resets), like `scope_digest`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/db.rs",
                reason: "ACCESS-0: the migration catalogue names `0039_identity_cache` and `rotate_generation` owns `server_meta.generation`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/project.rs",
                reason: "ACCESS-0: `DERIVED` lists `identity_cache` as a table the rebuild clears",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/item.rs",
                reason: "`find`'s clear-chat cutoff (`chat_hidden:`): the one reader, for `CurrentView::cutoff` and `selection`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/identity/access.rs",
                reason: "authoritative core identity policy evaluator (`server_chat_policy`, `may_speak`)",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                reason: "reference G7 identity gate calling `server_chat_policy`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/notify.rs",
                reason: "reference notification fan-out & delivery consuming `Kept::*`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/world.rs",
                reason: "reference `chat_exclude:` & `chat_hidden:` pref fold",
            },
        ],
    },
    Rule {
        name: "scope_access writes",
        fn_allow: &[],
        patterns: &[MatchKind::ScopeAccessWrite],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/access/scope.rs",
            reason: "`access::scope`, the one writer: `grant`, `revoke`, `refresh` and the purge's `ERASE_ACCOUNT_SQL` (§4.1)",
        }],
    },
    Rule {
        name: "scope_access SQL reads",
        fn_allow: &[],
        patterns: &[MatchKind::StringWord("scope_access")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/notify.rs",
                reason: "`notify::recipients` (the accounts holding the scope) and the delivery recheck's reach",
            },
            AllowEntry { file: "crates/chorus-server/src/access/chain.rs", reason: "ancestry reader scope check" },
            AllowEntry {
                file: "crates/chorus-server/src/access/identity.rs",
                reason: "`access::identity`: the loader reads the chats of the spaces in the account's scopes",
            },
            AllowEntry { file: "crates/chorus-server/src/messages.rs", reason: "message/channel REST reach check" },
            AllowEntry {
                file: "crates/chorus-server/src/access/scope.rs",
                reason: "the one `scope_access` writer (`grant`, `revoke`, `refresh`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/data_locations.rs",
                reason: "purge r6 `Table` purge table `scope_access` erase rule (D-443 r4 f5), not a read path",
            },
            AllowEntry { file: "crates/chorus-server/src/receipts.rs", reason: "read receipt candidate reader lookup" },
            AllowEntry { file: "crates/chorus-server/src/search.rs", reason: "message search scope filter" },
            AllowEntry {
                file: "crates/chorus-server/src/access/redact.rs",
                reason: "author/avatar read scope check (`access::redact`, moved from `spaces.rs`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/read.rs",
                reason: "the read rule's reach (`channel_visible`, `message_sql`, `readable_channel_space`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/notices.rs",
                reason: "`access::notices`: compares `sync_visible_channel_sql` across accounts holding each space scope (D-453)",
            },
        ],
    },
    Rule {
        name: "restore::allowed / subject_mismatch / message_subject choke points",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/sync/kept.rs",
                func: "about",
                reason: "what `Lost::has` asks of an op, the device's one answer to \"is this op of a lost chat\" (D-453, SYNC §6.5), by calling `op::message_subject`",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync/mem_access.rs",
                func: "above",
                reason: "the simulator's server, which works out where an op belongs apart from the device's rule on purpose",
            },
        ],
        patterns: &[
            MatchKind::CodePath("restore::allowed"),
            MatchKind::CodeWord("subject_mismatch"),
            MatchKind::CodeWord("message_subject"),
        ],
        allow: &[
            AllowEntry {
                file: "crates/chorus-core/src/op.rs",
                reason: "authoritative core definitions of `message_subject` & `subject_mismatch`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/sync.rs",
                reason: "sync restore push gate calling `restore::allowed`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                reason: "reference G0 & G8 write gates",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/mod.rs",
                reason: "reference `subject_object` / `op_receive_object` calling `op::message_subject`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/write.rs",
                reason: "`access::write::judge` asking `op::subject_mismatch` and `restore::allowed`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/write/rules.rs",
                reason: "`write_decision` asking `restore::allowed` of a message before its moderator rule",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/subject.rs",
                reason: "`subject::of`, the server's one caller of `op::message_subject` (ACCESS.md §4.1, K1)",
            },
        ],
    },
    Rule {
        name: "audience_sql / bucket_assignment",
        fn_allow: &[],
        patterns: &[MatchKind::CodeWord("audience_sql"), MatchKind::StringWord("bucket_assignment")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/posts.rs",
                reason: "defines `audience_sql` and reads `bucket_assignment` until Slice 4 `access/journal.rs`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/feeds.rs",
                reason: "calls `posts::audience_sql` until Slice 4 `access/journal.rs`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/profiles.rs",
                reason: "reads `bucket_assignment` in `Viewer::of`, `bucket_assignees` / exports until Slice 4 `access/journal.rs`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/notifier.rs",
                reason: "`ceiling_for` reads `bucket_assignment` for follow ceilings",
            },
            AllowEntry { file: "crates/chorus-server/src/project.rs", reason: "projector table name / `TABLES` list" },
            AllowEntry {
                file: "crates/chorus-core/src/op.rs",
                reason: "op kind catalogue `bucket.assign` / `bucket.unassign` and `op::home_table`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/world.rs",
                reason: "reference world fold over `bucket_assignment` sets",
            },
        ],
    },
    // D-443, 1a review r4 (Opus) high 2: the round-4 choke points. Which payload fields name a
    // message an op refers to has one list, `chorus_core::op::REFERENCE_KEYS`; reference, server
    // and harness iterate it.
    Rule {
        name: "message reference keys: only `op::REFERENCE_KEYS`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/op.rs",
                func: "REFERENCE_KEYS",
                reason: "the one list of reference fields",
            },
            FnAllow {
                file: "crates/chorus-core/src/model.rs",
                func: "REVISE_IMMUTABLE_FIELDS",
                reason: "the fold's create-only fields (an edit never changes them), not an access reference list",
            },
            FnAllow {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                func: "reader_id_fields",
                reason: "the round-8 table of the payload ids each reader reads, beside `named_targets` (a survey, not a rule)",
            },
        ],
        patterns: &[MatchKind::StringsNear {
            first: &["reply_to", "reply_to_id"],
            second: "forward_of_id",
            within: 80,
        }],
        allow: &[],
    },
    // Whether a stored message row is well formed (author, a known mode) is asked through
    // `access::item::message_row_shape_sql`; a reader that lists the modes itself can keep a row
    // the rest of the server treats as damaged once a mode is added or retired.
    Rule {
        name: "message row shape (the list of modes): only `access::item::message_row_shape_sql`",
        fn_allow: &[FnAllow {
            file: "crates/chorus-server/src/access/item.rs",
            func: "message_row_shape_sql",
            reason: "the one G0 shape rule for a stored message row",
        }],
        patterns: &[MatchKind::ModeInList],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/posts.rs",
            reason: "journal post audience modes (`followers`, `buckets`), not message rows, until Slice 4 `access/journal.rs`",
        }],
    },
    // Whether an exclusion lies on a chat's chain has one answer, `exclusion_on_chain`, for the
    // fan-out shortcut and search. The identity rule above allows all of `access/identity.rs`, so
    // this one names the function and the statement it reads.
    Rule {
        name: "exclusion on a chat's chain: only `access::identity::exclusion_on_chain`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "exclusion_on_chain",
                reason: "the one answer",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "EXCLUDED_CHANNELS",
                reason: "the statement `exclusion_on_chain` reads",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "statements",
                reason: "the plan test's list of loader statements (not a decision)",
            },
        ],
        patterns: &[MatchKind::CodeWord("EXCLUDED_CHANNELS"), MatchKind::StringSubstr("'chat_exclude:'")],
        allow: &[],
    },
    // ACCESS.md §2.2: a hold is live-only, and `access::write::WriteDenial::hold` is the one place the mode
    // is read for one. A retryable answer built anywhere else (a `later` constructor, an
    // `unknown_parent` ack) would hold a restore replay and could lose the op, so the scan fails on
    // one. `metrics.rs` only names the code in its held-reason labels; it decides nothing.
    Rule {
        name: "a retryable `unknown_parent` hold: only `access::write::WriteDenial::hold`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                func: "apply_hold_rule",
                reason: "the reference's own hold; `eval_write_replay` returns before it, so §2.2's mode is one early return",
            },
            FnAllow {
                file: "crates/chorus-core/src/sync.rs",
                func: "on_frame_inner",
                reason: "the device reads the code off an ack (its hold cap), it decides nothing; `on_frame` and `on_frame_records` only pick the egress mode, and `on_frame_with` only adds the refusal of units too heavy to send",
            },
        ],
        patterns: &[MatchKind::StringSubstr("unknown_parent"), MatchKind::CodePath("WriteDenial::later")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/write/denial.rs",
                reason: "`WriteDenial::hold` and its `UNKNOWN_PARENT` code — the one place a hold reads live/replay (§2.2)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/metrics.rs",
                reason: "the `HELD_REASONS` metric labels: a code name, not a decision",
            },
        ],
    },
    // ACCESS.md §2.2 (review r9 medium 3): a write refusal declares its gate class **at the
    // construction site** — `WriteDenial::standing(StandingSite::…)` (G0/G1/G5, asked again in a
    // restore replay) or `WriteDenial::live(LiveSite::…)` (a rule a replay skips). Inside `access::write`
    // the struct is sealed (a private field in `access::write::denial`), so a literal does not compile there;
    // anywhere else this scan fails on a `WriteDenial { … }` literal or one of the old unclassified
    // constructors. The site registry (`access::write::RefusalSite::ALL`) feeds the replay table test,
    // which needs a row per site, so a new site cannot be missed by a hand list (the r9 medium's
    // cause).
    Rule {
        name: "a write refusal declares its class: only `access::write::WriteDenial::standing|live`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/access/write.rs",
                func: "update_first",
                reason: "returns one, built by `WriteDenial::live`",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/write/rules.rs",
                func: "closed_denial",
                reason: "returns one, built by `WriteDenial::live`",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/write/owner.rs",
                func: "foreign_space_denial",
                reason: "returns one, built by `WriteDenial::standing`",
            },
        ],
        patterns: &[
            MatchKind::CodePath("WriteDenial::forbidden"),
            MatchKind::CodePath("WriteDenial::read_only"),
            MatchKind::CodePath("WriteDenial::with_code"),
            MatchKind::CodePath("WriteDenial {"),
        ],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/access/write/denial.rs",
            reason: "the type definition; a literal is sealed to its constructors",
        }],
    },
    // ACCESS.md §4.1 (D-443): one function says whether a write is accepted, and two places ask it. Its parts are private
    // modules of `access::write`, so only the compiler is needed to keep them from being asked elsewhere; what is left
    // are its two side doors. `judge` is matched as a word: an alias or a bare import has to name it too.
    Rule {
        name: "may this write be accepted: only `access::write::judge`, asked by ingest and the remap unpacker",
        fn_allow: &[
            FnAllow { file: "crates/chorus-server/src/ingest.rs", func: "accept_op", reason: "the one door of a push" },
            FnAllow {
                file: "crates/chorus-server/src/remap/plan.rs",
                func: "judged",
                reason: "the server's own ops of a remap's plan (D-548)",
            },
            FnAllow {
                file: "crates/chorus-server/src/import.rs",
                func: "import_account",
                reason: "`imports_anothers`: an import's ops are not judged, but may not touch another account's",
            },
        ],
        patterns: &[
            MatchKind::CodeWord("judge"),
            MatchKind::CodeWord("imports_anothers"),
            MatchKind::CodeWord("for_tests"),
        ],
        allow: &[AllowEntry { file: "crates/chorus-server/src/access/write.rs", reason: "defines them" }],
    },
    // A second judge would have to answer something: a `WriteDenial`. Who doesn't name the type can't build one.
    Rule {
        name: "a write refusal is built by the judge, its key and erase checks alone (`WriteDenial`)",
        fn_allow: &[
            FnAllow { file: "crates/chorus-server/src/ingest.rs", func: "denial_ack", reason: "makes the ack of one" },
            FnAllow { file: "crates/chorus-server/src/ingest.rs", func: "refused", reason: "answers with one" },
            FnAllow {
                file: "crates/chorus-server/src/import.rs",
                func: "key_refusal",
                reason: "hands on what `keys` says of an imported key record",
            },
        ],
        patterns: &[MatchKind::CodeWord("WriteDenial")],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/access/write.rs", reason: "the judge" },
            AllowEntry { file: "crates/chorus-server/src/access/write/denial.rs", reason: "defines it" },
            AllowEntry { file: "crates/chorus-server/src/access/write/owner.rs", reason: "a part of the judge" },
            AllowEntry { file: "crates/chorus-server/src/access/write/poll.rs", reason: "a part of the judge" },
            AllowEntry { file: "crates/chorus-server/src/access/write/rules.rs", reason: "a part of the judge" },
            AllowEntry { file: "crates/chorus-server/src/access/write/target.rs", reason: "a part of the judge" },
            AllowEntry { file: "crates/chorus-server/src/keys.rs", reason: "a key record, asked by the judge (E2a)" },
            AllowEntry {
                file: "crates/chorus-server/src/ingest/erase.rs",
                reason: "\"Delete forever\", asked by the judge and for the unit it comes in (IDENTITY §8.7)",
            },
        ],
    },
    // Who stores an op without the judge accepts it: each place that does is named, with why it may.
    Rule {
        name: "an op is stored after `access::write::judge`, or by the server's own named writers",
        fn_allow: &[
            FnAllow { file: "crates/chorus-server/src/oplog.rs", func: "insert", reason: "defines it" },
            FnAllow {
                file: "crates/chorus-server/src/oplog.rs",
                func: "insert_with_unproven",
                reason: "the one `INSERT INTO op`",
            },
            FnAllow { file: "crates/chorus-server/src/ingest.rs", func: "store", reason: "what the judge let in" },
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "store_unpacked",
                reason: "an entry of a remap's plan, judged by `remap::plan::judged` (D-548)",
            },
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "close_unpacked",
                reason: "the server's own record of what it unpacked (D-548)",
            },
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "emoji_renamed",
                reason: "the server's rename of a restored emoji (D-485)",
            },
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "poll_tally",
                reason: "the server's totals of a poll (D-086)",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap/plan.rs",
                func: "write",
                reason: "stores what `judged` let in",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap/plan.rs",
                func: "unpack",
                reason: "stores the record that closes a part",
            },
            FnAllow {
                file: "crates/chorus-server/src/polls.rs",
                func: "recount",
                reason: "the one that asks for a poll's totals",
            },
            FnAllow {
                file: "crates/chorus-server/src/import.rs",
                func: "import_account",
                reason: "an account's log from another server, checked as a whole",
            },
        ],
        patterns: &[
            MatchKind::Imported { module: "oplog", names: &["insert", "insert_with_unproven"] },
            MatchKind::CodeWord("insert_with_unproven"),
            MatchKind::StringSqlPhrase(&["INTO", "op"]),
            MatchKind::StringSqlPhrase(&["INTO", "main", "op"]),
            MatchKind::CodeWord("store_unpacked"),
            MatchKind::CodeWord("close_unpacked"),
            MatchKind::CodeWord("poll_tally"),
        ],
        allow: &[],
    },
    // A refusal ack on the write path is built from a classified denial, in one place: a bare
    // `AckResult::err` in `ingest` would be a refusal with no gate class (review r9 medium 3).
    Rule {
        name: "a refusal ack on the write path: only `ingest::denial_ack`",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "denial_ack",
                reason: "the one place a `WriteDenial` becomes an ack (hold or refusal)",
            },
            FnAllow {
                file: "crates/chorus-server/src/ingest.rs",
                func: "unprocessable",
                reason: "a projection failure, not an access decision (§2.2); the op and its error are named",
            },
        ],
        patterns: &[MatchKind::CodePath("AckResult::err")],
        allow: &[AllowEntry {
            file: "crates/chorus-core/src/sync.rs",
            reason: "the convergence simulator's `MemServer` builds its own acks from core rules, not from `access::write`",
        }],
    },
    // ── E2a (ENCRYPTION §9.1, §4.8, D-443): the version gate's and the key records' one places ──
    // `account.needs` and `account.sealed_at` are read and written through `accounts` only
    // (`needs`, `sealed_at`, `gate_of`, `mark_sealed`, `reset_sealed`).
    Rule {
        name: "account.needs / account.sealed_at SQL: only `accounts`",
        fn_allow: &[],
        patterns: &[
            MatchKind::StringWordsAll(&["needs", "account"]),
            MatchKind::StringWordsAll(&["sealed_at", "account"]),
        ],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/accounts.rs",
            reason: "the one reader and writer of the account's sealed state (E2a)",
        }],
    },
    // "Does this op hold an envelope" is core's `seal::op::holds_envelope`; the server asks it only
    // through `access::read::gate_passes` (the version gate's device filter).
    Rule {
        name: "an op holding an envelope: only `seal::op::holds_envelope`, asked by `access::read::gate_passes`",
        fn_allow: &[FnAllow {
            file: "crates/chorus-server/src/access/read.rs",
            func: "gate_passes",
            reason: "the version gate's one device filter (ENCRYPTION §9.1)",
        }],
        patterns: &[MatchKind::CodeWord("holds_envelope"), MatchKind::CodeWord("looks_sealed")],
        allow: &[
            AllowEntry { file: "crates/chorus-core/src/seal/envelope.rs", reason: "defines `looks_sealed`" },
            AllowEntry {
                file: "crates/chorus-core/src/seal/op.rs",
                reason: "defines `holds_envelope`; the sealed op reader's own envelope checks",
            },
            AllowEntry {
                file: "crates/chorus-core/src/seal/classes.rs",
                reason: "classifies a value that may be sealed (a quote's text, a reference's name)",
            },
        ],
    },
    // The comparison of a device's caps with its account's needs.
    Rule {
        name: "caps against needs: only `accounts::gate` (core `sync::gates_met`)",
        fn_allow: &[FnAllow {
            file: "crates/chorus-server/src/accounts.rs",
            func: "gate",
            reason: "the server's one comparison (E2a, I3u)",
        }],
        patterns: &[MatchKind::CodeWord("gates_met")],
        allow: &[
            AllowEntry { file: "crates/chorus-core/src/sync.rs", reason: "defines `gates_met`" },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                reason: "the reference's independent `g1_seal_gate` (§3.3: the reference reimplements nothing of the server)",
            },
        ],
    },
    // IDENTITY §11.1 (R2a1, D-536, D-443): `account.needs` grows only through `accounts::sync_needs`
    // (backed by `chorus_core::sync::needs_for`); no caller may bypass it with `add_need`.
    Rule {
        name: "D-536: account.needs grows only through accounts::sync_needs (no add_need)",
        fn_allow: &[],
        patterns: &[MatchKind::CodeWord("add_need")],
        allow: &[],
    },
    // D-558: a projector that asks for its own ops misses those it returns early on, which the release's backfill
    // counts. `identity/identity_needs.rs` runs every caller.
    Rule {
        name: "D-558: what an op makes its account need is asked once, before its projector (`project::needs_after`)",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/project.rs",
                func: "needs_after",
                reason: "the one place: every op, live and replayed",
            },
            FnAllow {
                file: "crates/chorus-server/src/project.rs",
                func: "entity_from",
                reason: "a relation's patch means something only with the rest of its row",
            },
        ],
        patterns: &[MatchKind::CodeWord("sync_needs"), MatchKind::CodeWord("sync_needs_with")],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/accounts.rs",
            reason: "defines it, and asks for the backfill and for an admitted key record",
        }],
    },
    // IDENTITY §11.1 (R2a1, D-536, D-443): capability gating uses exact capability sets via
    // `sync::gates_met`, never numeric `ident_level` / `needs_ident_level` comparisons or parsing.
    Rule {
        name: "D-536: exact capability sets only (no numeric ident level gating)",
        fn_allow: &[],
        patterns: &[
            MatchKind::CodeWord("ident_level"),
            MatchKind::CodeWord("needs_ident_level"),
            MatchKind::NumericCapLevel,
        ],
        allow: &[],
    },
    // IDENTITY §11.2 (I3u): what a device below its account's identity level may still push.
    Rule {
        name: "what a device below its level may push: `accounts::below_level_may_push`, asked by the judge",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/access/write.rs",
                func: "judge",
                reason: "the one place that asks it: no REST write is a read mark or an own-device pref",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/write.rs",
                func: "update_first",
                reason: "the one answer of the level gate, also for an op that can't be stored",
            },
        ],
        patterns: &[MatchKind::CodeWord("below_level_may_push"), MatchKind::CodeWord("LevelGate")],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/accounts.rs", reason: "defines the answer" },
            AllowEntry { file: "crates/chorus-server/src/access/write/denial.rs", reason: "declares the refusal site" },
        ],
    },
    // The key tables and the Links are written by `keys` alone (its projection, the seal-key route,
    // the Link routes); a purge erases Links through the registry and a rebuild clears `DERIVED`.
    Rule {
        name: "key_root / key_roster / key_wrap / key_device / key_recovery / device_link writes: only `keys`",
        fn_allow: &[],
        patterns: &[
            MatchKind::StringWordWithAny { anchor: "key_root", companions: &["INSERT", "UPDATE", "DELETE"] },
            MatchKind::StringWordWithAny { anchor: "key_roster", companions: &["INSERT", "UPDATE", "DELETE"] },
            MatchKind::StringWordWithAny { anchor: "key_wrap", companions: &["INSERT", "UPDATE", "DELETE"] },
            MatchKind::StringWordWithAny { anchor: "key_device", companions: &["INSERT", "UPDATE", "DELETE"] },
            MatchKind::StringWordWithAny { anchor: "key_recovery", companions: &["INSERT", "UPDATE", "DELETE"] },
            MatchKind::StringWordWithAny { anchor: "device_link", companions: &["INSERT", "UPDATE", "DELETE"] },
        ],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/keys.rs", reason: "the one writer (E2a)" },
            AllowEntry {
                file: "crates/chorus-server/src/data_locations.rs",
                reason: "the purge's erase rules for an account's Links (D-457)",
            },
        ],
    },
    // IDENTITY §3.3 (I3a): what a remap says is read in one place, `lineage::from_rows`; only the
    // projectors write the rows and only the two loaders hand them to it.
    Rule {
        name: "remap_entry / remap_member: only `lineage::from_rows` reads them (D-443)",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/model.rs",
                func: "remap_rows",
                reason: "the device projector writes the rows",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/lineage.rs",
                func: "projected",
                reason: "hands both JSON and in-memory device rows to `from_rows`",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "project",
                reason: "the server projector writes the rows",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "erase_create",
                reason: "takes the rows `project` wrote, of a held remap deleted for good (IDENTITY §8.7); it reads none",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "REMAP_ENTRIES",
                reason: "the statement `remap::load` reads (hands rows to `from_rows`)",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "REMAP_MEMBERS",
                reason: "the statement `remap::load` reads (hands rows to `from_rows`)",
            },
            FnAllow {
                file: "crates/chorus-server/src/project.rs",
                func: "DERIVED",
                reason: "a rebuild clears every projection (data_locations)",
            },
        ],
        patterns: &[MatchKind::StringWord("remap_entry"), MatchKind::StringWord("remap_member")],
        allow: &[],
    },
    // IDENTITY §4.4 (I3f, D-443): no server consumer outside `access::identity` may load remaps or
    // call core lineage resolution directly; every server consumer asks `access::identity`. In core
    // only the identity stages, the default speaker rule, the API bridge and the reference resolve
    // (I3f r2 F7: an imported name called bare counts, and core is held to named functions).
    Rule {
        name: "lineage resolution / remap::load / remap::has_any: only `access::identity` and core's identity stages (D-443)",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-core/src/speaker.rs",
                func: "live_heirs",
                reason: "core's default speaker: a sticky member's live heirs",
            },
            FnAllow {
                file: "crates/chorus-core/src/speaker.rs",
                func: "default_speaker_over",
                reason: "core's default speaker: recorded fronters read through lineage (a current pool is not)",
            },
            FnAllow {
                file: "crates/chorus-core/src/api.rs",
                func: "lineage_resolve",
                reason: "wasm/UniFFI JSON API bridge",
            },
            FnAllow {
                file: "crates/chorus-core/src/api.rs",
                func: "lineage_resolve_many",
                reason: "wasm/UniFFI JSON API bridge",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/counting.rs",
                func: "reads",
                reason: "core's one rule for which reactions count as one (§4.9, D-564)",
            },
            FnAllow {
                file: "crates/chorus-core/src/replica/held.rs",
                func: "answer",
                reason: "core's one answer for the held screens (S0): who a change that waits may be about now",
            },
            FnAllow {
                file: "crates/chorus-core/src/access/reference/notify.rs",
                func: "poll_nudge_payload",
                reason: "reference evaluator: nudged members read through lineage",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "lineage_unscoped",
                reason: "the one server lineage loader: `remap::has_any` probe and `remap::load`",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "resolve_current",
                reason: "the one server current-id resolution choke point",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "chat_heirs",
                reason: "who a members' chat is for now, a maintainer included (§4.5)",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "member_notify_rule",
                reason: "`notify_member:<id>` fallback through lineage ancestors",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap/share/settle.rs",
                func: "valid",
                reason: "D-567: revalidate the exact projection in each share transaction, without a cached lineage",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "load_config",
                reason: "the Config loader reads the account's lineage through `remap::load`",
            },
        ],
        patterns: &[
            MatchKind::Imported { module: "remap", names: &["load", "has_any"] },
            MatchKind::Imported {
                module: "lineage",
                names: &["resolve", "resolve_current", "ancestors", "paths_and_why", "stand_in"],
            },
        ],
        allow: &[
            AllowEntry {
                file: "crates/chorus-core/src/identity/condition.rs",
                reason: "core row conditions (R2b, IDENTITY §9.3): explicit and recorded member ids read through lineage now",
            },
            AllowEntry { file: "crates/chorus-core/src/identity/access.rs", reason: "core stage 4 lineage resolution" },
            AllowEntry { file: "crates/chorus-core/src/identity/expand.rs", reason: "core stage 3 lineage resolution" },
            AllowEntry { file: "crates/chorus-core/src/identity/remap.rs", reason: "core remap preview" },
            AllowEntry {
                file: "crates/chorus-core/src/identity/preview.rs",
                reason: "core effect-change preview (R2p, D-545): replays stages 3-4 per atom assignment, so it resolves lineage as they do",
            },
            AllowEntry {
                file: "crates/chorus-core/src/identity/held.rs",
                reason: "core held-changes ledger (I2a1, IDENTITY §8): which fronts a remap makes ambiguous",
            },
        ],
    },
    // D-097/D-098, D-265, D-443 (I3f r2 F7): the kept set of a chat and the readers of a `members`
    // audience have one answer each, core's stage 4 (`kept_open` shares `chat_at`'s kept set;
    // `audience`). The server asks it only from `access::identity`; no second kept set (`with_parts`,
    // `kept_for`) is defined anywhere, whether or not the account has remaps.
    Rule {
        name: "kept set / message audience: only core stage 4, asked by `access::identity` (D-443)",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "kept_chat_rule",
                reason: "`ChatReader`: the D-097/D-098 rule for `CurrentView`, from core's `kept_open`",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "front_and_audience_front",
                reason: "`ChatReader`: which stored member audiences reach the front, from core's `audience`",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/preview.rs",
                func: "facts",
                reason: "core effect-change preview (R2p, D-545): before/after chat facts from core's own stage-4 kept set",
            },
            FnAllow {
                file: "crates/chorus-core/src/access/reference/gates.rs",
                func: "find_audience_ok",
                reason: "reference evaluator: G7's `members` audience for `find`",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/conformance.rs",
                func: "run",
                reason: "the test-only full graph fixture runner asserts `audience` outcomes (integration's D1a)",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "reply_as_mentioned",
                reason: "the server's one ask of core's §4.4 reply-as choice (I3f r3)",
            },
            FnAllow {
                file: "crates/chorus-core/src/access/reference/notify.rs",
                func: "mentioned_reply_as",
                reason: "reference evaluator: the same §4.4 reply-as choice for `notify_payload`",
            },
        ],
        patterns: &[
            MatchKind::Imported {
                module: "identity::access",
                names: &["kept_open", "audience", "may_keep", "kept_for", "reply_as_mentioned"],
            },
            MatchKind::FnDef("kept_for"),
            MatchKind::FnDef("with_parts"),
            MatchKind::StringSubstr("'member_subsystem:'"),
        ],
        // core's `identity::access` defines them and calls none by path, so it needs no entry
        allow: &[],
    },
    // IDENTITY §4.4 (I3f, D-443): `notify_member:<id>` is read in one place (`member_notify_rule`)
    // so every caller inherits through `lineage::ancestors`.
    Rule {
        name: "notify_member: pref reads: only `access::identity::member_notify_rule` (D-443)",
        fn_allow: &[FnAllow {
            file: "crates/chorus-server/src/access/identity.rs",
            func: "member_notify_rule",
            reason: "the one reader of `notify_member:<id>` with §4.4 ancestor fallback",
        }],
        patterns: &[MatchKind::StringSubstr("notify_member:")],
        allow: &[AllowEntry {
            file: "crates/chorus-core/src/seal/classes.rs",
            reason: "lists `notify_member:` as a plain-key prefix for sealing (not a rule read)",
        }],
    },
    // IDENTITY §4.4 (I3f, D-443): `autoproxy:<channel>` is read in one place
    // (`default_speaker`), which hands it to core's one default-speaker rule with the lineage.
    Rule {
        name: "autoproxy: pref reads: only `access::identity::default_speaker` (D-443)",
        fn_allow: &[FnAllow {
            file: "crates/chorus-server/src/access/identity.rs",
            func: "default_speaker",
            reason: "the one reader of `autoproxy:<channel>`, handing it to core's default speaker rule",
        }],
        patterns: &[MatchKind::StringSubstr("autoproxy:")],
        allow: &[],
    },
    // IDENTITY_STEP2 §3 and §4 (R2a2, D-443): whether a reader may keep its cheaper legacy answer
    // is decided once, by core's positive `legacy_fast_path` through
    // `access::identity::uses_legacy_fast_path`. No reader (`access/read.rs`, `perms.rs`,
    // `activity.rs` or any other) shortcuts on "no remaps" or "no relation rows" by itself, by name
    // or by SQL; only the loaders and the projector read the relation and remap tables.
    Rule {
        name: "legacy fast path: only `access::identity::uses_legacy_fast_path` decides it, no ad-hoc remap or relation shortcut (R2a2, D-443)",
        fn_allow: &[
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "erase_create",
                reason: "takes the rows of a held remap deleted for good (IDENTITY §8.7); no fast-path answer",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/relations.rs",
                func: "legacy_fast_path",
                reason: "core's one positive predicate",
            },
            FnAllow {
                file: "crates/chorus-core/src/identity/presence.rs",
                func: "access_pool_is_legacy",
                reason: "the predicate's access-pool half",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "uses_legacy_fast_path",
                reason: "the one server gate",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "REL_TYPES",
                reason: "the loader's relation types",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "RELATIONS",
                reason: "the loader's relation rows",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "lineage_unscoped",
                reason: "the one server remap probe (`remap::has_any`), never a fast-path answer",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "exclusion_on_chain",
                reason: "the one chain exclusion predicate definition",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/identity.rs",
                func: "policy_on",
                reason: "the sole caller of `exclusion_on_chain` (the exact 4b/4c fan-out shortcut)",
            },
            FnAllow {
                file: "crates/chorus-server/src/identity_release.rs",
                func: "live_rows",
                reason: "stage relation releases and take away what current audiences no longer allow (R2f2b)",
            },
            FnAllow {
                file: "crates/chorus-server/src/identity_release.rs",
                func: "has_relations",
                reason: "the probe that keeps staging free for accounts without relations (R2f2b)",
            },
            FnAllow {
                file: "crates/chorus-server/src/identity_release.rs",
                func: "relations_ending_at",
                reason: "accounts to restage for member or membership changes at a relation end (R2f2b)",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/write/owner.rs",
                func: "stored_target",
                reason: "a sparse write's stored v1 target",
            },
            FnAllow {
                file: "crates/chorus-server/src/project.rs",
                func: "write",
                reason: "replace the projected relationship ends",
            },
            FnAllow {
                file: "crates/chorus-server/src/access/write/owner.rs",
                func: "foreign_reference",
                reason: "validate sparse relationship writes against the stored row and type",
            },
            FnAllow {
                file: "crates/chorus-server/src/identity_release.rs",
                func: "own_relations",
                reason: "the owner's own live rows, for its own profile and Journal views only (R2f2b)",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "REMAPS",
                reason: "load the account remaps by their owning account",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "REMAP_ENTRIES",
                reason: "load entries through their owning remap",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "REMAP_MEMBERS",
                reason: "load members through their owning remap",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "HAS_ANY",
                reason: "the account remap presence probe",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "has_owned_create",
                reason: "keyed ownership check for remap::share Stop without decoding projection fields",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap/plan.rs",
                func: "HEADERS",
                reason: "an account's own remaps with a plan, for the one module that unpacks them (D-548)",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "refusal",
                reason: "reject an already applied remap id",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "recompute_reversals",
                reason: "recompute projected remap.reversed_* winners via lineage::winning_reversal under held exclusions (I2a2a, D-544)",
            },
            FnAllow {
                file: "crates/chorus-server/src/remap.rs",
                func: "write_reversal",
                reason: "deletes the row of a reversal without its create once no reversal wins",
            },
        ],
        patterns: &[
            MatchKind::CodeWord("legacy_fast_path"),
            MatchKind::CodeWord("access_pool_is_legacy"),
            MatchKind::Imported { module: "remap", names: &["has_any"] },
            MatchKind::CodeWord("exclusion_on_chain"),
            MatchKind::CodeWord("has_remaps"),
            MatchKind::CodeWord("no_contains"),
            MatchKind::CodeWord("beyond_listing"),
            MatchKind::CodeWord("beyond_containment"),
            MatchKind::StringSqlPhrase(&["FROM", "relationship"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relationship"]),
            MatchKind::StringSqlPhrase(&["FROM", "relationship_type"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relationship_type"]),
            MatchKind::StringSqlPhrase(&["FROM", "relation_end"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relation_end"]),
            MatchKind::StringSqlPhrase(&["FROM", "remap"]),
            MatchKind::StringSqlPhrase(&["JOIN", "remap"]),
        ],
        allow: &[],
    },
    Rule {
        name: "R2f2b: raw relation rows only in access/identity, identity_release, ingest and project (zero profiles.rs exemption)",
        patterns: &[
            MatchKind::StringSqlPhrase(&["FROM", "relationship"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relationship"]),
            MatchKind::StringSqlPhrase(&["FROM", "relationship_type"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relationship_type"]),
            MatchKind::StringSqlPhrase(&["FROM", "relation_end"]),
            MatchKind::StringSqlPhrase(&["JOIN", "relation_end"]),
        ],
        // IDENTITY_STEP2 §4 also permits exports.rs and data_locations.rs; neither reads these
        // tables with SQL today, and an entry that matches nothing fails as stale.
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/access/identity.rs", reason: "the identity loader" },
            AllowEntry {
                file: "crates/chorus-server/src/identity_release.rs",
                reason: "the one external relation reader and its staging",
            },
            AllowEntry { file: "crates/chorus-server/src/access/write/owner.rs", reason: "write validation" },
            AllowEntry { file: "crates/chorus-server/src/project.rs", reason: "the projection" },
        ],
        fn_allow: &[],
    },
];

/// The six external surfaces (IDENTITY_STEP2 §4, R2f2b): they read relations and `others` only
/// through `identity_release::visible_relations` / `released_others`, never `one_shown`, a
/// config's `relations` or the owner's own live rows.
const EXTERNAL_SURFACES: &[&str] =
    &["profiles.rs", "posts.rs", "spaces.rs", "blobs.rs", "notifier.rs", "space_fronts.rs"];
const SURFACE_RULE: &str = "R2f2b: an external surface reads raw relations";
const SURFACE_PATTERNS: &[MatchKind] = &[
    MatchKind::CodeWord("one_shown"),
    MatchKind::StringWord("one_shown"),
    MatchKind::CodeWord("relations"),
    MatchKind::CodeWord("one_shown_external"),
    MatchKind::CodeWord("own_relations"),
];

fn in_ranges(pos: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(s, e)| pos >= s && pos < e)
}

fn contains_word_ci(hay: &str, word: &str, case_insensitive: bool) -> bool {
    let h: Vec<char> = hay.chars().collect();
    let w: Vec<char> = word.chars().collect();
    if w.is_empty() || h.len() < w.len() {
        return false;
    }
    for i in 0..=h.len() - w.len() {
        let matched = h[i..i + w.len()]
            .iter()
            .zip(w.iter())
            .all(|(a, b)| if case_insensitive { a.eq_ignore_ascii_case(b) } else { a == b });
        if matched && (i == 0 || !is_ident(h[i - 1])) && (i + w.len() == h.len() || !is_ident(h[i + w.len()])) {
            return true;
        }
    }
    false
}

fn contains_sql_phrase(hay: &str, words: &[&str]) -> bool {
    let tokens: Vec<&str> = hay.split(|c: char| !is_ident(c)).filter(|t| !t.is_empty()).collect();
    tokens.windows(words.len()).any(|win| win.iter().zip(words).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

/// The lexer has blanked comments in the gap. Accept string addition, nested concat!
/// calls and named format! arguments, but stop at unrelated code.
fn literals_adjacent(gap: &[char]) -> bool {
    let compact: String = gap.iter().filter(|c| !c.is_whitespace()).collect();
    let mut rest = compact.as_str();
    while !rest.is_empty() {
        if let Some(tail) = rest
            .strip_prefix(".to_string()+")
            .or_else(|| rest.strip_prefix(".to_owned()+"))
            .or_else(|| rest.strip_prefix("concat!("))
        {
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix(',') {
            let after_name = tail.trim_start_matches(is_ident);
            rest = if after_name.len() < tail.len() { after_name.strip_prefix('=').unwrap_or(tail) } else { tail };
        } else if rest.starts_with(['"', '#', '+', '&', '(', ')']) {
            rest = &rest[1..];
        } else {
            return matches!(rest.trim_end_matches(['#', '"']), "r" | "br" | "cr") && rest.ends_with('"');
        }
    }
    true
}

fn path_positions(code: &[char], test_ranges: &[(usize, usize)], pat: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let pw: Vec<char> = pat.chars().collect();
    if pw.is_empty() || code.len() < pw.len() {
        return out;
    }
    let last_ident = pw.last().is_some_and(|c| is_ident(*c));
    for i in 0..=code.len() - pw.len() {
        if in_ranges(i, test_ranges) {
            continue;
        }
        if code[i..i + pw.len()] == pw
            && (i == 0 || !is_ident(code[i - 1]))
            && (!last_ident || i + pw.len() == code.len() || !is_ident(code[i + pw.len()]))
        {
            out.push(i);
        }
    }
    out
}

fn prod_code_chars(lexed: &Lexed, test_ranges: &[(usize, usize)]) -> Vec<char> {
    let mut chars = lexed.code.clone();
    for &(s, e) in test_ranges {
        for c in &mut chars[s..e] {
            if *c != '\n' {
                *c = ' ';
            }
        }
    }
    chars
}

struct ParsedSource<'a> {
    rel: &'a str,
    lexed: Lexed,
    test_ranges: Vec<(usize, usize)>,
    prod_chars: Vec<char>,
    prod_text: String,
    fns: Vec<(usize, usize, String)>,
    live_strings: Vec<(usize, String)>,
    fn_defs: Vec<(usize, String)>,
}

/// Where `kind` hits in `src`: the start of each matching string literal, of each matching code
/// word, or of each matching code line (`CodePath` hits report position 0: whole-file only).
fn kind_hits(src: &ParsedSource<'_>, kind: MatchKind) -> Vec<usize> {
    let lit_hits = |pred: &dyn Fn(&str) -> bool| -> Vec<usize> {
        src.live_strings.iter().filter(|(_, text)| pred(text)).map(|(st, _)| *st).collect()
    };
    // SQL phrases are also matched across literals that end up in one string (R2f2b review
    // finding 3): each literal alone, and each run of literals separated only by quotes,
    // whitespace, commas, `+`, `&`, parentheses and raw-string markers (`concat!` and `format!`
    // arguments, `String + &str`), joined exactly as they concatenate.
    let sql_hits = |pred: &dyn Fn(&str) -> bool| -> Vec<usize> {
        let mut out = lit_hits(pred);
        let live: Vec<(usize, usize)> =
            src.lexed.strings.iter().copied().filter(|&(st, _)| !in_ranges(st, &src.test_ranges)).collect();
        let mut i = 0;
        while i < live.len() {
            let mut joined: String = src.lexed.chars[live[i].0..live[i].1].iter().collect();
            let mut j = i + 1;
            while j < live.len() && literals_adjacent(&src.lexed.code[live[j - 1].1..live[j].0]) {
                joined.extend(&src.lexed.chars[live[j].0..live[j].1]);
                j += 1;
            }
            if j > i + 1 && pred(&joined) {
                out.push(live[i].0);
            }
            i = j;
        }
        out.sort_unstable();
        out.dedup();
        out
    };
    match kind {
        MatchKind::StringWord(w) => lit_hits(&|s| contains_word_ci(s, w, false)),
        MatchKind::StringSubstr(sub) => lit_hits(&|s| s.contains(sub)),
        MatchKind::StringWordWithAny { anchor, companions } => lit_hits(&|s| {
            contains_word_ci(s, anchor, false)
                && companions.iter().any(|c| s.contains(c) || contains_word_ci(s, c, true))
        }),
        MatchKind::StringSqlPhrase(words) => sql_hits(&|s| contains_sql_phrase(s, words)),
        MatchKind::StringWordsAll(words) => lit_hits(&|s| words.iter().all(|w| contains_word_ci(s, w, false))),
        MatchKind::ScopeAccessWrite => sql_hits(&|s| {
            contains_word_ci(s, "scope_access", false)
                && (contains_sql_phrase(s, &["INTO", "scope_access"])
                    || contains_sql_phrase(s, &["DELETE", "FROM", "scope_access"])
                    || contains_sql_phrase(s, &["UPDATE", "scope_access"]))
        }),
        MatchKind::StringsNear { first, second, within } => src
            .live_strings
            .iter()
            .filter(|(_, text)| text == second)
            .filter(|(at, _)| {
                src.live_strings.iter().any(|(other, t)| first.contains(&t.as_str()) && other.abs_diff(*at) <= within)
            })
            .map(|(at, _)| *at)
            .collect(),
        MatchKind::ModeInList => lit_hits(&|s| {
            s.match_indices("'$.mode')").any(|(at, m)| {
                let rest = s[at + m.len()..].trim_start();
                rest.get(..2).is_some_and(|w| w.eq_ignore_ascii_case("IN")) && rest[2..].trim_start().starts_with('(')
            })
        }),
        MatchKind::Imported { module, names } => imported_hits(&src.prod_chars, module, names),
        MatchKind::CodeWord(w) => keyword_at(&src.prod_chars, w),
        MatchKind::CodePath(p) => path_positions(&src.lexed.code, &src.test_ranges, p),
        MatchKind::CodeLineBoth(a, b) => {
            let mut out = Vec::new();
            let mut at = 0;
            for line in src.prod_text.split('\n') {
                if contains_word_ci(line, a, false) && contains_word_ci(line, b, false) {
                    out.push(at);
                }
                at += line.chars().count() + 1;
            }
            out
        }
        MatchKind::FnDef(name) => src.fn_defs.iter().filter(|(_, n)| n == name).map(|(at, _)| *at).collect(),
        MatchKind::NumericCapLevel => {
            let mut out = Vec::new();
            for &(st, en) in &src.lexed.strings {
                if in_ranges(st, &src.test_ranges) {
                    continue;
                }
                let lit: String = src.lexed.chars[st..en].iter().collect();
                if lit.trim_matches('"') == "ident" {
                    let pos = st.min(src.prod_chars.len());
                    let start = src.prod_chars[..pos].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
                    let end =
                        src.prod_chars[pos..].iter().position(|&c| c == '\n').map_or(src.prod_chars.len(), |i| pos + i);
                    let line: String = src.prod_chars[start..end].iter().collect();
                    if line.contains("strip_prefix") && line.contains("parse") {
                        out.push(st);
                    }
                }
            }
            out
        }
    }
}

/// [`MatchKind::Imported`]'s hits in production code `code` (test modules already blanked).
fn imported_hits(code: &[char], module: &str, wanted: &[&str]) -> Vec<usize> {
    let last = module.rsplit("::").next().unwrap_or(module);
    let join = |head: &str, rest: &str| if rest.is_empty() { head.to_string() } else { format!("{head}::{rest}") };
    // `path` names `module::rest`: all of it or its trailing segments, or the module reached as a
    // sibling (`super::access::rest`, `self::access::rest`), as core's own modules reach it
    let names = |path: &str, rest: &str| -> bool {
        let whole = join(module, rest);
        let local = join(last, rest);
        path == whole
            || path.ends_with(&format!("::{whole}"))
            || path == format!("super::{local}")
            || path == format!("self::{local}")
    };
    let exported = |at: usize| {
        let before: String = code[at.saturating_sub(40)..at].iter().collect();
        let item = before.rsplit([';', '{', '}']).next().unwrap_or_default();
        contains_word_ci(item, "pub", false)
    };
    let mut modules: BTreeSet<String> = BTreeSet::from([last.to_string()]);
    let mut items: BTreeSet<String> = BTreeSet::new();
    let mut uses: Vec<(usize, usize)> = Vec::new();
    let mut out = Vec::new();
    for (at, end, leaves) in use_items(code) {
        uses.push((at, end));
        for (path, alias) in leaves {
            if names(&path, "") {
                modules.insert(alias);
            } else if names(&path, "*") {
                out.push(at); // a glob import hides every use of the names
            } else if wanted.iter().any(|n| names(&path, n)) {
                items.insert(alias);
                // handed on under this module's name, where its uses are no longer found
                if exported(at) {
                    out.push(at);
                }
            }
        }
    }
    let in_use = |pos: usize| uses.iter().any(|&(s, e)| pos >= s && pos < e);
    let ident_at = |k: usize| -> String { code[k..].iter().take_while(|c| is_ident(**c)).collect() };
    for alias in &modules {
        for at in keyword_at(code, alias) {
            if in_use(at) {
                continue;
            }
            let s = skip_ws(code, at + alias.chars().count());
            if code.get(s) == Some(&':') && code.get(s + 1) == Some(&':') {
                let name = ident_at(skip_ws(code, s + 2));
                if wanted.contains(&name.as_str()) {
                    out.push(at);
                }
            }
        }
    }
    for alias in &items {
        for at in keyword_at(code, alias) {
            if !in_use(at) && !preceded_by_path(code, at) {
                out.push(at);
            }
        }
    }
    out
}

/// Every `fn name … { … }` in `code` as (from the `fn` keyword, past its closing brace, name),
/// and every `const NAME … ;` item (to its `;` at brace depth 0), so a rule can allow one constant.
fn fn_ranges(code: &[char]) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for at in keyword_at(code, "const") {
        let before = code[..at].iter().rev().find(|c| !c.is_whitespace());
        if matches!(before, Some('<' | ',')) {
            continue; // a const generic parameter
        }
        let start = skip_ws(code, at + 5);
        let name: String = code[start..].iter().take_while(|c| is_ident(**c)).collect();
        if name.is_empty() || name == "fn" || name == "unsafe" || name == "async" {
            continue; // `const fn`, `const { … }`
        }
        let mut depth = 0i64;
        let Some(end) = (start..code.len()).find(|&i| {
            match code[i] {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                ';' if depth == 0 => return true,
                _ => {}
            }
            false
        }) else {
            continue;
        };
        out.push((at, end + 1, name));
    }
    for at in keyword_at(code, "fn") {
        let start = skip_ws(code, at + 2);
        let name: String = code[start..].iter().take_while(|c| is_ident(**c)).collect();
        if name.is_empty() {
            continue; // a `fn(..)` pointer type
        }
        let Some(open) = (start..code.len()).find(|&i| code[i] == '{' || code[i] == ';') else { continue };
        if code[open] == ';' {
            continue; // a declaration without a body
        }
        out.push((at, block_end(code, open), name));
    }
    out
}

/// The innermost function around `pos`, if any.
fn enclosing_fn(ranges: &[(usize, usize, String)], pos: usize) -> Option<&str> {
    ranges.iter().filter(|(s, e, _)| *s <= pos && pos < *e).min_by_key(|(s, e, _)| e - s).map(|(_, _, n)| n.as_str())
}

// These large functions each own one operation, not every pattern in their rule.
fn permitted_site(src: &ParsedSource<'_>, func: &str, pos: usize) -> bool {
    match (src.rel, func) {
        ("crates/chorus-server/src/access/identity.rs", "load_config") => {
            let call = "remap::load(conn,account)?";
            src.lexed.code[pos..].iter().copied().filter(|c| !c.is_whitespace()).take(call.len()).eq(call.chars())
        }
        ("crates/chorus-server/src/project.rs", "write") => src.lexed.strings.iter().any(|&(start, end)| {
            start == pos
                && src.lexed.chars[start..end]
                    .iter()
                    .copied()
                    .eq("DELETE FROM relation_end WHERE relationship_id=?1".chars())
        }),
        _ => true,
    }
}

fn audit_files(files: &[(&str, &str)], check_stale: bool) -> Vec<String> {
    let mut violations = Vec::new();
    let parsed: Vec<ParsedSource<'_>> = files
        .iter()
        .map(|&(rel, text)| {
            let lexed = lex(text);
            let test_ranges = test_module_ranges(&lexed.code);
            let prod_chars = prod_code_chars(&lexed, &test_ranges);
            let prod_text: String = prod_chars.iter().collect();
            let fns = fn_ranges(&lexed.code);
            let live_strings: Vec<(usize, String)> = lexed
                .strings
                .iter()
                .filter(|&&(st, _)| !in_ranges(st, &test_ranges))
                .map(|&(st, en)| (st, lexed.chars[st..en].iter().collect()))
                .collect();
            let fn_defs: Vec<(usize, String)> = keyword_at(&prod_chars, "fn")
                .into_iter()
                .filter_map(|at| {
                    let mut k = at + 2;
                    while prod_chars.get(k).is_some_and(|c| c.is_whitespace()) {
                        k += 1;
                    }
                    let end = (k..prod_chars.len()).find(|&j| !is_ident(prod_chars[j])).unwrap_or(prod_chars.len());
                    (k < end).then(|| (at, prod_chars[k..end].iter().collect()))
                })
                .collect();
            ParsedSource { rel, lexed, test_ranges, prod_chars, prod_text, fns, live_strings, fn_defs }
        })
        .collect();

    for src in &parsed {
        let surface =
            src.rel.strip_prefix("crates/chorus-server/src/").is_some_and(|file| EXTERNAL_SURFACES.contains(&file));
        if !surface {
            continue;
        }
        for pos in SURFACE_PATTERNS.iter().flat_map(|&kind| kind_hits(src, kind)).collect::<BTreeSet<_>>() {
            violations.push(format!(
                "[{SURFACE_RULE}] in `{}` (fn `{}`)",
                src.rel,
                enclosing_fn(&src.fns, pos).unwrap_or("<none>")
            ));
        }
    }
    for rule in RULES {
        let allow_set: BTreeSet<&str> = rule.allow.iter().map(|e| e.file).collect();
        assert_eq!(allow_set.len(), rule.allow.len(), "duplicate allow entry in rule `{}`", rule.name);
        let mut matched_files = BTreeSet::new();
        let mut matched_fns = BTreeSet::new();
        for src in &parsed {
            let hits: BTreeSet<usize> = rule.patterns.iter().flat_map(|&kind| kind_hits(src, kind)).collect();
            if hits.is_empty() {
                continue;
            }
            matched_files.insert(src.rel);
            if allow_set.contains(src.rel) {
                continue;
            }
            for pos in hits {
                let func = enclosing_fn(&src.fns, pos);
                if let Some(f) = func
                    && rule.fn_allow.iter().any(|a| a.file == src.rel && a.func == f)
                    && permitted_site(src, f, pos)
                {
                    matched_fns.insert((src.rel, f.to_string()));
                    continue;
                }
                violations.push(format!(
                    "[{}] pattern leaked outside allow-list in `{}` (fn `{}`)",
                    rule.name,
                    src.rel,
                    func.unwrap_or("<none>")
                ));
            }
        }
        if check_stale {
            for entry in rule.allow {
                assert!(!entry.reason.is_empty(), "allow entry `{}` must have a reason", entry.file);
                if !matched_files.contains(entry.file) {
                    violations.push(format!(
                        "[{}] stale allow-list entry `{}` ({}) no longer matches production code",
                        rule.name, entry.file, entry.reason
                    ));
                }
            }
            for entry in rule.fn_allow {
                assert!(!entry.reason.is_empty(), "fn allow entry `{}` must have a reason", entry.func);
                if !matched_fns.contains(&(entry.file, entry.func.to_string())) {
                    violations.push(format!(
                        "[{}] stale fn allow-list entry `{}::{}` ({}) no longer matches production code",
                        rule.name, entry.file, entry.func, entry.reason
                    ));
                }
            }
        }
    }
    violations
}

fn is_external_test_module(path: &Path) -> bool {
    common::source_scan::is_external_test_module(path)
}

#[test]
fn access_choke_points_hold_across_server_and_core() {
    let root = workspace_root();
    let mut paths = Vec::new();
    collect_rs_files(&root.join("crates/chorus-server/src"), &mut paths);
    collect_rs_files(&root.join("crates/chorus-core/src"), &mut paths);
    paths.retain(|p| !is_external_test_module(p));
    paths.sort();

    let owned: Vec<(String, String)> = paths
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
            let text = std::fs::read_to_string(&p).unwrap();
            (rel, text)
        })
        .collect();
    let refs: Vec<(&str, &str)> = owned.iter().map(|(r, t)| (r.as_str(), t.as_str())).collect();

    let violations = audit_files(&refs, true);
    assert!(violations.is_empty(), "§6.5 access choke-point violations:\n{}", violations.join("\n"));
}

#[test]
fn loader_and_projector_cannot_hide_other_reads_in_allowed_functions() {
    for (path, code, rule) in [
        (
            "crates/chorus-server/src/access/identity.rs",
            "fn load_config() { remap::load(conn, account)?; lineage::resolve_current(id); }",
            "lineage resolution / remap::load",
        ),
        (
            "crates/chorus-server/src/project.rs",
            r#"fn write() { exec("DELETE FROM relation_end WHERE relationship_id=?1"); query("SELECT id FROM relationship"); }"#,
            "no ad-hoc remap or relation shortcut",
        ),
    ] {
        let hits = audit_files(&[(path, code)], false);
        assert_eq!(hits.iter().filter(|hit| hit.contains(rule)).count(), 1, "{path}: {hits:?}");
    }
}

#[test]
fn external_relation_bypasses() {
    let strict = "R2f2b: raw relation rows only in";
    for module in ["profiles", "posts", "spaces", "blobs", "notifier", "space_fronts"] {
        let path = format!("crates/chorus-server/src/{module}.rs");
        // the helpers R2a2 isolated in profiles.rs, under their old names, an aliased and
        // whitespace-varied FROM, a JOIN and the relation_end table
        let separate = r#"fn read() { query("FROM "); unrelated(); query("relationship"); }"#;
        assert!(!audit_files(&[(&path, separate)], false).iter().any(|h| h.contains(strict)));
        let mut missed = Vec::new();
        for code in [
            r#"fn read() { query(&("FROM ".to_owned() + "relationship")); }"#,
            r#"fn read() { query(concat!("FROM ", /* gap */ "relationship")); }"#,
            r#"fn read() { query(concat!("FROM ", // gap
                "relationship")); }"#,
            r#"fn read() { query(&("FROM ".to_string() + "relationship")); }"#,
            r#"fn read() { query(&format!("{a}{b}", a="FROM ", b="relationship")); }"#,
            r#"fn read() { query(concat!("FROM ", concat!("relation", "ship"))); }"#,
        ] {
            if !audit_files(&[(&path, code)], false).iter().any(|h| h.contains(strict)) {
                missed.push(code);
            }
        }
        assert!(missed.is_empty(), "{path}: {missed:#?}");
        for code in [
            "fn listed_relationships() { query(\"SELECT r.id FrOm  \n relationship AS r\"); }",
            "fn stored_target() { query(\"SELECT to_kind,to_id FROM relationship WHERE id=?1\"); }",
            "fn read() { query(\"SELECT 1 FROM member m join\trelationship_type t ON t.id=m.id\"); }",
            "fn read() { query(\"SELECT * FROM relation_end e\"); }",
            // R2f2b review finding 3: the phrase split across literals that end up in one string
            "fn read() { query(concat!(\"SELECT r.id FROM \", \"relationship r\")); }",
            "fn read() { query(concat!(\"SELECT * \", \"FROM\", \" \", \"relationship\")); }",
            "fn read() { query(concat!(\"SELECT 1 FROM member m JOIN\",\n \" relationship_type t\")); }",
            "fn read() { query(&format!(\"{}{}\", \"SELECT * FROM \", \"relation_end e\")); }",
            "fn read() { query(&(String::from(\"SELECT id FROM \") + \"relationship\")); }",
            "fn read() { query(concat!(\"SELECT id FR\", \"OM relationship\")); }",
        ] {
            let hits = audit_files(&[(&path, code)], false);
            assert!(hits.iter().any(|h| h.contains(strict)), "{path}: {code}: {hits:?}");
        }
        for code in [
            "fn read() { cfg.relations.iter(); }",
            "fn read() { row.one_shown; }",
            "fn read() { q(\"SELECT one_shown FROM x\"); }",
            "fn read() { expand::one_shown_external(&r, s); }",
            "fn read() { crate::identity_release::own_relations(c, o, m); }",
        ] {
            let hits = audit_files(&[(&path, code)], false);
            assert!(hits.iter().any(|h| h.contains(SURFACE_RULE)), "{path}: {code}: {hits:?}");
        }
        // the one reader is the way in
        let ok = "fn read() { crate::identity_release::visible_relations(c, v, o, m); identity_release::released_others(c, o, v); }";
        assert!(audit_files(&[(&path, ok)], false).is_empty(), "{path}");
    }
    // A raw read moved to a module that is not on the list is caught too.
    let hits = audit_files(
        &[("crates/chorus-server/src/api_journal.rs", "fn profile() { q(\"SELECT id FROM relationship\"); }")],
        false,
    );
    assert!(hits.iter().any(|h| h.contains(strict)), "{hits:?}");
}

#[test]
fn relation_sql_exceptions_do_not_cover_sibling_functions() {
    for module in ["project", "ingest", "api_journal", "remap"] {
        let path = format!("crates/chorus-server/src/{module}.rs");
        let src = r#"fn shortcut() { query("SELECT id FROM relationship"); }"#;
        let violations = audit_files(&[(&path, src)], false);
        assert!(
            violations.iter().any(|v| v.contains("no ad-hoc remap or relation shortcut")),
            "{path}: {violations:?}"
        );
    }
}

#[test]
fn remap_probe_aliases_cannot_bypass_either_guard() {
    for (import, probe) in [
        ("use crate::remap::{has_any as any_remap};", "any_remap"),
        ("use crate::remap as history;", "history::has_any"),
    ] {
        let src = format!("{import} impl ChatReader {{ fn alias_probe() {{ {probe}(c, a); }} }}");
        let violations = audit_files(&[("crates/chorus-server/src/access/identity.rs", &src)], false);
        for rule in ["lineage resolution / remap::load", "no ad-hoc remap or relation shortcut"] {
            assert!(
                violations.iter().any(|v| v.contains(rule) && v.contains("fn `alias_probe`")),
                "{rule} missed {probe}: {violations:?}"
            );
        }
    }
}

#[test]
fn choke_point_catches_planted_bypasses_and_ignores_tests_and_comments() {
    let planted = [
        (
            "crates/chorus-server/src/api_rogue_perm.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM channel_permission\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_member.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM space_member WHERE is_present = 1\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_vis.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM message m WHERE json_extract(m.visibility, '$.mode') = 'all'\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_vis_null.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM message m WHERE m.visibility IS NULL\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_cte.rs",
            "fn q() -> &'static str { \"WITH RECURSIVE x AS (SELECT parent_message_id FROM channel) SELECT * FROM x\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_id.rs",
            "fn q() { let _ = chorus_core::identity::access::server_chat_policy; let _ = \"chat_exclude:\"; }",
        ),
        (
            "crates/chorus-server/src/api_rogue_scope.rs",
            "fn q() -> &'static str { \"INSERT INTO scope_access(account_id, scope) VALUES (?1, ?2)\" }",
        ),
        ("crates/chorus-server/src/api_rogue_subj.rs", "fn q(o: &Op) { let _ = chorus_core::op::message_subject(o); }"),
        // r9 medium 3: an unclassified refusal and a refusal ack with no gate class
        (
            "crates/chorus-server/src/api_rogue_refusal.rs",
            "fn q(o: &Op) -> AckResult { AckResult::err(o.id.clone(), \"forbidden\", \"no\".into(), false) }",
        ),
        (
            "crates/chorus-server/src/api_rogue_denial.rs",
            "fn q() -> WriteDenial { WriteDenial { code: \"forbidden\", message: String::new(), retry_after_ms: None } }",
        ),
        ("crates/chorus-server/src/api_rogue_aud.rs", "fn q() -> &'static str { \"SELECT 1 FROM bucket_assignment\" }"),
        // a second read answer defined outside `access/` (slice 1b stage A)
        (
            "crates/chorus-server/src/api_rogue_read.rs",
            "pub(crate) fn op_visible_to(c: &C, a: &str, o: &Op) -> bool { true }",
        ),
        // ... and `find`'s query back in a module of its own (stage B moved `search_view.rs` into
        // `access::read`, and Astra A-6's one-name exceptions went with it)
        ("crates/chorus-server/src/search_view.rs", "pub fn message_sql() -> String { String::new() }"),
        // A fourth copy of "member of the space" inside files the wider `space_member` rule allows.
        (
            "crates/chorus-server/src/spaces.rs",
            "fn q() -> &'static str { \"SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1 AND owner_account_id = ?2)
                 OR EXISTS(SELECT 1 FROM space_member WHERE space_id = ?1 AND account_id = ?2 AND is_present)\" }",
        ),
        (
            "crates/chorus-server/src/visibility.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM space s LEFT JOIN space_member m ON m.space_id = s.id
                 WHERE s.owner_account_id = ?1 OR (m.account_id = ?1 AND m.is_present)\" }",
        ),
        // r3 medium 2: a fallback copy inside the permissions file itself, outside `is_member`
        (
            "crates/chorus-server/src/perms.rs",
            "pub fn is_member() -> &'static str { \"SELECT 1\" }
             fn fallback_member() -> &'static str { \"SELECT EXISTS(SELECT 1 FROM space WHERE owner_account_id = ?1)
                 OR EXISTS(SELECT 1 FROM space_member WHERE account_id = ?1 AND is_present)\" }",
        ),
        // a second place that asks whether a write is accepted: by its path, an alias of the module, or bare
        (
            "crates/chorus-server/src/api_rogue_judge.rs",
            "fn ask(c: &C, s: &S, o: &Op) -> bool { write::judge(c, s, o, m, 0).unwrap().is_none() }
             fn part(c: &C, o: &Op) -> bool { write::for_tests::write_decision(c, \"a\", o, 0).unwrap().is_none() }
             fn side(c: &C, o: &Op) -> bool { write::imports_anothers(c, \"a\", o).unwrap() }",
        ),
        (
            "crates/chorus-server/src/api_rogue_judge_alias.rs",
            "use crate::access::write as w;
             fn ask(c: &C, s: &S, o: &Op) -> bool { w::judge(c, s, o, m, 0).unwrap().is_none() }",
        ),
        (
            "crates/chorus-server/src/api_rogue_judge_bare.rs",
            "use crate::access::write::judge as may;
             fn ask(c: &C, s: &S, o: &Op) -> bool { may(c, s, o, m, 0).unwrap().is_none() }",
        ),
        // ... a judge of its own, with refusals of its own
        (
            "crates/chorus-server/src/api_rogue_second.rs",
            "use crate::access::write::{StandingSite, WriteDenial as No};
             fn judged(o: &Op) -> Option<No> { Some(No::standing(StandingSite::ForeignScope, \"no\")) }",
        ),
        // ... and an op stored without one: called, imported bare, handed on, in SQL, through ingest's own doors
        (
            "crates/chorus-server/src/api_rogue_store.rs",
            "fn call(c: &C, o: &Op) { crate::oplog::insert(c, o, false, false).unwrap(); }
             fn sql(c: &C) { c.execute(\"INSERT OR IGNORE INTO op (id) VALUES (?1)\", []).unwrap(); }
             fn door(c: &C, o: &mut Op) { crate::ingest::store_unpacked(c, o, 0).unwrap(); }",
        ),
        (
            "crates/chorus-server/src/api_rogue_store_bare.rs",
            "use crate::oplog::insert as put;
             fn call(c: &C, o: &Op) { put(c, o, false, false).unwrap(); }",
        ),
        ("crates/chorus-server/src/api_rogue_store_export.rs", "pub(crate) use crate::oplog::insert as put;"),
        (
            "crates/chorus-server/src/ingest.rs",
            "fn beside(c: &C, o: &Op) { oplog::insert(c, o, false, false).unwrap(); }",
        ),
        // r3 medium 2: membership rebuilt from the role row, and a second roster release
        (
            "crates/chorus-server/src/api_rogue_role.rs",
            "fn q(c: &C, a: &str, s: &str) -> bool { owner == a || role(c, a, s).unwrap().is_some() }",
        ),
        (
            "crates/chorus-server/src/api_rogue_roster.rs",
            "fn q(c: &C, s: &str) -> Vec<Value> { crate::spaces::accounts_in(c, s).unwrap() }",
        ),
        // 1a review r4 (Opus) high 2: a second list of reference keys, a reader listing the modes
        // itself, and a third copy of the exclusion test inside the loader file the identity rule
        // allows as a whole
        ("crates/chorus-server/src/api_rogue_refs.rs", "const KEYS: [&str; 2] = [\"reply_to\", \"forward_of_id\"];"),
        (
            "crates/chorus-server/src/api_rogue_shape.rs",
            "fn q() -> &'static str { \"SELECT 1 FROM message m WHERE json_extract(m.visibility, '$.mode') IN ('all', 'members')\" }",
        ),
        (
            "crates/chorus-server/src/access/identity.rs",
            "fn exclusion_on_chain() -> bool { true }
             fn second_exclusion(c: &C) -> bool { c.prepare_cached(EXCLUDED_CHANNELS).is_ok() }
             fn third_exclusion() -> &'static str { \"SELECT 1 FROM pref WHERE key >= 'chat_exclude:'\" }",
        ),
        // I3a: a second reader of a remap's entries, and one inside the loader's file but outside `load`
        (
            "crates/chorus-server/src/api_rogue_remap.rs",
            "fn heirs() -> &'static str { \"SELECT member_id FROM remap_member WHERE side = 'to'\" }",
        ),
        // I3f: server consumers re-deriving lineage, `notify_member:` or `autoproxy:` outside `access::identity`
        ("crates/chorus-server/src/api_rogue_lineage.rs", "fn f(c: &C, a: &str) { let _ = crate::remap::load(c, a); }"),
        (
            "crates/chorus-server/src/activity.rs",
            "fn rogue_notify_pref(m: &str) -> String { format!(\"notify_member:{m}\") }",
        ),
        (
            "crates/chorus-server/src/messages.rs",
            "fn rogue_sticky_pref(ch: &str) -> String { format!(\"autoproxy:{ch}\") }",
        ),
        (
            "crates/chorus-server/src/remap.rs",
            "pub fn load() {}
fn shortcut() -> &'static str { \"SELECT mode FROM remap_entry\" }",
        ),
        // I3f r2 F7: lineage resolution imported and called bare, grouped and renamed, in the
        // server and in a core module outside the identity stages
        (
            "crates/chorus-server/src/api_rogue_bare_lineage.rs",
            "use chorus_core::identity::lineage::{Lineage, resolve_current as heirs};
             fn f(l: &Lineage) -> Vec<String> { heirs(l, &[], 0) }",
        ),
        (
            "crates/chorus-core/src/front_rogue.rs",
            "use crate::identity::lineage::*;
             fn f(l: &Lineage) -> Vec<String> { Vec::new() }",
        ),
        (
            "crates/chorus-core/src/speaker.rs",
            "fn live_heirs() {}
             fn rogue_heirs(l: &L) { let _ = crate::identity::lineage::ancestors(l, \"m\", 0); }",
        ),
        // I3f r2 F7: a second kept set, by SQL or by name, and stage 4 asked from outside
        // `access::identity`, through an aliased module or a bare import
        (
            "crates/chorus-server/src/access/identity.rs",
            "pub(crate) fn with_parts() {}
             fn rogue_kept() -> &'static str { \"SELECT 1 FROM pref WHERE key = 'member_subsystem:' || ?2\" }",
        ),
        (
            "crates/chorus-server/src/api_rogue_kept.rs",
            "use chorus_core::identity::access as stage4;
             fn f(c: &C, k: &K) -> bool { stage4::kept_open(c, k, \"\", S, K, &[], |_| true) }",
        ),
        (
            "crates/chorus-server/src/api_rogue_audience.rs",
            "use chorus_core::identity::access::{Readers, audience};
             fn f(c: &C, k: &K) -> Readers { audience(c, k, None) }",
        ),
        ("crates/chorus-core/src/identity/expand.rs", "pub fn kept_for() -> Vec<String> { Vec::new() }"),
        // D-536 (R2a1): planted bypasses for `add_need(` and numeric capability level gating.
        (
            "crates/chorus-server/src/api_rogue_need.rs",
            r#"pub fn f(c: &C) { crate::accounts::add_need(c, "a", "ident4"); }"#,
        ),
        (
            "crates/chorus-core/src/api_rogue_level.rs",
            "pub fn f(ident_level: u8, needs_ident_level: u8) -> bool { ident_level < needs_ident_level }",
        ),
        (
            "crates/chorus-server/src/api_rogue_parse_level.rs",
            r#"pub fn f(cap: &str) -> u8 { cap.strip_prefix("ident").unwrap().parse().unwrap() }"#,
        ),
        // R2a2: ad-hoc fast-path shortcuts in the readers, by name and by SQL, and core's
        // predicate asked outside the one server gate
        (
            "crates/chorus-server/src/access/read.rs",
            "fn has_remaps(c: &C, a: &str) -> bool { c.query_row(\"SELECT EXISTS(SELECT 1 FROM remap WHERE account_id = ?1)\", [a], |r| r.get(0)).unwrap() }",
        ),
        (
            "crates/chorus-server/src/perms.rs",
            "fn no_contains() -> &'static str { \"SELECT NOT EXISTS(SELECT 1 FROM relationship WHERE account_id = ?1)\" }",
        ),
        (
            "crates/chorus-server/src/activity.rs",
            "fn rogue_fast(c: &Config, f: &Fronts) -> bool { chorus_core::identity::legacy_fast_path(c, f) }",
        ),
        // R2a2 review L5: a second shortcut inside the choke-point module, outside the named
        // functions (`ChatReader`) asking the remap probe or the chain exclusion directly
        (
            "crates/chorus-server/src/access/identity.rs",
            "impl ChatReader {
                fn rogue_shortcut(&self, c: &C, a: &str) -> bool {
                    crate::remap::has_any(c, a).unwrap_or(false) || exclusion_on_chain(c, a, &[], &mut None).unwrap_or(true)
                }
            }",
        ),
        // Non-access / comment / test module mentions must NEVER falsely fail
        (
            "crates/chorus-server/src/innocent_clean.rs",
            r#"
            // channel_permission, server_chat_policy, WITH RECURSIVE, INSERT INTO scope_access
            pub fn non_access_count() -> &'static str { "SELECT count(*) FROM space_member" }
            pub fn list_meta() -> &'static str { "SELECT l.visibility FROM member_list l WHERE l.deleted_at IS NULL" }
            pub fn help_prose() -> &'static str { "Scope digests: filtered (per-op visibility)" }
            pub fn one_field(p: &Value) -> Option<&str> { p.get("forward_of_id").and_then(Value::as_str) }
            #[cfg(test)]
            mod tests {
                fn fixture() {
                    let _ = "SELECT 1 FROM channel_permission";
                    let _ = "INSERT INTO scope_access VALUES (?1, ?2)";
                    let _ = crate::access::identity::server_chat_policy;
                }
            }
            "#,
        ),
    ];

    let violations = audit_files(&planted, false);
    for expected_file in [
        "only `access::write::judge`, asked by ingest and the remap unpacker] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_judge.rs` (fn `ask`)",
        "only `access::write::judge`, asked by ingest and the remap unpacker] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_judge.rs` (fn `part`)",
        "only `access::write::judge`, asked by ingest and the remap unpacker] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_judge.rs` (fn `side`)",
        "only `access::write::judge`, asked by ingest and the remap unpacker] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_judge_alias.rs` (fn `ask`)",
        "only `access::write::judge`, asked by ingest and the remap unpacker] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_judge_bare.rs`",
        "its key and erase checks alone (`WriteDenial`)] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_second.rs`",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_store.rs` (fn `call`)",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_store.rs` (fn `sql`)",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_store.rs` (fn `door`)",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_store_bare.rs` (fn `call`)",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_store_export.rs`",
        "or by the server's own named writers] pattern leaked outside allow-list in `crates/chorus-server/src/ingest.rs` (fn `beside`)",
        "api_rogue_perm.rs",
        "api_rogue_member.rs",
        "api_rogue_vis.rs",
        "api_rogue_vis_null.rs",
        "api_rogue_cte.rs",
        "api_rogue_id.rs",
        "api_rogue_scope.rs",
        "api_rogue_subj.rs",
        "api_rogue_aud.rs",
        "api_rogue_read.rs",
        "read-side access answers defined outside access/] pattern leaked outside allow-list in `crates/chorus-server/src/search_view.rs`",
        "membership predicate (owner OR present member): only `access::rights::is_member`] pattern leaked outside allow-list in `crates/chorus-server/src/spaces.rs`",
        "membership predicate (owner OR present member): only `access::rights::is_member`] pattern leaked outside allow-list in `crates/chorus-server/src/visibility.rs`",
        "membership predicate (owner OR present member): only `access::rights::is_member`] pattern leaked outside allow-list in `crates/chorus-server/src/perms.rs` (fn `fallback_member`)",
        "from a role lookup: ask `access::rights::is_member`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_role.rs`",
        "roster release: only `access::redact::roster_for`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_roster.rs`",
        "reference keys: only `op::REFERENCE_KEYS`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_refs.rs` (fn `KEYS`)",
        "(the list of modes): only `access::item::message_row_shape_sql`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_shape.rs`",
        "chain: only `access::identity::exclusion_on_chain`] pattern leaked outside allow-list in `crates/chorus-server/src/access/identity.rs` (fn `second_exclusion`)",
        "chain: only `access::identity::exclusion_on_chain`] pattern leaked outside allow-list in `crates/chorus-server/src/access/identity.rs` (fn `third_exclusion`)",
        "declares its class: only `access::write::WriteDenial::standing|live`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_denial.rs`",
        "refusal ack on the write path: only `ingest::denial_ack`] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_refusal.rs`",
        "api_rogue_remap.rs",
        "only `lineage::from_rows` reads them (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/remap.rs` (fn `shortcut`)",
        "core's identity stages (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_bare_lineage.rs` (fn `f`)",
        "core's identity stages (D-443)] pattern leaked outside allow-list in `crates/chorus-core/src/front_rogue.rs`",
        "core's identity stages (D-443)] pattern leaked outside allow-list in `crates/chorus-core/src/speaker.rs` (fn `rogue_heirs`)",
        "asked by `access::identity` (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/access/identity.rs` (fn `with_parts`)",
        "asked by `access::identity` (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/access/identity.rs` (fn `rogue_kept`)",
        "asked by `access::identity` (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_kept.rs` (fn `f`)",
        "asked by `access::identity` (D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/api_rogue_audience.rs` (fn `f`)",
        "asked by `access::identity` (D-443)] pattern leaked outside allow-list in `crates/chorus-core/src/identity/expand.rs` (fn `kept_for`)",
        "api_rogue_need.rs",
        "api_rogue_level.rs",
        "api_rogue_parse_level.rs",
        "no ad-hoc remap or relation shortcut (R2a2, D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/access/read.rs` (fn `has_remaps`)",
        "no ad-hoc remap or relation shortcut (R2a2, D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/perms.rs` (fn `no_contains`)",
        "no ad-hoc remap or relation shortcut (R2a2, D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/activity.rs` (fn `rogue_fast`)",
        "no ad-hoc remap or relation shortcut (R2a2, D-443)] pattern leaked outside allow-list in `crates/chorus-server/src/access/identity.rs` (fn `rogue_shortcut`)",
    ] {
        assert!(
            violations.iter().any(|v| v.contains(expected_file)),
            "planted bypass `{expected_file}` was not caught! got: {violations:?}"
        );
    }
    assert!(
        !violations.iter().any(|v| v.contains("innocent_clean.rs")),
        "comments / test modules / plain space_member count must not false-positive: {violations:?}"
    );
}

/// IDENTITY §3.3 (I3a, D-443): the web and Android clients read a remap only through core
/// (`lineage::from_rows`, through the bridges), never from the projection's `remap_entry` or
/// `remap_member` rows themselves. One module per client may hand those rows to core's
/// `lineage_resolve_many` (I3d's brief), as the server's loader hands its SQL rows to `from_rows`:
/// `Replica::remaps` answers nothing while the app opens from its snapshot.
#[test]
fn clients_never_read_the_remap_rows_themselves() {
    const LOADERS: &[&str] = &[
        "web/src/lib/lineage.ts",
        // Android's (I3e): it only hands the rows to core, once per change of them
        "android/app/src/main/kotlin/garden/vayne/chorus/data/Lineage.kt",
    ];
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "node_modules" || n == "build" || n == "generated") {
                    continue;
                }
                walk(&p, out);
            } else if p.extension().is_some_and(|x| ["ts", "js", "svelte", "kt"].iter().any(|k| x == *k)) {
                out.push(p);
            }
        }
    }
    let root = workspace_root();
    let mut files = Vec::new();
    walk(&root.join("web/src"), &mut files);
    walk(&root.join("android/app/src/main"), &mut files);
    assert!(!files.is_empty(), "no client sources found under web/src or android/app/src/main");
    let readers: Vec<(String, String)> = files
        .iter()
        .map(|p| {
            let name = p.strip_prefix(&root).unwrap_or(p).display().to_string().replace('\\', "/");
            (name, std::fs::read_to_string(p).unwrap_or_default())
        })
        .filter(|(name, text)| {
            !name.ends_with(".test.ts") && (text.contains("remap_entry") || text.contains("remap_member"))
        })
        .collect();
    for loader in LOADERS {
        let text = readers.iter().find(|(name, _)| name == loader).map(|(_, text)| text);
        assert!(
            text.is_some_and(|t| t.contains("lineageResolveMany")),
            "{loader} no longer hands remap rows to core: take it off the list"
        );
    }
    let hits: Vec<&String> = readers.iter().map(|(name, _)| name).filter(|n| !LOADERS.contains(&n.as_str())).collect();
    assert!(hits.is_empty(), "read a remap through core's lineage, not its rows: {hits:?}");
}

/// I3m (IDENTITY §4.5, D-443): who stands in for an ended member is core's `stand_in`, over the lineage. The stored
/// `maintainer_id` itself is read by the lineage and written by the projections of it, here and on a device. Whoever
/// reads it elsewhere would keep a chat for somebody who is gone, or who has ended themselves.
#[test]
fn only_the_lineage_reads_a_remaps_maintainer() {
    const READERS: &[&str] = &[
        "crates/chorus-core/src/identity/lineage.rs",
        "crates/chorus-core/src/model.rs",
        "crates/chorus-server/src/remap.rs",
    ];
    let root = workspace_root();
    let mut paths = Vec::new();
    for dir in ["chorus-server", "chorus-core", "chorus-wasm", "chorus-ffi"] {
        collect_rs_files(&root.join("crates").join(dir).join("src"), &mut paths);
    }
    let mut readers: Vec<String> = paths
        .iter()
        .filter(|p| std::fs::read_to_string(p).unwrap().contains("maintainer_id"))
        .map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    readers.sort();
    assert_eq!(readers, READERS, "ask `lineage::stand_in`, or `access::identity::chat_heirs`");
}

/// I2a2a (D-443, D-544, Opus M6, Astra M7): function-scoped D-443 scans with planted bypasses for:
/// 1. `lineage::winning_reversal`: the sole reversal winner rule (no SQL `reversed_hlc` comparison,
///    no second Rust winner outside `remap::write_reversal`, which every recompute goes through).
/// 2. `held::Ledger::filter_lineage`: every server `lineage::from_rows`/`from_projection` call
///    lives in `remap::load`, whose own function body calls `filter_lineage`.
/// 3. The publication (I2a2a S2): only `held/publication.rs` folds it (`publication_fold`,
///    `Publication::of_folds`) or touches `front_publication_cache`, only `notifier::published_snapshot`
///    asks it (`publication::published`), `notifier::front_presence`'s
///    own body routes through `published_snapshot`, and §8.4 surfaces (`space_fronts.rs`, `feeds.rs`,
///    `access/blob.rs`, `activity.rs`, `handover.rs`, `api_data.rs`) never bypass it.
///    No server module, a new one included, folds front history without the ledger's mask: the bare
///    `fold`/`from_ops` show held switches and drop placed ones, and only [`UNMASKED_FOLDS`] may
///    name them (`fold_masked` with `held::own_mask` is the owner's reading).
/// 4. Held tables (`front_held`, `identity_ledger_checkpoint`, `identity_ledger_win`) and banning
///    `Event::from_op` on `"front.review_resolve"` in `ingest.rs`.
#[test]
fn held_lineage_filter_and_publication_caller_bypass_scan() {
    let root = workspace_root();

    fn fn_body(src: &str, fn_name: &str) -> Option<String> {
        let lexed = lex(src);
        let test_ranges = test_module_ranges(&lexed.code);
        let fns = fn_ranges(&lexed.code);
        let chars: Vec<char> = src.chars().collect();
        for (start, end, name) in fns {
            if name == fn_name && !in_ranges(start, &test_ranges) {
                return Some(chars[start..end].iter().collect());
            }
        }
        None
    }

    /// Where a bare front fold is right, and why.
    const UNMASKED_FOLDS: &[(&str, &str)] = &[
        // the branch for an account without a ledger
        ("crates/chorus-server/src/fronts.rs", "index_from_ops"),
        // the legacy fold has no masked form: the held ops are taken out before it
        ("crates/chorus-server/src/project.rs", "write_timeline"),
        // a rebuild of an account without a ledger
        ("crates/chorus-server/src/project.rs", "preserve_review_cards"),
    ];
    /// Who may call those two in `project.rs`, and what each must do first: the one takes the held ops out, the
    /// other leaves an account with a ledger to the fold that has it.
    const UNMASKED_CALLERS: &[(&str, &str)] =
        &[("account_front_of", "mask.out.contains("), ("rebuild_front", "has_checkpoint(")];

    const HELD: &str = "crates/chorus-server/src/held.rs";
    const PUBLICATION: &str = "crates/chorus-server/src/held/publication.rs";
    const REPAIR: &str = "crates/chorus-server/src/held/repair.rs";
    /// Who reads an account's whole log for its ledger.
    const WHOLE_LOG: &[(&str, &str)] = &[
        (HELD, "fold_stored"),
        (HELD, "quarantined_ledger"),
        (HELD, "after_op"),
        (HELD, "load_state"),
        (HELD, "rebuild_all"),
        (HELD, "fold_after_import"),
        (HELD, "replay_mismatch"),
        (REPAIR, "refold"),
    ];
    /// Who asks whether a change may be deleted for good: the admission of "Delete forever" (IDENTITY §8.7), which
    /// keeps the answer for its push.
    const TO_ERASE: &[(&str, &str)] = &[("crates/chorus-server/src/ingest/erase.rs", "read")];
    /// `fold_frontier_now`: the ledger before and after a change is deleted for good.
    const FRONTIER_LOADS: &[(&str, &str)] = &[(HELD, "after_op"), (HELD, "load_state"), (HELD, "fold_frontier_now")];
    /// Who folds the ledger's ops (core's `held::fold`, `fold_with_unproven`, `restore_*`, `fold_frontier`).
    const LEDGER_FOLDS: &[(&str, &str)] = &[
        (HELD, "fold_stored"),
        (HELD, "quarantined_ledger"),
        (HELD, "after_op"),
        (HELD, "load_state"),
        (HELD, "rebuild_all"),
        (HELD, "fold_after_import"),
        (HELD, "replay_mismatch"),
        (REPAIR, "refold"),
    ];

    fn scan_held_rules(rel: &str, src: &str) -> Vec<String> {
        let mut out = Vec::new();
        let lexed = lex(src);
        let test_ranges = test_module_ranges(&lexed.code);
        let fns = fn_ranges(&lexed.code);
        let in_test = |pos: usize| in_ranges(pos, &test_ranges);

        let held_table_allowed = matches!(
            rel,
            "crates/chorus-server/src/held.rs"
                // counts their rows, on data that held review never ran on (D-558)
                | "crates/chorus-server/src/held/activation.rs"
                | "crates/chorus-server/src/project.rs"
                | "crates/chorus-server/src/exports.rs"
                | "crates/chorus-server/src/data_locations.rs"
        );
        let pub_surface = matches!(
            rel,
            "crates/chorus-server/src/space_fronts.rs"
                | "crates/chorus-server/src/feeds.rs"
                | "crates/chorus-server/src/access/blob.rs"
                | "crates/chorus-server/src/activity.rs"
        );

        // Function-body contract checks for the choke points themselves:
        if rel == "crates/chorus-server/src/project.rs" {
            for word in ["write_timeline", "preserve_review_cards"] {
                for at in keyword_at(&lexed.code, word).into_iter().filter(|at| !in_test(*at)) {
                    let func = enclosing_fn(&fns, at).unwrap_or("<module>");
                    let first = UNMASKED_CALLERS.iter().find(|(name, _)| *name == func).map(|(_, first)| *first);
                    let checked = first.is_some_and(|first| {
                        fn_body(src, func)
                            .and_then(|body| Some(body.find(first)? < body.find(&format!("{word}("))?))
                            .unwrap_or(false)
                    });
                    if func != word && !checked {
                        out.push(format!("{rel}: `{word}` given front ops that may be held (fn `{func}`)"));
                    }
                }
            }
        }
        if rel == "crates/chorus-server/src/remap.rs" {
            match fn_body(src, "load") {
                Some(body) if body.contains("filter_lineage") => {}
                Some(_) => out.push(format!("{rel}: fn `load` does not call `filter_lineage`")),
                None => {}
            }
            for (rev_fn, callee) in [
                ("recompute_reversals", "write_reversal("),
                ("recompute_reversals_for_entity", "write_reversal("),
                ("write_reversal", "lineage::winning_reversal("),
            ] {
                if let Some(body) = fn_body(src, rev_fn)
                    && !body.contains(callee)
                {
                    out.push(format!("{rel}: fn `{rev_fn}` does not call `{callee}`"));
                }
            }
        }
        if rel == "crates/chorus-server/src/notifier.rs"
            && let Some(body) = fn_body(src, "front_presence")
        {
            let pub_pos = body.find("published_snapshot").or_else(|| body.find("publication_fold"));
            let fallback_pos = body.find("front_presence_from_current");
            if pub_pos.is_none() || fallback_pos.is_some_and(|fb| pub_pos.unwrap() > fb) {
                out.push(format!("{rel}: fn `front_presence` bypassed `published_snapshot` / `publication_fold`"));
            }
        }

        // Any use of the names counts, an import or an alias too; `.fold(` is the iterator's, and
        // `search::fold` folds the case of text.
        for word in ["fold", "from_ops"] {
            for at in keyword_at(&lexed.code, word) {
                let func = enclosing_fn(&fns, at).unwrap_or("<module>");
                let before: String = lexed.code[at.saturating_sub(8)..at].iter().collect();
                let other = before.trim_end().ends_with('.') || before == "search::";
                if !other && !in_test(at) && !UNMASKED_FOLDS.contains(&(rel, func)) {
                    out.push(format!("{rel}: front history folded without the ledger's mask (`{word}`, fn `{func}`)"));
                }
            }
        }

        // 6. Ledger ops (I2a2a S1): only held.rs reads or folds them, and the whole log only where the
        //    frontier is not to be trusted (quarantine, rebuild, import, repair, the backup check, the
        //    turn-on) or cannot answer (`fold_stored`), and for the erase admission (`load_ledger_to_erase`). Every op's `never_applied`
        //    (`load_whole_ledger`) is for tests: no request may pay for it.
        for (word, allowed) in [
            ("load_whole_log", WHOLE_LOG),
            ("load_whole_ledger", &[]),
            ("load_ledger_to_erase", TO_ERASE),
            ("load_frontier", FRONTIER_LOADS),
            ("fold_with_unproven", LEDGER_FOLDS),
            ("restore_evidence", LEDGER_FOLDS),
            ("restore_frontier", LEDGER_FOLDS),
            ("fold_frontier", LEDGER_FOLDS),
        ] {
            for at in keyword_at(&lexed.code, word).into_iter().filter(|at| !in_test(*at)) {
                let before: String = lexed.code[at.saturating_sub(3)..at].iter().collect();
                let func = enclosing_fn(&fns, at).unwrap_or("<module>");
                if before != "fn " && !allowed.contains(&(rel, func)) {
                    out.push(format!("{rel}: the held ledger's ops read or folded by `{word}` in fn `{func}`"));
                }
            }
        }
        // core's plain ledger fold (`front_history::fold` is a front fold, judged above)
        for at in keyword_at(&lexed.code, "fold").into_iter().filter(|at| !in_test(*at)) {
            let before: String = lexed.code[at.saturating_sub(6)..at].iter().collect();
            let func = enclosing_fn(&fns, at).unwrap_or("<module>");
            if before == "held::" && !LEDGER_FOLDS.contains(&(rel, func)) {
                out.push(format!("{rel}: the held ledger's ops read or folded by `held::fold` in fn `{func}`"));
            }
        }

        // A masked fold with a mask made on the spot is a bare one.
        for word in ["fold_masked", "from_ops_masked"] {
            for at in keyword_at(&lexed.code, word).into_iter().filter(|at| !in_test(*at)) {
                let mut depth = 0;
                let call = lexed.code[at + word.len()..].iter().take_while(|c| {
                    depth += i32::from(**c == '(') - i32::from(**c == ')');
                    depth > 0
                });
                let args: String = call.filter(|c| !c.is_whitespace()).collect();
                if args.contains("default()") || args.contains("Mask{") || args.contains("Mask::") {
                    let func = enclosing_fn(&fns, at).unwrap_or("<module>");
                    out.push(format!("{rel}: `{word}` given an empty mask, not the ledger's (fn `{func}`)"));
                }
            }
        }

        let mut offset = 0usize;
        // with its line ending, which is two characters in a file saved on Windows
        for (idx, line) in src.split_inclusive('\n').enumerate() {
            let line_start = offset;
            offset += line.chars().count();
            if in_test(line_start) {
                continue;
            }
            let code = line.split("//").next().unwrap_or_default();
            let func = enclosing_fn(&fns, line_start).unwrap_or("<module>");

            // 1. Direct held-table access outside owner modules.
            if !held_table_allowed
                && (code.contains("FROM front_held")
                    || code.contains("INTO front_held")
                    || code.contains("UPDATE front_held")
                    || code.contains("identity_ledger_checkpoint")
                    || code.contains("identity_ledger_win"))
            {
                out.push(format!("{rel}:{}: direct held-table access outside held.rs (fn `{func}`)", idx + 1));
            }

            // 2. Reversal winner choke point: no SQL reversed_hlc comparison anywhere in server,
            //    and `winning_reversal` only called inside `remap::write_reversal`.
            if code.contains("reversed_hlc >")
                || code.contains("> remap.reversed_hlc")
                || code.contains("< remap.reversed_op")
                || code.contains("reversed_op <")
            {
                out.push(format!(
                    "{rel}:{}: SQL reversal winner bypass outside lineage::winning_reversal (fn `{func}`)",
                    idx + 1
                ));
            }
            if code.contains("winning_reversal")
                && !(rel == "crates/chorus-server/src/remap.rs" && func == "write_reversal")
            {
                out.push(format!("{rel}:{}: winning_reversal called outside remap.rs (fn `{func}`)", idx + 1));
            }

            // 3. Lineage loader choke point: only `remap::load` / `remap::load_with_held` may call `lineage::from_rows`/`from_projection`.
            if (code.contains("lineage::from_rows") || code.contains("lineage::from_projection"))
                && !(rel == "crates/chorus-server/src/remap.rs" && matches!(func, "load" | "load_with_held"))
            {
                out.push(format!("{rel}:{}: unfiltered lineage reader outside remap::load (fn `{func}`)", idx + 1));
            }

            // 4. Publication choke point (I2a2a S2) & §8.4 surface scans: one module folds the publication
            //    and keeps its row (`project.rs` only lists the table as derived), one function asks it.
            if (code.contains("publication_fold") || code.contains("of_folds")) && rel != PUBLICATION {
                out.push(format!(
                    "{rel}:{}: the publication folded outside held/publication.rs (fn `{func}`)",
                    idx + 1
                ));
            }
            if code.contains("front_publication_cache")
                && rel != PUBLICATION
                && !(rel == "crates/chorus-server/src/project.rs" && func == "DERIVED")
            {
                out.push(format!(
                    "{rel}:{}: front_publication_cache outside held/publication.rs (fn `{func}`)",
                    idx + 1
                ));
            }
            if code.contains("publication::published")
                && !(rel == "crates/chorus-server/src/notifier.rs" && func == "published_snapshot")
            {
                out.push(format!(
                    "{rel}:{}: the publication asked outside notifier::published_snapshot (fn `{func}`)",
                    idx + 1
                ));
            }
            let legacy_own_front_interval_allowed = (rel == "crates/chorus-server/src/activity.rs"
                && matches!(func, "legacy_mentions_raw" | "legacy_chat_alerts_raw" | "legacy_front_text"))
                || (rel == "crates/chorus-server/src/feeds.rs" && func == "any");
            // `notifier.rs` answers for followers: raw rows only behind the publication check
            // (`front_presence`, `front_stays`), and names from the publication (`layer_name`).
            if rel == "crates/chorus-server/src/notifier.rs"
                && ((code.contains("FROM front_interval")
                    && !matches!(func, "front_presence_from_current" | "front_stays"))
                    || (code.contains("system.layers") && func != "layer_name"))
            {
                out.push(format!("{rel}:{}: private front data read past the publication (fn `{func}`)", idx + 1));
            }
            if pub_surface
                && ((code.contains("FROM front_interval") && !legacy_own_front_interval_allowed)
                    || code.contains("FROM named_front_presence")
                    || code.contains("front_system_cache"))
            {
                out.push(format!(
                    "{rel}:{}: follower/space/activity surface read raw front table directly (fn `{func}`)",
                    idx + 1
                ));
            }
            if matches!(rel, "crates/chorus-server/src/handover.rs" | "crates/chorus-server/src/api_fronts.rs")
                && code.contains("mask.out.contains")
            {
                out.push(format!(
                    "{rel}:{}: duplicated inline mask filter instead of front_effective::fold_masked (fn `{func}`)",
                    idx + 1
                ));
            }

            // 5. Ban `Event::from_op` on `"front.review_resolve"` in `ingest.rs`.
            if rel == "crates/chorus-server/src/ingest.rs"
                && code.contains("Event::from_op")
                && code.contains("front.review_resolve")
            {
                out.push(format!("{rel}:{}: Event::from_op called on front.review_resolve", idx + 1));
            }
        }
        out
    }

    let mut violations = Vec::new();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates/chorus-server/src"), &mut files);
    for path in files {
        let rel = path.strip_prefix(&root).unwrap().display().to_string().replace('\\', "/");
        let src = std::fs::read_to_string(&path).unwrap();
        violations.extend(scan_held_rules(&rel, &src));
    }
    assert!(violations.is_empty(), "held D-443 choke-point violations:\n{}", violations.join("\n"));

    // Planted bypass verification: prove EVERY choke-point rule catches a real bypass!
    let planted: &[(&str, &str, &str)] = &[
        (
            "crates/chorus-server/src/api_fronts.rs",
            "fn bad(c: &Connection) { c.prepare(\"SELECT * FROM front_held\"); }",
            "direct FROM front_held outside held.rs",
        ),
        (
            "crates/chorus-server/src/backup.rs",
            "fn bad(c: &Connection) { c.execute(\"UPDATE identity_ledger_checkpoint SET quarantined = 0\", []); }",
            "direct checkpoint write outside held.rs",
        ),
        (
            "crates/chorus-server/src/remap.rs",
            "fn project(c: &Connection) { c.execute(\"UPDATE remap SET reversed_hlc = ?1 WHERE excluded.reversed_hlc > remap.reversed_hlc\", []); }",
            "planted SQL reversal winner in remap::project",
        ),
        (
            "crates/chorus-server/src/project.rs",
            "fn second_winner() { let _ = lineage::winning_reversal([], &Default::default()); }",
            "planted second Rust winning_reversal caller outside remap.rs",
        ),
        (
            "crates/chorus-server/src/remap.rs",
            "pub fn raw_load() { let _ = lineage::from_rows(&[], &[], &[]); }",
            "planted second unfiltered lineage reader in remap.rs",
        ),
        (
            "crates/chorus-server/src/remap.rs",
            "pub fn load() -> Lineage { lineage::from_rows(&[], &[], &[]) }",
            "planted remap::load missing filter_lineage",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "pub fn front_presence() { let _ = front_presence_from_current(); }",
            "planted bypass INSIDE notifier::front_presence",
        ),
        (
            "crates/chorus-server/src/space_fronts.rs",
            "fn bad() { let _ = chorus_core::front_history::fold(a, &ops); }",
            "planted unmasked fold in space_fronts.rs",
        ),
        (
            "crates/chorus-server/src/project.rs",
            "fn bad(c: &Connection) { write_timeline(c, a, &ops, false); }",
            "planted timeline written from ops nobody masked",
        ),
        (
            "crates/chorus-server/src/project.rs",
            "fn rebuild_front(c: &Connection) { preserve_review_cards(c, a, &ops); has_checkpoint(c, a); }",
            "planted rebuild that asks for the ledger too late",
        ),
        (
            "crates/chorus-server/src/activity.rs",
            "fn bad(c: &Connection) { c.prepare(\"SELECT * FROM front_interval\"); }",
            "planted raw front_interval read in activity.rs",
        ),
        (
            "crates/chorus-server/src/access/blob.rs",
            "fn bad(c: &Connection) { c.prepare(\"SELECT * FROM named_front_presence\"); }",
            "planted raw named_front_presence read in access/blob.rs",
        ),
        (
            "crates/chorus-server/src/api_data.rs",
            "fn bad() { let _ = chorus_core::front_history::fold(a, &ops); }",
            "planted unmasked fold in api_data.rs",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "fn bad(c: &Connection) { c.prepare(\"SELECT * FROM front_interval\"); }",
            "planted raw front_interval read in notifier.rs",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "fn bad(s: &Sharing) { let _ = s.current.as_ref().and_then(|c| c.system.layers.get(id)); }",
            "planted private layer name in notifier.rs",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "fn bad() { let _ = chorus_core::front_effective::fold(a, f, &ops); }",
            "planted unmasked effective fold in notifier.rs",
        ),
        (
            "crates/chorus-server/src/a_new_module.rs",
            "fn bad() { let _ = chorus_core::front_history::fold(a, &ops); }",
            "planted unmasked fold in a file no list names",
        ),
        (
            "crates/chorus-server/src/a_new/module.rs",
            "use chorus_core::front_effective::{History, fold as history};",
            "planted unmasked fold, imported under another name",
        ),
        (
            "crates/chorus-server/src/fronts.rs",
            "fn bad() { let _ = Index::from_ops(a, &ops); }",
            "planted unmasked index beside the one that may",
        ),
        (
            "crates/chorus-server/src/feeds.rs",
            "fn bad() { let _ = front_effective::fold_masked(a, &ops, &Mask::default()); }",
            "planted masked fold with an empty mask",
        ),
        (
            "crates/chorus-server/src/fronts.rs",
            "fn bad() { let _ = Index::from_ops_masked(a, &sorted(&ops), &Default::default(), true); }",
            "planted masked index with an empty mask",
        ),
        (
            "crates/chorus-server/src/handover.rs",
            "fn bad() { ops.retain(|o| !mask.out.contains(&o.id)); }",
            "planted inline mask filter duplicate in handover.rs",
        ),
        (
            "crates/chorus-server/src/ingest.rs",
            "fn bad(o: &Op) { if o.kind == \"front.review_resolve\" { let _ = Event::from_op(a, o); } }",
            "planted Event::from_op on front.review_resolve",
        ),
        (
            "crates/chorus-server/src/fronts.rs",
            "fn bad(c: &Connection) { let _ = crate::held::load_whole_log(c, a, None); }",
            "planted whole-log load outside held.rs",
        ),
        (
            "crates/chorus-server/src/held.rs",
            "pub fn own_mask(c: &Connection) { let _ = load_whole_log(c, a, None); }",
            "planted whole-log load in a held.rs reader",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "use crate::held::{load_whole_log as everything};",
            "planted whole-log load imported under another name",
        ),
        (
            "crates/chorus-server/src/project.rs",
            "fn bad(c: &Connection) { let _ = held::load_ledger_to_erase(c, a); }",
            "planted erase-admission ledger outside its caller",
        ),
        (
            "crates/chorus-server/src/ingest/erase.rs",
            "fn admit_erase_group(c: &Connection) { let _ = crate::held::load_ledger_to_erase(c, a); }",
            "planted erase-admission ledger read again for each change of a push",
        ),
        (
            "crates/chorus-server/src/ingest/erase.rs",
            "fn admit_erase_group(c: &Connection) { let _ = crate::held::load_whole_ledger(c, a); }",
            "planted ledger over the whole log for every op, under the write lock",
        ),
        (
            "crates/chorus-server/src/ingest/erase.rs",
            "fn admit_erase_group() { let _ = core_held::restore_evidence(a, &ops, &ev, &u); }",
            "planted fold in the erase admission",
        ),
        (
            "crates/chorus-server/src/a_new_module.rs",
            "fn bad() { let _ = core_held::restore_evidence(a, &ops, &ev, &u); }",
            "planted ledger fold outside held.rs",
        ),
        (
            "crates/chorus-server/src/notifier.rs",
            "fn bad(c: &Connection) { c.prepare(\"SELECT without_unproven FROM front_publication_cache\"); }",
            "planted publication row read outside held/publication.rs",
        ),
        (
            "crates/chorus-server/src/held.rs",
            "fn bad(c: &Connection) { c.execute(\"DELETE FROM front_publication_cache\", []); }",
            "planted publication row write in held.rs",
        ),
        (
            "crates/chorus-server/src/project.rs",
            "fn bad(c: &Connection) { c.execute(\"UPDATE front_publication_cache SET masks = ''\", []); }",
            "planted publication row write in a project.rs function",
        ),
        (
            "crates/chorus-server/src/a_new_module.rs",
            "fn bad() { let _ = chorus_core::identity::held::publication_fold(a, &ops, &l); }",
            "planted publication fold outside held/publication.rs",
        ),
        (
            "crates/chorus-server/src/space_fronts.rs",
            "fn bad() { let _ = Publication::of_folds(a, None); }",
            "planted publication combined outside held/publication.rs",
        ),
        (
            "crates/chorus-server/src/space_fronts.rs",
            "fn bad(c: &Connection) { let _ = crate::held::publication::published(c, a); }",
            "planted publication asked past notifier::published_snapshot",
        ),
    ];
    for (file, snippet, label) in planted {
        assert!(!scan_held_rules(file, snippet).is_empty(), "planted bypass not caught: {label}");
    }
    // the S1 review's L1: each of these is caught by the ledger rule itself, not only by another
    for (file, snippet, label) in [
        (
            "crates/chorus-server/src/notifier.rs",
            "fn own_mask(c: &Connection) { let ops = my_select(c); let _ = core_held::fold(a, &ops, &ev); }",
            "planted plain ledger fold over the module's own select",
        ),
        (
            "crates/chorus-server/src/held.rs",
            "pub fn own_view(c: &Connection) { let _ = core_held::fold_with_unproven(a, &ops, &ev, &u); }",
            "planted ledger fold in a new held.rs reader",
        ),
        (
            "crates/chorus-server/src/held/repair.rs",
            "use super::{load_whole_log as everything};",
            "planted whole-log load imported under another name in repair.rs",
        ),
    ] {
        let found = scan_held_rules(file, snippet);
        assert!(
            found.iter().any(|v| v.contains("the held ledger's ops")),
            "planted bypass not caught: {label}: {found:?}"
        );
    }
    let history = "fn index_from_ops() { let _ = front_history::fold(a, &ops); }";
    assert!(scan_held_rules("crates/chorus-server/src/fronts.rs", history).is_empty(), "a front fold where it may");
    let sums = "fn fine() -> i64 { [1].iter().fold(0, |a, b| a + b) } // fold(a, &ops)";
    assert!(scan_held_rules("crates/chorus-server/src/a_new_module.rs", sums).is_empty(), "an iterator's fold");
    let masked = "fn fine() { let m = own_mask(c, a)?; let _ = fold_masked(a, &ops, &m); let _ = Mask::default(); }";
    assert!(scan_held_rules("crates/chorus-server/src/a_new_module.rs", masked).is_empty(), "the ledger's mask");
}
