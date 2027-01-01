//! UniFFI bindings of `chorus_core::api` for the Android app (Kotlin).
//!
//! Build: `scripts/build-android-core.ps1` (cargo-ndk → jniLibs, then uniffi-bindgen → Kotlin).

uniffi::setup_scaffolding!();

use chorus_core::api;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum CoreError {
    #[error("{reason}")]
    Invalid { reason: String },
}

fn wrap(r: Result<String, String>) -> Result<String, CoreError> {
    r.map_err(|reason| CoreError::Invalid { reason })
}

#[uniffi::export]
pub fn core_version() -> String {
    api::version()
}

/// A frame's kind (`t`), read the way the core reads it: route by this, never by a host decoder. An
/// error is a refused frame (close the socket, connect again). `api::frame_kind`.
#[uniffi::export]
pub fn frame_kind(frame_json: String) -> Result<String, CoreError> {
    wrap(api::frame_kind(&frame_json))
}

#[uniffi::export]
pub fn member_handles(input_json: String) -> Result<String, CoreError> {
    wrap(api::member_handles(&input_json))
}

#[uniffi::export]
pub fn parse_markup(src: String, names_json: String) -> Result<String, CoreError> {
    wrap(api::parse_markup(&src, &names_json))
}

#[uniffi::export]
pub fn parse_markup_mapped(src: String, names_json: String) -> Result<String, CoreError> {
    wrap(api::parse_markup_mapped(&src, &names_json))
}

#[uniffi::export]
pub fn to_markup(rich_json: String) -> Result<String, CoreError> {
    wrap(api::to_markup(&rich_json))
}

#[uniffi::export]
pub fn compose(
    src: String,
    speakers_json: String,
    options_json: String,
    default_authors_json: String,
    names_json: String,
) -> Result<String, CoreError> {
    wrap(api::compose(&src, &speakers_json, &options_json, &default_authors_json, &names_json))
}

#[uniffi::export]
pub fn fold_front(ops_json: String) -> Result<String, CoreError> {
    wrap(api::fold_front(&ops_json))
}

#[uniffi::export]
pub fn identity_shown(projection: String, account: String, at: i64) -> Result<String, CoreError> {
    wrap(api::identity_shown(&projection, &account, at))
}

/// Own-account named-front state. Follower views require separate reveal-time filtering.
#[uniffi::export]
pub fn resolve_front_system(system_json: String) -> Result<String, CoreError> {
    wrap(api::resolve_front_system(&system_json))
}

#[uniffi::export]
pub fn fold_front_system(account_id: String, ops_json: String) -> Result<String, CoreError> {
    wrap(api::fold_front_system(&account_id, &ops_json))
}

#[uniffi::export]
pub fn front_effective_history(account_id: String, front_id: String, ops_json: String) -> Result<String, CoreError> {
    wrap(api::front_effective_history(&account_id, &front_id, &ops_json))
}

#[uniffi::export]
pub fn named_front_daily(intervals_json: String, now: i64, offsets_json: String) -> Result<String, CoreError> {
    wrap(api::named_front_daily(&intervals_json, now, &offsets_json))
}

#[uniffi::export]
pub fn read_readers_for_front(
    per_member: bool,
    candidates_json: String,
    members_json: String,
) -> Result<String, CoreError> {
    wrap(api::read_readers_for_front(per_member, &candidates_json, &members_json))
}

/// Daily front totals over a caller-clamped window with local UTC-offset transitions.
#[uniffi::export]
pub fn front_daily(intervals_json: String, now: i64, offsets_json: String) -> Result<String, CoreError> {
    wrap(api::front_daily(&intervals_json, now, &offsets_json))
}

#[uniffi::export]
pub fn project(ops_json: String) -> Result<String, CoreError> {
    wrap(api::project(&ops_json))
}

#[uniffi::export]
pub fn validate_op(op_json: String) -> Result<String, CoreError> {
    wrap(api::validate_op(&op_json))
}

#[uniffi::export]
pub fn feed_parse(query: String) -> Result<String, CoreError> {
    wrap(api::feed_parse(&query))
}

#[uniffi::export]
pub fn feed_filter(ast_json: String, items_json: String, context_json: String) -> Result<String, CoreError> {
    wrap(api::feed_filter(&ast_json, &items_json, &context_json))
}

#[uniffi::export]
pub fn emoji_valid_name(name: String) -> bool {
    api::emoji_valid_name(&name)
}

/// Who the speaker chip shows before anyone picks (SPEC §5.2, D-074): `{mode: off|front|latch|
/// member, member?, fronting: [{member_id, is_primary, level}], self_member?, last_authors,
/// members}` → member ids (JSON array; empty = nobody). The mode is the account's pref
/// `autoproxy:<channel id>` = `{"mode", "member"?}`; `last_authors` its latest message there.
#[uniffi::export]
pub fn default_speaker(context_json: String) -> Result<String, CoreError> {
    wrap(api::default_speaker(&context_json))
}

#[uniffi::export]
pub fn default_speaker_for_front(
    context_json: String,
    system_json: String,
    body_id: String,
    front_id: String,
) -> Result<String, CoreError> {
    wrap(api::default_speaker_for_front(&context_json, &system_json, &body_id, &front_id))
}

#[uniffi::export]
pub fn default_speaker_for_front_with_lineage(
    context_json: String,
    system_json: String,
    body_id: String,
    front_id: String,
    rows_json: String,
    choices_json: String,
    at: i64,
) -> Result<String, CoreError> {
    wrap(api::default_speaker_for_front_with_lineage(
        &context_json,
        &system_json,
        &body_id,
        &front_id,
        &rows_json,
        &choices_json,
        at,
    ))
}

/// Who a read marks (SPEC §5.3 "track reading per member"): fronting JSON
/// (`[{member_id, is_primary, level}]`) → reader ids (`""` = the account, then the members
/// fronting or co-con when `per_member`); send one `read.mark` per reader.
#[uniffi::export]
pub fn read_readers(per_member: bool, fronting_json: String) -> Result<String, CoreError> {
    wrap(api::read_readers(per_member, &fronting_json))
}

/// Members whose read mark (`[{member, at, id}]`) is before the message `(at, id)`.
#[uniffi::export]
pub fn read_unseen_by(at: i64, id: String, marks_json: String) -> Result<String, CoreError> {
    wrap(api::read_unseen_by(at, &id, &marks_json))
}

/// Ticks for our own messages (D-131): `[{at, id, authors, acked}]`, our members' marks, other
/// accounts' clamped marks (`[{member, at, id}]`) → `["pending"|"saved"|"read", …]`.
#[uniffi::export]
pub fn ticks_for(msgs_json: String, member_marks_json: String, foreign_json: String) -> Result<String, CoreError> {
    wrap(api::ticks_for(&msgs_json, &member_marks_json, &foreign_json))
}

/// D-133: the permissions one account has in a space (and channel), from its override levels
/// (`chorus_core::api::space_perms`) → JSON array of permission names.
#[uniffi::export]
pub fn space_perms(levels_json: String) -> Result<String, CoreError> {
    wrap(api::space_perms(&levels_json))
}

/// D-132: the Handover chat and Home card in one call (`chorus_core::api::handover_view`;
/// docs/handoff/d132-clients.md has the shapes).
#[uniffi::export]
pub fn handover_view(input_json: String) -> Result<String, CoreError> {
    wrap(api::handover_view(&input_json))
}

/// IDENTITY §4.2: what a recorded member id reads as (`chorus_core::api::lineage_resolve`).
/// `reading` is `record` or `current`; times are milliseconds.
#[uniffi::export]
pub fn lineage_resolve(
    rows_json: String,
    id: String,
    written_at: i64,
    at: i64,
    reading: String,
) -> Result<String, CoreError> {
    wrap(api::lineage_resolve(&rows_json, &id, written_at, at, &reading))
}

/// IDENTITY §4.2 for a screen of records in one call: `[{id, written_at}]` → one answer each.
#[uniffi::export]
pub fn lineage_resolve_many(
    rows_json: String,
    items_json: String,
    at: i64,
    reading: String,
) -> Result<String, CoreError> {
    wrap(api::lineage_resolve_many(&rows_json, &items_json, at, &reading))
}

/// IDENTITY §4.9: which reactions count as one, for a screen of chips in one call
/// (see `chorus_core::api::count_groups`).
#[uniffi::export]
pub fn count_groups(rows_json: String, chips_json: String, at: i64) -> Result<String, CoreError> {
    wrap(api::count_groups(&rows_json, &chips_json, at))
}

/// IDENTITY §4.6: what a remap would change, before anything is written
/// (`chorus_core::api::remap_preview`).
#[uniffi::export]
pub fn remap_preview(input_json: String) -> Result<String, CoreError> {
    wrap(api::remap_preview(&input_json))
}

/// The `contains` row id a preview gives a member's own subsystem link (IDENTITY §3.6).
#[uniffi::export]
pub fn contains_row_id(account_id: String, member_id: String) -> String {
    api::contains_row_id(&account_id, &member_id)
}

/// What a member's subsystem switches would act on (IDENTITY §5.6).
#[uniffi::export]
pub fn subsystem_link(projection: String, account: String, member: String, at: i64) -> Result<String, CoreError> {
    wrap(api::subsystem_link(&projection, &account, &member, at))
}

/// The shipped Dual type's id and the payloads that write it (IDENTITY §5.4.1).
#[uniffi::export]
pub fn dual_template(account_id: String) -> String {
    api::dual_template(&account_id)
}

#[uniffi::export]
pub fn relationship_picker(input: String) -> String {
    api::relationship_picker(&input)
}

#[uniffi::export]
pub fn relationship_rows(input: String) -> String {
    api::relationship_rows(&input)
}

/// D-132: Notes' `#tags`, per message and as chips (`chorus_core::api::note_tags`).
#[uniffi::export]
pub fn note_tags(messages_json: String) -> Result<String, CoreError> {
    wrap(api::note_tags(&messages_json))
}

/// A message search box → query JSON (SPEC §5.3: words, from:, in:, has:, before:/after:,
/// is:pinned), or an error with `{"pos", "message"}`.
#[uniffi::export]
pub fn search_parse(query: String) -> Result<String, CoreError> {
    wrap(api::search_parse(&query))
}

/// Query JSON, candidate messages (JSON array of `{text, cw?, authors: [[id, name]], channel:
/// [id, name], at, mimes, link, pinned}`) and `{now, tz_offset_min}` → indexes that match. Local
/// search filters through this so it finds what `GET /search/messages` finds.
#[uniffi::export]
pub fn search_filter(query_json: String, candidates_json: String, context_json: String) -> Result<String, CoreError> {
    wrap(api::search_filter(&query_json, &candidates_json, &context_json))
}

#[uniffi::export]
pub fn notify_preset(name: String) -> Result<String, CoreError> {
    wrap(api::notify_preset(&name))
}

#[uniffi::export]
pub fn adapt_color(color: String, dark: bool, intensity: String) -> String {
    api::adapt_color(&color, dark, &intensity)
}

#[uniffi::export]
pub fn hlc_tick(last: String, node: u32, now_ms: u64) -> Result<String, CoreError> {
    wrap(api::hlc_tick(&last, node, now_ms))
}

#[uniffi::export]
pub fn hlc_observe(last: String, node: u32, remote: String, now_ms: u64) -> Result<String, CoreError> {
    wrap(api::hlc_observe(&last, node, &remote, now_ms))
}

/// Stage plan (screenshot view): items + definition → `{"rows", "names"}`.
#[uniffi::export]
pub fn stage_plan(items_json: String, definition_json: String) -> Result<String, CoreError> {
    wrap(api::stage_plan(&items_json, &definition_json))
}

/// A new UUIDv7 id (`random` = 10 bytes).
#[uniffi::export]
pub fn new_id(now_ms: u64, random: Vec<u8>) -> Result<String, CoreError> {
    let r: [u8; 10] = random
        .get(..10)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| CoreError::Invalid { reason: "need 10 random bytes".into() })?;
    Ok(chorus_core::id::new_id(now_ms, r))
}

/// Preview a PluralKit import: `{"members", "groups", "switches", "warnings"}`.
#[uniffi::export]
pub fn plan_pluralkit(export_json: String, scope: String) -> Result<String, CoreError> {
    wrap(api::JsonReplica::plan_pluralkit(&export_json, &scope))
}

// ---- sealing (docs/ENCRYPTION.md §3, §4.9) ----
//
// Track E's layouts and ciphers, one export per `chorus_core::api` entry point and no logic here.
// Byte strings cross as base64url without padding; a refusal is its stable code (`bad_base64`,
// `open_failed`, …) in `CoreError.Invalid`, and malformed arguments are `bad_input`. The vectors in
// `fixtures/crypto/` pin every one of them (android `SealConformanceTest` runs them from Kotlin).

/// The padded length of a plaintext of `len` bytes (§3.4).
#[uniffi::export]
pub fn seal_padded_len(len: u32) -> String {
    api::seal_padded_len(len)
}

/// Whether `n` is a length padding can produce (§3.4).
#[uniffi::export]
pub fn seal_is_padded_len(n: u32) -> String {
    api::seal_is_padded_len(n)
}

/// The padded bytes of a plaintext: the plaintext, `0x80`, then `0x00` (§3.4).
#[uniffi::export]
pub fn seal_pad(plain_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_pad(&plain_b64))
}

/// The plaintext of padded bytes; anything but `0x80` then zeros is `bad_padding` (§3.4).
#[uniffi::export]
pub fn seal_unpad(padded_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_unpad(&padded_b64))
}

/// Associated data (§3.3): `{"scope","table","row","path","bound":[[name, value], …]}`.
#[uniffi::export]
pub fn seal_ad(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_ad(&input_json))
}

/// An envelope's form, key ids and nonce (§3.1): `{"form":"k","kids":[…],"nonce","ct_len"}` or
/// `{"form":"w","kids":[…]}` in list order.
#[uniffi::export]
pub fn seal_envelope_check(envelope_json: String) -> Result<String, CoreError> {
    wrap(api::seal_envelope_check(&envelope_json))
}

/// A wrap's associated data: `"chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)` (§4.9).
#[uniffi::export]
pub fn seal_wrap_ad(what: String, to: String, context_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_wrap_ad(&what, &to, &context_b64))
}

/// A MAC statement: `"chorus-mac/1" 0x00 lp(purpose) lp(account) ‖ fields` (§4.9).
#[uniffi::export]
pub fn seal_mac_statement(purpose: String, account: String, fields_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_mac_statement(&purpose, &account, &fields_b64))
}

/// A signature statement: `"chorus-sig/1" 0x00 lp(purpose) lp(account) u32be(e) ‖ fields` (§4.9).
#[uniffi::export]
pub fn seal_sig_statement(purpose: String, account: String, e: u32, fields_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_sig_statement(&purpose, &account, e, &fields_b64))
}

/// `kid(Q) = b64(SHA-256(SPKI(Q))[0..16])`, 22 characters (§4.9).
#[uniffi::export]
pub fn seal_kid_public(spki_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_kid_public(&spki_b64))
}

/// The recovery code for its 16 secret bytes: twelve BIP-39 English words (§4.9, D-342).
#[uniffi::export]
pub fn seal_recovery_code(secret_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_code(&secret_b64))
}

/// A typed recovery code back to its 16 secret bytes: `typo` when it is not one (§4.9).
#[uniffi::export]
pub fn seal_recovery_code_decode(typed: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_code_decode(&typed))
}

/// Shamir's split of a 32-byte secret into `n` shares, any `t` of which recover it (§4.9).
#[uniffi::export]
pub fn seal_shamir_split(secret_b64: String, t: u32, n: u32, random_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_shamir_split(&secret_b64, t, n, &random_b64))
}

/// Shamir's combine over exactly the shares given (a JSON array of base64url shares).
#[uniffi::export]
pub fn seal_shamir_combine(shares_json: String) -> Result<String, CoreError> {
    wrap(api::seal_shamir_combine(&shares_json))
}

/// The chunk layout of a plain file of `len` bytes with a 7-byte prefix (§3.6).
#[uniffi::export]
pub fn seal_file_plan(len: u32, prefix_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_file_plan(len, &prefix_b64))
}

/// The sealed paths of one kind and the rule that names their key (§2.1): `[{path, rule, field}]`.
#[uniffi::export]
pub fn seal_classes(kind: String) -> Result<String, CoreError> {
    wrap(api::seal_classes(&kind))
}

/// One op's payload classified (§2.2): `{sealed: [{path, rule, field}], plain: [path]}`.
#[uniffi::export]
pub fn seal_classify(op_json: String) -> Result<String, CoreError> {
    wrap(api::seal_classify(&op_json))
}

/// Where the sealed value at `path` lives (§3.3): `{scope, table, row, path}`.
#[uniffi::export]
pub fn seal_coordinates(op_json: String, path: String) -> Result<String, CoreError> {
    wrap(api::seal_coordinates(&op_json, &path))
}

/// The plain values the envelope at `path` binds, in §3.3's order: `[[name, value], …]`.
#[uniffi::export]
pub fn seal_bound(op_json: String, path: String, created_json: String) -> Result<String, CoreError> {
    wrap(api::seal_bound(&op_json, &path, &created_json))
}

/// What to seal in one op (§3.3): `{input, slots: [{path, rule, field, coordinates, bound, ad, canonical}]}`.
/// `created_json` is the creating op `{account_id, payload}` for an edit, or empty.
#[uniffi::export]
pub fn seal_op_plan(op_json: String, created_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_plan(&op_json, &created_json))
}

/// What to seal when resealing an op after `stale_key` (§8.2): as `seal_op_plan`, from the op's
/// plaintext only; an op that still holds an envelope is `bad_input`. An open result is a retry
/// source only if its `locked` and `newer` lists are empty.
#[uniffi::export]
pub fn seal_op_reseal(op_json: String, created_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_reseal(&op_json, &created_json))
}

/// The op with each envelope put back at its planned path: the op and creating op that were
/// planned and `{input, slots: [{path, envelope}]}` in, the op out.
#[uniffi::export]
pub fn seal_op_finish(op_json: String, created_json: String, slots_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_finish(&op_json, &created_json, &slots_json))
}

/// The op with each opened value put back at its path (§8.3's refill): the op, the creating op (as
/// `seal_op_open_plan` took it) and `[{path, value}]` in, the op out. Every sealed path must appear;
/// a locked or newer field is `null` (a newer one only).
#[uniffi::export]
pub fn seal_op_open_finish(op_json: String, created_json: String, slots_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_open_finish(&op_json, &created_json, &slots_json))
}

/// Every sealed value of an op opened with the caller's keys (§8.3): `{ok: true, op, locked?, newer?}`
/// or `{ok: false, failures}`; `keys_json` maps a rule (or `audience:<field>`) to base64url keys.
#[uniffi::export]
pub fn seal_op_open(op_json: String, created_json: String, keys_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_open(&op_json, &created_json, &keys_json))
}

/// The server's keyless view of a sealed op (§8.2): `{ok, failures: [[path, code], …]}`.
#[uniffi::export]
pub fn seal_op_check(op_json: String) -> Result<String, CoreError> {
    wrap(api::seal_op_check(&op_json))
}

/// A root's one statement: epoch, kid, p, both SPKIs, reason and at (§4.9), base64url.
#[uniffi::export]
pub fn seal_root_fields(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_root_fields(&input_json))
}

/// The statement the link key's HMAC covers (§4.9).
#[uniffi::export]
pub fn seal_linked_statement(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_linked_statement(&input_json))
}

/// The text `seal_sig` signs (§4.1).
#[uniffi::export]
pub fn seal_seal_sig_input(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_seal_sig_input(&input_json))
}

/// The recovery secret of §4.9, base64url.
#[uniffi::export]
pub fn seal_recovery_secret(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_secret(&input_json))
}

/// A recovery secret back to its four parts.
#[uniffi::export]
pub fn seal_recovery_secret_decode(secret_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_secret_decode(&secret_b64))
}

/// The comparison code's 10 secret bytes as a person reads them (§4.9).
#[uniffi::export]
pub fn seal_approve_code(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_approve_code(&input_json))
}

/// A typed comparison code back to its 10 bytes.
#[uniffi::export]
pub fn seal_approve_code_decode(typed: String) -> Result<String, CoreError> {
    wrap(api::seal_approve_code_decode(&typed))
}

/// A pinned signing key's fingerprint, 12 groups of five digits (§4.7).
#[uniffi::export]
pub fn seal_fingerprint(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_fingerprint(&input_json))
}

/// A root's MAC: `mac` over the fields, the roster and `revoked` (§4.9).
#[uniffi::export]
pub fn seal_root_mac(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_root_mac(&input_json))
}

/// Whether a root's MAC is the one this record makes.
#[uniffi::export]
pub fn seal_root_mac_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_root_mac_check(&input_json))
}

/// A root's `self` or `chain`: `{"statement", "sig"}` (§4.9).
#[uniffi::export]
pub fn seal_root_sig(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_root_sig(&input_json))
}

/// Whether a root signature verifies under that key.
#[uniffi::export]
pub fn seal_root_sig_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_root_sig_check(&input_json))
}

/// A `key.device`'s MAC (§4.9).
#[uniffi::export]
pub fn seal_device_mac(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_device_mac(&input_json))
}

/// Whether a `key.device`'s MAC is the one this record makes.
#[uniffi::export]
pub fn seal_device_mac_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_device_mac_check(&input_json))
}

/// The `link` tag of a device that redeemed a Link (§4.9).
#[uniffi::export]
pub fn seal_linked(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_linked(&input_json))
}

/// Whether a `link` tag is this device's under that Link secret.
#[uniffi::export]
pub fn seal_linked_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_linked_check(&input_json))
}

/// `seal_sig`: `{"statement", "sig"}` for the device's seal key (§4.1).
#[uniffi::export]
pub fn seal_seal_sig(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_seal_sig(&input_json))
}

/// Whether `seal_sig` verifies under the device's own key.
#[uniffi::export]
pub fn seal_seal_sig_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_seal_sig_check(&input_json))
}

/// A `key.token`'s MAC (§4.9).
#[uniffi::export]
pub fn seal_token_mac(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_token_mac(&input_json))
}

/// Whether a `key.token`'s MAC is the one this record makes.
#[uniffi::export]
pub fn seal_token_mac_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_token_mac_check(&input_json))
}

/// A `key.recovery`'s MAC (§4.9).
#[uniffi::export]
pub fn seal_recovery_mac(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_mac(&input_json))
}

/// Whether a `key.recovery`'s MAC is the one this record makes.
#[uniffi::export]
pub fn seal_recovery_mac_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_recovery_mac_check(&input_json))
}

/// The `approve` tag under a comparison code (§4.9).
#[uniffi::export]
pub fn seal_approve(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_approve(&input_json))
}

/// Whether that code made the `approve` tag.
#[uniffi::export]
pub fn seal_approve_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_approve_check(&input_json))
}

/// The `request` tag one friend checks (§4.9).
#[uniffi::export]
pub fn seal_request(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_request(&input_json))
}

/// Whether it is this holder's `request` tag under that code.
#[uniffi::export]
pub fn seal_request_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_request_check(&input_json))
}

/// The `proof` tag written beside an approved root's wrap (§4.9).
#[uniffi::export]
pub fn seal_proof(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_proof(&input_json))
}

/// Whether that code made the `proof` tag for that root.
#[uniffi::export]
pub fn seal_proof_check(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_proof_check(&input_json))
}

/// `HKDF-SHA256(ikm = input, salt = empty, info = label)`, 32 bytes (§4.9).
#[uniffi::export]
pub fn seal_hkdf(input_b64: String, label: String) -> Result<String, CoreError> {
    wrap(api::seal_hkdf(&input_b64, &label))
}

/// `kid(S) = b64(HKDF(S, "chorus/v1/kid")[0..16])`, 22 characters (§4.9).
#[uniffi::export]
pub fn seal_kid(secret_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_kid(&secret_b64))
}

/// A P-256 key pair from its 32-byte scalar: PKCS#8, SPKI, the point and both JWK forms (§4.9).
#[uniffi::export]
pub fn seal_keypair(scalar_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_keypair(&scalar_b64))
}

/// Seal a JSON value under a key: `{"key","nonce","ad","value"}` gives the `k` envelope (§3.1).
#[uniffi::export]
pub fn seal_seal(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_seal(&input_json))
}

/// Seal a JSON value for several audiences: `{"content_key","nonce","ad","value","audiences":
/// [{"key","wrap_nonce"}, …]}` gives the `w` envelope (§3.5).
#[uniffi::export]
pub fn seal_seal_multi(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_seal_multi(&input_json))
}

/// Open an envelope with any of the keys held; `no_key`/`open_failed` when none opens it (§3.5).
#[uniffi::export]
pub fn seal_open(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_open(&input_json))
}

/// A symmetric wrap of a secret: `{"key","nonce","secret","what","to","context"}` (§4.9).
#[uniffi::export]
pub fn seal_wrap(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_wrap(&input_json))
}

/// Open a symmetric wrap; `open_failed` when the `what`, `to` or `context` differs (§4.9).
#[uniffi::export]
pub fn seal_unwrap(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_unwrap(&input_json))
}

/// An ECIES wrap to a public key (§4.9).
#[uniffi::export]
pub fn seal_ecies_wrap(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_ecies_wrap(&input_json))
}

/// Open an ECIES wrap with the recipient's PKCS#8 private key; `bad_point` for a bad `E`.
#[uniffi::export]
pub fn seal_ecies_unwrap(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_ecies_unwrap(&input_json))
}

/// `HMAC-SHA256(key, statement)`, 32 bytes (§4.9).
#[uniffi::export]
pub fn seal_mac(key_b64: String, statement_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_mac(&key_b64, &statement_b64))
}

/// Whether a MAC tag matches, in constant time.
#[uniffi::export]
pub fn seal_mac_verify(key_b64: String, statement_b64: String, tag_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_mac_verify(&key_b64, &statement_b64, &tag_b64))
}

/// ECDSA P-256/SHA-256 over a signature statement, deterministic: `r ‖ s`, 64 bytes (§4.9).
#[uniffi::export]
pub fn seal_sign(private_pkcs8_b64: String, statement_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_sign(&private_pkcs8_b64, &statement_b64))
}

/// Whether a signature verifies: `false` when a well-formed one does not, `bad_point`/
/// `bad_signature` for a malformed key or signature.
#[uniffi::export]
pub fn seal_verify(spki_b64: String, statement_b64: String, sig_b64: String) -> Result<String, CoreError> {
    wrap(api::seal_verify(&spki_b64, &statement_b64, &sig_b64))
}

/// Seal a whole file: `{"file_key","thumb","prefix","plain"}` gives `{"blob","size","hash"}` (§3.6).
#[uniffi::export]
pub fn seal_file_seal(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_file_seal(&input_json))
}

/// Open a whole file: `{"file_key","thumb","blob"}` gives the plain file (§3.6).
#[uniffi::export]
pub fn seal_file_open(input_json: String) -> Result<String, CoreError> {
    wrap(api::seal_file_open(&input_json))
}

/// The device's replica (engine + in-memory store + clock). See `chorus_core::replica`.
#[derive(uniffi::Object)]
pub struct CoreReplica(std::sync::Mutex<api::JsonReplica>);

impl CoreReplica {
    fn lock(&self) -> std::sync::MutexGuard<'_, api::JsonReplica> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[uniffi::export]
impl CoreReplica {
    #[uniffi::constructor]
    pub fn new(device_id: String, node: u32) -> std::sync::Arc<Self> {
        std::sync::Arc::new(CoreReplica(std::sync::Mutex::new(api::JsonReplica::new(&device_id, node))))
    }

    #[uniffi::constructor]
    pub fn restore(
        device_id: String,
        node: u32,
        meta_json: String,
        ops_json: String,
        hlc_last: String,
    ) -> Result<std::sync::Arc<Self>, CoreError> {
        let r = api::JsonReplica::restore(&device_id, node, &meta_json, &ops_json, &hlc_last)
            .map_err(|reason| CoreError::Invalid { reason })?;
        Ok(std::sync::Arc::new(CoreReplica(std::sync::Mutex::new(r))))
    }

    pub fn create(&self, new_op_json: String, device_now_json: String, random: Vec<u8>) -> Result<String, CoreError> {
        wrap(self.lock().create(&new_op_json, &device_now_json, &random))
    }

    /// A windowed replica (SYNC §6.5): keep message-family ops written since `window` (epoch
    /// ms), or everything (`null`); takes effect at the next connect. Android keeps everything.
    pub fn set_window(&self, window: Option<i64>) {
        self.lock().set_window(window);
    }

    pub fn connect(&self, clock_json: String, token: String) -> Result<String, CoreError> {
        wrap(self.lock().connect(&clock_json, &token))
    }

    pub fn on_frame(&self, frame_json: String, now: i64) -> Result<String, CoreError> {
        wrap(self.lock().on_frame(&frame_json, now))
    }

    pub fn disconnect(&self) {
        self.lock().disconnect();
    }

    /// "Sync everything now": frames asking for every scope again (JSON array; empty unless live).
    pub fn recheck(&self) -> String {
        self.lock().recheck()
    }

    /// Scopes still being repaired after a digest mismatch (JSON array).
    pub fn repairing(&self) -> String {
        self.lock().repairing()
    }

    /// Every version of an edited message or post, oldest first (JSON array of
    /// `{rev, op_id, original, fields: {text, entities, cw?, title?, segments?}, at, hlc, device_id}`;
    /// SPEC §5.3 edit history, the same rule as `GET /messages/{id}/revisions`).
    pub fn revisions(&self, entity: String) -> String {
        self.lock().revisions(&entity)
    }

    /// On-demand owner history. Clients cache it by the account front revision, off hot paths.
    pub fn front_system_history(&self, account_id: String) -> String {
        self.lock().front_system_history(&account_id)
    }

    pub fn effective_front_history(&self, account_id: String, front_id: String) -> String {
        self.lock().effective_front_history(&account_id, &front_id)
    }

    /// `{member id: ms}`: when each of our members last stopped fronting, over all our fronts (D-527).
    pub fn last_leaves(&self, account_id: String) -> String {
        self.lock().last_leaves(&account_id)
    }

    /// The chats this account lost (D-453; JSON `{since: {id: ms}, last: {id: ms}, rows: {channel, space}}`, `{}`
    /// while there are none): what the chat list greys and an opened one says.
    pub fn lost_chats(&self) -> String {
        self.lock().lost_chats()
    }

    /// All the held-changes screens show (JSON `{on, checking, settling, quarantined, paused, waiting_remaps,
    /// items, outcomes, ops}`; I2b): `on` is false, and the rest empty, unless the server sent held evidence.
    pub fn held_view(&self) -> Result<String, CoreError> {
        wrap(self.lock().held_answer(r#"{"view":true}"#))
    }

    /// Whether the held item `item_id` may be erased (D-262 as this device can tell; I2a2a step 4).
    pub fn can_erase_held(&self, item_id: String) -> Result<bool, CoreError> {
        let question = serde_json::json!({ "can_erase": item_id }).to_string();
        Ok(wrap(self.lock().held_answer(&question))? == "true")
    }

    /// After every `welcome` and `caught`: the blobs (hashes, JSON array) named by ops that began to go back
    /// to a restored server since the last call. Upload the ones it has a copy of; that server lost newer files.
    pub fn restoring_blobs(&self) -> String {
        self.lock().restoring_blobs()
    }

    pub fn take_changes(&self) -> String {
        self.lock().take_changes()
    }

    pub fn projection(&self) -> String {
        self.lock().projection()
    }

    /// Only what changed since the last call (`{"full": true}` the first time).
    pub fn projection_delta(&self) -> String {
        self.lock().projection_delta()
    }

    pub fn state(&self) -> String {
        self.lock().state()
    }

    pub fn pending_count(&self) -> u64 {
        self.lock().pending_count()
    }

    /// How many of `pending_count` nothing on this connection can move now: they wait for a later time, or for
    /// another connection.
    pub fn deferred_count(&self) -> u64 {
        self.lock().deferred_count()
    }

    /// Nothing left before a background socket may close: no catch-up, check or repair due and no
    /// restore copy pending (D-467). The worker also waits for the outbox to hold only what is deferred.
    pub fn settled(&self) -> bool {
        self.lock().settled()
    }

    pub fn rejected(&self) -> String {
        self.lock().rejected()
    }

    /// Refused ops with why, oldest first (JSON array of `{id, kind, scope, entity_id, member_id,
    /// payload, at, code, message}`): SYNC §7 *Sync issues* (show the reason, let the text be copied).
    pub fn sync_issues(&self) -> String {
        self.lock().sync_issues()
    }

    /// Forget a refused op once seen; it comes out in `take_changes().removed`.
    pub fn dismiss_issue(&self, id: String) -> bool {
        self.lock().dismiss_issue(&id)
    }

    /// `confirmed`, `refused`, `pending` or `unknown`: where a local op stands (F10.4 Fixed).
    pub fn op_status(&self, id: String) -> String {
        self.lock().op_status(&id)
    }

    /// Slow mode (D-076): frames for held ops whose wait is over (JSON array). Call it at the
    /// soonest `until` of `held()`.
    pub fn tick(&self, now: i64) -> String {
        self.lock().tick(now)
    }

    /// Held ops, soonest first (JSON array of `{id, until}`): show "sending in N s · Cancel".
    pub fn held(&self) -> String {
        self.lock().held()
    }

    /// Cancel a held op; it comes out in `take_changes().removed`.
    pub fn cancel_held(&self, id: String) -> bool {
        self.lock().cancel_held(&id)
    }

    /// → `{"added": n, "frames": […]}`. Safe to repeat.
    pub fn import_pluralkit(
        &self,
        export_json: String,
        scope: String,
        device_now_json: String,
    ) -> Result<String, CoreError> {
        wrap(self.lock().import_pluralkit(&export_json, &scope, &device_now_json))
    }
}

/// The record-aware contract (D-488 phase 2C, `JsonReplica::*_records`; SYNC §7.3). The app keeps
/// to one contract. Room stores each record's `json` text as is; every frame list is a JSON array
/// of complete wire strings, each sent unchanged.
#[uniffi::export]
impl CoreReplica {
    /// Build from what is saved: `rows_json` is the JSON array of the stored record texts (or
    /// `{id, record_format, json}` rows, or older plain ops), `meta_json` the saved metadata text.
    #[uniffi::constructor]
    pub fn restore_records(
        device_id: String,
        node: u32,
        meta_json: String,
        rows_json: String,
        hlc_last: String,
    ) -> Result<std::sync::Arc<Self>, CoreError> {
        let r = api::JsonReplica::restore_records(&device_id, node, &meta_json, &rows_json, &hlc_last)
            .map_err(|reason| CoreError::Invalid { reason })?;
        Ok(std::sync::Arc::new(CoreReplica(std::sync::Mutex::new(r))))
    }

    /// What to save: `{"v":2,"ops":[{"id","record_format","json"}],"removed","meta_json"?,"hlc_last",
    /// "local_ids"}`. Store `json` and `meta_json` as the strings they are.
    pub fn take_record_changes(&self) -> String {
        self.lock().take_record_changes()
    }

    /// A frame's raw text in → wire strings to send. An error means the socket's stream stopped:
    /// close it and connect again (every later frame of it is refused unapplied).
    pub fn on_frame_records(&self, frame_json: String, now: i64) -> Result<String, CoreError> {
        wrap(self.lock().on_frame_records(&frame_json, now))
    }

    pub fn tick_records(&self, now: i64) -> String {
        self.lock().tick_records(now)
    }

    pub fn recheck_records(&self) -> String {
        self.lock().recheck_records()
    }

    /// `{"op": …, "frames": [wire string, …]}`.
    pub fn create_records(
        &self,
        new_op_json: String,
        device_now_json: String,
        random: Vec<u8>,
    ) -> Result<String, CoreError> {
        wrap(self.lock().create_records(&new_op_json, &device_now_json, &random))
    }

    pub fn relationship_warnings(&self, input: String) -> Result<String, CoreError> {
        wrap(self.lock().relationship_warnings(&input))
    }

    /// Ops that stand or fall together (`[{id, kind, scope, entity_id, payload}]`) →
    /// `{"ids": […], "frames": [wire string, …]}`; an error means none was added.
    pub fn create_batch(&self, ops_json: String, device_now_json: String) -> Result<String, CoreError> {
        wrap(self.lock().create_batch(&ops_json, &device_now_json))
    }

    /// [`create_batch`] for ops that must also arrive together (SYNC §6.5): one push batch, taken
    /// by the server all or none.
    pub fn create_unit(&self, ops_json: String, device_now_json: String) -> Result<String, CoreError> {
        wrap(self.lock().create_unit(&ops_json, &device_now_json))
    }

    /// `{"remaps": […]}`: the account's remaps in order, each with its companion ops (IDENTITY §4.7).
    pub fn remaps(&self, account_id: String) -> String {
        self.lock().remaps(&account_id)
    }

    /// The capabilities the next hello states (JSON array of names, IDENTITY §11.2).
    pub fn set_caps(&self, caps_json: String) -> Result<(), CoreError> {
        self.lock().set_caps(&caps_json).map_err(|reason| CoreError::Invalid { reason })
    }

    /// `{"added": n, "frames": [wire string, …]}`. Safe to repeat.
    pub fn import_pluralkit_records(
        &self,
        export_json: String,
        scope: String,
        device_now_json: String,
    ) -> Result<String, CoreError> {
        wrap(self.lock().import_pluralkit_records(&export_json, &scope, &device_now_json))
    }
}

// ---- R2r device resolver bindings (IDENTITY_STEP2 row R2r) ----

#[uniffi::export]
pub fn maybe_renew_time_rules(input: String) -> Result<String, CoreError> {
    wrap(api::maybe_renew_time_rules(&input))
}

#[uniffi::export]
pub fn identity_preview_type(cfg: String, moment: String, change: String) -> Result<String, CoreError> {
    wrap(api::identity_preview_type(&cfg, &moment, &change))
}

#[uniffi::export]
pub fn identity_preview_relation(cfg: String, moment: String, change: String) -> Result<String, CoreError> {
    wrap(api::identity_preview_relation(&cfg, &moment, &change))
}

/// The device resolver DTO (`chorus_core::api::identity_resolve`): `cfg` is `{config}` or
/// `{projection, account}`, `moment` is `{at, presence, reader?, chats?, query?}`.
#[uniffi::export]
pub fn identity_resolve(cfg: String, moment: String) -> Result<String, CoreError> {
    wrap(api::identity_resolve(&cfg, &moment))
}

/// All four D-540 starter templates keyed by lowercase name (`chorus_core::api::relation_templates`).
#[uniffi::export]
pub fn relation_templates(account_id: String) -> String {
    api::relation_templates(&account_id)
}

/// Capability names for prefix + ops filtered to the server's explicit enabled caps (D-536).
#[uniffi::export]
pub fn needs_for_ops(prefix: String, ops_json: String, enabled_caps: String) -> Result<String, CoreError> {
    wrap(api::needs_for_ops(&prefix, &ops_json, &enabled_caps))
}
