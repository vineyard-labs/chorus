//! `WriteDenial` and its constructors, sealed in their own module (`ACCESS.md` §2.2, review r9 medium 3): the private
//! `sealed` field means no code outside this module, the rest of `access::write` included, can build a denial with a
//! struct literal, so every refusal goes through [`WriteDenial::standing`], [`WriteDenial::live`] /
//! [`WriteDenial::live_if`] or [`WriteDenial::hold`] and names its class. The §6.5 scan fails on the old unclassified
//! constructors and on a literal anywhere else.

/// The code of `ACCESS.md` §2.3's hold (§2.2: live only), named once so no other module spells it
/// out — the §6.5 scan fails on a retryable answer built anywhere but [`WriteDenial::hold`].
pub(super) const UNKNOWN_PARENT: &str = "unknown_parent";

/// A refusal, or a hold the device retries: what [`super::judge`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteDenial {
    pub code: &'static str,
    pub message: String,
    pub retry_after_ms: Option<i64>,
    sealed: Seal,
}

/// The seal: private to this module, so a `WriteDenial` literal compiles only here
/// (`#[non_exhaustive]` would not stop the rest of the crate).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seal;

/// The gate whose refusal a [`RefusalSite`] is (`ACCESS.md` §2.2): G0 shape and ownership, G1
/// standing and G5's same-space and reference checks are asked again in a restore replay; a site
/// elsewhere in the gate order is live-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Gate {
    G0,
    G1,
    G5,
}

/// Whether a site's refusal stands in both modes (`Standing`) or only in live mode (`Live`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefusalClass {
    Standing(Gate),
    Live,
}

/// Every refusal site on the write path that `ingest` can reach, declared once with its class
/// (`ACCESS.md` §2.2). The macro makes three enums from one list: [`StandingSite`] (the only
/// argument [`WriteDenial::standing`] takes), [`LiveSite`] (the only argument [`WriteDenial::live`]
/// takes) and [`RefusalSite`], the registry of both. A refusal therefore cannot be built without
/// naming its class, and a class mismatch is a type error, not a runtime check. The differential
/// table test iterates [`RefusalSite::ALL`] and needs a row for every variant (an exhaustive
/// `match` in `access_damaged`), so a new site without a replay row does not compile (review r9
/// medium 3); the §6.5 scan fails on a refusal built any other way.
macro_rules! refusal_sites {
(
    standing { $( $s:ident => $gate:ident ),+ $(,)? }
    live { $( $l:ident ),+ $(,)? }
) => {
    /// A refusal site that stands in **both** modes (G0, G1, G5).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum StandingSite {
        $($s),+
    }

    impl StandingSite {
        /// The gate this site's refusal belongs to.
        pub const fn gate(self) -> Gate {
            match self {
                $(StandingSite::$s => Gate::$gate),+
            }
        }
    }

    /// A refusal site a restore replay skips (G2–G4, G6–G8, or a G0 rule the reference also
    /// asks only live).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum LiveSite {
        $($l),+
    }

    /// Every classified site, standing and live: the registry the table test iterates.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum RefusalSite {
        $($s,)+
        $($l),+
    }

    impl RefusalSite {
        /// Every site, in declaration order: the table test's input.
        pub const ALL: &'static [RefusalSite] = &[$(RefusalSite::$s,)+ $(RefusalSite::$l),+];

        /// `ACCESS.md` §2.2's class of this site.
        pub const fn class(self) -> RefusalClass {
            match self {
                $(RefusalSite::$s => RefusalClass::Standing(Gate::$gate),)+
                $(RefusalSite::$l => RefusalClass::Live),+
            }
        }

        /// The site's name, as the table test and the report spell it.
        pub const fn label(self) -> &'static str {
            match self {
                $(RefusalSite::$s => stringify!($s),)+
                $(RefusalSite::$l => stringify!($l)),+
            }
        }
    }
};
}

refusal_sites! {
    standing {
        // ── G0 shape and ownership: asked in live AND in a restore replay (§2.2) ──
        // `op::validate` (`validate_new` live, `validate` in a replay).
        Validate => G0,
        // A speaker of another account (D-119; `owner::foreign_speaker`).
        ForeignSpeaker => G0,
        // Another account's front subject (`owner::foreign_front`).
        FrontOwnership => G0,
        // A relationship's target this account may not open (`profiles::relationship_write_allowed`).
        RelationshipTarget => G0,
        // A handle another account has, or an invalid claim (`handles::refused`; the reference's
        // `check_handle_conflict` asks `handles::valid_claim` too since round 10).
        HandleConflict => G0,
        // A payload id of another account's member, field, attachment or relationship type
        // (`owner::foreign_reference`; the reference's `check_account_entity_refs`).
        ForeignReference => G0,
        // A stage 1 key record's own shape, D-504's algorithm checks first (`keys::shape`,
        // core `keys::records::shape`; ENCRYPTION §4.8, §4.9 "Algorithm checks").
        KeyShape => G0,
        // ── G1 standing: asked in both modes ──
        // The op's scope is not writable/accessible to this session (D-167; `access::scope::can_write`).
        ScopeWritable => G1,
        // A server-only follow kind pushed by a device (`follow.request`, `follow.set_prefs`).
        ServerOnlyFollow => G1,
        // A server-only poll tally pushed by a device (`message.poll_tally`, `post.poll_tally`).
        ServerOnlyTally => G1,
        // A remap's unpacking record pushed by a device (`remap.unpacked`, D-548).
        // So is a held change's tombstone, whatever the kind (`op::is_held_erased`; IDENTITY §8.7).
        ServerOnlyMarker => G1,
        // The version gate (ENCRYPTION §9.1, D-487): a device below what its sealed account
        // needs writes nothing, plain spaces included; standing, so a restore replay is refused
        // too (D-503). Checked right after a suspension's hold, before every other rule.
        SealGate => G1,
        // A key record not written by a device of the owning account in its own scope (the
        // server, a token; `keys::author`, ENCRYPTION §4.8).
        KeyAuthor => G1,
        // ── G5 ownership: asked in both modes, raw in a replay (no reach suppression) ──
        // An entity first written in another scope (`owner::foreign_scope`).
        ForeignScope => G5,
        // The op's channel/message belongs to another space (`owner::foreign_space`).
        ForeignSpace => G5,
        // A send/forward's `reply_to`/`forward_of_id` names another account's private message
        // (`owner::replay_refusal`; the reference's `refer_private`).
        ReferPrivate => G5,
        // A key record naming what is not the account's or not live (a device, a recovery
        // key, a token), or disagreeing with the registered seal key (`keys::against`).
        KeyReference => G5,
        // A key record whose root is not applied (`stale_key`, §4.8 "Epochs go alone").
        KeyStale => G5,
        // A root epoch another root took first, or a recovery rid already used (`conflict`).
        KeyConflict => G5,
        // "Delete forever" (`front.review_resolve` v2 `erase`) of a held change that may not be: none of
        // the account's, a restore copy where it was not deleted, or what only a live push gets to,
        // applied or built on (`ingest::admit_erase_group`; IDENTITY §8.7).
        HeldErase => G5,
    }
    live {
        // ── live-only: a rule §2.2 skips in a restore replay ──
        // A device below its account's identity level (IDENTITY §11.2, D-185): G1, every push but
        // `accounts::below_level_may_push`'s. Asked with `SealGate`, which wins.
        LevelGate,
        // A payload id that disagrees with the op's subject (D-123): G0, but not asked in a replay.
        SubjectMismatch,
        // A person's self profile must stay active (D-003): not asked in a replay, as in the reference.
        SelfMember,
        // A message/post/attachment/relationship owned by another account (`owner::foreign_item`):
        // G0, but the reference also skips it in a replay.
        ForeignItem,
        // `ACCESS.md` §2.3's hold rule's permanent half (`target::target_hold`).
        TargetHold,
        // Early channel reach before the reference door (`target::pre_related_channel_denial`): G2.
        PreRelatedChannel,
        // The reference-graph door's reach refusals (`target::related_write_refusal`): G2–G4.
        RelatedReach,
        // `rules::write_decision`'s own rules (channel `view`, erasure, authorship, poll close,
        // thread depth, sharing, special channels): G4, G6–G8.
        WriteDecision,
        // A chat's state, deleted/archived/erased (`access::state::of`, `rules::closed_denial`): G6 (D-271).
        ReadOnly,
        // Only the creator or deleting account restores an item (D-053): G8.
        RestoreAllowed,
        // A live poll vote/close rule (`poll::denied`): G6–G8.
        PollVote,
        // A live poll nudge rule (`poll::denied`): G6–G8.
        PollNudge,
        // A custom emoji name another live emoji has: G8. A restored collision is stored and
        // renamed to the first free `name_2` (D-485, `project::emoji_name_in_force`).
        EmojiName,
        // A placement for a held change that was deleted for good meanwhile (`ingest::erase`; IDENTITY
        // §8.7): G5, but a restore copy of an old placement is kept.
        ReplacesErased,
    }
}

impl RefusalSite {
    /// Whether this site's refusal is asked again in a restore replay (§2.2).
    pub const fn stands(self) -> bool {
        matches!(self.class(), RefusalClass::Standing(_))
    }
}

impl WriteDenial {
    /// A permanent refusal that stands in **both** modes: G0 shape/ownership, G1 standing, G5's
    /// same-space and reference checks (§2.2). The site's type carries its gate, so the two
    /// cannot drift.
    pub fn standing(site: StandingSite, message: impl Into<String>) -> Self {
        Self::standing_with_code(site, "forbidden", message)
    }
    /// [`Self::standing`] with the ack code of the rule (e.g. `bad_request`, `conflict`).
    pub fn standing_with_code(site: StandingSite, code: &'static str, message: impl Into<String>) -> Self {
        let _ = site;
        Self { code, message: message.into(), retry_after_ms: None, sealed: Seal }
    }
    /// This server can't take the write yet: refused as `upgrade_required`, so the device keeps the op
    /// and sends it again when a later welcome lets it (D-528). What only held review understands while the
    /// server has it off (`held::waits_for_held_review`), in a restore replay too: no server took such an op
    /// before, and the device keeps it (D-556). Also a "Delete forever" that can't be carried out (IDENTITY §8.7).
    pub fn not_on_this_server_yet(message: impl Into<String>) -> Self {
        Self::live(LiveSite::LevelGate, "upgrade_required", message)
    }
    /// A key record core refused (ENCRYPTION §4.8; `keys`), from the site of its class.
    pub fn key_record(r: chorus_core::keys::records::Refusal) -> Self {
        use chorus_core::keys::records::Class;
        let site = match r.class {
            Class::Shape => StandingSite::KeyShape,
            Class::Author => StandingSite::KeyAuthor,
            Class::Reference => StandingSite::KeyReference,
            Class::Stale => StandingSite::KeyStale,
            Class::Conflict => StandingSite::KeyConflict,
        };
        Self::standing_with_code(site, r.code, r.message)
    }
    /// A **permanent refusal a restore replay skips**: a rule that judges reach (G2–G4), the
    /// chat's state (G6), the speakers (G7) or the action's right (G8) was applied when the op was
    /// first written, and re-deciding it now would lose the op (review r8 high 1). Callers on the
    /// live-only path use this; a caller that reads the mode itself uses [`Self::live_if`].
    pub(super) fn live(site: LiveSite, code: &'static str, message: impl Into<String>) -> Self {
        let _ = site;
        Self { code, message: message.into(), retry_after_ms: None, sealed: Seal }
    }
    /// [`Self::live`] for a caller that is reached in both modes: `None` when `preserved` (the
    /// replay passes this rule).
    pub(super) fn live_if(
        preserved: bool,
        site: LiveSite,
        code: &'static str,
        message: impl Into<String>,
    ) -> Option<Self> {
        (!preserved).then(|| Self::live(site, code, message))
    }
    /// A retryable hold — `ACCESS.md` §2.2's **one place** the live/replay distinction is made for
    /// one: a live judgement gets the hold (the device retries after `wait`), while a restore
    /// replay (`preserved`) passes it, because the op was judged when first written and refusing it
    /// now would lose data. Every hold path in the server answers through here — the post
    /// references, D-480's send destination channel, `target_hold`, `write_decision` and the polls
    /// — and `every_hold_answers_through_the_one_mode_gate` scans the sources for a hold built
    /// elsewhere.
    pub fn hold(preserved: bool, code: &'static str, message: impl Into<String>, retry_after_ms: i64) -> Option<Self> {
        (!preserved).then(|| Self { code, message: message.into(), retry_after_ms: Some(retry_after_ms), sealed: Seal })
    }
}
