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
use crate::speaker::{self, Options, Speaker};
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

/// JSON facade over [`crate::replica::Replica`].
pub struct JsonReplica(pub crate::replica::Replica);

/// Check before displaying a saved UI projection, including before its ops have been indexed.
pub fn projection_snapshot_compatible(digest_json: &str) -> bool {
    crate::projector::ProjectionDigest::parse_current(digest_json).is_some()
}

fn rand10(bytes: &[u8]) -> Result<[u8; 10], String> {
    bytes.get(..10).and_then(|b| b.try_into().ok()).ok_or_else(|| "need 10 random bytes".to_string())
}

impl JsonReplica {
    pub fn new(device_id: &str, node: u32) -> JsonReplica {
        JsonReplica(crate::replica::Replica::new(device_id, node))
    }

    /// `meta_json` / `hlc_last` may be empty strings when nothing was persisted yet.
    pub fn restore(
        device_id: &str,
        node: u32,
        meta_json: &str,
        ops_json: &str,
        hlc_last: &str,
    ) -> Result<JsonReplica, String> {
        let meta = if meta_json.trim().is_empty() { None } else { Some(parse("meta", meta_json)?) };
        let ops = if ops_json.trim().is_empty() { vec![] } else { parse_ops(ops_json)? };
        let hlc = if hlc_last.is_empty() { None } else { Some(hlc_last.parse().map_err(|e| format!("{e}"))?) };
        Ok(JsonReplica(crate::replica::Replica::restore(device_id, node, meta, ops, hlc)))
    }

    /// Open from a snapshot (see `Replica::begin`): metadata now, ops in slices later.
    pub fn begin(device_id: &str, node: u32, meta_json: &str, hlc_last: &str) -> Result<JsonReplica, String> {
        let meta = if meta_json.trim().is_empty() { None } else { Some(parse("meta", meta_json)?) };
        let hlc = if hlc_last.is_empty() { None } else { Some(hlc_last.parse().map_err(|e| format!("{e}"))?) };
        Ok(JsonReplica(crate::replica::Replica::begin(device_id, node, meta, hlc)))
    }

    /// A slice of persisted ops (JSON array).
    pub fn add_ops(&mut self, ops_json: &str) -> Result<(), String> {
        let ops = parse_ops(ops_json)?;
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
        let ops = parse_ops(ops_json)?;
        Ok(js(&self.0.adopt_local(ops, now)))
    }

    /// The syncing tab's saved op copies (JSON array) and evicted ids (JSON array).
    pub fn absorb(&mut self, ops_json: &str, removed_json: &str) -> Result<(), String> {
        let ops = parse_ops(ops_json)?;
        let removed: Vec<String> = parse("removed ids", removed_json)?;
        self.0.absorb(ops, removed);
        Ok(())
    }

    /// Take over syncing from what the last syncing tab saved (`meta_json`, `hlc_last`: empty
    /// strings when nothing was).
    pub fn reload_meta(&mut self, meta_json: &str, hlc_last: &str, now: i64) -> Result<(), String> {
        let meta = if meta_json.trim().is_empty() { None } else { Some(parse("meta", meta_json)?) };
        let hlc = if hlc_last.is_empty() { None } else { Some(hlc_last.parse().map_err(|e| format!("{e}"))?) };
        self.0.reload_meta(meta, hlc, now);
        Ok(())
    }

    /// Keep only message-family ops written since `window` ms (SYNC §6.5); `None` = everything.
    pub fn set_window(&mut self, window: Option<i64>) {
        self.0.set_window(window);
    }

    pub fn connect(&mut self, clock_json: &str, token: &str) -> Result<String, String> {
        let c: crate::sync::ClockReading = parse("clock", clock_json)?;
        Ok(js(&self.0.connect(c, token)))
    }

    /// Frame in → frames to send (JSON array).
    pub fn on_frame(&mut self, frame_json: &str, now: i64) -> Result<String, String> {
        let f: crate::sync::Frame = parse("frame", frame_json)?;
        Ok(js(&self.0.on_frame(f, now)))
    }

    pub fn disconnect(&mut self) {
        self.0.disconnect();
    }

    /// Frames to send to check every scope again (JSON array; empty unless live).
    pub fn recheck(&self) -> String {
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

    pub fn rejected(&self) -> String {
        js(&self.0.store.rejected)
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
/// from the device's pending plaintext or the op opened with its keys (`ops_reseal_*`; laneB E1
/// fix-r6 item 3).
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
/// value shaped like an envelope and a refilled record a writer would refuse (a binding past a
/// limit, a file key that is not 32 bytes) are `bad_input`. A value nests at most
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
    use std::collections::BTreeMap;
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

/// The file-key rule of §3.6 for one value a caller holds: `""` when `value` (JSON text) can stand at
/// `path`, else its failure code, today `bad_input`. It is [`crate::seal::op::value_problem`], the
/// same function the writer's plan, the opener and the refill use, exposed so the page does not keep
/// a second copy of the rule (laneB E1 fix-r2 F6, D-443).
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
