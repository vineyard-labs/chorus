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
    // D-548: the plan the server unpacks (ids, kinds and claims the server reads and writes) and
    // its record of what it did not make (codes only)
    ("remap.create", "plan.edits.*.kind"),
    ("remap.create", "plan.edits.*.entity_id"),
    ("remap.create", "plan.edits.*.payload"),
    ("remap.create", "plan.trash"),
    ("remap.reverse", "reversed"),
    ("remap.unpacked", "remap_op_id"),
    ("remap.unpacked", "part"),
    ("remap.unpacked", "outcomes.*.result"),
    ("remap.unpacked", "outcomes.*.why"),
    ("remap.unpacked", "outcomes.*.indexes"),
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
mod tests;
