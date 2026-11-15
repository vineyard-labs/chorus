# Chorus — encryption on the devices (track E)

The design for R10 (`docs/DECISIONS_REVISIT.md`), turned from `docs/handoff/revisit-plan.md` §3
into something to build. Phase E0; written 2026-11-15 by claude-opus-5.5 from the code at
`cfbd946`. Decisions it needs are in §12 (D-170 to D-179), ready to paste into DECISIONS.md.

What the owner chose (interview 2026-11-14): **the operator cannot read content.** Devices
encrypt text, names, bios, field values and files; ids, times and permissions stay plain so the
server keeps enforcing every privacy rule. Server search, server-written notification text and
server exports move to the devices. Recovery is a recovery key the person keeps (required, no
escrow) plus, optionally, a share split among friends. Existing plain history is sealed in place,
and old plain backups are deleted once a sealed backup is verified.

Words used below: a value is **sealed** when it is stored as an envelope (§3) only devices can
open, **plain** otherwise. A **sealed account** has turned encryption on (it has a root key); a
**sealed scope** is a sealed account's `account:` scope or a space with a key epoch.

---

## 0. Where the plan was wrong or incomplete

Checked against the code; each is fixed in the section named.

1. **The device keys can't do key agreement.** Android makes them with `PURPOSE_SIGN` only
   (`DeviceKey.create`, `data/Device.kt`), and key agreement in the Keystore needs API 31 while
   minSdk is 29; the web makes an `ECDSA` CryptoKey (`sync/device.ts`), which WebCrypto won't use
   for ECDH. Every device gets a second P-256 key for sealing (§4.1).
2. **Associated data can't carry the op id and kind.** Projected rows mix fields from many ops
   (LWW-F), `member.create` and `member.set` write the same column, and views send rows, not ops,
   so a reader has no op id to check against. The associated data is where a value lives: scope,
   table, row key, field path (§3.3).
3. **`KindSpec.fields` can't carry the classes.** It lists fields only for Create/Set kinds;
   `message.send`, `post.create`, `attachment.create`, `field.set_value`, `pref.set`, the front
   ops and polls have no field list at all. The classes are a separate table, `op::SEALED`, keyed
   by kind and path (§2.1).
4. **Reaction emoji can't be sealed.** A SET op's element key is its whole canonical payload
   (`model::apply_op`, `SetAdd`/`SetRemove`), so an `emoji` with a random nonce would never let a
   remove match its add. They stay plain (§2.3).
5. **"Wrapped to each account in the audience" needs keys for accounts.** The plan has device
   keys only. Each account gets an exchange key pair per root epoch (§4.2).
6. **The recovery key can't be the root.** Signing a device out rotates the root; a phrase that
   was the root would stop working. Recovery keys are key pairs every new root is wrapped to
   (§4.2, §5.7).
7. **Epochs that start only on removal don't agree with `history`.** A member who joins without
   the history permission would hold the key to everything said earlier in the current epoch. A
   join without `history` starts an epoch too, and sealing old history in place splits it into
   epochs at such joins (§4.4, §9.4).
8. **Names shown to others need their own records.** The follower front view, author cards,
   reaction names and relationship targets read member names on the server (`notifier::names_for`,
   `activity::author_card`, `spaces::authors`, `profiles.rs`) for audiences that differ from the
   profile's. They become cards (§4.5).
9. **Default handles can't be worked out by the viewer.** D-126 tells colliding defaults apart by
   every member's name, which a viewer can't see. The owning account's devices compute them and
   put them in cards (§6.5).
10. **The server needs who was mentioned.** Mention pings and the `mention` table come from
    entities (`project::message_rows`, `activity::mentioned`). Ops carry a plain `mentions` list of
    ids beside the sealed text (§2.2).
11. **Post previews are already on the devices** (`web/src/lib/post-preview.ts`); only the
    edit-history diffs (`post_history.rs`) are the server's.
12. **The version gate can't compare versions.** `hello.core` is `env!("CARGO_PKG_VERSION")`,
    `0.1.0` on every build, and no client acts on `welcome.core_min`. The gate is a capability in
    `hello` and the server withholds what an old device can't read (§9.1).
13. **More plain copies than the FTS tables.** `message_revision`, `post_revision_diff`,
    `message_segment.text`, `notification.payload`, `follower_front_view` (names, front names,
    states), `space_front_view` and the cold archive (D-166) hold content too; sealing in place
    covers all of them (§9.4).
14. **Files can't wait for E5.** A private entry sealed in E3 with a plain photo would show the
    photo. Files are sealed with whatever seals their record, from E3 (§11).
15. **Token writes are made by the server** ("turned into ops server-side", API §2.3). A
    `write:front` token can write plain fields only; a note needs the helper (§6.9).
16. **Link a device** keeps its one-time secret in the URL fragment, so it never reaches the
    server, and a root rotation voids links not yet used. The server draws the QR today
    (`qr.rs`), so it would see the secret: the QR encoder moves into core and the device draws it
    (§5.2).

---

## 1. Threat model and the honest claim

### 1.1 Who can do what

| Who | Can | Cannot |
| --- | --- | --- |
| **The operator** (runs the server; has the database, backups, logs, the admin CLI; ships the web app and the Android in-app update, D-060) | See all metadata (§1.2). Withhold, delay or replay ops and views (availability, and an older value of a field). Make invites and a device in any account (it gets no keys). Hand someone a wrong public key when they wrap to another account (detectable, §4.7). Ship a changed web app or APK (next row). | Read sealed values in the database, backups, logs, push payloads or exports. Recover anyone's content. Add a device that receives keys (devices are certified under the root, §4.1). |
| **A database or backup thief** | Everything the operator can see at rest. Offsite copies are also wrapped with the owner's `age` key (D-165). | Read sealed values or files. |
| **A network observer** | Timing and sizes. Push services (Google, Mozilla, Apple, ntfy) see timing and size of RFC 8291 records (D-061). | Read anything: TLS to the server, RFC 8291 to push services, and the inner payload is sealed again. |
| **Whoever controls a client build** (the operator for the web app, served on every load; whoever signs the in-app Android update, installed silently on Android 12+, D-060) | Once a device runs the changed build: take its keys, and so read everything its account can open, history included. | Read accounts none of whose devices ran it. Change a phone that installed the release-signed APK from GitHub (D-072): it refuses an update signed with another key. |
| **Other accounts** (followers, co-members) | Read what they are given, as today, and keep it. A removed member keeps what it already had. | Read content written after their removal (new epochs), or before they joined a space without `history` (join epochs). |
| **A signed-out or stolen device** | Read its local copy (as today: SQLCipher on Android; the browser profile on the web). Until another device rotates, decrypt new ciphertext if someone gives it some. | Fetch anything: its session is gone at once (D-152). |
| **Recovery friends** | Any 2 of them (the threshold) together can recover the account's keys, by design. | Fewer than the threshold learn nothing (Shamir). |

### 1.2 What stays visible

Account ids, handles, display names and avatars (an account's public face, §2.3); member,
group, front, layer, state, channel, space, post and message ids; who is in which space and
channel, roles and permissions; follows, buckets each follower is in (not bucket names),
ceilings and notification preferences; **when** everything happened (op times, HLCs, received
times); which member ids wrote, reacted (with which emoji), voted (counts per option) and were
mentioned; reply, quote, forward and thread structure; that an item has a poll, a handover, a
content warning or attachments, and their number and sizes (padded, §3.4); every switch's time,
layers and subjects as opaque ids, and when followers see it; claimed handles; custom emoji; the
system's time zone; device names and platforms; push endpoints; IP addresses in the proxy logs;
when key records change (who joined, left or signed a device out). Anything with the audience
"everyone on this server" is readable by the operator, who can make an account.

### 1.3 The claim

"The operator cannot read your content in the database or the backups. Reading it would take an
active change to the app, which a careful person could detect." Not claimed: that the operator
can never read it, or that metadata is hidden.

### 1.4 README wording

Replaces "It runs on a server you control. Nobody else has your data." in README.md (add with E3,
when it first becomes true for new writes; say "being rolled out" until E6):

> **Who can read what.** Your devices encrypt what you write (messages, posts, names, bios,
> profile fields, notes and files) with keys the server never has, so whoever runs your Chorus
> server can't read it in the database or the backups. They can still see who talks to whom and
> when, how big things are, and when switches happen, against member ids rather than names.
> Two limits. The server also delivers the web app and Android updates, so an operator who
> changed that code could read your content from the moment you used the changed app: a
> deliberate change someone could notice, not a quiet look at stored data. And if you lose every device, your recovery key, or
> enough of the friends you chose, is the only way back: nobody, the operator included, can
> recover your content without it. Anything you share with everyone on the server stays readable
> to the operator.

---

## 2. Field classes

### 2.1 Where the classes live

`chorus-core/src/op.rs` gains `pub const SEALED: &[(&str, &str, KeyRule)]`: (kind, path, which
key seals it). Every payload path of every kind in `CATALOGUE` is either listed there or plain; a
test walks `CATALOGUE`, the `FIELDS` lists and the payload fuzzers' generators and fails on a
path in neither `SEALED` nor `PLAIN_PATHS`, so a new field must be classified. Paths are dotted;
an array element is named by its `id` where the schema has one (`poll.options.<id>.text`), else
by its index (`forward_snapshot.0.text`).

`KeyRule` (§4 has the keys):

| Rule | Key | Used for |
| --- | --- | --- |
| `Private` | **P**, the account-private key | what only the account's own devices read |
| `Audience(field)` | the key of the audience in `field` (`visibility`, a `field_visibility` part, a state's `audience`) | profile parts, relationships, lists, feeds, member states |
| `Space` | **S**, the space's current epoch key; **P** when the message isn't public (`system_only` aside, members-only) | channels, messages, attachments in a space |
| `Item` | **I**, the post's item key | posts, their attachments |
| `Card` | **C**, the card key (§4.5) | cards |

An audience of `private` seals under P; `server` under the account's open key (§4.3), which is
plain in effect. Inside a sealed scope **every** listed path is always an envelope; outside one
nothing is.

### 2.2 Ops

Legend: **plain** fields first, then *sealed (rule)*, then what the server reads today and what
replaces it. Kinds with no payload fields (`*.archive`, `*.unarchive`, `*.delete`, `*.restore`,
`front.retract`/`unretract` beyond their `target_op_id`) are plain and not listed again.

| Kind | Plain | Sealed | Server use today → after |
| --- | --- | --- | --- |
| `account.set` | `display_name`, `handle`, `avatar_blob` (a plain file), `settings` | — | Handles (one namespace, D-126); `settings.follow_ceiling` legacy. Unchanged. |
| `system.set` | `color`, `timezone` (front_daily local days) | *`name`, `tag`, `description`, `description_entities`, `terminology` (Private)*; `name`/`tag` also in the system card (§4.5) | `name` ends a default handle when the account has no handle → computed by devices (§6.5). |
| `member.create`, `member.set` | `color`, `avatar_blob`, `banner_blob` (hashes), `pinned_post_id`, `is_locked`, `visibility`, `field_visibility`, `notify_policy`, `short_id`, `is_self`, `handles` (claims) | *`name` (Audience `field_visibility.name`, default private), `display_name` (Audience `visibility`), `pronouns`, `description`+`description_entities`, `birthday`, new `banner_key` (Audience of that part), new `avatar_key` (Audience `visibility`), `sigils`, `proxy_tags`, `sort_key`, `pk_id` (Private)* | Names in front views, author cards, notifications, handles, profiles (`notifier::names_for`, `activity::name_of`, `spaces::authors`, `handles::Book`, `profiles.rs`) → cards and views (§4.5, §6). `sigils[0]` as glyph → cards. `sort_key` can embed hex of names (D-091 fallback midpoints), so it is sealed. Proxy tags are parsed only on devices (core `speaker`). |
| `group.create`, `group.set` | `kind`, `parent_id`, `color`, `avatar_blob`, `can_front`, `visibility` | *`name`, `description`+`description_entities`, `icon`, new `avatar_key` (Audience `visibility`), `sort_key` (Private)*; group card | Subsystem names in default handles → devices. A group fronting as a unit is named in front views → card. |
| `group.add_member`/`remove_member` | `member_id` | — | — |
| `state.create`, `state.set` | `color` | *`name`, `description`, `icon`, `sort_key` (Private)*; state card | Custom state names in front views and member states (`notifier::custom_state_name`) → card, and resolved names inside the sealed state (below). |
| `field.define`, `field.set_def` | `type`, `default_visibility` | *`name`, `options`, `sort_key` (Private)*; field card | Field names in friend profiles → card. |
| `field.set_value` | `member_id`, `field_id` | *`value` (Audience `field_visibility[field_id]`, else the field's `default_visibility`)* | Role pills on friends' member lists (`profiles::role_field`/`roles_of`) → devices; `members.view` stays plain so they know which field. |
| `front.switch`/`add`/`remove`/`update`/`amend`/`retract`/`unretract` | `entries`/`entry` (subject ids, levels, primary, position), `subject_type`, `subject_id`, `level`, `is_primary`, `position`, `based_on`, `notify`, `target_op_id`, `occurred_at` | *`note` (Private)* | The fold, reviews, reveals all read structure. `front_history` parses `note` as a string → must accept an envelope (§8.3). |
| `front.review_resolve` | all | — | — |
| `front.define` | `follow_source`, `authorship_layers`, `notification_layers`, `purpose_layers`, `deleted` | *`name` (Private)*; front card | Granted fronts' names in follower views (`follower_front_view.front_name`, D-084) → card. |
| `front.layer` | `layer_id`, `level`, `deleted` | *`name` (Private)*; layer card | Custom layer names in switch notifications (`notifier::level_phrase`) → card. |
| `front.change` | `action`, `entries`, `layer_id`, `is_primary`, `position`, `based_on`, `target_op_id`, `occurred_at`, `effective_at`, `history_only` | *`note` (Private)* | As `front.switch`. |
| `space.create`, `space.set` | `kind`, `color`, `settings` | *`name`, `icon`, `description` (Space)* | Space names in notification titles (`activity::chat_visual`) → devices. |
| `space.join`/`leave`/`set_role` | `account_id`, `role` | — | — |
| `space.set_roles` | `roles[].id`, `color`, `perms` | *`roles.<id>.name` (Space)* | Permissions read `perms` only. |
| `space.set_permission`, `channel.set_permission`, `space.set_sharing` | all | — | — |
| `channel.create`, `channel.set` | `space_id`, `kind`, `parent_message_id`, `member_ids`, `settings`, `special`, `color`, `avatar_blob` | *`name`, `topic`, `icon`, `category`, `sort_key`, new `avatar_key` (Space)* | Channel names in notification titles and "thread"/"general" checks (`activity::chat_visual`, `first_glyph`) → devices. Server-written default names ("Home", "general", "Handover", "Notes…") are sealed in place by the account's devices (§9.4). |
| `message.send` | `channel_id`, `authors`, `reply_to`, `visibility`, `attachments`, `sent_offline`, `kind`, `poll.options[].id`, `poll.multiple`, `poll.closes_at`, `handover.deliver`, `handover.checklist[].id`, `quote.message_id`, `quote.offset`, `quote.length`, `quote.items[].{message_id, authors, occurred_at, offset, length}`, new `mentions` | *`text`, `entities`, `segments`, `cw`, `tags`, `poll.question`, `poll.options.<id>.text`, `handover.checklist.<id>.text`, `quote.text`, `quote.items.<i>.{text, entities, channel_name}` (Space)* | Mention pings and the `mention` table → `mentions` `[{type: member/group/account/front, id}]`. Segment rows copy text (`message_segment.text`) → only `message_author` from `authors`. Text in notifications (280 chars) → devices. FTS → devices. Speaker checks read `authors` (and today segment authors) → `authors` only, segments checked by readers (§8). Poll and handover rules split (§8.1). |
| `message.forward` | as `message.send`, plus `forward_of_id`, `forward_snapshot[].{message_id, authors, occurred_at, offset, length}` | as `message.send`, plus *`forward_snapshot.<i>.{channel_name, text, entities}` (Space)* | Notification text "Forwarded a message" (D-151) → a device template. |
| `message.edit` | `message_id`, `mentions` | *`text`, `entities`, `segments`, `cw` (Space)* | Revisions (`message_revision`) store envelopes. |
| `message.pin`/`unpin`/`delete`/`restore` | `message_id` | — | — |
| `handover.ack`, `checklist.set` | all | — | — |
| `reaction.add`/`remove` | all, `emoji` included | — | The element key (§0.4). |
| `read.mark`, `read.set` | all | — | — |
| `attachment.create`, `post.attachment` | `blob_hash`, `thumb_blob_hash`, `size`, `is_spoiler` | *`filename`, `mime`, `width`, `height`, `duration_ms`, `alt_text`, `waveform`, new `file_key` (as the item that lists it: Space, or P for a non-public message; Item for `post.attachment`)* | The blob is ciphertext served as `application/octet-stream` (§3.6). `has:` filters → devices. |
| `attachment.set` | `is_spoiler` | *`alt_text` (Space)* | — |
| `post.create` | `kind`, `authors`, `reply_to`, `quote`, `repost_of`, `attachments`, `visibility`, `alerts`, `poll.options[].id`, `poll.multiple`, `poll.closes_at`, new `mentions`, new `keys` (item-key wraps, §4.6) | *`title`, `text`, `entities`, `mood`, `tags`, `cw`, `poll.question`, `poll.options.<id>.text`, new `author_cards` (only for everyone here, §4.5) (Item)* | Post FTS (`post_fts`, `GET /search/posts`), author names (`posts::for_viewer`) and the alert text → devices. Readability (`posts::readable_sql`) reads `visibility`. |
| `post.edit` | `post_id`, `mentions` | *`title`, `text`, `entities`, `mood`, `tags`, `cw` (Item)* | Diffs (`post_history.rs`) → stored whole, diffed on devices (§6.6). |
| `post.set_visibility` | `visibility`, new `keys` | — | `POST_SET_FIELDS` gains `keys`. |
| `post.react`/`unreact`, `highlight.*`, `poll.vote`, `poll.nudge`, `*.poll_tally`, `*.poll_close` | all | — | Tallies count option ids (D-086). |
| `draft.set` | `context`, `authors` | *`text`, `entities` (Private)* | — |
| `reltype.set` | `is_symmetric`, `color` | *`name`, `inverse_name`, `icon` (Private)*; relationship-type card | Type names on shared relationships → card. |
| `relationship.set` | `from_member_id`, `to_kind`, `to_id`, `type_id`, `visibility` | *`to_label`, `note` (Audience `visibility`)* | Target checks (D-107, D-123) read ids. |
| `list.set` | `visibility` | *`name`, `description` (Audience `visibility`)* | Feeds resolve `from:list:"name"` → ids stored in the AST at save. |
| `list.add`/`remove` | all | — | — |
| `feed.set` | `visibility`, `query_ast` with sealed leaves | *`name`, `description`, `query`, and in `query_ast` every free-text, `tag:` and `mood:` operand (Audience `visibility`)* | The server evaluates the AST with sealed leaves as unknown (§6.7). |
| `bucket.set` | `color`, `ceiling` | *`name`, `icon`, `sort_key` (Private)* | Ceilings read `ceiling`. |
| `bucket.assign`/`unassign`, `follow.*` | all | — | — |
| `stage.save` | — | *`name`, `definition` (Private)* | — |
| `pref.set` | `device`, `key`; `value` for the keys the server reads: `notify_channel:*`, `notify_chat`, `notify_member:*`, `share_typing`, `share_reads`, `follow_ceiling`, `member_subsystem:*`, `authorship_front:*` (core `front_system` keys), `members.view` | *`value` of every other key (Private)*; `member_status:*` keeps `at`, `clear_on_leave`, `audience` plain and moves `{tags, note, text}` into one sealed `value.sealed` (Audience `audience`) | `bookmark:*` (server Saved search, `posts.rs`) and `chat_hidden:*` (`search_view.rs`) were server-read only for search, which moves to devices. Custom state names in a state: the writing device resolves `state:<id>` tags into the sealed part (amends D-159). |
| `emoji.*` | all (the `server` scope) | — | — |
| `admin.*` | server-only, plain | — | — |
| new key records (§4.8) | all structure | *private keys and wrapped secrets inside, already ciphertext* | Validated from plain fields only. |
| new `card.set` | `of_type`, `of_id`, `space_id`, `color`, `avatar_blob` | *`card` (Card)* | Delivered as views (§4.5). |

### 2.3 Plain on purpose (agent's proposal, for the owner to confirm)

- **Reaction emoji**: §0.4. Hiding them would need keyed tags per scope; the set of emoji is
  small, so tags would still leak by frequency (open point 1).
- **Account display name and avatar**: shown to anyone who looks a handle up, follows or is
  asked to follow, in shared spaces when member names are off (D-160): every signed-in account,
  so the operator too (open point 2).
- **Device names**: the server lists devices and reconcile status by name; the default is the
  platform or model (open point 3).
- **The system's time zone**: the server cuts `front_daily` at local midnight.
- **Preference keys**: some embed ids (`bookmark:<post id>`, `chat_hidden:<channel>`); the values
  are sealed (open point 10).

### 2.4 Stored data that isn't an op

| Data | After |
| --- | --- |
| Blobs (files, thumbnails, avatars, banners, channel images) | Ciphertext (§3.6) under a file key held in a sealed field; `blob.mime` is `application/octet-stream`; the hash is the ciphertext's, so dedup across accounts ends and D-119's holder proofs work on ciphertext. Account avatars and custom emoji stay plain files. |
| `account` | As `account.set`, plus server columns `sealed_at` and `needs` (§9.1). |
| `device` | `name`, `platform`, `public_key` plain; new `seal_key` (SPKI) and `seal_sig` (§4.1). |
| Push subscriptions | Plain (`push_endpoint`, `push_p256dh`, `push_auth`): needed to send. |
| `pref` | §2.2. |
| `notification.payload` | Ids, plain account details and copies of envelopes the server holds (§6.2). No words written by the server. |
| `follower_front_view`, `follower_front_log`, `space_front_view` | Ids, levels, times. `front_name` null for sealed accounts; a shown member's `state` is the copied `value.sealed` envelope. |
| `message_revision`, `post_revision_diff` | Envelopes; post revisions stored whole (no text splices). |
| `message_fts`, `post_fts` | No rows for sealed items; dropped in E6. |
| `message_segment`, `message_segment_author`, `mention` | No segment rows for sealed messages; `mention` from `mentions`. |
| `webhook` (`url`, `secret`, `events`), `api_token` (`name`, `scopes`, hash) | Plain. Bodies they send carry envelopes (§6.9). |
| `export_job` bundles | Hold the sealed ops and sealed blobs: a sealed archive, openable with the account's keys (moving servers keeps working, OPS §9). Readable exports are made on devices (§6.8). |
| `post_alert`, `recovery_request`, `recovery_release` | Ids, times, ciphertext. |
| Logs (`tracing`, `purge.log`) | Ids, kinds, sizes, codes. A sealed op has no plaintext to log; privacy_audit checks a canary never reaches the log (§11.3). |
| Backups | Snapshots of the above; plain ones from before E6 are deleted by the owner (§9.5). |

### 2.5 Where an existing server check needs a sealed field

| Check (code) | Needs | Resolution |
| --- | --- | --- |
| Entity and segment ranges inside the text, headings (`op::ranges`, `text::heading_problem`) | text, entities, segments | Readers (§8). |
| Mention pings, reply-as-mentioned (`activity::mentioned`, `activity::queue`) | mention entities | Plain `mentions`; readers check it equals the entities. |
| Speaker in segments (`ingest::foreign_speaker`) | segment authors | Plain `authors` is checked as now; readers check segment authors ⊆ `authors`. |
| Poll definition (`poll::definition`: 2–20 options, text 1–200) | option text | Server checks ids, count, `multiple`, `closes_at`; readers check the texts and that the sealed labels name exactly the plain ids. |
| Handover definition (`handover::definition`) | checklist text | Same split. |
| Member state shape (`member_state::shape_problem`) | tags, note | Server checks `at`, `clear_on_leave`, `audience`; readers the rest. |
| Claimed handles (`handles::refused`, `claims_problem`) | `member.handles`, `account.set.handle` | Plain; unchanged. |
| Emoji names (`emoji::valid_name`, `name_available`) | `emoji.*` names | The `server` scope is plain; unchanged. |
| Reaction emoji nonempty (`payload_shape`) | `emoji` | Plain. |
| Channel and space names in notifications (`activity::chat_visual`) | names | Devices (§6.2). |
| Names in follower and space front views (`notifier`, `space_fronts`) | member, group, state, front, layer names | Cards (§4.5). |
| Author cards and their pronouns (`spaces::authors`, D-147) | names, sigils, pronouns | Space cards; pronouns only through the profile view, as D-147 says. |
| Default handles on cards (`handles::Book`) | names | Owning devices (§6.5). |
| Profiles and role pills (`profiles.rs`) | parts, field values | Views with sealed parts (§6.3). |
| Saved and scoped search (`search.rs`, `search_view.rs`, `posts.rs` FTS) | text, `bookmark:*`, `chat_hidden:*` | Devices (§6.1). |
| Feeds' text filters (`feeds.rs` via `chorus_core::feed`) | free text, tags, mood | Unknown on the server; devices finish (§6.7). |
| Post-history diffs (`post_history.rs`) | text | Devices. |
| Webhook and SSE bodies (`webhooks::events_for`, `GET /stream`) | messages, members, posts | Envelopes; the helper (§6.9). |
| Exports (`exports.rs`) | everything | Devices (§6.8). |
| `own_switch_text`, `handover_waits`, `poll_nudge` (activity.rs) | names, text, question | Devices (§6.2). |

---

## 3. The envelope

### 3.1 Layout

A sealed value replaces the plain JSON value at its path:

```json
{"$s":1,"k":"Xq3f9VbN0aE","n":"7c1mQx2V9xkqz0aB","c":"<base64url ciphertext and tag>"}
{"$s":1,"w":[["Xq3f9VbN0aE","<wrap>"],["Rk0Pb7xL2sY","<wrap>"]],"n":"…","c":"…"}
```

- `$s`: envelope version, `1`. A reader that doesn't know the version shows the field as
  needing a newer Chorus (it doesn't fail the record).
- Exactly one of `k` (the key id that seals it, §4.9) or `w` (several audiences: a fresh
  32-byte content key wrapped once per listed key, §3.5).
- `n`: the 12-byte nonce; `c`: ciphertext with its 16-byte tag appended. Base64url without
  padding, everywhere in this document.
- No other keys. `validate_new` refuses a plain object holding `$s`, so plain values can't look
  sealed.

### 3.2 Cipher and nonce

AES-256-GCM. The content key is `HKDF(S, "chorus/v1/seal")` for the key `S` that `k` names, or
for the content key a `w` wrap carries. The nonce is 12 bytes from the caller's CSPRNG, passed
into core (`seal::plan` returns what to encrypt; `seal::finish` takes the nonces and ciphertext);
core never makes randomness. Random nonces are safe to 2³² values per key; nothing here comes
near that (a busy space writes millions in its life, and epochs rotate).

### 3.3 Associated data

```
AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path)
lp(x) = u16 big-endian byte length of x, then x in UTF-8
```

- `scope`: the op's scope (`account:<id>`, `space:<id>`).
- `table`: the projection table (`KindSpec.table`; `card` for cards).
- `row`: the projection's row key for that table, exactly as `chorus_core::model` keys it (the
  entity id; `<member>|<field>` for field values; `<account>|<device>|<key>` for prefs;
  `<space or ''>|<of_type>|<of_id>` for cards). E1 exports `seal::coordinates(op)` so every
  platform builds the same bytes.
- `path`: the dotted path of §2.1.

So a value can't be moved to another record, field, table or scope. An older value of the same
field still opens (the operator can replay it); that is the limit of §1.1.

### 3.4 Padding

Plaintext = the JSON text of the value, then `0x80`, then `0x00` bytes up to
`padme(max(32, len + 1))`, where for `L`: `E = ⌊log₂ L⌋`, `S = ⌊log₂ E⌋ + 1`, `z = E − S`,
`padme(L) = (L + 2ᶻ − 1) & ¬(2ᶻ − 1)` (Padmé: at most about 12 % larger, and sizes leak only
their rough magnitude). Examples: 9 → 32, 33 → 36, 100 → 104, 1000 → 1024, 5000 → 5120. The
server refuses an envelope whose ciphertext length minus 16 isn't a Padmé size (`must_seal`), so
a client that forgets to pad is caught. Values are always sealed when present, `""` and `[]`
included, so "empty" doesn't show.

### 3.5 Several audiences

For a part shared with several buckets, or a card: draw a content key `D`, encrypt as above
with `HKDF(D, "chorus/v1/seal")`, and add one wrap of `D` per audience key (§4.9's symmetric
wrap, with `what = "env"` and the envelope's coordinates as `context`). Readers use the first
listed key they hold.

### 3.6 Files

A file key `F` (32 random bytes) is carried in the record's sealed `file_key` (or `avatar_key`,
`banner_key`). Blob key `HKDF(F, "chorus/v1/file")`, thumbnail key `HKDF(F, "chorus/v1/thumb")`.

```
blob = "CHF1" ‖ prefix (7 random bytes) ‖ chunk₀ ‖ chunk₁ ‖ …
chunkᵢ = AES-256-GCM(key, nonce = prefix ‖ u32be(i) ‖ (last ? 0x01 : 0x00), AD = "CHF1", plain chunk)
```

The plain file is padded first (as §3.4), then cut into 65 536-byte chunks (the last shorter).
The counter and last flag stop reordering and truncation. The blob hash is SHA-256 of the whole
blob. A forward reuses the blob and carries the same `F` sealed for its destination.
Thumbnails (≤ 480 px WebP, SYNC §8) are their own blob under the thumbnail key.

### 3.7 Ops, digests and merge

- Ops are not signed or hashed over their payload; digests are over op ids (SYNC §6.4) and don't
  change when a value is sealed, or sealed in place.
- SET element keys use the canonical payload, which holds only plain values (§0.4).
- LWW-F compares HLCs, never values, so sealed fields merge exactly as plain ones.
- The server projects envelopes into columns as opaque JSON. Devices open each op when it
  arrives (§8) and project the plaintext. SYNC §1 invariant 4 becomes: replicas holding the same
  ops **and the same keys** project identically; the server's rows hold envelopes where devices
  hold plaintext.
- A device keeps the op as received (sealed: it re-pushes those exact bytes after a restore,
  SYNC §7.3) and the opened payload beside it, so re-projecting never decrypts again.
- A new op is applied to the local projection in plaintext first (SPEC §9's 50 ms send budget)
  and sealed as it enters the outbox; an app that dies in between seals unsealed outbox ops at
  the next start.

---

## 4. Keys

### 4.1 Devices

Each device keeps its device key (sign only, auth) and makes a **seal key**: P-256 for ECDH.

- Web: `generateKey({name: 'ECDH', namedCurve: 'P-256'}, false, ['deriveBits'])`, kept in
  IndexedDB like the device key.
- Android: a software key (`KeyPairGenerator("EC")`, as `WebPushCrypto` does), its PKCS#8 bytes
  wrapped by a non-exportable Keystore AES-GCM key `chorus-seal-wrap-v1` in `noBackupFilesDir`,
  the pattern of `DatabaseKey`; erased with the copy (D-152). ECDH runs in core through UniFFI.
- Registered at `POST /auth/redeem` (`device.seal_key`, `device.seal_sig`) or, for a device
  enrolled before, `PUT /devices/seal-key {seal_key, seal_sig}`. `seal_sig` is the device key's
  ECDSA signature over `"chorus-seal-key\n" + device_id + "\n" + seal_key`; the server verifies
  it with the enrolled `public_key`.
- **Certificates.** A device is trusted by the account's other devices only through
  `key.device {device_id, epoch, seal_public, mac}`, `mac = HMAC-SHA256(Kmac_e, "chorus-device/1"
  0x00 lp(device_id) lp(seal_public))`, which only a holder of the root can make. Keys are wrapped
  only to certified seal keys, so a device the operator adds receives nothing. A rotation
  re-certifies the remaining devices under the new epoch.

### 4.2 The account

- **Root key** `RKₑ`, 32 random bytes, epoch `e` ≥ 1. Derived (§4.9): `Pₑ` (account-private,
  `"chorus/v1/account-private"`), `Ringₑ` (seals the account's own key material,
  `"chorus/v1/keyring"`), `Kmacₑ` (`"chorus/v1/device-mac"`).
- A new root epoch starts at: setup (1), signing a device out, revoking a content token,
  recovery when the old devices are signed out, and a reset (§5.9). Its record carries `prev`:
  `RKₑ₋₁` wrapped under `RKₑ`, so the newest root opens every older one.
- **Exchange key pair** `Xₑ` (P-256), made with each root epoch; the private half (PKCS#8)
  sealed under `Ringₑ` in the root record, the public half plain. Other accounts wrap grants to
  it. `GET /accounts/{id}/keys` → `{epochs: [{epoch, kid, exchange_public, reason, at}]}` for any
  signed-in caller.
- **Recovery keys**: two P-256 key pairs, made once, not per epoch. The **code key**: its private
  half wrapped under `Krec = HKDF(code secret, "chorus/v1/recovery-code")`; the **share key**
  (the friends' one, set up only if wanted): its private half wrapped under `Kf`, 32 random bytes
  split among friends (§5.8). Devices keep only the public halves; every new root is wrapped to
  both (`key.wrap to recovery:<rid>`). Neither rotates when devices change.

### 4.3 Audience keys

Families of account A: `followers`, `friends`, `following`, `bucket:<id>` (one per bucket), and
`open` for the `server` audience.

- Each family has epochs `AK(f, n)`, 32 random bytes; `key.audience` carries `ring` (the key
  sealed under A's `Ring`) and `prev` (`AK(f, n−1)` wrapped under `AK(f, n)`). New members get
  the current epoch and read older ones through `prev`, as a new follower reads older posts today.
- Granted to each account in the family (`key.grant` to its exchange key): followers = active
  follows of A; following = accounts A actively follows; friends = both; a bucket = its live
  assigned followers (D-115, D-129).
- **New epoch** when an account leaves the family (follow ended or blocked, unassigned, bucket
  deleted), and when a member account's root changes with reason `signout` or `reset` (open
  point 8).
- Old epochs are never dropped: content sealed under them stays readable. Their records stay in
  the log, each device keeps every key it was ever granted, and recovery reaches them all.
- `open` has one epoch whose secret is published plain in its `key.audience` record, served to
  every signed-in account with the exchange keys (`GET /accounts/{id}/keys`, the `account` view):
  content for "everyone here" stays readable by every account and by the operator, as the plan
  said, but goes through the same code path as everything else.

### 4.4 Space keys

- Epochs `SK(s, n)` (`key.space_epoch`), each granted to every member account entitled to it
  (`key.space_grant`, ECIES to its exchange key). No `prev` links.
- **New epoch** when: the space is first sealed (§9.2); a member leaves or is removed; an account
  **joins without `history`** (D-133, D-160); a member account's root changes with reason
  `signout` or `reset`; a guest of an internal channel loses `view`.
- Old epochs are kept as §4.3 says; each member's devices hold the epochs granted to it.
- **History.** A member with `history` is granted every epoch; one without gets only epochs that
  start at or after its join (`space_member.joined_at`, D-160). The server refuses a grant
  outside that (§4.8), so the key rule and the delivery rule are the same rule. Granting
  `history` later is followed by grants of the older epochs from a device that holds them.
- Internal spaces have epochs too, granted to the account itself and to guests of its shared
  channels (D-047). A guest therefore holds the key of the whole internal space while the server
  sends it one channel (open point 5).

### 4.5 Cards

What another account must render by name, when it may not read the thing itself: a **card**,
`card.set {space_id?, of_type, of_id, card, color?, avatar_blob?}` in the owner's account scope,
one per (space or none, subject). `card` is sealed and opens to:

| `of_type` | Holds |
| --- | --- |
| `member` | `name` (the shown name, `profiles::shown_name`: display name, else name), `glyph` (`sigils[0]`), `handle` (the shown handle: first claim, else the default, §6.5), `avatar_key` |
| `group`, `state` | `name`, `icon` |
| `front`, `layer` | `name` |
| `reltype` | `name`, `inverse_name` |
| `field` | `name`, `type` |
| `system` | `name`, `tag` |

- **Audience cards** (no `space_id`) are sealed under the **card key** `CK(A, m)`, a family of
  A's like the audience keys (`key.audience {family: "card"}`), wrapped under the current epoch
  of every non-empty audience family (`key.grant {to: "key:<kid>"}`). New epoch when an account
  leaves the last of A's families (it no longer follows A and A no longer follows it; a bucket
  move keeps it), or a member account's root changes with reason `signout` or `reset`; then every
  audience card is resealed.
- **Posts for everyone here** reach readers who hold none of A's family keys, so such a post
  carries its authors' cards in a sealed `author_cards` (Item; readable by all, like the post).
  A reader shows a name from the first it can open: the space card, the audience card, the
  profile view, the post's `author_cards`.
- **Space cards** (`space_id` set) are sealed under A's card key for that space,
  `CK(A, s, m)` (`family: "card:<space id>"`), wrapped under the space's current epoch with a
  `key.space_grant` A writes in the space. New epoch when someone leaves the space; then A
  reseals its cards there. A join without `history` needs only a new wrap.
- **Delivery** (server, plain rules, never fronting): account R receives A's audience card for X
  iff R may open X's profile (`profiles::Viewer`), or X is announced to R (R follows A, X's
  `notify_policy.announce` reaches R, R's ceiling doesn't hide X), or R can read a post X wrote, a
  relationship of type X or a value of field X, or R is granted front or layer X (D-084). (A
  relationship naming another account's member already needs that member's profile to allow R,
  D-107, so the profile rule covers it.) Space cards go to the space's present members while A
  shares member names there (`space.set_sharing.member_names`, D-160). A card leaving R's set is
  sent as a null view.
- **Which space cards exist**: A's devices write one in space S for each of A's members who wrote
  there, is listed in a channel's `member_ids` there (a D-098 chat is titled before anyone
  writes), or may appear in A's front view for S while A shares it (D-133); the sending device
  writes a member's card before that member's first message in S.
- The owner's devices rewrite a card when its words change (rename, new sigil, new default
  handle), never as a consequence of a switch.

### 4.6 Item and file keys

- **Posts**: an item key `I` per post, made at `post.create`; every sealed field of the post, its
  edits and its attachments seal under `I`. `keys = {"<kid of I>": [["<audience kid>", "<wrap>"],
  …]}` wraps it under the current epoch of each audience family the post reaches (`private` →
  P; `buckets` → each bucket; `open` for everyone here). `post.set_visibility` carries new `keys`
  covering every item key of the post. Narrowing also makes a new item key for later edits.
  A quote's own audience is its own; it borrows the quoted post's only for reading (D-127).
- **Files**: §3.6. Avatars and banners carry their key in the sealed `avatar_key`/`banner_key`
  beside the plain hash, and in the member's cards.

### 4.7 Other accounts' keys

A device wrapping to account B uses B's current exchange key from `GET /accounts/{id}/keys` (or
B's account view) and pins it on first use. A changed key that its `key.root` record explains
(a newer epoch with `prev`, reason `signout`, `recovery` or `token`) is taken quietly; a `reset`,
or a key whose epoch doesn't match the record, shows "@b's keys changed" before anything is
wrapped to it. Advanced shows a 60-digit fingerprint of an account's first exchange key and the
chain since, to compare in person (open point 9).

### 4.8 The records

All are ops, so they sync, back up, restore and replicate like everything else. All are
`Action::Special` (their key is in the payload), written by a device session of the owning
account, never by the server or a token. None is eligible for the cold archive (D-166). Server
checks use plain fields only.

| Kind (scope) | Payload | Row key | Server checks |
| --- | --- | --- | --- |
| `key.root` (account) | `{epoch, kid, exchange_public, exchange_private, prev, reason}`; `exchange_private` = PKCS#8 wrapped under `Ringₑ`; `prev` = `RKₑ₋₁` wrapped under `RKₑ`, null only at epoch 1 or `reset`; `reason` ∈ `setup`, `signout`, `token`, `recovery`, `reset` | epoch | `epoch` = latest + 1, else `conflict` (first wins); SPKI parses as P-256; sizes; drops the account's unused link invites. |
| `key.wrap` (account) | `{kid, to, c}`; `to` = `device:<id>`, `recovery:<rid>` or `token:<id>` | `kid\|to` | `kid` is one of the account's roots; the device is the account's, active and has a `key.device` record (the server can't check its MAC; devices do); the recovery or token exists; `c` is 167 (ECIES) or 80 (symmetric) characters. |
| `key.device` (account) | `{device_id, epoch, seal_public, mac}` | device | Active device of the account; `seal_public` equals its registered `seal_key`; `mac` 32 bytes. |
| `key.recovery` (account) | `{rid, kind: code \| shares, public, private, threshold?, holders?}`; `private` = the PKCS#8 private half wrapped under `Krec` or `Kf` | kind | P-256 public; `private` well formed; shares: 2 ≤ threshold ≤ holders ≤ 10, each holder an account (§5.8). |
| `key.audience` (account) | `{family, epoch, kid, ring, prev, open?}` | `family\|epoch` | Family valid and the author's (`followers`, `friends`, `following`, `open`, `bucket:<own live bucket>`, `card`, `card:<space it is in>`); `epoch` = latest + 1, else `conflict`; `open` (the secret, plain) on family `open` only, which has one epoch. |
| `key.grant` (account) | `{kid, to, c}`; `to` = `account:<id>/<exchange kid>` or `key:<kid>` | `kid\|to` | `kid` is the author's audience or card key; an account recipient is in that family now (follows, buckets) and `to` names one of its exchange keys; a key recipient is one of the author's current family keys. Delivered to the recipient account as a `key` view. |
| `key.share` (account) | `{rid, to, x, c}` | `rid\|x` | The recipient follows or is followed by the author; `x` ≤ holders. Delivered to the holder as a `key` view. |
| `card.set` (account) | `{space_id?, of_type, of_id, card, color?, avatar_blob?}` | `space\|type\|id` | `of_id` is the author's (D-119); the author is in `space_id`. |
| `key.space_epoch` (space) | `{epoch, kid, reason, covers?}`; `reason` ∈ `start`, `leave`, `join`, `signout`, `history`; `covers` = `{from, until}` received-time range, history epochs only (§9.4) | epoch | Author is a present member; `epoch` = latest + 1, else `conflict`. |
| `key.space_grant` (space) | `{kid, to, c}` | `kid\|to` | `kid` is an epoch of this space, or the author's own `card:<space>` key; an account recipient has the scope and is entitled to that epoch (§4.4); a key recipient is an epoch of this space. Account-addressed grants go only to the recipient and author accounts (like read marks, SYNC §4.2); key-addressed ones to every reader. |

Server tables (projections, rebuilt from the log; one migration): `key_root`, `key_wrap`,
`key_device`, `key_recovery`, `key_audience`, `key_grant`, `key_share`, `card`, `space_key`,
`space_grant`; plus `device.seal_key`, `device.seal_sig`, `device_link` (§5.2),
`recovery_request`, `recovery_release` (§5.8), `op_reseal` (§9.4), `account.sealed_at`,
`account.needs`.

**Who writes what.** Every device runs one pure rule, `chorus_core::keys::due(state)`, over plain
structure it holds (its account scope, its spaces, `follow` and `key` views) and writes what is
due for keys it holds: root wraps for certified devices and recovery keys, certificates after a
rotation, new epochs, missing grants, card rewrites, posts whose `keys` don't cover their
audience, profile parts sealed for an audience that no longer matches. Before writing a new epoch
a device waits a random 0–30 s; two devices racing get one `conflict` and adopt the winner.
Fixtures: `fixtures/keys/`.

### 4.9 Ids and derivations

```
HKDF(x, label) = HKDF-SHA256(ikm = x, salt = empty, info = label), 32 bytes unless said
kid(S)  = base64url(HKDF(S, "chorus/v1/kid")[0..8])          11 characters, secret keys
kid(Q)  = base64url(SHA-256(SPKI DER of Q)[0..8])             public keys
```

| Label | From | Gives |
| --- | --- | --- |
| `chorus/v1/seal` | any key or content key | AES-256-GCM key for envelopes |
| `chorus/v1/wrap` | any key | AES-256-GCM key for wrapping secrets under it |
| `chorus/v1/kid` | any secret key | its id (8 bytes) |
| `chorus/v1/account-private` | `RKₑ` | `Pₑ` |
| `chorus/v1/keyring` | `RKₑ` | `Ringₑ` |
| `chorus/v1/device-mac` | `RKₑ` | `Kmacₑ` |
| `chorus/v1/ecies` | ECDH x-coordinate (salt = ephemeral ‖ recipient public, uncompressed) | ECIES key |
| `chorus/v1/link` | the Link secret `L` (16 bytes) | link key |
| `chorus/v1/recovery-code` | the code's 16 secret bytes | `Krec` |
| `chorus/v1/token` | a token's key part `T` (32 bytes) | token key |
| `chorus/v1/file`, `chorus/v1/thumb` | a file key `F` | blob and thumbnail keys |

**Wraps.**

```
wrap AD   = "chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)
symmetric = base64url(nonce(12) ‖ AES-256-GCM(HKDF(S, "chorus/v1/wrap"), nonce, secret, wrap AD))   80 chars for 32 bytes
ECIES     = base64url(E(65, uncompressed) ‖ nonce(12) ‖ AES-256-GCM(K, nonce, secret, wrap AD))   167 chars for 32 bytes
            K = HKDF-SHA256(ikm = ECDH(e, Q).x, salt = E ‖ Q (both uncompressed), info = "chorus/v1/ecies")
            e: a fresh ephemeral P-256 key from the passed-in randomness; Q: the recipient's public key
```

"Wrapped under" a derived key (the link key, `Krec`, `Kf`, a token key) means the symmetric wrap
with that key as `S`.

`what` is the kid of the wrapped secret (`x:<epoch>` for an exchange private key, `share:<rid>:<x>`
for a share, `env` for an envelope's content key, `recovery:<rid>` for a recovery private key);
`to` is the recipient as in §4.8 (`device:<id>`, `account:<id>/<kid>`, `key:<kid>`,
`recovery:<rid>`, `token:<id>`, `link`, `code`, `shares`); `context` is empty except for an
envelope's content key (its `scope|table|row|path`) and an item key (`post:<id>`).

**The recovery code.** 16 random bytes `s`, check = SHA-256(`"chorus-recovery/1"` ‖ s)[0..4],
Crockford base32 of the 20 bytes: 32 characters shown as `XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`
(and a QR on the printable page). Decoding ignores case, spaces and hyphens and reads I/L as 1
and O as 0; a wrong check says "That code has a typo" before anything is tried.

**Shamir.** GF(2⁸) with the polynomial 0x11b, byte by byte over the 32 bytes of `Kf`, x = 1…n,
coefficients from the passed-in randomness, Lagrange at 0 to combine. In core, about sixty lines,
no dependency.

### 4.10 Where devices keep keys

- **Web**: the seal key as a non-extractable ECDH CryptoKey beside the device key. For every key
  id the keyring learns, two non-extractable AES-GCM CryptoKeys (seal, wrap) derived from the
  secret, in an IndexedDB store `keys` that the service worker can read (§6.2). Raw secrets exist
  only in memory, when the device wraps one to someone; it gets them back by opening the record
  that carries them (a `ring` copy, a grant). Protection at rest is the browser profile's, as for
  the device key today (open point 12).
- **Android**: the seal key's PKCS#8 wrapped by the Keystore AES key (§4.1); the keyring (key id,
  role, secret) as a table in the SQLCipher database, protected like the replica.
- Both erase every key with the copy when signed out (D-152): the IndexedDB stores, the Keystore
  entries, the table.
- The keyring is a cache: everything in it can be rebuilt from the root and the log.

---

## 5. Flows

### 5.1 The first upgraded device turns encryption on

1. Device D (with `seal1`, §9.1) registers its seal key if it hasn't (`PUT /devices/seal-key`).
2. D shows "Seal your account": what it means (§1.4) and that a recovery key is required.
3. D draws `RK₁`, `X₁`, the recovery code and the code key pair; shows the code and a printable
   page; the person types back two groups D picks. Until then nothing is written and the account
   stays plain.
4. D pushes, in order, one batch: `key.recovery {kind: code}`, `key.root {epoch: 1, reason:
   setup}`, `key.wrap` of `RK₁` to the code key and to D, `key.device` for D,
   `key.audience {family: open}`.
5. The server, accepting the first `key.root`, sets `account.sealed_at` and `needs = [seal1]`
   (§9.1).
6. D's repair: internal space epoch 1 with a grant to the account; audience families that have
   members, the card key and grants to whoever has an exchange key; cards for every subject
   delivered to someone; spaces whose members are all ready (§9.2).
7. The account's other devices that already have `seal1` show "Approve this device on your
   other device" and an 8-digit code from SHA-256(`"chorus-approve/1"` ‖ device id ‖ seal key).
   D lists them with their codes; the person approves the one whose code matches, and D writes
   its `key.device` and a root wrap. Devices without `seal1` stay read-only until updated.

### 5.2 Link a device

1. D1 (holding the root) asks `POST /devices/invite {link, link_kid}`: `link` = `RKₑ` wrapped
   under `HKDF(L, "chorus/v1/link")` for a fresh 16-byte `L`; `link_kid` = `kid(RKₑ)`.
2. The server stores the invite and the wrap in `device_link`, which it can't open, and answers
   as now (code, url, `qr_svg`).
3. D1 shows the QR for `url#k=<base64url L>` (Chorus Home: `#pin=…&k=…`). The fragment never
   reaches the server, so the server's `qr_svg` can't hold it: D1 draws this QR itself. The QR
   encoder (`chorus-server/src/qr.rs`: byte mode, level M, versions 1–10, no dependency) moves
   into `chorus-core` and is exported to wasm and UniFFI; `qr_svg` stays for older clients.
   Pasting the link means pasting all of it.
4. D2 scans or pastes it, makes its device and seal keys, `POST /auth/redeem` → 201 with `link`
   and `link_kid`. D1 need not be online.
5. D2 opens `RKₑ` with `L`, checks its kid, syncs its account scope and opens the rest; writes
   `key.device` for itself and a root wrap to itself.
6. A rotation between steps 1 and 4 deletes the stored link (§4.8); D2 enrols without keys and
   is told "That link expired; make a new one, or approve this device from another one" (§5.1
   step 7).

### 5.3 A new follower or friend gets an audience key

1. B asks to follow (`POST /follows`); A's device accepts (`follow.accept`, maybe `bucket.assign`).
2. A's device (that one, else the next of A's devices online) runs its repair: B is now in
   `followers` (and `friends` if A follows B; and the bucket). It reads B's exchange key (§4.7)
   and writes `key.grant` of each family's current epoch to it. When A starts following B, the
   same for `following` (and `friends`).
3. The server checks B is in each family and delivers the grants to B as `key` views, with A's
   `key.audience` records for those families (their `prev` links) and the card key's
   key-addressed grants.
4. B's devices open the grants with `X_B`, walk `prev` for older epochs, open the card key, and
   now open the cards, posts and profile parts the server sends them.
5. B without an exchange key (not sealed yet) gets no grant; B's device shows "@a's posts are
   sealed; set up encryption to read them".

### 5.4 A follower is removed or moves between buckets

1. Removal (either side ends the follow, or a block): the server stops sending at once and sends
   null views for what B may no longer see.
2. A's next device writes new epochs of `followers`, of `friends` if B was one, and of each bucket
   B was in, each with `prev`; grants to the remaining members; a new card-key epoch, its grants,
   and every audience card resealed under it.
3. A move from bucket b1 to b2 (D-115): a new epoch of b1 with grants to who remains; a grant of
   b2's current epoch to B (older ones through `prev`). B still follows, so the card key stays.
4. Pending reveals are re-planned by the server as today (D-115); ceilings and prefs change no key.

### 5.5 Joining and leaving a space

1. Join: the inviting device calls `POST /spaces/{id}/members` (the server writes `space.join`,
   D-160). Its repair then: for a joiner with `history`, grants of every epoch it holds; for one
   without, a new epoch (`reason: join`) granted to every present member, the joiner included.
2. Every member account's devices, seeing a new epoch, wrap their own space card key under it.
3. A joiner without an exchange key gets nothing; its devices show "Set up encryption to read
   this chat". Everyone else's chat shows nothing new.
4. Leave or removal: the server stops sending at once; the next member device with the current
   epoch writes a new one (`reason: leave`) granted to who remains; each member account starts a
   new epoch of its own space card key and reseals its cards there.
5. `history` granted later: a device holding the older epochs grants them.

### 5.6 Signing a device out (D-152)

1. D1 calls `POST /devices/{id}/revoke`; the server ends D3's sessions as now.
2. D1 rotates: `RKₑ₊₁`, `Xₑ₊₁`, `key.root {reason: signout, prev}`, root wraps to the remaining
   certified devices, both recovery keys and live content tokens, new certificates; the server
   drops unused link invites.
3. D1 starts new epochs of every audience family with members, the card keys, and every space
   the account is in (`reason: signout`), with their grants. `P` changes with the root.
4. Other accounts see the new epoch's reason and their repairs rotate the families and spaces the
   account is in (open point 8).
5. D3 learns it was signed out at renewal and erases its copy, keys included, at `wipe_at`
   (D-152). If D1 stops part-way, any remaining device finishes: a sign-out newer than the
   current root is due.

### 5.7 Recovery with the code

1. A device gets into the account without keys: an admin device invite
   (`scripts/invite.ps1 -Kind device -Account <id>`), or a Link whose secret was lost.
2. It syncs the account scope and shows "Restore your keys" (code or friends).
3. The code → `Krec` → the code key's private half → every `key.wrap` to `recovery:<rid>` →
   every root → `prev` links → everything.
4. It certifies itself and wraps the root to itself.
5. It asks "Sign out your other devices?" (on by default after an admin invite, when they are
   presumably lost); yes runs §5.6 with `reason: recovery`.

### 5.8 Recovery with friends (default any 2 of 3)

Setting up:

1. On a device holding the root, the person picks three accounts that follow or are followed by
   them and have exchange keys (the threshold can be changed, Advanced).
2. The device draws `Kf` and the share key pair; writes `key.recovery {kind: shares,
   threshold: 2, holders: [B, C, E]}` and a root wrap to the share key.
3. Splits `Kf` into three shares; `key.share {rid, to: account:B/<kid>, x: 1, c}` and so on. Each
   holder's devices get theirs as a `key` view and show "You hold a recovery share for @a".

Recovering:

4. A's new keyless device N: `POST /recovery/requests {seal_key}` → the server stores
   `recovery_request (id, account, device, seal_key, created_at, expires_at = +7 days)` and
   notifies each holder (kind `recovery`, naming A's plain handle).
5. N shows an 8-digit code from SHA-256(`"chorus-recovery-request/1"` ‖ request id ‖ seal key);
   each holder's device shows the same code with "Only approve if @a asked you themselves. Call
   them and compare this code."
6. A holder approves: its device opens its share with its exchange key and wraps `(x, y)` to N's
   seal key (ECIES), `POST /recovery/requests/{id}/release {c}`.
7. N reads `GET /recovery/requests/{id}`; with two releases it combines `Kf`, opens the share
   key's private half, and goes on as §5.7 step 3. Then `DELETE /recovery/requests/{id}`, and §5.7
   step 5; it offers a fresh split.

The server holds the shares (each sealed to its holder), the requests and the releases (each
sealed to the new device). None of it opens anything. The operator can make a device in A's
account and ask; the code comparison is what stops it, and the screen says so.

### 5.9 Every device lost, no code, no friends

1. An admin device invite → a keyless device N.
2. N offers "Start over". It says plainly that this account's private content, its posts and its
   profile, as sealed so far, stay unreadable to it for good.
3. N writes `key.root {reason: reset, prev: null}` with a new exchange key, makes a new recovery
   code (required), new epochs everywhere, and signs every old device out.
4. Other accounts see the reset ("@a started over with new keys", §4.7); their repairs grant
   their audience keys and space epochs again, by the usual rules, so A gets its shared chats
   back as far as `history` allows and reads its friends' content again.
5. A's old ciphertext stays stored (never deleted), shown to A as "Sealed with keys this account
   no longer has". Followers holding A's old audience keys can still read A's old posts. The
   operator can't help.

---

## 6. What moves to the devices

### 6.1 Search

Local only: the web's word index (`web/src/lib/search.ts`, D-114) and Android's FTS run over the
opened replica and the views the device keeps (friends' posts included, §6.3). `GET
/search/messages` and `GET /search/posts` keep answering for plain data until E6 drops
`message_fts`/`post_fts`; then they answer `410 gone`. Saved (bookmarks) and "Clear chat"
(`chat_hidden:*`) become device filters. A windowed web tab (D-075) searches its window; older
history pages in over REST as now and is searched as it arrives.

### 6.2 Notification text

Rows (`notification.payload`) and pushes carry ids, plain account details (`{id, handle,
display_name}`) and copies of envelopes the server already holds; devices write the words with
core templates. `notifier::describe` moves into `chorus_core::notify` (fixtures
`fixtures/notify/describe.json`).

| Kind | Payload |
| --- | --- |
| `message`, `dm`, `mention`, `reply`, `member_dm`, `handover` | `{t, kind, scope, channel_id, message_id, account, authors: [ids], cards, chat: {channel, space}, text, reply_as?, from_device?}` |
| `switch` (follower) | `{t, target: account, front_id, view: [ids, levels], arrived: [ids], left: [ids], at, cards}` |
| `post`, `post_reply` | `{t, kind, post_id, account, authors, cards, keys (the post's wraps), text}` |
| `own_switch`, `poll_nudge`, `follow`, `recovery` | ids only; own-account ones render from the replica |

`account` is `{id, handle, display_name}`; `text` is the item's `text` envelope (or null);
`chat` the channel's and space's `name` envelopes; `cards` `{subject id: card envelope}` for the
authors or the subjects shown, copied from the `card` table (the space card where there is one,
else the audience card), each only if the recipient is in that card's delivery set (§4.5).

- **Android** (FCM, UnifiedPush, the 5-minute check, D-096): the app process opens the envelopes
  with its keyring and the cards in its views. Before the first unlock after a reboot (its files
  are not readable yet) it shows "New message from @stars" or "@stars switched".
- **Web push**: the page keeps, per key id, a non-extractable AES-GCM CryptoKey for sealing and
  one for wrapping in an IndexedDB store `keys`, written whenever the keyring learns a key. The
  service worker (plain JS, no wasm) reads that store, builds the associated data (40 lines of
  JS, run on `fixtures/crypto/ad.json`), opens `text` and the cards it needs, and runs a small
  JS copy of the switch sentence (run on `fixtures/notify/describe.json`). Missing a key, it
  shows the account's display name or handle with a generic line ("New message", "Switched",
  "New post"), never anything it couldn't read.
- A payload over the push limit (3000 bytes, FCM 2700) drops `text`; the device fetches the item
  (`GET /messages/{id}`, sealed) and opens it.
- The inbox (`GET /notifications`) renders the same way.

### 6.3 Other accounts' profiles, directories, front names and posts

SYNC §4.3 views, built at last. The server pushes privacy-filtered rows with sealed fields over
the socket (`{"t":"views", "records": [...], "to": view_seq}`), the device stores them, a null
row evicts. Kinds: `member` (a profile: only the parts the viewer may see, as `profiles.rs`
decides now), `card`, `post` (with revisions and `keys`), `relationship`, `list`, `feed`,
`field_def`, `front` (`follower_front_view`), `key` (grants, shares and the `key.audience`
records of the viewer's families), `follow` (follows where the viewer is the follower, which
its own scope doesn't hold), `account` (handle, display name, avatar, kind, exchange keys).
`view_log(account_id, view_seq, kind, id)` and regeneration on demand, as §4.3 sketched. REST
reads (`/accounts/{id}/members`, `/posts`, `/follows/{id}/view`…) keep their shapes with sealed
fields for older code paths and tokens. Friends' posts are kept offline at last.

### 6.4 Follower front names

The view stays ids and levels; names, glyphs and avatars come from cards; a state is the
`value.sealed` envelope the server copied into the entry when the change was queued, so it still
shows only at a reveal (NOTIFICATIONS §5 rule 10). A rename shows in a follower's current view at
once instead of at the next reveal; a name reveals nothing about fronting.

### 6.5 Default handles (D-126)

The owning account's devices compute every member's default with `chorus_core::handles` (they
see every name, so collisions resolve as D-126 says) and put the shown handle in the member's
cards. Viewers read it from the card; typed `@handle`s resolve on the viewer's device from cards,
claimed ones also on the server. The server knows only claims and account handles.

### 6.6 Post previews and edit history (D-107)

Previews already are a device job (`post-preview.ts`). History: `post_revision_diff` stores each
revision's envelopes whole; `GET /posts/{id}/revisions` and the `post` view send them; the device
opens and diffs (core `revisions`). Message revisions the same.

### 6.7 Saved feeds

`query_ast` keeps its shape; operands that are words (free text, `tag:`, `mood:`) are envelopes,
names are resolved to ids when the feed is saved (`from:@kai` → the member id, `from:list:"close
friends"` → the list id). The server evaluates with three values: a sealed leaf is *unknown*,
`and`/`or`/`not` propagate unknown, and it keeps an item that is true or unknown. `fronting:`
(D-069) still runs on the server under the reader's ceiling. The device then evaluates the whole
AST on the opened items. `has:` is evaluated on the device.

### 6.8 Exports

CSV, JSONL, the SQLite copy and PluralSpec are built on a device from its opened full replica
(core and client code; the CSV shapes of `exports::CSV_NAMES`). The server's `GET /exports/*`
answer `409 sealed` for a sealed account except `ops.jsonl` and the export bundle (D-068), which
become the **sealed archive**: the account's ops and files as stored, openable with its keys,
which is what moving servers needs.

### 6.9 API tokens, webhooks, SSE (D-019)

- Their bodies keep structure plain and content as envelopes.
- A token created with **content access** (Advanced) gets a second, key part `T` shown once with
  it (`chorusk_<base64url T>`), never sent to the server. The account's root is wrapped to
  `token:<id>` under `HKDF(T, "chorus/v1/token")` and to each later root; revoking the token is a
  rotation (`reason: token`). Such a token reads like a device: its scopes limit what the server
  sends it, not what its key could open.
- **The helper**: `chorus-open`, a small Rust binary on `chorus-core` with `seal`
  (`crates/chorus-helper`), reads a webhook body, SSE event or REST answer on stdin and prints it
  opened, given `CHORUS_TOKEN` and `CHORUS_TOKEN_KEY`.
- The OBS overlay (`/overlay/front?token=…#k=<T>`) opens names in the page with WebCrypto.
- Token writes are made by the server (API §2.3): a `write:front` token on a sealed account may
  write plain fields only (`note` refused `must_seal`).

---

## 7. What the server still does

| Job | Reads (plain) |
| --- | --- |
| Ownership at ingest (D-119, D-123) | op scopes and entity ids, payload ids (`member_id`, `field_id`, attachments, `profile_member_id`, relationship targets), `authors` |
| Permissions (`perms.rs`, D-047, D-133, D-160) | roles, overrides, `attachments` non-empty, `poll` present, `visibility` |
| Delivery (`visibility.rs`, SYNC §4.2) | scopes, channels, `visibility`, threads, `joined_at`, history |
| Delayed and fuzzed reveals (NOTIFICATIONS §2–§6) | front ops' structure, ceilings, buckets, `notify_policy`, prefs listed in §2.2 |
| Poll tallies, closes, nudges (D-086, D-136) | option ids, choices, times |
| Digests (SYNC §6.4) | op ids |
| Key records (§4.8) | their plain fields |
| Handles (D-126) | claims, account handles |
| Size limits | payload ≤ 256 KB; envelope shape and Padmé sizes; quotas (D-167) on ciphertext |
| Reseal (§9.4) | structural equality of old and new payloads |

**NOTIFICATIONS §5, rule by rule:**

1. `follower_front_view` still changes only at reveal; it now holds ids and copied state
   envelopes. Unchanged.
2. `displayed_since` is fuzzed as now.
3. View frames for F at reveal only: front views as now. The new views (cards, keys, profiles,
   posts) change on edits and membership changes, never on a switch: no device writes something
   another account receives as a consequence of a switch (a requirement on track I too), and card
   delivery doesn't read fronting. The property test `follower_surfaces_only_change_at_reveal_times`
   gains these view kinds as surfaces.
4. Stats and history from revealed intervals: unchanged.
5. No webhooks or raw ops for others: unchanged (tokens and the helper are own-account).
6. Chat as a side channel: unchanged; with member names off the server sends no space cards of
   that account's members, as it sends no author cards today.
7. Typing: unchanged; labels come from cards the device holds.
8. Read marks: unchanged.
9. Receipts: unchanged.
10. States: the copy is made when the change is queued and delivered at the reveal, sealed to the
    state's audience; the pref itself stays in the account scope.
11. Space fronts: ids at reveal; names from space cards.

One new, small side channel: a grant or epoch written by A's device shows another account that
one of A's devices was online then. It says nothing about fronting.

---

## 8. Validation

### 8.1 What moves

| Rule (`op::payload_shape` and helpers) | Server | Writer and every reader, after opening |
| --- | --- | --- |
| `text` is text, `entities`/`tags` lists | the envelope is well formed | yes |
| Entities and segments inside the text; headings only on posts, whole lines (`ranges`, `heading_problem`) | — | yes |
| Segments name authors | — | yes, and segment authors ⊆ `authors`, their union = `authors` |
| Mention entities | `mentions` ids are valid | the mention targets in `entities` = `mentions` |
| Poll (`poll::definition`) | option ids (2–20, unique, 1–16), `multiple`, `closes_at`; a sealed label per id | question and labels (1–200), one label per plain id |
| Handover (`handover::definition`) | `deliver`, checklist ids (1–30, unique) | texts 1–200, one per id |
| Member state (`member_state::shape_problem`) | `at`, `clear_on_leave`, `audience`; a member id the account owns | tags (≤ 8, 1–40), note (≤ 200) |
| `FIELD_RULES` | unchanged: every sealed field is NotNull or Json, which an envelope satisfies; no OneOf or Bool field is sealed | the plain value obeys them |
| Handles, emoji names, kinds, scopes, ids, permissions, sharing | unchanged | — |
| Sealing itself | §8.2 | — |

### 8.2 What the server adds

In a sealed scope, at ingest of a new op: every path `SEALED` lists for the kind is an envelope
(`must_seal`, retry: the device seals and sends again); each is well formed with a Padmé size; `k`
or each `w` key is the one its `KeyRule` asks for (the space's epoch, the author's `P` for a
non-public message, an item key of that post, the audience families of the field's audience, the
card key), and for new writes the **current** epoch of its family (`stale_key`, retry: the device
reseals pending ops under current keys and sends again, so an offline device can't seal under an
epoch a removed member holds). Restore pushes skip the epoch check (they are history). Posts:
`keys` covers the post's audience families. Ops into a plain scope must hold no envelope. The
server can't tell a ciphertext from garbage; it only stops a writer from sealing to the wrong
readers or to readers who left.

### 8.3 Readers

`seal::open(op, keyring)` then `seal::check(op)`:

- A key the device doesn't hold yet: the field reads as *locked* ("Can't be read yet"); the
  entity is re-projected when the key arrives.
- A tag that doesn't verify, bad padding or bad JSON, or a failed check: the record **fails**. It
  stays stored, its plain structure still projects (the server already did), its sealed fields
  read as null, the UI shows "This couldn't be shown" with the id, and Sync issues lists it.
- The check's rules are fixed per envelope version (`$s: 1`): a rule added later goes with
  `$s: 2`, so a later rule never hides something already stored (the reason `validate_new` is for
  new ops only).
- Core parsers of sealed fields accept an envelope where the value would be, as an opaque value:
  `front_history` and `front` (`note`), `text`, `poll`, `handover`, `member_state`, `feed`,
  `stage`, `revisions`, and the server's `project::message_rows`. The fuzzers
  (`ingest_fuzz.rs`, `payload_fuzz.rs`) generate envelopes for every sealed path.

---

## 9. Mixed mode and migration

### 9.1 The version gate

- `hello` gains `caps: ["seal1"]` (a device that can open and make envelopes v1). Track I's gate
  (plan §4.9) adds its own capability to the same list.
- The server keeps `account.needs` (`["seal1"]` from the first `key.root`) and, per sealed space,
  the same.
- A device without the capability, of a sealed account or in a sealed space: gets no op holding
  an envelope; its digests leave them out (the D-075 mechanism, `visibility::visible_digest_in`
  with one more rule), so no repair loop; its pushes into a sealed scope are refused
  `upgrade_required` (`retry: false`), which today's clients show in Sync issues with the
  message "Update Chorus to keep syncing this chat". Welcome adds `"read_only": "upgrade_required"`
  for clients that learn it.

### 9.2 Sealed and plain side by side (E3 to E6)

- Accounts turn sealing on one at a time (§5.1). A plain account works as now.
- A sealed account's audiences are sealed at once. Readers without keys (plain accounts, or not
  granted yet) see "Sealed: set up encryption to read this".
- A shared space or DM is sealed (its first epoch written) when every present member account is
  sealed, or when an owner or admin chooses Seal now (in a DM, either side). Until then it stays
  plain and its header says "Not sealed yet: waiting for @b". Once sealed, a plain member can't
  read new messages and its pushes there are refused `must_seal` (its device says to set up
  encryption). Internal spaces seal with their account.
- A sealed account reading a plain account's content: plain values in views, as now.
- Quoting or forwarding across: a snapshot is sealed for its destination; a plain account's
  device can't quote what it couldn't open (it quotes by id).

### 9.3 Turning it on for existing data

§5.1, then E6 seals the history. Between E3 and E6 an account's new writes are sealed and its
older ones plain.

### 9.4 Sealing in place (E6)

`POST /ops/{id}/seal {payload}` and `POST /ops/seal {ops: [{id, payload}]}` (≤ 500): the device
sends an op's payload with its sealed paths sealed.

- **Who**: a device session of the op's `account_id` (its author account; that includes
  server-written ops stamped with the account, such as default channel names), in a scope the
  account still has.
- **What is accepted**: the stored payload with each sealed path replaced by an envelope, plus
  the derived plain fields `mentions` and `keys`, and nothing else: every plain value byte for
  byte equal (`409 changed` otherwise). Envelope keys must be ones the scope has. The sealing
  device opens what it sealed and compares with its plain copy before sending, so a bad seal
  never replaces content.
- **Idempotent**: sealing an already sealed op with the same payload is `200`; with another,
  `409 already_sealed`.
- **Crash-safe**: one transaction per op: update `op.payload`, insert `op_reseal (n, op_id,
  scope)`, re-project the entity (`project::entity`), regenerate its revisions
  (`message_revision`, `post_revision_diff`), delete its FTS row, rewrite notification rows and
  follower or space front view entries that hold its plain text or names. `id`, `seq`, `hlc`,
  times and `status` never change, so digests don't.
- **Replicas**: `hello` gains `reseal` (the highest `op_reseal.n` applied); catch-up and live
  fan-out send `{"t":"resealed","scope":…,"ops":[{id, payload}],"to":n}` to whoever may read the
  op. A device replaces its stored wire copy and keeps its opened copy (they are the same text). A
  device that later receives a plain payload for an op it holds sealed (a restore from an older
  backup) keeps its sealed copy and seals it in place again.
- **History epochs for spaces**: before sealing a space's old messages, a device writes epochs
  with `reason: history` and `covers: {from, until}`, cut at every join without `history`
  (received times), grants each to the members entitled to that range (§4.4), and seals each old
  message under the epoch covering its `received_at`. Asides and members-only messages under the
  author's `P`. Account-scope history under the current keys; old posts get item keys.
- **The cold archive** (D-166, if G5 has landed): `GET /ops/unsealed?scope=&after=` lists the
  caller's plain ops in the live log and the archive; sealing writes to whichever holds the op.
- **Accounts that never come back** stay plain. `chorus-server seal-status` lists, per account,
  sealed or not, and plain ops left; spaces that stay plain because a member never set up are
  listed too.

### 9.5 Backups and the old plain ones

1. Before E6 runs on the live server: a backup, verified by restoring it into a scratch
   directory (G4's check), and a dry run of the whole seal on a copy of the live database (the
   owner approves the run, D-163).
2. After every returning account has sealed: a new backup, verified by a restore, and a scan of
   it (`chorus-server seal-status --scan`: no plain sealed-class value for a sealed account).
3. The owner runs `scripts/delete-plain-backups.sh` (written by the agent, never run by it): dry
   run by default, listing local snapshots and offsite objects older than that verified backup;
   `--yes` deletes them. Never-returning accounts' plain data stays in the live database and the
   backups after, as their own content.

---

## 10. Performance and size

| Budget (SPEC §9) | Effect | Measure in E1 |
| --- | --- | --- |
| Web opening JS ≤ 300 KB gz (D-116, D-156; 291 KB on 2026-11-13) | The seal glue (WebCrypto calls, envelope handling, keyring store) is in the opening script, estimated 6–10 KB gz; setup, Link, recovery and friends screens load on demand (`lazy-screens.ts`). Ciphers are WebCrypto, so no cipher code ships. | gz size of the glue; `verify.py`'s count |
| Wasm ≤ 500 KB gz (D-108) | Layouts only (classes, AD, padding, envelope parse, plan/finish, keys::due, base32, Shamir, file layout), no cipher crates (`seal` feature off for `chorus-wasm`), estimated 15–30 KB gz. | before/after |
| Android cold start ≤ 1 s | The front card renders from the projection (plaintext in SQLCipher); the keyring loads after the first frame. The `.so` grows by p256, aes-gcm, hkdf (estimated 150–250 KB per ABI). | cold start on the device; `.so` size |
| Send → rendered ≤ 50 ms; widget → switch ≤ 150 ms | Sealing is off the render path (§3.7); a switch without a note seals nothing. | unchanged tests |
| Reconnect with 5 000 queued ops ≤ 10 s | Outbox already sealed; incoming ops opened on arrival: native AES-GCM is fast, WebCrypto costs a call per field (estimated 0.05–0.2 ms). | opening 5 000 typical ops on web and Android |
| Server ingestion ≥ 2 000 ops/s; rebuild 1 M ops ≤ 60 s | No crypto on the server; bigger payloads to parse and write. | `perf.rs` and the G1 load run with a sealed corpus |
| Sync payload size | Per sealed field about 80 bytes of envelope, base64 adds a third, Padmé up to 12 %; ciphertext doesn't deflate. A short message's op is estimated at 2× on the wire, the server database at +60–100 % (payloads and rows both hold envelopes); devices keep the wire and opened copies. | a corpus (demo seed plus 10 000 generated messages, 2 000 posts, 500 members): op bytes, deflated frame bytes, `chorus.db` size, before and after |

Record the measurements in NOTES.md; if a budget fails, E1 says what to change before E2.

---

## 11. Phases

### 11.1 Done when

| Phase | Work | Done when |
| --- | --- | --- |
| **E1** Core | `chorus_core::seal` (classes, coordinates, AD, Padmé, envelope plan/finish/open/check) and `chorus_core::keys` (keyring, `due`, recovery code, Shamir, wraps, file layout); the `seal` feature with the ciphers (aes-gcm 0.10, hkdf 0.12, p256 0.14 `ecdh`+`pkcs8`; no new crate); wasm exports of the layouts; UniFFI exports of the whole; `web/src/lib/seal/` on WebCrypto; the SW's AD builder | Every vector in `fixtures/crypto/` passes on Rust, wasm in Node, UniFFI in the Android JVM tests and WebCrypto in vitest (the SW's JS on `ad.json`, `envelope.json`); the fuzzers generate envelopes and never fail a projection; §10's measurements are in NOTES |
| **E2** Root and devices | Seal keys, `key.root`, `key.wrap`, `key.device`, `key.recovery {code}`; Link with the fragment secret (the QR encoder moved into core); approving an existing device; setup with the code; restore with the code; sign-out rotation of the root; `caps` and the gate | On the emulator and the web against an isolated demo server: a second device links by QR and reads; with both signed out, a third restores with the code; a build without `seal1` gets no envelope and its push is refused; privacy_audit a32, a37 |
| **E3** Private data | `P`; the internal space's epochs with grants to the account itself (`key.space_epoch`, `key.space_grant`); private posts (item keys under `P`), asides, members-only messages, `mentions`, prefs, drafts, stages, front notes, the private names (§2.2), private profile parts, sort keys, sigils, proxy tags; **files** of everything sealed here; `must_seal`/`stale_key`; device-side exports; the server's exports refused for sealed data | A scan of the demo database after writing a private entry, aside, pref, note and photo on a sealed account finds no canary text and no plain file bytes; a device's export equals the server's export of the same data on a plain copy of the account (fixture); privacy_audit a38, a44 |
| **E4** Views and audiences | Views (§6.3); audience families, card keys, grants, `keys::due`; cards; posts' item keys; default handles from owning devices; feeds' three values; notifications rendered on devices (Android, web push, inbox) | privacy_audit a33–a35, a42, a46 and the extended reveal property test pass; a friend's profile and posts open offline; a follower's switch notification from a sealed account shows names on Android and in web push |
| **E5** Spaces | Space epochs (start, leave, join without history, sign-out), grants, space card keys, Seal now, guests, files in spaces | Two accounts chat on an isolated demo with the server holding only ciphertext (scan); a removed member's keys don't open a message written after; a joiner without `history` can't open earlier ciphertext of that epoch; privacy_audit a36; the chaos test (SYNC §9.3) runs with key ops and envelopes |
| **E6** Seal in place | `/ops/{id}/seal`, `/ops/seal`, `resealed` frames and cursor, history epochs, projections regenerated, FTS dropped, `seal-status`, the deletion script | On a copy of the live database: the run completes, the scan finds no plain content for sealed accounts and lists the rest; a backup taken after is restored and scanned; the owner runs the deletion; privacy_audit a39, a45 |
| **E7** Friends | `key.recovery {shares}`, `key.share`, requests and releases, the comparison code | A restore with 2 of 3 friends on a demo; releases open only on the new device; privacy_audit a41 |
| **E8** Tokens | Content tokens, `chorus-open`, the overlay fragment key, webhooks and SSE with envelopes | A webhook consumer reads a message through the helper; the overlay shows names; revoking the token rotates; privacy_audit a40, a43 |

### 11.2 Fixtures (`fixtures/crypto/`, `fixtures/keys/`, `fixtures/notify/`)

Each vector fixes its keys, nonces and ephemeral keys, so every platform must produce the same
bytes: `hkdf.json` (every label), `kid.json`, `ad.json`, `padme.json` (and its validity check),
`envelope.json` (direct: seal and open), `multi_envelope.json`, `wrap.json` (symmetric), `ecies.json`,
`file.json` (one-chunk and three-chunk, truncation and reordering refused), `recovery_code.json`
(encode, decode with typos, the check), `shamir.json` (split with fixed randomness, combine any
2 of 3, fail with 1), `classes.json` (for one op of every kind: which paths are sealed, by which
rule), `plan.json` (a sample op of each family through plan and finish), `check.json` (reader
rules: accepted and refused cases), `keys/due/*.json` (follow accepted, removed, bucket move,
join with and without history, leave, sign-out, reset, card delivery inputs), `notify/describe.json`.
They run in Rust (`chorus-core/tests/fixtures.rs`), wasm in Node and WebCrypto (`web` vitest),
UniFFI (Android JVM tests through the host DLL, NOTES), and the SW's JS.

### 11.3 privacy_audit cases to add

- a32 No root, exchange-private, audience or space secret is readable from the server's data:
  every one is wrapped (scan the key tables against the test's own keys).
- a33 Notification rows and push plaintexts for a sealed account hold no canary text.
- a34 Cards, key views, profiles and posts change for a follower only on edits and membership
  changes, never at a switch's real time (the reveal property test with them as surfaces).
- a35 Grants and cards reach only accounts in the family or entitled by §4.5; a removed follower
  gets no grant of the new epoch and a null for every card.
- a36 No space grant of an epoch before a no-history member's join; its device can't open that
  ciphertext.
- a37 A device without `seal1` receives no envelope and can't push into a sealed scope.
- a38 Plain content in a sealed scope is refused (`must_seal`); a new write under an old epoch
  is refused (`stale_key`).
- a39 Sealing in place: another account's op is 404; a changed plain field is 409; nothing
  readable is left in projections, revisions, FTS, notification rows or front views.
- a40 A token without content access gets no root wrap; a revoked token's key opens nothing
  written after.
- a41 Recovery shares reach only their holders; releases only the requesting device; a request
  for another account is refused.
- a42 With member names off in a space, no space card of that account's members reaches the
  other accounts there.
- a43 A token write can't carry a sealed-class field in plain.
- a44 A canary in a sealed op never reaches the server log, an error message or an ack.
- a45 After E6, the database and a backup taken after hold no canary for a sealed account.
- a46 Card delivery is the same whoever is fronting.

---

## 12. Decisions to record

Ready to paste into DECISIONS.md (Product or Architecture, after D-169):

| ID | Decision | Source |
| --- | --- | --- |
| D-170 | **Devices encrypt content; the operator cannot read it (owner, 2026-11-14 interview, R10; supersedes D-033's "no E2E").** Every payload field is plain or sealed (`docs/ENCRYPTION.md` §2, `op::SEALED`). Sealed: text, names, bios, notes, field values, labels, filenames and files. Plain: ids, kinds, scopes, times, flags, permissions, audiences, counts and claimed handles, so the server keeps enforcing every privacy rule. The operator still sees who talks to whom and when, sizes, and switch times against opaque member ids. Server search, server-written notification text and server exports move to the devices. The claim is "cannot read the database or the backups; reading would take an active, detectable change to a client" (wording in ENCRYPTION §1.4). **Amends** D-019 (D-179), D-107 (edit-history diffs on devices; previews already were), D-126 (default handles computed by the owning account's devices and shown through sealed cards; the server knows only claims and account handles), D-101 and D-114 (friends' profiles and posts come as synced views and are searched on the device). *The agent's proposal, for the owner to confirm:* also plain are reaction emoji (they key LWW sets), account display names and avatars (an account's public face), device names, the system's time zone (local-day statistics) and the keys of preferences. | Owner; claude-opus-5.5 (E0) |
| D-171 | **Recovery: a required recovery key, optional friends, no escrow (owner, 2026-11-14 interview, R10).** Encryption turns on only after the person has saved a recovery key; optionally a recovery secret is split among friends they choose, any 2 of 3 by default. With a working device, the key or enough approving friends, a new device gets everything back; with none of them the content is gone and the operator holds nothing that helps. *The agent's proposal, for the owner to confirm:* the key is 32 characters in eight groups with a printable page and must be typed back in part at setup; recovery keys are key pairs every new root is wrapped to, so signing devices out never changes them; a friend approves only after comparing an 8-digit code with the person, and the screen says the operator could otherwise ask in their name. | Owner; claude-opus-5.5 (E0) |
| D-172 | **Old history is sealed in place; the owner deletes the old plain backups (owner, 2026-11-14 interview, R10; amends D-053 and the append-only rule in AGENTS.md).** A device of the op's own account re-uploads each old op with its sealed fields sealed (`POST /ops/{id}/seal`, `POST /ops/seal`); the server replaces the stored payload once, keeping id, seq, HLC, times and every plain value, re-projects it, regenerates revisions, drops search rows and rewrites notification and front-view copies, and tells every replica (`resealed` frames with their own cursor). This is the one exception to "ops are never updated except status". A verified backup and a dry run on a copy come first; once every returning account is sealed and a later backup is verified by a restore, the owner runs the script that deletes older plain backups, local and offsite. Accounts that never come back stay plain and are listed. *Mechanics are the agent's proposal.* | Owner; claude-opus-5.5 (E0) |
| D-173 | **The envelope and its primitives (2026-11-15; the agent's proposal, for the owner to confirm).** AES-256-GCM. A sealed value is `{"$s":1,"k":<key id>,"n":<nonce>,"c":<ciphertext>}`, or with `w` (wraps of a fresh content key) for several audiences; 12-byte random nonces passed into `chorus-core`; associated data is scope, table, row key and field path (not the op id or kind, which projected rows and views don't carry); Padmé padding with a 32-byte floor, checked by the server; HKDF-SHA256 with `chorus/v1/…` labels; base64url. Files are chunked (64 KiB, counter and last flag) under a per-file key; the blob hash is the ciphertext's, so dedup across accounts ends. `chorus-core` always has the layouts and gets the ciphers behind a `seal` feature (aes-gcm 0.10, hkdf 0.12, p256 0.14, already pinned for the server), used by the server's tests, UniFFI and the helper; the web uses WebCrypto. In a sealed scope every sealed field is always an envelope (`must_seal`); "everyone here" is sealed under the account's open key, published plain, which keeps it readable by all as before. | Spec (claude-opus-5.5, E0) |
| D-174 | **A second key on every device, for sealing (2026-11-15; the agent's proposal, for the owner to confirm).** The device key is sign-only on both clients (Android `PURPOSE_SIGN` with no key agreement below API 31 while minSdk is 29; a WebCrypto ECDSA key can't derive), so each device also makes a P-256 ECDH seal key: non-extractable in IndexedDB on the web, a software key wrapped by a Keystore AES key on Android (as `DatabaseKey`). It is registered with a signature by the device key, and the account's devices trust it only with a certificate made under the root (`key.device`), so a device the server adds receives no keys. Existing devices of a newly sealed account are approved from the sealing device by comparing a code. | Spec (claude-opus-5.5, E0) |
| D-175 | **The key tree and its epochs (2026-11-15; the agent's proposal, for the owner to confirm; amends D-152 and D-153).** Per account: root keys in epochs, linked backwards and wrapped to each certified device, both recovery keys and content tokens; the account-private and keyring keys derived from the root; an exchange key pair per root epoch that other accounts wrap to; audience keys per family (followers, friends, following, each bucket; a new epoch when an account leaves the family; linked backwards, so new members read older content as today); card keys. A new root epoch at device sign-out (D-152 now also rotates every audience and space key the account holds) or token revoke. Per space: epoch keys granted to each entitled member account, with no backward links; a new epoch when someone leaves, when someone joins without `history` (D-133, so the keys agree with the history rule) or when a member signs a device out; the server refuses a grant the history rule doesn't allow. Per post an item key; per file a file key. Link a device carries a one-time secret in the URL fragment that opens the root (D-153); a rotation voids unused links. Key records are ops (`key.root`, `key.wrap`, `key.device`, `key.recovery`, `key.audience`, `key.grant`, `key.share`, `card.set`, `key.space_epoch`, `key.space_grant`), validated from plain fields; the server keeps the first of two epochs with one number; every device writes what one core rule (`keys::due`) says is due. | Spec (claude-opus-5.5, E0) |
| D-176 | **Views are built, and names travel in cards (2026-11-15; the agent's proposal, for the owner to confirm; closes D-086's note on SYNC §4.3; amends D-101's "on demand, never synced").** Other accounts' profiles, member directories, posts with their revisions, relationships, lists, feeds, follower front views, key grants and cards reach devices as privacy-filtered view records over the socket with a `view_seq` cursor, kept offline and evicted by a null record. Names shown across audiences (members' shown names, glyphs and shown handles, groups, states, fronts, layers, relationship types, field names, the system's name and tag) come from cards sealed under the account's card key (wrapped to its audience keys) or its card key for a space (wrapped to that space's epoch). The server delivers a card only where today's rules already show that name, and never by fronting; a rename shows in a follower's current view at once. | Spec (claude-opus-5.5, E0) |
| D-177 | **Notifications are written on the device (2026-11-15; the agent's proposal, for the owner to confirm; amends NOTIFICATIONS §1 "the rendered notification", D-147, D-151, D-159, D-162).** Notification rows and pushes carry ids, plain account details and copies of envelopes the server already stores (a message's text, a post's key wraps and text, a member state copied when its reveal is queued); devices write the words with core's templates (`notify::describe` moves into core). The web service worker opens them with non-extractable keys the page keeps in IndexedDB and, when it can't, shows the account's display name or handle with a generic line. A member state's custom state names are resolved by the writing device into its sealed part. | Spec (claude-opus-5.5, E0) |
| D-178 | **The version gate and mixed mode (2026-11-15; the agent's proposal, for the owner to confirm; shared with track I's gate, plan §4.9).** A device states what it can read in `hello.caps` (`seal1`), because `hello.core` is the workspace version on every build and no client acts on `core_min`. A device without it gets no op holding an envelope (its digests leave them out, as D-075 does for windows) and its pushes into a sealed scope are refused `upgrade_required`. Accounts seal one at a time; a sealed account's audiences are sealed at once; a shared space or DM is sealed when every present member account is sealed, or when an owner or admin (in a DM, either side) chooses Seal now; plain members of a sealed space can't read new messages until they set up. Stale epochs are refused `stale_key` and resealed by the device. | Spec (claude-opus-5.5, E0) |
| D-179 | **Tokens, webhooks and SSE under sealing (2026-11-15; the agent's proposal, for the owner to confirm; amends D-019).** Their bodies keep structure plain and content sealed. A token made with content access gets a key part shown once and never sent to the server; the account's root is wrapped to it, so it reads like a device and is rotated out like one when revoked. A helper built on the core (`chorus-open`) opens webhook bodies, SSE events and REST answers; the OBS overlay takes its key in the URL fragment. Token writes, made by the server, may set plain fields only. | Spec (claude-opus-5.5, E0) |

Docs each phase updates: DATA_MODEL §2–§4 (classes, new kinds and tables, `mentions`, `keys`),
SYNC §1 invariant 4, §4.2, §4.3, §6.2 (`caps`, `reseal`, `resealed`, views), §7.3, §8, §9.1,
API (§2 seal keys and links, keys, recovery, seal endpoints, exports, tokens), NOTIFICATIONS §1,
§5, §7 (payloads), CLIENTS (keyring storage, setup, recovery screens), OPS (seal-status, backups),
SPEC (§1 exclusions: E2E no longer excluded), README (§1.4).

---

## 13. Open points

Each with the default this design uses until the owner says otherwise.

1. **Reaction emoji** stay plain (§2.3). Alternative: keyed tags per scope, at the cost of
   reworking post reactions across accounts.
2. **Account display name and avatar** stay plain. Alternative: seal them under the card key and
   show `@handle` to strangers.
3. **Device names** stay plain; the rename field says the operator sees it.
4. **When a shared space seals**: when every member is ready, or Seal now (§9.2). Alternative:
   seal at once and lock out members who haven't set up.
5. **Guests of an internal channel** hold the whole internal space's key. Alternative: a key per
   channel shared with guests.
6. **Content tokens hold the root** (§6.9). Alternative: narrower keys per scope, at the cost of
   separate rotation.
7. **The recovery key** is 32 base32 characters. Alternative: a word list (about 6 KB gz more in
   the lazy setup screen).
8. **Another account's sign-out rotates our keys** that account holds (§4.3, §4.4). Alternative:
   rotate only on removals; cheaper, but a stolen, signed-out phone plus a leaked backup could
   read what we write afterwards.
9. **Checking other accounts' keys**: trust on first use, a notice on unexplained changes and a
   fingerprint in Advanced. Alternative: a QR comparison in person for every friend.
10. **Preference keys** that embed ids stay visible. Alternative: keyed tags.
11. **The time zone** stays plain. Alternative: devices compute local days and the server stores
    UTC only.
12. **Web keys at rest** have the browser profile's protection, as the device key has today. No
    passphrase. Alternative: an unlock passphrase on the web.
13. **Message text in pushes** is shown, as today, now sealed end to end. Alternative: never put
    text in a push.
14. **"Start over" after total loss** keeps the account, its follows and its spaces (§5.9).
15. **Who may hold a recovery share**: an account that follows or is followed by the person.
16. **Client trust**: the in-app Android update and the web app come from the server (D-060).
    Proposed: Settings › About shows the running build's hash beside the published release's,
    and the Android app can be told to accept only release-signed updates (D-072).
17. **Per-member sealing** (D-021's member PIN, board L5) is not part of this: sealing is per
    account; L5 can later add a key per member under the account's.
18. **Track I and F**: identity records follow §2 from their first version (plan §1); federation
    (F4) moves ciphertext and grants between servers, so remote operators see what ours does.
