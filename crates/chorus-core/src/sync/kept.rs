//! Chats this account lost sight of (D-453, SYNC §6.5 "A lost chat"): what the device holds of one is
//! kept and hidden, never deleted, until the server says the chat is back and sends it again.
//!
//! - **Which chats.** The server's notices ([`AccessNotice`], in `welcome` and live), saved with the
//!   metadata ([`MemStore::access`]). The newest `since` of a chat counts, in whatever order they come.
//! - **Which ops.** [`Lost`]: everything about a lost chat, its messages and their files, and every
//!   thread under them at any depth.
//! - **Where.** [`MemStore::kept`], apart from [`MemStore::ops`], so no reader of stored ops (the
//!   projection, search, unread counts, digests, a sweep, a lost scope) can meet one. On the disk a
//!   kept row is an ordinary row with its `seq` negated: rows and metadata go in the save they always
//!   went in, and nothing is added to either host's storage. `0` says that the server was restored
//!   meanwhile, so it may not have the op any more. A kept row with a real `seq` is one the server
//!   still sends (one's own words, from a server that does not hide those yet): hidden, but counted.
//! - **How one comes back.** Only as the server's own copy: a kept body is never put back into view by
//!   itself, so what was erased meanwhile stays erased. Omission from a repair leaves the row hidden.
//!   After a restore the server may lack it: this account's own
//!   goes to it as a restore copy, and another account's stays hidden here ([`MemStore::let_go_of_kept`]).

use super::*;
use serde_json::Value;

/// The capability of a device that keeps and hides a chat it lost, and says so (D-453): the server
/// sends `access` notices only to a device that stated it. Both hosts do, behind a fence an older app's storage refuses.
pub const CAP_ACCESS1: &str = "access1";

/// [`AccessNotice::state`]: the account may no longer view the chat.
pub const GONE: &str = "gone";

/// "This account can (no longer) view this chat, since then" (ACCESS §4.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessNotice {
    /// A channel or a thread. Threads under a lost chat are lost with it, named or not.
    pub channel: String,
    pub space: String,
    /// `gone` or `back`.
    pub state: String,
    pub since: i64,
}

impl AccessNotice {
    fn valid(&self) -> bool {
        self.since > 0
            && !self.channel.trim().is_empty()
            && !self.space.trim().is_empty()
            && matches!(self.state.as_str(), GONE | "back")
    }
}

/// `hello.known_channels`: space → channel or thread → the ids of the `channel.create` ops this device
/// holds of it. Such an id is the proof that this account could view the chat: it is random, and the server
/// sends it only with the chat. So the server may say of a proven chat whether it still has it, which is
/// what tells a chat that was taken away from one that a restored backup lacks. Empty: no proof held.
pub type KnownChannels = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// `welcome.access`, as it came: read when it is used. (Read and written as a [`Value`], whose code every
/// client has already: a derive of the list cost the web core more than all the rules below.)
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccessNotices(Value);

impl From<Vec<AccessNotice>> for AccessNotices {
    fn from(list: Vec<AccessNotice>) -> Self {
        let one = |n: AccessNotice| serde_json::json!({"channel": n.channel, "space": n.space, "state": n.state, "since": n.since});
        AccessNotices(if list.is_empty() { Value::Null } else { list.into_iter().map(one).collect() })
    }
}

impl AccessNotices {
    pub fn is_empty(&self) -> bool {
        self.0.is_null()
    }

    /// The notices that say everything one must; any other is not one.
    pub fn list(&self) -> Vec<AccessNotice> {
        let mut out = Vec::new();
        for n in self.0.as_array().into_iter().flatten() {
            let text = |key: &str| n.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
            let since = n.get("since").and_then(Value::as_i64).unwrap_or(0);
            let n = AccessNotice { channel: text("channel"), space: text("space"), state: text("state"), since };
            if n.valid() {
                out.push(n);
            }
        }
        out
    }
}

/// What belongs to the lost chats, to place an op without walking the log.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lost {
    /// Channels and threads. Apart from `items`: a thread may have its parent message's id.
    channels: BTreeSet<String>,
    /// Their messages, and the files those carry.
    items: BTreeSet<String>,
    /// The files that messages in view carry: never lost, whatever else carries them.
    shown: BTreeSet<String>,
    /// It changed since the view was last brought up to date ([`MemStore::touch_unsent`]).
    changed: bool,
    /// An op came that changes whether others, held already, are lost ([`MemStore::look_again`]).
    late: bool,
    /// Recomputed at the projection boundary when links change. A server may still
    /// send the account's own unplaced rows, which count in the digest but cannot show.
    uncertain: BTreeSet<String>,
}

fn sends(o: &Op) -> bool {
    matches!(o.kind.as_str(), "message.send" | "message.forward")
}

/// The chat and the message an op is about, as far as it names them: a thread hangs under its parent message.
fn about(o: &Op) -> (Option<&str>, Option<&str>) {
    let key = |key: &str| o.payload.get(key).and_then(Value::as_str);
    if o.kind.starts_with("channel.") {
        (o.entity(), key("parent_message_id"))
    } else {
        (key("channel_id"), op::message_subject(o))
    }
}

fn confirmed(r: &Record) -> bool {
    r.seq.is_some_and(|s| s > 0)
}

/// The ids of the rows `want` picks. (One walk for every caller, and `dyn`: each its own cost the web core
/// 300 bytes.)
pub(super) fn pick(rows: &BTreeMap<String, Record>, want: &dyn Fn(&Record) -> bool) -> Vec<String> {
    rows.values().filter(|r| want(r)).map(|r| r.id.clone()).collect()
}

impl Lost {
    /// Whether `o` is about a lost chat.
    pub(crate) fn has(&self, o: &Op) -> bool {
        if (self.channels.is_empty() && self.items.is_empty()) || !o.scope.starts_with("space:") {
            return false;
        }
        let named = |set: &BTreeSet<String>, id: Option<&str>| id.is_some_and(|id| set.contains(id));
        if o.kind.starts_with("attachment.") {
            return self.carried(o) && !named(&self.shown, o.entity());
        }
        let (chat, message) = about(o);
        named(&self.channels, chat) || named(&self.items, message)
    }

    /// Whether `o` is of a file that a lost message carries, whatever else does.
    fn carried(&self, o: &Op) -> bool {
        o.kind.starts_with("attachment.") && o.entity().is_some_and(|id| self.items.contains(id))
    }

    /// Remember what a lost op makes, so that what names it is lost too. Whether that was news.
    fn grow(&mut self, o: &Op) -> bool {
        let set = match o.kind.as_str() {
            "channel.create" => &mut self.channels,
            _ if sends(o) => &mut self.items,
            _ => return false,
        };
        let news = o.entity().is_some_and(|id| set.insert(id.into()));
        self.late |= news;
        news
    }

    /// Everything of `rows` that hangs under what is lost.
    fn reach(&mut self, rows: &[&Record]) {
        // one more round for every level of threads
        let mut news = true;
        while news {
            news = false;
            for r in rows {
                news |= self.has(r) && self.grow(r);
            }
        }
        for r in rows {
            self.files(r);
        }
    }

    /// Remember the files of a message, by whether it is lost or in view.
    fn files(&mut self, o: &Op) {
        if !sends(o) {
            return;
        }
        let lost = self.has(o);
        let ids = o.payload.get("attachments").and_then(Value::as_array);
        for id in ids.into_iter().flatten().filter_map(Value::as_str) {
            let news = if lost { self.items.insert(id.into()) } else { self.shown.insert(id.into()) };
            self.changed |= news;
            // (one that is shown now may be hidden with a lost message)
            self.late |= news && (lost || self.items.contains(id));
        }
    }
}

impl MemStore {
    /// The digest of the rows the server counts for this device, hidden ones it still sends included; of
    /// those in `keep` only, if given.
    pub(super) fn fold(&self, scope: &str, keep: Option<&BTreeSet<String>>) -> Digest {
        let mut d = Digest::default();
        for rows in [&self.ops, &self.kept] {
            for r in rows.values() {
                if confirmed(r) && r.scope == scope && keep.is_none_or(|k| k.contains(&r.id)) {
                    d.add(&r.id);
                }
            }
        }
        d
    }

    /// The rows this device can't tell the chat of, while a chat is lost: they may be of that one. About a
    /// message or a chat it does not hold (a window leaves such behind, and one's own words from another
    /// device can come without what they answer), what hangs under those, or a file no message carries.
    fn unplaced(&self) -> BTreeSet<String> {
        let mut far = Lost::default();
        if self.lost.channels.is_empty() {
            return BTreeSet::new();
        }
        let rows: Vec<&Record> =
            self.ops.values().chain(self.kept.values()).filter(|r| r.scope.starts_with("space:")).collect();
        let made = |r: &&&Record| sends(r) || r.kind == "channel.create";
        let held: BTreeSet<(bool, &str)> =
            rows.iter().filter(made).filter_map(|r| Some((sends(r), r.entity()?))).collect();
        for r in &rows {
            let (chat, message) = about(r);
            far.channels.extend(chat.filter(|c| !held.contains(&(false, *c))).map(String::from));
            far.items.extend(message.filter(|m| !held.contains(&(true, *m))).map(String::from));
        }
        far.reach(&rows);
        // Only a placed, readable carrier can make a file readable. A refused draft or a
        // hidden restore copy alongside the lost message cannot vouch for the file.
        far.shown.clear();
        for r in self.ops.values().filter(|r| sends(r) && !self.lost.has(r) && self.admits_placed(r, Read::Content)) {
            far.files(r);
        }
        let far = |r: &&&Record| {
            if r.kind.starts_with("attachment.") {
                return r.entity().is_some_and(|f| !far.shown.contains(f));
            }
            far.has(r)
        };
        rows.iter().filter(far).map(|r| r.id.clone()).collect()
    }

    /// [`ClientStore::keep_scope`]: keep confirmed/restoring ops of a lost `space:` scope hidden
    /// instead of forgetting them when the server has no notice row (e.g. a backup predating a
    /// grant, or a pre-notice upgrade while this device was offline).
    pub(super) fn keep_scope_hidden(&mut self, scope: &str, factor: i64) {
        if !scope.starts_with("space:") {
            return;
        }
        self.look_again();
        let ids = pick(&self.ops, &|r| r.scope == scope && (r.seq.is_some() || self.is_restoring(&r.id)));
        for id in ids {
            self.restoring.remove(&id);
            self.rejected.remove(&id);
            self.awaiting_canonical.remove(&id);
            self.hide(id, factor);
        }
    }

    /// [`ClientStore::keep_omitted_channels`]: keep confirmed ops of whole channels omitted from a
    /// repair of `scope` hidden instead of sweeping them (e.g. a channel loss that predated the
    /// server's notice log while this device was offline). Single-message omissions inside a still-
    /// delivered channel are left to [`Self::evict_all_but`].
    pub(super) fn keep_omitted_channels_hidden(&mut self, scope: &str, keep: &BTreeSet<String>) {
        if !scope.starts_with("space:") {
            return;
        }
        self.look_again();
        let mut lost = Lost::default();
        for r in self.ops.values() {
            if r.scope == scope
                && r.kind == "channel.create"
                && r.seq.is_some()
                && !keep.contains(&r.id)
                && let Some(ch) = r.entity()
            {
                lost.channels.insert(ch.to_string());
            }
        }
        if lost.channels.is_empty() {
            return;
        }
        let rows: Vec<&Record> = self.ops.values().chain(self.kept.values()).collect();
        lost.reach(&rows);
        let ids = pick(&self.ops, &|r| {
            r.scope == scope && r.seq.is_some() && !keep.contains(&r.id) && !self.is_restoring(&r.id) && lost.has(r)
        });
        for id in ids {
            self.awaiting_canonical.remove(&id);
            self.hide(id, -1);
        }
    }

    /// [`ClientStore::evict`]: the server does not send these. One that may be of a lost chat is hidden too.
    pub(super) fn evict_all_but(&mut self, scope: &str, keep: &BTreeSet<String>) {
        self.look_again();
        let gone = |r: &Record| r.scope == scope && !keep.contains(&r.id);
        for id in self.unplaced() {
            if self.ops.get(&id).is_some_and(|r| r.seq.is_some() && gone(r)) {
                self.hide(id, -1);
            }
        }
        self.sweep(&gone);
    }

    /// The server does not count the confirmed rows `gone` picks: those in view are swept, except what is
    /// being restored, and hidden ones stay, counted no more. So does a file that a lost message carries too:
    /// the message that kept it in view may be going with it.
    pub(super) fn sweep(&mut self, gone: &dyn Fn(&Record) -> bool) {
        self.look_again();
        for id in pick(&self.ops, &|r| r.seq.is_some() && gone(r) && !self.is_restoring(&r.id)) {
            if self.ops.get(&id).is_some_and(|r| self.lost.carried(r)) {
                self.hide(id, -1);
            } else {
                self.remove_row(id);
            }
            self.lost.late = !self.lost.channels.is_empty();
        }
        self.renumber(&|r| if confirmed(r) && gone(r) { -1 } else { 1 });
    }

    /// Multiply the `seq` of the kept rows (see the module's head).
    pub(super) fn renumber(&mut self, factor: &dyn Fn(&Record) -> i64) {
        for r in self.kept.values_mut() {
            let seq = r.seq.map(|s| s * factor(r));
            if r.seq != seq {
                r.set_local_seq(seq);
                self.dirty.insert(r.id.clone());
            }
        }
    }

    /// Where a row goes that comes in: a kept one from the disk, or a confirmed one of a lost chat,
    /// is hidden (`None`); any other is handed back to go into [`MemStore::ops`].
    pub(super) fn keep_if_lost(&mut self, record: Record) -> Option<Record> {
        let lost = self.lost.has(&record);
        if lost {
            self.lost.grow(&record);
        }
        if !self.lost.channels.is_empty() {
            self.lost.files(&record);
        }
        if record.seq.is_none_or(|s| s > 0 && !lost) {
            self.kept.remove(&record.id);
            return Some(record);
        }
        self.ops.remove(&record.id);
        self.kept.insert(record.id.clone(), record);
        None
    }

    /// Hide a row that is in view, with its `seq` multiplied.
    pub(super) fn hide(&mut self, id: String, factor: i64) {
        let Some(mut r) = self.ops.remove(&id) else { return };
        r.set_local_seq(Some(r.seq.unwrap_or(0) * factor));
        self.put_row(r);
        self.dirty.insert(id.clone());
        self.touched.insert(id);
        self.meta_dirty = true;
    }

    /// Find again what is lost, and take it out of `ops`. `factor` is what the `seq` of one that goes
    /// becomes: `1` the server still counts it (a start), `-1` it does not, `0` it may not have it. A row
    /// that is not lost any more stays hidden until the server sends its copy, one it counted all along
    /// too: it may have been erased meanwhile. Only a file that a message in view carries now shows at once,
    /// if the server counted it all along (`1`: no check need follow).
    pub(crate) fn hide_lost(&mut self, factor: i64) {
        let mut lost = Lost { changed: true, ..Lost::default() };
        for (chat, since) in &self.access {
            if *since > 0 {
                lost.channels.insert(chat.clone());
            }
        }
        if lost.channels.is_empty() && self.lost.channels.is_empty() {
            return;
        }
        let rows: Vec<&Record> = self.ops.values().chain(self.kept.values()).collect();
        lost.reach(&rows);
        if factor == 1 {
            for id in pick(&self.kept, &|r| confirmed(r) && !lost.has(r)) {
                self.ops.extend(self.kept.remove_entry(&id));
                self.touched.insert(id);
            }
        }
        self.renumber(&|r| if confirmed(r) && !lost.has(r) { -1 } else { 1 });
        lost.late = false;
        lost.uncertain = std::mem::take(&mut self.lost.uncertain);
        self.lost = lost;
        // The root notice can be the last frame saved before a crash. Quarantine unresolved
        // descendants now, before reconcile demotes confirmed rows or pumps saved restore copies.
        // A later canonical delivery (factor 1) is authoritative even without a local parent.
        let uncertain = if factor == 1 { BTreeSet::new() } else { self.unplaced() };
        let gone = pick(&self.ops, &|r| {
            (r.seq.is_some() || self.is_restoring(&r.id)) && (self.lost.has(r) || uncertain.contains(&r.id))
        });
        for id in gone {
            // a restore copy not answered yet does not go to a chat this account can't view: it waits as `0`
            self.restoring.remove(&id);
            self.rejected.remove(&id);
            // what waited for the server's copy (D-488) still does
            let waits = self.awaiting_canonical.remove(&id) && factor == 1;
            self.hide(id, if waits { -1 } else { factor });
        }
    }

    /// A message of a lost chat came after what names it (an edit, a thread, its file), as one's own words
    /// do from a server that still sends them: that is hidden too, before it is shown or swept. Or one in
    /// view carries a file that was hidden. The digest stays as it is.
    fn look_again(&mut self) {
        if self.lost.late {
            self.hide_lost(1);
        }
    }

    /// This device's unsent ops stay in the outbox whatever is lost: only whether they show changes, so
    /// they are looked at again when what is lost did.
    pub(super) fn touch_unsent(&mut self) {
        self.look_again();
        let changed = std::mem::take(&mut self.lost.changed);
        if changed {
            self.touched.extend(pick(&self.ops, &|r| r.seq.is_none()));
        }
        if changed || (!self.lost.channels.is_empty() && !self.touched.is_empty()) {
            let uncertain = self.unplaced();
            self.touched.extend(self.lost.uncertain.difference(&uncertain).cloned());
            self.touched.extend(uncertain.difference(&self.lost.uncertain).cloned());
            self.lost.uncertain = uncertain;
        }
    }

    /// [`ClientStore::take_access`].
    pub(super) fn access_said(&mut self, notices: Vec<AccessNotice>, restored: bool) -> bool {
        if restored {
            // the list is everything the restored server knows: what it does not name is not lost
            self.access.clear();
            self.renumber(&|_| 0);
        }
        let mut news = false;
        let mut back = Vec::new();
        for n in notices.into_iter().filter(AccessNotice::valid) {
            let since = if n.state == GONE { n.since } else { -n.since };
            let old = self.access.get(&n.channel).copied().unwrap_or(0);
            if old.unsigned_abs() < n.since as u64 {
                // lost first, also when only the `back` reached this device: what was erased while the chat
                // was away is not told apart, so it too comes back only as the server's copies
                self.access.insert(n.channel.clone(), n.since);
                if since < 0 {
                    back.push((n.channel, since));
                }
                news = true;
            }
        }
        if news || restored {
            self.meta_dirty = true;
            self.hide_lost(if restored { 0 } else { -1 });
        }
        if !back.is_empty() {
            for (chat, since) in back {
                if self.access.get(&chat) == Some(&-since) {
                    self.access.insert(chat, since);
                }
            }
            self.hide_lost(-1);
        }
        news
    }

    /// [`ClientStore::settle_kept`]. What another account wrote and a restored server may lack is not offered
    /// to it: a chat can come back long after the restore, and once the restore window closed the server takes
    /// such a copy as this account's own words (D-067). No device can tell, so the copy stays, hidden.
    pub(super) fn let_go_of_kept(&mut self, scope: &str, window: Option<i64>) -> bool {
        self.look_again();
        let mut offered = false;
        let ready = pick(&self.kept, &|r| {
            let theirs = r.seq == Some(0) && r.account_id != self.account && !outside_window(r, window);
            // A narrower history grant is not an erasure. Only an independent window
            // trim or an epoch change gives us work to do with an omitted row.
            r.scope == scope
                && (r.seq == Some(0) || outside_window(r, window))
                && !confirmed(r)
                && !self.lost.has(r)
                && !theirs
        });
        let unplaced = if ready.is_empty() { BTreeSet::new() } else { self.unplaced() };
        for id in ready.into_iter().filter(|id| !unplaced.contains(id)) {
            let Some(mut r) = self.kept.remove(&id) else { continue };
            if r.seq == Some(0) && !outside_window(&r, window) {
                r.set_local_seq(None);
                self.put_row(r);
                self.dirty.insert(id.clone());
                self.touched.insert(id.clone());
                self.restoring.push(id);
                offered = true;
            } else {
                self.remove_row(id);
            }
        }
        if offered {
            self.restore_version += 1;
            self.meta_dirty = true;
        }
        offered
    }

    /// What the screens show of the chats this account can't view now (D-453, SYNC §6.5 "A lost chat"), and the
    /// one answer to "is this chat lost, and since when" for both hosts: `since`, every lost chat and thread;
    /// `rows`, the `channel` rows of those this device holds and nobody deleted, and the `space` rows they are
    /// in, as a projection has them (so each host reads them as it reads any); `last`, when the newest message it
    /// holds of one was written, which keeps the chat's place in the list. Nothing anybody wrote is in it.
    /// `{}` while nothing is lost.
    pub(crate) fn lost_chats(&self) -> Value {
        let since: BTreeMap<&str, i64> =
            self.access.iter().filter(|(_, s)| **s > 0).map(|(chat, s)| (chat.as_str(), *s)).collect();
        if since.is_empty() {
            return serde_json::json!({});
        }
        let mut last = BTreeMap::<&str, i64>::new();
        for r in self.kept.values().filter(|r| sends(r)) {
            if let Some(chat) = about(r).0.filter(|c| since.contains_key(c)) {
                let at = last.entry(chat).or_default();
                *at = r.time().max(*at);
            }
        }
        let names = |o: &&Op| o.kind.starts_with("channel.") || o.kind.starts_with("space.");
        let shown = self.ops.values().map(Record::op).filter(names).filter(|o| self.admits(o, Read::Content));
        let mut rows = crate::model::project(self.kept.values().map(Record::op).filter(names).chain(shown)).rows;
        let mut table = |name: &str| rows.remove(name).unwrap_or_default();
        let (mut channels, mut spaces) = (table("channel"), table("space"));
        let has = |r: &crate::model::Row, key: &str| r.fields.get(key).is_some_and(|v| !v.is_null());
        channels.retain(|id, r| r.exists && !has(r, "deleted_at") && since.contains_key(id.as_str()));
        spaces.retain(|id, _| channels.values().any(|c| c.fields.get("space_id").and_then(Value::as_str) == Some(id)));
        serde_json::json!({"since": since, "last": last, "rows": {"channel": channels, "space": spaces}})
    }

    pub(super) fn unplaced_for_read(&self, id: &str) -> bool {
        self.lost.uncertain.contains(id)
    }

    /// Whether `o` is about a chat this account can't view now.
    pub(super) fn is_lost(&self, o: &Op) -> bool {
        self.lost.has(o)
    }

    /// [`KnownChannels`] of the confirmed, kept and restoring rows. An unsent op is no evidence: a
    /// chat made offline is never marked lost before it is pushed.
    pub(super) fn known_space_channels(&self) -> KnownChannels {
        let mut known = KnownChannels::new();
        for r in self.ops.values().chain(self.kept.values()) {
            if !(r.seq.is_some() || self.is_restoring(&r.id)) {
                continue;
            }
            let Some(space) = r.scope.strip_prefix("space:") else { continue };
            if let Some(ch) = about(r).0.filter(|c| !c.is_empty()) {
                let creates = known.entry(space.to_string()).or_default().entry(ch.to_string()).or_default();
                if r.kind == "channel.create" {
                    creates.push(r.id.clone());
                }
            }
        }
        known
    }
}

#[cfg(test)]
mod tests;
