//! Who is speaking: sigils, proxy tags, multi-author messages and segments
//! (SPEC.md §5.2, D-007, D-045).
//!
//! `compose` turns what someone typed into the message that gets sent: rich text, the segments
//! (who said which part) and the union of authors.
//!
//! - A leading **annotation** — a run of sigils and/or prefix proxy tags, then whitespace or `=>` —
//!   names the authors. Several = they say it together.
//! - With segments on, a later line starting with an annotation starts a new segment.
//! - Without any annotation, a single PK-style prefix+suffix pair around the whole message
//!   (`[hello]`) picks one author; otherwise the default (speaker chip) is used.
//! - `\` before a line-start sigil keeps it as text.

use serde::{Deserialize, Serialize};

use crate::text::{self, Entity, Resolver, Rich};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyTag {
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
}

/// What the parser needs to know about a member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Speaker {
    pub member_id: String,
    pub sigils: Vec<String>,
    pub proxy_tags: Vec<ProxyTag>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub sigils: bool,
    pub segments: bool,
    pub tags_case_sensitive: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { sigils: true, segments: true, tags_case_sensitive: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// UTF-16 range in the composed text (like entities).
    pub offset: u32,
    pub length: u32,
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Composed {
    pub rich: Rich,
    /// Always ≥ 1 segment. A joint message has exactly one.
    pub segments: Vec<Segment>,
    /// Union of segment authors, in order of first appearance.
    pub authors: Vec<String>,
    /// True if the authors came from an annotation or tag rather than the default.
    pub explicit: bool,
}

struct Matcher<'a> {
    speakers: &'a [Speaker],
    opts: Options,
}

impl Matcher<'_> {
    /// Longest sigil or prefix tag at the start of `s`: (member, bytes consumed, is a tag).
    fn one(&self, s: &str) -> Option<(&str, usize, bool)> {
        let mut best: Option<(&str, usize, bool)> = None;
        for sp in self.speakers {
            if self.opts.sigils {
                for sig in &sp.sigils {
                    if !sig.is_empty() && s.starts_with(sig.as_str()) && best.is_none_or(|b| sig.len() > b.1) {
                        best = Some((&sp.member_id, sig.len(), false));
                    }
                }
            }
            for t in &sp.proxy_tags {
                if t.prefix.is_empty() || !t.suffix.is_empty() {
                    continue; // prefix+suffix pairs only work around a whole message
                }
                if self.starts_with_tag(s, &t.prefix) && best.is_none_or(|b| t.prefix.len() > b.1) {
                    best = Some((&sp.member_id, t.prefix.len(), true));
                }
            }
        }
        best
    }

    fn starts_with_tag(&self, s: &str, tag: &str) -> bool {
        if self.opts.tags_case_sensitive {
            s.starts_with(tag)
        } else {
            s.get(..tag.len()).is_some_and(|h| h.eq_ignore_ascii_case(tag))
        }
    }

    /// A full annotation at the start of a line: authors and the byte index where the body
    /// starts. Requires whitespace, `=>` or end of line after the run.
    fn annotation(&self, line: &str) -> Option<(Vec<String>, usize)> {
        let mut authors: Vec<String> = Vec::new();
        let mut i = 0;
        let mut last_was_tag = false;
        loop {
            let rest = &line[i..];
            let mut hit = self.one(rest).map(|h| (h, 0));
            // after a tag, spaces may separate the next tag or sigil: "k: a: text"
            if hit.is_none() && last_was_tag {
                let trimmed = rest.trim_start_matches([' ', '\t']);
                hit = self.one(trimmed).map(|h| (h, rest.len() - trimmed.len()));
            }
            let Some(((m, n, is_tag), skipped)) = hit else { break };
            if !authors.iter().any(|a| a == m) {
                authors.push(m.to_string());
            }
            i += skipped + n;
            last_was_tag = is_tag;
        }
        if authors.is_empty() {
            return None;
        }
        let rest = &line[i..];
        let body = if let Some(r) = rest.strip_prefix("=>") {
            i + 2 + (r.len() - r.trim_start().len())
        } else if rest.is_empty() {
            i
        } else if rest.starts_with(char::is_whitespace) || line[..i].ends_with(char::is_whitespace) {
            i + (rest.len() - rest.trim_start().len())
        } else if self.ends_with_tag(&line[..i]) {
            // "k:hello" — a PK prefix tag needs no space after it
            i
        } else {
            return None;
        };
        Some((authors, body))
    }

    fn ends_with_tag(&self, head: &str) -> bool {
        self.speakers.iter().flat_map(|s| &s.proxy_tags).any(|t| {
            !t.prefix.is_empty()
                && t.suffix.is_empty()
                && head.len() >= t.prefix.len()
                && head.is_char_boundary(head.len() - t.prefix.len())
                && {
                    let tail = &head[head.len() - t.prefix.len()..];
                    if self.opts.tags_case_sensitive { tail == t.prefix } else { tail.eq_ignore_ascii_case(&t.prefix) }
                }
        })
    }

    fn escaped_sigil(&self, line: &str) -> bool {
        line.strip_prefix('\\').is_some_and(|r| self.one(r).is_some())
    }

    /// PK-style prefix+suffix around the whole message.
    fn pair(&self, s: &str) -> Option<(String, String)> {
        let mut best: Option<(&str, &ProxyTag)> = None;
        for sp in self.speakers {
            for t in &sp.proxy_tags {
                if t.suffix.is_empty() {
                    continue;
                }
                let ok = s.len() >= t.prefix.len() + t.suffix.len()
                    && self.starts_with_tag(s, &t.prefix)
                    && s.is_char_boundary(s.len() - t.suffix.len())
                    && {
                        let tail = &s[s.len() - t.suffix.len()..];
                        if self.opts.tags_case_sensitive {
                            tail == t.suffix
                        } else {
                            tail.eq_ignore_ascii_case(&t.suffix)
                        }
                    };
                let len = t.prefix.len() + t.suffix.len();
                if ok && best.is_none_or(|(_, b)| len > b.prefix.len() + b.suffix.len()) {
                    best = Some((&sp.member_id, t));
                }
            }
        }
        best.map(|(m, t)| (m.to_string(), s[t.prefix.len()..s.len() - t.suffix.len()].trim().to_string()))
    }
}

/// Compose a message from what was typed.
pub fn compose(
    src: &str,
    speakers: &[Speaker],
    opts: Options,
    default_authors: &[String],
    r: &dyn Resolver,
) -> Composed {
    let m = Matcher { speakers, opts };
    // Split into (authors, body markup) segments.
    let mut segs: Vec<(Vec<String>, String)> = Vec::new();
    let mut explicit = false;
    let mut in_fence = false;
    for (n, raw_line) in src.split('\n').enumerate() {
        let mut line = raw_line.to_string();
        let can_annotate = !in_fence && (n == 0 || opts.segments);
        let mut started = false;
        if can_annotate {
            if let Some((authors, body)) = m.annotation(&line) {
                line = line[body..].to_string();
                segs.push((authors, String::new()));
                explicit = true;
                started = true;
            } else if m.escaped_sigil(&line) {
                line.remove(0);
            }
        }
        if !started && segs.is_empty() {
            segs.push((default_authors.to_vec(), String::new()));
        }
        let last = segs.last_mut().unwrap_or_else(|| unreachable!());
        if !started && !(last.1.is_empty() && n == 0) {
            last.1.push('\n');
        }
        last.1.push_str(&line);
        if text::count_fences_str(raw_line) % 2 == 1 {
            in_fence = !in_fence;
        }
    }
    // Suffix pair around the whole message, when nothing else named an author.
    if !explicit
        && segs.len() == 1
        && let Some((member, inner)) = m.pair(src.trim())
    {
        segs = vec![(vec![member], inner)];
        explicit = true;
    }
    // Parse each segment's markup and concatenate.
    let mut rich = Rich::default();
    let mut segments = Vec::new();
    let mut authors: Vec<String> = Vec::new();
    for (i, (who, body)) in segs.iter().enumerate() {
        if i > 0 {
            rich.text.push('\n');
        }
        let offset = text::utf16_len(&rich.text);
        let part = text::parse(body, r);
        rich.entities.extend(part.entities.into_iter().map(|e| Entity { offset: e.offset + offset, ..e }));
        rich.text.push_str(&part.text);
        segments.push(Segment { offset, length: text::utf16_len(&part.text), authors: who.clone() });
        for a in who {
            if !authors.contains(a) {
                authors.push(a.clone());
            }
        }
    }
    text::sort_entities(&mut rich.entities);
    Composed { rich, segments, authors, explicit }
}

// ─── default speaker (SPEC §5.2, D-074) ───────────────────────────────────────

/// A channel's autoproxy mode, set per account (`pref` key `autoproxy:<channel id>`, D-074).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Autoproxy {
    /// Nobody by default: pick in the chip, or use sigils or proxy tags.
    Off,
    /// The primary fronter (else the first member fronting): the default.
    #[default]
    Front,
    /// Whoever the account last spoke as in this channel.
    Latch,
    /// Always one member (the channel's sticky speaker).
    Member,
}

/// Who's fronting, as the composer sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fronter {
    pub member_id: String,
    #[serde(default)]
    pub is_primary: bool,
    /// Legacy layer ID (`front`, `cocon`, `present`); ignored in an explicit eligible pool.
    #[serde(default)]
    pub level: String,
}

/// What [`default_speaker`] looks at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerContext {
    #[serde(default)]
    pub mode: Autoproxy,
    /// The `member` mode's member.
    #[serde(default)]
    pub member: Option<String>,
    /// The account's current front, in fronting order.
    #[serde(default)]
    pub fronting: Vec<Fronter>,
    /// Explicit per-front authorship candidates (D-080), already selected by layer IDs. Some,
    /// including an empty list, uses independent order/primary only, with no legacy level
    /// preference or fallback. None retains the existing Body behavior via `fronting`.
    #[serde(default)]
    pub eligible_fronting: Option<Vec<Fronter>>,
    /// A person account's own member (D-003): always the speaker.
    #[serde(default)]
    pub self_member: Option<String>,
    /// The authors of the account's latest message in the channel (for `latch`).
    #[serde(default)]
    pub last_authors: Vec<String>,
    /// Members that can speak (not deleted); anyone else is skipped.
    pub members: Vec<String>,
}

/// Stage 3 has already applied lineage and selected the layer pool. Keep inferred
/// entries (no layer) and let default_speaker apply the legacy level preference
/// only when the front has no explicit authorship selection.
pub fn counted_authorship(counted: &crate::identity::expand::Counted, front: &str) -> SpeakerContext {
    let candidates = counted
        .present
        .get(front)
        .and_then(|p| p.get("authorship"))
        .into_iter()
        .flatten()
        .map(|e| Fronter {
            member_id: e.member.clone(),
            is_primary: e.primary,
            level: e.layers.first().cloned().unwrap_or_default(),
        })
        .collect();
    if counted.authorship_layers_unset.contains(front) {
        SpeakerContext { fronting: candidates, ..Default::default() }
    } else {
        SpeakerContext { eligible_fronting: Some(candidates), ..Default::default() }
    }
}

/// Who the speaker chip shows before anyone picks (SPEC §5.2), as authors in order; empty =
/// nobody (the composer asks). A person speaks as itself; else `member` → that member,
/// `latch` → who spoke last here, `off` → nobody; and everything that finds nobody falls back to
/// the primary fronter, else the first member fronting (`off` excepted).
pub fn default_speaker(c: &SpeakerContext) -> Vec<String> {
    let alive = |m: &String| c.members.contains(m);
    if let Some(me) = c.self_member.as_ref().filter(|m| alive(m)) {
        return vec![me.clone()];
    }
    match c.mode {
        Autoproxy::Off => return Vec::new(),
        Autoproxy::Member => {
            if let Some(m) = c.member.as_ref().filter(|m| alive(m)) {
                return vec![m.clone()];
            }
        }
        Autoproxy::Latch => {
            let last: Vec<String> = c.last_authors.iter().filter(|m| alive(m)).cloned().collect();
            if !last.is_empty() {
                return last;
            }
        }
        Autoproxy::Front => {}
    }
    let pool = c.eligible_fronting.as_ref().unwrap_or(&c.fronting);
    let fronting = pool.iter().filter(|f| alive(&f.member_id));
    let primary = fronting.clone().find(|f| f.is_primary);
    let first = if c.eligible_fronting.is_some() {
        fronting.clone().next()
    } else {
        fronting.clone().find(|f| f.level == "front").or_else(|| fronting.clone().next())
    };
    primary.or(first).map(|f| vec![f.member_id.clone()]).unwrap_or_default()
}

/// Applies a configured front's authorship pool (`system`, falling back to `body_id`) to `c`.
/// Unavailable/deleted fronts leave `eligible_fronting` as an empty pool so `self_member`, sticky
/// `member`, and `latch` continue to select a speaker while automatic front fallback yields none.
fn context_for_front(
    c: &SpeakerContext,
    system: &crate::front_system::System,
    body_id: &str,
    front_id: Option<&str>,
) -> SpeakerContext {
    let id = front_id.unwrap_or(body_id);
    let resolved = system.resolve();
    let candidates: Vec<_> = resolved
        .get(id)
        .into_iter()
        .flat_map(|f| &f.authorship)
        .filter(|e| e.subject_type == crate::front::SubjectType::Member)
        .map(|e| Fronter { member_id: e.subject_id.clone(), is_primary: e.is_primary, level: e.layer_id.clone() })
        .collect();
    let mut c = c.clone();
    if system.fronts.get(id).is_some_and(|f| f.authorship_layers.is_none()) {
        c.fronting = candidates;
        c.eligible_fronting = None;
    } else {
        c.eligible_fronting = Some(candidates);
    }
    c
}

/// Channel-selected front (Body when absent), using that front's configured authorship layers.
/// Only the supplied sendable members may speak. Explicit member/latch/person behavior remains
/// the same; unavailable/deleted fronts provide no automatic candidates.
pub fn default_speaker_for_front(
    c: &SpeakerContext,
    system: &crate::front_system::System,
    body_id: &str,
    front_id: Option<&str>,
) -> Vec<String> {
    default_speaker(&context_for_front(c, system, body_id, front_id))
}

/// Unified client & core default-speaker choke point (D-443, D-074, D-080, D-103, IDENTITY §4.4):
/// applies the configured front's authorship pool when `system` is present, then runs
/// [`default_speaker_from_choices`] when `choices` is supplied or [`default_speaker_with_lineage`]
/// otherwise. Raw ids in `c`, `system`, and `choices` are read through `lineage` once at `at`.
pub fn default_speaker_for_front_with_lineage(
    c: &SpeakerContext,
    system: Option<&crate::front_system::System>,
    body_id: Option<&str>,
    front_id: Option<&str>,
    lineage: &crate::identity::lineage::Lineage,
    choices: Option<&[String]>,
    at: i64,
) -> Vec<String> {
    let scoped = match (system, body_id) {
        (Some(sys), Some(body)) => context_for_front(c, sys, body, front_id),
        _ => c.clone(),
    };
    match choices {
        Some(list) => default_speaker_from_choices(&scoped, list, lineage, at),
        None => default_speaker_with_lineage(&scoped, lineage, at),
    }
}

/// Recorded member ids read through lineage (`Current` at `at`, IDENTITY §4.4), keeping only the
/// live sendable members in `alive`, in order without repeats.
fn live_heirs(
    lineage: &crate::identity::lineage::Lineage,
    stored: &[String],
    alive: &[String],
    at: i64,
) -> Vec<String> {
    crate::identity::lineage::resolve_current(lineage, stored, at).into_iter().filter(|m| alive.contains(m)).collect()
}

/// [`default_speaker`] with recorded member ids (sticky speaker, latch authors, and fronting
/// entries) read through `lineage` (`Current` at `at`, IDENTITY §4.4): THE default speaker on the
/// server too (D-074, D-103; `access::identity::default_speaker`). A sticky member is one speaker
/// (D-103: the first): if it splits, its first live heir; if it ended, the resolved front.
pub fn default_speaker_with_lineage(
    c: &SpeakerContext,
    lineage: &crate::identity::lineage::Lineage,
    at: i64,
) -> Vec<String> {
    default_speaker_over(c, lineage, at, FrontPool::Recorded)
}

/// What the context's `fronting` / `eligible_fronting` ids are (R2a2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontPool {
    /// As recorded: read through lineage once here.
    Recorded,
    /// Already current: stage 3's purpose pool (IDENTITY §2), read through lineage and widened by
    /// `present` edges. Read again, a swap A ↔ B would map back (I3f r2), so it is taken as is.
    Current,
}

/// [`default_speaker_with_lineage`] with the fronting pool's ids as `pool` says. The sticky member
/// and the latch authors are recorded ids either way and are read through lineage once.
pub fn default_speaker_over(
    c: &SpeakerContext,
    lineage: &crate::identity::lineage::Lineage,
    at: i64,
    pool: FrontPool,
) -> Vec<String> {
    if lineage.remaps.is_empty() {
        return default_speaker(c);
    }
    let alive = |m: &String| c.members.contains(m);
    if let Some(me) = c.self_member.as_ref().filter(|m| alive(m)) {
        return vec![me.clone()];
    }
    match c.mode {
        Autoproxy::Off => return Vec::new(),
        Autoproxy::Member => {
            if let Some(m) = &c.member
                && let Some(first) = live_heirs(lineage, std::slice::from_ref(m), &c.members, at).into_iter().next()
            {
                return vec![first];
            }
        }
        Autoproxy::Latch => {
            let last = live_heirs(lineage, &c.last_authors, &c.members, at);
            if !last.is_empty() {
                return last;
            }
        }
        Autoproxy::Front => {}
    }
    let resolve_pool = |pool: &[Fronter]| -> Vec<Fronter> {
        let mut out: Vec<Fronter> = Vec::new();
        for f in pool {
            for heir in crate::identity::lineage::resolve_current(lineage, std::slice::from_ref(&f.member_id), at) {
                if let Some(existing) = out.iter_mut().find(|e| e.member_id == heir) {
                    existing.is_primary |= f.is_primary;
                } else {
                    out.push(Fronter { member_id: heir, is_primary: f.is_primary, level: f.level.clone() });
                }
            }
        }
        out
    };
    let mut resolved = c.clone();
    resolved.mode = Autoproxy::Front;
    if pool == FrontPool::Recorded {
        resolved.fronting = resolve_pool(&c.fronting);
        resolved.eligible_fronting = c.eligible_fronting.as_ref().map(|p| resolve_pool(p));
    }
    default_speaker(&resolved)
}

/// `members` mode's default (D-103): the first of the room's ordered `choices` that still has a
/// live heir (read through `lineage` once, `Current` at `at`), as that heir alone; a person's own
/// member first, as always; and only once every choice is exhausted, the resolved front, exactly as
/// [`default_speaker_with_lineage`] falls back. The chosen heir is returned, never resolved again,
/// so a swap A ↔ B maps A's choice to B once (I3f r3, Astra r2 2).
pub fn default_speaker_from_choices(
    c: &SpeakerContext,
    choices: &[String],
    lineage: &crate::identity::lineage::Lineage,
    at: i64,
) -> Vec<String> {
    default_speaker_from_choices_over(c, choices, lineage, at, FrontPool::Recorded)
}

/// [`default_speaker_from_choices`] whose exhausted fallback reads the fronting pool as `pool` says
/// ([`default_speaker_over`]).
pub fn default_speaker_from_choices_over(
    c: &SpeakerContext,
    choices: &[String],
    lineage: &crate::identity::lineage::Lineage,
    at: i64,
    pool: FrontPool,
) -> Vec<String> {
    if let Some(me) = c.self_member.as_ref().filter(|m| c.members.contains(m)) {
        return vec![me.clone()];
    }
    for choice in choices {
        let first = if lineage.remaps.is_empty() {
            c.members.contains(choice).then(|| choice.clone())
        } else {
            live_heirs(lineage, std::slice::from_ref(choice), &c.members, at).into_iter().next()
        };
        if let Some(first) = first {
            return vec![first];
        }
    }
    let exhausted = SpeakerContext { mode: Autoproxy::Member, member: None, ..c.clone() };
    default_speaker_over(&exhausted, lineage, at, pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{EntityKind, NoNames};

    fn sp(id: &str, sigils: &[&str], tags: &[(&str, &str)]) -> Speaker {
        Speaker {
            member_id: id.into(),
            sigils: sigils.iter().map(|s| s.to_string()).collect(),
            proxy_tags: tags.iter().map(|(p, s)| ProxyTag { prefix: p.to_string(), suffix: s.to_string() }).collect(),
        }
    }

    fn dir() -> Vec<Speaker> {
        vec![
            sp("sky", &["🌌"], &[("s:", "")]),
            sp("mark", &["🔖"], &[("m:", "")]),
            sp("fire", &["❤️‍🔥"], &[("[", "]")]),
            sp("kai", &["k"], &[("k:", ""), ("", "-k")]),
        ]
    }

    fn c(src: &str) -> Composed {
        compose(src, &dir(), Options::default(), &["def".to_string()], &NoNames)
    }

    fn ids(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn default_speaker() {
        let r = c("hello there");
        assert_eq!(ids(&r.authors), ["def"]);
        assert!(!r.explicit);
        assert_eq!(r.rich.text, "hello there");
    }

    #[test]
    fn joint_sigils() {
        let r = c("🌌🔖❤️‍🔥 we all agree");
        assert_eq!(ids(&r.authors), ["sky", "mark", "fire"]);
        assert_eq!(r.segments.len(), 1);
        assert_eq!(r.rich.text, "we all agree");
    }

    #[test]
    fn sigil_needs_a_separator() {
        let r = c("🌌wow");
        assert_eq!(ids(&r.authors), ["def"]);
        assert_eq!(r.rich.text, "🌌wow");
    }

    #[test]
    fn consecutive_prefix_tags_and_no_space_tag() {
        let r = c("s: m: hi");
        assert_eq!(ids(&r.authors), ["sky", "mark"]);
        assert_eq!(r.rich.text, "hi");
        let r = c("k:hello");
        assert_eq!(ids(&r.authors), ["kai"]);
        assert_eq!(r.rich.text, "hello");
        let r = c("K: case insensitive");
        assert_eq!(ids(&r.authors), ["kai"]);
    }

    #[test]
    fn suffix_pairs() {
        let r = c("[hello]");
        assert_eq!((ids(&r.authors), r.rich.text.as_str()), (vec!["fire"], "hello"));
        let r = c("hello -k");
        assert_eq!((ids(&r.authors), r.rich.text.as_str()), (vec!["kai"], "hello"));
    }

    #[test]
    fn segments_with_arrow_and_continuation() {
        let r = c("🌌 I think we should go\n🔖❤️‍🔥=> we don't\nand this line is still ours");
        assert_eq!(r.segments.len(), 2);
        assert_eq!(ids(&r.segments[0].authors), ["sky"]);
        assert_eq!(ids(&r.segments[1].authors), ["mark", "fire"]);
        assert_eq!(r.rich.text, "I think we should go\nwe don't\nand this line is still ours");
        let s1 = &r.segments[1];
        assert_eq!(text::utf16_slice(&r.rich.text, s1.offset, s1.length), "we don't\nand this line is still ours");
        assert_eq!(ids(&r.authors), ["sky", "mark", "fire"]);
    }

    #[test]
    fn first_line_unannotated_uses_default_then_segment() {
        let r = c("hi\n🌌 hello");
        assert_eq!(r.segments.len(), 2);
        assert_eq!(ids(&r.segments[0].authors), ["def"]);
        assert_eq!(ids(&r.segments[1].authors), ["sky"]);
    }

    #[test]
    fn segments_off_keeps_lines() {
        let o = Options { segments: false, ..Options::default() };
        let r = compose("🌌 a\n🔖 b", &dir(), o, &[], &NoNames);
        assert_eq!(r.segments.len(), 1);
        assert_eq!(r.rich.text, "a\n🔖 b");
    }

    #[test]
    fn escaped_sigil_and_fenced_lines() {
        let r = c("\\🌌 not an annotation");
        assert_eq!(ids(&r.authors), ["def"]);
        assert_eq!(r.rich.text, "🌌 not an annotation");
        let r = c("🌌 code:\n```\n🔖 inside\n```");
        assert_eq!(r.segments.len(), 1);
        assert!(r.rich.text.contains("🔖 inside"));
    }

    #[test]
    fn entities_are_shifted_per_segment() {
        let r = c("🌌 **a**\n🔖 *b*");
        assert_eq!(r.rich.text, "a\nb");
        assert_eq!(r.rich.entities.len(), 2);
        assert_eq!((r.rich.entities[1].kind.clone(), r.rich.entities[1].offset), (EntityKind::Italic, 2));
    }

    #[test]
    fn longest_sigil_wins() {
        let d = vec![sp("a", &["❤️"], &[]), sp("b", &["❤️‍🔥"], &[])];
        let r = compose("❤️‍🔥 hot", &d, Options::default(), &[], &NoNames);
        assert_eq!(ids(&r.authors), ["b"]);
    }

    #[test]
    fn default_speaker_follows_the_channels_autoproxy() {
        let f = |m: &str, primary: bool, level: &str| Fronter {
            member_id: m.into(),
            is_primary: primary,
            level: level.into(),
        };
        let members: Vec<String> = ["kai", "rin", "june", "self"].iter().map(|s| s.to_string()).collect();
        let base = SpeakerContext {
            fronting: vec![f("rin", false, "cocon"), f("kai", false, "front"), f("june", true, "front")],
            members: members.clone(),
            ..Default::default()
        };
        let who = |c: &SpeakerContext| super::default_speaker(c);
        assert_eq!(who(&base), vec!["june"], "front (the default): the primary fronter");
        let no_primary =
            SpeakerContext { fronting: vec![f("rin", false, "cocon"), f("kai", false, "front")], ..base.clone() };
        assert_eq!(who(&no_primary), vec!["kai"], "else the first one fronting, not a co-con");
        assert_eq!(who(&SpeakerContext { mode: Autoproxy::Off, ..base.clone() }), Vec::<String>::new());
        let member = SpeakerContext { mode: Autoproxy::Member, member: Some("rin".into()), ..base.clone() };
        assert_eq!(who(&member), vec!["rin"]);
        let gone = SpeakerContext { member: Some("deleted".into()), ..member };
        assert_eq!(who(&gone), vec!["june"], "a sticky member that's gone falls back to the front");
        let latch =
            SpeakerContext { mode: Autoproxy::Latch, last_authors: vec!["kai".into(), "rin".into()], ..base.clone() };
        assert_eq!(who(&latch), vec!["kai", "rin"], "the last message's authors, together");
        assert_eq!(who(&SpeakerContext { last_authors: vec![], ..latch }), vec!["june"]);
        let person = SpeakerContext { self_member: Some("self".into()), mode: Autoproxy::Off, ..base };
        assert_eq!(who(&person), vec!["self"], "a person always speaks as itself");
    }

    #[test]
    fn independent_candidate_order_does_not_prefer_a_default_named_layer() {
        let f =
            |member: &str, layer: &str| Fronter { member_id: member.into(), level: layer.into(), is_primary: false };
        let base = SpeakerContext {
            fronting: vec![f("old", "front")],
            eligible_fronting: Some(vec![f("custom", "quiet"), f("default", "front")]),
            members: vec!["old".into(), "custom".into(), "default".into()],
            ..Default::default()
        };
        assert_eq!(super::default_speaker(&base), vec!["custom"]);
        assert!(super::default_speaker(&SpeakerContext { eligible_fronting: Some(vec![]), ..base.clone() }).is_empty());
        let mut primary = base.clone();
        primary.eligible_fronting.as_mut().unwrap()[1].is_primary = true;
        assert_eq!(super::default_speaker(&primary), vec!["default"]);
        let mut restricted = base;
        restricted.members.retain(|m| m != "custom");
        assert_eq!(super::default_speaker(&restricted), vec!["default"]);
    }

    #[test]
    fn selected_front_uses_its_own_purposes_and_preserves_legacy_fallbacks() {
        use crate::front::{Entry, Level, SubjectType};
        use crate::front_system::{Front, Presence, System};
        let p = |id: &str, layer: &str| Presence {
            subject_type: SubjectType::Member,
            subject_id: id.into(),
            layer_id: layer.into(),
            is_primary: false,
        };
        let mut system = System::legacy("body", vec![p("gone", "front"), p("co", "cocon"), p("present", "present")]);
        let mut chorus = Front::new("chorus".into(), "Chorus".into());
        chorus.authorship_layers = Some(crate::map::Set::from(["quiet".into(), "front".into()]));
        chorus.set_presence(vec![p("custom", "quiet"), p("co", "front")]);
        system.fronts.insert("chorus".into(), chorus);
        let c = SpeakerContext { members: vec!["co".into(), "present".into(), "custom".into()], ..Default::default() };
        assert_eq!(
            default_speaker_for_front(&c, &system, "body", None),
            vec!["co"],
            "deleted front member still falls back as before"
        );
        assert_eq!(default_speaker_for_front(&c, &system, "body", Some("chorus")), vec!["custom"]);
        system.fronts.get_mut("chorus").unwrap().deleted = true;
        assert!(default_speaker_for_front(&c, &system, "body", Some("chorus")).is_empty());
        assert!(default_speaker_for_front(&c, &system, "body", Some("missing")).is_empty());
        let c = SpeakerContext { mode: Autoproxy::Member, member: Some("present".into()), ..c };
        assert_eq!(default_speaker_for_front(&c, &system, "body", Some("missing")), vec!["present"]);
        // The original unconfigured three-layer inputs retain precisely the original rule.
        for level in [Level::Front, Level::Cocon, Level::Present] {
            let entries =
                [Entry { subject_type: SubjectType::Member, subject_id: "co".into(), level, is_primary: false }];
            let system = System::legacy("body", entries.iter().map(|e| p(&e.subject_id, e.level.as_str())).collect());
            let old = SpeakerContext {
                fronting: vec![Fronter { member_id: "co".into(), level: level.as_str().into(), is_primary: false }],
                members: c.members.clone(),
                ..Default::default()
            };
            assert_eq!(default_speaker_for_front(&old, &system, "body", None), super::default_speaker(&old));
        }
    }

    #[test]
    fn default_speaker_and_sticky_speakers_follow_lineage() {
        use crate::identity::lineage::{Lineage, Remap, RemapEntry, RemapMode, RemapScope};

        let remap = |id: &str, eff: i64, until: Option<i64>, reversed: bool, entries: Vec<RemapEntry>| Remap {
            id: id.into(),
            effective_at: eff,
            until_at: until,
            scope: RemapScope::Partial,
            entries,
            reversed,
            ..Default::default()
        };
        let entry = |id: &str, from: &[&str], to: &[&str], mode: RemapMode| RemapEntry {
            id: id.into(),
            from: from.iter().map(|s| (*s).into()).collect(),
            to: to.iter().map(|s| (*s).into()).collect(),
            mode,
            ..Default::default()
        };
        let lineage = Lineage {
            remaps: vec![
                remap(
                    "r1",
                    100,
                    None,
                    false,
                    vec![
                        entry("e1", &["wren"], &["ember"], RemapMode::Replaced),
                        entry("e2", &["moss"], &["fern", "ivy"], RemapMode::Replaced),
                        entry("e3", &["gone"], &[], RemapMode::Ended),
                    ],
                ),
                remap("r2", 100, Some(200), false, vec![entry("e4", &["temp"], &["standin"], RemapMode::Replaced)]),
            ],
        };
        let alive: Vec<String> = ["wren", "ember", "moss", "fern", "ivy", "gone", "temp", "standin", "front_m"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let f = |m: &str| Fronter { member_id: m.into(), is_primary: true, level: "front".into() };

        // Sticky speaker replaced -> heir inherits
        let c = SpeakerContext {
            mode: Autoproxy::Member,
            member: Some("wren".into()),
            fronting: vec![f("front_m")],
            members: alive.clone(),
            ..Default::default()
        };
        assert_eq!(default_speaker_with_lineage(&c, &lineage, 150), vec!["ember"]);
        assert_eq!(default_speaker_with_lineage(&c, &lineage, 50), vec!["wren"], "before effective_at");

        // Split sticky speaker -> its first live heir only (D-103: one default speaker)
        assert_eq!(live_heirs(&lineage, &["moss".into()], &alive, 150), vec!["fern", "ivy"]);
        let split_c = SpeakerContext { member: Some("moss".into()), ..c.clone() };
        assert_eq!(default_speaker_with_lineage(&split_c, &lineage, 150), vec!["fern"]);
        let fern_gone: Vec<String> = alive.iter().filter(|m| *m != "fern").cloned().collect();
        let split_c2 = SpeakerContext { members: fern_gone, ..split_c.clone() };
        assert_eq!(default_speaker_with_lineage(&split_c2, &lineage, 150), vec!["ivy"], "first live heir");

        // Ended sticky speaker -> falls back to resolved front
        let ended_c = SpeakerContext { member: Some("gone".into()), fronting: vec![f("wren")], ..c.clone() };
        assert_eq!(default_speaker_with_lineage(&ended_c, &lineage, 150), vec!["ember"]);

        // Bounded sticky speaker expires at until_at
        let bounded_c = SpeakerContext { member: Some("temp".into()), ..c };
        assert_eq!(default_speaker_with_lineage(&bounded_c, &lineage, 150), vec!["standin"]);
        assert_eq!(default_speaker_with_lineage(&bounded_c, &lineage, 250), vec!["temp"]);

        // Unified entry with missing configured front still honors choices, self, and sticky member (Fox M1)
        let sys = crate::front_system::System::default();
        assert_eq!(
            default_speaker_for_front_with_lineage(
                &SpeakerContext { members: alive.clone(), ..Default::default() },
                Some(&sys),
                Some("body"),
                Some("missing_front"),
                &lineage,
                Some(&["gone".into(), "moss".into()]),
                150,
            ),
            vec!["fern"]
        );
        assert_eq!(
            default_speaker_for_front_with_lineage(
                &SpeakerContext {
                    mode: Autoproxy::Member,
                    member: Some("wren".into()),
                    members: alive.clone(),
                    ..Default::default()
                },
                Some(&sys),
                Some("body"),
                Some("missing_front"),
                &lineage,
                None,
                150,
            ),
            vec!["ember"]
        );
        assert_eq!(
            default_speaker_for_front_with_lineage(
                &SpeakerContext { self_member: Some("ember".into()), members: alive, ..Default::default() },
                Some(&sys),
                Some("body"),
                Some("missing_front"),
                &lineage,
                None,
                150,
            ),
            vec!["ember"]
        );
    }
}
