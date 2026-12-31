# Chorus — encryption on the devices (track E)

The design for R10 (`docs/DECISIONS_REVISIT.md`), turned from `docs/handoff/revisit-plan.md` §3
into something to build. Phase E0; written 2026-11-15 by claude-opus-5.5 from the code at
`cfbd946`. Its decisions are D-170 to D-179 in DECISIONS.md (§12).

Revised 2026-11-15 for its first review (board row E0b): what the review found, what was checked
and the section that now closes each finding are in `docs/handoff/encryption-review-triage.md`.
The revision's decisions are D-220 to D-232; D-170 to D-179 are amended where they changed.
Revised again 2026-11-16 for two independent reviews of that revision (round 2: A1 to A19, B1 to
B11), triaged in the same file; its decisions start at D-233, and earlier ones are amended in place.

Stage 2 was rewritten as E0c on 2026-11-16 (D-310 to D-317) and revised on 2026-11-17 for its
first reviews (E0c round 2, D-324 to D-329), then for their re-review (E0c round 3, D-332 to
D-334, D-324 to D-329 amended in place), and last for the re-review of rounds 3 and 4 (E0c
round 5: wording and consistency only, D-324, D-326, D-328, D-332, D-333 and D-340 amended in
place). Signed off after round 5, it was reopened for one owner decision (E0c round 6, D-338: one
post fingerprint per root change; D-328 and D-332 amended in place), revised after its first
review (E0c round 7: the fingerprint is computed at the writer's MAC'd `seen`, the server's
fifth test is gone); its review closure and departures are in the triage file.

The design is signed off in stages, each before its build (`docs/handoff/encryption-review-triage.md`,
"Round 3's re-review, and the change of plan"). Build only from a stage that is signed off.

| Stage | Sections | Build | Status |
| --- | --- | --- | --- |
| 1. Roots, devices, recovery with the code, account-private data | §3, §4.1, §4.2, §4.8 (rows `key.root`, `key.wrap`, `key.device`, `key.recovery`; "Who writes what" for roots; "Epochs go alone"), §4.9, §4.10, §4.11's "Root recipients", §5.1, §5.2, §5.6 steps 1, 2 and 6, §5.7, §5.9 steps 1 to 3, §8.2 for `P`, §9.1, §9.2 for the account's own scope | E2, E3 | Signed off 2026-11-18 at `08587d5f` (round 16; Astra's final re-check found one ordering point, absorbing legacy entries needs `VK`, fixed by the orchestrator: absorption moves to right after unlock); first at `c91b6ed7`. Merged into lane E on 2026-12-06 (merge of `08587d5f` only; the later stage-merge rounds D-348–D-365 are not here); see triage “Stage 1 merged into lane E”. **D-504 amendment (2026-12-06, every public key names its algorithm, §4.9 "Algorithm names"): signed off 2026-12-07** (Hydrogen and Neon; Astra's re-check `reviews/e0e-r2-astra.md` at `365d9ab9`: sign off); built in E2 with the key records. **D-508 amendment (2026-12-06, E0e r8, revised E0e r9, for stage 4's recovery friends): the root reason `friends` with a device's split checks (§4.2 "A root record checks out"), `setup` only at epoch 1, and the server's author check on `key.root` (every pusher unrevoked since the newest reset, a reset's too; all but `setup` and `reset` holding the root below, §4.8); spec only, E1's bytes unchanged; awaiting reviews (Hydrogen's r8 review `reviews/e0e-r8-hydrogen.md`: not sign off, fixed in E0e r9).** **E0e r10:** Hydrogen's r9 review (`reviews/e0e-r9-hydrogen.md`) signs the amendment off with three Lows; Astra's D-508 review (`reviews/d508-astra.md`) does not; both fixed at `8764c920`: the server verifies `chain` (whoever pushed holds the root below; the roster-or-`key.device` test only records an addition), a device checks a root's roster and new rids against the chain since the newest reset, and §5.9's N, when a winning root revoked it, goes to a new invite; awaiting Astra's re-check. **E0e r11 (D-511, owner):** a `friends` root's reason is `friends:<tag>`, the tag the new split's id (a hash of the split, §4.9 "The split's id") or random for a turn-off, so the account's own signed statement names the split and the `split` signature is gone; E1's bytes unchanged (`lp(reason)` is free text; only `reset` is special in E1). §4.2, §4.8 and §8.2 now agree on the server's `self`/`chain` check: it shows the root below's signing key authorized the public statement, not that the pushing device holds that root or that the record's private parts are usable (Astra r10 finding 3); awaiting re-review; see triage "E0e r11 (simplified models, D-511 to D-514)". |
| 2. Audiences and whose word counts in an account | §4.3, §4.5, §4.6, §4.7, §4.8 (rows `key.audience`, `key.carry` with `key.root`'s `carry` and `carry_mac`, `follow.*`, `bucket.*`, `key.grant`, `card.set`; "Who writes what" for stages 2 and 3), §4.9's stage 2 statements (MAC purposes `audience`, `root-carry`, `op`, `follow`; signature `follow-accept`; the authority and carry digests; the filtered view), §4.11's account half, §5.3, §5.4, §6.2 to §6.5 | E4 | Signed off 2026-11-17 (E0c round 7, D-338; Astra found nothing, Hydrogen one wording point, fixed by the orchestrator). D-493 adds an eligible carry ref at E5 (accepted with stage 3's sign-off, 2026-12-06). |
| 3. Spaces | §4.4, §4.8 space/checkpoint/page/register/check rows, §4.9 space MACs and signatures, §4.11 space pointer, §5.5, §5.6 steps 3–5, §9.1 seal3 | E5 | **Signed off 2026-12-06 at E0d revision 9 (`b37d5e8c`): written by GPT-6.2-astra, reviewed by Claude Opus 5.5 (sign off, no Blocker or High).** D-470–D-479, D-483, D-490–D-495 and D-497. The review's two Mediums and two Lows are fixed in the text (restart eligibility, rule 3's departed-admitter allowance, unverifiable lists at restart, DECISIONS pointers); see triage “E0d r9 Opus review”. D-501 (owner, 2026-12-06) amends the segment rule for never-encrypted messages only; that amendment is not signed off and needs a two-family review (§4.4 Start new chat keys, §9.4). E0e r2 amends the restart eligibility (every exchange key on a present member's chain since its latest reset, the starter's own wrap checked by the server) and the boundary sentence for D-501; E0e r3 adds D-505 (owner): in a DM the other person left, the one still in it may start new chat keys for themselves alone after losing every key. **Both amendments signed off 2026-12-07** (Neon's re-checks; Astra's re-check `reviews/e0e-r2-astra.md` at `365d9ab9`, covering `68af40aa`, `1b9f9229` and `8188bea9`). D-501's sealing of restored content is stage 4's (§9.4, Astra's finding 1, Q66). E5 adopts D-498 from its first boundary digest: `space.create`'s authority object leaves out `name`, `icon` and `description` (§4.9). **E0e r11 (flagged for the stage 3 reviewers):** the history clauses of the `key.space_epoch` row (`reason: history`, `covers`, a history epoch's `after`, `parent`, members and range checks) were stage 4 draft text and are removed, replaced by stage 4's `key.history` row (D-512); `covers` in the `space-epoch` statement is always `u8(0)` (its byte kept); the `key.space_grant` row gains a stage 4 pointer to `key.history`; three stage 4 pointers in §4.4 and one in §5.5 now say that internal pre-guest messages stay under `P` (D-513) and that history keys are not epochs; D-501's vector `restart_seals_never_sealed_history` names D-514 and the internal case. No other stage 3 rule changed. **E0e r12 (flagged for the stage 3 reviewers):** §4.4's remaining "history epoch" text is gone: Nested older keys' edge to a history epoch and its `space_due.json` sub-case are removed (a history key is never key-addressed, so the edge never occurs), a detached grant no longer names a history epoch, Older epochs are for reading says a history key is taken by none of its paths (only §9.4 *Taking one*), and the Start new chat keys boundary (both places) lets a plain-on-the-server restored copy cross as D-510 and D-514 decided, which §4.4's own vector already tested; the `key.space_grant` row's account-addressed branch now excludes the stage 4 history share, which has its own branch (`via: history`). No live-epoch rule changed. |
| 4. Sealing in place, friends, tokens | §9.3 to §9.5, §5.8, §6.9 (and the `key.history` row with the `space-history` signature and the `key.space_grant` row's pointer to it, the `key.share` row, §4.9 "One code per friend", "The split's id" and "The friends vouch for the split", and `space.create`'s authority object) | E6, E7, E8 | Not signed off: revised 2026-12-06 (E0e draft, Claude Opus 5.5; D-498–D-502; D-501 also amends stage 3 and needs its own two-family review), awaiting two independent reviews; see triage “E0e stage 4 Opus draft”. Revised again in E0e r2 (Neon and Astra stage 4 reviews: history-epoch rows, old message ops, recovery split races, tokens, stage 4 fixtures; also the `shares` clauses of the `key.recovery` row); see triage “E0e r2”. D-504 (a stage 1 amendment) adds `seal_alg` to §5.8 steps 4 to 7. E0e r8 (D-508, owner): a split among friends is set up, replaced and turned off only by a root with reason `friends`; the r2 to r7 recovery line (`line`, `line_mac`, `key.recovery_off`) is gone; see triage “E0e r8 (D-508: root-owned splits)”. Still a draft after Astra's re-check (`reviews/e0e-r2-astra.md`, stage 4 outside §5.8: not sign off) and Hydrogen's r8 review of §5.8 (not sign off); both fixed in E0e r9 (D-509, Q66), awaiting re-checks; see triage “E0e r9 (Hydrogen r8 review)”. E0e r10: Hydrogen's r9 review signs off §5.8 (three Lows, fixed); Astra's D-508 review (`reviews/d508-astra.md`: 1 Blocker, 5 High, 4 Medium, 1 Low; not sign off) fixed at `8764c920` (holders check the account's signature on their split and vouch for it under their codes, the winning root's split after a lost race, separate outcomes for a holder's rotation, reset, unfollow and block, a missing wrap is not a retirement, the warning tied to its split, the request's live check); awaiting Astra's re-check; see triage “E0e r10 (Astra's D-508 review, D-510)”. Q66 answered (D-510); §9.4 on hold and unchanged. **E0e r11, §5.8 (D-511, owner: "Always any 2 friends"):** 2 to 5 friends, any 2, never a setting or a question; the split's id commits to the whole split and each share and is named in the `friends` root's reason; each release is valid or ignored on its own, N keeps its own 7-day deadline, a reset above the anchor is its own outcome; every finding of Astra's D-508 re-check (`reviews/d508-astra-r10.md`) addressed; awaiting re-review. **E0e r11, §9.4 (D-512, D-513, D-514, owner):** history keys are per author (`key.history`), first given to everyone in the chat with keys when they are made, later only when a member taps "Share old history"; no background re-sharing, no `given(H)`; internal pre-guest messages stay under `P`; sealing is write-once and by whole groups. Checked against Hydrogen's v1 review, Neon r9 and Astra's r2 re-check; awaiting review. **E0e r12:** Hydrogen's and DeepSeek's r11 reviews (`reviews/e0e-r11-hydrogen.md`, `reviews/e0e-r11-deepseek.md`; both not sign off) fixed in one round: a history share is its own `key.space_grant` branch (`via: history`, its own signed bytes); a history key's own signature counts by §9.4's own test (a guest author's too), with no cut clause; the server lets an author leave out anyone who ever reset; Share old history looks at the person's keys since their reset; §4.4's restart boundary states D-510 and D-514; §8.2 admits a history key; §4.2 states the split bounds and tag shape; §5.8's sign-out residual and step 7's cancel; see triage "E0e r12". **E0e r13:** Hydrogen's and Seaglass's r12 re-checks (`reviews/e0e-r12-hydrogen.md`, `reviews/e0e-r12-seaglass.md`; both not sign off): a guest author's history key must wrap at least one current member (the server refuses one that doesn't, `conflict`); D-512's agent clause names `via: history` and the r12 omission rule; a history share with a `role` or `term` is `bad_input`; §4.9's wrap table lists the history key; the restart confirmations' wording was owner question Q67 (answered by D-518: keep the current wording); see triage "E0e r13". **E0e r14:** Hydrogen's and SubQ's r13 re-checks (`reviews/e0e-r13-hydrogen.md`, `reviews/e0e-r13-subq.md`; both sign off) and D-518: §4.4's note states D-518; §9.4 *What is left* states that a wrapped member takes a key only while the author's signature counts, and the single-holder residual (no rule widened); a history share's `role` and `term` may be null, read as omitted; see triage "E0e r14". Awaiting re-review. |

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
| **The operator** (runs the server; has the database, backups, logs, the admin CLI; ships the web app and the Android in-app update, D-060) | See all metadata (§1.2). Withhold, delay or replay ops and views (availability, and an older value of a field). Show a device an older state of its account's records or of a chat's keys, such as a removal, a carry, a checkpoint or a rotation withheld (freshness): the design does not prevent it (§4.11). Hiding a narrowing op leaves the older, wider audience in force on that device until a rotation. Hiding a removal and its newer snapshot keeps a removed follower in that device's old snapshot. A device shown an older state acts on it; if that device then rotates the root or a family, its view becomes the account's, until a device that knows better sees it (§4.11). Make invites and a device in any account (it gets no keys). Hand a device a false key for an account it has not exchanged keys with before (trust on first use, §4.7), and so read what that device then shares with that account; comparing fingerprints shows it. At the moment an account or a chat is first sealed, or an account is reset (§4.3), choose who is in its follower, bucket and member lists, who then get keys like the others; the lists show it (§4.11). Tell a device that has never held its account's keys, or a new one that hasn't yet synced a chat's checkpoint, that the chat is plain, and a brand-new device enrolled by an admin invite that the whole account is not sealed yet (§9.2). Show any device a chat as a new invitation from an account the operator made, which the person sees named and must open before anything there is opened or sealed (§4.11). Answer a device's key change `applied` without keeping it, or show the device its own record back: the device then holds a root no other device has, which discloses nothing, and keeps the previous recovery code until another device of the account has built on the new root (§4.2). Withhold the outcome of a device's key change for as long as it likes, and with it every other key change on that device, an urgent sign-out of a stolen device included; another device of the account can make that change meanwhile (§4.2). With a device that was signed out or a member that was removed: the next row. Ship a changed web app or APK (the row after). | Read sealed values in the database, backups, logs, push payloads or exports. Recover anyone's content. Otherwise than the column beside says, make a device, recovery key, token, follower, bucket member or space member that receives keys, or a key that devices then seal with: every record that decides a grant is authenticated by the account or by the space's members (§4.11). |
| **A database or backup thief** | Everything the operator can see at rest. Offsite copies are also wrapped with the owner's `age` key (D-165). | Read sealed values or files. |
| **A network observer** | Timing and sizes. Push services (Google, Mozilla, Apple, ntfy) see timing and size of RFC 8291 records (D-061). | Read anything: TLS to the server, RFC 8291 to push services, and the inner payload is sealed again. |
| **Whoever controls a client build** (the operator for the web app, served on every load; whoever signs the in-app Android update, installed silently on Android 12+, D-060) | Once a device runs the changed build: take its keys, and so read everything its account can open, history included. | Read accounts none of whose devices ran it. Change a phone that installed the release-signed APK from GitHub (D-072): it refuses an update signed with another key. |
| **Other accounts** (followers, co-members) | Read what they are given, as today, and keep it. A removed member keeps what it already had. A later member of an audience, given old ciphertext by the operator, can open what was sealed for that audience before it joined, items since narrowed or deleted included (§4.3). A guest of one internal channel holds the key of the whole internal space (§4.4, open point 5), and a guest of one channel of a shared space the key of that whole space (§4.4, D-492). With the operator's help, a member of a space can make a sealed message read as another member's to the rest (they share its key). | Read content written under new epochs that exclude them, or before they joined a space without `history` (join epochs). Hiding removals can leave a device writing for an old wider family (§1.3). |
| **A signed-out or stolen device** | Read its local copy while it is unlocked (SQLCipher on Android, as today; on the web every stored value is in the passphrase-protected vault, and a stolen profile without the passphrase gives only the metadata §4.10 lists). Until another device rotates, decrypt new ciphertext if someone gives it some; with the operator hiding the rotation from other accounts, act as its account toward them until they learn of it (§4.7). With the operator, against a device that hasn't been shown the rotation: write ops under the root it held, which such a device still counts (§4.11); on a chat's epoch that was current at its sign-out, sign a fork or a grant, which misleads only a device that hasn't accepted the true successor, and which a device that accepted it before learning of the sign-out keeps counting (§4.4 Sign-out boundary, §4.7, §4.11); show a device that holds the old root and hasn't adopted the new one (one offline at the sign-out, or the device signing out, whose push the operator answers as lost) a false next root, under which it seals the account's private data until the server shows it any genuine root it can't place on that chain; it then stops and asks to be approved, so this lasts exactly as long as the operator withholds every genuine root of the account from that device, which nothing bounds (§5.6 step 6); in the same way make the device that signed it out record that sign-out, and a new recovery code made with it, as not done though the real chain carries them, so the person is told to throw that code away: the approval that ends it says the code is in use after all, but a paper already thrown away is gone (§4.2); and give a device recovering the account a forged continuation, unless a new recovery code was made at the sign-out (§5.6 step 6, §5.7). A removed member, with the operator, can do the same in a chat for a device new to its account. | Fetch anything: its session is gone at once (D-152). Write anything that counts on a device that has adopted the rotation, whatever date it carries, a post's visibility included: each root fixes every post's deciding op by one fingerprint (§4.11 "Posts", D-338), and an older-root op it doesn't fix only leaves the post private on edit. |
| **Recovery friends** | Any 2 of them together can recover the account's keys, by design (always 2, D-511). | One friend alone learns nothing (Shamir). One dishonest friend, even with the operator, knows only the code read to it, which no other friend's device accepts (§4.9), and can't make a recovering device accept a split or an anchor that isn't the account's: the other release it needs comes from an honest friend, whose device vouches only for the split the account's own root names (§4.9, §5.8). Two dishonest friends with the operator could make it accept a false one. |

### 1.2 What stays visible

Account ids and handles (strangers see `@handle`; account display names and avatars are
sealed, D-340, §4.5); member,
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
when key records change (who joined, left or signed a device out, and, from stage 4, that an
account changed its recovery friends: a root with reason `friends:<tag>`, D-508, whose tag shows
nothing of the friends and is random for a turn-off, §4.9), which device of an account accepted which chat epoch (stage 3 checkpoints, §4.4) and when a device asks to be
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

1. **The lists at first sealing.** When an account or a chat is first sealed, or an account is
   reset, its followers, bucket members and space members are the ones the server shows then
   (§4.3, §4.11); the person sees them in those lists.
2. **A device that knows nothing yet.** A device that has never held its account's keys, or a new
   one before it has synced a chat's checkpoint, can be told the chat is not sealed (§9.2). A
   brand-new device enrolled by an admin invite, which carries no key, can be told the whole
   account is not sealed yet (§5.7, §9.2). Any device can be shown a chat as a new invitation
   from an account the operator made: the person sees an inviter they don't know, and nothing in
   the chat is opened until they open it (§4.11).
3. **An older state.** Any device can be shown an older state of its account's records or of a
   chat's keys: a removal, a carry, a checkpoint or a rotation withheld (§4.11). Hiding a narrowing
   op from a second device leaves the wider audience in force there until a rotation. Hiding a
   removal and the newer snapshot keeps a removed follower in an old snapshot on that device.
   A device shown an older state acts on it; if that device then rotates the root or a family,
   its view becomes the account's. That lasts until a device that knows better sees it: any
   device that knows of a removal applies it again, and a narrowing left out of a root's carry
   is listed on the device that made it, for the person to make again. A stale post audience
   restated before an edit has the same limit. Nothing here detects that the server showed an
   older view; a rotation does not establish freshness. No device finishes another's
   interrupted key change from its own older view: a root change, its carry and its family keys
   are applied together or not at all (§4.11).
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
   made at the sign-out (§5.6 step 6, §5.7). What
   the rotating device had synced when it wrote the root counts afterwards, as it did before: an op
   the signed-out device wrote under the old root before the root change was written, a post's
   visibility included (each root's fingerprint fixes every post's deciding op as the writer saw
   it, §4.11 "Posts"). An old-root op written after it counts only on a device not yet shown the
   rotation; on one that has adopted it, an old-root op the fingerprint doesn't fix can at most
   leave its post private on edit, and its own device lists it.

Changing an app is the other way: a changed build shows by its hash (open point 16). Not claimed
either: that metadata is hidden (§1.2); that what was once sealed for an audience stays out of
reach of that audience's later members if the operator hands it to them (§4.3); that a name
card shown to only some of an account's followers stays out of reach of its other followers and
followed accounts if the operator hands it to them, or a fault in the server's delivery rule
sends it (one card key serves all of them, §4.5; owner, 2026-11-17). No ordinary user can see
those names: the app never shows them, and an honest server sends a card only to the accounts
§4.5's delivery rule allows, so a changed client with a valid login gets nothing more; that
a guest of one channel, internal or shared, can't read the rest of the space (open point 5, D-477, D-492);
that a space's roles bind its members' keys: any holder can give its keys to anyone, and the
server's permissions keep only honest members' devices within their roles (§4.4); that the operator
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
by its index (`forward_snapshot.0.text`). Copied attachment rows always use their decimal
positions (§2.2).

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

A member profile part with a missing or null override inherits the profile's
`visibility` (D-486), subject to the existing profile visibility gate and authenticated audience
state (§4.11). The full-name exception follows D-126.

Legend: **plain** fields first, then *sealed (rule)*, then what the server reads today and what
replaces it. The table describes the union of each paired Create/Set shape, not permission for a Set to
carry create-only fields: `member.set` excludes `is_self`, `field.set_def` excludes `type`,
`space.set` excludes `kind`, and `channel.set` excludes `space_id`, `kind`, `parent_message_id`
and `special`, exactly as `KindSpec.create_only` requires.
Kinds with no payload fields (`*.archive`, `*.unarchive`, `*.delete`, `*.restore`,
`front.retract`/`unretract` beyond their `target_op_id`) are plain and not listed again.

| Kind | Plain | Sealed | Server use today → after |
| --- | --- | --- | --- |
| `account.set` | `handle`, `settings` | *`display_name`, `avatar_blob`, new `avatar_key` (card key, §4.5)* | Handles (one namespace, D-126); `settings.follow_ceiling` legacy. Display names and avatars → account cards; server-rendered fallback is `@handle`. `avatar_blob` names encrypted bytes (§3.6), never a public image. Sealed from E4 only, once the account has a card key: before its first `key.audience` (an account sealed in E2/E3 included) these fields stay plain and `must_seal` does not ask for them; with its first `key.audience` its devices write `account.set` again with them sealed and the account card (§4.5), and the plain values in older ops are sealed in place at E6 (§9.4). |
| `system.set` | `color`, v2 `time_rules` (D-200: zone binding, explicit UTC/offset transitions and coverage; D-539) | *`timezone` (Private, under `P`; devices compute local days), `name`, `tag`, `description`, `description_entities`, `terminology` (Private)*; `name`/`tag` also in the system card (§4.5) | `name` ends a default handle when the account has no handle → computed by devices (§6.5). |
| `member.create`, `member.set` | `color`, `avatar_blob`, `banner_blob` (hashes), `pinned_post_id`, `is_locked`, `visibility`, `field_visibility`, `notify_policy`, `short_id`, `is_self`, `handles` (claims) | *`name` (Audience `field_visibility.name`, default private), `display_name` (Audience `visibility`), `pronouns`, `description`+`description_entities`, `birthday`, new `banner_key` (Audience of the corresponding `field_visibility` part, with entities sharing `description`), new `avatar_key` (Audience `visibility`), `sigils`, `proxy_tags`, `sort_key`, `pk_id` (Private)* | Names in front views, author cards, notifications, handles, profiles (`notifier::names_for`, `activity::name_of`, `spaces::authors`, `handles::Book`, `profiles.rs`) → cards and views (§4.5, §6). `sigils[0]` as glyph → cards. `sort_key` can embed hex of names (D-091 fallback midpoints), so it is sealed. Proxy tags are parsed only on devices (core `speaker`). |
| `group.create`, `group.set` | `kind`, `parent_id`, `color`, `avatar_blob`, `can_front`, `visibility` | *`name`, `description`+`description_entities`, `icon`, new `avatar_key` (Audience `visibility`), `sort_key` (Private)*; group card | Subsystem names in default handles → devices. A group fronting as a unit is named in front views → card. |
| `group.add_member`/`remove_member` | `member_id` | — | — |
| `state.create`, `state.set` | `color` | *`name`, `description`, `icon`, `sort_key` (Private)*; state card | Custom state names in front views and member states (`notifier::custom_state_name`) → card, and resolved names inside the sealed state (below). |
| `field.define`, `field.set_def` | `type`, `default_visibility` | *`name`, `options`, `sort_key` (Private)*; field card | Field names in friend profiles → card. |
| `field.set_value` | `member_id`, `field_id` | *`value` (Audience `field_visibility[field_id]`, else the field's `default_visibility`)* | Role pills on friends' member lists (`profiles::role_field`/`roles_of`) → devices; `members.view` stays plain so they know which field. |
| `front.switch`/`add`/`remove`/`update`/`amend`/`retract`/`unretract` | `entries`/`entry` (subject ids, levels, primary, position), `subject_type`, `subject_id`, `level`, `is_primary`, `position`, `based_on`, `notify`, `target_op_id`, `occurred_at` | *`note` (Private)* | The fold, reviews, reveals all read structure. `front_history` parses `note` as a string → must accept an envelope (§8.3). |
| `front.review_resolve` | all | — | — |
| `front.define` | `follow_source`, `authorship_layers`, `notification_layers`, `purpose_layers`, `deleted` | *`name` (Private)*; front card | Granted fronts' names in follower views (`follower_front_view.front_name`, D-084) → card. |
| `front.layer` | `layer_id`, `level`, `deleted` | *`name` (Private)*; layer card | Custom layer names in switch notifications (`notifier::level_phrase`) → card. |
| `front.change` | `action`, `entries` (subject ids, `layer_id`; v2 also `layer_ids`, `blend_id`), `layer_id`, `is_primary`, `position`, `based_on`, `target_op_id`, `occurred_at`, `effective_at`, `history_only` | *`note` (Private); v2 `entries.<subject_type>:<subject_id>.annotation` (Private)* | As `front.switch`; annotation is sealed per entry, keyed by its subject type and id, never its array index (IDENTITY §3.2). |
| `space.create`, `space.set` | `kind`, `color`, `settings` | *`name`, `icon`, `description` (Space)* | Space names in notification titles (`activity::chat_visual`) → devices. |
| `space.join`/`leave`/`set_role` | `account_id`, `role` | — | — |
| `space.set_roles` | `roles[].id`, `roles[].color`, `roles[].perms` | *`roles.<id>.name` (Space)* | Permissions read `perms` only. |
| `space.set_permission`, `channel.set_permission`, `space.set_sharing` | all | — | — |
| `channel.create`, `channel.set` | `space_id`, `kind`, `parent_message_id`, `member_ids`, `settings`, `special`, `color`, `avatar_blob` | *`name`, `topic`, `icon`, `category`, `sort_key`, new `avatar_key` (Space)* | Channel names in notification titles and "thread"/"general" checks (`activity::chat_visual`, `first_glyph`) → devices. Server-written default names ("Home", "general", "Handover", "Notes…") are sealed in place by the account's devices (§9.4). |
| `message.send` | `channel_id`, `authors`, `reply_to`, `visibility`, `attachments`, `sent_offline`, `kind`, `poll.options[].id`, `poll.multiple`, `poll.closes_at`, `handover.deliver`, `handover.checklist[].id`, `quote.message_id`, `quote.offset`, `quote.length`, `quote.items[].{message_id, authors, occurred_at, offset, length}`, copied attachment structure (below), new `mentions` | *`text`, `entities`, `segments`, `cw`, `tags`, `poll.question`, `poll.options.<id>.text`, `handover.checklist.<id>.text`, `quote.text`, `quote.entities`, `quote.items.<i>.{text, entities, channel_name}`, copied attachment content (below) (Space)* | Mention pings and the `mention` table → `mentions` `[{type: member/group/account/front, id}]`. Segment rows copy text (`message_segment.text`) → only `message_author` from `authors`. Text in notifications (280 chars) → devices. FTS → devices. Speaker checks read `authors` (and today segment authors) → `authors` only, segments checked by readers (§8). Poll and handover rules split (§8.1). |
| `message.forward` | `message.send`'s message structure except `handover`, plus `forward_of_id`, `forward_snapshot[].{message_id, authors, occurred_at, offset, length}`, copied attachment structure | `message.send`'s sealed message content except `handover`, plus *`forward_snapshot.<i>.{channel_name, text, entities}`, copied attachment content (Space)* | Notification text "Forwarded a message" (D-151) → a device template. |
| `message.edit` | `message_id`, `mentions` | *`text`, `entities`, `segments`, `cw` (Space)* | Revisions (`message_revision`) store envelopes. |
| `message.pin`/`unpin`/`delete`/`restore` | `message_id` | — | — |
| `handover.ack`, `checklist.set` | all | — | — |
| `reaction.add`/`remove` | all, `emoji` included | — | The element key (§0.4). |
| `read.mark`, `read.set` | all | — | — |
| `attachment.create` (space) | `blob_hash`, `thumb_blob_hash`, `size` (of the sealed blobs), `is_spoiler` | *`filename`, `mime`, `width`, `height`, `duration_ms`, `alt_text`, `waveform`, new `file_key` (Attached)* | Written before the message that lists it, so the server checks its key when that message arrives (§8.2). The blob is ciphertext served as `application/octet-stream` (§3.6). `has:` filters → devices. |
| `post.attachment` (account) | as `attachment.create` | as `attachment.create`, under the item key of the post that will list it (Item); the device makes the post's id and `I` before writing the files | Checked when the post arrives (§8.2). |
| `attachment.set` | `is_spoiler` | *`alt_text` (Attached)* | — |
| `post.create` | `kind`, `authors`, `reply_to`, `quote`, `repost_of`, `attachments`, `visibility`, `alerts`, `poll.options[].id`, `poll.multiple`, `poll.closes_at`, new `mentions`, new `keys` (item-key wraps, §4.6) | *`title`, `text`, `entities`, `mood`, `tags`, `cw`, `poll.question`, `poll.options.<id>.text`, new `author_cards` (only for everyone here, §4.5) (Item)* | Post FTS (`post_fts`, `GET /search/posts`), author names (`posts::for_viewer`) and the alert text → devices. Readability (`posts::readable_sql`) reads `visibility`. |
| `post.edit` | `post_id`, `mentions` (an edit never makes an item key, §4.6) | *`title`, `text`, `entities`, `mood`, `tags`, `cw` (Item)* | Diffs (`post_history.rs`) → stored whole, diffed on devices (§6.6). |
| `post.set_visibility` | `visibility`, new `item_key`, `based_on` and `keys` (§4.6) | — | `POST_SET_FIELDS` gains `keys`, `item_key` and `based_on`. Carries `auth` (§4.11). |
| `post.react`/`unreact`, `highlight.*`, `poll.vote`, `poll.nudge`, `*.poll_tally`, `*.poll_close` | all | — | Tallies count option ids (D-086). |
| `draft.set` | `context`, `authors` | *`text`, `entities` (Private)* | — |
| `reltype.set` | `is_symmetric`, `color` | *`name`, `inverse_name`, `icon` (Private)*; relationship-type card | Type names on shared relationships → card. |
| `relationship.set` | `from_member_id`, `to_kind`, `to_id`, `type_id`, `visibility` | *`to_label`, `note` (Audience `visibility`)* | Target checks (D-107, D-123) read ids. |
| `list.set` | `visibility` | *`name`, `description` (Audience `visibility`)* | Name references are resolved by the reading device at evaluation time; they are not replaced by ids at save. |
| `list.add`/`remove` | all | — | — |
| `feed.set` | `visibility`, `query_ast` with sealed leaves | *`name`, `description`, `query`, and in `query_ast` every free-text, `tag:`, `mood:` and name operand, including `from.name` for both `type: name` and `type: list` (Audience `visibility`)* | The server evaluates the AST with sealed leaves as unknown (§6.7). |
| `bucket.set` | `color`, `ceiling` | *`name`, `icon`, `sort_key` (Private)* | Ceilings read `ceiling`. |
| `bucket.assign`/`unassign`, `follow.*` | all, including `since`, the request or assignment name `at` and an acceptance's `sig` (§4.11) | — | Additions carry `auth`; a named end or unassignment needs none. |
| `stage.save` | — | *`name`, `definition` (Private)* | — |
| `pref.set` | `device`, `key`; `value` for the keys the server reads: `notify_channel:*`, `notify_chat`, `notify_member:*`, `share_typing`, `share_reads`, `follow_ceiling`, `member_subsystem:*`, `authorship_front:*` (core `front_system` keys), `members.view`, `identity.holds_on` (the held ledger's turn-on, IDENTITY §3.2), and the identity loader's `identity.limit`, `identity.fronting_layers`, `chat_exclude:<channel>` (non-empty channel; null or a list of non-empty own member ids, shape checked before ownership; IDENTITY §3.2, §5.7, R2c) | *`value` of every other key (Private)*; `member_status:*` keeps `at`, `clear_on_leave`, `audience` plain and moves `{tags, note, text}` into one sealed `value.sealed` (Audience `audience`) | `bookmark:*` (server Saved search, `posts.rs`) and `chat_hidden:*` (`search_view.rs`, since ACCESS-1b `access/item.rs`) were server-read only for search, which moves to devices. Custom state names in a state: the writing device resolves `state:<id>` tags into the sealed part (amends D-159). |
| `emoji.*` | all (the `server` scope) | — | — |
| `admin.*` | server-only, plain | — | — |
| new key records (§4.8) | all structure, MACs and signatures | *private keys and wrapped secrets inside, already ciphertext* | Validated from plain fields only. |
| new `card.set` | `of_type`, `of_id`, `space_id`, `color`, `avatar_blob`; selectors: `variant`, `selector_id`, `read_from`, `read_until`, `written_from`, `written_until`, `as_ids`, `source` | *`card` (Card), or null to evict* | Delivered as views (§4.5). |

A quote or forward snapshot holds copies of whole attachment rows, not attachment ids alone.
At `quote.attachments.<j>`, `quote.items.<i>.attachments.<j>` and
`forward_snapshot.<i>.attachments.<j>`, the row's `id`, `account_id`, `blob_hash`,
`thumb_blob_hash`, `size` and `is_spoiler` stay plain; `filename`, `mime`, `alt_text`, `width`,
`height`, `duration_ms`, `waveform` and `file_key` are sealed under the destination message's
`Space` rule. A copying device opens and reseals those fields at the destination coordinates;
it never pastes envelopes with the source attachment's AD. The ciphertext file itself may be
shared with its copied file key. Every sealed field in the copied row binds the row's id, account,
hashes and size after the enclosing message and snapshot bindings (§3.3). Indices are decimal
with no leading zeros. Omitted optional fields stay omitted; a schema-permitted null is not
an envelope containing an invented value.

`note` is sealed on `front.add`, `front.remove` and `front.update` as well as switch/amend:
the legacy parser accepts it on all of them. `front.change` uses `layer_id`, never legacy
`level`; v2 annotations are independent per subject entry, as listed above. `message.forward`
cannot carry `handover` at all, including its otherwise plain controls. A `message.send` does
not carry `forward`; that stale DATA_MODEL entry must be dropped (§12).

The table specifies the target payloads. A missing field in today's catalogue is not an
already-implemented feature. E1 supplies the classes, coordinates and fixtures; the following
phases add the payload acceptance and projection before clients emit these fields:

| Addition absent from today's catalogue field lists or explicit payload schema | Phase adding the payload |
| --- | --- |
| `member.avatar_key`, `member.banner_key`, `group.avatar_key`, `channel.avatar_key` | E3 adds the allowed fields and private-file support; E4 applies the audience rules; shared-space use is E5. This design adds no `group.banner_key` or `channel.banner_key`. |
| `attachment.create`/`post.attachment` `file_key`, `width`, `height`, `duration_ms`, `waveform` | E3 adds explicit attachment payload fields for private files; E4 adds post item-key use. `filename`, `mime`, `alt_text` remain sealed too. |
| Copied whole attachment rows in quotes and forward snapshots | E3 adds the private-message shape and destination sealing; E5 enables shared-space use. |
| `mentions` on `message.send`, `message.forward`, `message.edit` | E3 adds the plain id list and projection; it is not extracted from ciphertext. |
| `mentions` on `post.create`, `post.edit`; `keys` on `post.create`, `post.set_visibility`; `item_key`, `based_on` on `post.set_visibility` | E4 adds the post payloads and `POST_SET_FIELDS.keys`, `item_key` and `based_on`; `keys` maps item kids to sorted wrap lists, never holds raw item keys. |
| `post.create.author_cards` | E4 adds one Item-sealed list of `{of_type, of_id, card}` for the post's authors, with `card` holding shown card content and `of_id` binding that content's subject inside the same sealed list. |
| `pref.set.value.sealed` for `member_status:*` | E3 adds the split object `{at, clear_on_leave, audience, sealed}`; E4 enables nonprivate audiences. `sealed` opens to `{tags, note, text}`, including resolved custom-state names; ordinary preference values retain their own class. |
| `account.avatar_key`; `account.set`'s `display_name` and `avatar_blob` sealed under the card key | E4, from the account's first `key.audience`; plain before it, E3 included (above). |
| `card.set` and all selector fields | E4 adds the kind, projection and ordinary-card payload; selectors additionally require the identity gate and release validation in IDENTITY. |

`query_ast` is a tree, so `query_ast.from.name` means that leaf at any depth, including
`query_ast.args.<i>.from.name` and `query_ast.arg.from.name`. Its `op`/`type` tags stay plain;
name leaves are sealed. `feedParse` stores names and resolves them only while evaluating with
the reader's context (`feed.rs`, `FromRef::Name`/`List`); the old save-time id claim in §6.7
was wrong. E1 classifies these leaves and E4 makes the server treat every sealed operand as
unknown and the device resolve names after opening. An `in` operand naming a channel is also
a sealed name leaf; booleans, kind tags and numeric/date time bounds remain plain.

### 2.3 Plain on purpose (agent's proposal, for the owner to confirm)

- **Reaction emoji**: §0.4. Hiding them would need keyed tags per scope; the set of emoji is
  small, so tags would still leak by frequency (open point 1).
- **Device names**: the server lists devices and reconcile status by name; the default is the
  platform or model (open point 3).
- **Preference keys**: some embed ids (`bookmark:<post id>`, `chat_hidden:<channel>`); the values
  are sealed (open point 10).

The system's time zone is sealed account-private under `P` (D-343), rather than plain.
Devices compute local days and statistics by local day; the server stores and serves UTC only.

### 2.4 Stored data that isn't an op

| Data | After |
| --- | --- |
| Blobs (files, thumbnails, avatars, banners, channel images) | Ciphertext (§3.6) under a file key held in a sealed field; `blob.mime` is `application/octet-stream`; the hash is the ciphertext's, so dedup across accounts ends and D-119's holder proofs work on ciphertext. Account avatars are sealed too (D-340, §4.5); custom emoji stay plain files. |
| `account` | As `account.set`, plus server columns `sealed_at` and `needs` (§9.1). |
| `device` | `name`, `platform`, `public_key` plain; new `seal_key` (SPKI), `seal_alg` (its algorithm, §4.9 "Algorithm names") and `seal_sig` (§4.1), null together until the device registers a seal key and then set together. |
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
| Shared simple remap names (`remap::share`, D-565–D-567) | member display names | Plain before E4; stops plain substitution and plaintext push assembly once inputs are sealed (stays recorded until a device-authored release is reviewed, no decrypted fallback). |
| Default handles on cards (`handles::Book`) | names | Owning devices (§6.5). |
| Profiles and role pills (`profiles.rs`) | parts, field values | Views with sealed parts (§6.3). |
| Saved and scoped search (`search.rs`, `access::read::CurrentView` (formerly `search_view.rs`), `posts.rs` FTS) | text, `bookmark:*`, `chat_hidden:*` | Devices (§6.1). |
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
  `<space or ''>|<of_type>|<of_id>` for ordinary cards, with
  `|heir|<selector_id>` appended for heir selectors, §4.5). E1 exports `seal::coordinates(op)` so every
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
| `message` | copied attachment paths (`quote.attachments.<j>.…`, `quote.items.<i>.attachments.<j>.…`, `forward_snapshot.<i>.attachments.<j>.…`) | the enclosing message/snapshot bindings above, then that attachment prefix's `id`, `account_id`, `blob_hash`, `thumb_blob_hash`, `size` |
| `member` | `avatar_key`; `banner_key` | `avatar_blob`; `banner_blob` |
| `member_group`, `channel` | `avatar_key` | `avatar_blob` |
| `card` | ordinary `card` | `avatar_blob` |
| `card` | heir selector `card` | `avatar_blob`, `variant`, `selector_id`, `read_from`, `read_until`, `written_from`, `written_until`, `as_ids` |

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

**One op's AD, all its sealed fields together, is capped at 8 MiB** (D-465). Every field of a
message binds the whole `attachments` list, so N fields over an M-byte list are N × M bytes of AD
from one op of a few hundred kilobytes. A plan that would build more than 8 MiB is refused
`bad_input` with no slots, by the writer and by every reader (the reader's `bad_input` has an
empty path, §8.3). Each field's expansion is measured from its lengths before that field's AD is
built, in checked integer arithmetic, so the budget bounds the AD built so far — a field is
allocated only while it still fits — and a 32-bit build refuses rather than wrapping.

The per-value limit is a different one: one `lp` field holds at most 65 535 bytes (§4.9), so no
single bound value is ever the whole cost; the aggregate across the op's fields is what 8 MiB
bounds. No honest record comes near it: 210 fields over a 40 KiB canonical `attachments` list
already pass 8 MiB (8.2 MiB), so a reader must apply this cap rather than assume the payload alone
bounds it. A payload's size bounds neither the number of sealed fields it holds nor the AD they
bind, so every reader applies this cap itself.

A `w` envelope's wraps bind the field's whole AD as `lp(context)` (§3.5, §4.9), so a field sealed
for several audiences has at most 65 535 bytes of AD; a `w` envelope over a longer one can never be
built or opened, and the writer and every reader refuse that field `too_long` (one more of the
record limits `seal::op::limits` applies).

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

Each device keeps its device key (sign only, auth) and makes a **seal key**: P-256 for ECDH
(algorithm `p256`, the only one accepted so far, §4.9 "Algorithm names", D-504).

- Web: generate the ECDH key extractable only during creation, export PKCS#8 into the vault
  (record `device.seal`), then import a non-extractable in-memory handle and drop the extractable
  handle and the bytes (§4.10). The device key (sign only) is made the same way at enrolment,
  after the vault and before `POST /auth/redeem` (record `device.auth`); a web device enrolled by
  an older build replaces its device key when sealing starts for it (§4.10, "Enrolment").
- Android: a software key (`KeyPairGenerator("EC")`, as `WebPushCrypto` does), its PKCS#8 bytes
  wrapped by a non-exportable Keystore AES-GCM key `chorus_seal_wrap` and stored in
  `noBackupFilesDir`. Both are erased with the copy (D-152). Loading the seal key never generates
  one. A registered device whose key is missing or unreadable stops sealing and opening; since a
  registered seal key can only be registered again unchanged (below), the device is signed out and
  linked again, which enrolls a new key (§5.2). A new
  enrollment can create a key when no wrapped file, marker or wrapping alias exists. ECDH runs
  in core through UniFFI.
- Registered by `PUT /devices/seal-key {seal_key, seal_alg, seal_sig, approve?}` (`device.seal_key`,
  `device.seal_alg`, `device.seal_sig`; `approve` the tag of a device waiting to be approved, §4.9, shown to the
  account's devices beside the seal key; the call may be made again with the same seal key to add
  or replace the tag), always after enrolment, never inside `POST /auth/redeem`: the server draws
  the device id inside redeem (`auth.rs`, `redeem`) and the device learns it only from the
  answer. `seal_key` is `b64(SPKI(seal key))` and `seal_alg` its algorithm, `"p256"` (D-504),
  always present in the call. The server checks them in §4.9's order ("Algorithm checks": a
  missing, `null` or non-string `seal_alg` is `bad_request`, another string `unsupported_alg`, a
  `seal_key` that is not a key of that algorithm `bad_point`) before it compares them with a
  registered key; "the same seal key" means the same `seal_key` and `seal_alg`. A device row
  starts with no seal registration (enrolment comes first, and devices enrolled before E2 have
  none): `device.seal_key`, `device.seal_alg` and `device.seal_sig` are null together until a call
  succeeds, then stored together, never one without the others.

  ```
  seal_sig = b64(r ‖ s)   ECDSA P-256 with SHA-256, by the device key, over the UTF-8 bytes of
             "chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))      (no trailing newline)
  ```

  `r` and `s` are 32 bytes each (86 characters); Android's Keystore returns DER, which the client
  converts. The server verifies it with the enrolled `public_key` and accepts either `s`. It is
  a device statement, not one of §4.9's account signatures, and has no `chorus-sig/1` frame. Its
  text has no `seal_alg`: the SPKI it covers names the algorithm (§4.9 "Algorithm names").
- **Certificates.** A device is trusted by the account's other devices only as a holder of a
  root (§4.2): named, with the id of its seal key, in a root's roster, or added under a root by
  `key.device {device_id, epoch, seal_alg, seal_public, link?, approval?, mac}`, `mac` the MAC of §4.9 (purpose
  `device`) under `Kmacₑ`, which only a holder of that root can make. Keys are wrapped only to
  holders of the current root, so a device the operator adds receives nothing. A rotation carries
  the roster forward; nothing is certified again.

### 4.2 The account

- **Root key** `RKₑ`, 32 random bytes, epoch `e` ≥ 1. Derived (§4.9): `Pₑ` (account-private,
  `"chorus/v1/account-private"`), `Ringₑ` (seals the account's own key material,
  `"chorus/v1/keyring"`), `Kmacₑ` (the account's MAC key, `"chorus/v1/account-mac"`, §4.11).
- A new root epoch starts at: setup (1), signing a device out, revoking a content token,
  recovery when the old devices are signed out, making a new recovery code on its own (§5.7, "A
  new code at any time"), from stage 4 setting up, replacing or turning off recovery friends
  (§5.8, D-508), and a reset (§5.9). Its record carries `prev`:
  `RKₑ₋₁` wrapped under `RKₑ`, so the newest root opens every older one, and its **statement**
  (§4.9): the account, epoch, `kid(RKₑ)`, `p = kid(Pₑ)`, both public keys, the reason and `at`, the
  HLC the writing device gives the record (stated in the payload, so it is covered). Three
  authenticators cover that one statement: `self`, a signature by `Gₑ` itself (always present: it
  binds `Xₑ`, `p` and `at` to `Gₑ`); `chain`, a signature by the previous epoch's signing key (null
  only at epoch 1 or a reset); and `mac` under `Kmacₑ`, which the account's own devices check with
  the root they hold (§4.7). `mac` also covers, after the statement, the root's roster and its
  `revoked` (below, §4.9); other accounts never see those, so `self` and `chain` don't.
- **Revoking changes.** A root change with reason `signout`, `token`, `recovery`, `code` or
  (stage 4) `friends`, or a `reset` that the person has accepted (§4.7), is a **revoking** change:
  something that held the old root (a device, a token, a recovery code key, a split among friends)
  no longer may. A `friends` change (D-508) is one even when it only adds a split, so other
  accounts need not tell setting up from replacing or turning off. A new code made on its own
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
  device by a `key.device` with `epoch` e, a
  token by a `key.token` whose `root` is e's kid (the 22-character `kid(RKₑ)`, as in `ring:<root>`)
  and whose `revoked` is not set, each whose MAC verifies under `Kmacₑ` (its **additions under
  e**). A recovery key is never an addition: it is made only with a root (Recovery keys, below;
  D-508). A `key.token` whose `revoked` is set (`u8` 1 in its MAC) adds nothing. The key an addition is wrapped to is the one its record states (`seal_public`,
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
  takes the seal key the server has registered for that device (`device.seal_key` with its
  `device.seal_alg`, §4.1, checked as §4.9's "Algorithm checks" say) and uses it only if its kid
  equals the roster's kid, else leaves the device out; for `recovery:<rid>` it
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
  server lists it as active, and it never revokes itself (who checks what, E0e r10 and r11: the device keeps this rule itself; the server checks that no applied root since the newest reset revoked the pushing device, that the device is named in the root below's roster or has an applied `key.device` under it, which is a record of an addition, not proof that it holds that root, and that `chain` verifies by the root below's signing key, which shows that key authorized the new root's public statement, not that the pushing device holds the root below, nor that the record's private parts are right, §4.8). So an account is never left without a device
  holding its newest root, except by losing the device that holds it; then recovery (§5.7).
- **A root change the person asks for is one proposal, refused if another wins.** Signing a
  device out (§5.6, with a new recovery code if chosen, step 6), signing the other devices out
  after a recovery (§5.7 step 5), making a new recovery code on its own (§5.7, "A new code at any
  time"), a reset (§5.9) and, in stage 4, revoking a content token and setting up, replacing or
  turning off recovery friends (§5.8, D-508) are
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
  For `friends` (stage 4, §5.8), “Saving your recovery friends” (a turn-off: “Turning off
  recovery with friends”) replaces “Signing out <device>”, and found applied after all it says
  “Your recovery friends chosen on this device on <date> were saved after all.” (a turn-off:
  “Recovery with friends was turned off on <date> after all.”), Settings › Recovery friends
  showing the approved chain's current split whatever it is now; no sign-out, session or code
  claim (E0e r9).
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
- **The device that added a name** is the one that wrote its `key.device` or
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
  it again under that root: a new `key.device` (`key.token`) naming that epoch,
  and a `key.wrap`. A device that added itself (after recovery, §5.7) and is then left out is
  approved with a code, or recovers again.
- **A root record checks out** on a device, which holds its `RKₑ`, when: its `exchange_alg` and
  `sign_alg` are values this build accepts and each public half is a key of its algorithm (§4.9
  "Algorithm names"); `self` is present with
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
  an earlier root on its chain; its `reason` is `setup` if and only if e = 1; its roster names
  nothing its `revoked` names, and nothing that a root below it on the chain since the newest reset
  revoked (the names a device keeps, below; a first root's walk checks from the bottom up, so those
  roots are checked already); and every entry of its `recovery` is named in its roster and has a
  rid that no root below it on the chain since the newest reset named in its `revoked` or carried
  in its `recovery` (stage 4 amendment of stage 1, E0e r9 and r10; a device keeps no names from
  before the newest reset, and there the server's check that no record used the rid stands alone). From stage 4 (D-508): its `reason` is one of the seven
  forms of §4.8's `key.root` row, a `friends` one being `friends:` followed by exactly 43
  characters of canonical base64url (so `friends` with no tag, or a tag of another length, is
  refused; E0e r12); its roster names at most one
  `recovery:<rid>` whose `key.recovery` is `kind: shares` and its `recovery` holds at most one
  such entry, with `threshold` 2 and 2 to 5 distinct holders (D-511: E1's `check_kind` accepts
  wider splits, E7's devices don't; E0e r12); with a `friends:<tag>` reason (§4.9 "The split's id"), `<tag>` is the rid of the
  split in its `recovery`, or, when its `recovery` holds none, no rid the device has verified, its `revoked` names the split in the previous root's
  roster, if any, and nothing else (no device, token or code key), its `recovery` holds no code
  key, its roster names no split but a new one in its `recovery`, and with no new one there was
  one to revoke; with any other reason its roster names no split but the previous root's, which
  it keeps (at `setup` and at a `reset`, none), and its `recovery` holds no split. So no root names a split again once a root on the chain retired it (§5.8, "The current
  split"). Otherwise the device refuses the record,
  whatever the server accepted. The server checks most of the same shapes (§4.8); the device checks them again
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
    report (§6.9); stage 1 has none. A split among friends a dropped root added or revoked is
    stage 4's: the device reads the current split from the approved chain alone (§5.8), and its
    own `friends` proposal on a dropped root is settled below like any proposal (discarded:
    "not saved", or for a turn-off "not turned off", the person chooses again, D-508); no line or other split record outlives the
    dropped roots (E0e r8 S4-M9).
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
- `GET /accounts/{id}/keys` → `{epochs: [{epoch, kid, p, exchange_alg, exchange_public, sign_alg, sign_public, reason,
  at, self, chain}]}` for any signed-in caller, every epoch since the last reset. A device that
  pinned or verified epochs before a reset keeps its own copy of them; no other device needs them
  (§4.7).
- **Recovery keys**: two P-256 key pairs, made once, not per epoch. The **code key**: its private
  half wrapped under `Krec = HKDF(code secret, "chorus/v1/recovery-code")`; the **share key**
  (the friends' one, set up only if wanted): its private half wrapped under `Kf`, 32 random bytes
  split among friends (§5.8). What `Krec` or `Kf` protects is the private half together with the
  account's **anchor**: the epoch `e₀` of the root that recovery key is made with and
  `SPKI(G_e₀)` (§4.9), so a recovering device accepts only roots that descend from it (§5.7).
  Each key anchors where it is made: a split made after the code has its own anchor, never the
  code's. Devices keep only the public halves. A recovery key holds roots by being in a roster,
  so every later root is wrapped to it until a root revokes it. Neither rotates when devices
  change. Every recovery key is made together with a root (a code at setup, at a reset, chosen at
  a sign-out or made on its own with reason `code`; from stage 4 a split among friends with reason
  `friends`, §5.8, D-508) and travels inside that root's record, in its `recovery` list (§4.8), so
  no stop leaves a root whose recovery record is missing; it is in every later roster until a root
  revokes it. Two recovery records never overwrite each other: each is its own row, keyed by its
  `rid` (§4.8), and which ones the account keeps is decided by roots alone. Replacing a code or a
  split retires the old `key.recovery`: the root the new one is made with names its rid in
  `revoked` (a split's is retired by the `friends` root that replaces or turns it off), and it
  gets no more wraps; it still opens the roots it was given. Of
  two code keys made at once, the later root's wins (above).
- **Account-private data** is sealed under `Pₑ` of the current root. `P` changes with the root:
  values sealed under an older `P` stay readable to every holder through `prev`, new writes use
  the new `P`, and the server's `stale_key` check knows the current one by the root's `p` (§8.2).

### 4.3 Audience keys

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

Account A has the families `followers`, `following`, `friends`, `bucket:<id>` and `open`
(the `server` audience). Card families are described in §4.5. Each family has numbered epochs
`AK(f, n)`, 32 random bytes, with 1 ≤ n < 2³². An epoch is a snapshot, not a time cutoff.
`key.audience {family, epoch, kid, root, ring, prev, members, mac, open?}` carries its number,
the key wrapped under the named root's `Ring`, the previous family key wrapped under this one,
and sorted account ids. `root` is the root's kid; its number comes from the adopted root chain.
The MAC covers the whole snapshot (§4.9). The first family epoch has `prev: null`, and so has a
family's first epoch under a reset root (below), since the device that reset holds no older key.

**Which families exist.** When the account's audiences are first sealed (at setup, or by the
first E4 device of an account sealed before E4, §4.11 "What is left"), the device writes epoch 1
of `followers`, `following`, `friends`, `open`, the card family and every bucket. A bucket made
later gets its epoch 1 in the push after `bucket.create`, before anything is assigned to it,
from the device that makes it, or, if that device stops first, from any device of the account
(`keys::due`: a live bucket with no epoch); a root change while it has none writes no successor
for it, and its epoch 1 then comes under the new root. So every family an addition names has an
epoch; an assignment to a bucket that has none yet waits in the outbox.

**A reset starts every family again.** After a reset (§5.9) the device that reset holds none of
the account's older keys and can verify nothing written before the reset. Once its reset root is
applied, and once the person has seen the account's follower, following and bucket lists as the
server shows them (as at first sealing, §4.11 "What is left"), it writes one batch: the first
epoch under the reset root of every family the account has (each numbered `latest + 1`, or 1
if it has no prior epoch, with `prev: null`, members from those lists), the card family's included. From then on the account is
as if first sealed at the reset: only records and ops under the reset root or later count or take
a merge position (§4.11), and the acceptances listed are signed again (§4.11 Follows). The
person sees only the lists to confirm; followers see "@a started over with new keys" (§4.7) and,
once their people accept it, grant their keys again (§5.9).

Membership starts with the newest verified snapshot's `members` (greatest epoch number among
snapshots that count by §4.11, not latest HLC). Only a snapshot under the current root counts:
every root change writes a successor of every family in its batch (§4.11). An **addition** names,
in `since` (an integer), the epoch of its one family it was made against, and counts only
against that exact epoch, with `auth.e` the number of that snapshot's root. The additions are:
to `followers`, A's authenticated acceptance of a named request; to `following`, A's own
authenticated request, accepted or not yet; to `bucket:<id>`, an authenticated named assignment
(§4.11). `friends` has no additions of its own: its members are the accounts admitted to both
`followers` and `following`. A listed or added account is **admitted**; it is **effective**, and
gets grants, when also: in `following`, the other account's signed acceptance of A's request is
verified (§4.11); in `friends`, the acceptance in both directions counts; in a bucket, it is an
effective follower. A MAC-valid snapshot vouches for its members' admission without the old
acceptance ops being delivered again. Unsealed requests can be accepted by A: A's authenticated
acceptance is the authority for A's `followers`, not B's MAC.

The **admitted membership** the server computes from plain records, to check a successor
(§4.8), is the same set seen from the server: in `followers`, the requesters of A's applied
acceptances; in `following`, the targets of A's applied requests; in `friends`, the accounts in
both; in a bucket, the accounts of its applied assignments that are admitted followers; in each,
less the accounts whose admitting request or assignment a removal names (unless another,
unremoved one admits them). `open` and card families have none. The server refuses a successor
that lists an account outside this set, never one that leaves an account out (§4.11 "What the
server refuses"): leaving out only narrows, and an addition left out is made again (below).

**An addition left out.** An applied addition that a successor doesn't list (it reached the
server after the successor's writer last synced) no longer counts, since its `since` names the
older epoch. It is made again against the current epoch, with the same name (`at`), under the
current root, by the device that wrote it, or, while the addition's own root is still the
account's current root, by any device of the account; an acceptance made again is signed again.
A device drops it instead when a removal it knows names it. Additions are set elements with no
merge position and every removal is a veto on their name, so making one again can't revive what
was removed or outrank anything. Across a root change only the device that wrote it makes it
again: another device can't tell it from one forged under the older root by a device signed out
since. If that device is gone, the person makes it again (an acceptance: accept the same request
on another device).

A **removal** is a named end of a request (§4.11) or a named unassignment. It needs no
authenticator and carries no epoch: it is a veto, for ever and in every epoch, on the addition
it names; admitting the account again takes a new request or assignment with a new name. It
stops grants and wider writes at once for every family the account leaves, and requires a
successor snapshot without the account before any further write there; the successors, with the
card family's when the account leaves the last of A's families, are one batch (§4.11). A device
that knows a removal of an account, and knows no other unremoved addition admitting it there,
treats a snapshot still listing it as needing that successor, whoever wrote the snapshot. A
block, where Chorus has one, is written with a named end of every request between the two
accounts the blocking device knows, in the same push, and those ends are its removal; the block
itself is only a delivery veto while it lasts, so lifting it revives nothing, and a request the
blocking device hadn't seen is ended when one of the two accounts' devices meets it. A device that missed a removal can still use
its older snapshot: §1.3 states that limit. The server keeps the first applied record for each
(family, epoch). A device shown different MAC-valid bodies for one number treats that family as
conflicted and seals only under P until a successor based on its accepted copy is applied; it
never orders them by HLC. A losing writer forgets its key, syncs and builds its batch again if it
is still due. No dependent write uses an unapplied epoch. An addition refused for a stale
`since` is redone by the device that holds it (§4.11).

Every root change starts a new epoch of every existing family, including empty families,
`open`, and card families, in the root's batch. An epoch for `open` publishes its 32-byte secret
as `open`; it is readable by the operator and every signed-in account. It rotates by the same
rule as other families. A member account's verified revoking root change rotates every family
whose current epoch was granted to it under an older exchange key, and the card family when §4.7's test makes it due.
Until the required successor is applied, new writes for that family wait or seal under `P`; no
old key is used for a new wider write.
Grants go to each effective member's current verified exchange key (§4.7). A new member gets the
current epoch and reads earlier keys through `prev`. Old epochs are kept. Consequently a
later member given old ciphertext can open earlier content for the family, including content
since narrowed or deleted. Narrowing stops delivery and changes the key for later writes;
it cannot recall earlier ciphertext.

### 4.4 Space keys

*Stage 3: signed off 2026-12-06 (E0d revision 9). Build in E5; see triage “E0d r9 Opus review” for the two Mediums to fix in this text first.*
This section owns the space rules for §4.11 and §5.5. Decisions D-470–D-479, D-483 and
D-490–D-495 and D-497 apply. D-454, Q54 and ACCESS §§2.7/4.4 live on the access lane; D-320 on the
stage 1 concurrency lane. See §13 points 26–32 and triage “E0d r8 Opus review”.

The problem it solves (triage finding 1 and "Found while checking"): membership, roles,
permissions and `space.join` are plain ops the server can write into any scope, and a grant is
an anonymous ECIES wrap. So nothing the server alone can write may make a device accept a key,
seal under it, or give a key to an account. In a space that authority comes from signatures
(an account's signing key `Gₑ`, checked through §4.7), from the device's own account (MACed
checkpoints) and from the person (an invitation they open). Server lists only ever narrow.

**Keys and epochs.** A space key `SK(s, n)` is 32 random bytes, epoch n with 1 ≤ n < 2³², carried
by a `key.space_epoch` record (§4.8). Every epoch is **live** (stage 4's history
keys are `key.history` records, not epochs, §9.4; E0e r11); a live epoch's `after` is the kid of the live epoch it succeeds
(null only for the space's first), so live records have one applied ordering. A confirmed
`restart` after total key loss starts a new authority chain within that order (D-495, D-497). Epochs have no `prev`: an
older epoch reaches an account only by a grant. The `Space` key rule seals under the newest live
epoch the device **accepts** (below); the server's current epoch is the newest applied live
epoch, and it refuses a new write under any other (`stale_key`, §8.2).

A space's **participants** are its owner, its present members (`space_member.is_present`), and
its active guests (accounts with a `channel_permission` account override allowing `view` on any
channel of the space, mirrored in `scope_access`), in **both** internal and shared spaces; a
member who leaves a shared space via `space.leave` while keeping a channel `view` override stays
a participant as an active guest. A space gets its first epoch (`reason: start`): a DM when both
accounts are sealed, written from `keys::due` by any device of the DM's creating account, or by
a device of either account that knew the DM as a plain chat (DMs, below; D-491); a shared space created by a sealed account among sealed
accounts, from the creating device at creation; an existing shared space, from its owner's device
after the person has seen the list (§9.2, point 21); an internal space, from its owner's device
once its first `channel.set_permission` giving a guest `view` lands (Internal spaces, below — if
that device stops before pushing `start`, `keys::due` on the owner's other devices creates
`start` whenever an internal space has an active guest and no epoch yet). A device takes a statement's role as an upper bound and applies any known local removal or demotion. The server enforces who
may write a first epoch; no device reads that rule to decide what it accepts.

A new live epoch (a **successor**) is due when:

| Reason | When | Written by |
| --- | --- | --- |
| `leave` | an account that holds the current epoch (below: its accepted holders) has an identified participation end and no remaining view path (it left without keeping a channel `view` override, was removed, or lost its last `view` override in any space) | any holder device allowed to write epochs there (the owner in an internal space; a present member in a shared space or DM — non-owner guests are exempt and wait for the owner or a member): after a random 0–30 s wait once it learns of it, or immediately (skipping the wait) when `pending_seal` writes or held outbox ops are waiting; meanwhile no device of the space seals or pushes under that head |
| `join` | the person invites an account without `history`, or an account without a verified exchange key with or without `history`, or gives `view` to an account that is not already a participant (without channel account-override `history`, or without a verified exchange key; D-454; `view` on a further channel for an existing guest starts nothing) | the inviting device (or owner/channel manager), after the membership or permission change lands |
| `revoke` | the current secret reached an exchange key retired by a revoking change (Retired wraps below); or a signed member admission must be reduced to guest (Role transitions); or an account with a qualifying wrap of the current key is outside H because negative evidence refutes its roster row or every admission supporting it (Retired wraps, Holders and Only positive evidence below). A row that is merely unknown never makes a `revoke` due. A shown but unaccepted reset alone never stops a non-writing guest using its existing head | the account itself right after its root batch is applied (§5.6 step 3) when allowed to write epochs there (non-owner guests in an internal space, and guests in a shared space, are exempt and wait for the owner or a present member to write it); any other holder device allowed to write epochs there, as for `leave` (skipping the 0–30 s wait when writes wait, and halting writes/pushes under that head meanwhile) |

**Only positive evidence makes a key change due (D-494, r7).** A device makes a `leave` or
`revoke` due, or leaves a holder out of a successor, only on **negative evidence** it holds
now:

- an applied end of participation, or a removal or reduction known on this device (`leave`,
  Role transitions);
- a membership end op that a complete refold reproduces, or a signed reduction to guest;
- positive exposure: a qualifying wrap of the current secret to a retired exchange key;
- a refused signature: a guest or non-member signer (D-492), an author whose term end is
  reproduced, or a signature below a verified revoking root r of its signer that a **present**
  eligible cut for (B, r, rootKid), applied on this device, leaves out although the ref lies
  inside that cut's scope (Sign-out boundary). A grant of the cut's frozen head H is always
  left out (D-483).

Everything else is **unknown**. That covers:

- a record still missing after sync, or a page not yet delivered;
- a cut that is missing, waiting for rebuild, outside its scope, or from a log generation that
  cannot be established after a restore;
- an omitted or incomparable register;
- a size limit;
- a row the Ask could not accept.

An unknown input never makes a successor due and never removes a row that this device's
accepted head holds. It can withhold a *new* automatic action (a link step, grant, rewrap,
historical regrant or promotion), because refusing is always allowed. While a row of the
current epoch is unknown, the device holds its writes in that space as for a due rotation
(`pending_seal`, outbox held, the guest waiting line). It repairs by exact reference and
asks the surviving own devices for their testimony again (Rebuilding after an own-device sign-out). After one full
repair it offers the warned incomplete-keys Ask. A successor this device writes for other,
positive reasons lists each unknown row with its existing source (never `admit`) and gives it
no wrap. Listing the row conveys no new secret or endorsement. A device that
can validate the admission serves its first wrap by rule 3. On a device that refutes every
admission, this unwrapped listing alone establishes no exposure. If a qualifying detached
wrap later arrives, recompute `revoke` before sending. Unknown never becomes negative
with the passage of time or by a person declining an Ask.

A join (or guest `view` grant with channel account-override `history`) of an account that has a
verified exchange key starts no epoch: the inviting device grants it the epochs it is entitled
to (D-160, D-454). Every ordinary successor lists, in `members`, the holders
of the epoch before that the writer keeps (below) and any joiner; `grants` holds one wrap per
validated recipient with a verified current exchange key, excluding a row carried unresolved (§4.7: an account whose `reset` is not
accepted yet or whose chain has an unverified break has none, because its old key is retired and
the new one is not accepted — wrap to neither). A listed account with no verified current
exchange key gets no wrap yet and is served later via rule 3 once verified or accepted.

**Which exchange key a wrap goes to** (the one rule, for an epoch's `grants` and for an
account-addressed `key.space_grant` alike). The writer addresses each wrap to the exchange key
of the recipient's newest verified root on its accepted chain (§4.7), and writes no wrap while the
recipient has no verified current exchange key (including an unaccepted `reset` or broken chain).
The server refuses the record if any
account wrap in it is addressed to another key than the exchange key of the recipient's current
applied root (`stale_key`); the writer syncs, verifies the newer root and writes the record
again. A device that receives a record never refuses it, nor ignores it, for another account's
wrap, since it can't tell whether its own view of that account is the stale one: it opens its
own account's wrap and records the root addressed by each identified wrap.

**Retired wraps.** The signing floor is a maximum. Exposure of the secret is a separate
existence test: for the exact epoch, keep every observed exchange kid and recipient named in
the pinned epoch's signed wraps or in a **qualifying wrap**. This is a verifying
account-addressed grant of that exact statement whose signer is in its authenticated roster
or was independently established in H for it, before or without that grant. Retain the
evidence of that qualification. An unrelated signer, even with a verifying account key,
can neither retire the secret nor raise a recipient's floor by naming their key. A past
holder can have disclosed a real wrap even when its grant no longer authorizes an admission. If *any* such key predates a verified revoking change of that recipient, the secret is
retired for new writes. Retain positive exposure evidence through resync, Forget and restart;
include the original wrap refs in checkpoint state. A new exchange key, higher signing floor,
accepted reset, later wrap or change of branch label cannot make that same secret fresh.
The exception for an unaccepted shown reset on a non-writing guest applies to sealing under
its existing head only. On an eligible writer a shown reset blocks wraps to either exchange
key pending acceptance and triggers retirement when there is an old-key exposure. A fresh
successor uses an independently generated secret and a new kid. Re-evaluate its own exposures
before releasing any held write. If a collision or reused kid is shown, refuse it.

Service order matters. Write/adopt the fresh successor, wrapping it to each remaining eligible
holder's verified current key, or leaving a keyless holder listed until verification. Do not
repair the doomed current secret with a replacement wrap. Only afterwards serve older epochs
one at a time under rule 3. A new device also checks every delivered old wrap before sealing;
a withheld wrap falls under the ordinary freshness limit (§1.3).

**What a device authenticates.** The kid identifies the space secret. The **record reference**
identifies a particular statement about it. It is b64(SHA-256 of the complete §4.9 signature
input, including purpose, signer and signing root). Use the full 32-byte digest as its 43-character unpadded text. Verify the signature separately. Re-signing
identical bytes gives the same reference. Replacing a roster, role, wrap or admission gives a
different one. Within a space a device pins one epoch statement per accepted kid. A second
statement for that kid is a conflict even if its signature verifies. Keep the first for reading,
hold writes, repair and resolve by Ask. No duplicate kid is a fresh secret.

Each epoch signs both `after` and `parent` (the exact predecessor reference, both null at start).
Beside each sorted `[account, role]` is a signed `source` in the same position:

| Source | What the successor writer asserts | What L1 checks on the parent |
| --- | --- | --- |
| `keep` | Continue the same listed admission and role. | The parent roster row still counts for this account and role. |
| A grant reference | Continue an admission made by that exact account-addressed grant of the parent. | The grant counts, with that recipient and role. |
| `admit` | The writer's person chose this admission or promotion. At start the creator vouches for the initial list. | The successor itself is signed by an authorized member. No inferred joiner. |
| `guest` | Retain an existing holder with reduced rights. | The parent had a valid holder admission for this account before the member right was retired, it still participates, and the new role is guest. This grants no signing right. |

Account-addressed grants sign the target epoch reference, role and `via`. A chosen invitation
or Give keys uses `admit`. A routine rewrap cites the target's valid roster row (`roster`) or
the exact counting admission grant with the same account and role. A rewrap never creates an
admission. A grant-only member may sign on the strength of its own counting admission and wrap.
An automatic successor must carry the exact old admission; absence of its source cannot be
reinterpreted as a fresh invite. Repair missing references. Until they are repaired, the
affected row is unknown (Only positive evidence): it is never an `admit` and never a reason to
drop the row.

**Role transitions in shared spaces (D-492).** An admission lasts for that uninterrupted
participation in that role. On observing a leave, loss of membership or a demotion, invalidate
the old member admission for future signatures immediately; persist its origin reference and the supporting end op as
retired, even across leave/rejoin and Forget. Old records accepted before that loss can support
completed earlier epochs. On the current epoch drop detached grants depending solely on the
retired signer, and rotate if their recipients have its secret. A removed member retaining
channel view keeps guest access. A fresh successor is due even if no participant left:
an authorized remaining member signs a `revoke` with its reduced guest row (source `guest`).
Hold space writes until applied, as for leave. A projection alone can suspend use of the disputed role while the device repairs.
Only an evidenced reduction changes the successor row. The server refuses subsequent grants or successors by a guest, including
old queued writes. If a device has never been shown a loss, the freshness limit applies.

Promotion requires an authorized member acting on the chosen membership admission to sign
`admit` with role member in a successor or grant. The returning account cannot promote itself
from guest; a mere rewrap, a prior membership tag or a successor whose signer does not count
supplies no promotion. A role on a grant must match the admission that authorized writing it.
Treat a newly observed leave/rejoin gap as a new admission even if the account id is unchanged.
If the original inviting device is gone, an authorized inviter can confirm the admission again.
Each `member` row or account grant binds `term`, the id of the `space.join` op that opened
that uninterrupted membership, or the `space.create` op for its founding membership. A guest
has null term. Put the parallel `terms` list in the epoch signature and `term` in the grant
signature; encode null as empty text. Server checks the current term on admission. Devices use
the observed membership interval only as a veto. A server cannot create signing rights by
inventing a join. A successor retaining a member and a rewrap must preserve the exact term.
A role or term change requires a counting fresh admission, except for a reduction to guest.
A successor or account grant also signs `by_term`, the author's membership term on the
authorizing epoch (at start, its founding or current member term; in an internal space the
owner's founding term). Check it against that author's exact eligible admission. Signing
again under the same account root after rejoining cannot validate a record from its old term.

To share a retirement, record
`["retired",writer,space,account,term,endOp]`. Resolve the exact applied end op
(e.g. `space.leave`), subject, space and prior open term. Fold that interval's membership
ops in sync order with the normal membership rules; an unrelated leave, stale op, bare id
or channel-view change cannot end the term. Verify against a complete space log on the next
full sync, including after restore. While repair is incomplete, hold affected writes locally
and offer the incomplete-keys Ask. When a complete refold fails to reproduce the end, remove
that row from the live register by CAS with the refold result and recheck the independently
signed admission. A real end continues to veto even if a later join has the same account id.
A server that still presents a coherent false history is within §1.3's freshness limit.
When the plain log and a signed guest reduction disagree, losing the false plain veto does
not undo the signed reduction; the new role still requires a member's fresh admission.

**Deciding each successor row (initial write and retry).** Start from the accepted parent's
listed rows and the detached admissions this device knows. For each account independently:

- Omit for a leave only with the identified applied end, or the writer's explicit local
  removal pending that end, for the matching membership/access interval. Check every surviving
  access path. If membership ended but a guest override survives, retain the reduced guest
  row. A retired exchange key alone retires the secret; it never removes the holder.
- Omit for a refused admission only on positive D-494 evidence against every supporting
  derivation. Preserve an unresolved row with its source and term and give it no wrap. If the
  participant projection omits a row, repair the exact participation interval. Until then
  hold ordinary writes; a rotation independently due for another account may carry it unwrapped.
- On `conflict` apply this decision anew to the winner. An unacknowledged removal may hold
  writes immediately; the server requires the applied evidence before accepting its omission.

**Server apply.** For an ordinary live successor, compare the proposal with its exact applied parent in the epoch transaction.
For each omitted parent roster row, and each applied detached admission of the parent that
supplies a holder, require an account-specific ground. For a participation end, refold the
matching membership and channel permission ops through apply, including remaining overrides
and rejoins. Use that fold for retained rows' role/term checks too. If the fold is incomplete
or conflicts with the proposal, refuse `conflict`; a cached participant list proves no end.
For an admission refusal, require an identifiable public basis for the writer's D-494 veto
on each otherwise supporting source (guest or ended author term, or an applied revoking root
above a dependency's signing root). A revoking root by itself does not establish the writer's
private cut: the *device* must verify its explicit refusal of that dependency. The server
cannot certify that local decision. A detached record the server cannot establish as an
admission does not expand the parent roster. A `leave` additionally needs at least one
proved loss of last access. Another account's end satisfies none of these per-row checks.

**Holders and counting signatures.** On an accepted epoch m, H(m) consists of its vouched or
validated roster rows and the recipients of counting admission grants for *that statement*.
For a new link validate its author on its parent, then the signed sources above. Keep the
evidence for each accepted row. For each account grant, start from the epoch's valid signers
and accept a grant only once its signer has a valid member admission and usable signing floor.
Iterate to closure. A grant cycle with no such starting member admits nobody. Count a rewrap
only through an independently valid admission. Conflicting roles for one admission never
promote the account. In a DM cap H to the two participants and in an internal space only the
owner signs. In a shared space require a current signed member admission (D-492).

A signature counts for a new action only when it verifies under the signer's pinned chain
(§4.7), its signer is authorized there, its root is at least the signing floor, and every
revoking root above its signing root permits this exact record (below). The signing floor on m
is the highest identified root among wraps to that account in the pinned epoch and qualifying
wraps bound to it (Retired wraps). Without an identified wrap, the account cannot sign on m.
Check the source of the signer's admission by the same rules. A grant's own wrap cannot
bootstrap its signer. With fixed admission evidence, each additional revocation tests another
permission. An input refuted by negative evidence removes that derivation. An input that
is only unknown suspends the derivation for new actions and leaves the accepted row in place
(Only positive evidence). Multiple independent valid
admissions can still sustain a holder. Recompute before each grant, successor and seal.
Held keys remain readable even if the evidence for a write no longer counts.

**D-473 invariant.** With the same delivered records, eligible device observations,
qualifying wraps, admitted terms and person-vouched anchor, additional verified revocations
or proved restrictions cannot add a holder or counting signature. Every derivation starts
at an accepted row and needs each author, source, floor and applicable permission to pass.
An added veto can only remove a derivation. A second independent derivation may survive.
New positive testimony, a fresh chosen admission or a person's new anchor changes the
inputs. A guest disagreement receipt confers no holder or signing authority.

**Sign-out boundary (D-483, D-490).** When a device with a head first verifies B's
revoking root r, journal the space, B, r's number and kid, local accepted head, server log
generation and the observation cutoff in the same transaction. The E5 delivery that first shows r supplies a fixed space sync boundary for each
affected space: log generation, through-seq in the global op log (not a view cursor) and
a digest over the visible space key/membership prefix at that cut. Use the same snapshot
for the public-root/key-view delivery and these boundaries even when its space pages come
later. The digest is SHA-256 of the canonical JSON array of ordered pairs [seq, §4.9
authority digest of op] in seq order for visible `key.space_epoch`, account-addressed
`key.space_grant`, `space.create`, `space.join` and `space.leave` through that seq.
Ordinary channel role/permission projections remain independent participation vetoes.
It binds what the server offered at observation, not that the server told the truth.
The local accepted prefix is retained. If the offered history contradicts it, repair or
Ask, never replace it. On an out-of-band observation without a boundary, pin the already
completed space prefix, if any; publish nothing about unpaged records in that case. Never
choose a later cutoff on restart or after a server restore.

Hold dependent writes. Complete a full sync of the space through that cutoff, including paged
grants, and exact-reference repair. The caught/digest-checked space prefix through the cutoff
must reproduce the journaled digest; the last actual space op may have a lower seq.
Maintain the ordered hash prefix incrementally with the normal space projection. Finalize
a copy at the cutoff. Charge a cold proof or digest repair against the E5 import budget;
at its limit offer the incomplete-keys Ask. Separate later ops before replay.
A referenced record recovered by repair qualifies only if it belongs to this fixed prefix.
If completeness or the log generation cannot be established, publish no observation. The
refs it would have covered are unknown on this device: writes that depend on them are held
and no key change becomes due. After one full repair offer the incomplete-keys Ask. This also
applies after a server restore. An absent page never publishes an empty vote.
For the frozen replay defer only the newly observed revocation(s) in the same cut. Apply all
earlier restrictions, raw reset warnings and fork rules. On its accepted path to the last
held epoch H, the device attests only refs inside the cut's **scope** (r7). The scope starts at
the cut's **base**: the newest epoch on that path that equals or is an ancestor of this
device's head and of every counting checkpoint of its account in that space that it knows.
The device attests:

- B's exact validated steps from the base through H;
- B's exact validated admission/rewrap refs whose target lies from the base up to a strict
  ancestor of H;
- B-signed dependencies of the current effective rows, wherever they lie, subject to the
  explicit exclusions below. Retain verified `exposure` refs even for excluded grants:
  proof that a secret reached a key never grants admission.

The cut header records the base. A ref outside the scope is never negative evidence
(D-494). A device whose head or checkpoint lies below the base freezes its own cut, so it
does not need the older refs. A headless device that would start below the base finds those
refs unknown, so it holds and asks. A cut therefore grows with what changed since the
account's oldest head in the space, plus the current rows' dependencies, and not with B's
lifetime. Exclude B's grants of H. Freeze once per
(space, B, r, device); later deliveries cannot be added to that device's observation.
Persist it independently of its head before using it or publishing a checkpoint.

For a signer that has reset, never verify an unknown old key. A shown, unaccepted reset is an
immediate raw barrier to automatic L1/L4 steps signed below it, including in that same batch.
It does not retire the existing head on a guest that cannot rotate. The Ask names the signer
and warns even on simultaneous delivery. Once accepted it is a revoking root. A signer with
no retained statement cannot authorize a historical regrant. Reading an already held older
key by its kid needs no such signature.

A device without a head uses eligible own-account observations. It cannot supply a
historical permission from an empty register, a missing predecessor or an Ask. Keep each
observation's writer, frozen head reference and exact branch path. For the same (B,r,rootKid),
union the exact permissions of eligible devices on compatible paths (one head equals or
descends from the other). No vote is required from a lagging device.

**Local exclusions survive the union (r8).** At freeze, retain the exact refs this device
positively refused and the categorical exclusion of every below-r account grant by B of
its exact frozen H, even grants first seen later. Keep this evidence in the local journal
across restart, Forget, register replacement and re-attestation. Test it after branch union
and prefix verification, on every relied-on ref including transitive sources in L1, L2,
Ask and a later rewrap. Peer permission cannot reverse the refusal of that ref. A separately
verified, unaffected admission (including fresh Give keys) can authorize the row again.
An unavailable ref or incomplete page is unknown and records no explicit exclusion.

**The union is bounded by this device's own cutoff.** A device takes a peer's
permitted ref only when the ref lies in **its own** digest-checked space prefix through
**its own** journaled cutoff for (space, B, r). Only a device that never journaled its own cutoff can use the earliest eligible
observation. Bind its generation, cutoff, digest and frozen-head exclusion together. For
equal earliest cutoffs apply each tied frozen-head exclusion. Persist imported bounds as
such, never re-attest them as local observations, and retain established exclusions when
more testimony arrives. Recompute eligibility as in **Rebuilding after an own-device sign-out**. If the
local journal exists but its prefix or frozen path cannot be verified, repair and hold as
unknown; a peer cannot substitute its cutoff. The device must reproduce the selected digest
and locate the ref in that prefix. A ref above the bound is not added. It stays unpermitted on this device, and
the exposure stays per device as §1.1 and D-490 state. A ref claimed below the bound but
missing from the device's own prefix contradicts the digest. It goes to repair and then the
incomplete-keys Ask, and it is never a permission and never a drop. On an honest server
old-root records applied before r can still independently fail the frozen-head or term
checks; prefix membership alone supplies no permission.

Do not combine refs from different children as if they formed one history. Only two
verified paths naming different children of the same exact parent establish a fork. At a
proved split, a device uses the union of observations on **its own** accepted branch (heads
equal to, descending from or ancestral to its head there), plus observations of the common
prefix. It never intersects sibling branch sets. Exact refs already tie each permission to
its own path, so a ref on one branch never authorizes a step on the other. A device with no
head below the split does not pick a branch by union. The fork rules decide, through a
stored choice, the sole counting child, L2 or the person's Ask, and this rule then applies
on the chosen branch. An unknown path triggers repair, never a negative vote. Apply this
rule at each proved split. Keep the branch evidence and report the fork even after a person
chooses a new head. Across distinct revocations, every applicable
revocation must permit the reference. Publish observations with compare-and-retry, preserving
their separate provenance. Forget removes a head, never an eligible frozen observation.

**Anchors and history.** L3 vouches for the applied start the device wrote. L4 vouches for the
two DM accounts on the verified start. At Ask, display the candidate space, signer, exact roster
with member/guest roles and this account's signed admission if grant-only. The person vouches
for *that displayed roster at this epoch*; do not silently include other detached grants.
Before offering Ask on a device with a head, the device limits the offer to what it
positively knows (r7). Rows its accepted head holds keep their role and term. A known guest
stays a guest. A known retired term stays retired. Known removals and reductions apply, and
a row refuted by negative evidence stays out.

A **known current member** is an account that this device's accepted head holds as a member,
whose exact `by_term` and signing floor pass the holder checks. Its term has no known end
and its relied-on signature does one of two things: it
verifies at or above the raw revocation threshold (every revoking root and shown reset of
that signer this device knows), or a present eligible cut that this device applies permits
it.

A row that is new to the device (a new account, or a new term for an account with no known
end) is accepted at Ask when its admitting signature is by a known current member. That
signature is its `admit` source or a member account grant in the offered chain. The offered
epoch's signature on a carried row qualifies at Ask only when the known current member
also signed an embedded wrap to that recipient in that statement, and the relied-on source
has no positive veto. An unwrapped `keep` or grant reference only preserves the row. A promotion of a
known guest, and a new term after a known end, need an `admit` or member account grant
signed by a known current member. The offered epoch keeping the row is not enough. A guest
signer, or an author known only from the offered records, never qualifies.

Display the effective rows before opening. Label every other new row or promotion "Not
accepted — a member needs to admit them". With missing evidence the row is **unknown** and confers no signing or granting right.
Carry it unwrapped. Positive evidence (e.g. the cited admission signed by a proved guest)
refutes that derivation even if a later member wrapped a `keep`. Check other independent
admissions for the same recipient, role and term. Only when every supporting derivation is
refuted does the row fall out on positive evidence; a qualifying current wrap then makes
`revoke` due. Opening the Ask cannot clear a veto. An opened roster cannot make the offered
signer a member by its own assertion. On a first join with no prior head the
person vouches for the shown initial roster, subject to known vetoes. On any anchor,
an unwrapped row without a verified admission remains unresolved for first-wrap service,
even when its roster is displayed at first join. Disallowed grant
sources narrow ordinary Ask; the guest disagreement receipt below has a narrower use. A
signature can identify the invitation for a warned Ask only if it actually verifies. If the
epoch signature cannot be verified, require an exact counting own checkpoint or a fresh
verifying invitation that authenticates the entire offered epoch reference. No unauthenticated
old statement supplies a signer name. Opening does not authorize a historical grant. Declining
keeps the key locked. If there is no verifiable candidate, repair or await Give keys.

An L2 checkpoint vouches for exactly the authority state its writer committed (Checkpoints).
Import its evidence, applying the receiving device's boundaries and reductions. An ancestor
whose key or original signing statement is unavailable gives only reading evidence. An Ask
receipt vouches for the exact displayed rows from that point. Preserve each row's origin
through L1 and checkpoint transfer: a `keep` or grant-derived row is never silently rewritten
as a new `admit`. For holder and signer authority, where a known rejected admission conflicts with the offer, leave it out until
a member makes a fresh authorized admission. Missing history at a later anchor cannot add,
remove or change a vouched roster row by inference.

**Current write decision (composer and sync sender).** For content protected by space epochs, before sealing,
resealing or releasing any queued write, evaluate this device's latest accepted applied head, participation,
key, effective rows, exposure, cuts, fork and Ask state. Send only when it can write under
that head, no `leave` or `revoke` is due there and no unresolved row, repair or required Ask
still holds writes. A person-opened receipt resolves only the exact use and evidence that
its Ask permits. Recheck after repair, restart, a successor, a warned decision and immediately
before dispatch if the head or authority state changed. Otherwise retain both waiting plaintext
and prepared outbox work; other spaces can continue. Key repair and authorized fresh-key ops
can proceed while content waits. This also governs stale-key retries, attachments and space
cards. Merely having the current kid or an empty due list cannot release the queue.

**Two authorities.** Sealing, linking and new wraps use H and the eligible signers now. Keys
already opened stay readable. While a leave or revoke is due, queue messages, edits, files and
space cards and hold back outbox pushes. An eligible writer skips its random delay when a write
waits and adopts the applied fresh successor first. A guest sees “Waiting for @owner to update
this chat's keys” in an internal space, or “Waiting for a member to update this chat's keys”
in a shared space. A guest can request a member check as below. A member left out of the next key sees Give keys through the existing member
list flow. The server can hide a revocation or show a fork before it is learned (freshness,
§1.3). Exact commitments say what a device accepted at the time; each device freezes once. Another eligible device may supply its own observation on the same branch.

**When only a guest sees a rotation due.** Keep reads available and journal pending writes.
At the next applied successor that still fails the guest's check, or after 30 seconds with
writes held, publish a `key.space_check` request. The person can request the check immediately
from Sync issues. Send the exact space epoch, reason and public evidence refs: the disputed
row and admission/parent, B's public revoking-root ref and the frozen space head ref, or the wrap and retired recipient
root. Never send account register/checkpoint pages, plaintext or keys. If a writer lacks
a cited public record (including a refused wrap), the guest can supply its exact signed
statement for verification. Carry its unchanged public signed bytes alongside the request
as an optional transport attachment, covered by its statement ref, or exchange those bytes
directly if unavailable on the server or too large for the op. Resolve roots only through
the recipient's verified public chain (§4.7). A ref alone proves no disclosure. Deduplicate by open request
and evidence; reconnect and retry the same request, never a timer-driven rotation loop.

A member device eligible to write (only the owner internally) fetches and checks those
records, its own admissions, boundaries and actual wraps. If due, it writes a fresh successor
and the guest rechecks before draining the queue. Otherwise it signs a reply binding the
request and its exact applied head. The guest verifies the replying member independently of
the disputed rows; only a member still eligible there can vouch for that head. The reply
alone releases nothing. Show “A member's device sees these keys differently”, the member,
the exact affected accounts and roles, and the usual fingerprint and raw reset warnings.
Opening this warned Ask accepts the disputed displayed rows **for this guest's use of that
current key only**. The receipt names the request, reply, head and exact evidence it resolves. It may
settle disagreement over earlier admission evidence. It cannot restore a current-cut grant
D-483 excludes, an actual leave, or a known role loss. In those cases require a member's
fresh eligible admission or fresh key as appropriate.
It resolves the due condition on those rows before outbox release. It creates no member,
admission, checkpointed signing right or historical grant, and covers no new exposure.
The receipt also covers later linked successors that carry the same accepted rows by `keep`
with unchanged account, role and term (r7). It stops covering them when new negative evidence
about one of those rows arrives. Evidence the receipt already resolved does not count as new.
Any other change to those rows, or a new disputed row, needs a new check. While the operator
keeps withholding, each new dispute costs one request, reply and Ask. That is an exit, not a
dead end. A writer can explicitly give a fresh eligible admission to settle a continuing
source dispute.

An Ask never makes a positively exposed secret fresh. If the verified original wrap really
addresses a retired key, keep it retired and ask a member to replace it. The member's
request view lets its person write a fresh `revoke` even when its automatic check disagrees;
use its own eligible roster and ordinary successor/race rules. The guest checks the resulting
key and may open the warned Ask there. If the request, evidence or reply is withheld, after a
full sync show the named member/owner and an action to share the request with them directly.
They can inspect the public evidence and return the signed reply or make the replacement.
“Not now” keeps the writes queued. No device can make an offline person respond or force the
operator to deliver a new epoch.

**Link or ask.** For any epoch in a restarted segment, first apply the restart boundary below, including on
checkpoint import and when the offered epoch is already a descendant of the restart. A device accepts a live epoch n only if it holds n's key (a wrap to its account
opens from the exact epoch or a grant bound to it) and one of these holds. A detached grant
used automatically must count or be covered by the exact L2 evidence. At Ask, its verifying
signature identifies the invitation; opening it accepts only the effective rows allowed by Anchors and history:

- **(L1) Link.** The device has a head (the newest live epoch it accepts) h, and there is a path
  h = x₀, x₁, …, x_k = n by matching `after` and exact `parent` in which every step's signature counts on the epoch before
  it, and this account is in H of every xᵢ, both computed now (Two authorities). The device may
  lack the keys of the xᵢ between: `after`, `members`, `grants` and the signatures are readable
  without them. It accepts every xᵢ
  on the path whose key it holds.
- **(L2) Own account.** A checkpoint of its own account that counts (Checkpoints, below) names n,
  and n is h or a descendant of h by exact parent links (never switching away once h is on one branch of a
  fork), or the device has no head and its account's
  counting checkpoints lie on one chain whose furthest epoch is n. The device's account vouched
  for the exact epoch reference and roster evidence in its MACed state (Checkpoints). Accepting n by L2 makes n the device's
  current anchor (and advances `head` to n).
- **(L3) Creator.** The device wrote n as the space's first epoch and the server applied it.
  Accepting n by L3 makes n the device's current anchor.
- **(L4) DM start.** The space is a DM, this device may write its epoch 1 (DMs, below: a device
  of its creating account, or one that knew it as a plain chat) or its person asked on this
  device to open a DM with the other account and was answered with this one (`existing_dm`),
  and n is the applied epoch 1 whose `members` are exactly the two accounts and whose signature,
  by either of them, verifies and is under the signer's newest revoking root this device knows
(`e` at least the newest revoking root number, including a shown reset). Accepting n by L4 makes n
  the device's current anchor.
- **(A) Ask.** Otherwise, n is shown to the person, and opening it makes n the device's current
  anchor and head.

Asking covers: a first join; a join met during a device's first sync without counting
checkpoints; coming back after a gap in holding (L1 needs the account to hold every epoch on the
path, so a leave and a rejoin always ask, without comparing a join to a checkpoint); a new or
recovered device whose account has no counting checkpoint, or whose checkpoints lie on two
chains; and a chain the device cannot follow (a record missing after a full sync, a signature
that doesn't count, an unresolved fork). The Ask names the verified signer of the evidence
vouching for this account: the epoch signer for a roster wrap, or the signer of the exact
invitation grant when that is the evidence, including when the old epoch signer cannot be
verified. Both the grant signature and its target statement reference must match. An own
checkpoint can independently authenticate that same statement. The signer need not be whoever
wrote the `space.join`. The screen says, by case:

- "@x added you to S" (first join), "@x added you back to S" (the account held an earlier epoch
  of S and not the ones between), "@x started a chat with you" (a DM's epoch 1);
- for a device that had a head: "Your device couldn't follow this chat's key changes. @x gave you
  the current keys.";

Each shows the vouched roster and roles (Anchors and history), whether @x's fingerprint was
compared (§4.7), and the warning whenever x signed below the raw revocation threshold
(below a revoking change of x this device has verified, or below a `reset` of x this
device has been shown, accepted or not), "@x has signed a device out since this was sent; ask them
before you open it" (or, for a shown `reset`, "@x started over with new keys since this was
sent; ask them before you open it"). That warning is also how a device recovers from a `reset`
it was shown but has not accepted: a non-owner guest of an internal space keeps using its existing head, but the owner's next epoch, signed under the owner's real root, does not link
against the shown reset, so the guest asks with the reset warning; until its person opens it,
the guest's head is stale and its pushes are refused `stale_key` and wait. The offered n is the newest live epoch, on the chain the
server names as current, that this account holds by a verifying signature; any other candidate
is listed in Sync issues. Until the person opens it, nothing in S is opened, sealed or
checkpointed on that device, and messages wait in `pending_seal`; "Not now" leaves the chat
locked. In a DM the only valid ask signer is the other account (any third account fails checks
and goes to Sync issues). Persist the exact current receipt and effective rows on opening.

A device never moves its head to an epoch that does not descend from it, except by an ask the
person opens or by "Forget this chat's keys on this device" (below).

**Forks (D-470).** At a parent f group *all* verifying live child statements by their exact
reference. Inspect forks on the accepted branch and paths being linked, including ancestors.
Report competing statements in Sync issues. Ignore an unverifiable statement for selection.
Apply the following once to the whole group, on each sync:

| State at f | Action |
| --- | --- |
| A stored choice names a child. | Stay on that branch. Report every sibling, including a third or later one, without another fork prompt. If the chosen child loses authority, hold affected writes and use ordinary repair or the warned branch selection described below. A new sibling never triggers that Ask. |
| No choice, exactly one child counts. | From f, or from before f on an eligible L1 path, follow that child when the usual holding/key tests pass. If already on it, continue. With a head on a different child, hold writes and ask before switching. |
| No choice, several children count. | Hold writes and ask. Only when the head is on no child may an unambiguous counting L2 checkpoint select one according to Checkpoints. |
| No choice, none counts. | Hold writes and repair. After full sync offer only held, verifiable candidates with the raw signer warnings. If none qualifies, await a fresh invitation. |

With no head, L2 or Ask establishes an anchor; the mere existence of one counting child never
bootstraps L1. Ordinary automatic L1 following of a sole child does not record a person's
choice: a genuinely competing counting child seen later requires a decision. An explicit Ask
choice or eligible L2 fork selection records `fork_choice(parentRef) = childRef` with the head
atomically and survives restart. A different choice needs the person's explicit action; Forget
clears local choices. An old-key sibling alone cannot halt a healthy branch or repeatedly
reopen a resolved fork. A server restored to another branch may still refuse writes on the
chosen branch as stale. When the chosen child loses authority or the server refuses its branch,
the warned Ask offers every held, verifiable counting sibling and the applied branch if it
is held and verifiable. Label the applied branch and show ordinary role and raw signer
warnings. The person can select an offered branch or keep writes queued; no server label
moves the head automatically.

**Own epochs are accepted once applied.** A device that writes an epoch pushes it alone (§4.8
"Epochs go alone": its `grants` in the same record; space epochs are not part of stage 2's
batches) and does not accept it, seal under it, checkpoint it, grant it or wrap a card key under
it until the server acknowledges it `applied`. Messages written meanwhile, and every message
written before a chat's first epoch is applied, wait in `pending_seal` (§3.7), never sent plain.
Refused `conflict` (a second successor of one epoch, a number taken, `members` naming an account
not a participant, or a `leave` with no evidenced end of last access for any omitted holder), the device forgets
the key, syncs, applies Link or ask (including the restart boundary) and then
writes again on top only what is due there
now:

- a `join` is the person's intent, so it stands: if the joiner is still a participant and not a
  holder of the winner, a `join` successor of the winner (or, with `history` and a verified key,
  grants);
- a `leave` or `revoke` is nobody's intent, only a state, so nothing is redone from memory: the
  device recomputes on the winner, from the current successor table conditions, whether a `leave` is
  due (a holder of the winner with an identified end of its last access path) or a `revoke` (a role reduction,
  a retired-key exposure, or a winner with a wrap to a holder whose admission negative evidence refutes, never one that is only unknown), and writes only that, listing every holder it keeps. A rejoin
  cancels a leave: an account the lost `leave` excluded that is a participant again (the winner
  was its `join`, or it was invited again while the `leave` waited) is not absent, so no `leave`
  is due for it, and one that is still a holder stays listed;
- a `restart`: inspect the exact winner as in **Start new chat keys**. A competing restart requires its own warned Ask;
- a `start`: nothing; a DM's device takes the winning epoch 1 by L4, any other by an ask.

This terminates: each redo is a successor of the newest epoch the device follows, a `leave` or
`revoke` is written only while the state the table reads calls for it, and the state it reads
changes only by a person's action (a leave, an invitation, a sign-out) or a new verified root.

**Who may grant and rotate.** An ordinary successor requires a holder of the epoch before. A `restart` requires the eligible person's
confirmation under **Start new chat keys** below (D-495, D-497). Only a holder writes a grant that counts; the server's rules (owner, admin, `invite`,
`history`, participant / present member, `sig.e` the author's current root, one successor per
epoch) constrain application and delivery. For a device, a participant list can veto a grant;
only the authorized signed admission and role can enable it. Key writers serve these recipients:

1. a joiner its own person chose (invite, or give a guest `view`). The choice stands until the
   joiner holds the current epoch on this device or is no longer a participant: an inviting device
   that sees the joiner, still a participant, left out of a successor applied after its invitation
   (a `leave` written before the invitation reached its writer, below): if the invitation had
   `history` (and the joiner has a verified current exchange key), it grants the joiner that
   successor, signed; if the invitation was **without `history`**, it never grants that earlier
   successor and instead writes a `join` successor on top of the winner; it keeps the choice
   locally across a restart, as for `history` (rule 4);
2. the parent's holders and preserved unresolved listings, applying **Deciding each successor
   row** independently. A participant projection supplies no authority to omit one;
3. for each epoch m independently, an entitled current participant in H(m) supported by
   authenticated authority for *m*. For a listed recipient with no wrap, verify the actual signed `admit` (including
   an initial chosen admission) or admission grant and its continuation to m for the same
   account, role and term. On its own accepted L1 path, the issuer can use an admission
   embedded in an accepted successor, or carried into m by an accepted successor row, that it
   validated while the signer counted on that successor's parent. The signer's later
   departure alone does not undo that admission carried into m. A detached grant on an epoch
   still current when its signer retires is dropped (Role transitions) and supports no first
   wrap. Recheck the recipient's term, all relied-on refs and applicable cuts.
   For a row known only through Ask, L2 or another unverified path, require the signed
   admission from an independently known current member as before. An inviter can also
   make a fresh authorized admission.
   Only then issue the first wrap to the verified current exchange key. A roster listing,
   Ask click, or L2 holder receipt alone cannot serve as that proof. To replace a pre-reset wrap require
   either m's authorized roster wrap or a particular counting grant of m that wrapped to that
   recipient's pre-reset exchange key. An unrelated H entry and a non-counting wrap together
   are insufficient. Check history entitlement and the full older-key closure below. Never
   regrant from an unverified pre-anchor roster or from a later epoch listing the account.
   Recovery of a retired head waits for its fresh successor; historical regrants may follow.
   Use the original admission reference for a current rewrap. All grants issued after the
   target epoch ceased to be current use signed
   `via=read` and the
   current role. They convey the old secret but create no admission on any epoch;

4. older epochs to an account its person invited with `history` or gave `history` (space-level
   `history` for a member, or channel account-override `history` for a guest, D-454; it keeps
   that intent locally until the account has a verified exchange key; if the device is lost
   first, the person gives `history` again);
5. "Give keys": a person's choice on a participant that holds no current epoch (Left out,
   below; point 28); persisted locally across restarts and concurrent epochs until the recipient
   holds the current epoch on this device or ceases to be a participant.

Never because the server lists an account as a participant. So an account the server adds to a
space without a holder's action gets nothing, and the operator alone can make no holder. A holder
can give its keys to anyone, as it can show anyone what it reads: the server's permissions keep
honest participants' devices within their roles, which encryption does not enforce (§1.3).

**Older epochs are for reading.** For any older live epoch `x` on `head`'s `after` chain (walking
backward from `head`, verifying at each step `x_next` that `kid(opened SK_x) == x_next.after`),
the device opens any wrap of `x` to this account (`x.grants`, an entitled account-addressed
`key.space_grant`, or a key-addressed `key:<kid>` grant under an accepted epoch), even if `x`'s
writer or granter later rotated or left. For a grant of an older
epoch, a device opens a `key.space_grant` when its signature is by an account in H of the
device's head and counts for that reading grant under the applicable revocations (both now), or when it is key-addressed (`key:<kid>`) under an epoch the
device accepts (only holders of the newer epoch can make it). Older epochs are never sealed under
and give their holders no authority to write an epoch or a grant. A history key (`key.history`,
§9.4) is not an epoch and is taken by none of these paths: a device takes one only as §9.4
*Taking one* says, never through a key-addressed grant (the server refuses one, §4.8; a device
that is shown one anyway ignores it; E0e r12).

**Delivery.** Deliver every live epoch and account-addressed grant in full to current
participants, including across a gap in participation. Repair by exact reference. A missing
record cannot be replaced by a different statement about the same secret. Pre-anchor records
can open matching old ciphertext without authenticating a past roster.

**Checkpoints (D-472).** A device writes `key.sealed {scope, device, epoch, kid, root, at, state, limit, mac}` under its current applied root on a head or authority change, on Forget, or to replace a
missing counting checkpoint. The MAC binds both the state digest and `limit`, the applied
space register version the writer observed (null before initialization). Compare `limit` to
the current register at checkpoint application, including on Forget. A reader needs that version and the applied version descended from it, or the
authenticated root transition described below. Reapply current eligibility, including term
ends and sign-outs. A missing or incomparable version never revives an older checkpoint.
After one complete sync/repair offer “This chat's keys are incomplete on your devices” and
the ordinary Ask on a held, verifiable current candidate. A member can provide a fresh
admission if no candidate verifies. Forget is unnecessary.

At a non-null head a checkpoint MAC attests the exact epoch statement and effective rows
(including grant-only holders), their original admission kind/ref, role, term, and evidence
needed to invalidate each row or author. A completed L1 step may re-anchor at this head.
Its own-account receipt replaces the chain of replay instructions. Keep the exact dependency
refs indexed by signer, signing root and term, plus qualifying exposure refs for this kid.
This includes intermediate authorizations and grant origins on which the row still depends.
New restrictions test those refs, even when ordinary `keep` steps have been checkpointed.
A compact receipt can attest that a ref once verified for this current row when the old
public key is gone. It never supplies a missing revocation permission, revives a retired
term, or proves authority for a different epoch. Ordinary readers need the head, effective
rows and indexed dependencies, not all earlier checkpoint trees back to the first Ask.
Historical regrant still requires the original signed evidence, entitlement and wrap for
the specific epoch. Keep optional historical evidence locally. A null head has null state.

Reduce each (scope, device) to the greatest MAC-verifying record since the last account reset
by (root epoch, op.hlc, op.id). Only then test that winner: its writer is unrevoked and its
root is current or its exact digest is in the current root's carry (§4.11). An uncarried or
null winner leaves the head inactive for L2. An ordinary carry still selects only a counting non-null
head winner for each unrevoked device. A device that forgot and raced a carry or register update refreshes its limit and republishes null
under the new root. A revoked device's head is never imported. A carried head may cite an older register; always apply the complete current restrictions too.

**Account boundary register.** Keep one separate account-scoped `key.space_limit` for each space.
Its MAC binds scope, updating device, current account root, CAS base (null at initialization as defined under Register carry) and the digest of the new boundary tree. For each (B, r, root kid)
the pages identify each device's immutable observation and exact permitted refs. A cut
header names its writer, base, cutoff, digest and frozen head. A permit row names one ref
once, with the sorted set of devices whose cuts permit it. A writer's cut is its header plus
the permit rows whose set includes it, so identical refs are never repeated per device. Record
the updating device in the MAC and require it to match the op author. The server compares
`prev` with the current digest and checks the applied root in one transaction. The version
is the §4.9 authority-object digest (`auth:null`). An ordinary update may add only its
writer's observations and supported retirement evidence. Apply a cut header, all its
permit rows and its branch path in one pointer update. Once present, that writer cannot
append a permit, replace the head or move the cutoff for the same (B,r,rootKid). Replaying
identical evidence is a no-op. Preserve other writers' rows except for an evidenced
retirement correction, sign-out rebuild or compaction.
Readers repeat the transition checks and apply the branch rule above; duplicate delivery
is idempotent. On a collision fetch the applied version, copy its evidence and retry the
same journaled observation. Incomparable versions need repair before automatic use. A MAC
must verify under the applied root, or the original root on the adopted chain with the
exact version bound by the current carry. Updates under a new root start from the carried
version as specified below.

**Rebuilding after an own-device sign-out.** The old register is input to reconciliation, never a surviving
device's testimony just because it was carried. Stop using that generation's aggregate.
Each surviving device can re-attest **its own locally journaled** cuts under the new root.
The rotator seeds the replacement with its own journal and independently reproduced end
ops. Before a surviving device uses any carried permission, it must re-attest its own
journal for every space it has one for. It does this the first time it is online after it
verifies the own-device revocation, unioning in its own observations. Imported
rows or cached aggregates cannot be signed again as local observations. A replacement
device with no journal contributes no pre-sign-out cut. Discard observations solely from
the revoked device; a reproduced membership end remains effective on its own evidence.
Never trust an old op's claimed device id for this rebuild: the old root MAC was shared.
Until a survivor supplies an eligible cut, refs below the applicable revocation are
**unknown**, not denied (Only positive evidence). They authorize no new link step, grant,
rewrap or historical regrant. Rows this device already accepted on its head keep their
status. Writes that depend on those refs are held, the device asks the survivors named in
the old register's provenance for testimony again, and after one full repair it offers the
incomplete-keys Ask. Published branch conflicts require their exact paths to be reconciled.
A surviving device keeps its journal across Forget and ordinary rotations. If the only
witness is gone, current access can be vouched by the warned Ask or fresh Give keys;
historical grant authority requires independent evidence. Already held keys stay readable.

**Register carry (D-493, E5 amendment to §4.11 test 4).** The rotating device syncs its
account, then names one applied register for every space it knows is initialized, even
across Forget. The server checks eligibility and digest of a *named* version. It applies
the root even if a register changed or was initialized while the batch was in flight. No
exact-set comparison. At application start each space's new-root CAS base at its carried
digest, null if omitted. Old-root writes now receive `stale_key`. A surviving device with
a racing applied update replays its still-valid journal entries against that base under
the new root. Duplicate attestations add nothing. Follow **Rebuilding after an own-device sign-out**
before treating carried data as eligible after such a revocation.

Readers verify the complete authenticated carry and sync the account log. Compare against
known register versions (including pins, checkpoint limits and old-root changes in that
sync). A carried ancestor, omitted initialized space or incomparable version cannot erase
known restrictions, resurrect compacted refs, or satisfy a checkpoint requiring the later
version. Repair the difference, revalidate term ends and republish from eligible journals;
hold affected automatic uses until reconciled. Writing a successor counts as an automatic
use. After one full repair offer the incomplete-keys Ask, with known vetoes/role ceilings
intact, or obtain fresh member evidence. On a new device, or after a carry that leaves out
the space's register, a genuinely missing cut leaves the corresponding refs unknown. They
authorize no new link, grant or regrant, and they never make a key change due (Only positive
evidence). Never infer an empty, fully permissive register. Setup/reset has no carried permissions.
If the operator withholds all evidence of a newer version from a device without a pin, the
ordinary stale-view limit applies. A missing register cannot hold another space or the
account's root change hostage.

**Committed pages and limits (E5).** Each state/register pointer names an immutable
content-addressed AVL tree in the account scope. One node holds one distinct row, left and
right child ids (null for absent), height, subtree row count and encoded byte count. The id
is b64(SHA-256 of §4.9 canonical JSON of
`["chorus-space-node/1",account,scope,kind,row,left,right,height,count,bytes]`).
Order by canonical JSON row bytes (unsigned byte order). Height is 1 at a leaf, 0 for null;
bytes sums the canonical row lengths in this subtree. An empty register uses the digest of
the same frame with null row/children and zero aggregates. Publish missing children first,
then the root pointer by CAS. Validate ordering ranges, hashes, aggregates and AVL balance
at each new node from validated children; cache verified subtrees by account, scope, kind
and digest. A changed row copies its search path and rotation nodes. Concurrent writers
retry against the applied tree. A partial upload leaves the previous tree intact.

Limit rows are the cut, permit and retirement tuples above. Keep per-cut exact fork-path
evidence as `["path",writer,B,r,rootKid,child,parent]` for the portion not otherwise
available within the import budget. The state tree uses these canonical JSON row tuples:

| Row | Meaning |
| --- | --- |
| `["head",epochRef]` | Exactly one, equal to the pinned live statement. |
| `["holder",account,role,term,kind,originRef,receiptRef,mode]` | One per vouched admission. `kind` is `roster` or `grant`. The original roster/admission statement stays identifiable after re-anchoring. `receiptRef` names the exact epoch at which the row was vouched, and `mode` is `L3`, `L4`, `Ask` or a completed `L1`. Use JSON null for a guest term. |
| `["dep",account,originRef,recordRef,signer,signingRoot,byTerm]` | One per distinct required authorization, including transitive authors. Link it to that holder receipt. Recheck restrictions on these recorded signatures when a root, term or floor changes. |
| `["exposure",epochRef,recipient,exchangeKid,wrapRef]` | A qualifying original wrap; verify its target and signer qualification before use. |

Reconstruct unresolved listings from the pinned statement and keep them distinct from
validated admissions. For first-wrap service L2 must resolve the original signed admission
and dependencies under rule 3. An imported L1 receipt alone is not the receiver's own validated path. Rows with missing supporting inputs cannot confer authority. The cold import budget includes
the matching records. Keep guest disagreement receipts local. L2 neither exports one as
authority nor reclassifies a grant or disputed row as `admit`.

Compaction removes a completed cut only when a fresh accepted successor has superseded
every active row using it, no current receipt, unresolved fork or pending action depends
on it, and successors using B's signatures now use roots at least r. A compacted ref
authorizes no new action, including a later historical regrant. No active row depends on it,
so its absence cannot remove anyone. Retain B's
verified root chain. A pruned term end can be checked from its applied membership interval
on demand; absence of a materialized veto is never proof of active membership. Coalesce
duplicate refs. Local archives and the append-only op log retain originals. Re-anchoring
never sheds a live dependency to meet a budget.

The bounded publication unit is **one device's immutable `(state, limit)` pair** in its
`key.sealed`. Count its state tree and the exact register version it pins together: at most
16,384 rows (path rows included), 8 MiB of canonical rows and 4 KiB per serialized node.
A cold verification may read at most 32 MiB and 32,768 distinct objects, including the
pointers, nodes, signed statements, roots, branch and version evidence required for that
snapshot. Deduplicate by verified object identity; include every external reference actually
needed. Row totals alone do not bound verification. Before checkpoint publication the writer
measures the full cold proof for those exact digests. In one transaction the server compares
`limit` to the applied register, checks both trees' row and canonical-byte totals, and applies
the checkpoint or returns `conflict`. A racing register change requires recomputing the pair.
A standalone register update uses its own CAS and the same limits with empty state. It does
not republish another device's checkpoint. Only the pinned snapshot has the writer's cold-fit
guarantee; application of newer restrictions is a separate requirement for using L2.

For one cold space import, charge the pinned pair **and** any newer register, comparison
path and evidence against a single budget, including when candidate checkpoints from several
devices must be resolved. Check sizes before fetching or accepting the next object; following
a pointer or retrying a page within the import never resets the counters. If the combination
would exceed a bound, keep the last complete state, hold, repair and offer the incomplete-keys
Ask. Never use the old snapshot alone to bypass the newer register. A surviving writer can
republish a compact checkpoint against the current version. One inserted/deleted row rewrites at most 96 nodes (384 KiB), independent of the
number of previous checkpoints. A many-row update pays once per changed path; account
log size over its lifetime still grows with accepted changes. No historical op is erased.
The server validates new paths using stored aggregates and validated child extrema; a
pointer publication reuses that validation. Devices validate the same bounds independently.

At a limit, first compact eligible rows and advance cut bases that every head and counting
checkpoint has passed. Compaction keeps every effective boundary, meaning every permit or
retirement that an active row, receipt, fork or pending action still uses. If the result
still exceeds its budget, a writer **refuses its own publication**. It retains the last
complete pointer and keeps its journal and its own observation in local use. It never
publishes a truncated cut or a partial head, and it lists the space under the existing
incomplete-keys entry in Sync issues. A reader whose import would exceed the budget stops the
import and keeps the last complete state. It treats what it could not import as unknown
(D-494): it holds the affected writes and offers the incomplete-keys Ask on the current held
epoch. Nothing is dropped silently, and a bound never makes a key change due.
A person may use the displayed current roster subject to the ordinary promotion, exposure
and entitlement checks; queue writes whose checks still need missing evidence and request
a fresh member admission or replacement epoch. A current-only Ask can remain local when
a checkpoint cannot fit. Other devices must verify their own anchor. Exercise cap, one
over and retry across a crash in the E5 performance gate (SPEC §9).

A device's head and its account's counting checkpoints:

- with no head, it starts by L2 when every reduced non-null counting checkpoint for S lies on one
  exact parent chain (each an ancestor or a descendant of each other), at the furthest; otherwise it
  lists "Your devices disagree about this chat's keys" in Sync issues and asks;
- with a head, it moves forward to a reduced counting checkpoint further along its own chain (L2),
  and takes one on the other branch of a fork or outside its chain as a conflict to report, never
  a reason to move (L2 picks a branch only while the device has no head on either branch);
- the server's order of a checkpoint and a join decides nothing: a checkpoint from before a
  leave names an epoch the account stopped holding, so the path forward fails L1's holding
  condition and the device asks.

**"Forget this chat's keys on this device"** (Advanced, in the chat's details): the device drops
its head and its accepted set (it keeps the keys it holds, so what it could read stays readable),
writes a null checkpoint under its current applied root (which wins `(root_epoch, op.hlc, op.id)`
over its earlier checkpoints and leaves no active checkpoint), and goes back through link or ask as
a device with no head. It is how a device that took the wrong chain is fixed; there is no `gen` and
no "use this device's copy".

**Catching up after being offline.** A device that comes back with head h, across any number of
epochs and root changes:

1. adopts its own account's newest root (§4.2), then verifies every member account's new roots
   it is shown (§4.7). A signature whose signer's chain it can't verify yet waits; it does not
   fail. Journal each cutoff now, finish the space prefix and freeze as in Sign-out boundary. A shown
   reset bars old-signed automatic links immediately, including during that calculation;
2. scans all live epochs of S branching from h or any ancestor on the device's chain (to catch any
   two verifying successors of an ancestor as well as forks after h), reads live epochs after h
   in `after` order, and links them (L1), opening each wrap to its account and accepting each it
   holds; then moves to its account's furthest counting checkpoint on its chain if that is further
   (L2, never switching away from a branch head is already on);
3. stops at the first step that fails. A missing record: it repairs (digest repair, SYNC §4)
   and, if a full sync doesn't bring it, lists "This chat's keys are incomplete on this device"
   and offers the ask. For competing children apply Forks first to the whole group. Only an
   unresolved step on the selected path that fails authority stops sealing and goes to Ask;
4. (before pushing or resealing space outbox ops) writes the successors now due on its head (a
   `revoke` or `leave` it learned), each alone if it may write epochs there — skipping the 0–30 s
   random wait whenever `pending_seal` or held outbox ops wait — waits for `applied` and adopts
   it (a non-writing guest follows the request, warned Ask or fresh-key path above);
5. Apply **Current write decision**, even if steps 2–4 made no change. While held, keep
   `pending_seal` and the outbox intact. When allowed, reseal from plaintext under the
   resulting head and push (§8.2), files included (`Files`, below).

It reads every message sealed under an epoch it holds; messages under epochs its account didn't
hold stay locked ("Can't be read yet") for good, which is correct.

**DMs.** Holders are capped to `{A, B}` (the DM's two accounts — after one leaves via
`space.leave`, a `leave` successor drops it and H holds only the remaining account) whatever a
grant or `members` says. Epoch 1 (`start`, D-491) is due once both accounts are sealed (this
device holds a verified current exchange key of the other) and the DM has no epoch:

- The DM's **creating account** is the author of its `space.create` (the server's
  `owner_account_id`). A `POST /spaces {kind: "dm"}` answered with an existing DM (`existing_dm`:
  the same id and no ops) makes the caller no creator of it. The pending start belongs to the
  creating account: any of its devices writes epoch 1 from `keys::due` (after the 0–30 s wait, or
  at once when writes wait), so it is not lost with the device that created the DM.
- Persist `known_plain` for this account and DM id when this device actually presented the
  established chat as plain or used it to send/receive an accepted plain message while plain
  operation was allowed (§9.2). Require positive evidence at that time: the device's own
  account was known unsealed, or completed peer setup-state sync explicitly reported the
  peer unsealed. A migrated local conversation with evidence of that prior plain use qualifies.
  A newly discovered id, a cache miss, an unfinished lookup or pending fingerprint/reset
  verification never sets the bit. Keep it across restart; do not copy it from another device
  or infer it retrospectively from missing keys. Re-evaluate on verified setup: either side
  with this bit queues the automatic start and accepts the winner by L4, with no prompt.

- Both sides may race. The server applies the first epoch 1 and refuses the other `conflict`
  (refuse, don't merge: D-320); the loser forgets its key and takes the winner by L4. Every
  device that may write epoch 1 accepts the applied one by L4, so both sides converge on it.
- Any other device asks "@x started a chat with you": a DM it first saw after both accounts were
  sealed, created by the other account (Hydrogen finding 7 stays closed for new DMs). A device
  of the other account whose person opens the same DM (`existing_dm`) takes epoch 1 by L4 if it holds its key.
  If both people lost every key, `existing_dm` opens the existing chat and offers **Start new chat keys**
  there under D-497. It grants neither a second `start` nor consent to the restart.

There are no joins in
a DM. Apart from the confirmed `restart`, its live successors are `revoke` (a current holder's revoking change, `members` = `{A, B} ∩
participants`) and `leave` (if one side runs `space.leave`, written by the remaining present
account with `members` naming only itself).

**Internal spaces** (open point 5: the default stays). An internal space that has never had a
guest has no epochs and seals under the owning account's `P` (§2.1, stage 1). When the owner's
person first gives a guest `view` on one of its channels (D-047), `channel.set_permission` lands
first, and the owner's device then writes epoch 1 (`start`, members: the owner account and the
active guests); if that device stops in between, `keys::due` on the owner's other devices creates
`start` whenever an internal space has an active guest and no epoch yet (meanwhile, no owner
device seals new messages under `P`: they wait in `pending_seal`; if the guest's `view` is
removed before any `start` is applied, no epoch is due any more and they are released and sealed
under `P` again). Subsequent guests align with
**D-454** (`ACCESS.md` §2.7, §4.4): a later guest given `view` without channel account-override
`history` gets a `join` successor aligning with its `let_in_at` floor (no prior epochs needed),
and a later guest given `view` with channel account-override `history` (or granted `history` on
that channel account override later) receives prior guest-era epochs `E1..` from the owner
(`rule 4`, or a `join` successor first if keyless). A guest that loses its last `view` is a
`leave` written by the owner. From the first epoch the whole internal space seals under its epochs,
not `P`; what was written before the first guest stays under `P`, which no guest can open: stage 4
leaves it there for good, and the owner forwards or quotes what a guest should see (D-513, §9.4;
point 27). In an internal space only the owner
account's signatures count for `key.space_epoch` and account-addressed `key.space_grant`:
non-owner guests are exempt from writing `revoke` (or `leave`/`join`) successors (the owner
writes them); the owner's devices accept epoch 1 by L3 or L2, and a guest's device asks
("@owner added you to #channel"). A guest holds the key of the whole internal space, and the
operator can hand it the other channels' ciphertext (§1.1). The same holds for a guest of a
shared space (D-492): it holds the whole space's key, past and future epochs alike, though in a
shared space only signatures by accounts tagged `member` count for making holders (`role`,
§4.8).

**Start new chat keys (D-495, D-497).** After §5.9 Start over, or when this account was left
without the current key, finish full sync and exact-reference repair. If an authorized member
can supply the current key, use ordinary recovery or Give keys. In an already sealed chat, the
action is eligible only when **no present member can still open the current live epoch's
secret**: no exchange key on any present member's current root chain since that account's
latest applied `reset` (since its first root if it never reset) was given that secret, by a
roster wrap or a detached grant, so no member can give it back (the server checks the same
condition; stage 3 amendment, E0e r2, needs two-family review). An ordinary root change
(`signout`, `code`, `token`, `recovery` and, from stage 4, `friends`; E0e r10) keeps the earlier exchange keys reachable through
`prev`, so it never makes a chat eligible; only a reset, which starts the chain again, can. A
present member with no applied root (never set up, or left keyless by Seal now) holds nothing
and does not block it. A member whose roots or wraps this device has not fully synced makes the
action wait for repair: it is never offered on a guess (D-494). Offer it in the same space to
the following people:

- Internal space: only its owner may start. A guest holding the old key can still read
  earlier messages but cannot grant the key back.
- Shared space: any present member may start (the owner, or another account tagged `member`,
  D-492). Before proposing, the starter accepts each other present member's reset (§4.7) where
  it has one and verifies its current exchange key; a present member with no applied root is
  listed and gets no wrap. Active guests may still hold the old key.
  They get the same choices as guests in an internal space.
- DM: when both present participants have lost every key and started over, either may start,
  regardless of who created the DM. The starter must accept the other person's reset and
  verify their current exchange key before proposing the two-account roster.
- DM with one present participant (D-505; stage 3 amendment, E0e r3, needs two-family review):
  when the other person has left the DM (their `space.leave` is applied and they have not come
  back) and the one still in it has lost every key and started over (before or after the
  leave), that one may start new chat keys for themselves alone, regardless of who created the
  DM. Eligibility is the same condition over the one present participant, and the server checks
  exactly it (E0e r4): it has an applied `reset`, and no exchange key on its current root chain
  since its latest applied `reset` was given the current secret, by a roster wrap or a detached
  grant. When the reset happened beside the current epoch does not matter: the current epoch
  may have been written after it, for example the `revoke` successor the other person's device
  wrote on learning of the reset, listing the remaining person with no wrap, before they left
  (§4.4 Retired wraps). A remaining person who never reset is not offered it (the owner's
  answer covers one who lost every key); they start over first (§5.9). The person who left does not count
  for it, even if their keys still open the current secret (their `leave` successor may never
  have been written, since the remaining person lost the keys that would write it): they are
  not present, so they can neither give the key back nor receive the new one. Their leave must
  be positively known: while this device has not synced the DM's participation (an applied
  `space.leave` and nothing after it from that account), nothing is offered (D-494). While both
  people are present, only the two-person case above applies.

Show the chat, the starter's fingerprint, and every current participant and role.
Beside each other participant, show whether their fingerprint was compared. On a device
that has started over, each is a first contact. Show “Not compared” until the person compares
that account's 60-digit fingerprint in person at the same epoch (§4.7). Offer that comparison
before confirmation. If an account has no verified exchange key, show that it gets no wrap.
Require the starter to confirm both who will receive the new keys (including every current
guest) and that they have lost access to earlier encrypted messages ("Messages already
encrypted stay readable only to people who still hold the old keys. Earlier messages that were
never encrypted will be sealed with the new keys.", D-501; these strings, the one-person DM's
string below and the other participants' Ask, don't name an older backup's restored plain copies, which
cross too, D-510; D-518: the shown text stays as is; the rule covers restored plain copies). If the starter's role allows
changing channel access, it can first remove a guest it does not recognise (an ordinary
permission change). In a DM with one present participant (D-505), the screen shows the chat,
the starter's fingerprint and the person who left, with no comparison, and the starter confirms
"@b left this conversation. The new keys will be for you alone: @b won't get them, and if @b
comes back, you will need to give them keys. Messages already encrypted stay readable only to
people who still hold the old keys. Earlier messages that were never encrypted will be sealed
with the new keys." Incomplete participation data waits for repair. Never queue this
action from `keys::due`. Persist the confirmation and exact signed proposal before sending.
Generate a fresh secret, list the confirmed roster as chosen admissions and wrap only to
verified current keys.

Use `key.space_epoch(reason=restart)` under the starter's current signing root (on the adopted
reset chain if it reset). `after` and `parent` bind the exact applied live record being replaced for CAS
only; its secret and signer confer no authority here. The signed `segment` is the new kid at
restart, null on the original chain, and inherited unchanged on each later epoch and on each
`key.history` (§9.4). A pre-restart history range cannot be assigned to the new segment, with
one exception (stage 3 amendment D-501, needs two-family review; widened by D-510 and D-514,
E0e r12): a history key of the new segment may seal a message that is **plain on the server**
when it is sealed. That is a message that was never encrypted, or an older backup's restored
plain copy of one that was sealed before the restart, while no device of its author has
re-sent its sealed copy (a restoring seal; whichever lands first stays, D-514). The rule keeps
old secrets, text readable only under old keys and old authority from crossing a restart; a
plain copy carries none of these. The operator already holds its text and serves it plain to
entitled participants, so sealing it gives nobody a key or text they could not already get,
and entitlement floors still apply. A message whose stored copy is sealed (under a space
epoch, a history key or `P`) stays on its own side. The
server checks the starter's current root/term and eligibility in one transaction. For a
space, verify that the starter is a present member (the stable owner in an internal space),
that no exchange key on any present member's current root chain since its latest applied
`reset` (or its first root) was given the parent secret, by the parent's `grants` or by a
detached grant, that `grants` holds a wrap to the starter's current exchange key, and the
complete current roster and roles. For a DM verify the two present accounts,
an applied reset for each, and a wrap to each current exchange key. Both resets must supersede
any exchange key given the parent secret for that account, including by a detached grant,
and at least one reset must follow the parent. For a DM with one present participant (D-505)
verify that the starter is the DM's only present account (the other account's `space.leave`
applied, with no participation of it since), `members` is exactly `[[starter, member]]`, the
starter has an applied reset and no exchange key on its current root chain since its latest
applied reset was given the parent secret (by the parent's `grants` or a detached grant),
the device's condition word for word, with no order between that reset and the parent (E0e
r4: the parent may be a `revoke` successor written after the reset with the starter
unwrapped), and `grants` is one wrap, to the starter's current exchange key; the departed
account's keys are not checked. In every case require all sources `admit`, a
fresh kid, next epoch and exact current parent. The applied restart wraps to its starter's
current key, so a second restart on its segment is refused until the eligibility holds again:
an ordinary root change of the starter keeps that key on its chain, and only a later reset
puts it behind the chain's new start.
Ordinary epochs cannot change segment. Retry the same op id after a lost reply;
a competing proposal gets `conflict`. Inspect the applied winner; a different restart
requires its own warned Ask. Never replay an earlier audience confirmation on a changed parent.

The confirming device anchors only its exact applied proposal (record its confirmation as
`Ask` in the holder receipt). Every other device, including another of the starter's, checks
the signed restart against the starter's accepted root chain (its reset chain if it reset) and
the eligibility and roster at that restart (a present member in a shared space, the stable
owner in an internal space, either of the two accounts in a DM, the one present account in a
DM the other left). It verifies its own key
for the offered epoch and shows the starter, fingerprint, roster and “New messages will use
new keys. Messages already encrypted still need their old keys. Earlier messages that were
never encrypted can be sealed with the new keys.” (D-501). Each other participant (guest, member
or DM peer) must accept the starter's reset (§4.7) if it reset, and separately open this warned Ask.
A present member's device that still holds the parent secret refutes the eligibility on its own
evidence: it shows the restart in Sync issues and keeps its head. It joins the new segment
only by opening the same warned Ask: from that Sync issue when the restart already wraps to its
current exchange key, otherwise after a member gives it keys (Give keys, Left out).
Declining either keeps new writes queued and old held keys readable. After a one-person DM
restart (D-505), a person who left and comes back is a new admission (§4.4, a leave/rejoin gap)
with no claim on the new segment: they get it only when the remaining person's device gives
it under the ordinary rules, and their device then accepts the starter's reset and opens the
same warned Ask; their own old keys still open what they opened before. Their device never
refutes the restart, because they were not present when it applied. Record the exact accepted
restart ref locally; a peer checkpoint, L1, ordinary Ask or later descendant cannot skip this
choice. If the restart is withheld, fetch by segment kid and verify the exact ancestry from
the offered epoch to that statement or hold. After consent, apply ordinary checks inside the
new segment, regenerate space card wraps for it, and use the current write decision before
sending queued messages. Retain old ciphertext and held keys for reading. No ancestor opening,
historical regrant, cross-segment key wrap or automatic resealing of history carries old
secrets, or anything whose stored copy is sealed under them or under the old `P`, across this
boundary. The one thing that crosses is a message plain on the server, sealed under a history
key of the new segment (§9.4 *Before a restart*): one never encrypted (D-501), or an older
backup's restored plain copy of one sealed before the restart that its author's devices have
not re-sealed first (D-510, D-514). No guest gains authority to sign.

**Space card keys** are stage 2's (§4.5): each participant account's `CK(A, s, m)` is wrapped under
the space's **current** live epoch by a key-addressed `key.space_grant` (`to: "key:<epoch kid>"`)
its own device writes once it accepts that epoch. A starts a new `card:<space id>` epoch
`CK(A, s, m+1)` on every own root change and whenever an applied space successor has `reason`
`leave` or `revoke` OR (regardless of `reason`) omits any holder of an epoch under which
`CK(A, s, m)` was wrapped or raises any holder's wrap root (§4.5). While a `leave` or `revoke`
successor is due on `head` (or A's root rotated with a space `revoke` due), A stops sealing space
cards (`card.set {space_id}` waits) and never wraps a root-rotated `CK(A, s, m+1)` under an epoch
with a due `revoke`, waiting until the new space epoch is applied and wrapped before resealing its
cards there. A pure addition (`join` keeping every prior holder with unchanged roots) needs only
a new wrap of `CK(A, s, m)` under that new live epoch.

**Files.** A message's attachments are sealed under the message's own rule (the epoch, or `P`
for an aside or members-only message), with the file key `F` inside the attachment's sealed
fields and the blob under keys derived from `F` (§3.6). The device seals the attachment under
the epoch it will seal the message under. If a message (`message.send` or a queued `message.edit`)
is refused `stale_key`, the device makes each attachment anew (new id, new `F`, the blob
encrypted and uploaded again) under the new epoch and writes or reseals the message (or
`message.edit`) from plaintext with the new attachment ids so its bound `attachments` AD (§3.3)
matches: `F` is never reused across epochs, since
the first attachment record was already stored and delivered to the old epoch's holders. A
quote or forward into another space seals its copied attachment fields at the destination
(§3.3); the blob and `F` stay the same, so the destination's holders can open it, which is what
copying means. The server's blob access rule is unchanged and still decides who can fetch a
blob.

**Left out.** A device of account Y that holds h, whose account the server shows as a participant,
and that sees an applied successor of h that doesn't list Y (and knows no leave of Y), shows "You
don't have this chat's newest keys. Ask a member to give them to you" and lists it in Sync
issues. Holder devices mark, in the member list (or guest list), a participant that is not in H
of the current epoch (as each computes it now), "Can't read new messages", and a person allowed
to grant there — the owner in an internal space, or a member whose role has `invite` in a shared
space (the server's rule, used here only to decide where the control is shown) — can choose
"Give keys" (point 28): after a screen naming the account and whether its fingerprint was compared,
the device signs and pushes a grant of the current epoch (persisting that "Give keys" intent
locally across restarts and concurrent epochs until the recipient holds the current epoch on this
device or leaves the space, rule 5). No device re-adds anyone on its own: it
can't tell a writer who didn't count a grant from one who saw a removal the device hasn't.

**What the server learns.** Plain (§1.2, §7): the roster roles, admission and membership references, the exact authority records an account checkpointed or restricted, who holds which epoch and when; why each epoch
started (`reason`); who granted whom; which public evidence a guest disputes and which applied head a member confirms; which device of an account accepted which epoch, and when
it forgot one (the checkpoints are per device; point 29); the number of epochs. Not the keys,
and nothing they seal.

**What the server can withhold, and what a device does.**

| Withheld | Effect | The device |
| --- | --- | --- |
| an epoch record on the `after` chain | the device can't link past it | keeps its head, reads what it holds, can't write (the server refuses its stale head); repair, then "keys are incomplete" and the ask |
| the wrap or grant to this account | the epoch stays locked | "Waiting for a member's device to share this chat's keys"; any holder serves it (rule 3) |
| a grant to another account | a detached admission never seen or referenced here cannot be served; a known row with missing proof is unresolved | preserve the known row unwrapped on an independently due successor and repair. A missing projection entry proves no leave. A participant whose only detached admission was never visible can report Left out. |
| the account's checkpoints, or a root's carry | a new device has no starting point | it asks |
| a leave, or a member's revoking root | the device keeps the removed member or the signed-out key | freshness: it seals for them until shown (§1.3) |
| the newest epochs and the server's refusal | the device seals under an older epoch it accepts | freshness: a removed member with the operator reads it (§1.3) |

Detection is limited to what a device can see: a gap in the chain, a successor that leaves its
account out, a wrap that names it and fails to open (`open_failed`: "This chat's keys don't check
out"), two successors of one epoch, checkpoints on two chains, and `stale_key` refusals it can't
resolve by linking. Each goes to Sync issues; none makes a device widen anything, move its head
backwards, or grant on its own. A device shown an older state that it cannot tell is older acts
on it (the freshness limit, §1.1).

**Entitlement (D-160, D-454/Q54).** The space secret spans channels. Evaluate only current
access paths. A present member contributes its current membership's `joined_at` (unbounded
with space-level history). Each active channel account override allowing view contributes its
`let_in_at` (unbounded if that override allows history), even if the guest has since joined.
Take the earliest applicable floor; no applicable path means no grant. A guest admitted at G
who joins at J > G keeps G. A member admitted at J who gets an override at G > J and then
leaves keeps only G. Clearing the override removes that path. Rejoining never revives the old
membership's floor. Compare the live epoch's **applied time** with that floor (inclusive);
no-floor history covers all otherwise applicable epochs. An epoch already in force before
the floor is unavailable even if some messages in it arrived afterwards. Those intervening messages stay
“Can't be read yet”; the joiner can read new messages from its fresh epoch onward.
For a stage 4 history key (`key.history`, §9.4) use its entire received-time range in
`covers`. Eligibility for just the end of that range cannot release its key. Internal pre-guest
history stays under the owner's `P` (D-513).

**Nested older keys.** A key-addressed older-space-key wrap is an edge T → O, where O is
an earlier live epoch on T's parent chain. The server and clients require T and O to share the
same signed segment (§4.4 Start new chat keys). A history key is never O: it is not an epoch and
is never key-addressed (§4.8, §9.4; E0e r12).
For an account Y receiving T require entitlement to T and
to *every* space epoch reachable from T by applied edges. For a new edge check every account
that can obtain its source (roster/issued account wraps and paths from granted outer epochs)
against every newly reachable older epoch. Re-evaluate for each later admission or wrap of
an outer epoch, including Give keys, replacement wraps and embedded roster wraps. Apply the
edge or recipient only with these checks, in one serialized transaction over the same graph;
racing edge and recipient writes cannot both pass obsolete checks. Reject `forbidden` on any
ineligible epoch or cyclic/cross-space path. Card-key wraps are terminal and never yield space
epochs. The server can refuse using plain ids; the grant writer also checks the verified graph
it knows. A person cannot take an already delivered secret back.

**Application and refusal.** §4.8 specifies checks for the epoch, grant and account records.
Only an eligible writer at its current applied root may sign a live record. Compare the exact
parent and membership terms, allocate one fresh kid and at most one live child of each parent.
Serialize current-participant, recipient-key, retirement and nested entitlement checks with
application. Refuse stale keys (`stale_key`), unauthorized disclosures (`forbidden`), and
concurrent epoch or register versions (`conflict`). Treat malformed records as `bad_input`.
A refused write confers no authority. Devices verify independently.

**The version gate.** From a space's first `key.space_epoch` the server adds `seal3` (a build
that makes and checks this section's records) to the space's needs, and from an account's first
checkpoint or boundary register to `account.needs` (§9.1): a build without it is refused `upgrade_required` there
and sent no sealed op of that space, so an older build can't write a root change whose carry
leaves the checkpoints out, or seal into a space it can't follow. Before E5 no build writes a
space epoch: shared spaces and DMs stay plain and internal spaces stay under `P`.

**What is left.** Stated in §1.1 and §1.3: a holder can give its keys to anyone; a guest of any
one channel holds the whole space's key, internal (D-477) or shared (D-492); the lists at a
chat's first sealing are the server's; any device can be shown a chat as an ask from an account
the operator made, which the person sees named; a device shown an older state of a chat seals
for whoever that state lists, and a removed member or a signed-out device with the operator can
give it a false continuation from an epoch it held (signed on the epoch current at a sign-out,
until the device verifies the revoking change); B's old-root grant of the epoch current at its frozen cut is
excluded from that observation when B signs a device out. An earlier
exact admission already vouched for can survive a later sign-out. A person can explicitly
accept the displayed roster of a new anchor. Neither act vouches for earlier grants on a
history the device cannot verify. Accepting a reset allows per-epoch historical regrants under
rule 3, so comparing fingerprints after a reset matters more than at first contact.
At **Start new chat keys** every peer is a first contact for the reset device. If the operator
substitutes a guest's or DM peer's key and the starter confirms without comparing that
fingerprint, the operator can open messages sealed under the new key. Nor can a reset
device verify the server's member and guest lists: the operator can hide a present member
(whose device refutes the restart and waits for Give keys) or add its own guest (shown “Not
compared” like every other guest; the starter can remove it before confirming).
A device relies on the reported DM creator and setup state. The operator can misreport the
creator, or present the chat as plain to a device that genuinely displays or uses it. A
missing or pending peer key alone cannot establish that observation
(D-491: nothing the person writes there reaches anyone the DM doesn't name); a device left out by a writer who didn't count its grant,
or whose holding rested on a key its granter has since signed out (Two authorities), reads no
new messages until a person gives it keys.
The operator can deliver B's revoking root before an already applied E41. A device that
freezes E40 then refuses B's grant of E40. If that grant was Y's only admission carried
into E41 and Y received its key, the device can drop Y on `revoke`. Y loses access to new
messages until a member uses Give keys. Previously held keys remain readable.

**Test vectors to come** (`fixtures/keys/`, E5; each with the decision it checks):

- `space_link.json` (D-470, D-473, D-492): link over an unheld middle key using exact
  statements; refuse a mismatched parent or signature below floor. Accept a chain of grants in
  reverse delivery order, reject an unseeded cycle. A withheld grant referenced by a successor
  cannot turn its row into an invite. Alter a wrap, role or source under the same kid: L2
  refuses the substitution. Test a DM leave to A alone and an internal guest signing a successor.
  `shared_guest_grant_not_counted`: G has only ever been a guest, holds the key and signs
  an admission for X. Even if delivered as applied, X never enters H and cannot sign.
  Member B leaves but retains guest view: refuse B's new grant even before the fresh epoch;
  the signed guest successor keeps B reading. B returns via a guest-only grant: its old tag
  cannot sign. Deliver a previously unseen member grant for its retired term: still refused. A genuine fresh member admission by grant permits B to sign. A non-counting
  successor claiming to promote B and a stale member rewrap both fail. After B has a new
  legitimate member admission under the same signing root, replay a grant B signed in its
  retired author term: reject it. A fresh grant signed with the new by_term can count.

- `space_ask.json` `forced_ask_guest_promotion`: with a known guest G, withhold a
  predecessor and offer G's signed roster promoting itself under an invented term. Show
  the blocked promotion; opening never lets G's grant count. Repeat with a fresh chosen
  admission by an independently counting member: only that admission supplies the new role.
  A first-join Ask without a head still shows the initial roster.
  `ask_keeps_member_admitted_holder` (r6 review R2): D has head E37. Member C writes E38 (a
  `keep` step) and E39, which admits Y with `admit`. A writes E40, which keeps Y and wraps to
  Y. The operator withholds E38 from D only. After a full sync D offers the incomplete-keys
  Ask at E40. C is a known current member on E37, so Y is accepted and shown as a holder.
  Opening the Ask writes no `revoke`, and Y stays. Repeat with E39 withheld instead: A, the
  E40 signer, is a known current member, so Y is still accepted. Repeat with E39 signed by
  guest G as Y's sole admission: that exact source is refuted. A's signed `keep` cannot
  override it; the E40 wrap to Y makes `revoke` due. With an independent counting admission
  for Y's same term, Y stays. With both E39 and the E40 wrap missing (an unwrapped signed
  listing), Y is unknown and an unrelated successor carries the listing unwrapped. Repeat with B's old-root E39 signed below a verified r:
  Y is accepted when D's present cut permits E39, and refused when the cut leaves it out.
  `forced_ask_guest_promotion` still refuses G's self-promotion, including when a known
  current member's epoch keeps G listed as a member.

- `space_link.json` fork cases (D-470): from the parent, one counting child and one revoked
  child advance to the counting child; on it, repeated non-counting siblings only report.
  With no head require L2 or Ask. An honest restore gives two counting children: hold and
  ask, or use unambiguous L2 before taking either branch. Once on one branch an opposite
  checkpoint reports a conflict. Persist a choice, receive a third counting child, then a
  fourth revoked one: stay on the chosen branch. When the choice later loses authority,
  hold writes; show both eligible siblings and the held, verifiable applied branch for explicit selection. Repeated siblings do not prompt again. Forget resets the choice.

- `space_link.json` `stale_recipient_key` (D-474 r2): a writer one root behind on B addresses B's
  wrap of E2 to B's older exchange key: the server refuses `stale_key`, the writer verifies B's
  newer root and writes E2 again; the first E2 shown anyway (the operator): another member's
  device accepts it on its own wrap, takes B's floor from the older key, and with B's newer root
  revoking and verified finds a `revoke` successor due; a device whose own wrap is to its own
  account's older key opens it and, that root being below its own newest revoking root, finds a
  `revoke` due.
- `space_ask.json` (D-470): each ask case and its text; the signer shown when the joiner is
  reached by a grant from another holder; the revoking-change warning; nothing opened or sealed
  before opening; L4 (requiring a signature at or above the raw revocation threshold) for a device of the DM's creating
  account and for a device that knew the DM as a plain chat, while a device of the other account
  that first saw a new DM after both were sealed asks ("@x started a chat with you").
  From the r3 review F (D-491): `dm_start_creator_device_lost`: A1 creates a DM with sealed B and
  stops before pushing `start`; A2's `keys::due` writes epoch 1, B's device asks;
  `dm_existing_plain_autoseal`: a plain DM between A and B; B sets up encryption; a device of
  each side that knew it plain writes epoch 1, the server applies A's and refuses B's
  `conflict`, B's device takes A's by L4, no prompt, no freeze; `dm_existing_dm_call`: B calls
  `POST /spaces {kind: "dm"}` on A's new DM, gets the same id with no ops, writes no epoch 1
  (not the creator, never knew it plain), and takes A's epoch 1 by L4.
  A non-creator discovers an unopened new DM, sees the peer key pending, restarts, then verifies
  it: no start, no L4, ordinary Ask. Repeat with a presented established plain chat whose peer
  was explicitly unsealed; after restart and verified setup it automatically starts.
- `space_checkpoint.json` (D-472): per `(scope, device)` reduction first, to the single greatest
  MAC-verifying op by `(root_epoch, op.hlc, op.id)` (higher `root_epoch` beats higher `op.hlc` on
  an older root), then the counting test on that winner, the entry inactive if the winner has
  `epoch: null` or does not count (D-472 r4);
  `key.sealed.root` must be the current applied root (`stale_key` otherwise); `keys::due` writes a
  checkpoint under the current root when `head` is accepted and this device lacks a counting one;
  on one chain the furthest taken; two chains an ask; a checkpoint under an older root counted
  only through the carry with its digest; one by a revoked device, and one written under the old
  root after the rotation, not counted; Forget then link or ask;
  `forget_races_root_carry` (r3 review D): D1 has `cp1 → E2′` under r1; D2 builds r2's carry
  naming `cp1`; D1 runs Forget and the server applies `cp_null` under r1 before r2's batch; under
  r2, `cp_null` is the reduced winner and does not count, so D1's entry is inactive and `cp1` is
  never taken again (no device of the account starts on E2′ by L2); D1's `keys::due` writes a
  null checkpoint under r2.
- `space_race.json` (D-471): two successors of one epoch, the loser following the winner and
  writing a `join` again on top, a `leave` again only if still due, nothing for a `start`; no
  dependent before `applied`; messages before the first epoch from `pending_seal`. From the
  review (D-471 r2): `join_wins_leave_loses`: D1's `leave` excluding B and D2's `join` of B
  without `history` race, D2 wins, D1 follows it and writes nothing (B is present and a holder);
  `leave_wins_join_loses`: the reverse, D2 writes its `join` again on the winner;
  `rejoin_in_flight`: B is invited again with `history` while D1's `leave` excluding only B waits,
  the server refuses it `conflict`, D1 recomputes and writes nothing; `rejoin_in_flight_two`:
  D1's `leave` excludes B and an absent X and is applied after B's rejoin, so B is left out; if B
  was invited with `history`, the inviting device grants B the new epoch (rule 1), and if B was
  invited without `history`, the inviting device writes a `join` successor on top of D1's `leave`
  rather than granting D1's epoch; `leave_terminates`: B leaves, rejoins and
  leaves again during three races, each device writing at most one successor per epoch it
  follows and the chain ending with B excluded.
- `space_due.json` (D-474): rules 1 to 5; a server-written join with no holder action giving
  nothing; `reset_regrant_requires_counting_wrap` (r3 review E): M's only wrap of `E_k` is a grant
  signed below B's revoking root and absent from the eligible cut; M resets and A's person accepts it; no device
  re-grants `E_k` to M's new key, while an epoch whose `grants` entry or counting grant M held is
  re-granted; `regrant_key_smuggle_refused` (r3 review J): a key-addressed grant under T wraps
  epoch E2; Give keys then grants T to Y, who has no `history` and joined after E2: the server
  refuses it `forbidden`; `entitlement_by_applied_time` (r3 review K): a guest with two `view`
  overrides is entitled from the earlier `let_in_at`, one override with `history` gives every
  epoch, the epoch in force at its `let_in_at` is not granted, a message sealed in the window
  before the `join` successor applies stays "Can't be read yet" for it, and `view` on a second
  channel for an existing guest writes no `join`; a keyless joiner served by another holder once its key verifies; `history` intent and
  "Give keys" intent (rule 5) kept across restarts and concurrent epochs until held or left. The
  sign-out cases are expanded below. Also exercise the following cases:
  - `guest_writer_disagree`: only G excludes B's E38 grant of Y; E40 wraps to Y and a
    later E41 keeps Y. On the successor or timeout, G requests review. Members keep Y.
    Their signed E41 reply alone releases nothing; decline stays queued. Opening the warned
    Ask on E41 releases G's writes without promoting anyone or overriding E42. Replay the
    reply for another head, changed evidence or a guest signer: refuse. Repeat when only
    G saw a refused wrap to a retired exchange key: forward the signed record, rotate to
    a fresh kid, reject any Ask on the exposed kid. Withhold the request: exercise direct
    sharing and the member's explicit replacement. After the receipt, a successor that keeps
    Y unchanged needs no new request. A successor that changes Y's role or term, or new
    negative evidence about Y, needs one (r6 review N3).
  - `outsider_wrap_ignored`: an unrelated verifying account binds a garbage wrap first to
    an old and then a newer recipient key. Neither exposure nor floor moves. Repeat with a
    signer independently established as a holder for that epoch: its qualifying wrap counts
    for exposure/floor even if its admission of the recipient fails.
  - Current T reached B's old key; an applied T wrap to B's reset key and the reset arrive in
    either order. T stays retired across restart and the raised signing floor. Only fresh U
    releases writes. Of three older epochs, regrant one with an authorized pre-reset wrap;
    refuse one with only a wrap whose admission fails the boundary check and one where B was merely listed without valid authority.
  - T → M → O: Y is entitled to T and M only. Reject both a later grant of T to Y and insertion
    of the final edge while Y holds T; serialize both race orders. Admit all three when Y has
    applicable history. A terminal card wrap creates no extra space entitlement.
  - Split on D-454 in both directions. For G < J a guest joining keeps G; for J < G a leaving
    member with a surviving override loses [J,G). Check exact equality at G, removal of the
    last override and history on an active override. Existing local keys remain readable.
- `space_boundary.json` (D-472, D-483, D-490):
  - B admitted C and D in E2/E3, A advanced to E40, B signs out. An online device and one
    offline since E3 link the verified batch and keep all four. Exclude B's grant of E40 to X.
    B's grant of E2 to Y accepted before freeze survives for historical regrant. The identical
    grant first delivered after freeze does not, even with the same E40 head, unless an
    eligible own-device observation permits it and it lies inside this device's own prefix
    through its own cutoff.
  - `r_first_grant_on_later_page`: D1 validates B's E38 admission of Y, E39 citing the
    grant, then E40 keeping Y. D2 last held E37. Deliver r first to D2, crash, then deliver
    the E38 grant on a later page inside its journaled cutoff. Neither partial sync nor a
    missing grant page publishes a veto. Both orders of register publication keep Y on both
    devices; no revoke or Give keys. Repeat with a missing B-signed E25 predecessor,
    restored during repair, and with a shorter compatible frozen path on D2. Delay a new
    grant past both cutoffs: neither observation permits it. Backdate it into a repair
    page after the observation digest was journaled: digest mismatch, no attestation.
  - `late_device_cannot_readmit` (r6 review R1): S has head E40. B signs out with root r. A's
    phone D1 learns r at cutoff S1 and publishes its cut. The operator hides r from A's
    tablet D2 and offers it E41, signed by B's stolen device under the old root with parent
    E40, which admits attacker X and wraps to B's old key. D2 links E41. The server refuses
    D1's `revoke` successor of E40 as `conflict`. The operator then shows r to D2 at cutoff
    S2 > seq(E41), and D2 publishes a cut that permits B's E41 step. D2's head descends from
    D1's, but E41 lies above D1's own cutoff S1, so D1 does not add the ref. D1 refuses E41
    and holds. Its warned Ask carries the raw signer warning, and X is never listed or
    wrapped in a successor D1 writes. D2 alone follows E41, which is the disclosed per-device
    exposure. Repeat for a device with no cut of its own: its bound is the earliest
    eligible cutoff S1, with the same result. Repeat with the High A sequence: B's E38 grant
    lies inside D2's prefix and below D1's cutoff, and Y is kept on both.
  - `local_head_grant_veto`: phone and tablet both verify the identical B→Y grant of E40
    before their cutoffs. At r the phone freezes E40 and the tablet freezes E41 carrying Y
    solely through that grant. In either publication order the phone refuses the grant, also
    through E41's dependencies or tablet L2. The tablet's positive E41 evidence stays local
    to its decision. Repeat on a headless device using the phone's earliest cutoff: it also
    applies the E40 exclusion. With a journaled but unverifiable local cutoff, hold and repair.
    A fresh authorized Give keys permits Y on its own evidence; the old ref remains refused.
  - `fork_keeps_branch_admission` (r6 review N-M1): before r, B's stolen device signs a
    sibling E39′ at E38 and shows it only to D2. D1 is on the honest E39 → E40, where B's E39
    grant admits Z. Both cuts are verified paths, so the fork is proved and reported. D1 uses
    its own branch's union plus the common prefix and keeps Z. No `revoke` is written. D2's
    E39′ permission never authorizes a step on D1's branch, and E39 never authorizes one on
    D2's. A device with no head below E38 takes neither branch by union. It follows the fork
    rules: a sole counting child, L2, or Ask.
  - `false_term_end`: show M leaving term T then rejoining; block its T signatures
    provisionally. A complete honest sync contains no end op for T: remove the veto and
    recompute M's existing signed admission without a real leave/rejoin. A real matching
    leave still rejects an old-term grant first delivered after a rejoin.
  - `revoked_register_writer`: D3 publishes false term ends and an empty cut for B.
    Revoke D3. Rebuild from D1's own journal, then D2's after it comes online. Even a
    carried MAC or D3's claim to be D1 supplies no testimony. Reproduced genuine leave
    evidence still vetoes; a missing sole witness supplies no historical permission.
  - `missing_cut_holds_not_drops` (r6 review R3, D-494): B's E38 grant admits Y and E40 keeps
    Y. B signs out with root r. A's tablet D2 journals and publishes its cut, which includes
    B's E38 grant. A links a new phone D1, which starts S by L2 from D2's checkpoint. A's
    laptop D3 is stolen and A signs it out from D1, so the register is rebuilt. D2 is
    offline. D1 has no cut for (B, r), so Y's admission is unknown. D1 holds its writes in
    S, writes no `revoke` and keeps Y on its head. After one full repair it offers the
    incomplete-keys Ask, and opening it keeps Y. D2 comes online, re-attests its journal
    before using any carried permission, and D1 confirms Y with no person action. Repeat
    with a server restore after r: the journaled generation no longer matches, so no
    observation is published, Y stays and the writes are held. Repeat with a new device
    after a carry that leaves out S's register. In every case, nothing writes a successor
    without Y, and Y is confirmed once a surviving journal replays. Contrast: a present
    eligible cut that leaves out B's grant of its frozen head H still makes the `revoke` due.
  - `unknown_row_listed_unwrapped` (D-494): while Y is unknown on D1, an unrelated member
    leaves. D1 writes the `leave` successor, lists Y with its existing source and gives Y no
    wrap. A device that validates Y serves Y's first wrap by rule 3. A device whose present
    cut refutes Y keeps Y outside H, and no `revoke` is due there.
  - `projection_gap_during_leave`: E40 names Y and Z. Only Z's last access path has an
    applied end; the repairing projection omits both. The writer retains Y's term/source
    unwrapped and omits Z. An honest server refolds both intervals and applies E41. A
    proposal omitting both gets `conflict`, including on retry against an intervening winner.
    Restore Y's complete evidence: serve Y's wrap after the ordinary admission checks.
  - `first_wrap_after_admitter_leaves`: M links E30, where I's authorized `join` admits J
    without a wrap. I leaves. M links E31 removing I and retaining J's term by `keep`,
    still unwrapped. J's key now verifies. M checks I's authority on E29, the admission in
    E30 and its continuation into E31, then grants J its first E31 wrap. No Give keys or
    further rotation. Repeat with J's term ended or a local cut refusing the admission:
    no first wrap. With only an Ask or imported L2 receipt and no independently known
    current admitter, hold until an eligible admission can be verified. Negative: I instead
    admits J by a detached grant of the current E31 and leaves before J's key verifies. The
    grant is dropped and M issues no first wrap from it; Give keys or a fresh admission by a
    current member is the exit.
  - `unwrapped_keep_is_not_admission`: M cannot resolve Y's source and signs E41 retaining Y
    unwrapped for Z's unrelated leave. D knows M as current but also lacks Y's admission.
    D opens Ask and another device imports its L2: neither can issue Y a first wrap or use
    Y as a signer. A third device positively refutes the sole source; with no exposure on
    E41 no rotation is due. Deliver a separate verified member admission for that term to D:
    only then may D issue the first wrap, after checking entitlement and the exchange key.
  - Forget races a carry. The old head stays inactive. A surviving journal restores its
    cut after writer revocation; a new device with only an Ask cannot invent the missing cut. Concurrent
    boundaries on different branches each apply only on their own branch, plus the common prefix. Unattested additions, missing pages, stale
    CAS and a carry omitting the register never widen it.
  - A register with many cuts survives a head write, a null checkpoint and a root change.
    Exercise a cut over the combined row cap (refused at the writer, journal kept, existing
    Sync issues entry, readers hold and Ask) and one node over 4 KiB (refused). Coalesced refs
    across three devices appear once, with a device set. A long-lived space where B made
    thousands of grants before the oldest head keeps each new cut within the changed scope.
    Replay a head
    checkpoint naming the winning register while supplying only its predecessor: repair once, then show the incomplete-keys Ask. Truncate
    or reorder nodes, substitute another scope, break balance or omit a cut header: refuse. Crash
    between page upload and pointer publication: the previous pointer remains usable.
  - `bounded_checkpoint`: exercise a pinned pair at 16,384 rows, separately reaching the
    32,768-object limit including its pointers and supporting evidence. Change one row, including a delete that
    rebalances ancestors; count uploaded nodes and bytes against SPEC §9. Re-anchor 100
    successive keeps, then revoke an intermediate signer: the dependent current row still
    needs its exact permission. Compact an unused cut; replay the old pointer/grant:
    no permission. At the exact row/byte/import cap accept a complete proof; one over
    gives a person the current Ask, retains the last complete state and exports no partial
    checkpoint. A deep chain of referenced trees cannot bypass the combined import cap.
  - `later_register_exceeds_checkpoint_pair`: A's state costs 20 MiB and B's 2 MiB;
    both checkpoint against a small R0. B publishes R1 costing 15 MiB of disjoint proof
    and checkpoints against it. Row totals fit throughout. B's new pair fits. Importing A
    with mandatory R1 stops before 32 MiB is exceeded and holds/Asks; A+R0 alone cannot
    authorize. A racing checkpoint still naming R0 gets `conflict`; remeasure against R1,
    compact or keep its last complete checkpoint and journal. Reverse commit order: A's
    original pair can apply, then becomes subject to the identical reader bound.
  - Unknown pre-reset statements with identical predecessor kids but conflicting rosters/grants
    never decide authority. Ask shows the exact new roster. Held keys still open old messages.
    A checkpoint with a rejected grant in a row's proof cannot launder it. Ask at E9 cannot
    authorize a regrant at E2.
  - `internal_owner_reset_restart` (D-495): only owner O and guest G. O loses every key;
    G holds the old epoch. After full repair, confirming only the guest list sends nothing.
    O also confirms loss of earlier messages and proposes the restart for both. Lose the apply
    reply and retry: one applied restart. G accepts O's reset but declines the new-key Ask:
    queued writes stay put, including after an L2 offer for a descendant. After opening the
    warned Ask, both can exchange new messages. Only G can read its retained old history.
    Refuse a guest-authored restart, a stale parent, a second restart for the same reset,
    and an older-key edge across the boundary.
  - `shared_sole_member_reset_restart` (D-497): O is the only member. G1 and G2 hold E7
    through channel overrides. After O starts over, neither guest can grant E7 or start the
    restart. O sees “Not compared” for both guests. Comparing G1's fingerprint at the same
    epoch changes only G1's status. O confirms both guests and the loss of earlier messages. G1 accepts O's reset
    and opens the warned Ask, then exchanges new messages with O. G2 accepts the reset only:
    E7 stays readable, and new writes wait for its Ask. Refuse a proposal if another member
    joined before apply. Neither guest acquires signing authority.
  - `dm_both_reset_restart` (D-497): A and B lose every key and start over before either
    rotates. Reopening via `POST /spaces {kind:"dm"}` returns the old id with no ops.
    Neither L4 nor reopening accepts a restart. Each accepts the other's reset and confirms
    the pair and history loss. Race their proposals on that parent, in both orders. Exactly
    one applies. The loser discards its proposed key and sees the warned Ask for the winner.
    Declining holds its sends. Opening enables both to exchange new messages in the same DM.
    Neither can read the old history. With only one reset and a peer holding the parent, use
    ordinary recovery and refuse the restart.
  - `shared_two_members_reset_restart` (D-497, r9 M1): owner O, member M and guest G hold E7.
    O and M both start over. Either may start once it has accepted the other's reset; the
    other member and G each accept the starter's reset and open the warned Ask. Refuse the
    restart while either member's current key still holds E7.
  - `owner_left_out_member_reset_restart` (D-497, r9 M1): owner M is left out of E42
    unwrapped (the L4 ordering case), then sole holder member O starts over. M, keyless
    without a reset, may start; O and G accept and open the warned Ask. A hidden present
    member that still holds E42 refutes the restart, shows it in Sync issues and keeps its head.
  - `restart_chain_since_reset` (D-497, E0e r2 B1; stage 3 amendment): sole member O of a
    shared space holds E7 on root 4 and signs a device out (root 5, `signout`, no reset). Before
    and after the due `revoke` successor applies, O's devices offer no restart and the server
    refuses one: root 4's exchange key, still on O's chain through `prev`, was given E7. The same
    with `code`, `token` and `recovery` roots. O then resets (§5.9): the restart is offered and
    applies. After one applied restart R, O rotates (`signout`): a second restart on R's segment
    is refused; only O's next reset makes it eligible again. Refuse a space restart whose
    `grants` has no wrap to the starter's current exchange key (`conflict`). Member M never set
    up (no applied root) and holds nothing: it does not block O's restart and is shown with no
    wrap; while M's roots are not synced on O's device, nothing is offered. A refuting member
    whose current key the restart already wraps opens the warned Ask from Sync issues; one
    without a wrap waits for Give keys.
  - `dm_one_present_reset_restart` (D-505; stage 3 amendment, E0e r3): A and B hold E5 of a
    sealed DM. B leaves (`space.leave`); run it with the `leave` successor E6 applied and with
    it never written. A then loses every key and starts over: A's devices offer Start new chat
    keys, A sees the warned copy naming @b and confirms, and a restart for `[[A, member]]` with
    one wrap to A's current exchange key applies; A writes and reads in the same DM, and B's
    keys open nothing new. Refuse (`conflict`): a proposal while B is still present (both
    present: two resets needed, `dm_both_reset_restart`), one naming B in `members`, one where
    A reset before E5 and E5 (or a detached grant) wrapped an exchange key of A's reset chain,
    one from an A that never reset, a second restart after A's ordinary `signout` root. Accept
    (E0e r4): A resets while B is present; B's device, not having accepted A's reset, writes
    the `revoke` successor E6 listing A with no wrap; B then leaves. A's device offers the
    restart on parent E6 and the server applies it, though A's reset precedes E6.
    While A's device has not synced B's applied leave, nothing is offered. B comes back: B's
    device does not refute the restart, gets the new segment only when A's device gives it,
    then accepts A's reset and opens the warned Ask; B's old keys still open E5. A shared or
    internal space with one present member keeps its own rules (unchanged).
  - `restart_seals_never_sealed_history` (D-501, E6): plain message P0 before epoch 1, message
    M3 sealed under E3, then a restart E8 with a new segment before E6 had sealed P0. A history
    key H (`key.history`, §9.4) of E8's segment covers P0's received time; P0's author seals it under H and an
    entitled participant opens it. Refuse: M3 resealed under H (`already_sealed`), H's `covers` reaching
    past epoch 1, any edge from E8 to E3 (different segment), any key-addressed grant of H (`bad_input`), and an internal space's
    pre-guest message under the old `P` moved under H. An aside and a members-only message
    still plain before the restart are sealed under their author's current `P`, never under H
    (E0e r2). Backups (E0e r3 H2): P1, also from before epoch 1, was sealed by E6 under an
    old-segment history key H0 before the restart; an older backup brings back P1's plain
    payload after it. A device of P1's author that holds the sealed copy re-sends it (restoring
    seal under H0) and, if first, wins against a fresh seal under H (`already_sealed` for the
    loser; the first one stays, D-514); with no such device P1 is sealed under H (D-510). The
    same in an internal space with P1 under the owner's old `P`, except that a fresh seal there is
    under the owner's current `P`, never a history key (D-513). Refused: a restoring seal from another
    account's device (`404`), one under E3 or another live epoch, one putting a public message
    under a `P` in a shared space, and one putting an aside under a space epoch (`stale_key`).
  - An internal guest shown the owner's unaccepted reset with its real-root successor in one
    sync keeps reading the old head. Reverse their arrival within the same batch. In both
    orders E3 requires the same warned Ask as on two syncs. Decline keeps the old head;
    opening the verified invitation accepts E3. Neither path silently adds an old grant.

- `space_catchup.json` `outbox_waits_for_cut`: give the new phone in `missing_cut_holds_not_drops`
  one queued message with a file. While the survivor is offline there is a head, no link and
  no due rotation. Reconnect and restart: no reseal, upload or push. Decline the incomplete-keys
  Ask: still queued. Restore the survivor's permission; recheck and release once under the
  accepted head. Separately sign out a listed member whose positively verified admission is
  intact and who never received the current secret: no other refused admission, exposure or
  unknown row. The stage 2 root/family batch applies; neither that device nor peers rotate the
  space, and an eligible sender's ordinary content proceeds.

- `space_catchup.json` (D-475): offline across four epochs and two member root changes; a missing
  middle record; a stale outbox message and its attachment remade under the new epoch with a new
  `F`; offline catch-up with a due `leave` or `revoke` on the new head skips the 0–30 s wait,
  writes and awaits `applied` on the successor (step 4) before resealing or pushing held outbox
  ops (step 5); `guest_waits_for_writer` (r3 review L): only guests are online when a member's
  `leave` is due in a shared space (or the owner of an internal space is offline): each guest
  holds its writes, shows "Waiting for a member to update this chat's keys" (or "Waiting for
  @owner …"), and sends them once a member's successor is applied and linked;
  `internal_view_removed_before_start`: the owner gives a guest `view`, then removes it before
  `start` is applied: no epoch is due and the held writes are sealed under `P`.
- `mac.json`: null and non-null `sealed.state`, and `space-limit` with null and non-null prev. Change each bound field and require failure.
- `keys/carry.json` `carry_register_races_root` (D-493): build the root naming register
  V, apply V+1, then apply the root. No conflict. Checkpoint V+1 cannot use V. Its surviving
  writer republishes against V and the reader reconciles before L2. Repeat when the first
  register arrives during rotation and the carry omits the space. A fully withheld version
  leads to repair then the warned Ask, never permission below a revocation. Reject wrong
  account, digest, duplicate scope, or uncarried older-root register. An E4-only account
  runs the signed-off audience tests unchanged.
- `keys/carry.json` `carry_sealed_ref` (D-472 r2): a root batch whose carry names one
  `key.sealed` written under the previous root, with its authority object (`"auth":null`) and the
  digest of it, accepted by the server and counted by devices; the same object with `auth`
  omitted, giving another digest, refused (`conflict`) and counted nowhere; a `key.sealed` ref of
  a device this root revokes refused; two refs for one (scope, device) refused; one under root
  e − 2 named, with its digest, by the previous carry accepted, and one it doesn't name refused;
  a ref naming another account's `key.sealed` refused; a non-setup/non-reset `key.root` without
  `key.carry` when the account has any `key.sealed` (even with no `key.audience`) refused; a
  `Forget` (`epoch: null`) winner leaving older checkpoints of that `(scope, device)` uncarried.

### 4.5 Cards

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

What another account must render by name, when it may not read the thing itself: a **card**,
`card.set {space_id?, of_type, of_id, card, color?, avatar_blob?}` in the owner's account scope,
one ordinary card per (space or none, subject). `card` is sealed and opens to:

| `of_type` | Holds |
| --- | --- |
| `account` | `display_name`, `avatar_blob` (encrypted blob hash), `avatar_key`; `of_id` is the owner account id |
| `member` | `name` (the shown name, `profiles::shown_name`: display name, else name), `glyph` (`sigils[0]`), `handle` (the shown handle: first claim, else the default, §6.5), `avatar_key` |
| `group`, `state` | `name`, `icon` |
| `front`, `layer` | `name` |
| `reltype` | `name`, `inverse_name` |
| `field` | `name`, `type` |
| `system` | `name`, `tag` |

**Account card (D-340, owner, 2026-11-17).** The account itself has an ordinary
`of_type: "account"` card, with no heir selector. Its avatar hash and file key are inside
`card`; the outer `avatar_blob` is absent (bound as null). The avatar bytes are sealed as in
§3.6. `account.set`'s sealed fields are the source; devices rewrite the card on a name or
avatar change and reseal it on every card epoch change. No plain name or image copy is kept
for lookup, account views or pushes.

For audience delivery, R receives A's account card while R is an admitted follower of A or
an account A follows (the authenticated `followers`/`following` families, §4.3). Both see the
display name and avatar after opening it; an unrelated stranger sees only `@handle` and a
generic avatar, including on handle lookup or a pending follow request. The card uses the
same audience card key, family wraps, rotation, authentication and null-eviction rules as
member cards below; these delivery predicates add no key grants. A space co-participant receives
A's account space card under `CK(A, s, m)` while A and R participate in S (§4.4), even with
member names off (D-160); this discloses no member card. A's devices write that account card
before A's first message in S. Space delivery and rotation otherwise follow the member-card rules.
A recipient without an available card/key sees `@handle` and a generic avatar until it can
open the card. The server still needs the plain handle for lookup and this fallback, including
a notification push to a device that cannot open the card yet; it needs no plain display name
or avatar. An operator admitted as a follower/followed account or space participant can read the
card through that relationship, as with other entitled recipients.

A member can also have heir selectors. Their payload is
`{space_id?, of_type: "member", of_id, variant: "heir", selector_id, read_from,
read_until?, written_from?, written_until?, as_ids, source, card}`, with no `color` or
`avatar_blob` (bound as null, §3.3): a reader takes those from each selected id's ordinary card.
`selector_id` is an opaque own id, stable for this selector rectangle; `variant` is the fixed
text `heir`, not that id. All fields except `card` are plain structure. Bounds are integer
milliseconds, intervals are half-open, absent upper or written bounds are infinite; every
finite lower bound is below its upper bound. `as_ids` is an ordered list of 1–32 distinct own member
ids; `source` is the ordered `[{remap, entry}]` path. `card` opens to a JSON array with one
entry per id of `as_ids`, in that order, each the object an ordinary `member` card holds (the
table above); it is sealed under the same card key as an ordinary card. `card: null` evicts that
row; it carries no envelope. Selectors contain no merge policy.

At release the server recomputes IDENTITY §4.8's Record answer over the whole read-time ×
written-time rectangle using every applicable, unheld, unreversed remap, not only `source`.
It checks all boundaries, exact ordered `as_ids`, and exact path provenance. It withholds a
selector that disagrees, including one made stale by a subsequent remap. Every mapping and end
must be released and eligible for this viewer, and every selected id must have an otherwise
eligible ordinary card. A private mapping or hidden end gives the original ordinary card;
an invalid selector is never an authorization fallback. Selectors do not create grants.
`source` remains server-only and is omitted from other accounts' card views.

An ordinary row retains `<space or ''>|<of_type>|<of_id>`. A selector row appends
`|heir|<selector_id>`; ids and `of_type` cannot contain `|`. The row is UTF-8 text inside
§3.3's existing `lp(row)`, never concatenated binary `lp` fields. The selector coordinates
and `as_ids` are also bound by AD (§3.3). Another account receives the complete public
coordinates needed to open that card, but not `source`. Delivery, replacement and null eviction
are atomic in the released identity revision (IDENTITY §10.2). A reader uses that revision's
query time; its own clock cannot reveal or expire a selector early. Ordinary cards keep their
existing bytes. These selectors and ordinary cards are rewritten on rename or on a change of
released identity mapping, never merely because someone starts or stops fronting.

- **Audience cards** (no `space_id`) are sealed under the **card key** `CK(A, m)`, a family of
  A's like the audience keys (`key.audience {family: "card"}`), wrapped under the current epoch
  of every one of A's families except `open`, empty ones included (`key.grant {to:
  "key:<kid>"}`), so the first member of a family that was empty opens A's cards through that
  family's key with no further step. Its `members` is empty: recipients come from those family
  grants, not a second independently maintained membership list. It is never wrapped under
  `open`, whose key the operator reads. New epoch when an account leaves the last of A's
  families (it is admitted to none of them: no request between it and A that no end names; a
  bucket move keeps it), when a
  member account has a revoking change and §4.7's test makes it due, and on every own root change; the card
  successor is in the same batch as the family successors that cause it (§4.11). From the
  moment a device knows of such a removal or change, it seals nothing under the card key's
  current epoch until that batch is applied; then every audience card and selector is resealed.
  It follows the same epoch rules as §4.3. One card key for all of A's families (owner,
  2026-11-17, D-327) means a card meant for one bucket's members opens for any account in any of
  A's families that the operator hands it to, or that a fault in the server's delivery rule
  sends it to: delivery (below) is the server's rule, not a key's (§1.3). No ordinary account
  gets one otherwise: the app never shows a card outside its delivery, and an honest server
  sends none outside it, whatever client asks.
- **Posts for everyone here** reach readers who hold none of A's family keys, so such a post
  carries its authors' cards in a sealed `author_cards` (Item; readable by all, like the post).
  A reader shows a name from the first it can open: the space card, the audience card, the
  profile view, the post's `author_cards`.
- **Space cards** (stage 3; `space_id` set) are sealed under A's card key for that space,
  `CK(A, s, m)` (`family: "card:<space id>"`), wrapped under the space's **current** live epoch
  with a key-addressed `key.space_grant` (`to: "key:<epoch kid>"`) A writes in the space. A starts
  a new `card:<space id>` epoch `CK(A, s, m+1)` on every own root change and whenever an applied
  space successor has `reason` `leave` or `revoke` OR (regardless of `reason`) omits any holder of
  an epoch under which `CK(A, s, m)` was wrapped or raises any holder's wrap root (§4.4); from the
  moment a device knows a `leave` or `revoke` successor is due on `head` (or A has rotated its root
  while a space `revoke` is due), it seals no space cards under `CK(A, s, m)` and never wraps a
  root-rotated `CK(A, s, m+1)` under an epoch with a due `revoke`, waiting until the new space
  epoch is applied and wrapped, then reseals its cards there. A pure addition (`join` keeping every
  prior holder with unchanged roots) needs only a new wrap of the current card key.
- **Delivery** (server, plain rules, never fronting): account R receives A's audience card for X
  iff R may open X's profile (`profiles::Viewer`), or X is announced to R (R follows A, X's
  `notify_policy.announce` reaches R, R's ceiling doesn't hide X), or R can read a post X wrote, a
  relationship of type X or a value of field X, or R is granted front or layer X (D-084). (A
  relationship naming another account's member already needs that member's profile to allow R,
  D-107, so the profile rule covers it.) Member space cards go to the space's participants while A
  shares member names there (`space.set_sharing.member_names`, D-160). A card leaving R's set is
  sent as a null view.
- **Which space cards exist**: A's devices write one in space S for each of A's members who wrote
  there, is listed in a channel's `member_ids` there (a D-098 chat is titled before anyone
  writes), or may appear in A's front view for S while A shares it (D-133); the sending device
  writes a member's card before that member's first message in S.
- The owner's devices rewrite a card when its words change (rename, new sigil, new default
  handle), never as a consequence of a switch.
- **Who vouches for a card.** `card.set` carries `auth` (§4.11, purpose `op`), and the owner's
  own devices take a `card.set` as theirs only if its MAC verifies under a root on their chain
  since the last reset; one the operator writes into the account (an eviction, a changed
  `color`, `avatar_blob` or selector) is not, and they write the card again. Of a row's
  authenticated `card.set`s they take the one under the highest root, then by the ordinary
  merge, so one written under an older root by a device signed out since never wins over the
  card written after the rotation (every own root change reseals every card, above). Another account can't check that MAC. It
  takes a card's words only from an envelope that opens under A's card key (or space card key),
  whose associated data binds the row, the selector's coordinates and `as_ids`, and
  `avatar_blob` (§3.3); the operator, who never holds a card key, can't make one. It can still
  withhold a card, evict it with a null view, deliver an older card A replaced (availability
  and freshness, §1.3), or change `color`, which no associated data binds and which is shown
  only as a colour. A card carries no authority: it is never carried, and no grant or audience
  follows from it.

### 4.6 Item and file keys

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top). (Files are §3.6, stage 1.)*

- **Posts**: item keys belong to a post's audience, not to its edits. `post.create` makes the
  first, `I₁`, before the post (with the post's id, so its `post.attachment`s, written first,
  can use it). `keys = {"<kid of I>": [["<audience kid>", "<wrap>"], …]}` (each list a wrap
  list, §4.9) wraps an item key under the current epoch of each family the post reaches
  (`private` → P; `followers`, `friends`; `buckets` → each bucket; `open` for everyone here).
  Every `post.set_visibility` makes a new item key `I′`: the person's widening or narrowing, and
  the restatement an editing device writes after a root change (§4.11) alike. It names `I′` in
  `item_key` (its kid), carries `keys` with `I′` wrapped for its audience and every earlier item
  key of the post rewrapped for it, names in `based_on` the id of the `post.create` or
  `post.set_visibility` whose audience it replaces, and carries `auth`; only the person's device
  widens a post (§4.11). Edits and attachments never make an item key: they seal under the
  post's **current item key**, the `item_key` of the post's decider (§4.11 "Posts": the greatest
  of the ops that count for it, by root number (`auth.e`), then by the ordinary merge), or `I₁`
  while that is the `post.create`: an op under a lower root never wins over one under a higher
  root, whatever its HLC, and an older-root op that no root's fingerprint fixed never counts
  (D-338). A post with no authority (§4.11) has no current item key: an edit first makes it
  private. On an honest server this is the order of `based_on` (below), since each
  change names the one before, is under the current root and has a later HLC. So concurrent edits seal under
  one key, and of two visibility changes the one that is applied first wins (below) and every
  later edit uses its key. Each envelope names its key (`k`), so earlier revisions open under
  the key they were sealed with. A reader opens an item key from any wrap of it in any of the
  post's ops; no op's list replaces another's.
- **Before an edit.** An edit needs the current item key wrapped only under keys that are still
  current: the current epoch of each family the post reaches, or the current `P` for a private
  post. When one is not (a follower removed, a device signed out, a token revoked, a root
  change), the editing device first writes a `post.set_visibility` with the post's verified
  audience, and so a new item key, then the edit, in the same push. A removed member who kept an
  older item key opens no later edit. Existing displayed audiences do not change while this is
  pending.
- **What the server refuses.** An edit sealed under another key than the current item key on
  the server (the plain winner's `item_key`, or `I₁`) (`stale_key`); a post that lists an attachment not sealed under one of the item keys in its
  `keys` (§8.2: an attachment is written before its post, so it is checked when the post that
  lists it arrives); and a `post.set_visibility` whose `based_on` is not the op that
  currently decides the post's visibility on the server (the greatest of the post's ops carrying
  `auth`, by `auth.e` and then the ordinary merge, or the `post.create` while none of its ops
  carries `auth`, as for a post from before E4; the server checks no MAC or fingerprint), or
  whose HLC is not later than that op's (`conflict`).
  The refused device syncs and builds its change again from the winner **only if the winner
  counts** (§4.11 "Posts"). If it doesn't, the device takes nothing from it, neither its key nor
  its audience: an edit (with any restatement before it) becomes a `post.set_visibility` to
  private (`P`) based on the winner, then the edit under that new key; a push that held only the
  person's own visibility change writes nothing, and that change is shown to the person to make
  again (D-320's rule). If the winner counts: an edit is sealed under
  the winner's key; a restatement before an edit is dropped if the winner's item key is wrapped
  only under keys still current (the edit then seals under it), and otherwise takes the winner's
  audience; the person's own visibility change is rebuilt by itself when the winner was a
  restatement that kept the audience it was based on, and otherwise is shown to the person to
  make again (D-320's rule). A rebuilt `post.set_visibility` is a new op: a fresh id, a fresh
  item key and an HLC later than the winner's, so it also wins the ordinary merge. (Only an op
  refused for `stale_key` is redone with its own id and HLC, §4.11.) So a narrowing can't be
  undone by another device's restatement from an older view unless the operator hides it (§1.3).
  A quote's own audience is its own; it borrows the quoted post's only for reading (D-127).
- **At a root change (D-338).** The root's fingerprint names each post's decider by its record
  digest, which covers its `item_key`, `keys` and `based_on`: so it fixes, per post, the current
  item key and the point the `based_on` chain had reached, without restating or rewrapping
  anything. D-328 is unchanged: every visibility change still makes a new item key and names the
  op whose audience it replaces; one made after the root is under the new root and counts as
  any op does; a rebuilt one (`conflict`) is a new op too. The server's `based_on` check takes
  the plain winner, so an op that doesn't count but wins it is named in `based_on` by the next
  change, which then decides (§4.11 "Posts", "No authority").
- **Files**: §3.6. Avatars and banners carry their key in the sealed `avatar_key`/`banner_key`
  beside the plain hash, and in the member's cards.

### 4.7 Other accounts' keys

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

A device wrapping to account B uses B's newest verified exchange key from `GET /accounts/{id}/keys` (or
B's account view), and only from a **verified statement** (§4.9): one whose `self` signature
verifies under the signing key it names. The server refuses a grant to any other key of B than
its current root's (`stale_key`, §4.8), so a stale client can't address one to a key B has
retired; if B's rotation is hidden from A's device, it still wraps to B's older key, which a
device B signed out can open, and there is no freshness oracle (§1.1).
A received audience grant is for reading; it never authorizes this account to change the
sender's membership or seal new values under a key chosen by the server. Filtered family
records and ECIES grants alone do not prove content authorship to a recipient.
So an exchange key the operator substitutes under B's
genuine signing key fails, since the operator can't sign for that key.

- **Pinning.** The first time, the device pins the whole verified statement of the first epoch
  of the chain the server presents as B's current one, the first since B's last reset (signing
  key, exchange key, `p`, reason, `at` together; trust on first use), never the signing key alone.
  For an epoch it has pinned or verified it refuses any different statement ("@b's keys
  changed").
- **Before a reset.** A device keeps statements it pinned or verified before B reset, for
  reading old grants and history only. A device meeting B after its reset pins the reset chain,
  never takes a pre-reset public key from the operator as a continuation, and needs no space
  checkpoint to decide B's current exchange key. The rules for historical space signatures
  belong to stage 3; they cannot grant authority in A's audience families. B's acceptances of
  A's requests signed before B's reset count no more; B's devices sign them again under the
  reset chain (§4.11 "Signing an acceptance again"), and A counts them once A's person has
  accepted B's reset. A's own acceptances and requests are unaffected by B's reset.
- **Later epochs.** A later epoch is taken quietly only when its statement verifies (`self`) and
  its `chain` verifies epoch by epoch from the pinned one: each `key.root` after the first is
  signed by the signing key of the epoch before (§4.9, purpose `root`), which only B's devices
  hold, so the operator can't make one. A `reset`, a gap the device can't fill from
  `GET /accounts/{id}/keys`, or a statement or chain that doesn't verify shows "@b's keys changed"
  before anything is wrapped to B, and the old pin stays until the person accepts the new key. A
  reset the person accepts is pinned the same way, from its own verified statement.
- **When B's root changes.** Every root change of B after its setup is revoking (§4.2): a
  `signout`, `token`, `recovery`, `code` or (stage 4) `friends` change that verifies on B's chain from A's pin, or a `reset`
  once the person has accepted B's new key. A device of A that verifies one treats every family
  of A whose current epoch it granted to B under an exchange key older than that change as
  needing a successor, and A's card family too if any family is, or if the current card epoch
  is wrapped (`key:<kid>`) under a family epoch that was granted to B under such an older key
  (B's old device holds the card key through it): one batch with the same members (§4.11),
  granted to B's new exchange key afterwards. From the moment it verifies the change until the batch is
  applied it seals nothing new under those families' or the card family's current keys (new
  values wait or use `P`). The test reads only what is granted, so every device reaches the
  same answer, after a restart too, and nothing is due once the successors are granted to B's
  new key. A reset the person hasn't accepted stops every wrap to B (above), so nothing is
  granted to either key until then. If B's change is hidden from A's devices, a device B signed
  out keeps reading what A seals for those families (§1.1, §1.3).
- **Signatures by B** (`{by, e, s}` on space epochs and grants, and on B's acceptance of a
  follow request, §4.11) are checked with the
  signing key of B's root epoch `e`, taken from B's verified chain, never with the newest. So a
  record B signed before rotating still verifies on a device that rebuilds the space after the
  rotation. Except for E5 check requests/replies (bound to exact evidence and head), other signed statements carry `at`, the signer's HLC, inside its signed
  fields (§4.9), as information only: no rule reads it. An acceptance's `at` is the request's
  name instead, which ties the signature to that one request.
- **B's floor (stage 3 only).** What bounds an old signing key of B is B's floor for a live space epoch n: the
  root epoch of B whose exchange key B's wrap of n is addressed to. That is the `to` of B's entry
  in n's `grants`, which ends in the exchange key's kid, or, if higher, the highest such root
  epoch among qualifying wraps of n to B (§4.4 Retired wraps). A verifying grant from an
  unrelated account supplies no floor.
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
that epoch's signing key is B's own, and with it the exchange key of that epoch and of every
later epoch the device verifies from it: each is bound to its signing key by `self`, and each
signing key to the one before by `chain`. They say nothing about earlier epochs: an operator who
swapped the first pin holds that false key and can sign B's genuine next statement with it as a
`chain`, so a comparison after that epoch matches while what was wrapped to the false key
earlier was readable to the operator. So the fingerprint stays over the signing key alone, and
the person should compare at the newest epoch, early. Comparing it is what shows a key the
operator swapped at first contact; nothing else can (§1.3). It shows nothing about who is in a list, or about a chat a device was
told is not sealed (§1.3).

### 4.8 The records

Key and card records are ops, so they sync, back up, restore and replicate like everything else.
They are `Action::Special` (their key is in the payload), written by a device session of the owning
account, never by the server or a token. The table also specifies stage 2's follow delivery
statements (server-forwarded) and bucket actions (changed to Special by E4). None is eligible for the cold archive (D-166). Server
checks use plain fields only; MACs and signatures are checked by devices (§4.11).

| Kind (scope) | Payload | Row key | Server checks |
| --- | --- | --- | --- |
| `key.root` (account) | `{epoch, kid, p, exchange_alg, exchange_public, exchange_private, sign_alg, sign_public, sign_private, reason, at, prev, chain, self, mac, wraps, roster, revoked, recovery}`; `wraps` = a wrap list (§4.9) of `[to, c]`, the new root wrapped to each name of its roster (§4.2: the previous root's roster and the additions under it the writing device verified, less what is revoked; at setup the writing device and the code key; at a reset N and its new code key); later recipients get a `key.wrap`; `roster` = a JSON array of pairs `[to, kid]`, one per `wraps` entry, with the same `to` in the same order, `kid` the 22-character id of the key that entry's wrap is addressed to: kid(seal key) for `device:<id>`, kid(public) for `recovery:<rid>`, kid(`TK`) for `token:<id>`; `revoked` = the names this change retires (`device:<id>`, `token:<id>`, `recovery:<rid>`), sorted by ASCII text with none twice, empty at setup; `recovery` = the `key.recovery` payloads made with this root (§4.2), each whole with its own `mac` and with `epoch` equal to this record's, sorted by `rid`'s ASCII text, empty when none; `p` = kid(`Pₑ`), so the server can tell the account's current private key (§8.2); the public halves are SPKI, each named by its algorithm (`exchange_alg`, `sign_alg`, `"p256"`, §4.9 "Algorithm names"); the private halves PKCS#8 wrapped under `Ringₑ`; `reason` ∈ `setup`, `signout`, `token`, `recovery`, `code` (a new recovery code made on its own, §5.7), `friends:<tag>` (stage 4: recovery friends set up, replaced or turned off, §5.8, D-508; `<tag>` 43 characters, the new split's `rid` or a random tag when turning off, §4.9 "The split's id", D-511; "a `friends` root"), `reset`; `at` = the writing device's HLC for the record (26 characters, equal to the op's own HLC when written); `prev` = `RKₑ₋₁` wrapped under `RKₑ`; `self` = signature by `Gₑ` (§4.9, `root-self`); `chain` = signature by `Gₑ₋₁` (`root`); `mac` under `Kmacₑ` (`root`: the root fields, then `roster`, then `revoked`, then the `mac` of the root below, empty at epoch 1 or a `reset`); `prev` and `chain` null only at epoch 1 or `reset`; devices check the record as §4.2 says ("A root record checks out") and refuse it otherwise | epoch | `epoch` = latest + 1, else `conflict` (first wins); `reason` one of the six plain ones above or `friends:` and 43 characters of canonical base64url (E0e r11), and `setup` if and only if `epoch` = 1 (else `bad_input`; E0e r9); the pushing device active and named in no applied root's `revoked` since the newest reset (that reset's own included), and, other than at `setup` and `reset`, holding the root below (named in its roster, or added under it by an applied `key.device`), else `conflict` (stage 4 amendment of stage 1, D-508, E0e r9: so from the moment a root that revokes a device applies, before its session ends, D-307, that device can write no root, a reset included; the device that starts over, §5.9, is invited after every reset before it and named in no `revoked`, so it is never refused by this); `self` verifying by the record's own `sign_public` and, other than at `setup` and `reset`, `chain` by the `sign_public` of the applied root below (else `bad_input`; stage 4 amendment of stage 1, E0e r10, r11: these are public statements checked with public keys, the only signatures the server verifies, §8.2. A `chain` that verifies shows that the root below's signing key authorized this root's public statement (its epoch, kid, `p`, public keys, reason and `at`), so an honest server never lets the next epoch go to a statement nobody holding the root below signed, which the roster-or-`key.device` test above cannot ensure: it shows only that an addition is recorded, since the server can't check a `key.device`'s MAC. It does not show that the pushing device holds the root below (a signature names no device, and a signed statement can be passed on), nor that the record's `mac`, `roster`, `revoked`, `wraps` or `recovery` are right or usable: they are outside both signatures, and only the account's devices check them, §4.2 "A root record checks out"; a root they refuse still takes its epoch, as a broken device's would, §1.1); from stage 4 (D-508), at most one `recovery:<rid>` of a `kind: shares` record in `roster` and one such entry in `recovery`; a `friends` root's `revoked` names the previous root's split, if there is one, and nothing else (no device, token or code key), its `recovery` holds a new split (or it had one to revoke) and no `kind: code` entry, its reason's tag is that new split's rid (with no new split, a tag that is no rid of the account's records), its `roster` names no split but that new one, and its batch holds one `key.share` per holder of its new split (`key.share`'s shape checks); any other root's `roster` names no split but the previous root's, which it keeps (`setup` and `reset` none), and its `recovery` holds no split (else, for any of these, `bad_input`); `p` 22 characters, projected as (account, epoch) → private kid; `exchange_alg` and `sign_alg` each a JSON string (missing, `null` or another type `bad_request`) and `p256` (else `unsupported_alg`); each SPKI a key of its algorithm, a P-256 point on the curve (else `bad_point`), in §4.9's order ("Algorithm checks", after the §9.1 gate); `at` a valid HLC; `self` present with `self.e` = `epoch`; `prev` and `chain` both null if and only if `epoch` = 1 or `reason` = `reset`, otherwise both set with `chain.e` = `epoch` − 1; `mac` 43 characters; `wraps` has its own checks, not `key.wrap`'s: sorted by `to` with no `to` twice; each `c` 167 characters for `device:` and `recovery:`, 80 for `token:`; each `device:<id>` an active device of the account with a registered seal key; each `token:<id>` a live content token of the account; each `recovery:<rid>` the rid of an existing `key.recovery` of the account or of an entry of this record's `recovery`; no `to` that `revoked` names; nothing requires the root's own kid to be applied already; `roster` has exactly the `to` of `wraps`, in the same order, each `kid` 22 characters, a device's equal to kid of its registered seal key and a recovery key's to kid of its record's `public`; `revoked` sorted with none twice, each name a device, content token or recovery rid of the account; each `recovery` entry passes `key.recovery`'s checks except that its `epoch` must equal this record's (not an applied root), has a rid no record has used, is named in `wraps`, and is projected as that account's `key.recovery`; sizes; marks the account's unredeemed link invites `expired` (§5.2 step 6). |
| `key.wrap` (account) | `{kid, to, c}`; `to` = `device:<id>`, `recovery:<rid>` or `token:<id>`. A device approved by its code gets its first wrap inside its `key.device` (`approval`), never as a `key.wrap` | `kid\|to` | `kid` is one of the account's applied roots; the device is the account's, active, and has a `key.device` record or is named in the roster of an applied root (the setup device and a reset's device have no `key.device`, §4.2; the server can't check a MAC; devices do); the recovery or token exists; `c` is 167 (ECIES) or 80 (symmetric) characters. |
| `key.device` (account) | `{device_id, epoch, seal_alg, seal_public, link?, approval?, mac}`; `seal_alg` the algorithm of `seal_public` (§4.9 "Algorithm names"); `mac` under `Kmac` of `epoch` (§4.9, `device`); `link` (§4.9, `chorus-linked/1`) only on the record a device that redeemed a Link writes for itself; `approval` = `{c, proof}` only on the record a device writes for a device it approved by its code (§5.1 step 7): `c` the root of `epoch` wrapped to `seal_public` (the device row of §4.9's wraps), `proof` (§4.9); neither covered by `mac` | device | Active device of the account; `seal_alg` and `seal_public` pass §4.9's algorithm checks in order, as `key.root`'s (`bad_request`, `unsupported_alg`, then `seal_public` a P-256 key, else `bad_point`), and only then equal its registered `seal_alg` and `seal_key`; `epoch` is an applied root; `mac` 43 characters; `link`, if present, 43 characters and the author is the device itself; `approval`, if present, `c` 167 characters, `proof` 43, the author another device of the account, and it is projected as that device's `key.wrap` of the root of `epoch` (with its `proof`), which devices read it as too. |
| `key.recovery` (account) | `{rid, kind: code \| shares, alg, public, private, threshold?, holders?, epoch, mac}`; `alg` the algorithm of `public` (§4.9 "Algorithm names"); `private` = the recovery secret of §4.9 (the framed private half and anchor, `"chorus-recovery-key/1"`), wrapped under `Krec` or `Kf`, never a bare PKCS#8; `mac` under `Kmac` of `epoch` (`recovery`); always carried in the `recovery` of the `key.root` it is made with (§4.2: a code at `setup`, `reset`, `signout` or `code`; from stage 4 a split, `kind: shares`, only at `friends`, D-508), never its own op | `rid` (records never overwrite each other; a root's `revoked` retires one, §4.2) | `alg` and `public` pass §4.9's algorithm checks in order, as `key.root`'s (`public` a P-256 key, else `bad_point`); `private` well formed; shares: `threshold` 2 and 2 ≤ holders ≤ 5, each holder an account (§5.8; D-511, E0e r11: E1's `check_kind` accepts the wider 2 ≤ threshold ≤ holders ≤ 10 and stays as built, and E7's server and devices refuse any other split); `mac` 43 characters; checked as an entry of its root's `recovery` (`key.root`'s row: its `epoch` that root's). A `key.recovery` pushed as an op of its own is refused (`bad_input`; D-508: from stage 4 a split too is made only with a `friends` root). Stage 4, `shares`: the holders distinct, and its root's batch holds exactly one `key.share` per holder (else `bad_input`). |
| `key.token` (account) | `{token_id, root, ring, revoked, mac}`; `root` = the kid (22 characters) of the root whose `Ring` seals `ring`, not its epoch; `ring` = the token key `TK` (§6.9) wrapped under the `Ring` of `root`; a record whose `revoked` is set (`u8` 1 in its MAC) adds nothing (§4.2); `mac` under `Kmac` of `root` (`token`) | `token_id` | The token is the account's and has content access; `root` is the kid of an applied root. |
| `key.audience` (account) | `{family, epoch, kid, root, ring, prev, members, mac, open?}`; `root` is the kid of the root it is written under; `ring` wraps this key under that root's Ring; `prev` wraps the previous family key under this one, null if and only if `epoch` = 1 or this is the family's first epoch under a `reset` root (§4.3); `members` is sorted distinct account ids (§4.3), empty for `open` and card families; `open` is b64 of the 32-byte key, on `open` only; MAC purpose `audience`. A recipient receives exactly `{family, epoch, kid, prev}`, plus `open` for that family; never `root`, `ring`, `members`, `mac` or any other account's grants. | `family\|epoch` | Own valid family; 1 ≤ epoch < 2³² and epoch = latest + 1, else `conflict`; root is the current applied root, else `stale_key`; a successor at a root change only in that root's batch, except that the first epochs under a `setup` or `reset` root are their own batch after the root (§4.3), as is a family's epoch 1 when it has none yet (the first sealing of an account sealed before E4, or a bucket made later, §4.3 "Which families exist"), and a removal's or revocation's successors as one batch (§4.11), applied together or refused together; `prev` null if and only if epoch = 1 or no epoch of the family names this `reset` root yet (the server reads the root's plain `reason`); key ids 22 characters, mac 43; ring/prev well-formed wraps; members sorted with none twice, each in the account's admitted membership of that family (§4.3), else `conflict` (an account left out is never a reason to refuse); open 43 characters decoding to 32 bytes and only on open. Devices independently verify the MAC and membership. |
| `key.carry` (account) | `{root, part, parts, ops}`; `root` is the new root's kid; `parts` an integer 1 ≤ parts < 2¹⁶; `part` an integer 0 ≤ part < parts; `ops` this part's slice of one list sorted by ref, of `[ref, digest]` pairs, `ref` = `op:<op id>`, one per carried op (§4.9, §4.11). No MAC of its own: the root's `carry_mac` binds the identifier of all its parts. Empty `ops` is valid (one part). From E4 `key.root` also carries `carry` (that identifier, 43 characters, null if and only if `reason` is `setup` or `reset`), `posts` (the post fingerprint, §4.9, §4.11 "Posts", 43 characters, null at `setup` and `reset` and from a device that disagrees; D-338), `seen` (an integer, the writer's cursor of the account's scope, SYNC §4.4, when it built the batch; null with `posts`, under `carry_mac`) and `carry_mac` (`root-carry`, §4.9, null with `carry`); stage 1's root fields, MAC and signatures are unchanged. | `root\|part` (immutable) | Only in the same push batch as the `key.root` it names and that root's family successors, applied together with them or refused with them; every part from 0 to parts − 1 present, with the same parts; the whole list sorted by ref with none twice; each part ≤ 256 KiB; every ref and its digest pass §4.11 test 4 (audience-setting op, eligible checkpoint or, from E5/D-493, one eligible applied register version per space); the root's `carry` equal to the identifier of the parts; the root's `posts` 43 characters and `seen` an integer 0 ≤ seen < 2⁵³, both null or neither, both null if `carry` is; nothing else about them (the server never compares `posts` or `seen` with its log, §4.11 "Posts"); nothing about which ops win their parts or which are left out (§4.11 "What the server refuses"); a `key.root` other than `setup` or `reset` of an account that has any `key.audience` or (stage 3) any `key.sealed` or `key.space_limit` refused without them. The server checks shape, references, digests and completeness; devices check the identifier, digests, MACs and the chain. See §4.4, Account boundary register, for client reconciliation of a register omitted or updated during rotation. |
| `follow.request` / `follow.accept` / `follow.end` | Request statement `{requester, target, at, since, auth}`; POST omits requester, which is the session account; `since` is the requester's `following` epoch, an integer, and `auth` is `{e, m}` (`follow`), both null if the requester is unsealed. Accept `{requester, target, at, since, auth, sig}`: `since` is the target's `followers` epoch, `auth` op auth, `sig` `{by, e, s}` (`follow-accept`, §4.9), inside the payload, so the op MAC covers it (the device signs, then MACs; only `auth` is outside the payload); all three null if the target is unsealed. End `{requester, target, at}`, no authenticator and no epoch. `at` is a canonical 22-character random request name, not a time. Each account gets an end in its scope/follow view. | `(requester, target, at)`; the projection keeps the newest statement of each kind | The requester may create a request, the target may accept it, either endpoint may end it; a request name belongs to one requester and target and is never used for another request; the requester may state its request again, and the target its acceptance, with the same names against a later epoch (an addition left out or restated, §4.3, §4.11), and every statement of a request or acceptance is kept in the log. Both ids valid; each at decodes to 16 bytes; a sealed requester's `since` is its current applied `following` epoch and a sealed target's its current `followers` epoch, and `auth.e` the current applied root of its account, else `stale_key`; `sig.by` is the target and `sig.e` its current applied root, else `stale_key`; `sig.s` 86 characters. An end may precede delivery of the request and remains a tombstone for it; an acceptance, or a request stated again, of an ended request is refused. |
| `bucket.assign` / `bucket.unassign` | Assign `{bucket_id, account_id, at, since}` with op auth: `at` a fresh 22-character random assignment name, `since` the bucket's epoch, an integer. Unassign `{bucket_id, account_id, at}` naming the assignment it ends, no authenticator and no epoch. Special actions, not SET elements. | `(bucket_id, account_id, at)` | Own live bucket with an applied epoch; the account an admitted follower; `at` decodes to 16 bytes and names one bucket and account (an assignment made again keeps its `at`, §4.3; every statement of an assignment is kept in the log and the projection keeps the newest, as for follows); an assignment's `since` the bucket's current applied epoch and `auth.e` the current applied root, else `stale_key`, for the device holding it to redo; an assignment that an unassignment already names is refused. An unassignment may precede delivery of its assignment and remains a tombstone for it; it never grants access. |
| `key.grant` (account) | `{kid, to, c}`; `to` = `account:<id>/<exchange kid>` or `key:<kid>` | `kid\|to` | `kid` is the author's applied audience or card epoch; an account recipient is effective in that family now (§4.3: an accepted follow for `followers`, `following` and `friends`, both directions for `friends`, an admitted follower for a bucket) and `to` names the exchange key of the recipient's current applied root, else `stale_key`; a key recipient is a current epoch of one of the author's families other than `open`, for a card epoch. Delivered to the recipient account as a `key` view. |
| `key.share` (account) | `{rid, to, x, c, split}`; `to` = `account:<id>/<exchange kid>`; `split` = the split's description `{epoch, alg, public, shares}` (§4.9 "The split's id": `shares` one `[holder, x, hash]` per friend, sorted by holder, `hash` 43 characters), the same in every share of the split, from which a friend's device recomputes `rid` (E0e r11, §5.8 "What a holder keeps") | `rid\|x` | Stage 4. Pushed only in the batch of the `friends` root whose `recovery` holds `rid`'s split and whose reason is `friends:<rid>` (§5.8, D-508); the recipient is a holder of that split, `x` an integer, 1 ≤ x ≤ holders, the batch's shares having distinct `x` and one per holder, so the `x` are exactly 1 to `holders` (`x = 0` would be the secret itself, §4.9), `c` 168 characters (the ECIES wrap of 33 bytes), and `split` the same in every share of the batch, its `epoch` the root's, its `alg` and `public` that `recovery` entry's, its `shares` naming exactly that entry's holders in order, each with its share's `x` and a 43-character `hash`, else `bad_input` (the server can't recompute a hash; friends' devices do). Whether the recipient is a mutual follow with no block (D-345, D-506, `conflict`) and whether `to` names the exchange key of its current applied root (`stale_key`) the server answers at `POST /recovery/shares/check` before the root is signed (§5.8 step 2), never at the root's push, so a holder who changed in between never refuses a signed root. Delivered to the holder as a `key` view while the split is current (§5.8 "The current split"); never to a holder that is no longer a mutual follow or that blocks or is blocked by the author. |
| `key.history` (space, stage 4) | `{kid, author, covers, after, parent, segment, grants, at, sig}` (§9.4 History keys, D-512, E0e r11): `covers` = `{from, until}` received times, inclusive; `after` the kid of the live epoch current when it was made, `parent` that epoch's exact record reference (§4.4), `segment` its segment (null on the original chain); `grants` a wrap list (§4.9) of `[to, c]`, `to` = `account:<id>/<exchange kid>`, `c` the ECIES wrap of the key (context `space:<id>`); `sig` by the author (`space-history`, §4.9). Immutable; projected into `space_history`, rebuilt from the log | `kid` | Stage 4. The space is shared or a DM (an internal space has none, D-513, `bad_input`) with an applied epoch 1; the author is the op's account and `sig.by`, a current participant wrapped in `after`'s `grants` or by an applied account-addressed grant of `after` whose `via` is not `read` (else `conflict`); `sig.e` the author's current applied root (else `stale_key`) and `sig.s` the length of the author's signing algorithm (D-504); `kid` 22 characters, used by no record of the space; `at` a valid HLC; `after` the space's current live epoch, `parent` its exact reference and `segment` its segment (else `stale_key`); `0 ≤ from ≤ until ≤` the applied time of the space's epoch 1, `until < 2⁵³` (else `bad_input`); no current participant's entitlement floor inside (`from < f ≤ until`), the author's own floor aside (a history key seals only its author's messages, which the server serves to their author whatever its floor, `visibility.rs`; so an author who left and came back without `history` still seals its own old messages; E0e r12), and no overlap with an applied `key.history` of the same space, segment, author and `sig.e` that has no current floor inside (else `conflict`, checked in the same transaction); `grants` sorted with distinct `to`, the author among them, each other one a current participant entitled to the whole of `covers` by the projected floors, each at the exchange key of its current applied root (else `stale_key`), each `c` the length of that key's algorithm, and every current participant so entitled that has an applied root and no applied `reset` root wrapped (one with no root, or one that has reset at any time, may be left out: the author's person may not have accepted that reset, §4.7, and the server can't tell, so it tests for any reset on the account's chain, not for a newest root that is one; E0e r12; else `conflict`, so no author, a guest included, makes a key that leaves out an entitled member with keys who never reset; a wrap is taken only while the key's signature counts, §9.4 *Taking one*, so it does not by itself guarantee reading: §9.4 *What is left*, E0e r14); and when the author is a guest of a shared space, at least one of `grants` is a current member's (else `conflict`, E0e r13: a guest can't share, D-492, so a key wrapped to no member could never reach one, and the reset allowance above would otherwise let a guest leave out every member who ever reset; a member author's own wrap is a member's). A later grant of it is a **history share**, the `key.space_grant` branch with `via: history` (that row). Delivered to every current participant in full, as `key.space_epoch` is. |
| `key.sealed` (account) | `{scope,device,epoch,kid,root,at,state,limit,mac}`. Head and authority checkpoint (§4.4). | scope\|device | Own op device; space once or currently participated in; current applied root; valid HLC; null epoch, kid and state together, else an applied live epoch with matching kid and complete state pages naming its exact statement; atomically compare limit to the current register and check the pinned pair's row and canonical-byte totals (§4.4), else refuse conflict; 43-character MAC. Reduce before count (D-472). |
| `key.space_check` (space, E5) | `{mode,head,reason,refs,request,sig,proof?}`. A request names the guest's observed head, reason (`admission`, `membership` or `exposure`) and sorted distinct evidence refs. Optional proof contains only a referenced public space epoch/grant; validate its exact digest, space, shape and signature before use. A reply repeats reason/refs, names the request statement ref and the member's applied head. | op id | Current participant, same-space head, at most 16 typed public refs per request (one disputed row or exposure per request), null request only in request mode. A reply requires a present epoch writer, current head and matching request. Check current signing root and author. The verifier repeats §4.4; neither message grants a key. |
| `key.space_page` (account) | `{scope,id,kind,row,left,right,height,count,bytes}`, immutable pages (§4.4). | id | Own account, valid space, state or limit kind, typed row. Verify digest, child scope/kind/order (null or previously applied child, including the canonical empty tree), AVL heights, counts, byte bounds and size as in §4.4. Duplicate identical page is idempotent. |
| `key.space_limit` (account) | `{scope,device,root,prev,limits,mac}`, boundary register (§4.4). | scope | Own account and space once or currently participated in; 43-character MAC; current root, exact previous version and complete limit pages. Compare and replace atomically with the standalone register bounds (§4.4); check the author, preserve existing observations and accept only that device's journal additions or the §4.4 rebuild/compaction. Check shape, applied op references and CAS on the server; devices independently check membership intervals, cut evidence and live dependencies. |
| `card.set` (account) | Ordinary `{space_id?, of_type, of_id, card, color?, avatar_blob?}`; heir selector `{space_id?, of_type: "member", of_id, variant: "heir", selector_id, read_from, read_until?, written_from?, written_until?, as_ids, source, card}`, with no `color` or `avatar_blob` (§4.5). `card` is a Card envelope (for a selector, of an array with one ordinary member card per `as_ids` entry, in order) or null to evict. Carries op `auth` (§4.11). All selector structure is plain; source is server-only. | ordinary `space\|type\|id`; selector `space\|member\|id\|heir\|selector_id` | Own subject; space participation for a space card; selector only for member, with no `color` or `avatar_blob`; own selector id, own as_ids (1–32 ordered distinct ids) and source remaps; finite integer millisecond bounds and valid intervals; `auth` present with `auth.e` the current applied root, else `stale_key`; an audience or space card's envelope `k` is the current applied epoch of the account's `card` or `card:<space>` family, else `stale_key`. At every release recompute all applicable mappings, exact ordered as_ids and source, withholding a disagreement. Delivery is limited by ordinary card eligibility and the released identity revision. |
| `key.space_epoch` (space) | `{epoch, kid, reason, after, parent, segment, members, sources, terms, grants, by_term, at, sig}`; `reason` ∈ `start`, `restart` (D-495, D-497), `leave`, `join`, `revoke` (a participant account's revoking change, §4.2); `after` = the kid of the live epoch it succeeds, null only for the space's first; `members` = the accounts it is for, a JSON array of `[account id, role]` pairs sorted by account id, `role` ∈ `member` (the owner and present members; both accounts of a DM) or `guest` (active guests), D-492; `grants` = a wrap list (§4.9) of `[to, c]`, one per validated recipient with a verified exchange key; omit wraps for carried unresolved rows, `to` = `account:<id>/<exchange kid>`, `c` the ECIES wrap of the space-epoch row of §4.9; `at` = the writing device's HLC; `sig` by the writing account (`space-epoch`) | epoch | Author’s `by_term` matches its current authorized term; author may write epochs in this space (owner in an internal space; present member in a shared space or DM — never a guest) and `sig.by` is the author; `sig.s` 86 characters and `sig.e` is the author's current applied root epoch, else `stale_key`; `kid` 22 characters; `at` a valid 26-character HLC; `reason = "start"` if and only if `after` is null (`else bad_input`); no `covers` (`else bad_input`; E0e r11); `epoch` = latest + 1, else `conflict`; `after` is the kid of the space's current live epoch (null only when it has none), and that epoch has no live successor yet, else `conflict` (these two are availability rules: devices hold the chain by §4.11); `parent` matches the applied predecessor statement (null at start); `sources` aligns one-for-one with members with §4.4 source tags or same-space grant references, all `admit` at start or restart; `segment` null initially, new kid at restart, otherwise equal to the current live segment; for restart apply all §4.4 Start new chat keys checks atomically; `terms` aligns with members, current membership origin id for a member, null for a guest; refuse a reused space kid; `members` are pairs sorted by distinct valid account ids, each `role` `member` or `guest` (unsorted, duplicate or other `bad_input`), each role the account's participation now (`member` for the owner and present members, `guest` for an active guest), else `conflict`, every id a current participant (§4.4: present members or active channel-override guests — in a DM, `{A, B} ∩ participants`, so `[A]` after B leaves via `space.leave`; `start` with "Seal now" may omit keyless participants; live successors apply §4.4 Deciding each successor row), else `conflict`; for every ordinary live successor, check each omission against the parent in the same transaction (§4.4 Server apply); a `leave` requires an evidenced end of last access for at least one omitted holder, else `conflict` (§4.4 "Own epochs"); each `grants` entry names an account in `members` and the exchange key of that account's current applied root, else `stale_key` (§4.4 "Which exchange key a wrap goes to"), every embedded recipient meets §4.4 Nested older keys; at most one per account, `c` 167 characters; else `bad_input`. Delivered to every current participant in full, from epoch 1, whatever its join time or gaps (§4.4 Delivery). |
| `key.space_grant` (space) | `{kid, to, c, at, target?, role?, term?, via?, by_term?, sig?}`; `at` = the writing device's HLC; `sig` by the granting account on an account-addressed grant (`space-grant`) | `kid\|to` | `at` a valid 26-character HLC; `kid` is an applied epoch of this space, or the author's own applied `card:<space>` key (stage 4: or an applied `key.history` of this space, in a history share only, below); `sig` is present if and only if `to = account:...` (`sig.s` 86 characters when present, absent for `to = key:...`, else `bad_input`); `c` is 167 characters when `to = account:...` and 80 characters when `to = key:...` (`else bad_input`); for an account-addressed grant (`to = account:...`) other than a history share, `kid` is an applied space epoch (never `card:<space>` or a `key.history`, else `bad_input`), require `target` = the exact epoch statement for kid, a signed `role` and `term` consistent with current participation, and `via` = `admit` for a chosen admission or `roster` / the exact admission grant ref for a rewrap (same recipient, target and role), or `read` for a historical reading grant of an older live epoch (required whenever target is not current live; no holder authority; never `history`, which only a history share has, else `bad_input`); require the author's current authorized `by_term`; omit all admission fields and `by_term` on key-addressed grants; the author may grant in this space (owner in an internal space, present member in a shared space or DM — never a guest), the recipient is a participant in the space and is entitled to that epoch (§4.4 Entitlement, D-160/D-454/Q54), every reachable older space epoch passes §4.4 Nested older keys for this recipient (else `forbidden`), `to` names the exchange key of the recipient's current applied root, and `sig.by` is the author and `sig.e` the author's current applied root epoch, else `stale_key`; for a key-addressed grant (`to = key:<target_kid>`), `<target_kid>` is the space's **current live** applied epoch (never an obsolete epoch, else `stale_key`; `kid` and `<target_kid>` never a `key.history`, else `bad_input`), and either `kid` is the author's **current** applied `card:<space>` epoch (any participant may write its own; obsolete `card:<space>` is `stale_key`) or `kid` is an applied older epoch of this space and every affected recipient is entitled to every newly reachable older epoch (§4.4 Nested older keys, atomically with the write) (D-160/D-454, else `forbidden`). **History share** (stage 4, §9.4 Sharing old history, D-512, E0e r12): `{kid, to, c, at, target, via, by_term, sig}`, with `kid` an applied `key.history` of this space and `target` that record's exact reference, `via` = `history`, no `role` and no `term` (each absent or null, signed as empty text, §4.9; E0e r14), `to = account:<id>/<exchange kid>` only, `c` 167 characters; the signer a present member (in a DM either person; never a guest, D-492, else `forbidden`) with its current authorized `by_term`, `sig.by` the author and `sig.e` its current applied root (else `stale_key`); the recipient a current participant entitled to the whole of that key's `covers` by the projected floors (else `forbidden`) and `to` the exchange key of its current applied root (else `stale_key`); that key's `segment` the space's current one (else `stale_key`); none of the epoch, admission, role, term or Nested older keys checks above (a history key is a leaf; else, for a `via: history` on any other kid, a missing `target`, or a non-null `role` or `term`, `bad_input`, E0e r13; a null one is read as omitted and signs the same bytes, E0e r14). The server can't check that the signer holds the key; devices count a share only as §9.4 *Taking one* says. Delivered to every current participant, account-addressed ones in full whatever the participant's join time or gaps (§4.4 Delivery): the other participants need the signed record to know who holds an epoch (§4.11), and `c` opens only for its recipient. |

Server tables (projections, rebuilt from the log; one migration): `key_root`, `key_wrap`,
`key_device`, `key_recovery`, `key_token`, `key_audience`, `key_carry`, `key_grant`, `key_share`,
`key_sealed`, `space_page`, `space_limit`, `space_check`, `card`, `space_key`, `space_grant`, `space_history` (stage 4, E6); plus `op.auth` (§4.11), `device.seal_key`,
`device.seal_alg`, `device.seal_sig`, `device_link` (§5.2), `recovery_request`, `recovery_release` (§5.8),
`op_reseal` (§9.4), `account.sealed_at`, `account.needs`. The projections keep each record's algorithm
fields beside its keys, with no `CHECK` on their values, so a later stage adds a value without a
migration (D-504).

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
`keys::due`'s and are the one write a stopped device makes. Stages 2 (signed off) and 3 (draft,
not signed off) add: new epochs, each key change as one batch (with a root change, its carry and every family's
successor; §4.11); grants to authenticated members that have none; card rewrites; never mass
entity restatement; values whose authenticated
audience changed and that the device which changed it didn't finish resealing; and (stage 3) a
`key.sealed` checkpoint under the current root for each space where this device holds an accepted
head and has no counting `key.sealed`. It never adds a member,
widens an audience, adds a wrap to a post or grants an older space epoch on its own: those follow
a person's action on one device, which writes them in the same push (§4.11). Fixtures: `fixtures/keys/`.

**Epochs go alone.** A device that makes a new epoch (`key.root`, `key.audience`,
`key.space_epoch`) waits a random 0–30 s (skipping the wait, for a due space epoch only (a successor, or a DM's
`start`), when space writes or held outbox ops wait, §4.4), pushes the epoch record with nothing that depends on
it, and writes nothing sealed or wrapped under the new key until the server acknowledges the
record `applied`. On `conflict` it forgets its key, adopts the winner and reseals anything
pending, except for a root: a root (a root change the person asked for, or setup's) is a
proposal, and `conflict` alone does not settle it, since a push repeated after a restart meets
`conflict` when its own record is applied. The device stops pushing it and keeps it until the
root of that epoch on a chain it adopts shows it applied or discarded; it is never written again
on top of the winner, a discarded one is told to the person, who does it again (§4.2, §5.1 step
4), and an unsettled or discarded proposal pins nothing. For roots and audience/card epochs, the stage 1/2 guarantee applies:
A winning epoch carries in the same op what every holder needs to adopt it, so it
strands nobody if its writer stops right after: a root its `wraps` to its whole roster and the
recovery keys made with it (`recovery`); an audience or card epoch its `ring`, which every device of the
account opens (follower grants are then `keys::due`'s on any of them).
A space epoch carries `grants` to validated recipients with verified exchange keys. A row
can remain unwrapped under §4.4 rule 3. The space sender applies the current write decision even after a winning epoch. Every record that depends on an epoch names it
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

**Algorithm names (D-504).** Every encryption key record or seal-key registration that carries
a public key names its algorithm in a field beside the key (the enrolment key
`device.public_key` is outside D-504, below):

| Where | Key | Field |
| --- | --- | --- |
| `PUT /devices/seal-key` and `device.seal_alg` (§4.1); `key.device` (§4.8); `POST /recovery/requests` and `recovery_request` (§5.8) | the device's seal key | `seal_alg` |
| `key.root` (§4.8), `GET /accounts/{id}/keys` (§4.2) | `exchange_public` (`Xₑ`) | `exchange_alg` |
| the same | `sign_public` (`Gₑ`) | `sign_alg` |
| `key.recovery` (§4.8), an entry of `key.root.recovery` (never an op of its own, D-508) | `public` (the code key or the share key) | `alg` |

The only value accepted in every field is the JSON string `"p256"`. For an exchange, seal or
recovery key it means: the key is a P-256 public key spelled as the 91-byte SPKI above, and a
wrap to it is this section's ECIES (`chorus/v1/ecies`, 167 characters for 32 bytes). For a
signing key: the same SPKI, and its signatures are ECDSA P-256 with SHA-256 as `r ‖ s` (86
characters). One value serves both uses because the field (which slot of which record) fixes
the use; a later value is defined for the slots it may fill. The private halves (PKCS#8, the
recovery secret) are of the algorithm their public half's field names.

**Algorithm checks, in order.** One order everywhere: §4.1's registration, the §4.8 rows
(`key.root`, `key.device`, `key.recovery`), §5.8's request and holder read, §8.2's ingest and
every device reading a record. A failure stops at the first step it fails.

0. On a sync push, the version gate (§9.1) runs first: a device below it gets
   `upgrade_required` for every op it pushes, whatever its fields. `PUT /devices/seal-key` and
   `POST /recovery/requests` are HTTP calls with no gate and start at 1.
1. The field missing, `null`, or not a JSON string (a number, an object): malformed,
   `bad_request` (a device refuses the record as malformed).
2. A string the slot does not accept: `unsupported_alg`.
3. The key not a key of that algorithm: for `p256`, not the canonical 91-byte SPKI above, or a
   point not on the curve: `bad_point`.
4. Only then anything that uses the key: comparing a `key.device` with the device's registered
   seal key, a request tag, a `kid`.

Steps 1 to 3 are shape checks: on an op they come before any check against stored state
(`conflict`, `stale_key`).

Over HTTP, `unsupported_alg` and `bad_point` are `400`, as `bad_request` is; API.md's error list
gains both with E2a.

- A missing field, or one that is not a JSON string, makes the record or request malformed
  (step 1). Key records are new in E2, so no record lacks the field legitimately and none is read
  with a default.
- A string the field does not accept (today anything but `p256`; compared as bytes, so `P256`
  and `p-256` are refused too) is refused `unsupported_alg`: by the server at ingest, and by
  every device reading the record or another account's statement (§4.7), whatever the server
  accepted; another account's statement with such a value is unverified (§4.7), so nothing is
  wrapped to its key and no signature by it counts. A device never guesses an algorithm and
  never falls back to another key; a stage that defines a value brings its own build gate
  (§9.1) for accounts that use it.
- The key is then parsed by its algorithm (step 3): for `p256`, the rule above (`bad_point`).

*Where it is bound.* No statement gains the field: no MAC, signature, tag, fingerprint or
`kid` of §4.1 and §4.9 changes by a byte, so E1's statement builders and vectors stand. It still
can't be swapped. Every statement that names a key covers its whole SPKI, whose algorithm
identifier (the fixed 26-byte prefix above: `id-ecPublicKey` with `prime256v1`) names the
algorithm, and the statement's purpose and position name the slot (the seal key in `seal_sig`,
`device`, `approve`, `request` and `link`; `Xₑ` and `Gₑ` in the root fields; the recovery key
in `recovery`; `G_e₀` in the recovery secret; `Gₑ` in `proof` and the fingerprint). Within a
slot each value has exactly one key spelling and no two values share one, so the covered bytes
fix the value, and a reader refuses a field that is not the value its key's bytes have (for
`p256`: the field is `p256` and the key the P-256 SPKI). A later stage must keep this: every
value it adds spells its keys as a DER SubjectPublicKeyInfo whose algorithm identifier differs
from every other value's in that slot (a hybrid key exchange has its own composite OID, ML-DSA
its own). The same rule keeps `kid(Q)` one value per key across algorithms, so `kid(Q)` stays
the hash of the key's SPKI as above.

*How operations pick it.* From the key's record, never from the thing made with the key:

- A wrap "to" a public key (the ECIES rows of the wrap table) uses the algorithm of its
  recipient's key: `device.seal_alg` (the same as the device's `key.device.seal_alg`) for
  `device:<id>`, `key.recovery.alg` for `recovery:<rid>`, the `exchange_alg` of the recipient's
  verified root statement (§4.7) for `account:<id>/<exchange kid>`, the request's `seal_alg` for
  a release. The wrap carries no algorithm: its `to` (and a roster's or grant's kid) names the
  key, the key's record names the algorithm, and the opener knows its own key's. So the ECIES
  wrap, the wrap AD, wrap lists and the envelope (§3) are unchanged.
- A signature `{by, e, s}` uses the `sign_alg` of the root `by` and `e` name. `seal_sig` is by
  the device key, which belongs to enrolment (`device.public_key`, ECDSA P-256), not to these
  records, and stays outside D-504.
- Every length this document gives for an ECIES wrap (167 characters; 168 for a share or a
  release) or a signature's `s` (86) is `p256`'s: a server or device check of one uses the
  length for its recipient's or signer's algorithm, which today is always those numbers.
- Symmetric wraps, envelopes, MACs and the HKDF labels involve no public key and have no field.
  Version labels (`chorus-mac/1`, `chorus-sig/1`, `chorus-wrap/1`, `chorus/v1/…`) stay as they are.

**Algorithm agility.** What a later stage would add, not specified here: first a hybrid key
exchange (for example P-256 ECDH with ML-KEM-768, both secrets fed to the wrap key) as a new
value of `seal_alg`, `exchange_alg` and the recovery `alg`, because harvest-now-decrypt-later
threatens wraps: a root wrap the operator stores today opens later if P-256 falls. Signatures
are less urgent but not short-lived: a root's `self` and `chain` are checked again whenever a
device restores, recovers or verifies archived history (§4.7), so a forged one would matter
for as long as those checks run; post-quantum signatures (`sign_alg`) would come after, before
P-256 signatures can be forged. The order, the combiner and the QR guidance here are
illustrative. Its wrap is a new ECIES row with its own HKDF label and length (an ML-KEM-768 ciphertext
is 1088 bytes, its public key 1184; an ML-DSA-65 signature 3309), so it would meet limits this
design sets: a root carries its roster's wraps in one op, so the 256 KiB per-op payload cap (`op::validate`, §8.3)
bites before the 500-op / 1 MB push frame (SYNC; triage "Stage 1 merged into lane E"); the
3000-byte notification payload (§6.2) carries no root roster; the QR codes,
which carry no public key today and should not start to, and the web budgets of §10 (WebCrypto
may not offer ML-KEM, and a wasm implementation counts against the wasm budget (640 KB gz, D-524, D-542)). None
of that needs a change to a record's shape: the stage adds values, their rules and fixtures.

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
| a history key to an account (`key.history` `grants`, a history share; stage 4) | ECIES to its exchange key | kid(`K`) | `account:<id>/<exchange kid>` | `space:<id>` |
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

`e₀` is the epoch of the root this recovery key is made with (the root whose `recovery` carries
it), and `G_e₀` that root's signing key: the anchor of §5.7. Every recovery key is made together
with a new root (a code at setup, at a sign-out, after a recovery, on its own or at a reset; a
split with a `friends` root; §5.1, §5.6, §5.7, §5.8, §5.9, D-508), drawn before that root is
signed, and anchors at it, never at the root below (E0e r9).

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
| `sealed` | `key.sealed.mac` | lp(scope) lp(device) u32be(epoch, 0 if null) lp(kid, empty if null) lp(at) lp(root) lp(state, empty if null) lp(limit, empty if null) |
| `space-limit` | `key.space_limit.mac` under the named root's Kmac | lp(scope) lp(device) lp(root) lp(prev, empty if null) lp(limits) |
| `audience` | `key.audience.mac` | lp(family) u32be(epoch) lp(kid) lp(root) lp(ring) lp(prev, empty if null) ls(members, sorted) lp(open, empty if absent) |
| `root-carry` | `key.root.carry_mac` (stage 2) | u32be(epoch) lp(kid) lp(carry, empty if null) lp(posts, empty if null) u64be(seen, 0 if null): the root's own number and kid, then its carry identifier, its post fingerprint and the cursor it was computed at (below); `seen` is null exactly when `posts` is, so the empty `posts` tells a null `seen` from 0 |
| `op` | an op's `auth.m` (§4.11) | u32be(auth.e) lp(id) lp(kind) u32be(v) lp(scope) lp(entity_id, empty if none) lp(hlc, its 26-character text) lp32(canonical payload) |
| `follow` | a follow request's `auth.m` | u32be(auth.e) lp(target account id) lp(at) u32be(since) |

Texts are the record's own strings (ids, base64url values as their ASCII). The canonical payload
is core's canonical JSON of the payload as sent, envelopes included (serde_json, compact, object
keys sorted): every platform gets it from core (wasm on the web), never from its own JSON writer.

Stage 2 account-authority authenticators have exactly `{e, m}`. `e` is an integer 1..2³²−1, the
number of the root whose `Kmacₑ` makes `m`. The account id in the MAC frame is the op's owning
account, or the request's `requester`. `v` is the payload version integer, not an inferred
current version. All MACs use the root named by `e`, not a key chosen from unauthenticated server
metadata. There are no renewals: an op refused before it was stored is sealed and MACed again
under the current root with the same id, kind and HLC (§4.11), and is then simply that op.

```
refs(ops) = u32be(count) ‖ (lp(ref) lp(digest)) × count
```

Refs are sorted by their ASCII bytes with none twice; an empty list encodes `00 00 00 00`. An
addition's `since` is an integer in its op's canonical payload, and so in its `op` MAC; a
request's `since` is in its own `follow` MAC as `u32be`. A named `follow.end` or
`bucket.unassign` has no MAC or signature statement: its whole payload is the fields in §4.8 and
its only authority is a veto. An accept's `at` and `sig` are covered as payload, not as an op
time: its `sig` is made first and sits in the payload, and its `auth.m` is over the payload with
it; `scope` and `entity_id` in its frame are the op's own, as for every op.

A reference is `op:<op id>`; op ids cannot contain `:`. The record digest is:

```
digest = b64(SHA-256("chorus-authority/1" 0x00 lp32(canonical authority object)))
```

The authority object is exactly `{id, kind, v, scope, entity_id, hlc, payload, auth}`; an absent
entity_id is JSON null, and so is the `auth` of an op that carries none (a `key.sealed` or E5 `key.space_limit`, whose
authenticator is the `mac` inside its payload): the key is always present, never omitted, so
every implementation hashes one object. It excludes every server-assigned field, including seq, account_id and
device_id. For `space.create` the `payload` leaves out `name`, `icon` and `description`, so sealing
it in place (§9.4) keeps its digest (D-498). All numbers, strings, nulls, arrays and objects use §3.1/§3.4's strict canonical JSON
rules. Hashes are full 32-byte SHA-256, carried as their 43-character texts; `lp(digest)` uses
that text, not decoded bytes. Ref resolution must find the exact digest: any other op under the
same id is a different authority object and counts for nothing.

The carry identifier, `key.root.carry`, is over every part of the carry, in part order:

```
carry_id = b64(SHA-256("chorus-carry/1" 0x00 lp(root) u16be(parts) refs(ops)))
```

`root` is the new root's kid text and `ops` the whole sorted list, the concatenation of the
parts' `ops` in order of `part`, so the identifier fixes the whole list and the number of
parts, not where the list is split between them: two splits of one list into the same number
of parts have one identifier, which is harmless, since devices count the list, not its parts. The root's
`carry_mac` (`root-carry`, above) is what authenticates it; a part has no MAC of its own. A carry
never names itself, a root or another carry; it directly names any older originals it preserves,
even across several roots. A carry holds at most 2³² − 1 refs and 2¹⁶ − 1 parts.

The post fingerprint, `key.root.posts` (D-338), is one digest over one entry per post:

```
posts_id = b64(SHA-256("chorus-posts/1" 0x00 lp(root) refs(entries)))
```

`root` is the new root's kid text. `entries` is the list of `[post id, digest]` for every post
p that has a `D_i(p)` (§4.11 "Posts"), `digest` being the record digest (`chorus-authority/1`,
above) of `D_i(p)`; it is sorted by post id as ASCII bytes with none twice, and encoded as
`refs` above with the bare post id (no `op:` prefix) in place of the ref. An empty list encodes
`00 00 00 00`. Like a carry it is a `refs` list counted by u32be, so it holds up to 2³² − 1
entries; the 65 535-entry limit above is for `ls` lists and `lp` inputs, and the entries' ids
and digests are each far below it. `seen`, the cursor the list was computed at, is in
`root-carry` beside it as u64be; both are null at `setup` and `reset` and in a root written by
a device that disagrees (§4.11). The fingerprint is under `carry_mac`, so only a holder of the
new root makes one; it is never split and never grows with the number of posts in the batch.
A filtered audience view has exactly the canonical JSON object `{family, epoch, kid, prev}`;
`prev` is always present, null at epoch 1 and at a family's first epoch after a reset; a
recipient takes a null `prev` as the start of what it can walk, whatever the epoch's number.
For `family: "open"` it additionally has `open`.
Its owning account and record kind are the view coordinates, not extra fields in this object.
There is no MAC or signature on this filtered object: its MAC needs hidden membership. A
recipient opens its grant with wrap AD `what` = that record's `kid`. It opens epoch n's `prev`
with `what` = the `kid` of epoch n − 1's filtered record, which it must hold first, `to` =
`key:<kid of epoch n>` and `context` = `prev`; after each opening it checks that the opened key's
kid equals that `what`. A withheld record for n − 1 stops the walk there (availability). This supports reading, not authenticated authorship or authority to grant new keys.

Stage 2 adds one signature purpose, `follow-accept` (below): a target's acceptance, which the
requester checks through §4.7 with the target's signing key of epoch `sig.e`. The unchanged
public root statements (`root`, `root-self`) are the signatures used to verify recipients'
exchange keys (§4.7); the table below fixes their fields. `space-epoch` and `space-grant` remain stage 3 and are not required for account audiences.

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
| `space-epoch` (`key.space_epoch.sig`) | the writing account | lp(space id) u32be(epoch) lp(kid) lp(reason) covers lp(after, empty if null) lp(parent, empty if null) lp(segment, empty if null) ls(member account ids, sorted) ls(their roles, in that order) ls(sources, in that order) ls(terms, empty text for null, in that order) grants lp(by_term) lp(at) |
| `space-check` (`key.space_check.sig`) | the requester or answering member | lp(space id) lp(mode) lp(head) lp(reason) ls(refs) lp(request, empty if null); each ref is its typed canonical text (`op:<id>` for an applied root/membership op, `stmt:<digest>` for a signed statement); include no private journal identifier |
| `space-history` (`key.history.sig`, stage 4, E0e r11) | the author | lp(space id) lp(kid) lp(author) u64be(from) u64be(until) lp(after) lp(parent) lp(segment, empty if null) grants lp(at) |
| `space-grant` (`key.space_grant.sig`) | the granting account | lp(space id) lp(kid) lp(target) lp(to) lp(c) lp(role, empty for a history share) lp(term, empty if null) lp(via) lp(by_term) lp(at); a history share (stage 4, E0e r12) signs `via` = `history`, so its bytes never equal an epoch grant's |
| `follow-accept` (`follow.accept.sig`, stage 2) | the target account (the frame's account id) | lp(requester account id) lp(at), `at` the request's 22-character name, not an HLC |

The **root fields**, one statement for `self`, `chain` and `mac`:

```
u32be(epoch) lp(kid) lp(p) lp(SPKI(Xₑ)) lp(SPKI(Gₑ)) lp(reason) lp(at)
```

The account id is in the frame (`lp(account id)` of the MAC or the signature). `at` in every
statement but `follow-accept` is the 26-character HLC text, and a record carries it as that text. The roster and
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

`covers` is `u8(0)`: since E0e r11 no `key.space_epoch` has a range (stage 4's history keys are `key.history` records, §9.4), and the byte stays so a live epoch's statement keeps its bytes. `grants` is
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
vouch    = b64(HMAC-SHA256(Ka_h, "chorus-recovery-vouch/1" 0x00 lp(account id) lp(request id) lp(device id) lp(SPKI(seal key)) lp(holder account id) lp(rid)))
proof    = b64(HMAC-SHA256(Ka, "chorus-approved/1" 0x00 lp(account id) lp(device id) lp(kid(RKₑ)) lp(SPKI(Gₑ))))
```

Each is 43 characters; `device id` is the requesting device's (for a recovery request, the
keyless device N's, which it knows before it asks); `kid(RKₑ)` is its 22-character text. The
device publishes its tag with its request (`approve` with `PUT /devices/seal-key`, `request` with
`POST /recovery/requests`). A holder sends `vouch` with its release (§5.8 step 6; stage 4): there
`request id` is the id the server gave N's request, and `rid` the split's as the holder's device
keeps it (§5.8, "What a holder keeps"). `rid` stands for the whole split (below), so the vouch
covers the anchor, `public` and every share through it (E0e r11).

**One code per friend.** A recovering device reads the holders from the account's current
split (`key.recovery {kind: shares}`, §5.8), draws a separate 10-byte `a_h` for each holder h (in the order of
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

**The split's id** (stage 4, D-511, E0e r11). A split among friends is named by a hash of all of
it, so one 43-character text in a signed root statement fixes every part:

```
share hash = SHA-256("chorus-share/1" 0x00 lp(account id) lp(holder account id) u8(x) lp(y))      32 bytes, y the share's 32 bytes
rid        = b64(SHA-256("chorus-split/1" 0x00 lp(account id) u32be(e₀) lp(SPKI(G_e₀)) lp(SPKI(public)) u16be(n) ‖ (lp(holder account id) u8(x) ‖ share hash) × n))
```

The n friends (2 ≤ n ≤ 5, D-511) are in the order of their account ids' text, ascending; `x` and
`y` are each friend's share (`u8(x) ‖ y`, Shamir, below); `public` is the share key's public half,
and `e₀` and `G_e₀` the epoch and signing key of the `friends` root the split is made with (its
anchor, the same as in its recovery secret). That root's reason is `friends:<rid>`; a root that
turns friends off has reason `friends:<tag>`, `<tag>` the base64url of 32 fresh random bytes,
which names no split. The split's **description**, carried by every share of it (§4.8
`key.share`), is `{epoch: e₀, alg, public, shares}`, `shares` one `[holder, x, hash]` per friend in
that order, `hash` the base64url of its share hash; with it and the account's root of `e₀`, anyone
recomputes `rid`. The threshold is always 2 (D-511) and is not in `rid`: no reader takes it from a
record. A share hash gives nothing away: each `y` is 32 bytes nobody can guess, even knowing
another share.

**The friends vouch for the split** (stage 4, E0e r10, r11). A keyless recovering device has
nothing of its own that says which split is its account's: the description, the releases and the
roots all reach it through the server, and anyone can wrap to its seal key. The person's codes give
each friend h and N a key only they share, `Ka_h`, so trust also runs back the other way: each
release carries `vouch` over the request and the `rid` the friend's device checked against the
account's own signed root when its share arrived (§5.8 "What a holder keeps"). N counts a release
only when its vouch verifies and its share matches its hash in `rid`, and recovers on 2 such
releases from different friends (§5.8 step 7). The purpose label
(`chorus-recovery-vouch/1`, holder to N) differs from the request's (`chorus-recovery-request/1`,
N to holder), so neither can stand for the other, and the `request` tag's bytes are unchanged. A
vouch names the request id, N's device and its seal key, so one made for another request or
device does not verify, and each request draws fresh codes. The server sees tags and vouches but
not `a_h`: a vouch for a split of its own needs `a_h`, which it can only guess online, once each
time a person types the code on a holder's device, against 2⁸⁰ codes, or grind offline from a tag
as above. The friend's device keeps the typed code only while it approves. A dishonest friend
vouches only as itself; why one, with the operator, cannot steer N and two can is in §5.8 ("What it
holds against").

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

*Stage 2, the account half: signed off 2026-11-17 (E0c round 7, D-338). Stage 3, the space half (a pointer to §4.4): signed off 2026-12-06 (E0d revision 9). Its paragraph "Root recipients" is stage 1 and restates §4.2.*

Ops are not signed as a whole (§3.7), and the server can write any op into any scope. So nothing
the server alone can write may make a device give a key to someone new, seal for a wider
audience, or seal under a key the device didn't get from a holder. What decides those is
authenticated: with the account's MAC key `Kmacₑ` (only its devices hold the root) where only the
account's own devices act on it, and with an account's signing key `Gₑ` (checked by others
through §4.7) where other accounts act on it.

**In a sealed account's own scope.**

An audience-setting op or addition carries `auth = {e, m}` outside its payload, computed after
sealing (§4.9, purpose `op`): `m` is made with `Kmacₑ` of root `e`. The required kinds are
`follow.accept`, `bucket.assign`, `card.set` and any op carrying `visibility`,
`field_visibility`, `default_visibility` or a member state's `audience`.
Audience parts are independent merge keys: an entity's `visibility`, each `field_visibility`
entry, a field's default and a state's audience. A sparse change to one part changes no other.
History without authenticators remains display data and never authorizes a wider write. No
comparison with the first root's `at`, an op's HLC or another device's clock classifies authority.
An invalid authenticator fails the record; one under a root not yet held waits. Each audience
part is decided among the account's ops for that part whose `auth` verifies under a root on
the adopted chain since the last reset, whichever root that is, and whether or not the entity is
deleted or archived: the greatest by root number (`auth.e`) wins, then by the ordinary merge
among ops under that root, so an op under a lower root never wins over one under a higher root,
whatever its HLC (as for cards, §4.5, and post visibility, §4.6). Ops without `auth` take no
part (display data, above). The winner counts if it is under the current root, or older and named by the current
root's carry (below); otherwise the part has no authority and new wider values for it seal under
`P`. So an older-root op that isn't carried gives nothing, but keeps its merge position: it can
make its part private, never wider. A `field_visibility` entry that no authenticated op has set,
or whose winner sets it to null, has no audience of its own: it takes the `visibility` part's
decision, as D-486 says (§2.2), and so is never wider than that part.

**A refused write is redone, never renewed.** The server stores nothing it refuses. It refuses
an authenticated op whose `e` is not its current applied root, an addition whose `since` is not
the family's current epoch, and a value sealed under a key that is no longer current
(`stale_key`, §4.8, §8.2). The device holding that op in its outbox syncs and, for a space
write, waits for the §4.4 current write decision to allow release. It then seals it again from
its plaintext (§8.2) under the current keys and MACs it under the current root, keeping its id, kind, HLC and the person's
choices, with `since` set to the current epoch for an addition, and pushes it again. Its merge
position is the current root, then its own HLC, as for any op, so a later action by another device still wins. (A
`post.set_visibility` refused for `conflict` is not redone but rebuilt as a new op, §4.6.) It
drops the op instead, and says so in Sync issues ("Your change to … didn't go through; make it
again if you still want it"), when a known end, unassignment or block cancels the addition or
the thing it changes is gone. Outside two repairs that their own rules name, no device writes
an op again for another device, and nothing is restated across roots: an op the server applied
counts under its own root until the next root change, and after it only if that root's carry
names it. The two repairs are an applied addition a successor left out, which its writer makes
again, or any device of the account while the addition's root is still current (§4.3 "An
addition left out"), and an acceptance that any device holding the current root signs again
(below, "Signing an acceptance again"); each is a new statement under the current root and
epoch with the same names, never a refused op redone.
**Follows.** `POST /follows` takes `{target, at, since, auth: {e, m}}`. Here `at` is a fresh
random 16-byte request name encoded as 22-character base64url, not a date, and `since` is the
asking account's current `following` epoch. The server forwards these unchanged in the incoming
`follow.request` and the asker's `follow` view. The MAC is made by the asking account, purpose
`follow`; an unsealed asker sends `since` and `auth` null. A request is the asker's addition to
its own `following`: it is admitted, pending, until accepted or ended, and the asker's
successor snapshots keep listing it. `follow.accept {requester, target, at, since, auth, sig}` is
the target's addition to its `followers`: `since` is the target's current `followers` epoch,
`auth` its op MAC for its own devices, and `sig` its signature (`follow-accept`, §4.9) for the
requester. A requester treats its request as accepted only with a `sig` that verifies under the
target's signing key of epoch `sig.e` on the target's chain it has verified since the target's
last reset (§4.7); the server's word, or an `auth` it can't check, is never enough. So the operator
alone can't make a requester grant its `following` or `friends` key to an account that didn't
accept. A signature by an epoch below a revoking change of the target still counts: an acceptance
made just before a sign-out stays good. A device of the target signed out since could, with the
operator, sign an acceptance the target never made; that gives the target's current devices the
requester's key, wrapped to its current exchange key (§4.7), and nothing to the signed-out device.
**Signing an acceptance again.** A requester can't count an acceptance made while the target
was unsealed (no `sig`), nor one signed before the target's last reset (its signing key is not on
the chain the requester verifies since then). So any device of the target that holds its current
root signs again each acceptance of its account that its current `followers` snapshot lists and
no end names, when that acceptance has no `sig` by a key on its account's chain since the last
reset: a `follow.accept` with the same `requester`, `target` and `at` (from the stored
acceptance), the current `since`, `auth` and a new `sig` (`keys::due`, so it happens at first
sealing, after a reset and on whichever device is online, and again if refused). The snapshot,
under the account's current root, is the authority: a device signs no acceptance for an account
its snapshot doesn't list. The requester's person sees nothing new; after the target's reset the
requester counts it once its person has accepted the target's new key (§4.7).
`follow.end {requester, target, at}` ends only that named request, for ever. Either endpoint can
end it; each account receives the end in its scope or `follow` view and applies it to its own
families. A request counts unless an end names its exact `(requester, target, at)`. A new
attempt has a new `at`; no time comparison can revive an ended request. Removal authenticity is
unnecessary: a forged end only removes access. The server never substitutes an account's current
request name for the one an end actually names. A request or acceptance refused for a stale
`since` is redone (above), keeping its `at`; one a successor left out is made again (§4.3 "An
addition left out"), also keeping its `at`. Each statement counts against its own `since`, and
an end vetoes every statement of the request it names.
**Buckets.** `bucket.assign {bucket_id, account_id, at, since}` with `auth` is a named addition to
`bucket:<id>`: `at` is a fresh random 16-byte assignment name (22 characters, as a request's),
`since` the bucket's current epoch, an integer. `bucket.unassign {bucket_id, account_id, at}`
names the assignment it ends and needs no authenticator; like an end, it is a veto for ever, in
every epoch, on that assignment alone, and assigning the account again takes a new `at`. A
replayed or redone assignment therefore can't outlive its unassignment, whatever `since` it
carries. These are special actions in E4 (today's catalogue uses SetAdd/SetRemove), keyed by
their names, not whole-payload SET element keys: redoing an assignment with a new `since` can't
leave a second set entry. A bucket member must be an admitted follower: ending the follow
removes it from every bucket in the same batch. An end initiated by the other account is applied
by each account to its own families; neither ever uses the other account's epoch numbers.
**Family membership.** Use §4.3's numbered snapshot plus eligible additions, less known
removals, before granting anything. A removal is complete only after the successor snapshot is
applied. The successor's members are the device's admitted membership with the removal applied,
including every addition it has seen; an honest server refuses a successor that keeps a removed
account (§4.8), and the device syncs and builds it again; an addition it hadn't seen is made
again afterwards (§4.3 "An addition left out"). Friends are
the accounts admitted to both `followers` and `following`; a follow ended in either direction
takes the account out of `friends` too. Re-following requires a new request and acceptance. A
stale successor can keep a removed member, on a device that hadn't seen the removal, until a
device that knows the removal sees the snapshot (§4.3); §1.3 admits it.
**Audiences.** A wider-than-private write needs a counting authenticated op for its audience
part and a current family key. Otherwise it seals under `P`. Display continues to project the
last audience and content the device knows; waiting for authority does not relabel existing
items or posts as "Only us". A value newly sealed under `P` is marked as waiting to share; after
authority arrives the device may reseal that pending value for the authorized audience. It
never silently adds wraps to an existing post. At first sealing, devices authenticate the
existing displayed audiences only as part of the setup work or the person's audience action;
until then those audiences authorize nothing. No device infers an audience from unauthenticated
history after setup.

**A key change is one batch.** Everything one cause changes about the account's keys is pushed
as one batch, which the server applies whole or refuses whole: a root change is its `key.root`,
its `key.carry` (every part) and a successor epoch of every existing family under the new root,
open, card and empty families included; a removal is a successor of every family it affects,
with the card family's when an account leaves the last of A's families (§4.3, §4.5); a member
account's revoking change is a successor of every family it was granted under its older
exchange key, and the card family's when §4.7's test makes it due. The device builds the whole batch, persists it and
pushes it; it waits the random 0–30 s of "Epochs go alone" (§4.8) only before the first push of
a batch that every device may find due at once (a removal or revocation it learned by syncing),
never for a root change the person asked for and never before pushing a refused batch again;
it writes nothing sealed or wrapped
under a key in it until the server acknowledges the batch `applied`. This is the one way stage 2
departs from "Epochs go alone": the records of one change travel together, so no record of it is
ever applied without the others. Grants of the new keys to member accounts are separate ops
after it, which any device of the account may write (`keys::due`).

**What the server refuses.** The server refuses a batch only where applying it would grant or
keep something an applied removal excludes, would let an op count that the previous root didn't,
or would break the epoch order. It never refuses a root for its post fingerprint (§4.11 "Posts"). Exactly, from plain fields (`conflict` unless named otherwise):

1. an epoch in it that is not its family's `latest + 1` (for the root, stage 1's checks);
2. a successor whose `members` lists an account outside the account's admitted membership of
   that family (§4.3), which the server computes from applied requests, acceptances,
   assignments, ends and unassignments, all plain;
3. a carry part missing, malformed, over 256 KiB or out of order, or an identifier that is not
   the SHA-256 of §4.9 over the parts (the server computes it);
4. a carry ref that is not one of: (a) an applied op of the account that carries `auth` and is
   of an audience-setting kind, never a post kind; (b) (stage 3, §4.4) an applied `key.sealed`
   of the account whose `device` no root of the account since its last reset names in
   `revoked`, with no other ref of the carry naming a `key.sealed` of the same (scope, device);
   (c) from E5 (D-493), an applied `key.space_limit` of the account, with at most one
   ref per space, even when the original updater is being revoked (clients rebuild per §4.4).
   Refuse a ref whose digest differs from the stored authority object (§4.9, `auth:null`
   for either space type), or that was
   not written under the previous root (`auth.e` = this root's epoch − 1; for either space type, its
   `root` the previous root's kid) and is not named, with that digest, by the previous root's
   carry. This is the one statement of the test: §4.8's `key.carry` row and §8.2 refer to it. A register need not be latest and its omission cannot refuse the batch.

Nothing else. The server doesn't project which op wins a part, and doesn't refuse a carry that
leaves an op out or names one that has since lost its part, or a successor that leaves an
account out: each of those can only narrow what counts on devices (an op left out of the carry
gives no authority, and one that lost its part still loses it, by the merge rule at the start of
this section; an account left out gets no grant). So no action that reaches the server while a
batch is built or waits can make it refused, except a removal of an account the batch keeps;
each retry takes in the removals it was refused for, and only a further removal of a listed
account, which needs a new end or unassignment each time, can refuse it again. A busy account's
root change, removal or revocation is never starved by additions, audience changes, posts or E5 register updates. A space register that races this carry is reconciled under the new root by its surviving writers (§4.4). These are
availability checks: a device refused for the root itself drops its
whole batch, and the person redoes the change that caused it (stage 1); a device refused for a
successor or the carry syncs, rebuilds them from what it now knows and pushes the batch again,
changing in the root only `carry`, `posts`, `seen` and `carry_mac` (the root's keys,
`roster`, `self`, `chain` and `mac` stay the same); a device refused for a removal or revocation
batch syncs and builds it again if it is still due. Devices never rely on these checks: they
verify every record themselves.

**What a late action costs.** An action applied after the batch's writer last synced is not
lost silently. A late addition is made again (§4.3 "An addition left out"). A late
audience-setting op under the previous root isn't in the carry, so after the root change it
counts for nothing and, while it wins its part, leaves that part private; its own device lists
it in Sync issues for the person to make again under the new root (D-320's rule: "Your change
to … didn't go through; make it again if you still want it"). Nothing turns wider.

**Carrying authority across a root change.** `key.carry {root, part, parts, ops}` lists, as
sorted `[ref, digest]` pairs, the winner of each audience part on the rotating device, by the
merge rule at the start of this section (deleted and archived entities' parts included, so a
restore keeps its authority), when that winner counts there now: written under the previous
root, or named by the previous root's carry. A part whose winner doesn't count is left out and
stays private. A
digest binds the exact authenticated bytes (§4.9), since a signed-out device can forge an
older-root MAC under a carried id. The carry names the original records and gives them no new
merge position. Family snapshots, additions and requests are not carried: the new root's
successor of every family, in the same batch, lists its members. Posts are never carried; one fingerprint per root fixes them (below).
From E5 the carry also names, for each `(scope, device)` the new root does not revoke, the
reduced space checkpoint on the rotating device (the greatest MAC-verifying one by
`(root_epoch, op.hlc, op.id)`, §4.4, D-472), omitting `(scope, device)` when that winner is null
(Forget) or does not count; a checkpoint wins no
part and counts only by §4.4's rule, which reads the carry as below. From E5, the rotator also names the applied space registers it observed; §4.4 defines reconciliation across Forget and its own device sign-outs.

A carry longer than one op's 256 KiB payload limit is split in its sorted order into parts `0`,
`1`, … `parts − 1`, each fitting the limit, all in the same batch. Nothing is left out for size.

The root names its carry: from E4 every `key.root` carries `carry`, the carry's identifier over all
its parts (§4.9), and `carry_mac`, a MAC under the new root (`root-carry`) that binds that
identifier to the root's number and kid. `carry` is null if and only if the root's reason is
`setup` or `reset`; the reason is under the root's own MAC (§4.2). There is exactly one carry per
root, written by the device that writes the root, in the root's batch. No other device writes
one, and there is no fallback: the carry is applied with its root or not at all.

A device counts an older-root op under root e only through root e's carry: the parts it holds
must hash to the identifier `carry_mac` verifies, and each named op must be fetched, match its
digest, verify under its own root on the adopted chain since the last reset, belong to this
account, and have been written under root e − 1 or named, with the same digest, by root
e − 1's carry (so a carry can't bring back what the carry before it dropped). A named op that
is missing, changed or outside that set counts for nothing; the others still count, each only
while it wins its part. A
device that has adopted a root but doesn't yet hold its verified carry and successors (they were
withheld from it), or that meets a root other than `setup` or `reset` with no carry although
the account had a family epoch or (stage 3) a `key.sealed` checkpoint or `key.space_limit` before it (only an older build
or a dishonest server makes one),
makes no family epoch or wider write from it: new
wider values seal under `P`, wait to share (Audiences, above), and the existing screen stays as it was.
A root with no carry in an account that had no family epoch or `key.sealed` checkpoint before it (see also §4.4, Account boundary register)
(an account sealed before E4 that rotated its root before its first E4 device) carries nothing, and
that first E4 device
writes epoch 1 of every family under it as at first sealing (§4.3).
Setup and reset have no older authority to carry; their first authenticated snapshots and
audience actions are written under their own root. After a reset nothing written before it
counts or takes a merge position on any device (only roots since the last reset verify), and the
next root's carry can name only ops under the reset root (§4.8), so the pre-reset log never
enters a carry test. Carrying pre-sealing history is forbidden.

**What hiding does.** Honest devices racing never widen anything and never lose an action
silently (above). A server that shows a device an older state and accepts what it
writes from it can still make that view the account's: hiding a narrowing op leaves the older
wider audience in force on that device until a rotation, and if that device rotates the root,
the narrowing is left out of the carry and the wider audience counts on every device not shown
the narrowing (a device that holds it keeps the part private, since the narrowing still wins
its part, uncarried); hiding a
removal and its newer snapshot keeps the removed follower in that device's old snapshot, and in
any successor it writes. Each is undone once a device that knows better sees it: the device
whose own applied action is neither carried nor superseded (each device keeps a durable record
of the ops it authored) lists it in Sync issues for the person to make again (D-320's rule, never
an automatic restatement); a device that knows an end or unassignment still in force removes
that member again, since removals are vetoes (§4.3). Until then the wider view is in force, and
what was sealed for it can't be recalled. Hiding an addition narrows access. These are freshness
limits, not MAC failures; nothing here detects them, and a rotation does not prove freshness.

**Posts (D-338).** Posts are not carried op by op: each root change fixes every post's
visibility with one fingerprint, `key.root.posts` (§4.9), over the ops its writer had synced,
which `key.root.seen` marks; `carry_mac` binds both. A post's **visibility ops** are its
`post.create` and `post.set_visibility` ops whose `auth` verifies under a root on the adopted
chain since the last reset (deleted and archived posts included; ops without `auth` are display
data). "Greatest" below is by root number (`auth.e`) first, then the ordinary merge. For a root
i, `D_i(p)` is the op root i fixes for post p:

- if root i's `posts` is null (a `setup` or `reset` root, a root written by a device that
  disagrees, below, or one rotated before the account's first E4 device), none, for every post,
  and there is nothing to check;
- otherwise the greatest of `D_{i−1}(p)` and p's visibility ops under root i − 1 whose `seq` is
  at most root i's `seen`.

Root i's fingerprint lists `[p, digest of D_i(p)]` for every post that has one. Under the
current root k, a post's **counting ops** are its visibility ops under root k and `D_k(p)`;
nothing else counts. Its **decider** is the greatest of them, and its audience and current item
key are the decider's (§4.6). So an op under an older root that no root fixed never counts
again, on any device, whatever its HLC.

- **Writing it.** The writer of root i builds the list from `D_{i−1}` and the applied ops it has
  synced through its cursor of the account's scope (SYNC §4.4), which it puts in `seen`; never
  from its outbox. It pushes the root batch before any of its own pending ops; one of those under
  root i − 1 is then refused `stale_key` and redone under root i (above), where it counts. The
  server checks nothing about `posts` or `seen` beyond their shape, so no post, edit or
  visibility change on another device can get a root refused: a sign-out always gets through.
- **An op the root didn't fix.** A visibility op under root i − 1 applied after the writer's
  `seen` (in the seconds between its sync and the root landing) isn't fixed and doesn't count
  under root i. Its device (each device keeps a record of the ops it authored) sees that its
  `seq` is above root i's `seen`, and lists it in Sync issues for the person to make again
  (D-320's rule: "Your change to … didn't go through; make it again if you still want it").
  Until then the post has no authority if that op is its greatest (below): closed, never wider.
- **Checking it.** Each device checks every root since the last reset, in order, at adoption;
  a device that links later or was offline through a rotation does the same from the ops it
  syncs. At root i with `posts` it builds the list from its `D_{i−1}` and its visibility ops under
  root i − 1 with `seq` at most `seen`, and compares the identifier. There is one computation and
  one order (the server's `seq`), and a list that matches is the writer's list (SHA-256): the
  operator, by adding, withholding or renumbering ops, can only make it differ. The device keeps
  `D_i` (a post id and an op id per post) and each visibility op's digest, computed once when it
  syncs the op; a device that has checked a root never computes it again.
- **A restored server.** A restore keeps the seqs of the ops in the backup and gives new ones to
  the ops pushed again after it (SYNC §7.3). A root in the backup marks the same ops as before.
  A root written after the backup was taken may not: a device that checks it for the first time
  on the restored server (one linked since, or one that hadn't checked it yet) may find the ops
  renumbered and disagree. Devices that had checked it keep their `D_i`. That is the restore
  limit: it can only make a device disagree, which fails closed (below).
- **When they disagree.** If the identifier differs, the device can't tell which post differs.
  From root i on, a post whose decider on this device would be under a root below i has no
  authority there; Sync issues says "Your devices disagree about who can see some of your
  posts", and nothing is restated by itself. The device carries on with its own list in place of
  `D_i`, and agrees again at the first later root whose list it computes the same, at the latest
  the next root without `posts`. A root it writes while it disagrees has `posts` and `seen` null:
  it fixes nothing, so every device, it included, has `D` none at that root and they all agree
  again. Every post last changed before that root then has no authority until the person sets
  its audience again (its displayed audience stays; an edit makes it private), and each device
  says so once in Sync issues ("Your devices disagreed about who can see your older posts; set
  a post's audience again to share it beyond you"). Closed, never wider, and it converges. There
  is no approval path: no device can tell which post differs.
- **No authority.** While the post's greatest visibility op of all (the op the server takes as
  deciding, which a `post.set_visibility` must name in `based_on`, §4.6) is one that doesn't
  count, or no op counts, the post has no authority: its displayed audience stays as it was, an
  edit is preceded by a `post.set_visibility` to private (`P`) based on that op, and only the
  person widens it again. The device that wrote an op that doesn't count lists it in Sync issues
  for the person to make again (D-320's rule).
- **Editing after a root change.** Before editing or adding a wrap after a root change, the
  editing device writes `post.set_visibility` under the current root in the same push before the
  edit, from the decider's audience, naming in `based_on` the op the server takes as deciding;
  it makes a new item key (§4.6). An honest server refuses it if another change to the post's
  visibility came first, and the device rebuilds it from that change if that change counts
  (§4.6). It is a new audience action by the person editing this post on that device, not a
  background repair of another device's state. The UI keeps the post's displayed audience while
  the operation waits; it does not label all old posts private. A device shown a stale post
  audience, by a server that then accepts its restatement, can authorize that stale audience on
  edit; this is within §1.3's limit.
- **Cost.** The batch grows by `posts` (43 characters) and `seen` (an integer), whatever the
  number of posts; the server does no work for them. At 10,000 posts the list is about 730 KB
  (entry: lp of a 26-character id and of a 43-character digest), one SHA-256: 0.44 ms measured
  on the owner's PC (1.7 GB/s), an estimated 1–4 ms on a phone (ARMv8 SHA-2 instructions,
  0.2–1 GB/s). The record digests are computed once per op as it syncs; computing all 10,000 at
  once (1.3 KB canonical objects, 13 MB) took 0.2 s in Python on the PC, estimated 0.1–0.3 s in
  core on a phone, once, for a device that links later. Measured with a script over synthetic
  `post.set_visibility` objects; E4 records the phone figure (§10).
- **What remains.** A device signed out since, with the operator, can no longer change the
  audience of a post untouched since the rotation on a device that has adopted the rotation: an
  op it writes under the root it held is fixed by no successor and doesn't count; if it is the
  post's greatest op it only leaves the post without authority (private on edit, the person
  told). What the root's writer had synced when it wrote the root counts, as with the carry: an
  op written under the old root before then, even by the device being signed out, and a post
  audience the writer was shown in an older state (§1.3 steps 3 and 5). A device not yet shown
  the rotation still counts the old root's ops (§1.3 step 5). An honest change applied in the
  seconds between the writer's sync and the root counts for nothing and is listed to be made
  again. The operator can make a device disagree (by adding, withholding or, after a restore,
  renumbering ops); that only closes: the device's edits make posts private, and a root it
  writes leaves every older post without authority until the person sets it again.

- **Root recipients** are stage 1 and are §4.2's: a root is wrapped only to its roster and to the
  additions under it, each name to the key its roster or record gives, never to a name revoked by
  a root on the device's chain since the last reset. Nothing is restated after a rotation for the
  root's sake.

**In a space.** Stage 3's rules (which space epochs a device accepts, holders and counting
signatures, checkpoints, who grants and rotates, catching up, withholding) are in §4.4 (draft,
D-470 to D-478). They replace what this paragraph held before: checkpoints with `gen` and "Use
this device's copy", a starting point ordered against the account's latest join, rules (a) to
(c), and invitations, whose cases are now §4.4's asks.

**What is left.** Before an account or a chat is first sealed there is nothing to authenticate
with: the first epochs are granted to the followers, bucket members and space members the server
shows then, which the person sees in those lists (§1.1); after a reset, the account's first
epochs under the reset root are made the same way (§4.3); an existing shared space is sealed by its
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
   audiences and the cards (stage 2); existing plain DMs whose other side is sealed are sealed
   automatically by a device of either side that knew them as plain chats (stage 3, §4.4 DMs,
   D-491). If D
   stops before any of it, stage 2's audiences and cards are due again from the root on any device
   that holds it (`keys::due`); none of it is needed to read or write the account's private data.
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

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

1. B makes a request with a fresh `at` and, if sealed, its current `following` epoch in `since`
   and its MAC. A accepts that exact request and writes `follow.accept` with A's current
   `followers` epoch, `auth` and `sig`. A may also assign B to a bucket against the bucket's
   current epoch (§4.11). Each addition is independent; one the server refuses for a stale
   `since` is redone by the device that holds it, with the same names.
2. A grants each family B is effective in, at its current epoch, to B's current verified
   exchange key (§4.7): `followers`, `friends` if both directions count, and the bucket. If B
   has no exchange key, the grant waits; any device of A can finish it once B has one. No new
   membership is invented by this repair.
3. B's own authenticated request, once A's signed acceptance verifies on B's devices, makes A
   effective in B's `following` and possibly `friends`, and B grants those keys to A. A request
   replayed after its named end authorizes neither. An acceptance that reached the server is in
   every later snapshot, even if the device that made it is lost: the successor's writer lists
   it, or, if it reached the server after that writer last synced, it is made again (§4.3 "An
   addition left out"; across a root change only by the device that made it, else the person
   accepts the same request again on another device). One that never reached the server never
   happened, and the person accepts the request again on another device. An acceptance A made
   while unsealed, or before A's reset, carries no `sig` B can count; A's devices sign it again
   at A's first sealing or after the reset (§4.11 "Signing an acceptance again"), and B's
   devices count it from then on (after a reset, once B's person accepts A's new key).
4. The server checks delivery membership and sends only B's grants, the filtered family records
   `{family, epoch, kid, prev}` (plus `open` only for that family), and eligible key-addressed
   card grants. B opens them, walks `prev`, and opens the views and cards it is sent.
   A keyless B sees "@a's posts are sealed; set up encryption to read them".

### 5.4 A follower is removed or moves between buckets

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

1. Either side ends the exact request by `at`, or blocks. Delivery stops immediately and null
   views evict what B may no longer see. The device stops new writes for every affected family
   until its removal batch is applied. Removals need no MAC, never grant access, and are vetoes
   for ever on what they name.
2. A's device writes successor epochs for the affected `followers` or `following`, `friends`
   and buckets, listing only remaining admitted members, with the card family's when B leaves
   the last of A's families, as one batch (§4.11). It then grants the new keys; after a card
   rotation all cards are resealed. A verified revoking change of B's root rotates, the same
   way, every family whose current epoch was granted to B's older exchange key, and the card
   family when §4.7's test makes it due.
3. Moving from b1 to b2 is an unassignment naming B's b1 assignment and a new authenticated
   assignment to b2 with b2's current epoch. The b1 successor, without B, is applied before any
   further write there; B receives b2's current key. A b2 assignment refused for a stale `since`
   is redone by the device that holds it, unless it knows of an unassignment naming it. A
   bucket move does not rotate the card key while B remains in another family.
4. Pending reveals are replanned as today (D-115). Ceilings and notification preferences change
   delivery, not keys. A hidden removal can leave B reading a misled device's new writes under
   its old family key, and a rotation from that stale view keeps B until a device that knows
   the removal sees it (§1.3).

### 5.5 Joining and leaving a space

*Stage 3: signed off 2026-12-06 (E0d revision 9).* The rules are §4.4's.

1. Invite with `history` (`POST /spaces/{id}/members`, D-160), or a channel-override guest added
   with `history` (D-454) into an already-epoched space, joiner with a verified exchange key: the
   inviting device (or owner for an internal space) creates the membership or override and, in the
   same action, grants every epoch it holds that the recipient is entitled to (account-addressed
   `key.space_grant`, signed). No new epoch. (When an internal space first gets a guest and has
   no epoch yet, `channel.set_permission` lands first so the guest has `scope_access`, and the
   owner's device pushes `start` naming owner and guest; pre-epoch messages remain under `P` for
   good, D-513.)
2. Invite without `history`, a channel-override guest added without channel-override `history`
   (whose entitlement starts at its D-454 `let_in_at`), or a joiner/guest with no verified
   exchange key (with or without `history`): the epoch-writing holder (owner in an internal space;
   a present member in a shared space) writes a `join` successor listing the holders it keeps and
   the joiner/guest, wrapping only to validated recipients with verified keys. A keyless
   participant's devices show "Set up encryption to read this chat"; once its key verifies, any
   eligible writer that verifies the admission can serve its first wrap (§4.4 rule 3); older epochs,
   with `history`, come from the inviting device's kept intent or from whoever gives `history`
   (step 5).
3. The joiner's/guest's devices ask ("@x added you to S", §4.4); the device the person opens it on
   accepts it and writes its checkpoint, and the account's other devices start from it (L2).
   Every participant device, on accepting a new epoch, writes its own checkpoint and wraps its
   space card key under the epoch. A join or channel override the server writes with no
   epoch-writing holder's action gives nothing. (If `start` did not follow an internal space's
   first `channel.set_permission` because the owner's acting device stopped, `keys::due` on the
   owner's devices creates `start`.)
4. Leave or removal (a member via `space.leave`/`space.remove`, or a guest losing its last
   channel `view` override and `scope_access`): the server stops sending at once; any device of a
   holder that may write epochs there (the owner in an internal space; any remaining present member
   in a shared space/DM — non-owner internal-space guests and shared-space guests are exempt)
   writes a `leave` successor after the random wait (skipping the wait when writes wait; nothing
   new is sealed or pushed under the old head meanwhile), granted to
   the holders it keeps; each participant account starts a new epoch of its space card key and
   reseals its cards. A rejoin cancels a leave not yet applied: the server refuses (`conflict`) a
   `leave` that leaves out no account absent now, and a device whose `leave` lost a race writes one
   again only if one is still due on the winner (§4.4 "Own epochs"). An inviting device whose
   joiner (invited with `history`) is left out of a `leave` applied after the invitation grants it
   the new epoch (§4.4 rule 1); for a joiner invited without `history`, it writes a `join`
   successor on top of that `leave` instead.
5. `history` given later (or channel-override `history` later toggled on for a guest per D-454):
   the device of the person who gave it (or owner for an internal space) grants the older epochs
   it holds and that the recipient is entitled to.
6. A participant account's revoking change: §5.6 steps 3 to 5. A new space or a DM: §9.2 and §4.4.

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
3. *(Stage 2 signed off 2026-11-17; stage 3, the spaces, a draft, not signed off.)* D1 starts new epochs of every audience family (empty ones included) and the card keys
   in the stage 2 root batch. After it applies, evaluate §4.4 on each space head. Only when
   its evidence makes a `revoke` due and D1 is an eligible epoch writer does D1 send that
   fresh space epoch with its grants, alone, signed under the new root. Stage 2 first writes the
   carry of §4.11 and binds every family epoch to it; it never mass-restates entity audiences. For stage 1, only this: `P` changes with the root (§4.2).
4. *(Stage 2 signed off 2026-11-17; stage 3, the spaces, a draft, not signed off.)* Other accounts' devices see the revoking root change (§4.7) and rotate their own audience
   families and card keys the account is in (§4.3, §4.5; open point 8). For spaces each observing device applies the same §4.4 evidence test. For a due head
   an eligible writer sends its successor after the random wait (immediately when writes
   wait); a guest follows the member-check path. An unknown row holds writes and triggers
   repair. A sign-out with neither exposure nor another positive ground causes no rotation.
   The server applies one successor per epoch (§4.8). A waiting guest can request a member check; §4.4 covers disagreement and its person-opened exits.
5. D3 learns it was signed out at renewal and erases its copy, keys included, at `wipe_at`
   (D-152). The root's part needs no finishing: step 2's op is complete by itself. If D1 stops
   after applying the stage 2 root batch, the carry and family successors have already landed together. Any remaining holder can serve outstanding grants (§4.11); stage 3 devices recompute what is due on the current space head before releasing writes (step 4).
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
   an account whose only device is D1, the person keeps both. A new split among friends is made after the root, as its own `friends` root (stage 4, §5.8, D-508). If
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
by the root the new one is made with, and a turned-off split by its `friends` root (§4.2, §5.8). After an approved reset (§5.9) the old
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

### 5.8 Recovery with friends (any 2)

*Stage 4: not signed off. Do not build from this section.*

The person picks 2 to 5 recovery friends, and any 2 of them can help a new device of the person's
back in (D-511). The number needed is always 2: never a setting, never shown as a choice and never
asked for at recovery, so nothing the server sends can lower it. Recovery friends change only with
a root of the account, as a code does (D-508).

**The split.** The account's recovery secret (§4.9) is wrapped under `Kf`, 32 random bytes split
into one share per friend, any 2 of which give `Kf` back (Shamir, §4.9). The split's id `rid` is a
hash of everything a friend or a new device has to agree on (§4.9 "The split's id"): the account,
the anchor (`e₀` and `G_e₀`, the root the split is made with), the share key's `public`, and each
friend's account id, `x` and a hash of their share. The root that makes the split carries `rid` in
its signed reason, `friends:<rid>`, so the account's own signing key names the one split it made,
in the statement any account can fetch (`GET /accounts/{id}/keys`). A root that turns friends off
has reason `friends:<tag>` with a random tag, so other accounts can't tell setting up, replacing
and turning off apart (§1.2). "A `friends` root" below is a root whose reason starts `friends:`.

Setting up or replacing friends:

1. On a device holding the root, the person picks 2 to 5 accounts that follow them **and** that
   they follow (D-345), each with a verified exchange key (§4.7; the screen offers the fingerprint
   comparison, as Give keys does): "Pick 2 to 5 recovery friends. Any 2 of them can help you get
   back in if you lose your devices."
2. The device draws the next root e + 1 first, so the split anchors at it, then `Kf`, the share key
   pair and the shares; wraps the recovery secret under `Kf` and each share to the exchange key of
   its friend's current applied root (`key.share {rid, to: account:B/<kid>, x, c, split}`, `split`
   the split's description, §4.8); and computes `rid` (§4.9). Before it signs anything it asks the
   server to check the shares: `POST /recovery/shares/check {rid, holders, shares: [{to, x, c}]}`.
   The server answers `forbidden` if the calling device could not write the root (§4.8 `key.root`,
   the author check), `bad_input` if the list is malformed (fewer than 2 or more than 5 holders, a
   holder twice, not exactly one share per holder, `x` not exactly 1 to the number of holders, `c`
   not 168 characters, `rid` not 43 characters or already used), `stale_key` if a share names an
   older exchange key (the device syncs that friend's root, checks it, wraps again and asks again;
   `rid` is unchanged, since it hashes the shares, not their wraps), `conflict` if a friend is not
   a mutual follow now or a block stands either way (D-345, D-506: the device syncs and asks the
   person again), else `ok`. It stores nothing. On `forbidden` the device signs nothing, syncs
   (§4.2) and says "Your recovery friends were not saved: this device has to catch up with this
   account's keys first."; the person chooses again once it holds the newest root. Across
   `stale_key` and `conflict` answers it keeps the e + 1 it drew; if a sync shows the account's
   newest root past e, another device's change came first, so it drops what it drew, never draws
   e + 2 by itself, and says step 3's "not saved" message.
3. Then the change is one proposal (§4.2), made as a new code is (§5.7, "A new code at any time"):
   `key.root {reason: "friends:<rid>", prev, chain, self, mac, wraps, roster, revoked, recovery}`
   at e + 1, its roster the previous root's plus the additions under it the device has verified,
   less what it revokes, plus `recovery:<rid>`; `revoked` naming the split in the previous root's
   roster, if there is one; `recovery` holding the new `key.recovery {kind: shares, threshold: 2,
   holders, epoch: e + 1, mac}`; no device revoked and no session to end. Its push batch is that
   root with its carry and family successors (§4.11) and the checked `key.share`s, unchanged,
   applied whole or refused whole. The server never refuses it because a friend changed after the
   check: one who stopped following, or blocks or is blocked, is left out from that moment (D-506:
   no share delivered, no notice, no release taken) and D-502 offers a remake; one who rotated
   their exchange key takes part as before (the share, wrapped to the earlier key, opens through
   `prev`, §4.2) and nothing is offered; one who reset is still sent the share and notified, but
   their device can't open it (step 8), and D-502 offers a remake. The proposal is settled as
   every proposal is (§4.2). Unsettled: Settings › Recovery friends shows "Saving your recovery
   friends…". Applied: it shows the new friends, and each friend's devices get their share while
   the split is current and show "You hold a recovery share for @a" (What a holder keeps).
   Discarded (another of the account's root changes took e + 1 first, D-320): "Another of your
   devices changed this account's keys at the same moment. Your recovery friends were not saved:
   check them and choose again." What is current then is what the winning root left (The current
   split): after a sign-out, a new code, a token revocation or a recovery, the friends before, who
   keep working until the person chooses again; after another friends change, that change's
   friends, or none if it turned them off; after a reset, none (a reset that wins signs this device
   out; it never adopts the reset by itself, §4.2, and the proposal stays unsettled, §5.9). The
   device learns it lost only by adopting the root that won (or a later one), so it shows that
   root's split however late the news comes. A `conflict` answer alone settles nothing (§4.2).

**Turning it off.** After the warning below, the device makes one proposal: `key.root {reason:
"friends:<tag>", …}`, `<tag>` the base64url of 32 fresh random bytes, with `revoked` naming the
current split and nothing in `recovery`, and no check call. It is settled as in step 3
(unsettled: "Turning off recovery with friends…"; discarded: "Another of your devices changed
this account's keys at the same moment. Recovery with friends was not turned off: check and turn
it off again."). Once it applies the account has no current split: the server stops delivering
the split's shares, takes no requests for it and no releases of it, and a request already open for
it takes no more releases ("Your recovery friends changed while you were asking. Ask again.").

**The current split (D-508).** The account's current split is the `recovery:<rid>` of `kind:
shares` in the roster of its newest root (none if that roster names none): on a device, the newest
root it has adopted; on the server, the newest applied root. A root names at most one. Only a
`friends` root changes it: setting up or replacing friends puts the new split in that root's
`recovery` and roster and names the one before in `revoked`; turning off names it in `revoked` and
adds none. Every other root keeps the previous root's split in its roster and adds none; `setup`
makes none, and a `reset` retires every split before it (§5.9). The server refuses a root that
breaks this (§4.8 `key.root`) and a device refuses such a record (§4.2, "A root record checks
out"). A split is never made apart from a root, so there is no separate record that changes or
turns it off: every device holding a root has the same `Kmac`, so a record made apart from root e
and raced by root e + 1 could not be told from one that a device signed out by e + 1 forged with
the operator (why D-508 replaced the E0e r2 to r7 recovery line).

**Racing another key change.** Two root changes compete for e + 1 and the first applied wins
(D-320). If the friends change wins, the new friends work and the replaced ones are cut off at
once: no later root is wrapped to their split, and the honest server stops delivering their
shares, notifying them and taking their releases; the other change's device is told as §4.2 says,
and the person does it again. If the other change wins, the friends change is discarded (step 3).
A `friends` root is a revoking change (§4.2: the friends it replaces or turns off held the old
root), so other accounts' devices give this account new chat keys as after a sign-out (§4.7).

**What a holder keeps.** A friend's device counts a share only after checking it against the
account's own signed chain, never the server's word: the account's root of the description's
epoch `e₀`, verified on the chain from its pin (§4.7), has reason `friends:<rid>`; `rid`
recomputed from that root's signing key and the share's description (§4.9) equals the record's
`rid`; the description names its own account with the record's `x`; `to` names one of its own
exchange keys; and the share opens with that key (through `prev` if it rotated since) to
`u8(x) ‖ y` whose share hash is the one the description gives it. Then it keeps the account,
`rid`, `e₀` and `x`, and shows "You hold a recovery share for @a". A share that fails a check is
dropped and shown to nobody; one whose root the device has not verified yet stays unshown until it
has. A later root with a `friends:` reason, or a reset, on the chain it verifies retires the split:
the device stops showing it and releases nothing for it ("This recovery share is no longer in
use."). Root `e₀`'s signed statement names one `rid`, and a device that has verified an epoch
refuses any other statement for it (§4.7, "@a's keys changed"), so a friend's device that has
verified `e₀` vouches for no other split at that epoch, whatever later roots it has or hasn't seen.

**Keeping it current** (D-500, D-502):

- **Warn first.** Before the person does something that would drop a friend from the current
  split or leave fewer friends, the device says so and waits for a choice; Cancel keeps
  everything, Continue does it. Unfollowing a friend or removing them as a follower: "@b is one of
  your recovery friends. If you stop following each other, @b can't help you recover any more: N
  of your M recovery friends will be left." Blocking one: "@b is one of your recovery friends. If
  you block @b, @b can't help you recover any more: N of your M recovery friends will be left."
  When fewer than 2 would be left, each adds: "Recovery with friends will stop working until you
  choose new recovery friends." Saving fewer friends than now: "You'll have N recovery friends
  instead of M. Any 2 of them can help you recover." Turning off (Settings › Recovery friends,
  "Turn off"; Turning it off, above): "Turn off recovery with friends? Your recovery code and your
  other devices will be the only ways back in." A warning holds only for what it said: the
  unfollow, remove-follower or block op the device then writes carries `recovery_seen: {rid,
  left}`, the `rid` of the current split on the device when it warned (empty for none) and the N
  it showed, counted by follows and blocks only (a mutual follow, no block either way), as the
  server counts; from E7 the server refuses the op (`conflict`) when the other account holds a
  share of the current split and that split's `rid` is not `rid`, or the number of its friends
  still qualifying after the op by follows and blocks is not `left` (another device saved new
  friends, or another friend stopped following, meanwhile); the device then syncs and warns again
  from what changed. A missing `recovery_seen` counts as none seen. (DATA_MODEL's rows for those
  ops gain the field with E7.)
- A friend stops qualifying only on positive evidence that the mutual follow is over: the follow
  projection shows no accepted follow in one direction (an applied `follow.end` of the accepted
  request that connects them; an end naming an older request after a newer one was accepted
  changes nothing), a block either way, the friend's account deleted, or the friend's accepted
  reset (their old exchange key, and so their share, is gone). An ended follow either way or a
  block also stops the server delivering the share, notifying that friend and taking their
  release, at once (D-506); a reset does not (the friend's device can't open the share and says
  so, step 8). A friend's ordinary key rotation is none of these: the share still opens through
  `prev`, so nothing is offered and a usable split, 2 friends included, is never reported as
  failing. A missing follow record is unknown and changes nothing (D-494). The device rechecks on
  each sync that changes a friend's follows, blocks, account or roots.
- Then the device **offers**, never does by itself, to remake the split from that most recent
  check: Settings › Recovery friends and a Sync issue show "@b can no longer help you recover",
  with "Remake with the friends who remain" (only while at least 2 remain) and "Choose another
  friend"; with fewer than 2 left it shows "Recovery with friends needs at least two friends." and
  "Choose new recovery friends" instead. Either runs steps 2 and 3; just before saving, the device
  checks again, and if anything changed since the offer it shows the new state and asks again.
  Until the person chooses, nothing changes: the old split stays current until the remake's root
  applies, and a friend who no longer qualifies takes no part (D-506). A friend who left keeps one
  share, which alone opens nothing.

Recovering:

4. A's new keyless device N reads the current split's `rid` and description (the `split` its
   shares carry, §4.8) and checks that they hash to `rid` with the signing key of the root `e₀`
   the server shows (§4.9); this only catches a broken record, since N has nothing yet to tell the
   account's split from another (the vouches do that, step 7). It draws one code per friend
   (§4.9, One code per friend), records `until`, its own clock plus 7 days, beside the codes (kept
   across restarts), and asks: `POST /recovery/requests {rid, seal_key, seal_alg, tags}` (`tags`
   the `[holder, request tag]` pairs, one per friend of that split) → the server refuses any `rid`
   but the account's current split (retired, replaced, turned off or unknown) and a fourth open
   request of the account (`conflict`; the person cancels one or waits for it to expire; a
   cancelled or expired request frees its place), stores `recovery_request (id, account, device,
   rid, seal_key, seal_alg, tags, created_at, expires_at = +7 days)`, refusing `seal_alg` and
   `seal_key` in §4.1's order (§4.9 "Algorithm checks", D-504), and notifies each friend that is a
   mutual follow of A now with no block either way (D-345; kind `recovery`, naming A's plain
   handle) and A's own devices (kind `recovery_request`: "Someone asked your recovery friends to
   restore this account. Not you? Cancel it."). Any of A's devices holding the root, and N itself,
   can cancel (`DELETE /recovery/requests/{id}`); the friends' devices then show it as cancelled.
   N keeps the request id beside the codes; a new request draws new codes.
5. N shows one 16-character code per friend ("For @b: XXXX-XXXX-XXXX-XXXX", one line each) and:
   "Call or meet each friend and read them their own code. Give each friend only the code shown
   for them, and never two codes to one person." A friend approves only by typing the code read
   to them. Their device reads the request (account, device, `seal_key`, `seal_alg`) and first
   checks the algorithm: `seal_alg` present, a string, one this build accepts, and the algorithm of
   the exact `seal_key` it read (§4.9 "Algorithm names"); otherwise it releases nothing and shows
   "This request can't be used. Ask @a to start again." Only then does it recompute its own
   `request` tag from the code, that request and its own account id, and refuse on a mismatch
   ("Only approve if @a asked you themselves. Call them and type the code they read you."). Then it
   checks the request's `rid` against the share it keeps (What a holder keeps): a split of that
   account it holds a checked share of, not retired on the chain it verifies; otherwise "This
   recovery share is no longer in use." and it releases nothing.
6. The friend approves: their device opens the share with its exchange key and wraps `u8(x) ‖ y`
   to N's seal key (ECIES, `what = release:<request id>:<x>`, `to = device:<N's device id>`,
   §4.9), computes `vouch` over that request and its own `rid` (§4.9), and sends
   `POST /recovery/requests/{id}/release {rid, x, c, vouch}`. The server stores it as
   `recovery_release {request, holder, rid, x, c, vouch}` (`holder` the caller's account id) only
   if the request is open when it stores it (not cancelled, not expired; else `conflict`, and the
   friend's device shows "This request was cancelled or has expired."), `vouch` is 43 characters,
   the caller is one of that split's holders and a mutual follow of A now with no block either way
   (D-345), `rid` is the request's, the split is still the account's current split and `x` is the
   caller's share's; one release per friend. A request whose split stopped being current takes no
   more releases; N says "Your recovery friends changed while you were asking. Ask again."
7. N reads `GET /recovery/requests/{id}` for the request it opened → `{id, device, seal_key,
   seal_alg, created_at, expires_at, releases: [{request, holder, rid, x, c, vouch}]}`, and uses
   the answer only if `id`, `device`, `seal_key` and `seal_alg` are its own request's. Before
   `until`, it judges each release on its own. A release is **valid** when its `request` is N's
   request id and its `rid` the request's, `holder` is a friend in the description with that `x`,
   its `vouch` verifies under the `Ka_h` of the code N drew for that friend (§4.9), and `c` opens
   (its AD from the request id and `x`) to `u8(x) ‖ y` whose share hash is that friend's in the
   description. Any other release is ignored: never an error, and it never ends the request. Once
   valid releases from 2 different friends are in, N erases every code, combines `Kf` from those
   two (§4.9, Shamir), and opens the `private` of the split's `key.recovery` (its `public` the
   description's). The recovery secret must be this account's, with the private half of `public`
   and an anchor (`e₀`, `G_e₀`) that gives `rid` again with the description; if it doesn't open
   or doesn't match, the server sent another record: N keeps `Kf`, says "Still getting this
   account's keys…" and reads it again. Then it accepts roots from that anchor as §5.7 step 3
   says, with `recovery:<rid>` of this split for the code key's (D-508), and there are four
   outcomes:
   - A root after the anchor on the chain from it (each one's `chain` verifying) has a
     `friends:` reason: the split was replaced or turned off since (only those leave a split out,
     The current split, above). "These recovery friends are no longer active (they were replaced
     or turned off)." Nothing is adopted.
   - The account's roots since its newest reset start at a `reset` above `e₀`. A reset has no
     `chain`, so N can't tell a real one from one the operator made: "This account may have been
     started over on another device. Use your recovery code, or start over." Nothing is adopted.
   - A wrap that is missing or doesn't open, or a gap in the chain, is neither of those: N adopts
     nothing, keeps the recovery secret it opened (as §5.7 step 4 keeps the code's) and syncs
     again ("Still getting this account's keys…").
   - Otherwise every root after the anchor carries the split in its roster, so each has a wrap to
     it, and N adopts when the newest root shown opens by that wrap. A server that withholds the
     newest roots altogether can leave N on an older root the person really had, as with the code
     (§5.7, §1.1).
   After either of the first two, N cancels the request (`DELETE /recovery/requests/{id}`, so it
   no longer holds one of the three open requests), erases every code, the releases and what it
   opened from them, and offers the recovery code (§5.7; a friends change keeps the code key,
   §4.2) or Start over (§5.9) (E0e r12). After the fourth,
   N certifies itself and wraps the root to itself (§5.7 step 4), and keeps the root in its
   keyring. Only then does it `DELETE /recovery/requests/{id}`, so a stop before that loses no
   release; then it asks §5.7 step 5's question and offers a fresh split (steps 1 to 3, anchored
   at that new `friends` root), which retires the old one.
8. When `until` passes, or the request is cancelled, before 2 valid releases: N stops taking
   releases, erases every code, says which friends have not answered and offers a new request,
   the recovery code (§5.7) or Start over (§5.9). A friend whose share no longer opens (they reset)
   sees "This recovery share can't be opened any more" and releases nothing. A friend who only
   rotated their exchange key opens it through `prev` and releases as usual.

**What it holds against.** The server holds the shares (each sealed to its friend), the requests
and the releases (each sealed to N). None of it opens anything. The operator can make a device in
A's account and ask; it would need, for each friend it asks, that friend's code, which only the
person reads out (§4.9).

- *Fewer than 2 dishonest friends, with the operator, cannot make N adopt a false account.* N
  needs valid releases from 2 friends, a number fixed in the app, so nothing the server sends
  lowers it (D-511). A valid release needs a `vouch` under that friend's code, which only N and
  the person it was read to know: 80 bits, which the operator can only guess online, once each
  time someone types a code on a friend's device, or grind from a `request` tag offline for about
  2⁸⁰ HMACs (§4.9), while N takes releases for at most 7 days by its own clock. The person gives
  each code to a different person, so 2 valid releases come from 2 people, and with at most one
  of them dishonest the other is honest. An honest friend's device vouches only for the `rid` that
  the account's root `e₀` signed and that no later root it verified retired (What a holder keeps).
  `rid` is a hash of the account, the anchor, `public` and every share's hash (§4.9), so both
  valid releases are shares of that one split: the dishonest friend's release counts only if it
  is their genuine share. The two give the account's `Kf`, which opens the account's recovery
  secret and anchor, and N accepts only roots that descend from that anchor (§5.7). The operator
  can still withhold or delay (N waits, or stays on an older state the person really had, §1.1),
  never substitute.
- *2 dishonest friends can.* With their two codes they can vouch for any split the operator makes,
  so N would adopt a false account; with their two genuine shares they could recover the real
  account anyway. That is what "any 2 of them" means, which is why the person picks friends they
  trust, and why nothing asks for fewer than 2.
- *A friend whose device was shown a false chain for this account counts as a dishonest friend*:
  a device that pinned a false key for the account on first use with nobody comparing
  fingerprints (§4.7; that also puts at risk what the friend sends the account, never what the
  account sends the friend), or one that has not yet verified the root that signed out one of
  the account's devices, nor any root above it. That covers a device that has not verified
  `e₀` yet and one that verified `e₀` but not a later sign-out. The signed-out device, which
  still holds the signing key of the root below the sign-out, together with the operator, can
  show it a false root at that epoch, for example a `friends` root naming another split, which
  the friend's device then takes as current and vouches for (§4.7 "What remains", §5.7's anchor
  limit; E0e r12). Remaking the split after the sign-out closes this only for friends' devices
  that verify a root at or above the sign-out; the operator can withhold those roots from the
  others. A device that has verified the real root at that epoch refuses the false one (What a
  holder keeps).
- A share, once delivered, cannot be recalled: a friend who stopped qualifying, or a friend of a
  split that was replaced or turned off, keeps theirs; the honest server no longer notifies them
  or takes their release. A replaced or turned-off split is retired by the `friends` root that
  replaced or turned it off (D-508), so 2 of its friends together with the operator could open
  only the roots before that one, and what was sealed under them. A split still current after a
  friend stopped qualifying is not retired until the person remakes it (D-502).
- If the operator substitutes a friend's exchange key at setup and the person did not compare
  that fingerprint, the operator gets that friend's share; one share opens nothing. A friend's
  device signed out later keeps its share, so 2 friends each losing a device to the same
  attacker, with the operator, could recover the account.
- A's own devices are told of a request as a courtesy (step 4); the operator can withhold that
  notice, and nothing here relies on it.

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
   still have that device, approve this one from it; otherwise start over again." That is for a root
   that does not revoke N. If that root, or any applied root since the newest reset, names
   `device:<N's id>` in its `revoked` (a reset by another new device, or a sign-out of this one; the
   list is plain in the record), or N's session has ended, N can neither start over again (the
   author check refuses every root it pushes, §4.8) nor be approved (stage 4 amendment, E0e r10):
   it keeps the reset unsettled and its receipt, signs nobody out and says "Another of your devices
   started this account over, or signed this device out, at the same moment, so this device can't
   finish starting over. Keep the recovery code shown here for now. Ask for a new device invite:
   approve that device from the one that signed this one out, or start over on it." A new invite
   is a new device that no root has revoked, so its reset is accepted (§4.8); only a lost race in
   which the winner did not revoke N lets the same N start over again. An approval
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
   the usual rules (§4.4 Retired wraps and rule 3 for the fresh space successor and each historical regrant), so A gets its shared chats back as far as
   `history` allows and reads its friends' content again (stages 2 and 3). An old device of A's
   still running never adopts the
   reset root by itself; it lists "This account may have been started over on another device"
   under Sync issues and stops writing until the sign-out of step 3 reaches it (§4.2).
   When the only member of an internal or shared space, or both people in a DM, have lost
   every key, use §4.4 **Start new chat keys** in the same chat (D-495, D-497).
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

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

Rows (`notification.payload`) and pushes carry ids, plain account details (`{id, handle}`)
and copies of envelopes the server already holds; devices write the words with
core templates. `notifier::describe` moves into `chorus_core::notify` (fixtures
`fixtures/notify/describe.json`).

| Kind | Payload |
| --- | --- |
| `message`, `dm`, `mention`, `reply`, `member_dm`, `handover` | `{t, kind, scope, channel_id, message_id, account, authors: [ids], attachments: [ids], cards, chat: {channel, space}, text, reply_as?, from_device?}` (`attachments` because the text's associated data binds them, §3.3) |
| `switch` (follower) | `{t, target: account, front_id, view: [ids, levels], arrived: [ids], left: [ids], at, cards}` |
| `post`, `post_reply` | `{t, kind, post_id, account, authors, attachments: [ids], cards, keys (the post's wraps), text}` (`attachments` for the same reason) |
| `own_switch`, `poll_nudge`, `follow`, `recovery`, `recovery_request` | ids only; own-account ones render from the replica |

`account` is `{id, handle}` (D-340: the display name and avatar are in the account card; an
account whose `account.set` is still plain, §2.2, also carries its plain `display_name`, which
the server holds anyway); `text` is the item's `text` envelope (or null);
`chat` the channel's and space's `name` envelopes; `cards` a list of `{space, of_type, of_id,
avatar_blob, card, variant?, selector_id?, read_from?, read_until?, written_from?, written_until?, as_ids?}` (`space` the space id or null, `card` the envelope) for the account named
(its `of_type: "account"` card), the authors and the subjects shown, copied from the `card` table (the space card where there is one, else the audience
card), each only if the recipient is in that card's delivery set (§4.5). Every card in a payload
is of the account the payload names (`account`, or `target` for a switch), which gives its scope;
with these coordinates and selector bounds (absent bounds represented as `null` in AD), the
device has the card's whole associated data
(§3.3). Every copy of a sealed value in a payload or the inbox carries the plain values its
associated data binds. A device that has no account card for the account named, or cannot
open it yet, shows `@handle` and a generic avatar (§4.5).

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
    (§2.3): `@handle` and a generic avatar (D-340), never anything it couldn't read. A live lease
    that lacks a key the push needs (an epoch granted while no tab was open, until one opens) gets
    the same.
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
  - *The worker's code* is plain JS, no wasm: with the lent handles it builds the associated data,
    opens one level of wraps where the text needs it (a post's item key, a `w` envelope's content
    key: AES-GCM decrypt with the wrap key, `importKey` of the result as HKDF, `deriveKey` with
    `chorus/v1/seal`), opens `text` and the cards it needs, and runs a small JS copy of the switch
    sentence. Its JS runs on `fixtures/crypto/ad.json`, `envelope.json`, `wrap.json`,
    `multi_envelope.json`, `push.json` (a post with attachments, a card with a non-null avatar,
    each opened from its payload alone) and `fixtures/notify/describe.json`. Worker decryption,
    the lease's `until`, revocation, the tags and the generic fallback (no lease, and a live lease
    missing the key) share `push.json` vectors.
- A payload over the push limit (3000 bytes, FCM 2700) drops `text`; the device fetches the item
  (`GET /messages/{id}`, sealed) and opens it.
- The inbox (`GET /notifications`) renders the same way.

### 6.3 Other accounts' profiles, directories, front names and posts

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

SYNC §4.3 views, built at last. The server pushes privacy-filtered rows with sealed fields over
the socket (`{"t":"views", "records": [...], "to": view_seq}`), the device stores them, a null
row evicts. Kinds: `member` (a profile: only the parts the viewer may see, as `profiles.rs`
decides now), `card`, `post` (with revisions and `keys`), `relationship`, `list`, `feed`,
`field_def`, `front` (`follower_front_view`), `key` (grants, shares and the `key.audience`
records of the viewer's families, filtered to `{family, epoch, kid, prev}` by the server when it
builds the view, §4.8), `follow` (follows where the viewer is the follower, which
its own scope doesn't hold), `account` (handle, kind, exchange keys; no plain display name or
avatar). Account display names and avatars come from the separately delivered account card
(§4.5), with `@handle` and a generic avatar while absent or unopened. A follower or followed
account receives the audience card; a space co-member receives the space card even with member
names off; a stranger receives neither through lookup alone.
`view_log(account_id, view_seq, kind, id)` and regeneration on demand, as §4.3 sketched. REST
reads (`/accounts/{id}/members`, `/posts`, `/follows/{id}/view`…) keep their shapes with sealed
fields for older code paths and tokens. Friends' posts are kept offline at last. Card views include selector coordinates, ordered
`as_ids` and the released revision; they omit `source`. Notifications use only cards from the
same released revision as their shown subjects. A null for one selector evicts only its row,
not the ordinary card or other selectors of that subject.

### 6.4 Follower front names

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

The view stays ids and levels; names, glyphs and avatars come from cards; a state is the
`value.sealed` envelope the server copied into the entry when the change was queued, so it still
shows only at a reveal (NOTIFICATIONS §5 rule 10). A rename shows in a follower's current view at
once instead of at the next reveal; a name reveals nothing about fronting.

### 6.5 Default handles (D-126)

*Stage 2: signed off 2026-11-17 (E0c round 7, D-338; see the status table at the top).*

The owning account's devices compute every member's default with `chorus_core::handles` (they
see every name, so collisions resolve as D-126 says) and put the shown handle in the member's
cards. Viewers read it from the card; typed `@handle`s resolve on the viewer's device from cards,
claimed ones also on the server. The server knows only claims and account handles.

### 6.6 Post previews and edit history (D-107)

Previews already are a device job (`post-preview.ts`). History: `post_revision_diff` stores each
revision's envelopes whole; `GET /posts/{id}/revisions` and the `post` view send them; the device
opens and diffs (core `revisions`). Message revisions the same.

### 6.7 Saved feeds

`query_ast` keeps its shape; free-text, tag, mood and name operands are envelopes, including
`from.name` for member/group and list names at every depth and `in.value` for a channel name.
Names are resolved by the reading device at evaluation time, as `feedParse` and `feed::Context`
already require; saving a feed does not replace them with ids (§2.2). The server evaluates with three values: a sealed leaf is *unknown*,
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
  `key.token {token_id, root, ring, revoked: false, mac}`, whose `ring` holds the token key
  `TK = HKDF(T, "chorus/v1/token")` sealed under the account's keyring, and wraps the root to
  `token:<id>` under `TK`. Every device of the account can open `key.token`, so any of them
  wraps later roots to the token (§5.6).
- **Revoking a token.** One without content access is revoked by `DELETE /tokens/{id}` alone
  (API §2.3): the server refuses its bearer from then, and no key changes. One with content access
  also needs a root change, a proposal like a sign-out's (D-320; §4.2): when the person confirms,
  the device records `key.root {reason: token}` naming `token:<id>` in `revoked`, with the token
  id in its receipt, before anything is sent. Then, in this order, each step recorded in the
  receipt before the next and resumed after a stop (repeating one is harmless): (1)
  `DELETE /tokens/{id}`, so the bearer can no longer read or write, whatever happens to the root;
  (2) the root proposal, pushed unchanged until applied or discarded, and settled as every
  proposal is (§4.2, D-320): a `conflict` answer alone settles nothing, since it may meet the
  proposal's own root applied before a lost reply, so the receipt stays unsettled, the bearer
  stays refused, and Settings says "The token can no longer be used. Changing its keys is not
  confirmed yet." until the device adopts the root of that epoch, offering no retry meanwhile
  (E0e r9, Astra); (3) once applied (answered `applied`, or its own kid and `mac` found at that
  epoch on a chain the device adopts, after a restart too),
  `key.token {token_id, root, ring, revoked: true, mac}` for display, with the `root` and `ring`
  of the record it replaces and a new `mac` (the root decides, as for devices and recovery keys;
  the record adds nothing). Discarded (the device adopted another root at that epoch, or an
  approval dropped the proposal's base, §4.2): the bearer stays refused, and the device
  says "Another of your devices changed this account's keys at the same moment. The token can no
  longer be used, but what it could already open was not changed: revoke it again." The notice
  carries "Revoke again", and Settings → Advanced → API tokens keeps listing the token as "Disabled, keys not
  changed" (while a receipt for it is unsettled, "Disabled, key change not confirmed yet", with
  no "Revoke again") while the newest root still wraps to `token:<id>` and no `key.token {revoked: true}`
  names it: the device reads that from the root's roster and `key.token`, because `GET /tokens`
  stops listing a bearer once `DELETE /tokens/{id}` ran. Applied,
  it is a revoking change, so other accounts rotate what the account holds (§4.3 to §4.5). In a
  space a `revoke` successor (§4.4) is due only on D-494's evidence there, as for any revoking
  change: positive exposure (a qualifying wrap of that space's current secret to the exchange key
  the token's root retired) or another reason D-494 lists; a space with none gets no successor
  for it (E0e r9, Astra).
- Such a token reads like a device: its scopes limit what the server
  sends it, not what its key could open; `chorus-open` and the overlay never sign or write key
  records.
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
| Permissions (`access::rights`, `access::write`, D-047, D-133, D-160) | roles, overrides, `attachments` non-empty, `poll` present, `visibility` |
| Delivery (`access::read`, SYNC §4.2) | scopes, channels, `visibility`, threads, `joined_at`, history |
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
audience families of the field's audience; the card key; stage 4, E6: for an old public message
op of a shared space or DM sealed in place, the author's applied `key.history` of the op's space
that §9.4 names, E0e r12), and for new writes the **current**
epoch of its family (`stale_key`, retry: the device reseals pending ops under current keys and
sends again, so an offline device can't seal under an epoch a removed member holds). A reseal
starts from the op's plaintext. If the device uses an open result instead of its pending copy,
both `locked` and `newer` must be empty before it takes that result's op into the outbox retry.
The nulls at those paths are placeholders for unavailable plaintext. A null in the pending
copy retains its ordinary meaning. Every E5 sender also applies the §4.4 current write decision before reseal and dispatch. The E3/E5 outbox integration checks completeness before
calling the plaintext primitive. A writer cannot tell without keys under which epoch or binding
an envelope already in the op was sealed, so `seal::op::reseal` refuses an op that still holds one,
while `seal::op::plan` keeps a well-formed envelope as it stands, which is right only for the
`must_seal` retry of fields this device sealed for this same op. A
`post.attachment` can't be checked when it arrives (its post comes after), so the check is on the
item that lists attachments: a message is refused (`must_seal`) unless each attachment it lists
is sealed under the message's own rule (the epoch, or `P` for an aside or members-only message),
and a post unless each is sealed under one of the item keys in its `keys`. Restore pushes skip
the current-epoch check only while the restore window is open (`ingest::restore_open`, SYNC §7.3)
and only for ops whose `occurred_at` is before it opened; any other push marked `restore` is
checked as a new write. A record that names an epoch that isn't applied is refused (§4.8).

*Stage 1's key records in a restore replay (E2a r2, for review).* A key record a device hands back
in the restore window was accepted once, with enrolments, sign-outs and seal-key registrations that
are not ops: the restored server lost those made since its backup and no op brings them back.
Refusing the record for that would lose its root for good, and every epoch after it. So a replay is
asked everything the log answers (the version gate, D-503; shape; author; epoch order; applied
roots; recovery keys; a `key.wrap` recipient's `key.device` or roster), and what the server
registered only as far as it still knows it:

- a device it has no row for, or no seal key for, is taken on the record's word, its wrap's length
  being one of an accepted algorithm; a device signed out since still counts;
- a device of **another account**, or a seal key other than the registered one (a registration
  never changes), could not have been accepted and is refused as ever.

This trusts the owning account's own devices alone (only they write or replay into its scope), and
gives nobody a key: the wraps are the record's, and devices check its MAC and chain as always. A
device whose registration was lost registers the same seal key again on its next connection; one
whose enrolment was lost enrols again, as after any restore. What stays first come, first served: a
root written new in the window takes its epoch, and a replayed root of the same epoch is then
`conflict`.
For an `Audience` field the current `P` is also an allowed conservative fallback even when
the displayed audience metadata is wider. For a post the corresponding fallback is a fresh
item key wrapped only to the current `P`. It never mixes a private-only fallback with stale
family wraps. The server can deliver this ciphertext but other accounts cannot open it; the
owning device keeps its pending-share state locally. An honest server supplies the missing
carry/current epochs and a retry finishes sharing. It never requires widening a fallback just
to make a write valid.
Posts: `keys` covers the post's effective audience families, or only current `P` for the
conservative fallback above. Every key id the server compares is given to
it in plain in a record: epochs by `kid` in `key.root`, `key.audience` and `key.space_epoch`, `P`
by `key.root.p`, item keys by `keys`, and (stage 4) history keys by `kid` in `key.history`, which
only §9.4's seals in place and restoring seals may name (a new write naming one `stale_key`); no
other derived key is ever an envelope's `k` or `w` key.
Ops into a plain scope must hold no envelope.
Every key record and registration names its public keys' algorithms (D-504, §4.9 "Algorithm
names"). For a pushed op the server runs these checks after the version gate (§9.1), in §4.9's
order ("Algorithm checks"): a missing, `null` or non-string field `bad_request`, a value the
field does not accept `unsupported_alg` (only `p256` today), a key that is not of the named
algorithm `bad_point`; and it checks a wrap's or signature's length by its recipient's or
signer's algorithm.
The server holds no key, so it can't check a MAC or `auth`, and of signatures it checks only the
shape (lengths, `sig.by` and `auth.e` present), storing and forwarding them, with one exception: a
`key.root`'s `self` and `chain`, public statements it verifies with the public keys of that root
and the applied root below (§4.8, stage 4 amendment of stage 1; what that shows and what it
doesn't is in that row). It can't tell a ciphertext
from garbage either; it only stops an honest writer from sealing to the wrong readers or to
readers who left.

Stage 2 checks also validate `auth = {e, m}` shape and current-root e on new
additions/audience writes, except an explicit old-op restore in its existing restore window.
It checks each addition's `since` against the family's current epoch, accepts named ends and
unassignments as tombstones without needing the addition first, and rejects a second family
epoch with the same number. It applies each key change's batch whole or refuses it whole: a
root with its carry and every family successor, a removal's or revocation's successors (§4.11).
It refuses a batch only by §4.11's four tests ("What the server refuses"): an epoch not
`latest + 1`, a successor listing an account outside the admitted membership (§4.3), a malformed
or misidentified carry, or a carried ref that fails test 4 there (an applied audience-setting
op, or from stage 3 an applied `key.sealed` of a device no root revokes, one per (scope,
device), or an applied space register, one per space, with that digest, under the previous root or in its carry). Register updates cannot invalidate an in-flight root (D-493). It projects no audience part winners (a post's
plain winner it already keeps for `based_on`), checks only the shape of a root's `posts` and
`seen` (D-338), and never refuses for something left out. An old-root audience op restored in the restore window is applied like
any restored op; it counts on devices only if the current root's carry names it, and otherwise
can only leave its part private (§4.11); an old addition restored there counts only if made
again (§4.3). Neither can make a later batch refused.
It refuses a post edit sealed under another key than the post's current item key, a post that
lists an attachment not sealed under one of the item keys in its `keys` (an attachment is
written before the post that lists it, and may name an item key the server has not yet seen, so
its key is checked when that post arrives, never when the attachment does), and a `post.set_visibility` whose `based_on` is not the op deciding the post's visibility now,
or whose HLC is not later than that op's (§4.6). Family epochs and grants require the current applied root; current epoch/key checks include
empty, open and card families. For sealed spaces (stage 3 draft): envelopes on space cards (`card.set` with `space_id` set) and `key.space_grant` with `kid` a `card:<space>` epoch require the author's current applied `card:<space>` epoch (`stale_key` otherwise; never `to = account:...`); key-addressed `key.space_grant` (`to = key:<target_kid>`) requires `<target_kid>` to be the space's current live applied epoch (`stale_key` otherwise), and when `kid` is an older space epoch requires every account in `<target_kid>` to be entitled to `kid` (D-160/D-454). Card selectors are checked again at each identity release, not
merely at ingest. The server never sends a whole audience record, carry or another recipient's
account grant in a follower's key view. From an account's first `key.audience` the server adds
`seal2` (a build that makes and checks stage 2's `auth`, carries, family epochs and acceptances)
to its `account.needs`, and §9.1's gate applies to it as to `seal1`: a device without it is
refused `upgrade_required` and sent no sealed op, so an older build can't write a `key.root`
without its carry or an audience op without `auth` there. These are delivery and availability checks, which make
honest concurrent changes refused rather than merged; devices repeat the MAC, digest, carry,
membership and key-id checks against an adversarial server.

### 8.3 Readers

`seal::open(op, keyring)` then `seal::check(op)`:

- A key the device doesn't hold yet: the field reads as *locked* ("Can't be read yet"); the
  entity is re-projected when the key arrives.
- A record whose payload is larger than the 256 KiB the server accepts (`op::validate`) is refused
  as one `bad_input` with an empty path, before any field is read; and one whose sealed fields
  together bind more than 8 MiB of associated data is refused the same way (D-465, §3.3).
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
  the same. Stage 2 adds `seal2` to an account's needs from its first `key.audience` (§8.2);
  stage 3 (draft) adds `seal3` to a space's needs from its first `key.space_epoch`, and to an
  account's from its first checkpoint or boundary register (§4.4, D-476).
- A device without the capability, of a sealed account or in a sealed space: gets no op holding
  an envelope; its digests leave them out (the D-075 mechanism, `crate::access::read::visible_digest_in`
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
  side of a DM); what a device trusts is its own account's checkpoint, the person's opening of
  the ask and its signer's signature, or in a DM the start rule L4 (§4.4). A DM seals once both accounts are sealed: when
  created new (`POST /spaces {kind: "dm"}`), the pending `start` belongs to the creating account
  and any of its devices writes epoch 1; an existing plain DM is sealed automatically by a device
  of either side that knew it as a plain chat, the first epoch 1 applied winning (§4.4 DMs,
  D-491). A shared space that a sealed
  account creates with
  sealed accounts is sealed at creation by the creating device, granted to the accounts the
  person picked. An existing shared space is sealed by its owner: when every participant account
  (present members and any active guests) is sealed, the owner's devices offer "Everyone here has
  set up encryption. Seal this chat?" with the list of accounts that will hold its keys; Seal now
  is there earlier too: `start.members` omits any keyless participants (`grants` wraps only to
  verified exchange keys), locking those keyless participants out until they set up encryption and
  a permitted holder uses "Give keys" (D-479). Admins can't seal (agent's proposal,
  D-222). Until it is sealed the header says "Not sealed yet: waiting for @owner" or "waiting for
  @b". Once sealed, a plain participant can't read new messages, and its pushes there are refused:
  `upgrade_required` from a device that lacks any capability the scope requires (`seal1`, and
  `seal3` from a space's first epoch, §4.4; checked first, §9.1: it is told to update), otherwise
  `must_seal` (its device says to set up encryption). An internal space seals with its account,
  under `P` while it has never had a guest (§2.1); its own epochs start once `channel.set_permission`
  gives its first guest `view` (stage 3, §4.4).
- **A device never unseals a chat.** Each device keeps in its keyring the scopes it has seen
  sealed (an epoch it accepted), and every device of a sealed account writes the checkpoint
  `key.sealed` (§4.4) in its account scope when it first accepts an epoch there and when it
  accepts a newer one, so its other and later devices know too, and know which chain. A
  device writes plain into a space only when neither place has it, the log it holds shows no
  epoch, and a participant has no exchange key the device can see or pinned before (the
  header names that participant). Otherwise it writes nothing there until it holds the current epoch.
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
older ones plain. A shared space or DM seals at once when it is sealed (D-341, stage 3); E6 seals
only what was written before that.

### 9.4 Sealing in place (E6)

*Stage 4: not signed off. Do not build from this section.*

`POST /ops/{id}/seal {payload}` and `POST /ops/seal {ops: [{id, payload}]}` (≤ 500 ops; old
message ops only as whole groups, below): the device sends an op's payload with its sealed paths
sealed. Sealing is **write-once** (D-514): only a plain op is sealed, and no seal ever replaces
another.

- **Who**: a device session of the op's `account_id` (its author account; that includes
  server-written ops stamped with the account, such as default channel names), in a scope the
  account still has. Only the author seals, because the server cannot check that an envelope
  holds the plain value it replaces. In a shared space a guest seals its own old messages as a
  member does (E0e r11, the agent's default). Any device of the account may run it, in `seq`
  order, resuming after a stop; `409 already_sealed` from a concurrent device of the same account
  means that op is done (the device drops its attempt and takes the `resealed` frame).
- **What is accepted**: the stored payload with each sealed path replaced by an envelope, plus
  the derived plain fields `mentions` and `keys`, plus the file fields (`blob_hash`,
  `thumb_blob_hash`, `size`, `avatar_blob`, `banner_blob`) changed to those of sealed blobs the
  device has uploaded under its account (holder proofs, D-119), and nothing else: every other
  plain value byte for byte equal (`409 changed` otherwise). Each envelope's key is the one a new
  write of that op would need now (§8.2: the current `P`, the current item key's audiences through
  `keys`, the current card epoch), except for the **old message ops of a space with epochs**
  (below) and restoring seals (Replicas); any other key is refused `stale_key` and the device
  seals again from its plain copy (refuse, don't merge). The sealing device opens what it sealed
  and compares with its plain copy before sending, so a bad seal never replaces content.
- **Old message ops of a space with epochs** (E0e r2, r11). A space's message ops are
  `message.send` and `message.forward` (each its own message), `message.edit` (the message it
  edits), `attachment.create` (the message that lists it) and `attachment.set` (its
  attachment's message), as §2.1 `Space` and `Attached` say. One is *old* when its `seq` is below
  the space's applied epoch 1's: it was written before the space had epochs. In a space with an
  applied epoch 1 an old message op takes the key of the message it belongs to, never its own:
  in a shared space or DM, when the message is **public** as the server reads it
  (`PUBLIC_MESSAGE_SQL`, `access::item`: its visibility null or `all`, and not in a thread under
  a message that isn't), its author's history key covering the message's `received_at` (History
  keys, below); otherwise the author's current `P`: an aside, a members-only message, one in a
  thread under either, and every old message of an internal space (D-513: before its first guest
  only the owner wrote there, and those messages stay under the owner's `P` for good; to show a
  guest one, the owner forwards or quotes it, which seals a new copy under the live epoch, §4.4;
  where D-479 Q56 showed a guest a line saying older history arrives later, the guest sees
  "Earlier messages here are private to @o.").
  A message with its edits and its files is its **group**, and one group has one key. An
  attachment no message lists is sealed under the author's current `P`; one that several old
  messages of the author list (ingest's owner check allows it) goes under `P` if any of them is
  not public, else into the group of the earliest of them (by `received_at`, then `seq`, then id)
  and no other. The server finds the message from the plain fields (`message_id`, the listing
  message's `attachments`, the target's plain visibility). A space with no applied epoch (an
  internal space that never had a guest, D-303) has no history keys: everything in it is sealed
  under the owner's current `P`, the key a new write needs there (§2.1). A shared space or DM
  with no applied epoch is a plain scope, and E6 seals nothing in it (§8.2).
- **Whole groups** (E0e r11). The old message ops of a group are sealed together in one
  transaction: `POST /ops/seal` takes them only as whole groups (every still-plain op of the
  group, else `bad_input`; a group the server holds wholly sealed answers `already_sealed`, or
  `200` with the same payloads; one it holds partly sealed is the case below; a group of more
  than 500 ops is sent alone; E0e r12), commits each group
  in its own savepoint and answers per group (`applied`, `already_sealed`, `conflict`,
  `stale_key`, `changed`, `blob_pending`), so no stop, restart or restore splits a message from
  its edits or files. If the cold archive (D-166) lands before E6, it moves whole groups. A
  group the server holds partly sealed, which only a damaged or dishonest server can show, has
  its plain ops sealed only under the key its sealed ops name, by a device of the author that
  holds that key; otherwise they stay plain and listed in `seal-status`, never sealed under
  another key or segment (§4.4 Start new chat keys).
- **History keys** (D-512, E0e r11; they replace the history epochs of E0e r1 to r10, which were
  `key.space_epoch` rows with `reason: history`; a history key is not an epoch, is never
  key-addressed and is no edge of §4.4 Nested older keys).
  Each author makes its own, for its own old public messages, so no author waits for another
  and nothing is shared out later in the background.
  - *Who makes one.* A device of the author, in a shared space or DM with an applied epoch 1
    (never in an internal space, D-513), holding the current live epoch, from a head with
    nothing due or unknown (D-494); otherwise it waits and repairs, and nothing is made on a
    guess.
  - *Ranges.* A history key covers received times `{from, until}`, inclusive, `until` no later
    than the applied time of epoch 1 (so a message ordered before epoch 1 in the same millisecond
    is covered), with no current participant's entitlement floor `f` (§4.4) inside it
    (`from < f ≤ until`), the author's own floor aside (a key seals only its author's messages,
    which the server serves to their author whatever its floor; E0e r12): each participant is
    entitled to all of it or none. "A floor" below means another participant's. A key is
    **usable** for a new seal while it is in the current segment, was made at the author's
    current root (its `sig.e`; a key made at an older root is not used for new seals, but it
    still counts for taking while its signature does, Taking one, below: an ordinary root change
    such as adding a device strands nobody; E0e r12) and has no current floor inside. To seal a message received at t, the author's device uses its usable key covering t
    (the narrowest, then the newest); if there is none it makes one over the largest range
    around t with no current floor inside and no overlap with its other usable keys. A floor
    that moves later never blocks this: a raised one makes the keys it falls inside unusable
    (what they sealed stays), and a lowered one gives the newly entitled person nothing by itself
    (Sharing old history, below).
  - *First recipients* (D-509, D-512). The author and every current participant, member or
    guest, entitled to the whole range by the projected floors (`joined_at`, space `history`,
    D-454) with a verified current exchange key. Every message the key will seal is still plain
    on the server, which already serves that text to exactly these people, so the wrap gives
    nobody text the operator could not already hand them. A participant the device can't wrap
    to yet (keyless, or a reset or key change its person has not accepted) is left out and gets
    the key later only by Sharing old history. A guest author in a shared space needs at least
    one member among them, since a guest shares nothing (below) and only a member could pass the
    key on: while it can wrap to no current member entitled to the whole range (each is keyless,
    or has a reset or key change its person has not accepted), it makes no key, and those
    messages stay plain, which the server already serves to the members, until its person
    accepts one member's reset or key change (E0e r13; the server refuses such a key, `conflict`, §4.8).
  - *Record.* `key.history {kid, author, covers, after, parent, segment, grants, at, sig}` (§4.8):
    `after` the current live epoch's kid, `parent` its exact record reference (§4.4), `segment`
    its segment; `grants` the first recipients' ECIES wraps (`account:<id>/<exchange kid>`,
    context `space:<id>`); `sig` by the author (`space-history`, §4.9). It is a leaf: nothing is
    ever wrapped under it, it is never addressed by a key-addressed grant, and it gives no
    authority to write an epoch or a grant (§4.4 Older epochs are for reading).
  - *Taking one.* A device of account U takes a history key K of author A, to read A's old
    messages, when K's `segment` is its head's, K's `after` is its head or an older live epoch on
    its head's `after` chain with `parent` that epoch's exact reference, and either:
    - K's own signature **counts at the device's head now**, by this test and only this one
      (it is not §4.4's counting rule for a grant's signer, which never counts a guest in a
      shared space: D-492 keeps a guest from giving keys, not from sealing its own messages;
      E0e r12): it verifies under A's pinned chain (§4.7) at `sig.e`; A is a row of H(`after`),
      member or guest, and `sig.e` is at or above A's signing floor on `after` (§4.4 Holders and
      counting signatures); A is still a participant at the device's head; and the device has
      verified no revoking root of A above `sig.e` and holds no shown, unaccepted reset of A
      above it (§4.4, "For a signer that has reset"). U then opens its wrap in K's `grants` with
      an exchange key on U's chain since U's latest reset; or
    - a **share** does: a history share (`key.space_grant {kid, target, to:
      account:U/<exchange kid>, via: history}`, §4.8) naming K's kid, with `target` K's record
      reference, whose signer is a member holder of the device's head entitled to the whole of
      K's `covers` and whose signature counts there now (§4.4's rule, so never a guest's), whose
      `to` names an exchange key on U's chain since U's latest reset and whose `c` opens with it
      to a key whose kid is K's.

    A key once opened stays readable. A device signed out by A, or a member who left, with the
    operator, can therefore make a device take nothing it hasn't opened already: a new history
    key needs A's current signing key, and a share needs a current member's.
  - *Sharing old history* (D-512). Nobody's device re-shares a history key by itself: there is no
    due item for it. Someone who comes later (let in later with `history`, set up encryption or
    reset after the key was made) and a device linked after the author left or signed out a
    device (K's own signature no longer counts for it) see those messages as "Waiting for someone
    to share old history". On that person's row in the chat's member list, the device of any
    current member (in a DM, either person) that holds history keys the person is entitled to the
    whole of shows **Share old history** when, for one of those keys, nothing that counts at the
    member's head reaches the person now: no wrap in the key's `grants` while the key's own
    signature counts there, and no share whose signature counts there, addressed to an exchange
    key on the person's chain since their latest reset (a wrap or share to a key from before
    their reset serves none of their devices now; E0e r12). The person's own other device shows
    it on their own row too. "Share old history
    with @p? They'll be able to read the messages from before this chat was encrypted that you
    can read." Yes writes one history share (`via: history`, §4.8) per such key to the person's
    verified current exchange key (a reset first accepted, as for Give keys) and nothing else. A share keeps counting while its
    signer does; a device that has not opened it by the time its signer leaves or signs out a
    device needs another tap. A second share of the same `kid|to` is accepted like any op and the
    projection keeps the newest; devices open any that counts. A guest's signature makes no
    holder in a shared space (D-492), so a guest shares nothing, its own keys included; the
    members its keys were wrapped to can, once their devices have opened them, which they can do
    only while the guest's signature counts (*What is left*, E0e r14).
  - *Then* each author seals its own old message groups under them, asides and members-only
    ones under its current `P`. The server accepts a fresh seal of a public old message's group
    only under a history key whose `author` is the op's account, in the current segment, made at
    that account's current applied root, whose `covers` holds the message's `received_at` and has
    no other participant's current floor inside, and only for ops whose `seq` is below epoch 1's (else `stale_key`;
    restoring seals aside). Account-scope history under the current keys;
    old posts get item keys.
- **Before a restart** (D-501, D-510, D-514; D-501 is a stage 3 amendment that needs a
  two-family review). Old public messages still plain after a chat's restart are sealed under
  their author's history keys of the new segment, like never-encrypted ones; asides,
  members-only ones and an internal space's old messages under the author's current `P`. That
  includes a message an older backup brought back plain after E6 had sealed it before the
  restart, unless a device of its author still holds the sealed copy and re-sends it first
  (Replicas: a restoring seal). Whichever lands first stays, the other gets `already_sealed`
  (D-514): if a fresh seal under the new segment's key was first, people who joined after the
  restart can read that message (D-510). A message already sealed keeps its key, in whichever
  segment it is. A history key of an earlier segment is never used for a fresh seal and never
  given across the restart (§4.4 Start new chat keys); only a restoring seal names one.
- **Digests stay**: a seal changes no authority digest a stage 2 or stage 3 record binds. Stage
  2's post fingerprints bind only ops with `auth`, which are sealed when written. Of the kinds a
  stage 3 boundary digest binds, only `space.create` can still be plain, and its authority object
  leaves out `name`, `icon` and `description` (§4.9, D-498).
- **Files**: for each plain file an op names, the sealing device downloads it, encrypts it under
  a fresh `F` (§3.6), uploads the blob and its thumbnail, and seals `F` in `file_key` (or
  `avatar_key`, `banner_key`) beside the new file fields, in the same group as the op. After the
  transaction, a plain blob that no op in the live log or the archive names any more is deleted
  from the blob directory. A plain blob still named (by an op of an account that never comes
  back, or a forward its own author hasn't sealed yet) stays, and `seal-status` lists it. Sealed
  blobs uploaded for an attempt that lost (`already_sealed`, `stale_key`) are unnamed and go by
  the ordinary rule for unreferenced uploads.
- **Idempotent**: sealing an already sealed op with the same payload is `200`; with another,
  `409 already_sealed`.
- **Crash-safe**: one transaction per op, or per group for old message ops: update
  `op.payload`, insert `op_reseal (n, op_id, scope)`, re-project the entity (`project::entity`),
  regenerate its revisions (`message_revision`, `post_revision_diff`), delete its FTS row,
  rewrite notification rows and follower or space front view entries that hold its plain text
  or names. `id`, `seq`, `hlc`, times and `status` never change, so digests don't.
- **Replicas**: `hello` gains `reseal` (the highest `op_reseal.n` applied); catch-up and live
  fan-out send `{"t":"resealed","scope":…,"ops":[{id, payload}],"to":n}` to whoever may read the
  op. A device that holds the op opens the new payload, checks it (§8.3) and compares every
  opened value with its own copy (file fields and file keys aside, which change); only when all
  are equal does it replace its stored wire copy, keeping its opened copy. On a difference it
  keeps what it had and lists the op in Sync issues ("Sealed copy differs"); one that can't open
  the new payload keeps what it had and lists nothing. A device that later receives a plain
  payload for an op it holds sealed (a restore from an older backup) keeps its sealed copy. When
  it is a device of the op's author account (*Who*, above: any other account's seal is `404`),
  it seals it in place again: it re-sends that sealed payload unchanged, and the server accepts
  this **restoring seal** only while the stored payload is still plain (D-514), with the same
  equality checks, when each envelope names an applied key that a seal of that op could have
  used under its `KeyRule` and visibility at some time (E0e r3): for an old message op of a
  shared space or DM, a history key of that space in any segment whose `author` is the op's
  author and whose `covers` holds its message's `received_at` when its message is public, or the
  author's applied `P` when it is not public, an unlisted attachment, or the space is internal,
  and never a live space epoch, since a message op sealed under one was sealed at write and never
  plain on the server; for a space's other ops (`space.create`, `space.set`, `space.set_roles`,
  `channel.create`, `channel.set`, §2.1 `Space`; E0e r4), which were plain and sealed in place
  under the live epoch current then, an applied live epoch of that space in any segment, or the
  author's applied `P` when the space is internal (sealed under `P` before its first guest,
  D-513, whenever it is restored; E0e r12); for any other op, an
  applied key of the family its `KeyRule` names (one of the author's roots' `P`, an epoch of the
  audience or card family its `KeyRule` names, or of the item family the op's `keys` name). Any
  other key is `stale_key`. An old message op goes back with its whole group: the copies the
  device kept, and any op of the group it kept no copy of sealed again from the restored plain
  payload under the same key. Its file fields name sealed blobs the device has uploaded, as any
  seal's (E0e r9): a device whose kept blob the server lost with the restore uploads it again
  from its own copy first (the same bytes, so the same hash), and one that kept the payload but
  not that blob seals that op again under the same key from the restored plain payload and blob
  (a fresh `F`, its own upload, so the group's other ops are sealed fresh with it); until then
  the group keeps its plain payload, listed in `seal-status`, and no reference moves to a blob the
  server does not hold. Another account's device that held the sealed copy only keeps its own
  copy and lists the op in Sync issues ("Sealed copy differs"); it cannot restore the server's.
- **Exports**: before an account is reported sealed (`seal-status`, §9.5 step 3), its export jobs
  are cancelled or drained, their files and `.part` files under `data/exports/` deleted and their
  download links invalidated (`export_job.rs` streams to `data/exports/<id>.zip.part` from its own
  read snapshot, so refusing new requests is not enough). From then the server makes only the
  sealed archive for it (§6.8).
- **The cold archive** (D-166; G5 is parked, D-444): if it has landed before E6,
  `GET /ops/unsealed?scope=&after=` lists the caller's plain ops in the live log and the archive;
  sealing writes to whichever holds the op.
- **Accounts that never come back** stay plain, and so do the old messages of authors who left a
  space. `chorus-server seal-status` lists, per account, sealed or not, plain ops and plain
  blobs left; spaces that stay plain because a member never set up are listed too. Participants
  who have not set up encryption lose the old messages with the rest of the sealed chat until
  they set up and a holder gives them keys (D-341, D-479); the history keys then come by Sharing
  old history.
- **What is left.** An author's device can change what its own old messages said when it seals
  them; devices that held the plain copy show "Sealed copy differs", a device that never held it
  cannot tell. A guest given `history` on one channel is a first recipient of history keys that
  cover the whole space, so the operator can hand it the old ciphertext of other channels too (as
  for live epochs, D-477, D-492). The first recipients follow the projected floors (D-509): an
  operator lying about a floor when a key is made can add an already-admitted participant to
  them, which gives that participant only text the server served plain then, but holders keep
  it once the plain copies are gone. Someone who comes later reads old messages only after a
  member taps Share old history, and a share stops serving devices that have not opened it once
  its signer leaves or signs out a device (D-512). A message an older backup brought back plain
  after a restart, sealed under the new segment before a device that kept its sealed copy
  returned, stays readable to people who joined after the restart (D-510, D-514). A file listed
  by a public and a non-public old message of one author goes under the author's `P`, so someone
  given the public message's history key reads its text but never that file; a file listed by
  two public messages in different ranges is sealed only with the earliest one's group, so it
  opens only for those given that group's key (E0e r12; both are the price of one key per
  group). A guest's old messages stay plain while it can wrap a history key to no entitled member, and
  an author that gives a member a wrap that does not open (the server can't tell, §8.2) hides only
  its own old messages, as deleting them would (E0e r13). A wrapped member's device takes a
  history key only while the author's signature counts (*Taking one*): if the author leaves, makes
  any revoking root (signing out a device, for one) or resets (a reset its person has not accepted
  included) before that device has opened the key, the device can't take it. A member author can still share it while it is a
  member, but a guest shares nothing, so if no member's device opened a guest's key in time, the
  members lose the guest's old messages sealed under it (a guest let back in with no revoking
  change above `sig.e` counts again). This is kept on purpose (E0e r14): taking a wrap whose
  signer no longer counts would let a signing key from before a sign-out or reset (one the
  account has said may be in someone else's hands), with the operator, plant a history key over
  the author's old messages, the forgery *Taking one* refuses. More generally a history key
  reaches anyone else only through a member whose device opened it: if every such member leaves,
  is removed, or loses or resets its devices before sharing, the rest never get it, since the
  plain copies are gone once sealed. The first window runs only from the key's making to a
  wrapped member's device next syncing. History keys
  grow with authors × ranges × recipients: about 400 + 235 bytes per recipient each, so 50
  authors with 5 ranges each in a 50-person chat take about 3 MB; nothing is re-shared, so
  nothing grows after (§10).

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
   run by default, listing the local backups older than that verified backup; `--yes` deletes
   them through the backup tool's own catalogue (D7, the path rotation uses, D-484), never by
   removing files directly. Offsite uploads are parked until after track E (D-466); when they
   resume they start from a backup taken after step 3, so no plain copy goes offsite.
   Never-returning accounts' plain data stays in the live database and the backups after, as
   their own content.

---

## 10. Performance and size

| Budget (SPEC §9) | Effect | Measure in E1 |
| --- | --- | --- |
| Web opening JS ≤ 300 KB gz (D-116, D-156; 291 KB on 2026-11-13) | The seal glue (WebCrypto calls, envelope handling, keyring store) is in the opening script, estimated 6–10 KB gz; setup, Link, recovery and friends screens load on demand (`lazy-screens.ts`). Ciphers are WebCrypto, so no cipher code ships. | gz size of the glue; `verify.py`'s count |
| Wasm ≤ 640 KB gz (D-108, D-524, D-542) | Layouts only (classes, bound values, AD, padding, envelope parse, plan/finish, the MAC and signature statements, canonical payloads, keys::due and the chains, base32, codes, Shamir, file layout), no cipher crates (`seal` feature off for `chorus-wasm`), estimated 15–30 KB gz. | before/after |
| Android cold start ≤ 1 s | The front card renders from the projection (plaintext in SQLCipher); the keyring loads after the first frame. The `.so` grows by p256 (ECDH and ECDSA), aes-gcm, hkdf, hmac (estimated 150–250 KB per ABI). | cold start on the device; `.so` size |
| Send → rendered ≤ 50 ms; widget → switch ≤ 150 ms | Sealing is off the render path (§3.7); a switch without a note seals nothing. | unchanged tests |
| Reconnect with 5 000 queued ops ≤ 10 s | Outbox already sealed; incoming ops opened on arrival: native AES-GCM is fast, WebCrypto costs a call per field (estimated 0.05–0.2 ms). | opening 5 000 typical ops on web and Android |
| Server ingestion ≥ 2 000 ops/s; rebuild 1 M ops ≤ 60 s | No crypto on the server; bigger payloads to parse and write. | `perf.rs` and the G1 load run with a sealed corpus |
| Authenticated structure (§4.11) | An HMAC per authenticated op, an ECDSA signature or verification per space epoch or grant (WebCrypto and native, 0.1–0.5 ms each); none per message. | time for a profile edit and for opening a chat's key records on web and Android |
| History keys (E6, §9.4, E0e r11) | One `key.history` per author, range and root, about 400 bytes plus 235 per recipient: 50 authors with 5 ranges each in a 50-person chat take about 3 MB; it grows with authors × ranges × recipients (Chorus chats are small groups; 500 accounts each with old messages would take about 300 MB). Nothing is re-shared in the background, so nothing grows after sealing but the shares people tap. Sealing sends whole groups, up to 500 ops a request, one savepoint per group. | key count and bytes, and `POST /ops/seal` throughput, on a sealed copy of the live database |
| Post fingerprint per root change (§4.11 "Posts", D-338) | One SHA-256 over about 73 bytes per post (730 KB at 10,000 posts: 0.44 ms on the PC, estimated 1–4 ms on a phone) at each rotation and each check of one; record digests once per synced visibility op (13 MB for 10,000, estimated 0.1–0.3 s on a phone, once, for a device that links later). | fingerprint and full recomputation at 10,000 posts on Android, wasm and the PC |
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
| **E4** Views and audiences (stage 2) | Auth shapes and statements of §4.9; numbered family snapshots, since-scoped additions and named removals; signed acceptances; each key change as one batch applied whole or refused; one digest-bound carry and one post fingerprint per root, named by the root (D-338); refused writes redone under the current root, never renewed; conservative P fallback with stable display; explicit post audience restatement before an edit, and item keys changed only with visibility; private and shared-audience posts, files and keys; filtered key views; cards and heir selectors with the identity release gate; the account card, with `account.set`'s `display_name`, `avatar_blob` and `avatar_key` sealed under the card key from the account's first `key.audience` (plain until then, D-340); default handles; sealed feed name leaves and three-valued server filters; Android, push and inbox text on devices | All stage 2 fixtures below pass on core, wasm, WebCrypto, UniFFI and the SW where applicable; privacy_audit a33–a35, a42, a46, a47's account cases, a50, a51, a54, a55, a58–a65 and the reveal property test pass; concurrent actions never widen and are never lost silently: the server refuses a key change only where it would widen, an addition left out is made again and a late audience change is listed for the person; a friend's profile/posts open offline and switch notifications render names |
| **E5** Spaces (stage 3) | `key.sealed`; an internal space's own epochs from its first guest; Signed space epochs (start, confirmed restart after total key loss, leave, join without history, revoke) with their `after` and `grants`, grants delivered to every member, per-device checkpoints carried by `key.carry`, link or ask, §4.4 signed sources, roles and terms, branch-scoped journal union, bounded state/register trees, qualifying wraps and sticky reading, member check and warned Ask, the server's `conflict` and `stale_key` on epochs and grants, asks opened by the person, successors after a leave or another member's revoking change, Left out and Give keys, the `seal3` gate, space card keys, the owner's Seal now with its list, sealed-scope memory, guests, files in spaces; restart eligibility over each present member's chain since its latest reset (E0e r2); boundary digests binding `space.create` by the D-498 authority object from the first one written | Two accounts chat on an isolated demo with the server holding only ciphertext (scan); a removed member's keys don't open a message written after; a joiner without `history` can't open earlier ciphertext of that epoch; privacy_audit a36, a47's space cases, a49; the chaos test (SYNC §9.3) runs with key ops and envelopes |
| **E6** Seal in place (stage 4) | `/ops/{id}/seal`, `/ops/seal` with files, `resealed` frames and cursor with the compare, whole-group sealing, history keys (`key.history`, its projection, taking one, "Share old history"), write-once restoring seals, projections regenerated, FTS dropped, plain blobs deleted, `secure_delete`, checkpoint and `VACUUM`, `seal-status` with `--scan`, the deletion script | On a copy of the live database: the run completes, the scan finds no plain content for sealed accounts, no free pages and an empty WAL, and lists the rest; a backup taken after is restored and scanned; the owner runs the deletion; privacy_audit a39, a45 |
| **E7** Friends (stage 4) | `friends` roots carrying `key.recovery {shares}` with their `key.share`s (D-508), `POST /recovery/shares/check`, requests and releases (`recovery_release` records and their wrap; E1's `shamir::recover` subset search is not used, since each release is checked against its share hash, E0e r11), one typed secret code per holder and the `tags` list, the split's own anchor, the recovery order of §5.8 step 7, the request shown and cancellable on the account's own devices; the root's split checks (one split, only `friends` changes it, one share per holder with `x` 1 to `holders`) on the server and on devices, the author check on `key.root` (a stage 1 amendment), the current split read from the newest root, turning it off as a `friends` root, the proposal's messages, requests and releases for the current split only, D-345 checked at request and release (mutual follow, no block), at most three open requests, the holder's `seal_alg` check before the tag, D-502's warnings and remake offers; the split's id in its root's reason (`friends:<rid>`, D-511: 2 to 5 friends, any 2) and a holder's checks of it, each release's `vouch` over the rid and N's 2 valid releases before its own deadline, the request's live check at release, and `recovery_seen` (`rid` and `left`) on unfollow, remove-follower and block (E0e r10, r11) | A restore with 2 of 3 friends on a demo (any 2, D-511); releases open only on the new device; privacy_audit a41, a48 |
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
  six or `friends:<tag>` (stage 4, D-508, D-511: its root fields with `lp("friends:<rid>")`, the
  only bytes that differ from a sign-out's). Stage 4 amendment (D-508, E0e r9): a root of any reason, a `reset`
  too, pushed by a device that an applied root since the newest reset revoked, before its session
  ends (D-307), and one other than `setup` or `reset` pushed by a device neither named in the
  root below's roster nor added under it by an applied `key.device`: `conflict`; one whose `self`
  does not verify, or whose `chain` does not verify by the root below's `sign_public` (a device
  that does not hold the root below, after an applied `key.device` whose MAC no device accepts):
  `bad_input`, while a recovering device's root once its own `key.device` under the root below
  is applied is accepted (§5.7 step 4; E0e r10); `setup` at an epoch above 1, or another reason
  at epoch 1: `bad_input`, and refused by a device a test server fed it, as are a roster naming a
  name its own `revoked` names or one that a root below it since the newest reset revoked, and a
  `recovery` entry the roster does not name or whose rid a root below it named (E0e r10);
  accepted: a reset by §5.9's N, which no root since the newest reset revoked. §5.9 races (E0e
  r10): N invited, another new device's reset applied first naming N in its `revoked`: N's reset
  and every retry `conflict`, N says it can't finish starting over and points to a new invite,
  whose reset is then accepted; N losing to an old device's rotation that does not name N: N's
  start-over-again reset is accepted.
- `alg.json` (D-504): for `key.root` (`exchange_alg`, `sign_alg`), `key.device` (`seal_alg`),
  `key.recovery` (`alg`, as a `key.root.recovery` entry), `PUT /devices/seal-key` and
  `GET /accounts/{id}/keys`. Accepted with `"p256"`: the statement bytes and the deterministic
  MACs equal E1's vectors for the same record (`fixtures/crypto/root_fields.json`,
  `root_mac.json`, `device_mac.json`, `recovery_mac.json`, `seal_sig_input.json`; the field is in
  no statement), and the stored reference signatures (`root_self.json`, `root_chain.json`,
  `seal_sig.json`) verify on every platform. Fresh ECDSA signatures are randomized, so new
  signature bytes are compared only for the deterministic test signer. Refused `unsupported_alg`
  by the server and by a device: `"p384"`, `"p256-mlkem768"` (a later stage's kind of name,
  unknown here), `"P256"`, `""`, in each field. Refused `bad_request` (server) and as malformed
  (device): the field missing, `null`, a number. Refused `bad_point`: `p256` over a compressed
  point, over a P-384 SPKI, and over the canonical 26-byte prefix and 91-byte length with a point
  not on the curve (E1's `is_canonical_spki` checks framing only; the curve check is the
  reader's). The order (§4.9 "Algorithm checks"): `"p384"` over a P-384 SPKI is
  `unsupported_alg`, not `bad_point`; a missing field over a compressed point is `bad_request`;
  a `key.device` whose `seal_public` is a compressed point and differs from the registered key is
  `bad_point`, not an equality failure; a push of a `key.root` with an unknown `exchange_alg` from
  a device below the §9.1 gate is `upgrade_required`; the same push above the gate with an
  unknown value over an invalid SPKI is `unsupported_alg`; `PUT /devices/seal-key` (no gate)
  follows steps 1 to 3. Devices: a device refuses a root whose `sign_alg` or `exchange_alg` the
  server stored as `"p384"` (a server that skipped the check), a `key.device` stored with an
  unknown `seal_alg` and a `key.recovery` stored with an unknown `alg`; another account's
  statement from `GET /accounts/{id}/keys` with an unknown `exchange_alg` is taken as unverified
  (§4.7), with no wrap made to it; an account whose epoch 1 verified as `"p256"` and whose epoch 2
  shows an unknown `exchange_alg` gets no wrap at all, not one to epoch 1's key. Server storage:
  an upgraded database whose devices have no seal registration keeps `seal_key`, `seal_alg` and
  `seal_sig` null together; a fresh enrolment followed by the `PUT` sets all three.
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

**Stage 2's fixtures** (E4; fixed keys/nonces, exact statements, MACs, digests, wrap AD,
canonical JSON and expected decisions). These cases extend the existing named files, not a
second copy of the same protocol:

- `crypto/mac.json`: purposes audience (epoch 1 and successors, empty members and open),
  root-carry (null and non-null carry and `posts`), op (`auth = {e, m}` over every field, version
  mutation; a `follow.accept` whose payload holds its `sig`, a changed `sig` failing the MAC),
  follow (every request field, integer `since`). Wrong account, key/root, field
  order, list order, digest and request name fail.
- `crypto/sig.json`: unchanged root/root-self statements verify recipient chains; the
  `follow-accept` statement's exact bytes (frame with the target's id and `sig.e`, then
  requester id and the 22-character request name `at`, never an HLC), verified with the
  target's key of `sig.e`; another requester, `at` or epoch fails. `crypto/wrap.json`/`ecies.json`: audience ring/prev/account grants, card-to-family
  grants and item-key wraps with every what/to/context in §4.9, including a `prev` opened with
  the previous filtered record's kid.
- `keys/audience.json`: newest epoch by number; snapshot plus exact-`since` additions, stale
  `since` and `auth.e` of another root ignored; same-number different snapshots conflict rather
  than being ordered by HLC; every family existing from first sealing and a bucket's epoch 1
  before its first assignment; `following` listing a pending request and granting only after a
  verified `follow-accept`; `friends` as both directions, effective only when both acceptances
  count; bucket membership requires a follower; named ends and unassignments before/after their
  addition, vetoing in every later epoch; a snapshot still listing a removed account making a
  successor due on a device that knows the removal; re-follow and re-assignment with fresh
  names; removal pauses writes until its batch is applied; the server's admitted membership
  refusing a successor that keeps a removed account and accepting one that leaves an addition
  out, which its device then makes again with the same name; an addition left out made again by
  any device while its root is current and only by its own device across a root change, dropped
  when an end names it, and counted only against its new `since`; a block written with the ends
  of every request between the two accounts, its lifting reviving nothing; a bucket whose
  creator stopped getting its epoch 1 from another device, and a root change meanwhile writing
  no successor for it.
- `keys/carry.json`: a root batch (root with `carry`/`carry_mac`, carry parts, every family's
  successor including empty, open and card) applied whole; two splits of one list into the
  same number of parts giving one identifier, another number of parts another; a root without
  its carry, or with a carry that doesn't hash to `carry`, giving no older authority and no
  family epoch, with writes sealed under P and display unchanged; `carry` null with
  `setup`/`reset` only; substituted bytes under a carried id (valid old-root MAC) failing the
  digest; the server's four tests exactly: a carry naming a post, a non-audience op (other than
  stage 3's `key.sealed` and an eligible E5 `key.space_limit` register, D-493 and §4.11 test 4), another digest, or an op two roots old that the previous carry doesn't name refused, and devices
  counting none of these either; a carry leaving a winner out, or naming an op that has since
  lost its part, accepted, with that part private on devices that hold the newer op, never the
  older value; a part decided by authenticated ops only, deleted entities' parts carried; a
  part's op under an older root with a later HLC (carried or not) never winning over one under
  the current root, and an uncarried one winning only where no op of a higher root exists, then
  leaving the part private; a refused batch rebuilt changing only the root's `carry` and `carry_mac`; a refused root
  dropped; no second carry for a root counting. Stage 3's `key.sealed` refs: `carry_sealed_ref`
  (§4.4's vectors).
- `keys/races.json` (round 3): **a busy account's revocation gets through**: a second device
  continuously changing audiences, accepting requests and assigning buckets while the first
  pushes a sign-out root batch, a removal batch and a member-revocation batch, with no wait
  before a person's root change or a retry; each batch applied on its first push, or on its
  next when an account it listed was removed meanwhile, whatever posts, edits and post
  visibility changes the second device makes; the late additions made again and
  counted, the late audience changes left private and listed for the person. **A late old
  narrowing does not deadlock**: an old-root narrowing applied after the rotator last synced,
  left out of the carry, keeps its part private on devices that hold it; an old-root op
  restored in the restore window, and one a misled rotator left out, never make a later root
  batch refused; the next rotation applies on its first push.
- `keys/reset.json` (round 3): **a reset's first epochs**: the reset root pushed alone, then
  every family's first epoch under it as one batch, numbered `latest + 1` with `prev: null`,
  members from the lists the person confirmed; the server refusing `prev: null` on a second
  epoch under that root and accepting it on the first; a recipient's `prev` walk ending there;
  pre-reset ops neither counting nor taking a merge position, and the next carry unable to name
  one; the target's acceptances signed again under the reset chain and counted by a requester
  only once its person accepts the reset, and by a newly linked device of the requester; a
  requester's reset leaving the target's acceptances good; an acceptance made while the target
  was unsealed signed again at its first sealing and then counted (the requester then grants
  `following`); an account sealed before E4 whose root rotated without a carry getting epoch 1
  of every family under that root.
- `keys/redo.json`: an outbox op refused `stale_key` across one and two root changes, resealed
  and MACed under the current root with its id, kind and HLC, losing to a later action by
  another device and beating an earlier one by the ordinary merge; an addition redone with the
  current `since`; one dropped with a Sync issue when an end or unassignment names it; an
  applied own op left out of a carry by a misled rotator listed for the person, never restated
  by itself; no device redoing another device's op; a `post.set_visibility` refused for
  `conflict` rebuilt as a new op with a later HLC, not redone.
- `keys/post.json`: no post in a carry; a current-root `set_visibility` with a new `item_key`
  preceding an edit after a root change or revocation; two concurrent edits sealing under one
  key; two concurrent `set_visibility` with the same `based_on`, the second refused and rebuilt
  (a restatement takes the winner's audience; the person's narrowing rebuilt by itself after a
  restatement, and shown to the person after a real change); an edit racing a narrowing refused
  and resealed under the narrowed key; every `set_visibility`, widening included, making a key
  a member removed earlier can't open; the union of wraps; displayed old audiences persisting
  until editing; an explicit edit from a stale verified audience as the documented freshness
  case; a P-only fallback opening only locally; Hydrogen's trace (a narrowing rebuilt after a
  root-change restatement with a later HLC) ending narrowed on every device; a
  `set_visibility` whose HLC isn't later than its `based_on`'s refused; a refused restatement
  dropped when the winner's key is wrapped only under current keys; an op under a lower root
  with a later HLC never winning.
- `keys/posts.json` (D-338): `posts_id` bytes for an empty list and for three posts given out
  of order (sorted by post id, bare ids, authority digests, u32be count), and `root-carry` with
  `posts` and `seen` null (empty lp, then eight zero bytes) and non-null, `seen` 0 included; `D_i`
  across two rotations (a post's decider under root i − 2 fixed again by root i, a post created
  under root i − 1, a deleted post kept, an op under root i − 1 with `seq` above `seen` left
  out); `D` none at a `setup`, a `reset` and a root rotated before E4, with nothing checked; a
  root with `posts` and `seen` set when `carry` is null, or only one of them null, refused. **A
  forged old-root widening is rejected**: after a sign-out rotation, an operator-inserted
  `post.set_visibility` under the old root, valid MAC from the signed-out device's key, later
  HLC, wider audience, on a post untouched since the rotation: placed after the root (`seq`
  above `seen`), it doesn't count on any device that adopted the rotation, the post has no
  authority, an edit restates it private, nothing wider is sealed; placed below `seen` for a
  device that links later, that device disagrees, lists it and seals nothing wider. **A
  conflict rebuilt from a winner that doesn't count**: an edit racing that forged op is refused,
  and the device restates the post to `P` based on the forged op and seals the edit under the
  new key, never the forged one; a person's own visibility change refused against it is shown
  to make again. **An honest late old-root change is dropped and reported**: one applied
  between the writer's sync and its root (`seq` above `seen`) is not fixed, doesn't count, leaves
  the post private on edit if it is the greatest, and is listed on its device "Your change to …
  didn't go through"; the root is applied on its first push all the same; one reaching the server
  after the root is refused `stale_key` and redone under the new root, where it counts; a
  writer's own pending op is pushed after its root and redone, never fixed from the outbox. **A
  device joining after the rotation agrees**: a device linked after two rotations, syncing the
  whole log, computes the writer's list at both roots; one shown an extra forged op below
  `seen`, or missing a decider, disagrees and says so in Sync issues; on a restored server, a
  root in the backup checks the same, and one written after the backup was taken may make a
  device that first checks it there disagree (the restore limit), never agree to another list.
  **A disagreement clears**: a disagreeing device writes the next root (a sign-out) with
  `posts` and `seen` null; every device, it included, then has `D` none, agrees, lists once that
  older posts need their audience set again, and treats them as private on edit; a later
  visibility change by the person counts on every device. Separately, a disagreeing device that
  doesn't write a root agrees again at a later root whose list it computes the same. The
  server's `based_on` decider for a post whose ops carry no `auth` (from before E4) is its
  `post.create`.
- `keys/chain.json`: whole-statement pin, substituted exchange key, conflicting statement,
  verified continuation, accepted reset and hidden revoking root; grants only to the current
  exchange key; the revocation test (families granted to B's older key rotating in one batch
  with the card family, nothing due afterwards, a reset only once accepted; an ex-follower's
  change making nothing due, the card family included; a card epoch held through an older
  family epoch granted to B's old key making the card family due alone); a swapped first
  pin whose chained epoch-2 fingerprint matches; signatures using their own root epoch, not
  wall time.
- `crypto/classes.json`, `plan.json`, `check.json`, `ad.json`: every §2.2 addition and phase;
  create-only fields rejected on Set, no forward handover, legacy notes, per-subject v2
  annotations, whole copied attachment rows under destination coordinates, sealed feed name
  leaves at arbitrary depth, and private fallback.
- `keys/cards.json`: ordinary row bytes unchanged; two heir selectors for one subject have
  different rows; a selector's `card` as an array in `as_ids` order, with no `color` or
  `avatar_blob` (bound as null); bounds/as_ids/avatar mutations fail AD; an unauthenticated
  `card.set` not taken by the owner's devices; null evicts only its row; all-remap
  recomputation withholds stale selectors; hidden mappings/ends never grant; source never sent;
  atomic released revisions and local clock advance give no early identity fact; the card key
  wrapped under an empty family and opened by its first member; a member leaving the last
  family rotating the card key in the same batch, with nothing sealed under the old card epoch
  meanwhile; a `card.set` under an older root with a later HLC never winning over the card
  resealed after the rotation; an account card with sealed display name, avatar hash and file
  key, no outer avatar hash, avatar ciphertext opening only with that file key; follower and
  followed-account delivery, stranger/pending-request lookup yielding only `@handle` and a
  generic avatar; co-member account card delivered with member names off and no member card;
  removal from the last eligible relationship evicts its audience card and rotates as above,
  without evicting a still-entitled space card; name/avatar edits and epoch changes rewrite
  account cards. Stage 3 space card checks (`due/*.json`): space card envelopes and `card:<space>`
  grants require the current `card:<space>` and current live space epochs (`stale_key` otherwise),
  reject account-addressed `card:<space>` grants and unentitled older-epoch `to = key:<kid>`
  wraps, rotate `CK(A, s, m+1)` on own root changes and on any successor omitting a wrapped
  holder or raising a holder's wrap root regardless of `reason`, and hold space cards and
  root-rotated `CK(A, s, m+1)` wraps while a `leave` or `revoke` is due. `keys/views.json` and
  `crypto/push.json` include no plain account name or avatar;
  an unopened/missing card renders `@handle` and a generic avatar on every client.
- `keys/views.json`: exact filtered canonical JSON for normal/open families, no membership or
  other recipient's grant. `crypto/push.json`: ordinary/selector cards, post keys and copied
  attachment-bound text open from the payload alone. `notify/describe.json`: the same privacy
  inputs yield the same Android/web/SW/inbox words, including a missing-key generic message.
- `keys/limits.json`: two-device hidden narrowing, hidden removal plus snapshot, a stale root
  rotator (its carry omits the narrowing, its successors keep the removed member) and the
  devices that knew better undoing it, a stale family rotator and a stale post edit. Assert the
  wider writes the claim admits; do not assert secrecy that these traces cannot provide.
Every other fixture below is stage 2, 3 or 4's and changes with those stages. For account
authority the stage 2 cases above are normative; stage 3's old checkpoint/re-statement cases
below remain unreviewed and do not determine E4 behavior.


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
  same `x` counted once; a release whose decrypted `x` differs from its record's refused; each
  release's `vouch` from a fixed `a_h`, request and `rid`, and its share checked against the share
  hash the description gives it (E0e r11).
- `push.json`: payloads of §6.2 opened from the payload and the keys alone: a post with
  attachments, a card with a non-null avatar, a space card.
- `mac.json`: one MAC for each purpose of §4.9, with the canonical payload bytes for `op`; `root`
  with an empty `revoked` and with two names (`ls` in sorted order) and with the `mac` below, and `sealed` with a head and
  with a null (forgotten) epoch.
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
  later HLC and an unauthenticated audience change dated between: dates decide no authority and
  seals nothing wider than `P`; an entity whose only audience op is history sealed under `P`; an
  uncarried op under root 1 first delivered after adopting root 2: display history only,
  no wider sealing; a digest-matching carried op keeps its original authority position; an op under a root the device doesn't hold yet
  waiting; an op whose `auth` verifies under no held root failed.
`fixtures/keys/`:

- `due/*.json` (stage 3 cases): join with and without history, keyless joiner, leave,
  lazy successors after a participant's revoking change, internal-space first guest
  (`channel.set_permission` before `start`, `keys::due` `start` recovery) and subsequent guests
  (with and without channel-override `history` / `let_in_at`), non-owner guests exempt from writing
  `revoke`/`leave` successors, card keys for spaces (rotating `CK(A, s, m+1)` on own root change or
  any successor omitting a wrapped holder or raising a wrap root regardless of `reason`, holding
  space cards and root-rotated `CK` wraps while `leave`/`revoke` is due, `stale_key` on old
  `card:<space>` envelopes or obsolete `to = key:<kid>` targets, rejecting `card:<space>` to
  `account:...` and unentitled older-epoch key wraps), forged joins and grants giving no space
  authority. Account carry, redo and post cases are in the stage 2 files above; there are no mass
  account restatement vectors.
- `chain.json`: other accounts' root chains accepted and refused (§4.7): a genuine signing key
  with a substituted exchange key refused (its `self` fails), a second statement for a pinned
  epoch refused, a space epoch signed by epoch 1's key verified after the signer rotated to epoch
  2; a chain with a reset first shown to a new device pinned at the reset with no "keys changed";
  B's signature on a successor of space epoch n by an epoch below B's floor for n refused,
  whatever its `at`, and one at the floor accepted however skewed its `at`; the account's own
  roots taken by a device that missed two rotations (only root 3's wrap: it walks `prev` 3 → 2 → 1
  and adopts 3; a walk ending at another root, or through a record that differs from one it saw,
  refused); a root record whose `revoked` names a device, and a later wrap to it never written.
  Space chains: the stage 3 vectors listed at the end of §4.4 (draft) replace the earlier list
  (checkpoints with `gen`, rules (a) to (c), invitations).
- `race.json`: two devices writing the same epoch; the loser's dependents refused and rewritten;
  for a root, an audience epoch and a space epoch, the winner stops right after its epoch is
  applied and the loser and every other holder adopt it from the record alone; a second live
  successor of one space epoch refused `conflict`, and a space epoch or grant signed under an
  older root refused `stale_key`; a device writing no checkpoint for its own epoch before the
  server acknowledges it; a newly linked device that finds a root newer than its Link's writing
  its `key.device` under the Link's root, asking for approval, and added by the Link's maker
  first.

**Stage 4's fixtures** (E6, E7, E8; not signed off, E0e r2). Fixed keys and nonces as for
stage 3; each case names the rule it pins.

- `space_create_digest.json` (D-498, E5 builds it): `space.create`'s `chorus-authority/1`
  digest identical with `name`, `icon` and `description` plain and sealed in place, and with
  their values changed; a different digest when `kind`, `color` or `settings` changes. E5's
  first boundary digest over a pre-E5 space equals the one after E6 seals it.
- `history_key.json` (D-512, §9.4 History keys, E0e r11): in a shared space, authors A and B each
  make their own key for their own old messages, neither waiting for the other; a range cut at a
  member's `joined_at` and a guest's `let_in_at`, inclusive (a message at the floor is in the
  later range); `until` equal to epoch 1's applied time covering a message ordered before epoch 1
  in the same millisecond; the `space-history` statement bytes and record reference. First
  recipients: a member shown only a projected space `history` when the key is made is wrapped
  (D-509); a keyless participant and one with an unaccepted reset (its newest root or an earlier one) are left out;
  a guest seals its own old messages, its key wrapped to every entitled member. Refused
  (`bad_input`, `conflict` or `stale_key` as the row says): in an internal space; before epoch 1
  applies; a wrong `after`, `parent` or `segment`; `sig.e` not the author's current root; a range
  past epoch 1; another participant's floor inside; an overlap with a usable key of the same author, segment and root;
  an author not holding `after`, or holding it only by a `via: read` grant; `grants` leaving out
  an entitled member that never reset (a guest wrapping only itself, Hydrogen B2); a
  `to = key:...` grant of a history key. Floors moving (Hydrogen H2): `B` given `history` after
  A made `[0, 119]` and `[120, 200]` → A keeps sealing under them, makes no `[0, 200]`, and `B`
  gets them only by a share; `B`'s `history` taken away inside a range → that key unusable,
  A makes a new key for the rest, what it sealed stays; after a root change of A, A makes new
  keys for what is still plain. Taking one (Hydrogen B1): a key whose signature counts at the
  head → taken; after A signs out a device or leaves, a device that had not opened it → not
  taken directly, taken through a counting share; a key or share made by a signed-out device of
  A, or by a member who left, first delivered after → not taken; a share by a guest, by a member
  joined without `history`, or wrapping another key (kid mismatch) → not taken; a key opened
  before stays readable. Sharing (D-512): "Share old history" shown on a later member's row,
  on a participant who set up later, and on the person's own row for its device linked after A
  signed out a device; never shown when a counting wrap or share exists; nothing written without
  the tap (no due item, no wait); a repeat share of the same `kid|to` applies and either opens.
  E0e r12: a guest author's key in a shared space (Hydrogen r11 H1) → taken directly by every
  member's device while it counts by §9.4's own test, and members can then tap Share for it; the
  same guest left, or shown with a reset above `sig.e` the device has not accepted → not taken
  directly; no cut rule applies (a cut naming the key changes nothing). Reset then rotate
  (Hydrogen r11 H2): B resets at 5 and signs out a device at 6, A has not accepted the reset → A's
  key leaving B out applied (not `conflict`); one leaving out a participant who never reset →
  `conflict`; B then gets it by a share once a member accepts the reset. A guest author whose
  every entitled member has reset (Hydrogen r12 H1, E0e r13), long ago or not yet accepted → a key
  wrapping only the guest `conflict`; the same key wrapping one member at its current exchange key
  → applied, and that member's Share old history reaches the others; the guest's device, having
  accepted no entitled member's reset, makes no key, and the messages stay plain and readable to
  members; a guest with no entitled member that has keys makes none either; a member author
  leaving out every member who reset → applied (its own wrap is a member's). E0e r14 (SubQ r13 1):
  a guest `G`'s key wrapping `[G, M]`, `M`'s device offline; `G` leaves, makes any revoking root
  (a sign-out, for one) or resets before that device opens it → not taken, no Share old history shown on any row (no
  member holds it), those messages waiting; `M`'s device opened it first → `M`'s share reaches
  the others; `G` let back in with no revoking change above `sig.e` → taken again. `M` the only
  member whose device opened a key, leaving before sharing → the other members never get it. Post-reset share
  (Hydrogen r11 M3): B wrapped at `X₁`, then resets to `X₂`, K still counting → Share old history
  shown on B's row, a share to `X₂` written; after it, not shown; a share to `X₁` → still shown.
  An ordinary root change of A, adding a device (DeepSeek r11 M4): a first recipient's device
  that had not opened K → taken directly; A's new seals use a new key. The history share
  (DeepSeek r11 H1): the `space-grant` statement bytes with `lp("")` for role and term,
  `lp("history")` and the signer's `by_term`; applied for a present member to an entitled
  participant; refused: `via: read` naming a history kid and `via: history` naming an epoch
  (`bad_input`), a guest signer and an unentitled recipient (`forbidden`), a `to = key:...`
  (`bad_input`), a non-null `role` or `term` (`bad_input`, E0e r13), an earlier segment's key and an
  older exchange key (`stale_key`); `role` and `term` both null → applied, its bytes those of the
  share with both omitted (E0e r14). A key-addressed
  grant naming a history key as `kid` or `key:<kid>` (DeepSeek r11 M3): `bad_input` at the server,
  and, shown by a test server, never taken by a device. An author who left and came back without
  `history` (Hydrogen r11 L7): its key over its own old messages, its own floor inside the range,
  applied and wrapped to it; another participant's floor inside → `conflict`. Rebuilding
  `space_history` from the log gives the same rows.
- `old_message_ops.json` (§9.4 *Old message ops*, *Whole groups*): in one range a public message,
  a `system_only` aside, a members-only message and a message in a thread under the aside, each
  with an edit and a photo (`attachment.create` before its message, an `attachment.set` after).
  Only the public message's group opens with a history key; the others stay under the author's
  `P` (a seal of one under a history key `stale_key`, Hydrogen H4). A group sent whole, applied in
  one transaction; a batch missing one op of a group `bad_input`; a crash mid-group leaves it
  all plain; a group over 500 ops sent alone; a 500-op batch with one group `already_sealed`
  and the others applied, per-group answers. One photo listed by two old messages of its author:
  under `P` when either is not public, else in the earlier message's group only (Hydrogen M2).
  An unlisted attachment under the author's `P`. A never-guested internal space and an internal
  space after its first guest: every old message under the owner's current `P` (D-513), a
  history key there refused. A shared space with no epoch: nothing sealed. A partly sealed group
  shown by a test server: the plain rest sealed only under the key its sealed ops name, by an
  author device holding it, else left plain and listed. E0e r12: a group another device of the
  author already sealed whole, sent again → `already_sealed` (or `200` with the same payloads),
  never `bad_input` (Hydrogen r11 L7); a seal naming the author's history key as `k`/`w` accepted
  by ingest, and a new message write naming one → `stale_key` (§8.2, DeepSeek r11 M5); the two
  file trade-offs above are those *What is left* states (DeepSeek r11 L9).
- `reseal_race.json` (§9.4 *Replicas*, *Before a restart*): two devices of one author seal the
  same group; one gets `already_sealed`, its uploaded sealed blobs are collected as unreferenced
  uploads; a replica holding a different opened value shows "Sealed copy differs"; one that
  can't open the new payload keeps what it had and lists nothing. Restore (D-510, D-514): a
  message from before epoch 1 that E6 had sealed under history key H0 (in an internal space,
  under the owner's old `P`) comes back plain after a restart; a device of its author holding the
  sealed copy re-sends the group, and another of the author's devices seals it fresh under the
  new segment's history key H (internal: under the owner's current `P`), in both orders: the
  first stays, the second gets `already_sealed` (Neon r9's N1); with no device keeping the copy it
  goes under H. A restored file whose sealed blob the server lost: uploaded again from the
  device's copy first, or the group sealed fresh under the same key from the plain payload and
  blob, or left plain and pending, never a reference to a missing blob. Refused: the same re-sent
  by another account's device (`404`; it keeps its copy and shows "Sealed copy differs"), a
  restoring seal after the op was sealed (`already_sealed`), a message op under a live epoch, a
  public message under a history key of another author or whose `covers` misses its
  `received_at` (`stale_key`), a non-public message under any history key, a public
  shared-space message under a `P`, and an account-scope op under a key outside its `KeyRule`'s
  family (`stale_key`). Accepted (E0e r4): a restored plain `space.create` and a server-written
  default `channel.create` that E6 had sealed in place under live epoch E2, re-sent by a device of
  their author account after the space moved to E4 (and after a restart, under the old segment's
  E2); refused: either under another space's epoch (`stale_key`). E0e r12 (Hydrogen r11 L7): in
  an internal space, a `space.create` and a `channel.create` sealed under the owner's `P` before
  its first guest, restored plain after the space gained epochs, re-sent sealed → accepted under
  that `P`.
- Stage 3 amendment vectors listed at the end of §4.4: `restart_chain_since_reset` (now also,
  E0e r10: a member's `friends` root, with a space head exposed to it and with none, leaves an
  otherwise reachable chat not restartable),
  `dm_one_present_reset_restart` (D-505) and
  `restart_seals_never_sealed_history` (now also: an aside and a members-only message still
  plain before the restart are sealed under the author's current `P`, never under H; E0e r12,
  DeepSeek r11 H2: §4.4's boundary prose now admits P1's restored plain copy sealed under H, as
  this vector already did, and refuses a message whose stored copy is sealed moving under H).
  `space_due.json`'s T → M → O case no longer has a history-epoch variant (Hydrogen r11 M6).
- `recovery_split.json` (D-500, D-502, D-508, D-511, §5.8, E7): a valid setup with 2 and with 5
  friends, each one `friends` root whose `recovery` holds the split (`threshold` 2) and whose
  roster names `recovery:<rid>`, the shares in its batch, each with the split's description; the
  share hashes and `rid` bytes from fixed shares, anchor and `public` (§4.9 "The split's id"), and
  the root's statement bytes a sign-out's but for `lp("friends:<rid>")` (E1's MAC and signatures
  unchanged); a replacement (the old split in `revoked`, the new one in the roster and
  `recovery`) and a turn-off (the split in `revoked`, nothing in `recovery`, a random 43-character
  tag). The check call (`POST /recovery/shares/check`, step 2): `ok`, and nothing stored;
  `bad_input` for a duplicate holder or `x`, `x = 0`, `x` above the holders, one holder or six, a
  share to a non-holder or a holder with no share, `c` not 168 characters, a `rid` not 43
  characters or used; `stale_key` for a share to an older exchange key (wrapped again, same
  `rid`, checked again); `conflict` for a non-mutual or blocked holder; `forbidden` for a device
  holding no root, for one that an applied root revoked, in the moments before its session ends
  (D-307), and for one left out of a newer root it has not synced (it signs nothing, says "not
  saved", and asks again only once it holds the newest root); a `stale_key` answer while another
  device's root takes e + 1: the device never draws e + 2 by itself and says "not saved" (S4-M7).
  Refused roots (`bad_input`, and refused by a device that a test server fed them): a split with
  `threshold` 3, or with 6 holders (E1's `check_kind` alone accepts both; E7's checks refuse
  them); two splits in a roster or in `recovery`; a `friends` root keeping the old split,
  carrying a code key, revoking a device, a token, a code key or a split retired before, or
  naming a retired split in its roster; a `friends` root with no new split and none to revoke; a
  `friends` root whose tag is not its new split's rid, or, turning off, is the rid of a record; a
  reason `friends` with no tag, or a tag of another length, or 43 characters that are not
  canonical base64url (E0e r12: §4.2's device check now states each of these and the split
  bounds, Hydrogen r11 M5); a sign-out, `code` or `token` root
  dropping or adding a split or naming a retired one; a `recovery` entry the roster does not name;
  a `friends` root bringing back, as a new entry of its `recovery`, a rid retired two roots before
  (retired at e, a sign-out at e + 1, the reintroduction at e + 2), apart from a roster naming
  the retired rid bare, and a roster naming a device revoked two roots before. Refused by the
  server only (`bad_input`), never by a device, which can't tell an incomplete batch from one it
  has not fully synced (reader vectors: a root whose shares have not all arrived is not refused):
  a share missing, twice or to a non-holder in the batch; a `key.share` whose description differs
  from another share's or from the root's entry (`epoch`, `alg`, `public`, holders, `x`), or whose
  `rid` is not the root's tag; a `key.share` outside a `friends` root's batch; a `key.recovery`
  pushed as an op of its own. The author check (`conflict`, E0e r9): a root of any reason, a reset
  too, from a device that an applied root since the newest reset revoked (a sign-out root applied,
  the session not yet ended), and a root of any reason but `setup` and `reset` from one neither
  named in the root below's roster nor added under it by an applied `key.device`; a `chain` that
  does not verify by the root below's `sign_public`: `bad_input` (a device holding no root, with an
  applied `key.device` whose MAC no device accepts, can't take the epoch; a recovering device's
  root after its own `key.device` applied is accepted); a root whose `chain` verifies but whose
  `mac` or wraps no device accepts: applied by the server, refused by every device (E0e r11: the
  server's check shows authorization of the statement, not a usable record); `setup` above epoch
  1 `bad_input`; a reset by a device invited after the newest reset applies. Never refused at the
  root's push, each change with its own outcome: a holder that unfollowed or was blocked after
  `ok` (the root applies; that holder gets no share, notice or release, D-506, and D-502's remake
  offer shows); one that rotated its exchange key (it gets its share, opens it through `prev`, is
  notified and releases; no remake offer, and a split of 2 stays usable); one that reset (it gets
  its share and its notices but can't open the share, "This recovery share can't be opened any
  more"; D-502's remake offer shows). Races, each on the server and on a second device: a friends
  change against a sign-out, a new code, a token revocation, another friends change or a reset at
  e + 1, in each order: the winner applies; the friends change, when it loses, is discarded ("Your
  recovery friends were not saved: check them and choose again." or, for a turn-off, "Recovery
  with friends was not turned off: check and turn it off again.") and the current split is the
  winner's: the friends before when the winner is a sign-out, a new code or a token revocation;
  the winner's friends when it replaced them, and none when it turned them off (a replacing and a
  disabling device in each order, and the loser's adoption of the winner delivered late: it shows
  the winner's split once it adopts, never the friends before); a reset winning: the friends
  device never adopts it by itself, is signed out, and the account has no split; when it wins, the
  replaced split is refused at once (no share delivery, requests or releases) and the other change
  is discarded with its own message; a `conflict` answer alone leaves the proposal unsettled
  ("Saving your recovery friends…"); a device with an unsettled proposal offers no friends change
  ("Waiting for …"). The traces of E0e r3 to r7 as root chains: S1 at e + 1, its turn-off at
  e + 2, S2 at e + 3, with e + 2 withheld from a second device, which stays at e + 1 or takes
  e + 2 before e + 3, never two current (S4-M2); a turn-off and an ordinary root racing for e + 1:
  one wins, and S1 is never current after its turn-off applied (S4-M3); S0 and S1 set up from two
  devices at once: one is discarded, never a split left waiting (S4-M4); A, B, a turn-off of B and
  C as e + 1 to e + 4, a racing root refused at each, and step 7 with A: the chain goes on past
  e + 1 with no wrap to A, "These recovery friends are no longer active (they were replaced or
  turned off).", nothing adopted (S4-M5, S4-M6). After a reset the account has no split until a
  `friends` root makes one. (S4-H3) a device signed out by root 2 that, with a test server, tries
  to change friends after a `friends` root 5: a split or turn-off record of its own is
  `bad_input`, a root 6 it makes has no `chain` by `G₅` and every device refuses it, and step 7
  with root 5's split never reaches it; a device offline since root 1, shown by the signed-out
  device and the operator a false root 2 that changes its friends, checks it out and adopts it
  (stage 1's limit); approved onto the real chain, its current split is the real one and its own
  friends proposal on the false root reads discarded (S4-M9). What a holder keeps (E0e r11): a
  share is counted and shown only when the account's verified root of the description's epoch
  has reason `friends:<rid>`, the description hashes to `rid` with that root's signing key, and
  the share opens to the `x` and share hash the description gives this holder; dropped and shown
  to nobody: a root of another reason or tag, a root not on the account's verified chain, a
  description not naming the holder or giving another `x` or hash, a share whose `y` was changed
  (its hash differs: Astra r10's finding 8), a `to` not its key, a decrypted `x` not the record's;
  a share whose root the holder has not verified yet stays unshown until it has; a split that a
  later `friends` root or a reset retired on the holder's chain: not shown, nothing released ("no
  longer in use"); a holder device that verified root `e₀` shown a second root `e₀` naming
  another rid (by a test server with a signed-out device's key): "@a's keys changed", nothing
  vouched for it, after a later sign-out, code or token root too (Astra r10's finding 2). The
  stated limit (E0e r12, Hydrogen r11 M4): a holder device that verified `e₀` but not the
  sign-out root `e₀ + 1`, shown by the signed-out device with a test server a false `friends`
  root `e₀ + 1` naming another split → takes it and vouches for that split; one that verified
  the real `e₀ + 1` → refuses; after a remake above the sign-out, a holder device that verified
  it → refuses the false one.
- `recovery_request.json` (§5.8 steps 4 to 8): a request for a retired, replaced or unknown `rid`
  refused; a fourth open request `conflict`, a place freed by cancel or expiry; N cancelling;
  releases refused for a split that stopped being current mid-request ("Ask again"). Step 7's
  outcomes: a later `friends` root after the anchor → "no longer active", nothing adopted, and
  (E0e r12, DeepSeek r11 L6, here and for the reset outcome) the request deleted, every code
  erased, the recovery code and Start over offered, the request's place freed; a
  `reset` above the anchor (real, and one a test server made with no `chain`) → "This account may
  have been started over on another device. Use your recovery code, or start over.", nothing
  adopted, never "no longer active"; a later sign-out root that carries the split but whose wrap
  to it is withheld, delayed or does not open, and a delayed intermediate root (a gap) → "Still
  getting this account's keys…", nothing adopted, then recovered once it arrives; the current
  split → recovered. Valid releases (E0e r11): 2 valid from different friends → recovered, with
  no other combination tried; a test server's own split, record and releases to N's seal key and
  anchor, all consistent but with no vouch that verifies → nothing adopted, the request still
  open; one dishonest friend with the operator vouching for a false split with any number of
  friends → that release ignored, nothing adopted; a dishonest friend's genuine-rid vouch with a
  changed share (hash mismatch) → ignored, and recovered once another friend's valid release
  arrives; 2 dishonest friends vouching for a false split → adopted (the stated limit, D-511); a
  vouch over another request of the same N, another device or seal key, or a `request` tag
  offered as a vouch → ignored; two valid releases with the same `x` → one counted; a `private`
  the server substitutes after 2 valid releases → "Still getting this account's keys…", `Kf` kept,
  recovered when the genuine record arrives; N's codes erased at 2 valid releases, at `until` and
  at cancel, `until` kept across a restart, a release arriving after `until` ignored though the
  server's `expires_at` is later. A friend shown a request for a `rid` it holds no checked share
  of, or one retired on its chain → "no longer in use", nothing released. Live request: a release
  after the request was cancelled or expired, the friend having approved before → `conflict`,
  nothing stored; a release of another request by the same N, served in this request's answer →
  ignored; an answer whose `id`, `device`, `seal_key` or `seal_alg` is not N's own → not used. A
  friend whose share no longer opens (they reset) releases nothing, while one that only rotated
  their exchange key releases. Friendship (D-345): ending the last mutual follow before the
  request (friend not notified), before release (release refused) and after release (kept), a
  block either way the same, the other friends still recovering with 2; an end naming an older
  follow request after a newer accepted one changes nothing. D-504 (E7): a valid code with
  unchanged SPKI and tag but `seal_alg` missing, `null`, unknown or not matching the SPKI → zero
  releases.
- `recovery_offers.json` (D-502, D-511): each warning's text before unfollow, remove follower,
  block, saving fewer friends and turning off (Continue makes the `friends` root), with the "stop
  working" line when fewer than 2 would be left; Cancel changes nothing; positive evidence only (a
  missing follow record changes nothing); the remake offer while at least 2 remain; fewer than 2
  left → "needs at least two friends"; the current split changed between offer and save → asked
  again; no automatic remake. The warning's facts (`recovery_seen`, E0e r10, r11): another
  device's split naming @b applied before this device's unfollow, remove-follower or block but
  delivered to it late → refused (`conflict`, its `rid` not the current one), and the device warns
  again naming @b; with the same split, two devices each unfollowing a different friend of 3 (each
  warned "2 of your 3 … will be left"): the first applies, the second is refused (`left` 2, now 1)
  and warns again with the "stop working" line (Astra r10's finding 7); Cancel keeps everything,
  Continue applies with the new `recovery_seen`; a friend's reset not counted in `left` (the
  server can't see it), so it never refuses an op; an op whose other account holds no share of the
  current split is never refused for it. A friend's key rotation → no offer, and the split stays
  usable (2 friends too); their reset → the offer shows.
- `token_revoke.json` (§6.9, E8): a content-token revocation as a D-320 proposal: the bearer
  refused after step 1 even when the root is then discarded (another root adopted at its
  epoch: "revoke it again",
  the token still listed as "Disabled, keys not changed" with "Revoke again" though `GET /tokens`
  no longer lists it);
  a `conflict` answer for the device's own root applied before a lost reply: unsettled ("not
  confirmed yet", no retry offered), then applied once the device adopts that root, and the
  display record written; a `conflict` with no root of that epoch adopted yet: unsettled;
  a stop after each step resumes from the receipt; `key.token {revoked: true}` with the replaced
  record's `root` and `ring`; on the applied root, a `revoke` successor in a space whose current
  secret has a qualifying wrap to the retired exchange key and none in a space without one
  (D-494); a token
  without content access revoked by `DELETE` alone, no root change. Denied bearer reads and
  writes are tested apart from the inability to open new content.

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
- a36 No space grant of an epoch before a no-history member's join or a D-454 no-history guest's
  `let_in_at`; its device can't open that ciphertext.
- a37 A device without `seal1` receives no envelope, and every push from it is refused `upgrade_required` (into a plain space too, before `must_seal` in a sealed shared space of a plain account, and before any D-504 algorithm check), its welcome saying `upgrade_required`, which wins over `suspended` (D-487).
- a38 Plain content in a sealed scope is refused (`must_seal`); a new write under an old epoch
  is refused (`stale_key`).
- a39 Sealing in place: another account's op is 404; a changed plain field is 409; nothing
  readable is left in projections, revisions, FTS, notification rows or front views; an aside or
  members-only message, its edits and files never open with a history key; an old op
  sealed under any key but its message's group's is `stale_key`; a sealed op is never sealed
  again (`already_sealed`, D-514).
- a40 A token without content access gets no root wrap; a revoked token's bearer is refused
  from the revocation's first step, even if its root change loses; a revoked token's key opens nothing
  written after: not its own account's content, and not another account's content (an audience
  or a space the token's account is in) written after that account saw the revoking root.
- a41 Recovery shares reach only their holders, and only while their split is current; releases
  only the requesting device; a request for another account, or for a split that is not the
  current one, is refused; a holder that no longer mutually follows the account, or is blocked,
  is not notified and its release is refused.
- a42 With member names off in a space, no space card of that account's members reaches the
  other participants there (account space cards still reach participants).
- a43 A token write can't carry a sealed-class field in plain.
- a44 A canary in a sealed op never reaches the server log, an error message or an ack.
- a45 After E6, the raw bytes of the database, its WAL, the archive databases, a backup taken
  after, the blob directory and the exports directory (an export made just before sealing and one
  left as `.part` included) hold no canary of a sealed account (searched as bytes, not rows).
- a46 Card delivery is the same whoever is fronting.
- a47 Forged structure gives nothing: with ops the test writes straight into the server's
  database (a `follow.accept`, `bucket.assign`, `post.set_visibility` or `member.set` widening an
  audience without `auth` or under an uncarried old root; a `space.join` with no holder's grant; a
  `key.space_epoch` and grants under a key the test knows; a `key.recovery` or `key.token`
  without a valid MAC; a root that changes a split without reason `friends`, or names two
  (stage 4, E7, D-508); a `reset` root; a genuine first `key.root` re-dated later with an audience
  change slipped in before it (no timestamp makes unauthenticated history authoritative); an old `follow.accept` replayed after a snapshot that left it out;
  a genuine signing key published with the test's exchange key; a space whose `space.create` is
  re-stamped with the test's account and a full chain it signs, shown to a new device of a member
  account; a `key.history`, or a share of one, signed by a departed member or a signed-out root,
  first delivered after it stopped counting, which no device takes, E0e r11; a key-addressed
  grant of a history key under the live epoch, which no device takes, E0e r12), the clients' `keys::due` and
  sealing write no grant, wrap or envelope that the test's keys open.
- a48 A friend-recovery request notifies the account's own devices (a courtesy), and a cancelled
  one gets no release; a holder who types a wrong code, or another holder's, releases nothing,
  and so does one shown a request whose `seal_alg` is missing, unknown or not its SPKI's. A
  release made after the request was cancelled or expired is refused (E0e r10).
- a49 A device that has seen a space sealed writes nothing plain into it after the test strips
  the epochs from what the server sends it.
- a50 After a follower is removed, a device signed out, or a content token revoked, an edit of an
  existing post opens with none of the keys the removed account, device or token held.
- a51 A follower can't list another follower or bucket member from key records: its `key` view
  holds no `members`, `ring`, `root`, `carry` or `mac`, and no other account's grant.
- a52 Withheld checkpoints with an invented join: a new device of an account already in S, shown
  none of its account's checkpoints and a `space.join` the test wrote with an account it made and
  a chain that account signs, opens and seals nothing in S until the person opens the ask, and
  the ask names the test's account as the signer.
- a53 Conflicting checkpoints: given two counting checkpoints on different chains, a new device
  seals nothing in S, lists it in Sync issues and asks; a checkpoint the test writes under an
  older root after a rotation, or naming a revoked device, moves no device.
- a53b A server-written `space.join` and a `key.space_epoch` the test signs with an account it
  made, listing a member it chose: no holder device grants that member anything, and a device of
  a participant left out of a successor reports it and widens nothing (§4.4).
- a54 An uncarried old-root op after a rotation: a `post.set_visibility`, `bucket.assign` or `follow.accept`
  under the old root, written by the test after the rotation with any HLC, gives no grant, wrap or
  envelope the test's keys open.
- a55 An empty family after a rotation has a new epoch under the new root; an addition under the
  old root not explicitly carried counts for nothing, regardless of timestamps or since.
- a56 One dishonest friend with the operator: the test, holding the server and one holder's code,
  makes a request for a device of its own; no other holder's device releases to it.
- a57 A signed-out device named active by the server: the test marks a revoked device active and
  writes, with the old root, a certificate for a device of its own; no device wraps the current
  root to either.

- a58 Selective omission: hidden narrowing stays wide on the targeted second device; hidden
  removal and snapshot keep the removed follower in its old epoch. A stale rotator trace has
  exactly the consequences admitted in §1.3 (until a device that knows better sees it), without
  a false promise that rotation detects the omission.
- a59 A root's carry with a narrowing is never overwritten by another device; a revoked key
  holder substituting a validly MAC'd body under a carried id fails the digest; altering the
  root's `carry` or any part fails `carry_mac` or the identifier; the operator alone can't make a
  requester count an acceptance without the target's `follow-accept` signature, or the owner's
  devices take a `card.set` without `auth`.
- a60 Key changes as batches: a root, its carry and its successors are applied together or not
  at all; a root whose carry is withheld seals only for P and changes no existing audience
  label; empty, open and card families get current-root epochs in the root's batch; a removal
  leaving the last family rotates the card key in the same batch.
- a61 Concurrent audience parts, follow acceptances and bucket assignments across one or two
  rotations: an addition a successor left out is made again and counts; an audience op left out
  of a carry leaves its part private (never the older wider value) and is listed for the person;
  an op refused before storage is resealed with its own id and HLC, never overwriting a newer
  part because it was pushed later; a busy second device never keeps a revocation from being
  applied.
- a62 Named ends and unassignments arriving before their addition, replayed accepts and
  old-since additions never revive what they name, in any later epoch; fresh re-follow or
  re-assignment needs a new name. Removal stops wider writes before its batch is acknowledged.
- a63 Two selectors of one subject cannot share a row; stale selector, changed as_ids/bounds,
  hidden mapping/end, local clock passage or a raw source record produces no early name or key
  grant; released replacement/null views are atomic. Ordinary card ciphertext still opens.
- a64 Quoted/forwarded attachment filename, mime, alt text and file key, saved feed names,
  legacy front notes and v2 annotations leave no plain canary; no create-only Set field or
  forward handover is accepted. Each copied file key binds its destination and file hashes.
- a65 Post fingerprint (D-338): after a sign-out rotation, a `post.set_visibility` the signed-out
  device's old root MACs, inserted by the test's operator on a post untouched since the
  rotation, widens nothing on any device that adopted the rotation (no member outside the
  fixed audience opens a later edit); a device linked afterwards either agrees with the
  fingerprint or lists the disagreement and seals nothing wider; a sign-out root is applied on
  its first push while another device keeps posting and changing post visibility; a root written
  by a disagreeing device widens nothing anywhere.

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

E0c records D-310 numbered families and named ends, D-311 exact carries, D-312 own renewals
and post edits, D-313 heir cards, D-314 catalogue reconciliation, D-315 honest limits, D-316
wire/check/review contract and D-317 bounded carries. E0c round 2 (2026-11-17, for stage 2's
first reviews) records D-324 key changes as one batch with one carry named by its root and no
renewals, D-325 follows with one-integer epochs, signed acceptances and lasting ends, D-326
named bucket assignments, D-327 cards, D-328 post item keys and stale visibility changes, and
D-329 current exchange keys, a member's root change and fingerprint scope. E0c round 3
(2026-11-17, for their re-review) records D-332 server checks that refuse only what could widen
(no starvation, additions left out made again), D-333 resets starting every family again and
acceptances signed again, and D-334 the `seal2` capability. Earlier decisions are amended in
place.

E0d revision 9 (2026-12-06) answers the r8 Opus review and awaits two independent reviews.
D-495 and D-497 settle recovery after total key loss in an internal space, a sole-member
shared space and a DM. D-470–D-479, D-483 and D-490–D-495 plus D-497 govern §4.4. D-494 (only positive evidence makes a key
change due) applies wherever a rotation or exclusion could follow from missing evidence. Record and byte contracts are in §§4.8–4.9.
The proposed E5 vectors at the end of §4.4 include the review sequences. Integration needs
account page and boundary-register projections, per-device authority checkpoints, exact epoch
and grant references, CAS refusal and digest repair. Clients implement link/Ask, role and DM
admission evidence, paginated sign-out cuts, bounded imports, guest/member evidence checks, retirement, pending writes and Give keys. See the triage for cross-lane
dependencies and earlier revision history.

E0c round 2 adds to the other docs: SYNC §2 and §6.2, a push batch the server applies whole or
refuses whole (§4.11's key changes), and `auth = {e, m}`; API, `POST /follows` with `auth: {e,
m}` and an integer `since`, and acceptances with `sig`; the stage 1 owner of `key.root`'s row
(§4.8) and of §9.1, `key.root`'s stage 2 fields `carry` and `carry_mac` and a version gate that
keeps an older build from rotating the root of an account with family epochs (`seal2` in
`account.needs`, D-334). Round 3 adds: API, a request or acceptance may be stated again with the
same `at` (§4.8); SYNC, nothing beyond round 2. Rounds 6 and 7 (D-338) add `key.root`'s stage 2
fields `posts` and `seen` (shape checks only on the server), and SYNC §7.3's note that a root
written after a backup was taken may make a device that first checks it on the restored server
disagree (§4.11 "Posts").

Other docs that must change: DATA_MODEL §3 drops `message.send.forward?`; forwarding is
`message.forward` only, with no handover. IDENTITY §3.2/§4.8 uses §4.5's fixed `variant: heir`,
separate `selector_id` and existing text row encoding (see the triage contract correction).

Docs each phase updates: DATA_MODEL §2–§4 (classes, new kinds and tables including `key.token`
and `key.sealed` as a per-device checkpoint, `key.root`'s `p`, `at`, `self`, `mac`, `wraps` and `revoked`, `key.space_epoch`'s
`after`, `grants` and `at`, `key.audience.epoch`, `key.root.carry`, `posts`, `seen` and `carry_mac`, `key.carry` with its parts, an addition's integer `since`, named `follow.end.at` and `bucket.assign.at`, `follow.accept.sig`, `key.wrap.proof`, `recovery_release`, `post.set_visibility.item_key` and `based_on`, `op.auth`, `mentions`, `keys`, the bound values, `REVISE_IMMUTABLE_FIELDS`),
SYNC §1 invariant 4, §2 (the op's optional `auth`), §4.2, §4.3 (the `follow` view carries a
request's `auth`), §6.2 (`caps`, `reseal`, `resealed`, views), §7.3 (the epoch check inside the
restore window), §8, §9.1, API (§2 seal keys registered after redeem with `approve` tags, links,
`GET /accounts/{id}/keys` with `p`, `at` and `self` since the last reset, recovery requests with
`tags` (one per holder) and release records, keys with signing keys and `chain`, the server's
`conflict` and `stale_key` on space epochs and grants,
`POST /follows` with `auth`, recovery requests cancelled by the account, seal endpoints with
files, exports, tokens), NOTIFICATIONS §1, §5, §7 (payloads with `attachments`, card copies with their coordinates and
avatar hash, the `recovery_request` kind; §5 notes that a follower sees an audience epoch change), CLIENTS (keyring storage, pins, sealed scopes, setup, typed codes,
recovery screens with one code per friend, stable audience labels while private writes wait to share, the new recovery code at sign-out and its
warning when declined, a key change that was not done because another device changed the keys
first, a key change not confirmed yet (keep both recovery codes), the previous recovery code kept until another device has built on the change and the one-device "keep both safe", a waiting key change and "use another of your devices", cancelling a key change never sent, "Make a new recovery code" in Settings (Basic, D-337), a device stopped by a root it cannot place and what an approval found missing or found done after all, "Saved with
keys your other devices don't have", the ask as the first acceptance of a chat's keys (§4.4), "Forget this chat's keys on this
device", Left out and Give keys, "This account may have been started over on another device"), DESIGN (Basic row 7, Devices, gains "Recovery code", D-337), OPS (seal-status `--scan` with
the exports directory, `secure_delete`, the vacuum, backups), SPEC (§1
exclusions: E2E no longer excluded), README (§1.4).

## 13. Open points

Each with the default this design uses until the owner says otherwise.

1. **Reaction emoji** stay plain (§2.3). Alternative: keyed tags per scope, at the cost of
   reworking post reactions across accounts.
2. **Resolved, D-340 (owner, 2026-11-17): account display name and avatar** are sealed under
   the card key (§4.5); strangers see `@handle`.
3. **Device names** stay plain; the rename field says the operator sees it.
4. **When a shared space seals**: a DM when both sides are ready; a new space among sealed
   accounts at creation; an existing one when its owner confirms (§9.2, point 21). Alternative:
   seal at once and lock out members who haven't set up.
5. **Guests of an internal channel** (stage 3, §4.4 Internal spaces: an internal space has no epochs, and nothing for a
   guest to hold, until its first guest) hold the whole internal space's key (§1.1 says what that
   means); a shared space's guests likewise hold its whole key, but only members' signatures make
   holders there (D-492). Alternative, which the review argued for: a key per channel shared with guests; it is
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
23. **Private sealing while authority is missing** (D-242, amended by E0c, §4.11): a new
    wider-than-private value without counting authority is sealed under current P. Existing
    content and audience labels stay as last displayed. Pending new values say they are waiting
    to share; carried authority or an explicit audience action can finish them. Posts restate their
    audience explicitly on the editing device before editing. Alternative: derive authority
    from old unauthenticated display state, which lets the server choose recipients.
24. **A new recovery code offered at sign-out** (D-250, D-258, §5.6 step 6), on by default when
    the device is marked lost or stolen, made and confirmed before the rotation; declining it shows
    what stays open. Alternative: only a note in Settings that an old recovery code trusts the
    devices that existed when it was made.
25. **Opening an invitation is what confirms a chat's first keys** (D-256; amended by D-470,
    stage 3 draft, §4.4): a device takes a space epoch by itself only by linking to one it already
    accepts, from its own account's checkpoints, as the space's creator, or as the DM's starter;
    anything else is an ask naming the account that signed it ("@x added you to S", "@x added you
    back to S", "@x started a chat with you", "Your device couldn't follow this chat's key
    changes"), with whether @x's fingerprint was compared and the warning when @x has signed a
    device out since, and opens nothing until the person opens it on that device. When an
    account's devices disagree, the chat is in Sync issues and the device asks; a device on the
    wrong chain is fixed by "Forget this chat's keys on this device". Alternative: accept the
    first keys from the inviter without asking, which lets the operator invent a join for a new
    device (round 2's rule).
26. **Leave and revoke successors are written eagerly** (D-474, §4.4): any holder device writes
    one after a random 0–30 s wait once it learns of the leave or the revoking change, and at the
    latest before its next sealed write. Alternative: only lazily before a write, as round 3 had,
    which leaves a removed member able to read what a device seals offline before it syncs.
27. **A guest of an internal channel sees nothing older than its `let_in_at` without `history`**
    (D-454), and messages from before the space's first guest stay under the owner's `P` for
    good: to show a guest one, the owner forwards or quotes it (D-513, owner, amends D-479 Q56;
    §4.4, §9.4).
28. **"Give keys" for a participant who can't read new messages** (D-474, §4.4 Left out, Q55):
    shown in the member list to members whose role has `invite` (or the owner of an internal
    space), a person's choice after a screen naming the account. Alternative: no control; the
    member is invited again.
29. **Checkpoints are per device and plain** (D-472, §4.4): the server sees which device of an
    account accepted which chat epoch and when. Alternative: seal `epoch` and `kid` under `P`, at
    the cost of the server's shape checks on them.
30. **Being added back to a chat you left asks again** (D-470, §4.4, Q57): a leave and a rejoin
    never link, so the person opens "@x added you back to S". Alternative: link quietly when the
    rejoin's signer is a holder the device already trusts.
31. **A message resealed after an epoch change gets a new file key and upload** (D-478, §4.4
    Files): `F` is never reused across epochs. Alternative: reseal the attachment with the same
    `F` when the new epoch excludes nobody (a `join`), saving the upload.
32. **A person can restore an admission excluded after sign-out with Give keys** (D-473,
    D-483, D-490, §4.4 Sign-out boundary, Q59). An old-root grant of the epoch at the
    frozen cut supplies no permission there. Earlier admissions survive with their exact
    evidence on the accepted branch. Own-device observations are combined only inside each
    device's own prefix through its own cutoff, and at a verified fork only on its own branch.
    A missing cut holds writes and asks, and it never drops anyone (D-494).
    An account left out of the fresh key appears in the member list; a person with
    `invite` chooses Give keys. Alternative: the device that
    signs the other device out also lists those accounts on its sign-out screen, each with "Give
    keys" (a person's choice; still no device re-adds anyone on its own).
