//! JSON-in / JSON-out entry points shared by the FFI (Android, UniFFI) and wasm (web) wrappers.
//!
//! Every function takes and returns plain strings so both bindings stay one-liners and the
//! wire shapes are exactly the documented JSON (DATA_MODEL.md). Errors are `Err(String)` with a
//! human-readable message (feed errors are JSON `{pos, message}` for the editor).

use std::collections::BTreeMap;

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
    let v: Value = serde_json::from_str(s).map_err(|e| format!("bad {what} JSON: {e}"))?;
    serde_json::from_value(v).map_err(|e| format!("bad {what} JSON: {e}"))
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
    let mut counts: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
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
    let mut keys = std::collections::BTreeSet::new();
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
pub struct JsonReplica(pub crate::replica::Replica, Stream);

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
        JsonReplica(replica, Stream::default())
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replica::Replica;
    use crate::sync::{AckError, ClientStore, Digest, Read, Stamp};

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
}
