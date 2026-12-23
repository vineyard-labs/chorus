//! Owner copy for IDENTITY_STEP2 §6.3. Substitute vocabulary before inserting user names.
use super::*;
pub type Words = BTreeMap<String, String>;

pub struct Copy<'a> {
    pub names: &'a Words,
    pub terms: &'a Words,
}
impl Copy<'_> {
    pub fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.names.get(id).map_or(id, String::as_str)
    }
    pub fn term<'a>(&'a self, id: &'a str) -> &'a str {
        self.terms.get(id).map_or(id, String::as_str)
    }
    pub fn scopes(&self, scopes: &[ShowScope]) -> String {
        let mut parts = vec![];
        if scopes.contains(&ShowScope::Fronts) {
            parts.push(format!("on your {} card", self.term("front")));
        }
        if scopes.contains(&ShowScope::Lists) {
            parts.push(format!("in your {} lists", self.term("member")));
        }
        parts.join(" and ")
    }
    pub fn footer(&self, others: bool) -> String {
        let system = self.term("system");
        if others {
            format!(
                "Access and presence effects apply inside your {system} only. Shared relationships may hide one end from friends at your next normal reveal."
            )
        } else {
            format!(
                "Effects apply inside your {system} only. Friends never see private relationships or hidden {}s.",
                self.term("member")
            )
        }
    }
    pub fn sentences(&self, ty: &RelType, e: &Effects, from: &str, to: &str) -> Vec<String> {
        let mut lines = vec![];
        let fronting = self.term("fronting");
        let front = self.term("front");
        let label = self.name(&ty.id);
        for (a, b, forward) in [(from, to, true), (to, from, false)] {
            let on = |d: Directed| {
                if ty.directional { d.in_direction(forward) == Some(true) } else { d.forward.or(d.back) == Some(true) }
            };
            if e.see.is_some_and(on) {
                lines.push(format!("{a} sees {b}'s private chats while {a} is here."));
            }
            if e.act.is_some_and(on) {
                lines.push(format!("{a} can speak in private chats kept to {b}."));
            }
            if e.see_messages.is_some_and(on) {
                lines.push(format!("{a} can read messages restricted to {b} while {a} is {fronting} or co-conscious."));
            }
            if let Some(PresentValue::ByPurpose(map)) = &e.present {
                let purposes = purposes(|p| map.get(p).copied().is_some_and(on));
                if !purposes.is_empty() {
                    lines.push(format!("When {b} counts for {purposes}, {a} counts too."));
                }
            }
            if forward {
                if let Some(OneShown::In(scopes)) = &e.one_shown
                    && !scopes.is_empty()
                {
                    let mut s = self.scopes(scopes);
                    if scopes.contains(&ShowScope::Others) {
                        if !s.is_empty() {
                            s.push_str(", and ");
                        }
                        s.push_str("to friends at your next normal reveal (if shared)");
                    }
                    lines.push(format!("Only one of them shows at a time {s}."));
                }
                if e.inseparable == Some(true) {
                    lines.push("Excluding one from a chat also excludes the other.".into());
                }
            }
            if e.shown.is_some_and(on) {
                lines.push(format!("{a} shows as {fronting} with {b} on your own screens."));
            }
            if e.side.is_some_and(on) {
                lines.push(format!("{a}'s messages sit on your side when {b} is speaking."));
            }
            if e.listed.is_some_and(on) {
                lines.push(format!("{a} is listed as \"{label}\" on {b}'s profile and {front} card."));
            }
            if e.posts.is_some_and(on) {
                lines.push(format!("{a}'s profile lists {b}'s posts on your devices."));
            }
        }
        if lines.is_empty() {
            lines.push(format!("Name only. Adding this relationship won't change who sees, speaks or {front}s."));
        }
        lines
    }
    pub fn chats(&self, ids: &[String], dm: bool) -> String {
        let n = ids.len();
        let mut names: Vec<_> = ids.iter().take(2).map(|id| self.name(id).to_owned()).collect();
        if n > 2 {
            names.push(format!("+{} more", n - 2));
        }
        let noun = if dm { "private DM" } else { "chat" };
        let plural = if n == 1 { "" } else { "s" };
        let list = names.join(", ");
        if dm {
            format!("{n} {noun}{plural} ({list})")
        } else if n == 0 {
            String::new()
        } else {
            format!(" ({n} {noun}{plural}: {list})")
        }
    }
}
pub(super) fn purposes(has: impl Fn(&str) -> bool) -> String {
    let mut parts: Vec<_> = [
        ("mentions", "@front"),
        ("reading", "reads"),
        ("chat_alerts", "chat alerts"),
        ("access", "access"),
        ("authorship", "authorship"),
    ]
    .into_iter()
    .filter_map(|(p, s)| has(p).then_some(s))
    .collect();
    let Some(last) = parts.pop() else { return String::new() };
    if parts.is_empty() { last.into() } else { format!("{} or {last}", parts.join(", ")) }
}
