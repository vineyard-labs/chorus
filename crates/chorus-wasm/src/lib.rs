//! wasm-bindgen bindings of `chorus_core::api` for the web app.
//!
//! Build: `scripts/build-web-core.ps1` (cargo → wasm-bindgen → web/src/lib/core/pkg).
//! Errors become thrown JS `Error`s carrying the message.

use chorus_core::api;
use wasm_bindgen::prelude::*;

fn wrap(r: Result<String, String>) -> Result<String, JsError> {
    r.map_err(|m| JsError::new(&m))
}

#[wasm_bindgen(js_name = coreVersion)]
pub fn core_version() -> String {
    api::version()
}

#[wasm_bindgen(js_name = projectionSnapshotCompatible)]
pub fn projection_snapshot_compatible(digest_json: &str) -> bool {
    api::projection_snapshot_compatible(digest_json)
}

/// Whether a cold-start snapshot saved under `key` may be shown with the saved metadata (SYNC §6.5).
#[wasm_bindgen(js_name = snapshotShows)]
pub fn snapshot_shows(meta_json: &str, key: &str) -> bool {
    api::snapshot_shows(meta_json, key)
}

#[wasm_bindgen(js_name = memberHandles)]
pub fn member_handles(input_json: &str) -> Result<String, JsError> {
    wrap(api::member_handles(input_json))
}

#[wasm_bindgen(js_name = parseMarkup)]
pub fn parse_markup(src: &str, names_json: &str) -> Result<String, JsError> {
    wrap(api::parse_markup(src, names_json))
}

/// Source trace only; the web editor uses the ordinary parser for the rich value. Names never
/// change the emitted plain text or its source offsets, so no resolver JSON is needed here;
/// headings do (their `# ` prefix is dropped), so posts pass `headings` (D-134).
#[wasm_bindgen(js_name = markupSources)]
pub fn markup_sources(src: &str, headings: bool) -> Vec<u32> {
    if headings {
        chorus_core::text::parse_mapped(src, &chorus_core::text::HeadingsOnly).1
    } else {
        chorus_core::text::parse_mapped(src, &chorus_core::text::NoNames).1
    }
}

#[wasm_bindgen(js_name = toMarkup)]
pub fn to_markup(rich_json: &str) -> Result<String, JsError> {
    wrap(api::to_markup(rich_json))
}

#[wasm_bindgen]
pub fn compose(
    src: &str,
    speakers_json: &str,
    options_json: &str,
    default_authors_json: &str,
    names_json: &str,
) -> Result<String, JsError> {
    wrap(api::compose(src, speakers_json, options_json, default_authors_json, names_json))
}

#[wasm_bindgen(js_name = foldFront)]
pub fn fold_front(ops_json: &str) -> Result<String, JsError> {
    wrap(api::fold_front(ops_json))
}

#[wasm_bindgen(js_name = identityShown)]
pub fn identity_shown(projection: &str, account: &str, at: f64) -> Result<String, JsError> {
    wrap(api::identity_shown(projection, account, at as i64))
}

/// Own-account named-front state. Follower views require separate reveal-time filtering.
#[wasm_bindgen(js_name = resolveFrontSystem)]
pub fn resolve_front_system(system_json: &str) -> Result<String, JsError> {
    wrap(api::resolve_front_system(system_json))
}

#[wasm_bindgen(js_name = foldFrontSystem)]
pub fn fold_front_system(account_id: &str, ops_json: &str) -> Result<String, JsError> {
    wrap(api::fold_front_system(account_id, ops_json))
}

#[wasm_bindgen(js_name = frontEffectiveHistory)]
pub fn front_effective_history(account_id: &str, front_id: &str, ops_json: &str) -> Result<String, JsError> {
    wrap(api::front_effective_history(account_id, front_id, ops_json))
}

#[wasm_bindgen(js_name = namedFrontDaily)]
pub fn named_front_daily(intervals_json: &str, now: f64, offsets_json: &str) -> Result<String, JsError> {
    wrap(api::named_front_daily(intervals_json, now as i64, offsets_json))
}

#[wasm_bindgen(js_name = readReadersForFront)]
pub fn read_readers_for_front(per_member: bool, candidates_json: &str, members_json: &str) -> Result<String, JsError> {
    wrap(api::read_readers_for_front(per_member, candidates_json, members_json))
}

/// The web supplies local-time UTC offset transitions; core owns the day split and totals.
#[wasm_bindgen(js_name = frontDaily)]
pub fn front_daily(intervals_json: &str, now: f64, offsets_json: &str) -> Result<String, JsError> {
    wrap(api::front_daily(intervals_json, now as i64, offsets_json))
}

#[wasm_bindgen]
pub fn project(ops_json: &str) -> Result<String, JsError> {
    wrap(api::project(ops_json))
}

#[wasm_bindgen(js_name = validateOp)]
pub fn validate_op(op_json: &str) -> Result<String, JsError> {
    wrap(api::validate_op(op_json))
}

#[wasm_bindgen(js_name = feedParse)]
pub fn feed_parse(query: &str) -> Result<String, JsError> {
    wrap(api::feed_parse(query))
}

#[wasm_bindgen(js_name = feedFilter)]
pub fn feed_filter(ast_json: &str, items_json: &str, context_json: &str) -> Result<String, JsError> {
    wrap(api::feed_filter(ast_json, items_json, context_json))
}

#[wasm_bindgen(js_name = emojiValidName)]
pub fn emoji_valid_name(name: &str) -> bool {
    api::emoji_valid_name(name)
}

#[wasm_bindgen(js_name = defaultSpeaker)]
pub fn default_speaker(context_json: &str) -> Result<String, JsError> {
    wrap(api::default_speaker(context_json))
}

#[wasm_bindgen(js_name = defaultSpeakerForFront)]
pub fn default_speaker_for_front(
    context_json: &str,
    system_json: &str,
    body_id: &str,
    front_id: &str,
) -> Result<String, JsError> {
    wrap(api::default_speaker_for_front(context_json, system_json, body_id, front_id))
}

#[wasm_bindgen(js_name = defaultSpeakerForFrontWithLineage)]
pub fn default_speaker_for_front_with_lineage(
    context_json: &str,
    system_json: &str,
    body_id: &str,
    front_id: &str,
    rows_json: &str,
    choices_json: &str,
    at: f64,
) -> Result<String, JsError> {
    wrap(api::default_speaker_for_front_with_lineage(
        context_json,
        system_json,
        body_id,
        front_id,
        rows_json,
        choices_json,
        at as i64,
    ))
}

#[wasm_bindgen(js_name = readReaders)]
pub fn read_readers(per_member: bool, fronting_json: &str) -> Result<String, JsError> {
    wrap(api::read_readers(per_member, fronting_json))
}

#[wasm_bindgen(js_name = readUnseenBy)]
pub fn read_unseen_by(at: f64, id: &str, marks_json: &str) -> Result<String, JsError> {
    wrap(api::read_unseen_by(at as i64, id, marks_json))
}

#[wasm_bindgen(js_name = ticksFor)]
pub fn ticks_for(msgs_json: &str, member_marks_json: &str, foreign_json: &str) -> Result<String, JsError> {
    wrap(api::ticks_for(msgs_json, member_marks_json, foreign_json))
}

/// D-133: the permissions one account has from its levels (see `chorus_core::api::space_perms`).
#[wasm_bindgen(js_name = spacePerms)]
pub fn space_perms(levels_json: &str) -> Result<String, JsError> {
    wrap(api::space_perms(levels_json))
}

/// D-132: the Handover chat and Home card in one call (see `chorus_core::api::handover_view`).
#[wasm_bindgen(js_name = handoverView)]
pub fn handover_view(input_json: &str) -> Result<String, JsError> {
    wrap(api::handover_view(input_json))
}

/// IDENTITY §4.2: what a recorded member id reads as (see `chorus_core::api::lineage_resolve`).
/// `reading` is `record` or `current`; times are milliseconds.
#[wasm_bindgen(js_name = lineageResolve)]
pub fn lineage_resolve(rows_json: &str, id: &str, written_at: f64, at: f64, reading: &str) -> Result<String, JsError> {
    wrap(api::lineage_resolve(rows_json, id, written_at as i64, at as i64, reading))
}

/// IDENTITY §4.2 for a screen of records in one call: `[{id, written_at}]` → one answer each.
#[wasm_bindgen(js_name = lineageResolveMany)]
pub fn lineage_resolve_many(rows_json: &str, items_json: &str, at: f64, reading: &str) -> Result<String, JsError> {
    wrap(api::lineage_resolve_many(rows_json, items_json, at as i64, reading))
}

/// IDENTITY §4.6: what a remap would change, before anything is written
/// (see `chorus_core::api::remap_preview`). It brings the identity resolver into the web core (D-524).
#[wasm_bindgen(js_name = remapPreview)]
pub fn remap_preview(input_json: &str) -> Result<String, JsError> {
    wrap(api::remap_preview(input_json))
}

/// The `contains` row id a preview gives a member's own subsystem link (IDENTITY §3.6).
#[wasm_bindgen(js_name = containsRowId)]
pub fn contains_row_id(account_id: &str, member_id: &str) -> String {
    api::contains_row_id(account_id, member_id)
}

/// What a member's subsystem switches would act on (IDENTITY §5.6).
#[wasm_bindgen(js_name = subsystemLink)]
pub fn subsystem_link(projection: &str, account: &str, member: &str, at: f64) -> Result<String, JsError> {
    wrap(api::subsystem_link(projection, account, member, at as i64))
}

/// The shipped Dual type's id and the payloads that write it (IDENTITY §5.4.1).
#[wasm_bindgen(js_name = dualTemplate)]
pub fn dual_template(account_id: &str) -> String {
    api::dual_template(account_id)
}

#[wasm_bindgen(js_name = relationshipPicker)]
pub fn relationship_picker(input: &str) -> String {
    api::relationship_picker(input)
}

#[wasm_bindgen(js_name = relationshipRows)]
pub fn relationship_rows(input: &str) -> String {
    api::relationship_rows(input)
}

/// D-132: Notes' `#tags`, per message and as chips (see `chorus_core::api::note_tags`).
#[wasm_bindgen(js_name = noteTags)]
pub fn note_tags(messages_json: &str) -> Result<String, JsError> {
    wrap(api::note_tags(messages_json))
}

#[wasm_bindgen(js_name = searchParse)]
pub fn search_parse(query: &str) -> Result<String, JsError> {
    wrap(api::search_parse(query))
}

#[wasm_bindgen(js_name = searchFilter)]
pub fn search_filter(query_json: &str, candidates_json: &str, context_json: &str) -> Result<String, JsError> {
    wrap(api::search_filter(query_json, candidates_json, context_json))
}

#[wasm_bindgen(js_name = adaptColor)]
pub fn adapt_color(color: &str, dark: bool, intensity: &str) -> String {
    api::adapt_color(color, dark, intensity)
}

#[wasm_bindgen(js_name = hlcTick)]
pub fn hlc_tick(last: &str, node: u32, now_ms: f64) -> Result<String, JsError> {
    wrap(api::hlc_tick(last, node, now_ms as u64))
}

#[wasm_bindgen(js_name = hlcObserve)]
pub fn hlc_observe(last: &str, node: u32, remote: &str, now_ms: f64) -> Result<String, JsError> {
    wrap(api::hlc_observe(last, node, remote, now_ms as u64))
}

/// The device's replica (engine + in-memory store + clock). See `chorus_core::replica`.
#[wasm_bindgen]
pub struct WebReplica(api::JsonReplica);

#[wasm_bindgen]
impl WebReplica {
    #[wasm_bindgen(constructor)]
    pub fn new(device_id: &str, node: u32) -> WebReplica {
        WebReplica(api::JsonReplica::new(device_id, node))
    }

    pub fn restore(
        device_id: &str,
        node: u32,
        meta_json: &str,
        ops_json: &str,
        hlc_last: &str,
    ) -> Result<WebReplica, JsError> {
        api::JsonReplica::restore(device_id, node, meta_json, ops_json, hlc_last)
            .map(WebReplica)
            .map_err(|m| JsError::new(&m))
    }

    /// Open from a snapshot: metadata now, then `addOps`, `indexStep`, `adopt` (CLIENTS.md §4.3).
    pub fn begin(device_id: &str, node: u32, meta_json: &str, hlc_last: &str) -> Result<WebReplica, JsError> {
        api::JsonReplica::begin(device_id, node, meta_json, hlc_last).map(WebReplica).map_err(|m| JsError::new(&m))
    }

    #[wasm_bindgen(js_name = addOps)]
    pub fn add_ops(&mut self, ops_json: &str) -> Result<(), JsError> {
        self.0.add_ops(ops_json).map_err(|m| JsError::new(&m))
    }

    /// Index up to `n` more ops; true when done.
    #[wasm_bindgen(js_name = indexStep)]
    pub fn index_step(&mut self, n: u32) -> bool {
        self.0.index_step(n)
    }

    /// True if the snapshot (its `projectionDigest`, or "" for none) was taken as is; false means
    /// read `projection()` again.
    pub fn adopt(&mut self, digest_json: &str) -> Result<bool, JsError> {
        self.0.adopt(digest_json).map_err(|m| JsError::new(&m))
    }

    #[wasm_bindgen(js_name = projectionDigest)]
    pub fn projection_digest(&mut self) -> String {
        self.0.projection_digest()
    }

    /// The key a cold-start snapshot is saved with: what the read rule depends on (SYNC §6.5).
    #[wasm_bindgen(js_name = shownKey)]
    pub fn shown_key(&self) -> String {
        self.0.shown_key()
    }

    pub fn create(&mut self, new_op_json: &str, device_now_json: &str, random: &[u8]) -> Result<String, JsError> {
        wrap(self.0.create(new_op_json, device_now_json, random))
    }

    /// Ops another tab of this browser made (JSON array) → frames to send (SYNC §6.1).
    #[wasm_bindgen(js_name = adoptLocal)]
    pub fn adopt_local(&mut self, ops_json: &str, now: f64) -> Result<String, JsError> {
        wrap(self.0.adopt_local(ops_json, now as i64))
    }

    /// The syncing tab's saved op copies and evicted ids (JSON arrays), as it broadcast them: this
    /// tab catches up. Not a takeover: that builds a replica again from what is saved.
    pub fn absorb(&mut self, ops_json: &str, removed_json: &str) -> Result<(), JsError> {
        self.0.absorb(ops_json, removed_json).map_err(|m| JsError::new(&m))
    }

    /// A windowed replica (SYNC §6.5): keep message-family ops written since `window` (epoch
    /// ms), or everything (`undefined`). Takes effect at the next connect.
    #[wasm_bindgen(js_name = setWindow)]
    pub fn set_window(&mut self, window: Option<f64>) {
        self.0.set_window(window.map(|w| w as i64));
    }

    /// The tab's lock generation, said in the next hello (D-481): the server refuses pushes from an
    /// older one (`stale_tab`). `undefined`: not fenced (no Web Locks).
    #[wasm_bindgen(js_name = setFence)]
    pub fn set_fence(&mut self, fence: Option<f64>) {
        self.0.set_fence(fence.filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64));
    }

    /// The capabilities the next hello states (JSON array of names, IDENTITY §11.2).
    #[wasm_bindgen(js_name = setCaps)]
    pub fn set_caps(&mut self, caps_json: &str) -> Result<(), JsError> {
        self.0.set_caps(caps_json).map_err(|m| JsError::new(&m))
    }

    /// `{"remaps": […]}`: the account's remaps in order, each with its companion ops (§4.7).
    pub fn remaps(&mut self, account_id: &str) -> String {
        self.0.remaps(account_id)
    }

    pub fn connect(&mut self, clock_json: &str, token: &str) -> Result<String, JsError> {
        wrap(self.0.connect(clock_json, token))
    }

    #[wasm_bindgen(js_name = onFrame)]
    pub fn on_frame(&mut self, frame_json: &str, now: f64) -> Result<String, JsError> {
        wrap(self.0.on_frame(frame_json, now as i64))
    }

    pub fn disconnect(&mut self) {
        self.0.disconnect();
    }

    /// "Sync everything now": frames asking for every scope again (empty unless live).
    pub fn recheck(&mut self) -> String {
        self.0.recheck()
    }

    /// Scopes still being repaired after a digest mismatch (JSON array).
    pub fn repairing(&self) -> String {
        self.0.repairing()
    }

    /// Every version of an edited message or post, oldest first (JSON array of
    /// `{rev, op_id, original, fields: {text, entities, cw?, title?, segments?}, at, hlc, device_id}`).
    pub fn revisions(&self, entity: &str) -> String {
        self.0.revisions(entity)
    }

    #[wasm_bindgen(js_name = frontSystemHistory)]
    pub fn front_system_history(&mut self, account_id: &str) -> String {
        self.0.front_system_history(account_id)
    }

    #[wasm_bindgen(js_name = effectiveFrontHistory)]
    pub fn effective_front_history(&mut self, account_id: &str, front_id: &str) -> String {
        self.0.effective_front_history(account_id, front_id)
    }

    /// `{member id: ms}`: when each of our members last stopped fronting, over all our fronts (D-527).
    #[wasm_bindgen(js_name = lastLeaves)]
    pub fn last_leaves(&mut self, account_id: &str) -> String {
        self.0.last_leaves(account_id)
    }

    /// All the held-changes screens show (JSON `{on, checking, settling, quarantined, paused, waiting_remaps,
    /// items, outcomes, ops}`; I2b): `on` is false, and the rest empty, unless the server sent held evidence.
    #[wasm_bindgen(js_name = heldView)]
    pub fn held_view(&mut self) -> Result<String, JsError> {
        wrap(self.0.held_answer(r#"{"view":true}"#))
    }

    /// Whether the held item `item_id` may be erased (D-262 as this device can tell; I2a2a step 4).
    #[wasm_bindgen(js_name = canEraseHeld)]
    pub fn can_erase_held(&mut self, item_id: &str) -> Result<bool, JsError> {
        let question = serde_json::json!({ "can_erase": item_id }).to_string();
        Ok(wrap(self.0.held_answer(&question))? == "true")
    }

    /// After a `welcome` with `reconcile: true`: blobs (JSON array of hashes) named by the ops
    /// being restored; upload the ones this browser has (SYNC.md §7.3).
    #[wasm_bindgen(js_name = restoringBlobs)]
    pub fn restoring_blobs(&self) -> String {
        self.0.restoring_blobs()
    }

    #[wasm_bindgen(js_name = takeChanges)]
    pub fn take_changes(&mut self) -> String {
        self.0.take_changes()
    }

    pub fn projection(&mut self) -> String {
        self.0.projection()
    }

    /// Only what changed since the last call (see `JsonReplica::projection_delta`).
    #[wasm_bindgen(js_name = projectionDelta)]
    pub fn projection_delta(&mut self) -> String {
        self.0.projection_delta()
    }

    pub fn state(&self) -> String {
        self.0.state()
    }

    pub fn rejected(&self) -> String {
        self.0.rejected()
    }

    /// Refused ops with why, oldest first (JSON array; SYNC §7 "Sync issues").
    #[wasm_bindgen(js_name = syncIssues)]
    pub fn sync_issues(&self) -> String {
        self.0.sync_issues()
    }

    /// Forget a refused op once seen (persist with takeChanges, like any change).
    #[wasm_bindgen(js_name = dismissIssue)]
    pub fn dismiss_issue(&mut self, id: &str) -> bool {
        self.0.dismiss_issue(id)
    }

    /// How many unsent ops nothing on this connection can move now: they wait for a later time, or for another
    /// connection.
    #[wasm_bindgen(js_name = deferredCount)]
    pub fn deferred_count(&self) -> u32 {
        self.0.deferred_count() as u32
    }

    /// Slow mode (D-076): frames for held ops whose wait is over (JSON array).
    pub fn tick(&mut self, now: f64) -> String {
        self.0.tick(now as i64)
    }

    /// Held ops, soonest first (JSON array of `{id, until}`).
    pub fn held(&self) -> String {
        self.0.held()
    }

    /// Cancel a held op before it goes out (persist with takeChanges).
    #[wasm_bindgen(js_name = cancelHeld)]
    pub fn cancel_held(&mut self, id: &str) -> bool {
        self.0.cancel_held(id)
    }
}

/// A new UUIDv7 (`random`: at least 10 bytes from `crypto.getRandomValues`).
#[wasm_bindgen(js_name = newId)]
pub fn new_id(now_ms: f64, random: &[u8]) -> Result<String, JsError> {
    let r: [u8; 10] =
        random.get(..10).and_then(|b| b.try_into().ok()).ok_or_else(|| JsError::new("need 10 random bytes"))?;
    Ok(chorus_core::id::new_id(now_ms as u64, r))
}

/// A frame's kind (`t`), read the way the core reads it: route by this, never by `JSON.parse`. An
/// error is a refused frame (close the socket, connect again). `api::frame_kind`.
#[wasm_bindgen(js_name = frameKind)]
pub fn frame_kind(frame_json: &str) -> Result<String, JsError> {
    wrap(api::frame_kind(frame_json))
}

/// The older browser journal's entries a start may import as this device's own writes: their
/// positions as a JSON array (`api::legacy_journal_own`; `node` is this device's clock node).
#[wasm_bindgen(js_name = legacyJournalOwn)]
pub fn legacy_journal_own(node: u32, entries_json: &str) -> Result<String, JsError> {
    wrap(api::legacy_journal_own(node, entries_json))
}

// ---- sealing layouts (docs/ENCRYPTION.md §3, §4.9) ----
//
// The always-compiled half of `chorus_core::api`'s seal group: layouts and encodings, no cipher
// (the `seal` feature stays off for wasm; the ciphers live in `web/src/lib/seal/`, on WebCrypto).

/// The padded length of a plaintext of `len` bytes (§3.4).
#[wasm_bindgen(js_name = sealPaddedLen)]
pub fn seal_padded_len(len: u32) -> String {
    api::seal_padded_len(len)
}

/// Whether `n` is a length padding can produce (§3.4).
#[wasm_bindgen(js_name = sealIsPaddedLen)]
pub fn seal_is_padded_len(n: u32) -> String {
    api::seal_is_padded_len(n)
}

/// Padded bytes: the plaintext, `0x80`, then `0x00` up to the padded length (§3.4).
#[wasm_bindgen(js_name = sealPad)]
pub fn seal_pad(plain_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_pad(plain_b64))
}

/// The plaintext of padded bytes; `bad_padding` otherwise (§3.4).
#[wasm_bindgen(js_name = sealUnpad)]
pub fn seal_unpad(padded_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_unpad(padded_b64))
}

/// Associated data (§3.3): `{"scope","table","row","path","bound":[[name, value], …]}`.
#[wasm_bindgen(js_name = sealAd)]
pub fn seal_ad(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_ad(input_json))
}

/// Parse an envelope (§3.1): form, key ids and nonce, or the parse error's code.
#[wasm_bindgen(js_name = sealEnvelopeCheck)]
pub fn seal_envelope_check(envelope_json: &str) -> Result<String, JsError> {
    wrap(api::seal_envelope_check(envelope_json))
}

/// A wrap's associated data (§4.9).
#[wasm_bindgen(js_name = sealWrapAd)]
pub fn seal_wrap_ad(what: &str, to: &str, context_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_wrap_ad(what, to, context_b64))
}

/// A MAC statement (§4.9).
#[wasm_bindgen(js_name = sealMacStatement)]
pub fn seal_mac_statement(purpose: &str, account: &str, fields_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_mac_statement(purpose, account, fields_b64))
}

/// A signature statement (§4.9).
#[wasm_bindgen(js_name = sealSigStatement)]
pub fn seal_sig_statement(purpose: &str, account: &str, e: u32, fields_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_sig_statement(purpose, account, e, fields_b64))
}

/// `kid(Q)` = the first 16 bytes of SHA-256(SPKI) (§4.9).
#[wasm_bindgen(js_name = sealKidPublic)]
pub fn seal_kid_public(spki_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_kid_public(spki_b64))
}

/// Shamir's split of a 32-byte secret (§4.9).
#[wasm_bindgen(js_name = sealShamirSplit)]
pub fn seal_shamir_split(secret_b64: &str, t: u32, n: u32, random_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_shamir_split(secret_b64, t, n, random_b64))
}

/// Shamir's combine over exactly the shares given (§4.9).
#[wasm_bindgen(js_name = sealShamirCombine)]
pub fn seal_shamir_combine(shares_json: &str) -> Result<String, JsError> {
    wrap(api::seal_shamir_combine(shares_json))
}

/// The chunk plan of a plain file of `len` bytes with a 7-byte prefix (§3.6).
///
/// The length is a JS number and is judged as the byte count it claims to be before anything
/// narrows it: a wasm `u32` parameter takes a JS number modulo 2³² and drops a fraction, so 2³²
/// planned an empty file and a fractional length silently became an integer. A length that is not
/// a finite non-negative integer, or one past the largest the format can pad, is `bad_size`, the
/// code `file::plan` answers for a padded length over 4 GiB (laneB E1 Astra A7).
#[wasm_bindgen(js_name = sealFilePlan)]
pub fn seal_file_plan(len: f64, prefix_b64: &str) -> Result<String, JsError> {
    let len = file_len(len)?;
    wrap(api::seal_file_plan(len, prefix_b64))
}

/// A file length as `api::seal_file_plan`'s `u32`, or `bad_size`: §3.6's largest plan is 4 GiB
/// padded, so `u32::MAX` is a length that plans and 2³² is one core refuses.
///
/// A JS number is judged as the byte count it claims to be before anything narrows it, by the same
/// rules the page's wrapper applies: finite, positive (`is_sign_negative` catches `-0`, which
/// `len < 0.0` does not), an integer, and no larger than the `u32` a plan takes (laneB E1 fix-r3
/// R8). A cast after those checks cannot produce another number.
fn file_len(len: f64) -> Result<u32, JsError> {
    if !len.is_finite() || len.fract() != 0.0 || len.is_sign_negative() || len > f64::from(u32::MAX) {
        return Err(JsError::new("bad_size"));
    }
    Ok(len as u32)
}

/// The sealed paths of one kind and the rule that names their key (§2.1): `[{path, rule, field}]`.
#[wasm_bindgen(js_name = sealClasses)]
pub fn seal_classes(kind: &str) -> Result<String, JsError> {
    wrap(api::seal_classes(kind))
}

/// One op's payload classified (§2.2): `{sealed: [{path, rule, field}], plain: [path]}`.
#[wasm_bindgen(js_name = sealClassify)]
pub fn seal_classify(op_json: &str) -> Result<String, JsError> {
    wrap(api::seal_classify(op_json))
}

/// Where the sealed value at `path` lives (§3.3): `{scope, table, row, path}`.
#[wasm_bindgen(js_name = sealCoordinates)]
pub fn seal_coordinates(op_json: &str, path: &str) -> Result<String, JsError> {
    wrap(api::seal_coordinates(op_json, path))
}

/// The plain values the envelope at `path` binds, in §3.3's order: `[[name, value], …]`.
#[wasm_bindgen(js_name = sealBound)]
pub fn seal_bound(op_json: &str, path: &str, created_json: &str) -> Result<String, JsError> {
    wrap(api::seal_bound(op_json, path, created_json))
}

/// What to seal in one op (§3.3): `{input, slots: [{path, rule, field, coordinates, bound, ad, canonical}]}`.
/// `created_json` is the creating op `{account_id, payload}` for an edit, or empty.
#[wasm_bindgen(js_name = sealOpPlan)]
pub fn seal_op_plan(op_json: &str, created_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_plan(op_json, created_json))
}

/// What to seal when resealing an op after `stale_key` (§8.2): as `sealOpPlan`, from the op's
/// plaintext only; an op that still holds an envelope is `bad_input`. An open result is a retry
/// source only if its `locked` and `newer` lists are empty.
#[wasm_bindgen(js_name = sealOpReseal)]
pub fn seal_op_reseal(op_json: &str, created_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_reseal(op_json, created_json))
}

/// The op with each envelope put back at its planned path: the op and creating op that were
/// planned and `{input, slots: [{path, envelope}]}` in, the op out.
#[wasm_bindgen(js_name = sealOpFinish)]
pub fn seal_op_finish(op_json: &str, created_json: &str, slots_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_finish(op_json, created_json, slots_json))
}

/// What to open in one op (§8.3), without a cipher: `{slots: [{path, rule, field, coordinates,
/// bound, ad, kids, envelope}], failures: [[path, code], …]}`. The page opens each slot with
/// WebCrypto and puts the values back with [`seal_op_open_finish`].
#[wasm_bindgen(js_name = sealOpOpenPlan)]
pub fn seal_op_open_plan(op_json: &str, created_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_open_plan(op_json, created_json))
}

/// The op with each opened value put back at its path: the op, the creating op (as
/// [`seal_op_open_plan`] took it) and `[{path, value}]` in, the op out.
#[wasm_bindgen(js_name = sealOpOpenFinish)]
pub fn seal_op_open_finish(op_json: &str, created_json: &str, slots_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_open_finish(op_json, created_json, slots_json))
}

/// The server's keyless view of a sealed op (§8.2): `{ok, failures: [[path, code], …]}`. Opening an
/// op needs the cipher, which this build leaves to WebCrypto, so `seal_op_open` is not exported;
/// the page opens one through [`seal_op_open_plan`] and [`seal_op_open_finish`].
#[wasm_bindgen(js_name = sealOpCheck)]
pub fn seal_op_check(op_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_check(op_json))
}

/// The file-key rule of §3.6 for one value: `""` when the value (JSON text) can stand at `path`,
/// else its code. The page asks this instead of keeping its own copy of the rule (laneB E1 fix-r2
/// F6, D-443).
#[wasm_bindgen(js_name = sealOpValueProblem)]
pub fn seal_op_value_problem(path: &str, value_json: &str) -> Result<String, JsError> {
    wrap(api::seal_op_value_problem(path, value_json))
}

// ---- stage 1's statements (docs/ENCRYPTION.md §4.1, §4.2, §4.8, §4.9) ----
//
// Only the ones that need no cipher: the statements themselves, the recovery secret's framing, the
// comparison code's text and the fingerprint. MACs, signatures and tags are the web's own
// (WebCrypto), because the wasm build has the `seal` feature off.

/// A root's one statement: epoch, kid, p, both SPKIs, reason and at (§4.9), base64url.
#[wasm_bindgen(js_name = sealRootFields)]
pub fn seal_root_fields(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_root_fields(input_json))
}

/// The statement the link key's HMAC covers (§4.9).
#[wasm_bindgen(js_name = sealLinkedStatement)]
pub fn seal_linked_statement(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_linked_statement(input_json))
}

/// The text `seal_sig` signs (§4.1).
#[wasm_bindgen(js_name = sealSealSigInput)]
pub fn seal_seal_sig_input(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_seal_sig_input(input_json))
}

/// The recovery secret of §4.9, base64url.
#[wasm_bindgen(js_name = sealRecoverySecret)]
pub fn seal_recovery_secret(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_recovery_secret(input_json))
}

/// A recovery secret back to its four parts; `bad_input` for a wrong label or a trailing byte.
#[wasm_bindgen(js_name = sealRecoverySecretDecode)]
pub fn seal_recovery_secret_decode(secret_b64: &str) -> Result<String, JsError> {
    wrap(api::seal_recovery_secret_decode(secret_b64))
}

/// The comparison code's 10 secret bytes as a person reads them (§4.9).
#[wasm_bindgen(js_name = sealApproveCode)]
pub fn seal_approve_code(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_approve_code(input_json))
}

/// A typed comparison code back to its 10 bytes; `bad_code` when it is not one.
#[wasm_bindgen(js_name = sealApproveCodeDecode)]
pub fn seal_approve_code_decode(typed: &str) -> Result<String, JsError> {
    wrap(api::seal_approve_code_decode(typed))
}

/// A pinned signing key's fingerprint, 12 groups of five digits (§4.7).
#[wasm_bindgen(js_name = sealFingerprint)]
pub fn seal_fingerprint(input_json: &str) -> Result<String, JsError> {
    wrap(api::seal_fingerprint(input_json))
}

/// Stage plan (screenshot view): items + definition → `{"rows", "names"}`.
#[wasm_bindgen(js_name = stagePlan)]
pub fn stage_plan(items_json: &str, definition_json: &str) -> Result<String, JsError> {
    wrap(api::stage_plan(items_json, definition_json))
}

/// A follower-ceiling preset: close | gentle | private | digest | off.
#[wasm_bindgen(js_name = notifyPreset)]
pub fn notify_preset(name: &str) -> Result<String, JsError> {
    wrap(api::notify_preset(name))
}

/// Preview a PluralKit import: `{"members", "groups", "switches", "warnings"}`.
#[wasm_bindgen(js_name = planPluralkit)]
pub fn plan_pluralkit(export_json: &str, scope: &str) -> Result<String, JsError> {
    wrap(api::JsonReplica::plan_pluralkit(export_json, scope))
}

#[wasm_bindgen]
impl WebReplica {
    /// Import a PluralKit export into `scope`: `{"added", "frames"}`. Safe to repeat.
    #[wasm_bindgen(js_name = importPluralkit)]
    pub fn import_pluralkit(
        &mut self,
        export_json: &str,
        scope: &str,
        device_now_json: &str,
    ) -> Result<String, JsError> {
        wrap(self.0.import_pluralkit(export_json, scope, device_now_json))
    }
}

/// The record-aware contract (D-488 phase 2C, `JsonReplica::*_records`; SYNC §7.3). A tab keeps to
/// one contract. Saved rows are whole records in Rust-written text, stored and handed back unchanged;
/// every frame list is a JSON array of complete wire strings, each sent as is.
#[wasm_bindgen]
impl WebReplica {
    /// Build from what is saved: `rows_json` is a JSON array of `takeRecordChanges` rows
    /// (`{id, record_format: 1, json}`) or older plain op objects. Only `openSaved` may call it.
    #[wasm_bindgen(js_name = restoreRecords)]
    pub fn restore_records(
        device_id: &str,
        node: u32,
        meta_json: &str,
        rows_json: &str,
        hlc_last: &str,
    ) -> Result<WebReplica, JsError> {
        api::JsonReplica::restore_records(device_id, node, meta_json, rows_json, hlc_last)
            .map(WebReplica)
            .map_err(|m| JsError::new(&m))
    }

    /// A slice of saved rows after `begin` (the rows of `restoreRecords`).
    #[wasm_bindgen(js_name = addRecords)]
    pub fn add_records(&mut self, rows_json: &str) -> Result<(), JsError> {
        self.0.add_records(rows_json).map_err(|m| JsError::new(&m))
    }

    /// What to save: `{v: 2, ops: [{id, record_format, json}], removed, meta_json?, hlc_last,
    /// local_ids}`. Store `json` and `meta_json` as the strings they are.
    #[wasm_bindgen(js_name = takeRecordChanges)]
    pub fn take_record_changes(&mut self) -> String {
        self.0.take_record_changes()
    }

    /// A frame's raw text in → wire strings to send. An error means the socket's stream stopped:
    /// close it and connect again (every later frame of it is refused unapplied).
    #[wasm_bindgen(js_name = onFrameRecords)]
    pub fn on_frame_records(&mut self, frame_json: &str, now: f64) -> Result<String, JsError> {
        wrap(self.0.on_frame_records(frame_json, now as i64))
    }

    #[wasm_bindgen(js_name = tickRecords)]
    pub fn tick_records(&mut self, now: f64) -> String {
        self.0.tick_records(now as i64)
    }

    #[wasm_bindgen(js_name = recheckRecords)]
    pub fn recheck_records(&mut self) -> String {
        self.0.recheck_records()
    }

    /// `{op, frames: [wire string, …]}`.
    #[wasm_bindgen(js_name = createRecords)]
    pub fn create_records(
        &mut self,
        new_op_json: &str,
        device_now_json: &str,
        random: &[u8],
    ) -> Result<String, JsError> {
        wrap(self.0.create_records(new_op_json, device_now_json, random))
    }

    #[wasm_bindgen(js_name = relationshipWarnings)]
    pub fn relationship_warnings(&self, input: &str) -> Result<String, JsError> {
        wrap(self.0.relationship_warnings(input))
    }

    /// Ops that stand or fall together (`[{id, kind, scope, entity_id, payload}]`) →
    /// `{ids, frames: [wire string, …]}`; an error means none was added.
    #[wasm_bindgen(js_name = createBatch)]
    pub fn create_batch(&mut self, ops_json: &str, device_now_json: &str) -> Result<String, JsError> {
        wrap(self.0.create_batch(ops_json, device_now_json))
    }

    /// [`createBatch`] for ops that must also arrive together (SYNC §6.5): one push batch, taken by
    /// the server all or none.
    #[wasm_bindgen(js_name = createUnit)]
    pub fn create_unit(&mut self, ops_json: &str, device_now_json: &str) -> Result<String, JsError> {
        wrap(self.0.create_unit(ops_json, device_now_json))
    }

    /// Another tab's `local_ids` rows (saved-row JSON array) → wire strings to send.
    #[wasm_bindgen(js_name = adoptLocalRecords)]
    pub fn adopt_local_records(&mut self, rows_json: &str, now: f64) -> Result<String, JsError> {
        wrap(self.0.adopt_local_records(rows_json, now as i64))
    }

    /// `{added, frames: [wire string, …]}`. Safe to repeat.
    #[wasm_bindgen(js_name = importPluralkitRecords)]
    pub fn import_pluralkit_records(
        &mut self,
        export_json: &str,
        scope: &str,
        device_now_json: &str,
    ) -> Result<String, JsError> {
        wrap(self.0.import_pluralkit_records(export_json, scope, device_now_json))
    }
}

// ---- R2r device resolver bindings (IDENTITY_STEP2 row R2r) ----

#[wasm_bindgen(js_name = "maybeRenewTimeRules")]
pub fn maybe_renew_time_rules(input: &str) -> Result<String, JsError> {
    wrap(api::maybe_renew_time_rules(input))
}

#[wasm_bindgen(js_name = "identityPreviewType")]
pub fn identity_preview_type(cfg: &str, moment: &str, change: &str) -> Result<String, JsError> {
    wrap(api::identity_preview_type(cfg, moment, change))
}

#[wasm_bindgen(js_name = "identityPreviewRelation")]
pub fn identity_preview_relation(cfg: &str, moment: &str, change: &str) -> Result<String, JsError> {
    wrap(api::identity_preview_relation(cfg, moment, change))
}

/// The device resolver DTO (`chorus_core::api::identity_resolve`): `cfg` is `{config}` or
/// `{projection, account}`, `moment` is `{at, presence, reader?, chats?, query?}`.
#[wasm_bindgen(js_name = "identityResolve")]
pub fn identity_resolve(cfg: &str, moment: &str) -> Result<String, JsError> {
    wrap(api::identity_resolve(cfg, moment))
}

/// All four D-540 starter templates keyed by lowercase name (`chorus_core::api::relation_templates`).
#[wasm_bindgen(js_name = "relationTemplates")]
pub fn relation_templates(account_id: &str) -> String {
    api::relation_templates(account_id)
}

/// Capability names for prefix + ops filtered to the server's explicit enabled caps (D-536).
#[wasm_bindgen(js_name = "needsForOps")]
pub fn needs_for_ops(prefix: &str, ops_json: &str, enabled_caps: &str) -> Result<String, JsError> {
    wrap(api::needs_for_ops(prefix, ops_json, enabled_caps))
}
