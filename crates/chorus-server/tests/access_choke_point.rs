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

use common::source_scan::{Lexed, collect_rs_files, is_ident, keyword_at, lex, test_module_ranges};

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
}

struct Rule {
    name: &'static str,
    patterns: &'static [MatchKind],
    allow: &'static [AllowEntry],
}

const RULES: &[Rule] = &[
    // Slice 1b stage A (ACCESS.md §4.1, §6.5): the read side's answers are defined in `access/` only.
    // A caller may name them (`access::read::op_visible_to`), never define a second one.
    Rule {
        name: "read-side access answers defined outside access/",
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
            MatchKind::FnDef("can_sql"),
            MatchKind::FnDef("can_space_sql"),
            MatchKind::FnDef("is_member"),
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
    // Each exception names one definition (Astra stage-A review, finding 6): a file excepted for one
    // name must not define any other read answer, so the deferred search pieces get rules of their own.
    Rule {
        name: "message_sql defined outside access/ (one deferred exception: search's front-aware `find` query)",
        patterns: &[MatchKind::FnDef("message_sql")],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/access/read.rs", reason: "the REST message read rule" },
            AllowEntry {
                file: "crates/chorus-server/src/search_view.rs",
                reason: "`search_view::message_sql`, the front-aware `find` query, until slice 1b stage B moves `CurrentView`",
            },
        ],
    },
    Rule {
        name: "channel_visible defined outside access/ (one deferred exception: `CurrentView::channel_visible`)",
        patterns: &[MatchKind::FnDef("channel_visible")],
        allow: &[
            AllowEntry { file: "crates/chorus-server/src/access/read.rs", reason: "the `live` channel read rule" },
            AllowEntry {
                file: "crates/chorus-server/src/search_view.rs",
                reason: "`CurrentView::channel_visible` (`find`), until slice 1b stage B moves `CurrentView`",
            },
        ],
    },
    Rule {
        name: "channel_permission / space_permission SQL access or projection",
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
                reason: "membership writes & `present`/`accounts_in`/`existing_dm` until Slice 1b `access/`",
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
                file: "crates/chorus-server/src/blobs.rs",
                reason: "shared-space member avatar access check until Slice 4 `access/`",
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
    // D-443, review r2 finding 3: "is this account a member of the space" (its owner, or present in
    // it) has one answer, `access::rights::is_member`. The wider `space_member` rule above allows whole files,
    // so a second copy inside one of them went unnoticed; this rule names the predicate itself.
    Rule {
        name: "space membership predicate (owner OR present member): only `access::rights::is_member`",
        patterns: &[MatchKind::StringWordsAll(&["owner_account_id", "space_member", "is_present"])],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/rights.rs",
                reason: "`is_member` itself, and `can_sql`'s owner/role folding that it agrees with",
            },
            AllowEntry {
                file: "crates/chorus-server/src/data_locations.rs",
                reason: "purge r6: the set of spaces an erased author owns or is present in (a set, not a check)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/digests.rs",
                reason: "digest invalidation: the set of accounts a space's rules apply to (a set, not a check)",
            },
        ],
    },
    Rule {
        name: "message visibility SQL / '$.mode' / visible_message_sql / history floor",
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
                file: "crates/chorus-server/src/search_view.rs",
                reason: "Slice 1a search message audience & history SQL until Slice 1b/Row 4 `access/`",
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
        patterns: &[MatchKind::StringSqlPhrase(&["WITH", "RECURSIVE"]), MatchKind::StringWord("parent_message_id")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/chain.rs",
                reason: "sole bounded thread-ancestry CTE and iterative walk until Slice 1b `access/chain.rs`",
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
                file: "crates/chorus-server/src/perms.rs",
                reason: "`channel.create` payload field extraction & `foreign_space` create-only guard until Slice 1b",
            },
            AllowEntry { file: "crates/chorus-server/src/project.rs", reason: "projector thread-link projection" },
            AllowEntry {
                file: "crates/chorus-server/src/seed_demo.rs",
                reason: "dev demo fixture op generator (`channel.create` payload key `parent_message_id`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/visibility.rs",
                reason: "`related_write_allowed` payload field extraction until slice 1b stage C (`access::write`)",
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
                file: "crates/chorus-server/src/search_view.rs",
                reason: "clear-chat cutoff `chat_hidden:` pref reader until Slice 1b `access/`",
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
        patterns: &[MatchKind::ScopeAccessWrite],
        allow: &[AllowEntry {
            file: "crates/chorus-server/src/access/scope.rs",
            reason: "`access::scope`, the one writer: `grant`, `revoke`, `refresh` and the purge's `ERASE_ACCOUNT_SQL` (§4.1)",
        }],
    },
    Rule {
        name: "scope_access SQL reads",
        patterns: &[MatchKind::StringWord("scope_access")],
        allow: &[
            AllowEntry {
                file: "crates/chorus-server/src/access/notify.rs",
                reason: "`notify::recipients` (the accounts holding the scope) and the delivery recheck's reach",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/chain.rs",
                reason: "ancestry reader scope check until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/identity.rs",
                reason: "`access::identity`: the loader reads the chats of the spaces in the account's scopes",
            },
            AllowEntry {
                file: "crates/chorus-server/src/ingest.rs",
                reason: "`can_access` / `scopes_of` / `grant` until Slice 1b `access/scope.rs`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/messages.rs",
                reason: "message/channel REST reach check until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/scope.rs",
                reason: "the one `scope_access` writer (`grant`, `revoke`, `refresh`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/data_locations.rs",
                reason: "purge r6 `Table` purge table `scope_access` erase rule (D-443 r4 f5), not a read path",
            },
            AllowEntry {
                file: "crates/chorus-server/src/receipts.rs",
                reason: "read receipt candidate reader lookup until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/search.rs",
                reason: "message search scope filter until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/search_view.rs",
                reason: "`CurrentView` scope filter until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/redact.rs",
                reason: "author/avatar read scope check (`access::redact`, moved from `spaces.rs`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/read.rs",
                reason: "the read rule's reach (`channel_visible`, `message_sql`, `readable_channel_space`)",
            },
        ],
    },
    Rule {
        name: "restore::allowed / subject_mismatch / message_subject choke points",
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
                file: "crates/chorus-server/src/ingest.rs",
                reason: "write gate calling `op::subject_mismatch` & `restore::allowed` until Slice 1b `access/`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/perms.rs",
                reason: "`write_decision` calling `restore::allowed` until slice 1b stage C (`access::write`)",
            },
            AllowEntry {
                file: "crates/chorus-server/src/access/subject.rs",
                reason: "`subject::of`, the server's one caller of `op::message_subject` (ACCESS.md §4.1, K1)",
            },
        ],
    },
    Rule {
        name: "audience_sql / bucket_assignment",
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
                reason: "reads `bucket_assignment` in `Viewer::for_account` / exports until Slice 4 `access/journal.rs`",
            },
            AllowEntry {
                file: "crates/chorus-server/src/notifier.rs",
                reason: "`ceiling_for` reads `bucket_assignment` for follow ceilings",
            },
            AllowEntry {
                file: "crates/chorus-server/src/ingest.rs",
                reason: "`home_table` scope-check mapping for `bucket_assignment` ops",
            },
            AllowEntry { file: "crates/chorus-server/src/project.rs", reason: "projector table name / `TABLES` list" },
            AllowEntry {
                file: "crates/chorus-core/src/op.rs",
                reason: "op kind catalogue `bucket.assign` / `bucket.unassign`",
            },
            AllowEntry {
                file: "crates/chorus-core/src/access/reference/world.rs",
                reason: "reference world fold over `bucket_assignment` sets",
            },
        ],
    },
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

fn contains_path_in_code(code: &[char], test_ranges: &[(usize, usize)], pat: &str) -> bool {
    let pw: Vec<char> = pat.chars().collect();
    if pw.is_empty() || code.len() < pw.len() {
        return false;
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
            return true;
        }
    }
    false
}

fn string_literals(lexed: &Lexed, test_ranges: &[(usize, usize)]) -> Vec<String> {
    lexed
        .strings
        .iter()
        .filter(|&&(s, _)| !in_ranges(s, test_ranges))
        .map(|&(s, e)| lexed.chars[s..e].iter().collect::<String>())
        .collect()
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
    lits: Vec<String>,
    prod_chars: Vec<char>,
    prod_text: String,
}

fn matches_kind(src: &ParsedSource<'_>, kind: MatchKind) -> bool {
    match kind {
        MatchKind::StringWord(w) => src.lits.iter().any(|s| contains_word_ci(s, w, false)),
        MatchKind::StringSubstr(sub) => src.lits.iter().any(|s| s.contains(sub)),
        MatchKind::StringWordWithAny { anchor, companions } => src.lits.iter().any(|s| {
            contains_word_ci(s, anchor, false)
                && companions.iter().any(|c| s.contains(c) || contains_word_ci(s, c, true))
        }),
        MatchKind::StringSqlPhrase(words) => src.lits.iter().any(|s| contains_sql_phrase(s, words)),
        MatchKind::StringWordsAll(words) => {
            src.lits.iter().any(|s| words.iter().all(|w| contains_word_ci(s, w, false)))
        }
        MatchKind::ScopeAccessWrite => src.lits.iter().any(|s| {
            contains_word_ci(s, "scope_access", false)
                && (contains_sql_phrase(s, &["INTO", "scope_access"])
                    || contains_sql_phrase(s, &["DELETE", "FROM", "scope_access"])
                    || contains_sql_phrase(s, &["UPDATE", "scope_access"]))
        }),
        MatchKind::CodeWord(w) => !keyword_at(&src.prod_chars, w).is_empty(),
        MatchKind::CodePath(p) => contains_path_in_code(&src.lexed.code, &src.test_ranges, p),
        MatchKind::CodeLineBoth(a, b) => {
            src.prod_text.lines().any(|line| contains_word_ci(line, a, false) && contains_word_ci(line, b, false))
        }
        MatchKind::FnDef(name) => keyword_at(&src.prod_chars, "fn").into_iter().any(|at| {
            let mut k = at + 2;
            while src.prod_chars.get(k).is_some_and(|c| c.is_whitespace()) {
                k += 1;
            }
            let end = (k..src.prod_chars.len()).find(|&j| !is_ident(src.prod_chars[j])).unwrap_or(src.prod_chars.len());
            k < end && src.prod_chars[k..end].iter().collect::<String>() == name
        }),
    }
}

fn audit_files(files: &[(&str, &str)], check_stale: bool) -> Vec<String> {
    let mut violations = Vec::new();
    let parsed: Vec<ParsedSource<'_>> = files
        .iter()
        .map(|&(rel, text)| {
            let lexed = lex(text);
            let test_ranges = test_module_ranges(&lexed.code);
            let lits = string_literals(&lexed, &test_ranges);
            let prod_chars = prod_code_chars(&lexed, &test_ranges);
            let prod_text: String = prod_chars.iter().collect();
            ParsedSource { rel, lexed, test_ranges, lits, prod_chars, prod_text }
        })
        .collect();

    for rule in RULES {
        let allow_set: BTreeSet<&str> = rule.allow.iter().map(|e| e.file).collect();
        assert_eq!(allow_set.len(), rule.allow.len(), "duplicate allow entry in rule `{}`", rule.name);
        let mut matched_files = BTreeSet::new();
        for src in &parsed {
            if rule.patterns.iter().any(|&kind| matches_kind(src, kind)) {
                matched_files.insert(src.rel);
                if !allow_set.contains(src.rel) {
                    violations.push(format!("[{}] pattern leaked outside allow-list in `{}`", rule.name, src.rel));
                }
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
        }
    }
    violations
}

fn is_external_test_module(path: &Path) -> bool {
    if path.file_name().and_then(|n| n.to_str()) != Some("tests.rs") {
        return false;
    }
    let Some(mod_rs) = path.parent().map(|d| d.join("mod.rs")) else {
        return false;
    };
    let Ok(mod_src) = std::fs::read_to_string(mod_rs) else {
        return false;
    };
    let lines: Vec<&str> = mod_src.lines().map(str::trim).collect();
    lines.windows(2).any(|w| w[0] == "#[cfg(test)]" && w[1] == "mod tests;")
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
        ("crates/chorus-server/src/api_rogue_aud.rs", "fn q() -> &'static str { \"SELECT 1 FROM bucket_assignment\" }"),
        // a second read answer defined outside `access/` (slice 1b stage A)
        (
            "crates/chorus-server/src/api_rogue_read.rs",
            "pub(crate) fn op_visible_to(c: &C, a: &str, o: &Op) -> bool { true }",
        ),
        // ... and inside a file excepted for one other definition only (Astra A-6)
        (
            "crates/chorus-server/src/search_view.rs",
            "pub fn message_sql() -> String { String::new() }\npub fn op_visible_to(c: &C, a: &str, o: &Op) -> bool { true }",
        ),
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
        // Non-access / comment / test module mentions must NEVER falsely fail
        (
            "crates/chorus-server/src/innocent_clean.rs",
            r#"
            // channel_permission, server_chat_policy, WITH RECURSIVE, INSERT INTO scope_access
            pub fn non_access_count() -> &'static str { "SELECT count(*) FROM space_member" }
            pub fn list_meta() -> &'static str { "SELECT l.visibility FROM member_list l WHERE l.deleted_at IS NULL" }
            pub fn help_prose() -> &'static str { "Scope digests: filtered (per-op visibility)" }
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
