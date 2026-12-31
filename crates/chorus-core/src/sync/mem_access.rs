//! How the reference server hides a chat from an account (D-453, ACCESS §4.5): the behaviour the real
//! server gets with B2 and B4, for the tests of what a device keeps ([`super::kept`]). Where an op
//! belongs is worked out here by walking up from it, on purpose apart from the device's own rule.

use super::*;

/// Which chats each account can't view.
#[derive(Clone, Debug, Default)]
pub struct Chats {
    /// account → the chats taken from it (the threads below them are away with them).
    taken: BTreeMap<String, BTreeSet<String>>,
    /// account → chat or thread → the last notice of it.
    notices: BTreeMap<String, BTreeMap<String, AccessNotice>>,
    /// The account's own words in a chat it lost still go to it, as today's server does until B4.
    pub own_still_sent: bool,
    /// Per-account channel history floor on re-entry, for the guest simulation.
    pub history_from: BTreeMap<(String, String), i64>,
    /// Name only the chat, not the threads that go or come with it: a device works those out as far as it
    /// holds the messages they hang under.
    pub threads_unnamed: bool,
}

impl MemServer {
    /// Take a chat from an account, or give it back: what its connected devices hear of it, in the
    /// order the server owes them (the notice, then the digest it leads to).
    pub fn set_view(&mut self, account: &str, scope: &str, chat: &str, on: bool, now: i64) -> Vec<(String, Frame)> {
        let space = scope.trim_start_matches("space:").to_string();
        let before = self.away(account);
        let taken = self.chats.taken.entry(account.into()).or_default();
        if on {
            taken.remove(chat)
        } else {
            taken.insert(chat.into())
        };
        let after = self.away(account);
        // the chat, then every thread that went or came with it (ACCESS §4.5: the whole subtree)
        let mut named = vec![chat.to_string()];
        if !self.chats.threads_unnamed {
            named.extend(
                before
                    .iter()
                    .filter(|c| !after.contains(*c))
                    .chain(after.iter().filter(|c| !before.contains(*c)))
                    .filter(|c| *c != chat)
                    .cloned(),
            );
        }
        let last = self.chats.notices.entry(account.into()).or_default();
        let notices: Vec<AccessNotice> = named
            .into_iter()
            .map(|channel| {
                let state = if after.contains(&channel) { GONE } else { "back" }.to_string();
                let since = last.get(&channel).map_or(now, |n| now.max(n.since + 1));
                AccessNotice { channel, space: space.clone(), state, since }
            })
            .collect();
        last.extend(notices.iter().map(|n| (n.channel.clone(), n.clone())));
        let mut out = Vec::new();
        for (device, c) in self.conns.iter().filter(|(_, c)| c.account == account) {
            for AccessNotice { channel, space, state, since } in notices.iter().filter(|_| c.access).cloned() {
                out.push((device.clone(), Frame::Access { channel, space, state, since }));
            }
            if c.scopes.contains(scope) {
                let digest = self.digest_for(account, scope, c.window);
                out.push((device.clone(), Frame::Caught { scope: scope.into(), to: self.max_seq(scope), digest }));
            }
        }
        out
    }

    /// The chats taken from an account.
    pub fn hidden(&self, account: &str) -> BTreeSet<String> {
        self.chats.taken.get(account).cloned().unwrap_or_default()
    }

    /// Every channel and thread an account can't view.
    fn away(&self, account: &str) -> BTreeSet<String> {
        let mut out = self.hidden(account);
        let map = Structure::of(&self.log);
        let made = self.log.iter().filter(|o| o.kind == "channel.create").filter_map(|o| o.entity());
        let below: Vec<String> = made.filter(|c| map.chat_hidden(&out, c)).map(str::to_string).collect();
        out.extend(below);
        out
    }

    /// `welcome.access`: every last notice, or after a restore every chat that is lost now.
    pub(super) fn notices(&self, account: &str, restored: bool) -> Vec<AccessNotice> {
        let all = self.chats.notices.get(account).into_iter().flat_map(|m| m.values());
        all.filter(|n| !restored || n.state == GONE).cloned().collect()
    }

    /// The log is a backup's now, and so are the notices: none is of a thread that the backup lacks, which no
    /// `back` could ever name.
    pub(super) fn notices_restored(&mut self) {
        let made: BTreeSet<&str> =
            self.log.iter().filter(|o| o.kind == "channel.create").filter_map(|o| o.entity()).collect();
        for (account, notices) in &mut self.chats.notices {
            let taken = self.chats.taken.get(account);
            notices.retain(|c, _| made.contains(c.as_str()) || taken.is_some_and(|t| t.contains(c)));
        }
    }

    /// Whether `o` is about a chat `account` can't view, by the chain above it.
    pub fn about_hidden(&self, account: &str, o: &Op) -> bool {
        let hidden = self.hidden(account);
        !hidden.is_empty() && Structure::of(&self.log).above(&hidden, o)
    }

    /// Independent simulator oracle: the full server graph, but only notices this device has read.
    pub fn hidden_by<'a>(
        &'a self,
        gone: &'a BTreeSet<String>,
        pending: impl Iterator<Item = &'a Op>,
    ) -> impl Fn(&Op) -> bool + 'a {
        // A visible local draft can also carry a file, even before it reaches the server.
        let map = Structure::of(self.log.iter().chain(pending));
        move |o| map.above(gone, o)
    }

    /// The ids of the ops `account` is not sent.
    pub fn unseen(&self, account: &str) -> BTreeSet<String> {
        let hidden = self.hidden(account);
        if hidden.is_empty() && self.chats.history_from.is_empty() {
            return BTreeSet::new();
        }
        let map = Structure::of(&self.log);
        let own = |o: &Op| self.chats.own_still_sent && o.account_id.as_deref() == Some(account);
        let before_floor = |o: &Op| {
            text(o, "channel_id").is_some_and(|chat| {
                self.chats
                    .history_from
                    .get(&(account.into(), chat.into()))
                    .is_some_and(|floor| o.received_at.unwrap_or(o.device_at) < *floor)
            })
        };
        self.log
            .iter()
            .filter(|o| before_floor(o) || (!own(o) && map.above(&hidden, o)))
            .map(|o| o.id.clone())
            .collect()
    }

    /// The digest one of `account`'s devices should have of a scope.
    pub fn digest_for(&self, account: &str, scope: &str, window: Option<i64>) -> Digest {
        let unseen = self.unseen(account);
        let seen = self.scope_ops(scope, 0).filter(|o| !outside_window(o, window) && !unseen.contains(&o.id));
        Digest::of(seen.map(|o| o.id.as_str()))
    }

    /// The operator erases an op for good (D-053): its id and place stay, its content goes.
    pub fn purge(&mut self, id: &str) {
        let Some(&at) = self.by_id.get(id) else { return };
        let mut kept = serde_json::json!({"purged": true});
        for key in op::TOMBSTONE_KEYS {
            if let Some(v) = self.log[at].payload.get(*key) {
                kept[*key] = v.clone();
            }
        }
        self.log[at].payload = kept;
    }
}

/// What the log says is where.
#[derive(Default)]
struct Structure<'a> {
    chat_of: HashMap<&'a str, &'a str>,
    parent_of: HashMap<&'a str, &'a str>,
    carriers: HashMap<&'a str, Vec<&'a str>>,
}

fn text<'a>(o: &'a Op, key: &str) -> Option<&'a str> {
    o.payload.get(key).and_then(serde_json::Value::as_str)
}

impl<'a> Structure<'a> {
    fn of(log: impl IntoIterator<Item = &'a Op>) -> Self {
        let mut s = Structure::default();
        for o in log {
            let Some(id) = o.entity() else { continue };
            match o.kind.as_str() {
                "message.send" | "message.forward" => {
                    s.chat_of.extend(text(o, "channel_id").map(|c| (id, c)));
                    for file in o.payload["attachments"].as_array().into_iter().flatten().filter_map(|a| a.as_str()) {
                        s.carriers.entry(file).or_default().push(id);
                    }
                }
                "channel.create" => s.parent_of.extend(text(o, "parent_message_id").map(|m| (id, m))),
                _ => {}
            }
        }
        s
    }

    /// Whether this chat, or one above it, is hidden.
    fn chat_hidden(&self, hidden: &BTreeSet<String>, chat: &str) -> bool {
        let mut chat = chat;
        for _ in 0..1000 {
            if hidden.contains(chat) {
                return true;
            }
            let above = self.parent_of.get(chat).and_then(|m| self.chat_of.get(m));
            let Some(above) = above else { return false };
            chat = above;
        }
        true
    }

    fn above(&self, hidden: &BTreeSet<String>, o: &Op) -> bool {
        if !o.scope.starts_with("space:") {
            return false;
        }
        let message = |m: &str| self.chat_of.get(m).is_some_and(|c| self.chat_hidden(hidden, c));
        if o.kind.starts_with("attachment.") {
            // a file goes with the messages that carry it
            let carriers = o.entity().and_then(|f| self.carriers.get(f));
            return carriers.is_some_and(|all| all.iter().all(|m| message(m)));
        }
        if o.kind.starts_with("channel.") {
            return o.entity().is_some_and(|c| self.chat_hidden(hidden, c))
                || text(o, "parent_message_id").is_some_and(message);
        }
        text(o, "channel_id").is_some_and(|c| self.chat_hidden(hidden, c))
            || op::message_subject(o).is_some_and(message)
    }
}
