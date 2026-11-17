# Chorus — encryption on the devices (track E)

The design for R10 (`docs/DECISIONS_REVISIT.md`), turned from `docs/handoff/revisit-plan.md` §3
into something to build. Phase E0; written 2026-11-15 by claude-opus-5.5 from the code at
`cfbd946`. Its decisions are D-170 to D-179 in DECISIONS.md (§12).

Revised 2026-11-15 for its first review (board row E0b): what the review found, what was checked
and the section that now closes each finding are in `docs/handoff/encryption-review-triage.md`.
The revision's decisions are D-220 to D-232; D-170 to D-179 are amended where they changed.
Revised again 2026-11-16 for two independent reviews of that revision (round 2: A1 to A19, B1 to
B11), triaged in the same file; its decisions start at D-233, and earlier ones are amended in place.

The design is signed off in stages, each before its build (`docs/handoff/encryption-review-triage.md`,
"Round 3's re-review, and the change of plan"). Build only from a stage that is signed off.

| Stage | Sections | Build | Status |
| --- | --- | --- | --- |
| 1. Roots, devices, recovery with the code, account-private data | §3, §4.1, §4.2, §4.8 (rows `key.root`, `key.wrap`, `key.device`, `key.recovery`; "Who writes what" for roots; "Epochs go alone"), §4.9, §4.10, §4.11's "Root recipients", §5.1, §5.2, §5.6 steps 1, 2 and 6, §5.7, §5.9 steps 1 to 3, §8.2 for `P`, §9.1, §9.2 for the account's own scope | E2, E3 | Signed off 2026-11-18 (round 16; Astra's final re-check found one ordering point, absorbing legacy entries needs `VK`, fixed by the orchestrator: absorption moves to right after unlock) |
| 2. Audiences and whose word counts in an account | §4.3, §4.5, §4.6, §4.7, §4.11's account half, §5.3, §5.4, §6.2 to §6.5 | E4 | Not signed off, see triage |
| 3. Spaces | §4.4, §4.11's space half, §5.5, §5.6 steps 3 to 5 | E5 | Not signed off, see triage |
| 4. Sealing in place, friends, tokens | §9.3 to §9.5, §5.8, §6.9 | E6, E7, E8 | Not signed off, see triage |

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
| **The operator** (runs the server; has the database, backups, logs, the admin CLI; ships the web app and the Android in-app update, D-060) | See all metadata (§1.2). Withhold, delay or replay ops and views (availability, and an older value of a field). Show a device an older state of its account's records or of a chat's keys, such as a removal, a restatement, a checkpoint or a rotation withheld (freshness): the design does not prevent it (§4.11). Between rotations that includes hiding a newer narrowing of an audience from a device, which then goes on sealing new edits for the older, wider one; after a rotation only restated values count, and a hidden restatement leaves "Only us" (§4.11). Make invites and a device in any account (it gets no keys). Hand a device a false key for an account it has not exchanged keys with before (trust on first use, §4.7), and so read what that device then shares with that account; comparing fingerprints shows it. At the moment an account or a chat is first sealed, choose who is in its follower, bucket and member lists, who then get keys like the others; the lists show it (§4.11). Tell a device that has never held its account's keys, or a new one that hasn't yet synced a chat's checkpoint, that the chat is plain, and a brand-new device enrolled by an admin invite that the whole account is not sealed yet (§9.2). Show any device a chat as a new invitation from an account the operator made, which the person sees named and must open before anything there is opened or sealed (§4.11). Answer a device's key change `applied` without keeping it, or show the device its own record back: the device then holds a root no other device has, which discloses nothing, and keeps the previous recovery code until another device of the account has built on the new root (§4.2). Withhold the outcome of a device's key change for as long as it likes, and with it every other key change on that device, an urgent sign-out of a stolen device included; another device of the account can make that change meanwhile (§4.2). With a device that was signed out or a member that was removed: the next row. Ship a changed web app or APK (the row after). | Read sealed values in the database, backups, logs, push payloads or exports. Recover anyone's content. Otherwise than the column beside says, make a device, recovery key, token, follower, bucket member or space member that receives keys, or a key that devices then seal with: every record that decides a grant is authenticated by the account or by the space's members (§4.11). |
| **A database or backup thief** | Everything the operator can see at rest. Offsite copies are also wrapped with the owner's `age` key (D-165). | Read sealed values or files. |
| **A network observer** | Timing and sizes. Push services (Google, Mozilla, Apple, ntfy) see timing and size of RFC 8291 records (D-061). | Read anything: TLS to the server, RFC 8291 to push services, and the inner payload is sealed again. |
| **Whoever controls a client build** (the operator for the web app, served on every load; whoever signs the in-app Android update, installed silently on Android 12+, D-060) | Once a device runs the changed build: take its keys, and so read everything its account can open, history included. | Read accounts none of whose devices ran it. Change a phone that installed the release-signed APK from GitHub (D-072): it refuses an update signed with another key. |
| **Other accounts** (followers, co-members) | Read what they are given, as today, and keep it. A removed member keeps what it already had. A later member of an audience, given old ciphertext by the operator, can open what was sealed for that audience before it joined, items since narrowed or deleted included (§4.3). A guest of one internal channel holds the key of the whole internal space (§4.4, open point 5). With the operator's help, a member of a space can make a sealed message read as another member's to the rest (they share its key). | Read content written after their removal (new epochs), or before they joined a space without `history` (join epochs). |
| **A signed-out or stolen device** | Read its local copy while it is unlocked (SQLCipher on Android, as today; on the web every stored value is in the passphrase-protected vault, and a stolen profile without the passphrase gives only the metadata §4.10 lists). Until another device rotates, decrypt new ciphertext if someone gives it some; with the operator hiding the rotation from other accounts, act as its account toward them until they learn of it (§4.7). With the operator, against a device that hasn't been shown the rotation: write ops under the root it held, which such a device still counts (§4.11); on a chat's epoch that was current at its sign-out, sign a fork or a grant, which misleads only a device that hasn't accepted the true successor (§4.7, §4.11); show a device that holds the old root and hasn't adopted the new one (one offline at the sign-out, or the device signing out, whose push the operator answers as lost) a false next root, under which it seals the account's private data until the server shows it any genuine root it can't place on that chain; it then stops and asks to be approved, so this lasts exactly as long as the operator withholds every genuine root of the account from that device, which nothing bounds (§5.6 step 6); in the same way make the device that signed it out record that sign-out, and a new recovery code made with it, as not done though the real chain carries them, so the person is told to throw that code away: the approval that ends it says the code is in use after all, but a paper already thrown away is gone (§4.2); and give a device recovering the account a forged continuation, unless a new recovery code was made at the sign-out (§5.6 step 6, §5.7). A removed member, with the operator, can do the same in a chat for a device new to its account. | Fetch anything: its session is gone at once (D-152). Write anything that counts on a device that has adopted the rotation, whatever date it carries. |
| **Recovery friends** | Any 2 of them (the threshold) together can recover the account's keys, by design. | Fewer than the threshold learn nothing (Shamir). One dishonest friend, even with the operator, knows only the code read to it, which no other friend's device accepts (§4.9). |

### 1.2 What stays visible

Account ids, handles, display names and avatars (an account's public face, §2.3); member,
group, front, layer, state, channel, space, post and message ids; who is in which space and
channel, roles and permissions; follows, buckets each follower is in (not bucket names), the
members each key epoch lists (§4.8), ceilings and notification preferences; **when** everything
happened (op times, HLCs, received times); which member ids wrote, reacted (with which emoji),
voted and for which option (`poll.vote` is plain; tallies count it) and were mentioned; reply,
quote, forward and thread structure; that an item has a poll, a handover, a content warning or
attachments, and their number and sizes (padded, §3.4); every switch's time, layers and subjects
as ids, and when followers see it; claimed handles, which name the members that hold them; the
name of any member that appears in something for everyone here (a post's `author_cards`, a
profile part for everyone), which ties that member's id to a name in every switch and message;
which member is the account's own (`is_self`), group kinds and the subsystem tree (`kind`,
`parent_id`), spoiler flags, and which messages were written offline; custom emoji; the
device names and platforms; push endpoints; IP addresses in the proxy logs;
when key records change (who joined, left or signed a device out) and when a device asks to be
approved or someone asks for a recovery. Anything with the audience "everyone on this server" is
readable by the operator, who can make an account.

### 1.3 The claim

"What your devices seal, they seal for the people they have authenticated, and the operator
cannot read it in the database, the backups, the logs, push payloads or exports. Every way the
operator could still come to read it is an active step against particular devices, not a quiet
look at stored data."

On the web, everything the app stores is encrypted under the person's unlock passphrase: the
keys, the session, the opened copy and its snapshot, drafts and cached files (§4.10, D-344). A
stolen browser profile gives metadata only unless the passphrase is guessed offline, which costs
what §4.10 says: every plain storage key is a fixed name or an opaque id, so no account, space or
contact id is in the clear, but the op ids (UUIDv7) give when each op was made, and with the
number and sizes of records and cached files they show how much the account did and when. After
a move from an older build, a tab that has not been the active tab since keeps its old drafts
and UI values plain in its own session state, which no other tab can reach, until it is used or
closed (§4.10). The move begins only once every open app page answers as the vault's release;
an older page the barrier cannot see can still run: one kept in the back-forward cache through
the move and restored (a gate-release page reloads at once; a page open since before the gate
release runs its old code and can show and write plain data until it reloads; Safari caches
lock-holding pages, so this applies there too), or, where no service worker can run, a page the
person did not close. What such a page writes is plain on disk until the next successful unlock
of an active tab absorbs it (§4.10, "Old-build pages"). An unlocked session or a changed client build can
use the keys; the passphrase protects the stored copy, not a running app.

Those steps, without changing an app:

1. **The lists at first sealing.** When an account or a chat is first sealed, its followers,
   bucket members and space members are the ones the server shows then (§4.11); the person sees
   them in those lists.
2. **A device that knows nothing yet.** A device that has never held its account's keys, or a new
   one before it has synced a chat's checkpoint, can be told the chat is not sealed (§9.2). A
   brand-new device enrolled by an admin invite, which carries no key, can be told the whole
   account is not sealed yet (§5.7, §9.2). Any device can be shown a chat as a new invitation
   from an account the operator made: the person sees an inviter they don't know, and nothing in
   the chat is opened until they open it (§4.11).
3. **An older state.** Any device can be shown an older state of its account's records or of a
   chat's keys: a removal, a restatement, a checkpoint or a rotation withheld (§4.11). Between
   rotations, hiding a newer narrowing of an audience leaves the older, wider one in force on that
   device until the next rotation.
4. **First contact.** The first time a device meets another account, the operator can give it a
   false key for that account (§4.7). Comparing fingerprints in person shows this, and only this.
5. **With a signed-out device or a removed member.** Together with a device signed out of the
   account, or a member removed from a chat, and an older state withheld from the device it
   targets: use that device's or member's old keys against a device not yet shown the removal or
   the rotation (§4.7, §4.11); against a device of the account that has not adopted the root the
   sign-out made (one offline at the sign-out, or the device that made it, told that its root lost),
   show it a false next root of the signed-out device's making, whether or not a new recovery code
   was made, under which it seals the account's private data until the server shows it any genuine
   root of the account it cannot place on that chain; then it stops writing and asks to be
   approved, and the approval puts it back on the real chain and tells the person what to do again.
   Shown to the device that made the sign-out, such a root also makes it record its own sign-out
   as not done, and a new recovery code made with it as not in use, though the real chain may
   carry both; the approval corrects that, but a code the person has already thrown away is gone
   (§4.2, §5.6 step 6). The operator alone, by its answers, can delay what the device records
   about its own change, and can make it record the change applied though no other device has it
   (a false `applied`, or the device's own record shown back); applied lets the device do only
   what is safe on that word, and it tells the person to throw away the previous recovery code
   only once another device of the account has built on the new root (§4.2, D-336). While the
   operator withholds the outcome, that device makes no other key change: an urgent sign-out
   waits, or is made from another device (§4.2). Nothing bounds how long the operator can keep it there by withholding every genuine root of the
   account from that device; the person sees that device fall behind the others (§5.6 step 6). And
   against a device recovering the account, forge its continuation unless a new recovery code was
   made at the sign-out (§5.6 step 6, §5.7).

Changing an app is the other way: a changed build shows by its hash (open point 16). Not claimed
either: that metadata is hidden (§1.2); that what was once sealed for an audience stays out of
reach of that audience's later members if the operator hands it to them (§4.3); that a guest of
one internal channel can't read the rest of the internal space (open point 5); that the operator
can't lock one of the account's devices out: by listing a device as inactive while another
rotates, it can leave that device out of the new root for good when the device that added it is
gone and nobody approves it with a code, and listing it as active again later doesn't bring it
back (§4.2). That costs the device access; it discloses nothing.

### 1.4 README wording

Replaces "It runs on a server you control. Nobody else has your data." in README.md (add with E3,
when it first becomes true for new writes; say "being rolled out" until E6). The whole text is
approved by D-347. README names only first contact; the full limitations remain in §1.3.

> Your devices encrypt your content for the people you share it with. The server cannot read sealed content from its database or backups. On first contact it can supply a false key for another account; comparing fingerprints in Settings › Advanced detects this.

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
| `Space` | **S**, the space's current epoch key; **P** of the owning account in its internal space while that space has never had a guest (so has no epoch, §4.4); the author's **P** when the message isn't public (`system_only` aside, members-only) | channels, messages in a space |
| `Attached` | the key of the item that will list it: the `Space` key of its message (**S**, or **P** as above); for `attachment.set`, the key its attachment was sealed under | `attachment.create`, `attachment.set` |
| `Item` | **I**, the post's item key | posts, `post.attachment` |
| `Card` | **C**, the card key (§4.5) | cards |

An audience of `private` seals under P; `server` under the account's open key (§4.3), which is
plain in effect. Inside a sealed scope **every** listed path is always an envelope; outside one
nothing is. The authenticator some ops carry (`auth`, §4.11) is outside the payload and has no
class.

### 2.2 Ops

Legend: **plain** fields first, then *sealed (rule)*, then what the server reads today and what
replaces it. Kinds with no payload fields (`*.archive`, `*.unarchive`, `*.delete`, `*.restore`,
`front.retract`/`unretract` beyond their `target_op_id`) are plain and not listed again.

| Kind | Plain | Sealed | Server use today → after |
| --- | --- | --- | --- |
| `account.set` | `display_name`, `handle`, `avatar_blob` (a plain file), `settings` | — | Handles (one namespace, D-126); `settings.follow_ceiling` legacy. Unchanged. |
| `system.set` | `color` | *`timezone` (Private, under `P`; devices compute local days), `name`, `tag`, `description`, `description_entities`, `terminology` (Private)*; `name`/`tag` also in the system card (§4.5) | `name` ends a default handle when the account has no handle → computed by devices (§6.5). |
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
| `attachment.create` (space) | `blob_hash`, `thumb_blob_hash`, `size` (of the sealed blobs), `is_spoiler` | *`filename`, `mime`, `width`, `height`, `duration_ms`, `alt_text`, `waveform`, new `file_key` (Attached)* | Written before the message that lists it, so the server checks its key when that message arrives (§8.2). The blob is ciphertext served as `application/octet-stream` (§3.6). `has:` filters → devices. |
| `post.attachment` (account) | as `attachment.create` | as `attachment.create`, under the item key of the post that will list it (Item); the device makes the post's id and `I` before writing the files | Checked when the post arrives (§8.2). |
| `attachment.set` | `is_spoiler` | *`alt_text` (Attached)* | — |
| `post.create` | `kind`, `authors`, `reply_to`, `quote`, `repost_of`, `attachments`, `visibility`, `alerts`, `poll.options[].id`, `poll.multiple`, `poll.closes_at`, new `mentions`, new `keys` (item-key wraps, §4.6) | *`title`, `text`, `entities`, `mood`, `tags`, `cw`, `poll.question`, `poll.options.<id>.text`, new `author_cards` (only for everyone here, §4.5) (Item)* | Post FTS (`post_fts`, `GET /search/posts`), author names (`posts::for_viewer`) and the alert text → devices. Readability (`posts::readable_sql`) reads `visibility`. |
| `post.edit` | `post_id`, `mentions`, new `keys` (only when the edit makes a new item key, §4.6) | *`title`, `text`, `entities`, `mood`, `tags`, `cw` (Item)* | Diffs (`post_history.rs`) → stored whole, diffed on devices (§6.6). |
| `post.set_visibility` | `visibility`, new `keys` | — | `POST_SET_FIELDS` gains `keys`. Carries `auth` (§4.11). |
| `post.react`/`unreact`, `highlight.*`, `poll.vote`, `poll.nudge`, `*.poll_tally`, `*.poll_close` | all | — | Tallies count option ids (D-086). |
| `draft.set` | `context`, `authors` | *`text`, `entities` (Private)* | — |
| `reltype.set` | `is_symmetric`, `color` | *`name`, `inverse_name`, `icon` (Private)*; relationship-type card | Type names on shared relationships → card. |
| `relationship.set` | `from_member_id`, `to_kind`, `to_id`, `type_id`, `visibility` | *`to_label`, `note` (Audience `visibility`)* | Target checks (D-107, D-123) read ids. |
| `list.set` | `visibility` | *`name`, `description` (Audience `visibility`)* | Feeds resolve `from:list:"name"` → ids stored in the AST at save. |
| `list.add`/`remove` | all | — | — |
| `feed.set` | `visibility`, `query_ast` with sealed leaves | *`name`, `description`, `query`, and in `query_ast` every free-text, `tag:` and `mood:` operand (Audience `visibility`)* | The server evaluates the AST with sealed leaves as unknown (§6.7). |
| `bucket.set` | `color`, `ceiling` | *`name`, `icon`, `sort_key` (Private)* | Ceilings read `ceiling`. |
| `bucket.assign`/`unassign`, `follow.*` | all | — | `follow.accept`, `bucket.assign` and the follow request carry `auth` (§4.11). |
| `stage.save` | — | *`name`, `definition` (Private)* | — |
| `pref.set` | `device`, `key`; `value` for the keys the server reads: `notify_channel:*`, `notify_chat`, `notify_member:*`, `share_typing`, `share_reads`, `follow_ceiling`, `member_subsystem:*`, `authorship_front:*` (core `front_system` keys), `members.view` | *`value` of every other key (Private)*; `member_status:*` keeps `at`, `clear_on_leave`, `audience` plain and moves `{tags, note, text}` into one sealed `value.sealed` (Audience `audience`) | `bookmark:*` (server Saved search, `posts.rs`) and `chat_hidden:*` (`search_view.rs`) were server-read only for search, which moves to devices. Custom state names in a state: the writing device resolves `state:<id>` tags into the sealed part (amends D-159). |
| `emoji.*` | all (the `server` scope) | — | — |
| `admin.*` | server-only, plain | — | — |
| new key records (§4.8) | all structure, MACs and signatures | *private keys and wrapped secrets inside, already ciphertext* | Validated from plain fields only. |
| new `card.set` | `of_type`, `of_id`, `space_id`, `color`, `avatar_blob` | *`card` (Card)* | Delivered as views (§4.5). |

### 2.3 Plain on purpose (agent's proposal, for the owner to confirm)

- **Reaction emoji**: §0.4. Hiding them would need keyed tags per scope; the set of emoji is
  small, so tags would still leak by frequency (open point 1).
- **Account display name and avatar**: shown to anyone who looks a handle up, follows or is
  asked to follow, in shared spaces when member names are off (D-160): every signed-in account,
  so the operator too (open point 2).
- **Device names**: the server lists devices and reconcile status by name; the default is the
  platform or model (open point 3).
- **Preference keys**: some embed ids (`bookmark:<post id>`, `chat_hidden:<channel>`); the values
  are sealed (open point 10).

The system's time zone is sealed account-private under `P` (D-343), rather than plain.
Devices compute local days and statistics by local day; the server stores and serves UTC only.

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
| Local-day statistics (`front_daily`, D8) | system time zone | Devices cut UTC intervals at local midnight; the server stores and serves UTC intervals only. |
| Post-history diffs (`post_history.rs`) | text | Devices. |
| Webhook and SSE bodies (`webhooks::events_for`, `GET /stream`) | messages, members, posts | Envelopes; the helper (§6.9). |
| Exports (`exports.rs`) | everything | Devices (§6.8). |
| `own_switch_text`, `handover_waits`, `poll_nudge` (activity.rs) | names, text, question | Devices (§6.2). |

---

## 3. The envelope

### 3.1 Layout

A sealed value replaces the plain JSON value at its path:

```json
{"$s":1,"c":"<base64url ciphertext and tag>","k":"Xq3f9VbN0aEk2LmR7tPw4g","n":"7c1mQx2V9xkqz0aB"}
{"$s":1,"c":"…","n":"…","w":[["Xq3f9VbN0aEk2LmR7tPw4g","<wrap>"],["Rk0Pb7xL2sYq8VnW3cJd1A","<wrap>"]]}
```

- `$s`: envelope version, a JSON integer. `1` is this version. An integer greater than the
  reader knows means "needs a newer Chorus", whatever else the envelope holds: the field shows so
  and the record doesn't fail. Anything else (0, a negative number, a fraction, a string) is a
  malformed envelope.
- Exactly one of `k` (the 22-character id of the key that seals it, §4.9) or `w` (several
  audiences: a fresh 32-byte content key wrapped once per listed key, §3.5; a wrap list, sorted
  and read as §4.9 says).
- `n`: the 12-byte nonce (16 characters); `c`: ciphertext with its 16-byte tag appended.
  Base64url without padding, everywhere in this document. Core writes an envelope as it writes
  every payload, in its canonical JSON (no spaces, object keys sorted bytewise: `$s`, `c`, `k`,
  `n`, or `$s`, `c`, `n`, `w`); readers parse it as JSON and don't depend on order.
- An envelope is read from the parsed JSON value. Where a JSON text repeats a member name, the
  last one stands, as in every parser the clients use (serde_json, `JSON.parse`); nothing is read
  from the raw text.
- No other keys. `validate_new` refuses a plain object holding `$s`, so plain values can't look
  sealed.
- Parsing looks at `$s` first, as above. For `$s: 1`, each of these is a malformed envelope (the
  value fails, §8.3): a key not listed above, both or neither of `k` and `w`, an empty `w`, a `w`
  not sorted by key id text or naming a key twice (§4.9), a `c` shorter than 16 bytes decoded, an `n` that is not 12 bytes, a
  key id that is not 16 bytes. A wrap inside `w` is exactly 60 bytes decoded (12-byte nonce,
  32-byte key, 16-byte tag; 80 characters).

### 3.2 Cipher and nonce

AES-256-GCM. The content key is `HKDF(S, "chorus/v1/seal")` for the key `S` that `k` names, or
for the content key a `w` wrap carries. The nonce is 12 bytes from the caller's CSPRNG, passed
into core (`seal::plan` returns what to encrypt; `seal::finish` takes the nonces and ciphertext);
core never makes randomness. Random nonces are safe to 2³² values per key; nothing here comes
near that (a busy space writes millions in its life, and epochs rotate).

### 3.3 Associated data

```
AD = "chorus-seal/1" 0x00 lp(scope) lp(table) lp(row) lp(path) u16be(m) ‖ (lp(name) ‖ lp(value)) × m
```

`lp`, `u16be` and the other encodings are §4.9's.

- `scope`: the op's scope (`account:<id>`, `space:<id>`).
- `table`: the projection table (`KindSpec.table`; `card` for cards; `attachment` for both
  `attachment.create` and `post.attachment`).
- `row`: the projection's row key for that table, exactly as `chorus_core::model` keys it (the
  entity id; `<member>|<field>` for field values; `<account>|<device>|<key>` for prefs;
  `<space or ''>|<of_type>|<of_id>` for cards). E1 exports `seal::coordinates(op)` so every
  platform builds the same bytes.
- `path`: the dotted path of §2.1.
- The `m` **bound values**: plain values that fix who wrote the item, where, and with which
  files, from the table below in its order (`m` = 0 where the table lists none). `name` is the
  name as listed, with `<i>` replaced by the element's index in decimal (`quote.items.0.authors`);
  `value` is the plain value as JSON text in core's canonical form (no spaces; here only a
  string, an integer, a list of strings in the payload's own order, or `null` when absent).

| Table | Paths | Bound, in this order |
| --- | --- | --- |
| `message` | every sealed path | `account`, `channel_id`, `authors`, `attachments` |
| `message` | `quote.text`, `quote.entities` | the four above, then `quote.message_id` |
| `message` | `quote.items.<i>.…` | the four above, then `quote.items.<i>.message_id`, `quote.items.<i>.authors`, `quote.items.<i>.occurred_at` |
| `message` | `forward_snapshot.<i>.…` | the four above, then `forward_snapshot.<i>.message_id`, `forward_snapshot.<i>.authors`, `forward_snapshot.<i>.occurred_at` |
| `post` | every sealed path | `account`, `authors`, `attachments` |
| `attachment` | every sealed path | `account`, `blob_hash`, `thumb_blob_hash`, `size` |
| `member` | `avatar_key`; `banner_key` | `avatar_blob`; `banner_blob` |
| `member_group`, `channel` | `avatar_key` | `avatar_blob` |
| `card` | `card` | `avatar_blob` |

`account` is the account id of the op that created the item (`message.send`, `message.forward`,
`post.create`, `attachment.create`, `post.attachment`), the row's `account_id`; the other values
come from that op's payload. An edit's envelopes bind the values of the item it edits. E1 adds
`authors` and `attachments` to `REVISE_IMMUTABLE_FIELDS` (no client edits them today), so the
projected row and its view always hold the creating op's values. For an avatar, banner or card
key the values come from the same op as the key.

So a value can't be moved to another record, field, table or scope; a message or post can't be
given to another account, channel, set of authors or set of attachments; and a file key can't be
paired with another file. An older value of the same field still opens (the operator can replay
it); that is the limit of §1.1. Members of a space share its key, so binding the account stops
the operator, not a member with the operator's help (§1.1).

### 3.4 Padding

Plaintext = the value as core's canonical JSON text (UTF-8, `len` bytes), then `0x80`, then
`0x00` bytes up to `padme(max(32, len + 1))`, where for `L`: `E = ⌊log₂ L⌋`, `S = ⌊log₂ E⌋ + 1`, `z = E − S`,
`padme(L) = (L + 2ᶻ − 1) & ¬(2ᶻ − 1)` (Padmé: at most about 12 % larger, and sizes leak only
their rough magnitude). `padme` is only ever asked for L ≥ 32. Examples, `len` → padded length: 9 → 32, 33 → 36, 100 → 104,
1000 → 1024, 5000 → 5120. A reader strips trailing `0x00` bytes and then one `0x80`, and then
requires the padded length to be exactly `padme(max(32, len + 1))` for the `len` that remains,
so each plaintext has one padded form; anything else fails the value. The
server refuses an envelope whose ciphertext length minus 16 isn't a Padmé size (`must_seal`), so
a client that forgets to pad is caught. Values are always sealed when present, `""` and `[]`
included, so "empty" doesn't show.

What a sealed value, and a bound value (§3.3), may hold, so that every platform carries it
unchanged: the only numbers are integers from −(2⁵³ − 1) to 2⁵³ − 1, and a writer refuses to
seal a value, or bind one, holding any other number (a fraction, an exponent, negative zero, a
larger integer), which JavaScript cannot carry unchanged. Strings are Unicode text: a string with
an unpaired surrogate is refused. Nesting deeper than 128 is refused.

### 3.5 Several audiences

For a value shared with several audiences (a part shared with several buckets): draw a content
key `D`, encrypt as above with `HKDF(D, "chorus/v1/seal")`, and add one wrap of `D` per audience
key: §4.9's symmetric wrap with `what = env`, `to = key:<audience kid>` and the envelope's
associated data (§3.3) as `context`. `w` is a wrap list (§4.9): sorted by key id, no key twice,
nonces assigned in that order, and a reader uses the first wrap under a key it holds that opens.
Cards are never
`w` envelopes: each is sealed under its card key (§4.5).

### 3.6 Files

A file key `F` (32 random bytes) is carried in the record's sealed `file_key` (or `avatar_key`,
`banner_key`, and a card's `avatar_key`). The sealed value is the JSON string `b64(F)` (43
characters); a reader refuses one that doesn't decode to exactly 32 bytes. A record without a
file has the field absent or `null`, as the op's schema says; `null` is never sealed as a key.
Blob key `HKDF(F, "chorus/v1/file")`, thumbnail key `HKDF(F, "chorus/v1/thumb")`. File bodies
are raw bytes with the padding marker (below), not JSON.

```
blob = "CHF1" ‖ prefix (7 random bytes) ‖ chunk₀ ‖ chunk₁ ‖ …
chunkᵢ = AES-256-GCM(key, nonce = prefix ‖ u32be(i) ‖ (last ? 0x01 : 0x00), AD = "CHF1", plain chunk)
```

The plain file is padded first (as §3.4, so never empty), then cut into 65 536-byte plain chunks.
The last chunk holds what remains, 1 to 65 536 bytes, and it alone has the last flag; there is
never an empty chunk, so a padded length that is a multiple of 65 536 ends in a full chunk. Each
chunk is 16 bytes longer in the blob than in the file. A file may have at most 2³² chunks. Core
and the web refuse to plan or open a file whose padded length exceeds 4 GiB in one call, and never
allocate from a length they have not checked.
The counter and last flag stop reordering and truncation. The blob hash is SHA-256 of the whole
blob and `size` its length; the attachment's associated data binds both to `file_key` (§3.3). A forward reuses the blob and carries the same `F` sealed for its destination.
Thumbnails (≤ 480 px WebP, SYNC §8) are their own blob under the thumbnail key.

### 3.7 Ops, digests and merge

- Ops are not signed or hashed as a whole; digests are over op ids (SYNC §6.4) and don't change
  when a value is sealed, or sealed in place. The few ops that decide who holds a key carry an
  authenticator outside the payload (§4.11).
- SET element keys use the canonical payload, which holds only plain values (§0.4).
- LWW-F compares HLCs, never values, so sealed fields merge exactly as plain ones.
- The server projects envelopes into columns as opaque JSON. Devices open each op when it
  arrives (§8) and project the plaintext. SYNC §1 invariant 4 becomes: replicas holding the same
  ops **and the same keys** project identically; the server's rows hold envelopes where devices
  hold plaintext.
- A device keeps the op as received (sealed: it re-pushes those exact bytes after a restore,
  SYNC §7.3) and the opened payload beside it, so re-projecting never decrypts again.
- A new op is applied to the local projection in plaintext first (SPEC §9's 50 ms send budget)
  and waits in a local `pending_seal` queue until it is sealed and, where §4.11 asks, given its
  `auth`; only then is it moved to the outbox. The sync sender reads only the outbox, so a plain
  op in a sealed scope is never sent. An app that dies in between seals what `pending_seal`
  holds at the next start. Nothing opened is stored plain: on Android the projection, the
  opened payloads and `pending_seal` are in the SQLCipher database; on the web each stored op
  (opened payload and `pending_seal` included), the projection snapshot and the unsaved-ops
  journal are vault records (§4.10).

---

## 4. Keys

### 4.1 Devices

Each device keeps its device key (sign only, auth) and makes a **seal key**: P-256 for ECDH.

- Web: generate the ECDH key extractable only during creation, export PKCS#8 into the vault
  (record `device.seal`), then import a non-extractable in-memory handle and drop the extractable
  handle and the bytes (§4.10). The device key (sign only) is made the same way at enrolment,
  after the vault and before `POST /auth/redeem` (record `device.auth`); a web device enrolled by
  an older build replaces its device key when sealing starts for it (§4.10, "Enrolment").
- Android: a software key (`KeyPairGenerator("EC")`, as `WebPushCrypto` does), its PKCS#8 bytes
  wrapped by a non-exportable Keystore AES-GCM key `chorus-seal-wrap-v1` in `noBackupFilesDir`,
  the pattern of `DatabaseKey`; erased with the copy (D-152). ECDH runs in core through UniFFI.
- Registered by `PUT /devices/seal-key {seal_key, seal_sig, approve?}` (`device.seal_key`,
  `device.seal_sig`; `approve` the tag of a device waiting to be approved, §4.9, shown to the
  account's devices beside the seal key; the call may be made again with the same seal key to add
  or replace the tag), always after enrolment, never inside `POST /auth/redeem`: the server draws
  the device id inside redeem (`auth.rs`, `redeem`) and the device learns it only from the
  answer. `seal_key` is `b64(SPKI(seal key))`.

  ```
  seal_sig = b64(r ‖ s)   ECDSA P-256 with SHA-256, by the device key, over the UTF-8 bytes of
             "chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))      (no trailing newline)
  ```

  `r` and `s` are 32 bytes each (86 characters); Android's Keystore returns DER, which the client
  converts. The server verifies it with the enrolled `public_key` and accepts either `s`. It is
  a device statement, not one of §4.9's account signatures, and has no `chorus-sig/1` frame.
- **Certificates.** A device is trusted by the account's other devices only as a holder of a
  root (§4.2): named, with the id of its seal key, in a root's roster, or added under a root by
  `key.device {device_id, epoch, seal_public, link?, approval?, mac}`, `mac` the MAC of §4.9 (purpose
  `device`) under `Kmacₑ`, which only a holder of that root can make. Keys are wrapped only to
  holders of the current root, so a device the operator adds receives nothing. A rotation carries
  the roster forward; nothing is certified again.

### 4.2 The account

- **Root key** `RKₑ`, 32 random bytes, epoch `e` ≥ 1. Derived (§4.9): `Pₑ` (account-private,
  `"chorus/v1/account-private"`), `Ringₑ` (seals the account's own key material,
  `"chorus/v1/keyring"`), `Kmacₑ` (the account's MAC key, `"chorus/v1/account-mac"`, §4.11).
- A new root epoch starts at: setup (1), signing a device out, revoking a content token,
  recovery when the old devices are signed out, making a new recovery code on its own (§5.7, "A
  new code at any time"), and a reset (§5.9). Its record carries `prev`:
  `RKₑ₋₁` wrapped under `RKₑ`, so the newest root opens every older one, and its **statement**
  (§4.9): the account, epoch, `kid(RKₑ)`, `p = kid(Pₑ)`, both public keys, the reason and `at`, the
  HLC the writing device gives the record (stated in the payload, so it is covered). Three
  authenticators cover that one statement: `self`, a signature by `Gₑ` itself (always present: it
  binds `Xₑ`, `p` and `at` to `Gₑ`); `chain`, a signature by the previous epoch's signing key (null
  only at epoch 1 or a reset); and `mac` under `Kmacₑ`, which the account's own devices check with
  the root they hold (§4.7). `mac` also covers, after the statement, the root's roster and its
  `revoked` (below, §4.9); other accounts never see those, so `self` and `chain` don't.
- **Revoking changes.** A root change with reason `signout`, `token`, `recovery` or `code`, or a
  `reset` that the person has accepted (§4.7), is a **revoking** change: something that held the
  old root (a device, a token, a recovery code key) no longer may. A new code made on its own
  (`code`) is one because the code it retires held every root up to it and the person may be
  making it because that paper is lost or seen; so other accounts treat it as they treat a
  sign-out. Every rule below that rotates another key because a member
  account's root changed (§4.3, §4.4, §4.5) rotates on a revoking change and on no other.
- **The roster.** The names a root is wrapped to in its `wraps`, each with the id of the key its
  wrap is addressed to, are that root's **roster** (`key.root.roster`, §4.8): `device:<id>` with
  kid(its seal key), `recovery:<rid>` with kid(its public key), `token:<id>` with kid(`TK`).
  `revoked` lists the names the root retires. A device reads a roster and a `revoked` only from
  root records on the chain it has adopted (each verified as below), never from any other record
  in the log.
- **Who holds root e**: the names in e's roster, and the names added while e was current: a
  device by a `key.device` with `epoch` e, a recovery key by a `key.recovery` with `epoch` e, a
  token by a `key.token` whose `root` is e's kid (the 22-character `kid(RKₑ)`, as in `ring:<root>`)
  and whose `revoked` is not set, each whose MAC verifies under `Kmacₑ` (its **additions under
  e**). A `key.token` whose `revoked` is set (`u8` 1 in its MAC) adds nothing. The key an addition is wrapped to is the one its record states (`seal_public`,
  `public`, the token key its `ring` opens to). An addition gets e by a `key.wrap`, which any
  device holding e writes when none exists (`keys::due`); a device approved by its code gets it
  inside the `key.device` that adds it (`approval`, §5.1 step 7), so it never lacks one.
- **A rotation** from e to e + 1 is written by a device that holds e. It wraps e + 1 to e's
  roster plus the additions under e it has verified, minus the names e + 1 revokes, minus any
  name revoked by a root on its chain since the last reset, minus any name the server would
  refuse (a device it no longer lists as active, a token no longer live; leaving one out costs
  it access, never discloses anything). That cost can be for good, and it is an accepted limit:
  the operator, by listing a device as inactive while another device rotates, leaves it out of
  the new root; if the device that added it is gone (signed out, lost, or it was the setup
  device, which has no adder) and no device that holds the root approves it with a code, it never
  gets that root or any later one. Listing it as active again afterwards does not bring it back:
  only its adder or an approval does (below), or recovery. Each name keeps the key it had where the device read it.
  An addition's key is in its record. A roster name has only a kid: for `device:<id>` (the setup
  device and a reset's device write no `key.device`, §5.1 step 4, §5.9 step 3) the rotating device
  takes the seal key the server has registered for that device (`device.seal_key`, §4.1) and uses
  it only if its kid equals the roster's kid, else leaves the device out; for `recovery:<rid>` it
  takes `public` from that key's verified `key.recovery` (below), whose kid the root's checks
  already matched; for `token:<id>`, `TK` from its `key.token`'s `ring`. So the operator can leave a
  roster device out by changing its registered seal key, never get a root wrapped to its own. For a
  sign-out, the additions are those the device had verified when the person chose the sign-out,
  so a record the signed-out device writes in between is never wrapped to; the root is one
  proposal, made from that count and pushed unchanged (next bullet), so nothing is ever counted
  again. Nothing is certified
  again and no device, recovery or token record is written again. The writing device is always
  in the new roster: it writes a root only on a root e it holds as a name in e's roster or as an
  applied addition under e (a recovering device holds e first through the recovery key, so it
  makes its proposal only once it is in e’s roster or its own `key.device` under e is applied, §5.7 steps 4 and 5), the
  server lists it as active, and it never revokes itself. So an account is never left without a device
  holding its newest root, except by losing the device that holds it; then recovery (§5.7).
- **A root change the person asks for is one proposal, refused if another wins.** Signing a
  device out (§5.6, with a new recovery code if chosen, step 6), signing the other devices out
  after a recovery (§5.7 step 5), making a new recovery code on its own (§5.7, "A new code at any
  time"), a reset (§5.9) and, in stage 4, revoking a content token are
  each one `key.root` op, the **proposal**, made when the person confirms the change and recorded
  on the device before anything is pushed: the op as it will be pushed (its epoch e + 1, kid and
  `mac` fixed), its **base** (the root e it is built on: that root's epoch, kid and `mac`; none
  for setup and a reset, which have no `prev`), the new root's keys, and the sessions to end. A
  recovering device keeps the recovery secret it opened by §5.7 step 4's rule, beside its
  proposal but not part of it. The code's secret is not kept: the new code key is inside the proposal,
  wrapped under `Krec` (§4.9), and the paper is the person's. A device has at most one proposal
  that is not yet settled (below); while it has one it shows that one as waiting and offers no
  other root change, with two exceptions. One that was never pushed can be cancelled: when the
  person confirms another change, the device asks "Cancel <the waiting change> and do this
  instead?", and yes records the first discarded (cancelled; a new code in it is void and said to
  be, as for any discarded proposal) before it makes the new one. The device records in the receipt
  that it is pushing before its first push, so a proposal that may have left the device is never
  taken for one that did not; one that never left it can never be applied, since nobody else has
  its bytes or its keys. And a keyless device may start a reset over (§5.9 step 3). A proposal that
  was pushed cannot be cancelled, because the server may have applied it: an urgent change on that
  device, signing out a device just stolen included, waits until the first is settled. On an honest
  server that is the next sync; a lying server can make it wait for as long as it withholds the
  outcome (below). Meanwhile any other device of the account that holds the root can make the
  change, and the device says so ("Waiting for <the first change> to be confirmed. To do this now,
  use another of your devices."). The device pushes
  the proposal alone (§4.8, "Epochs go alone"), unchanged, again after it restarts, until the
  server answers it, and never while a root it cannot place stops it (below): once released, it
  pushes again only a proposal that was never answered and whose base is still on its chain. A
  proposal is **unsettled** until the device learns one fact about it from its own chain, which it
  then records in the proposal's receipt (below):
  - **applied**: the server answered `applied`, or the device is shown at e + 1 a record with the
    proposal's kid and `mac` (its own copy), or the root of e + 1 on a chain it adopts is that
    record;
  - **discarded**: the root of e + 1 on a chain the device adopts (by `prev` from a wrap to
    itself, by a recovering device's wrap to the recovery key, or by an approval) is another
    record, one that checks out (below); or an approval drops the proposal's base (below), so it
    can never be on the device's chain (its `mac` covers its base's); or, for a proposal with no
    base (setup, a reset), an approval onto a chain that does not carry that exact root (below);
    or the person cancels it (one never pushed, above) or starts a reset over (§5.9 step 3).

  An answer of `conflict`, or another record shown at e + 1 that the device has not adopted,
  settles nothing. On an honest server it means another device's change was applied first; but a
  push repeated after a restart or a timeout meets `conflict` when its own record is already
  applied, and a lying server can answer `conflict` to a proposal it applied. So after `conflict`
  the device stops pushing the proposal and keeps all of it (the new root's keys, the sessions to
  end), ends no session, and tells the person: "Another of your
  devices may have changed this account's keys at the same moment. Signing out <device> is not
  confirmed yet." (with a new code: "… Keep both recovery codes, the new one and the one before
  it."). Then it takes the record at e + 1 as any device takes a newer root (below),
  by a wrap to itself or, recovering, to the recovery key; if neither opens it is left out and asks
  to be approved (below), and the approval settles the proposal. On an honest server the next sync
  settles it. A lying server can delay the outcome for as long as it withholds from the device
  every root of e + 1 it could adopt. It cannot make the device record a proposal discarded by its
  answers: discarded comes only from a chain the device has verified. The one exception is the
  false-chain limit (§5.6 step 6): a signed-out device that still holds `Gₑ` can, with the
  operator, make a false e + 1 that the device checks out and adopts, on which the proposal reads
  discarded; the approval that later puts the device on the real chain finds the proposal there
  and corrects the fact (below). It can make the device record a proposal applied: an `applied`
  answer to a proposal it never kept, or the device's own record shown back to it, is the
  server's word alone, since the device's own bytes coming back prove nothing about whether any
  other device has them. So applied lets the device do only what is safe if that word is false,
  and the one step that is not safe, telling the person to throw away the previous recovery code,
  waits for **confirmation** by another device (both below; D-336). The recorded facts are the
  whole of the proposal's completion: the device never writes a root for the same change again
  on its own, and never asks whether a later root carries it.
  Message templates below use the proposal kind: for `code`, “Making the recovery code”
  replaces “Signing out <device>”, and completion says “The recovery code was made”, including
  “after all” when approval finds it. No sign-out or session claim is made for `code`.
  Previous/both-code and disposal instructions apply to a replacement code (`signout`,
  `recovery`, `code`, or a reset started over with an earlier paper). Initial setup and a first
  reset say only that their code is in use; they have no previous paper to discard.
  For every discarded-code message, first inspect the adopted chain's newest recovery roster:
  if the prior code was revoked by a new code made on another device, say “Throw away the code
  shown here. Keep the recovery code made on <date> on another of your devices” instead of “keep
  the one before it”. A device knows a code made elsewhere only by its record, so it refers to it
  by the date of the root that added that code key (the date of that root's `at`, in the device's
  time zone), never by a name or words it never saw. If that code was replaced again, the code to
  keep is the one the newest root's roster holds, dated by the root that added it. This also
  governs the approval replacement report and §5.6–§5.7 messages.
  - **Applied:** the proposal is the device's root of e + 1 (adopted, its own copy, below): it
    seals under it and takes later roots from it. Then the device ends the sessions the proposal
    lists (`POST /devices/{id}/revoke`, §5.6 step 1; every old device after a reset, §5.9),
    resuming after a restart until each call has succeeded. If it had said "not confirmed yet", it
    now says "Signing out <device> was done." All of this is safe on the server's word: if the
    server lied, the device is on a root no other device holds, which discloses nothing (it is
    wrapped to the device's own roster, and its `P` is known only to the holders of that root)
    and which any genuine root of that epoch shown later stops (below); and the sessions it ended
    were ended by the server it asked. What applied does not tell the device is that the
    account's other devices have the new root, so it never tells the person, on applied alone, to
    throw the previous recovery code away. With a replacement code it says: "The new recovery code is in
    use. Keep your previous recovery code as well until another of your devices has built on this change.";
    when the new root's roster names no other device: "This is your only device with this
    account's keys, so keep both recovery codes safe." A reset started over from earlier resets
    (§5.9) uses neither sentence: it says §5.9's, which keeps every earlier code shown on this
    device for starting over, however many.
  - **Confirmed:** an applied proposal that carried a new code is confirmed once another device of
    the account has visibly built on it: the device takes by `prev` a later root whose walk
    reaches the proposal and which it did not write itself (no receipt of its own has that root's
    kid), or an approval puts it on a chain that carries the proposal (the approver holds it).
    Writing such a root takes `RKₑ₊₁` and `Gₑ₊₁` (for its `prev` and `chain`), and approving onto
    such a chain takes holding it, so a server that never gave the proposal to another device
    cannot fake either. Confirmation is recorded in the receipt and changes only what the device
    says about the previous code: if the newest root still holds the new code key, "Another of your devices has built on this change: the recovery code made on <date> is in use. You can now throw away
    the one before it."; for a reset started over, "… You can now throw away every earlier
    recovery code shown on this device for starting over." (§5.9: all of them become void
    together); if a later root replaced it since, nothing more about either. The cost
    the owner accepted: until then the previous paper is kept, and that paper, if stolen, still
    opens the roots up to e and so what was sealed before the change (and what a device still on
    e seals, if the server kept it there); on an account with one device both papers are kept until a
    second device builds on a later root. What confirmation does not rule out: any subset of existing or newly joined devices may build on this root,
    so a server that keeps the account split in two for good, this device and those on one side,
    the other devices on the other, can have it confirmed on this side; the person then sees
    their devices never show each other's changes.
  - **Discarded:** another device of the account changed its keys at the same moment, and the
    server applied that change first (or an approval dropped the root it was built on). The
    device forgets the proposal's keys (a new code key in
    it is void), ends no session and writes nothing more for the change. It tells the person what
    was not done and why: "Another of your devices changed this account's keys at the same
    moment. Signing out <device> was not done. Look at your devices and do it again." (for a new
    code: "… The recovery code shown here is not in use: throw it away and keep the one before
    it."; for a base an approval dropped: "Signing out <device> was not done: this device was on
    keys your other devices don't have. Look at your devices and do it again.", and with a new
    code the same "The recovery code shown here is not in use: throw it away and keep the one
    before it."; for one the person cancelled, "<the change> was cancelled." and the same code
    sentence; for a reset, §5.9). The person does it again from the new state, seeing the current device list, which
    includes any device added meanwhile and lets them sign that one out too. Two devices that
    change the keys at once therefore never write roots on top of each other's: one change
    stands, and the person redoes the other by hand.
  - **The receipt.** From the moment a proposal is recorded the device keeps its receipt, none of
    it secret: its epoch, kid and `mac`; its base; the names it revokes and the sessions it ends,
    with the calls that have succeeded; the date the person confirmed it and the labels of this
    device and of every device it names, as they were then (every message about it names them,
    even after a device is renamed or gone); for a new code, the code key's rid and kid; whether
    it was pushed (recorded before the first push); its fact (unsettled, applied or discarded);
    and, for an applied one with a new code, whether it is confirmed. The secret part (the new root's
    keys) is kept only while the proposal is unsettled: applied,
    the keys are the device's root like any adopted root's; discarded, they are forgotten. The
    receipt outlives the fact, because an approval can still find a discarded proposal on the
    real chain, or drop an applied one (below), and the receipt is what the device compares and
    acts on then. It is kept beside the chain summary for as long as the device keeps that epoch
    in it ("A device's first root": until a reset starts the device's chain again), a few hundred
    bytes for each change the person confirmed on this device. One exception: the receipts of
    resets a device started over from (§5.9) are not dropped when the replacement reset is
    applied, though that starts the chain again; each is kept until the active replacement (the
    newest reset the device proposed) is confirmed, or until an approval settles it, because only
    then may the device call its code void. A device records a new fact in the
    receipt before it acts on it (ends a session, tells the person), so a restart resumes the
    calls and repeats nothing else.
- **A root that carries a new code key revokes every other code key** that the root before it
  names in its roster or holds as an addition, so the account has one code at a time: the newest
  the person made.
- **An addition the rotating device had not seen** (written under e while e + 1 was being made)
  is not in e + 1's roster and holds only e. It gets e + 1 in exactly two ways: the device that
  added it adds it again under e + 1 (next), or it is approved with a code (§5.1 step 7). No
  device gives it e + 1 because it sees its record under e: a device signed out at e + 1 still
  holds e, and could write such a record for a device the operator made.
- **The device that added a name** is the one that wrote its `key.device`, `key.recovery` or
  `key.token`, or, for a device that came in by a Link, the device that made the Link: the linked
  device's own `key.device` carries `link` (§4.9, `chorus-linked/1`), which only the holder of the
  link key can make or check. The maker keeps the link key until the linked device is in a roster
  it has verified, a root on its chain revokes it, or the server says the Link expired unredeemed
  (§5.2 step 6: the server tells `redeemed`, with the device's id, from `expired`, so a Link
  redeemed just before a rotation is never taken for an unused one). While it keeps a link key, the
  maker reads every `key.device` with a `link` under any root it has adopted since the last reset,
  not only under its newest: a linked device writes its record under its Link's root, which may be
  older than the newest root by the time the maker sees it (§5.2 step 5), and the server accepts a
  record under any applied root (§4.8). One whose `link` verifies under a kept link key joins the
  maker's list of the names it added. Each device keeps a local list of the
  names it added and their keys. Whenever one of them is neither in the roster of the newest root
  the device holds nor an addition under it, and no root on its chain revokes it, the device adds
  it again under that root: a new `key.device` (`key.recovery`, `key.token`) naming that epoch,
  and a `key.wrap`. A device that added itself (after recovery, §5.7) and is then left out is
  approved with a code, or recovers again.
- **A root record checks out** on a device, which holds its `RKₑ`, when: `self` is present with
  `self.e` = e and verifies by its own `Gₑ`; `prev` and `chain` are both null if and only if e = 1
  or its `reason` is `reset`, and otherwise both are set, `chain.e` = e − 1, `prev` opens to the
  root of epoch e − 1 on the chain being checked (the device's own copy, or the record the walk
  goes to next, of that epoch and with that kid), and `chain` verifies by that root's signing key;
  its `mac` verifies under `Kmacₑ` over the root fields, the roster, `revoked` and the
  `mac` of the root below (§4.9; empty at epoch 1 or a reset), so a root commits to the whole record below it; `wraps` and
  `roster` name the same `to` list in the same order; `roster` (by `to`) and `revoked` are sorted
  by ASCII text with no name twice; and every `recovery:<rid>` in its roster has a verified
  `key.recovery` whose kid(`public`) is the roster's kid: an entry of this record's `recovery`
  (its `epoch` this record's, its `mac` verifying under `Kmacₑ`) or one the device verified under
  an earlier root on its chain. Otherwise the device refuses the record, whatever the server
  accepted. The server checks most of the same shapes (§4.8); the device checks them again
  because the record's `recovery` and `wraps` are outside its `mac`, and an operator who strips a
  `recovery` entry would otherwise leave a roster name whose public key no device has.
- **A device takes a newer root of its own account** by the `prev` chain. Holding root a, it
  opens a wrap to itself of a root c > a (a `wraps` entry or a `key.wrap`) and walks `prev` from c
  down: each root record on the way checks out (above) with the root its `prev` opened, its `mac`
  covering the `mac` of the record it walks to next, and the walk ends at exactly the root it
  holds: the same epoch, kid and `mac` as the device's own copy. Then it adopts c, and with it every root
  between; it needs no wrap of those. A recovering device, while it keeps the recovery secret it
  opened (§5.7 step 4), takes a newer root the same way by a wrap to the recovery key; a root it
  holds only that way it is not a holder of as a device, so before anything else it writes its own
  `key.device` and wrap under it (§5.7 step 4).
- **Only an adopted root pins its epoch.** A device knows each root it has adopted since the last
  reset by its epoch, kid and `mac` (what it keeps: "A device's first root", below), reads a root's
  roster and `revoked` only from its own copy, and never adopts another record of an epoch it has
  adopted. Nothing else pins an epoch: not its own proposal for it while unsettled or once
  discarded (§4.8), not an op the server refused, not a record it was shown and has not verified;
  so a device whose proposal lost still adopts the genuine root of that epoch when it comes. Meanwhile it keeps
  the root it has, and the server refuses what it seals under it (`stale_key`, §8.2) until it
  catches up; a key record naming an older root is accepted while that root is applied (§4.8) and
  counts under that root only. A proposal the device recorded is its root of that epoch only once
  it knows it was applied (above).
- **A root the device cannot place stops its writes.** Let a be the newest root a device has
  adopted, and r the epoch its chain starts at: the root whose `prev` is null that it reached
  when it got its first root, or the reset it made (1 when its chain starts at setup; "A
  device's first root", below). A root record of its account that the server shows it is
  **placed** when it is below r (c < r: history from before the reset its chain starts at, which
  it never adopts or reads and which stops nothing), or is the device's own copy of that epoch
  (same kid and `mac`), or is its own unsettled proposal (same epoch, kid and `mac`: then applied,
  above), or is newer than a and the device takes it as above. A record's epoch is in its
  statement, which `self`, `chain` and `mac` cover, so no genuine root of the device's chain can
  be shown as one below r; and every root since a reset has an epoch above it, because a reset is
  written at the newest applied epoch plus one (§5.9 step 3). Every other root record stops the
  device:
  - at an epoch it has adopted (r ≤ c ≤ a), any record with another kid or another `mac`, whether
    or not the device can open it or check it out;
  - at a newer epoch (c > a), a record it cannot take: no wrap to it and no `key.wrap` to it (it
    was left out), a wrap that does not open, a record that does not check out, a `prev` walk
    that reaches a root other than its own copy of that epoch, or a `reset` root (it has no
    `prev`, below).

  An honest server applies one root per epoch and shows a device every root, so there the only
  devices ever stopped are one left out of a rotation, whose writes it would refuse `stale_key`
  anyway, and an old device a reset signs out (§5.9 step 4); the records from before the reset a
  device's chain starts at are history, not a stop. Every other case is the server showing a fork,
  and the device cannot tell which side is genuine without the person. The operator can stop any
  device this way by showing it a record it cannot place; that costs the device its writes until
  the person approves it, which the operator could cost it anyway by refusing its pushes. A stopped device reads as before but seals nothing, writes no key
  record and no root, and pushes nothing it has not already pushed (it keeps it, to seal again
  under the root it is given), nor its proposal again; it never adopts the record that stopped it and reads nothing from
  it. It still takes newer roots by `prev` as above, and one write is allowed: a device whose first
  root e came from a Link writes, once, its Link's bootstrap records, its own `key.device` under
  e with `link` and a `key.wrap` of `RKₑ` to itself (§5.2 step 5), whatever stopped it, and
  nothing else. They disclose nothing (its public seal key, and a wrap to itself of the root the
  person's Link vouched for, which it already holds), and they are the only way the Link's maker
  can tell it from a device the operator made and add it under the newer root. It publishes an approval tag (drawing a new code, §4.9) and shows "Approve this device on
  your other device" (§5.1 step 7). It is released once every record that stopped it is placed or
  settled. A device that was only left out is released when it takes, by `prev`, a root at least
  as new as the one it lacked, from its adder adding it again (below) or from an approval,
  whichever comes first: the record it lacked is then on its chain. A record that no root it takes
  places is settled only by an approval (next), even when the device has since adopted a genuine
  root of the same epoch: a record at e that does not check out stays a stop after the device
  takes the root of e by its wrap, because the operator could otherwise garble a genuine root that
  left the device out and show it a false e that checks out. This holds for
  every device, however it came in: one approved by its code that a rotation left out after its
  approver was signed out (so no adder is left) gets the root only by being approved again, as
  does the setup device left out of a rotation.
- **An approval replaces the chain from where both agree.** The approved device checks `proof`
  (§4.9) for the root c it is given and then walks `prev` down from c, checking every record as
  "A device's first root" says (below), to the newest root b whose kid and `mac` equal its own copy
  of that epoch (none, if the walk reaches epoch 1 or a reset first). Until a valid proof arrives
  its chain stays as it is. Then the approved chain replaces its own above b: it adopts c and every
  root between b and c, drops its own roots above b (all of them when b is none: its chain then
  starts where the approved one does, at epoch 1 or that reset), and reads rosters and `revoked` from the
  approved chain only. Every root record the server showed it before the approval is settled by
  it: one not on the approved chain no longer stops the device; one shown later does again. Then:
  - Writes the server refused under a dropped root (`stale_key`), and those not yet pushed, it
    seals again under the newest root and pushes. Values the server stored under a dropped root
    (only a server that showed the false root would) open only on this device, which keeps the
    dropped roots' `P` for reading them: it lists them under Sync issues, "Saved with keys your
    other devices don't have", each with a button that writes it again under the current keys.
  - It compares what its dropped roots carried with the approved chain and tells the person what
    is not on the approved chain, by kind. A device (`device:<id>`) a dropped root revoked that no
    root of the approved chain revokes: "Signing out <device> on <date> was not kept. Do it
    again?" (yes is a new sign-out, §5.6, even when that device's session has already ended). A
    code key a dropped root added that the approved chain's newest root does not hold: "The
    recovery code made on this device on <date> is not in use: throw it away. Keep the code you
    had before it." or, when the newest root holds a code key added since by another device,
    "… Keep the recovery code made on <date> on another of your devices.", dated by the root
    that added it (§4.2), and then "If you no longer have that one, make a new one now in
    Settings." (§5.7, "A new code at any time"). A code key (`recovery:<rid>`) a
    dropped root revoked and the approved chain did not is the code before it, still in use: it
    is not a sign-out and gets no prompt of its own, only the "keep the code you had before it" of
    the message before. A content token (`token:<id>`) a dropped root revoked is stage 4's to
    report (§6.9); stage 1 has none.
  - It settles its own proposals against the approved chain by their receipts (above). An
    unsettled one is applied if the approved chain's root of its epoch is the proposal; it is
    discarded, never pushed again, and the person told, if the replacement dropped its base (a
    proposal built on a dropped root can never be on the approved chain) or the approved chain
    has another root at its epoch. One with no base (setup's, a reset) is applied only if the
    approved chain carries that exact root (same epoch, kid and `mac`) and is discarded by the
    approval otherwise, whatever epochs the approved chain reaches: a reset at epoch 3 left
    unsettled when the person approves the device onto a chain of roots 1 and 2 found on an old
    device is never pushed after the release, so it can never start over the chain the device
    has just joined, and its code is void (§5.9 step 3). Any other stays unsettled only if its base is on the approved chain
    and that chain ends below its epoch (pushed again once released if it was never answered,
    else waiting for the root of its epoch). One recorded as discarded that is on the approved
    chain (same epoch, kid and `mac`) was applied after all: the device records that, ends the
    sessions its receipt lists, and tells the person ("Signing out <device> on <date> was done
    after all."). With a new code, what it says depends on the approved chain's newest root: if
    that root still holds the code's rid, "The recovery code made on this device on <date> is in
    use after all: keep it. If you no longer have it, make a new one now in Settings." (§5.7, "A
    new code at any time"); if a later root revoked it, "The
    recovery code made on this device on <date> was replaced since by a newer one: keep that
    one." Every proposal with a new code that the approved chain carries, whatever it was
    recorded as, is confirmed by the approval (above: the approver holds that chain), and the
    device says what confirmation says about the code before it. One recorded as applied that
    the replacement dropped is a dropped root, reported as the bullet before says.
- **No device ever wraps a root to a name revoked** by a root on its chain since the last reset,
  whatever the server says is active.
- **A device never adopts a `reset` root by itself.** One that holds a root and sees a `reset`
  root newer than it (which it cannot link to its own by `prev`; one below the start of its own
  chain is history, above) lists "This account may have been started over
  on another device" under Sync issues and stops writing as for any root it cannot place (above).
  A real reset signs it out on the server (§5.9) soon after; a false one, which only the operator
  can make, costs it writes until the person approves it, which the operator could cost it anyway
  by refusing its pushes. It does not carry on with its own chain, because the operator could
  otherwise dress a genuine root it withholds as a reset and keep the device sealing under a false
  one (§5.6 step 6).
- **A device's first root.** A keyless device gets its first root from a Link (§5.2), an approval
  whose code the person typed (§5.1 step 7: the root comes with a proof made from that code), or a
  recovery key, whose secret holds the account's anchor (§5.7); in each the person carries the
  secret, and never from a wrap alone. That secret vouches for one root t: the Link's (opened with
  `L`), the approved one (its kid and signing key in `proof`), or recovery's (the newest root wrapped
  to the recovery key on the chain from the anchor). Above epoch 1, t cannot be checked out alone:
  its `chain` needs the signing key of the root below, its `mac` covers the `mac` below, and a
  recovery key in its roster may have been verified under an earlier root. So before it adopts
  anything the device walks `prev` from t down to the root whose `prev` is null (epoch 1, or the
  newest reset), opening each root with the one above, and then checks every record on the way
  from the bottom up as "A root record checks out" says, each against the root below it, already
  checked. If any record fails, it adopts nothing and says so ("These keys don't check out. Try
  again, or approve this device from another one."). Otherwise it adopts t and every root below
  it, and takes newer roots by `prev` as any device does. An approval that replaces a chain walks
  the same way, stopping at the newest root it already holds (above).

  What a device keeps of its chain, from its first root on, is only what later checks need: for
  each root since the last reset its epoch, kid, `mac`, signing public key and `at` (to place a
  record of that epoch, to check a `chain` above it, and to date a code by the root that added it,
  above); each name a root revoked, with that root's epoch
  (never to wrap to it, and to report what a replaced chain carried); each recovery key verified
  on the chain, with its rid, kid, public key and the epoch it was verified under; the newest
  root's whole record (its roster, for the next rotation); and the newest `RKₑ`, which opens the
  older ones through `prev` when one is needed (a Link's maker reading a `key.device` under an
  older root, §5.2 step 5); and the receipts of its own proposals (above). After an approval
  replaced part of its chain it also keeps the dropped roots' `P`, only to read what was stored
  under them (above). This is not a cache the log can rebuild: the log may hold other
  records for the same epochs, so it is kept beside the keyring, as the pins of §4.7 are (§4.10).

  The walk costs, per root, one AES-GCM unwrap, two P-256 signature checks and one HMAC over a
  record of about 1 KB plus a quarter of a KB per roster name: a few milliseconds on a phone, so a
  hundred roots take well under a second and a thousand a few seconds, once, when the device first
  gets its keys. There is no bound and no checkpoint. Only the account's own devices make roots on
  the chain the person's secret vouches for, one for each change a person confirmed (a sign-out, a
  token revoked, a recovery), so the walk is as long as the account's own history since its last
  reset, which the operator cannot lengthen. A checkpoint could only let the device skip records,
  not trust more: t's `mac` already commits to every record below it, and the device needs every
  record's `revoked` and recovery keys anyway.
- **Exchange key pair** `Xₑ` (P-256 ECDH), made with each root epoch; the private half (PKCS#8)
  sealed under `Ringₑ` in the root record, the public half plain. Other accounts wrap grants to
  it.
- **Signing key pair** `Gₑ` (P-256 ECDSA), made with each root epoch the same way. It signs what
  other accounts must check: the next root (`chain`) and space epochs and grants (§4.11). Track
  F's account signing key (plan §5, F1) is this key.
- `GET /accounts/{id}/keys` → `{epochs: [{epoch, kid, p, exchange_public, sign_public, reason,
  at, self, chain}]}` for any signed-in caller, every epoch since the last reset. A device that
  pinned or verified epochs before a reset keeps its own copy of them; no other device needs them
  (§4.7).
- **Recovery keys**: two P-256 key pairs, made once, not per epoch. The **code key**: its private
  half wrapped under `Krec = HKDF(code secret, "chorus/v1/recovery-code")`; the **share key**
  (the friends' one, set up only if wanted): its private half wrapped under `Kf`, 32 random bytes
  split among friends (§5.8). What `Krec` or `Kf` protects is the private half together with the
  account's **anchor**: the root epoch `e₀` current when that recovery key was made and
  `SPKI(G_e₀)` (§4.9), so a recovering device accepts only roots that descend from it (§5.7).
  Each key anchors where it is made: a split made after the code has its own anchor, never the
  code's. Devices keep only the public halves. A recovery key holds roots as a device does: by
  being in a roster or an addition, so every later root is wrapped to it until a root revokes it.
  Neither rotates when devices change. A recovery key made together with a root (at setup, at a
  reset, a new code chosen at a sign-out, a new code made on its own with reason `code`) travels
  inside that root's record, in its `recovery`
  list (§4.8), so no stop leaves a root whose recovery record is missing. In stage 1 a code key is
  only ever made with a root, so it is in every later roster until a root revokes it; one made at
  any other time (a split among friends, stage 4) is its own `key.recovery`, an addition under the
  current root. Two recovery records never overwrite each other: each is its own row, keyed by its
  `rid` (§4.8), and which ones the account keeps is decided by roots alone. Replacing a code or a
  split retires the old `key.recovery`: the root it is made with, or else the next root, names its
  rid in `revoked`, and it gets no more wraps; until then it still opens the roots it was given. Of
  two code keys made at once, the later root's wins (above).
- **Account-private data** is sealed under `Pₑ` of the current root. `P` changes with the root:
  values sealed under an older `P` stay readable to every holder through `prev`, new writes use
  the new `P`, and the server's `stale_key` check knows the current one by the root's `p` (§8.2).

### 4.3 Audience keys

*Stage 2: not signed off. Do not build from this section.*

Families of account A: `followers`, `friends`, `following`, `bucket:<id>` (one per bucket), and
`open` for the `server` audience.

- Each family has epochs `AK(f, n)`, 32 random bytes; `key.audience` carries `ring` (the key
  sealed under A's `Ring` of the root it names), `prev` (`AK(f, n−1)` wrapped under `AK(f, n)`),
  the family's `members` when it was written, `as_of` (the HLC up to which `members` counts the
  family's additions and removals, §4.11), and a MAC over all of them (§4.8, §4.9). New members get the current
  epoch and read older ones through `prev`, as a new follower reads older posts today.
- Granted to each account in the family (`key.grant` to its exchange key). Who is in a family
  comes only from authenticated structure (§4.11): followers = accounts with A's authenticated
  `follow.accept`, not since ended; following = accounts A asked to follow by an authenticated
  request, not since ended; friends = both; a bucket = A's authenticated `bucket.assign`s not
  since undone (D-115, D-129).
- **New epoch** when an account leaves the family (follow ended or blocked, unassigned, bucket
  deleted), when a member account's root has a revoking change (§4.2: `signout`, `token`,
  `recovery`, an accepted `reset`; open point 8), and for every family of A, empty ones included,
  when A's own root changes (§4.11, restatement).
- Old epochs are never dropped: content sealed under them stays readable. Their records stay in
  the log, each device keeps every key it was ever granted, and recovery reaches them all.
  Because `prev` reaches back, whoever is granted a later epoch can open anything ever sealed for
  the family, items since narrowed or deleted included, if the operator hands it the old
  ciphertext. Narrowing a post or a part stops its delivery and seals what is written after for
  the narrower audience; it does not recall what was sealed before (§1.1).
- `open` has one epoch whose secret is published plain in its `key.audience` record, served to
  every signed-in account with the exchange keys (`GET /accounts/{id}/keys`, the `account` view):
  content for "everyone here" stays readable by every account and by the operator, as the plan
  said, but goes through the same code path as everything else.

### 4.4 Space keys

*Stage 3: not signed off. Do not build from this section.*

- Epochs `SK(s, n)` (`key.space_epoch`, listing the member accounts it is for, naming in `after`
  the live epoch it succeeds, carrying in `grants` its wrap to every listed account that has an
  exchange key, and signed by the account that wrote it). Older epochs, and epochs for accounts
  that get an exchange key later, are granted by `key.space_grant` (ECIES to its exchange key,
  signed by the granting account). No `prev` links. Which epochs a device accepts, and so may
  seal under, is §4.11's chain, anchored in each member's own account (`key.sealed`, §4.11).
- **The live chain.** Every epoch except a history epoch is live; each live epoch's `after` is
  the kid of the live epoch before it (null for the first), so the live epochs form one chain
  however history epochs are numbered between them. History epochs (`reason: history`, §9.4) are
  outside it: signed by a holder of the current live epoch, they name it in `after`, are for
  reading old messages only, and holding one gives no authority to write any epoch or grant.
- **New epoch** when: the space is first sealed (§9.2); a member leaves or is removed; an account
  **joins without `history`** (D-133, D-160); a member account's root has a revoking change
  (§4.2; the epoch's reason is `revoke`); a guest of an internal channel loses `view`. Its
  `grants` go to the previous live epoch's holders who are still present, and for a join to the
  joiner.
- Old epochs are kept as §4.3 says; each member's devices hold the epochs granted to it.
- **History.** A member with `history` is granted every epoch; one without gets only epochs that
  start at or after its join (`space_member.joined_at`, D-160). The server refuses a grant
  outside that (§4.8), so the key rule and the delivery rule are the same rule.
- **Who gives a member keys.** The device that invites (its person chose the joiner) grants in the
  same action: every epoch it holds to a joiner with `history`, or a new epoch to everyone and
  the joiner otherwise. When `history` is given later, the device of the person who gave it
  grants the older epochs it holds. No device grants an older epoch, or any epoch to an account
  that no signed epoch lists and no holder has granted, on its own (§4.11).
- **Internal spaces.** An internal space that has never had a guest has no epochs: its channels
  and messages are account-private data, sealed under the account's `P` (§2.1, stage 1). It gets
  epochs of its own only when it first has a guest of a shared channel (D-047); how, and what a
  guest then holds (open point 5), is this stage's.

### 4.5 Cards

*Stage 2: not signed off. Do not build from this section.*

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
  move keeps it), or a member account's root has a revoking change (§4.2); then every audience
  card is resealed.
- **Posts for everyone here** reach readers who hold none of A's family keys, so such a post
  carries its authors' cards in a sealed `author_cards` (Item; readable by all, like the post).
  A reader shows a name from the first it can open: the space card, the audience card, the
  profile view, the post's `author_cards`.
- **Space cards** (`space_id` set) are sealed under A's card key for that space,
  `CK(A, s, m)` (`family: "card:<space id>"`), wrapped under the space's current epoch with a
  `key.space_grant` A writes in the space. New epoch when someone leaves the space or a member
  account has a revoking change (§4.2; a space epoch with reason `leave` or `revoke`); then A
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

*Stage 2: not signed off. Do not build from this section. (Files are §3.6, stage 1.)*

- **Posts**: an item key `I` per post, made before `post.create` (with the post's id, so its
  `post.attachment`s, written first, can use it); every sealed field of the post, its edits and
  its attachments seal under `I`. `keys = {"<kid of I>": [["<audience kid>", "<wrap>"],
  …]}` (each list a wrap list, §4.9) wraps it under the current epoch of each audience family the post reaches (`private` →
  P; `buckets` → each bucket; `open` for everyone here). `post.set_visibility` carries new `keys`
  covering every item key of the post, and `auth`; only the person's device widens a post
(§4.11). Narrowing also makes a new item key for later edits.
  **After a revocation**, an edit makes a new item key `I′`, with wraps for the post's current
  audience in the edit's own `keys`, whenever any key that wraps the post's current item key is
  no longer the current epoch of its family (a follower removed, a device signed out, a token
  revoked) or, for a private post, no longer the current `P`. The edit and later ones seal under
  `I′`; earlier revisions stay under the key they were sealed with. A post's `keys` is the union
  by item key id of its ops' `keys`, a later op's list for an item key replacing an earlier one.
  A quote's own audience is its own; it borrows the quoted post's only for reading (D-127).
- **Files**: §3.6. Avatars and banners carry their key in the sealed `avatar_key`/`banner_key`
  beside the plain hash, and in the member's cards.

### 4.7 Other accounts' keys

*Stage 2: not signed off. Do not build from this section.*

A device wrapping to account B uses B's current exchange key from `GET /accounts/{id}/keys` (or
B's account view), and only from a **verified statement** (§4.9): one whose `self` signature
verifies under the signing key it names. So an exchange key the operator substitutes under B's
genuine signing key fails, since the operator can't sign for that key.

- **Pinning.** The first time, the device pins the whole verified statement of the first epoch
  of the chain the server presents as B's current one, the first since B's last reset (signing
  key, exchange key, `p`, reason, `at` together; trust on first use), never the signing key alone.
  For an epoch it has pinned or verified it refuses any different statement ("@b's keys
  changed").
- **Before a reset.** Epochs of B from before its last reset are used only by a device that had
  pinned or verified them before the reset. Nothing in this design asks any other device to verify
  a signature from before a reset: a newcomer to a space starts from its account's checkpoint or
  from an invitation, and reads older epochs through grants (§4.11). A starting point its
  account's checkpoint names (§4.11 (a)) needs no check of a signature its signer made before a
  reset: the checkpoint vouches for it.
- **Later epochs.** A later epoch is taken quietly only when its statement verifies (`self`) and
  its `chain` verifies epoch by epoch from the pinned one: each `key.root` after the first is
  signed by the signing key of the epoch before (§4.9, purpose `root`), which only B's devices
  hold, so the operator can't make one. A `reset`, a gap the device can't fill from
  `GET /accounts/{id}/keys`, or a statement or chain that doesn't verify shows "@b's keys changed"
  before anything is wrapped to B, and the old pin stays until the person accepts the new key. A
  reset the person accepts is pinned the same way, from its own verified statement.
- **Signatures by B** (`{by, e, s}` on space epochs and grants, §4.11) are checked with the
  signing key of B's root epoch `e`, taken from B's verified chain, never with the newest. So a
  record B signed before rotating still verifies on a device that rebuilds the space after the
  rotation. Every signed statement carries `at`, the signer's HLC, inside its signed fields
  (§4.9), as information only: no rule reads it.
- **B's floor.** What bounds an old signing key of B is B's floor for a live space epoch n: the
  root epoch of B whose exchange key B's wrap of n is addressed to. That is the `to` of B's entry
  in n's `grants`, which ends in the exchange key's kid; with none there, the highest such root
  epoch among the account-addressed grants of n to B that count (the ones that made B a holder).
  A signature by B on a successor of n, or on a grant of n, counts only if its `e` is at least
  B's floor for n; with no wrap of n to B, none counts. A revoking root change of B is followed by
  a new epoch of each space B is in, whose wrap goes to B's new exchange key (§4.11, §5.6), so a
  device B signed out, which holds only the old signing key, can sign nothing that counts on the
  new epoch or after it.
- **What remains.** On the epoch that was current at the sign-out, until its successor exists,
  that device can still sign a fork or a grant. A fork gains it no key it didn't already hold, the
  server refuses it (§4.8: the chain stays linear, and a signature must be by the author's current
  root), and it can mislead only a device that hasn't accepted the true successor (freshness,
  §1.1).

Advanced shows each account's 60-digit fingerprint (§4.9) of the signing key of the newest epoch
the device has verified from its pin, with that epoch's number; the account's own devices show
their current one. Compared in person at the same epoch (open point 9), equal fingerprints mean
the pin was genuine, and with it every exchange key since: each is bound to its signing key by
`self`, and each signing key to the one before by `chain`. So the fingerprint stays over the
signing key alone. Comparing it is what shows a key the operator swapped before the first pin;
nothing else can (§1.3). It shows nothing about who is in a list, or about a chat a device was
told is not sealed (§1.3).

### 4.8 The records

All are ops, so they sync, back up, restore and replicate like everything else. All are
`Action::Special` (their key is in the payload), written by a device session of the owning
account, never by the server or a token. None is eligible for the cold archive (D-166). Server
checks use plain fields only; MACs and signatures are checked by devices (§4.11).

| Kind (scope) | Payload | Row key | Server checks |
| --- | --- | --- | --- |
| `key.root` (account) | `{epoch, kid, p, exchange_public, exchange_private, sign_public, sign_private, reason, at, prev, chain, self, mac, wraps, roster, revoked, recovery}`; `wraps` = a wrap list (§4.9) of `[to, c]`, the new root wrapped to each name of its roster (§4.2: the previous root's roster and the additions under it the writing device verified, less what is revoked; at setup the writing device and the code key; at a reset N and its new code key); later recipients get a `key.wrap`; `roster` = a JSON array of pairs `[to, kid]`, one per `wraps` entry, with the same `to` in the same order, `kid` the 22-character id of the key that entry's wrap is addressed to: kid(seal key) for `device:<id>`, kid(public) for `recovery:<rid>`, kid(`TK`) for `token:<id>`; `revoked` = the names this change retires (`device:<id>`, `token:<id>`, `recovery:<rid>`), sorted by ASCII text with none twice, empty at setup; `recovery` = the `key.recovery` payloads made with this root (§4.2), each whole with its own `mac` and with `epoch` equal to this record's, sorted by `rid`'s ASCII text, empty when none; `p` = kid(`Pₑ`), so the server can tell the account's current private key (§8.2); the public halves are SPKI; the private halves PKCS#8 wrapped under `Ringₑ`; `reason` ∈ `setup`, `signout`, `token`, `recovery`, `code` (a new recovery code made on its own, §5.7), `reset`; `at` = the writing device's HLC for the record (26 characters, equal to the op's own HLC when written); `prev` = `RKₑ₋₁` wrapped under `RKₑ`; `self` = signature by `Gₑ` (§4.9, `root-self`); `chain` = signature by `Gₑ₋₁` (`root`); `mac` under `Kmacₑ` (`root`: the root fields, then `roster`, then `revoked`, then the `mac` of the root below, empty at epoch 1 or a `reset`); `prev` and `chain` null only at epoch 1 or `reset`; devices check the record as §4.2 says ("A root record checks out") and refuse it otherwise | epoch | `epoch` = latest + 1, else `conflict` (first wins); `reason` one of the six above; `p` 22 characters, projected as (account, epoch) → private kid; both SPKIs parse as P-256; `at` a valid HLC; `self` present with `self.e` = `epoch`; `prev` and `chain` both null if and only if `epoch` = 1 or `reason` = `reset`, otherwise both set with `chain.e` = `epoch` − 1; `mac` 43 characters; `wraps` has its own checks, not `key.wrap`'s: sorted by `to` with no `to` twice; each `c` 167 characters for `device:` and `recovery:`, 80 for `token:`; each `device:<id>` an active device of the account with a registered seal key; each `token:<id>` a live content token of the account; each `recovery:<rid>` the rid of an existing `key.recovery` of the account or of an entry of this record's `recovery`; no `to` that `revoked` names; nothing requires the root's own kid to be applied already; `roster` has exactly the `to` of `wraps`, in the same order, each `kid` 22 characters, a device's equal to kid of its registered seal key and a recovery key's to kid of its record's `public`; `revoked` sorted with none twice, each name a device, content token or recovery rid of the account; each `recovery` entry passes `key.recovery`'s checks except that its `epoch` must equal this record's (not an applied root), has a rid no record has used, is named in `wraps`, and is projected as that account's `key.recovery`; sizes; marks the account's unredeemed link invites `expired` (§5.2 step 6). |
| `key.wrap` (account) | `{kid, to, c}`; `to` = `device:<id>`, `recovery:<rid>` or `token:<id>`. A device approved by its code gets its first wrap inside its `key.device` (`approval`), never as a `key.wrap` | `kid\|to` | `kid` is one of the account's applied roots; the device is the account's, active, and has a `key.device` record or is named in the roster of an applied root (the setup device and a reset's device have no `key.device`, §4.2; the server can't check a MAC; devices do); the recovery or token exists; `c` is 167 (ECIES) or 80 (symmetric) characters. |
| `key.device` (account) | `{device_id, epoch, seal_public, link?, approval?, mac}`; `mac` under `Kmac` of `epoch` (§4.9, `device`); `link` (§4.9, `chorus-linked/1`) only on the record a device that redeemed a Link writes for itself; `approval` = `{c, proof}` only on the record a device writes for a device it approved by its code (§5.1 step 7): `c` the root of `epoch` wrapped to `seal_public` (the device row of §4.9's wraps), `proof` (§4.9); neither covered by `mac` | device | Active device of the account; `seal_public` equals its registered `seal_key`; `epoch` is an applied root; `mac` 43 characters; `link`, if present, 43 characters and the author is the device itself; `approval`, if present, `c` 167 characters, `proof` 43, the author another device of the account, and it is projected as that device's `key.wrap` of the root of `epoch` (with its `proof`), which devices read it as too. |
| `key.recovery` (account) | `{rid, kind: code \| shares, public, private, threshold?, holders?, epoch, mac}`; `private` = the recovery secret of §4.9 (the framed private half and anchor, `"chorus-recovery-key/1"`), wrapped under `Krec` or `Kf`, never a bare PKCS#8; `mac` under `Kmac` of `epoch` (`recovery`); its own record only when made apart from a root, else carried in that `key.root`'s `recovery` (§4.2) | `rid` (records never overwrite each other; a root's `revoked` retires one, §4.2) | P-256 public; `private` well formed; shares: 2 ≤ threshold ≤ holders ≤ 10, each holder an account (§5.8); `epoch` an applied root; `mac` 43 characters. |
| `key.token` (account) | `{token_id, root, ring, revoked, mac}`; `root` = the kid (22 characters) of the root whose `Ring` seals `ring`, not its epoch; `ring` = the token key `TK` (§6.9) wrapped under the `Ring` of `root`; a record whose `revoked` is set (`u8` 1 in its MAC) adds nothing (§4.2); `mac` under `Kmac` of `root` (`token`) | `token_id` | The token is the account's and has content access; `root` is the kid of an applied root. |
| `key.audience` (account) | Whole only in the account's own scope. A grant's recipient receives, in its `key` view, the filtered record `{family, epoch, kid, prev}` (and `open` for the `open` family): never `members`, `ring`, `root`, `as_of` or `mac`, which would show it the other followers and bucket members. `{family, epoch, kid, root, ring, prev, members, as_of, mac, open?}`; `root` = the kid of the root whose `Ring` seals `ring`; `members` = account ids, sorted (empty for `open` and the card families); `as_of` = the HLC (26 characters) up to which `members` counts the family's additions and removals: the writing device's HLC for the record; `mac` under `Kmac` of `root` (`audience`) | `family\|epoch` | Family valid and the author's (`followers`, `friends`, `following`, `open`, `bucket:<own live bucket>`, `card`, `card:<space it is in>`); `epoch` = latest + 1, else `conflict`; `root` an applied root; `members` within the family as the server's rows have it; `open` (the secret, plain) on family `open` only, which has one epoch. |
| `key.grant` (account) | `{kid, to, c}`; `to` = `account:<id>/<exchange kid>` or `key:<kid>` | `kid\|to` | `kid` is the author's applied audience or card epoch; an account recipient is in that family now (follows, buckets) and `to` names one of its exchange keys; a key recipient is one of the author's current family keys. Delivered to the recipient account as a `key` view. |
| `key.share` (account) | `{rid, to, x, c}` | `rid\|x` | The recipient follows or is followed by the author; `x` ≤ holders. Delivered to the holder as a `key` view. |
| `key.sealed` (account) | The account's checkpoint of a sealed scope (§4.11): `{scope, epoch, kid, root, at, gen, mac}`; `epoch` and `kid` = the newest live epoch of the space a device of the account accepts; `root` = the kid of the root whose `Kmac` makes `mac`; `at` = the writing device's HLC (information only); `gen` = an integer 0 ≤ `gen` < 2³², the highest `gen` of the account's counting checkpoints for the scope, one higher after "Use this device's copy" (§4.11); `mac` (`sealed`) | scope (the server's row is the last written; devices read every one in the log) | A space the account is or was in; `epoch` an applied live epoch of it whose kid is `kid`; `root` an applied root; `gen` an integer in range; `mac` 43 characters. |
| `card.set` (account) | `{space_id?, of_type, of_id, card, color?, avatar_blob?}` | `space\|type\|id` | `of_id` is the author's (D-119); the author is in `space_id`. |
| `key.space_epoch` (space) | `{epoch, kid, reason, covers?, after, members, grants, at, sig}`; `reason` ∈ `start`, `leave`, `join`, `revoke` (a member account's revoking change, §4.2), `history`; `covers` = `{from, until}` received-time range, history epochs only (§9.4); `after` = the kid of the live epoch it succeeds, null only for the space's first; for a history epoch, the current live epoch; `members` = the account ids it is for, sorted; `grants` = a wrap list (§4.9) of `[to, c]`, one per member account with an exchange key, `to` = `account:<id>/<exchange kid>`, `c` the ECIES wrap of the space-epoch row of §4.9; `at` = the writing device's HLC; `sig` by the writing account (`space-epoch`) | epoch | Author is a present member and `sig.by` is the author; `sig.e` is the author's current applied root epoch, else `stale_key`; `epoch` = latest + 1, else `conflict`; `after` is the kid of the space's current live epoch (null only when it has none), and for a live epoch, that epoch has no live successor yet, else `conflict` (these two are availability rules: devices hold the chain by §4.11); `members` are present members (members during `covers`, for history epochs); each `grants` entry names an account in `members` and one of its exchange keys, at most one per account, `c` 167 characters. Delivered to every member. |
| `key.space_grant` (space) | `{kid, to, c, at, sig?}`; `at` = the writing device's HLC; `sig` by the granting account on an account-addressed grant (`space-grant`) | `kid\|to` | `kid` is an applied epoch of this space, or the author's own `card:<space>` key; an account recipient has the scope and is entitled to that epoch (§4.4), `sig.by` is the author and `sig.e` the author's current applied root epoch, else `stale_key`; a key recipient is an epoch of this space. Delivered to every member, account-addressed ones too: the other members need the signed record to know who holds an epoch (§4.11), and `c` opens only for its recipient. |

Server tables (projections, rebuilt from the log; one migration): `key_root`, `key_wrap`,
`key_device`, `key_recovery`, `key_token`, `key_audience`, `key_grant`, `key_share`,
`key_sealed`, `card`, `space_key`, `space_grant`; plus `op.auth` (§4.11), `device.seal_key`,
`device.seal_sig`, `device_link` (§5.2), `recovery_request`, `recovery_release` (§5.8),
`op_reseal` (§9.4), `account.sealed_at`, `account.needs`.

**Who writes what.** Every device runs one pure rule, `chorus_core::keys::due(state)`, over the
structure it holds (its account scope, its spaces, `follow` and `key` views), counting only what
§4.2 and §4.11 accept, and writes what is due for keys it holds. For roots (stage 1): a
`key.wrap` of the current root to each addition under it that has none; for each name the device
itself added that is neither in the roster of the newest root it holds nor an addition under it,
and that no root on its chain revokes, a new record and wrap under that root (§4.2), a Link's maker
counting as its own every device whose `key.device`, under any root it has adopted since the last
reset, carries a `link` that verifies under a link key it keeps; never a wrap
to a revoked name, and no record written again after a rotation. A device stopped by a root it
cannot place (§4.2) writes nothing that is due until it is released; a linked device's own
bootstrap records (its `key.device` with `link` and its wrap to itself, §5.2 step 5) are not
`keys::due`'s and are the one write a stopped device makes. Stages 2 and 3 add, not signed
off: new epochs; grants to authenticated members that have none; card rewrites; after a root
change, whatever is not yet stated under the new root (§4.11); values whose authenticated
audience changed and that the device which changed it didn't finish resealing. It never adds a member,
widens an audience, adds a wrap to a post or grants an older space epoch on its own: those follow
a person's action on one device, which writes them in the same push (§4.11). Fixtures: `fixtures/keys/`.

**Epochs go alone.** A device that makes a new epoch (`key.root`, `key.audience`,
`key.space_epoch`) waits a random 0–30 s, pushes the epoch record with nothing that depends on
it, and writes nothing sealed or wrapped under the new key until the server acknowledges the
record `applied`. On `conflict` it forgets its key, adopts the winner and reseals anything
pending, except for a root: a root (a root change the person asked for, or setup's) is a
proposal, and `conflict` alone does not settle it, since a push repeated after a restart meets
`conflict` when its own record is applied. The device stops pushing it and keeps it until the
root of that epoch on a chain it adopts shows it applied or discarded; it is never written again
on top of the winner, a discarded one is told to the person, who does it again (§4.2, §5.1 step
4), and an unsettled or discarded proposal pins nothing. A winning epoch carries in the same op what every holder needs to adopt it, so it
strands nobody if its writer stops right after: a root its `wraps` to its whole roster and the
recovery keys made with it (`recovery`); an audience or card epoch its `ring`, which every device of the
account opens (follower grants are then `keys::due`'s on any of them); a space epoch its `grants`
to every member account with an exchange key. Every record that depends on an epoch names it
(`key.wrap.kid`, `key.device.epoch`,
`key.recovery.epoch`, `key.audience.root`, `key.token.root`, `key.sealed.kid`, `key.grant.kid`,
`key.space_grant.kid`, an envelope's `k`), and the server refuses one whose epoch is not an
applied record (`stale_key`). So two devices racing never leave a record sealed under a key that
lost.

### 4.9 Ids and derivations

Encodings used everywhere in this document:

```
u8, u16be, u32be, u64be   unsigned integers, big-endian
lp(x)    = u16be(byte length of x) ‖ x            x is bytes; a text is its UTF-8, with no terminator
lp32(x)  = u32be(byte length of x) ‖ x            for a payload, which may be up to 256 KiB
ls(xs)   = u16be(count) ‖ lp(x₁) ‖ lp(x₂) ‖ …     a list of texts, sorted bytewise ascending where said
b64(x)   = base64url of x, no padding
SPKI(Q)  = DER SubjectPublicKeyInfo of a P-256 public key, uncompressed point (91 bytes), as WebCrypto
           exports 'spki'; records carry b64(SPKI(Q)); in a statement, lp(SPKI(Q)) is the 91 DER
           bytes, never their base64url text (the one exception is seal_sig, §4.1, which signs text)
HKDF(x, label) = HKDF-SHA256(ikm = x, salt = empty, info = label), 32 bytes
kid(S)   = b64(HKDF(S, "chorus/v1/kid")[0..16])   22 characters, secret keys
kid(Q)   = b64(SHA-256(SPKI(Q))[0..16])           22 characters, public keys
```

A public key is accepted only as the 91-byte DER SubjectPublicKeyInfo of P-256: the fixed
26 bytes `3059301306072a8648ce3d020106082a8648ce3d030107034200`, then `0x04` and the 64 bytes of
x and y (27 fixed bytes in all), a point on the curve. A compressed or hybrid point, or any other
DER spelling, is refused (`bad_point`), so `kid(Q)` is one value per key.

Decoding is strict, so every byte string has exactly one text: base64url takes no padding and no
whitespace, and in base64url and Crockford base32 (below) the unused low bits of the last
character must be zero. `U` is not a Crockford symbol.

Core refuses to build a statement whose `lp` input is longer than 65 535 bytes or whose list has
more than 65 535 entries; it never truncates.

Key ids are 16 bytes: two keys of the attacker's own colliding would take 2⁶⁴ tries, and the
envelope grows by 11 characters over 8 bytes. Texts that name a key (`to`, `what`, `root`) use
these 22-character ids.

| Label | From | Gives |
| --- | --- | --- |
| `chorus/v1/seal` | any key or content key | AES-256-GCM key for envelopes |
| `chorus/v1/wrap` | any key | AES-256-GCM key for wrapping secrets under it |
| `chorus/v1/kid` | any secret key | its id (first 16 bytes) |
| `chorus/v1/account-private` | `RKₑ` | `Pₑ` |
| `chorus/v1/keyring` | `RKₑ` | `Ringₑ` |
| `chorus/v1/account-mac` | `RKₑ` | `Kmacₑ` (HMAC-SHA256 key) |
| `chorus/v1/ecies` | ECDH x-coordinate (salt = ephemeral ‖ recipient public, uncompressed) | ECIES key |
| `chorus/v1/link` | the Link secret `L` (16 bytes) | link key |
| `chorus/v1/recovery-code` | the code's 16 secret bytes | `Krec` |
| `chorus/v1/approve` | a comparison code's 10 secret bytes `a` | `Ka` (HMAC-SHA256 key) |
| `chorus/v1/token` | a token's key part `T` (32 bytes) | token key `TK` |
| `chorus/v1/file`, `chorus/v1/thumb` | a file key `F` | blob and thumbnail keys |

No other labels exist; every one is a distinct text and none is a prefix of another.

**Wraps.**

```
wrap AD   = "chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)
symmetric = b64(nonce(12) ‖ AES-256-GCM(HKDF(S, "chorus/v1/wrap"), nonce, secret, wrap AD))      80 chars for 32 bytes
ECIES     = b64(E(65, uncompressed) ‖ nonce(12) ‖ AES-256-GCM(K, nonce, secret, wrap AD))     167 chars for 32 bytes
            K = HKDF-SHA256(ikm = x, salt = E ‖ Q (both uncompressed), info = "chorus/v1/ecies"), 32 bytes
            x: the x coordinate of ECDH(e, Q) as 32 bytes, big-endian, zero-padded on the left
            e: a fresh ephemeral P-256 key; Q: the recipient's public key
```

`x` is what WebCrypto's `deriveBits({name: 'ECDH', public: Q}, e, 256)` returns and p256's
`SharedSecret::raw_secret_bytes()`; a leading zero byte is kept, never stripped (about one wrap in
256 has one).

The ephemeral key is made by the caller, not by core: native code passes 32 random bytes, taken
as a big-endian scalar and drawn again if zero or not below the curve order; the web makes it
with WebCrypto's `generateKey`. A vector gives the ephemeral private key (PKCS#8 and JWK), which
every platform imports. A reader refuses an `E` that is not a valid point on the curve.

"Wrapped under" a key `S` means the symmetric wrap with `S`; "to" a public key means ECIES. Every
wrap in this design, with its `what`, `to` and `context` (empty unless given):

| Secret | Wrap | `what` | `to` | `context` |
| --- | --- | --- | --- | --- |
| `RKₑ` to a device | ECIES to its seal key | kid(`RKₑ`) | `device:<id>` | |
| `RKₑ` to a recovery key | ECIES to its public key | kid(`RKₑ`) | `recovery:<rid>` | |
| `RKₑ` to a content token | under `TK` | kid(`RKₑ`) | `token:<id>` | |
| `RKₑ` for a Link | under the link key | kid(`RKₑ`) | `link` | |
| a root's `prev` | `RKₑ₋₁` under `RKₑ` | kid(`RKₑ₋₁`) | `key:<kid(RKₑ)>` | `prev` |
| `Xₑ`, `Gₑ` private halves (PKCS#8) | under `Ringₑ` | `x:<e>`, `g:<e>` | `ring:<kid(RKₑ)>` | |
| an audience or card key's `ring` | under the `Ring` of `root` | its kid | `ring:<root>` | |
| an audience or card epoch's `prev` | `K(f, n−1)` under `K(f, n)` | kid(`K(f, n−1)`) | `key:<kid(K(f, n))>` | `prev` |
| an audience or card key to an account | ECIES to its exchange key | its kid | `account:<id>/<exchange kid>` | |
| a card key to a family key | under the family key | kid(`CK`) | `key:<family kid>` | |
| a space epoch to an account | ECIES to its exchange key | kid(`SK`) | `account:<id>/<exchange kid>` | `space:<id>` |
| an older space epoch to a newer one (a key-addressed `key.space_grant`) | under `SK(s, n)` | kid of the older | `key:<kid(SK(s, n))>` | `space:<id>` |
| a space card key to a space epoch | under `SK(s, n)` | kid(`CK`) | `key:<kid(SK)>` | `space:<id>` |
| an item key in `keys` | under the audience key | kid(`I`) | `key:<audience kid>` | `post:<id>` |
| a `w` envelope's content key | under the audience key | `env` | `key:<audience kid>` | the envelope's AD bytes (§3.3) |
| a token key's `ring` | under the `Ring` of `root` | `token:<id>` | `ring:<root>` | |
| a recovery secret (below: the private half and the anchor) | under `Krec` or `Kf` | `recovery:<rid>` | `code` or `shares` | |
| a share to its holder | ECIES to its exchange key | `share:<rid>:<x>` | `account:<id>/<exchange kid>` | |
| a release to the recovering device | ECIES to that device's seal key | `release:<request id>:<x>` | `device:<id>` | |

A share's or a release's secret is `u8(x) ‖ y` (33 bytes, 168 characters ECIES). A recovery
secret, the plaintext `key.recovery.private` wraps:

```
"chorus-recovery-key/1" 0x00 lp(account id) u32be(e₀) lp(SPKI(G_e₀)) lp(PKCS#8 of the private half)
```

`e₀` is the root epoch current when this recovery key was made, and `G_e₀` that epoch's signing
key: the anchor of §5.7. A key made together with a new root (at setup, at a sign-out, at a reset,
§5.1, §5.6, §5.9) anchors at that root; a split made later anchors at the root current then.

**Wrap lists.** Where a record carries several wraps of one secret (an envelope's `w`, each list
in a post's `keys`, `key.root.wraps`, `key.space_epoch.grants`), the list is a JSON array of
pairs `[name, wrap]`, `name` the 22-character key id the wrap is under (in `wraps` and `grants`,
the wrap's `to`). Writers sort it by `name`'s ASCII text, ascending, and never list a
name twice (the order of the 22-character texts, which is not the order of the raw 16 bytes);
readers as well as the server refuse a list that is not sorted so or names a key twice (the
server `must_seal`; on a device the value fails, §8.3): one envelope has one text. Randomness
passed in for the wraps (nonces) is assigned to the entries in that sorted order. A reader then
tries each wrap under a key it holds, in list order, skips one that fails to open, and fails the
value only if none opens. Holding none of the named keys (`no_key`) and holding one and opening
none (`open_failed`) are different outcomes. In `wraps` and `grants` a device opens the entry
whose `to` names it.

PKCS#8 halves are as the platform exports them; readers accept any valid PKCS#8 for P-256.

**MACs** (made and checked only by the account's own devices):

```
mac = b64(HMAC-SHA256(Kmacₑ, "chorus-mac/1" 0x00 lp(purpose) lp(account id) ‖ fields))    43 characters
```

| Purpose | Carried in | Fields |
| --- | --- | --- |
| `root` | `key.root.mac` | the root fields (below), then roster (below), then ls(revoked) in the record's order, then lp(below), the `mac` of the root below as its 43-character text, empty at epoch 1 or a reset |
| `device` | `key.device.mac` | lp(device_id) lp(SPKI(seal key)) |
| `recovery` | `key.recovery.mac` | lp(rid) lp(kind) lp(SPKI(public)) lp(private) u8(threshold, 0 if none) ls(holders, sorted) |
| `token` | `key.token.mac` | lp(token_id) lp(root) lp(ring) u8(revoked: 1 or 0) |
| `sealed` | `key.sealed.mac` | lp(scope) u32be(epoch) lp(kid) lp(at) u32be(gen) |
| `audience` | `key.audience.mac` | lp(family) u32be(epoch) lp(kid) lp(root) lp(ring) lp(prev, empty if null) ls(members, sorted) lp(as_of) lp(open, empty if absent) |
| `op` | an op's `auth.m` (§4.11) | lp(id) lp(kind) lp(scope) lp(entity_id, empty if none) lp(hlc, its 26-character text) lp32(canonical payload) |
| `follow` | a follow request's `auth.m` | lp(target account id) u64be(at) |

Texts are the record's own strings (ids, base64url values as their ASCII). The canonical payload
is core's canonical JSON of the payload as sent, envelopes included (serde_json, compact, object
keys sorted): every platform gets it from core (wasm on the web), never from its own JSON writer.

**Signatures** (made by an account's devices, checked by other accounts through §4.7):

```
sig = ECDSA P-256 with SHA-256, by Gₑ, over "chorus-sig/1" 0x00 lp(purpose) lp(account id) u32be(e) ‖ fields
carried as {"by": <account id>, "e": <e>, "s": b64(r ‖ s)}     r and s 32 bytes each, 86 characters
```

`e` is the root epoch of the signing key, not of what is signed: a `key.root` of epoch 5 carries a
`chain` with `e` = 4 and, in its fields, `u32be(5)`.

| Purpose | Signed by | Fields |
| --- | --- | --- |
| `root` (`key.root.chain`) | `Gₑ₋₁` of the account | the root fields |
| `root-self` (`key.root.self`) | `Gₑ` of the account (so `e` = `epoch`) | the root fields |
| `space-epoch` (`key.space_epoch.sig`) | the writing account | lp(space id) u32be(epoch) lp(kid) lp(reason) covers lp(after, empty if null) ls(members, sorted) grants lp(at) |
| `space-grant` (`key.space_grant.sig`) | the granting account | lp(space id) lp(kid) lp(to) lp(c) lp(at) |

The **root fields**, one statement for `self`, `chain` and `mac`:

```
u32be(epoch) lp(kid) lp(p) lp(SPKI(Xₑ)) lp(SPKI(Gₑ)) lp(reason) lp(at)
```

The account id is in the frame (`lp(account id)` of the MAC or the signature). `at` in every
statement is the 26-character HLC text, and a record carries it as that text. The roster and
`revoked` are in the MAC only, not in the statement `self` and `chain` sign: other accounts never
see them, and `GET /accounts/{id}/keys` doesn't return them. In the MAC:

```
roster = u16be(count) ‖ (lp(to) lp(kid)) × count      in the record's order (sorted by `to`), kid its 22-character text
```

`roster` and `revoked` go into the MAC in the record's own order, which must already be sorted
by ASCII text with no name twice: a device refuses a record whose lists are not (§4.2), and never
sorts them itself before checking. The `mac` of the root below chains the MACs: root e + 1's
`mac` covers root e's, so a device that walks `prev` through a root it never held reads that
root's roster and `revoked` only as its successor committed to them. Without it, a device signed
out at e + 1, which holds `RKₑ`, could show a device catching up a variant of root e with the same
statement and a valid `mac` but a revocation left out, and that device's adder rule (§4.2) would
add the revoked device again.

The `recovery` entries of a `key.root` are not in its MAC; each carries its own (`recovery`), and
the roster binds each one's rid to the kid of its public key; a device refuses a root whose
roster names a recovery key it has no verified record for (§4.2).

`covers` is `u8(0)`, or `u8(1) u64be(from) u64be(until)` for a history epoch. `grants` is
`u16be(count) ‖ (lp(to) lp(c)) × count`, in the list's sorted order, `c` its base64url text. Verifiers accept
either `s` or its negation (WebCrypto doesn't normalise). Core signs deterministically (RFC
6979), so its signatures are fixed bytes in the vectors; WebCrypto's are random and are checked
by verifying them.

**Comparison codes** (§4.2, §5.1 step 7, §5.2 steps 5 and 6, §5.8 step 5). The code is a secret, not a hash
of public values. The device being approved, or the recovering device, draws 10 random bytes `a`,
shows them as the code and never sends them. A recovering device draws one `a` per holder of the
split (below):

```
code     = Crockford base32 of a, 16 characters shown XXXX-XXXX-XXXX-XXXX
Ka       = HKDF(a, "chorus/v1/approve")
approve  = b64(HMAC-SHA256(Ka, "chorus-approve/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key))))
request  = b64(HMAC-SHA256(Ka_h, "chorus-recovery-request/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key)) lp(holder account id)))
proof    = b64(HMAC-SHA256(Ka, "chorus-approved/1" 0x00 lp(account id) lp(device id) lp(kid(RKₑ)) lp(SPKI(Gₑ))))
```

Each is 43 characters; `device id` is the requesting device's (for a recovery request, the
keyless device N's, which it knows before it asks); `kid(RKₑ)` is its 22-character text. The
device publishes its tag with its request (`approve` with `PUT /devices/seal-key`, `request` with
`POST /recovery/requests`).

**One code per friend.** A recovering device reads the holders from the account's
`key.recovery {kind: shares}`, draws a separate 10-byte `a_h` for each holder h (in the order of
`holders`, sorted), and shows a short list, "For @b: XXXX-XXXX-XXXX-XXXX", one line per holder.
`Ka_h = HKDF(a_h, "chorus/v1/approve")`, and h's `request` tag is computed under `Ka_h` with h's
account id last in its statement, as above. The request carries `tags`, a JSON array of
`[holder account id, tag]` pairs sorted by the account id's text, one per holder, none twice. A
holder's device checks only its own entry: it decodes the code typed on it, recomputes the tag
over the request it is shown and its own account id, and refuses on a mismatch or a missing entry.
A dishonest friend learns only its own code, so it can't make a request that another friend's
device would approve, even with the operator's help. The device the person types the code on decodes `a` (as the recovery
code is decoded), recomputes the tag over the record the server shows it and refuses on a
mismatch. The operator sees the tag but not `a`, so it can't make a matching record for its own
key; grinding `a` from a tag offline takes about 2⁸⁰ HMACs, against the minutes to days the code
is live. The approving device writes `proof` beside the root wrap, both in its `key.device` for the approved device (§4.8, `key.device.approval`),
and the approved device adopts that root only if `proof` verifies with its own `a` over the
root's kid and signing key (and the root record verifies), so the root it starts from is the one
the person's other device holds. The root itself is still wrapped by ECIES to the seal key, never
under a key derived from the code: a wrap under an 80-bit key could be ground offline for ever,
while a tag or a proof only has to hold while the code is live. A device keeps `a` until it is
approved or recovered, or draws a new one when the person asks for a new code.

**Linked devices** (§4.2, §5.2). The device that redeemed a Link puts in its own `key.device`:

```
link = b64(HMAC-SHA256(HKDF(L, "chorus/v1/link"), "chorus-linked/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key))))
```

43 characters, keyed by the link key itself (the Link's wrap of `RKₑ` is under
`HKDF(link key, "chorus/v1/wrap")`, a different key). `device id` and `seal key` are the linked
device's. The Link's maker recomputes it with the link key it kept; nobody else can make or check
it, the server included, since `L` travels only in the URL fragment.

**Fingerprints** (§4.7):

```
fp = SHA-512("chorus-fingerprint/1" 0x00 lp(account id) lp(SPKI(G)))[0..60]
```

for the pinned signing key `G`; shown as 12 groups of 5 digits, group i = u40be(fp[5i..5i+5]) mod
100 000, zero-padded.

**The recovery code (D-342).** Draw the same 16 random bytes `s` (128 bits of entropy). Encode using
the BIP-39 English 2048-word list, pinned to the list in
https://github.com/bitcoin/bips/blob/master/bip-0039/english.txt and [BIP-39’s mnemonic encoding
specification](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki). Pin the list’s UTF-8
LF bytes (including the final LF) to SHA-256
`2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda`. Use only its mnemonic encoding,
never BIP-39’s mnemonic-to-seed PBKDF2: `Krec` still derives from `s` as above. Append the first
four bits of SHA-256(s), read the 132 bits most significant first as twelve 11-bit indices, and
display twelve words.

- *The canonical string* is the twelve words, lowercase as in the list, joined by single spaces
  (U+0020), with nothing before the first or after the last (no trailing newline); it is ASCII,
  so its UTF-8 bytes are its characters. The screen and the printable page show it (the page may
  number the words or break the line between them, as layout; what is copied is the string), and
  the QR's payload is exactly those bytes (byte mode).
- *Decoding* an input: (1) remove ASCII whitespace (U+0009, U+000A, U+000C, U+000D, U+0020) at
  both ends; (2) split on runs of ASCII whitespace; (3) map A–Z to a–z and change nothing else:
  no Unicode case folding, no NFKD or other normalization; (4) require exactly twelve tokens,
  each a word of the list, compared as bytes; (5) rebuild the 132 bits and check the four
  checksum bits; only then is `s` used. Any other code point, a no-break space (U+00A0), U+0085,
  U+FEFF, an ideographic space or a full-width letter included, is part of a token, so that
  token is not a word of the list. A wrong token or checksum is a typo ("Check the words") and
  nothing is derived. The four-bit check detects 15/16 random errors, rather than the former
  32-bit check.

This replaces the former four-byte labelled checksum and Crockford text encoding, not `s`,
`Krec`, recovery-secret bytes, MAC/signature statements, or wrap bytes. The list loads only with
the lazy setup/recovery screen. §5.1 and §5.7 use this encoding. Fixtures replace text/checksum vectors, including all-zero s → eleven “abandon” words
and “about”, round trips, unknown words and checksum failure; underlying secret/derivation vectors
stay unchanged.

**Shamir.** GF(2⁸) with the polynomial 0x11b, byte by byte over the 32 bytes of `Kf`, x = 1…n.
The passed-in randomness is 32·(t − 1) bytes for threshold t: coefficient k (1 ≤ k < t) of byte j
is byte j·(t − 1) + k − 1. Share x is `u8(x) ‖ y`, y the 32 evaluations at x. Lagrange at 0 to
combine. In core, about sixty lines, no dependency.

### 4.10 Where devices keep keys

- **Web: the vault (D-344).** A stolen browser profile must not give anyone the account's keys,
  its session, or anything the app has opened. So nothing the web app stores is plain except the
  short list below: every other stored value is a **vault record**, encrypted under a random
  **vault key** that only the person's unlock passphrase opens. Opened data is in memory only, and
  only while the app is unlocked.

  *What is protected.* Everything the app writes to IndexedDB, Cache Storage, localStorage or
  sessionStorage: the device's authentication key and seal key, its session and device record,
  the keyring, the chain summary, dropped `P` keys, recorded proposals and receipts, a recovering
  device's recovery secret (§5.7), kept Link keys `L` (§5.2), key pins (§4.7), sealed-scope
  markers (§9.2); every op as stored (the op as received and the opened payload beside it, §3.7),
  the `pending_seal` queue, the outbox and the unsaved-ops journal among them; the projection
  snapshot, sync metadata and clock; drafts; files waiting to upload and the offline file cache
  (`blobs-v1`, which holds every cached file as a vault record, sealed or not); settings and
  per-device UI state. The search index (§6.1) is built in memory after unlock and never stored.
  **Plain, and nothing else.** Every plain storage key is a fixed name or an opaque random id;
  none is made from an account, space, member, contact, file or text, and the lookup from a role
  and a name to its storage key is inside the vault (the role table below gives each key):
  - IndexedDB `chorus`: in `kv`, the header under `vault`, the revocation count under `revoke`
    and the flag `erase-pending` while an erase is unfinished (*Lock*, *Erase*), and the fixed
    `v1.…` names of the role table; in `ops`, the op ids; in
    `blob_uploads`, opaque file ids.
  - Cache Storage `blobs-v1`: request URLs `/vault/f/<opaque id>`.
  - localStorage: `chorus-v1-drafts`, `chorus-v1-ui`, `chorus-unsaved-ops` (whose list carries
    op ids beside the records), the appearance preferences (theme, accent, text size, so that the
    unlock screen looks right) and flags that carry no id and no text (the install prompt's, the
    name notice's), and `chorus-vault`, the marker that a vault release has made a vault here
    (*Old-build pages*). sessionStorage: `chorus-v1-drafts` and `chorus-v1-ui`.
  - Only during a move from an older build (*Enrolment*): the entries still to move, and the old
    device's record with its key pair until the move ends.

  An opaque id is 16 random bytes in b64, drawn when a file is first stored; the `files` record
  maps each file's hash to it. Anything stored later that is not on this list is a vault record
  under a fixed `v1.` name or an opaque id.

  *The choice, and what it costs.* The other way was to keep opened data in memory only and
  rebuild it at every unlock: at 100 000 ops that is projecting without a snapshot (6.7 s,
  CLIENTS §4.3) plus opening every sealed field again (0.05–0.2 ms each, §10), so the app would
  show nothing for 10 s or more after each unlock, offline too, against D-070's 2 s. Encrypting
  each stored record keeps the snapshot, and with it the opening path. Measured with WebCrypto in
  Node 26 on the owner's PC (2026-11-17, two runs); a browser's cost per call is estimated at 2–3×
  this, and a mid-range phone at 3–5× a PC:

  | Step | Measured | Effect |
  | --- | --- | --- |
  | Unlock: PBKDF2, 600 000 iterations | 133–143 ms | once per unlock |
  | Snapshot, 32 MB at 100 000 ops: decrypt at open, encrypt per write | 32–41 ms, 33–34 ms | opening from the snapshot (0.35 s to mounted, CLIENTS §4.3) becomes about 0.55 s on a PC, estimated ≤ 0.8 s in a desktop browser and 1.2–1.8 s on a phone, counted from the passphrase's entry, against D-070's 2 s; the write runs off the main thread, every 10 s at most |
  | Op records of about 300 bytes, 5 000 at a time | encrypt 71–84 ms, decrypt 77–79 ms (about 15 µs each) | 100 000 ops decrypt in 1.4 s on a PC, estimated 3–4 s in a browser, inside the background slices that already read 5 000 at a time: "ready to sync" at 100 000 ops goes from 4.4 s to an estimated 6–9 s; the first screen does not wait for it |
  | One op written (a send) | about 15 µs | after the render, off the 50 ms path |
  | A 50 000-message channel's first screen | nothing | read from memory; ≤ 150 ms unchanged |
  | Storage | 29 bytes a record | 100 000 ops: about +2.9 MB on 31 MB |

  E1 measures these in Chromium with `web/perf/open.spec.ts`, and the reconnect budget with them.
  If decrypting 100 000 op records takes more than 2 s there, ops are stored in pages of
  consecutive ids instead of one record each; that changes the `op` row below and needs its own
  decision first.

  *Format.* `lp`, `u8` and `b64` are §4.9's. Version 1 is exactly this; a reader refuses anything
  else before it derives anything.

  ```
  KEK  = PBKDF2-HMAC-SHA-256(password = the UTF-8 bytes of the passphrase exactly as typed (no
         trimming, no normalization), salt = 16 random bytes, iterations = 600 000, length = 32 bytes),
         imported as a non-extractable AES-GCM key
  VK   = 32 random bytes, the vault key; imported at unlock as a non-extractable AES-GCM key
  AD(role, name)          = lp("chorus-web-vault/1") ‖ lp(vault_id) ‖ lp(role) ‖ lp(name)
  rec(key, role, name, x) = u8(1) ‖ n ‖ AES-256-GCM(key, nonce n, AD(role, name), x)
         n: 12 random bytes, fresh for every write; the GCM output is the ciphertext and its 16-byte tag
  header = this UTF-8 text, members in this order, no whitespace:
         {"v":1,"kdf":"pbkdf2-sha256","iter":600000,"salt":"<b64 of 16 bytes>","vault":"<b64 of 16 bytes>","key":"<b64 of rec(KEK, "vault.key", "", VK)>"}
  ```

  The header is stored as that text in `kv` under `vault`. `vault_id` is 16 random bytes drawn
  with the vault and never changes (every record's AD binds it). A reader accepts a header only
  with exactly these six members, `v` 1, `kdf` `pbkdf2-sha256`, `iter` 600000, `salt` and `vault`
  decoding to 16 bytes and `key` to 61 bytes that start with `0x01`; and a record only if its
  first byte is `0x01` and it has at least 29 bytes. Anything else is "This browser's copy is from
  a newer app, or damaged", and nothing is derived (a move from an older build reads its legacy
  entries by its own rule, *Enrolment*). A
  record that fails its tag under the current vault in a tab's own sessionStorage (written under a
  vault erased since, which could not reach that tab, *Erase*) is discarded when found, never
  treated as damage. Records are stored as bytes: an IndexedDB value `{r:
  rec}` (`{id, r}` in `ops` and `blob_uploads`), a Cache Storage response's body, and `b64(rec)`
  in localStorage and sessionStorage. Under one `VK` a device stays far below 2³² writes (a write
  per op and a snapshot every 10 s at most is about 3.5 million a year).

  Two records are under `KEK`, not `VK`: the device key and the seal key. `KEK` is held only
  during an unlock or a passphrase change, so a script running in an unlocked page, which can use
  `VK` to decrypt every other record (the keyring's secrets, Link keys, the replica) and keep what
  it reads, cannot read the bytes of those two keys without the passphrase; it can use their
  handles while the page is unlocked. That is the running-app limit (§1.3): a script that captures
  the passphrase as it is typed gets everything.

  | Role | Name in AD | Plaintext | Storage key |
  | --- | --- | --- | --- |
  | `vault.key` | empty | the 32 bytes of `VK`, under `KEK` | the header's `key` |
  | `device.auth` | empty | PKCS#8 DER of the device key (ECDSA P-256), as WebCrypto exports `pkcs8`, under `KEK` | `kv` `v1.device.auth` |
  | `device.seal` | empty | PKCS#8 DER of the seal key (ECDH P-256), under `KEK` | `kv` `v1.device.seal` |
  | `device` | empty | UTF-8 JSON of the device record without its keys: `device_id`, `short_id`, `account_id`, `is_admin`, `session`, `expires_at` and the signed-out fields | `kv` `v1.device` |
  | `move` | empty | UTF-8 JSON of a move's state (*Enrolment*) | `kv` `v1.move` |
  | `keyring` | empty | UTF-8 JSON object: key id → `{"role", "epoch", "secret"}`, `secret` the b64 of the key's bytes | `kv` `v1.keyring` |
  | `chain` | empty | UTF-8 JSON of what the device keeps of its chain (below; §4.2, "A device's first root"), dropped `P` included | `kv` `v1.chain` |
  | `proposals` | empty | UTF-8 JSON object: proposed root's kid → the proposal and its receipt (§4.2) | `kv` `v1.proposals` |
  | `recovery` | empty | the 16 bytes `s` a recovering device keeps (§5.7) | `kv` `v1.recovery` |
  | `links` | empty | UTF-8 JSON object: `link_kid` → b64 of the 16 bytes of `L` | `kv` `v1.links` |
  | `pins` | empty | UTF-8 JSON object: other account's id → its pin (§4.7, stage 2) | `kv` `v1.pins` |
  | `sealed` | empty | UTF-8 JSON object: scope (`account:<id>`, `space:<id>`) → its sealed marker (§9.2) | `kv` `v1.sealed` |
  | `files` | empty | UTF-8 JSON object: file hash → `{"id": <opaque id>}`, for the cached downloads in `blobs-v1` | `kv` `v1.files` |
  | `settings` | empty | UTF-8 JSON object: setting's key → value | `kv` `v1.settings` |
  | `snapshot`, `meta`, `hlc` | empty | UTF-8 JSON, as today | `kv` `v1.snapshot`, `v1.meta`, `v1.hlc` |
  | `op` | the op id | UTF-8 JSON of the stored op, as today | `ops` `{id, r}`; the journal |
  | `upload` | the opaque id | `lp(the file's hash) ‖ the file's bytes`: the record carries its own map entry | `blob_uploads` `{id, r}` |
  | `blob` | the opaque id | the bytes as fetched | `blobs-v1` `/vault/f/<opaque id>` |
  | `drafts.local`, `drafts.session` | empty | UTF-8 JSON object: draft's context key → draft, as today | `chorus-v1-drafts` in localStorage, in sessionStorage |
  | `ui.local`, `ui.session` | empty | UTF-8 JSON object: setting → value (collapsed groups, the chat folder) | `chorus-v1-ui` in localStorage, in sessionStorage |

  What used to be one entry per name (pins, sealed markers, Link keys, keyring keys, drafts) is
  now one record per role holding a JSON object, so no id reaches a storage key. Each is small
  (the keyring a few tens of KB at most) and rewritten whole when it changes. A file waiting to
  upload is the only copy of its bytes, so its record is self-contained: one IndexedDB put of
  `{id, r}` holds the bytes and the file's hash together, nothing else has to be written with it,
  and nothing ever deletes it but its upload's success. The app learns the pending uploads' hashes
  by opening the `blob_uploads` records at unlock (there are few). `files` maps only the cached
  downloads in `blobs-v1`, which can always be fetched again; it grows with use (one entry per
  cached file) and is rewritten at most once a second. At start a `blobs-v1` entry whose opaque id
  `files` doesn't hold (its map write was lost to a stop) is deleted, and a `files` entry with no cache entry is dropped; the file is fetched
  again when it is next needed. The sweep never looks at `blob_uploads`. A JSON plaintext is read by parsing it, never compared as bytes.
  The unsaved-ops journal (`chorus-unsaved-ops`) is the UTF-8 JSON list `[{"id": <op id>, "r":
  <b64 of rec>}, …]`, merged by `id` as today. `pagehide` cannot wait for encryption, so each op's
  record is made when the op is (before its IndexedDB write), and the journal writes records
  already made; an op made within a millisecond of the page dying, whose record is not ready, is
  lost as it would be with no journal.

  *One active tab (D-345a).* Only one tab of Chorus per browser profile is **active** at a time:
  the one holding the exclusive Web Lock `chorus-active` (`navigator.locks.request` with mode
  `exclusive`), which it takes before it asks for the passphrase and holds for as long as it is
  unlocked or running a move or an erase, its callback's promise left unsettled. **A tab without
  the lock never opens the vault, never writes any store (IndexedDB, Cache Storage, localStorage,
  sessionStorage) and never renews a worker lease**; it renders only the screens below from code
  and the plain appearance preferences. So every unlock, write, lock, passphrase change, erase,
  new vault and move happens in the one holder. Inside the holder, the operations that change the
  vault (lock, erase, a passphrase change, each step of a move) run one at a time, and a lock or
  an erase first stops new edits, timers, lease renewals and lease replies, then waits for this
  tab's own handlers already running (*Lock*), so one tab's overlapping asynchronous code cannot
  interleave with them.
  - *A second tab* (a new tab, or any tab while another holds the lock; `ifAvailable` finds it
    held) shows "Chorus is open in another tab. Switch to that tab, or close it, to use Chorus
    here." and a "Use it here" button. A tab granted the lock draws a random holder id and posts
    `active` with it on the `chorus-active` `BroadcastChannel`, and answers a `who` with it; a
    waiting tab that has not heard one asks `who`. The button first enqueues a request for the
    lock, then posts `use-here` naming the holder id it targets, so the release cannot happen
    before the request is queued and only that holder acts on it. The holder locks (*Lock*) and
    releases; if an erase or a move is running it finishes that first (its screen says so), then
    locks and releases. The queued request is granted and that tab asks for the passphrase. A
    waiting tab aborts its queued request (`AbortSignal`) when it hears `active` from a holder id
    other than the one it targeted, so it never becomes active without being asked again and a
    late `active` from the holder it now targets cancels nothing; its button enqueues afresh. The
    lock is never stolen (`steal` is not used): a holder that doesn't answer (frozen, busy, hung)
    keeps it, and after 10 s the waiting tab says "The other Chorus tab isn't answering. Switch to
    it, or close it, to continue here." No page can close or focus another tab; closing it
    releases the lock. Stealing would let a holder that was frozen go on writing after it lost
    the lock, which is what this rule removes.
  - *A waiting tab probes again* with `ifAvailable` whenever it gains focus or becomes visible: if
    the lock is free (the active tab closed or crashed, and nobody is queued), it takes it and
    shows the unlock screen.
  - *Closing and crashing:* closing the active tab, or the browser, releases the lock, and so does
    a crash of the tab or the browser (browsers release a gone page's Web Locks). Work not yet
    saved is lost as in any crash. A tab that held no lock leaves nothing to release.
  - *A notification click* opens or focuses the active tab: the worker knows its client id from
    the last lease (§6.2), navigates and focuses that client if it is still there, otherwise
    focuses any Chorus tab (which probes the lock on focus: free, it asks the passphrase; held, it
    shows the waiting screen), and otherwise opens a window, which takes the lock and asks for the
    passphrase.
  - *Another browser profile, or a private window,* has its own storage and its own Web Locks: it
    is another device with its own enrolment and vault, its own active tab and its own
    passphrase, and is unaffected by this one.
  - Web Locks and WebCrypto both exist only in a secure context, so a plain-http address, where
    neither does, has no vault at all and cannot seal (the device stays read-only for sealed
    data, as one without `seal1`, §9.1).

  *Unlock.* The tab takes `chorus-active` first and finishes any pending erase (*Erase*), which
  needs no key, then asks for the passphrase. It derives `KEK`,
  opens `VK` and imports it non-extractable, opens `device.auth` and `device.seal` (under `KEK`)
  and imports them non-extractable, drops `KEK` and zeroes every byte it opened, and opens the
  keyring's secrets as non-extractable handles the same way, reads `revoke` for its leases
  (§6.2), absorbs any legacy entry an older page left (*Old-build pages*, "After Finish"; this
  needs `VK`, so it comes here, before the tab shows, syncs or grants a lease), and moves its own
  sessionStorage if it holds old keys (*Old-build pages*); then it shows what it opened. No
  other tab can lock, erase or replace the vault meanwhile, because only the holder can. A wrong
  passphrase fails the tag of the header's `key`: "That isn't the passphrase." No attempt count:
  the guessing that matters is offline. Every page that becomes active asks for the passphrase,
  including a reload of the active tab (the "A new version of Chorus is ready · Reload" one
  included) and a tab the browser discarded and restores. No tab ever gives its handles to
  another.

  *Changing the passphrase* (Settings › Advanced, this browser). `VK` in memory is a
  non-extractable handle and is never exported; the change works from the stored bytes. The
  person types the current passphrase and the new one twice. The app derives the old `KEK` from
  the current passphrase and the header's salt, opens the header's `key` to the 32 bytes of `VK`
  and `device.auth` and `device.seal` to their PKCS#8 bytes (a wrong current passphrase fails the
  tag, and nothing changes); draws a new 16-byte salt and a fresh 12-byte nonce for each of the
  three; derives the new `KEK`; makes the new header (the same `vault_id`, the new salt, `key` =
  rec(new `KEK`, "vault.key", "", `VK`)) and the two device records under the new `KEK`; and
  writes all three in one IndexedDB `kv` transaction, every record encrypted before the
  transaction opens; only the active tab can do this, so no other change can run beside it.
  Then it zeroes the opened bytes and drops both `KEK`s. Every record under `VK` is untouched. A stop before the transaction
  commits leaves the old passphrase working; after it, the new one; never both and never
  neither.

  *Lock.* "Lock" is in the account menu (Basic), and "Use it here" in another tab asks for it. The
  **revocation count** is the plain `kv` entry `revoke`, a JSON integer (absent is 0) that only
  rises and that no erase deletes; every worker generation reads it (§6.2), and a tab reads it
  whenever it enters an unlocked state (*Unlock*, a vault made by enrolment or by a move's Make,
  a new vault after an erase), before it posts any lease. The active tab:
  (1) *stops*: no new edits, timers, lease renewals or lease replies, and it closes the sync
  socket; (2) *revokes*: adds one to `revoke` in one IndexedDB transaction and waits for the
  commit, before anything else reaches the worker or the stores; if the commit fails (a full
  disk), the tab stays stopped, keeps the lock and its keys, posts no lease, and offers only "Try
  again"; (3) *drains*: waits for this tab's own handlers and writes already running, and, only if
  it is unlocked, writes its pending replica state (the snapshot, the journal, drafts) as records;
  if a write fails it keeps the lock and its keys, says what could not be saved, and offers "Try
  again" or "Lock anyway" (losing that state, said), renewing no lease meanwhile; (4) posts `lock`
  to the service worker and closes every notification of this site tagged as opened
  (`registration.getNotifications()`, §6.2); (5) drops its handles and everything opened by
  reloading to the unlock screen, which releases `chorus-active` as the page goes. No other tab
  holds keys or writes, so none has to learn of it. Closing the active tab, or the browser, locks
  by losing the memory without raising `revoke`; the lease's expiry then bounds it (§6.2).

  *Erase* (a sign-out, D-152, or "Forgot the passphrase?") runs in the active tab, holding the
  lock: step 1 as for a lock; step 2 commits `revoke` + 1 and the plain `kv` flag `erase-pending`
  in one transaction (the boundary); step 3 drains without writing anything, drops the unsent ops
  in memory and turns off the `pagehide` journal, since everything is being erased; step 4; then
  it deletes every store except `revoke` and `erase-pending`, and only when every deletion has
  succeeded it clears `erase-pending` and releases the lock (reloading to onboarding). **Every
  tab that takes the lock looks for `erase-pending` first** and, if it is set, finishes the erase
  the same way before any unlock, move, enrolment or lease: a stop anywhere after the commit, with
  the header and keys still there or some stores deleted, is never opened as a vault. A new vault
  is made only by a tab holding the lock, after any pending erase has finished, and `revoke` goes
  on counting across it. Another tab's sessionStorage cannot be reached: its records, encrypted
  under the erased vault's `VK`, fail their tag under any later vault and are discarded when that
  tab finds them (*Format*), never read as damage.

  What the person sees: "Lock" turns the active tab to the unlock screen; any other tab already
  shows "Chorus is open in another tab", and whichever tab takes the lock next asks the passphrase.

  *Enrolment.* A web device makes its vault before its first key, so no key of it is ever stored
  outside the vault. The passphrase (typed twice; the screen offers four random words from the
  recovery word list, §4.9, and warns, without refusing, when the person's own is shorter than 12
  characters) is the first step of every enrolment, before the device key is drawn: by a Link
  (§5.2 step 4), by an invite that carries no key (the start of an approval, §5.1 step 7, or of a
  recovery, §5.7 step 1), and the device of a reset (§5.9). Each key is drawn extractable,
  exported (PKCS#8, or its secret bytes), written as its record, then imported non-extractable;
  the extractable handle and the bytes are dropped.

  A web device enrolled by an older build (a plain account's: its device key a non-extractable
  `CryptoKey` stored in IndexedDB, which cannot be exported into a vault, and its copy plain) gets
  its vault when sealing starts for it: before it turns encryption on (§5.1 step 1), draws an
  approval code (§5.1 step 7), starts a recovery (§5.7 step 2) or a reset (§5.9). This **move**
  keeps both identities, the old device with its session and key pair and the new device key
  (made in step 1, with the seal key) with its invite and credentials, until the new credentials
  work and the old device's sign-out is acknowledged. Its state is the `move` record: `{"phase", "old": {"device_id", "session",
  "expires_at"}, "before": [device ids], "invite", "new": {"device_id", "session", "expires_at"}}`.
  The active tab runs it (*One active tab*), and only once every window client is a page of
  this release (below); it stops syncing and shows "Protecting this browser's copy…" until it ends. A start that finds the
  header and `v1.move` asks for the passphrase, unlocks as any start does (which opens both device
  keys under `KEK`, then drops `KEK`), does not sync while `v1.move` exists, and resumes at the
  recorded phase. The old device's
  session, if it expires meanwhile, is renewed with the old key pair (`POST /auth/challenge`,
  `POST /auth/session`) and written into `move`. Each step, and what a stop inside it leaves:

  1. *Make.* The person types the passphrase twice. In memory the app draws the salt, `vault_id`,
     `VK`, the new device key and the seal key (each extractable, exported to PKCS#8), and
     encrypts the header, `device.auth` and `device.seal` (both under `KEK`) and `move` (`phase`
     `encrypt`, `old` from the legacy device record); then it writes the four in one `kv`
     transaction and drops `KEK` and the key bytes. A stop before the commit leaves nothing: the
     next start makes the vault again from the beginning. After it, every later step needs only
     `VK` and the handles an unlock gives.
  2. *Encrypt.* A legacy entry is any stored value not under a name the plain list allows: the
     old `kv` entries, `ops` values without `r`, `blob_uploads` entries keyed by hash, `blobs-v1`
     URLs outside `/vault/f/`, the old localStorage keys, the old sessionStorage keys of the tab
     running the move (no tab can reach another's sessionStorage; each tab moves its own, below),
     and plain ops in the journal. The legacy `kv` `device` (the old key pair and session) stays until step 6. While
     `move` exists a legacy value is "still to move", never "damaged". IndexedDB moves in batches
     of up to 2 000 values: read them, encrypt all in memory, then one transaction writes the
     records and deletes the plain values, with no `await` inside it (an IndexedDB transaction
     commits at the first wait on anything else); an `ops` value is replaced in place by `{id, r}`.
     A stop loses only the batch in memory; its plain values are still there. Cache Storage,
     localStorage and sessionStorage have no transaction across keys, so for each legacy entry the
     record is written first (a cached file's bytes, then its entry in `files`; a draft or UI
     value into its collection record) and the legacy entry deleted after; a legacy upload is an
     IndexedDB value and moves in a batch like the rest, its self-contained `upload` record
     written and its plain value deleted in one transaction; a stop between leaves both, and the
     resume deletes a legacy entry whose value its record already holds and moves the rest. When
     none is left, `phase` becomes `invite`.
  3. *Invite.* `GET /me` with the old session gives the account's device ids, written as `before`
     with `phase` `invite`; then `POST /devices/invite` (without `link`, as today: the device holds
     no root, so the invite carries no key), and its code is written as `invite` with `phase`
     `redeem`. A stop after the call and before that write leaves an invite nobody recorded: it is
     never redeemed and expires in a day; the resume, still at `invite`, makes another.
  4. *Redeem.* `POST /auth/redeem` with the code and the new key's public key. Its answer is
     written as `new` with `phase` `revoke`, in one transaction. If the answer is lost, or the page
     stops before that write, the resume redeems again with the same code and key: if the first
     never reached the server this one succeeds; if it did, the code is used up and the server
     refuses. Then it reconciles: `GET /me` with the old session, and for each device id not in
     `before`, `POST /auth/challenge` and `POST /auth/session` signed with the new key (API §2).
     The server accepts the signature only for the device enrolled with that public key, so
     exactly that one answers with a session, recorded as an answer would be. If none answers,
     the code expired, or someone else redeemed it (a device the operator made, which holds no key
     and shows in the device list): back to `invite` for a new code, with the same new key. The
     copy is kept as for any device link of the same account (CLIENTS §4.1).
  5. *Sign out the old device.* With the new session, `POST /devices/{old id}/revoke` without
     `wipe` (D-152): the old device has no seal key and is in no roster, so no root is made. A
     `204` is the acknowledgement, and the new session's working is the proof that the new
     credentials work. A lost answer is repeated: a `404`, or `GET /me` no longer listing the old
     device, also acknowledges. Then `phase` becomes `finish`.
  6. *Finish.* One `kv` transaction writes `v1.device` (the new device record) and deletes
     `v1.move` and the legacy `device` with the old key pair; the device keys have been in
     `v1.device.auth` and `v1.device.seal` since step 1. A stop before the commit repeats this step; after
     it, the move is over.

  *Old-build pages, and each tab's own sessionStorage.* Pages of an older build don't know
  `chorus-active`, so the move must not run while one can. What the current app does on an
  update (`web/plugins/service-worker.ts`, `web/src/lib/updates.svelte.ts`): the new service
  worker precaches the new build, calls `skipWaiting()` on install and `clients.claim()` on
  activate, and deletes the old `chorus-*` caches, so every load from then on gets the new build;
  but a page already open keeps running its old code until it reloads, and its only hook is its
  registration's `updatefound`, on which it shows "A new version of Chorus is ready · Reload" and
  waits. Nothing makes it stop. Its `chorus-sync` request is no sign of it either: a page asks for
  `chorus-sync` only at the end of its start (`sync/client.ts`, after reading its stored head and
  ops), so a page frozen in between holds no lock and has already read plain data. Hence a
  **two-release rollout**:
  - *The gate release* ships before the vault. Its entry module, before any storage access
    (before the modules that read localStorage are imported), takes the shared Web Lock
    `chorus-gate`, holds it for the page's life, and listens on the `chorus-gate`
    `BroadcastChannel`: on `reload` it stops writing and reloads (which keeps the tab's
    sessionStorage). On `pageshow` with `persisted` (restored from the back-forward cache) it
    reads the plain localStorage marker `chorus-vault` synchronously and, if it is set, reloads at
    once. It writes nothing new. It must be out for at least 30 days before the vault release, so
    that pages open since before it have, in all likelihood, reloaded.
  - *The vault release* sets the marker `chorus-vault` before it writes its first vault header
    (enrolment or a move's Make) and never clears it. Every page of it, active or waiting, answers
    a **roll call**: on `roll {nonce}` on the `chorus-build` `BroadcastChannel` it posts `here
    {nonce, page, build: "vault"}`, `page` a random id drawn at its start.
  - **The move begins only when every app page answers.** The active tab makes sure a service
    worker is active (it registers `sw.js` and waits for `navigator.serviceWorker.ready`), asks it
    for `clients.matchAll({type: "window", includeUncontrolled: true})`, keeps the top-level
    clients whose URL path does not start with `/api/` (everything else on a Chorus server is the
    app: every other path serves `index.html`; under `/api/` the server serves only JSON and file
    bytes, which run no script, so such a tab is not an app page and cannot write), posts `roll`
    with a fresh nonce, and collects answers for 1 s. It proceeds only when the number of distinct
    answering pages, itself included, equals the number of those clients, and
    `navigator.locks.query()` shows no `chorus-sync` request. This counts answers instead of
    comparing a worker's `Client.id` with `LockInfo.clientId`, which the specifications equate but
    which this design does not rely on. Until it passes, it posts `reload` on `chorus-gate`
    (gate-release pages reload themselves into the vault release) and shows "Reload or close your
    other Chorus tabs to continue. Reloading keeps their drafts." It repeats the roll call every
    second, before each step's first write and before Finish, pausing if it fails; before Finish it
    also looks for legacy entries again and re-runs Encrypt if any reappeared. A page of an older
    build, or one frozen anywhere in its start, is a client that does not answer, so it blocks the
    move; a vault-release page answers once its entry module has run, before it touches storage.
  - *No service worker:* where none can run (disabled by the browser or a policy, some private
    modes), the clients cannot be counted. The tab then shows "Close every other Chorus tab and
    window, then confirm", and proceeds on the person's confirmation, a roll call no other page
    answered, and no `chorus-sync` request. That rests on the person: an older page they missed is
    the exposure below.
  - *After Finish:* a legacy entry found later (written by an older page restored after the move)
    is absorbed, never read as "damaged": a plain op becomes its `op` record unless one with that
    id exists (then the plain copy is deleted); a plain upload becomes an `upload` record; old
    drafts and UI values merge as in sessionStorage below, and old settings fill only keys
    `v1.settings` lacks; stale legacy `kv` singletons (`device`, `meta`, `hlc`, `snapshot`) and old
    cached files are deleted, never written over a `v1.` record. The active tab does this at
    unlock, right after it opens `VK` and before it shows, syncs or grants a lease (*Unlock*); a
    pending erase, which needs no key, is finished before the passphrase is asked.
  - **What stays exposed, stated:** an older page the barrier cannot see. That is a page kept in
    the back-forward cache through the move (`clients.matchAll` does not list it, and it cannot
    answer) and then restored: a gate-release page reloads at its `pageshow`, so at most what it
    writes before that handler runs; a page open since before the gate release runs its old code
    and can show the plain copy it loaded and write plain values until it reloads. Safari keeps
    pages that hold Web Locks in its back-forward cache, so there the gate release's lock does not
    keep its pages out, and the `pageshow` reload is what covers them. Without a service worker,
    any page the person did not close. Whatever such a page writes is plain on disk until the
    next successful unlock of an active tab absorbs it; a tab that starts but is never unlocked
    leaves it plain. The 30 days of the gate release make a pre-gate page
    unlikely, not impossible.

  sessionStorage belongs to one tab, and a page can reach only its own, so the move finishes the
  shared stores and the moving tab's sessionStorage, not every tab's. **A tab moves its own
  sessionStorage when it becomes active, before it shows or writes anything else:** after its
  unlock (or the move's passphrase step) it reads its own sessionStorage and merges any old draft
  or UI key into its records, then deletes the old keys (record first, then delete, so a stop
  leaves both and the next activation repeats it):
  - `ui.session` keeps the value its record already holds for a key and takes the old value only
    for a key it lacks;
  - `drafts.session`: an old draft whose context key is absent goes in under that key; one whose
    value equals the value under that key or under any `<context key>~…` key adds nothing
    (compared as values, not by a hash); one that differs from all of them is added under
    `<context key>~<h>`, `h` the b64 of the first 6 bytes of SHA-256 of its UTF-8 JSON, with `-2`,
    `-3`, … appended if that key already holds a different value. The composer of that context
    shows such a draft as "An earlier draft from before the update", to restore or discard.

  A tab that is not active touches nothing, its legacy values included. **What stays exposed:**
  the sessionStorage of a tab reloaded from an older build that has not been the active tab since
  (or a tab kept in session restore) keeps its old drafts and UI values plain until that tab is
  used or closed (closing discards it, except what session restore keeps); a stolen profile that
  holds the browser's saved session state holds them. That is that tab's unsent drafts and UI
  choices (chat folder, collapsed groups), beside the older-page case above.

  What the old device wrote and never sent goes out under the new one (CLIENTS §4.1). At 100 000
  ops step 2 is about 1.5 s of encryption on a PC, plus the writes. Then the device goes on as the
  step it started from says.

  *A forgotten passphrase.* The copy cannot be opened, by anyone: the device's keys and session
  are inside it. The unlock screen's "Forgot the passphrase?" says so, says that what this browser
  wrote and never sent is lost, and after a confirmation erases the copy (`sync/erase.ts`) and goes
  to onboarding, where the browser enrols as a new web device, with a new vault and passphrase, by
  a Link from another device or by recovery with the code (§5.7). The abandoned device is still in
  the account's roster: the new device then shows "Sign out the copy you couldn't unlock", which
  opens the device list, and the person signs it out there like any device (§5.6, a new root).

  *What a stolen profile gives without the passphrase.* The header (the salt, the vault id, the
  wrapped `VK`) and the revocation count; the fixed storage names, so that Chorus is installed and
  which kinds of record exist; the op ids, which are UUIDv7 and so carry the time each op was made
  (the operator has them too), and so how many ops there are and when the account was active; the
  number and sizes of the records and the cached files; the appearance settings. No key, session,
  account, space, member or contact id, name, text, file hash or other content, with one
  exception after a move from an older build: the old drafts and UI values in the saved
  session state of a tab that has not been the active tab since the move (*Enrolment*,
  "Old-build pages, and each tab's own sessionStorage"). Each guess costs 600 000 HMAC-SHA-256 iterations and a GCM tag check: at
  published PBKDF2-HMAC-SHA-256 rates for a current high-end GPU (about 9 × 10⁹ iterations a
  second, an estimate) that is about 1.5 × 10⁴ guesses a second per GPU. To try every value: a
  six-digit number takes about a minute, eight random lowercase letters about 160 GPU-days, four
  random words from the 2048-word list (44 bits) about 37 GPU-years, five about 76 000; half that
  on average. A passphrase a person makes up is worth its real entropy, which is often far less
  than its length suggests. The vault protects the stored copy; an unlocked session, or a changed
  build, can use the keys (§1.3).
- **Android**: the seal key's PKCS#8 wrapped by the Keystore AES key (§4.1); the keyring (key id,
  role, secret) as a table in the SQLCipher database, protected like the replica.
- Both erase every key with the copy when signed out (D-152): on the web after a lock, which
  ends the worker's lease (§4.10, *Lock*), the IndexedDB stores (the vault header and every
  record with them), the Cache Storage and localStorage and sessionStorage
  records, the Keystore entries, the table.
- The keyring is a cache: everything in it can be rebuilt from the root and the log, except the
  pins of other accounts' keys (§4.7), the scopes the device has seen sealed (§9.2), and what it
  keeps of its own account's chain (§4.2, "A device's first root": each root's epoch, kid, `mac`,
  signing key and `at`, the revocations, the verified recovery keys, the newest record, and after an
  approval replaced part of its chain the dropped roots' `P`, which no root on its chain opens any
  more), which it keeps beside it; so are its recorded proposals and their receipts (§4.2: the receipt, with the
  sessions still to end, is kept until a reset starts the device's chain again, and the receipt of
  a reset the device started over from until the replacement is confirmed or an approval settles
  it, §5.9).

### 4.11 Authenticated structure

*Stages 2 and 3: not signed off. Do not build from this section, except its paragraph "Root recipients", which is stage 1 and restates §4.2.*

Ops are not signed as a whole (§3.7), and the server can write any op into any scope. So nothing
the server alone can write may make a device give a key to someone new, seal for a wider
audience, or seal under a key the device didn't get from a holder. What decides those is
authenticated: with the account's MAC key `Kmacₑ` (only its devices hold the root) where only the
account's own devices act on it, and with an account's signing key `Gₑ` (checked by others
through §4.7) where other accounts act on it.

**In a sealed account's own scope.**

- Ops carry, outside the payload, an optional `auth = {"e": <root epoch>, "m": <MAC>}` (§4.9,
  purpose `op`), computed after sealing over the op as sent. It sits outside the payload so SET
  element keys (§0.4) and the classes (§2) don't change. The server stores and forwards it
  (`op.auth`) and can't check it.
- `auth` is required on `follow.accept`, `bucket.assign`, and every op that sets an audience
  field (`visibility`, `field_visibility`, `default_visibility`, a member state's `audience`;
  so `post.create`, `post.set_visibility`, `member.*`, `group.*`, `field.*`, `relationship.set`,
  `list.set`, `feed.set`, `pref.set` of `member_status:*` when they carry one). The follow request
  is written by the server in the other account's scope, so `POST /follows` takes
  `auth = {e, m, at}` (purpose `follow`, `at` the device's time) and the server stores it on the
  `follow.request` op; the asking account's devices read it in their `follow` view. A request
  counts only if its `at` is later than the last end of a follow between the same two accounts
  that the device has seen, so an old request the server writes again doesn't re-add anyone.
- **The first root.** Ops of these kinds dated before the `at` of the account's first `key.root`
  (epoch 1, or the reset its chain starts from) are history: they project for display and are
  never authority for sealing (below). That comparison uses the root's authenticated `at` (§4.9),
  after the device has verified the record (by its `mac` for an epoch it can open, else by `self`
  and `chain`); a device without a verified record of the first root treats every op of these
  kinds as written after sealing. It is the only rule in the account scope that compares an op's
  HLC with a root's.
- **Authority is the current root.** On a device, an op of those kinds dated after the first root
  is a **failed** record (§8.3) unless its `auth` verifies under a root the device holds: kept, not
  projected, listed in Sync issues as "Not written by this account's devices". One under a root the
  device doesn't hold yet waits until it does. An op whose `auth` verifies counts for a present
  decision (who is in a family beyond its snapshot, which audience a value is sealed for) only if
  its `auth.e` is the newest root the device has adopted at the moment it applies the op. One under
  an older root projects for display, as history does, and decides nothing, whatever HLC it
  carries. So a signed-out device, which holds only older roots, can write nothing that counts on
  a device that has adopted the rotation. What counted on the device under the root it held before
  is its **verified copy** of each value; ops under that root that reach it after it adopted the
  next one never change the copy. The device uses the copy only to write the value again under the
  new root (restatement, below).
- **Family membership** (§4.3) is the `members` of the family's newest epoch record whose MAC
  verifies and whose `root` is the current root, plus accounts added by ops that count (above) and
  are dated after that record's `as_of`, minus accounts removed since. Both times come from the
  account's own devices under the same root. An old addition replayed after a snapshot that left
  the account out is dated before `as_of` and doesn't count. Removals (`follow.end`,
  `bucket.unassign`, blocks) need no `auth`: a forged one only takes access away (availability).
  A family whose newest record names an older root is due a new epoch (below); until it has one,
  the device grants nothing in it and seals nothing for it. An addition a device made offline and
  pushed after a newer snapshot that left it out doesn't count either; that device, which holds
  the person's action, writes it again when it sees so.
- **Audiences.** A device seals a value for an audience wider than private only on the strength
  of an op that counts (above). A field or entity with no such op (it has only history from before
  sealing, ops under an older root, or nothing) is sealed under `P`, and its audience shows "Only
  us" until an op that counts sets it. History and ops under older roots still project for display
  but never widen what a device seals for.
- **Restatement, by rule.** After any root change, whatever is not yet stated under the current
  root is due (`keys::due`, on any device of the account that holds the root): a new epoch record
  for **every** audience family, empty ones and the card families included, so that no family's
  newest record names an older root (its `members` from the writing device's verified copy); one
  authenticated op per member, group, field, relationship, list, feed and member state that has an
  audience field, carrying the value of the device's verified copy, in batches. Device, recovery
  and token records are not written again: the new root's roster carries them (§4.2). The device that wrote the root restates
  at once; another device writes what is still due when it has adopted the root, after the random
  wait of §4.8. This is also how a sign-out interrupted after its root is finished (§5.6 step 5):
  nothing tests for "a sign-out newer than the current root". Until an entity is restated, a device
  seals its values under `P`. The restatement at setup (§5.1) covers posts too, and is what gives
  every entity its first authenticated audience.
- **Posts** are restated lazily after a rotation. Before a device seals an edit to a post or adds a
  wrap to its `keys`, if the post's newest audience op that verifies is under an older root, the
  device first writes the post's audience again under the current root, from its verified copy
  (`post.set_visibility` with `auth`), in the same push. `keys::due` never adds a wrap to a post on
  its own; a post's audience widens only when the person's device writes `post.set_visibility` and
  the new `keys` in one push.
- **A device's own ops under an older root.** A device that authenticated ops under root e and then
  adopts e + 1 writes again, under e + 1 with a new HLC, those of its own ops that are still the
  newest for their key (by the usual merge) and newer than that key's restatement. Only the
  authoring device does this, from its own record of what it wrote. No device ever writes again
  another device's op under an older root: that is how a signed-out device's backdated op would be
  laundered.
- **What hiding does.** Between rotations, a server that hides an authenticated op from a device
  can keep an older one in force there. Hiding a newer narrowing op (a field taken from followers
  to private, a post from everyone here to a bucket) leaves the older, wider one in force on that
  device, which goes on sealing new edits for the wider audience; hiding an addition only narrows.
  This is the freshness limit (§1.1, §1.3 step 3). What bounds it: after a rotation only restated
  values count, and hiding a restatement from a device leaves its values "Only us". A device shown
  an older state restates what it was shown, which is the same limit.
- **Root recipients** are stage 1 and are §4.2's: a root is wrapped only to its roster and to the
  additions under it, each name to the key its roster or record gives, never to a name revoked by
  a root on the device's chain since the last reset. Nothing is restated after a rotation for the
  root's sake.

**In a space.**

- **Checkpoints.** The trust in a space's chain is anchored in each member's own account, not
  in who the server says created the space. `key.sealed {scope, epoch, kid, root, at, gen, mac}`
  is the account's checkpoint of the scope (MAC under the root, purpose `sealed`). A device writes
  one only for a live epoch it accepts: when it first accepts one of the scope, and whenever it
  accepts a newer one; for an epoch it wrote itself, only after the server has acknowledged that
  epoch `applied`. Its `gen` is the highest `gen` of the account's checkpoints for the scope that
  count (0 if none), except after "Use this device's copy" (below). A checkpoint **counts** only
  if its MAC verifies and its `root` is the device's current root; after a root change each device
  writes its checkpoints again under the new root (restatement, above). Nothing reads its `at`,
  and the server's row decides nothing.
- **Where a device starts.** A device that accepts no epoch of S yet takes, of its account's
  checkpoints for S that count and are newer than the account's latest `space.join` into S (in the
  order of the server's log), those with the highest `gen`. If they all lie on one `after` chain in
  the space's log, the furthest along is its starting point. If they don't, that is a conflict:
  the chat is listed in Sync issues ("Your devices disagree about this chat's keys") and nothing
  is sealed there until the person, on a device that already accepts a chain of S, chooses "Use
  this device's copy of this chat", which writes a checkpoint of that device's newest accepted
  epoch with `gen` one higher than any it has seen. A device that already accepts a chain of S
  takes a checkpoint outside it as a conflict to report, never a reason to move. The server's
  order of a checkpoint and a join can only make a device ask the person (invitations, below) or
  stay at an older epoch it was given (the freshness limit), never take a key from anyone new.
  A device whose account's only checkpoints newer than the join are under an older root shows
  "Waiting for your other devices to check this chat" until they are restated; the person can
  open the chat as an invitation instead.
- A device accepts **live** epoch n of space S, and so may seal under it, only if its record's
  `sig` verifies (§4.7, with the key of the epoch it names) and one of these holds:
  - (a) n is the device's starting point from its account's checkpoints (above);
  - (b) the device accepts the live epoch m whose kid is n's `after`, and n's signer is a holder
    of m whose signature counts on m (§4.7: its `e` at least the signer's floor for m). The server
    keeps the chain linear (§4.8). A device nonetheless shown two live epochs with the same
    `after` takes the one its account's checkpoints or later epochs build on, otherwise the one
    with the lower kid text, and lists the chat in Sync issues;
  - (c) the person opened the chat as an invitation on this device (below).

  The device that writes a space's first epoch accepts it as its creator. After (a) or (c) the
  device continues by (b), and writes its checkpoint. A DM's epochs list no more than its two
  accounts.
- **Invitations.** A device that accepts no epoch of S, and whose account has no checkpoint for S
  that counts and is newer than the account's latest join into S, shows the chat as an
  invitation: "@x added you to S", x the account that wrote the join (in a DM, "@x started a chat
  with you", x the other account). It opens, seals and checkpoints nothing there until the person
  opens the invitation on that device. Opening it accepts the newest live epoch n of S that
  (i) lists this account in its signed `members` and is signed by x, or is given to this account
  by an account-addressed grant signed by x, a holder of n; (ii) carries x's signature as the
  device verifies x's keys through §4.7, and the invitation shows whether x's fingerprint was
  compared; and (iii) reaches this account by a wrap in n's `grants` or by a grant from **any**
  holder of n whose signature counts, so a joiner that had no exchange key at the join is served
  by whichever holder is online (§5.5 step 3). If x's signature is by an epoch of x below a
  revoking change of x that the device has verified, the invitation says so before it is opened
  ("@x has signed a device out since this was sent; ask them before you open it"). There is no
  condition on when the join arrived: a join met during a device's first sync, an invitation
  back after leaving, and a join from before the account was sealed all go through the same
  confirmation. The operator can show a chat as a new invitation from an account it made; the
  person then sees an inviter they don't know (§1.3).
- **Holders** of a live epoch are the least set of accounts that contains its `members` and is
  closed under "given it by an account-addressed `key.space_grant` whose `sig` counts (§4.7) and
  whose signer is a holder of it". A device computes it as a fixpoint over the grants it has,
  never in an order of their `at`. A device opens a grant to itself only under the same
  condition.
- **Older epochs are for reading.** A device opens a grant of an epoch older than the first live
  one it accepted (given with `history`), and of a history epoch, when it is signed by a holder of
  a live epoch the device accepts. Such epochs are never sealed under and give their holders no
  authority to write an epoch or a grant. So a newcomer never verifies a chain from epoch 1, and
  never needs another account's signing keys from before its reset (§4.7).
- A device seals new writes under the newest live epoch it accepts (the server's current epoch
  skips history epochs too). Before it seals a new write in S, if some member's newest verified
  root is a revoking change above that member's floor for the current epoch (§4.7) and no
  successor exists yet, it writes the successor first (`reason: revoke`, granted to the present
  holders). An epoch it can't accept is listed in Sync issues; the server, which takes it as
  current, then refuses the device's writes (`stale_key`) until a holder writes a good one:
  availability, not a leak.
- **What a checkpoint can't do.** A device new to its account can be shown an older checkpoint,
  or none newer than the join. With an older one, a member removed earlier, or a device of a
  member signed out since, together with the operator, could give it a false continuation from
  that older epoch; the operator alone cannot, since every live epoch needs a holder's signature.
  With none, the chat is an invitation, which the person opens or not; one the person opens on a
  misled device writes a checkpoint that the account's other devices take as a conflict to report
  (§1.1).
- New members get keys from the inviting device, or, if they had no exchange key then, from any
  holder's device as members of a signed epoch; older epochs only from the device of the person
  who gave `history` (§4.4). A new epoch for a leave, a revoking change or a join without
  `history` carries grants to the previous live epoch's holders who are still present (and the
  joiner), so an account the server adds to the member list without a holder's grant gets
  nothing.

**What is left.** Before an account or a chat is first sealed there is nothing to authenticate
with: the first epochs are granted to the followers, bucket members and space members the server
shows then, which the person sees in those lists (§1.1); an existing shared space is sealed by its
owner after seeing the list (§9.2). A device that has never held its account's keys can't check
any of this (§9.2).

What a removed member, or a device signed out since, can still do together with the operator,
against a device that is shown an older state of a chat:

- have it seal under an old epoch they still hold, by withholding the newer epochs and the
  checkpoints that name them;
- keep a removed follower in an old audience snapshot, by hiding the removal and the newer
  `key.audience` record from one of the account's devices (removals need no `auth`, and the older
  snapshot still verifies), so that device grants the follower the family's next epoch;
- present a fork, or a grant, signed on the epoch that was current at the sign-out, to a device
  that hasn't accepted the true successor.

Each needs the target device not to have seen what came after; none works on a device that has.

**Cost.** One HMAC per authenticated op (a few per profile edit, follow or visibility change;
none per message or switch), one ECDSA signature per space epoch or grant and one verification
per such record received, about 0.1 to 0.5 ms each on WebCrypto and native p256. No signature
per message. A rotation adds one small op per entity with an audience (tens to a few hundred),
once per sign-out.

---

## 5. Flows

### 5.1 The first upgraded device turns encryption on

1. Device D (with `seal1`, §9.1) registers its seal key if it hasn't (`PUT /devices/seal-key`).
2. D shows "Seal your account": what it means (§1.4) and that a recovery key is required.
3. D draws `RK₁`, `X₁`, `G₁`, the recovery code and the code key pair; shows the code and a printable
   page; the person types back two words D picks. Until then nothing is written and the account
   stays plain.
4. D pushes `key.root {epoch: 1, reason: setup}` alone (§4.8): `X₁` and `G₁`, `self` and `mac`,
   `wraps` and `roster` naming D (with its seal key) and the code key, `revoked` empty, and
   `recovery` holding the code's `key.recovery {kind: code}` with its own MAC. That one op is the
   whole first root: the root, its roster and its recovery key. D is in the roster, so it writes
   no `key.device` of its own. D records the op as a proposal (§4.2, with no base) with its
   receipt, and pushes it again after a restart until the server answers; until it is applied the
   account stays plain on D. A `conflict` settles nothing: a push repeated after a restart meets
   its own record. D reads the account's root of epoch 1: one with the setup's kid and `mac` means
   it was applied. Any other means another device may have set the account up meanwhile: D keeps
   its setup (the root's keys and the receipt), seals nothing, tells the person "Encryption may
   already have been turned on from another device. Approve this device from it. Keep the recovery
   code shown here until then.", and asks to be approved (step 7). The approved chain settles it:
   it carries D's setup root (applied: D adopts the chain and says the code is in use) or it does
   not, having another root at epoch 1 or starting at a reset above it (discarded, as any proposal
   with no base, §4.2: D forgets the setup and says "Encryption was turned on from another
   device. The recovery code shown here is not in use: throw it away."). A lying server can keep
   D waiting; it cannot make D drop a setup that was applied.
5. The server, applying it, sets `account.sealed_at` and `needs = [seal1]` (§9.1). From then on
   D seals the account's private data under `P₁` (§2.1), its internal space included while that
   has never had a guest.
6. Everything else setup writes belongs to later stages and comes after the root: the `open`
   audience, the families that have members (their records list the followers and bucket
   members the server shows now, §4.11), the card key and grants, the first authenticated
   audiences and the cards (stage 2); DMs whose other side is sealed (stage 3, §9.2). If D stops
   before any of it, all of it is due again from the root on any device that holds it
   (`keys::due`); none of it is needed to read or write the account's private data.
7. The account's other devices that already have `seal1` draw a code (§4.9), publish its
   `approve` tag with their seal key (`PUT /devices/seal-key` may be called again to add or
   replace the tag), and show "Approve this device on your other device" and the 16 characters.
   On D the person types that code; D finds the pending device whose tag it matches and adds it
   under the current root with one op, a `key.device` that carries the root's wrap and its
   `proof` (`approval`, §4.8), and says "No device here has that code" otherwise. One op, so no
   device ever sees the addition without its proof and writes a wrap without one (`keys::due`
   writes wraps only to additions that have none, and no other device knows the code). D is then
   the device that added it (§4.2). The approved device
   checks `proof`, then walks `prev` down from the root to epoch 1 or the newest reset and checks
   every root on the way before it adopts any (§4.2, "A device's first root"; a device that held a
   chain stops at the newest root it already holds, "An approval replaces the chain"), and adopts
   later roots by `prev` (§4.2). If a
   rotation later leaves it out and D is gone by then, it draws a new code and is approved again
   the same way (§4.2). To slip in its own device, or its own root, the operator would need the code. Devices without
   `seal1` stay read-only until updated.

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
4. D2 scans or pastes it, makes its device and seal keys, `POST /auth/redeem` → 201 with its
   device id, `link` and `link_kid`, then registers its seal key (`PUT /devices/seal-key`, §4.1).
   D1 need not be online.
5. D2 opens `RKₑ` with `L`, checks its kid, syncs its account scope, walks `prev` from root e
   down to epoch 1 or the newest reset and checks every root on the way before it adopts e (§4.2,
   "A device's first root"), and opens the rest; writes
   `key.device` for itself under e, with `link` (§4.9), and a `key.wrap` of `RKₑ` to itself. D1
   is the device that added it (§4.2). If D2 is then in no roster of a root newer than e (a
   rotation after step 4, by a device that had not seen D2's record), D1 adds it under the newest
   root once D1 holds it, reading D2's record under e even when D1 already holds a newer root
   (§4.2); meanwhile, and in case D1 was the device signed out, D2 publishes an
   approval tag (`PUT /devices/seal-key` again) and asks to be approved (§5.1 step 7). Whichever
   comes first gives it the newest root, which it adopts by `prev` down to `RKₑ`. D2 writes its
   `key.device` under e and its wrap to itself even when it already sees a newer root that stops
   its writes (it was left out of it): these two records, once, are the one write a stopped device
   makes (§4.2, "A root the device cannot place"), and nothing else. That record, read with the link
   key, is the only way D1 can tell D2 from a device the operator made, and once e + 1 is applied
   no rotation counts a record under e (§4.2). A link with a `k` part tells D2 the account is
   sealed, so even when the server's answer has no `link` D2 writes nothing plain (step 6, §9.2).
6. The server keeps each Link's state in `device_link`: `pending`, `redeemed` (with the id of the
   device that redeemed it) or `expired` (its day passed, or a root was applied before it was
   redeemed: §4.8, `key.root`), and tells it to the account's devices (for E2, an addition to
   API.md §2.1: the state of an invite the asking account made). A rotation between steps 1 and 4
   therefore expires the stored link; D2 enrols without keys and is told "That link expired; make
   a new one, or approve this device from another one" (§5.1 step 7). D1 forgets its link key only
   when the state is `expired`, or once D2 is in a roster D1 has verified or revoked by a root on
   its chain (§4.2); a Link redeemed just before a rotation reads `redeemed`, so D1 keeps the key
   and still recognises D2's record under e.

### 5.3 A new follower or friend gets an audience key

*Stage 2: not signed off. Do not build from this section.*

1. B asks to follow (`POST /follows`, with B's `auth` if B is sealed); A's person accepts and A's
   device writes `follow.accept` (maybe `bucket.assign`), each with `auth`, and in the same push
   `key.grant` of each family's current epoch to B's exchange key (§4.7): `followers`, `friends`
   if A follows B, the bucket.
2. If B has no exchange key yet, or that device stops first, the next of A's devices online
   grants it: B is an authenticated member (§4.11). When A starts following B (A's request, with
   `auth`), A's devices grant `following` (and `friends`) once B's acceptance shows in A's
   `follow` view.
3. The server checks B is in each family and delivers the grants to B as `key` views, with A's
   `key.audience` records for those families, filtered to `{family, epoch, kid, prev}` (§4.8),
   and the card key's
   key-addressed grants.
4. B's devices open the grants with `X_B`, walk `prev` for older epochs, open the card key, and
   now open the cards, posts and profile parts the server sends them.
5. B without an exchange key (not sealed yet) gets no grant; B's device shows "@a's posts are
   sealed; set up encryption to read them".

### 5.4 A follower is removed or moves between buckets

*Stage 2: not signed off. Do not build from this section.*

1. Removal (either side ends the follow, or a block): the server stops sending at once and sends
   null views for what B may no longer see.
2. A's next device writes new epochs of `followers`, of `friends` if B was one, and of each bucket
   B was in, each with `prev` and listing the remaining members; grants to them; a new card-key
   epoch, its grants, and every audience card resealed under it.
3. A move from bucket b1 to b2 (D-115), made by A's person (`bucket.assign` with `auth`): a new
   epoch of b1 with grants to who remains; a grant of b2's current epoch to B (older ones
   through `prev`). B still follows, so the card key stays.
4. Pending reveals are re-planned by the server as today (D-115); ceilings and prefs change no key.

### 5.5 Joining and leaving a space

*Stage 3: not signed off. Do not build from this section.*

1. Join: the inviting device calls `POST /spaces/{id}/members` (the server writes `space.join`,
   D-160) and, in the same action, grants: for a joiner with `history`, every epoch it holds
   (`key.space_grant`); for one without, a new epoch (`reason: join`) whose `grants` go to the
   current live epoch's holders who are present and to the joiner. The joiner's devices show the
   chat as an invitation ("@x added you to S"); the device the person opens it on accepts it and
   checkpoints it (§4.11 Invitations), and the account's other devices start from that checkpoint.
   A join the server writes without a holder's grant gives nothing
   (§4.11). A space created by a sealed account among sealed accounts gets epoch 1 from the
   creating device at creation (§9.2).
2. Every member account's devices, seeing a new epoch they accept, write the account's
   checkpoint (`key.sealed`) and wrap their own space card key under it.
3. A joiner without an exchange key can't be granted anything yet: the inviting device writes the
   new epoch with the joiner in its `members` all the same, and its devices show "Set up
   encryption to read this chat". Once it has an exchange key, any holder's device grants it the
   epochs it is a member of and later ones. Older epochs, if it has `history`, wait for the
   inviting person's device or the person who gives `history` (step 5). Everyone else's chat
   shows nothing new.
4. Leave or removal: the server stops sending at once; the next member device with the current
   epoch writes a new one (`reason: leave`) granted to the holders who remain; each member
   account starts a new epoch of its own space card key and reseals its cards there.
5. `history` given later: the device of the person who gave it grants the older epochs it holds.

### 5.6 Signing a device out (D-152)

1. D1 makes the sign-out's proposal (§4.2) before it does anything else: step 2's root, counting
   the additions D1 had verified when the person chose the sign-out, with the new code if step 6
   makes one, and D3's sessions to end; it records it with its receipt, then pushes it until the
   server answers, and learns whether it was applied or discarded only from its own chain (§4.2):
   a `conflict` alone leaves it unsettled, with D3's sessions not ended and the person told that
   the sign-out is not confirmed yet (and to keep both codes, with a new one). Applied: only then
   does it call `POST /devices/{id}/revoke`, and the server ends D3's sessions as now; that call
   is recorded in the receipt and, after a restart, made again until it has succeeded. Discarded
   (the chain D1 adopts has another device's root at that epoch): D1 ends no session and tells
   the person that signing out D3 was not done (§4.2); the person looks at the current device
   list and does it again. The order is safe because nothing
   D3 writes after the person chose the sign-out is ever wrapped to (the proposal counted the
   additions then), and a root once applied leaves D3 out whatever its session does. What it
   costs: until the root is applied, an honest server still lets D3 fetch, for those seconds, what
   other devices seal under the old root, which D3 could open anyway if the operator handed it
   over (§1.1); after a lost race, until the person does it again. The other order is worse: a
   stop or a lost race between the two would leave D3 signed out on the server with no root that
   leaves it out, and a recovering device could sign out the only device holding a newer root
   than its own (§5.7 step 5).
2. D1 rotates: `RKₑ₊₁`, `Xₑ₊₁`, `Gₑ₊₁`, `key.root {reason: signout, prev, chain, self, mac,
   wraps, roster, revoked, recovery}` pushed alone, `revoked` naming D3 (and the old recovery
   key, if a new code was made, step 6), its roster that of the root before plus the additions
   under it D1 had verified when the person chose the sign-out, less what it revokes (§4.2), and
   `recovery` holding the new code's `key.recovery` if one was made; the server drops unused link
   invites. The root's part of a sign-out ends here: nothing is certified again.
3. *(Stages 2 and 3, not signed off.)* D1 starts new epochs of every audience family (empty ones included), the card keys, and every
   space the account is in (`reason: revoke`), with their grants, and restates the account's
   audiences (§4.11). For stage 1, only this: `P` changes with the root (§4.2).
4. *(Stages 2 and 3, not signed off.)* Other accounts' devices see the revoking root change (§4.7) and rotate their own audience
   families and card keys the account is in (§4.3, §4.5; open point 8). A space the account is in
   is rotated by the account itself (step 3); any other holder's device writes the successor
   lazily, before its next sealed write there, if none exists yet (§4.11). The server keeps one
   successor per epoch (§4.8), so these never fork.
5. D3 learns it was signed out at renewal and erases its copy, keys included, at `wipe_at`
   (D-152). The root's part needs no finishing: step 2's op is complete by itself. If D1 stops
   after it, what stages 2 and 3 add is due on any remaining device that holds the root (§4.11,
   not signed off).
6. Before step 2, the sign-out screen offers "Make a new recovery code" (and a new split among
   friends, if set up): a device signed out after the recovery code was made, together with the
   operator, could forge a continuation of the account that a recovering device would take
   (§5.7). It is offered, not forced: on by default when the device is marked lost or stolen. If
   the person takes it, D1 makes the new code and has the person confirm it (as at setup, §5.1
   step 3) before it writes the rotation; it draws the new root first, so the new key anchors at
   it (§4.9). Step 2's root then carries the new `key.recovery` in its `recovery`, has it in its
   roster and names every other code key in `revoked` (§4.2), all in one op, so no stop leaves the
   account without a working code. The new code is part of the sign-out's proposal: if step 2's
   root is discarded, the code is void with it (its anchor is a root that never was), D1 says so
   ("The recovery code shown here is not in use: throw it away and keep the one before it.",
   §4.2), and the person makes a new one when they do the sign-out again. Discarded means the chain
   D1 adopts has another root at that epoch, never a `conflict` alone; until D1 knows, it tells
   the person to keep both codes (§4.2). Applied, the new code is in use, but D1 still tells the
   person to keep the one before it until another device of the account has built on the new
   root (§4.2, "Confirmed"; D-336): an `applied` answer, or D1's own record shown back, is the
   server's word, and the old paper may be the only one the other devices' chain still knows. On
   an account whose only device is D1, the person keeps both. A new split among friends is made after the root (stage 4, §5.8). If
   the person declines, the screen says what
   that leaves open: "A device you signed out could still, with whoever runs the server, fool a
   device you recover this account on later. Make a new recovery code to close that." (§1.3).
   What a new code does not close: D3 holds `RKₑ` and `Gₑ`, so with the operator it can show a
   device of the account that holds e and has not adopted the genuine e + 1 a false root e + 1 of
   its own, signed by `Gₑ` and wrapped to that device's seal key, and go on making false roots
   above it. That device can be one offline at the sign-out, from which the operator withholds
   step 2's root, or D1 itself: the operator answers D1's push `conflict` and shows it the false
   root as the root of that epoch, which D1 takes as any device takes a newer root (§4.2), so it
   records its own proposal discarded though the real chain may carry it, and tells the person a
   new code made with it is not in use. The approval that later puts D1 on the real chain finds
   the proposal there, ends its sessions and says the code is in use after all (§4.2); a paper the
   person already threw away is not brought back, and until the person makes a new code (in
   Settings, §5.7, "A new code at any time", or at a sign-out) the account has no code that works. The device checks the
   false root out, adopts it and seals the account's private data under its `P`, which D3 knows.
   It does so until the server shows it any root record of the account it cannot place on that
   chain (§4.2, "A root the device cannot place"): a genuine root at an epoch it has adopted,
   wrapped to it or not, or a newer one it cannot take. Then it stops writing and asks to
   be approved, and the approval gives it the real chain, which replaces the false one from the
   newest root where both agree; the device tells the person what the false roots carried that is
   not on the real chain (a sign-out, a new code), to do again. So the operator keeps the device on
   the false chain only while it withholds from that device every genuine root of the account, and
   nothing in the protocol bounds how long it can do that: the bound is how long the operator is
   willing to show that device a version of the account in which nothing the person does on their
   other devices appears (their roots, and anything sealed after the fork, would stop it or fail to
   open). A new code closes the same forgery only for a device recovering later (§5.7), whose
   anchor is then past D3's keys. Stated in §1.1 and §1.3.

### 5.7 Recovery with the code

1. A device gets into the account without keys: an admin device invite
   (`scripts/invite.ps1 -Kind device -Account <id>`), or a Link whose secret was lost.
2. It syncs the account scope and shows "Restore your keys" (code or friends).
3. Decode the twelve words and validate the checksum (§4.9), then the code → `Krec` → the recovery secret (§4.9): the code key's private half and the anchor
   (`e₀`, `G_e₀`). The device first follows the public chain forward from the anchor: it accepts
   root `e₀`'s record only if its signing key is `G_e₀` and its `self` verifies, and each later
   root only if its `self` verifies and its `chain` verifies by the signing key of the root before
   it on this chain. Of the roots so accepted it takes the newest whose wrap to `recovery:<rid>` (a
   `key.wrap` or a `wraps` entry) opens to a root whose kid is that record's, and from it walks
   `prev` down past `e₀` to epoch 1 or the newest reset, as any device does for its first root
   (§4.2, "A device's first root"): it checks every record on the way from the bottom up, and the
   walk must pass `e₀`'s record with the kid of the root it reached there and the signing key
   `G_e₀` of the anchor. The roots between need no wrap to the recovery key; a missing one (a key that a
   rotation left out before its adder added it again, §4.2) is not a replacement. A wrap whose root
   doesn't descend from the anchor is ignored, however well it opens. The root so reached is the
   device's; roots before `e₀` come from `prev`, and with them everything.
   If the chain goes on past the root so reached and no later root on it is wrapped to this
   recovery key, the code was replaced since: a code key is in every roster until a root revokes
   it (§4.2; a split's case is stage 4's, §5.8). The device says "That recovery code was replaced
   by a newer one" and adopts nothing. A `reset` root newer than the root so reached means the
   same: a reset revokes every earlier recovery key (§5.9).
4. It adds itself under that root: `key.device` for itself and a `key.wrap` to itself (§4.2). It
   is then the device that added itself. The recovery secret it opened in step 3 follows one
   rule: the device keeps it until both it holds its newest root as a device (in its roster, or by its own applied `key.device` under it) and step 5 is applied or declined, and then erases it; it is kept no longer, because
   it opens every root wrapped to the code key until a root revokes that key. While the device
   keeps it, it takes a newer root by a wrap to the recovery key as by a wrap to itself (§4.2): a
   rotation made by a device that had not seen it is wrapped to the code key, which is in every
   roster until a root revokes it. A root it takes only that way (no wrap to the device, and no
   addition of it under that root) it does not hold as a device yet: before anything else it
   writes its `key.device` and its wrap under that root, as above, and it makes no proposal until
   that `key.device` is applied; then it holds the root as an applied addition (§4.2, "A
   rotation"). So while it has the secret it is never stopped as left out, and never ends up
   neither in a roster nor an addition with no way to add itself. A rotation that revokes the code
   (a new one made at a sign-out or on its own) leaves it out: the code it used was replaced, and
   it is approved with a code or recovers with the new one. Once it has erased the secret, if a
   rotation it had not seen leaves it out, it is approved with a code or recovers again.
5. It asks "Sign out your other devices?" (on by default after an admin invite, when they are
   presumably lost); yes, once it holds its newest root as a device (in its roster or by its own applied addition, §4.2), runs §5.6 steps 1, 2 and 6 with `reason: recovery`, so recovery ends
   with a new root whose roster is this device, the recovery keys and the devices not signed
   out (stages 2 and 3 add their steps). It is one proposal (§4.2); the recovery secret stays
   beside it by step 4's rule, not as part of it. The device ends no session before its own root
   is applied, so it never signs out a device that holds a root newer than its own. A `conflict`
   leaves the proposal unsettled (§4.2): the device signs nobody out, takes the root of that epoch
   by a wrap to itself or to the recovery key (by the recovery key alone: its `key.device` and
   wrap under it first, step 4), or else asks to be approved, and the chain it so adopts settles
   the proposal. If it is discarded, §4.2's rule for a discarded proposal is the whole of what
   happens to it: the device signs nobody out and tells the person that signing out the other
   devices was not done. Then it asks this step's question again, and runs a yes once its
   membership under the root it now holds is established (roster or applied `key.device`); a no declines step 5. If the winner was
   wrapped only to the recovery key, the device has its secret still (step 4), so it can write
   that `key.device`; it is never left outside the new roster with nothing to add itself by.

What the anchor doesn't stop: a device signed out after the code was made still holds a signing
key of the chain, so with the operator (which withholds the real later roots) it could give a
recovering device a forged continuation. Hence §5.6 step 6. A replaced code or split is retired
by the root it is made with, or by the next root (§4.2). After an approved reset (§5.9) the old
recovery keys get no more wraps and new ones are made, anchored at the reset.

**A new code at any time** (D-337). The person can make a new recovery code whenever they like,
not only at a sign-out: Settings → Devices → "Recovery code" → "Make a new recovery code". It is
in Basic (DESIGN.md "Basic vs Advanced settings", whose row 7, Devices, gains it with E2), against the rule that an unsure option is
Advanced, because the device itself sends the person there when a code is lost or void (§4.2), a
person whose paper is lost or was seen has no other way to a working code, and it is one button
with nothing to set. A device that holds the newest root as a roster name or an applied addition
(§4.2, "A rotation") and has no unsettled proposal (else it shows that one as waiting) draws the
next root e + 1 and the new code anchored at it (§4.9), shows the code and a printable page, and
has the person type back two requested words, as at setup (§5.1 step 3); nothing is written before. Then it
records the proposal (§4.2) and pushes it alone: `key.root {reason: code, prev, chain, self, mac,
wraps, roster, revoked, recovery}`, its roster the previous root's plus the additions under it the
device has verified, less what it revokes, plus the new code key; `revoked` naming every other
code key (§4.2); `recovery` holding the new `key.recovery {kind: code}`; no device revoked and no
session to end. It is settled like every proposal (§4.2): unsettled, "Your new recovery code is not
confirmed yet. Keep both recovery codes."; discarded, "Another of your devices changed this
account's keys at the same moment. The new recovery code was not made: throw it away. Make a new
one again if you still want one."; applied, the messages of D-336 ("The
new recovery code is in use. Keep your previous recovery code as well until another of your
devices has built on this change.", and once confirmed "… You can now throw away the one before it."; on an
account with one device, keep both). The discarded message also names which paper to keep:
the code made on the winning device if it replaced the old one ("Keep the recovery code made on
<date> on another of your devices", dated by the root that added it), otherwise the code before
this proposal, using §4.2’s newest-roster check. It is a revoking change (§4.2), so stages 2 and 3 rotate on it
as on a sign-out. A split among friends is not touched (stage 4, §5.8).

### 5.8 Recovery with friends (default any 2 of 3)

*Stage 4: not signed off. Do not build from this section.*

Setting up:

1. On a device holding the root, the person picks three accounts that follow or are followed by
   them and have exchange keys (the threshold can be changed, Advanced).
2. The device draws `Kf` and the share key pair; writes `key.recovery {kind: shares,
   threshold: 2, holders: [B, C, E], epoch, mac}` and a root wrap to the share key.
3. Splits `Kf` into three shares; `key.share {rid, to: account:B/<kid>, x: 1, c}` and so on. Each
   holder's devices get theirs as a `key` view and show "You hold a recovery share for @a".

Recovering:

4. A's new keyless device N draws one code per holder (§4.9, One code per friend) and asks:
   `POST /recovery/requests {seal_key, tags}` (`tags` the `[holder, request tag]` pairs) → the
   server stores `recovery_request (id, account, device, seal_key, tags, created_at, expires_at =
   +7 days)` and
   notifies each holder (kind `recovery`, naming A's plain handle) and A's own devices (kind
   `recovery_request`: "Someone asked your recovery friends to restore this account. Not you?
   Cancel it."). Any of A's devices holding the root can cancel (`DELETE
   /recovery/requests/{id}`); the holders' devices then show it as cancelled.
5. N shows one 16-character code per holder ("For @b: …", "For @c: …"). A holder approves only by
   typing the code the person reads to that holder: its device recomputes its own `request` tag
   from the code, the request it was sent (account, device, seal key) and its own account id, and
   refuses on a mismatch ("Only approve if @a asked you themselves. Call them and type the code
   they read you.").
6. A holder approves: its device opens its share with its exchange key and wraps `u8(x) ‖ y` to
   N's seal key (ECIES, `what = release:<request id>:<x>`, `to = device:<N's device id>`, §4.9),
   `POST /recovery/requests/{id}/release {rid, x, c}`. The server stores it as
   `recovery_release {request, holder, rid, x, c}` (`holder` the caller's account id) only if the
   caller is one of the setup's holders, `rid` is the setup's and `x` is the caller's
   `key.share`'s; one release per holder.
7. N reads `GET /recovery/requests/{id}` → `{id, device, seal_key, created_at, expires_at,
   releases: [{request, holder, rid, x, c}]}`. For each release it builds the wrap AD from the
   record's `request` and `x`, opens `c`, and keeps it only if the decrypted `u8(x)` equals the
   record's `x`, `rid` is the setup's and `holder` is one of the setup's `holders` (N can't verify
   `key.recovery` before it holds a root, so these are filters; opening the share key's private
   half under the combined `Kf` is what authenticates the result). It counts distinct `x` only: a
   release whose `x` it already kept is dropped. With `threshold` releases it combines `Kf` and
   opens the share key's private half. If that fails (a bad release), it tries the other
   combinations of `threshold` releases, at most 252 with ten holders. Then, in this order: it
   opens the recovery secret and its anchor (the split's own, §4.9); accepts and adopts roots from
   that anchor as §5.7 step 3 says; certifies itself and wraps the root to itself (§5.7 step 4);
   and keeps the root in its keyring. Only then does it `DELETE /recovery/requests/{id}`, so a
   stop before that loses no release; then it asks §5.7 step 5's question and offers a fresh split
   (which anchors at the root current then and retires the old one, §4.2).

The server holds the shares (each sealed to its holder), the requests and the releases (each
sealed to the new device). None of it opens anything. The operator can make a device in A's
account and ask; it would need, for each holder it asks, that holder's code, which only the
person reads out (§4.9), and one dishonest holder knows only its own. A's own devices are told of
a request as a courtesy (step 4); the operator can withhold that notice, and nothing here relies
on it.

### 5.9 Every device lost, no code, no friends

1. An admin device invite → a keyless device N.
2. N offers "Start over". It says plainly that this account's private content, its posts and its
   profile, as sealed so far, stay unreadable to it for good.
3. N first makes a new recovery code and has the person confirm it, as at setup (§5.1 step 3);
   it is required, and anchors at the reset root N has drawn. Then N writes `key.root {reason:
   reset, prev: null, chain: null}` with new exchange and signing keys, `epoch` the newest applied
   epoch the server reports plus one, `wraps` and `roster` naming itself and the new code key,
   `recovery` holding the new code's `key.recovery`, and `revoked` naming every earlier device,
   token and recovery key of the account, as one op. The reset is a proposal (§4.2) that N
   records with its receipt and the list of old devices to sign out, and pushes, again after a
   restart, until the server answers. Applied: N signs every old device out (`POST
   /devices/{id}/revoke`), resuming after a restart until each is done. A `conflict` settles
   nothing (§4.2): N reads the root of that epoch, and one with the reset's kid and `mac` means it
   was applied. Any other means an old device may have rotated, or another reset come first; N
   cannot take that root (it is wrapped to nobody N holds), so it keeps the reset unsettled, signs
   nobody out and says "Another of your devices may have changed this account's keys at the same
   moment, so starting over is not confirmed. Keep the recovery code shown here for now. If you
   still have that device, approve this one from it; otherwise start over again." An approval
   settles it as a proposal with no base (§4.2): applied only if the approved chain carries this
   exact reset root (same epoch, kid and `mac`); discarded otherwise, whatever the approved chain
   reaches, including a lower chain (an old device's roots 1 and 2 when the reset was at 3): the
   code is void ("The recovery code shown here is not in use: throw it away."), nobody is signed
   out, and the reset is never pushed after the release, so it can never start over the chain N
   has just been approved onto. Starting over again is the exception to one unsettled proposal at
   a time: N first records the earlier reset discarded (§4.2), then draws everything afresh, at
   the newest applied epoch plus one, with a new code, as a new proposal. The earlier reset's keys
   are forgotten; its receipt, none of it secret (its epoch, kid and `mac`, the old devices it
   would sign out, its code's rid and the date and device label), is kept, so that only an
   approval can ever find it applied: a record of it the server shows later, or an answer about
   it, settles nothing about a proposal recorded discarded, and N never needs its keys (an
   approval onto a chain that carries it gives N that chain from the approved root, and N then
   ends the old devices' sessions from the receipt and says whether its code is in use, §4.2).
   Each earlier reset's receipt is kept, even after the replacement is applied and starts the
   chain again, until the active replacement (the newest reset N proposed) is confirmed or an
   approval settles that earlier reset (§4.2, "The receipt"). On applied alone, including after
   a restart, N says "The new recovery code is in use. Keep every earlier recovery code shown on
   this device for starting over as well, until another of your devices has built on this
   change." (after one start-over that is two codes, after two it is three). Only confirmation
   of the active replacement (§4.2, D-336) lets N declare all its earlier codes void, and an
   approval that drops an earlier reset makes that one's code void; then its receipt goes. A
   later reset merely shown or answered applied is insufficient; confirmation still proves only
   one other holder, not every branch. The account's root, roster and recovery end there. A split
   among friends, if wanted, is made again afterwards (stage 4, §5.8); new audience epochs and
   grants (stage 2) and space epochs (stage 3) are due from the root as at setup.
4. Other accounts see the reset (no `chain`, so "@a started over with new keys", §4.7); once
   their people accept it, their devices grant their audience keys and space epochs again, by
   the usual rules, so A gets its shared chats back as far as `history` allows and reads its
   friends' content again (stages 2 and 3). An old device of A's still running never adopts the
   reset root by itself; it lists "This account may have been started over on another device"
   under Sync issues and stops writing until the sign-out of step 3 reaches it (§4.2).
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
history pages in over REST as now and is searched as it arrives. The web's index is built in
memory after unlock and is never stored (§4.10); Android's FTS tables are in the SQLCipher
database.

### 6.2 Notification text

*Stage 2: not signed off. Do not build from this section.*

Rows (`notification.payload`) and pushes carry ids, plain account details (`{id, handle,
display_name}`) and copies of envelopes the server already holds; devices write the words with
core templates. `notifier::describe` moves into `chorus_core::notify` (fixtures
`fixtures/notify/describe.json`).

| Kind | Payload |
| --- | --- |
| `message`, `dm`, `mention`, `reply`, `member_dm`, `handover` | `{t, kind, scope, channel_id, message_id, account, authors: [ids], attachments: [ids], cards, chat: {channel, space}, text, reply_as?, from_device?}` (`attachments` because the text's associated data binds them, §3.3) |
| `switch` (follower) | `{t, target: account, front_id, view: [ids, levels], arrived: [ids], left: [ids], at, cards}` |
| `post`, `post_reply` | `{t, kind, post_id, account, authors, attachments: [ids], cards, keys (the post's wraps), text}` (`attachments` for the same reason) |
| `own_switch`, `poll_nudge`, `follow`, `recovery`, `recovery_request` | ids only; own-account ones render from the replica |

`account` is `{id, handle, display_name}`; `text` is the item's `text` envelope (or null);
`chat` the channel's and space's `name` envelopes; `cards` a list of `{space, of_type, of_id,
avatar_blob, card}` (`space` the space id or null, `card` the envelope) for the authors or the
subjects shown, copied from the `card` table (the space card where there is one, else the audience
card), each only if the recipient is in that card's delivery set (§4.5). Every card in a payload
is of the account the payload names (`account`, or `target` for a switch), which gives its scope;
with `space`, `of_type`, `of_id` and `avatar_blob` the device has the card's whole associated data
(§3.3). Every copy of a sealed value in a payload or the inbox carries the plain values its
associated data binds.

- **Android** (FCM, UnifiedPush, the 5-minute check, D-096): the app process opens the envelopes
  with its keyring and the cards in its views. Before the first unlock after a reboot (its files
  are not readable yet) it shows "New message from @stars" or "@stars switched".
- **Web push** (§4.10, D-344, D-345a): the service worker never reads the vault. It opens pushes
  only with handles the active tab lends it under a **lease**, and nothing promises more than the
  lease does: a page cannot terminate a worker. The lease stays, with one active tab, because
  pushes must still open words while the active tab is in the background or just closed, and
  because the worker runs on its own and needs a bound when the tab goes without telling it.
  - *The lease.* The active tab, and only it, posts the worker `{type: "vault-lease", keys, until,
    n}`: `keys` the non-extractable handles of the keyring keys that open notification envelopes
    and cards (never `VK`, the device key or the session), `until` the tab's own `Date.now()` plus
    at most 300 000 ms, `n` the revocation count (`kv` `revoke`, §4.10, *Lock*) the tab read when
    it entered its unlocked state. The worker refuses a lease without `n`, or whose `n` is not
    `revoke`'s current value, or whose `until` is more than 300 000 ms after its own clock's now;
    it keeps the handles in memory only, ends the lease at `until`, and remembers the sending
    client's id (for a notification click, §4.10). The active tab renews it every 60 s
    (background-tab timers may stretch that to about a minute; five minutes covers it). A lease
    is **live** while the worker's clock is before `until` and `revoke` in IndexedDB equals its
    `n`. Because `until` is set by the tab when it sends, a renewal delivered late after the tab
    died still ends 5 minutes after it was sent; tab and worker read the same system clock.
  - *Why a durable count:* a `lock` message reaches only the worker the tab posts to. An update
    (`skipWaiting()`, `clients.claim()`) can replace that worker while the old one is still
    finishing a push event, and the old one never gets the message; and posting is not handling,
    so a push can be handled after an erase's deletion and before the `lock` message. Every worker
    generation reads the same IndexedDB, so `revoke` stops them all, and its commit, before
    anything else of a lock or an erase, is the boundary.
  - *A push.* Each opened notification is tagged `opened:<n>:<id>`, `id` the push's own id (or a
    random one), so two never replace each other and a worker finds its own. The worker reads
    `revoke` (1) before opening: the lease live, it opens the envelopes and cards as before; (2)
    after opening and before showing: still live, it shows the words, storing nothing; otherwise
    it drops the words and the handles and shows the generic line instead; (3) when
    `showNotification` has resolved: revoked since, it closes the notification with its own tag
    and shows the generic line. With no live lease it asks the window clients for one
    (`postMessage`) and waits at most 1 s; the active tab, if unlocked, answers. With none, it
    shows a generic line ("New message", "Switched", "New post") with only plain account details
    (§2.3).
  - *The bounds, stated exactly.* **What a revocation commit stops is display, not decryption.**
    A worker whose check 1 ran before the commit can still be decrypting, or start or finish
    decrypting, after it: the words then exist in that worker's memory, as in any running app's
    (§1.3), and are dropped at check 2. No words reach the screen from a push whose check 2 runs
    after the commit. A push whose check 2 ran before the commit can have its words on screen from
    the moment they are shown until its check 3, which follows `showNotification`'s resolution
    at once, or until the locking tab's close (§4.10, *Lock* step 4) if it was already shown then,
    whichever comes first. If the browser ends that worker between showing and check 3, and the
    notification appeared after the locking tab's close, it stays until the next Chorus page
    starts: every page, at its start and whether or not it gets the lock, closes the
    notifications whose tag `opened:<n>:<id>` has an `n` below `revoke`. Without a lock (the tab
    closed or crashed), a lease stays usable until its `until`: at most 5 minutes after the tab
    sent its last renewal. What the system did with a notification while it was shown (read on a
    lock screen, mirrored to a watch) cannot be undone.
  - *Ending it.* The worker drops the handles on a `lock` message (and closes the notifications
    it showed with opened words), at the first event after `until` or after `revoke` changed, and
    when it is restarted (memory only). It is never asked to stop and never assumed stopped.
    A busy or stuck worker's memory holds the handles until the browser ends it, as any running
    app's memory holds its keys (§1.3).
  - Worker decryption, the lease's `until`, revocation, the tags and the generic fallback share
    `push.json` vectors.
- A payload over the push limit (3000 bytes, FCM 2700) drops `text`; the device fetches the item
  (`GET /messages/{id}`, sealed) and opens it.
- The inbox (`GET /notifications`) renders the same way.

### 6.3 Other accounts' profiles, directories, front names and posts

*Stage 2: not signed off. Do not build from this section.*

SYNC §4.3 views, built at last. The server pushes privacy-filtered rows with sealed fields over
the socket (`{"t":"views", "records": [...], "to": view_seq}`), the device stores them, a null
row evicts. Kinds: `member` (a profile: only the parts the viewer may see, as `profiles.rs`
decides now), `card`, `post` (with revisions and `keys`), `relationship`, `list`, `feed`,
`field_def`, `front` (`follower_front_view`), `key` (grants, shares and the `key.audience`
records of the viewer's families, filtered to `{family, epoch, kid, prev}` by the server when it
builds the view, §4.8), `follow` (follows where the viewer is the follower, which
its own scope doesn't hold), `account` (handle, display name, avatar, kind, exchange keys).
`view_log(account_id, view_seq, kind, id)` and regeneration on demand, as §4.3 sketched. REST
reads (`/accounts/{id}/members`, `/posts`, `/follows/{id}/view`…) keep their shapes with sealed
fields for older code paths and tokens. Friends' posts are kept offline at last.

### 6.4 Follower front names

*Stage 2: not signed off. Do not build from this section.*

The view stays ids and levels; names, glyphs and avatars come from cards; a state is the
`value.sealed` envelope the server copied into the entry when the change was queued, so it still
shows only at a reveal (NOTIFICATIONS §5 rule 10). A rename shows in a follower's current view at
once instead of at the next reveal; a name reveals nothing about fronting.

### 6.5 Default handles (D-126)

*Stage 2: not signed off. Do not build from this section.*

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

*Stage 4: not signed off. Do not build from this section.*

- Their bodies keep structure plain and content as envelopes.
- A token created with **content access** (Advanced) gets a second, key part `T` shown once with
  it (`chorusk_<base64url T>`), never sent to the server. The creating device writes
  `key.token {token_id, root, ring, mac}`, whose `ring` holds the token key
  `TK = HKDF(T, "chorus/v1/token")` sealed under the account's keyring, and wraps the root to
  `token:<id>` under `TK`. Every device of the account can open `key.token`, so any of them
  wraps later roots to the token (§5.6). Revoking it writes `key.token {revoked: true}` and is a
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
| Statistics | UTC intervals only; local-day boundaries and aggregation move to devices (§2.5, D-343) |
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

A follower or bucket member holds the epochs of A's families it is in, so it sees when one
changes: that someone left that family, or that A signed out a device or revoked a token (§4.3),
and when, though not who (its view has no `members`). That is new compared with today, where a
follower learns nothing of other followers; it is small, says nothing about fronting, and the
epoch is written when the change happens, never at a switch (rule 3 above). It can't be avoided
without leaving the removed account able to read what comes after.

Space grants now reach every member of the space (§4.8), so members see which account was given
which epoch and when. Who is in the space, with which role and permissions (`history`
included), is already plain to every member (§1.2); what is new is the time a holder's device
granted it, which is the side channel above. Nothing in NOTIFICATIONS §5 reads grants.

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

In a sealed scope, at ingest of a new op, after the version gate (§9.1: `upgrade_required` is checked first): every path `SEALED` lists for the kind is an envelope
(`must_seal`, retry: the device seals and sends again); each is well formed with a Padmé size; `k`
or each `w` key is the one its `KeyRule` asks for (the space's epoch; the owning account's `P` in
an internal space that has no epoch; the author's `P` for a non-public message, known to the server by `key.root.p`, projected as (account, root epoch) →
private kid, never by deriving it; for `attachment.create` either of those; an item key of that post; the
audience families of the field's audience; the card key), and for new writes the **current**
epoch of its family (`stale_key`, retry: the device reseals pending ops under current keys and
sends again, so an offline device can't seal under an epoch a removed member holds). A
`post.attachment` can't be checked when it arrives (its post comes after), so the check is on the
item that lists attachments: a message is refused (`must_seal`) unless each attachment it lists
is sealed under the message's own rule (the epoch, or `P` for an aside or members-only message),
and a post unless each is sealed under one of the item keys in its `keys`. Restore pushes skip
the current-epoch check only while the restore window is open (`ingest::restore_open`, SYNC §7.3)
and only for ops whose `occurred_at` is before it opened; any other push marked `restore` is
checked as a new write. A record that names an epoch that isn't applied is refused (§4.8).
Posts: `keys` covers the post's audience families. Every key id the server compares is given to
it in plain in a record: epochs by `kid` in `key.root`, `key.audience` and `key.space_epoch`, `P`
by `key.root.p`, item keys by `keys`; no other derived key is ever an envelope's `k` or `w` key.
Ops into a plain scope must hold no envelope.
The server holds no key, so it can't check a MAC, a signature or `auth`: it checks their shape
(lengths, `sig.by` and `auth.e` present) and stores and forwards them. It can't tell a ciphertext
from garbage either; it only stops an honest writer from sealing to the wrong readers or to
readers who left.

### 8.3 Readers

`seal::open(op, keyring)` then `seal::check(op)`:

- A key the device doesn't hold yet: the field reads as *locked* ("Can't be read yet"); the
  entity is re-projected when the key arrives.
- An op §4.11 requires to be authenticated that isn't, or a key record whose MAC or signature
  doesn't verify: the record **fails** as below, with the reason "Not written by this account's
  devices" or "This chat's keys don't check out", and unlike below its plain structure is not
  projected on the device either (the server's rows still hold it).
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
  with one more rule), so no repair loop. Its pushes are refused `upgrade_required` (`retry:
  false`), which today's clients show in Sync issues with the message "Update Chorus to keep
  syncing this chat": if its account is sealed, every push, into a plain space as much as a sealed
  one; if its account is plain, every push into a sealed space (a shared space another account
  sealed). The server checks this before `must_seal` (§8.2, §9.2), so such a device is told to
  update, never to set up encryption, which it can't do yet.
- **`welcome.read_only`**: one string field, absent when the account may write. Its values are
  `"suspended"` (lane A's: the account is suspended) and `"upgrade_required"` (this gate: the
  device lacks a capability its sealed account needs, `account.needs`). When both apply it is
  `"upgrade_required"` (lane A, 2026-11-16: updating is the one thing the person can do, and a
  device below the gate is sent no sealed ops; after it updates it is told `"suspended"`). A client that doesn't know a value treats it as read-only. `"upgrade_required"`
  means the device may not write at all until it updates: every push from it is refused
  `upgrade_required`, plain spaces included, so a suspended account gets no way to write through a
  device below the gate, and read-only means the same on every client that knows the value and
  every one that doesn't.

### 9.2 Sealed and plain side by side (E3 to E6)

- Accounts turn sealing on one at a time (§5.1). A plain account works as now.
- A sealed account's audiences are sealed at once. Readers without keys (plain accounts, or not
  granted yet) see "Sealed: set up encryption to read this".
- **When a chat seals.** Who may write the first epoch is a server rule (the owner, or either
  side of a DM); what a device trusts is its own account's checkpoint, or the person's opening of
  the invitation and the inviter's signature (§4.11). A DM seals (epoch 1 written by
  either side) once both accounts are sealed. A shared space that a sealed account creates with
  sealed accounts is sealed at creation by the creating device, granted to the accounts the
  person picked. An existing shared space is sealed by its owner: when every present member
  account is sealed, the owner's devices offer "Everyone here has set up encryption. Seal this
  chat?" with the list of accounts that will hold its keys; Seal now is there earlier too, and
  locks out who hasn't set up. Admins can't seal (agent's proposal, D-222). Until it is sealed
  the header says "Not sealed yet: waiting for @owner" or "waiting for @b". Once sealed, a plain
  member can't read new messages, and its pushes there are refused: `upgrade_required` from a
  device without `seal1` (checked first, §9.1: it is told to update), `must_seal` from one with it
  (its device says to set up encryption). An internal space seals with its account, under `P` while it has never
  had a guest (§2.1); its own epochs start with its first guest (stage 3, §4.4).
- **A device never unseals a chat.** Each device keeps in its keyring the scopes it has seen
  sealed (an epoch it accepted), and every device of a sealed account writes the checkpoint
  `key.sealed` (§4.11) in its account scope when it first accepts an epoch there and when it
  accepts a newer one, so its other and later devices know too, and know which chain. A
  device writes plain into a space only when neither place has it, the log it holds shows no
  epoch, and a present member has no exchange key the device can see or pinned before (the
  header names that member). Otherwise it writes nothing there until it holds the current epoch.
  A device holding its account's root never writes plain into the account scope or the internal
  space, and a device that redeemed a Link with a `k` part knows its account is sealed (§5.2).
  What the server can still do is hide every one of these signs from a device that has none yet
  (a device that never held its account's keys, or a new one before it has synced the
  `key.sealed` records); the chat then shows "Not sealed yet" where the person knows it is
  sealed (§1.3).
- A sealed account reading a plain account's content: plain values in views, as now.
- Quoting or forwarding across: a snapshot is sealed for its destination; a plain account's
  device can't quote what it couldn't open (it quotes by id).

### 9.3 Turning it on for existing data

*Stage 4: not signed off. Do not build from this section.*

§5.1, then E6 seals the history. Between E3 and E6 an account's new writes are sealed and its
older ones plain.

### 9.4 Sealing in place (E6)

*Stage 4: not signed off. Do not build from this section.*

`POST /ops/{id}/seal {payload}` and `POST /ops/seal {ops: [{id, payload}]}` (≤ 500): the device
sends an op's payload with its sealed paths sealed.

- **Who**: a device session of the op's `account_id` (its author account; that includes
  server-written ops stamped with the account, such as default channel names), in a scope the
  account still has.
- **What is accepted**: the stored payload with each sealed path replaced by an envelope, plus
  the derived plain fields `mentions` and `keys`, plus the file fields (`blob_hash`,
  `thumb_blob_hash`, `size`, `avatar_blob`, `banner_blob`) changed to those of sealed blobs the
  device has uploaded under its account (holder proofs, D-119), and nothing else: every other
  plain value byte for byte equal (`409 changed` otherwise). Envelope keys must be ones the scope
  has. The sealing device opens what it sealed and compares with its plain copy before sending,
  so a bad seal never replaces content.
- **Files**: for each plain file an op names, the sealing device downloads it, encrypts it under
  a fresh `F` (§3.6), uploads the blob and its thumbnail, and seals `F` in `file_key` (or
  `avatar_key`, `banner_key`) beside the new file fields. After the op's transaction, a plain blob
  that no op in the live log or the archive names any more is deleted from the blob directory. A
  plain blob still named (by an op of an account that never comes back, or a forward its own
  author hasn't sealed yet) stays, and `seal-status` lists it.
- **Idempotent**: sealing an already sealed op with the same payload is `200`; with another,
  `409 already_sealed`.
- **Crash-safe**: one transaction per op: update `op.payload`, insert `op_reseal (n, op_id,
  scope)`, re-project the entity (`project::entity`), regenerate its revisions
  (`message_revision`, `post_revision_diff`), delete its FTS row, rewrite notification rows and
  follower or space front view entries that hold its plain text or names. `id`, `seq`, `hlc`,
  times and `status` never change, so digests don't.
- **Replicas**: `hello` gains `reseal` (the highest `op_reseal.n` applied); catch-up and live
  fan-out send `{"t":"resealed","scope":…,"ops":[{id, payload}],"to":n}` to whoever may read the
  op. A device that holds the op opens the new payload, checks it (§8.3) and compares every
  opened value with its own copy (file fields and file keys aside, which change); only when all
  are equal does it replace its stored wire copy, keeping its opened copy. On a difference it
  keeps what it had and lists the op in Sync issues ("Sealed copy differs"). A device that later
  receives a plain payload for an op it holds sealed (a restore from an older backup) keeps its
  sealed copy and seals it in place again.
- **History epochs for spaces**: before sealing a space's old messages, a device holding the
  current live epoch writes epochs with `reason: history`, `covers: {from, until}` and `after`
  naming that live epoch, cut at every join without `history` (received times), with `grants` to
  the members entitled to that range (§4.4), and seals each old
  message under the epoch covering its `received_at`. Asides and members-only messages under the
  author's `P`. Account-scope history under the current keys; old posts get item keys.
- **Exports**: before an account is reported sealed (`seal-status`, §9.5 step 3), its export jobs
  are cancelled or drained, their files and `.part` files under `data/exports/` deleted and their
  download links invalidated (`export_job.rs` streams to `data/exports/<id>.zip.part` from its own
  read snapshot, so refusing new requests is not enough). From then the server makes only the
  sealed archive for it (§6.8).
- **The cold archive** (D-166, if G5 has landed): `GET /ops/unsealed?scope=&after=` lists the
  caller's plain ops in the live log and the archive; sealing writes to whichever holds the op.
- **Accounts that never come back** stay plain. `chorus-server seal-status` lists, per account,
  sealed or not, plain ops and plain blobs left; spaces that stay plain because a member never
  set up are listed too.

### 9.5 Backups and the old plain ones

*Stage 4: not signed off. Do not build from this section.*

1. Before E6 runs on the live server: a backup, verified by restoring it into a scratch
   directory (G4's check), and a dry run of the whole seal on a copy of the live database (the
   owner approves the run, D-163).
2. **The old text left in the files.** SQLite marks rewritten and deleted pages free without
   clearing them and keeps old frames in the WAL, and the backup copies pages. From E6 on the
   server opens every connection with `PRAGMA secure_delete = ON`. When the run ends it runs
   `PRAGMA wal_checkpoint(TRUNCATE)`, `VACUUM` (which needs free disk about the database's size;
   checked first) and a checkpoint again, and the same on each archive database (D-166).
3. After every returning account has sealed: a new backup, verified by a restore, and a scan of
   it and of the live database (`chorus-server seal-status --scan`: no plain sealed-class value
   for a sealed account in any row; `PRAGMA freelist_count` 0; an empty WAL; no file in
   `data/exports/` made before the account sealed; the plain blobs left, by account). The scan can't know which bytes are someone's words; the proof at the byte
   level is privacy_audit a45, which writes canaries and searches the raw files. Blocks the
   filesystem has freed are beyond the server's reach.
4. The owner runs `scripts/delete-plain-backups.sh` (written by the agent, never run by it): dry
   run by default, listing local snapshots and offsite objects older than that verified backup;
   `--yes` deletes them. Never-returning accounts' plain data stays in the live database and the
   backups after, as their own content.

---

## 10. Performance and size

| Budget (SPEC §9) | Effect | Measure in E1 |
| --- | --- | --- |
| Web opening JS ≤ 300 KB gz (D-116, D-156; 291 KB on 2026-11-13) | The seal glue (WebCrypto calls, envelope handling, keyring store) is in the opening script, estimated 6–10 KB gz; setup, Link, recovery and friends screens load on demand (`lazy-screens.ts`). Ciphers are WebCrypto, so no cipher code ships. | gz size of the glue; `verify.py`'s count |
| Wasm ≤ 500 KB gz (D-108) | Layouts only (classes, bound values, AD, padding, envelope parse, plan/finish, the MAC and signature statements, canonical payloads, keys::due and the chains, base32, codes, Shamir, file layout), no cipher crates (`seal` feature off for `chorus-wasm`), estimated 15–30 KB gz. | before/after |
| Android cold start ≤ 1 s | The front card renders from the projection (plaintext in SQLCipher); the keyring loads after the first frame. The `.so` grows by p256 (ECDH and ECDSA), aes-gcm, hkdf, hmac (estimated 150–250 KB per ABI). | cold start on the device; `.so` size |
| Send → rendered ≤ 50 ms; widget → switch ≤ 150 ms | Sealing is off the render path (§3.7); a switch without a note seals nothing. | unchanged tests |
| Reconnect with 5 000 queued ops ≤ 10 s | Outbox already sealed; incoming ops opened on arrival: native AES-GCM is fast, WebCrypto costs a call per field (estimated 0.05–0.2 ms). | opening 5 000 typical ops on web and Android |
| Server ingestion ≥ 2 000 ops/s; rebuild 1 M ops ≤ 60 s | No crypto on the server; bigger payloads to parse and write. | `perf.rs` and the G1 load run with a sealed corpus |
| Authenticated structure (§4.11) | An HMAC per authenticated op, an ECDSA signature or verification per space epoch or grant (WebCrypto and native, 0.1–0.5 ms each); none per message. | time for a profile edit and for opening a chat's key records on web and Android |
| Sync payload size | Per sealed field about 90 bytes of envelope (22-character key ids), base64 adds a third, Padmé up to 12 %; ciphertext doesn't deflate. A short message's op is estimated at 2× on the wire, the server database at +60–100 % (payloads and rows both hold envelopes); devices keep the wire and opened copies. | a corpus (demo seed plus 10 000 generated messages, 2 000 posts, 500 members): op bytes, deflated frame bytes, `chorus.db` size, before and after |

Record the measurements in NOTES.md; if a budget fails, E1 says what to change before E2.

---

## 11. Phases

### 11.1 Done when

| Phase | Work | Done when |
| --- | --- | --- |
| **E1** Core | `chorus_core::seal` (classes, coordinates, bound values, AD, Padmé, envelope plan/finish/open/check) and `chorus_core::keys` (keyring, `due` with §4.11's rules, the space chain, recovery code, comparison codes, fingerprints, Shamir, wraps, MAC and signature statements, file layout); `authors` and `attachments` added to `REVISE_IMMUTABLE_FIELDS`; the `seal` feature with the ciphers (aes-gcm 0.10, hkdf 0.12, hmac 0.12, sha2 0.10, p256 0.14 `ecdh`+`ecdsa`+`pkcs8`; all already in the lockfile); wasm exports of the layouts and statements; UniFFI exports of the whole; `web/src/lib/seal/` on WebCrypto; the SW's AD builder and one-level unwrap | Every vector in `fixtures/crypto/` and `fixtures/keys/` passes on Rust, wasm in Node, UniFFI in the Android JVM tests and WebCrypto in vitest (the SW's JS on `ad.json`, `envelope.json`, `wrap.json`, `multi_envelope.json`); the fuzzers generate envelopes and never fail a projection; §10's measurements are in NOTES |
| **E2** Root and devices (stage 1) | Seal keys registered after redeem, the call repeatable to add or replace the approval tag; `key.root` with signing keys, `p`, `at`, `self`, `chain`, `mac`, `wraps` and `roster` (with their own server checks), `revoked` and `recovery`; who holds a root (roster and additions) and the rotation's roster (§4.2); adoption by the `prev` chain; `key.wrap`, `key.device` with `link`, `key.recovery {code}`; `keys::due`'s root part (wraps to additions; each device adding again what it added, the Link's maker included); reset roots listed under Sync issues and never adopted; Link with the fragment secret (the QR encoder moved into core); approving a device by the typed secret code with its tag and proof; recovery anchored in the code's secret; the new recovery code offered at sign-out and carried in the rotation's root; setup with the code; restore with the code; sign-out rotation of the root; root changes as proposals, unsettled until the device's own chain shows them applied or discarded (the person told), each with its base and a receipt kept beside the chain summary, the sessions part resumed; a device's first root checked down to the chain's start, and what it keeps of its chain; roots a device cannot place stopping its writes (roots below the start of its chain being history, a linked device's bootstrap records the one write allowed), and an approval replacing its chain with the report of what was dropped and the settling of its proposals; a recovering device keeping its recovery secret until (it is in the newest root’s roster OR its own `key.device` under that root is applied) AND step 5 is applied or declined, taking newer roots by the recovery key's wrap meanwhile and adding itself under each first; applied proposals kept apart from confirmed ones, the previous code let go only on confirmation (D-336); cancelling a proposal never pushed; a new recovery code made on its own (`reason: code`, Settings, D-337); `caps`, the gate and `welcome.read_only` | On the emulator and the web against an isolated demo server: a second device links by QR and reads; a third links while the second signs a fourth out without having seen the third, and gets the newest root from the Link's maker; with all signed out, a new one restores with the code; a build without `seal1` gets no envelope, its pushes are refused `upgrade_required` (into a plain space too, and before `must_seal` in a sealed shared space of a plain account) and its welcome says `upgrade_required`; every stage 1 fixture of §11.2 passes; privacy_audit a32, a37, a57, and a47's root and device cases |
| **E3** Private data (stage 1) | `P`, changing with the root (older values read through `prev`); the internal space's channels and messages under `P` while it has never had a guest (no space epochs); asides and members-only messages there, `mentions`, prefs, drafts, stages, front notes, the private names (§2.2), profile parts whose audience is private, sort keys, sigils, proxy tags; **files** of everything sealed here; `must_seal` and `stale_key` for `P` by the root's `p`; device-side exports; the server's exports refused for sealed data | A scan of the demo database after writing a private entry, aside, pref, note and photo on a sealed account finds no canary text and no plain file bytes; after a sign-out, older private values still open on the remaining devices and new ones are sealed under the new `P`; a device's export equals the server's export of the same data on a plain copy of the account (fixture); privacy_audit a38, a44 |
| **E4** Views and audiences (stage 2) | `op.auth` stored and forwarded; only current-root ops counting; private posts (item keys under `P`) with the other posts; Views (§6.3), with `key.audience` filtered for other accounts; audience snapshots with `as_of`; "Only us" for an audience with no authenticated op; new item keys on an edit after a revocation; audience families with `members`, card keys, grants, `keys::due`; `auth` on the ops of §4.11 and on `POST /follows`; restated audiences; cards; posts' item keys; default handles from owning devices; feeds' three values; notifications rendered on devices (Android, web push, inbox) | privacy_audit a33–a35, a42, a46, a47's account cases and the extended reveal property test pass; a friend's profile and posts open offline; a follower's switch notification from a sealed account shows names on Android and in web push |
| **E5** Spaces (stage 3) | `key.sealed`; an internal space's own epochs from its first guest; Signed space epochs (start, leave, join without history, revoke) with their `after` and `grants`, grants delivered to every member, the checkpoints (with `gen`) and chain of §4.11, floors, the server's `conflict` and `stale_key` on epochs and grants, invitations opened by the person, lazy successors after another member's revoking change, space card keys, the owner's Seal now with its list, sealed-scope memory, guests, files in spaces | Two accounts chat on an isolated demo with the server holding only ciphertext (scan); a removed member's keys don't open a message written after; a joiner without `history` can't open earlier ciphertext of that epoch; privacy_audit a36, a47's space cases, a49; the chaos test (SYNC §9.3) runs with key ops and envelopes |
| **E6** Seal in place (stage 4) | `/ops/{id}/seal`, `/ops/seal` with files, `resealed` frames and cursor with the compare, history epochs, projections regenerated, FTS dropped, plain blobs deleted, `secure_delete`, checkpoint and `VACUUM`, `seal-status` with `--scan`, the deletion script | On a copy of the live database: the run completes, the scan finds no plain content for sealed accounts, no free pages and an empty WAL, and lists the rest; a backup taken after is restored and scanned; the owner runs the deletion; privacy_audit a39, a45 |
| **E7** Friends (stage 4) | `key.recovery {shares}`, `key.share`, requests and releases (`recovery_release` records, their wrap and the subset search), one typed secret code per holder and the `tags` list, the split's own anchor, the recovery order of §5.8 step 7, the request shown and cancellable on the account's own devices | A restore with 2 of 3 friends on a demo; releases open only on the new device; privacy_audit a41, a48 |
| **E8** Tokens (stage 4) | Content tokens with `key.token`, `chorus-open`, the overlay fragment key, webhooks and SSE with envelopes | A webhook consumer reads a message through the helper; the overlay shows names; revoking the token rotates; privacy_audit a40, a43 |

### 11.2 Fixtures (`fixtures/crypto/`, `fixtures/keys/`, `fixtures/notify/`)

Each vector fixes its keys, nonces, ephemeral keys and randomness, so every platform must produce
the same bytes. Private keys are given as PKCS#8 and as JWK (WebCrypto imports either), public keys
as SPKI.

**Stage 1's fixtures** (what E2 and E3 must pass; the rest below are later stages', and E1's are
built). In `fixtures/keys/`, one file per group, each case a JSON object with its inputs, the
exact bytes of every statement it makes and the expected result:

- `root.json`: `key.root` records of epochs 1, 2 and a reset: the root fields, `self`
  (`root-self`), `chain` (`root`), `mac` over the root fields, the roster and `revoked` (empty,
  and with two names) and the `mac` of the root below (empty at epoch 1 and at the reset), a
  `recovery` entry with its own MAC; refused: a roster whose names differ from `wraps` or are out
  of order, a `wraps` name that `revoked` names, a `mac` made without the roster or without the
  `mac` below, a `recovery` entry whose rid is not in `wraps`; refused by a device though the
  server took it: a `revoked` out of order or naming a name twice, a roster naming
  `recovery:<rid>` whose entry was stripped from `recovery` (no verified `key.recovery`), a
  `recovery` entry whose kid(`public`) differs from the roster's kid. A `code` root (round 8,
  D-337): its root fields with `lp("code")` (the only bytes that differ from a sign-out's), its
  roster the previous one plus the new code key less the old one, `revoked` naming the old code
  key only, `recovery` holding the new `key.recovery`; refused by the server: a reason outside the
  six.
- `roster.json`: who holds root e (its roster and its verified additions); the roster of e + 1
  computed from them less what is revoked; a sign-out whose addition written after the person
  chose it is left out; a roster or `revoked` read from a record not on the adopted chain
  ignored; an addition under an older root ignored; the writing device always in; a lone device
  rotating and holding the new root; the setup device (no `key.device`) wrapped to the seal key
  the server registered for it when its kid is the roster's, and left out when it isn't; a
  `key.wrap` to a roster device that has no `key.device` accepted by the server; a `key.token`
  whose `root` is the root's kid, and one with `revoked` set adding nothing.
- `adopt.json`: a device that missed two rotations walks `prev` 3 → 2 → 1 and adopts 3 from
  root 3's wrap alone; a walk ending at another root refused; a device whose own proposal for
  e + 1 lost adopting the winner of e + 1; a device holding e - 1 first shown an unverified record
  for epoch e (its `mac` does not verify), stopped by it, then adopting the genuine root of e from
  its wrap and staying stopped until an approval settles the unverified record; the roster and `revoked` read from the device's own copy; a walk
  3 → 2 → 1 through a variant of root 2 (the same statement and kid, a valid `mac` of its own made
  with `RK₂`, one revocation left out) refused, because root 3's `mac` covers the genuine root 2's
  `mac`; a device in no roster of a newer root stopping its writes and publishing its approval
  tag, released by its adder's wrap; an approved device left out of a rotation after its approver
  was signed out drawing a new code and publishing its tag. **Conflicting roots**, each stopping
  every write (no envelope, key record or root pushed) and publishing the approval tag, the chain
  unchanged until a valid proof: a device that adopted a false e + 1 (signed by `Gₑ`, wrapped to
  it) shown the genuine e + 1, once with a wrap to it and once without (same epoch); a device at
  e + 2 shown a genuine e + 1 other than its own (lower epoch); a device at a false e + 1 shown the
  real e + 2, whose walk reaches a different e + 1 (higher epoch); a `reset` root listed under Sync
  issues and stopping writes. Then each approved: the approved root's `proof` checked, the walk
  down to the newest root both hold (e), the chain above it replaced, the records shown before
  settled, a refused write sealed again under the approved root. **First adoption at e > 1**: a
  linked device given root 4 walks 4 → 3 → 2 → 1 and checks every record bottom-up before
  adopting; the same with root 3's `chain` made by another key, or root 2's `mac` not covering
  root 1's, adopting nothing; a recovery with `e₀` = 3 walking past 3 to the newest reset at 2;
  what the device keeps after (each root's epoch, kid, `mac`, signing key and `at`, the revocations with
  their epochs, the verified recovery keys, the newest record). **Replacement reports**: a device
  whose dropped e + 1 (its own, answered `applied` by the server) carried a new code key and the
  revocation of a device, approved onto a genuine e + 1 that carries neither: it reports the code
  as not in use and the sign-out as not kept, and its yes writes a new `signout` proposal; a
  device whose proposal it recorded discarded (on a false e + 1 it adopted) finding it on the
  approved chain: applied after all, its sessions ended from the receipt after a restart between
  recording the fact and the calls, and the code reported in use; a dropped root that revoked an
  old code key reported only through the code message, never as a sign-out; an approval with no
  common root (b none: a device holding 1 and 2 approved onto a chain starting at a reset at 3)
  dropping both its roots, its chain then starting at 3. **History and bootstrap**: N after a
  reset at 3, and a device linked after it, shown the pre-reset roots 1 and 2 on an honest server,
  not stopped (records below the start of their chain are history); an old device holding 2
  shown the reset at 3, stopped; a linked device holding its Link's root e that sees e + 1 leave it
  out: stopped, writing once its `key.device` under e with `link` and its wrap to itself and
  nothing else (no envelope, no other key record), then its maker adding it under e + 1, which it
  adopts by `prev`, released; a recovering device that adopted t and sees t + 1 (wrapped to the
  code key, not to it) before its `key.device` is applied: taking t + 1 by the recovery key's wrap,
  writing its `key.device` under t + 1, never stopped; the same with t + 1 revoking the code:
  stopped and asking to be approved. **Recovery secret** (round 8): a recovering device whose
  step 5 sign-out loses to a rotation wrapped to the code key and not to it: adopting the winner
  by the recovery key, keeping the secret, writing its `key.device` and wrap under the winner,
  making no proposal until that is applied, then asked step 5 again; the secret erased only once
  (it is in the newest root’s roster OR its own `key.device` under that root is applied) AND step 5 is applied or declined, never
  before.
- `proposal.json`: a sign-out recorded as a proposal before it is pushed, its bytes pushed
  unchanged after a stop; answered `applied`: adopted, then the device's sessions ended, and a stop
  between the two ending them after the restart; a stop before the answer, then the server
  showing the proposal's own record at e + 1 (applied) or another, which settles nothing until
  the device adopts it by its wrap (then discarded); a lost race: `conflict`, the winner adopted,
  then the proposal discarded, no session ended, nothing more written and the person told (the
  message's inputs); a sign-out with a new code that loses, the code key void and "throw it away"
  said only once the winner is adopted; two sign-outs at once on two devices, one applied, the other discarded,
  never a root written on top of the winner; a recovering device whose proposal loses, adopting
  the winner by the recovery key's wrap, signing nobody out, and telling the person; one whose
  winner opens neither way, stopped and asking to be approved; a recovering device making its
  proposal only after its own `key.device` is applied. **Unsettled** (round 7): a sign-out with a
  new code answered `conflict` though the server applied it (a false conflict), then the proposal's
  own record shown at e + 1, or adopted by `prev` from a later root e + 2: recorded applied, "keep
  both recovery codes" said before and "the new recovery code is in use" after, the sessions ended,
  never "throw it away" before a root of e + 1 is adopted; a push repeated after a crash (and one
  after a timeout) meeting `conflict` because its own record is applied: recorded applied from
  the record at e + 1, not discarded; `conflict` with another record shown at e + 1 that the device
  cannot take: unsettled, stopped, settled by the approval; a second root change refused while
  one is unsettled; a proposal built on a false e that an approval drops (approved chain ending at
  e, or at e + 1): discarded, never pushed after the release, the person told; a proposal never
  answered whose base the approval keeps and whose epoch the approved chain does not reach:
  pushed again once released; the receipt's fields and its being kept after the fact. **Old
  codes** (round 8, D-336): a sign-out with a new code answered `applied` by a server that never
  kept it (a fabricated applied): the root adopted, the sessions ended, "keep your previous
  recovery code as well" said and never "throw away the one before it"; the same with no answer
  and the device's own record shown back (an echo): the same result; then confirmed by a later
  root e + 2 another device wrote whose walk reaches the proposal ("you can now throw away the one
  before it"), and not by e + 2 the device wrote itself; confirmed by an approval onto a chain that
  carries it; a roster with no other device ("keep both recovery codes safe"); confirmed after a
  later root replaced the new code: nothing said about either. **Cancelling** (round 8): a
  proposal never pushed (the device offline) cancelled when the person confirms an urgent
  sign-out: recorded discarded, its code void and said to be, the new proposal made; one whose
  receipt says it was being pushed (a crash between the mark and the send) not cancellable: the
  urgent sign-out waits, "use another of your devices" shown. **A new code alone** (round 8,
  D-337): a `code` proposal drawn and typed back before anything is written, with no sessions;
  applied, unsettled and discarded with their messages; refused as a second change while a
  sign-out is unsettled. **Receipt wording** (round 8): the date and the device labels kept for
  every proposal and used after a device is renamed; a discarded proposal found on the approved
  chain with a new code: "in use after all: keep it" when the approved chain's newest root holds
  its rid, "replaced since by a newer one" when a later root revoked it; a proposal on a dropped
  base with a new code: the void-code sentence in its message.
- `link.json`: the `chorus-linked/1` statement's bytes and its tag; the maker recognising its
  linked device in a `key.device` under e that root e + 1 left out, and writing `key.device` and
  `key.wrap` under e + 1; a `key.device` under e with no `link`, or a `link` over another seal
  key or device id, added by nobody; a device the maker added left out of a later roster added
  again, and a revoked one not; the maker already holding e + 1 when it first sees the linked
  device's `key.device` under e, recognising it and adding it under e + 1; a Link `redeemed` just
  before a rotation keeping the link key, one `expired` unredeemed dropping it.
- `approve.json`: from fixed `a`: the 16 characters, `Ka`, the `approve` tag and the `proof`;
  decoding with case and I/L/O aliases; a record with another seal key, device id or account
  refused; a proof over another root kid or signing key refused; the approver writing one
  `key.device` that carries `approval` (the wrap and `proof`), read as the device's `key.wrap`;
  `keys::due` on another device writing no second wrap to it.
- `setup.json` and `reset.json`: a setup answered `conflict` whose own record is at epoch 1
  (a push repeated after a restart): applied; one answered `conflict` with another record at
  epoch 1: kept unsettled with its code ("keep the recovery code shown here"), asking to be
  approved, and settled by the approved chain's epoch 1 (another: discarded, the code void; its
  own: applied); a reset at the newest applied epoch plus one; one answered `conflict` with
  another record at its epoch: unsettled, nobody signed out, settled discarded by an approval
  (code void, nothing drawn again), or started over by the person (a new reset proposal, the
  earlier code retained until the new one is confirmed); the old devices signed out only after the
  reset is applied, and a stop between finishing it. Round 8: a reset at 3, unsettled, discarded
  by the person's approval onto a lower chain of roots 1 and 2 found on an old device: never
  pushed after the release, nobody signed out, the code void; a setup discarded by an approved
  chain that starts at a reset; a reset started over: the earlier one recorded discarded first,
  then the server showing the earlier reset's record (or answering it `applied`): nothing
  settled, no keys needed; an approval onto a chain that carries the earlier reset: applied after
  all, the old devices signed out from its receipt and its code reported by its rid.
- `recovery.json`: a recovery secret (layout of §4.9) under `Krec`; the code key carried in the
  first root's `recovery`; a recovering device given the genuine wrapped private half and a root
  chain from the anchor accepts it; the genuine private half with a substituted root (its own
  `self`, a valid wrap to the recovery key) refused; a root that chains from the anchor but whose
  wrap opens to another kid refused; a code replaced at a sign-out, inside that root, and the
  old code then reaching no root after it ("replaced"); a recovery key with wraps of roots e and
  e + 2 but not of e + 1, recovering at e + 2 through `prev` (not "replaced"); a `reset` root
  newer than the newest root the code reaches read as "replaced"; a `private` that is a bare
  PKCS#8 with no recovery-secret frame refused.
- In `fixtures/crypto/` (E1's files, extended): `mac.json` for the purposes `root` (now with the
  roster and the `mac` below), `device` and `recovery`; `sig.json` for `root` and `root-self`; the `chorus-linked/1`
  tag with them as `linked`.

**Round 9 additions to the stage 1 files above:**

- `reset.json`: server stores R1 but loses the answer; N records R1 discarded before making R2;
  server keeps serving R1 and fabricates `applied` for R2. N adopts R2 and ends sessions, but
  says to retain R1’s paper. Restart before/after each receipt write and answer preserves that
  instruction. An echo of R2 or a successor written by N does not confirm; a later root written
  by another holder or an approval onto R2’s chain does. Only then permit disposal of R1’s paper;
  approval dropping R1 remains the other disposal path. Initial setup/reset never says “both”.
  R1's receipt is still there after R2 is applied (R2 starts the chain again) and is dropped
  only on R2's confirmation or an approval settling R1. Starting over twice (R1, R2 both recorded
  discarded, R3 answered `applied`): both earlier receipts survive restarts, the message says to
  keep every earlier code shown for starting over (three codes, never “both”, though R3's roster
  names no other device), and R3's confirmation voids R1's and R2's codes together and says to
  throw away every earlier code, not “the one before it”; each code is dated by its root's `at`.
- `adopt.json`: N’s own step-5 root includes N in its roster without a new `key.device`;
  step 5 applied plus roster membership erases the recovery secret. Another device’s successor
  includes N in its roster: step 5 can run without another addition; declining erases the
  secret, yes keeps it until applied. A winner wrapped only to the recovery key still requires
  N’s applied addition first; an unsettled or discarded step 5 keeps the secret until the
  repeated decision is applied or declined. Exercise restart at each readiness/decision write.
- `proposal.json`: existing A/B/C hold e; A’s replacement code reaches B, B builds a later
  root, A confirms, C remains at e. Repeat with a newly joined B and mixed subsets. Message:
  “Another of your devices has built on this change”; never claim every device caught up.
  Initial setup/reset omit previous-paper messages; code-only proposals omit all device
  sign-out claims, including dropped-base and found-after-all reports. C2 wins over concurrent
  C3 and revokes C1: discard C3 and keep C2, never tell the person to keep C1. A winner retaining
  C1 instead keeps C1; a further replacement refers to that newest code by the date of the root
  that added it ("made on <date> on another of your devices"), never by words or a name.
- `fixtures/crypto/recovery_code.json`: 16 zero bytes encode as eleven `abandon` and `about`;
  sixteen `ff` bytes encode as eleven `zoo` and `wrong`. Fix checksum bits (0011 and 0101),
  all twelve indices, the canonical string's exact bytes (lowercase, single U+0020, no trailing
  newline; the QR payload equals them) and decoded s. Decode identically: upper and mixed ASCII
  case; leading and trailing spaces, tabs, LF, CR LF and FF; runs of them between words. Fail as
  a typo, before anything is derived: words separated by U+00A0, U+0085, U+FEFF or U+3000; a
  leading U+FEFF; a word in full-width letters (`ａｂａｎｄｏｎ`, which NFKD would have turned
  into `abandon`); a non-ASCII letter that Unicode lowercasing would map onto a word (U+212A
  KELVIN SIGN then `id`, which `toLowerCase` makes `kid`). Eleven/thirteen words, unknown words
  and twelve `abandon` fail before recovery.
  Round-trip nonuniform inputs and pin the list hash (§4.9). Existing s→Krec, recovery-secret,
  root, signature, MAC and wrap byte vectors are unchanged; remove old Crockford recovery-text
  and four-byte checksum expectations. Approval-code Crockford vectors remain unchanged.
- `fixtures/keys/private.json`: `system.set.timezone` is a Private envelope under P, decrypts
  only with account keys, and never appears plain in ops, views, logs or statistics responses.
  UTC interval inputs cross local midnight and a daylight-saving transition: device aggregation
  produces the expected local days without sending the zone or local-day boundaries to server.
- `fixtures/keys/web_vault.json` (§4.10). *Exact bytes*, computed with WebCrypto (Node 26) and
  the `KEK` checked with Python's `hashlib.pbkdf2_hmac`: passphrase `correct horse battery
  staple`, salt bytes 00…0f, `vault_id` 10…1f, `VK` 20…3f, nonce 40…4b for the header's `key`
  and 50…5b for one `op` record:

  ```
  KEK            ef177144eec9420cbc1093d2a8b344a92bc506d0d4ec9c028dd19f8324d8c1e6
  AD(vault.key)  001263686f7275732d7765622d7661756c742f310010101112131415161718191a1b1c1d1e1f
                 00097661756c742e6b65790000
  key (61 bytes) 01404142434445464748494a4b45608a5d390c0bcff48d5089708ecae67f1cc46d36df62d1959c
                 de7afaa34c0201ecb34b0d25f6f05d1a6cdc25d91ca5
  header         {"v":1,"kdf":"pbkdf2-sha256","iter":600000,"salt":"AAECAwQFBgcICQoLDA0ODw","vault":"EBESExQVFhcYGRobHB0eHw","key":"AUBBQkNERUZHSElKS0Vgil05DAvP9I1QiXCOyuZ_HMRtNt9i0ZWc3nr6o0wCAeyzSw0l9vBdGmzcJdkcpQ"}
  op "op1", plaintext {"id":"op1","payload":{"text":"hello"}}
  AD(op, op1)    001263686f7275732d7765622d7661756c742f310010101112131415161718191a1b1c1d1e1f
                 00026f7000036f7031
  rec (68 bytes) 01505152535455565758595a5bca82c17613155562443e28364f79e2d6b0832e5b5acc0222d699
                 a02e9230025184aa2ab7445cc416d35ed76675533355cef301b5d68233
  ```

  The header is accepted only as given: each of `v` 2, `iter` 599999 or 1, `kdf` another
  string, a 15- or 17-byte salt, a 60-byte `key`, a first byte 2, a seventh member, or a missing
  one is refused before PBKDF2 runs. A wrong passphrase fails the `key` tag; the op record under
  another role or name (`op`, `op2`), or with a byte changed, fails. One row per role of the
  table opens with its role and name and with no other, under the key it names (`device.auth` and
  `device.seal` under `KEK`, never `VK`); `drafts.local` does not open as `drafts.session`.

  *Changing the passphrase*, from the header above to new passphrase `a new unlock passphrase`,
  salt 60…6f, nonce 70…7b, `vault_id` and `VK` unchanged (the new `KEK` checked with hashlib; the
  `VK` handle, being non-extractable, is never wrapped: WebCrypto's `wrapKey` on it throws
  `InvalidAccessError`, and the case asserts that the flow never calls it):

  ```
  KEK            75e6d9974ebfe4da652447ba28cec16d1497a347f6e7aab99a0b78b00158b8b4
  key (61 bytes) 01707172737475767778797a7b374dbea787bbe02ab7980ec52cf705b9f3395dc25df6887f13ba
                 0b228ca090fc2df157e5a3f64c52211044cfbf10aabe
  header         {"v":1,"kdf":"pbkdf2-sha256","iter":600000,"salt":"YGFiY2RlZmdoaWprbG1ubw","vault":"EBESExQVFhcYGRobHB0eHw","key":"AXBxcnN0dXZ3eHl6ezdNvqeHu-Aqt5gOxSz3BbnzOV3CXfaIfxO6CyKMoJD8LfFX5aP2TFIhEETPvxCqvg"}
  ```

  The op record above still opens after the change. A wrong current passphrase changes nothing.
  The header and both device records are written in one transaction: a stop before its commit
  leaves only the old passphrase working, after it only the new one. A tab without
  `chorus-active` offers no passphrase change.

  *A stolen profile:* an IndexedDB, Cache Storage, localStorage and sessionStorage dump of a
  vault with a sealed account, a projection snapshot, drafts, an unsent op, a pending upload, a
  cached file, a kept Link key, a pin and a sealed-scope marker is searched for every plaintext
  and every identity the test wrote (names, texts, file bytes, file hashes, account, space,
  member and pinned-account ids, the session token, key bytes, the Link key, the passphrase), in
  values and in storage keys: none is found, every storage key is one §4.10 lists, and the only
  plain values are those it lists.

  *Files:* a file is queued for upload and the page is killed at once: the next start finds its
  self-contained `upload` record, learns its hash by opening it, and uploads it; the start-up
  sweep deletes nothing in `blob_uploads`. A cached download whose `files` entry was lost to a
  stop is swept and fetched again when next shown.

  *One active tab (D-345a):* a second tab finds `chorus-active` held and shows "Chorus is open in
  another tab"; while it shows it, a dump of every store before and after is identical (it opens
  nothing, writes nothing, posts no lease). "Use it here": the request is queued before
  `use-here` is posted (a holder that reloads at once cannot re-take the lock first); the holder
  stops, revokes, drains (an unsent op and a draft survive), posts `lock`, closes opened
  notifications, releases; the second tab gets the lock and asks the passphrase. Two waiting
  tabs B and C both press it: B is granted, posts `active`, C aborts its queued request and shows
  the waiting screen again. "Use it here" during an erase or a move: the holder finishes it, then
  releases. A drain write failing (a full disk): the holder keeps the lock and keys and offers
  "Try again" or "Lock anyway". A holder frozen or hung keeps the lock, the second tab says after
  10 s that it isn't answering, and no `steal` is ever requested; closing the holder, or killing
  its process, grants the lock. A waiting tab whose holder crashed takes the lock when it next
  gains focus or becomes visible. A crash of the holder with a live lease: the next tab takes the
  lock, the old lease ends at most 5 minutes after its last renewal. A notification click with an
  active tab focuses that tab; with none, opens one that asks the passphrase; with only a waiting
  tab, focuses it, and it probes and takes the free lock. A second browser profile holds its own `chorus-active` and vault at the
  same time, unaffected. R13-A1 and R13-A2 as cases that cannot arise: an erase and a new vault
  run only in the holder, so no other tab is unlocked or writing then; the "pause B between its
  check and its write" schedule has no B that writes.

  *Lock and the workers:* correct unlock imports non-extractable handles and nothing extractable
  remains; a reload of the active tab asks the passphrase; no message gives a tab handles. A lock
  and an erase each commit `revoke` + 1 before posting `lock`, closing notifications or deleting
  anything; an erase leaves `revoke` and deletes every other store. A push after the lease's end,
  after a worker restart, after `revoke` rose, or with no unlocked tab shows the generic line, and
  one after a fresh unlock (its lease carrying the new `n`) opens. *A replaced worker:* worker W1
  holds a live lease and is decrypting a push; an update activates W2 (`skipWaiting()`,
  `clients.claim()`); the tab locks, posting `lock` to W2 only, and completes its notification
  cleanup; then W1 finishes: its check 2 reads the raised `revoke` and it shows the generic line;
  with W1 paused instead inside `showNotification`, its check 3 closes the notification it showed
  after the cleanup. The same with an erase, W1's push handled after the deletion: check 1 refuses
  to open it. Posting is not handling: an erase whose `lock` message W2 has not handled yet when
  the deletion completes still opens nothing (`revoke` already committed). W1 killed between its
  `showNotification` and check 3, the notification appearing after the cleanup: the next Chorus
  page start, active or waiting, closes it (its tag `opened:<n>:<id>` parsed, `n` below
  `revoke`). Two opened pushes under one lease keep two notifications (distinct `<id>`), and each
  worker's check 3 closes only its own. *Decryption after the commit:* W1 passed check 1 before a
  lock's commit and decrypts after it: check 2 drops the words, nothing is shown. *Late renewal:*
  the tab sends a renewal and crashes; the worker processes it 4 minutes later: the lease still
  ends at the `until` the tab set, 5 minutes after sending. *Leases and `revoke`:* a lease with no
  `n`, or with an `n` other than `revoke`'s current value, is refused. Erase, then a new vault made
  by enrolment in the same tab without a reload, then a push: the new lease carries the `revoke`
  read when the vault was made, and opens. *Pending erase:* a stop after the commit of `revoke`
  and `erase-pending`, (a) before any deletion, header and keys still there; (b) after some stores
  are deleted: the next tab to take the lock finishes the erase before it shows any unlock, move or
  enrolment, posts no lease, and clears the flag only after every deletion; no worker opens
  anything meanwhile. An erase with unsent ops in memory and a `pagehide` during the deletion
  writes no journal. *Handover:* a `revoke` commit failing on a full disk leaves the tab stopped
  (no edits, no lease, sync socket closed) with only "Try again"; "Use it here" names holder `h1`,
  and a later holder `h2` ignores that request; a waiting tab targeting `h2` that hears a late
  `active` from `h2` keeps its queued request.

  *Enrolment and the move:* enrolment by Link, by a keyless invite and by a reset asks the
  passphrase before the device key exists. *Old-build pages,* run as the actual older builds
  (not a new-build page seeded with legacy keys): a pre-gate page frozen after `loadHead` and
  before its `chorus-sync` claim (no lock held or pending, plain data already read) is a window
  client that does not answer the roll call, so the move does not start; it starts within a
  second of that page reloading or closing. A gate-release page, active or frozen, blocks it the
  same way, and on the move's `reload` reloads itself with its sessionStorage kept; restored from
  the back-forward cache after a vault exists (Safari included), it reloads at `pageshow`. A tab
  showing a `/api/` URL is not counted. The worker not yet active: the move registers it and waits;
  no worker can run: the move asks the person to close other tabs and confirm, and runs only on
  that confirmation with no other answer and no `chorus-sync` request. A page that appears between
  steps pauses the move before that step's first write and before Finish. *After Finish:* a
  pre-gate page restored from the back-forward cache runs its old code and writes a plain op, a
  plain draft and its old `meta` and `snapshot`; the next active tab's unlock makes the op an `op`
  record (or deletes it when that id has one), merges the draft (an equal value adds nothing), and
  deletes the old `meta` and `snapshot` without touching `v1.meta` or `v1.snapshot`; nothing reads
  as "damaged". An older build's device moves to the vault with a stop
  injected inside every step: before and after step 1's commit (after it, a restart unlocks and
  opens both device keys, `v1.device.auth` and `v1.device.seal`, made in step 1, and does not
  sync while `v1.move` exists); inside an IndexedDB batch (no
  partial batch is ever visible) and between a web-storage or Cache Storage record and its legacy
  delete (resumed, no value lost or doubled); after the invite call and before its write (a new
  invite, the old one never redeemed); after the redeem reached the server and before its answer
  was written (the retry is refused, the reconciliation finds the one device that accepts the new
  key's signature, and no second device is made); after a redeem by someone else (back to a new
  invite); after the revoke and before its answer (repeated, `404` acknowledges); before and after
  the finish commit. In every case both identities exist until the revoke is acknowledged, and at
  the end exactly one device of this browser is enrolled, under the new key, with the old one
  signed out. "Forgot the passphrase?" erases the copy and enrols anew.
  *Each tab's sessionStorage:* two older-build tabs hold different plain session drafts and UI
  values; B is reloaded into the new build (keeping its sessionStorage) and waits while A runs the
  move. After step 6, B's values are still plain in B's sessionStorage (the stated exposure), and
  B wrote nothing. B becomes active ("Use it here"): after its unlock its drafts are in its
  `drafts.session` and `ui.session` records and the old keys are gone, before it shows or writes
  anything else; A's drafts are untouched; an old draft differing from the one B's record holds
  for that context is added under `<context key>~<h>`, and an old UI value for a key the record
  holds is dropped in favour of the record's. The same for B restored from session restore after
  a browser restart and as a discarded tab reloaded; a stop between B's record write and its
  deletes leaves both, and its next activation finishes it with no draft lost or doubled (the
  equal value is found and nothing is added twice; a different draft whose `~<h>` key is taken
  goes under `~<h>-2`). *Erase, then a new vault, with a waiting tab:*
  B waits holding `chorus-v1-drafts` records in its sessionStorage under vault X; A erases X
  (B's sessionStorage is out of its reach) and makes vault Y. B becomes active under Y: its
  records fail their tag, are discarded, and nothing of X is shown; no "damaged" message.

Every other fixture below is stage 2, 3 or 4's and changes with those stages.

`fixtures/crypto/`:

- `hkdf.json`: every label of §4.9 on one input, and `kid(S)`.
- `kid.json`: `kid(S)` and `kid(Q)` (16 bytes, 22 characters).
- `ad.json`: the associated data for one path of every table, bound values included (each row of
  §3.3's table, an absent value as `null`, a quote and a forward snapshot).
- `padme.json`: sizes and the validity check.
- `envelope.json`: `k` envelopes, seal and open; a wrong AD, a wrong key and a bad tag refused;
  a file key sealed as `b64(F)`, and one that decodes to 31 bytes refused.
- `multi_envelope.json`: `w` envelopes, their wraps with the AD as context; three wraps given out
  of order and the sorted list with its nonces in sorted order; a duplicated key id refused; a
  held key whose wrap fails followed by a held key whose wrap opens.
- `wrap.json`: one symmetric wrap for each symmetric row of §4.9's wrap table, the older space
  epoch under a newer one (`context` = `space:<id>`) included.
- `ecies.json`: one ECIES wrap for each ECIES row (device, recovery, account grant, space grant,
  share, release), with the 33-byte share secret; one whose shared x starts with a zero byte.
- `release.json`: releases opened from their `recovery_release` records; two releases with the
  same `x` counted once; a release whose decrypted `x` differs from its record's refused.
- `push.json`: payloads of §6.2 opened from the payload and the keys alone: a post with
  attachments, a card with a non-null avatar, a space card.
- `mac.json`: one MAC for each purpose of §4.9, with the canonical payload bytes for `op`; `root`
  with an empty `revoked` and with two names (`ls` in sorted order) and with the `mac` below, and `sealed` with `gen` 0 and
  `gen` 3.
- `sig.json`: for each signature purpose, a signature made by core (RFC 6979, so fixed bytes), the
  same with `s` negated (also valid), and a wrong statement refused; every platform verifies them
  and verifies its own. Also a `seal_sig` (§4.1) by a fixed device key: the statement's bytes, a
  signature to verify, and a wrong device id refused (verify only where signing is random).
- `code.json`: from fixed `a`: the 16 characters, `Ka`, an `approve` tag and a `proof`; for a
  recovery request with three holders, three fixed `a_h`, their codes, and the `tags` list with
  each `request` tag (holder account id last in its statement) in sorted order; decoding with case
  and I/L/O aliases; a record with another seal key, device id or account refused; a proof over
  another root kid or signing key refused; a holder checking its tag with another holder's code,
  or with its own code over another holder's id, refused; a request with no entry for the holder
  refused.
- `recovery.json`: a recovery secret (layout of §4.9) under `Krec` and under `Kf`, the split's
  anchored at a later epoch than the code's; a recovering device given the genuine wrapped private
  half and a root chain from the anchor accepts it; the genuine private half with a substituted
  root (its own `self`, a valid wrap to the recovery key) refused; a root that chains from the
  anchor but whose wrap opens to another kid refused; a split's secret with the code's (older)
  anchor and a root forged from that anchor by a signed-out device's key refused.
- `fingerprint.json`: two accounts' fingerprints as 12 groups.
- `file.json`: one-chunk and three-chunk, an empty file, truncation and reordering refused.
- `recovery_code.json`: encode, decode with typos, the check.
- `shamir.json`: split 2 of 3 and 3 of 5 with fixed randomness, combine every subset of the
  threshold, fail with fewer; a set with one bad share and the subset search.
- `classes.json`: for one op of every kind, which paths are sealed and by which rule
  (`Attached` and `Item` for the two attachment kinds), which bound values its envelopes take,
  and whether it needs `auth` (§4.11).
- `plan.json`: a sample op of each family through plan and finish, and `auth` after it.
- `check.json`: reader rules, accepted and refused, an unauthenticated op that must fail among
  them; a newly linked device with the genuine root whose first `key.root` is delivered with a
  later HLC and an unauthenticated audience change dated between: the change is history and
  seals nothing wider than `P`; an entity whose only audience op is history sealed under `P`; an
  op under root 1 applied after the device adopted root 2, with any HLC: projected, sealing under
  `P`, the device's verified copy unchanged; an op under a root the device doesn't hold yet
  waiting; an op whose `auth` verifies under no held root failed.
- `audience.json`: a family snapshot with `as_of`; an authenticated addition dated before
  `as_of` and missing from `members` (a replayed accept) not counted; one dated after counted;
  an addition under an older root, dated after `as_of`, not counted; a snapshot naming an older
  root not counted (the family is due).

`fixtures/keys/`:

- `due/*.json`: follow accepted, removed, bucket move, an edit of an existing post after a
  follower is removed, after a device is signed out and after a content token is revoked (each
  making a new item key), join with and without history, a keyless
  joiner, leave, sign-out (a new epoch of every family, an empty one included, the restated
  audiences, the checkpoints again, and `revoked`), a sign-out whose writer stopped right after
  its root, finished by another device from the same rule; a post edited after a rotation (its
  audience written again first, from the verified copy); a device's own op under the older root
  that still wins, written again by it, and another device's not written again by anyone;
  another member's revoking change above its floor, with the successor
  written before the next sealed write; reset; card delivery inputs; and each forged input
  of a47 (unauthenticated accept, assign or audience change; an op under an old root; a join
  without a holder's grant; a space epoch or grant signed by a non-holder or below its signer's
  floor; `key.recovery` or `key.token` without a valid MAC; a `reset` root seen by a device holding
  a root; a `key.device` under an old root, written after the next root, for a device nobody
  added; a revoked device the server lists as active) giving no grant, wrap or seal.
- `chain.json`: other accounts' root chains accepted and refused (§4.7): a genuine signing key
  with a substituted exchange key refused (its `self` fails), a second statement for a pinned
  epoch refused, a space epoch signed by epoch 1's key verified after the signer rotated to epoch
  2; a chain with a reset first shown to a new device pinned at the reset with no "keys changed";
  B's signature on a successor of space epoch n by an epoch below B's floor for n refused,
  whatever its `at`, and one at the floor accepted however skewed its `at`; the account's own
  roots taken by a device that missed two rotations (only root 3's wrap: it walks `prev` 3 → 2 → 1
  and adopts 3; a walk ending at another root, or through a record that differs from one it saw,
  refused); a root record whose `revoked` names a device, and a later wrap to it never written.
  Space chains (§4.11): a fresh device with genuine account keys but a replaced creator and a
  valid chain signed by the replacing account refused (its checkpoint names another kid); a
  removed member, holder of a history epoch, writing the next live epoch refused; A granting C
  epoch 1, then C writing epoch 2, accepted by B; holders computed from grants whose `at` order is
  the reverse of their reach (A → B → C with C's grant dated earlier): C a holder; a checkpoint
  naming an epoch outside a device's chain taken as a conflict; checkpoints on one chain, the
  furthest taken; checkpoints with equal top `gen` on two chains a conflict, settled by "Use this
  device's copy" (`gen` one higher); a checkpoint under an older root not counted; a checkpoint
  older than the latest join giving an invitation; invitations: nothing accepted before the
  person opens it; on opening, the newest live epoch that lists the account and is signed by the
  inviter, reached by a grant from another holder; one met during a first sync, one after leaving
  and coming back, and one from before sealing, all the same; the warning when the inviter's
  signature is below a revoking change of the inviter; two live successors of one epoch, the one
  a checkpoint builds on taken, else the lower kid.
- `race.json`: two devices writing the same epoch; the loser's dependents refused and rewritten;
  for a root, an audience epoch and a space epoch, the winner stops right after its epoch is
  applied and the loser and every other holder adopt it from the record alone; a second live
  successor of one space epoch refused `conflict`, and a space epoch or grant signed under an
  older root refused `stale_key`; a device writing no checkpoint for its own epoch before the
  server acknowledges it; a newly linked device that finds a root newer than its Link's writing
  its `key.device` under the Link's root, asking for approval, and added by the Link's maker
  first.

`fixtures/notify/describe.json`.

They run in Rust (`chorus-core/tests/fixtures.rs`), wasm in Node and WebCrypto (`web` vitest),
UniFFI (Android JVM tests through the host DLL, NOTES), and the SW's JS (the files named in
§6.2).

### 11.3 privacy_audit cases to add

Stage 1: E2 adds a32, a37, a57 and a47's root and device cases (a `key.recovery` without a valid
MAC, a `reset` root); E3 adds a38 (for `P`) and a44. The rest are later stages'.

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
  written after: not its own account's content, and not another account's content (an audience
  or a space the token's account is in) written after that account saw the revoking root.
- a41 Recovery shares reach only their holders; releases only the requesting device; a request
  for another account is refused.
- a42 With member names off in a space, no space card of that account's members reaches the
  other accounts there.
- a43 A token write can't carry a sealed-class field in plain.
- a44 A canary in a sealed op never reaches the server log, an error message or an ack.
- a45 After E6, the raw bytes of the database, its WAL, the archive databases, a backup taken
  after, the blob directory and the exports directory (an export made just before sealing and one
  left as `.part` included) hold no canary of a sealed account (searched as bytes, not rows).
- a46 Card delivery is the same whoever is fronting.
- a47 Forged structure gives nothing: with ops the test writes straight into the server's
  database (a `follow.accept`, `bucket.assign`, `post.set_visibility` or `member.set` widening an
  audience without `auth` or under an old root; a `space.join` with no holder's grant; a
  `key.space_epoch` and grants under a key the test knows; a `key.recovery` or `key.token`
  without a valid MAC; a `reset` root; a genuine first `key.root` re-dated later with an audience
  change slipped in before it; an old `follow.accept` replayed after a snapshot that left it out;
  a genuine signing key published with the test's exchange key; a space whose `space.create` is
  re-stamped with the test's account and a full chain it signs, shown to a new device of a member
  account), the clients' `keys::due` and
  sealing write no grant, wrap or envelope that the test's keys open.
- a48 A friend-recovery request notifies the account's own devices (a courtesy), and a cancelled
  one gets no release; a holder who types a wrong code, or another holder's, releases nothing.
- a49 A device that has seen a space sealed writes nothing plain into it after the test strips
  the epochs from what the server sends it.
- a50 After a follower is removed, a device signed out, or a content token revoked, an edit of an
  existing post opens with none of the keys the removed account, device or token held.
- a51 A follower can't list another follower or bucket member from key records: its `key` view
  holds no `members`, `ring`, `root`, `as_of` or `mac`, and no other account's grant.
- a52 Withheld checkpoints with an invented join: a new device of an account already in S, shown
  none of its account's checkpoints and a `space.join` the test wrote with an account it made and
  a chain that account signs, opens and seals nothing in S until the person opens the invitation,
  and the invitation names the test's account.
- a53 Conflicting checkpoints: given two counting checkpoints on different chains, a new device
  seals nothing in S and lists it in Sync issues; a checkpoint the test writes with a high `gen`
  under an older root moves no device.
- a54 An old-root op after a rotation: a `post.set_visibility`, `bucket.assign` or `follow.accept`
  under the old root, written by the test after the rotation with any HLC, gives no grant, wrap or
  envelope the test's keys open.
- a55 An empty family after a rotation has a new epoch under the new root; an addition under the
  old root dated between its last snapshot and the rotation counts for nothing.
- a56 One dishonest friend with the operator: the test, holding the server and one holder's code,
  makes a request for a device of its own; no other holder's device releases to it.
- a57 A signed-out device named active by the server: the test marks a revoked device active and
  writes, with the old root, a certificate for a device of its own; no device wraps the current
  root to either.

---

## 12. Decisions to record

Recorded in `docs/DECISIONS.md` on 2026-11-15 (that file is the authority). E0: D-170 the split
and the claim, D-171 recovery, D-172 sealing old history, D-173 the envelope, D-174 the second
device key, D-175 the key tree, D-176 views and cards, D-177 notifications written on the
device, D-178 the version gate and mixed mode, D-179 tokens. E0b, for the review: D-220 the
account signing key and the root chain, D-221 grants follow authenticated structure, D-222 the
space chain and who seals a shared space, D-223 certified recovery keys and tokens and the
request shown to the account, D-224 typed 80-bit comparison codes, D-225 files and pages in
sealing in place, D-226 devices remember sealed chats, D-227 the byte layouts, D-228 attachments
and cards, D-229 epochs written alone, D-230 outbox, restore window and resealed copies, D-231 the
service worker's unwrap, D-232 the claim narrowed. D-222, D-223, D-224 and D-232 change what
people see and are the agent's proposals for the owner (open points 19 to 22). E0b round 2
(2026-11-16, for the review of the revision): D-233 the round-2 byte layouts, D-234 roots adopted
one at a time, D-235 recovery release records, D-236 push copies with their bound values, D-237
the private key's id in `key.root`, D-238 revoking root changes, D-239 exports cleared, D-240 root
statements with `self`, `chain`, `mac` and `at`, D-241 pinning whole statements, D-242 only
authenticated ops widen sealing, D-243 audience snapshots with `as_of`, D-244 signatures checked
with their own epoch's key, D-245 space checkpoints in each account, D-246 the live chain by
`after`, D-247 grants to every member, D-248 epoch records with their own wraps, D-249 secret
comparison codes and the approval proof, D-250 the recovery anchor, D-251 new item keys after a
revocation, D-252 filtered key views, D-253 the claim's steps named. D-242, D-249, D-250 and D-253
change what people see and are the agent's proposals (open points 23, 19, 24, 22). E0b round 3
(2026-11-16, for the re-review of round 2): D-254 authority from the account's current root,
D-255 the space chain without clocks, D-256 invitations and checkpoint generations, D-257 root
records and devices, D-258 recovery codes per friend, anchors and order, D-259 the wording. D-256,
D-258 and D-259 change what people see and are the agent's proposals (open points 25, 19, 24, 22).

Docs each phase updates: DATA_MODEL §2–§4 (classes, new kinds and tables including `key.token`
and `key.sealed` as a checkpoint with `gen`, `key.root`'s `p`, `at`, `self`, `mac`, `wraps` and `revoked`, `key.space_epoch`'s
`after`, `grants` and `at`, `key.audience.as_of`, `key.wrap.proof`, `recovery_release`, `post.edit.keys`, `op.auth`, `mentions`, `keys`, the bound values, `REVISE_IMMUTABLE_FIELDS`),
SYNC §1 invariant 4, §2 (the op's optional `auth`), §4.2, §4.3 (the `follow` view carries a
request's `auth`), §6.2 (`caps`, `reseal`, `resealed`, views), §7.3 (the epoch check inside the
restore window), §8, §9.1, API (§2 seal keys registered after redeem with `approve` tags, links,
`GET /accounts/{id}/keys` with `p`, `at` and `self` since the last reset, recovery requests with
`tags` (one per holder) and release records, keys with signing keys and `chain`, the server's
`conflict` and `stale_key` on space epochs and grants,
`POST /follows` with `auth`, recovery requests cancelled by the account, seal endpoints with
files, exports, tokens), NOTIFICATIONS §1, §5, §7 (payloads with `attachments`, card copies with their coordinates and
avatar hash, the `recovery_request` kind; §5 notes that a follower sees an audience epoch change), CLIENTS (keyring storage, pins, sealed scopes, setup, typed codes,
recovery screens with one code per friend, "Only us", the new recovery code at sign-out and its
warning when declined, a key change that was not done because another device changed the keys
first, a key change not confirmed yet (keep both recovery codes), the previous recovery code kept until another device has built on the change and the one-device "keep both safe", a waiting key change and "use another of your devices", cancelling a key change never sent, "Make a new recovery code" in Settings (Basic, D-337), a device stopped by a root it cannot place and what an approval found missing or found done after all, "Saved with
keys your other devices don't have", chat invitations as the first acceptance, "Use this device's copy of this
chat", "This account may have been started over on another device"), DESIGN (Basic row 7, Devices, gains "Recovery code", D-337), OPS (seal-status `--scan` with
the exports directory, `secure_delete`, the vacuum, backups), SPEC (§1
exclusions: E2E no longer excluded), README (§1.4).

## 13. Open points

Each with the default this design uses until the owner says otherwise.

1. **Reaction emoji** stay plain (§2.3). Alternative: keyed tags per scope, at the cost of
   reworking post reactions across accounts.
2. **Account display name and avatar** stay plain. Alternative: seal them under the card key and
   show `@handle` to strangers.
3. **Device names** stay plain; the rename field says the operator sees it.
4. **When a shared space seals**: a DM when both sides are ready; a new space among sealed
   accounts at creation; an existing one when its owner confirms (§9.2, point 21). Alternative:
   seal at once and lock out members who haven't set up.
5. **Guests of an internal channel** (stage 3: an internal space has no epochs, and nothing for a
   guest to hold, until its first guest) hold the whole internal space's key (§1.1 says what that
   means). Alternative, which the review argued for: a key per channel shared with guests; it is
   not cheap (a key family per shared channel, with its own rotations), so the default stays.
6. **Content tokens hold the root** (§6.9). Alternative: narrower keys per scope, at the cost of
   separate rotation.
7. **The recovery key** uses twelve BIP-39 English words (§4.9, D-342).
8. **Another account's sign-out rotates our keys** that account holds (§4.3, §4.4). Alternative:
   rotate only on removals; cheaper, but a stolen, signed-out phone plus a leaked backup could
   read what we write afterwards.
9. **Checking other accounts' keys**: trust on first use of the signing key, signed changes
   taken quietly, a notice on a reset or a broken chain, and a fingerprint in Advanced (§4.7).
   Alternative: a QR comparison in person for every friend.
10. **Preference keys** that embed ids stay visible. Alternative: keyed tags.
11. **The time zone** is sealed under P; devices compute local days (D-343).
12. **Web keys at rest** use an unlock passphrase (§4.10, D-344).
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
    F1's account signing key is §4.2's `Gₑ`.
19. **Comparison codes** (D-224, D-249, D-258): 16 characters, a secret drawn by the device being
    approved or recovering and typed on the other device (§4.9, §5.1, §5.8); a recovering device
    shows one code per friend ("For @b: …"), so a friend who passes its code on can't approve for
    another. Alternative: a commit-then-reveal exchange through the server with a 6-digit code
    compared on both screens; shorter, but both devices must be online together and the friend
    flow needs a fresh exchange per holder.
20. **A recovery request is shown on the account's own devices**, with Cancel (D-223, §5.8).
    Alternative: tell only the holders.
21. **Sealing an existing shared space is the owner's**, after seeing who will hold its keys;
    admins can't (D-222, §9.2). Alternative: let admins seal too, with the owner's devices
    accepting an admin's epoch 1 only after the owner confirms it.
22. **README names only first contact**; §1.3 retains the full list (D-347).
23. **"Only us" until an audience is authenticated** (D-242, §4.11): in a sealed account, a field
    or entity whose audience comes only from before sealing is sealed for the account alone and
    shows "Only us" until it is set again on a device; the setup restatement sets every one, so
    people see it only when an op is withheld. Alternative: follow the history's audience, which
    lets the server choose it.
24. **A new recovery code offered at sign-out** (D-250, D-258, §5.6 step 6), on by default when
    the device is marked lost or stolen, made and confirmed before the rotation; declining it shows
    what stays open. Alternative: only a note in Settings that an old recovery code trusts the
    devices that existed when it was made.
25. **Opening an invitation is what confirms a chat's first keys** (D-256, §4.11): a device whose
    account has no checkpoint for a chat newer than its join shows the chat as "@x added you to
    S" (in a DM, "@x started a chat with you"), says whether @x's fingerprint was compared, warns
    when @x has signed a device out since ("ask them before you open it"), and opens nothing there
    until the person opens it on that device. When an account's devices disagree about a chat's
    keys, the chat is in Sync issues until the person picks "Use this device's copy of this chat"
    on a device that already reads it. Alternative: accept the first keys from the inviter
    without asking, which lets the operator invent a join for a new device (round 2's rule).


