//! Folds accepted ops plus non-op server [`Facts`] into [`World`] (`docs/ACCESS.md` §3.2).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::emoji;
use crate::front::{self, FrontOp, Level as FrontLevel};
use crate::front_projection::{Current, Index};
use crate::front_system::{Presence, System};
use crate::hlc::Hlc;
use crate::identity::access::{ChannelKind, Chat, Chats, Malformed, SpaceKind};
use crate::identity::{self, Config, End, EndKind, EndRole, Group, GroupKind, Member, Prefs, RelType, Relation, State};
use crate::lww::SetElem;
use crate::model::{self, message_attribution, project};
use crate::op::{self, Op};
use crate::perms::PERMISSIONS;
use crate::poll::{self, Poll};

/// G0 shape for a message's stored audience (`ACCESS.md` 2.4, D-446): unset (the legacy public
/// default) or one of the three modes the model writes. A row with any other value is damaged and
/// fails closed like one never seen, so no reader may differ on it for another reason (own
/// content, history) and no drift entry may excuse that difference (1a review r4 high 4).
pub fn valid_message_visibility(vis: Option<&Value>) -> bool {
    match vis {
        None | Some(Value::Null) => true,
        Some(v) => matches!(v.get("mode").and_then(Value::as_str), Some("all" | "system_only" | "members")),
    }
}

/// Extra facts outside the accepted op log (`docs/ACCESS.md` §3.2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// Known server accounts (`account` table rows not reconstructed from ops alone).
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountRecord>,
    /// Uploaded blobs and complete holders (`blob` and `blob_holder` tables).
    #[serde(default)]
    pub blobs: BTreeMap<String, BlobFact>,
    /// Per-op metadata fallback (`(seq, received_at)`) when not populated on `Op`.
    #[serde(default)]
    pub op_meta: BTreeMap<String, OpMeta>,
    /// Explicit purge records (`purge::run` tombstones / extra metadata).
    #[serde(default)]
    pub purged: BTreeMap<String, PurgeFact>,
    /// Revealed follower-front snapshots (`follower_front_view`) for blob path 11 (F3 -> F2).
    #[serde(default)]
    pub follower_front_views: Vec<FollowerFrontViewFact>,
    /// Restore replay windows `[open_from, open_until)` (server timestamps).
    #[serde(default)]
    pub restore_windows: Vec<(i64, i64)>,
    /// Devices and their seal-key registrations (`device` table; E2a, ENCRYPTION §4.1): what the
    /// key-record checks read about a device (`keys::records::KeyState::device`).
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceFact>,
    /// The server's key-record admission line (`server_meta.key_records_after_seq`, E2a r2; DATA_MODEL
    /// §4.1b): a `key.*` op counts only when its seq is above it, since one at or below it was stored
    /// as an unknown kind, unchecked. `None`: every key record of the log was checked when it was
    /// stored (a log begun after E2a, as in core's tests). A server database without the line admits
    /// nothing, which is `Some(i64::MAX)` here.
    #[serde(default)]
    pub key_records_after_seq: Option<i64>,
}

/// A device as the server registered it: its account, whether it is active, and its seal key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFact {
    pub account_id: String,
    pub active: bool,
    #[serde(default)]
    pub seal_alg: Option<String>,
    #[serde(default)]
    pub seal_key: Option<String>,
}

impl Facts {
    pub fn restore_open_at(&self, now: i64) -> bool {
        self.restore_windows.iter().any(|(from, until)| now >= *from && now < *until)
    }

    /// Whether the key record `op` was admitted by the checks of its time
    /// ([`Self::key_records_after_seq`]; the server's `keys::admitted`): its seq, from the op or
    /// [`Self::op_meta`], above the line. An op with no known seq is not admitted under a line.
    pub fn key_record_admitted(&self, op: &Op) -> bool {
        self.key_records_after_seq.is_none_or(|after| {
            op.seq.or_else(|| self.op_meta.get(&op.id).map(|m| m.seq)).is_some_and(|seq| seq > after)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpMeta {
    pub seq: i64,
    pub received_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeFact {
    pub kind: ErasedKind,
    pub account_id: Option<String>,
    pub received_at: Option<i64>,
    /// The purged message's occurrence time, for the find cutoff on its hop (review r4 medium).
    #[serde(default)]
    pub occurred_at: Option<i64>,
    pub channel_id: Option<String>,
    pub visibility: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobFact {
    pub hash: String,
    pub uploader: String,
    pub complete: bool,
    #[serde(default)]
    pub holders: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowerFrontViewFact {
    pub target_account_id: String,
    pub follower_account_id: String,
    pub member_ids: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErasedKind {
    Space,
    Channel,
    Message,
    Attachment,
    Post,
    Op,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErasedRecord {
    pub id: String,
    pub kind: ErasedKind,
    pub account_id: Option<String>,
    pub received_at: Option<i64>,
    /// When it was written (occurred_at) — search's clear-chat cutoff compares against this, the
    /// same way the server's search_view does for a purged parent (1a review r4 medium).
    #[serde(default)]
    pub occurred_at: Option<i64>,
    pub channel_id: Option<String>,
    pub visibility: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub id: String,
    pub kind: String,
    pub handle: Option<String>,
    pub display_name: Option<String>,
    pub avatar_blob: Option<String>,
    pub is_admin: bool,
    pub suspended: bool,
    /// Exact capability names this account needs (ENCRYPTION §9.1, IDENTITY §11.1, D-536).
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default = "default_true")]
    pub exists: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermOverride {
    pub allow: BTreeSet<String>,
    pub deny: BTreeSet<String>,
    pub hlc: Hlc,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceMemberRecord {
    pub is_present: bool,
    pub role: Option<String>,
    pub joined_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceRecord {
    pub id: String,
    pub owner: String,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub deleted: bool,
    pub roles: Value,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
    pub members: BTreeMap<String, SpaceMemberRecord>,
    pub perms: BTreeMap<(String, String), PermOverride>,
    /// Per-account sharing flags (`member_names`, `fronts`).
    pub sharing: BTreeMap<String, Map<String, Value>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestGrant {
    /// Earliest `view`-allowing grant after latest removal (`received_at`, §4.4 D-454).
    pub let_in_at: Option<i64>,
    /// Whether this channel's account override currently grants `history` (D-454 guest floor).
    pub history: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRecord {
    pub id: String,
    pub space_id: Option<String>,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub avatar_blob: Option<String>,
    pub special: Option<String>,
    pub parent_message_id: Option<String>,
    pub member_ids: Option<Value>,
    pub archived: bool,
    pub deleted: bool,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
    pub perms: BTreeMap<(String, String), PermOverride>,
    pub guest_grants: BTreeMap<String, GuestGrant>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageRecord {
    pub id: String,
    pub channel_id: Option<String>,
    pub account_id: Option<String>,
    pub occurred_at: i64,
    pub received_at: Option<i64>,
    pub visibility: Option<Value>,
    pub attachments: Vec<String>,
    pub text: String,
    pub reply_to: Option<String>,
    pub forward_of_id: Option<String>,
    pub poll: Option<Poll>,
    pub poll_closed_at: Option<i64>,
    pub handover: Option<Value>,
    pub attribution: Vec<Vec<String>>,
    pub entities: Value,
    pub deleted: bool,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRecord {
    pub id: String,
    pub account_id: Option<String>,
    pub blob_hash: Option<String>,
    pub thumb_blob_hash: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollVoteRecord {
    pub poll_id: String,
    pub account_id: String,
    pub member_id: String,
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostRecord {
    pub id: String,
    pub account_id: String,
    pub visibility: Value,
    pub quote_post_id: Option<String>,
    pub poll: Option<Poll>,
    pub poll_closed_at: Option<i64>,
    pub deleted: bool,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
    pub attachments: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRelationshipRecord {
    pub id: String,
    pub account_id: String,
    pub from_member_id: Option<String>,
    pub to_kind: Option<String>,
    pub to_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowRecord {
    pub id: String,
    pub follower_account_id: String,
    pub target_account_id: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketRecord {
    pub id: String,
    pub account_id: String,
    pub deleted: bool,
    pub members: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmojiRecord {
    pub id: String,
    pub name: String,
    pub blob_hash: Option<String>,
    pub deleted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRecord {
    pub id: String,
    pub account_id: String,
    pub name: Option<String>,
    pub display_name: Option<String>,
    pub visibility: Value,
    pub field_visibility: Value,
    pub avatar_blob: Option<String>,
    pub banner_blob: Option<String>,
    pub is_self: bool,
    pub archived: bool,
    pub deleted: bool,
    pub handles: Vec<String>,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberGroupRecord {
    pub id: String,
    pub account_id: String,
    pub kind: Option<String>,
    pub parent_id: Option<String>,
    pub effective_parent_id: Option<String>,
    pub visibility: Value,
    pub avatar_blob: Option<String>,
    pub deleted: bool,
    pub created_by: Option<String>,
    pub deleted_by: Option<String>,
    pub present_members: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefEntry {
    pub account_id: String,
    pub device_id: String,
    pub key: String,
    pub value: Value,
    pub hlc: Hlc,
    /// Server `received_at` when this pref won LWW, used for D-131 `share_reads` cutoff.
    pub received_at: i64,
    /// The winning op's id: §3.6's equal-clock tie-break against the stable bridge (`pref.op_id`,
    /// migration 0044), as the server loader reads it (R2a2).
    #[serde(default)]
    pub op_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadMarkRecord {
    pub account_id: String,
    pub channel_id: String,
    pub last_read_message_at: i64,
    pub last_read_message_id: String,
    pub hlc: Hlc,
    pub received_at: i64,
}

/// Complete pure access state reconstructed from the op log and non-op facts (§3.1–§3.2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct World {
    pub ops: Vec<Op>,
    pub facts: Facts,
    pub seen_ops: BTreeMap<String, Op>,
    pub erased: BTreeMap<String, ErasedRecord>,
    pub accounts: BTreeMap<String, AccountRecord>,
    entity_first_scope: BTreeMap<(String, String), String>,
    pub entity_ops: BTreeMap<(String, String), Vec<Op>>,
    pub spaces: BTreeMap<String, SpaceRecord>,
    pub channels: BTreeMap<String, ChannelRecord>,
    pub messages: BTreeMap<String, MessageRecord>,
    pub attachments: BTreeMap<String, AttachmentRecord>,
    pub polls_votes: BTreeMap<String, Vec<PollVoteRecord>>,
    pub posts: BTreeMap<String, PostRecord>,
    pub follows: BTreeMap<String, FollowRecord>,
    pub buckets: BTreeMap<String, BucketRecord>,
    pub emojis: BTreeMap<String, EmojiRecord>,
    pub members: BTreeMap<String, MemberRecord>,
    pub member_groups: BTreeMap<String, MemberGroupRecord>,
    pub states: BTreeMap<String, bool>,
    pub fields: BTreeMap<String, String>,
    /// A relationship type id → the account that owns it (D-119, as `fields`).
    pub relationship_types: BTreeMap<String, String>,
    pub relationships: BTreeMap<String, ProfileRelationshipRecord>,
    pub prefs: BTreeMap<(String, String, String), PrefEntry>,
    pub read_marks: BTreeMap<(String, String), ReadMarkRecord>,
    pub reaction_present: BTreeMap<(String, String, String), bool>,
    pub message_attachments: BTreeMap<String, Vec<String>>,
    pub post_attachments: BTreeMap<String, Vec<String>>,
    /// Raw front ops per account in server order (`front.*`) for time-indexed front evaluation.
    pub front_ops_by_account: BTreeMap<String, Vec<Op>>,
    /// Per-account switch-on times for `share_reads` (earliest received_at of current `true` stretch).
    pub share_reads_since: BTreeMap<String, Option<i64>>,
    /// Identity configs built from projected state per account (`config` parts).
    pub identity_configs: BTreeMap<String, Config>,
    /// Created remap ids (`remap.create`), for §3.2's immutability check.
    pub remaps: BTreeSet<String>,
    /// Stage 1's key state (E2a): applied roots, key devices and recovery keys folded from the
    /// accepted `key.*` ops the server admitted ([`Facts::key_records_after_seq`]) by the server's
    /// projection rule, plus the registered devices of [`Facts::devices`]; read by the shared
    /// `keys::records` checks and the `seal1` gate.
    pub keys: crate::keys::records::KeyBook,
    /// Per-account held ledgers when `ident3` held evidence is active (`from_log_with_evidence`).
    pub held_ledgers: BTreeMap<String, identity::held::Ledger>,
}

/// Optional held-evidence inputs for [`World::from_log_with_evidence`] (I2a2a, D-544).
#[derive(Clone, Debug, Default)]
pub struct HeldInputs {
    pub ident3_enabled: bool,
    /// Capabilities that are on beside the release's own, for a server that rehearses the release that turns them on.
    pub next_caps: &'static [&'static str],
    pub evidence: BTreeMap<String, identity::held::Evidence>,
    pub unproven: BTreeSet<String>,
    pub erase_fence_seq: i64,
}

impl World {
    /// Reconstruct the complete access world strictly from accepted ops (server order) and `facts`.
    pub fn from_log(ops: &[Op], facts: &Facts) -> Self {
        Self::from_log_with_evidence(ops, facts, &HeldInputs::default())
    }

    /// Reconstruct the complete access world with held-evidence inputs (`Evidence`, `unproven`,
    /// `erase_fence_seq`) so differential tests evaluate identical held lineage and masked fronts.
    pub fn from_log_with_evidence(ops: &[Op], facts: &Facts, held: &HeldInputs) -> Self {
        let mut w = Self { ops: ops.to_vec(), facts: facts.clone(), ..Self::default() };
        // Seed initial account records from facts (before account.set ops merge).
        for (id, acc) in &facts.accounts {
            w.accounts.insert(id.clone(), acc.clone());
        }
        let ordered = order_server_ops(ops, facts);
        let valid_ops: Vec<&Op> =
            ordered.iter().copied().filter(|o| !super::is_purged_op(o) && op::validate(o).is_ok()).collect();
        let proj = project(valid_ops.iter().copied());

        w.record_op_index(&ordered, facts);
        w.load_keys(&valid_ops, facts);
        w.load_accounts_and_identity_base(&proj, &valid_ops);
        // (tombstones too: `needs_for` knows which of them still count)
        w.load_needs(&ordered, held);
        w.load_spaces(&proj, &valid_ops, facts);
        w.load_channels_and_guest_grants(&proj, &ordered, facts);
        w.load_messages_and_attachments(&proj, &valid_ops, facts);
        w.load_social_and_posts(&proj, &valid_ops);
        w.load_prefs_and_reads(&valid_ops, facts);
        w.load_front_ops(&valid_ops);
        if held.ident3_enabled {
            w.load_held_ledgers(&ordered, held);
        }
        w.build_identity_configs(&proj);
        w
    }

    fn load_held_ledgers(&mut self, ordered: &[&Op], held: &HeldInputs) {
        let mut by_account: BTreeMap<String, Vec<Op>> = BTreeMap::new();
        for &o in ordered {
            if let Some(acct) = o.scope.strip_prefix("account:") {
                by_account.entry(acct.to_string()).or_default().push(o.clone());
            }
        }
        let mut acct_ids: BTreeSet<String> = self.accounts.keys().cloned().collect();
        acct_ids.extend(by_account.keys().cloned());
        acct_ids.extend(held.evidence.keys().cloned());
        for acct in acct_ids {
            if acct.is_empty() {
                continue;
            }
            let acct_ops = by_account.get(&acct).map(Vec::as_slice).unwrap_or(&[]);
            let mut ev = held.evidence.get(&acct).cloned().unwrap_or_default();
            ev.erase_fence_seq = ev.erase_fence_seq.max(held.erase_fence_seq);
            let ledger = match identity::held::restore_evidence(&acct, acct_ops, &ev, &held.unproven) {
                Ok(l) => l,
                Err(_) => {
                    let q = identity::held::Evidence {
                        erase_fence_seq: ev.erase_fence_seq,
                        quarantined: true,
                        ..Default::default()
                    };
                    identity::held::fold_with_unproven(&acct, acct_ops, &q, &held.unproven)
                }
            };
            if ledger.t_held.is_some() || ledger.quarantined {
                self.held_ledgers.insert(acct, ledger);
            }
        }
    }

    pub fn received_at(&self, op: &Op) -> i64 {
        op_received_at(op, &self.facts)
    }

    /// Reconstruct recorded front system at committed server time `now` (§3.2, matching
    /// `identity_load::presence`).
    pub fn front_current_at(&self, account: &str, now: i64) -> Current {
        let ledger = self.held_ledgers.get(account);
        let ops: Vec<&Op> = self
            .front_ops_by_account
            .get(account)
            .into_iter()
            .flatten()
            .filter(|o| op_received_at(o, &self.facts) <= now)
            .collect();
        let has_named = ops.iter().any(|o| matches!(o.kind.as_str(), "front.define" | "front.layer" | "front.change"));
        if has_named {
            let later = ops.iter().any(|o| o.time() > now);
            let chosen: Vec<&Op> = if later { ops.into_iter().filter(|o| o.time() <= now).collect() } else { ops };
            return match ledger {
                Some(l) => Index::from_ops_masked(account, chosen, &l.mask, l.through).current,
                None => Index::from_ops(account, chosen).current,
            };
        }
        let front_ops: Vec<FrontOp> = model::dedupe(ops)
            .into_iter()
            .filter(|o| ledger.is_none_or(|l| !l.mask.out.contains(&o.id)))
            .filter_map(|o| FrontOp::from_op(o).ok())
            .collect();
        let folded = front::fold(&front_ops);
        let entries: Vec<Presence> = folded
            .intervals
            .iter()
            .filter(|i| i.start_at <= now && i.end_at.is_none_or(|e| e > now))
            .map(|i| Presence {
                subject_type: i.subject_type,
                subject_id: i.subject_id.clone(),
                layer_id: match i.level {
                    FrontLevel::Front => "front".into(),
                    FrontLevel::Cocon => "cocon".into(),
                    FrontLevel::Present => "present".into(),
                },
                is_primary: i.is_primary,
            })
            .collect();
        let system = System::legacy(account, entries);
        Current { resolved: system.resolve(), system }
    }

    /// Resolve identity stages 1..3 for `account` at `now` (`identity::resolve`).
    pub fn resolve_identity(&self, account: &str, now: i64) -> Option<identity::Resolution> {
        let cfg = self.identity_configs.get(account)?;
        let current = self.front_current_at(account, now);
        let moment = identity::Moment { at: now, presence: &current, reader: None };
        Some(identity::resolve(cfg, &moment))
    }

    /// Build `Chats` map for an account as seen from projected channels and spaces.
    pub fn chats_for(&self, _account: &str) -> Chats {
        let mut chats = BTreeMap::new();
        for (id, ch) in &self.channels {
            let space_kind = ch.space_id.as_deref().and_then(|sid| self.spaces.get(sid));
            let space_deleted = space_kind.is_some_and(|s| s.deleted);
            // D-463: an erased parent keeps its channel in the structural tombstone, so the thread
            // keeps its parent chat for stage 4 as it does for the chain (1a review r3)
            let parent_ch = ch.parent_message_id.as_deref().and_then(|pm| {
                self.messages
                    .get(pm)
                    .and_then(|m| m.channel_id.clone())
                    .or_else(|| self.erased.get(pm).and_then(|e| e.channel_id.clone()))
            });
            let listed = parse_listed_member_ids(ch.member_ids.as_ref());
            let kind = match ch.kind.as_deref() {
                Some("thread") => ChannelKind::Thread,
                Some("member_dm") => ChannelKind::MemberDm,
                Some("text") | None => ChannelKind::Text,
                Some(_) => ChannelKind::Other,
            };
            let skind = match space_kind.and_then(|s| s.kind.as_deref()) {
                Some("dm") => SpaceKind::Dm,
                Some("shared") => SpaceKind::Shared,
                Some("internal") | None => SpaceKind::Internal,
                Some(_) => SpaceKind::Other,
            };
            let archived = ch.archived;
            // Notice: deleted space or deleted channel closes in `Chats` too for stage 4 G7 checks.
            let deleted = ch.deleted || space_deleted;
            chats.insert(
                id.clone(),
                Chat {
                    id: id.clone(),
                    kind,
                    space: skind,
                    listed,
                    thread_parent_channel: parent_ch,
                    archived,
                    deleted,
                },
            );
        }
        chats
    }

    /// Clear-chat cutoff (`chat_hidden:<channel>`, D-097) for an account/channel.
    pub fn clear_cutoff(&self, account: &str, channel: &str) -> Option<i64> {
        let key = format!("chat_hidden:{channel}");
        self.prefs.get(&(account.to_string(), String::new(), key)).and_then(|e| e.value.as_i64())
    }

    /// Opt-in share flag (`share_typing`, `share_reads`).
    pub fn share_flag(&self, account: &str, key: &str) -> bool {
        self.prefs.get(&(account.to_string(), String::new(), key.to_string())).and_then(|e| e.value.as_bool())
            == Some(true)
    }

    /// Whether an account withholds member names in `space` (`space.set_sharing.member_names = false`).
    pub fn names_hidden(&self, account: &str, space: &str) -> bool {
        self.spaces
            .get(space)
            .and_then(|s| s.sharing.get(account))
            .and_then(|m| m.get("member_names"))
            .and_then(Value::as_bool)
            == Some(false)
    }

    /// G0 shape for a message's stored audience (`ACCESS.md` 2.4, D-446): unset (the legacy public
    /// default) or one of the three modes the model writes. A row with any other value is damaged and
    /// fails closed like one never seen, so no reader may differ on it for another reason (own
    /// content, history) and no drift entry may excuse that difference (1a review r4 high 4).
    pub fn message_visibility_valid(&self, mid: &str) -> bool {
        self.messages.get(mid).is_some_and(|m| valid_message_visibility(m.visibility.as_ref()))
    }

    /// Shown display name for an account ("@handle" or display_name or "Someone").
    pub fn account_shown_name(&self, account: &str) -> String {
        let Some(acc) = self.accounts.get(account) else { return "Someone".into() };
        acc.display_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .or_else(|| acc.handle.as_deref().filter(|s| !s.trim().is_empty()).map(|h| format!("@{h}")))
            .unwrap_or_else(|| "Someone".into())
    }

    /// Shown display name for a member (display_name else name).
    pub fn member_shown_name(&self, member: &str) -> Option<String> {
        let m = self.members.get(member)?;
        m.display_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| m.name.as_deref().filter(|s| !s.trim().is_empty()))
            .map(str::to_string)
    }
}

impl World {
    /// Scope of the first op on this row. Callers with an op use its catalogue home table.
    pub(super) fn first_scope(&self, table: &str, id: &str) -> Option<&str> {
        self.entity_first_scope.get(&(table.to_string(), id.to_string())).map(String::as_str)
    }

    fn record_first_scope(&mut self, spec: &op::KindSpec, id: &str, scope: &str) {
        if let Some(table) = op::home_table(spec) {
            self.entity_first_scope.entry((table.to_string(), id.to_string())).or_insert_with(|| scope.to_string());
        }
    }

    fn state_ids_in_account(&self, account: &str) -> impl Iterator<Item = &String> {
        let scope = format!("account:{account}");
        self.entity_first_scope
            .iter()
            .filter_map(move |((table, id), first)| (table == "custom_state" && *first == scope).then_some(id))
    }

    fn load_keys(&mut self, valid_ops: &[&Op], facts: &Facts) {
        for (id, d) in &facts.devices {
            let seal = d.seal_alg.clone().zip(d.seal_key.clone());
            self.keys.devices.insert(
                id.clone(),
                crate::keys::records::DeviceView { account: d.account_id.clone(), active: d.active, seal },
            );
        }
        for o in valid_ops {
            // a record stored before the checks existed never counts (the server's admission line)
            if crate::keys::records::is_key_record(&o.kind)
                && facts.key_record_admitted(o)
                && let Some(account) = o.scope.strip_prefix("account:")
            {
                self.keys.apply(account, &o.kind, &o.payload);
            }
        }
    }

    fn record_op_index(&mut self, ordered: &[&Op], facts: &Facts) {
        for &o in ordered {
            self.seen_ops.insert(o.id.clone(), o.clone());
            if super::is_purged_op(o) {
                if let Some(eid) = o.entity() {
                    if let Some(spec) = op::spec(&o.kind) {
                        self.record_first_scope(spec, eid, &o.scope);
                    }
                    let kind = infer_erased_kind(&o.kind);
                    let entry = self.erased.entry(eid.to_string()).or_insert_with(|| ErasedRecord {
                        id: eid.to_string(),
                        kind,
                        account_id: o.account_id.clone(),
                        received_at: Some(op_received_at(o, facts)),
                        occurred_at: Some(o.occurred_at.unwrap_or_else(|| o.time())),
                        channel_id: o.payload.get("channel_id").and_then(Value::as_str).map(str::to_string),
                        visibility: o.payload.get("visibility").cloned(),
                    });
                    if entry.channel_id.is_none() {
                        entry.channel_id = o.payload.get("channel_id").and_then(Value::as_str).map(str::to_string);
                    }
                    if entry.visibility.is_none() {
                        entry.visibility = o.payload.get("visibility").cloned();
                    }
                    if entry.account_id.is_none() {
                        entry.account_id = o.account_id.clone();
                    }
                }
                continue;
            }
            let Ok(op::Known::Yes(spec)) = op::validate(o) else { continue };
            if let Some(eid) = o.entity() {
                self.record_first_scope(spec, eid, &o.scope);
                self.entity_ops.entry((spec.table.to_string(), eid.to_string())).or_default().push(o.clone());
            }
        }
        // Merge any explicit purged records from Facts and strip erased items if later live ops don't exist.
        for (id, pf) in &facts.purged {
            self.erased.entry(id.clone()).or_insert_with(|| ErasedRecord {
                id: id.clone(),
                kind: pf.kind,
                account_id: pf.account_id.clone(),
                received_at: pf.received_at,
                occurred_at: pf.occurred_at,
                channel_id: pf.channel_id.clone(),
                visibility: pf.visibility.clone(),
            });
        }
        // Only treat an id as erased if it has no surviving live projection ops in valid entity_ops
        let live_entities: BTreeSet<String> = self.entity_ops.keys().map(|(_, id)| id.clone()).collect();
        self.erased.retain(|id, _| !live_entities.contains(id));
    }

    /// What each account needs of its devices (IDENTITY §11.1), under the release's capabilities, `ident3` where
    /// held review runs, and those that are rehearsed.
    fn load_needs(&mut self, ordered: &[&Op], held: &HeldInputs) {
        let mut enabled = crate::sync::ENABLED_CAPS_FOR_RELEASE.to_vec();
        let ident3 = held.ident3_enabled.then_some(crate::sync::CAP_IDENT3);
        for cap in ident3.into_iter().chain(held.next_caps.iter().copied()) {
            if !enabled.contains(&cap) {
                enabled.push(cap);
            }
        }
        let mut ops_by_account: BTreeMap<String, Vec<&Op>> = BTreeMap::new();
        for &o in ordered {
            if let Some(acct) = o.scope.strip_prefix("account:")
                && (!o.kind.starts_with("key.") || self.facts.key_record_admitted(o))
            {
                ops_by_account.entry(acct.to_string()).or_default().push(o);
            }
        }
        for (acct, acct_ops) in ops_by_account {
            let derived = crate::sync::needs_for(acct_ops, &enabled);
            if derived.is_empty() {
                continue;
            }
            let acc = self.accounts.entry(acct.clone()).or_insert_with(|| AccountRecord {
                id: acct,
                kind: "system".into(),
                exists: true,
                ..AccountRecord::default()
            });
            for cap in derived {
                if !acc.needs.iter().any(|n| n == &cap) {
                    acc.needs.push(cap);
                }
            }
            acc.needs.sort();
        }
    }

    fn load_accounts_and_identity_base(&mut self, proj: &model::Projection, valid_ops: &[&Op]) {
        if let Some(rows) = proj.rows.get("account") {
            for (id, row) in rows {
                let acc = self.accounts.entry(id.clone()).or_insert_with(|| AccountRecord {
                    id: id.clone(),
                    kind: "system".into(),
                    exists: true,
                    ..AccountRecord::default()
                });
                if let Some(k) = row.fields.get("kind").and_then(Value::as_str) {
                    acc.kind = k.to_string();
                }
                if let Some(h) = row.fields.get("handle").and_then(Value::as_str) {
                    acc.handle = Some(h.to_string());
                }
                if let Some(d) = row.fields.get("display_name").and_then(Value::as_str) {
                    acc.display_name = Some(d.to_string());
                }
                if row.fields.contains_key("avatar_blob") {
                    acc.avatar_blob = row.fields.get("avatar_blob").and_then(Value::as_str).map(str::to_string);
                }
            }
        }
        for &o in valid_ops {
            if o.kind == "remap.create"
                && let Some(id) = o.entity()
            {
                self.remaps.insert(id.to_string());
            }
        }
        for (id, row) in proj.rows.get("member").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let account_id = self
                .first_scope("member", id)
                .and_then(|s| s.strip_prefix("account:"))
                .map(str::to_string)
                .or_else(|| row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let handles = row
                .fields
                .get("handles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            self.members.insert(
                id.clone(),
                MemberRecord {
                    id: id.clone(),
                    account_id,
                    name: row.fields.get("name").and_then(Value::as_str).map(str::to_string),
                    display_name: row.fields.get("display_name").and_then(Value::as_str).map(str::to_string),
                    visibility: row.fields.get("visibility").cloned().unwrap_or(Value::Null),
                    field_visibility: row.fields.get("field_visibility").cloned().unwrap_or(Value::Null),
                    avatar_blob: row.fields.get("avatar_blob").and_then(Value::as_str).map(str::to_string),
                    banner_blob: row.fields.get("banner_blob").and_then(Value::as_str).map(str::to_string),
                    is_self: row.fields.get("is_self").and_then(Value::as_bool) == Some(true),
                    archived: row.fields.get("archived_at").is_some_and(|v| !v.is_null()),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    handles,
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                },
            );
        }
        // Group membership sets
        let group_sets = proj.sets.get("group_membership");
        for (id, row) in proj.rows.get("member_group").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let account_id = self
                .first_scope("member_group", id)
                .and_then(|s| s.strip_prefix("account:"))
                .map(str::to_string)
                .or_else(|| row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let mut present_members = BTreeSet::new();
            for (elem_key, &is_present) in group_sets.into_iter().flatten() {
                if is_present
                    && let Some((gid, payload_json)) = elem_key.split_once('|')
                    && gid == id
                    && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(payload_json)
                    && let Some(mid) = map.get("member_id").and_then(Value::as_str)
                {
                    present_members.insert(mid.to_string());
                }
            }
            self.member_groups.insert(
                id.clone(),
                MemberGroupRecord {
                    id: id.clone(),
                    account_id,
                    kind: row.fields.get("kind").and_then(Value::as_str).map(str::to_string),
                    parent_id: row.fields.get("parent_id").and_then(Value::as_str).map(str::to_string),
                    effective_parent_id: None,
                    visibility: row.fields.get("visibility").cloned().unwrap_or(Value::Null),
                    avatar_blob: row.fields.get("avatar_blob").and_then(Value::as_str).map(str::to_string),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                    present_members,
                },
            );
        }
        self.compute_effective_group_parents();
        for (id, row) in proj.rows.get("custom_state").into_iter().flatten() {
            if row.exists {
                self.states.insert(id.clone(), row.fields.get("deleted_at").is_some_and(|v| !v.is_null()));
            }
        }
        for (id, row) in proj.rows.get("field_def").into_iter().flatten() {
            if row.exists {
                let acct = self
                    .first_scope("field_def", id)
                    .and_then(|s| s.strip_prefix("account:"))
                    .unwrap_or("")
                    .to_string();
                self.fields.insert(id.clone(), acct);
            }
        }
        for (id, row) in proj.rows.get("relationship_type").into_iter().flatten() {
            if row.exists {
                let acct = self
                    .first_scope("relationship_type", id)
                    .and_then(|s| s.strip_prefix("account:"))
                    .unwrap_or("")
                    .to_string();
                self.relationship_types.insert(id.clone(), acct);
            }
        }
        for (id, row) in proj.rows.get("custom_emoji").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            self.emojis.insert(
                id.clone(),
                EmojiRecord {
                    id: id.clone(),
                    name: row.fields.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    blob_hash: row.fields.get("blob_hash").and_then(Value::as_str).map(str::to_string),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                },
            );
        }
        let _ = valid_ops;
    }

    fn compute_effective_group_parents(&mut self) {
        let mut by_acct: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (id, g) in &self.member_groups {
            by_acct.entry(g.account_id.clone()).or_default().push(id.clone());
        }
        for (_acct, ids) in by_acct {
            for id in &ids {
                let mut cur = id.clone();
                let mut seen = BTreeSet::from([cur.clone()]);
                let mut parent = self.member_groups.get(&cur).and_then(|g| g.parent_id.clone());
                let valid = loop {
                    match parent {
                        None => break self.member_groups.get(id).and_then(|g| g.parent_id.clone()),
                        Some(ref p) => {
                            if !seen.insert(p.clone()) {
                                break None;
                            }
                            let Some(pg) = self.member_groups.get(p) else { break None };
                            if pg.deleted {
                                break None;
                            }
                            cur = p.clone();
                            parent = pg.parent_id.clone();
                        }
                    }
                };
                if let Some(g) = self.member_groups.get_mut(id) {
                    g.effective_parent_id = valid;
                }
            }
        }
    }

    fn load_spaces(&mut self, proj: &model::Projection, valid_ops: &[&Op], facts: &Facts) {
        for (id, row) in proj.rows.get("space").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let owner = row.fields.get("created_by_account_id").and_then(Value::as_str).unwrap_or("").to_string();
            self.spaces.insert(
                id.clone(),
                SpaceRecord {
                    id: id.clone(),
                    owner,
                    kind: row.fields.get("kind").and_then(Value::as_str).map(str::to_string),
                    name: row.fields.get("name").and_then(Value::as_str).map(str::to_string),
                    icon: row.fields.get("icon").and_then(Value::as_str).map(str::to_string),
                    color: row.fields.get("color").and_then(Value::as_str).map(str::to_string),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    roles: row.fields.get("roles").cloned().unwrap_or(Value::Null),
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                    members: BTreeMap::new(),
                    perms: BTreeMap::new(),
                    sharing: BTreeMap::new(),
                },
            );
        }
        // Join history uses server receipt times (D-160); roles come from the core projection.
        let mut join_leave_ops: BTreeMap<(String, String), Vec<&Op>> = BTreeMap::new();
        for &o in valid_ops {
            let Some(sid) = o.entity() else { continue };
            match o.kind.as_str() {
                "space.join" | "space.leave" => {
                    if let Some(acct) = o.payload.get("account_id").and_then(Value::as_str) {
                        join_leave_ops.entry((sid.to_string(), acct.to_string())).or_default().push(o);
                    }
                }
                "space.set_permission" => {
                    if let (Some(tt), Some(tid)) = (
                        o.payload.get("target_type").and_then(Value::as_str),
                        o.payload.get("target_id").and_then(Value::as_str),
                    ) && let Some(sp) = self.spaces.get_mut(sid)
                    {
                        let ov = sp.perms.entry((tt.to_string(), tid.to_string())).or_default();
                        if ov.hlc == Hlc::default() || o.hlc > ov.hlc {
                            ov.allow = super::perm_list(o.payload.get("allow"));
                            ov.deny = super::perm_list(o.payload.get("deny"));
                            ov.hlc = o.hlc;
                        }
                    }
                }
                "space.set_sharing" => {
                    if let Some(acct) = o.account_id.as_deref()
                        && let Some(sp) = self.spaces.get_mut(sid)
                        && let Some(obj) = o.payload_obj()
                    {
                        // Read LWW from sorted deduped order (`valid_ops` is server order, so fold via Clocks below or track per-field)
                        let _ = (acct, sp, obj);
                    }
                }
                _ => {}
            }
        }
        // Replay `space.set_sharing` cleanly in HLC order via `model::dedupe`
        let sharing_ops: Vec<&Op> =
            model::dedupe(valid_ops.iter().copied()).into_iter().filter(|o| o.kind == "space.set_sharing").collect();
        let mut sharing_clocks: BTreeMap<(String, String), crate::lww::Clocks> = BTreeMap::new();
        for o in sharing_ops {
            if let (Some(sid), Some(acct), Some(payload)) = (o.entity(), o.account_id.as_deref(), o.payload_obj())
                && let Some(sp) = self.spaces.get_mut(sid)
            {
                let clocks = sharing_clocks.entry((sid.to_string(), acct.to_string())).or_default();
                let filtered: Map<String, Value> = payload
                    .iter()
                    .filter(|(k, _)| op::SHARING_FIELDS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let won = crate::lww::apply_fields(clocks, o.hlc, &filtered);
                let target = sp.sharing.entry(acct.to_string()).or_default();
                for (k, v) in won {
                    target.insert(k, v);
                }
            }
        }
        for ((sid, acct), ops_list) in join_leave_ops {
            let mut elem = SetElem::default();
            for o in &ops_list {
                if o.kind == "space.join" {
                    elem.add(o.hlc);
                } else {
                    elem.remove(o.hlc);
                }
            }
            let is_present = elem.is_present();
            let joined_at = is_present
                .then(|| {
                    ops_list
                        .iter()
                        .filter(|o| o.kind == "space.join" && elem.removed.is_none_or(|r| o.hlc > r))
                        .map(|o| op_received_at(o, facts))
                        .min()
                })
                .flatten();
            if let Some(sp) = self.spaces.get_mut(&sid) {
                let role = is_present.then(|| "member".into());
                sp.members.insert(acct, SpaceMemberRecord { is_present, role, joined_at });
            }
        }
        for (key, row) in proj.rows.get("space_member").into_iter().flatten() {
            let Some((sid, acct)) = key.split_once('|') else { continue };
            if let Some(sp) = self.spaces.get_mut(sid) {
                // A role row can precede the join. Keep it without granting membership or a floor.
                let member = sp.members.entry(acct.to_string()).or_default();
                if let Some(role) = row.fields.get("role").and_then(Value::as_str) {
                    member.role = Some(role.to_string());
                }
            }
        }
    }

    fn load_channels_and_guest_grants(&mut self, proj: &model::Projection, ordered: &[&Op], facts: &Facts) {
        for (id, row) in proj.rows.get("channel").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            self.channels.insert(
                id.clone(),
                ChannelRecord {
                    id: id.clone(),
                    space_id: row.fields.get("space_id").and_then(Value::as_str).map(str::to_string),
                    kind: row.fields.get("kind").and_then(Value::as_str).map(str::to_string),
                    name: row.fields.get("name").and_then(Value::as_str).map(str::to_string),
                    icon: row.fields.get("icon").and_then(Value::as_str).map(str::to_string),
                    color: row.fields.get("color").and_then(Value::as_str).map(str::to_string),
                    avatar_blob: row.fields.get("avatar_blob").and_then(Value::as_str).map(str::to_string),
                    special: row.fields.get("special").and_then(Value::as_str).map(str::to_string),
                    parent_message_id: row.fields.get("parent_message_id").and_then(Value::as_str).map(str::to_string),
                    member_ids: row.fields.get("member_ids").cloned(),
                    archived: row.fields.get("archived_at").is_some_and(|v| !v.is_null()),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                    perms: BTreeMap::new(),
                    guest_grants: BTreeMap::new(),
                },
            );
        }
        // Apply `channel.set_permission` in server order so `let_in_at` follows §4.4 D-454 literally
        for &o in ordered {
            if super::is_purged_op(o) || o.kind != "channel.set_permission" || op::validate(o).is_err() {
                continue;
            }
            let Some(cid) = o.entity() else { continue };
            let Some(ch) = self.channels.get_mut(cid) else { continue };
            let (Some(tt), Some(tid)) = (
                o.payload.get("target_type").and_then(Value::as_str),
                o.payload.get("target_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            let key = (tt.to_string(), tid.to_string());
            let prev = ch.perms.get(&key);
            let is_newer = prev.is_none_or(|p| o.hlc > p.hlc);
            if !is_newer {
                continue;
            }
            let was_view = prev.is_some_and(|p| p.allow.contains("view") && !p.deny.contains("view"));
            let allow = super::perm_list(o.payload.get("allow"));
            let deny = super::perm_list(o.payload.get("deny"));
            let now_view = allow.contains("view") && !deny.contains("view");
            let now_history = allow.contains("history") && !deny.contains("history");
            if tt == "account" {
                let grant = ch.guest_grants.entry(tid.to_string()).or_default();
                if !was_view && now_view {
                    grant.let_in_at = Some(op_received_at(o, facts));
                } else if was_view && !now_view {
                    grant.let_in_at = None;
                }
                grant.history = now_history;
            }
            ch.perms.insert(key, PermOverride { allow, deny, hlc: o.hlc });
        }
    }

    fn load_messages_and_attachments(&mut self, proj: &model::Projection, valid_ops: &[&Op], facts: &Facts) {
        let mut msg_received_at: BTreeMap<String, i64> = BTreeMap::new();
        for &o in valid_ops {
            if matches!(o.kind.as_str(), "message.send" | "message.forward")
                && let Some(mid) = o.entity()
            {
                msg_received_at.entry(mid.to_string()).or_insert_with(|| op_received_at(o, facts));
            }
        }
        let poll_closes = proj.rows.get("poll_close");
        for (id, row) in proj.rows.get("message").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let atts: Vec<String> = row
                .fields
                .get("attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            self.message_attachments.insert(id.clone(), atts.clone());
            let poll = row.fields.get("poll").and_then(poll::definition);
            let poll_closed_at =
                poll_closes.and_then(|m| m.get(id)).and_then(|r| r.fields.get("closed_at")).and_then(Value::as_i64);
            let attribution = message_attribution(&row.fields);
            self.messages.insert(
                id.clone(),
                MessageRecord {
                    id: id.clone(),
                    channel_id: row.fields.get("channel_id").and_then(Value::as_str).map(str::to_string),
                    account_id: row.fields.get("account_id").and_then(Value::as_str).map(str::to_string),
                    occurred_at: row.fields.get("occurred_at").and_then(Value::as_i64).unwrap_or(0),
                    received_at: msg_received_at.get(id).copied(),
                    visibility: row.fields.get("visibility").cloned(),
                    attachments: atts,
                    text: row.fields.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
                    reply_to: row.fields.get("reply_to").and_then(Value::as_str).map(str::to_string),
                    forward_of_id: row.fields.get("forward_of_id").and_then(Value::as_str).map(str::to_string),
                    poll,
                    poll_closed_at,
                    handover: row.fields.get("handover").cloned(),
                    attribution,
                    entities: row.fields.get("entities").cloned().unwrap_or(Value::Null),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                },
            );
        }
        for (id, row) in proj.rows.get("attachment").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let owner = row
                .fields
                .get("account_id")
                .or_else(|| row.fields.get("created_by_account_id"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| {
                    self.first_scope("attachment", id).and_then(|s| s.strip_prefix("account:")).map(str::to_string)
                });
            self.attachments.insert(
                id.clone(),
                AttachmentRecord {
                    id: id.clone(),
                    account_id: owner,
                    blob_hash: row.fields.get("blob_hash").and_then(Value::as_str).map(str::to_string),
                    thumb_blob_hash: row.fields.get("thumb_blob_hash").and_then(Value::as_str).map(str::to_string),
                },
            );
        }
        // Poll votes (`poll_vote` table keyed `<poll_id>|<member_id>`)
        for (key, row) in proj.rows.get("poll_vote").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let Some((poll_id, member_id)) = key.split_once('|') else { continue };
            let acct = self.members.get(member_id).map(|m| m.account_id.clone()).unwrap_or_default();
            let choices = row.fields.get("choices").and_then(poll::choices).unwrap_or_default();
            self.polls_votes.entry(poll_id.to_string()).or_default().push(PollVoteRecord {
                poll_id: poll_id.to_string(),
                account_id: acct,
                member_id: member_id.to_string(),
                choices,
            });
        }
        // Reactions (`reaction` set elements)
        for (key, &is_present) in proj.sets.get("reaction").into_iter().flatten() {
            if let Some((target_id, payload_json)) = key.split_once('|')
                && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(payload_json)
            {
                let member = map.get("member_id").and_then(Value::as_str).unwrap_or("").to_string();
                let emoji = map.get("emoji").and_then(Value::as_str).unwrap_or("").to_string();
                self.reaction_present.insert((target_id.to_string(), member, emoji), is_present);
            }
        }
    }

    fn load_social_and_posts(&mut self, proj: &model::Projection, _valid_ops: &[&Op]) {
        for (id, row) in proj.rows.get("follow").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let target =
                self.first_scope("follow", id).and_then(|s| s.strip_prefix("account:")).unwrap_or("").to_string();
            self.follows.insert(
                id.clone(),
                FollowRecord {
                    id: id.clone(),
                    follower_account_id: row
                        .fields
                        .get("follower_account_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    target_account_id: target,
                    status: row.fields.get("status").and_then(Value::as_str).unwrap_or("").to_string(),
                },
            );
        }
        let bucket_sets = proj.sets.get("bucket_assignment");
        for (id, row) in proj.rows.get("bucket").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let account_id =
                self.first_scope("bucket", id).and_then(|s| s.strip_prefix("account:")).unwrap_or("").to_string();
            let mut members = BTreeSet::new();
            for (elem_key, &is_present) in bucket_sets.into_iter().flatten() {
                if is_present
                    && let Some((bid, payload_json)) = elem_key.split_once('|')
                    && bid == id
                    && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(payload_json)
                    && let Some(follower) = map.get("follower_account_id").and_then(Value::as_str)
                {
                    members.insert(follower.to_string());
                }
            }
            self.buckets.insert(
                id.clone(),
                BucketRecord {
                    id: id.clone(),
                    account_id,
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    members,
                },
            );
        }
        let poll_closes = proj.rows.get("poll_close");
        for (id, row) in proj.rows.get("post").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let atts: Vec<String> = row
                .fields
                .get("attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            self.post_attachments.insert(id.clone(), atts.clone());
            self.posts.insert(
                id.clone(),
                PostRecord {
                    id: id.clone(),
                    account_id: row.fields.get("account_id").and_then(Value::as_str).unwrap_or("").to_string(),
                    visibility: row.fields.get("visibility").cloned().unwrap_or(Value::Null),
                    quote_post_id: row
                        .fields
                        .get("quote")
                        .and_then(|q| q.get("post_id"))
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    poll: row.fields.get("poll").and_then(poll::definition),
                    poll_closed_at: poll_closes
                        .and_then(|m| m.get(id))
                        .and_then(|r| r.fields.get("closed_at"))
                        .and_then(Value::as_i64),
                    deleted: row.fields.get("deleted_at").is_some_and(|v| !v.is_null()),
                    created_by: row.fields.get("created_by_account_id").and_then(Value::as_str).map(str::to_string),
                    deleted_by: row.fields.get("deleted_by_account_id").and_then(Value::as_str).map(str::to_string),
                    attachments: atts,
                },
            );
        }
        for (id, row) in proj.rows.get("relationship").into_iter().flatten() {
            if !row.exists {
                continue;
            }
            let account_id =
                self.first_scope("relationship", id).and_then(|s| s.strip_prefix("account:")).unwrap_or("").to_string();
            self.relationships.insert(
                id.clone(),
                ProfileRelationshipRecord {
                    id: id.clone(),
                    account_id,
                    from_member_id: row.fields.get("from_member_id").and_then(Value::as_str).map(str::to_string),
                    to_kind: row.fields.get("to_kind").and_then(Value::as_str).map(str::to_string),
                    to_id: row.fields.get("to_id").and_then(Value::as_str).map(str::to_string),
                },
            );
        }
    }

    fn load_prefs_and_reads(&mut self, valid_ops: &[&Op], facts: &Facts) {
        for &o in valid_ops {
            if o.kind == "pref.set" {
                let Some(acct) = o.scope.strip_prefix("account:") else { continue };
                let dev = o.payload.get("device").and_then(Value::as_str).unwrap_or("").to_string();
                let Some(key) = o.payload.get("key").and_then(Value::as_str) else { continue };
                let val = o.payload.get("value").cloned().unwrap_or(Value::Null);
                let rec_at = op_received_at(o, facts);
                let map_key = (acct.to_string(), dev.clone(), key.to_string());
                // Canonical pref LWW (project.rs::lww_beats; model::dedupe + lww::Clocks::wins):
                // the greatest HLC wins, and an equal HLC goes to the smaller op id whatever the
                // arrival order.
                let wins = self
                    .prefs
                    .get(&map_key)
                    .is_none_or(|cur| o.hlc > cur.hlc || (o.hlc == cur.hlc && o.id < cur.op_id));
                if wins {
                    self.prefs.insert(
                        map_key.clone(),
                        PrefEntry {
                            account_id: acct.to_string(),
                            device_id: dev,
                            key: key.to_string(),
                            value: val,
                            hlc: o.hlc,
                            received_at: rec_at,
                            op_id: o.id.clone(),
                        },
                    );
                }
                if key == "share_reads"
                    && let Some(cur) = self.prefs.get(&map_key)
                    && cur.device_id.is_empty()
                {
                    if cur.value.as_bool() == Some(true) {
                        let slot = self.share_reads_since.entry(acct.to_string()).or_insert(Some(rec_at));
                        *slot = Some(slot.map_or(rec_at, |old| old.min(rec_at)));
                    } else {
                        self.share_reads_since.insert(acct.to_string(), None);
                    }
                }
            }
            if matches!(o.kind.as_str(), "read.mark" | "read.set")
                && let (Some(acct), Some(cid), Some(mid)) = (
                    o.scope.strip_prefix("account:"),
                    o.payload.get("channel_id").and_then(Value::as_str),
                    o.payload.get("message_id").and_then(Value::as_str),
                )
            {
                let at = op_received_at(o, facts);
                let msg_at = o.payload.get("message_at").and_then(Value::as_i64).unwrap_or_else(|| o.time());
                let rec = self.read_marks.entry((acct.to_string(), cid.to_string())).or_default();
                if rec.hlc == Hlc::default() || o.hlc > rec.hlc {
                    *rec = ReadMarkRecord {
                        account_id: acct.to_string(),
                        channel_id: cid.to_string(),
                        last_read_message_at: msg_at,
                        last_read_message_id: mid.to_string(),
                        hlc: o.hlc,
                        received_at: at,
                    };
                }
            }
        }
    }

    fn load_front_ops(&mut self, valid_ops: &[&Op]) {
        for &o in valid_ops {
            if o.kind.starts_with("front.")
                && let Some(acct) = o.scope.strip_prefix("account:")
            {
                self.front_ops_by_account.entry(acct.to_string()).or_default().push(o.clone());
            }
        }
    }

    fn build_identity_configs(&mut self, proj: &model::Projection) {
        let canonical = proj.canonical();
        let mut acct_ids: BTreeSet<String> = self.accounts.keys().cloned().collect();
        for m in self.members.values() {
            acct_ids.insert(m.account_id.clone());
        }
        for g in self.member_groups.values() {
            acct_ids.insert(g.account_id.clone());
        }
        for (a, _, _) in self.prefs.keys() {
            acct_ids.insert(a.clone());
        }
        for acct in acct_ids {
            if acct.is_empty() {
                continue;
            }
            let mut prefs = Prefs::default();
            let mut limit = identity::DEFAULT_LIMIT;
            for ((a, d, k), entry) in &self.prefs {
                if a != &acct || !d.is_empty() {
                    continue;
                }
                if k == "chat.hide_private" {
                    prefs.hide_private = entry.value.as_bool() != Some(false);
                } else if k == "identity.fronting_layers" {
                    prefs.fronting_layers = serde_json::from_value(entry.value.clone()).unwrap_or_default();
                } else if k == "identity.limit" {
                    limit = entry.value.as_u64().map(|n| n.clamp(1, 32) as u8).unwrap_or(identity::DEFAULT_LIMIT);
                } else if let Some(member) = k.strip_prefix("member_subsystem:") {
                    prefs.member_subsystem.insert(
                        member.to_string(),
                        (entry.value.as_str().map(str::to_string), entry.hlc, entry.op_id.clone()),
                    );
                } else if let Some(ch) = k.strip_prefix("chat_exclude:") {
                    let ids = entry
                        .value
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    prefs.chat_exclude.insert(ch.to_string(), ids);
                }
            }
            let members: BTreeMap<String, Member> = self
                .members
                .values()
                .filter(|m| m.account_id == acct)
                .map(|m| {
                    (
                        m.id.clone(),
                        Member {
                            id: m.id.clone(),
                            archived: m.archived,
                            deleted: m.deleted,
                            is_self: m.is_self,
                            composition: Vec::new(),
                            visibility: m.visibility.clone(),
                            notify_policy: Default::default(),
                        },
                    )
                })
                .collect();
            let groups: BTreeMap<String, Group> = self
                .member_groups
                .values()
                .filter(|g| g.account_id == acct)
                .map(|g| {
                    (
                        g.id.clone(),
                        Group {
                            id: g.id.clone(),
                            kind: if g.kind.as_deref() == Some("subsystem") {
                                GroupKind::Subsystem
                            } else {
                                GroupKind::Group
                            },
                            parent: g.effective_parent_id.clone(),
                            deleted: g.deleted,
                            visibility: g.visibility.clone(),
                            members: g.present_members.iter().cloned().collect(),
                        },
                    )
                })
                .collect();
            let states: BTreeMap<String, State> = self
                .state_ids_in_account(&acct)
                .filter_map(|sid| {
                    self.states
                        .get(sid)
                        .map(|&deleted| (sid.clone(), State { id: sid.clone(), deleted, composition: Vec::new() }))
                })
                .collect();
            // R2a2: the account's relation types and rows, read as a device reads them
            // (`relations::type_from_fields` / `relation_from_fields`, the server loader's readers)
            // and only this account's: the reference holds every account's rows, a device its own
            let device = identity::device_config(&canonical, &acct);
            let types: BTreeMap<String, RelType> =
                device.types.into_iter().filter(|(id, _)| self.relationship_types.get(id) == Some(&acct)).collect();
            let relations: Vec<Relation> = device
                .relations
                .into_iter()
                .filter(|r| self.relationships.get(&r.id).is_some_and(|row| row.account_id == acct))
                .collect();
            let raw_lineage = identity::lineage::from_projection(proj, &acct);
            let lineage = match self.held_ledgers.get(&acct) {
                Some(l) => l.filter_lineage(raw_lineage),
                None => raw_lineage,
            };
            self.identity_configs.insert(
                acct.clone(),
                Config {
                    time_rules: proj
                        .row("system", &acct)
                        .map(|r| identity::condition::from_fields(&Value::Object(r.fields.clone())))
                        .unwrap_or_default(),
                    account_id: acct,
                    limit,
                    members,
                    groups,
                    states,
                    types,
                    relations,
                    prefs,
                    lineage,
                    ..Config::default()
                },
            );
        }
        // Silence unused import warning for helper types used in future extensions
        let _ = (
            End { role: EndRole::From, kind: EndKind::Member, id: String::new() },
            PERMISSIONS.len(),
            emoji::valid_name,
        );
    }
}

pub(crate) fn op_received_at(op: &Op, facts: &Facts) -> i64 {
    op.received_at.or_else(|| facts.op_meta.get(&op.id).map(|m| m.received_at)).unwrap_or_else(|| op.time())
}

fn order_server_ops<'a>(ops: &'a [Op], facts: &Facts) -> Vec<&'a Op> {
    let mut indexed: Vec<(i64, usize, &'a Op)> = ops
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let seq = o.seq.or_else(|| facts.op_meta.get(&o.id).map(|m| m.seq)).unwrap_or(i as i64 + 1);
            (seq, i, o)
        })
        .collect();
    indexed.sort_by_key(|(seq, i, _)| (*seq, *i));
    indexed.into_iter().map(|(_, _, o)| o).collect()
}

fn infer_erased_kind(kind: &str) -> ErasedKind {
    if kind.starts_with("space.") {
        ErasedKind::Space
    } else if kind.starts_with("channel.") {
        ErasedKind::Channel
    } else if kind.starts_with("attachment.") {
        ErasedKind::Attachment
    } else if kind.starts_with("post.") {
        ErasedKind::Post
    } else if kind.starts_with("message.") {
        ErasedKind::Message
    } else {
        ErasedKind::Op
    }
}

pub(crate) fn parse_listed_member_ids(val: Option<&Value>) -> Result<Vec<String>, Malformed> {
    let Some(val) = val else { return Ok(Vec::new()) };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Value::Array(items) = val else { return Err(Malformed) };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(id) = item.as_str() else { return Err(Malformed) };
        out.push(id.to_string());
    }
    Ok(out)
}
