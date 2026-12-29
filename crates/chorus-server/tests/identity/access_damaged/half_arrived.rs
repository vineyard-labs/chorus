//! Writes into a chat that is only half here (`docs/ACCESS.md` §2.3, §2.4): a message whose channel has not arrived,
//! and a thread whose parent message is in another space. Both come from a restore, which takes the ops in any order.

use super::*;

/// The write kinds that change or answer a message, with what each carries besides it.
const ON_A_MESSAGE: [&str; 14] = [
    "message.edit",
    "message.delete",
    "message.restore",
    "message.pin",
    "message.unpin",
    "message.poll_close",
    "reaction.add",
    "reaction.remove",
    "handover.ack",
    "checklist.set",
    "channel.create",
    "read.mark",
    "read.set",
    "message.send",
];

/// The ops a device could have made that name message `m`: (kind, scope, entity, payload). `ch` is a chat the writer
/// may write in, `me` one of its members, `new` a fresh id.
fn naming(kind: &str, space: &str, ch: &str, me: &str, m: &str, new: &str) -> (String, Value) {
    let reaction = json!({"target_type": "message", "target_id": m, "member_id": me, "emoji": "🔥"});
    match kind {
        "message.edit" => (m.into(), json!({"text": "x", "entities": []})),
        "message.poll_close" => (m.into(), json!({"channel_id": ch})),
        "reaction.add" | "reaction.remove" => (new.into(), reaction),
        "handover.ack" => (m.into(), json!({"message_id": m, "member_id": me})),
        "checklist.set" => (m.into(), json!({"message_id": m, "member_id": me, "item_id": "i1", "done": true})),
        "channel.create" => {
            (new.into(), json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": m}))
        }
        "read.mark" => (new.into(), json!({"channel_id": ch, "message_id": m, "reader_member_id": ""})),
        "read.set" => (new.into(), json!({"message_id": m, "reader_member_id": ""})),
        // a reference: `message.send` with a fresh id, answering `m`
        "message.send" => (
            new.into(),
            json!({"channel_id": ch, "authors": [me], "text": "x", "entities": [], "attachments": [], "reply_to": m}),
        ),
        _ => (m.into(), json!({})),
    }
}

impl FixtureWorld {
    /// A space of `owner`'s, where `also` are members.
    fn other_space(&mut self, owner: &str, kind: &str, also: &[&str]) -> (String, String) {
        let sp = self.next_id(900);
        let sc = format!("space:{sp}");
        db_op(&self.env, |conn| {
            for who in std::iter::once(&owner).chain(also) {
                chorus_server::access::scope::grant(conn, who, &sc).unwrap();
            }
        });
        self.must_op(owner, "space.create", &sc, Some(&sp), json!({"kind": kind, "name": "Elsewhere"}));
        for who in std::iter::once(&owner).chain(also).filter(|_| kind != "internal") {
            self.must_op(owner, "space.join", &sc, Some(&sp), json!({"account_id": who}));
        }
        (sp, sc)
    }

    /// Open the restore window from now on.
    fn restore_opens(&mut self) {
        self.now += 100;
        let now = self.now;
        self.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
        db_op(&self.env, |conn| reconcile::start(conn, now).unwrap());
    }

    /// `who`'s device puts back an op of its own from before the restore: taken, whatever else is here.
    fn put_back(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) {
        let op = self.old_op(who, kind, scope, entity, payload);
        let now = self.now;
        let (server, reference, _) = replay_kept(self, who, &op, now);
        assert_eq!(server.0, "ok", "a restore must take {kind}: {server:?}");
        assert_eq!(server, reference, "server vs reference: {kind} put back");
    }

    /// An op of `who`'s as its device kept it: with the stamps it got before the restore.
    fn old_op(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        self.now += 10;
        let at = self.now;
        let mut op = make_op(self.next_id(901), kind, scope, Some(entity), at, (self.seq % 60_000) as u16, 1, payload);
        op.account_id = Some(who.into());
        op.device_id = Some(self.dev_for(who).into());
        op.occurred_at = Some(at);
        op.received_at = Some(at + 1);
        op
    }

    /// `who`'s live answer to a write of `kind` naming `m`.
    fn answer_to(&mut self, who: &str, kind: &str, scope: &str, entity: &str, payload: Value) -> (Answer, Op) {
        self.now += 10;
        let op = make_op(self.next_id(902), kind, scope, Some(entity), self.now, 7, 1, payload);
        let answer = live_answer(self, who, &op, self.now);
        assert_ne!(answer.0, "bad_request", "{kind} must be an op a device could send: {answer:?}");
        (answer, op)
    }
}

fn say(channel: &str, author: &str, aside: bool) -> Value {
    let mut p = json!({"channel_id": channel, "authors": [author], "text": "x", "entities": [], "attachments": []});
    if aside {
        p["visibility"] = json!({"mode": "system_only"});
    }
    p
}

/// Review H1: a message in a channel that has not arrived is nobody's but its author's. A stranger to its space (who
/// could react to it from a space of their own), a member of its space and a guest all get the answer of an id the
/// server never saw, whether it is public or an aside, in every space they name.
#[test]
fn a_message_whose_channel_has_not_arrived_answers_as_one_never_seen() {
    let mut w = FixtureWorld::new("ha1");
    let (a, b, c, d) = (w.alpha.clone(), w.bravo.clone(), w.charlie.clone(), w.delta.clone());
    let (sp, sc, ch, m_d) = (w.sp_shared.clone(), w.sc_shared.clone(), w.ch_open.clone(), w.m_d.clone());
    let (sp2, sc2) = w.other_space(&d, "shared", &[&b]);
    let front = w.next_id(903);
    w.must_op(&d, "channel.create", &sc2, Some(&front), json!({"space_id": sp2, "kind": "text", "name": "front"}));
    // Charlie is a guest in both spaces
    w.must_op(
        &d,
        "channel.set_permission",
        &sc2,
        Some(&front),
        json!({"target_type": "account", "target_id": c, "allow": ["view", "send", "react"], "deny": []}),
    );
    w.restore_opens();
    let missing = w.next_id(904);
    let (public, aside) = (w.next_id(905), w.next_id(905));
    w.put_back(&d, "message.send", &sc2, &public, say(&missing, &m_d, false));
    w.put_back(&d, "message.send", &sc2, &aside, say(&missing, &m_d, true));
    let never = w.next_id(906);

    let mut wrong = Vec::new();
    for (who, me, spaces) in [
        (&a, w.m_a1.clone(), vec![(&sp, &sc, &ch)]),
        (&b, w.m_b.clone(), vec![(&sp, &sc, &ch), (&sp2, &sc2, &front)]),
        (&c, w.m_c.clone(), vec![(&sp, &sc, &ch), (&sp2, &sc2, &front)]),
    ] {
        for (space, scope, chat) in spaces {
            for kind in ON_A_MESSAGE {
                let answers: Vec<(&str, Answer)> = [("public", &public), ("aside", &aside), ("never seen", &never)]
                    .into_iter()
                    .map(|(name, m)| {
                        let new = w.next_id(907);
                        let (entity, payload) = naming(kind, space, chat, &me, m, &new);
                        let (answer, op) = w.answer_to(who, kind, scope, &entity, payload);
                        let reference = judge_write(&w.world(), &Subject::owner(who, false), &op, Mode::Live, w.now);
                        assert!(!reference.is_allowed(), "{kind}: the reference allows it");
                        (name, answer)
                    })
                    .collect();
                if answers.iter().any(|(_, x)| x.0 == "ok" || *x != answers[0].1) {
                    wrong.push(format!("{who} in {scope}: {kind}: {answers:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "told apart, or taken:\n{}", wrong.join("\n"));
}

/// The author of a message whose channel has not arrived may still delete it and bring it back.
#[test]
fn the_author_deletes_and_restores_before_the_channel_arrives() {
    let mut w = FixtureWorld::new("ha2");
    let (d, m_d) = (w.delta.clone(), w.m_d.clone());
    let (_, sc2) = w.other_space(&d, "shared", &[]);
    w.restore_opens();
    let (missing, m) = (w.next_id(904), w.next_id(905));
    w.put_back(&d, "message.send", &sc2, &m, say(&missing, &m_d, false));
    for kind in ["message.delete", "message.restore"] {
        let op = make_op(w.next_id(908), kind, &sc2, Some(&m), w.now + 5, 7, 1, json!({}));
        let (now, world) = (w.now + 5, w.world());
        assert_eq!(server_and_reference(&w, &world, &d, &op, now).0, "ok", "{kind}");
        w.must_op(&d, kind, &sc2, Some(&m), json!({}));
    }
}

/// Every channel with its root, every message and every reaction there is.
fn chats_of(w: &FixtureWorld) -> Vec<(String, String)> {
    db_op(&w.env, |conn| {
        let mut st = conn
            .prepare(
                "SELECT 'channel ' || id, coalesce(root_channel_id, '-') || ' ' || coalesce(depth, '-') FROM channel
                 UNION ALL SELECT 'message ' || id, channel_id || ' ' || (deleted_at IS NOT NULL) FROM message
                 UNION ALL SELECT 'reaction ' || target_id, member_id || emoji FROM reaction ORDER BY 1, 2",
            )
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<Vec<_>, _>>().unwrap()
    })
}

/// The same old ops put back in any order leave the same chat, and one that names a message of another space is
/// refused wherever that message's own channel is in the order.
#[test]
fn a_restore_in_any_order_ends_the_same() {
    let mut ends: Vec<(String, Vec<(String, String)>)> = Vec::new();
    // (the channel, the message, the thread on it, a reply in the thread, a reaction, the delete, the restore)
    for order in [[0, 1, 2, 3, 4, 5, 6], [1, 0, 2, 3, 4, 5, 6], [6, 5, 4, 3, 2, 1, 0], [3, 1, 5, 2, 6, 4, 0]] {
        let mut w = FixtureWorld::new("ha3");
        let (a, b) = (w.alpha.clone(), w.bravo.clone());
        let (sp, sc, m_a, m_b) = (w.sp_shared.clone(), w.sc_shared.clone(), w.m_a1.clone(), w.m_b.clone());
        let (_, sc2) = w.other_space(&b, "shared", &[]);
        w.restore_opens();
        let [ch, m, t, r] = [(); 4].map(|()| w.next_id(909));
        let reaction = json!({"target_type": "message", "target_id": m, "member_id": m_b, "emoji": "🔥"});
        let ops = [
            w.old_op(&a, "channel.create", &sc, &ch, json!({"space_id": sp, "kind": "text", "name": "late"})),
            w.old_op(&a, "message.send", &sc, &m, say(&ch, &m_a, false)),
            w.old_op(
                &a,
                "channel.create",
                &sc,
                &t,
                json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": m}),
            ),
            w.old_op(&b, "message.send", &sc, &r, say(&t, &m_b, false)),
            w.old_op(&b, "reaction.add", &sc, &m, reaction.clone()),
            w.old_op(&a, "message.delete", &sc, &m, json!({})),
            w.old_op(&a, "message.restore", &sc, &m, json!({})),
        ];
        let forged = w.old_op(&b, "reaction.add", &sc2, &m, reaction);
        for i in order {
            let who = ops[i].account_id.clone().unwrap();
            let now = w.now;
            let (server, ..) = replay_kept(&mut w, &who, &ops[i], now);
            assert_eq!(server.0, "ok", "{order:?}: {} is an honest old op", ops[i].kind);
            if ops[i].entity_id.as_deref() == Some(&m) && ops[i].kind == "message.send" {
                let now = w.now;
                let (server, reference, stored) = replay_kept(&mut w, &b, &forged, now);
                assert_eq!(server.1, "that message is in another space", "{order:?}");
                assert_eq!(server, reference, "{order:?}");
                assert!(stored.is_empty());
            }
        }
        ends.push((format!("{order:?}"), chats_of(&w)));
    }
    for (order, end) in &ends[1..] {
        assert_eq!(*end, ends[0].1, "{order} ends otherwise than in order");
    }
}

/// Review M1: a thread whose parent message is in another space is damaged, and a write on it or in it is refused
/// for everybody, the space's owner and the message's author included; what is refused does not say whether that
/// parent is public or an aside.
#[test]
fn a_thread_under_another_spaces_message_takes_no_write_from_anybody() {
    for kind_of_space in ["shared", "internal"] {
        let mut w = FixtureWorld::new("ha4");
        let (a, b, d) = (w.alpha.clone(), w.bravo.clone(), w.delta.clone());
        let (m_a, m_b, m_d) = (w.m_a1.clone(), w.m_b.clone(), w.m_d.clone());
        let also: Vec<&str> = if kind_of_space == "shared" { vec![&b] } else { vec![] };
        let (sp, sc) = w.other_space(&a, kind_of_space, &also);
        let (sp2, sc2) = w.other_space(&d, "shared", &[]);
        let far = w.next_id(910);
        w.must_op(&d, "channel.create", &sc2, Some(&far), json!({"space_id": sp2, "kind": "text", "name": "far"}));
        w.restore_opens();
        // the threads arrive ahead of the messages they name, so nothing can say yet that those are elsewhere
        let mut threads = Vec::new();
        for aside in [false, true] {
            let (parent, thread, own, theirs) = (w.next_id(911), w.next_id(911), w.next_id(911), w.next_id(911));
            let create = json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": parent});
            w.put_back(&a, "channel.create", &sc, &thread, create);
            w.put_back(&a, "message.send", &sc, &own, say(&thread, &m_a, false));
            if kind_of_space == "shared" {
                w.put_back(&b, "message.send", &sc, &theirs, say(&thread, &m_b, false));
            }
            w.put_back(&d, "message.send", &sc2, &parent, say(&far, &m_d, aside));
            threads.push((thread, own, theirs));
        }
        let rule = json!({"target_type": "role", "target_id": "member", "allow": ["view"], "deny": []});
        let on_the_thread = [
            ("channel.set", json!({"name": "renamed"})),
            ("channel.archive", json!({})),
            ("channel.unarchive", json!({})),
            ("channel.delete", json!({})),
            ("channel.restore", json!({})),
            ("channel.set_permission", rule),
        ];
        let mut wrong = Vec::new();
        let writers = if kind_of_space == "shared" { vec![(&a, &m_a), (&b, &m_b)] } else { vec![(&a, &m_a)] };
        for (who, me) in writers {
            for (kind, payload) in &on_the_thread {
                let answers: Vec<Answer> = threads
                    .iter()
                    .map(|(t, ..)| {
                        let op = make_op(w.next_id(912), kind, &sc, Some(t), w.now, 7, 1, payload.clone());
                        server_and_reference(&w, &w.world(), who, &op, w.now)
                    })
                    .collect();
                let manage = "you don't have the manage permission in this channel";
                if answers.iter().any(|x| *x != ("forbidden".into(), manage.into(), false)) {
                    wrong.push(format!("{kind_of_space}, {who}: {kind}: {answers:?}"));
                }
            }
            for kind in ["read.mark", "read.set"] {
                let answers: Vec<Answer> = threads
                    .iter()
                    .map(|(t, ..)| {
                        let p = json!({"channel_id": t, "reader_member_id": ""});
                        let op = make_op(w.next_id(912), kind, &sc, Some(&w.next_id(915)), w.now, 7, 1, p);
                        server_and_reference(&w, &w.world(), who, &op, w.now)
                    })
                    .collect();
                let view = "you don't have the view permission in this channel";
                if answers.iter().any(|x| *x != ("forbidden".into(), view.into(), false)) {
                    wrong.push(format!("{kind_of_space}, {who}: {kind} of the thread: {answers:?}"));
                }
            }
            // a send into it waits, like one into any chat its author may not see (D-480)
            let sends: Vec<Answer> = threads
                .iter()
                .map(|(t, ..)| {
                    let new = w.next_id(913);
                    w.answer_to(who, "message.send", &sc, &new, say(t, me, false)).0
                })
                .collect();
            if sends[0] != sends[1] || sends[0].0 != "unknown_parent" {
                wrong.push(format!("{kind_of_space}, {who}: message.send: {sends:?}"));
            }
            for kind in ON_A_MESSAGE.into_iter().filter(|k| *k != "message.send") {
                for mine in [true, false] {
                    if !mine && kind_of_space == "internal" {
                        continue;
                    }
                    let answers: Vec<Answer> = threads
                        .iter()
                        .map(|(t, own, theirs)| {
                            let new = w.next_id(914);
                            let m = if mine == (who == &a) { own } else { theirs };
                            let (entity, payload) = naming(kind, &sp, t, me, m, &new);
                            w.answer_to(who, kind, &sc, &entity, payload).0
                        })
                        .collect();
                    if answers[0] != answers[1] || answers[0].0 == "ok" {
                        let whose = if mine { "their own" } else { "another's" };
                        wrong.push(format!("{kind_of_space}, {who}: {kind} on {whose} message: {answers:?}"));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "taken, or told apart by the parent:\n{}", wrong.join("\n"));
    }
}

impl FixtureWorld {
    /// Purge message `m`. `legacy`: its tombstone is one from before D-463, which says neither where the message was nor
    /// who saw it, and what it was the parent of is placed again as a rebuild places it.
    fn purge_message(&mut self, m: &str, legacy: bool) {
        let send = self.reflog.ops.iter().find(|o| o.entity_id.as_deref() == Some(m) && o.kind == "message.send");
        let send = send.unwrap().clone();
        let mut kept = json!({"purged": true});
        if !legacy {
            kept["channel_id"] = send.payload["channel_id"].clone();
            kept["visibility"] = send.payload.get("visibility").cloned().unwrap_or(json!({"mode": "all"}));
        }
        let cfg = self.env.state.cfg.clone();
        let target = purge::Target::Message(m.into());
        let ids = db_op(&self.env, |conn| purge::ops_for(conn, &target).unwrap());
        {
            let mut conn = self.env.state.db.write(chorus_server::metrics::Class::Other);
            purge::run(&cfg, &mut conn, &target, "test").unwrap();
            if legacy {
                let bare = "UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1";
                assert_eq!(conn.execute(bare, [&send.id]).unwrap(), 1);
                chorus_server::access::chain::fill_roots(&conn).unwrap();
            }
        }
        for op in self.reflog.ops.iter_mut().filter(|o| ids.contains(&o.id)) {
            op.payload = kept.clone();
        }
        let fact = PurgeFact {
            kind: ErasedKind::Message,
            account_id: send.account_id.clone(),
            received_at: self.reflog.op_meta.get(&send.id).map(|m| m.received_at),
            occurred_at: send.occurred_at.or(Some(send.time())),
            channel_id: kept.get("channel_id").and_then(Value::as_str).map(str::to_owned),
            visibility: kept.get("visibility").cloned(),
        };
        self.reflog.purged.insert(m.into(), fact);
    }

    /// A thread of `who`'s in `space` under a message of theirs in `ch`: (that message, the thread).
    fn thread_in(&mut self, who: &str, me: &str, space: &str, ch: &str) -> (String, String) {
        let (sc, parent, thread) = (format!("space:{space}"), self.next_id(920), self.next_id(920));
        self.must_op(who, "message.send", &sc, Some(&parent), say(ch, me, false));
        let create = json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": parent});
        self.must_op(who, "channel.create", &sc, Some(&thread), create);
        (parent, thread)
    }
}

const PARENT_GONE: &str = "The message this thread belongs to was deleted";

/// A thread whose parent message was purged before D-463 has no recorded root, so it is a damaged chat like any other: a
/// message in it answers as one never seen to everybody but its author, whichever space it is in and the write names.
#[test]
fn a_message_under_a_parent_purged_before_d463_answers_as_one_never_seen() {
    let mut w = FixtureWorld::new("ha5");
    let (a, b, c, d) = (w.alpha.clone(), w.bravo.clone(), w.charlie.clone(), w.delta.clone());
    let (m_a, m_b, m_c, m_d) = (w.m_a1.clone(), w.m_b.clone(), w.m_c.clone(), w.m_d.clone());
    let (sp, sc, ch) = (w.sp_shared.clone(), w.sc_shared.clone(), w.ch_open.clone());
    let (sp2, sc2) = w.other_space(&d, "shared", &[]);
    let front = w.next_id(921);
    w.must_op(&d, "channel.create", &sc2, Some(&front), json!({"space_id": sp2, "kind": "text", "name": "front"}));
    let (parent, thread) = w.thread_in(&a, &m_a, &sp, &ch);
    let (parent2, thread2) = w.thread_in(&d, &m_d, &sp2, &front);
    let mut said = Vec::new();
    for (name, who, me, scope, chat, aside) in [
        ("the owner's", &a, &m_a, &sc, &thread, false),
        ("the owner's aside", &a, &m_a, &sc, &thread, true),
        ("the member's", &b, &m_b, &sc, &thread, false),
        ("the other space's", &d, &m_d, &sc2, &thread2, false),
        ("the other space's aside", &d, &m_d, &sc2, &thread2, true),
    ] {
        let m = w.next_id(922);
        w.must_op(who, "message.send", scope, Some(&m), say(chat, me, aside));
        said.push((name, who.clone(), m));
    }
    w.purge_message(&parent, true);
    w.purge_message(&parent2, true);
    said.push(("never seen", String::new(), w.next_id(923)));

    let world = w.world();
    let mut wrong = Vec::new();
    for (who, me, space, chat) in
        [(&a, &m_a, &sp, &ch), (&b, &m_b, &sp, &ch), (&c, &m_c, &sp, &ch), (&d, &m_d, &sp2, &front)]
    {
        let scope = format!("space:{space}");
        for kind in ON_A_MESSAGE.into_iter().chain(["a used id"]) {
            let mut answers = Vec::new();
            for (name, by, m) in &said {
                // a fresh id is a new message: §2.3's accepted create-only oracle
                if by == who || (kind == "a used id" && by.is_empty()) {
                    continue;
                }
                let new = w.next_id(924);
                let (kind, (entity, payload)) = match kind {
                    "a used id" => ("message.send", (m.clone(), say(chat, me, false))),
                    _ => (kind, naming(kind, space, chat, me, m, &new)),
                };
                w.now += 10;
                let op = make_op(w.next_id(925), kind, &scope, Some(&entity), w.now, 7, 1, payload);
                answers.push((*name, server_and_reference(&w, &world, who, &op, w.now)));
            }
            if answers.iter().any(|(_, x)| x.0 == "ok" || x.0 == "bad_request" || *x != answers[0].1) {
                wrong.push(format!("{who} in {space}: {kind}: {answers:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "told apart, or taken:\n{}", wrong.join("\n"));
}

/// Under a parent purged since D-463 whoever can see the thread is told that it is closed (D-271). Under one purged before
/// it only that parent's author is; anybody else's own message there is refused as private, as the parent may have been.
#[test]
fn a_thread_under_a_purged_parent_is_closed_to_who_can_see_it() {
    for legacy in [true, false] {
        let mut w = FixtureWorld::new("ha6");
        let (a, b, m_a, m_b) = (w.alpha.clone(), w.bravo.clone(), w.m_a1.clone(), w.m_b.clone());
        let (sp, sc, ch) = (w.sp_shared.clone(), w.sc_shared.clone(), w.ch_open.clone());
        let (parent, thread) = w.thread_in(&a, &m_a, &sp, &ch);
        let (by_a, by_b) = (w.next_id(926), w.next_id(926));
        w.must_op(&a, "message.send", &sc, Some(&by_a), say(&thread, &m_a, false));
        w.must_op(&b, "message.send", &sc, Some(&by_b), say(&thread, &m_b, false));
        w.purge_message(&parent, legacy);
        for (who, me, own, other) in [(&a, &m_a, &by_a, &by_b), (&b, &m_b, &by_b, &by_a)] {
            for kind in ["message.delete", "message.edit", "reaction.add"] {
                for (whose, m) in [("their own", own), ("another's", other)] {
                    if whose == "another's" && (legacy || kind == "message.edit") {
                        continue;
                    }
                    let new = w.next_id(927);
                    let (entity, payload) = naming(kind, &sp, &thread, me, m, &new);
                    let (answer, _) = w.answer_to(who, kind, &sc, &entity, payload);
                    let refused = match legacy && who == &b {
                        true => ("forbidden".to_string(), "that item is private".to_string(), false),
                        false => ("chat_read_only".to_string(), PARENT_GONE.to_string(), false),
                    };
                    assert_eq!(answer, refused, "legacy {legacy}: {kind} on {whose} by {who}");
                }
            }
        }
    }
}

/// A thread, its purged parent and what was said in it, put back in any order, end the same: with a tombstone from
/// before D-463 the thread has no root in any of them, with one from after it has one in all.
#[test]
fn a_restore_of_a_thread_under_a_purged_parent_ends_the_same_in_any_order() {
    for legacy in [true, false] {
        let mut ends: Vec<Vec<(String, String)>> = Vec::new();
        let orders = [[0, 1, 2, 3, 4, 5, 6], [6, 5, 4, 3, 2, 1, 0], [3, 2, 1, 0, 5, 4, 6], [2, 4, 3, 6, 0, 5, 1]];
        for order in orders {
            let mut w = FixtureWorld::new("ha7");
            let (a, b) = (w.alpha.clone(), w.bravo.clone());
            let (sp, sc, m_b) = (w.sp_shared.clone(), w.sc_shared.clone(), w.m_b.clone());
            w.restore_opens();
            let [ch, parent, t, r] = [(); 4].map(|()| w.next_id(928));
            let mut gone = json!({"purged": true});
            if !legacy {
                gone["channel_id"] = json!(ch);
                gone["visibility"] = json!({"mode": "all"});
            }
            let on_r = json!({"target_type": "message", "target_id": r, "member_id": w.m_a1, "emoji": "🔥"});
            let thread = json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": parent});
            let ops = [
                w.old_op(&a, "channel.create", &sc, &ch, json!({"space_id": sp, "kind": "text", "name": "late"})),
                w.old_op(&a, "message.send", &sc, &parent, gone),
                w.old_op(&a, "channel.create", &sc, &t, thread),
                w.old_op(&b, "message.send", &sc, &r, say(&t, &m_b, false)),
                w.old_op(&a, "reaction.add", &sc, &r, on_r),
                w.old_op(&b, "message.delete", &sc, &r, json!({})),
                w.old_op(&b, "message.restore", &sc, &r, json!({})),
            ];
            for i in order {
                let who = ops[i].account_id.clone().unwrap();
                let now = w.now;
                let (server, ..) = replay_kept(&mut w, &who, &ops[i], now);
                assert_eq!(server.0, "ok", "legacy {legacy}, {order:?}: {} is an honest old op", ops[i].kind);
            }
            ends.push(chats_of(&w));
            let placed = db_op(&w.env, |conn| {
                let root = "SELECT root_channel_id IS NOT NULL FROM channel WHERE id = ?1";
                conn.query_row(root, [&t], |r| r.get::<_, bool>(0)).unwrap()
            });
            assert_eq!(placed, !legacy, "{order:?}");
        }
        for (order, end) in orders.iter().zip(&ends) {
            assert_eq!(*end, ends[0], "legacy {legacy}: {order:?} ends otherwise than in order");
        }
    }
}
