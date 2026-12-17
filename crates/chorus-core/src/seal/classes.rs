//! Which payload fields are content (ENCRYPTION.md §2) and where a sealed value lives (§3.3).
//!
//! Every payload path of every kind in [`crate::op::CATALOGUE`] is either **sealed** (content a
//! person typed: text, names, notes, labels, file names and file keys) or **plain** (structure the
//! server reads: ids, kinds, times, flags, audiences, counts). [`SEALED`] lists the sealed ones
//! with the rule that names their key ([`KeyRule`]); [`PLAIN_PATHS`] lists what is deliberately
//! plain. The completeness test below walks the catalogue, the `*_FIELDS` lists and a payload of
//! every kind and fails on a path in neither table, so a field added later without a class fails.
//!
//! **Which key a rule resolves to is not decided here** (§4 is still being revised). This module
//! records the rule's name and, for [`KeyRule::Audience`], the payload field that holds the
//! audience, spelled as §2.2 spells it (`visibility`, `field_visibility.name`,
//! `field_visibility[field_id]`).
//!
//! # Paths
//!
//! Dotted (`poll.options.a.text`). Arrays ordinarily use element ids where available and indices
//! otherwise. Copied attachments always use their decimal position (§2.2). The tables use `*`
//! for such a segment, so a pattern covers every element.
//! A path that is in the tables names a value: the whole value at that path is that class, and its
//! contents are not looked at (`entities` is one sealed value, not a tree). Paths that are not in
//! the tables are containers whose children are classified (`poll`, `quote`, `roles`).
//!
//! Two classes depend on the payload, and §2.2 says so:
//!
//! - `pref.set.value` is sealed (private) for a preference the person keeps, but plain for the
//!   keys the server itself reads (notification and sharing rules, the profile last seen): the
//!   server enforces those, so sealing them would stop enforcement (ENCRYPTION §2.2, §2.3,
//!   [`SERVER_READ_PREF_KEYS`]). A `member_status:<id>` value keeps `at`, `clear_on_leave` and
//!   `audience` plain and seals the rest as one `value.sealed` (§2.2, D-159). [`classify`] reads
//!   the op's `key`.
//! - `feed.set.query_ast` keeps its shape and only the operand of a `text`, `tag`, `mood` or `in`
//!   node is sealed (§6.7; `in:` holds a typed channel name until a device resolves it); the node
//!   is checked against `feed::Expr`'s shape. [`classify`] reads each node's `op`. Its patterns
//!   (`query_ast.value`, `query_ast.from.name`) match that field at any depth in the tree, because
//!   the AST nests.
//!
//! `card.set` (§4.5) is in §2.2 but not in the catalogue yet; it is recorded in [`SEALED_AHEAD`] so
//! the coordinates of its `card` value can be pinned now. Stage 1's key records (§4.8: `key.root`,
//! `key.wrap`, `key.device`, `key.recovery`) are in the catalogue since E2a and wholly plain (§2.2:
//! structure, whose secrets are already ciphertext), so each top-level field is one plain value.
//!
//! Nothing here is IO, clock or randomness: these are tables and pure functions.

use crate::map::Map as BTreeMap;
use std::rc::Rc;

use serde_json::{Map, Value};

use super::{ad, envelope};
use crate::op;

/// Which key seals a value (ENCRYPTION §2.1, §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRule {
    /// **P**, the account-private key: what only the account's own devices read.
    Private,
    /// The key of an audience identified by this field. A member's missing or null
    /// `field_visibility.<part>` override inherits `visibility` from authenticated profile state.
    /// The full name defaults to private (D-126, D-486).
    Audience(&'static str),
    /// **S**, the space's current epoch key (the author's **P** for an aside or a members-only
    /// message).
    Space,
    /// The key of the item that lists it: **S**, or the author's **P**; for `attachment.set`, the
    /// key its attachment was sealed under.
    Attached,
    /// **I**, the post's item key.
    Item,
    /// **C**, the card key (§4.5).
    Card,
}

impl KeyRule {
    /// The stable name the API and the vectors use.
    pub fn name(self) -> &'static str {
        match self {
            KeyRule::Private => "private",
            KeyRule::Audience(_) => "audience",
            KeyRule::Space => "space",
            KeyRule::Attached => "attached",
            KeyRule::Item => "item",
            KeyRule::Card => "card",
        }
    }

    /// The payload field that holds the audience, for [`KeyRule::Audience`].
    pub fn field(self) -> Option<&'static str> {
        match self {
            KeyRule::Audience(field) => Some(field),
            _ => None,
        }
    }
}

/// The audience a member profile part is sealed for (D-486, D-101, D-126), from the member's
/// authenticated profile state (`visibility` and `field_visibility`, as `member.create`/`member.set`
/// carry them). `part` is the part key: `name`, `pronouns`, `description`, `birthday`, `banner`.
///
/// A viewer may read a part only if they may open the profile **and** the part (`profiles.rs`), so
/// the part is sealed for the narrower of the two audiences:
///
/// - a missing or null override is the profile's audience (the complete `name`: private, D-126);
/// - an explicit override inside the profile's audience is the override; a profile inside the
///   override (a part shared more widely than the profile) is the profile — the profile stays the
///   first gate, and a wider key would let that wider audience read the part;
/// - followers and following meet in friends (mutual follows, D-129);
/// - anything else the two audiences do not order — and any audience or map that is malformed —
///   is private: fail closed, never a key wider than both gates.
pub fn member_part_audience(member: &Value, part: &str) -> Value {
    let private = || serde_json::json!({"mode": "private"});
    let profile = audience_or_private(member.get("visibility"));
    let own = match member.get("field_visibility") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => map.get(part).filter(|a| !a.is_null()).map(|a| audience_or_private(Some(a))),
        Some(_) => Some(private()),
    };
    match own {
        None if part == "name" => private(),
        None => profile,
        Some(own) if audience_within(&own, &profile) => own,
        Some(own) if audience_within(&profile, &own) => profile,
        Some(own) => {
            let modes = (own["mode"].as_str(), profile["mode"].as_str());
            if matches!(modes, (Some("followers"), Some("following")) | (Some("following"), Some("followers"))) {
                serde_json::json!({"mode": "friends"})
            } else {
                private()
            }
        }
    }
}

/// An audience as [`member_part_audience`] reads it: one of the post rule's modes (with
/// `bucket_ids` for `buckets`), else private.
fn audience_or_private(audience: Option<&Value>) -> Value {
    let known = audience.and_then(|a| a.get("mode")).and_then(Value::as_str).is_some_and(|mode| match mode {
        "private" | "friends" | "followers" | "following" | "server" => true,
        "buckets" => audience.and_then(|a| a.get("bucket_ids")).and_then(Value::as_array).is_some(),
        _ => false,
    });
    if known { audience.cloned().unwrap_or(Value::Null) } else { serde_json::json!({"mode": "private"}) }
}

/// Whether everyone in audience `a` is in audience `b` (both read by [`audience_or_private`]),
/// following `profiles.rs`'s `Viewer::allows`: private is in every audience, every audience is in
/// server, friends are followers and following, a bucket member is a follower.
fn audience_within(a: &Value, b: &Value) -> bool {
    let (Some(x), Some(y)) = (a["mode"].as_str(), b["mode"].as_str()) else { return false };
    match (x, y) {
        ("private", _) | (_, "server") => true,
        ("friends", "followers" | "following") | ("buckets", "followers") => true,
        ("buckets", "buckets") => {
            let ids = |v: &Value| -> Vec<String> {
                v["bucket_ids"]
                    .as_array()
                    .map(|ids| ids.iter().filter_map(|i| i.as_str().map(String::from)).collect())
                    .unwrap_or_default()
            };
            let outer = ids(b);
            ids(a).iter().all(|id| outer.contains(id))
        }
        _ => x == y,
    }
}

/// The sealed payload paths, by kind (ENCRYPTION §2.2). A pattern's `*` is an array element.
///
/// Kinds with no sealed path (`account.set`, `reaction.*`, `emoji.*`, the tombstones…) are absent.
pub const SEALED: &[(&str, &str, KeyRule)] = {
    use KeyRule::*;
    &[
        // §2.2 system.set: the words and labels only the owning account reads
        ("system.set", "name", Private),
        ("system.set", "tag", Private),
        ("system.set", "description", Private),
        ("system.set", "description_entities", Private),
        ("system.set", "terminology", Private),
        // ENCRYPTION 2.2: member parts use the same audiences as profiles.rs (D-486).
        // The catalogue gains avatar_key and banner_key when E1 wires up sealing.
        ("member.create", "name", Audience("field_visibility.name")),
        ("member.create", "display_name", Audience("visibility")),
        ("member.create", "pronouns", Audience("field_visibility.pronouns")),
        ("member.create", "description", Audience("field_visibility.description")),
        ("member.create", "description_entities", Audience("field_visibility.description")),
        ("member.create", "birthday", Audience("field_visibility.birthday")),
        ("member.create", "avatar_key", Audience("visibility")),
        ("member.create", "banner_key", Audience("field_visibility.banner")),
        ("member.create", "sigils", Private),
        ("member.create", "proxy_tags", Private),
        ("member.create", "sort_key", Private),
        ("member.create", "pk_id", Private),
        ("member.set", "name", Audience("field_visibility.name")),
        ("member.set", "display_name", Audience("visibility")),
        ("member.set", "pronouns", Audience("field_visibility.pronouns")),
        ("member.set", "description", Audience("field_visibility.description")),
        ("member.set", "description_entities", Audience("field_visibility.description")),
        ("member.set", "birthday", Audience("field_visibility.birthday")),
        ("member.set", "avatar_key", Audience("visibility")),
        ("member.set", "banner_key", Audience("field_visibility.banner")),
        ("member.set", "sigils", Private),
        ("member.set", "proxy_tags", Private),
        ("member.set", "sort_key", Private),
        ("member.set", "pk_id", Private),
        // §2.2 group.create / group.set
        ("group.create", "name", Private),
        ("group.create", "description", Private),
        ("group.create", "description_entities", Private),
        ("group.create", "icon", Private),
        ("group.create", "avatar_key", Audience("visibility")),
        ("group.create", "sort_key", Private),
        ("group.set", "name", Private),
        ("group.set", "description", Private),
        ("group.set", "description_entities", Private),
        ("group.set", "icon", Private),
        ("group.set", "avatar_key", Audience("visibility")),
        ("group.set", "sort_key", Private),
        // §2.2 state.create / state.set
        ("state.create", "name", Private),
        ("state.create", "description", Private),
        ("state.create", "icon", Private),
        ("state.create", "sort_key", Private),
        ("state.set", "name", Private),
        ("state.set", "description", Private),
        ("state.set", "icon", Private),
        ("state.set", "sort_key", Private),
        // §2.2 field.define / field.set_def
        ("field.define", "name", Private),
        ("field.define", "options", Private),
        ("field.define", "sort_key", Private),
        ("field.set_def", "name", Private),
        ("field.set_def", "options", Private),
        ("field.set_def", "sort_key", Private),
        // §2.2 field.set_value: the part's or the field's own audience
        ("field.set_value", "value", Audience("field_visibility[field_id]")),
        // §2.2 the front family: the note is the only word
        ("front.switch", "note", Private),
        // not in ENCRYPTION §2.2 by name: §2.2 gives `note` to the whole front family, but only
        // front.switch and front.amend read it (front::SwitchPayload, front_history::Amend);
        // a note on add/remove/update is not projected, and still must not go plain
        ("front.add", "note", Private),
        ("front.remove", "note", Private),
        ("front.update", "note", Private),
        ("front.amend", "note", Private),
        ("front.define", "name", Private),
        ("front.layer", "name", Private),
        ("front.change", "note", Private),
        // §2.2 space.create / space.set, space.set_roles
        ("space.create", "name", Space),
        ("space.create", "icon", Space),
        ("space.create", "description", Space),
        ("space.set", "name", Space),
        ("space.set", "icon", Space),
        ("space.set", "description", Space),
        ("space.set_roles", "roles.*.name", Space),
        // not in ENCRYPTION §2.2 by name: `FIELD_RULES` accepts the `roles` column on space.create
        // and space.set too (the op writes the same row), so a role name there is sealed as well
        ("space.create", "roles.*.name", Space),
        ("space.set", "roles.*.name", Space),
        // §2.2 channel.create / channel.set
        ("channel.create", "name", Space),
        ("channel.create", "topic", Space),
        ("channel.create", "icon", Space),
        ("channel.create", "category", Space),
        ("channel.create", "sort_key", Space),
        ("channel.create", "avatar_key", Space),
        ("channel.set", "name", Space),
        ("channel.set", "topic", Space),
        ("channel.set", "icon", Space),
        ("channel.set", "category", Space),
        ("channel.set", "sort_key", Space),
        ("channel.set", "avatar_key", Space),
        // §2.2 message.send
        ("message.send", "text", Space),
        ("message.send", "entities", Space),
        ("message.send", "segments", Space),
        ("message.send", "cw", Space),
        ("message.send", "tags", Space),
        ("message.send", "poll.question", Space),
        ("message.send", "poll.options.*.text", Space),
        ("message.send", "handover.checklist.*.text", Space),
        ("message.send", "quote.text", Space),
        ("message.send", "quote.entities", Space),
        ("message.send", "quote.items.*.text", Space),
        ("message.send", "quote.items.*.entities", Space),
        ("message.send", "quote.items.*.channel_name", Space),
        // §2.2 copied attachments bind content to the destination message's coordinates.
        ("message.send", "quote.attachments.*.filename", Space),
        ("message.send", "quote.attachments.*.mime", Space),
        ("message.send", "quote.attachments.*.alt_text", Space),
        ("message.send", "quote.attachments.*.width", Space),
        ("message.send", "quote.attachments.*.height", Space),
        ("message.send", "quote.attachments.*.duration_ms", Space),
        ("message.send", "quote.attachments.*.waveform", Space),
        ("message.send", "quote.attachments.*.file_key", Space),
        ("message.send", "quote.items.*.attachments.*.filename", Space),
        ("message.send", "quote.items.*.attachments.*.mime", Space),
        ("message.send", "quote.items.*.attachments.*.alt_text", Space),
        ("message.send", "quote.items.*.attachments.*.width", Space),
        ("message.send", "quote.items.*.attachments.*.height", Space),
        ("message.send", "quote.items.*.attachments.*.duration_ms", Space),
        ("message.send", "quote.items.*.attachments.*.waveform", Space),
        ("message.send", "quote.items.*.attachments.*.file_key", Space),
        // §2.2 message.forward: as message.send, plus the source snapshots
        ("message.forward", "text", Space),
        ("message.forward", "entities", Space),
        ("message.forward", "segments", Space),
        ("message.forward", "cw", Space),
        ("message.forward", "tags", Space),
        ("message.forward", "poll.question", Space),
        ("message.forward", "poll.options.*.text", Space),
        ("message.forward", "quote.text", Space),
        ("message.forward", "quote.entities", Space),
        ("message.forward", "quote.items.*.text", Space),
        ("message.forward", "quote.items.*.entities", Space),
        ("message.forward", "quote.items.*.channel_name", Space),
        ("message.forward", "quote.attachments.*.filename", Space),
        ("message.forward", "quote.attachments.*.mime", Space),
        ("message.forward", "quote.attachments.*.alt_text", Space),
        ("message.forward", "quote.attachments.*.width", Space),
        ("message.forward", "quote.attachments.*.height", Space),
        ("message.forward", "quote.attachments.*.duration_ms", Space),
        ("message.forward", "quote.attachments.*.waveform", Space),
        ("message.forward", "quote.attachments.*.file_key", Space),
        ("message.forward", "quote.items.*.attachments.*.filename", Space),
        ("message.forward", "quote.items.*.attachments.*.mime", Space),
        ("message.forward", "quote.items.*.attachments.*.alt_text", Space),
        ("message.forward", "quote.items.*.attachments.*.width", Space),
        ("message.forward", "quote.items.*.attachments.*.height", Space),
        ("message.forward", "quote.items.*.attachments.*.duration_ms", Space),
        ("message.forward", "quote.items.*.attachments.*.waveform", Space),
        ("message.forward", "quote.items.*.attachments.*.file_key", Space),
        ("message.forward", "forward_snapshot.*.channel_name", Space),
        ("message.forward", "forward_snapshot.*.text", Space),
        ("message.forward", "forward_snapshot.*.entities", Space),
        // §2.2 copied attachments in a forward snapshot.
        ("message.forward", "forward_snapshot.*.attachments.*.filename", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.mime", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.alt_text", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.width", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.height", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.duration_ms", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.waveform", Space),
        ("message.forward", "forward_snapshot.*.attachments.*.file_key", Space),
        // §2.2 message.edit: a revision keeps the same class as what it revises
        ("message.edit", "text", Space),
        ("message.edit", "entities", Space),
        ("message.edit", "segments", Space),
        ("message.edit", "cw", Space),
        // §2.2 attachment.create, post.attachment, attachment.set: sealed under the key of the
        // item that lists the file (§3.6's file_key rides along). A post's files are sealed under
        // the post's item key, `Item` (§2.1, §4.6): its id and `I` are made before the files.
        ("attachment.create", "filename", Attached),
        ("attachment.create", "mime", Attached),
        ("attachment.create", "width", Attached),
        ("attachment.create", "height", Attached),
        ("attachment.create", "duration_ms", Attached),
        ("attachment.create", "alt_text", Attached),
        ("attachment.create", "waveform", Attached),
        ("attachment.create", "file_key", Attached),
        ("post.attachment", "filename", Item),
        ("post.attachment", "mime", Item),
        ("post.attachment", "width", Item),
        ("post.attachment", "height", Item),
        ("post.attachment", "duration_ms", Item),
        ("post.attachment", "alt_text", Item),
        ("post.attachment", "waveform", Item),
        ("post.attachment", "file_key", Item),
        ("attachment.set", "alt_text", Attached),
        // §2.2 post.create / post.edit
        ("post.create", "title", Item),
        ("post.create", "text", Item),
        ("post.create", "entities", Item),
        ("post.create", "mood", Item),
        ("post.create", "tags", Item),
        ("post.create", "cw", Item),
        ("post.create", "poll.question", Item),
        ("post.create", "poll.options.*.text", Item),
        ("post.create", "author_cards", Item),
        ("post.edit", "title", Item),
        ("post.edit", "text", Item),
        ("post.edit", "entities", Item),
        ("post.edit", "mood", Item),
        ("post.edit", "tags", Item),
        ("post.edit", "cw", Item),
        // §2.2 draft.set
        ("draft.set", "text", Private),
        ("draft.set", "entities", Private),
        // §2.2 reltype.set, relationship.set, list.set
        ("reltype.set", "name", Private),
        ("reltype.set", "inverse_name", Private),
        ("reltype.set", "icon", Private),
        ("relationship.set", "to_label", Audience("visibility")),
        ("relationship.set", "note", Audience("visibility")),
        // IDENTITY §3.2 remap.create: the note is the one sealed field (Private); step 1 refuses
        // it (§4.11) until E3 seals it
        ("remap.create", "note", Private),
        ("list.set", "name", Audience("visibility")),
        ("list.set", "description", Audience("visibility")),
        // §2.2 feed.set; query_ast is a tree, so its patterns match at any depth (§6.7). An `in:`
        // operand is a typed channel name until a device resolves it to an id, so it is sealed
        // like a `from:` name.
        ("feed.set", "name", Audience("visibility")),
        ("feed.set", "description", Audience("visibility")),
        ("feed.set", "query", Audience("visibility")),
        ("feed.set", "query_ast.value", Audience("visibility")),
        // not in ENCRYPTION §2.2: §6.7 says a feed's names are resolved to ids when it is saved,
        // but feedParse leaves `from:@kai` and `from:list:"close friends"` as their typed name
        ("feed.set", "query_ast.from.name", Audience("visibility")),
        // §2.2 bucket.set, stage.save, pref.set
        ("bucket.set", "name", Private),
        ("bucket.set", "icon", Private),
        ("bucket.set", "sort_key", Private),
        ("stage.save", "name", Private),
        ("stage.save", "definition", Private),
        ("pref.set", "value", Private),
        ("pref.set", "value.sealed", Audience("audience")),
        // not in ENCRYPTION §2.2: today's member state (D-138) keeps {tags, note, text} at the top
        // of `value`; §2.2's `value.sealed` is the shape after a device rewrites it. The words are
        // the same content either way, so both shapes are classified and either op seals.
        ("pref.set", "value.tags", Audience("audience")),
        ("pref.set", "value.note", Audience("audience")),
        ("pref.set", "value.text", Audience("audience")),
    ]
};

/// Every payload path that is deliberately plain (ENCRYPTION §2.2, §2.3). A path is either here,
/// in [`SEALED`], or a container whose children are classified.
pub const PLAIN_PATHS: &[(&str, &str)] = &[
    ("account.set", "display_name"),
    ("account.set", "handle"),
    ("account.set", "avatar_blob"),
    ("account.set", "settings"),
    ("system.set", "color"),
    ("system.set", "timezone"),
    ("system.set", "time_rules"),
    // §2.2, §2.3: handles are claims the server owns; the profile's audiences are plain
    ("member.create", "color"),
    ("member.create", "avatar_blob"),
    ("member.create", "banner_blob"),
    ("member.create", "pinned_post_id"),
    ("member.create", "is_locked"),
    ("member.create", "visibility"),
    ("member.create", "field_visibility"),
    ("member.create", "notify_policy"),
    ("member.create", "short_id"),
    ("member.create", "is_self"),
    ("member.create", "handles"),
    ("member.set", "color"),
    ("member.set", "avatar_blob"),
    ("member.set", "banner_blob"),
    ("member.set", "pinned_post_id"),
    ("member.set", "is_locked"),
    ("member.set", "visibility"),
    ("member.set", "field_visibility"),
    ("member.set", "notify_policy"),
    ("member.set", "short_id"),
    ("member.set", "handles"),
    ("group.create", "kind"),
    ("group.create", "parent_id"),
    ("group.create", "color"),
    ("group.create", "avatar_blob"),
    ("group.create", "can_front"),
    ("group.create", "visibility"),
    ("group.set", "kind"),
    ("group.set", "parent_id"),
    ("group.set", "color"),
    ("group.set", "avatar_blob"),
    ("group.set", "can_front"),
    ("group.set", "visibility"),
    ("group.add_member", "member_id"),
    ("group.remove_member", "member_id"),
    ("state.create", "color"),
    ("state.set", "color"),
    ("field.define", "type"),
    ("field.define", "default_visibility"),
    ("field.set_def", "default_visibility"),
    ("field.set_value", "member_id"),
    ("field.set_value", "field_id"),
    // §2.2 the front family: structure the fold reads
    ("front.switch", "entries"),
    ("front.switch", "based_on"),
    ("front.switch", "notify"),
    ("front.add", "entry"),
    ("front.add", "position"),
    ("front.add", "based_on"),
    ("front.add", "notify"),
    ("front.remove", "subject_type"),
    ("front.remove", "subject_id"),
    ("front.remove", "based_on"),
    ("front.remove", "notify"),
    ("front.update", "subject_type"),
    ("front.update", "subject_id"),
    ("front.update", "level"),
    ("front.update", "is_primary"),
    ("front.update", "position"),
    ("front.update", "based_on"),
    ("front.retract", "target_op_id"),
    ("front.unretract", "target_op_id"),
    ("front.amend", "target_op_id"),
    ("front.amend", "occurred_at"),
    ("front.amend", "entries"),
    ("front.review_resolve", "review_id"),
    ("front.review_resolve", "resolution"),
    // IDENTITY §3.2: v2's held resolutions, read by the server's held ledger (I2)
    ("front.review_resolve", "by"),
    ("front.review_resolve", "companion_action"),
    ("front.define", "follow_source"),
    ("front.define", "authorship_layers"),
    ("front.define", "notification_layers"),
    ("front.define", "purpose_layers"),
    ("front.define", "deleted"),
    ("front.layer", "layer_id"),
    ("front.layer", "level"),
    ("front.layer", "deleted"),
    ("front.change", "action"),
    ("front.change", "entries"),
    ("front.change", "entry"),
    ("front.change", "subject_type"),
    ("front.change", "subject_id"),
    ("front.change", "layer_id"),
    ("front.change", "is_primary"),
    ("front.change", "position"),
    ("front.change", "based_on"),
    ("front.change", "notify"),
    ("front.change", "target_op_id"),
    ("front.change", "occurred_at"),
    ("front.change", "effective_at"),
    ("front.change", "history_only"),
    // IDENTITY §3.2: v2's held items a replacement stands in for (I2)
    ("front.change", "replaces"),
    // §2.2 spaces, channels and their permissions
    ("space.create", "kind"),
    ("space.create", "color"),
    ("space.create", "settings"),
    ("space.set", "color"),
    ("space.set", "settings"),
    ("space.join", "account_id"),
    ("space.leave", "account_id"),
    ("space.set_role", "account_id"),
    ("space.set_role", "role"),
    // §2.2 spells the role's colour beside its id and perms; DATA_MODEL §2 has {id, name, color,
    // perms}, and the web client sends only id/name/perms
    ("space.set_roles", "roles.*.id"),
    ("space.set_roles", "roles.*.color"),
    ("space.set_roles", "roles.*.perms"),
    // not in ENCRYPTION §2.2 by name: the same column on space.create and space.set
    ("space.create", "roles.*.id"),
    ("space.create", "roles.*.color"),
    ("space.create", "roles.*.perms"),
    ("space.set", "roles.*.id"),
    ("space.set", "roles.*.color"),
    ("space.set", "roles.*.perms"),
    ("space.set_permission", "target_type"),
    ("space.set_permission", "target_id"),
    ("space.set_permission", "allow"),
    ("space.set_permission", "deny"),
    ("space.set_sharing", "member_names"),
    ("space.set_sharing", "fronts"),
    ("space.set_sharing", "fronts_delay_min"),
    ("channel.create", "space_id"),
    ("channel.create", "kind"),
    ("channel.create", "parent_message_id"),
    ("channel.create", "member_ids"),
    ("channel.create", "settings"),
    ("channel.create", "special"),
    ("channel.create", "color"),
    ("channel.create", "avatar_blob"),
    ("channel.set", "member_ids"),
    ("channel.set", "settings"),
    ("channel.set", "color"),
    ("channel.set", "avatar_blob"),
    ("channel.set_permission", "target_type"),
    ("channel.set_permission", "target_id"),
    ("channel.set_permission", "allow"),
    ("channel.set_permission", "deny"),
    // §2.2 message.send: ids, audiences, flags, poll and handover structure, and `mentions`
    ("message.send", "channel_id"),
    ("message.send", "authors"),
    ("message.send", "reply_to"),
    ("message.send", "visibility"),
    ("message.send", "attachments"),
    ("message.send", "sent_offline"),
    ("message.send", "kind"),
    ("message.send", "mentions"),
    ("message.send", "poll.options.*.id"),
    ("message.send", "poll.multiple"),
    ("message.send", "poll.closes_at"),
    ("message.send", "handover.deliver"),
    ("message.send", "handover.checklist.*.id"),
    ("message.send", "quote.message_id"),
    ("message.send", "quote.offset"),
    ("message.send", "quote.length"),
    ("message.send", "quote.items.*.message_id"),
    ("message.send", "quote.items.*.authors"),
    ("message.send", "quote.items.*.occurred_at"),
    ("message.send", "quote.items.*.offset"),
    ("message.send", "quote.items.*.length"),
    // not in ENCRYPTION §2.2: the attachment copies a quoted message carries
    ("message.send", "quote.attachments.*.id"),
    ("message.send", "quote.attachments.*.account_id"),
    ("message.send", "quote.attachments.*.blob_hash"),
    ("message.send", "quote.attachments.*.thumb_blob_hash"),
    ("message.send", "quote.attachments.*.size"),
    ("message.send", "quote.attachments.*.is_spoiler"),
    ("message.send", "quote.items.*.attachments.*.id"),
    ("message.send", "quote.items.*.attachments.*.account_id"),
    ("message.send", "quote.items.*.attachments.*.blob_hash"),
    ("message.send", "quote.items.*.attachments.*.thumb_blob_hash"),
    ("message.send", "quote.items.*.attachments.*.size"),
    ("message.send", "quote.items.*.attachments.*.is_spoiler"),
    // §2.2 message.forward: as message.send, plus the snapshot structure
    ("message.forward", "channel_id"),
    ("message.forward", "authors"),
    ("message.forward", "reply_to"),
    ("message.forward", "visibility"),
    ("message.forward", "attachments"),
    ("message.forward", "sent_offline"),
    ("message.forward", "kind"),
    ("message.forward", "mentions"),
    ("message.forward", "poll.options.*.id"),
    ("message.forward", "poll.multiple"),
    ("message.forward", "poll.closes_at"),
    ("message.forward", "quote.message_id"),
    ("message.forward", "quote.offset"),
    ("message.forward", "quote.length"),
    ("message.forward", "quote.items.*.message_id"),
    ("message.forward", "quote.items.*.authors"),
    ("message.forward", "quote.items.*.occurred_at"),
    ("message.forward", "quote.items.*.offset"),
    ("message.forward", "quote.items.*.length"),
    ("message.forward", "quote.attachments.*.id"),
    ("message.forward", "quote.attachments.*.account_id"),
    ("message.forward", "quote.attachments.*.blob_hash"),
    ("message.forward", "quote.attachments.*.thumb_blob_hash"),
    ("message.forward", "quote.attachments.*.size"),
    ("message.forward", "quote.attachments.*.is_spoiler"),
    ("message.forward", "quote.items.*.attachments.*.id"),
    ("message.forward", "quote.items.*.attachments.*.account_id"),
    ("message.forward", "quote.items.*.attachments.*.blob_hash"),
    ("message.forward", "quote.items.*.attachments.*.thumb_blob_hash"),
    ("message.forward", "quote.items.*.attachments.*.size"),
    ("message.forward", "quote.items.*.attachments.*.is_spoiler"),
    ("message.forward", "forward_of_id"),
    ("message.forward", "forward_snapshot.*.message_id"),
    ("message.forward", "forward_snapshot.*.authors"),
    ("message.forward", "forward_snapshot.*.occurred_at"),
    ("message.forward", "forward_snapshot.*.offset"),
    ("message.forward", "forward_snapshot.*.length"),
    ("message.forward", "forward_snapshot.*.attachments.*.id"),
    ("message.forward", "forward_snapshot.*.attachments.*.account_id"),
    ("message.forward", "forward_snapshot.*.attachments.*.blob_hash"),
    ("message.forward", "forward_snapshot.*.attachments.*.thumb_blob_hash"),
    ("message.forward", "forward_snapshot.*.attachments.*.size"),
    ("message.forward", "forward_snapshot.*.attachments.*.is_spoiler"),
    ("message.edit", "message_id"),
    ("message.edit", "mentions"),
    // not in ENCRYPTION §2.2 by name: `FIELD_RULES` accepts them on an edit too (they are
    // immutable once created, §3.3, so they never change a row, but they are plain structure)
    ("message.edit", "kind"),
    ("message.edit", "sent_offline"),
    ("message.pin", "message_id"),
    ("message.unpin", "message_id"),
    ("message.delete", "message_id"),
    ("message.restore", "message_id"),
    ("handover.ack", "message_id"),
    ("handover.ack", "member_id"),
    ("checklist.set", "message_id"),
    ("checklist.set", "item_id"),
    ("checklist.set", "done"),
    ("checklist.set", "member_id"),
    // §2.2, §2.3: the reaction emoji stays plain (it keys a LWW set, D-081)
    ("reaction.add", "target_type"),
    ("reaction.add", "target_id"),
    ("reaction.add", "emoji"),
    ("reaction.add", "member_id"),
    ("reaction.remove", "target_type"),
    ("reaction.remove", "target_id"),
    ("reaction.remove", "emoji"),
    ("reaction.remove", "member_id"),
    ("read.mark", "channel_id"),
    ("read.mark", "message_id"),
    ("read.mark", "message_at"),
    ("read.mark", "reader_member_id"),
    ("read.set", "channel_id"),
    ("read.set", "message_id"),
    ("read.set", "message_at"),
    ("read.set", "reader_member_id"),
    // §2.2 attachments: the hashes, sizes and flags are the server's; the words are sealed
    ("attachment.create", "blob_hash"),
    ("attachment.create", "thumb_blob_hash"),
    ("attachment.create", "size"),
    ("attachment.create", "is_spoiler"),
    ("post.attachment", "blob_hash"),
    ("post.attachment", "thumb_blob_hash"),
    ("post.attachment", "size"),
    ("post.attachment", "is_spoiler"),
    ("attachment.set", "is_spoiler"),
    // §2.2 post.create, post.edit, post.set_visibility
    ("post.create", "kind"),
    ("post.create", "authors"),
    ("post.create", "reply_to"),
    ("post.create", "quote"),
    ("post.create", "repost_of"),
    ("post.create", "attachments"),
    ("post.create", "visibility"),
    ("post.create", "alerts"),
    ("post.create", "mentions"),
    ("post.create", "keys"),
    ("post.create", "sent_offline"),
    ("post.create", "poll.options.*.id"),
    ("post.create", "poll.multiple"),
    ("post.create", "poll.closes_at"),
    ("post.edit", "post_id"),
    ("post.edit", "mentions"),
    ("post.edit", "visibility"),
    ("post.edit", "sent_offline"),
    ("post.edit", "keys"),
    ("post.set_visibility", "visibility"),
    ("post.set_visibility", "keys"),
    ("post.react", "target_type"),
    ("post.react", "target_id"),
    ("post.react", "emoji"),
    ("post.react", "member_id"),
    ("post.unreact", "target_type"),
    ("post.unreact", "target_id"),
    ("post.unreact", "emoji"),
    ("post.unreact", "member_id"),
    ("draft.set", "context"),
    ("draft.set", "authors"),
    ("reltype.set", "is_symmetric"),
    ("reltype.set", "color"),
    ("relationship.set", "ends"),
    ("relationship.set", "since_at"),
    ("relationship.set", "until_at"),
    ("relationship.set", "certain"),
    ("relationship.set", "priority"),
    ("relationship.set", "condition"),
    ("relationship.set", "supersedes"),
    ("relationship.set", "form"),
    ("relationship.set", "migration_source"),
    ("relationship.set", "see"),
    ("relationship.set", "act"),
    ("relationship.set", "side"),
    ("relationship.set", "shown"),
    ("relationship.set", "listed"),
    ("relationship.set", "posts"),
    ("relationship.set", "see_messages"),
    ("relationship.set", "inseparable"),
    ("relationship.set", "one_shown"),
    ("relationship.set", "present"),
    ("reltype.set", "arity"),
    ("reltype.set", "directional"),
    ("reltype.set", "reciprocal"),
    ("reltype.set", "transitive"),
    ("reltype.set", "exclusive"),
    ("reltype.set", "priority"),
    ("reltype.set", "ends"),
    ("reltype.set", "template"),
    ("reltype.set", "see"),
    ("reltype.set", "act"),
    ("reltype.set", "side"),
    ("reltype.set", "shown"),
    ("reltype.set", "listed"),
    ("reltype.set", "posts"),
    ("reltype.set", "see_messages"),
    ("reltype.set", "inseparable"),
    ("reltype.set", "one_shown"),
    ("reltype.set", "present"),
    ("relationship.set", "from_member_id"),
    ("relationship.set", "to_kind"),
    ("relationship.set", "to_id"),
    ("relationship.set", "type_id"),
    ("relationship.set", "visibility"),
    // IDENTITY §3.2 remap.create / remap.reverse: every field the server's stages read is plain
    ("remap.create", "effective_at"),
    ("remap.create", "until_at"),
    ("remap.create", "scope"),
    ("remap.create", "root"),
    ("remap.create", "entries.*.id"),
    ("remap.create", "entries.*.from"),
    ("remap.create", "entries.*.to"),
    ("remap.create", "entries.*.mode"),
    ("remap.create", "entries.*.past"),
    ("remap.create", "entries.*.counts"),
    ("remap.create", "entries.*.handles"),
    ("remap.create", "maintainer"),
    ("remap.create", "visibility"),
    ("remap.create", "companion_ids"),
    ("remap.reverse", "reversed"),
    ("list.set", "visibility"),
    ("list.add", "member_id"),
    ("list.remove", "member_id"),
    // §2.2 feed.set: the query tree's shape stays plain; only word operands are sealed
    ("feed.set", "visibility"),
    ("feed.set", "query_ast.op"),
    // the same path is in SEALED: a `text`, `tag`, `mood` or `in` node's operand is sealed, and a
    // `kind`, `has`, `reply` or `fronting` node's is plain (§6.7); the node's `op` decides
    ("feed.set", "query_ast.value"),
    ("feed.set", "query_ast.from.type"),
    ("feed.set", "query_ast.at.type"),
    ("feed.set", "query_ast.at.ms"),
    ("feed.set", "query_ast.at.date"),
    ("bucket.set", "color"),
    ("bucket.set", "ceiling"),
    ("bucket.assign", "follower_account_id"),
    ("bucket.unassign", "follower_account_id"),
    ("follow.request", "follower_account_id"),
    ("follow.request", "target_account_id"),
    ("follow.set_ceiling", "ceiling"),
    ("follow.set_prefs", "prefs"),
    ("follow.end", "by_account_id"),
    // §2.2, §2.3: the `server` scope is plain
    ("emoji.create", "name"),
    ("emoji.create", "aliases"),
    ("emoji.create", "category"),
    ("emoji.create", "blob_hash"),
    ("emoji.create", "is_animated"),
    ("emoji.set", "name"),
    ("emoji.set", "aliases"),
    ("emoji.set", "category"),
    ("emoji.set", "blob_hash"),
    ("emoji.set", "is_animated"),
    // §2.2 polls: option ids and counts, never a voter
    ("poll.vote", "member_id"),
    ("poll.vote", "choices"),
    ("message.poll_tally", "channel_id"),
    ("message.poll_tally", "counts"),
    ("message.poll_tally", "voters"),
    ("post.poll_tally", "counts"),
    ("post.poll_tally", "voters"),
    ("message.poll_close", "channel_id"),
    ("poll.nudge", "member_ids"),
    ("poll.nudge", "by_member_id"),
    ("highlight.add", "profile_member_id"),
    ("highlight.add", "post_id"),
    ("highlight.remove", "profile_member_id"),
    ("highlight.remove", "post_id"),
    ("highlight.reorder", "profile_member_id"),
    ("highlight.reorder", "post_id"),
    ("highlight.reorder", "sort_key"),
    // §2.2 pref.set: the key is structure (it embeds ids, §2.3); a member state's plain parts.
    // `value` itself is plain for the keys the server reads (§2.2, SERVER_READ_PREF_KEYS) and for
    // a member state, whose words are its `sealed` child; every other key's value is sealed.
    ("pref.set", "device"),
    ("pref.set", "key"),
    ("pref.set", "value"),
    ("pref.set", "value.at"),
    ("pref.set", "value.clear_on_leave"),
    ("pref.set", "value.audience"),
    // §2.2 card.set (§4.5): the subject and the look are structure; the card itself is sealed
    ("card.set", "space_id"),
    ("card.set", "of_type"),
    ("card.set", "of_id"),
    ("card.set", "color"),
    ("card.set", "avatar_blob"),
    // §2.2 "new key records (§4.8)": all structure; the secrets inside are already ciphertext
    // (wraps, wrapped private keys, the wrapped recovery secret) or public (keys, kids, MACs)
    ("key.root", "epoch"),
    ("key.root", "kid"),
    ("key.root", "p"),
    ("key.root", "exchange_alg"),
    ("key.root", "exchange_public"),
    ("key.root", "exchange_private"),
    ("key.root", "sign_alg"),
    ("key.root", "sign_public"),
    ("key.root", "sign_private"),
    ("key.root", "reason"),
    ("key.root", "at"),
    ("key.root", "prev"),
    ("key.root", "chain"),
    ("key.root", "self"),
    ("key.root", "mac"),
    ("key.root", "wraps"),
    ("key.root", "roster"),
    ("key.root", "revoked"),
    ("key.root", "recovery"),
    ("key.wrap", "kid"),
    ("key.wrap", "to"),
    ("key.wrap", "c"),
    ("key.device", "device_id"),
    ("key.device", "epoch"),
    ("key.device", "seal_alg"),
    ("key.device", "seal_public"),
    ("key.device", "link"),
    ("key.device", "approval"),
    ("key.device", "mac"),
    ("key.recovery", "rid"),
    ("key.recovery", "kind"),
    ("key.recovery", "alg"),
    ("key.recovery", "public"),
    ("key.recovery", "private"),
    ("key.recovery", "epoch"),
    ("key.recovery", "mac"),
];

/// Kinds ENCRYPTION §2.2 names that the catalogue does not have yet: the card (§4.5). Its single
/// sealed value is `card` under the card key. Stage 1's key records are in the catalogue (E2a) and
/// in [`PLAIN_PATHS`]; later stages' records come with their kinds.
///
/// The completeness test checks that these kinds stay out of `CATALOGUE`; the day §4.5's op lands,
/// the entry moves into [`SEALED`] and the test says so.
pub const SEALED_AHEAD: &[(&str, &str, KeyRule)] = &[("card.set", "card", KeyRule::Card)];

/// The preference keys the server itself reads (ENCRYPTION §2.2): a notification, ceiling or
/// sharing rule, or the profile's `members.view`, that the server must enforce. Their value stays
/// plain; every other key's value is content and is sealed (Private).
/// R2a2 adds the identity loader's own keys (IDENTITY §3.2's table): `identity.limit` and
/// `identity.fronting_layers`, which stages 2 and 3 read on the server as on devices.
pub const SERVER_READ_PREF_KEYS: &[&str] = &[
    "notify_chat",
    "share_typing",
    "share_reads",
    "follow_ceiling",
    "members.view",
    crate::identity::held::HOLDS_ON,
    "identity.limit",
    "identity.fronting_layers",
];

/// The prefixed preference keys the server reads (§2.2): `notify_channel:<id>`,
/// `notify_member:<id>`, `member_subsystem:<id>`, `authorship_front:<id>`, and `chat_exclude:<id>`
/// (IDENTITY §5.7, which the server enforces once `ident4` is on, R2a2).
pub const SERVER_READ_PREF_PREFIXES: &[&str] =
    &["notify_channel:", "notify_member:", "member_subsystem:", "authorship_front:", "chat_exclude:"];

/// Whether the server reads this preference's value (and so it must stay plain). An exact match,
/// not a prefix one: `notify_chat_extra` is an ordinary private preference.
pub fn server_reads_pref(key: &str) -> bool {
    SERVER_READ_PREF_KEYS.contains(&key) || SERVER_READ_PREF_PREFIXES.iter().any(|p| key.starts_with(p))
}

// ─── classification ──────────────────────────────────────────────────────────

/// One segment of a concrete payload path (§2.1): an object key, the `id` of an element of an array
/// the tables name by id (`poll.options.<id>.text`), or the index of an element of one they name by
/// position (`quote.items.<i>.text`). Which of the last two applies is the tables' decision
/// ([`id_addressed`]), so the two can never be confused: `{"id": "0"}` on the second element of
/// `quote.items` is data, not the name of element 0, and a duplicate id in `poll.options` names two
/// values rather than one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Key(String),
    Id(String),
    Index(usize),
}

/// A path as [`walk`] builds it: the dotted text the tables match on (§2.1), and the typed segments
/// [`crate::seal::op`] resolves it by. The two are built together and never re-derived from each
/// other: a text path cannot say whether a number is an id or an index, which is the whole bug the
/// segments exist to stop.
#[derive(Clone, Debug)]
struct Path {
    text: String,
    segments: Vec<Segment>,
}

impl Path {
    fn root() -> Self {
        Path { text: String::new(), segments: Vec::new() }
    }

    /// The child path `key`, reached through `segment` (`Key`, `Id` or `Index`).
    fn child(&self, key: &str, segment: Segment) -> Self {
        let mut segments = self.segments.clone();
        segments.push(segment);
        Path { text: join(&self.text, key), segments }
    }

    fn text(&self) -> &str {
        &self.text
    }
}

/// What [`classify`] found in one op's payload: sealed paths with their rule, and plain paths,
/// both as concrete paths (array elements named by id or index) in sorted order, plus the typed
/// segments each one is resolved by ([`Classified::segments`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classified {
    pub sealed: Vec<(String, KeyRule)>,
    pub plain: Vec<String>,
    /// The typed segments of every path above, keyed by its text. Private so it cannot drift from
    /// the paths: [`Classified::seal`] and [`Classified::mark_plain`] are the only writers.
    segments: crate::map::Map<String, Vec<Segment>>,
    /// Each sealed path's rule, keyed by its text, for the same reason `segments` is private: one
    /// writer. It answers "is this path sealed, and under which rule" in a lookup rather than a
    /// scan of every sealed path, so N sealed fields do not cost N comparisons each (laneB E1
    /// fix-r2 F3).
    rules: crate::map::Map<String, KeyRule>,
}

impl Classified {
    /// The typed segments `path` was recorded with, or `None` when this classification has no such
    /// path. A consumer that has to resolve a path it was given ([`crate::seal::op::plan`],
    /// `open`, `check`) treats `None` as an error, never as "nothing to do".
    pub fn segments(&self, path: &str) -> Option<&[Segment]> {
        self.segments.get(path).map(Vec::as_slice)
    }

    /// The rule `path` was recorded with, or `None` when no sealed path of this classification has
    /// that name. One lookup, never a scan: the answer a per-field consumer needs (F3).
    pub fn rule(&self, path: &str) -> Option<KeyRule> {
        self.rules.get(path).copied()
    }

    fn seal(&mut self, path: String, segments: Vec<Segment>, rule: KeyRule) -> Result<(), String> {
        self.remember(&path, segments)?;
        self.rules.insert(path.clone(), rule);
        self.sealed.push((path, rule));
        Ok(())
    }

    fn mark_plain(&mut self, path: String, segments: Vec<Segment>) -> Result<(), String> {
        self.remember(&path, segments)?;
        self.plain.push(path);
        Ok(())
    }

    /// Record one path once. A second record of the same text would mean two values share one name
    /// — the shadow a duplicate element id used to cause — so it is refused.
    fn remember(&mut self, path: &str, segments: Vec<Segment>) -> Result<(), String> {
        if self.segments.insert(path.to_string(), segments).is_some() {
            return Err(format!("{path} names two values"));
        }
        Ok(())
    }

    /// A classification built by hand, for the tests that must show what a consumer does with a
    /// path its payload cannot resolve. Only [`classify`] does this in production. Gated on the
    /// `seal` feature too: its one caller is the sealed-op test (`op.rs`), so a `cfg(test)` build
    /// without it would warn the item dead (laneB F9, Neon 7).
    #[cfg(all(test, feature = "seal"))]
    pub(crate) fn for_test(
        sealed: Vec<(String, Vec<Segment>, KeyRule)>,
        plain: Vec<(String, Vec<Segment>)>,
    ) -> Classified {
        let mut out = Classified::default();
        for (path, segments, rule) in sealed {
            out.seal(path, segments, rule).expect("distinct paths");
        }
        for (path, segments) in plain {
            out.mark_plain(path, segments).expect("distinct paths");
        }
        out
    }
}

/// A count of `classify` calls and of the duplicate-id comparisons an `Id`-named array's
/// classification makes, for the regressions that pin one classification per planned or opened op
/// (laneB E1 Astra A1) and a classifier linear in the payload (laneB E1 fix-r3 R5). Test builds
/// only; per thread, as the tests run in parallel.
#[cfg(test)]
pub(crate) mod tests_counter {
    use std::cell::Cell;

    thread_local! {
        static CLASSIFY_CALLS: Cell<usize> = const { Cell::new(0) };
        static ID_COMPARISONS: Cell<usize> = const { Cell::new(0) };
        static COPY_PARENTS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note() {
        CLASSIFY_CALLS.with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn note_copy_parent() {
        COPY_PARENTS.with(|count| count.set(count.get() + 1));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn take_copy_parents() -> usize {
        COPY_PARENTS.with(|count| count.replace(0))
    }

    pub(crate) fn note_id_comparison() {
        ID_COMPARISONS.with(|c| c.set(c.get() + 1));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn reset() {
        CLASSIFY_CALLS.with(|c| c.set(0));
        ID_COMPARISONS.with(|c| c.set(0));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn get() -> usize {
        CLASSIFY_CALLS.with(Cell::get)
    }

    #[cfg(feature = "seal")]
    pub(crate) fn id_comparisons() -> usize {
        ID_COMPARISONS.with(Cell::get)
    }
}

/// Whether `pattern` names `path`: dotted segments, `*` for one array element.
fn matches_pattern(pattern: &str, concrete: &str) -> bool {
    let (mut p, mut c) = (pattern.split('.'), concrete.split('.'));
    loop {
        match (p.next(), c.next()) {
            (None, None) => return true,
            (Some("*"), Some(seg)) => {
                if seg.is_empty() {
                    return false;
                }
            }
            (Some(a), Some(b)) => {
                if a != b {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Whether an entry of `kind`'s table names `path`. `feed.set.query_ast` is a tree, so its
/// patterns name the field at any depth (`query_ast.value` matches `query_ast.args.0.value`).
fn matches_entry(kind: &str, pattern: &str, concrete: &str) -> bool {
    if kind == "feed.set"
        && let Some(tail) = pattern.strip_prefix("query_ast.")
        && let Some(rest) = concrete.strip_prefix("query_ast.")
    {
        return rest == tail || rest.ends_with(&format!(".{tail}"));
    }
    matches_pattern(pattern, concrete)
}

/// What the op's `key` says about a preference's value (ENCRYPTION §2.2).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct PrefClass {
    /// `member_status:<id>`: `at`, `clear_on_leave` and `audience` stay, the words go in
    /// `value.sealed` (today, at the top of `value`).
    member_state: bool,
    /// A key the server reads: its value is plain.
    server_read: bool,
}

/// The rule that seals `path` of `kind`, if the table says it is sealed. `pref.set.value` is
/// private unless the key makes it plain (a server-read key) or splits it (a member's state).
fn sealed_rule(kind: &str, path: &str, prefs: PrefClass) -> Option<KeyRule> {
    if kind == "pref.set" && path == "value" && (prefs.member_state || prefs.server_read) {
        return None;
    }
    SEALED
        .iter()
        .chain(SEALED_AHEAD.iter())
        .find(|(k, pattern, _)| *k == kind && matches_entry(kind, pattern, path))
        .map(|(_, _, rule)| *rule)
}

/// Whether `path` of `kind` is deliberately plain (a leaf: its contents are not looked at).
fn plain_at(kind: &str, path: &str, prefs: PrefClass) -> bool {
    if kind == "pref.set" && path == "value" && prefs.member_state {
        return false;
    }
    PLAIN_PATHS.iter().any(|(k, pattern)| *k == kind && matches_entry(kind, pattern, path))
}

/// Whether the tables name the elements of the array at `array` by `id` (§2.1: "an array element is
/// named by its `id` where the schema has one, else by its index"): such an array has a `…*.id`
/// entry (`poll.options.*.id`, `roles.*.id`). `quote.items`, `forward_snapshot` and a feed AST's
/// `args` list no id, so their elements are named by index.
fn id_addressed(kind: &str, array: &str) -> bool {
    SEALED
        .iter()
        .map(|(k, pattern, _)| (*k, *pattern))
        .chain(SEALED_AHEAD.iter().map(|(k, pattern, _)| (*k, *pattern)))
        .chain(PLAIN_PATHS.iter().copied())
        .filter(|(k, _)| *k == kind)
        .any(|(_, pattern)| matches_entry(kind, pattern, &format!("{array}.*.id")))
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

/// What this op's `key` says about a `pref.set` value (ENCRYPTION §2.2, D-138): a member's state
/// splits, a key the server reads stays plain, every other key's value is sealed.
fn pref_class(kind: &str, payload: &Map<String, Value>) -> PrefClass {
    if kind != "pref.set" {
        return PrefClass::default();
    }
    let key = payload.get("key").and_then(Value::as_str).unwrap_or_default();
    PrefClass { member_state: key.starts_with(crate::member_state::KEY_PREFIX), server_read: server_reads_pref(key) }
}

/// A structural key must be exactly what it says: §2.1's paths are dot-separated and `*` is the
/// tables' element wildcard, so a key holding either would name a path that is not the value it
/// holds (`{"quote.text": "x"}` would report the sealed path `quote.text` without being under
/// `quote`, and a consumer that resolves paths by splitting on dots would silently drop it).
///
/// Only keys the classes *resolve* are checked, which is why this lives in the walk and not over
/// the whole payload: the contents of a leaf value are one opaque value — a stage's `definition`, a
/// preference's `value`, an account's `settings` — and its own keys are ordinary data, not paths.
fn structural_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("a payload key must not be empty".to_string());
    }
    if key.contains('.') || key.contains('*') {
        return Err(format!("a payload key must not contain '.' or '*': {key:?}"));
    }
    Ok(())
}

/// Whether the tables list entries *under* `path`: `poll` (for `poll.question`), `roles` (for
/// `roles.*.id`), or a member's `value` (for `value.at`). Such a path is a container, so a `null`
/// there is structural absence (§2.2's nullable `poll`, `handover`, legacy `quote`, a cleared
/// member state), not an unclassified value.
fn container(kind: &str, path: &str) -> bool {
    SEALED
        .iter()
        .map(|(k, pattern, _)| (*k, *pattern))
        .chain(SEALED_AHEAD.iter().map(|(k, pattern, _)| (*k, *pattern)))
        .chain(PLAIN_PATHS.iter().copied())
        .filter(|(k, _)| *k == kind)
        .any(|(_, pattern)| extends(kind, pattern, path))
}

/// Whether `pattern` names something below `path`: `poll.options.*.text` extends `poll.options`,
/// and a feed AST's suffix patterns extend `query_ast`.
fn extends(kind: &str, pattern: &str, path: &str) -> bool {
    if kind == "feed.set"
        && let Some(tail) = pattern.strip_prefix("query_ast.")
    {
        return path == "query_ast"
            || path.strip_prefix("query_ast.").is_some_and(|rest| rest.ends_with(&format!(".{tail}")) || rest == tail);
    }
    let (mut p, mut c) = (pattern.split('.'), path.split('.'));
    loop {
        match (p.next(), c.next()) {
            // the pattern has a segment beyond the path: a container
            (Some(_), None) => return true,
            (None, _) => return false,
            (Some("*"), Some(seg)) if !seg.is_empty() => {}
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
}

/// The shape the tables give the children of `path`: an array where the next segment of an
/// extending entry is the element wildcard (`poll.options` → `poll.options.*.text`), an object where
/// it is a key (`poll` → `poll.question`). `None` when no entry extends the path (an unknown path,
/// or a leaf), or when the tables disagree (no path does today; a test pins that).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Object,
    Array,
}

fn child_shape(kind: &str, path: &str) -> Option<Shape> {
    let depth = if path.is_empty() { 0 } else { path.split('.').count() };
    let mut found: Option<Shape> = None;
    for (_, pattern) in SEALED
        .iter()
        .map(|(k, pattern, _)| (*k, *pattern))
        .chain(SEALED_AHEAD.iter().map(|(k, pattern, _)| (*k, *pattern)))
        .chain(PLAIN_PATHS.iter().copied())
        .filter(|(k, _)| *k == kind)
    {
        if !extends(kind, pattern, path) {
            continue;
        }
        let Some(next) = pattern.split('.').nth(depth) else { continue };
        let shape = if next == "*" { Shape::Array } else { Shape::Object };
        match found {
            None => found = Some(shape),
            Some(seen) if seen == shape => {}
            Some(_) => return None,
        }
    }
    found
}

/// The sealed and plain paths of one op's payload (ENCRYPTION §2.2). An unclassified path is an
/// error naming it: the tables and the completeness test keep that from happening for a kind this
/// core knows.
pub fn classify(kind: &str, payload: &Value) -> Result<Classified, String> {
    #[cfg(test)]
    tests_counter::note();
    if op::spec(kind).is_none() && !SEALED_AHEAD.iter().any(|(k, _, _)| *k == kind) {
        return Err(format!("{kind} is not in the catalogue"));
    }
    let mut out = Classified::default();
    if payload.is_null() {
        return Ok(out);
    }
    let Some(obj) = payload.as_object() else {
        return Err("the payload must be an object".to_string());
    };
    let prefs = pref_class(kind, obj);
    let root = Path::root();
    for (key, value) in obj {
        structural_key(key)?;
        walk(kind, &root.child(key, Segment::Key(key.clone())), value, prefs, &mut out)?;
    }
    crate::sort::by(&mut out.sealed, |a, b| a.0.cmp(&b.0));
    crate::sort::ord(&mut out.plain);
    Ok(out)
}

fn walk(kind: &str, path: &Path, value: &Value, prefs: PrefClass, out: &mut Classified) -> Result<(), String> {
    if let Some(rule) = sealed_rule(kind, path.text(), prefs) {
        return out.seal(path.text.clone(), path.segments.clone(), rule);
    }
    if plain_at(kind, path.text(), prefs) {
        return out.mark_plain(path.text.clone(), path.segments.clone());
    }
    // a nullable container (§2.2): an explicit null is absence, so it is plain structure
    if value.is_null() && container(kind, path.text()) {
        return out.mark_plain(path.text.clone(), path.segments.clone());
    }
    if kind == "feed.set" && path.text() == "query_ast" {
        return walk_query_node(kind, path, value, out);
    }
    // §2.1's paths have one wire shape: where the tables name array elements the payload must be an
    // array, and where they name keys it must be an object. Without this, a map keyed by an option
    // id classifies to the same dotted text as the real options array, and two different payloads
    // authenticate as one field. A leaf's contents are never looked at (the sealed/plain return
    // above), so opaque values keep their freedom.
    let shape = child_shape(kind, path.text());
    if value.is_object() && shape == Some(Shape::Array) {
        return Err(format!("{kind}: {} is an array in the tables, not an object", path.text()));
    }
    if value.is_array() && shape == Some(Shape::Object) {
        return Err(format!("{kind}: {} is an object in the tables, not an array", path.text()));
    }
    // an empty object or array with no class is an unknown field that would slip through every
    // check; only a listed container may be empty (`poll: {}` is a poll with nothing in it)
    if value.as_object().is_some_and(Map::is_empty) || value.as_array().is_some_and(Vec::is_empty) {
        if container(kind, path.text()) {
            return Ok(());
        }
        return Err(format!("{kind}: no class for payload path {}", path.text()));
    }
    match value {
        Value::Object(m) => {
            for (key, child) in m {
                structural_key(key)?;
                walk(kind, &path.child(key, Segment::Key(key.clone())), child, prefs, out)?;
            }
            Ok(())
        }
        Value::Array(items) => walk_array(kind, path, items, prefs, out),
        _ => Err(format!("{kind}: no class for payload path {}", path.text())),
    }
}

/// The path segment for an array element's `id`. An id is legal data and may hold `.` or `*`
/// (`poll.rs` and `handover.rs` accept unique short ids with either), and such an id must be sealed
/// in place rather than renamed: votes and checklist ticks reference it, and the migration keeps
/// plain values. The segment escapes `%`, `.` and `*` (`%25`, `%2E`, `%2A`), the one encoding that
/// cannot collide with a plain id, so an id without those characters keeps its exact wire path.
fn id_path_segment(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '.' => out.push_str("%2E"),
            '*' => out.push_str("%2A"),
            other => out.push(other),
        }
    }
    out
}

/// Count one id comparison of the duplicate check; nothing in a production build.
#[inline]
fn note_id_comparison() {
    #[cfg(test)]
    tests_counter::note_id_comparison();
}

/// An element's id as the duplicate check compares it: a transparent wrapper in a production
/// build, and in test builds one that counts every comparison the sorted set makes (laneB E1
/// fix-r3 R5), so the scale regression measures the classifier's own work. Ordering is the text's
/// ordering, so the set answers exactly as a scan of a list for duplicates does.
struct ElementId<'a>(&'a str);

impl PartialEq for ElementId<'_> {
    fn eq(&self, other: &Self) -> bool {
        note_id_comparison();
        self.0 == other.0
    }
}

impl Eq for ElementId<'_> {}

impl PartialOrd for ElementId<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ElementId<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        note_id_comparison();
        self.0.cmp(other.0)
    }
}

/// Descend into an array. An element of an id-addressed array must carry a distinct, non-empty `id`:
/// without one the element has no name at all, and with a duplicate two values answer to the same
/// name (§2.1). An index-addressed array's elements are named by where they sit, and their `id` (if
/// they have one) is just another field.
///
/// The ids are kept in a sorted set, so naming `n` elements costs O(n log n) comparisons rather
/// than the N(N−1)/2 a scan over every earlier id cost: a poll's options can hold many distinct
/// short ids in a payload well under the reader's cap, and the classifier pays that cost before any
/// option text is authenticated (laneB E1 fix-r3 R5).
fn walk_array(kind: &str, path: &Path, items: &[Value], prefs: PrefClass, out: &mut Classified) -> Result<(), String> {
    // A copied attachment carries an id but the signed copy shape addresses it by position.
    let is_copy_array = copy_parent(&path.segments)
        .is_some_and(|(_, tail)| matches!(tail, [Segment::Key(key)] if key == "attachments"));
    let by_id = !is_copy_array && id_addressed(kind, path.text());
    let mut ids: crate::map::Set<ElementId> = crate::map::Set::new();
    for (index, child) in items.iter().enumerate() {
        let (key, segment) = if by_id {
            let id = child
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| format!("{kind}: the elements of {} need a non-empty id", path.text()))?;
            if !ids.insert(ElementId(id)) {
                return Err(format!("{kind}: {} has two elements with the id {id:?}", path.text()));
            }
            (id_path_segment(id), Segment::Id(id.to_string()))
        } else {
            (index.to_string(), Segment::Index(index))
        };
        walk(kind, &path.child(&key, segment), child, prefs, out)?;
    }
    Ok(())
}

/// Mark a feed operand plain when the tables say it is plain for this kind.
fn mark_plain_at(kind: &str, at: &Path, out: &mut Classified) -> Result<(), String> {
    if !plain_at(kind, at.text(), PrefClass::default()) {
        return Err(format!("{kind}: no class for payload path {}", at.text()));
    }
    out.mark_plain(at.text.clone(), at.segments.clone())
}

/// A `feed.set.query_ast` node (§6.7): `op` and the tree's shape are plain, and only the operand of
/// a `text`, `tag`, `mood` or `in` node is sealed. `in:` holds a typed channel name until a device
/// resolves it to an id (`feed.rs` strips only a leading `#`), so it is content like a `from:`
/// name. The node is checked against `feed::Expr`'s shape: an operator this core does not know, an
/// object where a word belongs, or a key the operator does not take is refused, so arbitrary JSON
/// cannot pass as a plain query. `args` is named by position: a node is a tree node, not a row.
fn walk_query_node(kind: &str, path: &Path, value: &Value, out: &mut Classified) -> Result<(), String> {
    let Some(node) = value.as_object() else {
        return Err(format!("{kind}: {} must be a node", path.text()));
    };
    let bad = |what: &str| format!("{kind}: {} is not a feed node: {what}", path.text());
    let op = node.get("op").and_then(Value::as_str).ok_or_else(|| bad("no op"))?;
    // (the operand a `value` key carries, the keys the operator takes besides `op`). `feed::Expr`
    // decides each: a word is a string, a flag a bool, `kind`/`has` are drawn from the parser's own
    // sets, and a time operand is an object. Checking only "string or bool" let a `reply` node carry
    // arbitrary text through plan and check in the clear.
    #[derive(Clone, Copy)]
    enum Operand {
        Word,
        Flag,
        Kind,
        Has,
    }
    let (operand, keys): (Option<Operand>, &[&str]) = match op {
        "and" | "or" => (None, &["args"]),
        "not" => (None, &["arg"]),
        "from" => (None, &["from"]),
        "since" | "until" => (None, &["at"]),
        "text" | "tag" | "mood" | "in" => (Some(Operand::Word), &["value"]),
        "kind" => (Some(Operand::Kind), &["value"]),
        "has" => (Some(Operand::Has), &["value"]),
        "reply" | "fronting" => (Some(Operand::Flag), &["value"]),
        other => return Err(bad(&format!("unknown op {other:?}"))),
    };
    for key in node.keys() {
        if key != "op" && !keys.contains(&key.as_str()) {
            return Err(bad(&format!("{op} does not take {key:?}")));
        }
    }
    let op_at = path.child("op", Segment::Key("op".to_string()));
    if !plain_at(kind, op_at.text(), PrefClass::default()) {
        return Err(format!("{kind}: no class for payload path {}", op_at.text()));
    }
    out.mark_plain(op_at.text.clone(), op_at.segments.clone())?;
    for key in keys {
        let child = node.get(*key).ok_or_else(|| bad(&format!("{op} needs {key}")))?;
        let at = path.child(key, Segment::Key((*key).to_string()));
        match *key {
            "value" => {
                // the one path whose class the node's own `op` decides; an envelope is a sealed
                // word (§8.3: a reader classifies a sealed op too), never a nested object
                match operand {
                    Some(Operand::Word) => {
                        if !(child.is_string() || envelope::looks_sealed(child)) {
                            return Err(bad(&format!("{op}'s value is not a word")));
                        }
                        let rule = sealed_rule(kind, at.text(), PrefClass::default())
                            .ok_or_else(|| format!("{kind}: no class for payload path {}", at.text()))?;
                        out.seal(at.text.clone(), at.segments.clone(), rule)?;
                    }
                    Some(Operand::Flag) => {
                        if !child.is_boolean() {
                            return Err(bad(&format!("{op}'s value is not true or false")));
                        }
                        mark_plain_at(kind, &at, out)?;
                    }
                    Some(Operand::Kind) => {
                        let value = child.as_str().ok_or_else(|| bad("kind is not a word"))?;
                        if !crate::feed::KINDS.contains(&value) {
                            return Err(bad(&format!("kind is one of {}", crate::feed::KINDS.join(", "))));
                        }
                        mark_plain_at(kind, &at, out)?;
                    }
                    Some(Operand::Has) => {
                        let value = child.as_str().ok_or_else(|| bad("has is not a word"))?;
                        if !crate::feed::HAS.contains(&value) {
                            return Err(bad(&format!("has is one of {}", crate::feed::HAS.join(", "))));
                        }
                        mark_plain_at(kind, &at, out)?;
                    }
                    None => return Err(bad(&format!("{op} does not take a value"))),
                }
            }
            "args" => {
                let items = child.as_array().ok_or_else(|| bad("args is not a list"))?;
                for (index, item) in items.iter().enumerate() {
                    let element = at.child(&index.to_string(), Segment::Index(index));
                    walk_query_node(kind, &element, item, out)?;
                }
            }
            "arg" => walk_query_node(kind, &at, child, out)?,
            "from" => {
                let reference = child.as_object().ok_or_else(|| bad("from is not an object"))?;
                if !matches!(reference.get("type").and_then(Value::as_str), Some("name" | "list")) {
                    return Err(bad("from.type is not name or list"));
                }
                if !reference.get("name").is_some_and(|name| name.is_string() || envelope::looks_sealed(name)) {
                    return Err(bad("from.name is not a word"));
                }
                if reference.len() != 2 {
                    return Err(bad("from takes only type and name"));
                }
                mark_plain_at(kind, &at.child("type", Segment::Key("type".into())), out)?;
                let name = at.child("name", Segment::Key("name".into()));
                let rule = sealed_rule(kind, name.text(), PrefClass::default())
                    .ok_or_else(|| format!("{kind}: no class for payload path {}", name.text()))?;
                out.seal(name.text, name.segments, rule)?;
            }
            "at" => {
                let reference = child.as_object().ok_or_else(|| bad("at is not an object"))?;
                for (part, inner) in reference {
                    if !matches!(part.as_str(), "type" | "ms" | "date") {
                        return Err(bad(&format!("at does not take {part:?}")));
                    }
                    let part_at = at.child(part, Segment::Key(part.clone()));
                    if !plain_at(kind, part_at.text(), PrefClass::default()) {
                        return Err(format!("{kind}: no class for payload path {}", part_at.text()));
                    }
                    if inner.is_object() || inner.is_array() {
                        return Err(bad(&format!("at.{part} is not a word")));
                    }
                    out.mark_plain(part_at.text.clone(), part_at.segments.clone())?;
                }
                match reference.get("type").and_then(Value::as_str) {
                    // `feed::TimeRef`: a signed millisecond count or a date in the query syntax.
                    Some("ago") => {
                        let ms = reference.get("ms").ok_or_else(|| bad("an age needs its ms"))?;
                        if ms.as_i64().is_none() {
                            return Err(bad("at.ms is not a whole number of milliseconds"));
                        }
                        if reference.contains_key("date") {
                            return Err(bad("an age does not take a date"));
                        }
                    }
                    Some("date") => {
                        let date = reference.get("date").ok_or_else(|| bad("a date needs its date"))?;
                        if !date.as_str().is_some_and(crate::feed::is_date) {
                            return Err(bad("at.date is not a date"));
                        }
                        if reference.contains_key("ms") {
                            return Err(bad("a date does not take an age"));
                        }
                    }
                    _ => return Err(bad("at.type is not ago or date")),
                }
            }
            other => return Err(bad(&format!("unexpected {other}"))),
        }
    }
    Ok(())
}

// ─── coordinates (§3.3) ──────────────────────────────────────────────────────

/// ENCRYPTION §3.3's `scope`, `table`, `row` and `path`, owned so [`coordinates`] can return them.
/// [`OwnedCoordinates::borrow`] gives the [`ad::Coordinates`] the byte builder takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedCoordinates {
    pub scope: String,
    pub table: &'static str,
    pub row: String,
    pub path: String,
}

impl OwnedCoordinates {
    pub fn borrow(&self) -> ad::Coordinates<'_> {
        ad::Coordinates { scope: &self.scope, table: self.table, row: &self.row, path: &self.path }
    }
}

/// The identity parts of an op that decide where a sealed value lives. The HLC, device and times
/// do not, so a caller may leave them out; the op's own id does matter for a front note, which
/// lives in the history entry the op writes (§3.3, `front_history.rs`).
#[derive(Clone, Copy, Debug)]
pub struct OpParts<'a> {
    pub kind: &'a str,
    pub scope: Option<&'a str>,
    pub entity_id: Option<&'a str>,
    pub account_id: Option<&'a str>,
    /// The op's own id: the history entry id for a front's note, and nothing else here.
    pub event_id: Option<&'a str>,
    pub payload: &'a Value,
}

/// Where the sealed value at `path` lives (§3.3): the op's scope, the projection table
/// (`KindSpec::table`, `card` for a card), the row key `chorus_core::model` keys that table by,
/// and the path itself. `path` must be a sealed path of the op's kind and must occur in its
/// payload (that is how a member state's `value` is told from a preference's).
pub fn coordinates(op: OpParts<'_>, path: &str) -> Result<OwnedCoordinates, String> {
    let classified = classify(op.kind, op.payload)?;
    coordinates_classified(op, &classified, path)
}

/// [`coordinates`] for an op that is already classified: one classification per op, never one per
/// sealed field (laneB E1 Astra A1). The path must be one this classification recorded.
pub fn coordinates_classified(
    op: OpParts<'_>,
    classified: &Classified,
    path: &str,
) -> Result<OwnedCoordinates, String> {
    if classified.rule(path).is_none() {
        return Err(format!("{}: {path} is not a sealed path of this op", op.kind));
    }
    let scope = op.scope.ok_or_else(|| format!("{}: an op needs its scope", op.kind))?;
    let payload = op.payload;
    let spec = op::spec(op.kind);
    if spec.is_none() && !SEALED_AHEAD.iter().any(|(k, _, _)| *k == op.kind) {
        return Err(format!("{} is not in the catalogue", op.kind));
    }
    let field = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_string);
    let required = |key: &str| field(key).ok_or_else(|| format!("{}: {key} is required", op.kind));

    // §3.3's special rows, then the catalogue's table keyed by the entity id (what model.rs does)
    let (table, row): (&'static str, String) = match op.kind {
        // §3.3, `front_history.rs`: a front's note lives in the folded history entry, keyed by the
        // op that wrote it. Two switches on one named front share the front id but are different
        // entries, and an amendment belongs to the entry it amends.
        "front.switch" | "front.add" | "front.remove" | "front.update" | "front.change" | "front.amend"
            if path == "note" =>
        {
            let amends = op.kind == "front.amend" || field("action").as_deref() == Some("amend");
            let row = if amends {
                required("target_op_id")?
            } else {
                op.event_id.map(str::to_string).ok_or_else(|| format!("{}: a note binds the op's own id", op.kind))?
            };
            ("front_history", row)
        }
        // §4.5: one card per (space or none, subject)
        "card.set" => (
            "card",
            format!(
                "{}|{}|{}",
                field("space_id").unwrap_or_default(),
                field("of_type").unwrap_or_default(),
                field("of_id").unwrap_or_default()
            ),
        ),
        // pref rows are `<account>|<device>|<key>` (model.rs `pref.set`)
        "pref.set" => (
            "pref",
            format!(
                "{}|{}|{}",
                op.account_id
                    .filter(|account| !account.is_empty())
                    .ok_or_else(|| format!("{}: preference coordinates need an account", op.kind))?,
                field("device").unwrap_or_default(),
                field("key").unwrap_or_default()
            ),
        ),
        // field values are `<member>|<field>` (model.rs `field.set_value`)
        "field.set_value" => ("field_value", format!("{}|{}", required("member_id")?, required("field_id")?)),
        // a layer lives under its `layer_id` in the account's front system; validate lets the op
        // leave entity_id out, so the payload names it
        "front.layer" => (
            "front_layer",
            field("layer_id")
                .or_else(|| op.entity_id.map(str::to_string))
                .ok_or_else(|| format!("{}: needs a layer_id", op.kind))?,
        ),
        // a legacy amend's note becomes the note of the switch it amends, whose row id is the
        // target op id; `front.change` amend stays in its front's history row
        "front.amend" => (
            "switch",
            field("target_op_id")
                .or_else(|| op.entity_id.map(str::to_string))
                .ok_or_else(|| format!("{}: needs a target_op_id", op.kind))?,
        ),
        // a front's own row: `<account>` for the default front, the named front's id otherwise
        "front.change" | "front.define" => (
            "named_front",
            op.entity_id.map(str::to_string).ok_or_else(|| format!("{}: needs its entity id", op.kind))?,
        ),
        _ => {
            let table = spec.map(|s| s.table).ok_or_else(|| format!("{} has no table", op.kind))?;
            let row = op.entity_id.map(str::to_string).ok_or_else(|| format!("{} needs its entity id", op.kind))?;
            (table, row)
        }
    };
    Ok(OwnedCoordinates { scope: scope.to_string(), table, row, path: path.to_string() })
}

// ─── bound values (§3.3) ─────────────────────────────────────────────────────

/// The op that created the item an edit changes (§3.3): its account id — the row's `account_id`,
/// which is not necessarily the editing op's — and its payload, whose values the edit's envelopes
/// bind. A caller passes it whenever it plans or opens an edit, and it is required there: binding
/// the editing op's account or payload is a different associated data that no reader of the item
/// can reproduce.
#[derive(Clone, Copy, Debug)]
pub struct Created<'a> {
    pub account_id: &'a str,
    pub payload: &'a Value,
}

/// Whether this op revises an item rather than creating one: its envelopes bind the creating op's
/// values, not its own (§3.3).
fn edits_an_item(kind: &str) -> bool {
    matches!(kind, "message.edit" | "post.edit" | "attachment.set")
}

/// The payload whose values an op's envelopes bind (§3.3): for an edit, the creating op's payload
/// the caller supplied — required, because the edit's own payload is not what its envelopes bind
/// and a client that edits before loading the original would otherwise seal an unopenable revision
/// — and otherwise the op's own.
fn binding_payload<'a>(kind: &str, payload: &'a Value, created: Option<&'a Created<'a>>) -> Result<&'a Value, String> {
    match (edits_an_item(kind), created) {
        (true, Some(created)) => Ok(created.payload),
        (true, None) => Err(format!("{kind} binds the item it edits: the creating op is required")),
        (false, _) => Ok(payload),
    }
}

/// The `account` bound value of a table that binds one: §3.3 says it is the account id of the op
/// that created the item, so it can never be absent or empty. A local op carries no account until
/// ingest stamps it (`replica.rs`), so a caller that plans before that must supply the account it
/// knows; planning without one would bind `null`, which no reader of the stamped op reproduces.
fn bound_account(account_id: Option<&str>) -> Result<String, String> {
    match account_id {
        Some(account) if !account.is_empty() => judged(&Value::from(account), "account"),
        _ => Err("this op binds its account: the creating account is required and must not be empty".to_string()),
    }
}

/// A bound value as §3.3 asks for it: the plain value as JSON text in core's canonical form, and
/// `null` when it is absent.
///
/// The value is judged by [`ad::bound_text`], the one judge of what a bound value may hold (§3.4,
/// D-305, D-443): `null`, a string, an integer in ±(2⁵³ − 1) or a list of strings. Anything else,
/// -0 included, is refused rather than bound as the text this platform happens to write for it
/// (`-0.0`, which a JavaScript reader re-serialising the op would write as `0`) (laneB F6, Opus 2).
fn bound_text(payload: &Value, key: &str) -> Result<String, String> {
    match payload.get(key) {
        None => Ok("null".to_string()),
        Some(value) => judged(value, key),
    }
}

fn judged(value: &Value, name: &str) -> Result<String, String> {
    super::ad::bound_text(value).map_err(|e| format!("the bound value {name}: {}", e.code()))
}

/// The parent of a copied row or an ordinary sealed field in that snapshot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CopyParent {
    Quote,
    QuoteItem(usize),
    Forward(usize),
}

/// The classifier's typed segments select the snapshot and attachment array. Numeric ids in
/// unrelated arrays cannot be mistaken for decimal positions here.
fn copy_parent(segments: &[Segment]) -> Option<(CopyParent, &[Segment])> {
    use Segment::{Index, Key};

    match segments {
        [Key(quote), Key(items), Index(i), tail @ ..] if quote == "quote" && items == "items" => {
            Some((CopyParent::QuoteItem(*i), tail))
        }
        [Key(forward), Index(i), tail @ ..] if forward == "forward_snapshot" => Some((CopyParent::Forward(*i), tail)),
        [Key(quote), tail @ ..] if quote == "quote" => Some((CopyParent::Quote, tail)),
        _ => None,
    }
}

impl CopyParent {
    fn prefix_and_row(self, payload: &Value) -> (String, &Value) {
        match self {
            Self::Quote => ("quote".into(), &payload["quote"]),
            Self::QuoteItem(i) => (format!("quote.items.{i}"), &payload["quote"]["items"][i]),
            Self::Forward(i) => (format!("forward_snapshot.{i}"), &payload["forward_snapshot"][i]),
        }
    }
}

/// Canonical encodings are kept by reference until the op's AD budget accepts a field.
type BoundValues = Rc<[(String, String)]>;
type BoundResult = Result<BoundValues, String>;

#[derive(Default)]
pub(super) struct ExtraBounds {
    parent: Option<BoundValues>,
    row: Option<BoundValues>,
}

impl ExtraBounds {
    pub(super) fn groups(&self) -> [&[(String, String)]; 2] {
        [self.parent.as_deref().unwrap_or_default(), self.row.as_deref().unwrap_or_default()]
    }
}

/// Cache both successes and failures. The same snapshot authors can be bound by many attachment
/// rows, and must be serialized once even if a later value in that snapshot is invalid.
#[derive(Default)]
pub(super) struct CopyBindings {
    parents: BTreeMap<CopyParent, BoundResult>,
    rows: BTreeMap<(CopyParent, usize), BoundResult>,
}

fn prefixed_bounds(row: &Value, prefix: &str, keys: &[&str]) -> BoundResult {
    keys.iter().map(|key| Ok((format!("{prefix}.{key}"), bound_text(row, key)?))).collect::<Result<_, _>>()
}

impl CopyBindings {
    fn for_path(&mut self, source: &Value, segments: &[Segment]) -> Result<ExtraBounds, String> {
        use Segment::{Index, Key};

        let Some((parent, tail)) = copy_parent(segments) else { return Ok(ExtraBounds::default()) };
        let row_index = match tail {
            [Key(attachments), Index(j), Key(_)] if attachments == "attachments" => Some(*j),
            [Key(field)] if parent != CopyParent::Quote || matches!(field.as_str(), "text" | "entities") => None,
            _ => return Ok(ExtraBounds::default()),
        };
        let (prefix, snapshot) = parent.prefix_and_row(source);
        let shared = self
            .parents
            .entry(parent)
            .or_insert_with(|| {
                #[cfg(test)]
                tests_counter::note_copy_parent();
                let keys: &[&str] = match parent {
                    CopyParent::Quote => &["message_id"],
                    _ => &["message_id", "authors", "occurred_at"],
                };
                prefixed_bounds(snapshot, &prefix, keys)
            })
            .clone()?;
        let row = match row_index {
            Some(j) => Some(
                self.rows
                    .entry((parent, j))
                    .or_insert_with(|| {
                        prefixed_bounds(
                            &snapshot["attachments"][j],
                            &format!("{prefix}.attachments.{j}"),
                            &["id", "account_id", "blob_hash", "thumb_blob_hash", "size"],
                        )
                    })
                    .clone()?,
            ),
            None => None,
        };
        Ok(ExtraBounds { parent: Some(shared), row })
    }
}

/// The table whose values a sealed path of `kind` binds (§3.3).
fn bound_table(kind: &str) -> Result<&'static str, String> {
    match kind {
        "card.set" => Ok("card"),
        other => op::spec(other).map(|s| s.table).ok_or_else(|| format!("{other} is not in the catalogue")),
    }
}

/// The table whose values a sealed path of `kind` binds (§3.3), and the values every sealed path of
/// the op shares.
pub type SharedBounds = (&'static str, Vec<(String, String)>);

/// The plain values every sealed path of this op shares, in §3.3's order, and the table they come
/// from: a message's account, `channel_id`, `authors` and `attachments` are the same for every
/// field, so a reader computes and serialises them once per op rather than once per field (laneB E1
/// Astra A1, A2).
pub fn bound_common(
    kind: &str,
    account_id: Option<&str>,
    payload: &Value,
    created: Option<Created<'_>>,
) -> Result<SharedBounds, String> {
    let source = binding_payload(kind, payload, created.as_ref())?;
    let table = bound_table(kind)?;
    let mut common = Vec::new();
    if matches!(table, "message" | "post" | "attachment") {
        // The item binds its creator's account, including when another account edits it.
        let creator = match (edits_an_item(kind), created) {
            (true, Some(created)) => Some(created.account_id),
            _ => account_id,
        };
        common.push(("account".into(), bound_account(creator)?));
    }
    match table {
        "message" => {
            for key in ["channel_id", "authors", "attachments"] {
                common.push((key.into(), bound_text(source, key)?));
            }
        }
        "post" => {
            for key in ["authors", "attachments"] {
                common.push((key.into(), bound_text(source, key)?));
            }
        }
        "attachment" => {
            for key in ["blob_hash", "thumb_blob_hash", "size"] {
                common.push((key.into(), bound_text(source, key)?));
            }
        }
        _ => {}
    }
    Ok((table, common))
}

/// The plain values `path` adds to [`bound_common`]'s, in §3.3's order.
pub(super) fn bound_extra(
    kind: &str,
    payload: &Value,
    path: &str,
    segments: &[Segment],
    created: Option<Created<'_>>,
    copies: &mut CopyBindings,
) -> Result<ExtraBounds, String> {
    let source = binding_payload(kind, payload, created.as_ref())?;
    let table = bound_table(kind)?;
    if table == "message" {
        return copies.for_path(source, segments);
    }
    // An avatar or banner key binds only the blob in the same op.
    let key = match (table, path) {
        ("member" | "member_group" | "channel", "avatar_key") | ("card", _) => "avatar_blob",
        ("member", "banner_key") => "banner_blob",
        _ => return Ok(ExtraBounds::default()),
    };
    let bound = [(key.into(), bound_text(source, key)?)];
    Ok(ExtraBounds { parent: Some(Rc::from(bound)), row: None })
}

/// The plain values a sealed value binds, in §3.3's order, as `(name, canonical JSON text)` pairs
/// for [`ad::ad`]. `created` is the op that created the item for an edit: during E1 only
/// `message.edit`, `post.edit` and `attachment.set` bind anything, and §3.3 says an edit's
/// envelopes bind the item's values — including its `account`, which is the creating op's, even
/// when another account makes the edit. Pass `None` when the op binds its own payload.
pub fn bound_values_opt(
    kind: &str,
    account_id: Option<&str>,
    payload: &Value,
    path: &str,
    created: Option<Created<'_>>,
) -> Result<Vec<(String, String)>, String> {
    let (table, mut bound) = bound_common(kind, account_id, payload, created)?;
    let classified;
    let segments = if table == "message" && (path.starts_with("quote.") || path.starts_with("forward_snapshot.")) {
        classified = classify(kind, payload)?;
        classified.segments(path).ok_or_else(|| format!("{kind}: {path} is not in the payload"))?
    } else {
        &[]
    };
    let extra = bound_extra(kind, payload, path, segments, created, &mut CopyBindings::default())?;
    bound.extend(extra.groups().into_iter().flatten().cloned());
    Ok(bound)
}

/// [`bound_values_opt`] for an op that binds its own payload.
pub fn bound_values(
    kind: &str,
    account_id: Option<&str>,
    payload: &Value,
    path: &str,
) -> Result<Vec<(String, String)>, String> {
    bound_values_opt(kind, account_id, payload, path, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::{Map as BTreeMap, Set as BTreeSet};
    use crate::op::CATALOGUE;
    use serde_json::json;

    /// A realistic payload of every kind in the catalogue, as the clients write them (the web
    /// `sync.create` sites, Android `data/`, DATA_MODEL §3). Every path the tables say can occur
    /// is in one of these, so the completeness test proves both directions: nothing that occurs is
    /// unclassified, and nothing classified is a path no op can carry.
    fn samples() -> Vec<(&'static str, Value)> {
        vec![
            (
                "account.set",
                json!({"display_name":"Vayne","handle":"vayne","avatar_blob":"ab","settings":{"follow_ceiling":{"mode":"friends"}}}),
            ),
            (
                "system.set",
                json!({"name":"The Lanterns","tag":"TL","description":"A body of three.",
                "description_entities":[{"type":"bold","offset":0,"length":3}],"color":"#7A5C3E",
                "timezone":"Europe/London","terminology":{"fronting":"Fronting"}}),
            ),
            // v2: the structural offset schedule bound to that zone (D-200, R2b)
            (
                "system.set",
                json!({"time_rules":{"version":1,"tz":"Europe/London","tz_clock":"000000000001-0000-00000001",
                "transitions":[[0,0],[1711846800000_i64,60]],"covered_until":1743296400000_i64}}),
            ),
            (
                "member.create",
                json!({"name":"Kai","display_name":"Kai","pronouns":"they/them","description":"Quiet mornings.",
                "description_entities":[{"type":"italic","offset":0,"length":5}],"color":"#C0694E",
                "avatar_blob":"av","avatar_key":"env","banner_blob":"bn","banner_key":"env2","birthday":"1994-04-02",
                "sigils":["🌊","K"],"proxy_tags":[{"prefix":"K:","suffix":""}],"pinned_post_id":"pst_1",
                "sort_key":"a0001","is_locked":false,"visibility":{"mode":"private"},
                "field_visibility":{"name":{"mode":"private"},"banner":{"mode":"friends"}},
                "notify_policy":{"announce":false},"short_id":"kai","pk_id":"pk_kai","is_self":true,
                "handles":[{"handle":"kai","device":"dev_1"}]}),
            ),
            (
                "member.set",
                json!({"name":"Kai","display_name":"Kai","pronouns":"they/them","description":"Quiet mornings.",
                "description_entities":[],"color":"#C0694E","avatar_blob":"av","avatar_key":"env",
                "banner_blob":"bn","banner_key":"env2","birthday":"1994-04-02","sigils":["🌊"],
                "proxy_tags":[],"pinned_post_id":null,"sort_key":"a0002","is_locked":true,
                "visibility":{"mode":"friends"},"field_visibility":{"name":{"mode":"private"}},
                "notify_policy":{},"short_id":"kai","pk_id":"pk_kai","handles":[{"handle":"kai","device":"dev_1"}]}),
            ),
            ("member.archive", json!({})),
            ("member.unarchive", json!({})),
            ("member.delete", json!({})),
            ("member.restore", json!({})),
            (
                "group.create",
                json!({"kind":"group","parent_id":"grp_0","name":"The Fronters","description":"Everyone who fronts.",
                "description_entities":[],"color":"#3C6E71","icon":"users","avatar_blob":"av3","avatar_key":"env3",
                "can_front":true,"sort_key":"b0001","visibility":{"mode":"friends"}}),
            ),
            (
                "group.set",
                json!({"kind":"group","parent_id":null,"name":"The Fronters","description":"Everyone who fronts.",
                "description_entities":[],"color":"#3C6E71","icon":"users","avatar_blob":"av3","avatar_key":"env3",
                "can_front":true,"sort_key":"b0002","visibility":{"mode":"friends"}}),
            ),
            ("group.delete", json!({})),
            ("group.restore", json!({})),
            ("group.add_member", json!({"member_id":"mem_kai"})),
            ("group.remove_member", json!({"member_id":"mem_kai"})),
            (
                "state.create",
                json!({"name":"Blurry","description":"A soft state.","color":"#8877AA","icon":"cloud","sort_key":"c0001"}),
            ),
            (
                "state.set",
                json!({"name":"Blurry","description":"A softer state.","color":"#8877AA","icon":"cloud","sort_key":"c0002"}),
            ),
            ("state.delete", json!({})),
            ("state.restore", json!({})),
            (
                "field.define",
                json!({"name":"Role","type":"multi_select","options":{"choices":["host","caretaker"]},
                "default_visibility":{"mode":"friends"},"sort_key":"d0001"}),
            ),
            (
                "field.set_def",
                json!({"name":"Role","options":{"choices":["host","caretaker","driver"]},
                "default_visibility":{"mode":"friends"},"sort_key":"d0002"}),
            ),
            ("field.delete_def", json!({})),
            ("field.set_value", json!({"member_id":"mem_kai","field_id":"fld_role","value":["host"]})),
            (
                "front.switch",
                json!({"entries":[{"subject_type":"member","subject_id":"mem_kai","level":"front","is_primary":true}],
                "based_on":"op_0","note":"Tired but here.","notify":"silent"}),
            ),
            (
                "front.add",
                json!({"entry":{"subject_type":"member","subject_id":"mem_kai","level":"cocon","is_primary":false},
                "position":1,"based_on":"op_1","notify":"default","note":"Joining quietly."}),
            ),
            (
                "front.remove",
                json!({"subject_type":"member","subject_id":"mem_kai","based_on":"op_2","notify":"now",
                "note":"Stepping back."}),
            ),
            (
                "front.update",
                json!({"subject_type":"member","subject_id":"mem_kai","level":"front","is_primary":true,
                "position":0,"based_on":"op_3","note":"Fronting now."}),
            ),
            ("front.retract", json!({"target_op_id":"op_4"})),
            ("front.unretract", json!({"target_op_id":"op_4"})),
            (
                "front.amend",
                json!({"target_op_id":"op_5","occurred_at":1790000000000i64,
                "entries":[{"subject_type":"member","subject_id":"mem_june","level":"present","is_primary":false}],
                "note":"Corrected."}),
            ),
            ("front.review_resolve", json!({"review_id":"rev_1","resolution":"keep_both"})),
            ("front.review_resolve", json!({"review_id":"held:op_11#lineage","resolution":"replaced","by":["op_12"]})),
            (
                "front.review_resolve",
                json!({"review_id":"held:op_13","resolution":"discard","companion_action":"release"}),
            ),
            (
                "front.define",
                json!({"name":"Body","follow_source":"frt_1","authorship_layers":["quiet"],
                "notification_layers":[],"purpose_layers":{"mentions":["quiet"],"reading":[]},"deleted":false}),
            ),
            ("front.layer", json!({"layer_id":"quiet","name":"Quiet","level":-10,"deleted":false})),
            (
                "front.change",
                json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"mem_kai",
                "layer_id":"quiet","is_primary":true}],"based_on":"op_6","note":"Back.","notify":"silent",
                "effective_at":1790000000000i64,"history_only":true}),
            ),
            (
                "front.change",
                json!({"action":"add","entry":{"subject_type":"member","subject_id":"mem_june",
                "layer_id":"front","is_primary":false},"position":0,"based_on":"op_7","notify":"default"}),
            ),
            (
                "front.change",
                json!({"action":"update","subject_type":"member","subject_id":"mem_kai","layer_id":"front",
                "is_primary":true,"position":0,"based_on":"op_8"}),
            ),
            ("front.change", json!({"action":"retract","target_op_id":"op_9"})),
            ("front.change", json!({"action":"resume"})),
            (
                "front.change",
                json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"mem_kai",
                "layer_id":"front","is_primary":true}],"effective_at":1790000000000i64,"history_only":true,
                "replaces":["held:op_11#lineage"]}),
            ),
            (
                "front.change",
                json!({"action":"amend","target_op_id":"op_10","occurred_at":1790000000000i64,"entries":[],"note":"Fix"}),
            ),
            (
                "space.create",
                json!({"kind":"internal","name":"The Lanterns","icon":"home","color":"#7A5C3E",
                "description":"Our home.","settings":{"slow_mode_s":0},
                "roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view"]}]}),
            ),
            (
                "space.set",
                json!({"name":"The Lanterns","icon":"home","color":"#7A5C3E","description":"Our home.",
                "settings":{"slow_mode_s":30},
                "roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view"]}]}),
            ),
            ("space.delete", json!({})),
            ("space.restore", json!({})),
            ("space.join", json!({"account_id":"acc_june"})),
            ("space.leave", json!({"account_id":"acc_june"})),
            ("space.set_role", json!({"account_id":"acc_june","role":"admin"})),
            (
                "space.set_roles",
                json!({"roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view","send"]}]}),
            ),
            (
                "space.set_permission",
                json!({"target_type":"role","target_id":"everyone","allow":["view"],"deny":["manage"]}),
            ),
            ("space.set_sharing", json!({"member_names":true,"fronts":false,"fronts_delay_min":60})),
            (
                "channel.create",
                json!({"space_id":"spc_lanterns","kind":"text","category":"Rooms","name":"general",
                "topic":"Anything at all","avatar_blob":"av4","avatar_key":"env4","icon":"hash",
                "color":"#7A5C3E","parent_message_id":"msg_0","member_ids":["mem_kai"],
                "settings":{"slow_mode_s":30},"sort_key":"e0001","special":"notes"}),
            ),
            (
                "channel.set",
                json!({"member_ids":["mem_kai","mem_june"],"settings":{"slow_mode_s":60},"color":"#7A5C3E",
                "avatar_blob":"av5","name":"general","topic":"Anything at all","icon":"hash",
                "category":"Rooms","sort_key":"e0002","avatar_key":"env5"}),
            ),
            ("channel.archive", json!({})),
            ("channel.unarchive", json!({})),
            ("channel.delete", json!({})),
            ("channel.restore", json!({})),
            ("channel.set_permission", json!({"target_type":"role","target_id":"mod","allow":["attach"],"deny":[]})),
            (
                "message.send",
                json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Morning, all.",
                "entities":[{"type":"bold","offset":0,"length":7}],
                "segments":[{"offset":0,"length":12,"authors":["mem_kai"]}],"cw":"food","tags":["notes"],
                "visibility":{"mode":"private"},"attachments":["att_1"],"sent_offline":false,"kind":"text",
                "mentions":[{"type":"member","id":"mem_june"}],"reply_to":"msg_0"}),
            ),
            (
                "message.send",
                json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Soup or rice?","entities":[],
                "poll":{"question":"Dinner?","options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],
                "multiple":false,"closes_at":1790003600000i64}}),
            ),
            (
                "message.send",
                json!({"channel_id":"chg_handover","authors":["mem_kai"],"text":"Handing over.","entities":[],
                "handover":{"deliver":"next_switch","checklist":[{"id":"keys","text":"Lock the door"},
                {"id":"meds","text":"Evening meds"}]}}),
            ),
            (
                "message.send",
                json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"hi","entities":[],
                "quote":{"message_id":"msg_2","offset":0,"length":7,"text":"Morning","entities":[]}}),
            ),
            // §2.2's nullable containers: an explicit null is absence, not an unclassifiable value
            (
                "message.send",
                json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Plain hello.","entities":[],
                "poll":null,"handover":null,"quote":null}),
            ),
            (
                "message.send",
                json!({"channel_id":"chg_handover","authors":["mem_kai"],"text":"No list this time.",
                "entities":[],"handover":{"deliver":"now","checklist":null}}),
            ),
            (
                "message.send",
                json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Look","entities":[],
                "quote":{"attachments":[{"id":"top","blob_hash":"h","thumb_blob_hash":"t","size":10,"account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","is_spoiler":false,"filename":"top.jpg","mime":"image/jpeg","alt_text":"top"}],"items":[{"message_id":"msg_3","channel_name":"art","authors":["mem_june"],
                "text":"a drawing","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":9,
                "attachments":[{"id":"att_2","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h5","thumb_blob_hash":"h6","filename":"drawing.png",
                "mime":"image/png","size":1024,"alt_text":"A sketch","is_spoiler":false}]}]}}),
            ),
            (
                "message.forward",
                json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Saving this.","entities":[],
                "segments":[{"offset":0,"length":12,"authors":["mem_kai"]}],"cw":null,"tags":[],
                "reply_to":null,"visibility":null,"attachments":["att_3"],"sent_offline":false,"kind":"text",
                "mentions":[],"forward_of_id":"msg_4",
                "forward_snapshot":[{"message_id":"msg_4","channel_name":"general","authors":["mem_june"],
                "text":"a thought","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":8,
                "attachments":[{"id":"att_4","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h7","thumb_blob_hash":"h8","filename":"note.txt",
                "mime":"text/plain","size":12,"alt_text":"","is_spoiler":true}]}]}),
            ),
            (
                "message.forward",
                json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Vote!","entities":[],
                "poll":{"question":"Dinner?","options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],
                "multiple":true,"closes_at":1790003600000i64},
                "quote":{"message_id":"msg_5","offset":0,"length":1,"text":"x","entities":[]},
                "forward_of_id":"msg_5","forward_snapshot":[]}),
            ),
            (
                "message.forward",
                json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Look","entities":[],
                "poll":null,"quote":null,"forward_of_id":"msg_11","forward_snapshot":[]}),
            ),
            (
                "message.forward",
                json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Look","entities":[],
                "quote":{"attachments":[{"id":"top","blob_hash":"h","thumb_blob_hash":"t","size":10,"account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","is_spoiler":false,"filename":"top.jpg","mime":"image/jpeg","alt_text":"top"}],"items":[{"message_id":"msg_6","channel_name":"art","authors":["mem_june"],
                "text":"a sketch","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":8,
                "attachments":[{"id":"att_6","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h13","thumb_blob_hash":"h14","filename":"sketch.png",
                "mime":"image/png","size":64,"alt_text":"","is_spoiler":false}]}]},
                "forward_of_id":"msg_6","forward_snapshot":[]}),
            ),
            (
                "message.edit",
                json!({"message_id":"msg_1","kind":"text","sent_offline":false,"text":"Morning, all!","entities":[],
                "segments":[{"offset":0,"length":13,"authors":["mem_kai"]}],"cw":null,"mentions":[]}),
            ),
            ("message.delete", json!({"message_id":"msg_1"})),
            ("message.restore", json!({"message_id":"msg_1"})),
            ("message.pin", json!({"message_id":"msg_1"})),
            ("message.unpin", json!({"message_id":"msg_1"})),
            ("handover.ack", json!({"message_id":"msg_9","member_id":"mem_kai"})),
            ("checklist.set", json!({"message_id":"msg_9","item_id":"keys","done":true,"member_id":"mem_kai"})),
            ("reaction.add", json!({"target_type":"message","target_id":"msg_1","emoji":"🫂","member_id":"mem_kai"})),
            (
                "reaction.remove",
                json!({"target_type":"message","target_id":"msg_1","emoji":"🫂","member_id":"mem_kai"}),
            ),
            (
                "read.mark",
                json!({"channel_id":"chg_general","message_id":"msg_1","message_at":1790000000000i64,
                "reader_member_id":"mem_kai"}),
            ),
            (
                "read.set",
                json!({"channel_id":"chg_general","message_id":"msg_1","message_at":1790000000000i64,
                "reader_member_id":"mem_kai"}),
            ),
            (
                "attachment.create",
                json!({"blob_hash":"h9","thumb_blob_hash":"h10","filename":"photo.jpg","mime":"image/jpeg",
                "size":20480,"width":1024,"height":768,"duration_ms":3200,"alt_text":"A lamp",
                "waveform":"AAAA","is_spoiler":false,"file_key":"env6"}),
            ),
            ("attachment.set", json!({"alt_text":"A brighter lamp","is_spoiler":true})),
            (
                "post.create",
                json!({"kind":"entry","authors":["mem_kai"],"title":"A morning","text":"Sun through the blinds.",
                "entities":[],"mood":"calm","tags":["journal"],"cw":null,"visibility":{"mode":"private"},
                "reply_to":"pst_0","quote":{"post_id":"pst_2"},"repost_of":"pst_3","attachments":["att_5"],
                "sent_offline":false,
                "poll":{"question":"Tea?","options":[{"id":"a","text":"Yes"},{"id":"b","text":"No"}],
                "multiple":false,"closes_at":1790003600000i64},"alerts":"delayed",
                "mentions":[{"type":"member","id":"mem_june"}],
                "keys":{"kid_item":[["kid_audience","wrap"]]},
                "author_cards":[{"of_type":"member","of_id":"mem_kai","card":"env7"}]}),
            ),
            (
                "post.edit",
                json!({"post_id":"pst_1","title":"A morning","text":"Sun through the blinds, again.",
                "entities":[],"mood":null,"tags":[],"cw":null,"mentions":[],"visibility":{"mode":"friends"},
                "sent_offline":false,
                "keys":{"kid_item":[["kid_audience","wrap2"]]}}),
            ),
            (
                "post.create",
                json!({"kind":"note","authors":["mem_kai"],"text":"Later.","entities":[],
                "visibility":{"mode":"private"},"poll":null}),
            ),
            ("post.delete", json!({})),
            ("post.restore", json!({})),
            (
                "post.set_visibility",
                json!({"visibility":{"mode":"friends"},"keys":{"kid_item":[["kid_friends","wrap3"]]}}),
            ),
            ("post.react", json!({"target_type":"post","target_id":"pst_1","emoji":"💜","member_id":"mem_kai"})),
            ("post.unreact", json!({"target_type":"post","target_id":"pst_1","emoji":"💜","member_id":"mem_kai"})),
            (
                "post.attachment",
                json!({"blob_hash":"h11","thumb_blob_hash":"h12","filename":"page.png","mime":"image/png",
                "size":4096,"width":800,"height":600,"duration_ms":null,"alt_text":"A page",
                "waveform":null,"is_spoiler":false,"file_key":"env8"}),
            ),
            (
                "draft.set",
                json!({"context":"chg_general","authors":["mem_kai"],"text":"half a thought",
                "entities":[{"type":"italic","offset":0,"length":4}]}),
            ),
            ("draft.delete", json!({})),
            ("highlight.add", json!({"profile_member_id":"mem_kai","post_id":"pst_1"})),
            ("highlight.remove", json!({"profile_member_id":"mem_kai","post_id":"pst_1"})),
            ("highlight.reorder", json!({"profile_member_id":"mem_kai","post_id":"pst_1","sort_key":"f0001"})),
            ("poll.vote", json!({"member_id":"mem_kai","choices":["a"]})),
            ("message.poll_tally", json!({"channel_id":"chg_general","counts":{"a":1,"b":0},"voters":1})),
            ("post.poll_tally", json!({"counts":{"a":0,"b":2},"voters":1})),
            ("message.poll_close", json!({"channel_id":"chg_general"})),
            ("post.poll_close", json!({})),
            ("poll.nudge", json!({"member_ids":["mem_june"],"by_member_id":"mem_kai"})),
            (
                "reltype.set",
                json!({"name":"partner","inverse_name":"partner","is_symmetric":true,"color":"#AA4488",
                "icon":"heart"}),
            ),
            (
                "reltype.set",
                json!({
                    "arity":"group","directional":false,"reciprocal":false,"transitive":false,
                    "exclusive":false,"priority":25,"ends":{"peer":["member"]},"template":"dual",
                    "see":"both","act":"both","side":"both","shown":"off","listed":"off","posts":"off",
                    "see_messages":"off","inseparable":false,"one_shown":{"scopes":["lists"]},"present":{"reading":"both"}
                }),
            ),
            ("reltype.delete", json!({})),
            (
                "relationship.set",
                json!({"from_member_id":"mem_kai","to_kind":"member","to_id":"mem_june","to_label":null,
                "type_id":"rel_partner","note":"Since spring.","visibility":{"mode":"friends"}}),
            ),
            (
                "relationship.set",
                json!({
                    "form":"v2","type_id":"dual","since_at":1,"until_at":2,"certain":true,"priority":25,
                    "ends":[{"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}],
                    "condition":null,"supersedes":"old","migration_source":"pref",
                    "see":"both","act":"both","side":"both","shown":"off","listed":"off","posts":"off",
                    "see_messages":"off","inseparable":false,"one_shown":{"scopes":["lists"]},"present":{"reading":"both"}
                }),
            ),
            ("relationship.delete", json!({})),
            (
                "remap.create",
                json!({"effective_at":100,"until_at":200,"scope":"local","root":"mem_kai",
                "entries":[{"id":"ent_1","from":["mem_june"],"to":["mem_wren"],"mode":"replaced",
                "past":"heirs","counts":"merged","handles":"keep"}],"maintainer":"mem_kai",
                "visibility":{"mode":"private"},"note":"env9","companion_ids":["op_1"]}),
            ),
            ("remap.reverse", json!({"reversed":true})),
            (
                "list.set",
                json!({"name":"Close friends","description":"People we trust.","visibility":{"mode":"private"}}),
            ),
            ("list.delete", json!({})),
            ("list.add", json!({"member_id":"mem_june"})),
            ("list.remove", json!({"member_id":"mem_june"})),
            (
                "feed.set",
                json!({"name":"Vents","description":"Tagged vents.","query":"tag:vent or mood:tired",
                "query_ast":{"op":"or","args":[
                    {"op":"tag","value":"vent"},
                    {"op":"not","arg":{"op":"mood","value":"tired"}},
                    {"op":"and","args":[
                        {"op":"from","from":{"type":"name","name":"kai"}},
                        {"op":"from","from":{"type":"list","name":"close friends"}},
                        {"op":"kind","value":"entry"},
                        {"op":"has","value":"image"},
                        {"op":"in","value":"therapy notes"},
                        {"op":"since","at":{"type":"ago","ms":2592000000i64}}]}]},
                "visibility":{"mode":"private"}}),
            ),
            (
                "feed.set",
                json!({"name":"Last month","description":null,"query":"until:2026-11-01",
                "query_ast":{"op":"until","at":{"type":"date","date":"2026-11-01"}},
                "visibility":{"mode":"friends"}}),
            ),
            ("feed.delete", json!({})),
            (
                "bucket.set",
                json!({"name":"Close friends","icon":"star","color":"#446688","sort_key":"g0001",
                "ceiling":{"mode":"friends"}}),
            ),
            ("bucket.delete", json!({})),
            ("bucket.assign", json!({"follower_account_id":"acc_june"})),
            ("bucket.unassign", json!({"follower_account_id":"acc_june"})),
            ("follow.request", json!({"follower_account_id":"acc_june","target_account_id":"acc_vayne"})),
            ("follow.accept", json!({})),
            ("follow.set_ceiling", json!({"ceiling":{"mode":"friends"}})),
            (
                "follow.set_prefs",
                json!({"prefs":{"enabled":true,"subjects":"all","levels":["front"],"switch_outs":false,
                "delivery":"each","digest_time":"20:00","quiet_behaviour":"hold","layers":[]}}),
            ),
            ("follow.end", json!({"by_account_id":"acc_june"})),
            ("stage.save", json!({"name":"Morning pages","definition":{"post_id":"pst_1","sections":[]}})),
            ("stage.delete", json!({})),
            ("pref.set", json!({"device":"dev_1","key":"bookmark:pst_1","value":true})),
            // clearing a member's state (member_state.rs: a null value clears it)
            ("pref.set", json!({"device":"","key":"member_status:mem_kai","value":null})),
            // §2.2: the keys the server reads keep their value plain
            ("pref.set", json!({"device":"","key":"notify_chat","value":"mentions"})),
            ("pref.set", json!({"device":"","key":"notify_channel:chg_general","value":"all"})),
            ("pref.set", json!({"device":"","key":"notify_member:mem_kai","value":{"mentions":"always"}})),
            ("pref.set", json!({"device":"","key":"share_typing","value":false})),
            ("pref.set", json!({"device":"","key":"share_reads","value":false})),
            ("pref.set", json!({"device":"","key":"follow_ceiling","value":{"mode":"friends"}})),
            ("pref.set", json!({"device":"","key":"member_subsystem:mem_kai","value":"grp_fronters"})),
            ("pref.set", json!({"device":"","key":"authorship_front:frt_body","value":"front"})),
            ("pref.set", json!({"device":"","key":"members.view","value":{"pills":"first","flat":false}})),
            // every other key is content, even one that only looks like a server-read key
            ("pref.set", json!({"device":"","key":"theme","value":"latte"})),
            ("pref.set", json!({"device":"","key":"notify_chat_extra","value":"all"})),
            (
                "pref.set",
                json!({"device":"","key":"member_status:mem_kai","value":{"at":1790000000000i64,
                "clear_on_leave":false,"audience":{"mode":"friends"},"sealed":"env9"}}),
            ),
            (
                "pref.set",
                json!({"device":"","key":"member_status:mem_june","value":{"at":1790000000000i64,
                "clear_on_leave":true,"audience":{"mode":"friends"},"tags":["tired","state:blurry"],
                "note":"Low spoons.","text":"Tired · Low spoons."}}),
            ),
            (
                "card.set",
                json!({"space_id":"spc_lanterns","of_type":"member","of_id":"mem_kai","card":"env10",
                "color":"#C0694E","avatar_blob":"h15"}),
            ),
            (
                "emoji.create",
                json!({"name":"kai_wave","aliases":["wave"],"category":"Custom","blob_hash":"h13",
                "is_animated":false}),
            ),
            (
                "emoji.set",
                json!({"name":"kai_wave","aliases":["wave","hello"],"category":"Custom","blob_hash":"h13",
                "is_animated":true}),
            ),
            ("emoji.delete", json!({})),
            ("emoji.restore", json!({})),
            // §4.8: stage 1's key records, as a device writes them (E2a; values shaped, not real keys)
            (
                "key.root",
                json!({"epoch": 2, "kid": "k".repeat(22), "p": "p".repeat(22), "exchange_alg": "p256",
                "exchange_public": "X", "exchange_private": "x", "sign_alg": "p256", "sign_public": "G",
                "sign_private": "g", "reason": "signout", "at": "0000000000aa-0001-00000001", "prev": "w",
                "chain": {"by": "a", "e": 1, "s": "s"}, "self": {"by": "a", "e": 2, "s": "s"}, "mac": "m",
                "wraps": [["device:d1", "c"], ["recovery:r1", "c"]], "roster": [["device:d1", "k"], ["recovery:r1", "k"]],
                "revoked": ["device:d0"],
                "recovery": [{"rid": "r1", "kind": "code", "alg": "p256", "public": "R", "private": "r", "epoch": 2, "mac": "m"}]}),
            ),
            ("key.wrap", json!({"kid": "k", "to": "device:d1", "c": "c"})),
            (
                "key.device",
                json!({"device_id": "d1", "epoch": 2, "seal_alg": "p256", "seal_public": "S", "link": "l",
                "approval": {"c": "c", "proof": "p"}, "mac": "m"}),
            ),
            (
                "key.recovery",
                json!({"rid": "r2", "kind": "code", "alg": "p256", "public": "R", "private": "r", "epoch": 2, "mac": "m"}),
            ),
        ]
    }

    /// Every payload path of every kind is classified, and every kind has a payload to check
    /// (ENCRYPTION §2.1). A field later added to a generator or a payload fails this test until a
    /// table entry classifies it.
    ///
    /// What this proves: every path in the samples is classified, every table entry occurs in
    /// some sample, and every field this crate's lists and rules expose is in the samples (see
    /// `every_field_a_kind_accepts_is_in_its_samples`). It is not a derivation of the schema: a
    /// shape `payload_shape` accepts but `SHAPE_FIELDS` misses, or a nested variant nobody wrote
    /// a sample for, can still escape; the transcribed list and the container tests are the
    /// guard against that, and both must move with `op.rs`.
    #[test]
    fn every_payload_path_of_every_kind_is_classified() {
        let kinds: BTreeSet<&str> = CATALOGUE.iter().map(|spec| spec.kind).collect();
        let ahead: BTreeSet<&str> = SEALED_AHEAD.iter().map(|(kind, _, _)| *kind).collect();
        let mut sampled: BTreeSet<&str> = BTreeSet::new();
        for (kind, payload) in samples() {
            assert!(
                kinds.contains(kind) || ahead.contains(kind),
                "a sample of {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
            );
            sampled.insert(kind);
            classify(kind, &payload).unwrap_or_else(|e| panic!("{e}\npayload {payload}"));
        }
        let missing: Vec<&str> = kinds.difference(&sampled).copied().collect();
        assert!(missing.is_empty(), "no payload to classify for {missing:?}");
    }

    /// No table entry is dead: every sealed and every plain path occurs in some op of its kind.
    #[test]
    fn every_classified_path_can_occur() {
        let mut paths: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (kind, payload) in samples() {
            let classified = classify(kind, &payload).unwrap();
            let at = paths.entry(kind).or_default();
            at.extend(classified.sealed.into_iter().map(|(path, _)| path));
            at.extend(classified.plain);
        }
        for (kind, pattern, _) in SEALED.iter().chain(SEALED_AHEAD) {
            let occurs = paths.get(kind).is_some_and(|p| p.iter().any(|path| matches_entry(kind, pattern, path)));
            assert!(occurs, "SEALED names {kind} {pattern}, which no payload of that kind can carry");
        }
        for (kind, pattern) in PLAIN_PATHS {
            let occurs = paths.get(kind).is_some_and(|p| p.iter().any(|path| matches_entry(kind, pattern, path)));
            assert!(occurs, "PLAIN_PATHS names {kind} {pattern}, which no payload of that kind can carry");
        }
    }

    /// §2.2's kinds that the catalogue does not have yet stay a separate list, so the day one
    /// lands the completeness test says to move it into `SEALED`.
    #[test]
    fn kinds_ahead_of_the_catalogue_are_not_in_it() {
        for (kind, path, _) in SEALED_AHEAD {
            assert!(op::spec(kind).is_none(), "{kind} is in the catalogue now: move {kind} {path} into SEALED");
        }
        for (kind, _, _) in SEALED.iter().chain(SEALED_AHEAD) {
            assert!(
                op::spec(kind).is_some() || SEALED_AHEAD.iter().any(|(ahead, _, _)| ahead == kind),
                "SEALED names {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
            );
        }
        for (kind, _) in PLAIN_PATHS {
            assert!(
                op::spec(kind).is_some() || SEALED_AHEAD.iter().any(|(ahead, _, _)| ahead == kind),
                "PLAIN_PATHS names {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
            );
        }
    }

    /// §2.1's dotted-path rule is a rule about the payload's *structure*: a key the classes resolve.
    /// A key inside a leaf value is data — a stage's definition, a preference's value, an account's
    /// settings are each one opaque value — so a dot there is ordinary content, not an alias.
    #[test]
    fn a_dotted_key_inside_a_leaf_value_is_data() {
        // (kind, payload, a path that proves the leaf was classified and not looked into)
        let cases = [
            ("stage.save", json!({"name":"s","definition":{"step.1":"breathe","step.2":"hold"}}), true, "definition"),
            ("stage.save", json!({"name":"s","definition":[{"id":"a.b","t":"x"}]}), true, "definition"),
            ("pref.set", json!({"device":"","key":"ui","value":{"editor.fontSize":14}}), true, "value"),
            ("pref.set", json!({"device":"","key":"notify_chat","value":{"v1.enabled":true}}), false, "value"),
            ("account.set", json!({"display_name":"A","handle":"a","settings":{"a.b":1}}), false, "settings"),
            ("member.create", json!({"name":"m","sigils":[{"id":"x.y"}],"pk_id":"p.q"}), true, "sigils"),
        ];
        for (kind, payload, sealed, path) in cases {
            let c = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}\n{payload}"));
            let found =
                if sealed { c.sealed.iter().any(|(p, _)| p == path) } else { c.plain.iter().any(|p| p == path) };
            assert!(found, "{kind} {path}: sealed {:?} plain {:?}", c.sealed, c.plain);
        }
        // a key that *is* a path segment is still refused, at the top and inside a container
        for payload in [
            json!({"name":"s","definition":{"step.1":"x"},"na.me":"s"}),
            json!({"name":"s","definition":{"step.1":"x"},"definition.inner":"y"}),
            json!({"name":"s","definition.x":"y"}),
        ] {
            assert!(classify("stage.save", &payload).is_err(), "{payload}");
        }
    }

    /// The nested schemas §2.2 names, field by field (Hb5): a top-level prefix test would pass with
    /// a nested field missing. Every path under the containers a message carries is checked by
    /// name, sealed and plain, so adding or dropping one moves this test.
    #[test]
    fn a_container_classifies_every_nested_field() {
        // everything classified under `pre`, as two sets, must be exactly the paths named
        let check = |kind: &str, payload: &Value, pre: &str, sealed: &[&str], plain: &[&str]| {
            let c = classify(kind, payload).unwrap_or_else(|e| panic!("{e}\n{payload}"));
            let under = |p: &str| p.starts_with(pre);
            let got_sealed: BTreeSet<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).filter(|p| under(p)).collect();
            let got_plain: BTreeSet<&str> = c.plain.iter().map(String::as_str).filter(|p| under(p)).collect();
            let want_sealed: BTreeSet<&str> = sealed.iter().copied().collect();
            let want_plain: BTreeSet<&str> = plain.iter().copied().collect();
            assert_eq!(got_sealed, want_sealed, "{kind}: sealed under {pre}");
            assert_eq!(got_plain, want_plain, "{kind}: plain under {pre}");
        };
        // a poll: the question and every option's text are sealed; ids, flags and the close are not
        let poll = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"closes_at":null,
                "options":[{"id":"a","text":"Yes"},{"id":"b","text":"No"}]}});
        check(
            "message.send",
            &poll,
            "poll.",
            &["poll.question", "poll.options.a.text", "poll.options.b.text"],
            &["poll.multiple", "poll.closes_at", "poll.options.a.id", "poll.options.b.id"],
        );
        // a handover's checklist, element by element
        let handover = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "handover":{"deliver":true,"checklist":[{"id":"i1","text":"keys"},{"id":"i2","text":"lamp"}]}});
        check(
            "message.send",
            &handover,
            "handover.",
            &["handover.checklist.i1.text", "handover.checklist.i2.text"],
            &["handover.deliver", "handover.checklist.i1.id", "handover.checklist.i2.id"],
        );
        // a forward snapshot: the words of the source message and of the files it carried
        let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "forward_of_id":"m0",
            "forward_snapshot":[{"message_id":"m0","authors":["m1"],"occurred_at":1,"channel_name":"art",
                "text":"old","entities":[],
                "attachments":[{"id":"a1","blob_hash":"h","filename":"p.png","mime":"image/png","size":1,
                    "alt_text":"","is_spoiler":false}]}]});
        check(
            "message.forward",
            &snapshot,
            "forward_snapshot.",
            &[
                "forward_snapshot.0.channel_name",
                "forward_snapshot.0.text",
                "forward_snapshot.0.entities",
                "forward_snapshot.0.attachments.0.filename",
                "forward_snapshot.0.attachments.0.mime",
                "forward_snapshot.0.attachments.0.alt_text",
            ],
            &[
                "forward_snapshot.0.message_id",
                "forward_snapshot.0.authors",
                "forward_snapshot.0.occurred_at",
                "forward_snapshot.0.attachments.0.id",
                "forward_snapshot.0.attachments.0.blob_hash",
                "forward_snapshot.0.attachments.0.size",
                "forward_snapshot.0.attachments.0.is_spoiler",
            ],
        );
        // a quote: its words, and the element index that names them (§3.3)
        let quote = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote":{"message_id":"m0","offset":0,"length":1,"text":"old","entities":[],
                "items":[{"message_id":"m1","authors":["m1"],"occurred_at":1,"text":"a","entities":[]},
                         {"message_id":"m2","authors":["m1"],"occurred_at":2,"text":"b","entities":[]}]}});
        check(
            "message.send",
            &quote,
            "quote.",
            &[
                "quote.text",
                "quote.entities",
                "quote.items.0.text",
                "quote.items.0.entities",
                "quote.items.1.text",
                "quote.items.1.entities",
            ],
            &[
                "quote.message_id",
                "quote.offset",
                "quote.length",
                "quote.items.0.message_id",
                "quote.items.0.authors",
                "quote.items.0.occurred_at",
                "quote.items.1.message_id",
                "quote.items.1.authors",
                "quote.items.1.occurred_at",
            ],
        );
    }

    /// Which arrays §2.1 names by index and which by id is derived from the tables (`id_addressed`:
    /// ordinary arrays use a `…*.id` entry), so a table edit could
    /// silently switch one and change the AD paths. This pins the set the code relies on.
    #[test]
    fn the_array_addressing_set_is_pinned() {
        // Ordinary arrays with a row id use that id.
        for (kind, array) in [
            ("message.send", "poll.options"),
            ("message.send", "handover.checklist"),
            ("message.forward", "poll.options"),
            ("post.create", "poll.options"),
            ("space.set_roles", "roles"),
            ("space.create", "roles"),
            ("space.set", "roles"),
        ] {
            assert!(id_addressed(kind, array), "{kind} {array} must be named by id");
        }
        // elements named by their position (3.3's `.<i>.`)
        for (kind, array) in [
            ("message.send", "quote.items"),
            ("message.forward", "quote.items"),
            ("message.forward", "forward_snapshot"),
        ] {
            assert!(!id_addressed(kind, array), "{kind} {array} must be named by index");
        }
        // a feed's `args` is walked by `walk_query_node`, which names its elements by position and
        // never consults this; an array the tables do not know has no id entry either
        assert!(!id_addressed("feed.set", "query_ast.args"));
        assert!(!id_addressed("message.send", "bogus"));
        // and the classification agrees, down to the kind of segment: a quote item is named by its
        // position (its element carries no id at all), while an option whose id is the string "0"
        // is named by that id — the text path looks numeric in both cases, the segments do not
        let quoted = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote":{"items":[{"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"a","entities":[]}]}});
        let c = classify("message.send", &quoted).unwrap();
        assert!(matches!(
            c.segments("quote.items.0.text"),
            Some([Segment::Key(_), Segment::Key(_), Segment::Index(0), Segment::Key(_)])
        ));
        let polled = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":[{"id":"0","text":"a"}]}});
        let c = classify("message.send", &polled).unwrap();
        assert!(matches!(
            c.segments("poll.options.0.text"),
            Some([Segment::Key(_), Segment::Key(_), Segment::Id(id), Segment::Key(_)]) if id == "0"
        ));
    }

    /// Astra b3-3: a path has one wire shape. An empty root key used to vanish into the next join,
    /// and an object in an array's position classified to the same dotted text as the real array
    /// (a map keyed by an option id), so two different payloads authenticated as one field.
    #[test]
    fn structural_paths_have_one_wire_shape() {
        // the sibling references: a normal text field and a normal poll classify as before
        let normal = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":[{"id":"a","text":"Yes"}]}});
        let c = classify("message.send", &normal).unwrap();
        assert!(c.sealed.iter().any(|(p, _)| p == "text"));
        assert!(c.sealed.iter().any(|(p, _)| p == "poll.options.a.text"));
        // an empty structural key no longer disappears into the root
        assert!(classify("message.send", &json!({"": "x", "text":"hi"})).is_err());
        assert!(classify("message.send", &json!({"poll": {"": {"text":"x"}}})).is_err());
        // a map where the tables name array elements, and an array where they name keys
        let malformed = [
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "poll":{"question":"q","multiple":false,"options":{"a":{"text":"Yes"}}}}),
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "quote":{"items":{"0":{"text":"x"}}}}),
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "handover":[{"deliver":true}]}),
        ];
        for payload in malformed {
            let err = classify("message.send", &payload).unwrap_err();
            assert!(err.contains("in the tables"), "{err}");
            assert!(
                crate::seal::op::plan(parts("message.send", "space:s1", Some("m1"), "acc", &payload), None).is_err()
            );
            assert_eq!(crate::seal::op::check("message.send", &payload), vec![(String::new(), "bad_input")]);
            // `op::open` needs the cipher; the default build (`cargo test -p chorus-core --lib`) has none
            #[cfg(feature = "seal")]
            assert_eq!(
                crate::seal::op::open(
                    parts("message.send", "space:s1", Some("m1"), "acc", &payload),
                    None,
                    |_r, _, _| vec![[1; 32]],
                )
                .unwrap_err(),
                vec![(String::new(), "bad_input")]
            );
        }
        // the object form cannot borrow the array form's path: it is refused, not sealed as
        // `poll.options.a.text`
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":{"a":{"text":"Yes"}}}});
        assert!(classify("message.send", &aliased).is_err());
        // every container the tables walk has one shape (no path mixes keys and elements); a feed's
        // query_ast is a tree walked by walk_query_node, which checks its own shape
        for (kind, pattern, _) in SEALED.iter().chain(SEALED_AHEAD).filter(|(kind, _, _)| *kind != "feed.set") {
            let mut segments = pattern.split('.');
            let mut path = String::new();
            for segment in segments.by_ref() {
                if segment == "*" {
                    break;
                }
                path = if path.is_empty() { segment.to_string() } else { format!("{path}.{segment}") };
                if container(kind, &path) {
                    assert!(child_shape(kind, &path).is_some(), "{kind} {path} has no single shape");
                }
            }
        }
    }

    /// Astra b3-5: §3.3 binds a blob only for the key field that came with it. A name set in an op
    /// that omitted the avatar used to bind `avatar_blob: null`, while the projected row supplies
    /// the unchanged hash, so opening the name failed after any avatar change. A name must bind no
    /// blob, and the key field still binds the one it came with.
    #[test]
    fn projected_name_survives_avatar_change() {
        let profile = json!({"name":"Kai","display_name":"Kai","description":"bio","pronouns":"they/them","birthday":"2000-01-01"});
        for (kind, path) in [
            ("member.create", "name"),
            ("member.set", "name"),
            ("member.set", "display_name"),
            ("member.create", "pronouns"),
            ("member.set", "description"),
        ] {
            let bound = bound_values(kind, Some("acc"), &profile, path).unwrap();
            assert!(bound.is_empty(), "{kind} {path} binds {bound:?}");
        }
        // the key fields still bind the blob they came with
        let avatar = json!({"avatar_key":"k","avatar_blob":"h","name":"Kai"});
        assert_eq!(
            bound_values("member.set", Some("acc"), &avatar, "avatar_key").unwrap(),
            vec![("avatar_blob".to_string(), "\"h\"".to_string())]
        );
        let banner = json!({"banner_key":"k","banner_blob":"h"});
        assert_eq!(
            bound_values("member.set", Some("acc"), &banner, "banner_key").unwrap(),
            vec![("banner_blob".to_string(), "\"h\"".to_string())]
        );
        // a group and a channel: only the avatar key binds the blob
        for kind in ["group.set", "channel.set"] {
            assert_eq!(
                bound_values(kind, Some("acc"), &avatar, "avatar_key").unwrap(),
                vec![("avatar_blob".to_string(), "\"h\"".to_string())],
                "{kind}"
            );
            assert!(bound_values(kind, Some("acc"), &avatar, "name").unwrap().is_empty(), "{kind} name");
        }
        // the projected-row shape: the name's AD is the same whether the op carried the avatar or not
        let without = bound_values("member.set", Some("acc"), &json!({"name":"Kai"}), "name").unwrap();
        let with = bound_values("member.set", Some("acc"), &json!({"name":"Kai","avatar_blob":"h"}), "name").unwrap();
        assert_eq!(without, with);
    }

    /// Astra b3-6: a front's note lives in the folded history entry, which is keyed by the op that
    /// wrote it (`front_history.rs`: `HistoryRow.id = e.id`). Two switches on one named front share
    /// the front id, so binding the entity made their notes authenticate each other; an amendment
    /// belongs to the entry it amends.
    #[test]
    fn front_notes_bind_the_history_entry() {
        let change = |id: &'static str, note: &str| {
            let payload = json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"m1","level":1,"is_primary":true,"position":0}],"note":note});
            (id, payload)
        };
        let (id1, payload1) = change("chg_1", "first");
        let (id2, payload2) = change("chg_2", "second");
        let coords = |id: &str, payload: &Value| {
            coordinates(
                OpParts {
                    kind: "front.change",
                    scope: Some("account:acc"),
                    entity_id: Some("frt_named"),
                    account_id: Some("acc"),
                    event_id: Some(id),
                    payload,
                },
                "note",
            )
            .unwrap()
        };
        let one = coords(id1, &payload1);
        let two = coords(id2, &payload2);
        assert_eq!(one.table, "front_history");
        assert_eq!(one.row, "chg_1");
        assert_eq!(two.row, "chg_2");
        let ad = |c: &OwnedCoordinates| ad::ad::<&str, &str>(&c.borrow(), &[]).unwrap();
        assert_ne!(ad(&one), ad(&two), "two entries on one front must not share associated data");
        // an amendment binds the entry it amends, so its AD is the amended entry's
        let amend = json!({"action":"amend","target_op_id":"chg_1","note":"fixed"});
        let amended = coords("chg_3", &amend);
        assert_eq!(amended.row, "chg_1");
        assert_eq!(ad(&amended), ad(&one));
        // the legacy switch/amend pair: the writer's entity id is not the op id
        let switch_payload = json!({"entries":[{"subject_type":"member","subject_id":"m1","level":1,"is_primary":true,"position":0}],"note":"first"});
        let legacy = coordinates(
            OpParts {
                kind: "front.switch",
                scope: Some("account:acc"),
                entity_id: Some("sw_entity"),
                account_id: Some("acc"),
                event_id: Some("sw_op"),
                payload: &switch_payload,
            },
            "note",
        )
        .unwrap();
        assert_eq!(legacy.row, "sw_op");
        let legacy_amend = coordinates(
            OpParts {
                kind: "front.amend",
                scope: Some("account:acc"),
                entity_id: Some("sw_entity"),
                account_id: Some("acc"),
                event_id: Some("am_op"),
                payload: &json!({"target_op_id":"sw_op","note":"fixed"}),
            },
            "note",
        )
        .unwrap();
        assert_eq!(legacy_amend.row, "sw_op");
        assert_eq!(ad(&legacy_amend), ad(&legacy));
        // an op that does not know its own id cannot plan a note
        let no_id = coordinates(
            OpParts {
                kind: "front.change",
                scope: Some("account:acc"),
                entity_id: Some("frt_named"),
                account_id: Some("acc"),
                event_id: None,
                payload: &payload1,
            },
            "note",
        );
        assert!(no_id.is_err());
    }

    /// Astra b3-10: each plain operator's operand has the domain `feed::Expr` gives it. A `reply`
    /// flag was accepted as any string, and `kind`/`has` accepted text outside the parser's sets, so
    /// malformed operands passed plan and check in the clear.
    #[test]
    fn malformed_plain_feed_operands_are_refused() {
        let feed = |node: Value| {
            json!({"name":"n","description":null,"query":"q","visibility":{"mode":"private"},
                "query_ast":node})
        };
        let nested_flag = feed(json!({"op":"and","args":[
            {"op":"text","value":"coping"},
            {"op":"not","arg":{"op":"reply","value":"yes"}}]}));
        let bad_kind = feed(json!({"op":"kind","value":"entryy"}));
        let bad_has = feed(json!({"op":"has","value":"images"}));
        let bad_age = feed(json!({"op":"since","at":{"type":"ago","ms":"30d"}}));
        let bad_date = feed(json!({"op":"until","at":{"type":"date","date":5}}));
        for payload in [nested_flag, bad_kind, bad_has, bad_age, bad_date] {
            let err = classify("feed.set", &payload).unwrap_err();
            assert!(!err.is_empty());
            assert!(crate::seal::op::plan(parts("feed.set", "account:acc", None, "acc", &payload), None).is_err());
            assert_eq!(crate::seal::op::check("feed.set", &payload), vec![(String::new(), "bad_input")]);
        }
        // the domains' own values still plan and classify
        let good = feed(json!({"op":"and","args":[
            {"op":"text","value":"coping"},
            {"op":"kind","value":"entry"},
            {"op":"has","value":"image"},
            {"op":"reply","value":true},
            {"op":"since","at":{"type":"ago","ms":86400000}},
            {"op":"until","at":{"type":"date","date":"2026-11-01"}}]}));
        assert!(classify("feed.set", &good).is_ok());
        assert!(crate::seal::op::plan(parts("feed.set", "account:acc", Some("feed_1"), "acc", &good), None).is_ok());
    }

    #[test]
    fn a_message_quote_classifies_its_parts_apart() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"look","entities":[],
            "quote":{"items":[{"message_id":"m0","channel_name":"art","authors":["m2"],"text":"old",
            "entities":[],"occurred_at":1,"offset":0,"length":3,
            "attachments":[{"id":"a1","blob_hash":"h","filename":"page.png","mime":"image/png",
            "size":1,"alt_text":"","is_spoiler":false}]}]}});
        let c = classify("message.send", &payload).unwrap();
        for path in [
            "text",
            "quote.items.0.text",
            "quote.items.0.entities",
            "quote.items.0.channel_name",
            "quote.items.0.attachments.0.filename",
            "quote.items.0.attachments.0.mime",
        ] {
            assert!(c.sealed.iter().any(|(p, _)| p == path), "{path} is sealed");
        }
        for path in [
            "authors",
            "quote.items.0.message_id",
            "quote.items.0.authors",
            "quote.items.0.attachments.0.blob_hash",
            "quote.items.0.attachments.0.size",
        ] {
            assert!(c.plain.iter().any(|p| p == path), "{path} is plain");
        }
    }

    #[test]
    fn a_member_state_seals_only_its_words() {
        let state = json!({"device":"","key":"member_status:m1","value":{"at":1,"clear_on_leave":true,
            "audience":{"mode":"friends"},"sealed":"env"}});
        let c = classify("pref.set", &state).unwrap();
        assert_eq!(c.sealed, vec![("value.sealed".to_string(), KeyRule::Audience("audience"))]);
        assert_eq!(
            c.plain,
            vec!["device", "key", "value.at", "value.audience", "value.clear_on_leave"]
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        );
        let pref = json!({"device":"","key":"bookmark:p1","value":true});
        let c = classify("pref.set", &pref).unwrap();
        assert_eq!(c.sealed, vec![("value".to_string(), KeyRule::Private)]);
        // today's shape: the words still sit at the top of `value` (E3 moves them into `sealed`)
        let legacy = json!({"device":"","key":"member_status:m1","value":{"at":1,
            "audience":{"mode":"private"},"tags":["tired"],"note":"Low spoons.","text":"Tired"}});
        let c = classify("pref.set", &legacy).unwrap();
        let sealed: Vec<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(sealed, vec!["value.note", "value.tags", "value.text"]);
    }

    #[test]
    fn a_member_part_is_sealed_for_the_narrower_of_its_two_gates() {
        let audience = |visibility: Value, parts: Value, part: &str| {
            member_part_audience(&json!({"visibility": visibility, "field_visibility": parts}), part)
        };
        let m = |mode: &str| json!({"mode": mode});
        // missing, null and absent maps follow the profile; the complete name is private (D-126)
        assert_eq!(audience(m("followers"), json!({}), "pronouns"), m("followers"));
        assert_eq!(audience(m("followers"), json!({"pronouns": null}), "pronouns"), m("followers"));
        assert_eq!(audience(m("followers"), Value::Null, "pronouns"), m("followers"));
        assert_eq!(audience(m("server"), json!({}), "name"), m("private"));
        assert_eq!(audience(m("friends"), json!({"name": m("server")}), "name"), m("friends"));
        // an override inside the profile wins; a wider one is held to the profile
        assert_eq!(audience(m("followers"), json!({"pronouns": m("friends")}), "pronouns"), m("friends"));
        assert_eq!(audience(m("friends"), json!({"pronouns": m("server")}), "pronouns"), m("friends"));
        assert_eq!(audience(m("private"), json!({"pronouns": m("server")}), "pronouns"), m("private"));
        let buckets = |ids: &[&str]| json!({"mode": "buckets", "bucket_ids": ids});
        assert_eq!(audience(m("followers"), json!({"birthday": buckets(&["b1"])}), "birthday"), buckets(&["b1"]));
        assert_eq!(
            audience(buckets(&["b1", "b2"]), json!({"birthday": buckets(&["b1"])}), "birthday"),
            buckets(&["b1"])
        );
        // followers and following meet in friends; anything else unordered is private
        assert_eq!(audience(m("following"), json!({"pronouns": m("followers")}), "pronouns"), m("friends"));
        assert_eq!(audience(m("following"), json!({"pronouns": buckets(&["b1"])}), "pronouns"), m("private"));
        assert_eq!(audience(buckets(&["b1"]), json!({"pronouns": buckets(&["b2"])}), "pronouns"), m("private"));
        // malformed state fails closed
        assert_eq!(audience(m("everyone"), json!({}), "pronouns"), m("private"));
        assert_eq!(audience(m("server"), json!([1]), "pronouns"), m("private"));
        assert_eq!(audience(m("server"), json!({"pronouns": {"mode": 3}}), "pronouns"), m("private"));
        assert_eq!(audience(m("server"), json!({"pronouns": {"mode": "buckets"}}), "pronouns"), m("private"));
    }

    #[test]
    fn a_feed_seals_word_operands_at_any_depth() {
        let payload = json!({"name":"x","description":null,"query":"tag:vent","visibility":{"mode":"private"},
            "query_ast":{"op":"and","args":[{"op":"tag","value":"vent"},
                {"op":"kind","value":"entry"},{"op":"from","from":{"type":"name","name":"kai"}},
                {"op":"in","value":"therapy notes"}]}});
        let c = classify("feed.set", &payload).unwrap();
        let sealed: Vec<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            sealed,
            vec![
                "description",
                "name",
                "query",
                "query_ast.args.0.value",
                "query_ast.args.2.from.name",
                "query_ast.args.3.value"
            ]
        );
        let plain: Vec<&str> = c.plain.iter().map(String::as_str).collect();
        assert!(plain.contains(&"query_ast.args.1.value"), "a kind node's value is plain: {plain:?}");
        assert!(plain.contains(&"query_ast.args.2.from.type"));
        // the node is `feed::Expr`, not any object that names an op
        for bad in [
            json!({"query_ast":{"op":"where","value":"x"}}),
            json!({"query_ast":{"op":"kind","value":{"op":"text","value":"secret"}}}),
            json!({"query_ast":{"op":"and","value":"x"}}),
            json!({"query_ast":{"op":"text"}}),
            json!({"query_ast":[]}),
            json!({"query_ast":{"op":"from","from":{"type":"name","name":{}}}}),
            json!({"query_ast":{"op":"from","from":{"type":"elsewhere","name":"kai"}}}),
            json!({"query_ast":{"op":"since","at":{"type":"ago"}}}),
        ] {
            assert!(classify("feed.set", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_unclassified_path_is_an_error() {
        let err = classify("member.set", &json!({"nickname":"Kai"})).unwrap_err();
        assert!(err.contains("nickname"), "{err}");
        assert!(classify("not.a.kind", &json!({})).is_err());
    }

    /// §2.2's nullable containers and a cleared member state are valid payloads: an explicit null
    /// is absence, while an unknown null scalar stays an error.
    #[test]
    fn a_null_container_is_absence() {
        let send = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":null,"handover":null,"quote":null});
        let c = classify("message.send", &send).unwrap();
        assert_eq!(c.sealed, vec![("entities".to_string(), KeyRule::Space), ("text".to_string(), KeyRule::Space)]);
        assert!(c.plain.contains(&"poll".to_string()), "{:?}", c.plain);
        assert!(c.plain.contains(&"handover".to_string()));
        assert!(c.plain.contains(&"quote".to_string()));
        // a null `checklist` inside a handover
        let empty = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "handover":{"deliver":"now","checklist":null}});
        let c = classify("message.send", &empty).unwrap();
        assert!(c.plain.contains(&"handover.checklist".to_string()), "{:?}", c.plain);
        // clearing a member's state
        let clear = json!({"device":"","key":"member_status:m1","value":null});
        let c = classify("pref.set", &clear).unwrap();
        assert!(c.sealed.is_empty(), "{:?}", c.sealed);
        assert_eq!(c.plain, vec!["device", "key", "value"]);
        // an unknown null scalar is still an unclassified path
        let unknown = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":null});
        assert!(classify("message.send", &unknown).is_err());
    }

    /// §2.1: a path is dot-separated, so an object *key* that holds a dot (or the `*` wildcard) would
    /// alias another path; such a key is refused before anything is classified. An element *id* is
    /// data and may hold either (poll.rs, handover.rs accept them): it is escaped in the wire path
    /// and sealed in place (`seal_legacy_option_ids_without_renaming`), and an empty id is refused
    /// because the element then has no name at all.
    #[test]
    fn a_dotted_or_wildcard_key_or_id_is_refused() {
        for payload in [
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"secret"}),
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote":{"text.ok":"secret"}}),
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"poll":{"options":[{"id":"","text":"x"}]}}),
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw*":"x"}),
            // a nested alias inside a forward snapshot
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "forward_snapshot":[{"message_id":"m0","channel_name":"art","text.x":"secret"}]}),
        ] {
            assert!(
                classify("message.send", &payload).is_err() || classify("message.forward", &payload).is_err(),
                "{payload}"
            );
        }
        // a dotted id is legal and gets an escaped path rather than a refusal
        let dotted = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":[{"id":"a.b","text":"x"}]}});
        let c = classify("message.send", &dotted).unwrap();
        assert!(c.sealed.iter().any(|(p, _)| p == "poll.options.a%2Eb.text"), "{c:?}");
        // a dot in a *value* is fine: text, a url, a display name
        let ok = json!({"channel_id":"ch1","authors":["m1"],"text":"a.b","entities":[],
            "quote":{"message_id":"m0","offset":0,"length":3,"text":"a.b","entities":[]}});
        assert!(classify("message.send", &ok).is_ok());
    }

    /// §2.2: a preference the server reads keeps its value plain, so the server can enforce the
    /// rule it sets; every other preference is content.
    #[test]
    fn server_read_pref_keys_stay_plain() {
        for key in [
            "notify_chat",
            "notify_channel:chg_general",
            "notify_member:mem_kai",
            "share_typing",
            "share_reads",
            "follow_ceiling",
            "member_subsystem:mem_kai",
            "authorship_front:frt_body",
            "members.view",
            "identity.holds_on",
        ] {
            let pref = json!({"device": "", "key": key, "value": {"a": 1}});
            let c = classify("pref.set", &pref).unwrap();
            assert!(c.sealed.is_empty(), "{key} is server-read: {:?}", c.sealed);
            assert_eq!(c.plain, vec!["device", "key", "value"], "{key}");
        }
        for key in ["theme", "bookmark:pst_1", "notify_chat_extra", "notify_channels:x", "share_typing2"] {
            let pref = json!({"device": "", "key": key, "value": {"a": 1}});
            let c = classify("pref.set", &pref).unwrap();
            assert_eq!(c.sealed, vec![("value".to_string(), KeyRule::Private)], "{key}");
            assert_eq!(c.plain, vec!["device", "key"], "{key}");
        }
    }

    /// §2.1: a post's files are sealed under the post's item key; a chat's under the chat's key.
    #[test]
    fn post_files_seal_under_the_posts_item_key() {
        let file = json!({"blob_hash": "h", "size": 1, "is_spoiler": false, "filename": "a.png",
            "mime": "image/png", "alt_text": "", "file_key": "env"});
        let post = classify("post.attachment", &file).unwrap();
        assert_eq!(post.sealed.len(), 4, "{:?}", post.sealed);
        assert!(post.sealed.iter().all(|(_, rule)| *rule == KeyRule::Item), "{:?}", post.sealed);
        let chat = classify("attachment.create", &file).unwrap();
        assert!(chat.sealed.iter().all(|(_, rule)| *rule == KeyRule::Attached), "{:?}", chat.sealed);
        assert!(
            classify("attachment.set", &json!({"alt_text": "A page"}))
                .unwrap()
                .sealed
                .iter()
                .all(|(_, r)| *r == KeyRule::Attached)
        );
    }

    /// Fields a kind accepts that `KindSpec.fields` and `FIELD_RULES` do not expose: transcribed
    /// from `op::payload_shape`'s match arms, the front parsers and DATA_MODEL §3, because `op.rs`
    /// has no data form for them. Every one must appear in that kind's samples. This list is the
    /// limit of the derivation: a shape `payload_shape` accepts and this list misses is not
    /// caught, so a change to `op.rs`'s kind-specific arms must update it in the same commit.
    const SHAPE_FIELDS: &[(&str, &[&str])] = &[
        ("remap.reverse", &["reversed"]),
        (
            "attachment.create",
            &[
                "blob_hash",
                "thumb_blob_hash",
                "filename",
                "mime",
                "size",
                "width",
                "height",
                "duration_ms",
                "alt_text",
                "waveform",
                "file_key",
            ],
        ),
        (
            "post.attachment",
            &[
                "blob_hash",
                "thumb_blob_hash",
                "filename",
                "mime",
                "size",
                "width",
                "height",
                "duration_ms",
                "alt_text",
                "waveform",
                "file_key",
            ],
        ),
        ("attachment.set", &["alt_text"]),
        ("bucket.assign", &["follower_account_id"]),
        ("bucket.unassign", &["follower_account_id"]),
        ("channel.create", &["avatar_blob"]),
        ("channel.set_permission", &["target_type", "target_id", "allow", "deny"]),
        ("checklist.set", &["message_id", "item_id", "done", "member_id"]),
        ("field.set_value", &["member_id", "field_id", "value"]),
        ("follow.end", &["by_account_id"]),
        ("follow.request", &["follower_account_id", "target_account_id"]),
        ("follow.set_ceiling", &["ceiling"]),
        ("follow.set_prefs", &["prefs"]),
        ("front.add", &["entry", "position", "based_on", "notify", "note"]),
        ("front.amend", &["target_op_id", "occurred_at", "entries", "note"]),
        (
            "front.change",
            &[
                "action",
                "entries",
                "entry",
                "subject_type",
                "subject_id",
                "layer_id",
                "is_primary",
                "position",
                "based_on",
                "notify",
                "target_op_id",
                "occurred_at",
                "effective_at",
                "history_only",
                "note",
                "replaces",
            ],
        ),
        (
            "front.define",
            &["name", "follow_source", "authorship_layers", "notification_layers", "purpose_layers", "deleted"],
        ),
        ("front.layer", &["layer_id", "name", "level", "deleted"]),
        ("front.remove", &["subject_type", "subject_id", "based_on", "notify", "note"]),
        ("front.retract", &["target_op_id"]),
        ("front.review_resolve", &["review_id", "resolution", "by", "companion_action"]),
        ("front.switch", &["entries", "based_on", "notify", "note"]),
        ("front.unretract", &["target_op_id"]),
        ("front.update", &["subject_type", "subject_id", "level", "is_primary", "position", "based_on", "note"]),
        ("group.add_member", &["member_id"]),
        ("group.remove_member", &["member_id"]),
        ("handover.ack", &["message_id", "member_id"]),
        ("highlight.add", &["profile_member_id", "post_id"]),
        ("highlight.remove", &["profile_member_id", "post_id"]),
        ("highlight.reorder", &["profile_member_id", "post_id", "sort_key"]),
        ("list.add", &["member_id"]),
        ("list.remove", &["member_id"]),
        ("message.delete", &["message_id"]),
        ("message.edit", &["message_id", "mentions"]),
        ("message.forward", &["forward_of_id", "forward_snapshot", "mentions", "quote"]),
        ("message.pin", &["message_id"]),
        ("message.poll_close", &["channel_id"]),
        ("message.poll_tally", &["channel_id", "counts", "voters"]),
        ("message.restore", &["message_id"]),
        (
            "message.send",
            &[
                "channel_id",
                "authors",
                "reply_to",
                "quote",
                "visibility",
                "attachments",
                "mentions",
                "poll",
                "handover",
            ],
        ),
        ("message.unpin", &["message_id"]),
        ("poll.nudge", &["member_ids", "by_member_id"]),
        ("poll.vote", &["member_id", "choices"]),
        (
            "post.create",
            &[
                "kind",
                "authors",
                "reply_to",
                "quote",
                "repost_of",
                "attachments",
                "visibility",
                "alerts",
                "mentions",
                "keys",
                "author_cards",
            ],
        ),
        ("post.edit", &["post_id", "mentions", "keys"]),
        ("post.poll_tally", &["counts", "voters"]),
        ("post.react", &["target_type", "target_id", "emoji", "member_id"]),
        ("post.set_visibility", &["visibility", "keys"]),
        ("post.unreact", &["target_type", "target_id", "emoji", "member_id"]),
        ("pref.set", &["device", "key", "value"]),
        ("reaction.add", &["target_type", "target_id", "emoji", "member_id"]),
        ("reaction.remove", &["target_type", "target_id", "emoji", "member_id"]),
        ("read.mark", &["channel_id", "message_id", "message_at", "reader_member_id"]),
        ("read.set", &["channel_id", "message_id", "message_at", "reader_member_id"]),
        ("space.join", &["account_id"]),
        ("space.leave", &["account_id"]),
        ("space.set_permission", &["target_type", "target_id", "allow", "deny"]),
        ("space.set_role", &["account_id", "role"]),
        ("space.set_roles", &["roles"]),
        ("space.set_sharing", &["member_names", "fronts", "fronts_delay_min"]),
    ];

    /// §2.2/`payload_shape`: fields `FIELD_RULES` names for a table but a kind refuses.
    const REFUSED: &[(&str, &str)] = &[
        ("message.edit", "poll"),
        ("message.edit", "handover"),
        ("message.forward", "handover"),
        ("post.edit", "poll"),
        ("channel.set", "kind"),
        ("channel.set", "special"),
        ("member.set", "is_self"),
        ("field.set_def", "type"),
        ("space.set", "kind"),
    ];

    /// Every concrete path the kind's samples classify, sealed and plain.
    fn emitted(kind: &str) -> Vec<String> {
        let mut paths = Vec::new();
        for (sample_kind, payload) in samples() {
            if sample_kind != kind {
                continue;
            }
            let classified = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}\npayload {payload}"));
            paths.extend(classified.sealed.into_iter().map(|(path, _)| path));
            paths.extend(classified.plain);
        }
        paths
    }

    /// Every field a kind accepts (its `*_FIELDS` list, `FIELD_RULES`, and the shapes
    /// `payload_shape` checks) — per kind, because Append and Special kinds have no field list.
    fn accepted_fields(spec: &op::KindSpec) -> BTreeSet<&str> {
        let mut fields: BTreeSet<&str> = BTreeSet::new();
        for field in (1..=spec.v).flat_map(|v| spec.fields_at(v)) {
            if spec.action == op::Action::Set && spec.create_only.contains(field) {
                continue;
            }
            fields.insert(field);
        }
        // `validate` restricts a Create/Set payload to this list already; `payload_shape`'s
        // FIELD_RULES add fields only where there is no allowlist (Append and Revise).
        if matches!(spec.action, op::Action::Append | op::Action::Revise) {
            for (table, field, _) in op::FIELD_RULES {
                if *table == spec.table && !REFUSED.contains(&(spec.kind, field)) {
                    fields.insert(field);
                }
            }
        }
        for (kind, names) in SHAPE_FIELDS {
            if *kind == spec.kind {
                fields.extend(names.iter().copied());
            }
        }
        fields
    }

    /// A field a kind may carry has a class for that kind (not one borrowed from a kind with the
    /// same field list).
    #[test]
    fn every_accepted_field_is_classified() {
        for spec in CATALOGUE {
            for field in accepted_fields(spec) {
                let covered = SEALED
                    .iter()
                    .filter(|(kind, _, _)| *kind == spec.kind)
                    .map(|(_, path, _)| *path)
                    .chain(PLAIN_PATHS.iter().filter(|(kind, _)| *kind == spec.kind).map(|(_, path)| *path))
                    .any(|path| path == field || path.starts_with(&format!("{field}.")));
                assert!(covered, "{} field {field} has no class", spec.kind);
            }
        }
    }

    /// Every field a kind's schema accepts is in that kind's samples, so the completeness walk
    /// above really visits it.
    #[test]
    fn every_field_a_kind_accepts_is_in_its_samples() {
        for spec in CATALOGUE {
            let paths = emitted(spec.kind);
            for field in accepted_fields(spec) {
                let carried = paths.iter().any(|path| path == field || path.starts_with(&format!("{field}.")));
                assert!(carried, "{}: the samples never carry the field {field}", spec.kind);
            }
        }
    }

    /// The value at a dotted path, as `seal::op` resolves one (an array element by id or index).
    fn at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
        let mut cur = root;
        for segment in path.split('.') {
            cur = match cur {
                Value::Object(map) => map.get(segment)?,
                Value::Array(items) => items
                    .iter()
                    .find(|v| v.get("id").and_then(Value::as_str) == Some(segment))
                    .or_else(|| segment.parse::<usize>().ok().and_then(|i| items.get(i)))?,
                _ => return None,
            };
        }
        Some(cur)
    }

    /// The class a path should have, from the tables alone, with §2.2's conditional cases spelled
    /// out here (so a rule that disagrees with its table entry, like `post.attachment`, fails).
    fn expected(kind: &str, payload: &Value, path: &str) -> Option<KeyRule> {
        if kind == "pref.set" && path == "value" {
            let key = payload.get("key").and_then(Value::as_str).unwrap_or_default();
            if key.starts_with(crate::member_state::KEY_PREFIX) || server_reads_pref(key) {
                return None;
            }
            return Some(KeyRule::Private);
        }
        let mut found: Option<KeyRule> = None;
        for (entry_kind, pattern, rule) in SEALED.iter().chain(SEALED_AHEAD.iter()) {
            if *entry_kind != kind || !matches_entry(kind, pattern, path) {
                continue;
            }
            if kind == "feed.set" && *pattern == "query_ast.value" {
                let parent = path.rsplit_once('.').map(|(parent, _)| parent).unwrap_or_default();
                let op = at(payload, parent).and_then(|node| node.get("op")).and_then(Value::as_str);
                if !matches!(op, Some("text" | "tag" | "mood" | "in")) {
                    continue;
                }
            }
            found = Some(*rule);
        }
        found
    }

    /// Every sampled path's class is the one the tables give it — pinned independently of
    /// `classify`, so a rules mismatch or a sealed path reported plain fails here.
    #[test]
    fn every_sampled_path_has_the_rule_the_tables_say() {
        for (kind, payload) in samples() {
            let classified = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}"));
            for (path, rule) in &classified.sealed {
                assert_eq!(expected(kind, &payload, path), Some(*rule), "{kind}: {path} ({payload})");
            }
            for path in &classified.plain {
                assert_eq!(expected(kind, &payload, path), None, "{kind}: {path} is plain but sealed by a table");
            }
        }
    }

    /// Every `feed::Expr` operator is classified by the node's own `op` (§6.7): the words are
    /// sealed, the rest plain, and every variant is exercised.
    #[test]
    fn every_feed_operator_kind_is_classified() {
        let cases: &[(&str, Value, Option<&str>)] = &[
            ("and", json!({"op":"and","args":[]}), None),
            ("or", json!({"op":"or","args":[{"op":"tag","value":"x"}]}), Some("query_ast.args.0.value")),
            ("not", json!({"op":"not","arg":{"op":"mood","value":"t"}}), Some("query_ast.arg.value")),
            ("from-name", json!({"op":"from","from":{"type":"name","name":"kai"}}), Some("query_ast.from.name")),
            (
                "from-list",
                json!({"op":"from","from":{"type":"list","name":"close friends"}}),
                Some("query_ast.from.name"),
            ),
            ("kind", json!({"op":"kind","value":"entry"}), None),
            ("tag", json!({"op":"tag","value":"vent"}), Some("query_ast.value")),
            ("mood", json!({"op":"mood","value":"tired"}), Some("query_ast.value")),
            ("has", json!({"op":"has","value":"image"}), None),
            ("reply", json!({"op":"reply","value":true}), None),
            ("in", json!({"op":"in","value":"therapy notes"}), Some("query_ast.value")),
            ("since", json!({"op":"since","at":{"type":"ago","ms":1}}), None),
            ("until", json!({"op":"until","at":{"type":"date","date":"2026-11-01"}}), None),
            ("fronting", json!({"op":"fronting","value":true}), None),
            ("text", json!({"op":"text","value":"free words"}), Some("query_ast.value")),
        ];
        for (name, node, wanted) in cases {
            let payload = json!({"name":"x","query":"q","query_ast":node,"visibility":{"mode":"private"}});
            let c = classify("feed.set", &payload).unwrap_or_else(|e| panic!("{name}: {e}"));
            match wanted {
                Some(path) => assert!(
                    c.sealed.iter().any(|(p, r)| p == path && *r == KeyRule::Audience("visibility")),
                    "{name}: {path} is sealed: {:?}",
                    c.sealed
                ),
                None => assert!(
                    c.sealed.iter().all(|(p, _)| *p == "name" || *p == "query"),
                    "{name}: only the feed's own words are sealed: {:?}",
                    c.sealed
                ),
            }
        }
    }

    /// An empty object or array with no class is an unknown field (every check would pass it
    /// silently); only a listed container may be empty.
    #[test]
    fn an_unknown_empty_object_or_array_is_refused() {
        for bogus in [json!({}), json!([]), json!([[], {}]), json!({"a": []}), json!([{}])] {
            let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":bogus});
            assert!(classify("message.send", &payload).is_err(), "{payload}");
            let nested = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "poll":{"question":"q","multiple":false,"options":[],"bogus":bogus}});
            assert!(classify("message.send", &nested).is_err(), "{nested}");
        }
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"poll":{}});
        assert!(classify("message.send", &payload).is_ok());
        // the op entry points agree: the same op is refused rather than planned with the unknown
        // field in it, and never passes check
        let unknown = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":{}});
        assert!(crate::seal::op::plan(parts("message.send", "space:s1", Some("m1"), "acc", &unknown), None).is_err());
        assert_eq!(crate::seal::op::check("message.send", &unknown), vec![(String::new(), "bad_input")]);
        let payload = json!({"device":"","key":"theme","value":{}});
        assert!(classify("pref.set", &payload).is_ok());
        // a listed container may be empty, but an unknown sibling inside it may not
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "handover":{"deliver":true,"checklist":[],"bogus":{}}});
        assert!(classify("message.send", &payload).is_err(), "{payload}");
    }

    fn parts<'a>(
        kind: &'a str,
        scope: &'a str,
        entity: Option<&'a str>,
        account: &'a str,
        payload: &'a Value,
    ) -> OpParts<'a> {
        OpParts {
            kind,
            scope: Some(scope),
            entity_id: entity,
            account_id: Some(account),
            event_id: Some("op_1"),
            payload,
        }
    }

    /// §3.3: the table is the projection's, the row key is `model`'s, and the special rows are the
    /// ones §3.3 lists.
    #[test]
    fn coordinates_name_the_table_and_the_row_model_keys() {
        let text = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let here = coordinates(parts("message.send", "space:s1", Some("msg1"), "acc", &text), "text").unwrap();
        assert_eq!(
            here,
            OwnedCoordinates { scope: "space:s1".into(), table: "message", row: "msg1".into(), path: "text".into() }
        );
        // the AD these coordinates feed (§3.3)
        let bytes = ad::ad(&here.borrow(), &[("account", "\"acc\""), ("channel_id", "\"ch1\"")]).unwrap();
        assert!(bytes.starts_with(b"chorus-seal/1\0"));

        let value = json!({"member_id":"m1","field_id":"f1","value":"host"});
        assert_eq!(
            coordinates(parts("field.set_value", "account:acc", None, "acc", &value), "value").unwrap().row,
            "m1|f1"
        );

        let pref = json!({"device":"d1","key":"bookmark:p1","value":true});
        let here = coordinates(parts("pref.set", "account:acc", None, "acc", &pref), "value").unwrap();
        assert_eq!((here.table, here.row.as_str()), ("pref", "acc|d1|bookmark:p1"));

        let card = json!({"of_type":"member","of_id":"m1","card":"env","avatar_blob":"h"});
        let here = coordinates(parts("card.set", "account:acc", None, "acc", &card), "card").unwrap();
        assert_eq!((here.table, here.row.as_str()), ("card", "|member|m1"));
        let card = json!({"space_id":"s1","of_type":"member","of_id":"m1","card":"env","avatar_blob":"h"});
        assert_eq!(
            coordinates(parts("card.set", "account:acc", None, "acc", &card), "card").unwrap().row,
            "s1|member|m1"
        );

        // a layer is keyed by its layer_id, which validate lets an op carry without an entity
        let layer = json!({"layer_id":"quiet","name":"Quiet"});
        let here = coordinates(parts("front.layer", "account:acc", None, "acc", &layer), "name").unwrap();
        assert_eq!((here.table, here.row.as_str()), ("front_layer", "quiet"));

        // a legacy amend's note lands on the history entry it amends
        let amend = json!({"target_op_id":"op_5","note":"fixed"});
        let here = coordinates(parts("front.amend", "account:acc", Some("op_new"), "acc", &amend), "note").unwrap();
        assert_eq!((here.table, here.row.as_str()), ("front_history", "op_5"));
    }

    #[test]
    fn coordinates_refuse_a_path_that_is_not_sealed() {
        let text = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let here = parts("message.send", "space:s1", Some("msg1"), "acc", &text);
        assert!(coordinates(here, "authors").is_err());
        assert!(coordinates(here, "text.extra").is_err());
        // a sealed path absent from this payload has no coordinates: a member state's words are
        // `value.sealed`, a preference's are `value`
        let plain_pref = json!({"device":"","key":"bookmark:p1","value":true});
        let here = parts("pref.set", "account:acc", None, "acc", &plain_pref);
        assert!(coordinates(here, "value.sealed").is_err());
        assert!(coordinates(here, "value").is_ok());
    }

    /// §3.4: a bound value holds what a sealed one may, so every platform reproduces its text. The
    /// table's values are judged by `ad::bound_text`, the one judge of a bound value (D-443): -0, a
    /// fraction, an exponent, a larger integer, an object or a boolean is refused, never bound as the
    /// text one platform writes for it (core wrote "-0.0" for -0) (laneB F6, Opus 2).
    #[test]
    fn bound_values_are_judged_as_the_ad_judges_them() {
        let attachment = |size: Value| json!({"alt_text":"A note","blob_hash":"h1","thumb_blob_hash":"h2","size":size});
        let ok = bound_values("attachment.create", Some("acc"), &attachment(json!(12)), "alt_text").unwrap();
        assert_eq!(ok.last().unwrap(), &("size".to_string(), "12".to_string()));
        for bad in ["-0", "-0.0", "1.5", "1e3", "9007199254740992", "true", r#"{"a":1}"#, "[1]", r#"[["a"]]"#] {
            let size: Value = serde_json::from_str(bad).unwrap();
            assert!(bound_values("attachment.create", Some("acc"), &attachment(size), "alt_text").is_err(), "{bad}");
        }
        // a list of strings is a bound value, and a list holding anything else is not
        let message = |authors: Value| json!({"channel_id":"ch1","authors":authors,"attachments":null,"text":"hi"});
        assert!(bound_values("message.send", Some("acc"), &message(json!(["m1"])), "text").is_ok());
        assert!(bound_values("message.send", Some("acc"), &message(json!([1])), "text").is_err());
        let item =
            json!({"text":"hi","quote":{"items":[{"message_id":"m9","authors":["m3"],"occurred_at":-0.0,"text":"q"}]}});
        assert!(bound_values("message.send", Some("acc"), &item, "quote.items.0.text").is_err());
    }

    /// §3.3's bound table, row by row, in its order.
    #[test]
    fn bound_values_follow_the_table_and_its_order() {
        let message = json!({"channel_id":"ch1","authors":["m1","m2"],"attachments":["a1"],
            "text":"hi","quote":{"message_id":"m0","text":"old","entities":[],
            "items":[{"message_id":"m9","authors":["m3"],"occurred_at":7,"text":"q"}]},
            "forward_of_id":"m0",
            "forward_snapshot":[{"message_id":"m8","authors":["m4"],"occurred_at":8,"text":"s"}]});
        let text = bound_values("message.send", Some("acc"), &message, "text").unwrap();
        assert_eq!(
            text,
            vec![
                ("account".to_string(), "\"acc\"".to_string()),
                ("channel_id".to_string(), "\"ch1\"".to_string()),
                ("authors".to_string(), "[\"m1\",\"m2\"]".to_string()),
                ("attachments".to_string(), "[\"a1\"]".to_string()),
            ]
        );
        let quoted = bound_values("message.forward", Some("acc"), &message, "quote.text").unwrap();
        assert_eq!(quoted.last().unwrap(), &("quote.message_id".to_string(), "\"m0\"".to_string()));
        assert_eq!(quoted.len(), 5);
        let item = bound_values("message.forward", Some("acc"), &message, "quote.items.0.text").unwrap();
        assert_eq!(
            &item[4..],
            &[
                ("quote.items.0.message_id".to_string(), "\"m9\"".to_string()),
                ("quote.items.0.authors".to_string(), "[\"m3\"]".to_string()),
                ("quote.items.0.occurred_at".to_string(), "7".to_string()),
            ]
        );
        let snapshot = bound_values("message.forward", Some("acc"), &message, "forward_snapshot.0.text").unwrap();
        assert_eq!(
            &snapshot[4..],
            &[
                ("forward_snapshot.0.message_id".to_string(), "\"m8\"".to_string()),
                ("forward_snapshot.0.authors".to_string(), "[\"m4\"]".to_string()),
                ("forward_snapshot.0.occurred_at".to_string(), "8".to_string()),
            ]
        );
        // an op that binds its account can never bind `null`: a missing or empty one is refused
        let bare = json!({"text":"hi"});
        assert!(bound_values("message.send", None, &bare, "text").is_err());
        assert!(bound_values("message.send", Some(""), &bare, "text").is_err());
        let bound = bound_values("message.send", Some("acc"), &bare, "text").unwrap();
        assert_eq!(
            bound,
            vec![
                ("account".to_string(), "\"acc\"".to_string()),
                ("channel_id".to_string(), "null".to_string()),
                ("authors".to_string(), "null".to_string()),
                ("attachments".to_string(), "null".to_string()),
            ]
        );

        let post = json!({"authors":["m1"],"attachments":[],"text":"hi"});
        assert_eq!(
            bound_values("post.create", Some("acc"), &post, "text").unwrap(),
            vec![
                ("account".to_string(), "\"acc\"".to_string()),
                ("authors".to_string(), "[\"m1\"]".to_string()),
                ("attachments".to_string(), "[]".to_string()),
            ]
        );
        let file = json!({"blob_hash":"h1","size":12,"filename":"a.txt","file_key":"env"});
        assert_eq!(
            bound_values("attachment.create", Some("acc"), &file, "file_key").unwrap(),
            vec![
                ("account".to_string(), "\"acc\"".to_string()),
                ("blob_hash".to_string(), "\"h1\"".to_string()),
                ("thumb_blob_hash".to_string(), "null".to_string()),
                ("size".to_string(), "12".to_string()),
            ]
        );

        let member = json!({"avatar_blob":"av","banner_blob":"bn","avatar_key":"env1","banner_key":"env2"});
        assert_eq!(
            bound_values("member.set", Some("acc"), &member, "avatar_key").unwrap(),
            vec![("avatar_blob".to_string(), "\"av\"".to_string())]
        );
        assert_eq!(
            bound_values("member.set", Some("acc"), &member, "banner_key").unwrap(),
            vec![("banner_blob".to_string(), "\"bn\"".to_string())]
        );
        let group = json!({"avatar_blob":"av","avatar_key":"env3"});
        assert_eq!(
            bound_values("group.set", Some("acc"), &group, "avatar_key").unwrap(),
            vec![("avatar_blob".to_string(), "\"av\"".to_string())]
        );
        let channel = json!({"avatar_blob":"av","avatar_key":"env4"});
        assert_eq!(
            bound_values("channel.set", Some("acc"), &channel, "avatar_key").unwrap(),
            vec![("avatar_blob".to_string(), "\"av\"".to_string())]
        );
        let card = json!({"card":"env","avatar_blob":null});
        assert_eq!(
            bound_values("card.set", Some("acc"), &card, "card").unwrap(),
            vec![("avatar_blob".to_string(), "null".to_string())]
        );
        // kinds §3.3's table does not list bind nothing
        let note = json!({"note":"tired"});
        assert!(bound_values("front.switch", Some("acc"), &note, "note").unwrap().is_empty());
    }

    /// §3.3: an edit's envelopes bind the values of the item it edits — and its `account` is the
    /// creating op's, even when another account makes the edit.
    #[test]
    fn an_edit_binds_the_created_items_values() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi"});
        let edit = json!({"message_id":"msg1","text":"hi!","entities":[],"segments":[]});
        let creator = Created { account_id: "acc", payload: &created };
        let bound = bound_values_opt("message.edit", Some("acc"), &edit, "text", Some(creator)).unwrap();
        assert_eq!(
            bound,
            vec![
                ("account".to_string(), "\"acc\"".to_string()),
                ("channel_id".to_string(), "\"ch1\"".to_string()),
                ("authors".to_string(), "[\"m1\"]".to_string()),
                ("attachments".to_string(), "[\"a1\"]".to_string()),
            ]
        );
        // an edit by another account (a co-owner, an admin) still binds the item's account
        let bound = bound_values_opt("message.edit", Some("other"), &edit, "text", Some(creator)).unwrap();
        assert_eq!(bound[0], ("account".to_string(), "\"acc\"".to_string()));
        // without it the creating payload is missing, which is refused: the edit's own values are
        // not what the item's envelopes bound
        assert!(bound_values("message.edit", Some("acc"), &edit, "text").is_err());

        let file = json!({"blob_hash":"h1","size":12});
        let set = json!({"alt_text":"A lamp","is_spoiler":false});
        let creator = Created { account_id: "acc", payload: &file };
        let bound = bound_values_opt("attachment.set", Some("acc"), &set, "alt_text", Some(creator)).unwrap();
        assert_eq!(bound[1], ("blob_hash".to_string(), "\"h1\"".to_string()));
        assert_eq!(bound[3], ("size".to_string(), "12".to_string()));

        let post = json!({"authors":["m1"],"attachments":[],"text":"hi"});
        let edited = json!({"post_id":"pst1","title":"t","text":"hi again","entities":[],"tags":[]});
        let creator = Created { account_id: "acc", payload: &post };
        let bound = bound_values_opt("post.edit", Some("acc"), &edited, "title", Some(creator)).unwrap();
        assert_eq!(bound[1], ("authors".to_string(), "[\"m1\"]".to_string()));
    }
}
