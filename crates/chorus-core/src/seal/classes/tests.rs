use super::*;
use crate::map::{Map as BTreeMap, Set as BTreeSet};
use crate::op::CATALOGUE;
use serde_json::json;

/// A realistic payload of every kind in the catalogue, as the clients write them (the web
/// `sync.create` sites, Android `data/`, DATA_MODEL §3). Every path the tables say can occur
/// is in one of these, so the completeness test proves both directions: nothing that occurs is
/// unclassified, and nothing classified is a path no op can carry.
fn samples() -> Vec<(&'static str, Value)> {
    vec![
        (
            "account.set",
            json!({"display_name":"Vayne","handle":"vayne","avatar_blob":"ab","settings":{"follow_ceiling":{"mode":"friends"}}}),
        ),
        (
            "system.set",
            json!({"name":"The Lanterns","tag":"TL","description":"A body of three.",
            "description_entities":[{"type":"bold","offset":0,"length":3}],"color":"#7A5C3E",
            "timezone":"Europe/London","terminology":{"fronting":"Fronting"}}),
        ),
        // v2: the structural offset schedule bound to that zone (D-200, R2b)
        (
            "system.set",
            json!({"time_rules":{"version":1,"tz":"Europe/London","tz_clock":"000000000001-0000-00000001",
            "transitions":[[0,0],[1711846800000_i64,60]],"covered_until":1743296400000_i64}}),
        ),
        (
            "member.create",
            json!({"name":"Kai","display_name":"Kai","pronouns":"they/them","description":"Quiet mornings.",
            "description_entities":[{"type":"italic","offset":0,"length":5}],"color":"#C0694E",
            "avatar_blob":"av","avatar_key":"env","banner_blob":"bn","banner_key":"env2","birthday":"1994-04-02",
            "sigils":["🌊","K"],"proxy_tags":[{"prefix":"K:","suffix":""}],"pinned_post_id":"pst_1",
            "sort_key":"a0001","is_locked":false,"visibility":{"mode":"private"},
            "field_visibility":{"name":{"mode":"private"},"banner":{"mode":"friends"}},
            "notify_policy":{"announce":false},"short_id":"kai","pk_id":"pk_kai","is_self":true,
            "handles":[{"handle":"kai","device":"dev_1"}]}),
        ),
        (
            "member.set",
            json!({"name":"Kai","display_name":"Kai","pronouns":"they/them","description":"Quiet mornings.",
            "description_entities":[],"color":"#C0694E","avatar_blob":"av","avatar_key":"env",
            "banner_blob":"bn","banner_key":"env2","birthday":"1994-04-02","sigils":["🌊"],
            "proxy_tags":[],"pinned_post_id":null,"sort_key":"a0002","is_locked":true,
            "visibility":{"mode":"friends"},"field_visibility":{"name":{"mode":"private"}},
            "notify_policy":{},"short_id":"kai","pk_id":"pk_kai","handles":[{"handle":"kai","device":"dev_1"}]}),
        ),
        ("member.archive", json!({})),
        ("member.unarchive", json!({})),
        ("member.delete", json!({})),
        ("member.restore", json!({})),
        (
            "group.create",
            json!({"kind":"group","parent_id":"grp_0","name":"The Fronters","description":"Everyone who fronts.",
            "description_entities":[],"color":"#3C6E71","icon":"users","avatar_blob":"av3","avatar_key":"env3",
            "can_front":true,"sort_key":"b0001","visibility":{"mode":"friends"}}),
        ),
        (
            "group.set",
            json!({"kind":"group","parent_id":null,"name":"The Fronters","description":"Everyone who fronts.",
            "description_entities":[],"color":"#3C6E71","icon":"users","avatar_blob":"av3","avatar_key":"env3",
            "can_front":true,"sort_key":"b0002","visibility":{"mode":"friends"}}),
        ),
        ("group.delete", json!({})),
        ("group.restore", json!({})),
        ("group.add_member", json!({"member_id":"mem_kai"})),
        ("group.remove_member", json!({"member_id":"mem_kai"})),
        (
            "state.create",
            json!({"name":"Blurry","description":"A soft state.","color":"#8877AA","icon":"cloud","sort_key":"c0001"}),
        ),
        (
            "state.set",
            json!({"name":"Blurry","description":"A softer state.","color":"#8877AA","icon":"cloud","sort_key":"c0002"}),
        ),
        ("state.delete", json!({})),
        ("state.restore", json!({})),
        (
            "field.define",
            json!({"name":"Role","type":"multi_select","options":{"choices":["host","caretaker"]},
            "default_visibility":{"mode":"friends"},"sort_key":"d0001"}),
        ),
        (
            "field.set_def",
            json!({"name":"Role","options":{"choices":["host","caretaker","driver"]},
            "default_visibility":{"mode":"friends"},"sort_key":"d0002"}),
        ),
        ("field.delete_def", json!({})),
        ("field.set_value", json!({"member_id":"mem_kai","field_id":"fld_role","value":["host"]})),
        (
            "front.switch",
            json!({"entries":[{"subject_type":"member","subject_id":"mem_kai","level":"front","is_primary":true}],
            "based_on":"op_0","note":"Tired but here.","notify":"silent"}),
        ),
        (
            "front.add",
            json!({"entry":{"subject_type":"member","subject_id":"mem_kai","level":"cocon","is_primary":false},
            "position":1,"based_on":"op_1","notify":"default","note":"Joining quietly."}),
        ),
        (
            "front.remove",
            json!({"subject_type":"member","subject_id":"mem_kai","based_on":"op_2","notify":"now",
            "note":"Stepping back."}),
        ),
        (
            "front.update",
            json!({"subject_type":"member","subject_id":"mem_kai","level":"front","is_primary":true,
            "position":0,"based_on":"op_3","note":"Fronting now."}),
        ),
        ("front.retract", json!({"target_op_id":"op_4"})),
        ("front.unretract", json!({"target_op_id":"op_4"})),
        (
            "front.amend",
            json!({"target_op_id":"op_5","occurred_at":1790000000000i64,
            "entries":[{"subject_type":"member","subject_id":"mem_june","level":"present","is_primary":false}],
            "note":"Corrected."}),
        ),
        ("front.review_resolve", json!({"review_id":"rev_1","resolution":"keep_both"})),
        ("front.review_resolve", json!({"review_id":"held:op_11#lineage","resolution":"replaced","by":["op_12"]})),
        ("front.review_resolve", json!({"review_id":"held:op_13","resolution":"discard","companion_action":"release"})),
        (
            "front.define",
            json!({"name":"Body","follow_source":"frt_1","authorship_layers":["quiet"],
            "notification_layers":[],"purpose_layers":{"mentions":["quiet"],"reading":[]},"deleted":false}),
        ),
        ("front.layer", json!({"layer_id":"quiet","name":"Quiet","level":-10,"deleted":false})),
        (
            "front.change",
            json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"mem_kai",
            "layer_id":"quiet","is_primary":true}],"based_on":"op_6","note":"Back.","notify":"silent",
            "effective_at":1790000000000i64,"history_only":true}),
        ),
        (
            "front.change",
            json!({"action":"add","entry":{"subject_type":"member","subject_id":"mem_june",
            "layer_id":"front","is_primary":false},"position":0,"based_on":"op_7","notify":"default"}),
        ),
        (
            "front.change",
            json!({"action":"update","subject_type":"member","subject_id":"mem_kai","layer_id":"front",
            "is_primary":true,"position":0,"based_on":"op_8"}),
        ),
        ("front.change", json!({"action":"retract","target_op_id":"op_9"})),
        ("front.change", json!({"action":"resume"})),
        (
            "front.change",
            json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"mem_kai",
            "layer_id":"front","is_primary":true}],"effective_at":1790000000000i64,"history_only":true,
            "replaces":["held:op_11#lineage"]}),
        ),
        (
            "front.change",
            json!({"action":"amend","target_op_id":"op_10","occurred_at":1790000000000i64,"entries":[],"note":"Fix"}),
        ),
        (
            "space.create",
            json!({"kind":"internal","name":"The Lanterns","icon":"home","color":"#7A5C3E",
            "description":"Our home.","settings":{"slow_mode_s":0},
            "roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view"]}]}),
        ),
        (
            "space.set",
            json!({"name":"The Lanterns","icon":"home","color":"#7A5C3E","description":"Our home.",
            "settings":{"slow_mode_s":30},
            "roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view"]}]}),
        ),
        ("space.delete", json!({})),
        ("space.restore", json!({})),
        ("space.join", json!({"account_id":"acc_june"})),
        ("space.leave", json!({"account_id":"acc_june"})),
        ("space.set_role", json!({"account_id":"acc_june","role":"admin"})),
        (
            "space.set_roles",
            json!({"roles":[{"id":"mod","name":"Moderator","color":"#335577","perms":["view","send"]}]}),
        ),
        (
            "space.set_permission",
            json!({"target_type":"role","target_id":"everyone","allow":["view"],"deny":["manage"]}),
        ),
        ("space.set_sharing", json!({"member_names":true,"fronts":false,"fronts_delay_min":60})),
        (
            "channel.create",
            json!({"space_id":"spc_lanterns","kind":"text","category":"Rooms","name":"general",
            "topic":"Anything at all","avatar_blob":"av4","avatar_key":"env4","icon":"hash",
            "color":"#7A5C3E","parent_message_id":"msg_0","member_ids":["mem_kai"],
            "settings":{"slow_mode_s":30},"sort_key":"e0001","special":"notes"}),
        ),
        (
            "channel.set",
            json!({"member_ids":["mem_kai","mem_june"],"settings":{"slow_mode_s":60},"color":"#7A5C3E",
            "avatar_blob":"av5","name":"general","topic":"Anything at all","icon":"hash",
            "category":"Rooms","sort_key":"e0002","avatar_key":"env5"}),
        ),
        ("channel.archive", json!({})),
        ("channel.unarchive", json!({})),
        ("channel.delete", json!({})),
        ("channel.restore", json!({})),
        ("channel.set_permission", json!({"target_type":"role","target_id":"mod","allow":["attach"],"deny":[]})),
        (
            "message.send",
            json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Morning, all.",
            "entities":[{"type":"bold","offset":0,"length":7}],
            "segments":[{"offset":0,"length":12,"authors":["mem_kai"]}],"cw":"food","tags":["notes"],
            "visibility":{"mode":"private"},"attachments":["att_1"],"sent_offline":false,"kind":"text",
            "mentions":[{"type":"member","id":"mem_june"}],"reply_to":"msg_0"}),
        ),
        (
            "message.send",
            json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Soup or rice?","entities":[],
            "poll":{"question":"Dinner?","options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],
            "multiple":false,"closes_at":1790003600000i64}}),
        ),
        (
            "message.send",
            json!({"channel_id":"chg_handover","authors":["mem_kai"],"text":"Handing over.","entities":[],
            "handover":{"deliver":"next_switch","checklist":[{"id":"keys","text":"Lock the door"},
            {"id":"meds","text":"Evening meds"}]}}),
        ),
        (
            "message.send",
            json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"hi","entities":[],
            "quote":{"message_id":"msg_2","offset":0,"length":7,"text":"Morning","entities":[]}}),
        ),
        // §2.2's nullable containers: an explicit null is absence, not an unclassifiable value
        (
            "message.send",
            json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Plain hello.","entities":[],
            "poll":null,"handover":null,"quote":null}),
        ),
        (
            "message.send",
            json!({"channel_id":"chg_handover","authors":["mem_kai"],"text":"No list this time.",
            "entities":[],"handover":{"deliver":"now","checklist":null}}),
        ),
        (
            "message.send",
            json!({"channel_id":"chg_general","authors":["mem_kai"],"text":"Look","entities":[],
            "quote":{"attachments":[{"id":"top","blob_hash":"h","thumb_blob_hash":"t","size":10,"account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","is_spoiler":false,"filename":"top.jpg","mime":"image/jpeg","alt_text":"top"}],"items":[{"message_id":"msg_3","channel_name":"art","authors":["mem_june"],
            "text":"a drawing","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":9,
            "attachments":[{"id":"att_2","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h5","thumb_blob_hash":"h6","filename":"drawing.png",
            "mime":"image/png","size":1024,"alt_text":"A sketch","is_spoiler":false}]}]}}),
        ),
        (
            "message.forward",
            json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Saving this.","entities":[],
            "segments":[{"offset":0,"length":12,"authors":["mem_kai"]}],"cw":null,"tags":[],
            "reply_to":null,"visibility":null,"attachments":["att_3"],"sent_offline":false,"kind":"text",
            "mentions":[],"forward_of_id":"msg_4",
            "forward_snapshot":[{"message_id":"msg_4","channel_name":"general","authors":["mem_june"],
            "text":"a thought","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":8,
            "attachments":[{"id":"att_4","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h7","thumb_blob_hash":"h8","filename":"note.txt",
            "mime":"text/plain","size":12,"alt_text":"","is_spoiler":true}]}]}),
        ),
        (
            "message.forward",
            json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Vote!","entities":[],
            "poll":{"question":"Dinner?","options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],
            "multiple":true,"closes_at":1790003600000i64},
            "quote":{"message_id":"msg_5","offset":0,"length":1,"text":"x","entities":[]},
            "forward_of_id":"msg_5","forward_snapshot":[]}),
        ),
        (
            "message.forward",
            json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Look","entities":[],
            "poll":null,"quote":null,"forward_of_id":"msg_11","forward_snapshot":[]}),
        ),
        (
            "message.forward",
            json!({"channel_id":"chg_notes","authors":["mem_kai"],"text":"Look","entities":[],
            "quote":{"attachments":[{"id":"top","blob_hash":"h","thumb_blob_hash":"t","size":10,"account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","is_spoiler":false,"filename":"top.jpg","mime":"image/jpeg","alt_text":"top"}],"items":[{"message_id":"msg_6","channel_name":"art","authors":["mem_june"],
            "text":"a sketch","entities":[],"occurred_at":1790000000000i64,"offset":0,"length":8,
            "attachments":[{"id":"att_6","account_id":"acc_owner","width":100,"height":20,"duration_ms":30,"waveform":[1,2],"file_key":"key","blob_hash":"h13","thumb_blob_hash":"h14","filename":"sketch.png",
            "mime":"image/png","size":64,"alt_text":"","is_spoiler":false}]}]},
            "forward_of_id":"msg_6","forward_snapshot":[]}),
        ),
        (
            "message.edit",
            json!({"message_id":"msg_1","kind":"text","sent_offline":false,"text":"Morning, all!","entities":[],
            "segments":[{"offset":0,"length":13,"authors":["mem_kai"]}],"cw":null,"mentions":[]}),
        ),
        ("message.delete", json!({"message_id":"msg_1"})),
        ("message.restore", json!({"message_id":"msg_1"})),
        ("message.pin", json!({"message_id":"msg_1"})),
        ("message.unpin", json!({"message_id":"msg_1"})),
        ("handover.ack", json!({"message_id":"msg_9","member_id":"mem_kai"})),
        ("checklist.set", json!({"message_id":"msg_9","item_id":"keys","done":true,"member_id":"mem_kai"})),
        ("reaction.add", json!({"target_type":"message","target_id":"msg_1","emoji":"🫂","member_id":"mem_kai"})),
        ("reaction.remove", json!({"target_type":"message","target_id":"msg_1","emoji":"🫂","member_id":"mem_kai"})),
        (
            "read.mark",
            json!({"channel_id":"chg_general","message_id":"msg_1","message_at":1790000000000i64,
            "reader_member_id":"mem_kai"}),
        ),
        (
            "read.set",
            json!({"channel_id":"chg_general","message_id":"msg_1","message_at":1790000000000i64,
            "reader_member_id":"mem_kai"}),
        ),
        (
            "attachment.create",
            json!({"blob_hash":"h9","thumb_blob_hash":"h10","filename":"photo.jpg","mime":"image/jpeg",
            "size":20480,"width":1024,"height":768,"duration_ms":3200,"alt_text":"A lamp",
            "waveform":"AAAA","is_spoiler":false,"file_key":"env6"}),
        ),
        ("attachment.set", json!({"alt_text":"A brighter lamp","is_spoiler":true})),
        (
            "post.create",
            json!({"kind":"entry","authors":["mem_kai"],"title":"A morning","text":"Sun through the blinds.",
            "entities":[],"mood":"calm","tags":["journal"],"cw":null,"visibility":{"mode":"private"},
            "reply_to":"pst_0","quote":{"post_id":"pst_2"},"repost_of":"pst_3","attachments":["att_5"],
            "sent_offline":false,
            "poll":{"question":"Tea?","options":[{"id":"a","text":"Yes"},{"id":"b","text":"No"}],
            "multiple":false,"closes_at":1790003600000i64},"alerts":"delayed",
            "mentions":[{"type":"member","id":"mem_june"}],
            "keys":{"kid_item":[["kid_audience","wrap"]]},
            "author_cards":[{"of_type":"member","of_id":"mem_kai","card":"env7"}]}),
        ),
        (
            "post.edit",
            json!({"post_id":"pst_1","title":"A morning","text":"Sun through the blinds, again.",
            "entities":[],"mood":null,"tags":[],"cw":null,"mentions":[],"visibility":{"mode":"friends"},
            "sent_offline":false,
            "keys":{"kid_item":[["kid_audience","wrap2"]]}}),
        ),
        (
            "post.create",
            json!({"kind":"note","authors":["mem_kai"],"text":"Later.","entities":[],
            "visibility":{"mode":"private"},"poll":null}),
        ),
        ("post.delete", json!({})),
        ("post.restore", json!({})),
        ("post.set_visibility", json!({"visibility":{"mode":"friends"},"keys":{"kid_item":[["kid_friends","wrap3"]]}})),
        ("post.react", json!({"target_type":"post","target_id":"pst_1","emoji":"💜","member_id":"mem_kai"})),
        ("post.unreact", json!({"target_type":"post","target_id":"pst_1","emoji":"💜","member_id":"mem_kai"})),
        (
            "post.attachment",
            json!({"blob_hash":"h11","thumb_blob_hash":"h12","filename":"page.png","mime":"image/png",
            "size":4096,"width":800,"height":600,"duration_ms":null,"alt_text":"A page",
            "waveform":null,"is_spoiler":false,"file_key":"env8"}),
        ),
        (
            "draft.set",
            json!({"context":"chg_general","authors":["mem_kai"],"text":"half a thought",
            "entities":[{"type":"italic","offset":0,"length":4}]}),
        ),
        ("draft.delete", json!({})),
        ("highlight.add", json!({"profile_member_id":"mem_kai","post_id":"pst_1"})),
        ("highlight.remove", json!({"profile_member_id":"mem_kai","post_id":"pst_1"})),
        ("highlight.reorder", json!({"profile_member_id":"mem_kai","post_id":"pst_1","sort_key":"f0001"})),
        ("poll.vote", json!({"member_id":"mem_kai","choices":["a"]})),
        ("message.poll_tally", json!({"channel_id":"chg_general","counts":{"a":1,"b":0},"voters":1})),
        ("post.poll_tally", json!({"counts":{"a":0,"b":2},"voters":1})),
        ("message.poll_close", json!({"channel_id":"chg_general"})),
        ("post.poll_close", json!({})),
        ("poll.nudge", json!({"member_ids":["mem_june"],"by_member_id":"mem_kai"})),
        (
            "reltype.set",
            json!({"name":"partner","inverse_name":"partner","is_symmetric":true,"color":"#AA4488",
            "icon":"heart"}),
        ),
        (
            "reltype.set",
            json!({
                "arity":"group","directional":false,"reciprocal":false,"transitive":false,
                "exclusive":false,"priority":25,"ends":{"peer":["member"]},"template":"dual",
                "see":"both","act":"both","side":"both","shown":"off","listed":"off","posts":"off",
                "see_messages":"off","inseparable":false,"one_shown":{"scopes":["lists"]},"present":{"reading":"both"}
            }),
        ),
        ("reltype.delete", json!({})),
        (
            "relationship.set",
            json!({"from_member_id":"mem_kai","to_kind":"member","to_id":"mem_june","to_label":null,
            "type_id":"rel_partner","note":"Since spring.","visibility":{"mode":"friends"}}),
        ),
        (
            "relationship.set",
            json!({
                "form":"v2","type_id":"dual","since_at":1,"until_at":2,"certain":true,"priority":25,
                "ends":[{"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}],
                "condition":null,"supersedes":"old","migration_source":"pref",
                "see":"both","act":"both","side":"both","shown":"off","listed":"off","posts":"off",
                "see_messages":"off","inseparable":false,"one_shown":{"scopes":["lists"]},"present":{"reading":"both"}
            }),
        ),
        ("relationship.delete", json!({})),
        (
            "remap.create",
            json!({"effective_at":100,"until_at":200,"scope":"local","root":"mem_kai",
            "entries":[{"id":"ent_1","from":["mem_june"],"to":["mem_wren"],"mode":"replaced",
            "past":"heirs","counts":"merged","handles":"keep"}],"maintainer":"mem_kai",
            "visibility":{"mode":"private"},"note":"env9","companion_ids":["op_1"],
            "plan":{"edits":[{"kind":"member.archive","entity_id":"mem_june","payload":{}},
            {"kind":"handle.move","payload":{"handle":"june","from":"mem_june","to":"mem_wren"}}],
            "trash":["op_2"]}}),
        ),
        ("remap.reverse", json!({"reversed":true})),
        (
            "remap.unpacked",
            json!({"remap_op_id":"op_3","part":"edits",
            "outcomes":[{"result":"refused","why":"taken","indexes":[1]},{"result":"superseded","indexes":[0,2]}]}),
        ),
        ("list.set", json!({"name":"Close friends","description":"People we trust.","visibility":{"mode":"private"}})),
        ("list.delete", json!({})),
        ("list.add", json!({"member_id":"mem_june"})),
        ("list.remove", json!({"member_id":"mem_june"})),
        (
            "feed.set",
            json!({"name":"Vents","description":"Tagged vents.","query":"tag:vent or mood:tired",
            "query_ast":{"op":"or","args":[
                {"op":"tag","value":"vent"},
                {"op":"not","arg":{"op":"mood","value":"tired"}},
                {"op":"and","args":[
                    {"op":"from","from":{"type":"name","name":"kai"}},
                    {"op":"from","from":{"type":"list","name":"close friends"}},
                    {"op":"kind","value":"entry"},
                    {"op":"has","value":"image"},
                    {"op":"in","value":"therapy notes"},
                    {"op":"since","at":{"type":"ago","ms":2592000000i64}}]}]},
            "visibility":{"mode":"private"}}),
        ),
        (
            "feed.set",
            json!({"name":"Last month","description":null,"query":"until:2026-11-01",
            "query_ast":{"op":"until","at":{"type":"date","date":"2026-11-01"}},
            "visibility":{"mode":"friends"}}),
        ),
        ("feed.delete", json!({})),
        (
            "bucket.set",
            json!({"name":"Close friends","icon":"star","color":"#446688","sort_key":"g0001",
            "ceiling":{"mode":"friends"}}),
        ),
        ("bucket.delete", json!({})),
        ("bucket.assign", json!({"follower_account_id":"acc_june"})),
        ("bucket.unassign", json!({"follower_account_id":"acc_june"})),
        ("follow.request", json!({"follower_account_id":"acc_june","target_account_id":"acc_vayne"})),
        ("follow.accept", json!({})),
        ("follow.set_ceiling", json!({"ceiling":{"mode":"friends"}})),
        (
            "follow.set_prefs",
            json!({"prefs":{"enabled":true,"subjects":"all","levels":["front"],"switch_outs":false,
            "delivery":"each","digest_time":"20:00","quiet_behaviour":"hold","layers":[]}}),
        ),
        ("follow.end", json!({"by_account_id":"acc_june"})),
        ("stage.save", json!({"name":"Morning pages","definition":{"post_id":"pst_1","sections":[]}})),
        ("stage.delete", json!({})),
        ("pref.set", json!({"device":"dev_1","key":"bookmark:pst_1","value":true})),
        // clearing a member's state (member_state.rs: a null value clears it)
        ("pref.set", json!({"device":"","key":"member_status:mem_kai","value":null})),
        // §2.2: the keys the server reads keep their value plain
        ("pref.set", json!({"device":"","key":"notify_chat","value":"mentions"})),
        ("pref.set", json!({"device":"","key":"notify_channel:chg_general","value":"all"})),
        ("pref.set", json!({"device":"","key":"notify_member:mem_kai","value":{"mentions":"always"}})),
        ("pref.set", json!({"device":"","key":"share_typing","value":false})),
        ("pref.set", json!({"device":"","key":"share_reads","value":false})),
        ("pref.set", json!({"device":"","key":"follow_ceiling","value":{"mode":"friends"}})),
        ("pref.set", json!({"device":"","key":"member_subsystem:mem_kai","value":"grp_fronters"})),
        ("pref.set", json!({"device":"","key":"authorship_front:frt_body","value":"front"})),
        ("pref.set", json!({"device":"","key":"members.view","value":{"pills":"first","flat":false}})),
        // every other key is content, even one that only looks like a server-read key
        ("pref.set", json!({"device":"","key":"theme","value":"latte"})),
        ("pref.set", json!({"device":"","key":"notify_chat_extra","value":"all"})),
        (
            "pref.set",
            json!({"device":"","key":"member_status:mem_kai","value":{"at":1790000000000i64,
            "clear_on_leave":false,"audience":{"mode":"friends"},"sealed":"env9"}}),
        ),
        (
            "pref.set",
            json!({"device":"","key":"member_status:mem_june","value":{"at":1790000000000i64,
            "clear_on_leave":true,"audience":{"mode":"friends"},"tags":["tired","state:blurry"],
            "note":"Low spoons.","text":"Tired · Low spoons."}}),
        ),
        (
            "card.set",
            json!({"space_id":"spc_lanterns","of_type":"member","of_id":"mem_kai","card":"env10",
            "color":"#C0694E","avatar_blob":"h15"}),
        ),
        (
            "emoji.create",
            json!({"name":"kai_wave","aliases":["wave"],"category":"Custom","blob_hash":"h13",
            "is_animated":false}),
        ),
        (
            "emoji.set",
            json!({"name":"kai_wave","aliases":["wave","hello"],"category":"Custom","blob_hash":"h13",
            "is_animated":true}),
        ),
        ("emoji.delete", json!({})),
        ("emoji.restore", json!({})),
        // §4.8: stage 1's key records, as a device writes them (E2a; values shaped, not real keys)
        (
            "key.root",
            json!({"epoch": 2, "kid": "k".repeat(22), "p": "p".repeat(22), "exchange_alg": "p256",
            "exchange_public": "X", "exchange_private": "x", "sign_alg": "p256", "sign_public": "G",
            "sign_private": "g", "reason": "signout", "at": "0000000000aa-0001-00000001", "prev": "w",
            "chain": {"by": "a", "e": 1, "s": "s"}, "self": {"by": "a", "e": 2, "s": "s"}, "mac": "m",
            "wraps": [["device:d1", "c"], ["recovery:r1", "c"]], "roster": [["device:d1", "k"], ["recovery:r1", "k"]],
            "revoked": ["device:d0"],
            "recovery": [{"rid": "r1", "kind": "code", "alg": "p256", "public": "R", "private": "r", "epoch": 2, "mac": "m"}]}),
        ),
        ("key.wrap", json!({"kid": "k", "to": "device:d1", "c": "c"})),
        (
            "key.device",
            json!({"device_id": "d1", "epoch": 2, "seal_alg": "p256", "seal_public": "S", "link": "l",
            "approval": {"c": "c", "proof": "p"}, "mac": "m"}),
        ),
        (
            "key.recovery",
            json!({"rid": "r2", "kind": "code", "alg": "p256", "public": "R", "private": "r", "epoch": 2, "mac": "m"}),
        ),
    ]
}

/// Every payload path of every kind is classified, and every kind has a payload to check
/// (ENCRYPTION §2.1). A field later added to a generator or a payload fails this test until a
/// table entry classifies it.
///
/// What this proves: every path in the samples is classified, every table entry occurs in
/// some sample, and every field this crate's lists and rules expose is in the samples (see
/// `every_field_a_kind_accepts_is_in_its_samples`). It is not a derivation of the schema: a
/// shape `payload_shape` accepts but `SHAPE_FIELDS` misses, or a nested variant nobody wrote
/// a sample for, can still escape; the transcribed list and the container tests are the
/// guard against that, and both must move with `op.rs`.
#[test]
fn every_payload_path_of_every_kind_is_classified() {
    let kinds: BTreeSet<&str> = CATALOGUE.iter().map(|spec| spec.kind).collect();
    let ahead: BTreeSet<&str> = SEALED_AHEAD.iter().map(|(kind, _, _)| *kind).collect();
    let mut sampled: BTreeSet<&str> = BTreeSet::new();
    for (kind, payload) in samples() {
        assert!(
            kinds.contains(kind) || ahead.contains(kind),
            "a sample of {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
        );
        sampled.insert(kind);
        classify(kind, &payload).unwrap_or_else(|e| panic!("{e}\npayload {payload}"));
    }
    let missing: Vec<&str> = kinds.difference(&sampled).copied().collect();
    assert!(missing.is_empty(), "no payload to classify for {missing:?}");
}

/// No table entry is dead: every sealed and every plain path occurs in some op of its kind.
#[test]
fn every_classified_path_can_occur() {
    let mut paths: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (kind, payload) in samples() {
        let classified = classify(kind, &payload).unwrap();
        let at = paths.entry(kind).or_default();
        at.extend(classified.sealed.into_iter().map(|(path, _)| path));
        at.extend(classified.plain);
    }
    for (kind, pattern, _) in SEALED.iter().chain(SEALED_AHEAD) {
        let occurs = paths.get(kind).is_some_and(|p| p.iter().any(|path| matches_entry(kind, pattern, path)));
        assert!(occurs, "SEALED names {kind} {pattern}, which no payload of that kind can carry");
    }
    for (kind, pattern) in PLAIN_PATHS {
        let occurs = paths.get(kind).is_some_and(|p| p.iter().any(|path| matches_entry(kind, pattern, path)));
        assert!(occurs, "PLAIN_PATHS names {kind} {pattern}, which no payload of that kind can carry");
    }
}

/// §2.2's kinds that the catalogue does not have yet stay a separate list, so the day one
/// lands the completeness test says to move it into `SEALED`.
#[test]
fn kinds_ahead_of_the_catalogue_are_not_in_it() {
    for (kind, path, _) in SEALED_AHEAD {
        assert!(op::spec(kind).is_none(), "{kind} is in the catalogue now: move {kind} {path} into SEALED");
    }
    for (kind, _, _) in SEALED.iter().chain(SEALED_AHEAD) {
        assert!(
            op::spec(kind).is_some() || SEALED_AHEAD.iter().any(|(ahead, _, _)| ahead == kind),
            "SEALED names {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
        );
    }
    for (kind, _) in PLAIN_PATHS {
        assert!(
            op::spec(kind).is_some() || SEALED_AHEAD.iter().any(|(ahead, _, _)| ahead == kind),
            "PLAIN_PATHS names {kind}, which is neither in the catalogue nor in SEALED_AHEAD"
        );
    }
}

/// §2.1's dotted-path rule is a rule about the payload's *structure*: a key the classes resolve.
/// A key inside a leaf value is data — a stage's definition, a preference's value, an account's
/// settings are each one opaque value — so a dot there is ordinary content, not an alias.
#[test]
fn a_dotted_key_inside_a_leaf_value_is_data() {
    // (kind, payload, a path that proves the leaf was classified and not looked into)
    let cases = [
        ("stage.save", json!({"name":"s","definition":{"step.1":"breathe","step.2":"hold"}}), true, "definition"),
        ("stage.save", json!({"name":"s","definition":[{"id":"a.b","t":"x"}]}), true, "definition"),
        ("pref.set", json!({"device":"","key":"ui","value":{"editor.fontSize":14}}), true, "value"),
        ("pref.set", json!({"device":"","key":"notify_chat","value":{"v1.enabled":true}}), false, "value"),
        ("account.set", json!({"display_name":"A","handle":"a","settings":{"a.b":1}}), false, "settings"),
        ("member.create", json!({"name":"m","sigils":[{"id":"x.y"}],"pk_id":"p.q"}), true, "sigils"),
    ];
    for (kind, payload, sealed, path) in cases {
        let c = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}\n{payload}"));
        let found = if sealed { c.sealed.iter().any(|(p, _)| p == path) } else { c.plain.iter().any(|p| p == path) };
        assert!(found, "{kind} {path}: sealed {:?} plain {:?}", c.sealed, c.plain);
    }
    // a key that *is* a path segment is still refused, at the top and inside a container
    for payload in [
        json!({"name":"s","definition":{"step.1":"x"},"na.me":"s"}),
        json!({"name":"s","definition":{"step.1":"x"},"definition.inner":"y"}),
        json!({"name":"s","definition.x":"y"}),
    ] {
        assert!(classify("stage.save", &payload).is_err(), "{payload}");
    }
}

/// The nested schemas §2.2 names, field by field (Hb5): a top-level prefix test would pass with
/// a nested field missing. Every path under the containers a message carries is checked by
/// name, sealed and plain, so adding or dropping one moves this test.
#[test]
fn a_container_classifies_every_nested_field() {
    // everything classified under `pre`, as two sets, must be exactly the paths named
    let check = |kind: &str, payload: &Value, pre: &str, sealed: &[&str], plain: &[&str]| {
        let c = classify(kind, payload).unwrap_or_else(|e| panic!("{e}\n{payload}"));
        let under = |p: &str| p.starts_with(pre);
        let got_sealed: BTreeSet<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).filter(|p| under(p)).collect();
        let got_plain: BTreeSet<&str> = c.plain.iter().map(String::as_str).filter(|p| under(p)).collect();
        let want_sealed: BTreeSet<&str> = sealed.iter().copied().collect();
        let want_plain: BTreeSet<&str> = plain.iter().copied().collect();
        assert_eq!(got_sealed, want_sealed, "{kind}: sealed under {pre}");
        assert_eq!(got_plain, want_plain, "{kind}: plain under {pre}");
    };
    // a poll: the question and every option's text are sealed; ids, flags and the close are not
    let poll = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"closes_at":null,
            "options":[{"id":"a","text":"Yes"},{"id":"b","text":"No"}]}});
    check(
        "message.send",
        &poll,
        "poll.",
        &["poll.question", "poll.options.a.text", "poll.options.b.text"],
        &["poll.multiple", "poll.closes_at", "poll.options.a.id", "poll.options.b.id"],
    );
    // a handover's checklist, element by element
    let handover = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "handover":{"deliver":true,"checklist":[{"id":"i1","text":"keys"},{"id":"i2","text":"lamp"}]}});
    check(
        "message.send",
        &handover,
        "handover.",
        &["handover.checklist.i1.text", "handover.checklist.i2.text"],
        &["handover.deliver", "handover.checklist.i1.id", "handover.checklist.i2.id"],
    );
    // a forward snapshot: the words of the source message and of the files it carried
    let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "forward_of_id":"m0",
        "forward_snapshot":[{"message_id":"m0","authors":["m1"],"occurred_at":1,"channel_name":"art",
            "text":"old","entities":[],
            "attachments":[{"id":"a1","blob_hash":"h","filename":"p.png","mime":"image/png","size":1,
                "alt_text":"","is_spoiler":false}]}]});
    check(
        "message.forward",
        &snapshot,
        "forward_snapshot.",
        &[
            "forward_snapshot.0.channel_name",
            "forward_snapshot.0.text",
            "forward_snapshot.0.entities",
            "forward_snapshot.0.attachments.0.filename",
            "forward_snapshot.0.attachments.0.mime",
            "forward_snapshot.0.attachments.0.alt_text",
        ],
        &[
            "forward_snapshot.0.message_id",
            "forward_snapshot.0.authors",
            "forward_snapshot.0.occurred_at",
            "forward_snapshot.0.attachments.0.id",
            "forward_snapshot.0.attachments.0.blob_hash",
            "forward_snapshot.0.attachments.0.size",
            "forward_snapshot.0.attachments.0.is_spoiler",
        ],
    );
    // a quote: its words, and the element index that names them (§3.3)
    let quote = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote":{"message_id":"m0","offset":0,"length":1,"text":"old","entities":[],
            "items":[{"message_id":"m1","authors":["m1"],"occurred_at":1,"text":"a","entities":[]},
                     {"message_id":"m2","authors":["m1"],"occurred_at":2,"text":"b","entities":[]}]}});
    check(
        "message.send",
        &quote,
        "quote.",
        &[
            "quote.text",
            "quote.entities",
            "quote.items.0.text",
            "quote.items.0.entities",
            "quote.items.1.text",
            "quote.items.1.entities",
        ],
        &[
            "quote.message_id",
            "quote.offset",
            "quote.length",
            "quote.items.0.message_id",
            "quote.items.0.authors",
            "quote.items.0.occurred_at",
            "quote.items.1.message_id",
            "quote.items.1.authors",
            "quote.items.1.occurred_at",
        ],
    );
}

/// Which arrays §2.1 names by index and which by id is derived from the tables (`id_addressed`:
/// ordinary arrays use a `…*.id` entry), so a table edit could
/// silently switch one and change the AD paths. This pins the set the code relies on.
#[test]
fn the_array_addressing_set_is_pinned() {
    // Ordinary arrays with a row id use that id.
    for (kind, array) in [
        ("message.send", "poll.options"),
        ("message.send", "handover.checklist"),
        ("message.forward", "poll.options"),
        ("post.create", "poll.options"),
        ("space.set_roles", "roles"),
        ("space.create", "roles"),
        ("space.set", "roles"),
    ] {
        assert!(id_addressed(kind, array), "{kind} {array} must be named by id");
    }
    // elements named by their position (3.3's `.<i>.`)
    for (kind, array) in
        [("message.send", "quote.items"), ("message.forward", "quote.items"), ("message.forward", "forward_snapshot")]
    {
        assert!(!id_addressed(kind, array), "{kind} {array} must be named by index");
    }
    // a feed's `args` is walked by `walk_query_node`, which names its elements by position and
    // never consults this; an array the tables do not know has no id entry either
    assert!(!id_addressed("feed.set", "query_ast.args"));
    assert!(!id_addressed("message.send", "bogus"));
    // and the classification agrees, down to the kind of segment: a quote item is named by its
    // position (its element carries no id at all), while an option whose id is the string "0"
    // is named by that id — the text path looks numeric in both cases, the segments do not
    let quoted = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote":{"items":[{"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"a","entities":[]}]}});
    let c = classify("message.send", &quoted).unwrap();
    assert!(matches!(
        c.segments("quote.items.0.text"),
        Some([Segment::Key(_), Segment::Key(_), Segment::Index(0), Segment::Key(_)])
    ));
    let polled = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[{"id":"0","text":"a"}]}});
    let c = classify("message.send", &polled).unwrap();
    assert!(matches!(
        c.segments("poll.options.0.text"),
        Some([Segment::Key(_), Segment::Key(_), Segment::Id(id), Segment::Key(_)]) if id == "0"
    ));
}

/// Astra b3-3: a path has one wire shape. An empty root key used to vanish into the next join,
/// and an object in an array's position classified to the same dotted text as the real array
/// (a map keyed by an option id), so two different payloads authenticated as one field.
#[test]
fn structural_paths_have_one_wire_shape() {
    // the sibling references: a normal text field and a normal poll classify as before
    let normal = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[{"id":"a","text":"Yes"}]}});
    let c = classify("message.send", &normal).unwrap();
    assert!(c.sealed.iter().any(|(p, _)| p == "text"));
    assert!(c.sealed.iter().any(|(p, _)| p == "poll.options.a.text"));
    // an empty structural key no longer disappears into the root
    assert!(classify("message.send", &json!({"": "x", "text":"hi"})).is_err());
    assert!(classify("message.send", &json!({"poll": {"": {"text":"x"}}})).is_err());
    // a map where the tables name array elements, and an array where they name keys
    let malformed = [
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":{"a":{"text":"Yes"}}}}),
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote":{"items":{"0":{"text":"x"}}}}),
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "handover":[{"deliver":true}]}),
    ];
    for payload in malformed {
        let err = classify("message.send", &payload).unwrap_err();
        assert!(err.contains("in the tables"), "{err}");
        assert!(crate::seal::op::plan(parts("message.send", "space:s1", Some("m1"), "acc", &payload), None).is_err());
        assert_eq!(crate::seal::op::check("message.send", &payload), vec![(String::new(), "bad_input")]);
        // `op::open` needs the cipher; the default build (`cargo test -p chorus-core --lib`) has none
        #[cfg(feature = "seal")]
        assert_eq!(
            crate::seal::op::open(
                parts("message.send", "space:s1", Some("m1"), "acc", &payload),
                None,
                |_r, _, _| vec![[1; 32]],
            )
            .unwrap_err(),
            vec![(String::new(), "bad_input")]
        );
    }
    // the object form cannot borrow the array form's path: it is refused, not sealed as
    // `poll.options.a.text`
    let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":{"a":{"text":"Yes"}}}});
    assert!(classify("message.send", &aliased).is_err());
    // every container the tables walk has one shape (no path mixes keys and elements); a feed's
    // query_ast is a tree walked by walk_query_node, which checks its own shape
    for (kind, pattern, _) in SEALED.iter().chain(SEALED_AHEAD).filter(|(kind, _, _)| *kind != "feed.set") {
        let mut segments = pattern.split('.');
        let mut path = String::new();
        for segment in segments.by_ref() {
            if segment == "*" {
                break;
            }
            path = if path.is_empty() { segment.to_string() } else { format!("{path}.{segment}") };
            if container(kind, &path) {
                assert!(child_shape(kind, &path).is_some(), "{kind} {path} has no single shape");
            }
        }
    }
}

/// Astra b3-5: §3.3 binds a blob only for the key field that came with it. A name set in an op
/// that omitted the avatar used to bind `avatar_blob: null`, while the projected row supplies
/// the unchanged hash, so opening the name failed after any avatar change. A name must bind no
/// blob, and the key field still binds the one it came with.
#[test]
fn projected_name_survives_avatar_change() {
    let profile =
        json!({"name":"Kai","display_name":"Kai","description":"bio","pronouns":"they/them","birthday":"2000-01-01"});
    for (kind, path) in [
        ("member.create", "name"),
        ("member.set", "name"),
        ("member.set", "display_name"),
        ("member.create", "pronouns"),
        ("member.set", "description"),
    ] {
        let bound = bound_values(kind, Some("acc"), &profile, path).unwrap();
        assert!(bound.is_empty(), "{kind} {path} binds {bound:?}");
    }
    // the key fields still bind the blob they came with
    let avatar = json!({"avatar_key":"k","avatar_blob":"h","name":"Kai"});
    assert_eq!(
        bound_values("member.set", Some("acc"), &avatar, "avatar_key").unwrap(),
        vec![("avatar_blob".to_string(), "\"h\"".to_string())]
    );
    let banner = json!({"banner_key":"k","banner_blob":"h"});
    assert_eq!(
        bound_values("member.set", Some("acc"), &banner, "banner_key").unwrap(),
        vec![("banner_blob".to_string(), "\"h\"".to_string())]
    );
    // a group and a channel: only the avatar key binds the blob
    for kind in ["group.set", "channel.set"] {
        assert_eq!(
            bound_values(kind, Some("acc"), &avatar, "avatar_key").unwrap(),
            vec![("avatar_blob".to_string(), "\"h\"".to_string())],
            "{kind}"
        );
        assert!(bound_values(kind, Some("acc"), &avatar, "name").unwrap().is_empty(), "{kind} name");
    }
    // the projected-row shape: the name's AD is the same whether the op carried the avatar or not
    let without = bound_values("member.set", Some("acc"), &json!({"name":"Kai"}), "name").unwrap();
    let with = bound_values("member.set", Some("acc"), &json!({"name":"Kai","avatar_blob":"h"}), "name").unwrap();
    assert_eq!(without, with);
}

/// Astra b3-6: a front's note lives in the folded history entry, which is keyed by the op that
/// wrote it (`front_history.rs`: `HistoryRow.id = e.id`). Two switches on one named front share
/// the front id, so binding the entity made their notes authenticate each other; an amendment
/// belongs to the entry it amends.
#[test]
fn front_notes_bind_the_history_entry() {
    let change = |id: &'static str, note: &str| {
        let payload = json!({"action":"switch","entries":[{"subject_type":"member","subject_id":"m1","level":1,"is_primary":true,"position":0}],"note":note});
        (id, payload)
    };
    let (id1, payload1) = change("chg_1", "first");
    let (id2, payload2) = change("chg_2", "second");
    let coords = |id: &str, payload: &Value| {
        coordinates(
            OpParts {
                kind: "front.change",
                scope: Some("account:acc"),
                entity_id: Some("frt_named"),
                account_id: Some("acc"),
                event_id: Some(id),
                payload,
            },
            "note",
        )
        .unwrap()
    };
    let one = coords(id1, &payload1);
    let two = coords(id2, &payload2);
    assert_eq!(one.table, "front_history");
    assert_eq!(one.row, "chg_1");
    assert_eq!(two.row, "chg_2");
    let ad = |c: &OwnedCoordinates| ad::ad::<&str, &str>(&c.borrow(), &[]).unwrap();
    assert_ne!(ad(&one), ad(&two), "two entries on one front must not share associated data");
    // an amendment binds the entry it amends, so its AD is the amended entry's
    let amend = json!({"action":"amend","target_op_id":"chg_1","note":"fixed"});
    let amended = coords("chg_3", &amend);
    assert_eq!(amended.row, "chg_1");
    assert_eq!(ad(&amended), ad(&one));
    // the legacy switch/amend pair: the writer's entity id is not the op id
    let switch_payload = json!({"entries":[{"subject_type":"member","subject_id":"m1","level":1,"is_primary":true,"position":0}],"note":"first"});
    let legacy = coordinates(
        OpParts {
            kind: "front.switch",
            scope: Some("account:acc"),
            entity_id: Some("sw_entity"),
            account_id: Some("acc"),
            event_id: Some("sw_op"),
            payload: &switch_payload,
        },
        "note",
    )
    .unwrap();
    assert_eq!(legacy.row, "sw_op");
    let legacy_amend = coordinates(
        OpParts {
            kind: "front.amend",
            scope: Some("account:acc"),
            entity_id: Some("sw_entity"),
            account_id: Some("acc"),
            event_id: Some("am_op"),
            payload: &json!({"target_op_id":"sw_op","note":"fixed"}),
        },
        "note",
    )
    .unwrap();
    assert_eq!(legacy_amend.row, "sw_op");
    assert_eq!(ad(&legacy_amend), ad(&legacy));
    // an op that does not know its own id cannot plan a note
    let no_id = coordinates(
        OpParts {
            kind: "front.change",
            scope: Some("account:acc"),
            entity_id: Some("frt_named"),
            account_id: Some("acc"),
            event_id: None,
            payload: &payload1,
        },
        "note",
    );
    assert!(no_id.is_err());
}

/// Astra b3-10: each plain operator's operand has the domain `feed::Expr` gives it. A `reply`
/// flag was accepted as any string, and `kind`/`has` accepted text outside the parser's sets, so
/// malformed operands passed plan and check in the clear.
#[test]
fn malformed_plain_feed_operands_are_refused() {
    let feed = |node: Value| {
        json!({"name":"n","description":null,"query":"q","visibility":{"mode":"private"},
            "query_ast":node})
    };
    let nested_flag = feed(json!({"op":"and","args":[
        {"op":"text","value":"coping"},
        {"op":"not","arg":{"op":"reply","value":"yes"}}]}));
    let bad_kind = feed(json!({"op":"kind","value":"entryy"}));
    let bad_has = feed(json!({"op":"has","value":"images"}));
    let bad_age = feed(json!({"op":"since","at":{"type":"ago","ms":"30d"}}));
    let bad_date = feed(json!({"op":"until","at":{"type":"date","date":5}}));
    for payload in [nested_flag, bad_kind, bad_has, bad_age, bad_date] {
        let err = classify("feed.set", &payload).unwrap_err();
        assert!(!err.is_empty());
        assert!(crate::seal::op::plan(parts("feed.set", "account:acc", None, "acc", &payload), None).is_err());
        assert_eq!(crate::seal::op::check("feed.set", &payload), vec![(String::new(), "bad_input")]);
    }
    // the domains' own values still plan and classify
    let good = feed(json!({"op":"and","args":[
        {"op":"text","value":"coping"},
        {"op":"kind","value":"entry"},
        {"op":"has","value":"image"},
        {"op":"reply","value":true},
        {"op":"since","at":{"type":"ago","ms":86400000}},
        {"op":"until","at":{"type":"date","date":"2026-11-01"}}]}));
    assert!(classify("feed.set", &good).is_ok());
    assert!(crate::seal::op::plan(parts("feed.set", "account:acc", Some("feed_1"), "acc", &good), None).is_ok());
}

#[test]
fn a_message_quote_classifies_its_parts_apart() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"look","entities":[],
        "quote":{"items":[{"message_id":"m0","channel_name":"art","authors":["m2"],"text":"old",
        "entities":[],"occurred_at":1,"offset":0,"length":3,
        "attachments":[{"id":"a1","blob_hash":"h","filename":"page.png","mime":"image/png",
        "size":1,"alt_text":"","is_spoiler":false}]}]}});
    let c = classify("message.send", &payload).unwrap();
    for path in [
        "text",
        "quote.items.0.text",
        "quote.items.0.entities",
        "quote.items.0.channel_name",
        "quote.items.0.attachments.0.filename",
        "quote.items.0.attachments.0.mime",
    ] {
        assert!(c.sealed.iter().any(|(p, _)| p == path), "{path} is sealed");
    }
    for path in [
        "authors",
        "quote.items.0.message_id",
        "quote.items.0.authors",
        "quote.items.0.attachments.0.blob_hash",
        "quote.items.0.attachments.0.size",
    ] {
        assert!(c.plain.iter().any(|p| p == path), "{path} is plain");
    }
}

#[test]
fn a_member_state_seals_only_its_words() {
    let state = json!({"device":"","key":"member_status:m1","value":{"at":1,"clear_on_leave":true,
        "audience":{"mode":"friends"},"sealed":"env"}});
    let c = classify("pref.set", &state).unwrap();
    assert_eq!(c.sealed, vec![("value.sealed".to_string(), KeyRule::Audience("audience"))]);
    assert_eq!(
        c.plain,
        vec!["device", "key", "value.at", "value.audience", "value.clear_on_leave"]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    );
    let pref = json!({"device":"","key":"bookmark:p1","value":true});
    let c = classify("pref.set", &pref).unwrap();
    assert_eq!(c.sealed, vec![("value".to_string(), KeyRule::Private)]);
    // today's shape: the words still sit at the top of `value` (E3 moves them into `sealed`)
    let legacy = json!({"device":"","key":"member_status:m1","value":{"at":1,
        "audience":{"mode":"private"},"tags":["tired"],"note":"Low spoons.","text":"Tired"}});
    let c = classify("pref.set", &legacy).unwrap();
    let sealed: Vec<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(sealed, vec!["value.note", "value.tags", "value.text"]);
}

#[test]
fn a_member_part_is_sealed_for_the_narrower_of_its_two_gates() {
    let audience = |visibility: Value, parts: Value, part: &str| {
        member_part_audience(&json!({"visibility": visibility, "field_visibility": parts}), part)
    };
    let m = |mode: &str| json!({"mode": mode});
    // missing, null and absent maps follow the profile; the complete name is private (D-126)
    assert_eq!(audience(m("followers"), json!({}), "pronouns"), m("followers"));
    assert_eq!(audience(m("followers"), json!({"pronouns": null}), "pronouns"), m("followers"));
    assert_eq!(audience(m("followers"), Value::Null, "pronouns"), m("followers"));
    assert_eq!(audience(m("server"), json!({}), "name"), m("private"));
    assert_eq!(audience(m("friends"), json!({"name": m("server")}), "name"), m("friends"));
    // an override inside the profile wins; a wider one is held to the profile
    assert_eq!(audience(m("followers"), json!({"pronouns": m("friends")}), "pronouns"), m("friends"));
    assert_eq!(audience(m("friends"), json!({"pronouns": m("server")}), "pronouns"), m("friends"));
    assert_eq!(audience(m("private"), json!({"pronouns": m("server")}), "pronouns"), m("private"));
    let buckets = |ids: &[&str]| json!({"mode": "buckets", "bucket_ids": ids});
    assert_eq!(audience(m("followers"), json!({"birthday": buckets(&["b1"])}), "birthday"), buckets(&["b1"]));
    assert_eq!(audience(buckets(&["b1", "b2"]), json!({"birthday": buckets(&["b1"])}), "birthday"), buckets(&["b1"]));
    // followers and following meet in friends; anything else unordered is private
    assert_eq!(audience(m("following"), json!({"pronouns": m("followers")}), "pronouns"), m("friends"));
    assert_eq!(audience(m("following"), json!({"pronouns": buckets(&["b1"])}), "pronouns"), m("private"));
    assert_eq!(audience(buckets(&["b1"]), json!({"pronouns": buckets(&["b2"])}), "pronouns"), m("private"));
    // malformed state fails closed
    assert_eq!(audience(m("everyone"), json!({}), "pronouns"), m("private"));
    assert_eq!(audience(m("server"), json!([1]), "pronouns"), m("private"));
    assert_eq!(audience(m("server"), json!({"pronouns": {"mode": 3}}), "pronouns"), m("private"));
    assert_eq!(audience(m("server"), json!({"pronouns": {"mode": "buckets"}}), "pronouns"), m("private"));
}

#[test]
fn a_feed_seals_word_operands_at_any_depth() {
    let payload = json!({"name":"x","description":null,"query":"tag:vent","visibility":{"mode":"private"},
        "query_ast":{"op":"and","args":[{"op":"tag","value":"vent"},
            {"op":"kind","value":"entry"},{"op":"from","from":{"type":"name","name":"kai"}},
            {"op":"in","value":"therapy notes"}]}});
    let c = classify("feed.set", &payload).unwrap();
    let sealed: Vec<&str> = c.sealed.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        sealed,
        vec![
            "description",
            "name",
            "query",
            "query_ast.args.0.value",
            "query_ast.args.2.from.name",
            "query_ast.args.3.value"
        ]
    );
    let plain: Vec<&str> = c.plain.iter().map(String::as_str).collect();
    assert!(plain.contains(&"query_ast.args.1.value"), "a kind node's value is plain: {plain:?}");
    assert!(plain.contains(&"query_ast.args.2.from.type"));
    // the node is `feed::Expr`, not any object that names an op
    for bad in [
        json!({"query_ast":{"op":"where","value":"x"}}),
        json!({"query_ast":{"op":"kind","value":{"op":"text","value":"secret"}}}),
        json!({"query_ast":{"op":"and","value":"x"}}),
        json!({"query_ast":{"op":"text"}}),
        json!({"query_ast":[]}),
        json!({"query_ast":{"op":"from","from":{"type":"name","name":{}}}}),
        json!({"query_ast":{"op":"from","from":{"type":"elsewhere","name":"kai"}}}),
        json!({"query_ast":{"op":"since","at":{"type":"ago"}}}),
    ] {
        assert!(classify("feed.set", &bad).is_err(), "{bad}");
    }
}

#[test]
fn an_unclassified_path_is_an_error() {
    let err = classify("member.set", &json!({"nickname":"Kai"})).unwrap_err();
    assert!(err.contains("nickname"), "{err}");
    assert!(classify("not.a.kind", &json!({})).is_err());
}

/// §2.2's nullable containers and a cleared member state are valid payloads: an explicit null
/// is absence, while an unknown null scalar stays an error.
#[test]
fn a_null_container_is_absence() {
    let send = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":null,"handover":null,"quote":null});
    let c = classify("message.send", &send).unwrap();
    assert_eq!(c.sealed, vec![("entities".to_string(), KeyRule::Space), ("text".to_string(), KeyRule::Space)]);
    assert!(c.plain.contains(&"poll".to_string()), "{:?}", c.plain);
    assert!(c.plain.contains(&"handover".to_string()));
    assert!(c.plain.contains(&"quote".to_string()));
    // a null `checklist` inside a handover
    let empty = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "handover":{"deliver":"now","checklist":null}});
    let c = classify("message.send", &empty).unwrap();
    assert!(c.plain.contains(&"handover.checklist".to_string()), "{:?}", c.plain);
    // clearing a member's state
    let clear = json!({"device":"","key":"member_status:m1","value":null});
    let c = classify("pref.set", &clear).unwrap();
    assert!(c.sealed.is_empty(), "{:?}", c.sealed);
    assert_eq!(c.plain, vec!["device", "key", "value"]);
    // an unknown null scalar is still an unclassified path
    let unknown = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":null});
    assert!(classify("message.send", &unknown).is_err());
}

/// §2.1: a path is dot-separated, so an object *key* that holds a dot (or the `*` wildcard) would
/// alias another path; such a key is refused before anything is classified. An element *id* is
/// data and may hold either (poll.rs, handover.rs accept them): it is escaped in the wire path
/// and sealed in place (`seal_legacy_option_ids_without_renaming`), and an empty id is refused
/// because the element then has no name at all.
#[test]
fn a_dotted_or_wildcard_key_or_id_is_refused() {
    for payload in [
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"secret"}),
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote":{"text.ok":"secret"}}),
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"poll":{"options":[{"id":"","text":"x"}]}}),
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw*":"x"}),
        // a nested alias inside a forward snapshot
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "forward_snapshot":[{"message_id":"m0","channel_name":"art","text.x":"secret"}]}),
    ] {
        assert!(
            classify("message.send", &payload).is_err() || classify("message.forward", &payload).is_err(),
            "{payload}"
        );
    }
    // a dotted id is legal and gets an escaped path rather than a refusal
    let dotted = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[{"id":"a.b","text":"x"}]}});
    let c = classify("message.send", &dotted).unwrap();
    assert!(c.sealed.iter().any(|(p, _)| p == "poll.options.a%2Eb.text"), "{c:?}");
    // a dot in a *value* is fine: text, a url, a display name
    let ok = json!({"channel_id":"ch1","authors":["m1"],"text":"a.b","entities":[],
        "quote":{"message_id":"m0","offset":0,"length":3,"text":"a.b","entities":[]}});
    assert!(classify("message.send", &ok).is_ok());
}

/// §2.2: a preference the server reads keeps its value plain, so the server can enforce the
/// rule it sets; every other preference is content.
#[test]
fn server_read_pref_keys_stay_plain() {
    for key in [
        "notify_chat",
        "notify_channel:chg_general",
        "notify_member:mem_kai",
        "share_typing",
        "share_reads",
        "follow_ceiling",
        "member_subsystem:mem_kai",
        "authorship_front:frt_body",
        "members.view",
        "identity.holds_on",
    ] {
        let pref = json!({"device": "", "key": key, "value": {"a": 1}});
        let c = classify("pref.set", &pref).unwrap();
        assert!(c.sealed.is_empty(), "{key} is server-read: {:?}", c.sealed);
        assert_eq!(c.plain, vec!["device", "key", "value"], "{key}");
    }
    for key in ["theme", "bookmark:pst_1", "notify_chat_extra", "notify_channels:x", "share_typing2"] {
        let pref = json!({"device": "", "key": key, "value": {"a": 1}});
        let c = classify("pref.set", &pref).unwrap();
        assert_eq!(c.sealed, vec![("value".to_string(), KeyRule::Private)], "{key}");
        assert_eq!(c.plain, vec!["device", "key"], "{key}");
    }
}

/// §2.1: a post's files are sealed under the post's item key; a chat's under the chat's key.
#[test]
fn post_files_seal_under_the_posts_item_key() {
    let file = json!({"blob_hash": "h", "size": 1, "is_spoiler": false, "filename": "a.png",
        "mime": "image/png", "alt_text": "", "file_key": "env"});
    let post = classify("post.attachment", &file).unwrap();
    assert_eq!(post.sealed.len(), 4, "{:?}", post.sealed);
    assert!(post.sealed.iter().all(|(_, rule)| *rule == KeyRule::Item), "{:?}", post.sealed);
    let chat = classify("attachment.create", &file).unwrap();
    assert!(chat.sealed.iter().all(|(_, rule)| *rule == KeyRule::Attached), "{:?}", chat.sealed);
    assert!(
        classify("attachment.set", &json!({"alt_text": "A page"}))
            .unwrap()
            .sealed
            .iter()
            .all(|(_, r)| *r == KeyRule::Attached)
    );
}

/// Fields a kind accepts that `KindSpec.fields` and `FIELD_RULES` do not expose: transcribed
/// from `op::payload_shape`'s match arms, the front parsers and DATA_MODEL §3, because `op.rs`
/// has no data form for them. Every one must appear in that kind's samples. This list is the
/// limit of the derivation: a shape `payload_shape` accepts and this list misses is not
/// caught, so a change to `op.rs`'s kind-specific arms must update it in the same commit.
const SHAPE_FIELDS: &[(&str, &[&str])] = &[
    ("remap.reverse", &["reversed"]),
    // D-548 (`identity::plan`)
    ("remap.create", &["plan"]),
    ("remap.unpacked", &["remap_op_id", "part", "outcomes"]),
    (
        "attachment.create",
        &[
            "blob_hash",
            "thumb_blob_hash",
            "filename",
            "mime",
            "size",
            "width",
            "height",
            "duration_ms",
            "alt_text",
            "waveform",
            "file_key",
        ],
    ),
    (
        "post.attachment",
        &[
            "blob_hash",
            "thumb_blob_hash",
            "filename",
            "mime",
            "size",
            "width",
            "height",
            "duration_ms",
            "alt_text",
            "waveform",
            "file_key",
        ],
    ),
    ("attachment.set", &["alt_text"]),
    ("bucket.assign", &["follower_account_id"]),
    ("bucket.unassign", &["follower_account_id"]),
    ("channel.create", &["avatar_blob"]),
    ("channel.set_permission", &["target_type", "target_id", "allow", "deny"]),
    ("checklist.set", &["message_id", "item_id", "done", "member_id"]),
    ("field.set_value", &["member_id", "field_id", "value"]),
    ("follow.end", &["by_account_id"]),
    ("follow.request", &["follower_account_id", "target_account_id"]),
    ("follow.set_ceiling", &["ceiling"]),
    ("follow.set_prefs", &["prefs"]),
    ("front.add", &["entry", "position", "based_on", "notify", "note"]),
    ("front.amend", &["target_op_id", "occurred_at", "entries", "note"]),
    (
        "front.change",
        &[
            "action",
            "entries",
            "entry",
            "subject_type",
            "subject_id",
            "layer_id",
            "is_primary",
            "position",
            "based_on",
            "notify",
            "target_op_id",
            "occurred_at",
            "effective_at",
            "history_only",
            "note",
            "replaces",
        ],
    ),
    (
        "front.define",
        &["name", "follow_source", "authorship_layers", "notification_layers", "purpose_layers", "deleted"],
    ),
    ("front.layer", &["layer_id", "name", "level", "deleted"]),
    ("front.remove", &["subject_type", "subject_id", "based_on", "notify", "note"]),
    ("front.retract", &["target_op_id"]),
    ("front.review_resolve", &["review_id", "resolution", "by", "companion_action"]),
    ("front.switch", &["entries", "based_on", "notify", "note"]),
    ("front.unretract", &["target_op_id"]),
    ("front.update", &["subject_type", "subject_id", "level", "is_primary", "position", "based_on", "note"]),
    ("group.add_member", &["member_id"]),
    ("group.remove_member", &["member_id"]),
    ("handover.ack", &["message_id", "member_id"]),
    ("highlight.add", &["profile_member_id", "post_id"]),
    ("highlight.remove", &["profile_member_id", "post_id"]),
    ("highlight.reorder", &["profile_member_id", "post_id", "sort_key"]),
    ("list.add", &["member_id"]),
    ("list.remove", &["member_id"]),
    ("message.delete", &["message_id"]),
    ("message.edit", &["message_id", "mentions"]),
    ("message.forward", &["forward_of_id", "forward_snapshot", "mentions", "quote"]),
    ("message.pin", &["message_id"]),
    ("message.poll_close", &["channel_id"]),
    ("message.poll_tally", &["channel_id", "counts", "voters"]),
    ("message.restore", &["message_id"]),
    (
        "message.send",
        &["channel_id", "authors", "reply_to", "quote", "visibility", "attachments", "mentions", "poll", "handover"],
    ),
    ("message.unpin", &["message_id"]),
    ("poll.nudge", &["member_ids", "by_member_id"]),
    ("poll.vote", &["member_id", "choices"]),
    (
        "post.create",
        &[
            "kind",
            "authors",
            "reply_to",
            "quote",
            "repost_of",
            "attachments",
            "visibility",
            "alerts",
            "mentions",
            "keys",
            "author_cards",
        ],
    ),
    ("post.edit", &["post_id", "mentions", "keys"]),
    ("post.poll_tally", &["counts", "voters"]),
    ("post.react", &["target_type", "target_id", "emoji", "member_id"]),
    ("post.set_visibility", &["visibility", "keys"]),
    ("post.unreact", &["target_type", "target_id", "emoji", "member_id"]),
    ("pref.set", &["device", "key", "value"]),
    ("reaction.add", &["target_type", "target_id", "emoji", "member_id"]),
    ("reaction.remove", &["target_type", "target_id", "emoji", "member_id"]),
    ("read.mark", &["channel_id", "message_id", "message_at", "reader_member_id"]),
    ("read.set", &["channel_id", "message_id", "message_at", "reader_member_id"]),
    ("space.join", &["account_id"]),
    ("space.leave", &["account_id"]),
    ("space.set_permission", &["target_type", "target_id", "allow", "deny"]),
    ("space.set_role", &["account_id", "role"]),
    ("space.set_roles", &["roles"]),
    ("space.set_sharing", &["member_names", "fronts", "fronts_delay_min"]),
];

/// §2.2/`payload_shape`: fields `FIELD_RULES` names for a table but a kind refuses.
const REFUSED: &[(&str, &str)] = &[
    ("message.edit", "poll"),
    ("message.edit", "handover"),
    ("message.forward", "handover"),
    ("post.edit", "poll"),
    ("channel.set", "kind"),
    ("channel.set", "special"),
    ("member.set", "is_self"),
    ("field.set_def", "type"),
    ("space.set", "kind"),
];

/// Every concrete path the kind's samples classify, sealed and plain.
fn emitted(kind: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for (sample_kind, payload) in samples() {
        if sample_kind != kind {
            continue;
        }
        let classified = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}\npayload {payload}"));
        paths.extend(classified.sealed.into_iter().map(|(path, _)| path));
        paths.extend(classified.plain);
    }
    paths
}

/// Every field a kind accepts (its `*_FIELDS` list, `FIELD_RULES`, and the shapes
/// `payload_shape` checks) — per kind, because Append and Special kinds have no field list.
fn accepted_fields(spec: &op::KindSpec) -> BTreeSet<&str> {
    let mut fields: BTreeSet<&str> = BTreeSet::new();
    for field in (1..=spec.v).flat_map(|v| spec.fields_at(v)) {
        if spec.action == op::Action::Set && spec.create_only.contains(field) {
            continue;
        }
        fields.insert(field);
    }
    // `validate` restricts a Create/Set payload to this list already; `payload_shape`'s
    // FIELD_RULES add fields only where there is no allowlist (Append and Revise).
    if matches!(spec.action, op::Action::Append | op::Action::Revise) {
        for (table, field, _) in op::FIELD_RULES {
            if *table == spec.table && !REFUSED.contains(&(spec.kind, field)) {
                fields.insert(field);
            }
        }
    }
    for (kind, names) in SHAPE_FIELDS {
        if *kind == spec.kind {
            fields.extend(names.iter().copied());
        }
    }
    fields
}

/// A field a kind may carry has a class for that kind (not one borrowed from a kind with the
/// same field list).
#[test]
fn every_accepted_field_is_classified() {
    for spec in CATALOGUE {
        for field in accepted_fields(spec) {
            let covered = SEALED
                .iter()
                .filter(|(kind, _, _)| *kind == spec.kind)
                .map(|(_, path, _)| *path)
                .chain(PLAIN_PATHS.iter().filter(|(kind, _)| *kind == spec.kind).map(|(_, path)| *path))
                .any(|path| path == field || path.starts_with(&format!("{field}.")));
            assert!(covered, "{} field {field} has no class", spec.kind);
        }
    }
}

/// Every field a kind's schema accepts is in that kind's samples, so the completeness walk
/// above really visits it.
#[test]
fn every_field_a_kind_accepts_is_in_its_samples() {
    for spec in CATALOGUE {
        let paths = emitted(spec.kind);
        for field in accepted_fields(spec) {
            let carried = paths.iter().any(|path| path == field || path.starts_with(&format!("{field}.")));
            assert!(carried, "{}: the samples never carry the field {field}", spec.kind);
        }
    }
}

/// The value at a dotted path, as `seal::op` resolves one (an array element by id or index).
fn at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for segment in path.split('.') {
        cur = match cur {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items
                .iter()
                .find(|v| v.get("id").and_then(Value::as_str) == Some(segment))
                .or_else(|| segment.parse::<usize>().ok().and_then(|i| items.get(i)))?,
            _ => return None,
        };
    }
    Some(cur)
}

/// The class a path should have, from the tables alone, with §2.2's conditional cases spelled
/// out here (so a rule that disagrees with its table entry, like `post.attachment`, fails).
fn expected(kind: &str, payload: &Value, path: &str) -> Option<KeyRule> {
    if kind == "pref.set" && path == "value" {
        let key = payload.get("key").and_then(Value::as_str).unwrap_or_default();
        if key.starts_with(crate::member_state::KEY_PREFIX) || server_reads_pref(key) {
            return None;
        }
        return Some(KeyRule::Private);
    }
    let mut found: Option<KeyRule> = None;
    for (entry_kind, pattern, rule) in SEALED.iter().chain(SEALED_AHEAD.iter()) {
        if *entry_kind != kind || !matches_entry(kind, pattern, path) {
            continue;
        }
        if kind == "feed.set" && *pattern == "query_ast.value" {
            let parent = path.rsplit_once('.').map(|(parent, _)| parent).unwrap_or_default();
            let op = at(payload, parent).and_then(|node| node.get("op")).and_then(Value::as_str);
            if !matches!(op, Some("text" | "tag" | "mood" | "in")) {
                continue;
            }
        }
        found = Some(*rule);
    }
    found
}

/// Every sampled path's class is the one the tables give it — pinned independently of
/// `classify`, so a rules mismatch or a sealed path reported plain fails here.
#[test]
fn every_sampled_path_has_the_rule_the_tables_say() {
    for (kind, payload) in samples() {
        let classified = classify(kind, &payload).unwrap_or_else(|e| panic!("{kind}: {e}"));
        for (path, rule) in &classified.sealed {
            assert_eq!(expected(kind, &payload, path), Some(*rule), "{kind}: {path} ({payload})");
        }
        for path in &classified.plain {
            assert_eq!(expected(kind, &payload, path), None, "{kind}: {path} is plain but sealed by a table");
        }
    }
}

/// Every `feed::Expr` operator is classified by the node's own `op` (§6.7): the words are
/// sealed, the rest plain, and every variant is exercised.
#[test]
fn every_feed_operator_kind_is_classified() {
    let cases: &[(&str, Value, Option<&str>)] = &[
        ("and", json!({"op":"and","args":[]}), None),
        ("or", json!({"op":"or","args":[{"op":"tag","value":"x"}]}), Some("query_ast.args.0.value")),
        ("not", json!({"op":"not","arg":{"op":"mood","value":"t"}}), Some("query_ast.arg.value")),
        ("from-name", json!({"op":"from","from":{"type":"name","name":"kai"}}), Some("query_ast.from.name")),
        ("from-list", json!({"op":"from","from":{"type":"list","name":"close friends"}}), Some("query_ast.from.name")),
        ("kind", json!({"op":"kind","value":"entry"}), None),
        ("tag", json!({"op":"tag","value":"vent"}), Some("query_ast.value")),
        ("mood", json!({"op":"mood","value":"tired"}), Some("query_ast.value")),
        ("has", json!({"op":"has","value":"image"}), None),
        ("reply", json!({"op":"reply","value":true}), None),
        ("in", json!({"op":"in","value":"therapy notes"}), Some("query_ast.value")),
        ("since", json!({"op":"since","at":{"type":"ago","ms":1}}), None),
        ("until", json!({"op":"until","at":{"type":"date","date":"2026-11-01"}}), None),
        ("fronting", json!({"op":"fronting","value":true}), None),
        ("text", json!({"op":"text","value":"free words"}), Some("query_ast.value")),
    ];
    for (name, node, wanted) in cases {
        let payload = json!({"name":"x","query":"q","query_ast":node,"visibility":{"mode":"private"}});
        let c = classify("feed.set", &payload).unwrap_or_else(|e| panic!("{name}: {e}"));
        match wanted {
            Some(path) => assert!(
                c.sealed.iter().any(|(p, r)| p == path && *r == KeyRule::Audience("visibility")),
                "{name}: {path} is sealed: {:?}",
                c.sealed
            ),
            None => assert!(
                c.sealed.iter().all(|(p, _)| *p == "name" || *p == "query"),
                "{name}: only the feed's own words are sealed: {:?}",
                c.sealed
            ),
        }
    }
}

/// An empty object or array with no class is an unknown field (every check would pass it
/// silently); only a listed container may be empty.
#[test]
fn an_unknown_empty_object_or_array_is_refused() {
    for bogus in [json!({}), json!([]), json!([[], {}]), json!({"a": []}), json!([{}])] {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":bogus});
        assert!(classify("message.send", &payload).is_err(), "{payload}");
        let nested = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":[],"bogus":bogus}});
        assert!(classify("message.send", &nested).is_err(), "{nested}");
    }
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"poll":{}});
    assert!(classify("message.send", &payload).is_ok());
    // the op entry points agree: the same op is refused rather than planned with the unknown
    // field in it, and never passes check
    let unknown = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"bogus":{}});
    assert!(crate::seal::op::plan(parts("message.send", "space:s1", Some("m1"), "acc", &unknown), None).is_err());
    assert_eq!(crate::seal::op::check("message.send", &unknown), vec![(String::new(), "bad_input")]);
    let payload = json!({"device":"","key":"theme","value":{}});
    assert!(classify("pref.set", &payload).is_ok());
    // a listed container may be empty, but an unknown sibling inside it may not
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "handover":{"deliver":true,"checklist":[],"bogus":{}}});
    assert!(classify("message.send", &payload).is_err(), "{payload}");
}

fn parts<'a>(
    kind: &'a str,
    scope: &'a str,
    entity: Option<&'a str>,
    account: &'a str,
    payload: &'a Value,
) -> OpParts<'a> {
    OpParts { kind, scope: Some(scope), entity_id: entity, account_id: Some(account), event_id: Some("op_1"), payload }
}

/// §3.3: the table is the projection's, the row key is `model`'s, and the special rows are the
/// ones §3.3 lists.
#[test]
fn coordinates_name_the_table_and_the_row_model_keys() {
    let text = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let here = coordinates(parts("message.send", "space:s1", Some("msg1"), "acc", &text), "text").unwrap();
    assert_eq!(
        here,
        OwnedCoordinates { scope: "space:s1".into(), table: "message", row: "msg1".into(), path: "text".into() }
    );
    // the AD these coordinates feed (§3.3)
    let bytes = ad::ad(&here.borrow(), &[("account", "\"acc\""), ("channel_id", "\"ch1\"")]).unwrap();
    assert!(bytes.starts_with(b"chorus-seal/1\0"));

    let value = json!({"member_id":"m1","field_id":"f1","value":"host"});
    assert_eq!(
        coordinates(parts("field.set_value", "account:acc", None, "acc", &value), "value").unwrap().row,
        "m1|f1"
    );

    let pref = json!({"device":"d1","key":"bookmark:p1","value":true});
    let here = coordinates(parts("pref.set", "account:acc", None, "acc", &pref), "value").unwrap();
    assert_eq!((here.table, here.row.as_str()), ("pref", "acc|d1|bookmark:p1"));

    let card = json!({"of_type":"member","of_id":"m1","card":"env","avatar_blob":"h"});
    let here = coordinates(parts("card.set", "account:acc", None, "acc", &card), "card").unwrap();
    assert_eq!((here.table, here.row.as_str()), ("card", "|member|m1"));
    let card = json!({"space_id":"s1","of_type":"member","of_id":"m1","card":"env","avatar_blob":"h"});
    assert_eq!(coordinates(parts("card.set", "account:acc", None, "acc", &card), "card").unwrap().row, "s1|member|m1");

    // a layer is keyed by its layer_id, which validate lets an op carry without an entity
    let layer = json!({"layer_id":"quiet","name":"Quiet"});
    let here = coordinates(parts("front.layer", "account:acc", None, "acc", &layer), "name").unwrap();
    assert_eq!((here.table, here.row.as_str()), ("front_layer", "quiet"));

    // a legacy amend's note lands on the history entry it amends
    let amend = json!({"target_op_id":"op_5","note":"fixed"});
    let here = coordinates(parts("front.amend", "account:acc", Some("op_new"), "acc", &amend), "note").unwrap();
    assert_eq!((here.table, here.row.as_str()), ("front_history", "op_5"));
}

#[test]
fn coordinates_refuse_a_path_that_is_not_sealed() {
    let text = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let here = parts("message.send", "space:s1", Some("msg1"), "acc", &text);
    assert!(coordinates(here, "authors").is_err());
    assert!(coordinates(here, "text.extra").is_err());
    // a sealed path absent from this payload has no coordinates: a member state's words are
    // `value.sealed`, a preference's are `value`
    let plain_pref = json!({"device":"","key":"bookmark:p1","value":true});
    let here = parts("pref.set", "account:acc", None, "acc", &plain_pref);
    assert!(coordinates(here, "value.sealed").is_err());
    assert!(coordinates(here, "value").is_ok());
}

/// §3.4: a bound value holds what a sealed one may, so every platform reproduces its text. The
/// table's values are judged by `ad::bound_text`, the one judge of a bound value (D-443): -0, a
/// fraction, an exponent, a larger integer, an object or a boolean is refused, never bound as the
/// text one platform writes for it (core wrote "-0.0" for -0) (laneB F6, Opus 2).
#[test]
fn bound_values_are_judged_as_the_ad_judges_them() {
    let attachment = |size: Value| json!({"alt_text":"A note","blob_hash":"h1","thumb_blob_hash":"h2","size":size});
    let ok = bound_values("attachment.create", Some("acc"), &attachment(json!(12)), "alt_text").unwrap();
    assert_eq!(ok.last().unwrap(), &("size".to_string(), "12".to_string()));
    for bad in ["-0", "-0.0", "1.5", "1e3", "9007199254740992", "true", r#"{"a":1}"#, "[1]", r#"[["a"]]"#] {
        let size: Value = serde_json::from_str(bad).unwrap();
        assert!(bound_values("attachment.create", Some("acc"), &attachment(size), "alt_text").is_err(), "{bad}");
    }
    // a list of strings is a bound value, and a list holding anything else is not
    let message = |authors: Value| json!({"channel_id":"ch1","authors":authors,"attachments":null,"text":"hi"});
    assert!(bound_values("message.send", Some("acc"), &message(json!(["m1"])), "text").is_ok());
    assert!(bound_values("message.send", Some("acc"), &message(json!([1])), "text").is_err());
    let item =
        json!({"text":"hi","quote":{"items":[{"message_id":"m9","authors":["m3"],"occurred_at":-0.0,"text":"q"}]}});
    assert!(bound_values("message.send", Some("acc"), &item, "quote.items.0.text").is_err());
}

/// §3.3's bound table, row by row, in its order.
#[test]
fn bound_values_follow_the_table_and_its_order() {
    let message = json!({"channel_id":"ch1","authors":["m1","m2"],"attachments":["a1"],
        "text":"hi","quote":{"message_id":"m0","text":"old","entities":[],
        "items":[{"message_id":"m9","authors":["m3"],"occurred_at":7,"text":"q"}]},
        "forward_of_id":"m0",
        "forward_snapshot":[{"message_id":"m8","authors":["m4"],"occurred_at":8,"text":"s"}]});
    let text = bound_values("message.send", Some("acc"), &message, "text").unwrap();
    assert_eq!(
        text,
        vec![
            ("account".to_string(), "\"acc\"".to_string()),
            ("channel_id".to_string(), "\"ch1\"".to_string()),
            ("authors".to_string(), "[\"m1\",\"m2\"]".to_string()),
            ("attachments".to_string(), "[\"a1\"]".to_string()),
        ]
    );
    let quoted = bound_values("message.forward", Some("acc"), &message, "quote.text").unwrap();
    assert_eq!(quoted.last().unwrap(), &("quote.message_id".to_string(), "\"m0\"".to_string()));
    assert_eq!(quoted.len(), 5);
    let item = bound_values("message.forward", Some("acc"), &message, "quote.items.0.text").unwrap();
    assert_eq!(
        &item[4..],
        &[
            ("quote.items.0.message_id".to_string(), "\"m9\"".to_string()),
            ("quote.items.0.authors".to_string(), "[\"m3\"]".to_string()),
            ("quote.items.0.occurred_at".to_string(), "7".to_string()),
        ]
    );
    let snapshot = bound_values("message.forward", Some("acc"), &message, "forward_snapshot.0.text").unwrap();
    assert_eq!(
        &snapshot[4..],
        &[
            ("forward_snapshot.0.message_id".to_string(), "\"m8\"".to_string()),
            ("forward_snapshot.0.authors".to_string(), "[\"m4\"]".to_string()),
            ("forward_snapshot.0.occurred_at".to_string(), "8".to_string()),
        ]
    );
    // an op that binds its account can never bind `null`: a missing or empty one is refused
    let bare = json!({"text":"hi"});
    assert!(bound_values("message.send", None, &bare, "text").is_err());
    assert!(bound_values("message.send", Some(""), &bare, "text").is_err());
    let bound = bound_values("message.send", Some("acc"), &bare, "text").unwrap();
    assert_eq!(
        bound,
        vec![
            ("account".to_string(), "\"acc\"".to_string()),
            ("channel_id".to_string(), "null".to_string()),
            ("authors".to_string(), "null".to_string()),
            ("attachments".to_string(), "null".to_string()),
        ]
    );

    let post = json!({"authors":["m1"],"attachments":[],"text":"hi"});
    assert_eq!(
        bound_values("post.create", Some("acc"), &post, "text").unwrap(),
        vec![
            ("account".to_string(), "\"acc\"".to_string()),
            ("authors".to_string(), "[\"m1\"]".to_string()),
            ("attachments".to_string(), "[]".to_string()),
        ]
    );
    let file = json!({"blob_hash":"h1","size":12,"filename":"a.txt","file_key":"env"});
    assert_eq!(
        bound_values("attachment.create", Some("acc"), &file, "file_key").unwrap(),
        vec![
            ("account".to_string(), "\"acc\"".to_string()),
            ("blob_hash".to_string(), "\"h1\"".to_string()),
            ("thumb_blob_hash".to_string(), "null".to_string()),
            ("size".to_string(), "12".to_string()),
        ]
    );

    let member = json!({"avatar_blob":"av","banner_blob":"bn","avatar_key":"env1","banner_key":"env2"});
    assert_eq!(
        bound_values("member.set", Some("acc"), &member, "avatar_key").unwrap(),
        vec![("avatar_blob".to_string(), "\"av\"".to_string())]
    );
    assert_eq!(
        bound_values("member.set", Some("acc"), &member, "banner_key").unwrap(),
        vec![("banner_blob".to_string(), "\"bn\"".to_string())]
    );
    let group = json!({"avatar_blob":"av","avatar_key":"env3"});
    assert_eq!(
        bound_values("group.set", Some("acc"), &group, "avatar_key").unwrap(),
        vec![("avatar_blob".to_string(), "\"av\"".to_string())]
    );
    let channel = json!({"avatar_blob":"av","avatar_key":"env4"});
    assert_eq!(
        bound_values("channel.set", Some("acc"), &channel, "avatar_key").unwrap(),
        vec![("avatar_blob".to_string(), "\"av\"".to_string())]
    );
    let card = json!({"card":"env","avatar_blob":null});
    assert_eq!(
        bound_values("card.set", Some("acc"), &card, "card").unwrap(),
        vec![("avatar_blob".to_string(), "null".to_string())]
    );
    // kinds §3.3's table does not list bind nothing
    let note = json!({"note":"tired"});
    assert!(bound_values("front.switch", Some("acc"), &note, "note").unwrap().is_empty());
}

/// §3.3: an edit's envelopes bind the values of the item it edits — and its `account` is the
/// creating op's, even when another account makes the edit.
#[test]
fn an_edit_binds_the_created_items_values() {
    let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi"});
    let edit = json!({"message_id":"msg1","text":"hi!","entities":[],"segments":[]});
    let creator = Created { account_id: "acc", payload: &created };
    let bound = bound_values_opt("message.edit", Some("acc"), &edit, "text", Some(creator)).unwrap();
    assert_eq!(
        bound,
        vec![
            ("account".to_string(), "\"acc\"".to_string()),
            ("channel_id".to_string(), "\"ch1\"".to_string()),
            ("authors".to_string(), "[\"m1\"]".to_string()),
            ("attachments".to_string(), "[\"a1\"]".to_string()),
        ]
    );
    // an edit by another account (a co-owner, an admin) still binds the item's account
    let bound = bound_values_opt("message.edit", Some("other"), &edit, "text", Some(creator)).unwrap();
    assert_eq!(bound[0], ("account".to_string(), "\"acc\"".to_string()));
    // without it the creating payload is missing, which is refused: the edit's own values are
    // not what the item's envelopes bound
    assert!(bound_values("message.edit", Some("acc"), &edit, "text").is_err());

    let file = json!({"blob_hash":"h1","size":12});
    let set = json!({"alt_text":"A lamp","is_spoiler":false});
    let creator = Created { account_id: "acc", payload: &file };
    let bound = bound_values_opt("attachment.set", Some("acc"), &set, "alt_text", Some(creator)).unwrap();
    assert_eq!(bound[1], ("blob_hash".to_string(), "\"h1\"".to_string()));
    assert_eq!(bound[3], ("size".to_string(), "12".to_string()));

    let post = json!({"authors":["m1"],"attachments":[],"text":"hi"});
    let edited = json!({"post_id":"pst1","title":"t","text":"hi again","entities":[],"tags":[]});
    let creator = Created { account_id: "acc", payload: &post };
    let bound = bound_values_opt("post.edit", Some("acc"), &edited, "title", Some(creator)).unwrap();
    assert_eq!(bound[1], ("authors".to_string(), "[\"m1\"]".to_string()));
}
