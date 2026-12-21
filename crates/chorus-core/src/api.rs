//! JSON-in / JSON-out entry points shared by the FFI (Android, UniFFI) and wasm (web) wrappers.
//!
//! Every function takes and returns plain strings so both bindings stay one-liners and the
//! wire shapes are exactly the documented JSON (DATA_MODEL.md). Errors are `Err(String)` with a
//! human-readable message (feed errors are JSON `{pos, message}` for the editor).

use crate::map::Map as BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::color::{self, Intensity, Theme};
use crate::front::{self, FrontOp};
use crate::hlc::{Hlc, HlcClock};
use crate::op::{self, Known, Op};
use crate::server_auth::{self, FormatError, Record};
use crate::speaker::{self, Options, Speaker};
use crate::sync::Frame;
use crate::text::{self, MentionTarget, Resolver, Rich};
use crate::{feed, model};

fn js<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

/// Through a `Value`: then every type is deserialized from `Value` only, not also from text, which
/// halves the serde code in the web core (R25, NOTES.md). Bulk op lists use [`parse_ops`].
fn parse<T: for<'de> Deserialize<'de>>(what: &str, s: &str) -> Result<T, String> {
    let v = parse_value(what, s)?;
    serde_json::from_value(v).map_err(|e| format!("bad {what} JSON: {e}"))
}

fn parse_value(what: &str, s: &str) -> Result<Value, String> {
    serde_json::from_str(s).map_err(|e| format!("bad {what} JSON: {e}"))
}

/// Op lists straight from text: opening 100k ops through a `Value` tree was ~25 % slower.
fn parse_ops(s: &str) -> Result<Vec<Op>, String> {
    serde_json::from_str(s).map_err(|e| format!("bad ops JSON: {e}"))
}

/// The legacy facade's saved and handoff rows (`restore`, `add_ops`, `absorb`, `adopt_local`) are
/// unsigned ops. `Op` ignores unknown keys, so a row carrying a receipt would be stored without it
/// and could later be sent again as unsigned history: refuse the whole list before any of it is
/// applied (D-488). Only text that could name the key, even escaped, is scanned row by row.
fn parse_unsigned_rows(s: &str) -> Result<Vec<Op>, String> {
    use server_auth::json::{array_spans, has_evidence};

    if s.contains(server_auth::EVIDENCE_FIELD) || s.contains(r"\u") {
        let bad = |e: FormatError| format!("bad ops JSON: {e}");
        for row in array_spans(s).map_err(bad)? {
            if has_evidence(row).map_err(bad)? {
                return Err("server-authenticated rows require a record-aware replica".into());
            }
        }
    }
    parse_ops(s)
}

pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Names the markup parser resolves: `{"mentions": {"kai": {"target_type": "member",
/// "target_id": "…"}}, "emoji": {"kai_wave": "<emoji id>"}, "headings": true}`. Missing = none;
/// `headings` (posts and journal entries, D-134) reads `# `/`## ` lines as headings.
#[derive(Deserialize, Default)]
pub struct Names {
    #[serde(default)]
    mentions: BTreeMap<String, MentionName>,
    #[serde(default)]
    emoji: BTreeMap<String, String>,
    #[serde(default)]
    headings: bool,
}

#[derive(Deserialize)]
struct MentionName {
    target_type: MentionTarget,
    #[serde(default)]
    target_id: Option<String>,
}

impl Resolver for Names {
    fn mention(&self, name: &str) -> Option<(MentionTarget, Option<String>)> {
        if name == "front" {
            return Some((MentionTarget::Front, None));
        }
        let m = self.mentions.get(name).or_else(|| self.mentions.get(&name.to_lowercase()))?;
        Some((m.target_type, m.target_id.clone()))
    }
    fn emoji(&self, name: &str) -> Option<String> {
        self.emoji.get(name).cloned()
    }
    fn headings(&self) -> bool {
        self.headings
    }
}

fn names(json: &str) -> Result<Names, String> {
    if json.trim().is_empty() { Ok(Names::default()) } else { parse("names", json) }
}

/// Native editor trace. No new wire format or WASM export.
#[cfg(feature = "editor")]
pub fn parse_markup_mapped(src: &str, names_json: &str) -> Result<String, String> {
    let (rich, sources) = text::parse_mapped(src, &names(names_json)?);
    Ok(js(&serde_json::json!({"text": rich.text, "entities": rich.entities, "sources": sources})))
}

/// One account's members (`handles::Input`) → `{member_id: {"default", "claimed", "shown"}}` (D-126).
pub fn member_handles(input_json: &str) -> Result<String, String> {
    Ok(js(&crate::handles::member_handles(&parse("handles input", input_json)?)))
}

/// Markup → `{"text", "entities"}`.
pub fn parse_markup(src: &str, names_json: &str) -> Result<String, String> {
    Ok(js(&text::parse(src, &names(names_json)?)))
}

/// `{"text", "entities"}` → markup for editing. Entities this core can't read are dropped
/// ([`Rich::lenient`]), so a newer client's formatting never stops an older one from editing.
pub fn to_markup(rich_json: &str) -> Result<String, String> {
    let v: Value = parse("rich text", rich_json)?;
    if !v.get("text").is_some_and(Value::is_string) {
        return Err("bad rich text JSON: missing text".into());
    }
    Ok(text::to_markup(&Rich::lenient(&v)))
}

#[derive(Deserialize)]
struct SpeakerIn {
    member_id: String,
    #[serde(default)]
    sigils: Vec<String>,
    #[serde(default)]
    proxy_tags: Vec<speaker::ProxyTag>,
}

#[derive(Deserialize)]
struct OptionsIn {
    #[serde(default = "yes")]
    sigils: bool,
    #[serde(default = "yes")]
    segments: bool,
    #[serde(default)]
    tags_case_sensitive: bool,
}

fn yes() -> bool {
    true
}

/// What was typed → `{"rich", "segments", "authors", "explicit"}` (SPEC.md §5.2).
pub fn compose(
    src: &str,
    speakers_json: &str,
    options_json: &str,
    default_authors_json: &str,
    names_json: &str,
) -> Result<String, String> {
    let sp: Vec<SpeakerIn> = parse("speakers", speakers_json)?;
    let speakers: Vec<Speaker> = sp
        .into_iter()
        .map(|s| Speaker { member_id: s.member_id, sigils: s.sigils, proxy_tags: s.proxy_tags })
        .collect();
    let o: OptionsIn =
        if options_json.trim().is_empty() { parse("options", "{}")? } else { parse("options", options_json)? };
    let opts = Options { sigils: o.sigils, segments: o.segments, tags_case_sensitive: o.tags_case_sensitive };
    let defaults: Vec<String> = parse("default authors", default_authors_json)?;
    Ok(js(&speaker::compose(src, &speakers, opts, &defaults, &names(names_json)?)))
}

pub fn identity_shown(projection: &str, account: &str, at: i64) -> Result<String, String> {
    Ok(js(&crate::identity::identity_shown(&parse_value("projection", projection)?, account, at)))
}

/// Ops (JSON array) → `{"switches", "intervals", "current"}` for one account.
pub fn fold_front(ops_json: &str) -> Result<String, String> {
    let ops = parse_ops(ops_json)?;
    let fronts: Vec<FrontOp> = ops.iter().filter_map(|o| FrontOp::from_op(o).ok()).collect();
    Ok(js(&front::fold(&fronts)))
}

/// Own-account named fronts only. Event/sync integration supplies the canonical input state;
/// follower APIs must build their reveal-time view separately (NOTIFICATIONS §5).
pub fn resolve_front_system(system_json: &str) -> Result<String, String> {
    let system: crate::front_system::System = parse("front system", system_json)?;
    Ok(js(&system.resolve()))
}

/// Own-account definitions, saved presence histories and current effective named fronts.
/// This does not authorize reads or expose a follower view. Runtime integration is separate.
pub fn fold_front_system(account_id: &str, ops_json: &str) -> Result<String, String> {
    if !crate::id::is_valid_id(account_id) {
        return Err("bad account ID".into());
    }
    let ops = parse_ops(ops_json)?;
    Ok(js(&crate::front_history::fold(account_id, &ops)))
}

/// Own-account effective history only; follower views require separate reveal-time filtering.
pub fn front_effective_history(account_id: &str, front_id: &str, ops_json: &str) -> Result<String, String> {
    if !crate::id::is_valid_id(account_id) || !crate::id::is_valid_id(front_id) {
        return Err("bad account or front ID".into());
    }
    let ops = parse_ops(ops_json)?;
    Ok(js(&crate::front_effective::fold(account_id, front_id, &ops)))
}

/// Own or effective named-front intervals, already clamped to the requested window. Independent
/// layer/front IDs remain in the totals. Split at supplied timezone changes before day counting.
pub fn named_front_daily(intervals_json: &str, now: i64, offsets_json: &str) -> Result<String, String> {
    let intervals: Vec<crate::front_history::Interval> = parse("named-front intervals", intervals_json)?;
    let mut offsets: Vec<(i64, i32)> = parse("UTC offsets", offsets_json)?;
    crate::sort::by_key(&mut offsets, |x| x.0);
    let at = |t: i64| {
        let idx = offsets.partition_point(|(start, _)| *start <= t);
        offsets.get(idx.saturating_sub(1)).map_or(0, |(_, offset)| *offset)
    };
    let mut split = Vec::new();
    for interval in intervals {
        let end = interval.end_at.unwrap_or(now).min(now);
        let mut start = interval.start_at;
        let first = offsets.partition_point(|(t, _)| *t <= start);
        let last = offsets.partition_point(|(t, _)| *t < end).max(first);
        for &(transition, _) in &offsets[first..last] {
            if transition <= start {
                continue;
            }
            let mut piece = interval.clone();
            piece.start_at = start;
            piece.end_at = Some(transition);
            split.push(piece);
            start = transition;
        }
        let mut piece = interval;
        piece.start_at = start;
        piece.end_at = Some(end);
        split.push(piece);
    }
    Ok(js(&crate::front_history::own_daily(&split, now, at)))
}

/// Pass the resolved front's independent `reading` candidates and own member IDs (D-085).
pub fn read_readers_for_front(per_member: bool, candidates_json: &str, members_json: &str) -> Result<String, String> {
    let candidates: Vec<crate::front_system::Presence> = parse("reading candidates", candidates_json)?;
    let members: Vec<String> = parse("own members", members_json)?;
    Ok(js(&crate::reading::readers_for_front(per_member, &candidates, &members)))
}

/// Front intervals and local UTC-offset transitions → daily totals. Callers clamp the requested
/// window and supply the timezone schedule; core owns splitting and accounting on every client.
pub fn front_daily(intervals_json: &str, now: i64, offsets_json: &str) -> Result<String, String> {
    use front::{Interval, Level, SubjectType};

    let raw: Vec<Value> = parse("front intervals", intervals_json)?;
    let mut intervals = Vec::with_capacity(raw.len());
    for (position, v) in raw.into_iter().enumerate() {
        let subject_type: SubjectType = serde_json::from_value(v["subject_type"].clone()).map_err(|e| e.to_string())?;
        let level: Level = serde_json::from_value(v["level"].clone()).map_err(|e| e.to_string())?;
        let start_at = v["start_at"].as_i64().ok_or("interval start_at missing")?;
        intervals.push(Interval {
            id: v["id"].as_str().unwrap_or("").into(),
            subject_type,
            subject_id: v["subject_id"].as_str().unwrap_or("").into(),
            level,
            is_primary: v["is_primary"].as_bool().unwrap_or(false),
            position,
            start_at,
            end_at: v["end_at"].as_i64(),
            start_switch_id: String::new(),
            end_switch_id: None,
            start_tz_offset_min: 0,
        });
    }
    let mut offsets: Vec<(i64, i32)> = parse("UTC offsets", offsets_json)?;
    crate::sort::by_key(&mut offsets, |x| x.0);
    let at = |t: i64| {
        let idx = offsets.partition_point(|(start, _)| *start <= t);
        offsets.get(idx.saturating_sub(1)).map_or(0, |(_, offset)| *offset)
    };
    let mut split = Vec::new();
    for interval in intervals {
        let end = interval.end_at.unwrap_or(now);
        let mut start = interval.start_at;
        for &(transition, _) in &offsets {
            if transition <= start || transition >= end {
                continue;
            }
            let mut piece = interval.clone();
            piece.start_at = start;
            piece.end_at = Some(transition);
            split.push(piece);
            start = transition;
        }
        let mut piece = interval;
        piece.start_at = start;
        split.push(piece);
    }
    Ok(js(&front::daily(&split, now, at)))
}

/// The entries (a JSON array, the older browser journal as it is) a start may import as this
/// device's own unsent writes: their positions, as a JSON array ([`crate::sync::own_journal_write`];
/// `node` is this device's clock node). The others stay in that journal, unimported (r16 finding 1).
pub fn legacy_journal_own(node: u32, entries_json: &str) -> Result<String, String> {
    let entries: Vec<Value> = serde_json::from_str(entries_json).map_err(|e| format!("bad journal JSON: {e}"))?;
    let own: Vec<usize> =
        entries.iter().enumerate().filter(|(_, e)| crate::sync::own_journal_write(e, node)).map(|(i, _)| i).collect();
    Ok(js(&own))
}

/// Ops (JSON array) → the reference projection (for tests and debugging views).
pub fn project(ops_json: &str) -> Result<String, String> {
    let ops = parse_ops(ops_json)?;
    Ok(js(&model::project(ops.iter()).canonical()))
}

/// Structural validation: `"known"`, `"opaque"`, or an error message.
pub fn validate_op(op_json: &str) -> Result<String, String> {
    let o: Op = parse("op", op_json)?;
    match op::validate_new(&o) {
        Ok(Known::Yes(_)) => Ok("known".into()),
        Ok(Known::Opaque) => Ok("opaque".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Feed query → AST JSON, or `Err` with `{"pos", "message"}` JSON.
pub fn feed_parse(query: &str) -> Result<String, String> {
    feed::parse(query).map(|e| js(&e)).map_err(|e| js(&serde_json::json!({"pos": e.pos, "message": e.message})))
}

#[derive(Deserialize)]
struct FeedContextIn {
    now: i64,
    #[serde(default)]
    members: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    lists: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    dates: BTreeMap<String, i64>,
}

impl feed::Context for FeedContextIn {
    fn now(&self) -> i64 {
        self.now
    }
    fn members(&self, from: &feed::FromRef) -> Vec<String> {
        match from {
            feed::FromRef::Name { name } => self.members.get(&name.to_lowercase()),
            feed::FromRef::List { name } => self.lists.get(&name.to_lowercase()),
        }
        .cloned()
        .unwrap_or_default()
    }
    fn date_start(&self, date: &str) -> Option<i64> {
        self.dates.get(date).copied()
    }
}

/// Feed AST, items and resolved names/dates → indexes of matching items. The caller resolves
/// local names and timezone dates, while core owns the filter semantics on every client.
pub fn feed_filter(ast_json: &str, items_json: &str, context_json: &str) -> Result<String, String> {
    let ast: feed::Expr = parse("feed AST", ast_json)?;
    let items: Vec<feed::Item> = parse("feed items", items_json)?;
    let context: FeedContextIn = parse("feed context", context_json)?;
    Ok(js(&items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| feed::eval(&ast, item, &context).then_some(i))
        .collect::<Vec<_>>()))
}

/// Who the composer's speaker chip shows before anyone picks (SPEC §5.2, D-074): a
/// `speaker::SpeakerContext` → member ids (JSON array; empty = nobody).
pub fn default_speaker(context_json: &str) -> Result<String, String> {
    let c: crate::speaker::SpeakerContext = parse("speaker context", context_json)?;
    Ok(js(&crate::speaker::default_speaker(&c)))
}

/// Per-channel front selection. An empty front_id uses Body; explicit missing/deleted choices
/// do not silently select a different front. The account's sendable-member list is in context.
pub fn default_speaker_for_front(
    context_json: &str,
    system_json: &str,
    body_id: &str,
    front_id: &str,
) -> Result<String, String> {
    let context: crate::speaker::SpeakerContext = parse("speaker context", context_json)?;
    let system: crate::front_system::System = parse("front system", system_json)?;
    Ok(js(&crate::speaker::default_speaker_for_front(
        &context,
        &system,
        body_id,
        if front_id.is_empty() { None } else { Some(front_id) },
    )))
}

/// Default speaker with optional front system, projected lineage rows, and `members`-mode choices
/// (D-443 single core choke point across WASM and UniFFI).
pub fn default_speaker_for_front_with_lineage(
    context_json: &str,
    system_json: &str,
    body_id: &str,
    front_id: &str,
    rows_json: &str,
    choices_json: &str,
    at: i64,
) -> Result<String, String> {
    let context: crate::speaker::SpeakerContext = parse("speaker context", context_json)?;
    let system: Option<crate::front_system::System> =
        if system_json.is_empty() { None } else { Some(parse("front system", system_json)?) };
    let lineage =
        if rows_json.is_empty() { crate::identity::lineage::Lineage::default() } else { lineage_rows(rows_json)? };
    let choices: Option<Vec<String>> = if choices_json.is_empty() || choices_json == "null" {
        None
    } else {
        Some(parse("speaker choices", choices_json)?)
    };
    Ok(js(&crate::speaker::default_speaker_for_front_with_lineage(
        &context,
        system.as_ref(),
        (!body_id.is_empty()).then_some(body_id),
        (!front_id.is_empty()).then_some(front_id),
        &lineage,
        choices.as_deref(),
        at,
    )))
}

/// Who a read marks (SPEC §5.3): `[{member_id, is_primary, level}]` fronting → reader ids (JSON
/// array; `""` = the account, then members fronting or co-con when `per_member`).
pub fn read_readers(per_member: bool, fronting_json: &str) -> Result<String, String> {
    let f: Vec<crate::speaker::Fronter> = parse("fronting", fronting_json)?;
    Ok(js(&crate::reading::readers(per_member, &f)))
}

/// Members whose mark (`[{member, at, id}]`) is before message `(at, id)` (JSON array).
pub fn read_unseen_by(at: i64, id: &str, marks_json: &str) -> Result<String, String> {
    let m: Vec<crate::reading::Mark> = parse("marks", marks_json)?;
    Ok(js(&crate::reading::unseen_by(at, id, &m)))
}

/// Ticks for our own messages (D-131): `msgs` is `[{at, id, authors, acked}]`, the marks are
/// `[{member, at, id}]` (our members', then other accounts' already clamped by `ticks_upto`);
/// returns `"pending" | "saved" | "read"` for each message, in order (JSON array).
pub fn ticks_for(msgs_json: &str, member_marks_json: &str, foreign_json: &str) -> Result<String, String> {
    let m: Vec<crate::ticks::Msg> = parse("messages", msgs_json)?;
    let own: Vec<crate::reading::Mark> = parse("member marks", member_marks_json)?;
    let foreign: Vec<crate::reading::Mark> = parse("foreign marks", foreign_json)?;
    Ok(js(&crate::ticks::ticks_for(&m, &own, &foreign)))
}

/// What one account may do in a space (D-133, `perms::allowed`): `levels` is
/// `{manager, role, roles, channel: {account, role, everyone}, space: {account, role, everyone}}`
/// with each level `{allow: [...], deny: [...]}` or absent (docs/handoff/d133-clients.md);
/// returns the allowed permissions, in `PERMISSIONS` order (JSON array).
pub fn space_perms(levels_json: &str) -> Result<String, String> {
    let l: crate::perms::Levels = parse("levels", levels_json)?;
    Ok(js(&crate::perms::allowed(&l)))
}

/// Handover (D-132, `handover::view`): `{body?, intervals: [{subject_id, layer, start_at, end_at,
/// front?}], handovers: [{id, sent_at, deliver, authors, checklist}], acks: [{message_id,
/// member_id, acked_at}], checks: [{message_id, item_id, done, member_id}], member?}` →
/// `{handovers: [{id, delivered_at, acks, acked, checklist: [{id, text, done, by}]}], unread,
/// last_fronted}` (docs/handoff/d132-clients.md).
pub fn handover_view(input_json: &str) -> Result<String, String> {
    let input: crate::handover::ViewIn = parse("handover", input_json)?;
    Ok(js(&crate::handover::view(&input)))
}

// ─── Identity: lineage and the remap preview (IDENTITY §4.2, §4.6, §11.5) ────────────────────

/// The account's projected remap rows, `{remaps, entries, members}` from `remap`, `remap_entry` and
/// `remap_member` (§3.3), read by `identity::lineage::from_rows`, their one reader (D-443).
fn lineage_rows(rows_json: &str) -> Result<crate::identity::lineage::Lineage, String> {
    crate::identity::lineage::from_json_rows(&parse_value("remap rows", rows_json)?)
        .ok_or_else(|| "bad remap rows JSON".to_owned())
}

fn reading(s: &str) -> Result<crate::identity::lineage::Reading, String> {
    serde_json::from_value(Value::String(s.to_string())).map_err(|_| format!("bad reading {s:?}: record or current"))
}

/// §4.2: what the member id `id`, recorded at `written_at`, reads as at `at` → `{ids, recorded_as,
/// ended, why}`. `reading` is `record` (authorship, history, reactions, votes; honours `past`) or
/// `current` (who is this now: access, presence).
pub fn lineage_resolve(rows_json: &str, id: &str, written_at: i64, at: i64, reading_s: &str) -> Result<String, String> {
    let l = lineage_rows(rows_json)?;
    Ok(js(&crate::identity::lineage::resolve(&l, id, written_at, at, reading(reading_s)?)))
}

/// [`lineage_resolve`] for a screen of records in one call: `[{id, written_at}]` → one answer per
/// item, in order.
pub fn lineage_resolve_many(rows_json: &str, items_json: &str, at: i64, reading_s: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Item {
        id: String,
        #[serde(default)]
        written_at: i64,
    }
    let l = lineage_rows(rows_json)?;
    let items: Vec<Item> = parse("lineage items", items_json)?;
    let r = reading(reading_s)?;
    let out: Vec<_> = items.iter().map(|i| crate::identity::lineage::resolve(&l, &i.id, i.written_at, at, r)).collect();
    Ok(js(&out))
}

/// §4.6: `{config, at, presence?, chats?, inputs?, remap}` → the preview (`identity::remap::Preview`).
/// `config` is `identity::Config` with the account's applied remaps in `lineage`, `presence` the
/// folded front system, `chats` the account's channels, `inputs` what `Config` does not hold
/// (`identity::remap::Inputs`), `remap` the `remap.create` payload with its id.
pub fn remap_preview(input_json: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct In {
        config: crate::identity::Config,
        #[serde(default)]
        projection: Option<Value>,
        #[serde(default)]
        at: i64,
        #[serde(default)]
        presence: crate::front_system::System,
        #[serde(default)]
        chats: crate::identity::access::Chats,
        #[serde(default)]
        inputs: crate::identity::remap::Inputs,
        remap: crate::identity::lineage::Remap,
    }
    let mut i: In = parse("remap preview", input_json)?;
    // Clients send the same device rows as identityShown. The replica already
    // joined the remap records. Fixture callers may still pass a full Config.
    if let Some(projection) = i.projection {
        let mut config = crate::identity::device_config(&projection, &i.config.account_id);
        config.lineage = i.config.lineage;
        i.config = config;
    }
    let resolved = i.presence.resolve();
    let presence = crate::front_projection::Current { system: i.presence, resolved };
    let moment = crate::identity::Moment { at: i.at, presence: &presence, reader: None };
    Ok(js(&crate::identity::remap::preview(&i.config, &moment, &i.chats, &i.inputs, &i.remap)))
}

/// The id the resolver gives a member's `member_subsystem:` link when it reads it as a Contains row
/// (§3.6): how a screen says whose subsystem a preview's `contains` line is about.
pub fn contains_row_id(account_id: &str, member_id: &str) -> String {
    crate::identity::legacy_contains_id(account_id, member_id)
}

/// The shipped Dual type (IDENTITY §5.4.1): `{id, patches}`, the stable type id and the
/// `reltype.set` payloads to write, in order, when the account has no such type yet.
pub fn dual_template(account_id: &str) -> String {
    let (id, patches) = crate::identity::dual_patches(account_id);
    js(&serde_json::json!({"id": id, "patches": patches}))
}

/// Options and patches for the Advanced relationship picker. Use admission's shape rule for
/// both orientations. The caller passes projected type fields and an ordered set of targets.
pub fn relationship_picker(input: &str) -> String {
    use crate::identity::{End, EndKind, EndRole, RelType, directional_or_default, ends_fit_type};
    use serde_json::json;
    let d: Value = serde_json::from_str(input).unwrap_or_default();
    let f = &d["type"];
    let flag = |v: &Value| v.as_bool().or_else(|| v.as_i64().map(|n| n != 0));
    let symmetric = flag(&f["is_symmetric"]).unwrap_or(false);
    let ty = RelType {
        ends: f["ends"].clone(),
        arity: f["arity"].as_str().map(str::to_owned),
        is_symmetric: symmetric,
        directional: directional_or_default(flag(&f["directional"]), symmetric),
        ..Default::default()
    };
    let many = ty.arity.as_deref() == Some("group");
    let kind = if d["kind"] == "group" { EndKind::Group } else { EndKind::Member };
    let roles = |reverse| {
        if !ty.directional {
            (EndRole::Peer, EndRole::Peer)
        } else if reverse {
            (EndRole::To, EndRole::From)
        } else {
            (EndRole::From, EndRole::To)
        }
    };
    let choices = |reverse| {
        let (role, other) = roles(reverse);
        [EndKind::Member, EndKind::Group]
            .into_iter()
            .filter(|&target| {
                (!reverse || ty.directional)
                    && ends_fit_type(
                        &ty,
                        &[End { role, kind, id: String::new() }, End { role: other, kind: target, id: String::new() }],
                    )
            })
            .collect::<Vec<_>>()
    };
    let mut out = json!({"forward":choices(false),"reverse":choices(true),"many":many});
    let reverse = d["swap"] == true || choices(false).is_empty();
    let (role, other) = roles(reverse);
    let mut ends = vec![End { role, kind, id: d["id"].as_str().unwrap_or_default().into() }];
    for target in d["targets"].as_array().into_iter().flatten() {
        let Ok(kind) = serde_json::from_value(target["kind"].clone()) else { return out.to_string() };
        let id = target["id"].as_str().unwrap_or_default();
        if !choices(reverse).contains(&kind) || ends.iter().any(|e| e.kind == kind && e.id == id) {
            return out.to_string();
        }
        ends.push(End { role: other, kind, id: id.into() });
    }
    if (2..=if many { 32 } else { 2 }).contains(&ends.len()) && ends.iter().all(|e| !e.id.is_empty()) {
        if reverse {
            ends.rotate_left(1);
        }
        let mut common = json!({"type_id":d["type_id"],"note":d["note"],"visibility":d["visibility"]});
        out["patches"] = if ends.len() == 2 && ends.iter().all(|e| e.kind == EndKind::Member) {
            common["from_member_id"] = json!(ends[0].id);
            common["to_kind"] = json!("member");
            common["to_id"] = json!(ends[1].id);
            json!([common,{"ends":ends}])
        } else {
            common["form"] = json!("v2");
            common["ends"] = json!(ends);
            json!([common])
        };
    }
    out.to_string()
}

#[test]
fn relationship_picker_obeys_roles_and_arity() {
    for case in serde_json::from_str::<Vec<Value>>(include_str!("../../../fixtures/relationship_picker.json")).unwrap()
    {
        let out: Value = serde_json::from_str(&relationship_picker(&case["input"].to_string())).unwrap();
        assert_eq!(out, case["output"]);
    }
}

/// Notes' tag chips (D-132, `text::hashtags`): `[{text, entities}]` → `{tags: [[tag]] per
/// message, chips: [{tag, count}]}`, chips most used first, then by tag.
pub fn note_tags(messages_json: &str) -> Result<String, String> {
    let msgs: Vec<Value> = parse("messages", messages_json)?;
    let tags: Vec<Vec<String>> = msgs
        .iter()
        .map(|m| {
            let entities = m.get("entities").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            crate::text::hashtags(m.get("text").and_then(Value::as_str).unwrap_or(""), entities)
        })
        .collect();
    let mut counts: crate::map::Map<&str, u32> = crate::map::Map::new();
    for t in tags.iter().flatten() {
        *counts.entry(t.as_str()).or_default() += 1;
    }
    let mut chips: Vec<(&str, u32)> = counts.into_iter().collect();
    crate::sort::by(&mut chips, |a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let chips: Vec<Value> =
        chips.into_iter().map(|(tag, count)| serde_json::json!({"tag": tag, "count": count})).collect();
    Ok(js(&serde_json::json!({"tags": tags, "chips": chips})))
}

/// The latest of our messages (`[{at, id}]`) at or before a reader's mark `{at, id}`: `{at, id}`
/// or `null` (D-131: all a receipt may say).
pub fn ticks_upto(mark_json: &str, own_json: &str) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct At {
        at: i64,
        id: String,
    }
    let mark: At = parse("mark", mark_json)?;
    let own: Vec<At> = parse("messages", own_json)?;
    let own: Vec<(i64, String)> = own.into_iter().map(|m| (m.at, m.id)).collect();
    Ok(js(&crate::ticks::upto((mark.at, &mark.id), &own).map(|(at, id)| serde_json::json!({"at": at, "id": id}))))
}

/// A message search box → query JSON (`chorus_core::search`), or `Err` with `{"pos", "message"}`.
pub fn search_parse(src: &str) -> Result<String, String> {
    crate::search::parse(src).map(|q| js(&q)).map_err(|e| js(&serde_json::json!({"pos": e.pos, "message": e.message})))
}

#[derive(Deserialize)]
struct SearchContextIn {
    now: i64,
    #[serde(default)]
    tz_offset_min: i32,
}

/// Query, candidate messages and `{now, tz_offset_min}` → indexes of the matching candidates.
/// Every client filters its local messages through this, so they find what the server finds.
pub fn search_filter(query_json: &str, candidates_json: &str, context_json: &str) -> Result<String, String> {
    let q: crate::search::Query = parse("search query", query_json)?;
    let items: Vec<crate::search::Candidate> = parse("search candidates", candidates_json)?;
    let c: SearchContextIn = parse("search context", context_json)?;
    let ctx = crate::search::Context::at(c.now, c.tz_offset_min, &q);
    Ok(js(&items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| crate::search::matches(&q, item, &ctx).then_some(i))
        .collect::<Vec<_>>()))
}

/// Member colour variants: `{"name", "ring", "tint"}`. `intensity`: off | subtle | vivid.
pub fn adapt_color(color: &str, dark: bool, intensity: &str) -> String {
    let i = match intensity {
        "off" => Intensity::Off,
        "vivid" => Intensity::Vivid,
        _ => Intensity::Subtle,
    };
    js(&color::adapt(color, if dark { Theme::ink() } else { Theme::paper() }, i))
}

/// HLC for a new local event. `last` is the persisted last HLC ("" for none).
pub fn hlc_tick(last: &str, node: u32, now_ms: u64) -> Result<String, String> {
    let mut c = clock(last, node)?;
    Ok(c.tick(now_ms).to_string())
}

/// Merge a remote HLC; returns the new local last HLC.
pub fn hlc_observe(last: &str, node: u32, remote: &str, now_ms: u64) -> Result<String, String> {
    let mut c = clock(last, node)?;
    let r: Hlc = remote.parse().map_err(|e| format!("{e}"))?;
    Ok(c.observe(r, now_ms).to_string())
}

fn clock(last: &str, node: u32) -> Result<HlcClock, String> {
    if last.is_empty() {
        Ok(HlcClock::new(node))
    } else {
        Ok(HlcClock::resume(node, last.parse().map_err(|e| format!("{e}"))?))
    }
}

/// A follower-ceiling preset (NOTIFICATIONS.md §3): close | gentle | private | digest | off.
pub fn notify_preset(name: &str) -> Result<String, String> {
    crate::notify::preset(name).map(|v| js(&v)).ok_or_else(|| format!("unknown preset {name}"))
}

/// Stage plan: items (JSON array, display order) + definition → `{"rows", "names"}`.
pub fn stage_plan(items_json: &str, definition_json: &str) -> Result<String, String> {
    let items: Vec<crate::stage::Item> = parse("stage items", items_json)?;
    let def: crate::stage::Definition = if definition_json.trim().is_empty() {
        Default::default()
    } else {
        parse("stage definition", definition_json)?
    };
    Ok(js(&crate::stage::plan(&items, &def)))
}

/// Echo for binding smoke tests.
pub fn echo_json(v: &str) -> Result<String, String> {
    let x: Value = parse("value", v)?;
    Ok(js(&x))
}

// ─── replica (JSON facade shared by the wasm and UniFFI bindings) ────────────

struct RawOpsPage {
    scope: String,
    records: Vec<Record>,
    to: i64,
}

// Proof-free frames retain the whole-frame Value decoder, including its handling of overwritten
// fields. Inspect every candidate Ops list before falling back so that duplicates cannot hide a
// receipt. A candidate may have used an escaped key or frame tag.
fn decode_raw_ops_page(json: &str) -> Result<Option<RawOpsPage>, FormatError> {
    use server_auth::json::{array_spans, has_evidence, object_spans};

    let fields = object_spans(json)?;
    let ops_selector = |raw: &str| serde_json::from_str::<String>(raw).is_ok_and(|tag| tag == "ops");
    if !fields.iter().any(|(key, raw)| key == "t" && ops_selector(raw)) {
        return Ok(None);
    }

    let mut evidenced_rows = None;
    'lists: for (_, raw) in fields.iter().filter(|(key, _)| key == "ops") {
        let rows = array_spans(raw)?;
        for &row in &rows {
            if has_evidence(row)? {
                evidenced_rows = Some(rows);
                break 'lists;
            }
        }
    }
    let Some(rows) = evidenced_rows else { return Ok(None) };

    // Once evidence is found, any other selector or Ops list makes the envelope ambiguous.
    let mut header = BTreeMap::new();
    for (key, raw) in fields {
        if header.insert(key, raw).is_some() {
            return Err(FormatError::DuplicateKey);
        }
    }
    let required = |key: &'static str| {
        header.get(key).copied().ok_or_else(|| <serde_json::Error as serde::de::Error>::missing_field(key))
    };
    let scope = serde_json::from_str(required("scope")?)?;
    let to = serde_json::from_str(required("to")?)?;
    let records = rows
        .into_iter()
        .map(|row| server_auth::parse_record(row, decode_unsigned_wire_op))
        .collect::<Result<_, _>>()?;
    Ok(Some(RawOpsPage { scope, records, to }))
}

fn require_unsigned_wire_value(row: &Value) -> serde_json::Result<()> {
    // serde_json's raw_value feature can interpret a special object key as a second JSON input.
    // A receipt must come from a raw row span, even if Value materializes it from such an object.
    if row.get(server_auth::EVIDENCE_FIELD).is_some() {
        return Err(serde::de::Error::custom("server_auth requires a raw Ops row"));
    }
    Ok(())
}

/// The kind (`t`) of a frame's raw text, read the one way the core reads it (r16 finding 3). A host
/// routes by this answer only (typing, read and pong stay with it; everything else goes to
/// [`JsonReplica::on_frame_records`], which checks the same), never by its own decoder: a host's
/// object decoder keeps one of two `t` keys, so an envelope that is an Ops page to the core could be
/// typing to the host and never reach the core, while a later `caught` moved the cursor past it.
/// An error (not an object, a top-level key twice, no string `t`) is a refused frame: the host
/// closes the socket and connects again.
pub fn frame_kind(json: &str) -> Result<String, String> {
    use server_auth::json::object_spans;
    if !json.trim_start().starts_with('{') {
        return Err("bad frame JSON: a frame is an object".into());
    }
    let fields = object_spans(json).map_err(|e| format!("bad frame JSON: {e}"))?;
    let mut keys = crate::map::Set::new();
    let mut kind = None;
    for (key, raw) in &fields {
        if !keys.insert(key.as_str()) {
            return Err(format!("bad frame JSON: the key {key:?} twice"));
        }
        if key == "t" {
            kind = Some(serde_json::from_str::<String>(raw).map_err(|e| format!("bad frame JSON: {e}"))?);
        }
    }
    kind.ok_or_else(|| "bad frame JSON: no frame type".into())
}

/// A delivered Ops page, checked whole before anything of it is applied
/// ([`crate::sync::delivery_page_error`]); both decoding paths of both contracts call it.
fn delivered_page<'a>(scope: &str, ops: impl IntoIterator<Item = &'a Op>, to: i64) -> Result<(), String> {
    match crate::sync::delivery_page_error(scope, ops, to) {
        Some(why) => Err(format!("bad Ops page: {why}")),
        None => Ok(()),
    }
}

fn decode_unsigned_wire_op(raw: &str) -> serde_json::Result<Op> {
    let row: Value = serde_json::from_str(raw)?;
    require_unsigned_wire_value(&row)?;
    serde_json::from_value(row)
}

fn decode_legacy_frame(raw: &str) -> serde_json::Result<Frame> {
    let frame: Value = serde_json::from_str(raw)?;
    if frame.get("t").and_then(Value::as_str) == Some("ops")
        && let Some(rows) = frame.get("ops").and_then(Value::as_array)
    {
        rows.iter().try_for_each(require_unsigned_wire_value)?;
    }
    serde_json::from_value(frame)
}

/// JSON facade over [`crate::replica::Replica`].
///
/// Two contracts sit side by side, and a host keeps to one (D-488 phase 2C item 5):
/// - the legacy one (`restore`, `add_ops`, `take_changes`, `on_frame`, …): bare ops as JSON, frames
///   as a JSON array of frame objects. Receipt-bearing input is refused whole.
/// - the record-aware one (`restore_records`, `add_records`, `take_record_changes`,
///   `on_frame_records`, …): saved rows are whole records in Rust-written text, the change packet
///   carries them opaque ([`JsonReplica::take_record_changes`]), and every frame list is a JSON
///   array of strings, each one complete wire frame written once in Rust.
pub struct JsonReplica(pub crate::replica::Replica, Stream, std::cell::RefCell<Option<ReviewPrefix>>);

/// One open relationship review. Retain only row op IDs, never payloads. A new /me
/// snapshot or clock advance invalidates the cache. Recheck visibility when using IDs.
struct ReviewPrefix {
    snapshot: String,
    scope: String,
    clock: Hlc,
    already_needed: bool,
    rows: BTreeMap<String, Vec<String>>,
}

/// The record-aware contract's socket state.
struct Stream {
    /// What a pump may put on the wire. [`Egress::Unsigned`] until the server can decode a record
    /// push and both sides negotiated it (later Phase 2 `caps`); no public API turns it on, so a
    /// receipt-bearing restore copy stays parked on every host exactly as on the legacy contract.
    egress: crate::sync::Egress,
    /// Why this socket's stream stopped: the first frame [`JsonReplica::on_frame_records`] refused.
    /// Every later frame of the socket is refused unapplied (a `caught` included) until the next
    /// [`JsonReplica::connect`], whose hello resumes from the last accepted cursor.
    stopped: Option<String>,
}

impl Default for Stream {
    fn default() -> Self {
        Stream { egress: crate::sync::Egress::Unsigned, stopped: None }
    }
}

/// The record format tag of a saved row ([`JsonReplica::take_record_changes`]).
const RECORD_FORMAT: u8 = 1;
/// The version of the record-aware change packet.
const RECORD_PACKET: u8 = 2;
/// The start of every error [`JsonReplica::on_frame_records`] gives once its stream stopped.
pub const STREAM_STOPPED: &str = "sync stream stopped at a refused frame; reconnect";

/// A saved row as a record-aware host stores it: the record's id (its key), the format and the
/// complete record as Rust wrote it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedRowIn {
    id: String,
    record_format: u8,
    json: String,
}

#[derive(serde::Serialize)]
struct SavedRowOut<'a> {
    id: &'a str,
    record_format: u8,
    json: String,
}

#[derive(serde::Serialize)]
struct RecordPacket<'a> {
    v: u8,
    ops: Vec<SavedRowOut<'a>>,
    removed: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    meta_json: Option<String>,
    hlc_last: &'a Hlc,
    local_ids: &'a [String],
}

/// Saved rows (a JSON array) for the record-aware builder. Each row is a wrapper
/// `{"id","record_format":1,"json":"<record>"}` (its id must be the record's) or a bare record: a
/// legacy unsigned op, or a record a host stores as its own text. Text without a wrapper, a receipt
/// or an escape that could spell one takes the legacy bulk decoder, so old saved data opens as it
/// always did.
fn parse_saved_records(s: &str) -> Result<Vec<Record>, String> {
    use server_auth::json::array_spans;
    if s.trim().is_empty() {
        return Ok(Vec::new());
    }
    if !s.contains("record_format") && !s.contains(server_auth::EVIDENCE_FIELD) && !s.contains(r"\u") {
        return Ok(parse_ops(s)?.into_iter().map(Record::Unsigned).collect());
    }
    // `array_spans` probes: anything but an array reads as no rows. Saved rows are an array, or an
    // error, never zero rows (r16 low).
    if !s.trim_start().starts_with('[') {
        return Err("bad saved rows JSON: saved rows are an array".into());
    }
    let rows = array_spans(s).map_err(|e| format!("bad saved rows JSON: {e}"))?;
    rows.into_iter().map(saved_record).collect()
}

fn saved_record(row: &str) -> Result<Record, String> {
    use server_auth::json::object_spans;
    let bad = |e: FormatError| format!("bad saved row: {e}");
    let wrapped = (row.contains("record_format") || row.contains(r"\u"))
        && object_spans(row).map_err(bad)?.iter().any(|(key, _)| key == "record_format");
    if !wrapped {
        return bare_record(row).map_err(bad);
    }
    let saved: SavedRowIn = serde_json::from_str(row).map_err(|e| format!("bad saved row: {e}"))?;
    if saved.record_format != RECORD_FORMAT {
        return Err(format!("unsupported saved row format {}", saved.record_format));
    }
    let record = bare_record(&saved.json).map_err(bad)?;
    if record.id != saved.id {
        return Err(format!("saved row {} holds the record of {}", saved.id, record.id));
    }
    Ok(record)
}

/// One saved record through the strict reader; a proof-free row with no escape takes the persisted
/// decoder directly.
fn bare_record(json: &str) -> Result<Record, FormatError> {
    if !json.contains(server_auth::EVIDENCE_FIELD) && !json.contains(r"\u") {
        return Ok(Record::Unsigned(serde_json::from_str(json)?));
    }
    server_auth::parse_record(json, serde_json::from_str)
}

/// Frames as the record-aware contract hands them over: a JSON array of complete wire strings.
fn wire_list(out: &[crate::sync::Outgoing]) -> Vec<String> {
    out.iter().map(crate::sync::Outgoing::to_wire).collect()
}

fn saved_meta(meta_json: &str) -> Result<Option<crate::sync::MemStore>, String> {
    if meta_json.trim().is_empty() { Ok(None) } else { parse("meta", meta_json).map(Some) }
}

fn saved_hlc(hlc_last: &str) -> Result<Option<Hlc>, String> {
    if hlc_last.is_empty() { Ok(None) } else { hlc_last.parse().map(Some).map_err(|e| format!("{e}")) }
}

/// Check before displaying a saved UI projection, including before its ops have been indexed.
pub fn projection_snapshot_compatible(digest_json: &str) -> bool {
    crate::projector::ProjectionDigest::parse_current(digest_json).is_some()
}

/// Whether a saved UI projection taken under `key` ([`JsonReplica::shown_key`]) may be shown with
/// the saved metadata `meta_json`, before any op is read: false when what the read rule depends on
/// changed since (a restore demoted another account's copies, a scope went, a refusal came), or
/// the metadata cannot be read (SYNC §6.5).
pub fn snapshot_shows(meta_json: &str, key: &str) -> bool {
    let meta: crate::sync::MemStore = if meta_json.trim().is_empty() {
        Default::default()
    } else {
        match serde_json::from_str(meta_json) {
            Ok(m) => m,
            Err(_) => return false,
        }
    };
    !key.is_empty() && meta.shown_key() == key
}

fn rand10(bytes: &[u8]) -> Result<[u8; 10], String> {
    bytes.get(..10).and_then(|b| b.try_into().ok()).ok_or_else(|| "need 10 random bytes".to_string())
}

impl JsonReplica {
    fn wrap(replica: crate::replica::Replica) -> JsonReplica {
        JsonReplica(replica, Stream::default(), Default::default())
    }

    pub fn new(device_id: &str, node: u32) -> JsonReplica {
        JsonReplica::wrap(crate::replica::Replica::new(device_id, node))
    }

    /// `meta_json` / `hlc_last` may be empty strings when nothing was persisted yet.
    pub fn restore(
        device_id: &str,
        node: u32,
        meta_json: &str,
        ops_json: &str,
        hlc_last: &str,
    ) -> Result<JsonReplica, String> {
        let meta = saved_meta(meta_json)?;
        let ops = if ops_json.trim().is_empty() { vec![] } else { parse_unsigned_rows(ops_json)? };
        let hlc = saved_hlc(hlc_last)?;
        Ok(JsonReplica::wrap(crate::replica::Replica::restore(device_id, node, meta, ops, hlc)))
    }

    /// [`JsonReplica::restore`] for a record-aware host: `rows_json` is a JSON array of saved rows,
    /// each a `take_record_changes` row (`{"id","record_format":1,"json"}`) or a bare record (a
    /// legacy unsigned op, or a record stored as its own text). `meta_json` is the packet's
    /// `meta_json` (or a legacy saved metadata object). The one builder (D-468).
    pub fn restore_records(
        device_id: &str,
        node: u32,
        meta_json: &str,
        rows_json: &str,
        hlc_last: &str,
    ) -> Result<JsonReplica, String> {
        let meta = saved_meta(meta_json)?;
        let rows = parse_saved_records(rows_json)?;
        let hlc = saved_hlc(hlc_last)?;
        Ok(JsonReplica::wrap(crate::replica::Replica::restore(device_id, node, meta, rows, hlc)))
    }

    /// Open from a snapshot (see `Replica::begin`): metadata now, ops in slices later. Both
    /// contracts start here; the slices go through `add_ops` or `add_records`.
    pub fn begin(device_id: &str, node: u32, meta_json: &str, hlc_last: &str) -> Result<JsonReplica, String> {
        let meta = saved_meta(meta_json)?;
        let hlc = saved_hlc(hlc_last)?;
        Ok(JsonReplica::wrap(crate::replica::Replica::begin(device_id, node, meta, hlc)))
    }

    /// A slice of saved rows for a record-aware host (the rows of [`JsonReplica::restore_records`]).
    pub fn add_records(&mut self, rows_json: &str) -> Result<(), String> {
        let rows = parse_saved_records(rows_json)?;
        self.0.add_ops(rows);
        Ok(())
    }

    /// What to save, as the record-aware packet:
    /// `{"v":2,"ops":[{"id","record_format":1,"json"}],"removed":[…],"meta_json"?,"hlc_last","local_ids":[…]}`.
    /// `json` is the whole record and `meta_json` the metadata, both Rust-written text a host stores
    /// as is and hands back unchanged; no host number or object conversion may touch either.
    /// `local_ids` names the rows this device wrote itself and has not sent: the only ones a
    /// same-device journal or tab handoff may carry.
    pub fn take_record_changes(&mut self) -> String {
        let changes = self.0.take_record_changes();
        let ops = changes
            .ops
            .iter()
            .map(|record| SavedRowOut { id: &record.id, record_format: RECORD_FORMAT, json: js(record) })
            .collect();
        js(&RecordPacket {
            v: RECORD_PACKET,
            ops,
            removed: &changes.removed,
            meta_json: changes.meta.as_ref().map(js),
            hlc_last: &changes.hlc_last,
            local_ids: &changes.local_ids,
        })
    }

    /// [`JsonReplica::on_frame`] for a record-aware host: the raw frame text in, the frames to
    /// send as a JSON array of complete wire strings. A receipt-bearing Ops page is applied whole.
    ///
    /// The first frame refused here (it cannot be read, or its page is refused) is applied not at
    /// all: the replica disconnects and refuses every later frame of the socket unapplied, a
    /// `caught` included, with an error starting [`STREAM_STOPPED`]. The host closes the socket and
    /// connects again; the hello resumes from the last accepted cursor.
    pub fn on_frame_records(&mut self, frame_json: &str, now: i64) -> Result<String, String> {
        if let Some(why) = &self.1.stopped {
            return Err(format!("{STREAM_STOPPED} ({why})"));
        }
        match self.apply_frame_records(frame_json, now) {
            Ok(out) => Ok(js(&wire_list(&out))),
            Err(why) => {
                self.0.disconnect();
                let error = format!("{STREAM_STOPPED} ({why})");
                self.1.stopped = Some(why);
                Err(error)
            }
        }
    }

    fn apply_frame_records(&mut self, frame_json: &str, now: i64) -> Result<Vec<crate::sync::Outgoing>, String> {
        let egress = self.1.egress;
        // the envelope as the hosts route it: one reading of it, or none (r16 finding 3)
        frame_kind(frame_json)?;
        let page = decode_raw_ops_page(frame_json).map_err(|e| format!("bad frame JSON: {e}"))?;
        Ok(match page {
            Some(RawOpsPage { scope, records, to }) => {
                delivered_page(&scope, records.iter().map(Record::op), to)?;
                self.0.on_records_with(&scope, records, to, now, egress)
            }
            None => {
                let frame = decode_legacy_frame(frame_json).map_err(|e| format!("bad frame JSON: {e}"))?;
                if let Frame::Ops { scope, ops, to } = &frame {
                    delivered_page(scope, ops, *to)?;
                }
                self.0.on_frame_with(frame, now, egress)
            }
        })
    }

    /// [`JsonReplica::tick`] for a record-aware host (frames as wire strings).
    pub fn tick_records(&mut self, now: i64) -> String {
        let out = self.0.tick_with(now, self.1.egress);
        js(&wire_list(&out))
    }

    /// [`JsonReplica::recheck`] for a record-aware host (frames as wire strings).
    pub fn recheck_records(&mut self) -> String {
        let out: Vec<crate::sync::Outgoing> = self.0.recheck().into_iter().map(Into::into).collect();
        js(&wire_list(&out))
    }

    /// [`JsonReplica::create`] for a record-aware host: `{"op": …, "frames": ["<frame>", …]}`.
    pub fn create_records(
        &mut self,
        new_op_json: &str,
        device_now_json: &str,
        random: &[u8],
    ) -> Result<String, String> {
        let n: crate::replica::NewOp = parse("new op", new_op_json)?;
        let d: crate::replica::DeviceNow = parse("device now", device_now_json)?;
        let (o, out) = self.0.create_with(n, &d, rand10(random)?, self.1.egress).map_err(|e| e.to_string())?;
        Ok(js(&serde_json::json!({"op": o, "frames": wire_list(&out)})))
    }

    /// Several new ops that stand or fall together (a remap and its companions): a JSON array of
    /// `{id, kind, scope, entity_id, payload}` with ids the host made → `{"ids": […], "frames":
    /// ["<frame>", …]}`. An error means none of them was added.
    pub fn create_batch(&mut self, ops_json: &str, device_now_json: &str) -> Result<String, String> {
        self.create_together(ops_json, device_now_json, false)
    }

    /// [`JsonReplica::create_batch`] for ops that must also arrive together (SYNC §6.5): one unit,
    /// sent in one batch and taken by the server all or none (a relationship's recorded change,
    /// IDENTITY §5.5). At most `MAX_UNIT` ops.
    pub fn create_unit(&mut self, ops_json: &str, device_now_json: &str) -> Result<String, String> {
        self.create_together(ops_json, device_now_json, true)
    }

    /// §6.3. Preview the same NewOps as create_batch, without advancing the real clock,
    /// enqueueing edits or copying the replica's history across the bindings.
    pub fn relationship_warnings(&self, input: &str) -> Result<String, String> {
        let v: Value = parse("relationship review", input)?;
        let me = &v["me"];
        let account = me["account"]["id"].as_str().ok_or("missing account")?;
        let device = v["device"].as_str().ok_or("missing device")?;
        let scope = format!("account:{account}");
        let cap = crate::sync::CAP_IDENT4;
        let has = |list: &Value| list.as_array().is_some_and(|a| a.iter().any(|c| c == cap));
        if !has(&v["enabled"]) || has(&me["needs"]) || !me["needs"].is_array() {
            return Ok("[]".into());
        }
        let mut seen = crate::map::Set::new();
        let lagging: Vec<_> = me["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["id"] != device && d["seal_blocked"] != true && !has(&d["caps"]))
            .filter_map(|d| d["name"].as_str())
            .filter(|name| seen.insert(*name))
            .collect();
        if lagging.is_empty() {
            return Ok("[]".into());
        }
        let mut scratch = crate::replica::Replica::new(device, 0);
        scratch.clock = self.0.clock;
        let now = parse("device now", &js(&v))?;
        let mut planned = Vec::new();
        for row in v["ops"].as_array().ok_or("missing batch")? {
            let op: crate::replica::NewOp = parse("new op", &js(row))?;
            if op.scope != scope {
                return Err("wrong account".into());
            }
            let id = row["id"].as_str().ok_or("missing op id")?;
            planned.push(scratch.new_local(id.into(), op, &now).map_err(|e| e.to_string())?);
        }
        if planned.is_empty() {
            return Ok("[]".into());
        }
        let enabled = &[cap];
        let snapshot = v["snapshot"].as_str();
        let mut cache = self.2.borrow_mut();
        let clock = self.0.clock.last;
        if !cache
            .as_ref()
            .is_some_and(|c| Some(c.snapshot.as_str()) == snapshot && c.scope == scope && c.clock == clock)
        {
            let prefix: Vec<_> = self.0.store.visible().filter(|o| o.scope == scope).collect();
            let already_needed = !crate::sync::needs_for(prefix.iter().copied(), enabled).is_empty();
            let mut rows = BTreeMap::<String, Vec<String>>::new();
            if !already_needed {
                for o in prefix {
                    if o.kind == "relationship.set"
                        && let Some(id) = o.entity()
                    {
                        rows.entry(id.to_owned()).or_default().push(o.id.clone());
                    }
                }
            }
            *cache = Some(ReviewPrefix {
                snapshot: snapshot.unwrap_or_default().into(),
                scope,
                clock,
                already_needed,
                rows,
            });
        }
        let cached = cache.as_ref().expect("review initialized");
        if cached.already_needed {
            return Ok("[]".into());
        }
        // needs_for's sparse patches need their own row history. A functional custom
        // type in the prefix would itself have raised ident4, handled above.
        let touched: crate::map::Set<_> =
            planned.iter().filter(|o| o.kind == "relationship.set").filter_map(Op::entity).collect();
        let context =
            touched.into_iter().filter_map(|id| cached.rows.get(id)).flatten().filter_map(|id| self.0.store.shown(id));
        if needs_for_ops_with_prefix(context, &planned, enabled).is_empty() {
            return Ok("[]".into());
        }
        Ok(js(&lagging
            .iter()
            .map(|name| format!("{name} will be read-only until it updates Chorus."))
            .collect::<Vec<_>>()))
    }

    fn create_together(&mut self, ops_json: &str, device_now_json: &str, unit: bool) -> Result<String, String> {
        let rows: Vec<Value> = parse("new ops", ops_json)?;
        let d: crate::replica::DeviceNow = parse("device now", device_now_json)?;
        let mut batch = Vec::with_capacity(rows.len());
        for row in rows {
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
            // back through text: `create`'s own reader, not a second one (wasm size, NOTES)
            batch.push((id, parse("new ops", &js(&row))?));
        }
        let (ids, out) = if unit {
            self.0.create_unit_with(batch, &d, self.1.egress)
        } else {
            self.0.create_batch_with(batch, &d, self.1.egress)
        }
        .map_err(|e| e.to_string())?;
        Ok(js(&serde_json::json!({"ids": ids, "frames": wire_list(&out)})))
    }

    /// The account's remaps in their total order (IDENTITY §4.2), each with the `companions` this
    /// device holds (`[{id, kind, entity_id}]`): `{"remaps": […]}`, which is also a `Config`'s
    /// `lineage` as it stands.
    pub fn remaps(&mut self, account_id: &str) -> String {
        let mut out = String::from("{\"remaps\":[");
        for (i, r) in self.0.remaps(account_id).iter().enumerate() {
            // Joined as text: one serializer for a remap, the preview's (wasm size, NOTES).
            let remap = js(r);
            out.push_str(if i == 0 { "" } else { "," });
            out.push_str(remap.strip_suffix('}').unwrap_or("{"));
            out.push_str(",\"companions\":");
            out.push_str(&js(&self.0.op_lines(&r.companion_ids)));
            out.push('}');
        }
        out.push_str("]}");
        out
    }

    /// The capabilities the next hello states (JSON array of names).
    pub fn set_caps(&mut self, caps_json: &str) -> Result<(), String> {
        self.0.set_caps(parse("caps", caps_json)?);
        Ok(())
    }

    /// [`JsonReplica::import_pluralkit`] for a record-aware host: `{"added": n, "frames": ["<frame>", …]}`.
    pub fn import_pluralkit_records(
        &mut self,
        export_json: &str,
        scope: &str,
        device_now_json: &str,
    ) -> Result<String, String> {
        let export: Value = parse("PluralKit export", export_json)?;
        let plan = crate::import::pluralkit(&export, scope)?;
        let d: crate::replica::DeviceNow = parse("device now", device_now_json)?;
        let (added, out) = self.0.import_with(plan, &d, self.1.egress).map_err(|e| e.to_string())?;
        Ok(js(&serde_json::json!({"added": added, "frames": wire_list(&out)})))
    }

    /// [`JsonReplica::adopt_local`] for a record-aware host: rows another tab of this browser wrote
    /// (the `local_ids` rows of its packets, as saved rows) → frames as wire strings. A row with a
    /// receipt or a server stamp is never a local write and is skipped, as is one already held.
    pub fn adopt_local_records(&mut self, rows_json: &str, now: i64) -> Result<String, String> {
        let ops = parse_saved_records(rows_json)?
            .into_iter()
            .filter_map(|record| match record {
                Record::Unsigned(op) => Some(op),
                Record::WithEvidence(_) => None,
            })
            .collect();
        let out = self.0.adopt_local_with(ops, now, self.1.egress);
        Ok(js(&wire_list(&out)))
    }

    /// Test-only: let the record-aware pumps send receipt-bearing restore copies. Production turns
    /// this on only through Phase 2 negotiation, once the server decodes record pushes.
    #[cfg(test)]
    fn allow_record_pushes(&mut self) {
        self.1.egress = crate::sync::Egress::Records;
    }

    /// A slice of persisted ops (JSON array).
    pub fn add_ops(&mut self, ops_json: &str) -> Result<(), String> {
        let ops = parse_unsigned_rows(ops_json)?;
        self.0.add_ops(ops);
        Ok(())
    }

    pub fn index_step(&mut self, n: u32) -> bool {
        self.0.index_step(n as usize)
    }

    /// `digest_json`: the saved snapshot's `projection_digest`, or empty for none.
    pub fn adopt(&mut self, digest_json: &str) -> Result<bool, String> {
        let d = crate::projector::ProjectionDigest::parse_current(digest_json);
        Ok(self.0.adopt(d))
    }

    pub fn projection_digest(&mut self) -> String {
        js(&self.0.projection_digest())
    }

    /// → `{"op": …, "frames": […]}`
    pub fn create(&mut self, new_op_json: &str, device_now_json: &str, random: &[u8]) -> Result<String, String> {
        let n: crate::replica::NewOp = parse("new op", new_op_json)?;
        let d: crate::replica::DeviceNow = parse("device now", device_now_json)?;
        let (o, frames) = self.0.create(n, &d, rand10(random)?).map_err(|e| e.to_string())?;
        Ok(js(&serde_json::json!({"op": o, "frames": frames})))
    }

    /// Ops another tab of this browser made (JSON array) → frames to send (SYNC §6.1).
    pub fn adopt_local(&mut self, ops_json: &str, now: i64) -> Result<String, String> {
        let ops = parse_unsigned_rows(ops_json)?;
        Ok(js(&self.0.adopt_local(ops, now)))
    }

    /// The syncing tab's saved op copies (JSON array) and evicted ids (JSON array), as it broadcast
    /// them. Not a takeover: that builds the replica again from what is saved.
    pub fn absorb(&mut self, ops_json: &str, removed_json: &str) -> Result<(), String> {
        let ops = parse_unsigned_rows(ops_json)?;
        let removed: Vec<String> = parse("removed ids", removed_json)?;
        self.0.absorb(ops, removed);
        Ok(())
    }

    /// Keep only message-family ops written since `window` ms (SYNC §6.5); `None` = everything.
    pub fn set_window(&mut self, window: Option<i64>) {
        self.0.set_window(window);
    }

    /// The web tab's lock generation for the next hello (D-481); `None`: not fenced.
    pub fn set_fence(&mut self, fence: Option<u64>) {
        self.0.set_fence(fence);
    }

    /// The hello of a new socket (one raw frame string, for either contract). It also ends a
    /// stream [`JsonReplica::on_frame_records`] stopped: the new socket starts from the last
    /// accepted cursors.
    pub fn connect(&mut self, clock_json: &str, token: &str) -> Result<String, String> {
        let c: crate::sync::ClockReading = parse("clock", clock_json)?;
        self.1.stopped = None;
        Ok(js(&self.0.connect(c, token)))
    }

    /// Frame in → frames to send (JSON array).
    pub fn on_frame(&mut self, frame_json: &str, now: i64) -> Result<String, String> {
        let page = decode_raw_ops_page(frame_json).map_err(|e| format!("bad frame JSON: {e}"))?;
        let frame = match page {
            None => decode_legacy_frame(frame_json).map_err(|e| format!("bad frame JSON: {e}"))?,
            Some(RawOpsPage { scope, records, to }) => {
                // The legacy host save and send APIs only carry Op. Refuse the whole page before
                // Replica observes any clocks or the engine updates repair state and cursors.
                let ops = records
                    .into_iter()
                    .map(|record| match record {
                        Record::Unsigned(op) => Ok(op),
                        Record::WithEvidence(_) => Err("server-authenticated Ops require a record-aware replica"),
                    })
                    .collect::<Result<_, _>>()?;
                Frame::Ops { scope, ops, to }
            }
        };
        if let Frame::Ops { scope, ops, to } = &frame {
            delivered_page(scope, ops, *to)?;
        }
        Ok(js(&self.0.on_frame(frame, now)))
    }

    pub fn disconnect(&mut self) {
        self.0.disconnect();
    }

    /// Frames to send to check every scope again (JSON array; empty unless live).
    pub fn recheck(&mut self) -> String {
        js(&self.0.recheck())
    }

    /// Scopes still being repaired (JSON array).
    pub fn repairing(&self) -> String {
        js(&self.0.engine.repairing())
    }

    /// Versions of an edited message or post, oldest first (JSON array; SPEC §5.3).
    pub fn revisions(&self, entity: &str) -> String {
        js(&self.0.revisions(entity))
    }

    /// On-demand own-account histories from locally visible ops, including pending offline
    /// edits and excluding rejected/removed copies. Cache by the account front dependency;
    /// never call this full fold from current-state rendering or a composer.
    pub fn front_system_history(&self, account_id: &str) -> String {
        js(&crate::front_history::fold(account_id, self.0.store.visible()))
    }

    /// Effective history is distinct from saved entries. Its synthetic change IDs are not
    /// amend/retract targets. Raw sources/causes are private owner data, never a follower view.
    pub fn effective_front_history(&self, account_id: &str, front_id: &str) -> String {
        js(&crate::front_effective::fold(account_id, front_id, self.0.store.visible()))
    }

    /// `{member id: ms}`: when each of our members last stopped fronting, over all of our fronts
    /// (D-527), in one pass: cheap enough to ask again on every front change.
    pub fn last_leaves(&self, account_id: &str) -> String {
        js(&crate::front_effective::last_leaves(account_id, self.0.store.visible()))
    }

    /// Blobs to upload again after a reconcile (JSON array of hashes; SYNC.md §7.3).
    pub fn restoring_blobs(&self) -> String {
        js(&self.0.restoring_blobs())
    }

    pub fn take_changes(&mut self) -> String {
        js(&self.0.take_changes())
    }

    pub fn projection(&mut self) -> String {
        // straight to text: going through `canonical()` (a `Value` tree) doubled the cost
        js(self.0.projection())
    }

    /// Only what changed since the last call (`{"full": true}` the first time: read
    /// `projection()` then). Rows/sets/fronts set to `null` are gone.
    pub fn projection_delta(&mut self) -> String {
        js(&self.0.projection_delta())
    }

    pub fn state(&self) -> String {
        format!("{:?}", self.0.state()).to_lowercase()
    }

    pub fn pending_count(&self) -> u64 {
        self.0.pending_count() as u64
    }

    /// Nothing left before a background socket may close (D-467; `Replica::settled`).
    pub fn settled(&self) -> bool {
        self.0.settled()
    }

    /// The refusals *Sync issues* may show, by op id (JSON object; the device-side read rule).
    pub fn rejected(&self) -> String {
        js(&self.0.refusals())
    }

    /// The key a cold-start snapshot is saved with ([`crate::replica::Replica::shown_key`]).
    pub fn shown_key(&self) -> String {
        self.0.shown_key()
    }

    /// Refused ops with why (JSON array of `{id, kind, scope, entity_id, member_id, payload, at,
    /// code, message}`), for *Sync issues*.
    pub fn sync_issues(&self) -> String {
        js(&self.0.sync_issues())
    }

    /// Forget a refused op the person has seen; `false` if it wasn't one.
    pub fn dismiss_issue(&mut self, id: &str) -> bool {
        self.0.dismiss_issue(id)
    }

    /// `confirmed`, `refused`, `pending` or `unknown`: where a local op stands.
    pub fn op_status(&self, id: &str) -> String {
        self.0.op_status(id).into()
    }

    /// Time passing (slow mode, D-076): frames sending the held ops whose wait is over (JSON
    /// array, like `on_frame`'s).
    pub fn tick(&mut self, now: i64) -> String {
        js(&self.0.tick(now))
    }

    /// Ops waiting to be sent again, soonest first (JSON array of `{id, until}`).
    pub fn held(&self) -> String {
        js(&self.0.held())
    }

    /// Cancel a held op; it comes out in the changes' `removed`. `false` if it wasn't held.
    pub fn cancel_held(&mut self, id: &str) -> bool {
        self.0.cancel_held(id)
    }

    /// Plan only (for the preview): `{"members", "groups", "switches", "warnings"}`.
    pub fn plan_pluralkit(export_json: &str, scope: &str) -> Result<String, String> {
        let export: Value = parse("PluralKit export", export_json)?;
        Ok(js(&crate::import::pluralkit(&export, scope)?))
    }

    /// Import: → `{"added": n, "frames": […]}`. Safe to repeat.
    pub fn import_pluralkit(
        &mut self,
        export_json: &str,
        scope: &str,
        device_now_json: &str,
    ) -> Result<String, String> {
        let export: Value = parse("PluralKit export", export_json)?;
        let plan = crate::import::pluralkit(&export, scope)?;
        let d: crate::replica::DeviceNow = parse("device now", device_now_json)?;
        let (added, frames) = self.0.import(plan, &d).map_err(|e| e.to_string())?;
        Ok(js(&serde_json::json!({"added": added, "frames": frames})))
    }
}

// ---- sealing a whole op (docs/ENCRYPTION.md §3.3, §8.2) ----
//
// What to seal in an op and how to put the envelopes back, for a device planning a seal and for a
// vector: the caller supplies the keys (which key seals what is still §4's policy), so plan and
// check need none. An op is `{"kind","scope"?,"entity_id"?,"account_id"?,"payload"?}`; every other
// key is carried through untouched. Byte strings cross as base64url without padding; a failure is
// `bad_input` unless it names a path and a stable code.

/// A JSON op for the op-sealing entry points, with its payload separated out.
fn op_and_payload(json: &str) -> Result<(Value, Value), String> {
    let o = class_op(json)?;
    let payload = o.get("payload").cloned().unwrap_or(Value::Null);
    Ok((o, payload))
}

/// The `created` argument of plan/open: the op that created the item an edit changes, as
/// `{"account_id": "<the creating op's account>", "payload": {…}}` (§3.3), or `None`. The account
/// is not necessarily the editing op's, and it is required: a bare payload, a missing, null,
/// empty or non-string `account_id` are all refused, because 3.3's `account` is a bound value and
/// none of those is the item's creator.
fn created_op(json: &str) -> Result<Option<(String, Value)>, String> {
    match json.trim() {
        "" | "{}" | "null" => Ok(None),
        text => {
            let v = bounded_json(text, envelope::MAX_DEPTH + OP_WRAPPER_DEPTH)?;
            let account = match v.get("account_id") {
                Some(Value::String(account)) if !account.is_empty() => account.clone(),
                None | Some(_) => return Err(bad_input()),
            };
            let payload = v.get("payload").cloned().ok_or_else(bad_input)?;
            if !payload.is_object() {
                return Err(bad_input());
            }
            Ok(Some((account, payload)))
        }
    }
}

/// The op object with its payload replaced (every other key kept).
fn with_payload(op: &Value, payload: Value) -> Value {
    let mut out = op.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert("payload".into(), payload);
    }
    out
}

fn slot_json(slot: &crate::seal::op::Slot) -> Value {
    let bound: Vec<Value> = slot
        .bound
        .iter()
        .map(|(name, text)| serde_json::json!([name, serde_json::from_str::<Value>(text).unwrap_or(Value::Null)]))
        .collect();
    serde_json::json!({
        "path": slot.path,
        "rule": slot.rule.name(),
        "field": slot.rule.field(),
        "coordinates": {
            "scope": slot.coordinates.scope,
            "table": slot.coordinates.table,
            "row": slot.coordinates.row,
            "path": slot.coordinates.path,
        },
        "bound": bound,
        "ad": enc::b64(&slot.ad),
        "canonical": enc::b64(&slot.canonical),
    })
}

/// What to seal in one op: `{"input": b64, "slots": [{"path","rule","field","coordinates","bound","ad",
/// "canonical"}]}`, the slots sorted by path, with `ad` and `canonical` as base64url bytes (§3.3,
/// §3.4). `canonical` is the value's canonical JSON text unpadded: `cipher::seal_k`/`seal_w` pad it
/// once. A sealed path that already holds a well-formed envelope is already sealed and gets no slot,
/// so a sealed op plans as no slots (`ops_plan_already_sealed_empty`); `seal_op_finish` reads the
/// same rule. `input` is the digest of what was planned: the caller hands it back to
/// `seal_op_finish` with the same op and creating op (laneB E1 fix-r6 item 2).
pub fn seal_op_plan(op_json: &str, created_json: &str) -> Result<String, String> {
    plan_json(op_json, created_json, crate::seal::op::plan)
}

/// [`seal_op_plan`] for §8.2's `stale_key` retry: the same answer from the op's plaintext, and
/// `bad_input` for an op that still holds an envelope (or a later-version field) at a sealed path.
/// A writer without keys cannot vouch for an envelope already in the record, so a reseal starts
/// from the device's pending plaintext or a complete open result. Before extracting the op from
/// an open result, a retry caller must check that both `locked` and `newer` are empty.
pub fn seal_op_reseal(op_json: &str, created_json: &str) -> Result<String, String> {
    plan_json(op_json, created_json, crate::seal::op::reseal)
}

/// The JSON boundary of a writer's plan: the op and creating op read once, `entry` asked, the plan
/// answered as `{input, slots}`.
fn plan_json(
    op_json: &str,
    created_json: &str,
    entry: for<'a> fn(
        crate::seal::classes::OpParts<'a>,
        Option<crate::seal::classes::Created<'a>>,
    ) -> Result<crate::seal::op::Plan, String>,
) -> Result<String, String> {
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?.to_string();
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    let parts = crate::seal::classes::OpParts {
        kind: &kind,
        scope: o.get("scope").and_then(Value::as_str),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let plan = entry(parts, creator).map_err(|_| bad_input())?;
    let slots: Vec<Value> = plan.slots.iter().map(slot_json).collect();
    Ok(js(&serde_json::json!({"input": enc::b64(&plan.input), "slots": slots})))
}

/// Put each envelope back: `{"input": b64, "slots": [{"path","envelope"}]}` with the `input`
/// `seal_op_plan` returned and exactly the paths it planned, for the same op and creating op; the
/// answer is the op with its payload sealed. A slot list that does not cover those paths, an op or
/// creating op that is not the one planned, and a finished record any reader would refuse are
/// `bad_input`.
pub fn seal_op_finish(op_json: &str, created_json: &str, slots_json: &str) -> Result<String, String> {
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?.to_string();
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    // Document -> array of slots -> slot -> envelope -> w array -> [kid, wrap].
    let doc = bounded_json(slots_json, 6)?;
    let input =
        enc::unb64(doc.get("input").and_then(Value::as_str).ok_or_else(bad_input)?, "input").map_err(code_err)?;
    let input = <[u8; 32]>::try_from(input.as_slice()).map_err(|_| bad_input())?;
    let list = doc.get("slots").and_then(Value::as_array).ok_or_else(bad_input)?;
    let mut sealed: Vec<(String, Value)> = Vec::with_capacity(list.len());
    for slot in list {
        let path = text(slot, "path")?;
        let envelope = slot.get("envelope").cloned().ok_or_else(bad_input)?;
        sealed.push((path, envelope));
    }
    let parts = crate::seal::classes::OpParts {
        kind: &kind,
        scope: o.get("scope").and_then(Value::as_str),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let finished = crate::seal::op::finish(parts, creator, &input, &sealed).map_err(|_| bad_input())?;
    Ok(js(&with_payload(&o, finished)))
}

/// What to open in one op (§8.3), without a cipher: `{"slots": [{"path","rule","field",
/// "coordinates","bound","ad","kids","envelope"}], "failures": [[path, code], …]}`. `ad` and each
/// kid are base64url; `envelope` is the value as the payload carries it. A path that is already
/// refused (`must_seal`, `bad_envelope`, …) is in `failures` with its code; the slots beside it are
/// still named, so a caller opens everything it can. An op that cannot be classified is one
/// failure with an empty path, as `seal_op_open` answers.
pub fn seal_op_open_plan(op_json: &str, created_json: &str) -> Result<String, String> {
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?.to_string();
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    let parts = crate::seal::classes::OpParts {
        kind: &kind,
        scope: o.get("scope").and_then(Value::as_str),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let plan = crate::seal::op::open_plan(parts, creator);
    let slots: Vec<Value> = plan.slots.iter().map(open_slot_json).collect();
    let failures: Vec<Value> = plan.failures.into_iter().map(|(path, code)| serde_json::json!([path, code])).collect();
    // a later-version field is named beside readable siblings, not in `failures` (§3.1, A10)
    let newer: Vec<String> = plan.newer.into_iter().map(|(path, _)| path).collect();
    Ok(js(&serde_json::json!({"slots": slots, "failures": failures, "newer": newer})))
}

/// One slot to open as `seal_op_open_plan` answers it: the path, the key its rule names, the
/// coordinates and bound values behind its AD (base64url), its kid list, and the envelope.
fn open_slot_json(slot: &crate::seal::op::OpenSlot) -> Value {
    let bound: Vec<Value> = slot
        .bound
        .iter()
        .map(|(name, text)| serde_json::json!([name, serde_json::from_str::<Value>(text).unwrap_or(Value::Null)]))
        .collect();
    let kids: Vec<String> = slot.kids.iter().map(|kid| enc::b64(kid)).collect();
    serde_json::json!({
        "path": slot.path,
        "rule": slot.rule.name(),
        "field": slot.field,
        "coordinates": {
            "scope": slot.coordinates.scope,
            "table": slot.coordinates.table,
            "row": slot.coordinates.row,
            "path": slot.coordinates.path,
        },
        "bound": bound,
        "ad": enc::b64(&slot.ad),
        "kids": kids,
        "envelope": slot.envelope,
    })
}

/// The slots document of `seal_op_open_finish` nests a value one array and one object deep, so its
/// bound is 2 + [`envelope::MAX_DEPTH`]: a value of 128 containers is read, 129 is `bad_input`.
const OPEN_SLOTS_DEPTH: usize = 2 + envelope::MAX_DEPTH;

/// Put each opened value back at its path: `[{"path","value"}]`, exactly the paths
/// `seal_op_open_plan` returned for this op and creating op (`created_json`, as that call takes it).
/// A list that does not cover those paths, a sealed path in the op that is not an envelope, a plain
/// value shaped like an envelope, a wire binding past a limit or an invalid refill are
/// `bad_input`. A value nests at most
/// [`envelope::MAX_DEPTH`] containers (§3.4), as the opener reads one.
pub fn seal_op_open_finish(op_json: &str, created_json: &str, slots_json: &str) -> Result<String, String> {
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?.to_string();
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    let slots = bounded_json(slots_json, OPEN_SLOTS_DEPTH)?;
    let list = slots.as_array().ok_or_else(bad_input)?;
    let mut opened: Vec<(String, Value)> = Vec::with_capacity(list.len());
    for slot in list {
        let path = text(slot, "path")?;
        let value = slot.get("value").cloned().ok_or_else(bad_input)?;
        opened.push((path, value));
    }
    let parts = crate::seal::classes::OpParts {
        kind: &kind,
        scope: o.get("scope").and_then(Value::as_str),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let finished = crate::seal::op::open_finish(parts, creator, &opened).map_err(|_| bad_input())?;
    Ok(js(&with_payload(&o, finished)))
}

/// Open every sealed value of an op against the caller's keys.
///
/// `keys_json` is the simplest resolver a vector can express: `{"<rule>": ["<b64 key>", …]}`, and
/// for an audience rule `{"audience:<field>": [...]}` (a bare `audience` is the fallback). The
/// answer is `{"ok": true, "op": …, "locked"?: [path], "newer"?: [path]}` or
/// `{"ok": false, "failures": [[path, code], …]}`. On success every sealed path holds the opened
/// value or `null`, and the two optional lists name the paths left null — no held key (`locked`) and
/// a later version (`newer`) — so a consumer reads them before treating a null as absent (§8.3,
/// §3.1). Any failure delivers nothing (§8.3).
#[cfg(feature = "seal")]
pub fn seal_op_open(op_json: &str, created_json: &str, keys_json: &str) -> Result<String, String> {
    use crate::map::Map as BTreeMap;
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?.to_string();
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    let keys: Value = serde_json::from_str(keys_json).map_err(|_| bad_input())?;
    let map = keys.as_object().ok_or_else(bad_input)?;
    let mut held: BTreeMap<String, Vec<[u8; 32]>> = BTreeMap::new();
    for (rule, list) in map {
        let mut keys = Vec::new();
        for item in list.as_array().ok_or_else(bad_input)? {
            let raw = enc::unb64(item.as_str().ok_or_else(bad_input)?, "key").map_err(code_err)?;
            keys.push(<[u8; 32]>::try_from(raw.as_slice()).map_err(|_| bad_input())?);
        }
        held.insert(rule.clone(), keys);
    }
    let parts = crate::seal::classes::OpParts {
        kind: &kind,
        scope: o.get("scope").and_then(Value::as_str),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let resolve = |rule: crate::seal::classes::KeyRule, field: Option<&'static str>, _kids: &[[u8; 16]]| {
        let name = rule.name();
        let named = field.map(|f| format!("{name}:{f}"));
        named.as_ref().and_then(|n| held.get(n)).or_else(|| held.get(name)).cloned().unwrap_or_default()
    };
    match crate::seal::op::open(parts, creator, resolve) {
        Ok(opened) => {
            let mut out = serde_json::json!({"ok": true, "op": with_payload(&o, opened.op)});
            // a locked or newer field is named, so a reader can show "Can't be read yet" / "needs a
            // newer Chorus" beside the values that did open (§8.3, A10); absent when none
            if !opened.locked.is_empty() {
                out["locked"] = serde_json::json!(opened.locked);
            }
            if !opened.newer.is_empty() {
                out["newer"] = serde_json::json!(opened.newer);
            }
            Ok(js(&out))
        }
        Err(failures) => {
            let failures: Vec<Value> =
                failures.into_iter().map(|(path, code)| serde_json::json!([path, code])).collect();
            Ok(js(&serde_json::json!({"ok": false, "failures": failures})))
        }
    }
}

/// Validate an authenticated plaintext value at its sealed path. Returns `""` for a value that
/// can stand at `path` and a failure code otherwise. The page calls the same
/// [`crate::seal::op::value_problem`] as the native opener and split refill.
pub fn seal_op_value_problem(path: &str, value_json: &str) -> Result<String, String> {
    let value = bounded_json(value_json, envelope::MAX_DEPTH)?;
    let code = crate::seal::op::value_problem(path, &value).unwrap_or_default();
    Ok(js(&Value::String(code.to_string())))
}

/// The server's keyless view of a sealed op (§8.2): `{"ok": bool, "failures": [[path, code], …]}`
/// (`must_seal`, `bad_envelope`, `bad_size`, `newer_version`).
pub fn seal_op_check(op_json: &str) -> Result<String, String> {
    let (o, payload) = op_and_payload(op_json)?;
    let kind = class_kind(&o)?;
    let failures = crate::seal::op::check(kind, &payload);
    let failures: Vec<Value> = failures.into_iter().map(|(path, code)| serde_json::json!([path, code])).collect();
    Ok(js(&serde_json::json!({"ok": failures.is_empty(), "failures": failures})))
}

// ---- payload classes (docs/ENCRYPTION.md §2, §3.3) ----
//
// Which payload paths are content, where a sealed value lives, and the plain values its envelope
// binds. Each takes the op's identity parts and payload as JSON: the HLC, device and times play no
// part in a class or a coordinate. A failure is `bad_input` (no stable code covers "this op has a
// path with no class", and the completeness test keeps that from happening for a known kind).

/// A JSON op for these entry points: `{"kind","scope"?,"entity_id"?,"account_id"?,"payload"?}`.
///
/// Allow for catalogued paths around a sealed leaf. Planning enforces the leaf's own
/// limit separately, regardless of where it sits in the payload.
fn class_op(json: &str) -> Result<Value, String> {
    let o = bounded_json(json, envelope::MAX_DEPTH + OP_WRAPPER_DEPTH)?;
    if !o.is_object() {
        return Err(bad_input());
    }
    Ok(o)
}

/// The op object, the payload object, and up to five containers within the payload; the planner
/// keeps the same number so every op it plans can be read back here once sealed.
use crate::seal::op::OP_WRAPPER_DEPTH;

fn bounded_json(text: &str, max_depth: usize) -> Result<Value, String> {
    envelope::parse_bounded(text.as_bytes(), max_depth).map_err(code_err)
}

fn class_kind(o: &Value) -> Result<&str, String> {
    o.get("kind").and_then(Value::as_str).ok_or_else(bad_input)
}

/// The sealed paths of one kind and the rule that names their key, sorted by path:
/// `[{"path": pattern, "rule": name, "field": audience field or null}]` (§2.1).
pub fn seal_classes(kind: &str) -> Result<String, String> {
    if crate::op::spec(kind).is_none() && !crate::seal::classes::SEALED_AHEAD.iter().any(|(k, _, _)| *k == kind) {
        return Err(bad_input());
    }
    let mut rows: Vec<Value> = crate::seal::classes::SEALED
        .iter()
        .chain(crate::seal::classes::SEALED_AHEAD)
        .filter(|(k, _, _)| *k == kind)
        .map(|(_, path, rule)| serde_json::json!({"path": path, "rule": rule.name(), "field": rule.field()}))
        .collect();
    crate::sort::by(&mut rows, |a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(js(&rows))
}

/// One op's payload, classified: `{"sealed": [{"path","rule","field"}], "plain": [path]}` with
/// concrete paths (an array element named by its id, else its index), both sorted (§2.2).
pub fn seal_classify(op_json: &str) -> Result<String, String> {
    let o = class_op(op_json)?;
    let kind = class_kind(&o)?;
    let payload = o.get("payload").cloned().unwrap_or(Value::Null);
    let found = crate::seal::classes::classify(kind, &payload).map_err(|_| bad_input())?;
    let sealed: Vec<Value> = found
        .sealed
        .iter()
        .map(|(path, rule)| serde_json::json!({"path": path, "rule": rule.name(), "field": rule.field()}))
        .collect();
    Ok(js(&serde_json::json!({"sealed": sealed, "plain": found.plain})))
}

/// Where the sealed value at `path` lives (§3.3): `{"scope","table","row","path"}`.
pub fn seal_coordinates(op_json: &str, path: &str) -> Result<String, String> {
    let o = class_op(op_json)?;
    let kind = class_kind(&o)?;
    let scope = o.get("scope").and_then(Value::as_str).ok_or_else(bad_input)?;
    let payload = o.get("payload").cloned().unwrap_or(Value::Null);
    let parts = crate::seal::classes::OpParts {
        kind,
        scope: Some(scope),
        entity_id: o.get("entity_id").and_then(Value::as_str),
        account_id: o.get("account_id").and_then(Value::as_str),
        event_id: o.get("id").and_then(Value::as_str),
        payload: &payload,
    };
    let at = crate::seal::classes::coordinates(parts, path).map_err(|_| bad_input())?;
    Ok(js(&serde_json::json!({"scope": at.scope, "table": at.table, "row": at.row, "path": at.path})))
}

/// The plain values the envelope at `path` binds, in §3.3's order, as `[[name, value], …]` with
/// values as JSON. `created_json` is the op that created the item for an edit (`message.edit`,
/// `post.edit`, `attachment.set`), as `{"account_id": …, "payload": {…}}`, or empty/`{}`/`null`
/// when the op binds its own payload.
pub fn seal_bound(op_json: &str, path: &str, created_json: &str) -> Result<String, String> {
    let o = class_op(op_json)?;
    let kind = class_kind(&o)?;
    let payload = o.get("payload").cloned().unwrap_or(Value::Null);
    let created = created_op(created_json)?;
    let creator = created
        .as_ref()
        .map(|(account, payload)| crate::seal::classes::Created { account_id: account.as_str(), payload });
    let bound = crate::seal::classes::bound_values_opt(
        kind,
        o.get("account_id").and_then(Value::as_str),
        &payload,
        path,
        creator,
    )
    .map_err(|_| bad_input())?;
    let rows: Vec<Value> = bound
        .into_iter()
        .map(|(name, text)| serde_json::json!([name, serde_json::from_str::<Value>(&text).unwrap_or(Value::Null)]))
        .collect();
    Ok(js(&rows))
}

// ---- sealing (docs/ENCRYPTION.md §3, §4.9) ----
//
// Track E's layouts and ciphers, for the FFI and wasm wrappers and the vectors in
// `fixtures/crypto/`. Byte strings cross as base64url without padding; an `Error` becomes its
// stable code (`seal::error::Error::code`), and malformed input is `"bad_input"`.
// The ciphers are behind the `seal` feature; the layouts are always compiled.

use crate::seal::{ad, enc, envelope, file, pad};

/// An `Error`'s stable code, the only error text these entry points return for one.
fn code_err(e: crate::seal::Error) -> String {
    e.code().to_string()
}

/// Malformed input: bad JSON, a missing field, a wrong type or a number out of range.
fn bad_input() -> String {
    "bad_input".to_string()
}

/// A JSON object argument; anything else is `bad_input`.
fn in_obj(json: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| bad_input())?;
    if v.is_object() { Ok(v) } else { Err(bad_input()) }
}

/// A required string member.
fn text(v: &Value, key: &str) -> Result<String, String> {
    v.get(key).and_then(Value::as_str).map(str::to_string).ok_or_else(bad_input)
}

/// A required base64url member, decoded.
#[cfg(feature = "seal")]
fn bytes(v: &Value, key: &str) -> Result<Vec<u8>, String> {
    enc::unb64(&text(v, key)?, "input").map_err(code_err)
}

/// Like [`bytes`], but an absent member (or `null`) is no bytes: an empty wrap `context`.
#[cfg(feature = "seal")]
fn bytes_or_empty(v: &Value, key: &str) -> Result<Vec<u8>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(_) => bytes(v, key),
    }
}

/// A required boolean member.
#[cfg(feature = "seal")]
fn flag(v: &Value, key: &str) -> Result<bool, String> {
    v.get(key).and_then(Value::as_bool).ok_or_else(bad_input)
}

/// A required member of any JSON type.
#[cfg(feature = "seal")]
fn value_at<'a>(v: &'a Value, key: &str) -> Result<&'a Value, String> {
    v.get(key).ok_or_else(bad_input)
}

/// A required array member.
#[cfg(feature = "seal")]
fn list<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v.get(key).and_then(Value::as_array).ok_or_else(bad_input)
}

/// The padded length of a plaintext of `len` bytes (§3.4).
pub fn seal_padded_len(len: u32) -> String {
    js(&pad::padded_len(u64::from(len)))
}

/// Whether `n` is a length padding can produce (§3.4).
pub fn seal_is_padded_len(n: u32) -> String {
    js(&pad::is_padded_len(u64::from(n)))
}

/// Padded bytes: the plaintext, `0x80`, then `0x00` up to the padded length (§3.4).
pub fn seal_pad(plain_b64: &str) -> Result<String, String> {
    let plain = enc::unb64(plain_b64, "plaintext").map_err(code_err)?;
    Ok(js(&enc::b64(&pad::pad(&plain).map_err(code_err)?)))
}

/// The plaintext of padded bytes; anything but `0x80` then zeros is `bad_padding` (§3.4).
pub fn seal_unpad(padded_b64: &str) -> Result<String, String> {
    let padded = enc::unb64(padded_b64, "padded").map_err(code_err)?;
    Ok(js(&enc::b64(pad::unpad(&padded).map_err(code_err)?)))
}

/// Associated data (§3.3): `{"scope","table","row","path","bound":[[name, value], …]}` or
/// `{"…","boundJson":[[name, token], …]}`, each bound value as its canonical JSON text.
///
/// `bound` takes a parsed value and `boundJson` the wire's own token text; one or the other, never
/// both. A remote record's AD is built from `boundJson`: a parsed number cannot say it was written
/// `12e0`, which §3.4 refuses, so the token is judged as written (laneB E1 Astra B5, fix-r4 F2).
pub fn seal_ad(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let (scope, table, row, path) = (text(&o, "scope")?, text(&o, "table")?, text(&o, "row")?, text(&o, "path")?);
    let mut bound: Vec<(String, String)> = Vec::new();
    let values = o.get("bound").filter(|b| !b.is_null());
    let tokens = o.get("boundJson").filter(|b| !b.is_null());
    if values.is_some() && tokens.is_some() {
        // two forms of one table: a caller that gives both has not said which spelling is the wire's
        return Err(bad_input());
    }
    if let Some(tokens) = tokens {
        for item in tokens.as_array().ok_or_else(bad_input)? {
            let pair = item.as_array().filter(|p| p.len() == 2).ok_or_else(bad_input)?;
            let name = pair[0].as_str().ok_or_else(bad_input)?;
            let token = pair[1].as_str().ok_or_else(bad_input)?;
            bound.push((name.to_string(), ad::bound_token(token).map_err(code_err)?));
        }
    } else if let Some(b) = values {
        for item in b.as_array().ok_or_else(bad_input)? {
            let pair = item.as_array().filter(|p| p.len() == 2).ok_or_else(bad_input)?;
            let name = pair[0].as_str().ok_or_else(bad_input)?;
            bound.push((name.to_string(), ad::bound_text(&pair[1]).map_err(code_err)?));
        }
    }
    let at = ad::Coordinates { scope: &scope, table: &table, row: &row, path: &path };
    Ok(js(&enc::b64(&ad::ad(&at, &bound).map_err(code_err)?)))
}

/// Parse an envelope (§3.1) and report its form, key ids and nonce: `{"form":"k","kids":[…],
/// "nonce":b64,"ct_len":n}` or `{"form":"w","kids":[…]}` in list order.
pub fn seal_envelope_check(envelope_json: &str) -> Result<String, String> {
    // one text reader (D-443): `Envelope::from_json` parses the text and judges the value, so this
    // endpoint cannot answer a code its reader would not (laneB F8, Neon 7)
    let e = envelope::Envelope::from_json(envelope_json).map_err(code_err)?;
    match &e.sealer {
        envelope::Sealer::Key(k) => Ok(js(&serde_json::json!({
            "form": "k",
            "kids": [enc::b64(k)],
            "nonce": enc::b64(&e.nonce),
            "ct_len": e.ct.len(),
        }))),
        envelope::Sealer::Wraps(w) => {
            let kids: Vec<String> = w.iter().map(|(k, _)| enc::b64(k)).collect();
            Ok(js(&serde_json::json!({"form": "w", "kids": kids})))
        }
    }
}

/// A wrap's associated data: `"chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)` (§4.9).
pub fn seal_wrap_ad(what: &str, to: &str, context_b64: &str) -> Result<String, String> {
    let context = enc::unb64(context_b64, "context").map_err(code_err)?;
    Ok(js(&enc::b64(&crate::keys::statement::wrap_ad(what, to, &context).map_err(code_err)?)))
}

/// A MAC statement: `"chorus-mac/1" 0x00 lp(purpose) lp(account) ‖ fields` (§4.9).
pub fn seal_mac_statement(purpose: &str, account: &str, fields_b64: &str) -> Result<String, String> {
    let fields = enc::unb64(fields_b64, "fields").map_err(code_err)?;
    Ok(js(&enc::b64(&crate::keys::statement::mac_statement(purpose, account, &fields).map_err(code_err)?)))
}

/// A signature statement: `"chorus-sig/1" 0x00 lp(purpose) lp(account) u32be(e) ‖ fields` (§4.9).
pub fn seal_sig_statement(purpose: &str, account: &str, e: u32, fields_b64: &str) -> Result<String, String> {
    let fields = enc::unb64(fields_b64, "fields").map_err(code_err)?;
    Ok(js(&enc::b64(&crate::keys::statement::sig_statement(purpose, account, e, &fields).map_err(code_err)?)))
}

/// `kid(Q) = b64(SHA-256(SPKI(Q))[0..16])`, 22 characters (§4.9).
pub fn seal_kid_public(spki_b64: &str) -> Result<String, String> {
    let spki = enc::unb64(spki_b64, "spki").map_err(code_err)?;
    Ok(js(&crate::keys::code::kid_public(&spki).map_err(code_err)?))
}

/// The recovery code for its 16 secret bytes: twelve BIP-39 English words, one space between
/// them (§4.9, D-342). The word list loads only where a code is shown or typed — on the web,
/// the lazy setup/recovery module — never in the opening bundle.
pub fn seal_recovery_code(secret_b64: &str) -> Result<String, String> {
    let raw = enc::unb64(secret_b64, "secret").map_err(code_err)?;
    let secret: [u8; 16] = raw.as_slice().try_into().map_err(|_| bad_input())?;
    Ok(js(&crate::keys::code::recovery_code(&secret)))
}

/// A typed recovery code back to its 16 secret bytes: `typo` when it is not one (ENCRYPTION 4.9).
pub fn seal_recovery_code_decode(typed: &str) -> Result<String, String> {
    Ok(js(&enc::b64(&crate::keys::code::decode_recovery_code(typed).map_err(code_err)?)))
}

/// Shamir's split of a 32-byte secret into `n` shares, any `t` of which recover it (§4.9).
pub fn seal_shamir_split(secret_b64: &str, t: u32, n: u32, random_b64: &str) -> Result<String, String> {
    let raw = enc::unb64(secret_b64, "secret").map_err(code_err)?;
    let secret: [u8; 32] = raw.as_slice().try_into().map_err(|_| bad_input())?;
    if t > 255 || n > 255 {
        return Err(bad_input());
    }
    let rand = enc::unb64(random_b64, "randomness").map_err(code_err)?;
    let shares = crate::keys::shamir::split(&secret, t as u8, n as u8, &rand).map_err(code_err)?;
    Ok(js(&shares.iter().map(|s| enc::b64(s)).collect::<Vec<_>>()))
}

/// Shamir's combine over exactly the shares given (a JSON array of base64url shares).
pub fn seal_shamir_combine(shares_json: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(shares_json).map_err(|_| bad_input())?;
    let list = v.as_array().ok_or_else(bad_input)?;
    let mut shares = Vec::with_capacity(list.len());
    for item in list {
        let text = item.as_str().ok_or_else(bad_input)?;
        let raw = enc::unb64(text, "share").map_err(code_err)?;
        shares.push(crate::keys::shamir::share_from(&raw).map_err(code_err)?);
    }
    Ok(js(&enc::b64(&crate::keys::shamir::combine(&shares).map_err(code_err)?)))
}

/// The file layout of a plain file of `len` bytes with a 7-byte prefix (§3.6).
pub fn seal_file_plan(len: u32, prefix_b64: &str) -> Result<String, String> {
    let prefix = enc::unb64_arr::<{ file::PREFIX_LEN }>(prefix_b64, "prefix").map_err(code_err)?;
    let p = file::plan(u64::from(len), &prefix).map_err(code_err)?;
    let chunks: Vec<Value> = p
        .chunks
        .iter()
        .map(|c| {
            serde_json::json!({
                "index": c.index,
                "last": c.last,
                "nonce": enc::b64(&c.nonce),
                "plain": [c.plain.start, c.plain.end],
                "blob": [c.blob.start, c.blob.end],
            })
        })
        .collect();
    Ok(js(&serde_json::json!({"padded_len": p.padded_len, "blob_len": p.blob_len, "chunks": chunks})))
}

// ---- stage 1's records (docs/ENCRYPTION.md §4.1, §4.2, §4.8, §4.9) ----
//
// One object carries a record's fields; the entry points here build the bytes a device signs,
// checks, MACs or wraps, and the cipher-backed half is in `seal_crypto_api`. A record's own strings
// are the ones the document's statement tables name (ids and base64url values as their ASCII).

use crate::keys::{approve, device, recovery, root};

/// A `key.root`'s fields as the entry points take them: the payload's own strings and two SPKIs.
struct RootArgs {
    account: String,
    epoch: u32,
    kid: String,
    p: String,
    exchange_spki: Vec<u8>,
    sign_spki: Vec<u8>,
    reason: String,
    at: String,
}

impl RootArgs {
    /// The epoch alone: §4.8's epochs start at 1, and a signature's signer is checked against the
    /// epoch before any key text is decoded (F3 H2, F4 A3). A bad epoch and a bad SPKI together
    /// therefore give one code on both sides.
    fn epoch(o: &Value) -> Result<u32, String> {
        let epoch =
            o.get("epoch").and_then(Value::as_u64).filter(|e| *e <= u64::from(u32::MAX)).ok_or_else(bad_input)?;
        if epoch == 0 {
            return Err(bad_input());
        }
        Ok(epoch as u32)
    }

    /// A root SPKI: canonical base64url of a canonical SPKI, checked as it is read and in the
    /// fields' order — the exchange key before the signing key — so a compressed key and malformed
    /// text together give the web's code rather than the other field's (F4 A3).
    fn spki(o: &Value, key: &'static str) -> Result<Vec<u8>, String> {
        let raw = enc::unb64(&text(o, key)?, key).map_err(code_err)?;
        if !crate::keys::code::is_canonical_spki(&raw) {
            return Err(code_err(crate::seal::Error::BadPoint));
        }
        Ok(raw)
    }

    fn read(o: &Value, epoch: u32) -> Result<RootArgs, String> {
        Ok(RootArgs {
            account: text(o, "account")?,
            epoch,
            kid: text(o, "kid")?,
            p: text(o, "p")?,
            exchange_spki: Self::spki(o, "exchange_spki")?,
            sign_spki: Self::spki(o, "sign_spki")?,
            reason: text(o, "reason")?,
            at: text(o, "at")?,
        })
    }

    fn record(&self) -> root::RootRecord<'_> {
        root::RootRecord {
            account: &self.account,
            epoch: self.epoch,
            kid: &self.kid,
            p: &self.p,
            exchange_spki: &self.exchange_spki,
            sign_spki: &self.sign_spki,
            reason: &self.reason,
            at: &self.at,
        }
    }
}

/// The roster of a `key.root`: a JSON array of `[to, kid]` pairs, in the record's order (§4.8).
#[cfg(feature = "seal")]
fn roster(v: &Value, key: &str) -> Result<Vec<root::RosterEntry>, String> {
    let list = v.get(key).and_then(Value::as_array).ok_or_else(bad_input)?;
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let pair = item.as_array().filter(|p| p.len() == 2).ok_or_else(bad_input)?;
        let to = pair[0].as_str().ok_or_else(bad_input)?;
        let kid = pair[1].as_str().ok_or_else(bad_input)?;
        out.push(root::RosterEntry::new(to, kid));
    }
    Ok(out)
}

/// A JSON array of strings, taken as given (a record's `revoked`; a split's `holders`).
#[cfg(feature = "seal")]
fn texts(v: &Value, key: &str) -> Result<Vec<String>, String> {
    let list = v.get(key).and_then(Value::as_array).ok_or_else(bad_input)?;
    list.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(bad_input)).collect()
}

/// A tag or signature argument: base64url text, decoded by the typed check.
#[cfg(feature = "seal")]
fn tag_arg(v: &Value, key: &str) -> Result<String, String> {
    text(v, key)
}

/// The root fields of §4.9, the statement `self`, `chain` and the MAC all cover first.
pub fn seal_root_fields(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let a = RootArgs::read(&o, RootArgs::epoch(&o)?)?;
    Ok(js(&enc::b64(&a.record().fields().map_err(code_err)?)))
}

/// The `link` tag's statement of §4.9, without the link key: what `HKDF(L, "chorus/v1/link")` keys.
pub fn seal_linked_statement(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
    let spki = enc::unb64(&text(&o, "seal_spki")?, "seal_spki").map_err(code_err)?;
    let l = device::LinkTag { account: &account, device_id: &device_id, seal_spki: &spki };
    Ok(js(&enc::b64(&l.statement().map_err(code_err)?)))
}

/// The text a device signs with `seal_sig` (§4.1):
/// `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))`, no trailing newline.
pub fn seal_seal_sig_input(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let device_id = text(&o, "device_id")?;
    let spki = enc::unb64(&text(&o, "seal_spki")?, "seal_spki").map_err(code_err)?;
    let s = device::SealSig { device_id: &device_id, seal_spki: &spki };
    Ok(js(&s.text().map_err(code_err)?))
}

/// A recovery secret (§4.9): `"chorus-recovery-key/1" 0x00 lp(account id) u32be(e₀)
/// lp(SPKI(G_e₀)) lp(PKCS#8)`, base64url out.
pub fn seal_recovery_secret(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    // the anchor epoch first, as the web's encoder has it: a value `u32be` cannot write is
    // bad_input before either key's text (F4 A4)
    let epoch =
        o.get("anchor_epoch").and_then(Value::as_u64).filter(|e| *e <= u64::from(u32::MAX)).ok_or_else(bad_input)?;
    let account = text(&o, "account")?;
    let sign_spki = enc::unb64(&text(&o, "sign_spki")?, "sign_spki").map_err(code_err)?;
    // the decoded signing key before the private half's text: a compressed key and malformed
    // PKCS#8 text together are bad_point, not bad_base64 (F4 A4)
    if !crate::keys::code::is_canonical_spki(&sign_spki) {
        return Err(code_err(crate::seal::Error::BadPoint));
    }
    let private_pkcs8 = enc::unb64(&text(&o, "private_pkcs8")?, "private_pkcs8").map_err(code_err)?;
    let s = recovery::RecoverySecret {
        account: &account,
        anchor_epoch: epoch as u32,
        sign_spki: &sign_spki,
        private_pkcs8: &private_pkcs8,
    };
    Ok(js(&enc::b64(&s.encode().map_err(code_err)?)))
}

/// A recovery secret back to its four parts; a wrong label, a truncation or a trailing byte is
/// `bad_input` (§4.9).
pub fn seal_recovery_secret_decode(secret_b64: &str) -> Result<String, String> {
    let bytes = enc::unb64(secret_b64, "secret").map_err(code_err)?;
    let s = recovery::RecoverySecret::decode(&bytes).map_err(code_err)?;
    Ok(js(&serde_json::json!({
        "account": s.account,
        "anchor_epoch": s.anchor_epoch,
        "sign_spki": enc::b64(&s.sign_spki),
        "private_pkcs8": enc::b64(&s.private_pkcs8),
    })))
}

/// The comparison code of a's 10 secret bytes: 16 Crockford characters, `XXXX-XXXX-XXXX-XXXX`.
pub fn seal_approve_code(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let a = enc::unb64_arr::<{ approve::CODE_BYTES }>(&text(&o, "a")?, "a").map_err(code_err)?;
    Ok(js(&approve::code_text(&a)))
}

/// A typed comparison code back to its 10 secret bytes; `bad_code` when it is not one.
pub fn seal_approve_code_decode(typed: &str) -> Result<String, String> {
    Ok(js(&enc::b64(&approve::code_bytes(typed).map_err(code_err)?)))
}

/// `fp = SHA-512("chorus-fingerprint/1" 0x00 lp(account id) lp(SPKI(G)))[0..60]` as 12 groups of
/// five digits (§4.7).
pub fn seal_fingerprint(input_json: &str) -> Result<String, String> {
    let o = in_obj(input_json)?;
    let spki = enc::unb64(&text(&o, "sign_spki")?, "sign_spki").map_err(code_err)?;
    Ok(js(&root::fingerprint(&text(&o, "account")?, &spki).map_err(code_err)?))
}

/// The ciphers of track E (feature `seal`): the same argument and result shapes as above.
#[cfg(feature = "seal")]
mod seal_crypto_api {
    use super::*;
    use crate::keys::crypto::{self, Label, WrapFor};
    use crate::keys::token;
    use crate::seal::cipher::{self, Audience};
    use crate::seal::envelope::Envelope;
    use sha2::{Digest, Sha256};

    /// A 32-byte key argument.
    fn key_arg(s: &str) -> Result<[u8; 32], String> {
        let raw = enc::unb64(s, "key").map_err(code_err)?;
        crypto::key32(&raw, "key").map_err(code_err)
    }

    /// A 12-byte nonce argument.
    fn nonce_arg(s: &str) -> Result<[u8; 12], String> {
        let raw = enc::unb64(s, "nonce").map_err(code_err)?;
        crypto::nonce12(&raw).map_err(code_err)
    }

    /// `HKDF-SHA256(ikm = input, salt = empty, info = label)`, 32 bytes (§4.9).
    pub fn seal_hkdf(input_b64: &str, label: &str) -> Result<String, String> {
        let input = enc::unb64(input_b64, "input").map_err(code_err)?;
        let label = Label::parse(label).map_err(code_err)?;
        Ok(js(&enc::b64(&crypto::hkdf(&input, label))))
    }

    /// `kid(S) = b64(HKDF(S, "chorus/v1/kid")[0..16])`, 22 characters (§4.9). `S` is a 32-byte
    /// secret like every symmetric key here: anything else is `bad_length`.
    pub fn seal_kid(secret_b64: &str) -> Result<String, String> {
        let raw = enc::unb64(secret_b64, "secret").map_err(code_err)?;
        let secret = crypto::key32(&raw, "secret").map_err(code_err)?;
        Ok(js(&crypto::kid_secret(&secret)))
    }

    /// A P-256 key pair from its 32-byte scalar: PKCS#8, SPKI, the point and both JWK forms.
    pub fn seal_keypair(scalar_b64: &str) -> Result<String, String> {
        let raw = enc::unb64(scalar_b64, "scalar").map_err(code_err)?;
        let sk = crypto::secret_from_scalar(&raw).map_err(code_err)?;
        let pk = sk.public_key();
        Ok(js(&serde_json::json!({
            "pkcs8": enc::b64(&crypto::pkcs8(&sk)),
            "spki": enc::b64(&crypto::spki(&pk)),
            "point": enc::b64(&crypto::point(&pk)),
            "jwk": crypto::jwk(&sk),
            "jwk_public": crypto::jwk_public(&pk),
        })))
    }

    /// Seal a JSON value under a key: `{"key","nonce","ad","value"}` gives the `k` envelope (§3.1).
    pub fn seal_seal(input_json: &str) -> Result<String, String> {
        // One argument object around the value.
        let o = bounded_json(input_json, envelope::MAX_DEPTH + 1)?;
        let key = key_arg(&text(&o, "key")?)?;
        let nonce = nonce_arg(&text(&o, "nonce")?)?;
        let ad = bytes(&o, "ad")?;
        let plain = envelope::canonical_value(value_at(&o, "value")?).map_err(code_err)?;
        Ok(js(&cipher::seal_k(&key, &nonce, &ad, plain.as_bytes()).map_err(code_err)?.to_value()))
    }

    /// Seal a JSON value for several audiences: `{"content_key","nonce","ad","value","audiences":
    /// [{"key","wrap_nonce"}, …]}` gives the `w` envelope (§3.5).
    pub fn seal_seal_multi(input_json: &str) -> Result<String, String> {
        // One argument object around the value.
        let o = bounded_json(input_json, envelope::MAX_DEPTH + 1)?;
        let content_key = key_arg(&text(&o, "content_key")?)?;
        let nonce = nonce_arg(&text(&o, "nonce")?)?;
        let ad = bytes(&o, "ad")?;
        let plain = envelope::canonical_value(value_at(&o, "value")?).map_err(code_err)?;
        let mut keys: Vec<[u8; 32]> = Vec::new();
        let mut nonces: Vec<[u8; 12]> = Vec::new();
        for item in list(&o, "audiences")? {
            keys.push(key_arg(&text(item, "key")?)?);
            nonces.push(nonce_arg(&text(item, "wrap_nonce")?)?);
        }
        let audiences: Vec<Audience<'_>> =
            keys.iter().zip(&nonces).map(|(key, wrap_nonce)| Audience { key, wrap_nonce }).collect();
        let env = cipher::seal_w(&content_key, &nonce, &audiences, &ad, plain.as_bytes()).map_err(code_err)?;
        Ok(js(&env.to_value()))
    }

    /// Open an envelope with any of the keys held: `{"envelope","keys":[b64, …],"ad"}` gives the
    /// value itself; `no_key` when none is held and `open_failed` when one is wrong.
    pub fn seal_open(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let env = Envelope::from_value(value_at(&o, "envelope")?).map_err(code_err)?;
        let mut held: Vec<[u8; 32]> = Vec::new();
        for item in list(&o, "keys")? {
            held.push(key_arg(item.as_str().ok_or_else(bad_input)?)?);
        }
        let ad = bytes(&o, "ad")?;
        let plain = cipher::open(&env, cipher::held_in(&held), &ad).map_err(code_err)?;
        let value = envelope::parse_bounded(&plain, envelope::MAX_DEPTH).map_err(code_err)?;
        Ok(js(&value))
    }

    /// A symmetric wrap of a secret: `{"key","nonce","secret","what","to","context"}` (§4.9).
    pub fn seal_wrap(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let key = key_arg(&text(&o, "key")?)?;
        let nonce = nonce_arg(&text(&o, "nonce")?)?;
        let secret = bytes(&o, "secret")?;
        let (what, to) = (text(&o, "what")?, text(&o, "to")?);
        let context = bytes_or_empty(&o, "context")?;
        let w = crypto::wrap(&key, &nonce, &secret, WrapFor { what: &what, to: &to, context: &context })
            .map_err(code_err)?;
        Ok(js(&enc::b64(&w)))
    }

    /// Open a symmetric wrap; `open_failed` when the `what`, `to` or `context` differs (§4.9).
    pub fn seal_unwrap(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let key = key_arg(&text(&o, "key")?)?;
        let wrapped = bytes(&o, "wrapped")?;
        let (what, to) = (text(&o, "what")?, text(&o, "to")?);
        let context = bytes_or_empty(&o, "context")?;
        let secret =
            crypto::unwrap(&key, &wrapped, WrapFor { what: &what, to: &to, context: &context }).map_err(code_err)?;
        Ok(js(&enc::b64(&secret)))
    }

    /// An ECIES wrap to a public key: `{"ephemeral","nonce","recipient_spki","secret","what","to",
    /// "context"}` (§4.9).
    pub fn seal_ecies_wrap(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let raw = enc::unb64(&text(&o, "ephemeral")?, "ephemeral").map_err(code_err)?;
        let e = crypto::secret_from_scalar(&raw).map_err(code_err)?;
        let q = crypto::public_from_spki(&bytes(&o, "recipient_spki")?).map_err(code_err)?;
        let nonce = nonce_arg(&text(&o, "nonce")?)?;
        let secret = bytes(&o, "secret")?;
        let (what, to) = (text(&o, "what")?, text(&o, "to")?);
        let context = bytes_or_empty(&o, "context")?;
        let w = crypto::ecies_wrap(&e, &q, &nonce, &secret, WrapFor { what: &what, to: &to, context: &context })
            .map_err(code_err)?;
        Ok(js(&enc::b64(&w)))
    }

    /// Open an ECIES wrap with the recipient's PKCS#8 private key; `bad_point` for a bad `E`.
    pub fn seal_ecies_unwrap(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let d = crypto::secret_from_pkcs8(&bytes(&o, "private_pkcs8")?).map_err(code_err)?;
        let wrapped = bytes(&o, "wrapped")?;
        let (what, to) = (text(&o, "what")?, text(&o, "to")?);
        let context = bytes_or_empty(&o, "context")?;
        let secret = crypto::ecies_unwrap(&d, &wrapped, WrapFor { what: &what, to: &to, context: &context })
            .map_err(code_err)?;
        Ok(js(&enc::b64(&secret)))
    }

    /// `HMAC-SHA256(key, statement)`, 32 bytes (§4.9). The key is `Kmac`'s 32 bytes: anything else
    /// is `bad_length`, the code a wrong-length key gets everywhere else.
    pub fn seal_mac(key_b64: &str, statement_b64: &str) -> Result<String, String> {
        let raw = enc::unb64(key_b64, "key").map_err(code_err)?;
        let key = crypto::key32(&raw, "key").map_err(code_err)?;
        let statement = enc::unb64(statement_b64, "statement").map_err(code_err)?;
        Ok(js(&enc::b64(&crypto::mac(&key, &statement))))
    }

    /// Whether a MAC tag matches, in constant time. A key that is not `Kmac`'s 32 bytes is
    /// `bad_length`; a tag of the wrong length is simply not the one that was made, so `false`.
    pub fn seal_mac_verify(key_b64: &str, statement_b64: &str, tag_b64: &str) -> Result<String, String> {
        let raw = enc::unb64(key_b64, "key").map_err(code_err)?;
        let key = crypto::key32(&raw, "key").map_err(code_err)?;
        let statement = enc::unb64(statement_b64, "statement").map_err(code_err)?;
        let tag = enc::unb64(tag_b64, "tag").map_err(code_err)?;
        Ok(js(&crypto::mac_verify(&key, &statement, &tag)))
    }

    /// ECDSA P-256/SHA-256 over a signature statement, deterministic: `r ‖ s`, 64 bytes (§4.9).
    pub fn seal_sign(private_pkcs8_b64: &str, statement_b64: &str) -> Result<String, String> {
        let raw = enc::unb64(private_pkcs8_b64, "private key").map_err(code_err)?;
        let g = crypto::secret_from_pkcs8(&raw).map_err(code_err)?;
        let statement = enc::unb64(statement_b64, "statement").map_err(code_err)?;
        Ok(js(&enc::b64(&crypto::sign(&g, &statement))))
    }

    /// Whether a signature verifies (either `s` or its negation): `false` when a well-formed
    /// signature is over another statement, and `bad_point`/`bad_signature` for a malformed key or
    /// a signature that is not 64 bytes or whose `r`/`s` are out of range.
    pub fn seal_verify(spki_b64: &str, statement_b64: &str, sig_b64: &str) -> Result<String, String> {
        let q = crypto::public_from_spki(&enc::unb64(spki_b64, "spki").map_err(code_err)?).map_err(code_err)?;
        let statement = enc::unb64(statement_b64, "statement").map_err(code_err)?;
        let raw = enc::unb64(sig_b64, "signature").map_err(code_err)?;
        // parse first: a malformed signature is an error, so only a well-formed one can answer false
        let sig = crypto::signature(&raw).map_err(code_err)?;
        Ok(js(&crypto::verifies(&q, &statement, &sig)))
    }

    /// Seal a whole file: `{"file_key","thumb","prefix","plain"}` gives `{"blob","size","hash"}`
    /// with `hash` the SHA-256 of the blob (§3.6).
    pub fn seal_file_seal(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let f = key_arg(&text(&o, "file_key")?)?;
        let thumb = flag(&o, "thumb")?;
        let prefix = enc::unb64_arr::<{ file::PREFIX_LEN }>(&text(&o, "prefix")?, "prefix").map_err(code_err)?;
        let plain = bytes(&o, "plain")?;
        let blob = cipher::file_seal(&f, thumb, &prefix, &plain).map_err(code_err)?;
        let hash = Sha256::digest(&blob);
        Ok(js(&serde_json::json!({
            "blob": enc::b64(&blob),
            "size": blob.len(),
            "hash": enc::b64(&hash),
        })))
    }

    /// Open a whole file: `{"file_key","thumb","blob"}` gives the plain file (§3.6).
    pub fn seal_file_open(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let f = key_arg(&text(&o, "file_key")?)?;
        let thumb = flag(&o, "thumb")?;
        let blob = bytes(&o, "blob")?;
        Ok(js(&enc::b64(&cipher::file_open(&f, thumb, &blob).map_err(code_err)?)))
    }

    // ---- stage 1's MACs, signatures and tags (docs/ENCRYPTION.md §4.1, §4.8, §4.9) ----

    /// `"self"` or `"chain"`: which key signs a root statement.
    fn signer_arg(o: &Value) -> Result<root::Signer, String> {
        match o.get("signer").and_then(Value::as_str) {
            Some("self") => Ok(root::Signer::SelfKey),
            Some("chain") => Ok(root::Signer::Previous),
            _ => Err(bad_input()),
        }
    }

    /// A `key.token`'s fields as these entry points take them (the record's own strings).
    struct TokenArgs {
        account: String,
        token_id: String,
        root: String,
        ring: String,
        revoked: bool,
    }

    impl TokenArgs {
        fn read(o: &Value) -> Result<TokenArgs, String> {
            Ok(TokenArgs {
                account: text(o, "account")?,
                token_id: text(o, "token_id")?,
                root: text(o, "root")?,
                ring: text(o, "ring")?,
                revoked: flag(o, "revoked")?,
            })
        }

        fn record(&self) -> token::TokenRecord<'_> {
            token::TokenRecord { token_id: &self.token_id, root: &self.root, ring: &self.ring, revoked: self.revoked }
        }
    }

    /// A `key.recovery`'s fields as these entry points take them.
    struct RecoveryArgs {
        account: String,
        rid: String,
        kind: recovery::Kind,
        public_spki: Vec<u8>,
        private: String,
        threshold: Option<u8>,
        holders: Vec<String>,
    }

    impl RecoveryArgs {
        fn read(o: &Value) -> Result<RecoveryArgs, String> {
            let threshold = match o.get("threshold") {
                None | Some(Value::Null) => None,
                Some(v) => Some(u8::try_from(v.as_u64().ok_or_else(bad_input)?).map_err(|_| bad_input())?),
            };
            let holders = match o.get("holders") {
                None | Some(Value::Null) => Vec::new(),
                Some(_) => texts(o, "holders")?,
            };
            let kind = recovery::Kind::parse(&text(o, "kind")?).map_err(|_| bad_input())?;
            // §4.8's kind rules first: refused before the public key's text is decoded, as the web
            // does it, so a bad rule and a bad SPKI together give the same code (F3 H2)
            recovery::check_kind(kind, threshold, &holders).map_err(code_err)?;
            Ok(RecoveryArgs {
                account: text(o, "account")?,
                rid: text(o, "rid")?,
                kind,
                public_spki: bytes(o, "public_spki")?,
                private: text(o, "private")?,
                threshold,
                holders,
            })
        }

        fn record(&self) -> recovery::RecoveryRecord<'_> {
            recovery::RecoveryRecord {
                rid: &self.rid,
                kind: self.kind,
                public_spki: &self.public_spki,
                private: &self.private,
                threshold: self.threshold,
                holders: &self.holders,
            }
        }
    }

    /// A comparison code's 10 secret bytes.
    fn code_arg(o: &Value) -> Result<[u8; approve::CODE_BYTES], String> {
        let a = enc::unb64_arr::<{ approve::CODE_BYTES }>(&text(o, "a")?, "a").map_err(code_err)?;
        Ok(a)
    }

    /// A 32-byte `Kmac`: `bad_length` for anything else, checked before any of it is used.
    fn kmac_arg(o: &Value) -> Result<[u8; crypto::KEY_LEN], String> {
        crypto::key32(&bytes(o, "kmac")?, "kmac").map_err(code_err)
    }

    /// The `mac` of the root below (§4.9): a 43-character MAC text, absent (or `null`/`""`) at
    /// epoch 1 and at a reset.
    fn below_arg(o: &Value) -> Result<Option<String>, String> {
        match o.get("below") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if text.is_empty() => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(bad_input()),
        }
    }

    /// A tag argument: 32 bytes, decoded here rather than inside the record's check, so every
    /// entry point refuses in one order — the statement and the tag (both public), then the secret.
    fn tag_bytes(o: &Value, key: &str) -> Result<[u8; crypto::KEY_LEN], String> {
        enc::unb64_arr::<{ crypto::KEY_LEN }>(&tag_arg(o, key)?, "tag").map_err(code_err)
    }

    /// The Link's 16-byte secret (§4.2): `bad_length` for another length.
    fn link_secret_arg(o: &Value) -> Result<[u8; device::LINK_SECRET_LEN], String> {
        crypto::array::<{ device::LINK_SECRET_LEN }>(&bytes(o, "link_secret")?, "link_secret").map_err(code_err)
    }

    /// A `key.root`'s `mac`: the root's object plus `kmac`, `roster`, `revoked` and `below` (§4.9).
    pub fn seal_root_mac(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let a = RootArgs::read(&o, RootArgs::epoch(&o)?)?;
        let (r, rev) = (roster(&o, "roster")?, texts(&o, "revoked")?);
        let below = below_arg(&o)?;
        let rec = a.record();
        // the statement's public inputs first, the secret second: one refusal order on both sides
        rec.mac_statement_for(&r, &rev, below.as_deref()).map_err(code_err)?;
        let kmac = kmac_arg(&o)?;
        rec.mac(&kmac, &r, &rev, below.as_deref()).map_err(code_err)
    }

    /// Whether a root's `mac` is the one this record makes: `false` for a changed field, another
    /// key, or a reordered roster (§4.9).
    pub fn seal_root_mac_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let a = RootArgs::read(&o, RootArgs::epoch(&o)?)?;
        let (r, rev) = (roster(&o, "roster")?, texts(&o, "revoked")?);
        let below = below_arg(&o)?;
        let rec = a.record();
        rec.mac_statement_for(&r, &rev, below.as_deref()).map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let kmac = kmac_arg(&o)?;
        Ok(js(&rec.mac_verifies(&kmac, &r, &rev, below.as_deref(), &tag).map_err(code_err)?))
    }

    /// A root's `self` or `chain`: `{"statement", "sig"}` (§4.9). `signer` picks the key's purpose
    /// and epoch, so `chain` states `epoch - 1` (and has none at epoch 1).
    pub fn seal_root_sig(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let epoch = RootArgs::epoch(&o)?;
        let signer = signer_arg(&o)?;
        // the signer's epoch rule before any key's text is decoded, as the web's `signerPurpose`:
        // a chain at epoch 1 is bad_input whatever the keys say (F4 A3)
        signer.epoch(epoch).map_err(code_err)?;
        let a = RootArgs::read(&o, epoch)?;
        let rec = a.record();
        let statement = rec.sig_statement_for(signer).map_err(code_err)?;
        let key = bytes(&o, "signing_pkcs8")?;
        let sig = rec.sign(signer, &key).map_err(code_err)?;
        Ok(js(&serde_json::json!({"statement": enc::b64(&statement), "sig": sig})))
    }

    /// Whether a root signature verifies under `signing_spki` (§4.9); a well-formed one over
    /// another statement is `false`, and a malformed signature or key is an error before the `self`
    /// key is compared.
    pub fn seal_root_sig_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let epoch = RootArgs::epoch(&o)?;
        let signer = signer_arg(&o)?;
        signer.epoch(epoch).map_err(code_err)?;
        let a = RootArgs::read(&o, epoch)?;
        // the key stays text here: `sig_verifies` decodes it after the statement and the signature
        let spki = text(&o, "signing_spki")?;
        let sig = tag_arg(&o, "sig")?;
        Ok(js(&a.record().sig_verifies(signer, &spki, &sig).map_err(code_err)?))
    }

    /// A `key.device`'s `mac`: `{"account","device_id","seal_spki","kmac"}` (§4.9, purpose
    /// `device`).
    pub fn seal_device_mac(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let s = device::SealKeyStatement { device_id: &device_id, seal_spki: &spki };
        s.mac_statement(&account).map_err(code_err)?;
        let kmac = kmac_arg(&o)?;
        s.mac(&kmac, &account).map_err(code_err)
    }

    /// Whether a `key.device`'s `mac` is the one this record makes.
    pub fn seal_device_mac_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let s = device::SealKeyStatement { device_id: &device_id, seal_spki: &spki };
        s.mac_statement(&account).map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let kmac = kmac_arg(&o)?;
        Ok(js(&s.mac_verifies(&kmac, &account, &tag).map_err(code_err)?))
    }

    /// The `link` tag of §4.9: `{"account","device_id","seal_spki","link_secret"}` gives 43
    /// characters, keyed by `HKDF(L, "chorus/v1/link")` where `L` is the Link's 16-byte secret.
    pub fn seal_linked(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let l = device::LinkTag { account: &account, device_id: &device_id, seal_spki: &spki };
        l.statement().map_err(code_err)?;
        let link = link_secret_arg(&o)?;
        l.tag(&link).map_err(code_err)
    }

    /// Whether a `link` tag is this device's under that Link secret.
    pub fn seal_linked_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let l = device::LinkTag { account: &account, device_id: &device_id, seal_spki: &spki };
        l.statement().map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let link = link_secret_arg(&o)?;
        Ok(js(&l.tag_verifies(&link, &tag).map_err(code_err)?))
    }

    /// `seal_sig` (§4.1): `{"device_id","seal_spki","device_pkcs8"}` gives `{"statement", "sig"}`,
    /// the text the device key signed and its `r ‖ s`.
    pub fn seal_seal_sig(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let device_id = text(&o, "device_id")?;
        let spki = bytes(&o, "seal_spki")?;
        let s = device::SealSig { device_id: &device_id, seal_spki: &spki };
        let text = s.text().map_err(code_err)?;
        let key = bytes(&o, "device_pkcs8")?;
        let sig = s.sign(&key).map_err(code_err)?;
        Ok(js(&serde_json::json!({"statement": text, "sig": sig})))
    }

    /// Whether `seal_sig` verifies under the device's own `device_spki` (§4.1).
    pub fn seal_seal_sig_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let device_id = text(&o, "device_id")?;
        let spki = bytes(&o, "seal_spki")?;
        // the device key stays text: `SealSig::verifies` decodes it after the text and the signature
        let dev = text(&o, "device_spki")?;
        let sig = tag_arg(&o, "sig")?;
        Ok(js(&device::SealSig { device_id: &device_id, seal_spki: &spki }.verifies(&dev, &sig).map_err(code_err)?))
    }

    /// A `key.token`'s `mac`: `{"account","token_id","root","ring","revoked","kmac"}` (§4.9).
    pub fn seal_token_mac(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let rec = TokenArgs::read(&o)?;
        let r = rec.record();
        r.mac_statement(&rec.account).map_err(code_err)?;
        let kmac = kmac_arg(&o)?;
        r.mac(&kmac, &rec.account).map_err(code_err)
    }

    /// Whether a `key.token`'s `mac` is the one this record makes.
    pub fn seal_token_mac_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let rec = TokenArgs::read(&o)?;
        let r = rec.record();
        r.mac_statement(&rec.account).map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let kmac = kmac_arg(&o)?;
        Ok(js(&r.mac_verifies(&kmac, &rec.account, &tag).map_err(code_err)?))
    }

    /// A `key.recovery`'s `mac` (§4.9).
    pub fn seal_recovery_mac(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let rec = RecoveryArgs::read(&o)?;
        let r = rec.record();
        r.mac_statement(&rec.account).map_err(code_err)?;
        let kmac = kmac_arg(&o)?;
        r.mac(&kmac, &rec.account).map_err(code_err)
    }

    /// Whether a `key.recovery`'s `mac` is the one this record makes.
    pub fn seal_recovery_mac_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let rec = RecoveryArgs::read(&o)?;
        let r = rec.record();
        r.mac_statement(&rec.account).map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let kmac = kmac_arg(&o)?;
        Ok(js(&r.mac_verifies(&kmac, &rec.account, &tag).map_err(code_err)?))
    }

    /// The `approve` tag (§4.9): `{"a","account","device_id","seal_spki"}`, 43 characters.
    pub fn seal_approve(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let t = approve::ApproveTag { account: &account, device_id: &device_id, seal_spki: &spki };
        // the statement's public inputs first, then the code those inputs are tagged under
        t.statement().map_err(code_err)?;
        t.tag_with_code(&code_arg(&o)?).map_err(code_err)
    }

    /// Whether an `approve` tag is this device's under that code (`false` for another code).
    pub fn seal_approve_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id) = (text(&o, "account")?, text(&o, "device_id")?);
        let spki = bytes(&o, "seal_spki")?;
        let t = approve::ApproveTag { account: &account, device_id: &device_id, seal_spki: &spki };
        t.statement().map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let code = code_arg(&o)?;
        Ok(js(&t.verifies_with_code(&code, &tag).map_err(code_err)?))
    }

    /// The `request` tag of §4.9, one per holder: the `approve` object plus `holder`.
    pub fn seal_request(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id, holder) = (text(&o, "account")?, text(&o, "device_id")?, text(&o, "holder")?);
        let spki = bytes(&o, "seal_spki")?;
        let t = approve::RequestTag { account: &account, device_id: &device_id, seal_spki: &spki, holder: &holder };
        t.statement().map_err(code_err)?;
        t.tag_with_code(&code_arg(&o)?).map_err(code_err)
    }

    /// Whether a `request` tag is this holder's under that code.
    pub fn seal_request_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id, holder) = (text(&o, "account")?, text(&o, "device_id")?, text(&o, "holder")?);
        let spki = bytes(&o, "seal_spki")?;
        let t = approve::RequestTag { account: &account, device_id: &device_id, seal_spki: &spki, holder: &holder };
        t.statement().map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let code = code_arg(&o)?;
        Ok(js(&t.verifies_with_code(&code, &tag).map_err(code_err)?))
    }

    /// The `proof` tag of §4.9: `{"a","account","device_id","root_kid","sign_spki"}`.
    pub fn seal_proof(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id, root_kid) = (text(&o, "account")?, text(&o, "device_id")?, text(&o, "root_kid")?);
        let spki = bytes(&o, "sign_spki")?;
        let t = approve::ProofTag { account: &account, device_id: &device_id, root_kid: &root_kid, sign_spki: &spki };
        t.statement().map_err(code_err)?;
        t.tag_with_code(&code_arg(&o)?).map_err(code_err)
    }

    /// Whether a `proof` tag is this approval's under that code (`false` for another root).
    pub fn seal_proof_check(input_json: &str) -> Result<String, String> {
        let o = in_obj(input_json)?;
        let (account, device_id, root_kid) = (text(&o, "account")?, text(&o, "device_id")?, text(&o, "root_kid")?);
        let spki = bytes(&o, "sign_spki")?;
        let t = approve::ProofTag { account: &account, device_id: &device_id, root_kid: &root_kid, sign_spki: &spki };
        t.statement().map_err(code_err)?;
        let tag = tag_bytes(&o, "tag")?;
        let code = code_arg(&o)?;
        Ok(js(&t.verifies_with_code(&code, &tag).map_err(code_err)?))
    }
}

#[cfg(feature = "seal")]
pub use seal_crypto_api::*;

// ---- R2r device resolver bindings (IDENTITY_STEP2 row R2r) ----

#[derive(Deserialize)]
struct IdentityCfgIn {
    #[serde(default)]
    config: Option<crate::identity::Config>,
    #[serde(default)]
    projection: Option<Value>,
    #[serde(default)]
    account: Option<String>,
}

#[derive(Deserialize, Default)]
struct IdentityQueryIn {
    #[serde(default, rename = "deviceSpeakers")]
    device_speakers: bool,
    #[serde(default, rename = "authorshipFront")]
    authorship_front: Option<String>,
    #[serde(default, rename = "deviceList")]
    device_list: bool,
    #[serde(default, rename = "deviceView")]
    device_view: bool,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    member: Option<String>,
    #[serde(default)]
    speakers: Option<Vec<String>>,
    /// `None` = key absent (not asked); `Some(None)` = explicit `null` (unrestricted); `Some(Some(ids))`
    /// = an explicit list (`[]` = restricted to nobody). Plain `Option<Option<T>>` loses absent vs null.
    #[serde(default, deserialize_with = "identity_query_listed")]
    listed: Option<Option<Vec<String>>>,
}

fn identity_query_listed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Vec<String>>>, D::Error> {
    Option::<Vec<String>>::deserialize(d).map(Some)
}

#[derive(Deserialize, Default)]
struct IdentityMomentIn {
    #[serde(default)]
    at: i64,
    #[serde(default)]
    presence: crate::front_system::System,
    #[serde(default)]
    reader: Option<String>,
    #[serde(default)]
    chats: crate::identity::access::Chats,
    #[serde(default)]
    query: Option<IdentityQueryIn>,
}

fn identity_config(input: &str) -> Result<crate::identity::Config, String> {
    let c: IdentityCfgIn = parse("identity cfg", input)?;
    match (c.config, c.projection) {
        (Some(cfg), None) => Ok(cfg),
        (None, Some(projection)) => {
            let account = c
                .account
                .filter(|a| !a.is_empty())
                .ok_or("bad identity cfg JSON: projection requires a non-empty account")?;
            Ok(crate::identity::device_config(&projection, &account))
        }
        _ => Err("bad identity cfg JSON: give exactly one of config or projection".into()),
    }
}

fn preview_change(cfg: &str, moment: &str, change: crate::identity::preview::Change) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Vocabulary {
        #[serde(default)]
        names: crate::identity::explain::Words,
        #[serde(default)]
        terminology: crate::identity::explain::Words,
    }
    let words: Vocabulary = parse("preview vocabulary", moment)?;
    let cfg = identity_config(cfg)?;
    let m: IdentityMomentIn = parse("identity moment", moment)?;
    let presence = crate::front_projection::Current { resolved: m.presence.resolve(), system: m.presence };
    let moment = crate::identity::Moment { at: m.at, presence: &presence, reader: m.reader.as_deref() };
    Ok(js(&crate::identity::preview::impact(&cfg, &moment, &m.chats, change, &words.names, &words.terminology)))
}

pub fn identity_preview_type(cfg: &str, moment: &str, change: &str) -> Result<String, String> {
    preview_change(cfg, moment, crate::identity::preview::Change::Type(parse("type", change)?))
}

pub fn identity_preview_relation(cfg: &str, moment: &str, change: &str) -> Result<String, String> {
    preview_change(cfg, moment, crate::identity::preview::Change::Relation(parse("relation", change)?))
}

#[derive(serde::Serialize)]
struct IdentityResolutionOut<'a> {
    #[serde(rename = "deviceSpeakers", skip_serializing_if = "Option::is_none")]
    device_speakers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorship: Option<crate::speaker::SpeakerContext>,
    #[serde(rename = "deviceExcluded", skip_serializing_if = "Vec::is_empty")]
    device_excluded: Vec<String>,
    #[serde(rename = "deviceList", skip_serializing_if = "Option::is_none")]
    device_list: Option<crate::map::Map<&'a str, bool>>,
    counted: &'a crate::identity::expand::Counted,
    #[serde(rename = "chatAccess")]
    chat_access: Option<crate::identity::access::ChatAccess>,
    #[serde(rename = "maySpeak")]
    speak: Option<bool>,
    side: Option<crate::map::Set<String>>,
    #[serde(rename = "profilePosts")]
    profile_posts: Option<Vec<String>>,
    audience: Option<crate::identity::access::Readers>,
    listed: &'a [crate::identity::expand::Edge],
    shown: &'a [crate::identity::expand::Entry],
    #[serde(rename = "hiddenLists")]
    hidden_lists: &'a crate::map::Set<String>,
    #[serde(rename = "hiddenFronts")]
    hidden_fronts: &'a crate::map::Map<String, crate::map::Set<String>>,
    #[serde(rename = "dualGroups")]
    dual_groups: &'a [crate::identity::expand::DualGroup],
    #[serde(rename = "closedCycles")]
    closed_cycles: Vec<Vec<String>>,
    #[serde(rename = "nextExpiryMs")]
    next_expiry_ms: Option<i64>,
}

/// See [crate::schedule] for the two-pass platform sampling contract.
pub fn maybe_renew_time_rules(input: &str) -> Result<String, String> {
    crate::schedule::maybe_renew_time_rules(&parse("schedule", input)?).map(|v| js(&v))
}

/// R2r: device resolver bridge (`identityResolve(cfg, moment)` in wasm and UniFFI).
///
/// `cfg_json` carries `{config}` (a full `identity::Config`, as fixtures use) or
/// `{projection, account}` (a device `model::Projection` and non-empty account id, read through
/// `identity::device_config`). Exactly one form is required.
///
/// `moment_json` carries `at` (ms, default 0), `presence` (the folded `front_system::System`;
/// default empty, not a `front_projection::Current`), `reader` (devices only, optional), `chats`
/// (`identity::access::Chats`, default empty) and an optional `query` object with `channel`,
/// `member`, `speakers` and `listed`. A missing `query` or key leaves those results null; an
/// explicit `listed: null` is `"any"`, `[]` is `{"only":[]}`, and only a present key is answered.
///
/// Optional query results include `deviceSpeakers`, `authorship`, `deviceExcluded` and `deviceList`.
/// The base fields are `{counted, chatAccess, maySpeak, side, profilePosts, audience, listed,
/// shown, hiddenLists, hiddenFronts, dualGroups, closedCycles, nextExpiryMs}`. `listed` is the
/// ordered direct `Counted.edges[listed]` array (empty if absent); `dualGroups` is from the same
/// `display_rules` pass as `hiddenLists`/`hiddenFronts`; `nextExpiryMs` is
/// `identity::timed_bounds(&cfg, at).1`, null when it is `i64::MAX` (no finite boundary strictly
/// after `at`). Malformed or missing required input is an `Err`, never a grant.
pub fn identity_resolve(cfg_json: &str, moment_json: &str) -> Result<String, String> {
    let cfg = identity_config(cfg_json)?;
    let m: IdentityMomentIn = parse("identity moment", moment_json)?;
    let resolved = m.presence.resolve();
    let presence = crate::front_projection::Current { system: m.presence, resolved };
    let moment = crate::identity::Moment { at: m.at, presence: &presence, reader: m.reader.as_deref() };
    let resolution = crate::identity::resolve(&cfg, &moment);
    let (counted, closed_cycles) = match resolution.counted {
        crate::identity::Settle::Settled { value, closed, .. } => (value, closed),
        crate::identity::Settle::Unsettled { value, .. } => {
            let closed = crate::identity::expand::closed_cycles(&value.edges, &value.present_edges);
            (value, closed)
        }
    };
    let (channel, member, speakers, listed) = match &m.query {
        Some(q) => {
            (q.channel.as_deref(), q.member.as_deref(), q.speakers.as_deref(), q.listed.as_ref().map(|l| l.as_deref()))
        }
        None => (None, None, None, None),
    };
    let answers = crate::identity::access::resolve_queries(
        &cfg,
        &counted,
        &m.chats,
        m.reader.as_deref(),
        crate::identity::access::Query {
            device_speakers: m.query.as_ref().is_some_and(|q| q.device_speakers),
            channel,
            member,
            speakers,
            listed,
            device_view: m.query.as_ref().is_some_and(|q| q.device_view),
        },
    );
    let (_, gt) = crate::identity::timed_bounds(&cfg, m.at);
    let out = IdentityResolutionOut {
        device_excluded: if answers.device_speakers.is_some() { answers.device_excluded } else { Vec::new() },
        device_speakers: answers.device_speakers,
        authorship: m
            .query
            .as_ref()
            .and_then(|q| q.authorship_front.as_deref())
            .map(|front| crate::speaker::counted_authorship(&counted, front)),
        device_list: m.query.as_ref().filter(|q| q.device_list).map(|_| {
            use crate::identity::access::{Query, resolve_queries};
            m.chats
                .keys()
                .map(|id| {
                    let q = Query { channel: Some(id), device_view: true, ..Default::default() };
                    let answer = resolve_queries(&cfg, &counted, &m.chats, m.reader.as_deref(), q);
                    (id.as_str(), answer.chat.is_some_and(|a| a.visible))
                })
                .collect()
        }),
        counted: &counted,
        chat_access: answers.chat,
        speak: answers.speak,
        side: answers.side,
        profile_posts: answers.profile_posts,
        audience: answers.audience,
        listed: counted.edges.get(&crate::identity::Effect::Listed).map(Vec::as_slice).unwrap_or(&[]),
        shown: &counted.shown,
        hidden_lists: &counted.hidden_lists,
        hidden_fronts: &counted.hidden_fronts,
        dual_groups: &counted.dual_groups,
        closed_cycles,
        next_expiry_ms: (gt != i64::MAX).then_some(gt),
    };
    Ok(js(&out))
}

/// R2r: all four D-540 starter templates for `account_id` keyed by lowercase template name
/// (`contains`, `dual`, `equivalent`, `overseer`; no `duality` key). Each value is the existing
/// `dualTemplate` shape `{id, patches: [v1, v2]}`; `dual` deep-equals `dualTemplate`.
pub fn relation_templates(account_id: &str) -> String {
    let mut out = serde_json::Map::new();
    for (name, id, patches) in crate::identity::template_patches_all(account_id) {
        out.insert(name.to_string(), serde_json::json!({"id": id, "patches": patches}));
    }
    js(&Value::Object(out))
}

/// R2r: capability names `ops_json` (with earlier account prefix `prefix_json` for sparse
/// override context) needs, filtered to the exact names in `enabled_caps_json`, through the one
/// `sync::needs_for` choke point (D-536). Each argument is a JSON array: prefix/ops of `op::Op`,
/// enabled caps of exact strings (the explicit server `welcome` acknowledgement; `[]` on an older
/// server with no acknowledgement enables nothing, never release defaults). Returns a sorted JSON
/// array of capability names; malformed JSON is an `Err`.
pub fn needs_for_ops(prefix_json: &str, ops_json: &str, enabled_caps_json: &str) -> Result<String, String> {
    let prefix = parse_ops(prefix_json)?;
    let ops = parse_ops(ops_json)?;
    let enabled: Vec<String> = parse("enabled caps", enabled_caps_json)?;
    let enabled: Vec<&str> = enabled.iter().map(String::as_str).collect();
    Ok(js(&needs_for_ops_with_prefix(prefix.iter(), &ops, &enabled)))
}

fn needs_for_ops_with_prefix<'a>(prefix: impl Iterator<Item = &'a Op>, ops: &'a [Op], enabled: &[&str]) -> Vec<String> {
    crate::sync::needs_for(prefix.chain(ops.iter()), enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replica::Replica;
    use crate::sync::{AckError, ClientStore, Digest, Read, Stamp};

    #[test]
    fn relationship_warnings_review_matrix() {
        use serde_json::json;
        let account = "0190a000-0000-7000-8000-00000000acc1";
        let scope = format!("account:{account}");
        let id = |n| crate::id::new_id(1000, [n; 10]);
        let op = |n, kind, payload: Value| json!({"id":id(n), "scope":scope, "kind":kind, "entity_id":id(9), "payload":payload});
        let effect = op(1, "reltype.set", json!({"see":"forward"}));
        let mut input = json!({"now":2000, "snapshot":"a", "enabled":["ident4"], "device":"here",
            "me":{"account":{"id":account},"needs":[],"devices":[{"id":"here","name":"Here"},
            {"id":"old","name":"Phone"},{"id":"other","name":"Phone","caps":[]},
            {"id":"locked","name":"Locked","seal_blocked":true}]}, "ops":[effect]});
        let mut replica = JsonReplica::new("here", 1);
        let warn = |r: &JsonReplica, v: &Value| r.relationship_warnings(&v.to_string());
        let line = r#"["Phone will be read-only until it updates Chorus."]"#;
        assert_eq!(warn(&replica, &input).unwrap(), line);
        input["ops"][0]["scope"] = json!("account:elsewhere");
        assert_eq!(warn(&replica, &input).unwrap_err(), "wrong account");
        let successor = op(
            2,
            "relationship.set",
            json!({"from_member_id":id(5), "to_kind":"member",
            "to_id":id(6), "type_id":id(7), "visibility":{"mode":"private"}}),
        );
        let patch = op(3, "relationship.set", json!({"since_at":1000,"supersedes":id(8)}));
        input["ops"] = json!([successor, patch]);
        assert_eq!(warn(&replica, &input).unwrap(), line);
        let mut history = effect;
        history["hlc"] = json!("000000000001-0000-00000002");
        history["device_at"] = json!(1);
        history["device_id"] = json!("other");
        history["v"] = json!(2);
        replica.absorb(&json!([history]).to_string(), "[]").unwrap();
        input["snapshot"] = json!("b");
        assert_eq!(warn(&replica, &input).unwrap(), "[]");
        history["payload"] = json!({"purged":true});
        let mut restored = JsonReplica::new("here", 1);
        restored.absorb(&json!([history]).to_string(), "[]").unwrap();
        assert_eq!(warn(&restored, &input).unwrap(), line);
        input["me"]["needs"] = json!(["ident4"]);
        assert_eq!(warn(&restored, &input).unwrap(), "[]");
    }

    #[test]
    #[ignore = "manual timing of open vs repeated edits on a 50k-op account"]
    fn relationship_warnings_large_account() {
        use serde_json::json;
        let mut replica = JsonReplica::new("here", 1);
        let account = "0190a000-0000-7000-8000-00000000acc1";
        let scope = format!("account:{account}");
        let mut row = json!({"id":"a","kind":"post.create","scope":scope,"v":1,"device_at":1,
            "hlc":"000000000001-0000-00000002","payload":{}});
        let history: Vec<Op> = (0..50_000)
            .map(|n| {
                row["id"] = json!(crate::id::new_id(n, [0; 10]));
                serde_json::from_value(row.clone()).unwrap()
            })
            .collect();
        replica.0.absorb(history, vec![]);
        let input = json!({"now":100000,"device":"here","snapshot":"sheet","enabled":["ident4"],
            "me":{"account":{"id":account},"needs":[],"devices":[{"id":"old","name":"Phone"}]},
            "ops":[{"id":crate::id::new_id(100000,[1;10]), "scope":scope, "kind":"reltype.set",
            "entity_id":crate::id::new_id(100000,[2;10]),"payload":{"see":"forward"}}]})
        .to_string();
        let start = std::time::Instant::now();
        let first = replica.relationship_warnings(&input).unwrap();
        assert!(first.contains("Phone"));
        let open = start.elapsed();
        let edits = std::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(replica.relationship_warnings(&input).unwrap(), first);
        }
        eprintln!("50k open {open:?}, 100 warm edits {:?}", edits.elapsed());
    }

    const OPS_SCOPE: &str = "space:0193a123-4567-7000-8000-000000000003";
    const UNSIGNED_WIRE_OP: &str = r#"{
        "id":"plain-op","kind":"future.client_record","scope":"space:0193a123-4567-7000-8000-000000000003",
        "v":9,"\u0076":1,"hlc":"0000000003e8-0000-00000001","device_at":1000,"seq":11,
        "payload":{"v":1,"v":2,"wide":9007199254740993,"widened":18446744073709551616,
                   "tiny":1e-340,"zero":-0.0,"server_auth":null,"private":{"$serde_json::private::RawValue":"[7]"}}
    }"#;

    fn authored_ops_fixture() -> (Value, String) {
        let fixtures: Vec<Value> =
            serde_json::from_str(include_str!("../../../fixtures/server_auth/bytes/v1.json")).unwrap();
        let fixture = fixtures.into_iter().next().unwrap();
        let body = fixture["op_json"].as_str().unwrap().strip_suffix('}').unwrap();
        let record = format!(r#"{body},"server_\u0061uth":{}}}"#, fixture["server_auth"]);
        (fixture, record)
    }

    #[test]
    fn legacy_journal_imports_only_this_devices_unstamped_writes() {
        // node 10's own unsent write; another device's (node 11); a server copy with a seq (another
        // account's message); a demoted copy (stamps, no seq); a receipt claim; a record row; junk
        let own = r#"{"id":"own","kind":"message.send","scope":"space:s","hlc":"0000000003e8-0000-0000000a","device_at":1000,"payload":{"text":"hi"}}"#;
        let other = own.replace(r#""id":"own""#, r#""id":"other""#).replace("0000000a", "0000000b");
        let server = own.replace(r#""id":"own""#, r#""id":"srv""#).replace(
            r#""payload""#,
            r#""seq":4,"account_id":"acct-b","device_id":"dev-b","occurred_at":1,"received_at":1,"payload""#,
        );
        let demoted = own
            .replace(r#""id":"own""#, r#""id":"demoted""#)
            .replace(r#""payload""#, r#""account_id":"acct-b","received_at":1,"payload""#);
        let claims = own
            .replace(r#""id":"own""#, r#""id":"claims""#)
            .replace(r#""payload""#, r#""server_auth":{"v":1},"payload""#);
        let wrapped = r#"{"id":"own","record_format":1,"json":"{}"}"#;
        let input = format!(r#"[{own},{other},{server},{demoted},{claims},{wrapped},7,{{"id":""}}]"#);
        assert_eq!(legacy_journal_own(10, &input).unwrap(), "[0]");
        assert_eq!(legacy_journal_own(11, &input).unwrap(), "[1]");
        assert!(legacy_journal_own(10, "{not json").is_err());
    }

    fn ops_frame(rows: &str) -> String {
        format!(r#"{{"\u0074":"o\u0070s","\u006fps":[{rows}],"scope":"{OPS_SCOPE}","\u0074o":16}}"#)
    }

    fn assert_ops_rejected_without_mutation(input: &str) -> String {
        let mut replica = JsonReplica::new("dev", 1);
        let saved = UNSIGNED_WIRE_OP.replace("plain-op", "already-saved");
        let initial =
            Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![decode_unsigned_wire_op(&saved).unwrap()], to: 11 };
        replica.0.on_frame(initial, 1000);
        replica.take_changes();

        let cursors = replica.0.store.cursors.clone();
        let clock = replica.0.clock.last;
        let now = replica.0.engine.now;
        let rows = js(&replica.0.store.ops);
        let error = replica.on_frame(input, 10_000).unwrap_err();
        assert_eq!(replica.0.store.cursors, cursors);
        assert_eq!(replica.0.clock.last, clock);
        assert_eq!(replica.0.engine.now, now);
        assert_eq!(js(&replica.0.store.ops), rows);
        let changes = replica.0.take_changes();
        assert!(changes.meta.is_none() && changes.ops.is_empty() && changes.removed.is_empty());
        error
    }

    #[test]
    fn raw_ops_mixed_page_preserves_wire_values_and_strict_canonical_bytes() {
        let (fixture, signed_row) = authored_ops_fixture();
        let input = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
        let page = decode_raw_ops_page(&input).unwrap().unwrap();
        assert_eq!(page.scope, OPS_SCOPE);
        assert_eq!(page.to, 16);
        let [Record::Unsigned(unsigned), Record::WithEvidence(signed)] = page.records.as_slice() else {
            panic!("expected one unsigned and one receipt-bearing record");
        };
        let legacy: Frame = parse("frame", &ops_frame(UNSIGNED_WIRE_OP)).unwrap();
        let Frame::Ops { ops, .. } = legacy else { panic!("expected Ops") };
        assert_eq!(js(unsigned), js(&ops[0]));

        assert_authored_record(signed, &fixture);
        assert_eq!(
            assert_ops_rejected_without_mutation(&input),
            "server-authenticated Ops require a record-aware replica"
        );
    }

    fn assert_authored_record(signed: &server_auth::RecordWithEvidence, fixture: &Value) {
        let evidence = signed.evidence();
        let bytes = server_auth::canonical_bytes(
            signed.op(),
            fixture["instance_id"].as_str().unwrap(),
            evidence.suite,
            evidence.purpose,
            evidence.key_id(),
        )
        .unwrap();
        let hex = fixture["canonical_hex"].as_str().unwrap();
        let expected: Vec<_> =
            (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        assert_eq!(bytes, expected);
        assert_eq!(serde_json::to_value(evidence).unwrap(), fixture["server_auth"]);
    }

    #[test]
    fn raw_ops_retention_keeps_canonical_bytes_after_demotion() {
        let (fixture, signed_row) = authored_ops_fixture();
        let filtered = UNSIGNED_WIRE_OP
            .replace("plain-op", "filtered-op")
            .replace("future.client_record", "message.send")
            .replace("0000000003e8-0000-00000001", "000000011170-0005-00000001");
        let input = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row},{filtered}"));
        let mut replica = Replica::new("dev", 1);
        replica.set_window(Some(2000));
        let RawOpsPage { scope, records, to } = decode_raw_ops_page(&input).unwrap().unwrap();
        let unsigned = records[0].op().clone();
        let signed = records[1].op().clone();
        let mut expected_clock = HlcClock::new(1);
        for row in &records {
            expected_clock.observe(row.hlc, 10_000);
        }
        assert!(replica.on_records(&scope, records, to, 10_000).is_empty());
        let changes = replica.take_record_changes();
        assert_eq!(changes.hlc_last, expected_clock.last);
        assert_eq!(changes.meta.unwrap().cursor(&scope), to);
        assert_eq!(changes.ops.len(), 2, "the old message is observed but not held");
        let Record::WithEvidence(received) = &changes.ops[0] else { panic!("expected receipt") };
        assert_authored_record(received, &fixture);
        assert_eq!(replica.store.shown(&signed.id), Some(&signed));
        assert_eq!(replica.store.digest(&scope), Digest::of([unsigned.id.as_str(), signed.id.as_str()]));

        let out = replica.on_frame(
            Frame::Welcome {
                server_time: 10_001,
                epoch: "restored".into(),
                account_id: "device-account".into(),
                offset_ms: 0,
                scopes: vec![scope.clone()],
                max_seq: Default::default(),
                reconcile: true,
                core_min: String::new(),
                read_only: None,
                enabled_caps: Vec::new(),
            },
            10_001,
        );
        let [Frame::Push { ops, restore: true, .. }, Frame::Pull { after: 0, .. }] = out.as_slice() else {
            panic!("expected the legacy restore batch and pull");
        };
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].id, unsigned.id);
        let pending: Vec<_> = replica.store.pending_records(true).collect();
        assert_eq!(
            pending.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            [unsigned.id.as_str(), signed.id.as_str()]
        );
        assert!(pending.iter().all(|r| r.seq.is_none()));
        for read in [Read::Content, Read::Issue, Read::Status] {
            assert!(replica.store.readable(&signed.id, read).is_none());
        }

        // A legacy stamp, even if it names a retained record, cannot settle its restore copy.
        let stamp = Stamp {
            seq: 5,
            occurred_at: 10,
            received_at: 11,
            account_id: "device-account".into(),
            device_id: "dev".into(),
        };
        replica.store.ack(&signed.id, &stamp);
        replica.store.reject(
            &signed.id,
            AckError { code: "forbidden".into(), message: String::new(), retry: false, retry_after_ms: None },
        );
        assert!(!replica.store.rejected.contains_key(&signed.id));
        replica.store.ack(&unsigned.id, &stamp);
        let mut unsigned_stamped = unsigned;
        stamp.apply(&mut unsigned_stamped);
        let saved = replica.take_record_changes();
        let [saved_signed, Record::Unsigned(saved_unsigned)] = saved.ops.as_slice() else {
            panic!("expected the two dirty records");
        };
        assert_eq!(saved_unsigned, &unsigned_stamped);
        assert_eq!(saved.meta.unwrap().restoring.iter().collect::<Vec<_>>(), [signed.id.as_str()]);
        let json = js(saved_signed);
        let Record::WithEvidence(reopened) = server_auth::parse_record(&json, decode_unsigned_wire_op).unwrap() else {
            panic!("expected retained receipt");
        };
        let mut demoted = signed;
        demoted.seq = None;
        assert_eq!(reopened.op(), &demoted);
        assert_authored_record(&reopened, &fixture);
        assert!(replica.take_record_changes().ops.is_empty());
    }

    #[test]
    fn raw_ops_retention_dirties_receipt_refresh_and_replaces_the_whole_row() {
        let (fixture, signed_row) = authored_ops_fixture();
        let page = ops_frame(&signed_row);
        let mut replica = Replica::new("dev", 1);
        let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
        let op = records[0].op().clone();
        replica.on_records(&scope, records, to, 1000);
        replica.take_record_changes();

        let signature = fixture["server_auth"]["signature"].as_str().unwrap();
        let replacement = format!("B{}", &signature[1..]);
        let refresh = page.replace(signature, &replacement);
        let RawOpsPage { records, .. } = decode_raw_ops_page(&refresh).unwrap().unwrap();
        replica.on_records(&scope, records, to, 1001);
        let changes = replica.take_record_changes();
        assert!(changes.meta.is_none(), "the cursor stayed put");
        let [Record::WithEvidence(updated)] = changes.ops.as_slice() else { panic!("expected a dirty record") };
        assert_eq!(updated.op(), &op);
        assert_eq!(updated.evidence().signature(), replacement);

        replica.absorb(vec![op.clone()], Vec::new());
        assert!(matches!(replica.store.ops[&op.id], Record::WithEvidence(_)));
        let mut canonical = op;
        canonical.payload = serde_json::json!({"purged": true});
        replica.on_frame(Frame::Ops { scope, ops: vec![canonical.clone()], to }, 1002);
        assert_eq!(replica.take_changes().ops, vec![canonical]);
    }

    /// D-488 phase 2C: after a reconcile, the record-aware replica sends the retained receipt with
    /// its body. The push freezes both records into the batch it keeps in flight, and its wire
    /// text carries each record as Rust wrote it, so the strict reader gets back the authored
    /// canonical bytes and receipt. The unsigned row is written byte for byte as the legacy push
    /// writes it, and a receipt refresh that lands while the batch is out does not change it.
    #[test]
    fn raw_ops_record_egress_sends_retained_receipts_frozen_and_lossless() {
        use crate::sync::Outgoing;
        let (fixture, signed_row) = authored_ops_fixture();
        let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
        let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
        let mut replica = Replica::new("dev", 1);
        let mut twin = Replica::new("dev", 1);
        assert!(replica.on_records(&scope, records.clone(), to, 10_000).is_empty());
        assert!(twin.on_records(&scope, records, to, 10_000).is_empty());

        let out = replica.on_frame_records(reconcile_welcome(&scope), 10_001);
        let [Outgoing::Push(push), Outgoing::Frame(Frame::Pull { after: 0, .. })] = out.as_slice() else {
            panic!("expected the record restore batch and the pull: {out:?}");
        };
        assert!(push.restore);
        let [Record::Unsigned(unsigned), Record::WithEvidence(signed)] = &*push.records else {
            panic!("expected both restore copies, the receipt kept");
        };
        assert_eq!((unsigned.seq, signed.op().seq), (None, None));
        assert_eq!(replica.engine.in_flight_records(&push.batch), Some(&*push.records));
        let rows: Vec<String> = push.records.iter().map(js).collect();
        let wire = out[0].to_wire();
        assert_eq!(
            wire,
            format!(r#"{{"t":"push","batch":"{}","ops":[{}],"restore":true}}"#, push.batch, rows.join(","))
        );
        let Record::WithEvidence(sent) = server_auth::parse_record(&rows[1], decode_unsigned_wire_op).unwrap() else {
            panic!("expected the receipt on the wire");
        };
        assert_eq!(sent.op(), signed.op());
        assert_authored_record(&sent, &fixture);

        // the legacy replica sends only the unsigned copy, in the same bytes
        let legacy = twin.on_frame(reconcile_welcome(&scope), 10_001);
        assert_eq!(
            js(&legacy[0]),
            format!(r#"{{"t":"push","batch":"{}","ops":[{}],"restore":true}}"#, push.batch, rows[0])
        );
        assert_eq!(js(&legacy[1]), out[1].to_wire());

        // a refreshed receipt delivered while the batch is out replaces the stored row only
        let signature = fixture["server_auth"]["signature"].as_str().unwrap();
        let refresh = page.replace(signature, &format!("B{}", &signature[1..]));
        let RawOpsPage { records, .. } = decode_raw_ops_page(&refresh).unwrap().unwrap();
        replica.on_records(&scope, records, to, 10_002);
        let Some(Record::WithEvidence(stored)) = replica.store.ops.get(&signed.op().id) else {
            panic!("expected the delivered record")
        };
        assert_ne!(stored.evidence(), signed.evidence());
        let [_, Record::WithEvidence(in_flight)] = replica.engine.in_flight_records(&push.batch).unwrap() else {
            panic!("expected the frozen batch");
        };
        assert_eq!(in_flight, signed);
    }

    /// D-488 phase 2C item 3 over the real record: the restore batch's stamp-only ack (with
    /// somebody else's stamps) gives the receipt-bearing copy only its new `seq`; it stops being
    /// sent, stays hidden as another account's copy, and its strict reread after a restart keeps
    /// the authored canonical bytes, the receipt and the awaiting marker. The canonical page
    /// settles it after the restart.
    #[test]
    fn raw_ops_record_ack_awaits_the_canonical_record_across_a_restart() {
        use crate::sync::{AckResult, Outgoing};
        let (fixture, signed_row) = authored_ops_fixture();
        let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
        let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
        let signed = records[1].op().clone();
        let mut replica = Replica::new("dev", 1);
        replica.on_records(&scope, records, to, 10_000);
        let out = replica.on_frame_records(reconcile_welcome(&scope), 10_001);
        let Outgoing::Push(push) = &out[0] else { panic!("expected the record restore batch: {out:?}") };
        let results = push
            .records
            .iter()
            .enumerate()
            .map(|(i, r)| AckResult {
                id: r.id.clone(),
                seq: Some(100 + i as i64),
                occurred_at: Some(1),
                received_at: Some(2),
                account_id: Some("someone".into()),
                device_id: Some("else".into()),
                error: None,
            })
            .collect();
        let out = replica.on_frame_records(Frame::Ack { batch: push.batch.clone(), results }, 10_002);
        assert!(!out.iter().any(|o| matches!(o, Outgoing::Push(_))), "the copy is not sent again: {out:?}");
        assert!(replica.store.is_awaiting(&signed.id));
        for read in [Read::Content, Read::Issue, Read::Status] {
            assert!(replica.store.readable(&signed.id, read).is_none());
        }

        let saved = replica.take_record_changes();
        let (meta, rows) = reread_saved(&saved);
        assert!(meta.awaiting_canonical.contains(&signed.id));
        let Some(Record::WithEvidence(stored)) = rows.iter().find(|r| r.id == signed.id) else {
            panic!("expected the receipt-bearing row");
        };
        assert_authored_record(stored, &fixture);
        let mut expected = signed.clone();
        expected.seq = Some(101);
        assert_eq!(stored.op(), &expected, "only the epoch-local seq changed");

        let mut reopened = Replica::restore("dev", 1, Some(meta), rows, Some(saved.hlc_last));
        assert!(reopened.store.is_awaiting(&signed.id));
        assert!(reopened.store.readable(&signed.id, Read::Status).is_none());
        assert_eq!((reopened.pending_count(), reopened.shown_key()), (0, replica.shown_key()));
        let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
        reopened.on_records(&scope, records, to, 10_003);
        assert!(!reopened.store.is_awaiting(&signed.id));
        assert_eq!(reopened.store.shown(&signed.id), Some(&signed));
        let settled = reopened.take_record_changes();
        assert!(settled.meta.unwrap().awaiting_canonical.is_empty());
    }

    // ── D-488 phase 2C item 5: the record-aware facade ─────────────────────────────────────────

    /// The record-aware packet as a host reads it.
    fn record_packet(replica: &mut JsonReplica) -> Value {
        let packet: Value = serde_json::from_str(&replica.take_record_changes()).unwrap();
        assert_eq!(packet["v"], 2);
        packet
    }

    /// The wire strings of a record-aware frame list.
    fn wires(out: &str) -> Vec<String> {
        serde_json::from_str(out).unwrap()
    }

    fn mixed_page() -> (Value, String, Op, Op) {
        let (fixture, signed_row) = authored_ops_fixture();
        let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
        let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
        (fixture, page.clone(), records[0].op().clone(), records[1].op().clone())
    }

    fn assert_same_records(a: &JsonReplica, b: &JsonReplica) {
        use crate::server_auth::CopyChange;
        assert_eq!(a.0.store.ops.keys().collect::<Vec<_>>(), b.0.store.ops.keys().collect::<Vec<_>>());
        for (id, record) in &a.0.store.ops {
            assert_eq!(record.change_to(&b.0.store.ops[id]), CopyChange::Same, "{id}");
        }
    }

    fn send_json(n: u8) -> String {
        js(&serde_json::json!({
            "kind": "message.send", "scope": OPS_SCOPE, "entity_id": crate::id::new_id(1, [n; 10]),
            "payload": {"channel_id": crate::id::new_id(1, [2; 10]), "text": "hi", "authors": []}
        }))
    }

    const DEVICE_NOW: &str = r#"{"now":20000}"#;

    #[test]
    fn record_facade_saves_opaque_rows_and_reopens_them_from_either_host_form() {
        let (fixture, page, _, signed) = mixed_page();
        let mut replica = JsonReplica::new("dev", 1);
        assert!(wires(&replica.on_frame_records(&page, 10_000).unwrap()).is_empty());
        let packet = record_packet(&mut replica);
        let rows = packet["ops"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row.as_object().unwrap().len(), 3, "{row}");
            assert_eq!(row["record_format"], 1);
        }
        let json = rows.iter().find(|r| r["id"] == signed.id.as_str()).unwrap()["json"].as_str().unwrap();
        let Record::WithEvidence(saved) = server_auth::parse_record(json, serde_json::from_str).unwrap() else {
            panic!("expected the receipt in the saved text");
        };
        assert_eq!(saved.op(), &signed);
        assert_authored_record(&saved, &fixture);
        assert_eq!((&packet["removed"], &packet["local_ids"]), (&serde_json::json!([]), &serde_json::json!([])));
        let meta_json = packet["meta_json"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<crate::sync::MemStore>(meta_json).unwrap().cursor(OPS_SCOPE), 16);
        let hlc = packet["hlc_last"].as_str().unwrap();

        // the web stores the packet rows as they are; Android stores each record's own text
        let web = js(&packet["ops"]);
        let texts: Vec<&str> = rows.iter().map(|r| r["json"].as_str().unwrap()).collect();
        let android = format!("[{}]", texts.join(","));
        for saved_rows in [&web, &android] {
            let reopened = JsonReplica::restore_records("dev", 1, meta_json, saved_rows, hlc).unwrap();
            assert_same_records(&reopened, &replica);
            assert_eq!(reopened.0.store.cursors, replica.0.store.cursors);
            let mut sliced = JsonReplica::begin("dev", 1, meta_json, hlc).unwrap();
            for row in rows {
                sliced.add_records(&format!("[{}]", js(row))).unwrap();
            }
            sliced.adopt("").unwrap();
            assert_same_records(&sliced, &replica);
            // the legacy reader refuses both forms instead of dropping the receipt
            assert!(JsonReplica::restore("dev", 1, meta_json, saved_rows, hlc).is_err());
            assert!(JsonReplica::begin("dev", 1, meta_json, hlc).unwrap().add_ops(saved_rows).is_err());
        }
        // an escaped format key is still a wrapper
        let escaped = web.replace("record_format", r"record_\u0066ormat");
        assert_same_records(&JsonReplica::restore_records("dev", 1, meta_json, &escaped, hlc).unwrap(), &replica);
    }

    #[test]
    fn saved_rows_that_are_not_an_array_are_an_error_not_zero_rows() {
        // r16 low: the record reader's probe read any non-array as no rows
        for rows in [
            r#"{"id":"a","record_format":1,"json":"{}"}"#,
            r#"{"server_auth":{}}"#,
            r#"{"id":"a"}"#,
            r#""record_format""#,
        ] {
            assert!(JsonReplica::restore_records("dev", 1, "", rows, "").is_err(), "{rows}");
            assert!(JsonReplica::begin("dev", 1, "", "").unwrap().add_records(rows).is_err(), "{rows}");
        }
        assert!(JsonReplica::restore_records("dev", 1, "", " [] ", "").is_ok());
        assert!(JsonReplica::restore_records("dev", 1, "", "", "").is_ok());
    }

    #[test]
    fn an_envelope_read_two_ways_is_refused_before_any_host_routes_it() {
        // r16 finding 3: hosts route by frame_kind, and the core reads the envelope the same way
        assert_eq!(frame_kind(r#"{"t":"caught","scope":"s","to":1}"#).unwrap(), "caught");
        assert_eq!(frame_kind(r#" {"t":"typing","x":{"t":1,"t":2}}"#).unwrap(), "typing");
        for bad in [
            r#"{"t":"ops","t":"typing"}"#,
            r#"{"t":"typing","t":"ops"}"#,
            r#"{"t":"read","ops":[],"ops":[]}"#,
            r#"[{"t":"ops"}]"#,
            r#"{"scope":"s"}"#,
            r#"{"t":1}"#,
            r#"{"t":"pong""#,
            "",
            "nope",
        ] {
            assert!(frame_kind(bad).is_err(), "{bad}");
        }
        // an Ops page behind a second selector: refused, and the caught after it on that socket too,
        // so the cursor never passes the page
        let ambiguous =
            format!(r#"{{"t":"typing","t":"ops","ops":[{UNSIGNED_WIRE_OP}],"scope":"{OPS_SCOPE}","to":16}}"#);
        let caught = js(&Frame::Caught { scope: OPS_SCOPE.into(), to: 16, digest: Digest::of(["plain-op"]) });
        let mut replica = JsonReplica::new("dev", 1);
        assert!(replica.on_frame_records(&ambiguous, 10_000).unwrap_err().contains("twice"));
        assert!(replica.on_frame_records(&caught, 10_001).is_err());
        assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
        assert!(replica.0.store.ops.is_empty());
        // the same page, read one way, applies
        let mut replica = JsonReplica::new("dev", 1);
        replica.on_frame_records(&ops_frame(UNSIGNED_WIRE_OP), 10_000).unwrap();
        assert_eq!(replica.0.store.cursor(OPS_SCOPE), 16);
    }

    #[test]
    fn a_delivered_page_refuses_a_row_without_its_seq_or_of_another_scope() {
        // r16 finding 4: on either decoding path, a row the server never confirmed (no seq, or one
        // the page does not cover) or of another scope stops the stream before anything is applied
        let (_, signed_row) = authored_ops_fixture();
        let no_seq = UNSIGNED_WIRE_OP.replace(r#""seq":11,"#, "");
        let past_to = UNSIGNED_WIRE_OP.replace(r#""seq":11"#, r#""seq":17"#);
        let zero = UNSIGNED_WIRE_OP.replace(r#""seq":11"#, r#""seq":0"#);
        let elsewhere = UNSIGNED_WIRE_OP.replace(OPS_SCOPE, "space:0193a123-4567-7000-8000-0000000000ff");
        for bad in [&no_seq, &past_to, &zero, &elsewhere] {
            assert_ne!(bad, UNSIGNED_WIRE_OP);
            for page in [ops_frame(bad), ops_frame(&format!("{bad},{signed_row}"))] {
                let mut replica = JsonReplica::new("dev", 1);
                let error = replica.on_frame_records(&page, 10_000).unwrap_err();
                assert!(error.contains("bad Ops page"), "{error}");
                assert!(replica.0.store.ops.is_empty());
                assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
                assert_eq!(replica.0.clock.last, Hlc { pt: 0, c: 0, node: 1 });
            }
            let error = assert_ops_rejected_without_mutation(&ops_frame(bad));
            assert!(error.contains("bad Ops page"), "{error}");
        }

        // a copy of this device's pending write without its seq does not settle it
        let mut replica = JsonReplica::new("dev", 1);
        let made: Value =
            serde_json::from_str(&replica.create_records(&send_json(5), DEVICE_NOW, &[5; 10]).unwrap()).unwrap();
        let mut echo: Op = serde_json::from_value(made["op"].clone()).unwrap();
        echo.account_id = Some("acct".into());
        let page = js(&Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![echo.clone()], to: 9 });
        assert!(replica.on_frame_records(&page, 20_001).is_err());
        assert!(replica.0.store.local_order.contains(&echo.id));
        assert_eq!(replica.0.store.ops.get(&echo.id).unwrap().op().account_id, None);
        assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
    }

    #[test]
    fn record_facade_opens_old_saved_rows_beside_new_ones() {
        // what a legacy host saved: plain op objects and the metadata object
        let mut old = JsonReplica::new("dev", 1);
        old.on_frame(&ops_frame(UNSIGNED_WIRE_OP), 10_000).unwrap();
        let legacy: Value = serde_json::from_str(&old.take_changes()).unwrap();
        let (rows, meta, hlc) = (js(&legacy["ops"]), js(&legacy["meta"]), legacy["hlc_last"].as_str().unwrap());
        let before = JsonReplica::restore("dev", 1, &meta, &rows, hlc).unwrap();
        let after = JsonReplica::restore_records("dev", 1, &meta, &rows, hlc).unwrap();
        assert_same_records(&after, &before);
        assert_eq!(after.0.store.cursors, before.0.store.cursors);

        // a store part way through: an old object beside a new row
        let (_, page, unsigned, signed) = mixed_page();
        let mut replica = JsonReplica::new("dev", 1);
        replica.on_frame_records(&page, 10_000).unwrap();
        let packet = record_packet(&mut replica);
        let new_row = packet["ops"].as_array().unwrap().iter().find(|r| r["id"] == signed.id.as_str()).unwrap();
        let old_row = legacy["ops"].as_array().unwrap().iter().find(|r| r["id"] == unsigned.id.as_str()).unwrap();
        let mixed = format!("[{},{}]", js(old_row), js(new_row));
        let reopened =
            JsonReplica::restore_records("dev", 1, packet["meta_json"].as_str().unwrap(), &mixed, hlc).unwrap();
        assert_same_records(&reopened, &replica);
    }

    #[test]
    fn saved_rows_refuse_a_wrong_id_an_unknown_format_or_a_stray_key() {
        let (_, page, _, signed) = mixed_page();
        let mut replica = JsonReplica::new("dev", 1);
        replica.on_frame_records(&page, 10_000).unwrap();
        let packet = record_packet(&mut replica);
        let row = packet["ops"].as_array().unwrap().iter().find(|r| r["id"] == signed.id.as_str()).unwrap().clone();
        let with = |change: &dyn Fn(&mut Value)| {
            let mut r = row.clone();
            change(&mut r);
            format!("[{}]", js(&r))
        };
        let duplicate = |r: &mut Value| {
            let text = r["json"].as_str().unwrap().replacen(r#""kind""#, r#""kind":"x","kind""#, 1);
            r["json"] = text.into();
        };
        for (rows, expected) in [
            (with(&|r| r["id"] = "other".into()), "holds the record of"),
            (with(&|r| r["record_format"] = 2.into()), "unsupported saved row format 2"),
            (with(&|r| r["extra"] = true.into()), "unknown field"),
            (with(&|r| r["json"] = "{}".into()), "missing field"),
            (with(&duplicate), "duplicate key"),
            (format!("[{},{{}}]", js(&row)), "missing field"),
        ] {
            let error = JsonReplica::restore_records("dev", 1, "", &rows, "").err().unwrap();
            assert!(error.contains(expected), "{error}");
            let mut sliced = JsonReplica::begin("dev", 1, "", "").unwrap();
            assert!(sliced.add_records(&rows).is_err());
            assert!(sliced.0.store.ops.is_empty(), "nothing of a refused slice is held");
        }
    }

    #[test]
    fn the_record_packet_names_only_this_devices_unsent_writes() {
        let (_, page, _, _) = mixed_page();
        let mut replica = JsonReplica::new("dev", 1);
        replica.on_frame_records(&page, 10_000).unwrap();
        let made: Value =
            serde_json::from_str(&replica.create_records(&send_json(5), DEVICE_NOW, &[5; 10]).unwrap()).unwrap();
        assert_eq!(made["frames"], serde_json::json!([]), "offline: nothing to send");
        let mine = made["op"]["id"].clone();
        let packet = record_packet(&mut replica);
        assert_eq!(packet["local_ids"], serde_json::json!([mine]));
        assert_eq!(packet["ops"].as_array().unwrap().len(), 3);

        // another tab's write handed over is this device's too; the server copies beside it are not
        let mut other = JsonReplica::new("dev", 1);
        let theirs: Value =
            serde_json::from_str(&other.create_records(&send_json(6), DEVICE_NOW, &[6; 10]).unwrap()).unwrap();
        let mut rows = record_packet(&mut other)["ops"].as_array().unwrap().clone();
        rows.extend(packet["ops"].as_array().unwrap().iter().cloned());
        assert!(wires(&replica.adopt_local_records(&js(&rows), 20_001).unwrap()).is_empty());
        let packet = record_packet(&mut replica);
        assert_eq!(packet["local_ids"], serde_json::json!([theirs["op"]["id"]]));
        assert_eq!(record_packet(&mut replica)["local_ids"], serde_json::json!([]));

        // a confirmed write is no longer named
        let made: Value =
            serde_json::from_str(&replica.create_records(&send_json(7), DEVICE_NOW, &[7; 10]).unwrap()).unwrap();
        let mut confirmed: Op = serde_json::from_value(made["op"].clone()).unwrap();
        confirmed.seq = Some(17);
        confirmed.account_id = Some("acct".into());
        replica.0.on_frame(Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![confirmed], to: 17 }, 20_002);
        assert_eq!(record_packet(&mut replica)["local_ids"], serde_json::json!([]));

        // the legacy packet is unchanged: it never carries the provenance
        replica.create(&send_json(8), DEVICE_NOW, &[8; 10]).unwrap();
        assert!(!replica.take_changes().contains("local_ids"));
    }

    #[test]
    fn record_frames_are_wire_strings_and_receipt_pushes_stay_off() {
        let (fixture, page, unsigned, signed) = mixed_page();
        let welcome = js(&reconcile_welcome(OPS_SCOPE));
        let mut legacy = JsonReplica::new("dev", 1);
        let mut gated = JsonReplica::new("dev", 1);
        let mut negotiated = JsonReplica::new("dev", 1);
        negotiated.allow_record_pushes();
        let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
        legacy.0.on_records(&scope, records, to, 10_000);
        gated.on_frame_records(&page, 10_000).unwrap();
        negotiated.on_frame_records(&page, 10_000).unwrap();

        // the facade sends what the legacy contract sends, byte for byte: the receipt copy stays parked
        let expected: Vec<String> = legacy.0.on_frame(reconcile_welcome(OPS_SCOPE), 10_001).iter().map(js).collect();
        let sent = wires(&gated.on_frame_records(&welcome, 10_001).unwrap());
        assert_eq!(sent, expected);
        let push: Value = serde_json::from_str(&sent[0]).unwrap();
        assert_eq!(push["ops"].as_array().unwrap().len(), 1);
        assert_eq!(push["ops"][0]["id"], unsigned.id.as_str());
        assert!(gated.0.store.pending_records(true).any(|r| r.id == signed.id));
        assert_eq!(wires(&gated.recheck_records()), legacy.0.recheck().iter().map(js).collect::<Vec<_>>());
        assert_eq!(wires(&gated.tick_records(10_002)), legacy.0.tick(10_002).iter().map(js).collect::<Vec<_>>());
        let made: Value =
            serde_json::from_str(&gated.create_records(&send_json(9), DEVICE_NOW, &[9; 10]).unwrap()).unwrap();
        assert!(made["frames"].as_array().unwrap().iter().all(Value::is_string));

        // once record pushes are negotiated (test-only today) the receipt goes whole in the string
        let sent = wires(&negotiated.on_frame_records(&welcome, 10_001).unwrap());
        let fields = server_auth::json::object_spans(&sent[0]).unwrap();
        let (_, ops) = fields.iter().find(|(key, _)| key == "ops").unwrap();
        let rows = server_auth::json::array_spans(ops).unwrap();
        let Record::WithEvidence(on_wire) = server_auth::parse_record(rows[1], decode_unsigned_wire_op).unwrap() else {
            panic!("expected the receipt on the wire");
        };
        let mut demoted = signed;
        demoted.seq = None;
        assert_eq!(on_wire.op(), &demoted);
        assert_authored_record(&on_wire, &fixture);
    }

    #[test]
    fn a_refused_frame_stops_the_stream_until_the_next_connect() {
        let (_, signed_row) = authored_ops_fixture();
        let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
        let later = UNSIGNED_WIRE_OP.replace("plain-op", "later-op").replace(r#""seq":11"#, r#""seq":30"#);
        let at_40 = |rows: &str| ops_frame(rows).replace(r#""\u0074o":16"#, r#""\u0074o":40"#);
        let refused = at_40(&format!("{later},{signed_row},{{}}"));
        let good = at_40(&later);
        let caught = js(&Frame::Caught { scope: OPS_SCOPE.into(), to: 40, digest: Digest::of(["elsewhere"]) });
        let clock = r#"{"wall":20000,"mono":null,"boot_id":null}"#;
        let mut welcome = reconcile_welcome(OPS_SCOPE);
        if let Frame::Welcome { reconcile, epoch, .. } = &mut welcome {
            *reconcile = false;
            *epoch = "e1".into();
        }
        let welcome = js(&welcome);

        let mut replica = JsonReplica::new("dev", 1);
        let mut twin = JsonReplica::new("dev", 1);
        for r in [&mut replica, &mut twin] {
            r.connect(clock, "token").unwrap();
            r.on_frame_records(&welcome, 20_000).unwrap();
            r.on_frame_records(&page, 20_001).unwrap();
            r.take_record_changes();
        }
        // the twin never refused: the queued page lands and the mismatched caught starts a repair
        twin.on_frame_records(&good, 20_003).unwrap();
        assert!(wires(&twin.on_frame_records(&caught, 20_003).unwrap()).iter().any(|w| w.contains(r#""t":"pull""#)));

        let error = replica.on_frame_records(&refused, 20_002).unwrap_err();
        assert!(error.starts_with(STREAM_STOPPED) && error.contains("missing field `id`"), "{error}");
        assert_eq!(replica.state(), "disconnected");
        let rows = js(&replica.0.store.ops);
        for frame in [&good, &caught, &welcome] {
            let error = replica.on_frame_records(frame, 20_003).unwrap_err();
            assert!(error.starts_with(STREAM_STOPPED) && error.contains("missing field `id`"), "{error}");
        }
        assert_eq!(js(&replica.0.store.ops), rows);
        assert_eq!(replica.0.store.cursor(OPS_SCOPE), 16);
        assert!(replica.0.engine.repairing().is_empty());
        let packet = record_packet(&mut replica);
        assert_eq!(packet["ops"], serde_json::json!([]));
        // nothing goes out on the stopped socket
        let made: Value =
            serde_json::from_str(&replica.create_records(&send_json(3), DEVICE_NOW, &[3; 10]).unwrap()).unwrap();
        assert_eq!(made["frames"], serde_json::json!([]));
        assert!(wires(&replica.tick_records(20_004)).is_empty());
        assert!(wires(&replica.recheck_records()).is_empty());

        // the next socket resumes from the last accepted cursor
        let hello: Value = serde_json::from_str(&replica.connect(clock, "token").unwrap()).unwrap();
        assert_eq!(hello["cursors"][OPS_SCOPE], 16);
        replica.on_frame_records(&welcome, 20_005).unwrap();
        replica.on_frame_records(&good, 20_006).unwrap();
        assert_eq!(replica.0.store.cursor(OPS_SCOPE), 40);
        assert!(replica.0.store.ops.contains_key("later-op"));
    }

    fn reconcile_welcome(scope: &str) -> Frame {
        Frame::Welcome {
            server_time: 10_001,
            epoch: "restored".into(),
            account_id: "device-account".into(),
            offset_ms: 0,
            scopes: vec![scope.into()],
            max_seq: Default::default(),
            reconcile: true,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
        }
    }

    /// A mixed page, then a reconcile that demotes both rows, saved in one take.
    fn demoted_save() -> (Value, Op, Op, crate::replica::Changes<Record>) {
        let (fixture, signed_row) = authored_ops_fixture();
        let RawOpsPage { scope, records, to } =
            decode_raw_ops_page(&ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"))).unwrap().unwrap();
        let unsigned = records[0].op().clone();
        let signed = records[1].op().clone();
        let mut replica = Replica::new("dev", 1);
        replica.on_records(&scope, records, to, 10_000);
        replica.on_frame(reconcile_welcome(&scope), 10_001);
        (fixture, unsigned, signed, replica.take_record_changes())
    }

    /// What a record-aware host reads back after a restart: each row as Rust wrote it, the saved
    /// rows through the strict reader with the persisted-array decoder for proof-free rows.
    fn reread_saved(changes: &crate::replica::Changes<Record>) -> (crate::sync::MemStore, Vec<Record>) {
        let meta = serde_json::from_str(&js(changes.meta.as_ref().unwrap())).unwrap();
        let rows =
            changes.ops.iter().map(|r| server_auth::parse_record(&js(r), serde_json::from_str).unwrap()).collect();
        (meta, rows)
    }

    fn assert_parked_restore_copies(replica: &Replica, fixture: &Value, signed: &Op, order: &[&str]) {
        let Some(Record::WithEvidence(held)) = replica.store.ops.get(&signed.id) else {
            panic!("the receipt did not survive the reopen");
        };
        assert_authored_record(held, fixture);
        assert_eq!(held.op().seq, None);
        assert_eq!(replica.store.restoring.iter().collect::<Vec<_>>(), order);
        assert!(replica.store.local_order.is_empty(), "a restore copy is not a fresh local write");
        assert_eq!(replica.store.pending_records(false).count(), 0);
        assert_eq!(replica.store.pending_records(true).map(|r| r.id.as_str()).collect::<Vec<_>>(), order);
        for read in [Read::Content, Read::Issue, Read::Status] {
            assert!(replica.store.readable(&signed.id, read).is_none());
        }
    }

    #[test]
    fn raw_ops_saved_records_reopen_as_restore_copies_after_a_restart() {
        let (fixture, unsigned, signed, saved) = demoted_save();
        let (meta, rows) = reread_saved(&saved);
        let order = [unsigned.id.as_str(), signed.id.as_str()];

        let restored = Replica::restore("dev", 1, Some(meta.clone()), rows.clone(), Some(saved.hlc_last));
        let mut sliced = Replica::begin("dev", 1, Some(meta), Some(saved.hlc_last));
        sliced.add_ops(rows[..1].to_vec());
        sliced.add_ops(rows[1..].to_vec());
        sliced.adopt(None);
        for mut replica in [restored, sliced] {
            assert_parked_restore_copies(&replica, &fixture, &signed, &order);
            let reopened = replica.take_record_changes();
            assert!(reopened.ops.is_empty() && reopened.removed.is_empty() && reopened.meta.is_none());
        }
    }

    #[test]
    fn raw_ops_saved_restore_markers_are_checked_against_their_rows() {
        let (fixture, unsigned, signed, saved) = demoted_save();
        let (meta, rows) = reread_saved(&saved);
        let scope = signed.scope.clone();
        let mut confirmed = unsigned.clone();
        confirmed.id = "confirmed-op".into();
        confirmed.seq = Some(12);
        let mut disk = rows.clone();
        disk.push(Record::Unsigned(confirmed.clone()));

        // The receipt's marker is lost, it is listed as a fresh write and a stale tombstone names
        // it; other markers name a confirmed row and a row the disk no longer has.
        let mut broken = meta.clone();
        broken.restoring = vec![unsigned.id.clone(), confirmed.id.clone(), "gone-op".into()].into();
        broken.local_order = vec![signed.id.clone()];
        broken.dropped.insert(signed.id.clone());
        let mut replica = Replica::restore("dev", 1, Some(broken), disk, Some(saved.hlc_last));
        let order = [unsigned.id.as_str(), signed.id.as_str()];
        assert_parked_restore_copies(&replica, &fixture, &signed, &order);
        assert_eq!(replica.store.ops[&confirmed.id].op(), &confirmed);
        assert!(replica.store.dropped.is_empty(), "a tombstone never removes server history");
        let repaired = replica.take_record_changes();
        assert!(repaired.ops.is_empty() && repaired.removed.is_empty());
        let repaired = repaired.meta.expect("the checked markers are saved");
        assert_eq!(repaired.restoring.iter().collect::<Vec<_>>(), order);
        assert!(repaired.local_order.is_empty() && repaired.dropped.is_empty());

        // A scope the account lost takes a receipt-bearing copy with it, marker or not.
        let mut lost = meta;
        lost.scopes = vec!["space:another".into()];
        lost.restoring = vec![unsigned.id.clone()].into();
        let mut replica = Replica::restore("dev", 1, Some(lost), rows, Some(saved.hlc_last));
        assert!(replica.store.ops.is_empty() && replica.store.restoring.is_empty());
        assert!(replica.store.local_order.is_empty());
        let mut removed = replica.take_record_changes().removed;
        removed.sort();
        let mut expected = vec![unsigned.id.clone(), signed.id.clone()];
        expected.sort();
        assert_eq!(removed, expected);
        assert_ne!(scope, "space:another");
    }

    #[test]
    fn raw_ops_tab_absorb_takes_whole_records_and_keeps_receipts_out_of_the_outbox() {
        let (fixture, signed_row) = authored_ops_fixture();
        let page = ops_frame(&signed_row);
        let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
        let op = records[0].op().clone();
        let mut follower = Replica::new("dev", 1);
        follower.absorb(records, Vec::new());
        let Record::WithEvidence(held) = &follower.store.ops[&op.id] else { panic!("expected the receipt") };
        assert_authored_record(held, &fixture);

        // The syncing tab saved a refreshed receipt: the whole record is replaced.
        let signature = fixture["server_auth"]["signature"].as_str().unwrap();
        let replacement = format!("B{}", &signature[1..]);
        let RawOpsPage { records: refreshed, .. } =
            decode_raw_ops_page(&page.replace(signature, &replacement)).unwrap().unwrap();
        follower.absorb(refreshed.clone(), Vec::new());
        let Record::WithEvidence(held) = &follower.store.ops[&op.id] else { panic!("expected the receipt") };
        assert_eq!(held.op(), &op);
        assert_eq!(held.evidence().signature(), replacement);

        // An older demoted broadcast never takes a confirmed copy's place.
        let mut demoted = refreshed[0].clone();
        demoted.set_local_seq(None);
        follower.absorb(vec![demoted.clone()], Vec::new());
        assert_eq!(follower.store.ops[&op.id].seq, op.seq);

        // A tab that did not hold it keeps the demoted copy, never as its own unsent write.
        let mut fresh = Replica::new("dev", 1);
        fresh.store.local_order.push(op.id.clone());
        fresh.absorb(vec![demoted.clone()], Vec::new());
        assert_eq!(fresh.store.ops[&op.id], demoted);
        assert!(fresh.store.local_order.is_empty());
        assert_eq!(fresh.store.pending_records(false).count(), 0);
    }

    #[test]
    fn raw_ops_legacy_saved_and_handoff_entry_points_refuse_receipts() {
        let (fixture, escaped) = authored_ops_fixture();
        let plain = escaped.replace(r#""server_\u0061uth""#, r#""server_auth""#);
        assert_ne!(plain, escaped);
        // Proof-free rows may name server_auth below the top level and use escapes.
        let unsigned = fixture["op_json"].as_str().unwrap();
        let nested = unsigned.replacen(r#""id":""#, r#""id":"nested-"#, 1).replacen(
            r#""payload":{"#,
            r#""payload":{"server_auth":"caf\u00e9","#,
            1,
        );
        assert_ne!(nested, unsigned);
        let fine = format!("[{unsigned},{nested}]");
        assert_eq!(JsonReplica::restore("dev", 1, "", &fine, "").unwrap().0.store.ops.len(), 2);

        for row in [&escaped, &plain] {
            let rows = format!("[{unsigned},{row}]");
            let refused = |e: String| assert!(e.contains("require a record-aware replica"), "{e}");
            refused(JsonReplica::restore("dev", 1, "", &rows, "").err().unwrap());
            let mut replica = JsonReplica::begin("dev", 1, "", "").unwrap();
            refused(replica.add_ops(&rows).unwrap_err());
            refused(replica.absorb(&rows, "[]").unwrap_err());
            refused(replica.adopt_local(&rows, 1000).unwrap_err());
            assert!(replica.0.store.ops.is_empty() && replica.0.store.local_order.is_empty());
        }
    }

    #[test]
    fn raw_ops_checks_last_row_and_header_before_rejecting_unsupported_delivery() {
        let (_, signed_row) = authored_ops_fixture();
        let rows = format!("{UNSIGNED_WIRE_OP},{signed_row}");
        let valid = ops_frame(&rows);
        for (input, expected) in [
            (ops_frame(&format!("{rows},{{}}")), "missing field `id`"),
            (ops_frame(&format!(r#"{rows},{{"server_auth":null}}"#)), "evidence must be a JSON object"),
            (valid.replace(r#""\u0074o":16"#, r#""to":"16""#), "expected i64"),
            (valid.replace(&format!(r#""scope":"{OPS_SCOPE}","\u0074o""#), r#""\u0074o""#), "missing field `scope`"),
            (valid.replace(r#","\u0074o":16"#, ""), "missing field `to`"),
        ] {
            let error = assert_ops_rejected_without_mutation(&input);
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn raw_ops_cannot_hide_evidence_behind_duplicate_selectors_or_lists() {
        for input in [
            r#"{"t":"ops","\u0074":"pong","ops":[{"server_auth":null}],"server_time":42}"#,
            r#"{"t":"pong","\u0074":"o\u0070s","ops":[{"server_auth":null}],"scope":"s","to":42}"#,
            r#"{"t":"ops","ops":[{"server_\u0061uth":null}],"\u006fps":[],"scope":"s","to":42}"#,
            r#"{"t":"ops","ops":null,"\u006fps":[{"server_auth":null}],"scope":"s","to":42}"#,
            r#"{"t":"ops","ops":[{"server_auth":null}],"scope":"s","\u0073cope":"s","to":42}"#,
        ] {
            assert!(matches!(decode_raw_ops_page(input), Err(FormatError::DuplicateKey)));
            let error = assert_ops_rejected_without_mutation(input);
            assert!(error.contains("duplicate key"), "{error}");
        }
    }

    #[test]
    fn raw_ops_unsigned_frames_keep_legacy_value_decoding() {
        for input in [
            ops_frame(UNSIGNED_WIRE_OP),
            format!(
                r#"{{"t":"pong","\u0074":"ops","ops":[false],"\u006fps":[{UNSIGNED_WIRE_OP}],
                     "scope":false,"\u0073cope":"{OPS_SCOPE}","to":16,"extra":true}}"#
            ),
            r#"{"t":"pong","server_time":1000,"ops":[{"server_auth":null}]}"#.into(),
        ] {
            assert!(decode_raw_ops_page(&input).unwrap().is_none());
            let old_frame: Frame = parse("frame", &input).unwrap();
            let mut legacy = JsonReplica::new("dev", 1);
            let mut replica = JsonReplica::new("dev", 1);
            assert_eq!(replica.on_frame(&input, 1000).unwrap(), js(&legacy.0.on_frame(old_frame, 1000)));
            assert_eq!(replica.take_changes(), legacy.take_changes());
        }
    }

    #[test]
    fn raw_ops_legacy_value_cannot_supply_a_receipt_from_a_private_serde_key() {
        use serde_json::json;

        let row = UNSIGNED_WIRE_OP.replacen('{', r#"{"server_auth":null,"#, 1);
        let wrapped = json!({"$serde_json::private::RawValue": row}).to_string();
        let page = ops_frame(&row);
        for input in [ops_frame(&wrapped), json!({"$serde_json::private::RawValue": page}).to_string()] {
            assert!(decode_raw_ops_page(&input).unwrap().is_none());
            let error = assert_ops_rejected_without_mutation(&input);
            if parse::<Frame>("frame", &input).is_ok() {
                assert!(error.contains("server_auth requires a raw Ops row"), "{error}");
            }
        }

        let (_, signed_row) = authored_ops_fixture();
        let mixed = ops_frame(&format!("{signed_row},{wrapped}"));
        let error = assert_ops_rejected_without_mutation(&mixed);
        if parse::<Frame>("frame", &ops_frame(&wrapped)).is_ok() {
            assert!(error.contains("server_auth requires a raw Ops row"), "{error}");
        } else {
            assert!(error.contains("missing field"), "{error}");
        }
    }

    #[test]
    fn replica_history_reads_include_pending_edits_and_exclude_refused_or_removed_ops() {
        use crate::sync::{AckError, ClientStore};
        let fixture: Value =
            serde_json::from_str(include_str!("../../../fixtures/front_runtime/channel_pools.json")).unwrap();
        let account = "0192f8c2-0000-7000-8000-0000000000a1";
        let mut replica = JsonReplica::restore("dev", 1, "", &js(&fixture["args"][0]), "").unwrap();
        let created: Value = serde_json::from_str(
            &replica
                .create(
                    &js(&serde_json::json!({
                        "kind":"front.change","scope":format!("account:{account}"),"entity_id":account,
                        "payload":{"action":"switch","entries":[]}
                    })),
                    r#"{"now":10000}"#,
                    &[44; 10],
                )
                .unwrap(),
        )
        .unwrap();
        let id = created["op"]["id"].as_str().unwrap();
        let read = |r: &JsonReplica| -> Value { serde_json::from_str(&r.front_system_history(account)).unwrap() };
        assert_eq!(read(&replica)["resolved"][account]["state"], "overridden");
        let history: Value = serde_json::from_str(&replica.effective_front_history(account, account)).unwrap();
        assert_eq!(history["current"]["state"], "overridden");
        replica.0.store.reject(
            id,
            AckError { code: "forbidden".into(), message: "refused".into(), retry: false, retry_after_ms: None },
        );
        assert_eq!(read(&replica)["resolved"][account]["state"], "following");
        replica.absorb("[]", &js(&serde_json::json!([fixture["args"][0][1]["id"]]))).unwrap();
        let visible: Vec<_> = replica.0.store.visible().cloned().collect();
        assert_eq!(replica.front_system_history(account), js(&crate::front_history::fold(account, &visible)));
        assert_eq!(
            replica.effective_front_history(account, account),
            js(&crate::front_effective::fold(account, account, &visible))
        );
        replica.projection();
        replica.projection_delta();
        let before = replica.projection_digest();
        read(&replica);
        replica.effective_front_history(account, account);
        assert_eq!(replica.projection_digest(), before);
        let delta: Value = serde_json::from_str(&replica.projection_delta()).unwrap();
        assert!(delta.get("front_systems").is_none());
        assert!(delta["rows"].as_object().unwrap().is_empty());
    }

    #[test]
    fn snapshots_require_the_current_projection_schema_even_when_ops_match() {
        let ops = js(&serde_json::json!([{
            "id":"0192f8c2-0000-7000-8000-000000000001", "kind":"member.create",
            "scope":"account:0192f8c2-0000-7000-8000-0000000000a1",
            "entity_id":"0192f8c2-0000-7000-8000-0000000000b1",
            "hlc":"0000000003e8-0000-00000001", "device_at":1000, "seq":1,
            "payload":{"name":"Kai"}
        }]));
        let mut saved = JsonReplica::restore("dev", 1, "", &ops, "").unwrap();
        let expected = saved.projection();
        let digest = saved.projection_digest();
        let token: Value = serde_json::from_str(&digest).unwrap();
        let version = crate::projector::PROJECTION_VERSION;
        let invalid = [
            String::new(),
            js(&token["ops"]), // old unversioned cache with exactly the same operations
            js(&serde_json::json!({"version":version-1,"ops":token["ops"]})),
            js(&serde_json::json!({"version":version+1,"ops":token["ops"]})),
            js(&serde_json::json!({"version":version,"ops":token["ops"],"unknown":true})),
            js(&serde_json::json!({"version":version,"ops":{"count":1,"xor":format!("aé{}","a".repeat(29))}})),
            "{bad json".into(),
        ];
        for input in std::iter::once(&digest).chain(invalid.iter()) {
            let compatible = input == &digest;
            assert_eq!(projection_snapshot_compatible(input), compatible, "{input}");
            let mut opened = JsonReplica::begin("dev", 1, "", "").unwrap();
            opened.add_ops(&ops).unwrap();
            assert!(opened.index_step(1));
            assert_eq!(opened.adopt(input).unwrap(), compatible, "{input}");
            assert_eq!(opened.0.projection_delta().full, !compatible);
            assert_eq!(opened.projection(), expected);
        }
    }

    #[test]
    fn json_api_smoke() {
        let r =
            parse_markup("hi **@kai**", r#"{"mentions":{"kai":{"target_type":"member","target_id":"m1"}}}"#).unwrap();
        assert!(r.contains(r#""type":"mention""#) && r.contains(r#""type":"bold""#));
        assert_eq!(to_markup(&r).unwrap(), "hi **@kai**");
        let c = compose("🌌 hello", r#"[{"member_id":"sky","sigils":["🌌"]}]"#, "", r#"["def"]"#, "").unwrap();
        assert!(c.contains(r#""authors":["sky"]"#));
        assert!(feed_parse("kind:banana").unwrap_err().contains(r#""pos":0"#));
        assert!(adapt_color("#fff27a", false, "subtle").contains("name"));
        let h = hlc_tick("", 7, 1000).unwrap();
        assert_eq!(h, "0000000003e8-0000-00000007");
        assert!(hlc_observe(&h, 7, "0000000007d0-0005-00000009", 1000).unwrap().starts_with("0000000007d0-0006"));
        assert_eq!(fold_front("[]").unwrap(), r#"{"switches":[],"intervals":[],"current":[]}"#);
    }

    #[test]
    fn daily_api_splits_at_an_offset_transition() {
        let intervals = r#"[{"subject_type":"member","subject_id":"kai","level":"front","is_primary":true,"start_at":0,"end_at":86400000}]"#;
        let rows: Vec<Value> =
            serde_json::from_str(&front_daily(intervals, 86_400_000, "[[0,0],[7200000,60]]").unwrap()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["day"], "1970-01-01");
        assert_eq!(rows[0]["seconds"], 82_800);
        assert_eq!(rows[1]["day"], "1970-01-02");
        assert_eq!(rows[1]["seconds"], 3_600);
    }

    #[test]
    fn feed_batch_filter_uses_core_expression_and_resolved_context() {
        let ast = feed_parse(r#"from:list:"close friends" kind:entry since:30d -tag:vent"#).unwrap();
        let items = js(&vec![
            feed::Item { kind: "entry".into(), author_ids: vec!["kai".into()], occurred_at: 90, ..Default::default() },
            feed::Item {
                kind: "entry".into(),
                author_ids: vec!["kai".into()],
                tags: vec!["vent".into()],
                occurred_at: 95,
                ..Default::default()
            },
            feed::Item { kind: "note".into(), author_ids: vec!["kai".into()], occurred_at: 95, ..Default::default() },
            feed::Item {
                kind: "entry".into(),
                author_ids: vec!["other".into()],
                occurred_at: 95,
                ..Default::default()
            },
        ]);
        let context = js(&serde_json::json!({"now":100,"lists":{"close friends":["kai"]}}));
        assert_eq!(feed_filter(&ast, &items, &context).unwrap(), "[0]");
        let date = feed_parse("since:2026-09-01").unwrap();
        assert_eq!(
            feed_filter(&date, &items, &js(&serde_json::json!({"now":100,"dates":{"2026-09-01":92}}))).unwrap(),
            "[1,2,3]"
        );
    }

    // ---- opening a whole op without the cipher (E1d) ----

    /// A well-formed `k` envelope as the vectors carry one (no cipher is needed to parse it).
    fn open_test_envelope(kid: &[u8; 16], nonce: &[u8; 12]) -> Value {
        serde_json::json!({
            "$s": 1,
            "c": crate::seal::enc::b64(&[0x7a; 48]),
            "k": crate::seal::enc::b64(kid),
            "n": crate::seal::enc::b64(nonce),
        })
    }

    fn open_test_op(payload: Value) -> Value {
        serde_json::json!({
            "account_id": "acc", "entity_id": "msg1", "kind": "message.send",
            "scope": "space:s1", "payload": payload,
        })
    }

    fn open_test_message(text: Value, entities: Value) -> Value {
        serde_json::json!({
            "channel_id": "ch1", "authors": ["m1"], "text": text, "entities": entities,
        })
    }

    fn nested_open_value(depth: usize) -> Value {
        (0..depth).fold(serde_json::json!("x"), |inner, _| serde_json::json!([inner]))
    }

    #[test]
    fn seal_op_open_plan_is_keyless_and_names_the_envelope_and_its_ad() {
        let kid = [0x33; 16];
        let env = open_test_envelope(&kid, &[1; 12]);
        let op = open_test_op(open_test_message(env.clone(), open_test_envelope(&kid, &[2; 12])));
        let out: Value = serde_json::from_str(&seal_op_open_plan(&op.to_string(), "").unwrap()).unwrap();
        assert_eq!(out["failures"], serde_json::json!([]), "{out}");
        let slots = out["slots"].as_array().unwrap();
        assert_eq!(slots.len(), 2, "{out}");
        assert_eq!(slots[0]["path"], serde_json::json!("entities"));
        assert_eq!(slots[1]["path"], serde_json::json!("text"));
        assert_eq!(slots[1]["rule"], serde_json::json!("space"));
        assert_eq!(slots[1]["field"], Value::Null);
        assert_eq!(slots[1]["envelope"], env);
        assert_eq!(slots[1]["kids"], serde_json::json!([crate::seal::enc::b64(&kid)]));
        let ad = crate::seal::enc::unb64(slots[1]["ad"].as_str().unwrap(), "ad").unwrap();
        assert!(ad.starts_with(b"chorus-seal/1\0"), "{slots:?}");
    }

    #[test]
    fn seal_op_open_plan_reports_failures_and_still_names_the_slots() {
        let kid = [0x33; 16];
        let op = open_test_op(open_test_message(serde_json::json!("plain"), open_test_envelope(&kid, &[2; 12])));
        let out: Value = serde_json::from_str(&seal_op_open_plan(&op.to_string(), "").unwrap()).unwrap();
        assert_eq!(out["failures"], serde_json::json!([["text", "must_seal"]]), "{out}");
        // the path that can be opened is still named, so a caller opens everything it can
        assert_eq!(out["slots"][0]["path"], serde_json::json!("entities"), "{out}");
        // an op that cannot be classified is one failure and no slots
        let aliased = open_test_op(serde_json::json!({
            "channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"secret",
        }));
        let out: Value = serde_json::from_str(&seal_op_open_plan(&aliased.to_string(), "").unwrap()).unwrap();
        assert_eq!(out["slots"], serde_json::json!([]));
        assert_eq!(out["failures"], serde_json::json!([["", "bad_input"]]));
    }

    #[test]
    fn seal_op_open_finish_refills_every_path() {
        let kid = [0x33; 16];
        let op =
            open_test_op(open_test_message(open_test_envelope(&kid, &[1; 12]), open_test_envelope(&kid, &[2; 12])));
        let slots = serde_json::json!([{"path": "entities", "value": []}, {"path": "text", "value": "hi"}]);
        let out: Value =
            serde_json::from_str(&seal_op_open_finish(&op.to_string(), "", &slots.to_string()).unwrap()).unwrap();
        assert_eq!(out["payload"]["text"], serde_json::json!("hi"));
        assert_eq!(out["payload"]["entities"], serde_json::json!([]));
        assert_eq!(out["kind"], serde_json::json!("message.send"));
        // a slot list that is not exactly the sealed paths is bad_input
        for bad in [
            serde_json::json!([{"path": "text", "value": "hi"}]),
            serde_json::json!([{"path":"entities","value":[]},{"path":"text","value":"hi"},
                {"path":"channel_id","value":"ch1"}]),
            serde_json::json!([{"path":"entities","value":[]},{"path":"text","value":"a"},
                {"path":"text","value":"b"}]),
            // a slot with no value
            serde_json::json!([{"path":"entities"},{"path":"text","value":"hi"}]),
        ] {
            assert_eq!(seal_op_open_finish(&op.to_string(), "", &bad.to_string()), Err(bad_input()), "{bad}");
        }
    }

    /// The slots document nests the value one array and one object deep, so the bound is 2 +
    /// `envelope::MAX_DEPTH`: 128 containers in a value pass, 129 are `bad_input` (§3.4).
    #[test]
    fn seal_op_open_finish_allows_a_value_at_the_nesting_limit_and_refuses_one_past_it() {
        let limit = envelope::MAX_DEPTH;
        let kid = [0x33; 16];
        let op = serde_json::json!({
            "account_id": "acc", "entity_id": "row", "kind": "stage.save", "scope": "account:acc",
            "payload": {"name": Value::Null, "definition": open_test_envelope(&kid, &[1; 12])},
        });
        let slots =
            |depth: usize| serde_json::json!([{"path": "definition", "value": nested_open_value(depth)}]).to_string();
        let text = seal_op_open_finish(&op.to_string(), "", &slots(limit)).unwrap();
        // the answer nests past serde's own recursion limit, so it is read as `parse_bounded` reads one
        let out = crate::seal::envelope::parse_bounded(text.as_bytes(), OPEN_SLOTS_DEPTH + 2)
            .expect("a value at the limit is read");
        assert_eq!(out["payload"]["definition"].as_array().unwrap().len(), 1);
        assert_eq!(
            seal_op_open_finish(&op.to_string(), "", &slots(limit + 1)),
            Err(bad_input()),
            "a value one container past the limit must be bad_input"
        );
    }

    // ---- R2r device resolver bindings (IDENTITY_STEP2 row R2r) ----

    mod r2r_tests {
        use super::*;
        use serde_json::json;

        const DTO_KEYS: [&str; 13] = [
            "counted",
            "chatAccess",
            "maySpeak",
            "side",
            "profilePosts",
            "audience",
            "listed",
            "shown",
            "hiddenLists",
            "hiddenFronts",
            "dualGroups",
            "closedCycles",
            "nextExpiryMs",
        ];

        fn resolve(cfg: Value, moment: Value) -> Result<Value, String> {
            let out = identity_resolve(&cfg.to_string(), &moment.to_string())?;
            serde_json::from_str(&out).map_err(|e| e.to_string())
        }

        fn ok(cfg: Value, moment: Value) -> Value {
            let dto = resolve(cfg, moment).expect("identityResolve succeeds");
            let mut got: Vec<&str> = dto.as_object().expect("object").keys().map(String::as_str).collect();
            got.sort_unstable();
            let mut want = DTO_KEYS.to_vec();
            want.sort_unstable();
            assert_eq!(got, want, "the DTO carries exactly its 13 keys");
            dto
        }

        #[test]
        fn listed_is_ordered_direct_edges_only_and_next_expiry_is_timed_bounds() {
            let cfg = json!({
                "account_id": "acct",
                "members": {"a": {"id": "a"}, "b": {"id": "b"}, "c": {"id": "c"}},
                "types": {"overseer": {
                    "id": "overseer", "arity": "group", "directional": true, "is_symmetric": false,
                    "transitive": true, "exclusive": false, "priority": 10, "template": "overseer",
                    "ends": {"from": ["member"], "to": ["member", "group"]},
                    "effects": {"listed": "forward"}
                }},
                "relations": [
                    {"id": "r1", "type_id": "overseer", "ends": [
                        {"role": "from", "kind": "member", "id": "a"},
                        {"role": "to", "kind": "member", "id": "b"}
                    ]},
                    {"id": "r2", "type_id": "overseer", "until_at": 500, "ends": [
                        {"role": "from", "kind": "member", "id": "b"},
                        {"role": "to", "kind": "member", "id": "c"}
                    ]}
                ]
            });
            let dto = ok(json!({"config": cfg.clone()}), json!({"at": 100, "chats": {}}));
            assert_eq!(
                dto["listed"],
                json!([
                    {"from": "a", "to": "b", "relation": "r1", "reltype": "overseer", "kind": "direct", "transitive": true},
                    {"from": "b", "to": "c", "relation": "r2", "reltype": "overseer", "kind": "direct", "transitive": true}
                ]),
                "listed is the ordered direct edges array, no transitive closure"
            );
            assert_eq!(dto["dualGroups"], json!([]));
            assert_eq!(dto["nextExpiryMs"], json!(500));
            for key in ["chatAccess", "maySpeak", "side", "profilePosts", "audience"] {
                assert_eq!(dto[key], Value::Null, "{key} without query");
            }
            let at_boundary = ok(json!({"config": cfg}), json!({"at": 500, "chats": {}}));
            assert_eq!(at_boundary["nextExpiryMs"], Value::Null, "strictly after at; infinity is null");
        }

        #[test]
        fn next_expiry_follows_time_rules_and_relation_windows() {
            let timed = json!({
                "account_id": "acct",
                "time_rules": {
                    "version": 1, "tz": "Etc/UTC", "transitions": [[300, 0]], "covered_until": 600
                }
            });
            for (at, want) in [(100, json!(300)), (300, json!(600)), (600, Value::Null)] {
                let dto = ok(json!({"config": timed.clone()}), json!({"at": at, "chats": {}}));
                assert_eq!(dto["nextExpiryMs"], want, "at {at}");
            }
            let windowed = json!({
                "account_id": "acct",
                "members": {"a": {"id": "a"}, "b": {"id": "b"}},
                "types": {"pal": {"id": "pal", "directional": false}},
                "relations": [{"id": "r", "type_id": "pal", "since_at": 250, "ends": [
                    {"role": "peer", "kind": "member", "id": "a"},
                    {"role": "peer", "kind": "member", "id": "b"}
                ]}]
            });
            let dto = ok(json!({"config": windowed}), json!({"at": 100, "chats": {}}));
            assert_eq!(dto["nextExpiryMs"], json!(250));
        }

        #[test]
        fn dual_groups_come_from_the_same_display_pass_and_are_not_in_counted_json() {
            let dual_id = crate::identity::stable_id("acct", "reltype:dual");
            let cfg = json!({
                "account_id": "acct",
                "members": {"a": {"id": "a"}, "b": {"id": "b"}},
                "types": {
                    dual_id.clone(): {
                        "id": dual_id, "arity": "group", "directional": false, "is_symmetric": true,
                        "exclusive": false, "priority": 25, "template": "dual",
                        "ends": {"peer": ["member"]},
                        "effects": {"one_shown": {"scopes": ["fronts", "lists", "others"]}}
                    }
                },
                "relations": [{"id": "r", "type_id": dual_id, "ends": [
                    {"role": "peer", "kind": "member", "id": "a"},
                    {"role": "peer", "kind": "member", "id": "b"}
                ]}]
            });
            let presence = json!({
                "layers": {},
                "fronts": {"acct": {
                    "id": "acct", "name": "Body",
                    "own": [
                        {"subject_type": "member", "subject_id": "a", "layer_id": "front", "is_primary": false},
                        {"subject_type": "member", "subject_id": "b", "layer_id": "front", "is_primary": true}
                    ],
                    "authorship_layers": null, "notification_layers": null
                }}
            });
            let dto = ok(json!({"config": cfg}), json!({"at": 10, "presence": presence, "chats": {}}));
            assert_eq!(dto["dualGroups"], json!([{"rows": ["r"], "members": ["a", "b"]}]));
            assert_eq!(dto["hiddenLists"], json!(["a"]));
            assert_eq!(dto["hiddenFronts"], json!({"acct": ["a"]}));
            assert_eq!(dto["counted"]["hidden_lists"], json!(["a"]));
            assert_eq!(dto["counted"]["hidden_fronts"], json!({"acct": ["a"]}));
            assert!(
                dto["counted"].get("dualGroups").is_none() && dto["counted"].get("dual_groups").is_none(),
                "Counted JSON stays byte-compatible; dualGroups is skipped"
            );
            assert_eq!(dto["shown"], dto["counted"]["shown"]);
        }

        #[test]
        fn device_chat_exclusions_only_narrow_lists_and_composers() {
            let cfg = json!({"config": {"account_id":"acct",
                "members":{"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
                "prefs":{"chat_exclude":{"root":["b"],"thread":["c"]}}}});
            let ask = |device: bool, channel: &str, member: &str, here: &str| {
                ok(
                    cfg.clone(),
                    json!({"at":100,"reader":"a",
                    "presence":{"layers":{},"fronts":{"acct":{"id":"acct","name":"Body",
                        "own":[{"subject_type":"member","subject_id":here,"layer_id":"front"}],
                        "authorship_layers":null,"notification_layers":null}}},
                    "chats":{"root":{"id":"root","kind":"text","space":"internal"},
                        "thread":{"id":"thread","kind":"thread","thread_parent_channel":"root"},
                        "child":{"id":"child","kind":"thread","thread_parent_channel":"thread"}},
                    "query":{"deviceView":device,"channel":channel,"member":member}}),
                )
            };
            for (channel, excluded) in [("root", "b"), ("thread", "b"), ("child", "b"), ("child", "c")] {
                let ordinary = ask(false, channel, excluded, excluded);
                assert_eq!(ordinary["chatAccess"]["visible"], true);
                assert_eq!(ordinary["maySpeak"], true);
                let hidden = ask(true, channel, "a", excluded);
                assert_eq!(hidden["chatAccess"]["visible"], false);
                assert_eq!(hidden["maySpeak"], false);
                let visible = ask(true, channel, excluded, "a");
                assert_eq!(visible["chatAccess"]["visible"], true);
                assert_eq!(visible["maySpeak"], false);
            }
            assert_eq!(ask(true, "root", "c", "c")["maySpeak"], true);
            assert_eq!(ask(true, "missing", "c", "c")["maySpeak"], false);
        }

        #[test]
        fn device_chat_vectors() {
            let cases: Vec<Value> =
                serde_json::from_str(include_str!("../../../fixtures/device_chat/cases.json")).unwrap();
            assert!(cases.len() >= 18);
            for case in cases {
                let dto = ok(case["cfg"].clone(), case["moment"].clone());
                assert_eq!(dto["chatAccess"]["visible"], case["visible"], "{}", case["name"]);
                assert_eq!(dto["maySpeak"], case["speak"], "{}", case["name"]);
            }
        }

        #[test]
        fn resolver_queries_distinguish_absent_null_empty_and_fail_closed() {
            let cfg = json!({"account_id": "acct", "members": {"a": {"id": "a"}, "b": {"id": "b"}}});
            let chats = json!({
                "open": {"id": "open", "kind": "text", "space": "shared"},
                "bad": {"id": "bad", "kind": "text", "space": "internal", "listed": null}
            });
            let ask = |query: Value| -> Result<Value, String> {
                resolve(json!({"config": cfg.clone()}), json!({"at": 100, "chats": chats.clone(), "query": query}))
            };
            let no_query = ok(json!({"config": cfg.clone()}), json!({"at": 100, "chats": chats.clone()}));
            let empty = ask(json!({})).unwrap();
            for key in ["chatAccess", "maySpeak", "side", "profilePosts", "audience"] {
                assert_eq!(no_query[key], Value::Null, "no query {key}");
                assert_eq!(empty[key], Value::Null, "empty query {key}");
            }
            let chat_only = ask(json!({"channel": "open"})).unwrap();
            assert_eq!(chat_only["chatAccess"]["visible"], json!(true));
            assert_eq!(chat_only["maySpeak"], Value::Null, "no member asked");
            assert_eq!(chat_only["profilePosts"], Value::Null);

            let full = ask(json!({"channel": "open", "member": "a"})).unwrap();
            assert_eq!(full["chatAccess"]["visible"], json!(true));
            assert_eq!(full["maySpeak"], json!(true));
            assert_eq!(full["profilePosts"], json!(["a"]));
            assert_eq!(full["side"], Value::Null);
            assert_eq!(full["audience"], Value::Null);

            for missing in ["ghost", ""] {
                let r = ask(json!({"channel": "open", "member": missing})).unwrap();
                assert_eq!(r["maySpeak"], json!(false), "unknown/empty member never speaks ({missing:?})");
                assert_eq!(r["profilePosts"], json!([]), "unknown/empty member has no profile posts");
            }
            let bad = ask(json!({"channel": "bad", "member": "a"})).unwrap();
            assert_eq!(bad["chatAccess"]["visible"], json!(false), "malformed listed fails closed");
            assert_eq!(bad["maySpeak"], json!(false));

            assert_eq!(ask(json!({"speakers": []})).unwrap()["side"], json!([]));
            assert_eq!(ask(json!({"speakers": ["a", "ghost"]})).unwrap()["side"], json!(["a"]));
            assert_eq!(ask(json!({"listed": null})).unwrap()["audience"], json!("any"));
            assert_eq!(ask(json!({"listed": []})).unwrap()["audience"], json!({"only": []}));
            assert_eq!(ask(json!({"listed": ["a"]})).unwrap()["audience"], json!({"only": ["a"]}));
            assert_eq!(ask(json!({"listed": ["ghost"]})).unwrap()["audience"], json!({"only": []}));

            assert_eq!(ask(json!({"member": "a"})).unwrap()["maySpeak"], Value::Null, "missing channel never grants");
            assert_eq!(
                ask(json!({"channel": "open"})).unwrap()["maySpeak"],
                Value::Null,
                "missing member never grants"
            );
            assert!(ask(json!({"listed": "all"})).is_err());
            assert!(ask(json!({"speakers": "a"})).is_err());
            assert!(ask(json!({"channel": 5})).is_err());
            assert!(identity_resolve("{", "{}").is_err());
            assert!(identity_resolve("{}", "{}").is_err());
            assert!(
                identity_resolve(&json!({"config": {"account_id": "acct"}, "projection": {}}).to_string(), "{}")
                    .is_err()
            );
            assert!(identity_resolve(&json!({"account_id": "acct"}).to_string(), "{}").is_err());
            assert!(
                identity_resolve(
                    &json!({"config": {"account_id": "acct"}}).to_string(),
                    "{\"presence\":{\"system\":{},\"resolved\":{}}}"
                )
                .is_err(),
                "a front_projection::Current shape is not a System"
            );
            assert!(identity_resolve(&json!({"projection": {}}).to_string(), "{}").is_err());
            assert!(identity_resolve(&json!({"projection": {}, "account": ""}).to_string(), "{}").is_err());
        }

        #[test]
        fn projection_path_matches_the_config_path() {
            let config = json!({
                "account_id": "acct",
                "members": {"a": {"id": "a"}, "b": {"id": "b"}},
                "types": {"overseer": {
                    "id": "overseer", "arity": "group", "directional": true, "is_symmetric": false,
                    "reciprocal": false, "transitive": true, "exclusive": false, "priority": 10,
                    "template": "overseer", "ends": {"from": ["member"], "to": ["member", "group"]},
                    "effects": {
                        "see": "forward", "listed": "forward", "see_messages": "off", "one_shown": "off",
                        "present": "off", "inseparable": false, "act": "off", "side": "off", "shown": "off",
                        "posts": "off"
                    }
                }},
                "relations": [{"id": "r1", "type_id": "overseer", "ends": [
                    {"role": "from", "kind": "member", "id": "a"},
                    {"role": "to", "kind": "member", "id": "b"}
                ]}]
            });
            let mut type_fields = config["types"]["overseer"].as_object().unwrap().clone();
            if let Some(serde_json::Value::Object(effects)) = type_fields.remove("effects") {
                type_fields.extend(effects);
            }
            let projection = json!({
                "rows": {
                    "member": {
                        "a": {"exists": true, "fields": {}},
                        "b": {"exists": true, "fields": {}}
                    },
                    "relationship_type": {"overseer": {"exists": true, "fields": type_fields}},
                    "relationship": {"r1": {"exists": true, "fields": {
                        "type_id": "overseer", "form": "v2",
                        "ends": [
                            {"role": "from", "kind": "member", "id": "a"},
                            {"role": "to", "kind": "member", "id": "b"}
                        ]
                    }}}
                },
                "sets": {},
                "fronts": {}
            });
            let from_config = ok(json!({"config": config}), json!({"at": 100, "chats": {}}));
            let from_projection =
                ok(json!({"projection": projection, "account": "acct"}), json!({"at": 100, "chats": {}}));
            assert_eq!(from_projection, from_config);
        }

        #[test]
        fn relation_templates_expose_all_four_d540_templates_without_duality() {
            let account = "acct";
            let templates: Value = serde_json::from_str(&relation_templates(account)).unwrap();
            let mut keys: Vec<&str> = templates.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["contains", "dual", "equivalent", "overseer"], "no duality template");
            let dual: Value = serde_json::from_str(&dual_template(account)).unwrap();
            assert_eq!(templates["dual"], dual, "dualTemplate stays byte-compatible in shape/values");
            for (name, priority) in [("dual", 25), ("equivalent", 30), ("overseer", 10), ("contains", 0)] {
                let entry = &templates[name];
                assert_eq!(entry["id"], json!(crate::identity::stable_id(account, &format!("reltype:{name}"))));
                let patches = entry["patches"].as_array().unwrap();
                assert_eq!(patches.len(), 2);
                assert_eq!(patches[1]["template"], json!(name));
                assert_eq!(patches[1]["priority"], json!(priority));
            }
            let dual_v2 = &templates["dual"]["patches"][1];
            assert_eq!(dual_v2["one_shown"]["scopes"], json!(["fronts", "lists", "others"]));
            assert_eq!(dual_v2["present"]["authorship"], json!("off"));
            assert_eq!(dual_v2["present"]["access"], json!("both"));
            assert_eq!(dual_v2["see"], json!("both"));
            assert_eq!(dual_v2["inseparable"], json!(false));
            assert_eq!(dual_v2["listed"], json!("off"));
            assert_eq!(dual_v2["see_messages"], json!("off"));
            let eq = &templates["equivalent"]["patches"][1];
            assert_eq!(eq["transitive"], json!(true));
            assert_eq!(eq["inseparable"], json!(true));
            for purpose in ["authorship", "mentions", "reading", "chat_alerts", "access"] {
                assert_eq!(eq["present"][purpose], json!("both"));
            }
            let ov = &templates["overseer"]["patches"][1];
            assert_eq!(ov["directional"], json!(true));
            assert_eq!(ov["listed"], json!("forward"));
            assert_eq!(ov["see"], json!("forward"));
            assert_eq!(ov["act"], json!("off"));
            let ct = &templates["contains"]["patches"][1];
            assert_eq!(ct["arity"], json!("pair"));
            assert_eq!(ct["directional"], json!(true));
            assert_eq!(ct["transitive"], json!(true));
            assert_eq!(ct["exclusive"], json!("from"));
            assert_eq!(ct["see"], json!("back"));
            assert_eq!(ct["act"], json!("back"));
            assert_eq!(ct["side"], json!("back"));
            assert_eq!(ct["posts"], json!("forward"));
            let other: Value = serde_json::from_str(&relation_templates("other")).unwrap();
            assert_ne!(other["dual"]["id"], templates["dual"]["id"]);
        }

        #[test]
        fn needs_for_ops_uses_prefix_context_and_explicit_enabled_caps() {
            let account = "0190a000-0000-7000-8000-00000000acc1";
            let contains_ty = crate::identity::contains_type_id(account);
            let legacy_row = crate::identity::legacy_contains_id(account, "m1");
            let hlc = |t: u64| format!("{t:012x}-0000-00000001");
            let op = |id: &str, kind: &str, entity: Option<&str>, v: u32, t: u64, payload: Value| -> Value {
                let mut o = json!({
                    "id": id, "kind": kind, "v": v, "scope": format!("account:{account}"),
                    "hlc": hlc(t), "device_at": t as i64, "payload": payload
                });
                if let Some(e) = entity {
                    o["entity_id"] = json!(e);
                }
                o
            };
            let run = |prefix: Value, ops: Value, caps: Value| -> Result<Value, String> {
                let out = needs_for_ops(&prefix.to_string(), &ops.to_string(), &caps.to_string())?;
                serde_json::from_str(&out).map_err(|e| e.to_string())
            };
            let all = json!(["seal1", "ident1", "ident2", "ident4"]);
            let create = op(
                "0190a000-0000-7000-8000-000000000001",
                "relationship.set",
                Some(&legacy_row),
                2,
                1000,
                json!({
                    "form": "v2", "type_id": contains_ty,
                    "ends": [
                        {"role": "from", "kind": "member", "id": "m1"},
                        {"role": "to", "kind": "group", "id": "g1"}
                    ]
                }),
            );
            let sparse = op(
                "0190a000-0000-7000-8000-000000000002",
                "relationship.set",
                Some(&legacy_row),
                2,
                1010,
                json!({"form": "v2", "see": "forward"}),
            );
            assert_eq!(
                run(json!([create.clone()]), json!([sparse.clone()]), all.clone()).unwrap(),
                json!(["ident1"]),
                "prefix context gives the sparse override its type_id"
            );
            assert_eq!(
                run(json!([]), json!([sparse.clone()]), all.clone()).unwrap(),
                json!(["ident4"]),
                "without the prefix a sparse effect fails safe to ident4"
            );
            assert_eq!(
                run(json!([]), json!([sparse.clone(), create.clone()]), all.clone()).unwrap(),
                json!(["ident1"]),
                "out-of-order patches in one array agree"
            );
            assert_eq!(
                run(json!([create.clone()]), json!([sparse]), json!([])).unwrap(),
                json!([]),
                "an older writable server with no capability acknowledgement enables nothing"
            );

            let (dual_id, patches) = crate::identity::template_patches(account, "dual").unwrap();
            let dual1 =
                op("0190a000-0000-7000-8000-000000000011", "reltype.set", Some(&dual_id), 1, 1060, patches[0].clone());
            let dual2 =
                op("0190a000-0000-7000-8000-000000000012", "reltype.set", Some(&dual_id), 2, 1061, patches[1].clone());
            assert_eq!(
                run(json!([]), json!([dual1.clone(), dual2.clone()]), json!(["ident4"])).unwrap(),
                json!(["ident4"])
            );
            assert_eq!(
                run(json!([]), json!([dual1.clone(), dual2]), json!(["seal1", "ident2"])).unwrap(),
                json!([]),
                "filtered enabled caps hide an unsupported capability"
            );
            let lim = op(
                "0190a000-0000-7000-8000-000000000013",
                "pref.set",
                None,
                1,
                1070,
                json!({"device": "", "key": "identity.limit", "value": 4}),
            );
            assert_eq!(run(json!([]), json!([lim.clone()]), json!(["ident1", "ident4"])).unwrap(), json!(["ident1"]));
            assert_eq!(run(json!([]), json!([lim]), json!([])).unwrap(), json!([]));
            assert!(needs_for_ops("not json", "[]", "[]").is_err());
            assert!(needs_for_ops("[]", "not json", "[]").is_err());
            assert!(needs_for_ops("[]", "[]", "\"ident4\"").is_err());
        }
    }
}
