//! Convergence simulator (SYNC.md §9.2).
//!
//! Three devices on two accounts run the real client engine against the reference server over a
//! lossy, reordering-free-per-connection (TCP-like) network with random disconnects, duplicated
//! frames, server restarts and a restore from backup. Devices have skewed clocks and create random
//! ops of every merge kind, including invalid and forbidden ones. At quiescence every replica
//! must hold exactly the server's ops and project to exactly the server's state.
//!
//! [`replicas_converge_with_lost_chats`] is the same with chats taken from an account and given back at
//! any moment (D-453): a device keeps and hides what it holds of one, and never stops holding it.
//!
//! `CHORUS_SIM_SEEDS=10000 cargo test -p chorus-core --test converge --release` for a long run.
//! A failing seed is printed; rerun it alone with `CHORUS_SIM_SEED=<n>`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chorus_core::hlc::HlcClock;
use chorus_core::id::new_id;
use chorus_core::model;
use chorus_core::op::Op;
use chorus_core::projector::Projector;
use chorus_core::sync::{
    CAP_ACCESS1, ClientEngine, ClientStore, ClockReading, Frame, MemServer, MemStore, outside_window,
};
use chorus_core::time::TimeSource;
use serde_json::{Value, json};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> Option<&'a T> {
        if v.is_empty() { None } else { Some(&v[self.below(v.len() as u64) as usize]) }
    }
    fn bytes10(&mut self) -> [u8; 10] {
        let a = self.next().to_le_bytes();
        let b = self.next().to_le_bytes();
        [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], b[0], b[1]]
    }
}

struct Device {
    name: String,
    account: usize,
    store: MemStore,
    engine: ClientEngine,
    clock: HlcClock,
    skew: i64,
    boot: u32,
    connected: bool,
    to_server: VecDeque<Frame>,
    to_device: VecDeque<Frame>,
    /// Id, scope and whether the restored-away server row was outside this device’s window.
    created: Vec<(String, String, bool)>,
    /// Follows the store only through `touched` ids, like the apps (projector.rs).
    projector: Projector,
    /// Every confirmed op it ever held, while chats come and go.
    ever: BTreeMap<String, Op>,
    failure: Option<String>,
}

fn first_diff(a: &Value, b: &Value, path: &str) -> String {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (u, v) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if u != v {
                    return first_diff(u, v, &format!("{path}/{k}"));
                }
            }
            format!("{path}: ?")
        }
        _ => format!("{path}: incremental {a} vs reference {b}"),
    }
}

impl Device {
    /// It still holds every op it ever held, and shows none of a chat it knows it lost.
    fn check_kept(&mut self, server: &MemServer) -> Result<(), String> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        let scopes = self.store.scopes();
        let gone: BTreeSet<String> =
            self.store.access.iter().filter(|(_, since)| **since > 0).map(|(chat, _)| chat.clone()).collect();
        let hidden = server.hidden_by(&gone, self.store.visible().filter(|o| o.seq.is_none()));
        // A scope removal may forget ordinary rows. Rows of an already lost chat survive it.
        self.ever.retain(|_, o| scopes.contains(&o.scope) || hidden(o));
        for (id, o) in &self.ever {
            let held = self.store.ops.get(id).or_else(|| self.store.kept.get(id));
            if held.is_none_or(|r| r.payload != o.payload) {
                return Err(format!("{}: {} {id} lost or changed on disk", self.name, o.kind));
            }
        }
        for r in self.store.ops.values().chain(self.store.kept.values()) {
            if r.seq.is_some() && !outside_window(r, self.engine.window) {
                self.ever.entry(r.id.clone()).or_insert_with(|| r.op().clone());
            }
        }
        if !gone.is_empty()
            && let Some(o) = self.store.visible().find(|o| hidden(o))
        {
            return Err(format!("{}: {} {} shows, and its chat is lost", self.name, o.kind, o.id));
        }
        Ok(())
    }

    /// Update the incremental projection from touched ids and, when asked, check it against
    /// the reference projection of the same visible ops.
    fn check_projector(&mut self, compare: bool) -> Result<(), String> {
        let touched = self.store.take_touched();
        if self.projector.is_empty() {
            self.projector.sync(self.store.visible());
        } else {
            let store = &self.store;
            self.projector.sync_ids(touched, |id| store.shown(id));
        }
        if compare {
            let mine = self.projector.projection().canonical();
            let reference = model::project(self.store.visible()).canonical();
            if mine != reference {
                return Err(format!(
                    "{}: incremental projection differs: {}",
                    self.name,
                    first_diff(&mine, &reference, "")
                ));
            }
        }
        Ok(())
    }
}

/// Ids the "UI" of each account knows about (shared by an account's devices).
#[derive(Default)]
struct Pools {
    members: Vec<Vec<String>>,
    groups: Vec<Vec<String>>,
    front_ops: Vec<Vec<String>>,
    messages: BTreeMap<String, Vec<(String, i64, String)>>, // scope → (id, at, channel)
    channels: BTreeMap<String, Vec<String>>,                // scope → channels and threads
    attachments: BTreeMap<String, Vec<String>>,
}

struct World {
    rng: Rng,
    now: i64,
    server: MemServer,
    devices: Vec<Device>,
    /// scopes each account writes to (own account scope, spaces)
    scopes: Vec<Vec<String>>,
    pools: Pools,
    restored: bool,
    /// account ids, by index
    accounts: Vec<String>,
    /// B's access to the shared space and to A's internal space (as a guest) comes and goes
    scope_changes: usize,
    /// (account index, scope) pairs taken away at some point
    revoked: BTreeSet<(usize, String)>,
    /// Chats come and go too (D-453).
    chats: bool,
}

fn scope_for(o: &Op) -> String {
    o.scope.clone()
}

impl World {
    fn new(seed: u64, chats: bool) -> World {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let id = |rng: &mut Rng| new_id(1_700_000_000_000, rng.bytes10());
        let acct_a = id(&mut rng);
        let acct_b = id(&mut rng);
        let internal = id(&mut rng);
        let shared = id(&mut rng);
        let sa = format!("account:{acct_a}");
        let sb = format!("account:{acct_b}");
        let si = format!("space:{internal}");
        let ss = format!("space:{shared}");
        let mut server = MemServer::new("sim");
        for s in [&sa, &si, &ss] {
            server.grant(&acct_a, s);
        }
        for s in [&sb, &ss] {
            server.grant(&acct_b, s);
        }
        // one general channel per space, before anyone makes more
        let mut channels = BTreeMap::new();
        for s in [&si, &ss] {
            channels.insert(s.clone(), vec![id(&mut rng)]);
        }
        let mut devices = Vec::new();
        for (i, (name, account)) in [("a-phone", 0), ("a-desk", 0), ("b-phone", 1)].into_iter().enumerate() {
            let dev_id = id(&mut rng);
            server.devices.insert(dev_id.clone(), [&acct_a, &acct_b][account].clone());
            let skew = (rng.below(6 * 3_600_000) as i64) - 3 * 3_600_000; // ±3 h
            let mut engine = ClientEngine::new(&dev_id);
            // a-desk is a browser tab: it keeps only messages written after its window (SYNC §6.5)
            if name == "a-desk" {
                engine.window = Some(1_790_000_000_000 + 20 * 60_000);
            }
            if chats {
                engine.caps = vec![CAP_ACCESS1.into()];
            }
            devices.push(Device {
                name: name.into(),
                account,
                store: MemStore::default(),
                engine,
                clock: HlcClock::new(0xa000_0000 + i as u32),
                skew,
                boot: 1,
                connected: false,
                to_server: VecDeque::new(),
                to_device: VecDeque::new(),
                created: Vec::new(),
                projector: Projector::new(),
                ever: BTreeMap::new(),
                failure: None,
            });
        }
        World {
            rng,
            now: 1_790_000_000_000,
            server,
            devices,
            scopes: vec![vec![sa, si.clone(), ss.clone()], vec![sb, ss.clone(), si]],
            pools: Pools {
                members: vec![vec![], vec![]],
                groups: vec![vec![], vec![]],
                front_ops: vec![vec![], vec![]],
                channels,
                ..Pools::default()
            },
            restored: false,
            accounts: vec![acct_a, acct_b],
            scope_changes: 0,
            revoked: BTreeSet::new(),
            chats,
        }
    }

    /// A channel or thread of the space from the pool (the general channel at least).
    fn channel_in(&mut self, scope: &str) -> String {
        let chans = self.pools.channels.get(scope).cloned().unwrap_or_default();
        self.rng.pick(&chans).cloned().unwrap_or_else(|| "00000000-0000-7000-8000-00000000c001".into())
    }

    fn new_id(&mut self) -> String {
        new_id(self.now as u64, self.rng.bytes10())
    }

    fn make_op(&mut self, d: usize) -> Op {
        let acct = self.devices[d].account;
        let own_scope = self.scopes[acct][0].clone();
        // the spaces this device knows it's in (like its UI); before its first welcome, the
        // ones its account starts with
        let known: Vec<String> =
            self.devices[d].store.scopes.iter().filter(|s| s.starts_with("space:")).cloned().collect();
        let spaces: Vec<String> = if known.is_empty() {
            self.scopes[acct][1..]
                .iter()
                .filter(|s| self.server.access[&self.accounts[acct]].contains(*s))
                .cloned()
                .collect()
        } else {
            known
        };
        // (none: chat ops then name the account scope and are refused, which is checked too)
        let spaces = if spaces.is_empty() { vec![own_scope.clone()] } else { spaces };
        let member = |w: &mut World| {
            w.rng.pick(&w.pools.members[acct]).cloned().unwrap_or_else(|| "00000000-0000-7000-8000-000000000000".into())
        };
        let roll = self.rng.below(100);
        let entity: Option<String>;
        let (kind, scope, payload): (&str, String, Value) = match roll {
            0..=9 => {
                let id = self.new_id();
                self.pools.members[acct].push(id.clone());
                entity = Some(id);
                ("member.create", own_scope, json!({"name": format!("m{}", self.rng.below(1000))}))
            }
            10..=17 => {
                entity = Some(member(self));
                let p = if self.rng.chance(50) {
                    json!({"name": format!("n{}", self.rng.below(99))})
                } else {
                    json!({"color": format!("#{:06x}", self.rng.below(0xffffff))})
                };
                ("member.set", own_scope, p)
            }
            18..=20 => {
                entity = Some(member(self));
                (
                    ["member.delete", "member.restore", "member.archive", "member.unarchive"]
                        [self.rng.below(4) as usize],
                    own_scope,
                    json!({}),
                )
            }
            21..=23 => {
                let id = self.new_id();
                self.pools.groups[acct].push(id.clone());
                entity = Some(id);
                ("group.create", own_scope, json!({"name": "g", "kind": "subsystem"}))
            }
            24..=28 => {
                entity = Some(self.rng.pick(&self.pools.groups[acct]).cloned().unwrap_or_else(|| self.new_id()));
                let k = if self.rng.chance(60) { "group.add_member" } else { "group.remove_member" };
                (k, own_scope, json!({"member_id": member(self)}))
            }
            29..=46 => {
                let id = self.new_id();
                entity = Some(id.clone());
                let e = |w: &mut World, primary: bool| {
                    let level = ["front", "cocon", "present"][w.rng.below(3) as usize];
                    json!({"subject_type": "member", "subject_id": member(w), "level": level, "is_primary": primary})
                };
                let (k, p) = match self.rng.below(7) {
                    0 | 1 => {
                        let n = self.rng.below(3);
                        let entries: Vec<Value> = (0..n).map(|i| e(self, i == 0)).collect();
                        ("front.switch", json!({"entries": entries}))
                    }
                    2 => {
                        let primary = self.rng.chance(30);
                        ("front.add", json!({"entry": e(self, primary)}))
                    }
                    3 => ("front.remove", json!({"subject_type": "member", "subject_id": member(self)})),
                    4 => (
                        "front.update",
                        json!({"subject_type": "member", "subject_id": member(self), "is_primary": true}),
                    ),
                    5 => {
                        let t = self.rng.pick(&self.pools.front_ops[acct]).cloned().unwrap_or_else(|| id.clone());
                        (
                            if self.rng.chance(70) { "front.retract" } else { "front.unretract" },
                            json!({"target_op_id": t}),
                        )
                    }
                    _ => {
                        let t = self.rng.pick(&self.pools.front_ops[acct]).cloned().unwrap_or_else(|| id.clone());
                        let at = self.now - self.rng.below(3_600_000) as i64;
                        ("front.amend", json!({"target_op_id": t, "occurred_at": at}))
                    }
                };
                self.pools.front_ops[acct].push(id);
                (k, own_scope, p)
            }
            47..=56 => {
                // a message into a channel or thread, sometimes a reply, sometimes with files
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let channel = self.channel_in(&scope);
                let id = self.new_id();
                entity = Some(id.clone());
                let at = self.now;
                let mut p = json!({"channel_id": channel, "authors": [member(self)], "text": format!("hi {}", self.rng.below(100)), "entities": []});
                let msgs = self.pools.messages.get(&scope).cloned().unwrap_or_default();
                if let Some((reply, _, _)) = self.rng.pick(&msgs)
                    && self.rng.chance(20)
                {
                    p["reply_to"] = json!(reply);
                }
                let files = self.pools.attachments.get(&scope).cloned().unwrap_or_default();
                if let Some(a) = self.rng.pick(&files)
                    && self.rng.chance(25)
                {
                    p["attachments"] = json!([a]);
                }
                // D-132: sometimes a handover, with a checklist the ticks below can name
                if self.rng.chance(15) {
                    let deliver = if self.rng.chance(50) { "now" } else { "next_switch" };
                    p["handover"] = json!({"deliver": deliver, "checklist": [{"id": "a", "text": "Keys"}, {"id": "b", "text": "Meds"}]});
                }
                self.pools.messages.entry(scope.clone()).or_default().push((id, at, channel));
                ("message.send", scope, p)
            }
            57..=59 => {
                // a channel, or a thread under a message
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let space_id = scope.strip_prefix("space:").unwrap_or_default().to_string();
                let id = self.new_id();
                entity = Some(id.clone());
                let msgs = self.pools.messages.get(&scope).cloned().unwrap_or_default();
                let p = match self.rng.pick(&msgs) {
                    Some((parent, _, _)) if self.rng.chance(50) => {
                        json!({"space_id": space_id, "kind": "thread", "name": "t", "parent_message_id": parent})
                    }
                    _ => json!({"space_id": space_id, "kind": "text", "name": format!("c{}", self.rng.below(50))}),
                };
                self.pools.channels.entry(scope.clone()).or_default().push(id);
                ("channel.create", scope, p)
            }
            60..=61 => {
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let channel = self.channel_in(&scope);
                let pick = self.rng.below(10);
                // D-133's two space ops are keyed by the space, D-132's by a message, the rest by the channel
                let msgs = self.pools.messages.get(&scope).cloned().unwrap_or_default();
                let message = self.rng.pick(&msgs).map(|m| m.0.clone()).unwrap_or_else(|| self.new_id());
                entity = match pick {
                    6 | 7 => scope.strip_prefix("space:").map(str::to_string),
                    8 | 9 => Some(message.clone()),
                    _ => Some(channel),
                };
                let (k, p) = match pick {
                    0 | 1 => ("channel.set", json!({"name": format!("r{}", self.rng.below(50)), "topic": "t"})),
                    2 => ("channel.archive", json!({})),
                    3 => ("channel.unarchive", json!({})),
                    4 => ("channel.delete", json!({})),
                    5 => ("channel.restore", json!({})),
                    // D-133: space-wide overrides and what an account shares, both keyed by the space
                    6 => {
                        let perm = ["history", "attach", "invite", "poll"][self.rng.below(4) as usize];
                        let (allow, deny) =
                            if self.rng.chance(50) { (json!([perm]), json!([])) } else { (json!([]), json!([perm])) };
                        (
                            "space.set_permission",
                            json!({"target_type": "role", "target_id": "everyone", "allow": allow, "deny": deny}),
                        )
                    }
                    7 => (
                        "space.set_sharing",
                        json!({"member_names": self.rng.chance(50), "fronts_delay_min": self.rng.below(30)}),
                    ),
                    // D-132: taking a handover and ticking its checklist, LWW per member / per item
                    8 => ("handover.ack", json!({"message_id": message, "member_id": member(self)})),
                    _ => {
                        let item = if self.rng.chance(50) { "a" } else { "b" };
                        let who = member(self);
                        (
                            "checklist.set",
                            json!({"message_id": message, "item_id": item, "done": self.rng.chance(60), "member_id": who}),
                        )
                    }
                };
                (k, scope, p)
            }
            62..=63 => {
                // forward a message, with the snapshot the sending client captures (D-048)
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let msgs = self.pools.messages.get(&scope).cloned().unwrap_or_default();
                let (src, at, _) = self.rng.pick(&msgs).cloned().unwrap_or_else(|| (self.new_id(), 0, String::new()));
                let channel = self.channel_in(&scope);
                let id = self.new_id();
                entity = Some(id.clone());
                let author = member(self);
                self.pools.messages.entry(scope.clone()).or_default().push((id, self.now, channel.clone()));
                (
                    "message.forward",
                    scope,
                    json!({"channel_id": channel, "authors": [author], "text": "", "entities": [], "forward_of_id": src,
                           "forward_snapshot": [{"message_id": src, "authors": [author], "text": "fwd", "entities": [], "occurred_at": at}]}),
                )
            }
            64..=65 => {
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let files = self.pools.attachments.get(&scope).cloned().unwrap_or_default();
                match self.rng.pick(&files) {
                    Some(a) if self.rng.chance(40) => {
                        entity = Some(a.clone());
                        (
                            "attachment.set",
                            scope,
                            json!({"alt_text": format!("alt {}", self.rng.below(9)), "is_spoiler": self.rng.chance(30)}),
                        )
                    }
                    _ => {
                        let id = self.new_id();
                        entity = Some(id.clone());
                        self.pools.attachments.entry(scope.clone()).or_default().push(id);
                        let hash = format!("{:064x}", self.rng.next());
                        (
                            "attachment.create",
                            scope,
                            json!({"blob_hash": hash, "filename": "f.png", "mime": "image/png", "size": 10}),
                        )
                    }
                }
            }
            66..=78 => {
                let scope = self.rng.pick(&spaces).cloned().unwrap_or_default();
                let msgs = self.pools.messages.get(&scope).cloned().unwrap_or_default();
                let (mid, mat, channel) =
                    self.rng.pick(&msgs).cloned().unwrap_or_else(|| (self.new_id(), 0, self.channel_in(&scope)));
                entity = Some(mid.clone());
                match self.rng.below(8) {
                    0 => (
                        "message.edit",
                        scope,
                        json!({"message_id": mid, "text": format!("edit {}", self.rng.below(100)), "entities": []}),
                    ),
                    1 => ("message.delete", scope, json!({})),
                    2 => ("message.restore", scope, json!({})),
                    3 => ("message.pin", scope, json!({})),
                    4 => ("message.unpin", scope, json!({})),
                    5 => (
                        "reaction.add",
                        scope,
                        json!({"target_type": "message", "target_id": mid, "emoji": "💜", "member_id": member(self)}),
                    ),
                    6 => (
                        "reaction.remove",
                        scope,
                        json!({"target_type": "message", "target_id": mid, "emoji": "💜", "member_id": member(self)}),
                    ),
                    _ => (
                        "read.mark",
                        scope,
                        json!({"channel_id": channel, "message_id": mid, "message_at": mat, "reader_member_id": ""}),
                    ),
                }
            }
            79..=83 => {
                entity = None;
                (
                    "field.set_value",
                    own_scope,
                    json!({"member_id": member(self), "field_id": "f1", "value": self.rng.below(10)}),
                )
            }
            84..=90 => {
                // A tiny key universe forces concurrent first writes and updates to tables
                // whose `.set` creates a row (rather than requiring a preceding `.create`).
                let choice = self.rng.below(7) as u8;
                let slot = self.rng.below(2) as u8;
                entity = Some(new_id(1_700_000_000_000, [choice + 40, acct as u8, slot, 0, 0, 0, 0, 0, 0, 1]));
                let (kind, payload) = match choice {
                    0 => (
                        "bucket.set",
                        json!({"name": format!("bucket{slot}"), "icon": "friends", "ceiling": {"delay":{"min_s":60,"max_s":120}}}),
                    ),
                    1 => ("stage.save", json!({"name": format!("card{slot}"), "definition": {"selected": []}})),
                    2 => ("feed.set", json!({"name": format!("feed{slot}"), "query": "kind:entry"})),
                    3 => (
                        "draft.set",
                        json!({"context": "post", "authors": [member(self)], "text": "draft", "entities": []}),
                    ),
                    4 => ("list.set", json!({"name": format!("list{slot}")})),
                    5 => ("reltype.set", json!({"name": format!("friend{slot}")})),
                    _ => (
                        "relationship.set",
                        json!({"from_member_id": member(self), "to_kind": "external", "to_label": "Friend"}),
                    ),
                };
                (kind, own_scope, payload)
            }
            91..=94 => {
                // invalid: a field the kind may not set → must be rejected, not lost silently
                entity = Some(member(self));
                ("member.set", own_scope, json!({"account_id": "evil"}))
            }
            95..=97 => {
                // forbidden: writing into the other account's scope
                let other = self.scopes[1 - acct][0].clone();
                entity = Some(self.new_id());
                ("member.create", other, json!({"name": "intruder"}))
            }
            _ => {
                // unknown kind from a "newer client": stored and forwarded, not projected
                entity = Some(self.new_id());
                ("future.feature", own_scope, json!({"x": 1}))
            }
        };
        let dev = &mut self.devices[d];
        let wall = self.now + dev.skew;
        let hlc = dev.clock.tick(wall as u64);
        let id = new_id(wall as u64, self.rng.bytes10());
        let seen = dev.store.cursor(&scope);
        Op {
            id,
            kind: kind.into(),
            v: 1,
            scope,
            entity_id: entity,
            hlc,
            device_at: wall,
            tz_offset_min: 60,
            mono: Some(self.now - 1_789_000_000_000),
            boot_id: Some(self.devices[d].boot.to_string()),
            time_source: TimeSource::Auto,
            seen_seq: seen,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    fn clock_reading(&self, d: usize) -> ClockReading {
        let dev = &self.devices[d];
        ClockReading {
            wall: self.now + dev.skew,
            mono: Some(self.now - 1_789_000_000_000),
            boot_id: Some(dev.boot.to_string()),
        }
    }

    fn connect(&mut self, d: usize) {
        if self.devices[d].connected {
            return;
        }
        let clock = self.clock_reading(d);
        let dev = &mut self.devices[d];
        dev.connected = true;
        let hello = dev.engine.on_connect(&mut dev.store, clock, "t");
        dev.to_server.push_back(hello);
    }

    fn disconnect(&mut self, d: usize) {
        let dev = &mut self.devices[d];
        if !dev.connected {
            return;
        }
        dev.connected = false;
        dev.to_server.clear();
        dev.to_device.clear();
        dev.engine.on_disconnect();
        let id = dev.engine.device_id.clone();
        self.server.disconnect(&id);
    }

    fn deliver_to_server(&mut self, d: usize) -> bool {
        let Some(f) = self.devices[d].to_server.pop_front() else { return false };
        let id = self.devices[d].engine.device_id.clone();
        for (dest, frame) in self.server.on_frame(&id, f, self.now) {
            if let Some(dd) = self.devices.iter_mut().find(|x| x.engine.device_id == dest)
                && dd.connected
            {
                dd.to_device.push_back(frame);
            }
        }
        true
    }

    fn deliver_to_device(&mut self, d: usize) -> bool {
        let dev = &mut self.devices[d];
        let Some(f) = dev.to_device.pop_front() else { return false };
        if let Frame::Ops { ops, .. } = &f {
            for o in ops {
                if self.chats && !outside_window(o, dev.engine.window) {
                    dev.ever.insert(o.id.clone(), o.clone());
                }
                dev.clock.observe(o.hlc, (self.now + dev.skew) as u64);
            }
        }
        let out = dev.engine.on_frame(&mut dev.store, f);
        if self.chats && dev.failure.is_none() {
            dev.failure = dev.check_projector(false).and_then(|_| dev.check_kept(&self.server)).err();
        }
        dev.to_server.extend(out);
        true
    }

    fn step(&mut self) {
        self.now += self.rng.below(5_000) as i64;
        let n = self.devices.len() as u64;
        let d = self.rng.below(n) as usize;
        match self.rng.below(if self.chats { 109 } else { 103 }) {
            103.. => self.change_view(),
            100..=102 => self.change_access(),
            0..=29 => {
                let op = self.make_op(d);
                let dev = &mut self.devices[d];
                dev.created.push((op.id.clone(), op.scope.clone(), false));
                dev.store.add_local(op);
                let out = dev.engine.pump(&dev.store);
                if dev.connected {
                    dev.to_server.extend(out);
                }
            }
            30..=59 => {
                self.deliver_to_server(d);
            }
            60..=84 => {
                self.deliver_to_device(d);
            }
            85..=90 => self.disconnect(d),
            91..=95 => self.connect(d),
            96 => {
                // duplicated delivery of the next frame to the server
                if let Some(f) = self.devices[d].to_server.front().cloned() {
                    self.devices[d].to_server.push_front(f);
                }
            }
            97 => {
                // reboot: monotonic clock restarts
                self.disconnect(d);
                self.devices[d].boot += 1;
            }
            98 => {
                for i in 0..self.devices.len() {
                    self.disconnect(i);
                }
                self.server.disconnect_all();
            }
            _ => {
                if !self.restored && !self.server.log.is_empty() && self.rng.chance(30) {
                    for i in 0..self.devices.len() {
                        self.disconnect(i);
                    }
                    let keep = self.rng.below(self.server.log.len() as u64) as usize;
                    for dev in &mut self.devices {
                        for (id, _, expired) in &mut dev.created {
                            *expired = self.server.log[keep..]
                                .iter()
                                .any(|o| o.id == *id && outside_window(o, dev.engine.window));
                        }
                    }
                    self.server.restore(keep);
                    if self.chats && self.rng.chance(50) {
                        // the backup is from before any chat was lost
                        let own_still_sent = self.server.chats.own_still_sent;
                        self.server.chats = Default::default();
                        self.server.chats.own_still_sent = own_still_sent;
                    }
                    self.restored = true;
                }
            }
        }
    }

    /// B joins or leaves the shared space, or gains or loses A's internal space (a guest's
    /// scope), while its devices may be connected.
    fn change_access(&mut self) {
        let b = self.accounts[1].clone();
        let scope = if self.rng.chance(60) { self.scopes[1][1].clone() } else { self.scopes[1][2].clone() };
        let on = !self.server.access[&b].contains(&scope);
        self.scope_changes += 1;
        if !on {
            self.revoked.insert((1, scope.clone()));
        }
        let out = self.server.set_access(&b, &scope, on);
        self.send(out);
    }

    /// An account loses a chat or a thread, or gets one back, while its devices may be connected.
    fn change_view(&mut self) {
        let account = self.rng.below(2) as usize;
        let scope = self.scopes[account][1 + self.rng.below(2) as usize].clone();
        let account = self.accounts[account].clone();
        let chat = self.channel_in(&scope);
        let on = self.server.hidden(&account).contains(&chat);
        let out = self.server.set_view(&account, &scope, &chat, on, self.now);
        self.send(out);
    }

    fn all_chats_back(&mut self) {
        for account in self.accounts.clone() {
            for chat in self.server.hidden(&account) {
                let scope = self.pools.channels.iter().find(|(_, c)| c.contains(&chat)).map(|(s, _)| s.clone());
                self.now += 1;
                let out = self.server.set_view(&account, &scope.unwrap_or_default(), &chat, true, self.now);
                self.send(out);
            }
        }
    }

    fn send(&mut self, out: Vec<(String, Frame)>) {
        for (dest, frame) in out {
            if let Some(dd) = self.devices.iter_mut().find(|x| x.engine.device_id == dest)
                && dd.connected
            {
                dd.to_device.push_back(frame);
            }
        }
    }

    fn quiesce(&mut self) {
        for _round in 0..4 {
            for d in 0..self.devices.len() {
                self.connect(d);
            }
            let mut guard = 0;
            loop {
                let mut moved = false;
                for d in 0..self.devices.len() {
                    moved |= self.deliver_to_server(d);
                    moved |= self.deliver_to_device(d);
                }
                if !moved {
                    break;
                }
                guard += 1;
                assert!(guard < 200_000, "no quiescence");
            }
        }
    }
}

fn run(seed: u64, steps: usize, chats: bool) -> Result<(), String> {
    let mut w = World::new(seed, chats);
    w.server.chats.own_still_sent = chats && seed.is_multiple_of(2);
    for i in 0..steps {
        w.step();
        for dev in &mut w.devices {
            dev.check_projector(i % 7 == 0)?;
        }
        if chats {
            for dev in &mut w.devices {
                dev.check_kept(&w.server)?;
            }
        }
    }
    w.quiesce();
    if chats {
        for dev in &mut w.devices {
            dev.check_kept(&w.server)?;
        }
        // a write may change which ops an account sees (a file's only message goes to a lost chat); the next
        // check finds that, here the one of a new connection
        for d in 0..w.devices.len() {
            w.disconnect(d);
        }
        w.quiesce();
        for dev in &mut w.devices {
            dev.check_kept(&w.server)?;
        }
        for dev in &w.devices {
            let account = &w.accounts[dev.account];
            for s in &w.server.access[account] {
                if dev.store.digest(s) != w.server.digest_for(account, s, dev.engine.window) {
                    let unseen = w.server.unseen(account);
                    let log = w.server.log.iter().filter(|o| &o.scope == s && !unseen.contains(&o.id));
                    let theirs: BTreeSet<&str> =
                        log.filter(|o| !outside_window(o, dev.engine.window)).map(|o| o.id.as_str()).collect();
                    let held = dev.store.ops.values().chain(dev.store.kept.values());
                    let counted = held.filter(|o| &o.scope == s && o.seq.is_some_and(|n| n > 0));
                    let mine: BTreeSet<&str> = counted.map(|o| o.id.as_str()).collect();
                    let kind = |id: &&str| {
                        w.server.log.iter().find(|o| o.id == *id).map(|o| (o.kind.clone(), o.payload.clone()))
                    };
                    let missing: Vec<_> = theirs.difference(&mine).take(3).map(kind).collect();
                    let extra: Vec<_> = mine.difference(&theirs).take(3).map(kind).collect();
                    return Err(format!(
                        "{}: digest differs for {s} with chats lost: missing {missing:?} extra {extra:?} repairing {:?}",
                        dev.name,
                        dev.engine.repairing()
                    ));
                }
            }
        }
        w.all_chats_back();
        w.quiesce();
        for dev in &mut w.devices {
            dev.check_kept(&w.server)?;
        }
        for dev in &w.devices {
            let account = &w.accounts[dev.account];
            // (another account's, which the restored server lacks: only its author may bring it back)
            let waits = |o: &Op| {
                !w.server.log.iter().any(|x| x.id == o.id)
                    && (o.seq < Some(0) || (o.seq == Some(0) && o.account_id.as_ref() != Some(account)))
            };
            let left = dev.store.kept.values().find(|o| w.server.access[account].contains(&o.scope) && !waits(o));
            if let Some(o) = left {
                return Err(format!("{}: {} {} is still hidden", dev.name, o.kind, o.id));
            }
        }
    }
    for dev in &mut w.devices {
        dev.check_projector(true)?;
    }

    let server_ids: BTreeSet<&str> = w.server.log.iter().map(|o| o.id.as_str()).collect();
    // seqs are gapless
    for (i, o) in w.server.log.iter().enumerate() {
        if o.seq != Some(i as i64 + 1) {
            return Err(format!("seq gap at {i}"));
        }
    }
    for dev in &w.devices {
        // 1. nothing created is lost: each op is on the server or was rejected with a reason
        // (maybe on another device: after a restore, a device re-pushing an op whose author
        // has lost the scope since gets the refusal)
        // An op in a scope its account lost may be gone: after a restore that dropped it, its
        // author's devices had forgotten the scope and others can't restore it for an author
        // without access (SYNC.md §7.3).
        for (id, scope, expired) in &dev.created {
            let lost_scope = w.revoked.contains(&(dev.account, scope.clone()))
                // a windowed device isn't a backup of what it no longer keeps: here a restore can
                // go back further than its window (real backups are hours old, windows months)
                || *expired;
            if !server_ids.contains(id.as_str())
                && !w.devices.iter().any(|d| d.store.rejected.contains_key(id))
                && !lost_scope
            {
                return Err(format!(
                    "{}: op {id} lost in {scope}, restored {}, held {:?}",
                    dev.name,
                    w.restored,
                    dev.store.ops.get(id).map(|r| (&r.kind, r.seq))
                ));
            }
        }
        // 2. no pending ops remain
        let mut pending = dev.store.pending(&BTreeSet::new(), usize::MAX, false);
        pending.extend(dev.store.pending(&BTreeSet::new(), usize::MAX, true));
        if !pending.is_empty() {
            return Err(format!("{}: {} ops still pending", dev.name, pending.len()));
        }
        // 3. the scopes its account has now, and per scope the same op set and digest as the
        // server; nothing left of a scope it lost (swept, SYNC.md §6.5)
        let scopes = &w.server.access[&w.accounts[dev.account]];
        let held: BTreeSet<&String> = dev.store.scopes.iter().collect();
        if held != scopes.iter().collect() {
            return Err(format!("{}: scopes {held:?}, the server says {scopes:?}", dev.name));
        }
        if let Some(o) = dev.store.confirmed().find(|o| !scopes.contains(&o.scope)) {
            return Err(format!(
                "{}: still holds {} {} of {} (seq {:?}, by {:?}, on the server: {}), a scope it lost",
                dev.name,
                o.kind,
                o.id,
                o.scope,
                o.seq,
                o.account_id,
                server_ids.contains(o.id.as_str())
            ));
        }
        for s in scopes {
            let mine: BTreeSet<&str> =
                dev.store.confirmed().filter(|o| &scope_for(o) == s).map(|o| o.id.as_str()).collect();
            let window = dev.engine.window;
            let theirs: BTreeSet<&str> = w
                .server
                .log
                .iter()
                .filter(|o| &o.scope == s && !outside_window(o, window))
                .map(|o| o.id.as_str())
                .collect();
            if mine != theirs {
                let missing: Vec<_> = theirs.difference(&mine).take(3).collect();
                let extra: Vec<_> = mine.difference(&theirs).take(3).collect();
                return Err(format!("{}: scope {s} differs: missing {missing:?} extra {extra:?}", dev.name));
            }
            if dev.store.digest(s) != w.server.digest_in(s, window) {
                return Err(format!("{}: digest differs for {s}", dev.name));
            }
            // stamps agree
            for o in dev.store.confirmed().filter(|o| &o.scope == s) {
                let so = w.server.log.iter().find(|x| x.id == o.id).ok_or("vanished")?;
                if (o.seq, o.occurred_at) != (so.seq, so.occurred_at) {
                    return Err(format!("{}: stale stamp on {}", dev.name, o.id));
                }
            }
        }
        // 4. identical projections
        let mine = model::project(dev.store.confirmed().filter(|o| scopes.contains(&o.scope)));
        let theirs = model::project(
            w.server.log.iter().filter(|o| scopes.contains(&o.scope) && !outside_window(o, dev.engine.window)),
        );
        if mine.canonical() != theirs.canonical() {
            return Err(format!("{}: projection differs", dev.name));
        }
    }
    // 5. projection is independent of op order
    let base = model::project(w.server.log.iter()).canonical();
    let mut shuffled: Vec<&Op> = w.server.log.iter().collect();
    let mut r = Rng(seed | 3);
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, r.below(i as u64 + 1) as usize);
    }
    if model::project(shuffled).canonical() != base {
        return Err("projection depends on op order".into());
    }
    if std::env::var("CHORUS_SIM_STATS").is_ok() {
        let rejected: usize = w.devices.iter().map(|d| d.store.rejected.len()).sum();
        let repairs: u64 = w.devices.iter().map(|d| d.engine.repairs).sum();
        eprintln!(
            "seed {seed}: ops {} rejected {rejected} repairs {repairs} restored {} scope changes {}",
            w.server.log.len(),
            w.restored,
            w.scope_changes
        );
    }
    // 6. the invalid and forbidden ops were rejected, not accepted
    for o in &w.server.log {
        if o.kind == "member.set" && o.payload.get("account_id").is_some() {
            return Err("invalid op accepted".into());
        }
        if o.payload.get("name").and_then(Value::as_str) == Some("intruder") {
            return Err("forbidden op accepted".into());
        }
    }
    Ok(())
}

#[test]
fn replicas_converge() {
    seeds(false);
}

#[test]
fn replicas_converge_with_lost_chats() {
    seeds(true);
}

/// How long a seed runs: the same alone as among the others.
fn steps(seed: u64) -> usize {
    200 + (seed as usize * 37) % 900
}

fn seeds(chats: bool) {
    if let Ok(seed) = std::env::var("CHORUS_SIM_SEED") {
        let seed: u64 = seed.parse().unwrap_or(1);
        if let Err(e) = run(seed, steps(seed), chats) {
            panic!("seed {seed}: {e}");
        }
        return;
    }
    let seeds: u64 = std::env::var("CHORUS_SIM_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    // what scripts/machine.py left for this run, or the whole machine (D-563)
    let given = std::env::var("CHORUS_TEST_WORKERS").ok().and_then(|n| n.parse().ok());
    let workers = given.or_else(|| std::thread::available_parallelism().ok().map(usize::from)).unwrap_or(4).clamp(1, 8);
    let next_seed = std::sync::atomic::AtomicU64::new(1);
    let fail_count = std::sync::atomic::AtomicUsize::new(0);
    let failures = std::sync::Mutex::new(Vec::<(u64, String)>::new());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    if fail_count.load(std::sync::atomic::Ordering::Relaxed) >= 5 {
                        break;
                    }
                    let seed = next_seed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed > seeds {
                        break;
                    }
                    if let Err(e) = run(seed, steps(seed), chats) {
                        let mut guard = failures.lock().unwrap_or_else(|p| p.into_inner());
                        if guard.len() < 5 {
                            guard.push((seed, format!("seed {seed}: {e}")));
                            fail_count.store(guard.len(), std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap_or_else(|p| p.into_inner());
    failures.sort_by_key(|(seed, _)| *seed);
    let msgs: Vec<String> = failures.into_iter().map(|(_, msg)| msg).collect();
    assert!(msgs.is_empty(), "{}", msgs.join("\n"));
}
