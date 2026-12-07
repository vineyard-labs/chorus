# ENCRYPTION.md review triage (2026-11-15, claude-fable-5.2, lane A)

Gemini 4 Argon (High, via Antigravity) reviewed `docs/ENCRYPTION.md` read-only on 2026-11-15, the
design's first independent review. Its full text (23 findings) is not committed: it is in
`F:\DunBuild\revisit-scratch\reviews\encryption-review-2026-11-15.md` and in T3 thread
`thread:delegated-task:command%3Amcp%3A94cad3e5-95a7-4085-a4e0-2492e5fbe351%3Adelegate-task%3A3a81d77a-d6ca-4e37-9971-6e0bda298cae`.
Its line numbers do not match the file; find each place by section.

This file records what was checked, so nobody re-checks it, and (last section) where the
revision closes each finding. **Confirmed** = I read the section and the finding follows from the
text (or the code). **Wrong** / **Overstated** = checked and it does not hold as written. **Not
checked** = only the review says so; whoever revises the design checks it first. The rows lane A
left as Not checked or Partly were checked by claude-opus-5.5 for E0b (lane B) on 2026-11-15. The
revision (board row E0b, lane B, before E1) is done: see the last section.

## Break the claim of §1.3 as the design is written

| # | Finding | Verdict | Notes |
| --- | --- | --- | --- |
| 1 | The server can forge the plain structure that key grants follow. Ops are not signed (§3.7), follows, bucket assignments, space joins and permissions are plain (§2.2), and every device runs `keys::due` over that structure and writes the grants that are "due" (§4.8). The operator makes an account, writes a `follow.accept` or a `space.join` with `history` into the victim's scope, and the victim's unchanged app wraps its audience keys or every epoch of the space to it | Confirmed | The largest item. §1.1 says an operator-made device gets no keys; nothing says the same for an operator-made follower or member. Needs the structure that grants depend on to be authenticated by the account (its own scope) and by members (a space), or grants to need a person's confirmation |
| 2 | "A changed key that its `key.root` record explains … is taken quietly" (§4.7), but another account cannot open `prev`, and `key.root` carries no signature. The operator serves a made-up `key.root` with `reason: signout` and its own exchange key; no warning is shown | Confirmed | Needs each new exchange key signed by the account's previous one. Track F wants an account signing key anyway (plan §5, F1) |
| 12 | `key.recovery` has no certificate, and `keys::due` writes "root wraps for certified devices and recovery keys" (§4.8). An operator-written `key.recovery` with its own public key receives the root. Also: opening a recovery request notifies the holders but not the account's own devices (§5.8 step 4) | Confirmed | `key.device` has a MAC under the root (§4.1); `key.recovery` needs the same |
| 14, 15 | The approval code (§5.1 step 7) and the friend-recovery code (§5.8 step 5) are 8 digits of a hash over a device id or request id and a seal key. The server chooses or relays all of those, so it can make a key whose code equals the real device's in well under a second | Confirmed | The comparison is the only thing that stops the operator in both flows (§5.8 says so). Needs a commit-then-reveal comparison, or a code long enough not to be ground |
| 3 | Old files cannot be sealed in place. `/ops/seal` requires every plain value byte for byte equal (§9.4), and `blob_hash`, `thumb_blob_hash`, `size`, `avatar_blob`, `banner_blob` are plain (§2.2) and name the plain file. Nothing unlinks the old plain files | Confirmed | §9.4 does not mention files at all |
| 4 | Rewriting payloads and dropping FTS leaves the old text in free pages and the WAL. `db.rs` sets WAL and no `secure_delete`; the backup copies pages; `seal-status --scan` (§9.5) reads rows | Confirmed | No `secure_delete` or `VACUUM` anywhere in the server or the document. The audit case must read the file's bytes, not its rows |
| 6 | Whether a shared space or DM is sealed is decided from what the server reports (§9.2: "when every present member account is sealed"; a sealed space is one whose log holds an epoch). The server can keep a space plain by hiding a member's keys, or hand a new device a log without the epoch ops, and the device then writes plain | Confirmed | Needs the device to remember which scopes are sealed in its own sealed state and never write plain into them |

## Weaken it, or will not build as written

| # | Finding | Verdict | Notes |
| --- | --- | --- | --- |
| 5 | The associated data (§3.3) binds scope, table, row and path, not the author, the channel or the attachment list. Inside a space every member shares the key, so the server can re-attribute a sealed message, move it between channels, or swap attachments | Confirmed | Integrity is outside §1.3's claim, but §3.3 itself says a value "can't be moved". Cheap to bind in E1, expensive after |
| 13 | A content token's root wrap is under a key derived from `T`, which only the token's creator ever had (§6.9), yet §5.6 step 2 has any device wrap the next root to "live content tokens" | Confirmed as a gap | The theft the review describes does not work (nobody else has the key); for the same reason the rotation cannot be done. Needs a token key record other devices can use and verify |
| 19 | A new op is applied in plain and "sealed as it enters the outbox; an app that dies in between seals unsealed outbox ops at the next start" (§3.7). So a plain op can sit in the outbox, and be sent | Confirmed (text) | Keep unsealed ops in a queue the sender never reads |
| 20 | "Restore pushes skip the epoch check" (§8.2) | Confirmed (text) | The server keeps a restore's authorship only inside the reconcile window (`ingest::restore_open`, `reconcile.rs`), but §8.2 skips the epoch check for any push marked `restore`, which any client can set. It must be skipped only inside the window |
| 7 | A device that already holds an op in plain "replaces its stored wire copy and keeps its opened copy" on a `resealed` frame without opening the new one (§9.4) | Confirmed (text) | It should open and compare before replacing |
| 11 | Key ids are 8 bytes (§4.9) | Overstated | Two of an attacker's own keys collide at 2³²; hitting an existing key id costs 2⁶⁴. Still cheap to widen, and the length is in E1's vectors, so decide before E1 |
| 17 | A guest of one internal channel holds the whole internal space's key (§4.4) | Already open point 5 | The review argues for the alternative (a key per guest channel) |
| 8 | Two devices racing to write an epoch: the loser's dependent ops in the same batch (grants, cards, an audience ring sealed under the losing root) may still be applied | Confirmed | Ingest takes each op on its own (`ingest::accept`), and nothing in §4.8 ties a dependent record to the epoch record that won: `key.audience.ring` doesn't name the root whose `Ring` seals it, so D1 can win `key.root(e)` while D2 wins `key.audience(followers, m)` with its ring under D2's losing root, which no device can open. (A `card.set` under a losing card key is already refused by §8.2's current-epoch check.) Needs dependents written only after their epoch is applied, and naming it |
| 9 | The service worker must unwrap per-post item keys and multi-audience wraps, which §6.2 does not give it; after an epoch change it cannot open anything until a tab opens | Confirmed, narrower | A post's `text` is under its item key and a `w` envelope under a content key; both need one unwrap and one HKDF before opening, and §6.2 gives the SW only an AD builder and the per-key-id keys. The second half is availability, and §6.2's generic line already covers a missing key |
| 16 | After a removal, profile parts are not resealed under the new audience epoch as cards are (§5.4); a later follower can walk `prev` back to keys that open posts narrowed before they followed | Overstated | The first half is §1.1's "a removed member keeps what it already had": an unedited part under the old epoch is exactly that. The second half holds: `prev` lets a *later* member of a family open whatever was ever sealed for it, including posts and parts narrowed or deleted before they joined, which today's server rule hides. Only with the operator handing over the old ops, so the claim needs narrowing, not a new mechanism |
| 22 | An attachment is written before its message or post, so neither the device's rule nor the server can tell which key it must be sealed under; §3.5 and §4.5 disagree on how cards are sealed | Confirmed | Both clients write `attachment.create`/`post.attachment` first (`Chat.svelte`, `journal-composer.svelte.ts`) and the payload names no message or post (DATA_MODEL §3), so at ingest nobody knows S from P, or which post's item key. §3.5 makes cards `w` envelopes; §2.1 and §4.5 seal them under the card key. Wrong in part: members-only messages are visible only to their author account (`search_view::message_sql`), so sealing them under P is right; front and layer cards sharing one card key is overstated (delivery separates them and the operator holds no card key) |
| 23 | The wrap context for a recovery release is not defined (§4.9); with more releases than the threshold and one bad, the device has no stated way to find the good set | Confirmed | §4.9's `what`/`to` lists have no release, and the bytes of `(x, y)` are not defined; §5.8 step 7 combines "two releases" without saying what happens when a combination fails to open the share key |
| 18 | More is plain than §1.2 and §1.4 say: claimed handles map member ids to names, individual poll votes are plain (§1.2 says "counts per option"), a member id seen on one public post is known everywhere | Confirmed (wording) | `poll.vote` is plain in §2.2. Claimed handles are plain (`member.handles`) and name the member, so §1.4's "against member ids rather than names" overstates; a post for everyone here carries readable `author_cards` (under `open`), which ties that member id to a name everywhere; `is_self`, `group.kind`/`parent_id`, `is_spoiler` and `sent_offline` are plain and missing from §1.2 |
| 10 | "Non-extractable" web keys (§4.10) protect little once the seal key can derive bits and the root wrap is stored beside it | Overstated (wording) | §4.10 claims no protection from them and states the profile's protection (open point 12), but "raw secrets exist only in memory" reads as more: the stored seal key can `deriveBits` against the stored root wrap, so any script in the origin or a profile thief gets every key |

## Wrong

| # | Finding | Verdict |
| --- | --- | --- |
| 21 | `qr.rs` handles only versions 2 to 6 and would panic on a longer invite; there is no `post.attachment` kind | Wrong on both: `qr.rs` encodes versions 1 to 10 (213 bytes) and returns `None` beyond; `post.attachment` is in the catalogue (`op.rs:342`). Its third point is wrong too: `POST_SET_FIELDS` exists (`op.rs:232`, `["visibility"]`) and `post.set_visibility` is a Set kind that uses it (`op.rs:339`), not Special |

## Found while checking (not in the review)

| What | Verdict | Notes |
| --- | --- | --- |
| A space epoch's secret reaches members only through grants, which are ECIES to their exchange keys and so anonymous. The operator can write `key.space_epoch` with a key it knows and grant it to every member; their devices take it as the current epoch and seal under it. The same works on an account's own internal space, whose epochs are granted to the account | Confirmed (§4.4, §4.8) | Worse than finding 1: no forged member needed. Grants and epoch records need an authenticator other accounts can check |
| A device takes a newer `key.root` from a wrap to its seal key (ECIES, anonymous). With `reason: reset` (`prev: null`) nothing ties it to the root the device holds, so a forged reset makes every device derive `P` from a root the operator chose | Confirmed (§4.2, §5.9) | A device holding a root must check `prev` opens to it, and never adopt a reset |
| `ingest::accept_op` validates a restore push with `op::validate` instead of `validate_new` even when the restore window is closed (`ingest.rs`, the `checked` line) | Server, lane A's | Not an encryption question; reported to lane A. §8.2's epoch rule must not repeat it |

## What the review checked and found sound

Not re-checked here: the AES-GCM nonce bounds for envelopes and files (§3.2, §3.6); the HKDF
labels' separation (§4.9); the padding (§3.4); the recovery code's 128 bits and that the server
cannot guess it offline (§4.2, §5.7); the link secret in the URL fragment (§5.2); join epochs
(§4.4); reveal timing with cards (§7); §0 items 1 to 4 and 8 to 13 against the code.

## About the reviewer

One of 23 findings was false against the code and one overstated its cost; all eight it rated as
breaking the central claim were confirmed. Worth using again on designs; every finding still has
to be checked.

## Where the revision closes each finding (E0b, 2026-11-15)

Sections are `docs/ENCRYPTION.md`'s; decisions are in `docs/DECISIONS.md`.

| # | Closed by | Where |
| --- | --- | --- |
| 1 | Grants follow only authenticated structure: `auth` (a MAC under the root) on the ops that add a member or set an audience, audience epochs listing their members, audiences restated at each rotation; space epochs and grants signed in a chain from the owner | §4.3, §4.4, §4.8, §4.11, §5.3 to §5.5; D-221, D-222 |
| 2 | An account signing key per root epoch; each new root signed by the previous one, checked from a pin | §4.2, §4.7, §4.9; D-220 |
| 12 | `key.recovery` MACed under the root; root wraps only to MAC-verified recipients; the request shown, and cancellable, on the account's own devices | §4.8, §4.11, §5.8; D-221, D-223 |
| 14, 15 | 80-bit codes (16 characters), typed on the other device | §4.9, §5.1 step 7, §5.8 step 5; D-224 |
| 3 | Seals may replace file fields with uploaded sealed blobs; unreferenced plain blobs deleted | §9.4; D-225 |
| 4 | `secure_delete`, checkpoint (truncate), `VACUUM`, a scan of free pages and WAL, a45 on raw bytes | §9.5, §11.3; D-225 |
| 6 | Sealed scopes remembered in the keyring and in `key.sealed`; no plain writes into them, or into the account scope by a device with the root | §9.2, §5.2; D-226. What can't be closed is stated in §1.3 |
| 5 | Bound values (author account, channel, authors, attachments, snapshots, blob hashes) in the associated data | §3.3; D-227 |
| 13 | `key.token` holds the token key under the keyring, MACed | §4.8, §6.9; D-223 |
| 19 | A `pending_seal` queue the sender never reads | §3.7; D-230 |
| 20 | Epoch check skipped only inside the restore window, for ops from before it | §8.2; D-230 |
| 7 | A resealed op is opened and compared before the stored copy is replaced | §9.4; D-230 |
| 11 | 16-byte key ids | §4.9; D-227 |
| 17 | Kept as open point 5, default as built; §1.1 states it | §1.1, §13; D-232 |
| 8 | Epochs pushed alone; dependents name their epoch; refused when it isn't applied | §4.8; D-229 |
| 9 | The SW opens one level of wraps; payloads carry attachment ids | §6.2; D-231 |
| 16 | Narrowed in words: later members with old ciphertext | §1.1, §1.3, §4.3; D-232 |
| 22 | `Attached` rule; post attachments under the post's item key made first; checked when the listing item arrives; cards only under the card key | §2.1, §2.2, §3.5, §8.2; D-228 |
| 23 | Release wrap defined; share bytes `x ‖ y`; subset search | §4.9, §5.8 step 7; D-227 |
| 18 | §1.2 and §1.4 list votes, handles, public names, flags | §1.2, §1.4; D-232 |
| 10 | §4.10 says what non-extractable keys don't do | §4.10; D-232 |
| Forged space epoch (found while checking) | The space chain | §4.11; D-222 |
| Forged reset root (found while checking) | A device holding a root never adopts a reset, and checks `prev` and `chain` | §4.2; D-220 |

## The revision's own review (E0b)

Before the independent review, the lane B orchestrator (claude-fable-5.2, the same family as the reviser, so this is
not the independent review) read §3, §4.9, §4.11 and §11.2 for what E1's vectors fix. Seven
places were ambiguous or wrong, all fixed in the document the same day:

| Where | What | Fix |
| --- | --- | --- |
| §4.9, MAC purpose `op` | The canonical payload had a 16-bit length, and a payload may be 256 KiB (`op::MAX_PAYLOAD_BYTES`); `post.create` needs `auth` and carries the sealed text | `lp32`, a 32-bit length, for the payload; core refuses any other input over 65 535 bytes rather than truncating |
| §3.1 | "Keys appear in the order shown" (`$s`, `k`, `n`, `c`) against §4.9's canonical payload, whose keys are sorted (serde_json without `preserve_order`) | Envelopes are written in canonical form: `$s`, `c`, `k`, `n` |
| §3.6 | "65 536-byte chunks (the last shorter)" does not say what ends a file whose padded length is a multiple of 65 536, and Padmé sizes of large files usually are | The last chunk holds 1 to 65 536 bytes and alone has the last flag; never an empty chunk |
| §3.3 | `<i>` in a bound value's name | The element's index in decimal |
| §3.4 | "the JSON text of the value"; whether the examples are of `len` or of `len + 1`; how a reader unpads | Canonical JSON; examples are of `len`; strip `0x00` bytes, then one `0x80` |
| §4.9, ECIES | "a fresh ephemeral key from the passed-in randomness": WebCrypto cannot make a key pair from given bytes | The caller makes the key (native: 32 bytes as a scalar, redrawn if out of range; web: `generateKey`); vectors give the ephemeral private key to import |
| §4.9, signatures | Which epoch the `e` of a `chain` is | The signing key's, so `e` − 1 of the root it signs |

## The revision's independent review (round 2)

Codex gpt-6-astra (High) reviewed the revised `docs/ENCRYPTION.md` read-only in two independent
tasks on 2026-11-15 and 2026-11-16. Their texts are not committed:
`F:\DunBuild\revisit-scratch\reviews\encryption-e0b-review-a.md` (A1 to A19) and
`F:\DunBuild\revisit-scratch\reviews\encryption-e0b-review-b.md` (B1 to B11). Both quote the
text they attack, so each finding can be found by section. The lane B orchestrator checked the
quotations and chose the mechanisms; claude-opus-5.5 checked each finding against the text again
while writing them in (2026-11-16) and found none wrong or overstated.

| # | Finding | Verdict | Closed by |
| --- | --- | --- | --- |
| A1 | Pinned signing key does not authenticate the first exchange key | Confirmed | §4.2, §4.7, §4.8, §4.9 (`root-self`); D-240, D-241 |
| A2 | Authentication cutoffs use unauthenticated root HLCs | Confirmed | §4.8 (`at`), §4.9 (root fields), §4.11 Boundaries; D-240 |
| A3 | Newest-key-only signature checks break the space chain after a rotation | Confirmed | §4.7 Signatures by B, §4.9 (`at` in signed fields); D-244 |
| A4 | A release's AD needs `x`, which only the ciphertext holds | Confirmed | §5.8 steps 6 and 7, `recovery_release`; D-235 |
| A5 | Wrap list order, duplicates and failed wraps undefined | Confirmed | §3.1, §3.5, §4.6, §4.9 Wrap lists; D-233 |
| A6 | Snapshot ordering outside the MAC lets an old add count again | Confirmed | §4.8, §4.9 (`as_of`), §4.11 Family membership; §1.1 freshness; D-243 |
| A7 | A race winner that stops before its grants strands the others | Confirmed | §4.8 (`wraps`, `grants`, Epochs go alone); `race.json`; D-248 |
| A8 | Recovery authenticates the recovery key, not the root it opens | Confirmed | §4.2, §4.9 (recovery secret), §5.7 step 3; D-250 |
| A9 | Approving an existing keyless device contradicts the first-root rule | Confirmed | §4.2, §4.9 (`proof`), §5.1 step 7; D-249 |
| A10 | Post item keys survive a revocation and open later edits | Confirmed | §4.6, §2.2 (`post.edit.keys`), a50; D-251 |
| A11 | A history epoch lets a removed member write the next live epoch | Confirmed | §4.4 The live chain, §4.8 (`after`), §4.11; D-246 |
| A12 | No sequential adoption rule for a device that missed roots | Confirmed (wording) | §4.2; `chain.json`; D-234 |
| A13 | The operator chooses both code inputs; the 2⁸⁰ bound doesn't hold | Confirmed | §4.9 Comparison codes (secret `a`, HMAC tag); D-249 |
| A14 | Push copies omit values their AD binds | Confirmed | §6.2; `push.json`; D-236 |
| A15 | The space chain is anchored in an unauthenticated creator record | Confirmed | §4.11 Checkpoints, rules (a) to (c), and their limit; D-245 |
| A16 | The file-key plaintext has no JSON shape | Confirmed | §3.6; D-233 |
| A17 | `seal_sig` outside any defined signature layout | Confirmed | §4.1; `sig.json`; D-233 |
| A18 | Redeem asks for a signature over a device id not yet assigned | Confirmed (`auth.rs`, `redeem`, draws the id) | §4.1, §5.2 step 4: registered by `PUT` after redeem; D-233 |
| A19 | The ECIES shared x has no fixed width | Confirmed | §4.9 ECIES; `ecies.json`; D-233 |
| B1 | A substituted first exchange key passes the fingerprint check | Duplicate of A1 | as A1 |
| B2 | Account rotation invalidates the signatures that rebuild a space | Duplicate of A3 | as A3 |
| B3 | Grant evidence hidden from the members who must verify it | Confirmed | §4.8 (`key.space_grant` to every member), §7; D-247 |
| B4 | The server can move the unsigned-history boundary past forged audience changes | Confirmed (A2 is its first half) | §4.11 Boundaries and Audiences (only authenticated ops widen sealing; "Only us"); D-240, D-242 |
| B5 | Token revocation and recovery don't trigger cross-account rotations | Confirmed | §4.2 Revoking changes, §4.3 to §4.5, a40; D-238 |
| B6 | Audience epoch views disclose other followers and bucket members | Confirmed | §4.8, §5.3, §6.3 (filtered view), §7, a51; D-252 |
| B7 | The server can't identify the current account-private key | Confirmed | §4.8 (`key.root.p`), §8.2; D-237 |
| B8 | The public claim omits active steps conceded elsewhere | Confirmed (wording) | §1.1, §1.3, §1.4, open point 22; D-253 |
| B9 | Recovery authenticates the recovery key, not the root | Duplicate of A8 | as A8 (friends: §5.8 step 7) |
| B10 | Plain export bundles survive the seal scan | Confirmed (`export_job.rs`: `data/exports/<id>.zip.part`) | §9.4 Exports, §9.5 step 3, a45; D-239 |
| B11 | Push payloads omit post and card AD values | Duplicate of A14 | as A14 |

Where the revision departs from the orchestrator's brief, and why:

- **The recovery request's tag binds the keyless device's id, not the request id**, under its own
  label (`chorus-recovery-request/1`). The server draws the request id after the request is sent,
  so binding it would need a second call; the device id is known before the device asks and fixes
  the same thing (the seal key the releases go to). The separate label keeps an approval tag from
  ever reading as a recovery tag.
- **`key.sealed` names its root by kid (`root`)**, as `key.audience` does, and its `epoch` is the
  space's; devices read the verified checkpoint with the **highest** epoch, not the last written,
  since the server orders rows.
- **Rule (c) of the space chain applies only to a join that arrived after the device's first full
  sync.** As briefed ("no checkpoint for the space"), a server withholding every checkpoint from a
  new device could re-stamp an old join with an account it made. The narrower rule leaves only the
  case §4.11 states: an old chat shown as a new invitation, which the device names and the
  account's other devices refuse.
- **A device that already accepts a chain takes a checkpoint outside it as a conflict**, so one
  misled device can't carry a false chain to the account's others.
- **A space card key also rotates on a revoking change** (§4.5), not only on a leave, or a revoked
  device would keep opening new space cards.
- **The setup restatement covers posts too** (once, not after each rotation), so "Only us" doesn't
  fall on every post written before sealing. Posts are still not restated after a rotation; what
  is left (a signed-out device with the operator setting an older post's audience by an op dated
  before its sign-out) is stated in §1.1.
- **The fingerprint is shown for the newest verified epoch, with its number**, and an account's own
  devices show their current one, so both sides compare the same key.

Still open after this round, for the next review and not blocking E1's layouts: freshness (§1.1)
is stated, not solved; rule (c) trusts the inviter the server names for a join new to a device; a
signed-out device with the operator can still act within its old epoch's dates.

## Round 2's re-review (Gemini 4 Hydrogen xHigh, three parts, 2026-11-16)

Gemini 4 Hydrogen (xHigh) reviewed the round-2 text read-only in three bounded parts on
2026-11-16. Their texts are not committed: `F:\DunBuild\revisit-scratch\reviews\encryption-r2-part1.md`
(§4.1, §4.2, §4.7 to §4.9; findings P1-1 to P1-5), `-part2.md` (§4.3, §4.4, §4.11, §5.3 to §5.6;
P2-1 to P2-11) and `-part3.md` (§1, §4.9 layouts, §5.1, §5.2, §5.6 to §5.9; P3-1 to P3-8). Each
quotes what it attacks. The lane B orchestrator chose the mechanisms; claude-opus-5.5 checked each
finding against the text while writing them in (2026-11-16, round 3, D-254 to D-259). The common
cause: round 2 compared device clock values (HLCs) across devices in its authority rules, and let a
device accept a chat's first keys without a person. Round 3 takes authority from the current root
and the space epoch's own wraps, and makes the person's opening of an invitation the first
acceptance.

| # | Finding | Verdict | Closed by |
| --- | --- | --- | --- |
| P2-6 | Holders taken in order of signed `at` break under clock skew | Confirmed | §4.11 Holders (least set closed under signed grants); D-254 |
| P2-7 | Hiding a newer narrowing op widens sealing back to an older op | Confirmed | §4.11 Authority, Restatement, What hiding does; §1.1, §1.3 step 3 state the limit; D-254 |
| P2-9 | Empty families skipped at rotation keep `auth.e` at the old root | Confirmed | §4.3, §4.11 Restatement (every family, empty ones included), §5.6 step 3; D-254 |
| P2-1 | Withheld checkpoints with an invented join poison later devices | Confirmed | §4.11 Checkpoints (count only under the current root; `gen`; one chain or a conflict), Invitations (the person opens it); D-256 |
| P2-2 | An invitation met during a new device's first sync is refused | Confirmed | §4.11 Invitations (no condition on when the join arrived); D-256 |
| P2-3 | A member invited back after leaving can never accept | Confirmed | §4.11 Where a device starts (only checkpoints newer than the latest join), Invitations; D-256 |
| P2-4 | A joiner without an exchange key: §5.5 step 3 and rule (c) disagree | Confirmed | §4.11 Invitations (iii) (a grant from any holder), §5.5 steps 1 and 3; D-256 |
| P2-5 | Two successors of one epoch split joiners and an account's devices | Confirmed | §4.8 (`conflict` on a second successor), §4.11 (b) and Checkpoints (only accepted, acknowledged epochs), §5.6 steps 3 and 4 (who rotates); D-255, D-256 |
| P2-8 | Clock skew between an account's devices voids honest signatures and checkpoints | Confirmed | §4.7 (no rule reads `at`; B's floor), §4.8 (`stale_key` on a signature not by the current root), §4.11 Authority and Checkpoints; D-254, D-255 |
| P2-10 | Card keys left out of other accounts' repairs; removed-member powers understated | Confirmed | §5.6 step 4 (card keys), §4.11 What is left (three powers listed); D-255 |
| P1-1 | `key.root.wraps` can't pass `key.wrap`'s server checks | Confirmed | §4.8 `key.root` (its own `wraps` checks); D-257 |
| P1-2 | The wraps table lacks the key-addressed space grant | Confirmed | §4.9 Wraps (new row, `context` = `space:<id>`); D-257 |
| P1-3 | A late certificate across two rotations strands a device | Confirmed | §4.2 (adoption by the `prev` chain; re-certified by its certifier), §4.8 Who writes what, §4.11 Root recipients; D-257 |
| P1-4 | Signatures from before a reset contradict first pinning | Confirmed | §4.2 (`GET /accounts/{id}/keys` since the last reset), §4.7 Pinning and Before a reset, §4.11 Older epochs are for reading; D-256, D-257 |
| P1-5 | The server lets `prev` and `chain` be null on an ordinary rotation | Confirmed | §4.8 `key.root` server checks; D-257 |
| P3-6 | A rotation between redeem and certificate strands a linked device | Confirmed | §5.2 step 5 (approval instead of a certificate under the older root); D-257 |
| P3-2 | An interrupted sign-out isn't finished, since its root is already current | Confirmed | §4.11 Restatement (what isn't stated under the current root is due), §5.6 step 5; D-254 |
| P3-1 | One dishonest friend and the operator break the threshold | Confirmed | §4.9 One code per friend, §5.8 steps 4 and 5; D-258 |
| P3-3 | Friend recovery skips certifying the new device and deletes the request too early | Confirmed | §5.8 step 7 (order); D-258 |
| P3-4 | A split takes the code's anchor; replaced recovery keys still get wraps | Confirmed | §4.2 Recovery keys, §4.9 recovery secret, §5.6 steps 2 and 6, §5.8 step 7; D-257 (`revoked`), D-258 |
| P3-5 | A new code comes after the rotation; a reset or setup can stop before its code | Confirmed | §5.1 step 4, §5.6 step 6 (before step 2), §5.9 step 3, §4.2 ("Finish setting up your recovery code"); D-258 |
| P3-7 | §5.8 counts a notice the operator can withhold; an admin-invited device can be told the account is plain | Confirmed (wording) | §5.8 last paragraph, §1.1, §1.3 step 2; D-258 |
| P2-11 | `as_of` missing from §4.3's list of what `key.audience` carries | Confirmed (wording) | §4.3; D-259 |
| P3-8 | §1.4's README text omits limits §1.3 lists | Confirmed (wording; B8 again) | §1.4 (every step and non-claim of §1.3, in short sentences), open point 22; D-259 |

All 24 confirmed; none wrong or overstated. Where round 3 departs from the orchestrator's brief,
and why:

- **A device certified under an older root is certified again only by the device that certified
  it** (§4.2), not by any device. As briefed, a device signed out since, still holding the old
  root, could write a certificate under it for a device the operator made in the account; `revoked`
  names only the signed-out device, so every honest device would then wrap the current root to the
  operator's. The certificate is its certifier's own op, which D-254 already lets only its author
  write again. A device whose certifier is gone, or that certified itself (a Link), is approved
  again with a code; so is a newly linked device that finds a newer root (§5.2), instead of
  certifying itself under the Link's root and waiting.
- **A sign-out's root wraps to the devices in the writer's copy as it stood when the person chose
  the sign-out**, closing the window between `POST /devices/{id}/revoke` and the rotation in which
  the signed-out device could still certify a device.
- **Checkpoints count only under the current root, and are restated after a root change.** Without
  this, a signed-out device could write a checkpoint under the old root with a high `gen` that a
  new device would prefer. A device whose only checkpoints newer than the join are under an older
  root waits for the restatement, or the person opens the chat as an invitation.
- **"Newer than the latest join" is the server log's order.** It is the one place a rule orders a
  checkpoint against a join; the server choosing it can only make a device ask the person or stay
  at an older epoch it was given, never take a key from anyone new.
- **An invitation can also be a grant.** A joiner with `history` is not in the live epoch's
  `members`; it is made a holder by an account-addressed grant signed by the inviter, so (i)
  accepts that too.
- **An invitation whose signature is by an epoch of the inviter below a revoking change the device
  has verified carries a warning, not a refusal.** A refusal could strand a joiner when another
  member's lazy successor came before the inviter's own rotation; the warning keeps the person in
  the loop against a signed-out device of the inviter making invitations in its name.
- **`revoked` is in the MAC only**, after the root fields, not in the statement `self` and `chain`
  sign: other accounts don't need it, and `GET /accounts/{id}/keys` doesn't serve it. A reset root
  names every earlier device, token and recovery key.
- **The verified copy** is defined as what counted on a device while the root before was its
  current one; ops under that root that reach it later never change it. Restatement (by any device,
  the root's writer at once, others after §4.8's random wait) and a post's lazy restatement write
  from it.
- **The recovery request keeps its label** (`chorus-recovery-request/1`) with the holder's account
  id appended; the E1a `request` vector must be made again.
- **A code replaced outside a sign-out** keeps opening the roots it was given until the next root
  change, which revokes it; §4.2 says so rather than forcing a rotation.

Outside this lane's files: `docs/API.md` (recovery requests with `tags`; the `conflict` and
`stale_key` answers on space epochs and grants), `docs/DATA_MODEL.md` (`key.root.revoked`,
`key.sealed.gen`) and `fixtures/crypto/` (the `request` vector, `mac.json`'s `root` and `sealed`)
need the round-3 shapes when E1 and E2 take them up (§12 lists them).

Still open after round 3: freshness (§1.1) is stated, not solved; on the epoch current at a
sign-out, the signed-out device keeps signing power until a successor exists; a device shown an
older state restates what it was shown, and its restatement can win elsewhere.

## Round 3's re-review, and the change of plan (2026-11-16, lane B orchestrator)

Gemini 4 Hydrogen xHigh re-reviewed round 3 in two bounded parts:
`F:\DunBuild\revisit-scratch\reviews\encryption-r3-part1.md` (spaces: 8 findings, 6 that honest
devices cannot follow) and `encryption-r3-part2.md` (account authority, roots, recovery: 13
findings, one rated as breaking the claim, 6 that honest devices cannot follow). The orchestrator
read both and judges them sound. Each round has closed what it was given and opened about as much
again, always in the same two places: the rules that decide whose word a device takes about an
account's structure after a root change, and the space key chain. Round 3's "everything is
restated under the new root by any device" lets a device that was shown an older state write that
state back over a newer one, loses edits made around a rotation, shows "Only us" on hundreds of
items for minutes, and strands devices whose certifier is gone.

So the design is no longer signed off as one document. It is signed off in stages, each before
its build, each small enough for two independent reviews to converge:

| Stage | Sections | Before | Status |
| --- | --- | --- | --- |
| 1. Roots, devices, recovery with the code, account-private data | §4.1, §4.2, the root, device and recovery records of §4.8 and their statements in §4.9, §5.1 (without audiences), §5.2, §5.6 (the root's part), §5.7, §5.9, §9.1, §9.2 for the account's own scope | E2, E3 | Rewritten (round 4), awaiting its two reviews |
| 2. Audiences and whose word counts in an account | §4.3, §4.5, §4.6, §4.7, §4.11's account half, §5.3, §5.4, §6.2 to §6.5 | E4 | Rewritten (E0c), awaiting its two reviews |
| 3. Spaces | §4.4, §4.11's space half, §5.5, §5.6 steps 3 to 5 | E5 | Not signed off; direction below |
| 4. Sealing in place, friends, tokens | §9.3 to §9.5, §5.8, §6.9 | E6, E7, E8 | Not re-reviewed since round 2 |

§3 and the encodings, labels, wraps and primitives of §4.9 (what E1 built) were found sound by
gpt-6-astra and are being reviewed as code by both reviewer families.

### Direction for stage 2 (to be written and reviewed before E4)

Keep: a MAC (`auth`) on the ops that add a member to an audience or set an audience; removals
need none. Replace round 3's restatement with rules that compare no clocks and let no device
overwrite a newer state with an older one:

- **Family epochs carry a number, and an addition names the one it was written against**
  (`since`). Membership is the newest verified snapshot's `members` plus additions whose `since`
  equals that snapshot's epoch and whose `auth.e` is at least the snapshot's root. A removal
  starts a new epoch (it already does), which makes every earlier addition dead without a clock:
  a replayed "accept" names an old epoch. A device whose own addition is missing from the newest
  snapshot, and that knows of no removal, writes it again against that snapshot.
- **A follow request is ended by name.** `follow.end` records the `at` of the request it ends;
  a request counts unless an end names it. No "later than the last end".
- **One carry record per root change, not hundreds of restatements.** The device that writes a
  root writes, right after it, `key.carry {root, ops: [op ids]}`, MAC'd: the ids of the
  older-root audience ops and checkpoints that still count. An older-root op counts only if the
  newest carry names it. A device shown no carry yet seals wider-than-private values as "Only
  us" and changes nothing on screen. If the rotating device dies, another writes the carry after
  the usual wait; of two carries for one root, the one from the device that wrote the root wins.
  A device whose own older-root op is not carried, and is newer by the ordinary merge than the op
  the carry names for the same key, writes it again under the current root. Nobody writes
  another device's op again. Posts are not carried: before sealing an edit to a post whose
  audience op is under an older root, the editing device states it again.
- **Say the limit as it is.** A device shown an older state acts on it; if that device is the
  one that rotates the root or a family, its view becomes the account's. Nothing here detects
  that, and §1.3 must say so in those words.

### Direction for stage 3 (to be written and reviewed before E5)

- **Link or ask.** A device accepts a live epoch it holds the key of when it links, by `after`
  and counting signatures, to the epoch it already accepts. Any other live epoch wrapped to it
  (a first join, a join met during a first sync, coming back after leaving, a device recovered
  with no sibling left, a chain it cannot follow) is shown to the person as keys from the account
  that signed it ("@x gave you this chat's keys", with whether @x's fingerprint was compared),
  and opening it makes that epoch the device's starting point. The signer need not be whoever
  wrote the join. In a DM the only signer that can be shown is the other account, and a device
  that itself tried to start the DM takes the other side's first epoch without asking.
- **A device does not accept, seal under or checkpoint an epoch it wrote until the server has
  applied it.** Refused as a second successor, it drops it, follows the winner, and writes its
  change again on top if the change is still needed. Messages written before a chat's first
  epoch is applied wait in `pending_seal`.
- **Checkpoints are per device and are carried, not restated.** One `key.sealed` per (scope,
  device), last writer wins; a root change carries them by id in `key.carry`. A new device starts
  from its account's checkpoints when they lie on one chain; if they do not, it asks the person
  as above. No `gen`: a device on the wrong chain is fixed by "Forget this chat's keys on this
  device", which clears its checkpoint and sends it back through link-or-ask.
- **A signature counts on an epoch only at or above the signer's floor, and at or above the
  signer's newest revoking root the device has verified.** A DM's holders are its two accounts,
  whatever a grant says.
- **A joiner with no exchange key is always listed in a new epoch's `members`**, with or
  without `history`, so any holder can serve it later.
- Older epochs are for reading: a grant of one is opened when signed by a holder of the newest
  live epoch the device accepts, or by the signer the person accepted at the join.

## Round 4: stage 1 rewritten (2026-11-16, lane B design agent)

Stage 1 only; stages 2 to 4 are marked "not signed off" in ENCRYPTION.md and their rules were not
touched, except where a stage 1 rule had to be cut out of them (the restatement of device,
recovery and token records in §4.11, the internal space in §4.4). Decisions D-300 to D-304.

| Round 3 part 2 finding | Closed by | Where |
| --- | --- | --- |
| 2. `revoked` outside the statement, read from any record | D-300 | §4.2 "The roster", §4.8 `key.root`, §4.9 MAC `root` and the roster bytes: `mac` covers the roster and `revoked`; both are read only from root records on the adopted chain |
| 3. Linked devices and devices whose certifier is gone are dropped | D-300 | §4.2 "Who holds root e", "A rotation", "An addition the rotating device had not seen", "The device that added a name": the roster carries every holder forward; nothing is certified again |
| 6. A forged `reset` root stops every device | D-302 | §4.2 "A device never adopts a reset root", §5.9 step 4: listed under Sync issues, writing goes on; a real reset signs the device out |
| 7. Setup interrupted after the first root loses the recovery code | D-301 | §4.2 recovery keys, §4.8 `key.root.recovery`, §5.1 steps 4 to 6, §5.6 step 6, §5.9 step 3: a recovery key made with a root travels inside it |
| 10. Link-then-rotate race strands the linked device | D-300, D-302 | §4.1, §4.2, §4.9 "Linked devices", §5.2 step 5: the linked device's `key.device` carries `link`; the Link's maker adds it again under the newest root, or it is approved; the tag can be published again |

Changed from the orchestrator's brief, with the reason:

- **The roster binds each name's key id, not only the name** (`roster` = `[to, kid]` pairs,
  D-300). The setup device has no `key.device`, and after a rotation nothing is restated, so with
  names only a rotating device would take a roster device's seal key from the server, and the
  operator could put in its own and receive the next root.
- **A linked device always writes its `key.device` under its Link's root** (D-302), even when it
  already sees a newer root, and asks for approval at the same time. One rule instead of two, the
  maker's automatic path stays open, and it is safe: once e + 1 is applied no rotation counts a
  record under e.
- **The maker re-adds whenever a device it added is missing from the newest roster**, not only
  once after e + 1, so a second unseen rotation is handled by the same rule.
- **Private posts moved from E3 to E4**: their item keys are §4.6, which is stage 2.

The other round 3 findings (part 1; part 2 findings 1, 4, 5, 8, 9, 11, 12, 13) stay open under
their stage.

## Stage 1's reviews (round 4)

Three independent reviews of round 4's stage 1 (2026-11-16/17): H-A (`stage1-h-a`, seven
findings), H-B (`stage1-h-b`, nine) and Astra (four). None found a way for the operator to get a
key. Round 5 (lane B design agents, 2026-11-17) fixes the places where honest devices get stuck or
diverge, and states two limits; decisions D-306 to D-309. Astra's findings are numbered as in its
file (F1 the pin, F2 the recovery gap, F3 the lost intent, F4 the recovery schema); the round 5
brief numbered F2 and F3 the other way round.

| Finding | Verdict | Closed by | Where |
| --- | --- | --- | --- |
| H-A 1. Setup and reset devices write no `key.device`; nobody has their seal key | Will not build; fixed | D-308 | §4.2 "A rotation" (the registered seal key, used only if its kid is the roster's), §4.8 `key.wrap` (a roster device accepted) |
| H-A 2. `key.recovery` keyed by `kind` overwrites the old key | Will not build; fixed | D-308 | §4.8 `key.recovery`, row key `rid`; §4.2 recovery keys: roots alone retire one; a code key is only made with a root |
| H-A 3. A false "inactive" at a rotation evicts a device whose adder is gone | Accepted limit, now stated | D-309 | §4.2 "A rotation", §1.3 "Not claimed": for good, and listing it active again doesn't bring it back |
| H-A 4. `recovery` and `wraps` outside the root's MAC can be stripped | Weakens; fixed | D-308 | §4.2 "A root record checks out" (`wraps` and `roster` agree, each roster recovery key verified), §4.9 |
| H-A 5. `stale_key` vs "an applied root" for `key.device`; the Link maker misses an older-epoch record | Will not build; fixed | D-306 (wording), D-308 | §4.2 adoption ("a key record naming an older root is accepted while that root is applied"), "The device that added a name", §4.8 Who writes what, §5.2 step 5 |
| H-A 6. `key.token.root`: epoch or kid | Wording; fixed | D-308 | §4.2 "Who holds root e", §4.8 `key.token`: the root's kid |
| H-A 7. Device-side sorting of `roster` and `revoked`; `key.token.revoked` | Wording; fixed | D-308 | §4.2 "A root record checks out", "Who holds root e", §4.8 `key.token`, §4.9 |
| H-B 1. A device offline at a sign-out can be shown a forged next root, new code or not | Weakens; limit stated, and what follows specified | D-309 | §1.1, §1.3 step 5, §5.6 step 6; §4.2: shown the real chain, the device asks to be approved and the approval replaces its chain |
| H-B 2. Concurrent rotations strand revocations, a new code's anchor, the last holder | Will not build; fixed | D-306 | §4.2 "A root change … is an intent", "A root that carries a new code key", §4.8 "Epochs go alone", §5.6 step 6, §5.7 step 5 |
| H-B 3. Crash between the revoke and the root in a sign-out | Will not build; fixed | D-307 | §5.6 step 1: intent, root until applied, then sessions, both resumed |
| H-B 4. Crash between `key.device` and its proved `key.wrap` | Will not build; fixed | D-307 | §5.1 step 7, §4.8 `key.device.approval`: one op; `key.wrap` has no `proof` |
| H-B 5. Reset epoch, "replaced" after a reset, revocations after a crash | Will not build; fixed | D-307 | §5.9 step 3 (newest applied + 1, drawn again on `conflict`, revocations resumed), §5.7 step 3 |
| H-B 6. `welcome.read_only` vs plain spaces; `upgrade_required` vs `must_seal` | Will not build; fixed | D-309 | §9.1 (no writes at all), §9.2, §8.2 (`upgrade_required` first) |
| H-B 7. Concurrent setup retries a refused epoch 1 forever | Will not build; fixed | D-307 | §5.1 step 4: drop the setup, the code is void, ask to be approved |
| H-B 8. The maker can't tell a redeemed Link from an expired one | Weakens; fixed | D-308 | §5.2 step 6 (the Link's state `pending`, `redeemed`, `expired`), §4.2 |
| H-B 9. An approved device left out after its approver is signed out | Weakens; already covered, now explicit | D-309 | §4.2 adoption bullet ("This holds for every device"), §5.1 step 7 |
| Astra 1 (F1). "Already seen" pins a losing proposal | Will not build; fixed | D-306 | §4.2 "Only an adopted root pins its epoch", §11.2 `adopt.json` |
| Astra 2 (F2). Recovery can't cross a missing intermediate wrap | Will not build; fixed | D-308 | §5.7 step 3: signature chain forward, the newest wrapped root, `prev` down; a gap is not a replacement |
| Astra 3 (F3). A conflicting rotation drops a pending sign-out or new code | Will not build; fixed | D-306 | as H-B 2 |
| Astra 4 (F4). `key.recovery.private` described as a bare PKCS#8 | Wording; fixed | D-308 | §4.8 `key.recovery`: the framed recovery secret of §4.9 |
| Found in round 5. A device signed out at e + 1 holds `RKₑ`, so it can forge a variant of root e (same statement, its own valid `mac`, a revocation left out) for a device walking `prev` through e; that device's adder rule then adds the revoked device again | Real (it would hand a revoked device the newest root); fixed | D-308 | §4.9 MAC `root`: each root's `mac` covers the `mac` of the root below; §4.2 adoption checks it; §11.2 `adopt.json` |

Changed from the orchestrator's brief, with the reason:

- **Approval is one op, the wrap inside the approver's `key.device`** (`approval = {c, proof}`,
  D-307), not "both persisted before either is pushed": whatever order a server applies two ops
  in, another device could see the addition without its wrap and write one with no proof.
- **H-B 1 is more than a sentence.** A device that adopted the false root pins its epoch (D-306),
  so it never takes the real one by itself: its walk from the real chain fails. The text now says
  it then asks to be approved, and the approved root (proved by the typed code) replaces its chain
  from that epoch (D-309).
- **A code key is only ever made with a root in stage 1** (D-308): no stage 1 flow made one apart
  from a root, and it is what lets recovery read "no later root wraps this code" as "replaced". A
  split's replacement order and its passing gaps are stage 4's.
- **Each root's `mac` covers the `mac` of the root below** (D-308): a byte change to the `root`
  MAC, made in this round because the forgery above is real and the fix is small and inside
  stage 1.
- **The Link's state needs an API addition** (D-308): `device_link` keeps `pending`, `redeemed`
  (with the device id) or `expired`, and the account's devices can ask for it. API.md §2.1 was not
  among this round's files; it gains the state with E2.

Open for the short re-review: the changed paragraphs of §1.1, §1.3, §4.1, §4.2, §4.8 (`key.root`,
`key.wrap`, `key.device`, `key.recovery`, `key.token`, Who writes what, Epochs go alone), §4.9
(MAC `root` and the notes after the roster), §5.1 steps 4 and 7, §5.2 steps 5 and 6, §5.6 steps 1
and 6, §5.7 steps 3 and 5, §5.9 step 3, §8.2's first sentence, §9.1, §9.2, §11.1 (E2) and §11.2's
stage 1 list. In particular: whether a chain replaced on approval (D-309) is safe in every order,
and whether the intent rule (D-306) leaves a race in which two devices keep writing roots on top
of each other's.

## Stage 1's round 5 re-review

Two independent re-reviews of round 5 (2026-11-17): Astra (`stage1-r5-astra`, A1 to A3) and
Hydrogen (`stage1-r5-h`, H1 to H6), in `F:\DunBuild\revisit-scratch\reviews\`. Round 5 had merged
concurrent key changes (a losing device wrote its change again on top of the winner), and the
re-reviews found that merging was where the remaining faults lived. The owner decided
(2026-11-17, D-320): **concurrent key changes are refused, not merged**; a device whose root
loses discards its change, adopts the winner if it can, and tells the person, who does it again.
Round 6 (lane B design agent, 2026-11-17) rewrites stage 1 on that rule; decisions D-320 to D-323.

| Finding | Verdict | Closed by | Where |
| --- | --- | --- | --- |
| A1. A winner's roster carries an addition made after the sign-out's snapshot into the retried root | Breaks the claim (round 5); gone | D-320 | No root is ever written on top of a winner, so no snapshot is carried across a retry. The only snapshot left is inside one proposal (§4.2 "A rotation": the additions verified when the person chose the sign-out), and nothing else uses it: the redone change is a new proposal counting what the device verifies then, chosen by the person from the current device list (§4.2, §5.6 step 1) |
| A2. A false adopted root is never repaired when the genuine root has the same epoch | Breaks the claim; fixed | D-321 | §4.2 "A root the device cannot place stops its writes": any other record at an epoch the device adopted stops it (with or without a wrap to it) until an approval, which replaces the chain from the newest root both hold; §1.1, §1.3 step 5, §5.6 step 6 state the limit |
| A3. Intent completion has no durable historical rule (crash before the ack, competing codes) | Will not build (round 5); gone | D-320 | Completion is one recorded fact per proposal, applied or discarded, read from the server's answer or, after a stop, from the record at the proposal's epoch (§4.2); a device never asks whether a later root carries its change and never re-asserts it, and codes are never re-anchored. The crash-before-ack case is in `proposal.json` |
| H1. A snapshot taken while holding a false root survives chain replacement and wraps the next root to an operator device | Breaks the claim (round 5); gone | D-320, D-321 | No intent outlives its proposal, and no snapshot outlives the proposal it was taken for. A device on a false root that makes a proposal either has it discarded or applied on the false chain; once stopped and approved, its dropped roots are reported to the person (D-321), and a redone change is a new proposal on the approved chain |
| H2. Chain replacement never triggers when the genuine chain is at or below the false epoch | Breaks the claim; fixed | D-321 | as A2: lower and equal epochs are named in the rule; `adopt.json` has a case for each |
| H3. The operator alone makes an honest device drop a confirmed code and a revocation (a forged "applied", then replacement) | Breaks the claim; fixed | D-321 | §4.2 "An approval replaces the chain": the device compares what its dropped roots carried with the approved chain and tells the person what is not on it (a sign-out not kept, with a yes that writes a new sign-out even when that device's session ended; a code not in use, with which code to keep); a proposal answered `conflict` that turns up on the approved chain was applied after all and its sessions are ended. The operator can still cost the person a redo; it cannot make the device silently lose the change |
| H4. A first adoption at e > 1 cannot check its root out; replacement must walk down to the newest matching root | Will not build; fixed | D-322, D-321 | §4.2 "A device's first root" (walk to epoch 1 or the newest reset, every record checked bottom-up; what the device keeps; the cost, no bound and no checkpoint, with why), §4.10, §5.1 step 7, §5.2 step 5, §5.7 step 3; replacement walks to the newest root both hold (§4.2 "An approval replaces the chain") |
| H5. §4.2 "keeps its intent" contradicts §5.7 step 5 "signs nobody out" for a recovering device that lost | Will not build; fixed | D-320, D-323 | One rule, §4.2 "Discarded": signs nobody out, adopts the winner by its own or the recovery key's wrap, else is stopped and asks to be approved, tells the person; §5.7 step 5 points to it |
| H6. "The writing device is always in the new roster" is false for a recovering device; the session part must persist | Wording; fixed | D-320, D-323 | §4.2 "A rotation": a root is written only on a root held as a roster name or an applied addition, and a recovering device proposes only after its own `key.device` is applied (§5.7 steps 4 and 5); §4.2 "Applied": the sessions to end are recorded with the proposal and kept until each call succeeds |

Changed from the orchestrator's brief, with the reason:

- **What stops a device is any root it cannot place, not only one that checks out** (D-321). The
  brief kept ignoring records that do not check out. A record with no wrap to the device, or a
  garbled wrap, cannot be checked at all, and the operator can turn a genuine root that left the
  device out into either; if those were ignored, the operator could show the device every genuine
  root and still keep it on a false chain. An honest server never shows one, so the stop costs
  nothing there. Adoption still needs a record that checks out.
- **A `reset` root stops writes too** (D-321, amending D-302), for the same reason: otherwise a
  genuine root dressed as a reset would be listed and passed over.
- **A sign-out that was not kept is redone even for a device whose session already ended**, and a
  lost code is reported with which code to keep and "a new one is offered at your next sign-out":
  stage 1 has no way to make a code apart from a sign-out (§5.6 step 6), and adding one
  would be a new root reason, a change left to the owner.
- **A proposal answered `conflict` but found on the approved chain counts as applied** (D-321):
  the operator can lie either way about the answer, and this closes the other direction of H3.
- **Values the server stored under a dropped root** (only a lying server stores them) are listed
  under Sync issues and written again by the person, not rewritten automatically: rewriting an
  append-only value (a message) automatically would duplicate it.

Byte layouts: none change in round 6; the server's checks are unchanged. Open for the short
re-review: §1.1's signed-out row, §1.3 step 5, §4.2 from "A rotation" to "A device's first root",
§4.8 "Who writes what" (last sentence) and "Epochs go alone", §4.10's keyring bullet, §5.1 step 7,
§5.2 step 5, §5.6 steps 1 and 6, §5.7 steps 3 and 5, §5.9 steps 3 and 4, §11.2's stage 1 list. In
particular: whether the stop rule ("cannot place") has a case in which an honest server stops a
device that is not left out, and whether the report after a replacement misses anything a dropped
root can carry.

## Stage 1's round 6 re-review

Two independent re-reviews of round 6 (2026-11-17): Astra (`stage1-r6-astra`, A1 to A4) and
Hydrogen (`stage1-r6-h`, H1 to H8), in `F:\DunBuild\revisit-scratch\reviews\`. Both confirm that
round 6 (D-320: concurrent key changes refused, not merged) closed every round 5 finding. What they
found is narrower and local; overlaps: A1 = H3, A2 = H2, A4 = H5. Round 7 (lane B design agent,
2026-11-17) fixes each with the smallest change, keeps D-320's model and every byte layout, and
amends D-320 to D-323 in place ("amended in round 7"); no new decision number.

| Finding | Verdict | Closed by | Where |
| --- | --- | --- | --- |
| A1 = H3. A false `conflict` voids the only live code and skips the sign-out's sessions | Breaks the claim; fixed | D-320 (amended) | §4.2 "A root change the person asks for is one proposal": a proposal is **unsettled** until the device's own chain settles it; `conflict`, or another record shown and not adopted, settles nothing; the person is told "not confirmed yet, keep both recovery codes", nothing is voided and no session list dropped; discarded only when a chain the device adopts has another root that checks out at that epoch (or an approval dropped its base); applied by the `applied` answer or its own record shown or adopted, including by `prev` from a later root (A1's run). Residual stated in §4.2, §1.1, §1.3 step 5 and §5.6 step 6: the operator alone can only delay the outcome; with the signed-out device's keys (the false-chain limit) it can make the device record discarded, which the approval corrects from the receipt, though a paper already thrown away is gone (H3's point 4) |
| H4. An unsettled proposal built on a dropped root is pushed after approval | Breaks the claim; fixed | D-320 (amended) | A proposal records its **base** (epoch, kid, `mac`); §4.2 "An approval replaces the chain": a proposal whose base the replacement dropped, or whose epoch has another root on the approved chain, is discarded, never pushed, and the person told; a stopped device never pushes its proposal, and once released pushes again only one never answered whose base is still on its chain |
| A3 = H6. The correction of a discarded proposal needs state the completion rule threw away; a re-push meeting `conflict` after an applied crash | Will not build; fixed | D-320 (amended) | §4.2 "The receipt": per proposal, non-secret (epoch, kid, `mac`, base, what it revokes, sessions with the calls done, a new code's rid, kid and date, the fact), kept beside the chain summary until a reset starts the device's chain again; the secret part only while unsettled; a new fact recorded before it is acted on. The re-push case is the same rule: `conflict` settles nothing, and its own record at e + 1 makes it applied. Setup (§5.1 step 4) and reset (§5.9 step 3) follow it too |
| H1. Pre-reset roots stop every post-reset device on an honest server | Will not build; fixed | D-321 (amended) | §4.2 "A root the device cannot place": records below r, the epoch the device's chain starts at (its first-root walk's null-`prev` root, or its own reset; 1 from setup), are history, never a stop; the device knows by the epoch, which the statement covers, and a reset is written at the newest applied epoch plus one; the `reset` case is a reset newer than its newest root, so its own reset never stops it |
| A2 = H2. The Link bootstrap write is forbidden by the stop rule | Will not build; fixed | D-321 (amended) | §4.2, §4.8 Who writes what, §5.2 step 5: a device whose first root e came from a Link writes, once, its `key.device` under e with `link` and its wrap of `RKₑ` to itself even while stopped, and nothing else |
| A4 = H5. `adopt.json` releases a stop by an invalid record that §4.2 keeps | Will not build; fixed | D-323 (amended) | The rule wins and is now explicit in §4.2: an unverified record at an epoch stays a stop after the genuine root of that epoch is adopted, settled only by an approval; `adopt.json` changed to match. The other reading (ordinary adoption settles it) is unsound: the operator garbles a genuine root that left the device out and shows a false one that checks out |
| H7. b = none drops nothing; reports treat revoked codes and tokens as sign-outs | Will not build; fixed | D-322, D-323 (amended) | §4.2 "An approval replaces the chain": b none drops all its roots; the report goes by kind: `device:` a "do it again?" sign-out, a revoked `recovery:` not kept is the code before (the lost-code message, no prompt), `token:` stage 4's |
| H8. "Checks out" leaves `prev`/`chain` nullness and epoch continuity implicit; §4.10 omits the dropped `P` | Wording; fixed | D-322 (amended) | §4.2 "A root record checks out" states `self.e`, the null-iff rule, `chain.e` = e − 1 and `prev` opening to the root of e − 1; §4.10 lists the dropped roots' `P` and the receipts. H8's side note (the operator can trigger a stop at will) is now said in the stop rule |

Changed from the orchestrator's brief, with the reason:

- **A recovering device keeps its recovery secret until its own `key.device` is applied, and
  takes newer roots by the recovery key's wrap meanwhile** (D-321 amended, §5.7 step 4). Checking
  the other honest flows for the Link bootstrap stop found the same stop in recovery: a rotation
  between the recovering device's adoption and its `key.device` left it out and forbade its own
  bootstrap write. Exempting that write would not help (a record under the old root counts for no
  rotation, and the device is its own adder), so the device moves to the newer root instead, which
  is wrapped to the code key (in every roster until revoked). Approval (the approver writes the
  approved device's records and re-adds it), setup (no chain) and a Link's maker (not stopped)
  have no such stop.
- **Setup's root and a reset follow the unsettled rule too** (§5.1 step 4, §5.9 step 3): both had
  the same "`conflict` means discarded" fault (H6 named setup). A setup or reset answered
  `conflict` keeps its code ("keep the recovery code shown here"), asks to be approved, and is
  settled by the approved chain; a reset may be started over by the person, which supersedes it.
- **A device has at most one unsettled proposal**: a second change while one is unsettled would be
  at the same epoch and would meet the first.

Byte layouts: none change in round 7; the server's checks are unchanged. Device state adds each
proposal's base and receipt and the unsettled state. Open for the short re-review: §1.1's
signed-out row, §1.3 step 5, §4.2 from "A root change the person asks for" to "A device's first
root", §4.8 Who writes what and "Epochs go alone", §4.10's keyring bullet, §5.1 step 4, §5.2 step 5,
§5.6 steps 1 and 6, §5.7 steps 4 and 5, §5.9 step 3, §11.2's stage 1 list. In particular: whether
any order of events still lets a server answer alone void a code or skip a sign-out's sessions, and
whether any honest flow still stops a device that is neither left out nor signed out by a reset.

## Stage 1's round 7 re-review

Two independent re-reviews of round 7 (2026-11-17): Sol (`stage1-r7-sol`, S1 and S2) and Hydrogen
(`stage1-r7-h`, H1 to H4), in `F:\DunBuild\revisit-scratch\reviews\`. Both confirm every round 6
finding closed, except H4's case for reset proposals (H1 here). Overlap: S2 = H3. The owner made two
decisions the same day (D-336, D-337). Round 8 (lane B design agent, 2026-11-17) makes the last
targeted fixes without a redesign: D-320 and D-321 and D-323 are amended in place ("amended in
round 8"), and the owner's decisions are D-336 and D-337.

| Finding | Verdict | Closed by | Where |
| --- | --- | --- | --- |
| S1. A fabricated `applied` answer, or the device's own record echoed back, settles a proposal, and the device tells the person to throw away the old code | Breaks the claim; fixed | D-336 (owner), D-320 (amended) | §4.2: applied is now said to be learnable from the server's word alone, so it lets the device do only what is safe on a false word (adopt its own root, seal under it, end the listed sessions, say the sign-out was done); the old code is let go only once the proposal is **confirmed**: a later root on its chain whose walk reaches the proposal and which the device did not write, or an approval onto a chain carrying it. Until then "Keep your previous recovery code as well until another of your devices has caught up."; one device: "keep both recovery codes safe". The round 7 sentence "no fact … from the server's word alone" is withdrawn. Cost and residual stated (§4.2 "Confirmed", §1.1, §1.3 step 5, §5.6 step 6) |
| S2 = H3. One unsettled proposal blocks an urgent sign-out, unstated | Weakens; fixed | D-320 (amended) | §4.2: a proposal never pushed (the receipt marks the push before it is sent) can be cancelled when the person confirms another change: recorded discarded, its code void. A pushed one cannot (the server may have applied it): the urgent change waits until the first is settled, which a lying server can delay at will, and the device says "To do this now, use another of your devices." Stated in §1.1 (operator row), §1.3 step 5, §4.2 |
| H1. A reset proposal (no base) is not discarded by an approval onto a lower chain; starting over leaves the earlier reset's receipt unsettled | Will not build; fixed | D-321 (amended) | §4.2 "An approval replaces the chain": a proposal with no base (setup, reset) is applied only if the approved chain carries that exact root and discarded otherwise, never pushed after the release; §5.9 step 3: starting over first records the earlier reset discarded, keeps its whole non-secret receipt and forgets its keys, so only an approval can ever find it applied (and that approval gives the chain); §5.1 step 4 aligned (a chain starting at a reset discards a setup) |
| H2. The recovery secret's lifetime across §5.7 steps 4 and 5; a step 5 that loses to a recovery-key-wrapped winner strands the device | Will not build; fixed | D-321 (amended) | §5.7 step 4, one rule: kept until the device's own `key.device` under the newest root it holds is applied and step 5 is applied or declined; a root taken only through the recovery key's wrap gets the device's `key.device` and wrap under it first, and no proposal before that is applied. Step 5's loss then re-asks the question once that is applied. §4.2 ("A root change … is one proposal", "A device takes a newer root", the receipt) no longer lists the secret as part of the proposal |
| H4. Wording: "in use after all" without checking the newest root; date and label only for codes; the dropped-base message without the void-code sentence | Wording; fixed | D-320 (amended) | §4.2: "in use after all: keep it" only when the approved chain's newest root holds the rid, else "replaced since by a newer one: keep that one"; the receipt keeps the date and the labels of this device and of the devices it names for every proposal; the dropped-base message carries the void-code sentence when the proposal had a new code (and a cancelled one too) |
| Owner: a new recovery code made on its own | Decision | D-337 (owner) | `reason: code`, a revoking change (the retired code held every root up to it); no layout change (`reason` is already `lp(reason)` in the root statement), the server's one new check is that `reason` is one of the six; §4.2, §4.8, §5.7 "A new code at any time" (Settings → Devices → Recovery code, in Basic, with why), §5.6 step 6 and the replacement report now point to it instead of "your next sign-out" |

Changed from the orchestrator's brief, with the reason:

- **H2 takes the preferred option** (keep the secret, bootstrap under a recovery-key-only root
  first), not the other (drop recovery-key adoption from step 5 and stop for an approval): the
  other would stop on an honest server a device whose winner is an ordinary rotation that had
  not seen it, which is the case round 7 removed.
- **H1's starting-over receipt is kept whole, not cut to the code's date and label**: it is all
  non-secret, and an approval that finds the earlier reset applied after all needs its list of
  old devices to end their sessions, as for any discarded proposal found on the approved chain.
- **S2's cancel is for a proposal never pushed only.** "Never answered and provably not applied"
  has no proof a device can hold (the operator may have kept it silently), so it is not offered.
- **Confirmation does not rule out a split kept for good** (stated in §4.2 "Confirmed"): a device
  that joined through this one after the proposal got its root from it, so a server that keeps
  the account split in two can have the proposal confirmed on this side. The person sees their
  devices never show each other's changes. The owner's rule is applied as given; tightening it
  would need to know which device wrote a root, which no record states.
- **A `code` root is revoking.** The owner's decision did not say; it is, because the code it
  retires held the old roots (the definition of a revoking change), and a person often makes a
  new code because the old paper is lost or was seen. The cost is that stages 2 and 3 rotate on it
  as on a sign-out.
- **The Settings entry is Basic**, against "when unsure, Advanced": the device sends the person to
  it when a code is lost or void, and without it a person whose paper is lost has no working
  code. DESIGN.md is outside this round's files; §12 lists it for E2.

Byte layouts: none change in round 8 (the root statement's `reason` gains the value `code`); the
server's one new check is the reason list. Device state adds, per receipt, the date and labels for
every proposal, whether it was pushed, and an applied new code's confirmed flag; the recovery
secret's lifetime changes. Open for the short re-review: §1.1's operator row, §1.3 step 5, §4.2
from "A root change the person asks for" to the end of "An approval replaces the chain", §4.8's
`key.root` reasons and check, §5.1 step 4, §5.6 step 6, §5.7 steps 4 and 5 and "A new code at any
time", §5.9 step 3, §11.2's stage 1 list. In particular: whether anything the server alone can do
still makes a device tell the person to throw away a code that the account's other devices need,
and whether a recovering device can still end up neither in a roster nor able to add itself.

## Stage 1's round 8 re-review

Revised (round 9), awaiting a short re-review. Design revision by GPT-6.1 Sol, 2026-11-17,
from Astra’s `stage1-r8-astra.md` and Hydrogen’s `stage1-r8-h.md` in
`F:/DunBuild/revisit-scratch/reviews/`. Both reports were read in full. This closes their
reported cases in the design; it does not claim implementation or independent sign-off.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| A1, breaks the claim: starting a reset over destroys the earlier paper on a fabricated applied answer | Keep the earlier paper through applied and restart; only replacement confirmation or approval dropping the earlier reset permits disposal. Stored R1 / falsely applied R2 case specified. | §4.2 message scope, §5.9 step 3, §11.2 reset.json; D-320, D-336 |
| A2, weakens: confirmation is described as all other devices catching up | Message says “Another of your devices has built on this change”. Any subset of existing or newly joined devices may confirm while others stay split. Rule unchanged. | §4.2 Confirmed, §5.7, §11.2 proposal.json; D-322, D-336 |
| Hydrogen 1, will not build: newest root has roster membership but no own key.device | Readiness is roster membership OR own applied key.device under newest root; erase only when readiness AND step 5 applied or declined. Own step-5 root and another device’s successor both count; recovery-key-only adoption still adds itself first. | §4.2 rotation, §5.7 steps 4–5, §11.1, §11.2 adopt.json; D-321, D-323 |
| Hydrogen 2, wording: setup/reset have no previous code; code-only changes claim sign-outs | Scope previous/both-paper instructions to actual replacements (including reset started over); parameterize all status/approval messages by proposal kind. | §4.2, §5.7, §11.2 proposal.json; D-320, D-336, D-337 |
| Hydrogen 3, wording: losing code proposal tells person to keep revoked old code | Inspect adopted newest recovery roster: keep winner’s code or its newest replacement, not revoked C1; discard own losing C3. | §4.2 message scope, §5.7, §11.2 proposal.json; D-320, D-337 |
| Owner D-342 | Twelve BIP-39 English words, pinned list hash, 128-bit secret unchanged; mnemonic encoding only, not BIP-39 seed derivation. Four-bit checksum replaces former labelled 32-bit typo check; lazy setup/recovery screen. | §4.9, §5.1, §5.7, §11.2 recovery_code.json, §13.7 |
| Owner D-343 | system.set.timezone sealed account-private under P. Devices compute local days/statistics; server stores and serves UTC intervals only. | §1.2, §2.2–§2.5, §7, §11.2 private.json, §13.11 |
| Owner D-344 | Versioned encrypted web vault, PBKDF2-HMAC-SHA-256/600,000 with 16-byte salt, AES-256-GCM wrapping raw key bytes before non-extractable import; prompt on setup/fresh session. Forgotten passphrase uses approval or recovery. Reusable wherever the app cannot otherwise secure keys. Locked/restarted worker gets generic pushes. | §1.1, §1.3, §4.1, §4.10, §6.2, §11.2 web_vault.json, §13.12 |
| Owner D-347 | README excerpt names only first contact; full threat list remains in §1.3. | §1.4, §13.22 |

Departures: no protocol redesign. BIP-39 English and PBKDF2 vault parameters are concrete choices
requested by the brief. The shorter checksum preserves secret entropy but has weaker typo detection,
explicitly stated. Generic locked web notifications follow from the owner’s at-rest passphrase:
keeping usable persistent worker keys would bypass it. §6.2 changes only that storage/unlock
consequence; stage 2’s audience logic is unchanged. Original owner rows D-342/343/344/347 are
copied verbatim from `t3/decisions-revisit-rearchitecture`.

Relative to round 8: no root/MAC/signature/wrap/recovery-secret statement bytes or key-record
server checks change. Recovery text/checksum vectors change; s and Krec do not. The timezone
value moves from plain to a P envelope, and server statistics cease local-day aggregation.
Device behavior changes paper-disposal messages, roster readiness and secret erasure; existing
receipts retain their facts/confirmed flag, with no new wire field. Web local state becomes an
encrypted vault with session-only handles. §11.2 specifies the new cases; no fixture code is
implemented by this document-only task.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. These are the only required checks for this task, per owner instruction. Review
next: the reset paper path, split confirmation message, both roster-readiness paths, mnemonic
encoding and checksum tradeoff, vault lifecycle, timezone routing and all §11.2 additions.

## Stage 1's round 9 re-review

Revised (round 10): ready for sign-off by the orchestrator after a check of these edits. Design
revision by claude-opus-5.5, 2026-11-17, from Astra's `stage1-r9-astra.md` and Hydrogen's
`stage1-r9-h.md` in `F:/DunBuild/revisit-scratch/reviews/`, both read in full. Neither found a
fault in the key protocol itself; what was left is the web vault D-344 asked for and wording.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| Hydrogen 1, breaks the claim: the vault held only keys; the opened replica, search index, Link keys, pins and sealed-scope markers stayed readable | Everything the web app stores is a vault record: keys, session, keyring, chain, proposals, recovery secret, Link keys `L`, pins, sealed markers, every op (opened payloads, `pending_seal`, outbox, the unsaved-ops journal), the snapshot, metadata, drafts, uploads, the file cache, settings and UI state. The search index is memory only. A closed list stays plain (header, store keys, appearance, id-free flags). Chosen over memory-only: rebuilding at unlock costs 6.7 s of projection plus every sealed field at 100 000 ops, against D-070's 2 s. Measured (Node WebCrypto, owner's PC): PBKDF2 133–143 ms per unlock, 32 MB snapshot 32–41 ms, about 15 µs per op record (100 000 in 1.4 s, background). Open from snapshot about 0.55 s on a PC, estimated 1.2–1.8 s on a phone; ready to sync at 100 000 ops estimated 6–9 s (was 4.4 s); first screen and send unchanged. A random vault key `VK` under the passphrase key makes a passphrase change one header write. | §1.1, §1.3, §3.7, §4.10, §6.1; D-344 |
| Hydrogen 2, will not build: a forgotten passphrase cannot approve or recover in place; Link, recovery and reset devices and plain-account web devices had no vault path | The passphrase is the first step of every web enrolment, before the device key is drawn (Link, a keyless invite for approval or recovery, a reset's device). An older build's device, whose non-extractable device key cannot enter a vault, makes its vault when sealing starts for it, rewrites its copy, enrols a new device key by an invite it makes itself and signs the old device out (no root: it holds none), resuming after a crash. A forgotten passphrase abandons the device: erase, enrol anew by Link or recovery, sign the old device out from the device list (a new root); unsent writes are lost and the confirmation says so. | §4.1, §4.10 "Enrolment", "A forgotten passphrase"; D-344 |
| Astra 1 = Hydrogen 3, will not build: a page cannot terminate a service worker | No termination is promised. The worker opens pushes only under a lease (≤ 5 min, renewed every 60 s by unlocked pages), never holds `VK`, the device key or the session, drops handles on `lock`, at the lease's end and on restart, asks windows for a lease (1 s) when it has none, and otherwise shows generic text. Bound after a lock or a closed last tab: until the worker handles `lock`, and never past the lease's end. | §4.10 "Lock", §6.2; D-344 |
| Hydrogen 4, will not build: `web_vault.json` cannot have exact bytes | Version 1 pinned: PBKDF2-HMAC-SHA-256, 600 000 iterations, 16-byte salt, 32-byte key; header text with fixed member order; `rec = u8(1) ‖ nonce ‖ GCM` with AD `lp("chorus-web-vault/1") ‖ lp(vault_id) ‖ lp(role) ‖ lp(name)`; a role table with name and plaintext encoding per entry; storage form per store. §11.2 carries computed vectors (KEK checked with Python's hashlib). Stolen-profile exposure and offline cost stated (about 1.5 × 10⁴ guesses a second per current GPU, an estimate; four list words about 37 GPU-years to exhaust). | §4.10 "Format", "What a stolen profile gives", §11.2; D-344 |
| Hydrogen 5, weakens: reset receipt pruning dropped R1 once R2 applied; "keep both codes" after a second start-over | Receipts of resets started over from are kept past the replacement's application until the active replacement is confirmed or an approval settles them; the message says keep every earlier code shown for starting over. | §4.2 "The receipt", §4.10, §5.9 step 3, §11.2 reset.json; D-336 |
| Astra 2 = Hydrogen 6, wording: recovery-word whitespace and normalization | Canonical string: lowercase list words, single U+0020, no trailing newline; it is the QR payload. Decoding: trim and split on ASCII whitespace (five code points named), A–Z to a–z only, no NFKD, twelve tokens compared as bytes, then the checksum; any other code point makes a token unknown. Fixtures for U+00A0, U+0085, U+FEFF, U+3000, full-width letters and the Kelvin sign. | §4.9, §11.2 recovery_code.json; D-342 |
| Hydrogen 7, wording: a device cannot name a code made on another device | Referred to by the date of the root that added its key ("made on <date> on another of your devices"). | §4.2 message scope, approval report, §5.7, §11.2 proposal.json; D-336, D-337 |

Left for the owner (defaults in force, not blocking): the passphrase screen offers four random
words from the recovery list and warns, without refusing, below 12 characters; "Lock" is in the
account menu (Basic) and there is no idle auto-lock. Both are user-visible and may be changed.
If E1 measures more than 2 s to decrypt 100 000 op records in Chromium, ops move to paged
records, which needs its own decision first.

Relative to round 9: no root, MAC, signature, wrap, recovery-secret or recovery-text bytes, no
server check and no wire field change. What changes is web local storage (every value a vault
record, a vault key under the passphrase key), the web enrolment order, the worker's lease, the
retention of reset receipts, the decoding rule for typed words and three message texts.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: §4.10 as a whole (the plain list against CLIENTS §4.1's stores), the
older-build move and its sign-out without a root, the lease bound in §6.2, the §11.2 vectors.


## Stage 1's round 10 re-review

Revised (round 11): ready for sign-off by the orchestrator after a check of these edits. Design
revision by claude-opus-5.5, 2026-11-17, from Astra's `stage1-r10-astra.md` (A1 to A3) and
Hydrogen's `stage1-r10-h.md` (1 to 7) in `F:/DunBuild/revisit-scratch/reviews/`, both read in
full. Only the web vault reopened, with two wording points of §4.2 that Hydrogen raised.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| A1, breaks the claim, and Hydrogen 4, weakens: plain storage keys (`pin:<id>`, `sealed:<scope>`, draft and UI keys) expose the contact graph; the plain list was not closed | Every plain storage key is a fixed name (`vault`, `lockgen`, `v1.…`, `chorus-v1-drafts`, `chorus-v1-ui`, `chorus-unsaved-ops`) or an opaque id (op ids; 16 random bytes per file, mapped from the hash inside `files`). Pins, sealed markers, Link keys, keyring keys, proposals, settings, drafts and UI state are one record per role holding a JSON object. The role table gives each role's storage key. Remaining disclosure stated in §1.3 and §4.10: UUIDv7 op ids give each op's time, and with counts and sizes, how much and when. | §1.3, §4.10 plain list, role table, stolen profile; §11.2; D-344 |
| A2 and Hydrogen 2, will not build: the older-build move had no crash-safe handoff | One `move` record holds both identities from the vault's first transaction until the old device's sign-out is acknowledged; the new key waits in `device.next`. IndexedDB batches encrypted before a transaction with no wait inside; web storage and Cache Storage write the record before deleting the legacy entry; legacy values are "still to move", never "damaged", while `move` exists. A lost redeem answer is retried with the same code and key and, if refused, reconciled with `GET /me` and a challenge signed with the new key for each new device id (only the right one answers). Revoke acknowledged by `204`, `404` or absence from `GET /me`. A finish transaction swaps the device record and deletes the old key pair. Stops inside every step specified. No server change. | §4.10 "Enrolment", §11.2; D-344 |
| A3, breaks the claim, and Hydrogen 5, weakens: a lock can undo itself through another tab's handles, and a late lease re-arms the worker | **Chosen: no cross-tab handle sharing**, so every tab and reload asks for the passphrase, plus a durable lock generation: `lockgen` (plain `kv` integer, only rises) committed before the `lock` broadcast. Tabs check it on waking (`visibilitychange`, `pageshow`, `resume`), before each renewal and inside each IndexedDB write; leases carry the generation read at unlock, and the worker checks it on each lease and each push, so nothing issued before the lock opens a push after its commit, in any message order. What the person sees: "Lock" turns every tab to the unlock screen, a sleeping tab when it wakes; every new tab and reload asks the passphrase. | §4.10 "Unlock", "Lock", §6.2, §11.2; D-344 |
| Hydrogen 1, will not build: a passphrase change cannot rewrap a non-extractable `VK` | The change never touches the handle: the current passphrase re-derives the old `KEK`, which opens `VK`'s bytes from the header and the two device keys; new salt and nonces, same `vault_id`; header and device records written in one `kv` transaction. Vector computed (new `KEK` checked with hashlib); `wrapKey` on the handle confirmed to throw `InvalidAccessError`. | §4.10 "Changing the passphrase", §11.2; D-344 |
| Hydrogen 3, weakens: an unlocked-page script could read the device keys' bytes through `VK` | `device.auth` and `device.seal` (and `device.next`) are under `KEK`, which is dropped after unlock. The rest under `VK` stays readable by a script in an unlocked page, stated as the running-app limit. | §4.10 "Format"; D-344 |
| Hydrogen 6, wording: "keep both" and "the one before it" after k ≥ 2 start-overs | A reset started over uses §5.9's wording, never the one-device "keep both"; its confirmation says to throw away every earlier code shown for starting over. | §4.2 Applied and Confirmed, §11.2 reset.json; D-336 |
| Hydrogen 7, wording: the chain summary lacked `at` for dating codes | Each root's `at` is kept in the chain summary. | §4.2 "A device's first root", §4.10, §11.2; D-336 |

Left for the owner (defaults in force): the passphrase on every reload is the cost of the A3
choice; "Change the unlock passphrase" is in Settings › Advanced; the round 10 defaults (four
suggested words, a warning below 12 characters, no idle auto-lock) stand.

Relative to round 10: the vault's header, record layout and AD are unchanged, so round 10's
vectors still hold; storage keys, the role table (collections, `device.next`, `move`, `files`,
`drafts.local`/`.session`, `ui.local`/`.session`), the key under which the device keys are
encrypted, and the lock and move behaviour change. No root, MAC, signature, wrap or recovery
byte, no server check and no wire field changes.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: the move's reconciliation against API §2's challenge and session, the
`lockgen` races in §11.2, and that every stored value of today's web client
(`web/src/lib/sync/persist.ts`, the drafts and UI keys) has a row in the role table.


## Stage 1's round 11 re-review

Revised (round 12): ready for sign-off by the orchestrator after a check of these edits. Design
revision by claude-opus-5.5, 2026-11-17, from Sol's `stage1-r11-sol.md` (F1 to F3) and
Hydrogen's `stage1-r11-h.md` (1 to 4) in `F:/DunBuild/revisit-scratch/reviews/`, both read in
full. Neither found a fault in the cryptography (Hydrogen verified the vault vectors byte for
byte); each item is fixed with the smallest change, without redesign.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| Sol F1, breaks the claim, = Hydrogen 2, weakens: the start-up sweep deletes an unsent upload whose map write was lost | An `upload` record is self-contained, `lp(hash) ‖ bytes`, written in one IndexedDB put: the bytes and their map entry are one write and cannot be torn apart, and only the upload's success deletes it; the app learns pending hashes by opening those records at unlock. `files` maps only cached downloads, and the sweep covers `blobs-v1` only (re-fetchable), including entries lost to another tab's write of the map. | §4.10 role table and collections, move step 2, §11.2; D-344 |
| Hydrogen 1, will not build: the move drops `KEK` before it writes the device keys, and never makes the seal key | Step 1 makes the new device key and the seal key, encrypts both under `KEK` and writes them with the header and `move` in one transaction, then drops `KEK`; a resume unlocks as any start does and does not sync while `move` exists; `device.next` and step 6's re-encryption are gone. | §4.10 "Enrolment" steps 1, 2, 6, role table, §11.2; D-344 |
| Sol F2, breaks the claim: a push being opened when the lock commits can still show its words | The worker checks the lease again after opening and before showing (generic line if the lock committed), and again once `showNotification` resolves (closing it); the locking page closes every notification tagged as opened. Bound stated: words opened before the commit show only until the third check or the page's close, and what the system did with them meanwhile cannot be undone. | §4.10 "Lock" step 2, §6.2 "A push", "Ending it", §11.2; D-344 |
| Sol F3, weakens: two concurrent passphrase changes, the second silently overwrites the first | The write transaction re-reads the stored header and compares it with the one validated; a difference aborts with "The passphrase was changed in another tab. Type the current one again." IndexedDB runs the two read-write transactions one after the other, so the second always sees the first. | §4.10 "Changing the passphrase", §11.2; D-344 |
| Hydrogen 3, weakens: erasing deletes `lockgen` while a lease is live | An erase is a lock first (`lockgen` + 1, `lock` to tabs and worker, notifications closed), then deletes. Leases carry the header's `vault` id; the worker opens nothing without a header or under another vault id, so a new vault's `lockgen` starting at 0 cannot revive an old lease. | §4.10 "Lock", the erase line, §6.2, §11.2; D-344 |
| Hydrogen 4, wording: the unlock steps' order | Listen on `chorus-vault` first; derive and open; only then read `lockgen` as the tab's generation; a `lock` that arrived meanwhile returns the tab to the unlock screen before anything is shown. | §4.10 "Unlock", §11.2; D-344 |

Relative to round 11: the header, record layout, AD and every vector are unchanged; the
`upload` plaintext gains its hash in front, `device.next` is removed, leases gain `vault`. No
root, MAC, signature, wrap or recovery byte, no server check and no wire field changes. Nothing
is left for the owner beyond round 11's list.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: the three push checks in §6.2 against the lock's step order, and the
move's step 1 against the unlock rule it now relies on.

### Stage 1 signed off (orchestrator, 2026-11-17)

Rounds 5 to 12 closed every finding of their re-reviews; since the owner's D-320 (concurrent key
changes refused, not merged) each round's findings were fewer and more local, and the last two
re-reviews (round 11: Sol, Hydrogen) found nothing breaking the key protocol, only web-vault
details, which round 12 fixed. The orchestrator read every round 12 edit against its finding
(self-contained upload records and the cache-only sweep; both device keys made in the move's
first step; the three push checks and the stated bound; erase locks first and leases carry the
vault id; the unlock order; the passphrase-change compare) and found each as asked. Stage 1 is
built in E2 and E3. Owner choices still open but defaulted: retyping the passphrase on every
reload (kept: tabs never share keys), the passphrase screen's suggestion and warning, Lock
without an idle timer.


## Stage 1's final vault review

Revised (round 13): ready for sign-off by the orchestrator after a check of these edits. The
sign-off above is suspended for the web vault (§4.10, §6.2's web push) until this check; the rest
of stage 1 is unchanged. Design revision by claude-opus-5.5, 2026-11-17, from Astra's
`stage1-vault-final-astra.md` (A1, A2) in `F:/DunBuild/revisit-scratch/reviews/`, read in full.
Astra found every earlier round's findings fixed and two remaining cross-tab cases; each is fixed
with the smallest change, without redesign.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| A1, breaks the claim: an erase resets `lockgen`, so a frozen tab at generation 0 passes "not above" and keeps showing, and writing into, the cleared or new stores | An unlocked page is bound to (`vault_id`, generation), remembered at unlock. Its check on waking, before each lease renewal, inside each IndexedDB write and before each web-storage write passes only on a present header with the same vault id and an equal generation; anything else (no header, another vault id, a lower or absent generation) drops its memory and reloads. Web-storage writes, `pagehide`'s journal included, check synchronously against a localStorage mirror `chorus-v1-vault`, which a lock sets before committing `lockgen` (a stop between only locks more; the next unlock raises `lockgen` to it) and an erase deletes. A waking tab marks itself checking before anything else runs. A record a stale tab wrote under an older `VK` fails its tag and is discarded. | §4.10 "Unlock", "Lock", plain list; §11.2; D-344 |
| A2, breaks the claim: the moving tab cannot reach other tabs' sessionStorage | **Chosen: each tab moves its own sessionStorage before it displays or writes anything.** The move finishes the shared stores and the moving tab's own sessionStorage. Every page, at any start (new tab, reload, discarded or session-restored tab) and on every wake, reads its own sessionStorage first; old draft or UI keys put it on the unlock screen, and after the unlock they are merged into its `drafts.session` and `ui.session` records (record first, then delete) before it shows or writes; each tab's drafts are kept. A late legacy value elsewhere is moved by the next start that finds it. Stated exposure (§1.3, §4.10): until a tab that has not run since the move runs again, its old drafts and UI values stay plain in that tab's saved session state, which no other tab can reach. | §1.3, §4.10 "Enrolment" step 2 and "Each tab's own sessionStorage", stolen profile; §11.2; D-344 |

Relative to round 12: the vault format, records, AD and vectors are unchanged; a plain
localStorage mirror `chorus-v1-vault` is added (vault id and generation, both already plain in
the header and `lockgen`). No root, MAC, signature, wrap or recovery byte, no server check and no
wire field changes. Nothing new is left for the owner.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: the binding check's four places against A1's runs (erase with a frozen
tab, with and without a new vault), and the per-tab gate against A2's.


## Stage 1's round 13 re-check, and one active tab

Revised (round 14): ready for sign-off by the orchestrator after a check of these edits. Design
revision by claude-opus-5.5, 2026-11-17, from Astra's `stage1-r13-astra.md` (R13-A1 to A3) in
`F:/DunBuild/revisit-scratch/reviews/`, read in full, and the owner's decision of the same day,
recorded as **D-345a** (an amendment of D-344): only one tab of Chorus per browser profile is
active, the holder of the exclusive Web Lock `chorus-active`. That removes the cause of every
cross-tab finding since round 10 instead of fencing each one.

| Item | Resolution | Sections and decisions |
| --- | --- | --- |
| R13-A1, high: a synchronous mirror check doesn't fence a cross-tab localStorage write; a stale tab can overwrite the replacement vault's drafts or journal | Disappears: a tab without `chorus-active` writes no store, and an erase or a new vault happens only in the holder, so no other tab is unlocked or writing then. The mirror and its check are removed. | §4.10 "One active tab", "Lock"; D-345a |
| R13-A2, high: an unlock can bind to a vault erased and replaced under it | Disappears: the tab takes the lock before it asks the passphrase, and only the holder can lock, erase or make a vault, so nothing changes the vault during an unlock. The binding and the unlock ordering are removed. | §4.10 "Unlock"; D-345a |
| R13-A3, high: a frozen older-build page runs old code and none of the new guards | What the current app does on an update, read from `web/plugins/service-worker.ts` and `web/src/lib/updates.svelte.ts`: the new worker precaches, `skipWaiting()`, `clients.claim()` and deletes old `chorus-*` caches, so new loads get the new build, but an open page keeps its old code until it reloads; its only hook is `updatefound`, which shows "A new version of Chorus is ready · Reload" and waits. No hook stops it. Every old page holds or waits for the Web Lock `chorus-sync`, which the new build never requests. **Chosen:** the move begins only when `navigator.locks.query()` shows no `chorus-sync` request, held or pending; it asks the person to close other Chorus tabs and checks every second and before each step's first write. A frozen old page keeps its request and is seen; a discarded one reloads into the new build. Remaining exposure, stated: a tab reloaded from the old build keeps its old session drafts and UI values plain until it becomes active (where it moves them) or is closed. | §1.3, §4.10 "Old-build pages, and each tab's own sessionStorage", §11.2; D-345a |
| Astra's note on drafts | A value for a key the tab's record already holds is kept as a second draft, never dropped. | §4.10; D-345a |

**Removed**, because each existed only for several unlocked tabs: the lock generation `lockgen`
and its localStorage mirror `chorus-v1-vault`; the page binding to (`vault_id`, generation) and
its checks on wake, renewal and every write; the lease's `gen` and `vault` fields and the
worker's IndexedDB reads for them; the passphrase change's header compare; the unlock ordering
against a `lock` broadcast; the `chorus-vault` channel; the move's own Web Lock; and their
fixtures (lock races across tabs, erase with a frozen unlocked tab, the interrupted mirror, two
tabs changing the passphrase).

**Kept, and why:** the service worker's lease (pushes still open while the active tab is in the
background or just closed, and the worker needs a bound when a tab goes without telling it);
the worker's in-memory lock count with the checks after opening and after showing (decryption is
asynchronous, so a `lock` can arrive mid-push); the locking tab closing opened notifications;
the `lock` message (leases and lock now come from one client, which the worker receives in
order); the self-contained upload records and the cache-only sweep (crash safety, not cross-tab);
the move's both-identities record and reconciliation (crash safety).

**What the person sees:** one tab works; any other shows "Chorus is open in another tab" with
"Use it here", which locks the first and asks the passphrase in the second; an unresponsive
first tab keeps it until it answers or is closed. A notification click opens or focuses the
active tab. A second browser profile, or a private window, is another device with its own
vault and active tab, unaffected. During a move from an older build: "Close your other Chorus
tabs to continue" until no old page is running.

For E3, outside this task's files: CLIENTS §4.1 "Tabs" (every tab usable, one syncs by
`chorus-sync`) is superseded for builds with the vault and must be rewritten with E3; noted in
D-345a.

Relative to round 13: the vault format, records, AD and vectors are unchanged; no root, MAC,
signature, wrap or recovery byte, no server check and no wire field changes.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: that every write and every vault change in §4.10 and §6.2 now names
the holder; the `chorus-sync` query as the old-build barrier against `web/src/lib/sync/client.ts`.


## Stage 1's round 14 re-check

Revised (round 15): ready for sign-off by the orchestrator after a check of these edits. Design
revision by claude-opus-5.5, 2026-11-17, from Astra's `stage1-r14-astra.md` (R14-A1 to A3) and
Hydrogen's `stage1-r14-h.md` (1 to 7) in `F:/DunBuild/revisit-scratch/reviews/`, both read in
full. Both confirm R13-A1 and R13-A2 closed between new-build pages; what remained were the
workers, the old pages and the handover's edges. Amendments are to D-345a, in place.

| Item | Resolution | Sections |
| --- | --- | --- |
| R14-A2 = Hydrogen 1, breaks: a worker replaced by an update never gets `lock` and shows opened words after the cleanup | A durable revocation count, `kv` `revoke` (only rises; no erase deletes it), committed by a lock or an erase before anything else. Leases carry the `n` read at unlock; every worker generation reads `revoke` before opening, before showing and after `showNotification` resolves, closing its own notification if revoked. The in-memory lock count is replaced by it. | §4.10 "Lock", §6.2 |
| R14-A3, medium: posting `lock` is not a boundary for an erase | The revocation commit is the boundary: erase deletes every store but `revoke` only after it; a stop between leaves a revoked vault and the erase runs again when next asked. Fixtures separate posting from handling. | §4.10 "Erase", §6.2, §11.2 |
| R14-A1 = Hydrogen 2, breaks: an old page asks for `chorus-sync` only at the end of its start, so the query misses one frozen before | **A two-release rollout.** A gate release, out at least 30 days before the vault, takes the shared lock `chorus-gate` in its entry module before any storage access and reloads itself on a `reload` message. The vault release takes `chorus-build-vault` the same way. The move begins only when every window client (the worker's `clients.matchAll({type: "window", includeUncontrolled: true})`) holds `chorus-build-vault` and no `chorus-sync` request exists, re-checked every second, before each step's first write and before Finish; Encrypt re-runs if legacy entries reappear, and its "still to move, never damaged" rule holds after Finish. A page frozen anywhere in its start is a window client without the lock, so it blocks the move. Why not simpler: `chorus-sync` alone misses early pages; "every window client" alone misses back-forward-cache pages, which `clients.matchAll` doesn't list; a gate page holds a lock from its first instant (which keeps it out of the back-forward cache where browsers refuse to cache lock holders) and reloads on request. | §1.3, §4.10 "Old-build pages" |
| Hydrogen 3, breaks: an erased vault's records in a waiting tab's sessionStorage read as damage | Restored: a record in a tab's own sessionStorage that fails its tag under the current vault is discarded when found, never damage. | §4.10 "Format", "Erase", §11.2 |
| Hydrogen 4, will not build: "close it here" | "Chorus is open in another tab. Switch to that tab, or close it, to use Chorus here."; after 10 s without an answer, "The other Chorus tab isn't answering. Switch to it, or close it, to continue here." No page closes or focuses another. | §4.10 "One active tab" |
| Hydrogen 5, will not build: a waiting tab stays waiting after the holder died | Waiting tabs re-probe `chorus-active` with `ifAvailable` on focus and visibility, and take it when free. | §4.10 "One active tab" |
| Hydrogen 6, will not build: no shape for a second draft; `ui.session` is single-valued | `ui.session` keeps the record's value and fills only missing keys; a differing old draft goes under `<context key>~<h>`, `h` = b64 of the first 6 bytes of SHA-256 of its UTF-8 JSON, which makes a repeated merge idempotent; the composer offers it as "An earlier draft from before the update". | §4.10 "Old-build pages" |
| Hydrogen 7 and Astra's handover notes | "Use it here" enqueues before posting, waits for an erase or a move to finish; a tab granted the lock posts `active` and other waiting tabs abort their queued requests; inside the holder, vault-changing operations run one at a time, and a lock or erase stops edits, timers and lease traffic, then drains the tab's own handlers; Lock writes pending replica state only when unlocked, and on a failed write keeps the lock and keys and offers "Try again" or "Lock anyway". | §4.10 "One active tab", "Lock" |

**Remaining stated bounds.**
- *Notifications:* after a revocation commit no worker of any generation opens a push or shows
  words opened before it, except a push whose check before showing ran before the commit: its
  words are on screen until its check after `showNotification` (immediate) or the locking tab's
  close; if the browser ends that worker in between, until the next Chorus page starts (every
  page closes `opened:<n>` notifications with `n` below `revoke`). What the system did with a
  shown notification cannot be undone.
- *A tab closed or crashed without a lock:* its lease lasts at most 5 minutes after its last
  renewal.
- *Old pages:* a page open since before the gate release, kept in the back-forward cache through
  the move and then restored, runs its old code and can show and write plain data until it
  reloads; the next start moves what it wrote. The gate release's 30 days make it unlikely, not
  impossible.
- *Session state:* a tab reloaded from an older build that has not been active since keeps its
  old drafts and UI values plain in its session state until it is used or closed.

Relative to round 14: the vault format, records, AD and vectors are unchanged; `revoke` is a new
plain `kv` integer (no identity); leases gain `n`. No root, MAC, signature, wrap or recovery byte,
no server check and no wire field changes. The gate release is a client release before E3; it
belongs on the board with E3.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: the three worker reads of `revoke` against a replaced worker and an
erase; the window-client count against `LockInfo.clientId`; the gate release's entry-module
order.


## Stage 1's round 15 re-check

Revised (round 16): ready for sign-off by the orchestrator after a check of these edits. The last
round for the web vault: what had a small sound fix is fixed, the rest is stated as a limit.
Design revision by claude-opus-5.5, 2026-11-17, from Astra's `stage1-r15-astra.md` (R15-A1 to
A5) and Hydrogen's `stage1-r15-h.md` (1 to 4) in `F:/DunBuild/revisit-scratch/reviews/`, both
read in full. Amendments are to D-345a, in place.

| Item | Fixed or stated | Sections |
| --- | --- | --- |
| R15-A1: an interrupted erase looks like a lock and can be reopened | Fixed: the erase commits `revoke` + 1 and the plain flag `erase-pending` together; every tab that takes the lock finishes a pending erase before any unlock, move, enrolment or lease; the flag is cleared only after every deletion succeeded. | §4.10 "Erase", "Unlock", plain list |
| Hydrogen 4b: erase and unsent ops | Fixed: the erase drops the unsent ops in memory and turns off the `pagehide` journal before deleting. | §4.10 "Erase" |
| R15-A2: a vault made after an erase has no read of `revoke` | Fixed: a tab reads `revoke` whenever it enters an unlocked state (unlock, enrolment, a move's Make, a new vault after an erase), before any lease; the worker refuses a lease whose `n` is missing or not `revoke`'s current value. | §4.10 "Lock", §6.2 |
| R15-A3: "no worker starts opening after the commit" is too strong | Stated exactly: the commit stops display, not decryption; a worker past check 1 may decrypt into its memory after the commit, and check 2 drops it; nothing reaches the screen from a push whose check 2 runs after the commit. | §6.2 "The bounds" |
| R15-A4: a late renewal restarts the lease after the tab died | Fixed: the lease carries `until`, set by the tab when it sends (at most 5 minutes), and the worker refuses one beyond 5 minutes of its own clock and ends it at `until`; the bound is 5 minutes after the tab sent its last renewal. | §6.2 "The lease" |
| Hydrogen 2: `opened:<n>` tags replace each other | Fixed: `opened:<n>:<id>`; check 3 closes its own; start-up cleanup parses `n`. | §6.2 |
| Hydrogen 1: the barrier relied on `LockInfo.clientId` = `Client.id`; no worker; non-app documents | Fixed: a roll call on `chorus-build` that every vault-release page answers; the move needs the distinct answers to equal the top-level window clients the worker lists (paths under `/api/`, which serve only JSON and file bytes, excluded; every other path serves the app) and no `chorus-sync` request. It registers the worker first; where none can run, it asks the person to close other tabs and confirm, which is stated as resting on the person. | §4.10 "Old-build pages" |
| R15-A5 = Hydrogen 3: restored gate pages; legacy entries after Finish | Fixed in part: the vault release sets the localStorage marker `chorus-vault`, and gate-release pages reload at `pageshow` with `persisted` when it is set; after Finish, legacy entries are absorbed into `v1` records (an op or upload recorded, drafts merged, settings fill only missing keys) and stale legacy `kv` singletons and old cached files deleted, never written over `v1`. **Stated limit:** an older page the barrier cannot see (kept in the back-forward cache through the move and restored; Safari caches lock-holding pages, so the gate's lock does not keep pages out there; a pre-gate page runs its old code until it reloads), or a page the person did not close where no worker can run, can write plain data, which stays plain until the next active tab's start absorbs it. | §1.3, §4.10, D-345a |
| Hydrogen 4a, c, d; Astra's notes | Fixed: Lock step 1 closes the sync socket; a failed revocation commit keeps the tab stopped with only "Try again"; an erase or move in progress finishes, then the tab "locks and releases"; "Use it here" names the holder id it targets, and a waiting tab aborts its queued request only on `active` from a different holder; second drafts are deduplicated by value, with `-2`, `-3` suffixes on a key clash. | §4.10 "One active tab", "Lock", sessionStorage |

Also fixed: a phrase that round 15 left doubled in §11.2 ("An older build's device moves to the
vault with a stop").

**The remaining stated limits of the web vault, together:**
- an unlocked tab, a changed build or a script in the page can use the keys (§1.3);
- a stolen profile gives metadata: op ids (UUIDv7 times), counts and sizes, the revocation count;
  each passphrase guess costs 600 000 PBKDF2 iterations;
- after a lock or an erase, a push whose pre-show check ran before the commit can be on screen
  until its post-show check or the locking tab's close, or, if its worker dies between, until the
  next Chorus page starts; decryption itself may happen after the commit, in the worker's memory;
  what the system did with a shown notification cannot be undone;
- a tab that closes or crashes without a lock leaves its lease usable for at most 5 minutes
  after it sent its last renewal;
- an older page the barrier cannot see (a restored back-forward-cache page, Safari included, or
  one the person did not close where no worker runs) can write plain data until the next active
  tab's start absorbs it;
- a tab reloaded from an older build that has not been active since keeps its old session
  drafts and UI values plain until it is used or closed.

Relative to round 15: the vault format, records, AD and vectors are unchanged; new plain values
`erase-pending` (a flag) and the localStorage marker `chorus-vault` (no identity); leases carry
`until` instead of `ms`. No root, MAC, signature, wrap or recovery byte, no server check and no
wire field changes.

Validation: `python scripts/api-check.py` and `python scripts/projection-check.py` pass before
each commit. Check next: the pending-erase path at every tab start, the roll call's count, and
the after-Finish absorption against Format's damage rule.

### Stage 1 signed off (orchestrator, 2026-11-18)

Round 16 was the last web vault round (D-345a, one active tab). Astra's final re-check walked
R15-A1 to A5 and Hydrogen's round 15 findings against the round 16 diff and found one point:
*Unlock* absorbed legacy entries before the passphrase, but absorbing (encrypting a plain op,
merging a draft into its record) needs `VK`. The orchestrator moved absorption to right after
`VK` opens, before the tab shows, syncs or grants a lease; a pending erase, which needs no key,
still runs before the passphrase. §1.3, §4.10 ("After Finish", "What stays exposed"), the
convergence test and D-345a now say a plain write lasts until the next successful unlock of an
active tab. The three limits stated in round 16 (decryption after Lock in the worker, a crashed
tab's lease up to 5 minutes, an older page the barrier cannot see) are accepted. Stage 1 is
signed off; it is built in E1 to E3, with the gate release before E3.


## Stage 2 rewrite (E0c)

Rewritten in six groups on `t3/rewrite-encryption-audiences`, by gpt-6.1-sol, 2026-11-16.
Decisions D-310 to D-317; stage 2 is **Rewritten (E0c), awaiting its two reviews**, not signed
off. Build no E4 from it yet. Stage 1 and stage 3/4 semantics were not rewritten; account-only
references in the sign-out flow now point to carries, leaving its root and space steps intact.

**IDENTITY contract correction.** IDENTITY §3.2/§4.8 proposes an opaque `variant` and a
length-prefixed four-field row. ENCRYPTION §3.3 already encodes its row as delimiter-separated
UTF-8 text inside one `lp(row)`. Changing ordinary rows would break existing AD. IDENTITY
should use `variant: "heir"` plus `selector_id: <opaque own id>` and the row
`<space or ''>|member|<of_id>|heir|<selector_id>`; ordinary rows keep their three-field text.
The selector's bounds and ordered `as_ids` also travel with the card and bind its AD; `source`
stays server-only. This file records the cross-lane change because E0c may not edit IDENTITY.
ENCRYPTION §4.5 contains the release checks against all remaps, per IDENTITY, and §2.2 seals
v2 annotations at `entries.<subject_type>:<subject_id>.annotation`.


| Review finding | Closure in E0c | Where / acceptance |
| --- | --- | --- |
| Round 3 part 2, 1: a stale second device mass-restates a wider audience over a narrowing | D-311, D-312. Carry pins original bytes/positions; no mass entity restatement. Only the original author renews its own source and cannot refresh its position. A fallback's wider view is explicitly admitted, rather than described as private-only forever. | §4.11 carry/own actions; §4.9 source projection; keys/carry.json, renew.json, limits.json; a59–a61 |
| Round 3 part 2, 4: concurrent audience edits, accepts and assignments lost at rotation | D-310, D-312. Sparse independent audience parts keep original positions; own omitted additions retry current since unless cancelled; the same rule spans any number of roots. No snapshot creation HLC supersedes the person's action. | §4.3, §4.11, §5.3–§5.4; keys/renew.json; a61 |
| Round 3 part 2, 8: clock skew and request replay revive an ended follow | D-310. since is an epoch map, as_of and first-root time tests are removed, and end names requester/target/at. at is a random request name. Ended names never revive. | §4.3, §4.8–§4.9, §4.11; keys/audience.json; a62 |
| Round 3 part 2, 9: hidden removal/new snapshot preserves a removed follower | D-315. The claim says it does, including a stale root/family rotator making that view authoritative. No claim that MACs detect selective omission. | §1.1, §1.3–§1.4, §4.11; keys/limits.json; a58 |
| Round 3 part 2, 11: open rotates or does not rotate depending on paragraph | D-310. Every own root change rotates every existing family, including empty, open and card; each open epoch publishes its new secret. | §4.3, §4.8; keys/audience.json; a55/a60 |
| Round 3 part 2, 12: display flips all old items/posts to Only us | D-312, D-315. Existing displayed audience/content remains; only new unauthorised writes use P and wait to share. Posts explicitly renew their audience before edit on the editing device, never in a mass repair. | §4.6, §4.11, §8.2, §13.23; keys/post.json, carry.json; a60 |
| Round 2 part 2, 7: a hidden narrowing restores the older wider sealing audience | D-311/D-315. A delivered primary carry authenticates its exact narrow source and a stale background renewal cannot outrank it. Hiding the narrowing before a rotator sees it, or hiding that primary and showing a stale fallback, remains possible and is fully named in the claim. This is closed by an honest limitation, not a proof of freshness. | §1.1, §1.3–§1.4, §4.11; keys/limits.json; a58–a59 |
| Round 2 part 2, 9: empty families keep old-root authority after rotation | D-310/D-311. Empty families rotate too; old-root additions count only by exact selected carry and the new snapshot's since/root rules. | §4.3, §4.11, §8.2; keys/audience.json; a55/a60 |

### Departures and exactness beyond the direction

1. **Carries bind ref plus digest, not bare op id** (D-311). An op id is not a content hash.
   After revocation, the old key holder and operator can forge another MAC-valid old-root
   payload under a carried id. The current-root carry must pin all authenticated bytes.
   §4.9 defines full SHA-256 with its domain, canonical object and exclusions. Outgoing follow
   statements have stable named refs because their incoming server delivery op id is not an
   authenticated identity. Ref resolution retains versions by digest.
2. **Root-writer priority is an authenticated assertion** (D-311). op.device_id is assigned by
   the server and the unchanged stage 1 root does not bind a writing device. key.carry therefore
   MACs by and primary. Only a device with its own applied root in its durable journal asserts
   primary. This does not prove who wrote the root against a malicious current-root holder;
   that holder already has full account authority. It prevents the operator or an old-root
   holder from relabelling a fallback. Fallback ties use the lowest by; conflicting same-by
   bodies or different primaries fail closed, never HLC order.
3. **New family snapshots bind their selected carry** (D-311). Otherwise a fallback could turn
   its stale members into a valid current-root snapshot that survived the later primary. A
   late winning carry retires the other carry's snapshots for new writes, requiring successors.
   Already disclosed ciphertext is not recalled. A hidden-primary fallback still can disclose
   wider new writes: §1 explicitly admits that stronger freshness limit.
4. **Own renewals bind original sources and preserve their merge positions** (D-312). Merely
   writing again with a fresh HLC can overwrite a newer narrowing delivered later, even if the
   renewing device wrote the old wider op itself. auth.d/source, MAC-bound version and sparse
   parts make this testable. The authority layer consumes the existing ordinary merge winner
   the direction asks for; it adds no cross-device clock comparison or time cutoff. Chorus's
   pre-existing LWW-F merge still orders source ops; this is not a replacement sync protocol.
5. **Removals carry observed epochs; request names are random** (D-310). A removal stops grants
   and writes until its successor is applied, and its old since cannot invalidate a new epoch.
   An exact named end remains a veto on that request's additions, not every future request for
   that account. A 16-byte random at avoids accidental same-millisecond names on two devices;
   it is no longer a timestamp or an order relation. bucket assign/unassign must become special
   epoch-scoped projections in E4: today's whole-payload SET key would treat a since retry as
   another element. §2.2/§4.8 explicitly identify this catalogue change.
6. **Conservative private fallback is accepted at ingest** (D-312). Otherwise the old §8.2
   rule would reject P while displayed metadata still says followers, contradicting both the
   direction's private sealing and unchanged screen. P is an allowed under-sharing fallback;
   posts use a fresh item key wrapped only to current P, never stale family wraps. It confers
   no access on recipients and is kept as waiting-to-share on the owning device.
7. **The carry is bounded** (D-317). Existing ops have a 256 KiB payload limit. Hash-bound refs
   can exceed it on a large account, so the exact contract keeps a deterministic fitting prefix;
   omitted authority stays private with a visible Sync issue, and only own actions renew
   automatically. This is an explicit availability cost for review. No silent list truncation,
   blanket confirmation of another device's suffix, or new unbounded op class is allowed.
8. **Cards reconcile the lane A contract** (D-313). The precise IDENTITY correction is above:
   fixed variant heir plus selector_id, append to the existing text AD row, never change its
   encoding. Public selector coordinates and as_ids bind AD and accompany copies; source
   remains server-only. This preserves ordinary ciphertext and prevents two selectors sharing
   a row or an operator swapping their bounds/as_ids without an AD failure. Identity release
   checks remain server policy, and do not grant a cryptographic freshness proof.
9. **Field-class/code disagreements are settled** (D-314). feedParse's save-time-name claim was
   wrong, so §6.7 now matches its evaluation-time resolution; name operands seal at every
   depth. §2.2 names all E1/E3/E4 schema additions, whole attachment copies, forward handover
   exclusion, Set create-only exclusions, legacy notes and v2 per-subject annotations. §12
   lists DATA_MODEL's message.send.forward deletion, without editing that unauthorized file.

### Review focus and handoff

The least certain rule is fallback carry selection. The current-root MAC can authenticate a
fallback's view but cannot establish that it is fresh, or that the primary device is dead.
An operator can hide a narrowing/removal from D2, let D1 rotate with the correct primary,
hide that primary, and show D2's stale fallback. D2 may publish new family keys and seal wider
before the primary arrives. Binding snapshots to the selected carry stops that fallback's
state remaining authoritative after the primary is delivered, but cannot recall those writes.
The attack is admitted in §1 and keys/limits.json; reviewers must not mistake this rewrite for
an authenticated freshness service. Also review source-preserving projection (especially
field_visibility map entries), late-primary/epoch races, and the bounded carry's availability
cost. No implementation or executable crypto fixture is claimed by these documentation commits.

Validation for each group: api-check.py, projection-check.py and verify.py --changed=HEAD,
plus git diff --check. The only repository files touched are ENCRYPTION.md, DECISIONS.md and
this triage. The external running handoff is F:/DunBuild/revisit-scratch/e0c-notes.md.

## Stage 2's first review (E0c round 1)

Four reviews of stage 2 at `583af76f` (2026-11-17): Codex (A1, A2), Hydrogen S2a (Ha1–Ha9), S2b
(Hb1–Hb9) and S2c (Hc1–Hc10). The files are in `F:\DunBuild\revisit-scratch\reviews\`
(`stage2-astra.md`, `stage2-h-a.md`, `stage2-h-b.md`, `stage2-h-c.md`). No reviewer found the
operator able to read content directly. Three findings let the operator alone widen who gets
keys or forge structure (Hb1, Hb2, Hc1); about twenty strand or split honest devices, most of
them in the carry and renewal machinery.

Revised by claude-opus-5.5 on `t3/rewrite-encryption-audiences` (E0c round 2, taking over from
gpt-6.1-sol, which wrote round 1), in six groups, D-324 to D-329. The direction was the owner's
decision on stage 1 (D-320, 2026-11-17): concurrent key changes are refused, not merged, and the
device that loses drops its change and tells the person. Applied here, that removes the fallback
carry and every renewal: an honest server applies a key change whole or refuses it whole, and
refuses a carry or a successor that misses an applied action, so nothing has to be merged or
renewed afterwards. Stage 2 is **Revised (E0c round 2), awaiting a short re-review**; build no
E4 from it yet.

### Where each finding went

Verdicts: **closed** (a rule closes it, named), **gone** (the machinery it is about no longer
exists), **limit** (stated as a limit, quoted).

| # | Finding | Verdict | Where |
| --- | --- | --- | --- |
| A1 | Renewed request versions need immutable retention, or a carry can't resolve its digest | Gone | D-324, D-325: requests are never renewed or carried; a request is stored once, in one version (§4.8 `follow.*` row "a stored request is never replaced"); a refused request is redone with the same `at`, which the server never stored. |
| A2 | Concurrent post edits leave no current item key | Closed | D-328, §4.6: only `post.create` and `post.set_visibility` make item keys; the current item key is the `item_key` of the winning `post.set_visibility`; edits seal under it; wraps are a union, no list replaces another. |
| Ha1 | An empty family's first member never gets the card key | Closed | D-327, §4.5: the card key is wrapped under every family's current epoch except `open`, empty ones included. |
| Ha2 | A narrowing racing a root change and another device's restatement before an edit is undone or splits devices | Closed | D-328, §4.6 "What the server refuses", §4.11 Posts: every `post.set_visibility` names `based_on`; the server refuses a stale one (`conflict`); the restating device rebuilds from the narrowing. With the operator hiding the narrowing it is §1.3 step 3. |
| Ha3 | A concurrent edit's new item key keeps wide wraps on a narrowed post | Closed | D-328, §4.6: edits never make item keys; an edit sealed under a key that is no longer current is refused `stale_key` and resealed under the narrowed key. |
| Ha4 | A widening or restatement rewraps the old item key, so an earlier-removed member reads later edits | Closed | D-328, §4.6: every `post.set_visibility` makes a new item key; an edit after any wrapping-key change is preceded by one. |
| Ha5 | One card key for every family: a card for one bucket opens for any follower the operator hands it to | Limit (owner-accepted, 2026-11-17) | D-327, §4.5, §1.3: "that a name card shown to only some of an account's followers stays out of reach of its other followers and followed accounts if the operator hands it to them (one card key serves all of them, §4.5)" is not claimed; README (§1.4) says so. Proposal P1 below. |
| Ha6 | Crash between a last-family removal and the card rotation leaves the card key in use | Closed | D-327, §4.5, §4.11 "A key change is one batch": the card successor is in the removal's batch, and nothing is sealed under the old card epoch from the moment the device knows the removal. |
| Ha7 | Not said that a member account's reset rotates the keys it held | Closed | D-329, §4.7 "When B's root changes": every change after setup is revoking, a reset once the person accepts it; §4.3 and §4.5 point there. |
| Ha8 | Equal fingerprints don't authenticate the first pin | Closed | D-329, §4.7: equal fingerprints vouch for the compared epoch and later chained ones, not earlier ones; compare at the newest epoch, early. |
| Ha9 | (a) selector `card` shape and `color`/`avatar_blob` on heir rows; (b) §4.6 omits followers/friends; (c) does a reissued request keep its `at` | Closed | (a) D-327, §4.5, §4.8: an array of ordinary member cards in `as_ids` order, no `color`/`avatar_blob` (bound as null). (b) §4.6 lists them. (c) D-325, §4.11 Follows: a redone request keeps its `at`. |
| Hb1 | `card.set` has no MAC: the operator forges evictions, colours, avatars and selectors | Closed, part limit | D-327, §4.5 "Who vouches for a card", §4.8: `card.set` carries op `auth`, and the owner's devices take only authenticated ones. Other accounts authenticate a card's words by its envelope under the card key, whose AD binds the row, selector coordinates, `as_ids` and `avatar_blob`. Limit, §4.5: the operator "can still withhold a card, evict it with a null view, deliver an older card A replaced (availability and freshness, §1.3), or change `color`, which no associated data binds" (§3.3 is stage 1's, so `color` stays unbound). |
| Hb2 | A bucket assignment renewed with a later `since` resurrects a removed member | Closed | D-326, §4.8, §4.11 Buckets: assignments are named (`at`); an unassignment names one and vetoes it for ever, in every epoch; nothing is renewed. |
| Hb3 | A late primary carry stalls or poisons an applied fallback-bound epoch | Gone | D-324, §4.11: there is no fallback; the root, its carry and every family successor are one batch. |
| Hb4 | Request renewals conflict with immutable request identity and optional version retention | Gone | D-324, D-325 (as A1). |
| Hb5 | `follow.accept` has no stale `since` check; `since` keys per action undefined | Closed | D-325, §4.8: `since` is one integer, the requester's `following` or the target's `followers` epoch, checked `stale_key`; an end has no epoch. |
| Hb6 | `bucket.*` `since`: integer in §4.8, map in §4.11 | Closed | D-326: an integer, the bucket's epoch; an unassignment has none. |
| Hb7 | `key.audience.carry` null rule ambiguous | Gone, and closed | D-324: `key.audience` has no `carry`; `key.root.carry` is null if and only if the reason is `setup` or `reset` (§4.8 `key.carry` row, §4.11). |
| Hb8 | A grant may name any historical exchange key of the recipient | Closed | D-329, §4.7, §4.8 `key.grant`: the recipient's current applied root's exchange key, else `stale_key`; hidden rotation is §1.1's signed-out-device row. |
| Hb9 | `prev` wrap AD inputs; `prev` null rule; "carry body digest" naming | Closed | D-329, §4.9 filtered view: `what` = the kid of epoch n − 1's filtered record, `to` = `key:<kid of n>`, `context` = `prev`, then the kid check; §4.8: `prev` null if and only if epoch 1; the carry identifier is `key.root.carry` (§4.9). |
| Hc1 | `follow.accept` has no signature the requester can check: the operator fakes an acceptance | Closed | D-325, §4.9, §4.11 Follows: `follow.accept.sig`, purpose `follow-accept`, checked through §4.7; a requester counts its request accepted only with it. A target's signed-out device with the operator could sign one; that gives the target's current devices the key and the signed-out device nothing (§4.11). |
| Hc2 | A removal naming epoch 1 racing a rotation to epoch 2 leaves the member, or an other-initiated end names the wrong epochs | Closed | D-325, D-326, §4.3: removals carry no epoch and veto what they name in every epoch; a snapshot still listing a removed account makes a successor due on any device that knows the removal; the server refuses a successor that keeps a removed account. |
| Hc3 | Renewing a refused (never stored) outbox op: other devices can't resolve its source; LWW orders by the fresh HLC | Gone | D-324, §4.11 "A refused write is redone, never renewed": the op is resealed and MACed again with its own id, kind and HLC; there is no source. |
| Hc4 | Own-author renewal over a truncated carry overwrites a narrowing verified under the old root | Gone | D-324: no renewals and no truncation; the server refuses a carry that misses a current winner. |
| Hc5 | An accepted follower is stranded if the accepting device is lost; a requester's moved `following` epoch strands its request | Closed (own rule) | D-325, §4.3, §5.3 step 3: an applied acceptance is in every later snapshot (the server refuses a successor without it); one that never reached the server never happened, and the person accepts again. A pending request is an admitted member of `following`, kept by every successor, effective once the signed acceptance verifies. |
| Hc6 | Carry truncation can cut a family snapshot; resolving a carry conflict wipes older authority | Gone | D-324: snapshots aren't carried (the root's batch has every successor); a long carry is split into parts, never truncated; there are no carry conflicts to resolve. |
| Hc7 | The rotation on a member's revoking root change has no trigger, verification, pause or reset rule | Closed | D-329, §4.7 "When B's root changes", §4.11, §5.4 step 2: one idempotent test (a family granted to B under an older exchange key), one batch with the card family, writes pause until applied, a reset once accepted. |
| Hc8 | `since` for a family with no epoch yet; "friends, if applicable" | Closed | D-325, §4.3 "Which families exist": every family has epoch 1 from first sealing, a bucket from just after its creation; `friends` has no additions of its own. |
| Hc9 | A late primary's successor `prev` and additions naming the invalidated epoch are undefined | Gone | D-324: no fallback, so nothing is invalidated. |
| Hc10 | §5.3 step 3 says "A's own request" where B is the requester | Closed | §5.3 step 3 rewritten from B's side. |

The fallback-carry assessments (Codex, S2a, S2b, S2c) all asked for the carry to be bound in the
root and applied with it; D-324 does that and goes further (every family successor in the same
batch, no second writer). The limit that remains is the one they said no small change closes:
a device shown an older state before it rotates. §1.3 step 3 now reads: "A device shown an older
state acts on it; if that device then rotates the root or a family, its view becomes the
account's. That lasts until a device that knows better sees it: any device that knows of a
removal applies it again, and a narrowing left out of a root's carry is listed on the device that
made it, for the person to make again. … No device finishes another's interrupted key change from
its own older view: a root change, its carry and its family keys are applied together or not at
all (§4.11)."

### New bytes

- `root-carry` MAC, `key.root.carry_mac` (stage 2 field of a stage 1 record):
  `b64(HMAC-SHA256(Kmacₑ, "chorus-mac/1" 0x00 lp("root-carry") lp(account id) u32be(epoch) lp(kid) lp(carry, empty if null)))`,
  `e` the root's own epoch, `kid` its kid text, `carry` the 43-character identifier text.
- Carry identifier: `carry_id = b64(SHA-256("chorus-carry/1" 0x00 lp(root) u16be(parts) refs(ops)))`,
  `refs(ops) = u32be(count) ‖ (lp(ref) lp(digest)) × count` over the whole sorted list, the parts
  concatenated in order. `key.carry` itself has no MAC.
- `op` MAC (changed: `auth.d` and `source` removed):
  `… lp("op") lp(account id) u32be(auth.e) lp(id) lp(kind) u32be(v) lp(scope) lp(entity_id, empty if none) lp(hlc) lp32(canonical payload)`.
- `follow` MAC (changed): `… lp("follow") lp(requester account id) u32be(auth.e) lp(target account id) lp(at) u32be(since)`.
- `audience` MAC (changed: `lp(carry)` removed):
  `… lp("audience") lp(account id) lp(family) u32be(epoch) lp(kid) lp(root) lp(ring) lp(prev, empty if null) ls(members, sorted) lp(open, empty if absent)`.
- `follow-accept` signature, `follow.accept.sig`: ECDSA P-256/SHA-256 by the target's `G_sig.e` over
  `"chorus-sig/1" 0x00 lp("follow-accept") lp(target account id) u32be(sig.e) lp(requester account id) lp(at)`,
  carried as `{by, e, s}`.
- Authority digest: unchanged bytes; the authority object is now only an op's
  `{id, kind, v, scope, entity_id, hlc, payload, auth}` (the request object is gone).
- New plain payload fields: `key.root.carry`, `key.root.carry_mac`; `key.carry.part`, `parts`;
  `bucket.assign.at`, `bucket.unassign.at`; `follow.accept.sig`; `post.set_visibility.item_key`
  and `based_on`. Removed: `key.carry.by`, `primary`, `mac`; `key.audience.carry`; `auth.d`,
  `auth.source`; `post.edit.keys`; `since` on ends and unassignments.

### Proposal for the owner

- **P1 (Ha5).** Keep one card key per account and say so: §1.3 now doesn't claim that a name card
  shown to only some followers stays from the rest if the operator hands it over, and the README
  text (still the agent's proposal, open point 22) adds: "Anyone who follows you, or whom you
  follow, can read the names of members you show to only some of them, if the server hands those
  name cards over." The alternative is a card key per family (a card sealed once per audience it
  reaches), which multiplies card writes on every rotation. The design is built on P1.
  *Confirmed by the owner, 2026-11-17 (D-327; "Stage 2's round 2 re-review", Owner decision).*

Everything else a person now sees is D-320's accepted pattern ("the person redoes it"): a change
the server refused and the device dropped because an end or unassignment cancels it; an applied
change left out of a carry by a misled rotator (only with a dishonest server); the person's post
visibility change that lost to another real change; an acceptance whose device was lost before
it reached the server.

### Edits outside stage 2's listed sections, and stage 1 text for the other branch

Stage 2's own text that sits in shared sections was edited: §1.1's operator row, §1.3 step 3 and
the not-claimed list, §1.4's README bullet and closing paragraph, §2.2's rows for
`post.set_visibility`, `post.edit`, `bucket.*`/`follow.*` and the `keys` phase row, §4.8's
"Who writes what" stage 2 sentence, §4.9's MAC rows `audience`/`op`/`follow`/`root-carry` and a
`follow-accept` row added at the end of the signatures table, §8.2's stage 2 paragraph, §11.1's
E4 row, §11.2's stage 2 fixtures, §11.3 a58–a62, §12, §13.22–23. Nothing in §4.1, §4.2, the
stage 1 rows of §4.8, §4.9's stage 1 statements, §5.1, §5.2, §5.6, §5.7, §5.9 or §9 changed.

For the stage 1 branch, when the two meet:
1. `key.root`'s row (§4.8) should list the stage 2 fields `carry` and `carry_mac`; they are
   specified in the `key.carry` row and §4.11 meanwhile. If stage 1 prefers to put `carry` in
   the root's own MAC fields, `root-carry` can go.
2. "Epochs go alone" (§4.8) should say that stage 2 pushes a key change as one batch (§4.11).
3. §5.6 step 5 still says "stage 2's fallback carry, family rotations and grants are due on a
   remaining device": it should say the rotating device's root batch carries the carry and the
   family successors, and grants are due on any remaining device.
4. §9.1's version gate should keep a build without E4 from writing a `key.root` for an account
   that has family epochs (the server also refuses one without `carry`).
5. SYNC needs a push batch applied whole or refused whole (§12 lists it).

### Least sure, for the re-review

The server's completeness check on a carry: "exactly the account's current winning authenticated
audience parts as the server projects them". It makes honest races refused instead of merged,
but the server must project, per audience part (`field_visibility` entries included), the
ordinary merge winner among ops that carry `auth`, carried ones included, compute each digest
from stored bytes, and keep doing so while ops keep arriving (a busy account could refuse a
rotator several times). Reviewers should check that the server can always compute that set from
plain data, that no honest op that should count can fall outside it (a restore-window op, a
`P`-sealed pending value), and the admitted-membership equality check on successors in the same
way.

Validation for each group: api-check.py, projection-check.py and git diff --check. Notes:
`F:\DunBuild\revisit-scratch\e0c-r2-notes.md`.

## Stage 2's round 2 re-review

Three readers re-reviewed round 2 at `b6ecd4c8` (2026-11-17): Astra (Codex, R1–R3) and Hydrogen
S2r-a (a1–a11) and S2r-b (b1–b9); the notes are `F:\DunBuild\revisit-scratch\reviews\stage2-r2-astra.md`,
`stage2-r2-h-a.md` and `stage2-r2-h-b.md`. **None found an operator-alone fault.** They found
build-level gaps, converging on two: the server's exactness checks (a busy account starves a
revocation; a restore-window or omitted old op deadlocks every later carry; server and device
disagree on deleted entities and unblocks), and resets (a keyless device can't write `prev`;
pre-reset ops stay in the carry projection; acceptances signed before a reset stop verifying).

Revised by claude-opus-5.5 (E0c round 3), D-332 to D-334, with D-316 and D-324 to D-329 amended
in place. D-320's model and round 2's bytes are kept. Stage 2 is **Revised (E0c round 3),
awaiting a short re-review**; build no E4 from it yet.

### Theme 1: the server refuses only what could widen (D-332)

Devices now decide each audience part by the ordinary merge among every op for it whose `auth`
verifies under any root since the last reset, and count the winner only if it is under the
current root or carried (§4.11, opening paragraphs). An uncarried older-root op keeps its merge
position but gives nothing, so it can only make its part private. That makes omission and
staleness harmless in the narrowing direction, and the server no longer projects winners. The
exact predicate the server evaluates on a key change's batch (§4.11 "What the server refuses",
§4.8 rows, §8.2), all from plain fields, `conflict` unless stated:

1. each epoch in the batch is its family's `latest + 1` (stage 1's checks for the root);
2. each successor's `members` ⊆ admitted(family), where admitted is computed from applied
   requests, acceptances and assignments less those an applied end or unassignment names
   (followers: requesters of A's applied acceptances; following: targets of A's applied
   requests; friends: both; bucket: unvetoed assignments of admitted followers);
3. every carry part present, well formed, ≤ 256 KiB, sorted with none twice, and
   `key.root.carry` = the §4.9 SHA-256 the server computes over the parts;
4. each carry ref is an applied, `auth`-carrying, audience-setting op of the account (never a
   post kind), its digest equals the server's own over the stored op, and its `auth.e` is the
   previous root's number or the previous root's carry names it with that digest.

Nothing else: no completeness, no "is this the winner", no equality of members. Every input is
a plain field the server already stores (epochs, `auth.e`, kinds, refs, stored bytes, follow and
bucket rows). Soundness: devices count the winner by the merge over all authenticated ops, so a
carry that leaves a winner out leaves its part private, one that names a superseded op counts it
for nothing, and a successor that leaves an account out grants it nothing; test 2 is exactly
what a removal must exclude, test 4 is what a carry must not bring back, and devices repeat
both. So no honest action that arrives while a batch waits can refuse it except a removal of an
account it lists, and each retry takes that removal in: a busy account's revocation gets
through. What a late action costs is said, not hidden: an addition left out is made again with
its name (by its device, or by any device while its root is current; §4.3 "An addition left
out"); an old-root audience change left out leaves its part private and is listed for the
person (D-320). No 0–30 s wait precedes a person's root change or a retry.

### Theme 2: a reset starts every family again (D-333)

After a reset the device that reset, once the reset root is applied and the person has seen the
lists (as at first sealing), writes every family's first epoch under the reset root as one
batch, `latest + 1`, `prev: null` (allowed by the server only there and at epoch 1), members from
those lists. Nothing before the reset counts or takes a merge position, and test 4 above starts
at the reset root, so the pre-reset log never enters a carry test. Acceptances a requester can't
count (made while the target was unsealed, or signed before the target's reset) are signed again
by any device of the target whose current `followers` snapshot lists the requester
(`keys::due`), with the same names. What the person sees: the lists to confirm at a reset;
followers see "@a started over with new keys" and accept it, as before.

### Where each finding went

Verdicts: **closed** (a rule closes it, named), **limit** (stated as a limit), **stage 1** (text
the other branch owns, listed below).

| # | Finding | Verdict | Where |
| --- | --- | --- | --- |
| Astra R1 | Exactness retries starve a rotation | Closed | D-332, §4.11 "What the server refuses": no concurrent addition or audience change can refuse a batch; no wait before a person's root change or a retry; `keys/races.json`. No reservation step: the checks no longer need one. |
| Astra R2 | The carry identifier doesn't bind part boundaries, but the fixture says it does | Closed (wording) | D-324 amended, §4.9: the identifier binds the list and the number of parts, not the split; `keys/carry.json` now expects one identifier for two splits with the same part count. No byte change. |
| Astra R3 | A follow accepted before the target seals has no signed acceptance | Closed | D-333, §4.11 "Signing an acceptance again", §5.3 step 3: any device of the target signs again each listed acceptance with no `sig` on its chain; `keys/reset.json`. |
| a1 | Reset: `prev` impossible; the root-batch rule contradicts §5.9 | Closed | D-333, §4.3 "A reset starts every family again", §4.8 `key.audience` (`prev` null at a reset root's first epoch; setup and reset first epochs are their own batch after the root), §4.9 filtered view. |
| a2 | Acceptances signed before the target's reset stop verifying | Closed | D-333, §4.7 "Before a reset", §4.11 "Signing an acceptance again". |
| a3 | A narrowing rebuilt with its old HLC loses the merge to the restatement | Closed | D-328 amended, §4.6: a conflict-refused `post.set_visibility` is rebuilt as a new op with a later HLC; the server refuses one whose HLC isn't later than its `based_on`'s; a refused restatement is dropped when the winner's key is current-only. |
| a4 | Carry completeness deadlocks after a restore-window op or a stale omission; deleted entities | Closed | D-332: test 4 is the device's own set (previous root or previous carry); the server never checks completeness; deleted entities' parts are carried by devices and don't concern the server. |
| a5 | The card family due for ever when no family matches B's older key | Closed | D-329 amended, §4.7: the card family is due if and only if a family is, or the current card epoch is wrapped under a family epoch granted to B's older key (Hydrogen's fix). |
| a6 | Unblock revives server admission, deadlocking successors | Closed | D-332, §4.3: a block is written with named ends of every request between the two accounts; "less blocked accounts" is gone from the admitted membership; and test 2 never refuses an omission anyway. |
| a7 | `follow.accept.sig` inside or outside the payload; `at` in `follow-accept` | Closed | D-325 amended, §4.7, §4.8, §4.9: `sig` is inside the payload, made before `auth`, covered by the op MAC (b3's reading; a7 proposed the other, and both asked for one); `at` is the request name, not an HLC. |
| a8 | Busy-account starvation with the 0–30 s wait | Closed | As Astra R1. |
| a9 | An older-root `card.set` or `post.set_visibility` with a later HLC wins over a current-root one | Closed, part limit | D-327, D-328 amended: root number first, then the merge (§4.5, §4.6). Limit, stated in §1.1, §1.3 step 5 and §4.11 Posts: with the operator, a device signed out since can change the audience of a post untouched since the rotation (posts aren't carried, so nothing tells that change from one made before the sign-out). For the owner, below. |
| a10 | Stage 1 contradictions (§5.1 step 6, E3-rotated accounts, §5.6) | Closed for stage 2; stage 1 | E3-rotated accounts: D-333, §4.11 (a root with no carry in an account that had no family epoch carries nothing, and the first E4 device writes epoch 1 under it). §5.1 step 6 and §5.6 steps 2, 3 and 5 are stage 1 text: listed below. |
| a11 | Wording: "(below)", the bucket epoch 1 writer, §4.6 attachments, §4.5 "admitted" | Closed | §4.7 "(above)"; §4.3 any device writes a missing bucket epoch 1; §4.6 attachments checked when the post that lists them arrives (§8.2, aligned only in round 5, "Stage 2's rounds 3-4 re-review"); §4.5 "admitted to none of them". |
| b1 | A reset can't build `key.audience`; pre-reset ops wedge carries; members after a reset | Closed | As a1 and a4; members come from the confirmed lists, checked by test 2. |
| b2 | Restore-window old ops wedge carries and successors | Closed, not as proposed | D-332, §8.2: rather than refusing restored ops, neither check can be wedged by them: an uncarried old op only makes its part private on devices, and an old addition counts only if made again. |
| b3 | `follow.accept.sig` placement | Closed | As a7 (b3's reading). |
| b4 | "The root record stays the same" breaks `carry` and `carry_mac` on a rebuilt carry | Closed | §4.11: a rebuilt batch changes only the root's `carry` and `carry_mac`. |
| b5 | Busy-account starvation | Closed | As Astra R1. |
| b6 | Deleted entities and unauthenticated winners; a crashed bucket creator | Closed | D-332, §4.11 opening (authenticated ops only, deleted and archived entities included; the server projects no winners); §4.3 bucket epoch 1 from any device, and no successor at a root change for a bucket with no epoch. |
| b7 | §9.1's gate lets E2/E3 builds into an E4 account | Closed | D-334, §8.2: `seal2` joins `account.needs` at the first `key.audience`. §9.1 (stage 1) should name it. |
| b8 | Stage 1 text contradicts the batch and no-fallback rules | Stage 1 | Listed in round 2; still for the other branch (below). |
| b9 | `carry_id` binds the part count, not the split | Closed (wording) | As Astra R2. |

### Bytes changed relative to round 2

No MAC, signature, digest or identifier layout changed. Fixed where round 2 allowed two
readings: `follow.accept`'s op MAC input is its canonical payload with `sig` in it (§4.9), and
the `follow-accept` statement's `lp(at)` is the 22-character request name. New allowed values,
not new bytes: `key.audience.prev` null at a family's first epoch under a `reset` root;
`account.needs` may hold `seal2`. New server rules on plain fields: a `post.set_visibility`'s HLC
later than its `based_on`'s; a request or acceptance may be stated again with the same names
(every statement kept, each counting against its own `since`).

### For the owner

- **P1 (round 2): decided by the owner, 2026-11-17** (below).
- **A post untouched since a rotation: answered by the owner, 2026-11-17: closed at constant size (D-338, "Stage 2 reopened for D-338" below).** With the operator, a device signed out since can
  change such a post's audience under the old root (posts aren't carried, so nothing tells that
  change from one made before the sign-out), and the next edit restates it. Stated as a limit
  (§1.1, §1.3 step 5). Closing it would mean carrying each post's current visibility op in the
  root's carry (a ref per post with an audience, every rotation). The agent's suggestion is to
  keep the limit: such a device already holds the keys to those posts' existing content.
- What the person now sees from honest races (D-320's pattern): an audience change made on one
  device in the seconds while another device's root change was in flight is listed "Your change
  to … didn't go through; make it again if you still want it", and its part stays private
  meanwhile. At a reset, the follower, following and bucket lists to confirm, as at setup.

### Owner decision (2026-11-17)

**P1 is confirmed: one card key per account** (D-327, "owner, 2026-11-17"). The owner's reason:
the names of members shown to only some followers are not visible in the app; they leak only if
the server operator hands those cards over against the delivery rule, and a modified client
with a valid login cannot get them from an honest server. The text now says exactly that: §1.3's
not-claimed list says the gap needs the operator or a fault in the server's delivery rule and
that no ordinary user can see those names; §4.5 says the same; the README text (§1.4) no longer
reads as if any follower could see them, and says it takes whoever runs the server handing them
over deliberately, or a bug in that rule. Ha5's verdict stays "limit", now an owner-accepted one.

### Edits outside stage 2's listed sections, and stage 1 text for the other branch

Shared-section edits: §1.1's operator row (the lists at a reset) and signed-out row (its
"Cannot", the post exception); §1.3 steps 1 and 5; §4.9's root-fields sentence (`at` "in every
statement but `follow-accept`"); §11.1's E4 row; §12. For the stage 1 branch, after round 2's
five:

6. §5.9 step 3: the reset root is pushed alone; stage 2's first epochs under it follow as their
   own batch with `prev: null`, after the person confirms the lists (§4.3).
7. §5.1 step 6: "the families that have members" should be every family, empty ones included.
8. §5.6 steps 2 and 3: the root is not pushed alone and the carry isn't separate (one batch).
9. §9.1: name `seal2` (D-334) beside `seal1`.

### Least sure, for the re-review

- The merge over all authenticated ops since the last reset (§4.11 opening): check that no
  honest flow needs an uncarried old op ignored rather than keeping its merge position, and
  that a part it leaves private is always shown to the person who can fix it.
- Additions made again across a root change only by their own device: a lost device then costs
  the person an acceptance. Check that any-device-under-the-same-root is safe (it relies on a
  device signed out never holding the current root).
- The re-signing rule takes the `followers` snapshot as the authority to sign acceptances: check
  it can't sign for an account a removal has ended but a stale snapshot still lists (the end is
  a veto the signing device checks).

Validation for each group: api-check.py, projection-check.py and git diff --check. Notes:
`F:\DunBuild\revisit-scratch\e0c-r3-notes.md`.

### Owner decisions after round 3

- **D-340 (owner, 2026-11-17):** account display names and avatars are sealed under
  their card key. Account cards cover followers, followed accounts and space co-members;
  strangers and devices without an open card use `@handle` and a generic avatar. The server
  needs the plain handle, never a plain display name or avatar. ENCRYPTION §1.2, §2.2–§2.3,
  §4.5, §6.3, §11.2 and resolved point 2 in §13 updated.

- **A post untouched since a rotation:** limit kept by default, awaiting the owner's answer (asked 2026-11-17). *Answered later the same day: closed by D-338 (below).*
  The owner has not accepted this limit. Keep the existing design: each post's visibility is
  not carried in the root's carry. The question and its cost remain under "For the owner" above.

Status after round 4: revised (E0c round 4), awaiting a short re-review (done; below).

## Stage 2's rounds 3-4 re-review

Three reviewers re-read rounds 3 and 4 (notes `F:\DunBuild\revisit-scratch\reviews\stage2-r3-sol.md`,
`stage2-r3-astra.md`, `stage2-r3-h.md`). None found a fault that breaks the claim; the design
stands. Astra and Hydrogen confirmed every round 2 finding closed except a11 (below) and the
stage 1 branch edits already tracked (a10, b7, b8). E0c round 5 (claude-opus-5.5, 2026-11-17)
fixes only what they found, each with the smallest change, and does not redesign.

| Finding | Severity | Where it is closed |
| --- | --- | --- |
| sol 1: the blanket "no device writes an op again for another device" contradicts §4.3's repair by any device and the acceptance re-signing | Wording | §4.11 "A refused write is redone, never renewed" names the two repairs as the only exceptions (an addition a successor left out, §4.3; an acceptance signed again, §4.11 Follows); D-324 amended. |
| Astra 1: §8.2 refuses an attachment under another key than the post's current item key, but §4.6 writes attachments first and checks them when the post arrives; a11 only partly closed | Will not build | §8.2 now refuses the post that lists an attachment not sealed under one of its `keys`' item keys, checked when that post arrives, never when the attachment does; only an edit is refused on arrival. a11 is now closed. D-328 amended. |
| Hydrogen 1: §6.2 rows and pushes carry plain `display_name`, no account card, and fall back to the display name | Will not build | §6.2: `account` is `{id, handle}` (plus a plain `display_name` only while the account's `account.set` is still plain); `cards` includes the account's `of_type: "account"` card where the recipient is in its delivery set; a device without it, and the web push fallback, show `@handle` and a generic avatar. D-340 amended. |
| Hydrogen 2: §2.4 says account avatars stay plain files | Will not build | §2.4 Blobs row: account avatars are sealed (D-340, §4.5); custom emoji stay plain. |
| Hydrogen 3: `account.set` card sealing can't work before the account has a card key; `account.avatar_key` missing from the phase table | Will not build | §2.2 `account.set` row: sealed from E4 only, from the account's first `key.audience`; plain before (E3 included), written again sealed with the account card then, older plain values sealed in place at E6 (§9.4). New phase-table row for `account.avatar_key` and the sealed fields; §11.1's E4 row names the account card. D-340 amended. |
| Hydrogen 4: §4.11's audience-part merge orders by HLC across roots, so an uncarried older-root op with a far-future HLC beats a current-root op | Weakens | §4.11: root number (`auth.e`) first, then the ordinary merge, as §4.5 and §4.6 already do; a redone op's merge position is the current root, then its HLC; `keys/carry.json` gains the case. D-332 amended. |
| Hydrogen 5: three wording slips | Wording | §4.3 reset: `latest + 1`, or 1 with no prior epoch (D-333 amended); §4.8 `key.audience`: a family's epoch 1 when it has none yet (first sealing of an account sealed before E4, a bucket made later) is its own batch (D-333 amended); §4.8 `bucket.assign`: every statement kept in the log, the projection keeps the newest, as for follows (D-326 amended). |

No bytes change. Commits: `ec177d00` (sol 1, Astra 1), `e90f1f79` (Hydrogen 1-3), `bb1fac84`
(Hydrogen 4), `ed65e45e` (Hydrogen 5), `904a1512` (decisions), and this section with the status.

**Status: Signed off by the orchestrator, 2026-11-17.**

The round 3 and 4 re-review (Sol on part, Astra on the rest, Hydrogen on all) found no fault
that breaks the claim; round 5 fixed its one wording point, its one build gap (§8.2's
attachment check) and Hydrogen's five findings without changing any byte. The orchestrator read
every round 5 edit against the findings (§4.11's root-first merge and repair exceptions, §6.2's
plain account details and fallback, §2.2's E4 phase for account cards, §2.4, §4.3, §4.8, §8.2)
and found each as asked. Open for the owner: whether to keep the stated limit on a post
untouched since a rotation (kept by default). Stage 2 is built in E4, after stage 1's E2 and E3.

## Stage 2 reopened for D-338 (E0c round 6, 2026-11-17)

The owner answered the open question: the limit on a post untouched since a rotation is closed,
at constant size, by one fingerprint of every post's current visibility decision per root
change. Stage 2 reopens only for this; nothing else changed. claude-opus-5.5 specified it.

| What the owner asked | Where it is specified |
| --- | --- |
| One fingerprint per root change, in the root's batch | §4.8 `key.carry` row (`key.root.posts`, `seen`), §4.9 `posts_id` and `root-carry`, §4.11 "Posts" |
| The exact bytes, authenticated | `posts_id = b64(SHA-256("chorus-posts/1" 0x00 lp(root) refs(entries)))` over `[post id, chorus-authority/1 digest]` sorted by post id; bound by `carry_mac` (`root-carry` gains lp(posts)) |
| Other devices compute it from their own copy; a device that links later or was offline | §4.11 "Posts", "Checking it": the roots since the last reset in order; `D_i(p)` = greatest by root number, then the ordinary merge, of p's visibility ops under root i − 1 and `D_{i−1}(p)`; candidate (1) every such op held, then (2) only those before root i's `key.root` in the server's log; any match is exact, so the operator can only cause a mismatch |
| An older-root op not fixed never counts; the person is told on the authoring device | §4.11 "Posts", "No authority" (D-320's wording); §4.6 current item key |
| Disagreement | §4.11 "When they disagree": the posts decided below that root lose authority on that device, Sync issues, nothing restated, cleared at a later matching root; no approval path (no device can tell which post differs) |
| Cost at 10,000 posts | §4.11 "Cost", §10: 730 KB hashed per root, 0.44 ms measured on the PC, estimated 1–4 ms on a phone; record digests once per synced op, estimated 0.1–0.3 s for 10,000 on a phone for a device that links later |
| Interaction with D-328 | §4.6 "At a root change": the fingerprint pins each decider's digest (so its `item_key`, `keys`, `based_on`); every change still makes a new item key; the server's `based_on` winner stays the plain one |
| The stated limit | Removed from §1.1 and §4.11; §1.3 step 5 restates what remains; §13 point 22 updated |
| Fixtures | §11.2 `keys/posts.json` (forged old-root widening rejected; honest late old-root change fixed by the rebuilt root, redone, or dropped and reported; a device joining after the rotation agrees), `crypto/mac.json`, `keys/races.json`; §11.3 a65 |

**A departure the reviewer should check.** For devices to recompute the writer's list, the
writer's copy must be complete when the root lands. The design adds a fifth server test (D-332
amended): a root whose `seen` (the writer's cursor) is below the seq of an applied post
visibility op is refused, and the writer rebuilds it changing only `carry`, `posts`, `seen` and
`carry_mac`. Without it an honest change made in the seconds before the root lands would make
every other device disagree. The cost: a root change, unlike a removal or revocation, can now
be refused by a post visibility change made by the person on another device between a retry's
sync and push (a signed-out device has no session to make one). `seen` is in no MAC: a wrong
value only gets the root refused or lets a dishonest server skip a check it could skip anyway.

**What remains** (§1.3 step 5): what the rotating device held when it wrote the root counts,
as with the carry; a device not yet shown the rotation still counts old-root ops; a post the
writer was shown in an older state is fixed as shown (§1.3 step 3), though a device that holds
the newer op now sees a disagreement instead of nothing.

Bytes changed: `root-carry`'s fields; `key.root` gains `posts` and `seen`; new `posts_id`.
Commits: `221e5f6f` (the design), `847ace07` (fixture, audit case, phase row, doc list), and
the decisions, triage and status commit.

Status after round 6: revised (E0c round 6, D-338), awaiting a short re-review (done; below).

## D-338's first review

Hydrogen reviewed round 6 (notes `stage2-r6-h.md`: breaks 2, will not build 3, weakens 3,
wording 1; the second reviewer's run stopped on a usage limit). It confirmed that the operator
cannot make a device accept a list other than the writer's, that the bytes are unambiguous and
that a reset excludes what came before it. The owner's rule was the fingerprint (B) if it can
be made clean, else the fallback (A: devices online at a rotation refuse a widening old-root
post change that arrives afterwards; the stated limit for devices offline through it stays).

**Decision: B.** Every finding had a sound, small fix, and none of them needs a rule I couldn't
state exactly. The two that broke it came from round 6's own additions (a disagreeing writer's
partial list, a rebuild that trusted the winner), not from the fingerprint. The server test
that made the list deterministic (test 5) is replaced by a rule devices apply themselves: the
list is over the ops at or below the writer's `seen`, which is now under `carry_mac`. That
removes the starvation (H8), the reset and pre-E4 refusals (H4) and the two-candidate rule,
which is no longer needed: there is one computation in one order, and any change the operator
makes only causes a disagreement. What B costs over round 6: an honest post change in the
seconds between the writer's sync and its root is dropped and listed rather than refused and
fixed, and a restore can make a device disagree about a root written after the backup.

| Finding | Severity | Where it is closed |
| --- | --- | --- |
| H1: a disagreeing writer's root leaves every device disagreeing for ever | Breaks | §4.11 "Posts", "When they disagree": a root written by a disagreeing device has `posts` and `seen` null, so every device has `D` none there and all agree again; older posts then need their audience set again (closed, never wider). Fixture "A disagreement clears" (`keys/posts.json`). |
| H2: §4.6's conflict rebuild takes a winner that may not count | Breaks | §4.6 "What the server refuses": rebuilt from the winner only if it counts; otherwise restate to `P` based on it and show the person's change to make again. Fixture "A conflict rebuilt from a winner that doesn't count". D-328 amended. |
| H3: "No authority" said "wins the ordinary merge" | Will not build | §4.11 "Posts": "greatest" is defined once as root number first, then the ordinary merge; "No authority" uses the post's greatest visibility op of all. |
| H4: test 5 refuses reset roots and pre-E4 roots | Will not build | Test 5 removed. `D_i` is none, with nothing checked, when `posts` is null (setup, reset, a root rotated before E4, a disagreeing writer's root). §4.8 `key.carry` row, §4.9, §4.11. |
| H5: the server's `based_on` decider for a post with no `auth` | Will not build | §4.6: or the `post.create` while none of the post's ops carries `auth` (from before E4). D-328 amended. |
| H6: a restored server can defeat both candidates | Weakens | The candidates are gone; §4.11 "A restored server" states the limit: a root in the backup checks as before; one written after the backup may make a device that first checks it on the restored server disagree, never agree to another list. |
| H7: the writer must use only applied, synced ops | Weakens | §4.11 "Writing it": applied ops synced through `seen`, never the outbox; the root is pushed before its own pending ops, which are redone under the new root. |
| H8: test 5 lets a busy account hold up a sign-out | Weakens | Test 5 removed; §4.11's four tests are back and the starvation claim is whole again ("never starved by additions, audience changes or posts"); §8.2; `keys/races.json`; a65. D-332 amended. |
| H9: the 65 535-entry limit against a u32be-counted list | Wording | §4.9: the fingerprint is a `refs` list counted by u32be (up to 2³² − 1 entries); the 65 535 limit is for `ls` lists and `lp` inputs. |

Bytes changed relative to round 6: `root-carry` gains u64be(seen, 0 if null) after lp(posts);
`seen` is now authenticated and read by devices; `posts` and `seen` are null together (also at
a disagreeing writer's root). `posts_id` is unchanged.

**What remains** (§4.11 "Posts", "What remains"; §1.3 step 5): what the writer had synced when
it wrote the root counts, as with the carry; a device not yet shown the rotation still counts
old-root ops; an honest change made in the seconds before a root is dropped and listed; the
operator can make a device disagree (adding, withholding or, after a restore, renumbering ops),
which only closes: that device's edits make posts private, and a root it writes leaves every
older post without authority until the person sets it again.

Commits: `c33f0aa8` (ENCRYPTION), and the decisions, triage and status commit.

**Status: Revised (E0c round 7, D-338), awaiting a short re-review.**

### Stage 2 signed off again (orchestrator, 2026-11-17)

D-338 (the post fingerprint, round 7) was re-reviewed by Astra (no findings) and Hydrogen (one
wording point: §4.6's rebuild when the winner does not count merged the edit case and the
visibility-only case; the orchestrator split it, so a push holding only the person's own
visibility change writes nothing and the change is shown to redo). Hydrogen confirmed: the
operator cannot make a device accept another list; honest devices converge; `seq <= seen` is
deterministic, with the restore limit stated; nothing about posts can hold up a sign-out; the
bytes of `posts_id` and `root-carry` are unambiguous. Stage 2 is signed off; it is built in E4.

## Stage 3 draft (E0d, 2026-11-29, claude-opus-5.5)

Written on "Direction for stage 3" above, after stage 2's text was brought onto
`t3/revisit-lane-e` (bc85e1a0, as signed off at f57633e3). All of stage 3's rules are now in
ENCRYPTION §4.4; §4.11's space half and §5.5 point there. Decisions D-470 to D-478; open points
§13 26 to 31; owner questions Q55 to Q57. Revised in revision 2 (provisional review, below) and
revision 3 (Hydrogen review, 2026-12-01, below).

| Direction point | Where | Decision |
| --- | --- | --- |
| Link or ask | §4.4 Link or ask (L1 to L4, the ask and its texts) | D-470 |
| Own epochs only once applied; the loser follows the winner and redoes its change | §4.4 Own epochs | D-471 |
| Checkpoints per (scope, device), carried, no `gen`, Forget | §4.4 Checkpoints, §4.8, §4.9, §4.11 carry test 4 | D-472 |
| A signature counts at or above the floor and the newest verified revoking root; DM holders | §4.4 Holders and counting signatures | D-473 |
| A keyless joiner always in `members` | §4.4 successor table, rules 3 and 4, §5.5 step 2 | D-474 |
| Older epochs for reading | §4.4 Older epochs | D-473 |

Where the draft departs from or adds to the direction, and why:

- **Linking needs the account to hold every epoch on the path** (L1). This replaces round 3's
  "checkpoints newer than the latest join, in the server's order": a leave and a rejoin can't
  link, so the device asks without comparing a checkpoint with a join, and no rule reads the
  server's log order.
- **A path may cross epochs whose keys the device doesn't hold.** `after`, `members`, `grants`
  and signatures are readable without the key, so a device offline across several epochs links
  through them; it accepts each one it holds.
- **The revoking-root condition is sticky.** *(Superseded in revision 2, below: reading stays sticky, authority does not.)* Taken strictly, "at or above the signer's newest
  revoking root" would void genuine older links (a successor B signed before a later sign-out)
  for a device that learns of the sign-out first. A record that counted on a device keeps
  counting there; the condition applies to what it evaluates afterwards. Devices can then
  disagree about who holds an epoch, only ever leaving an account out, which that account's
  devices report ("Left out"). A device stuck on such a link moves on by its own account's
  checkpoint (L2) when another device of the account accepted further, else it asks.
- **L2 needs no signature to count.** The account's own MAC under its root vouches for the epoch,
  so a device can follow a sibling that accepted it when the signatures in between no longer
  count on it.
- **Successors for a leave or a revoking change are eager** (any holder, after the random wait,
  at the latest before its next write), not only lazy: lazily, a device writing offline before it
  syncs seals for a removed member (point 26).
- **"Give keys"** (Q55) is the one repair for a present member left without the current epoch;
  no device re-adds anyone itself, because it can't tell a writer who didn't count a grant from
  one who saw a removal it hasn't.
- **Files**: a message resealed after an epoch change gets a new attachment and file key (point
  31), since the first attachment was already delivered to the old epoch's holders.
- **The carry admits checkpoints** by amending stage 2's server carry test 4 (D-324): a ref may
  be an applied `key.sealed` under the previous root, or carried by its carry. Stage 2 already
  said checkpoints "may be named"; its test did not allow it.
- **`seal3` on the account** from its first checkpoint, so a stage 2 build can't rotate a root
  with a carry that drops checkpoints (D-476).
- **Internal spaces** keep open point 5's default; what is new is that pre-guest messages stay
  under `P` and so out of a guest's reach until stage 4 (Q56).

What the reviewers should attack first: the sticky rule and the disagreements it allows (can
two honest devices' different holder sets ever widen, rather than only leave someone out?);
L2 without signatures (can a checkpoint carried across a root change bring a device onto a chain
a signed-out device made before the change?); the carry admitting `key.sealed` (the digest, the
revoked-device exclusion, and a carry chain across several roots); and the eager successors
racing a `join` (does "redo only if still due" always terminate and never drop a joiner?).

## Stage 3 revision 2 (E0d r2, 2026-11-30, claude-opus-5.5)

Answers the provisional review `e0d-kimi.md` (1 high, 3 medium, 1 low; not signed off).
Superseded by Stage 3 revision 3 below (Hydrogen reviewed 2026-12-01; Opus + Astra review next).

| Finding | Disposition | Where | Decision |
| --- | --- | --- | --- |
| 1 (high) A grant signed by a since-revoked root, counted before the revocation was verified, made its recipient a holder that carried into the next epoch's recipients | Accepted as stated, and widened: the same hole existed through a successor the old key signed (E2′ listing C) and through an honest writer that listed C while misled. Two authorities: reading stays sticky (an accepted epoch stays readable and the head); every authority use (L1, `members` and wraps of a successor, grants, what is due, Left out, an ask's signer) recomputes holders from what the device has verified now. Suspect signatures (below the signer's newest verified revoking root, or a reset shown) never count; holders are computed along the chain from the anchor, a step whose signature turned suspect keeping only the holders before it, joiners only through a step that still counts; the floor is the highest over every verifying wrap; a tainted head makes a `revoke` successor due and stops sealing under it. The invariant "access only narrows across a revocation" with a six-step proof sketch. Cost (honest accounts the signed-out key made holders are left out) is point 32 and Q59 | ENCRYPTION §4.4 (successor table, Holders and counting signatures, Two authorities, the invariant, rules 2 and 3, Older epochs, Left out, What is left, vectors), §4.7 floor, §12, §13 point 32; OPEN_QUESTIONS Q59 | D-473 (revised), D-474 |
| 2 (medium) A losing `leave` redone over a winning rejoin; a `leave` in flight applied after a rejoin | Accepted with the review's server check. A `join` is the person's intent and stands; a `leave` or `revoke` is a state, recomputed on the winner from the successor table, never redone from memory, so a rejoin cancels it. The server refuses (`conflict`) a `leave` that leaves out no account absent now; the stronger "every omitted holder absent" was rejected because a writer that, by D-473 r2, does not count a present account's holding would then never get its `leave` applied. The residual (a stale `leave` that also excludes an absent account is applied and leaves a rejoined account out) is closed by the inviting device's standing choice (rule 1), which grants the new epoch; a termination argument added | ENCRYPTION §4.4 (Own epochs, rule 1, What the server refuses, vectors), §4.8 `key.space_epoch`, §5.5 step 4 | D-471 (revised) |
| 3 (medium) The carry admitted `key.sealed` refs in §4.11 only; §4.8 and §8.2 still refused them, and the digest of an op with no `auth` was undefined | Accepted as suggested, with `auth: null`. §4.11 test 4 is now the one statement (a `key.sealed` of a device no root since the last reset revokes, one per (scope, device), under the previous root by its `root` or named by the previous carry with its digest; the server checks the revoked device and the one-per-pair rule from plain fields); §4.8's row and §8.2 refer to it; §4.9 says `auth` is always present, null when the op has none; stage 2's `carry.json` "non-audience op" case excludes `key.sealed` | ENCRYPTION §4.8 `key.carry`, §4.9 record digest, §4.11 test 4, §8.2, §4.4 and §11.2 vectors | D-472 (revised) |
| 4 (medium) Two signed successors, no checkpoint: D-246/D-255 still chose the lower kid, stage 3 asked | Accepted. One rule in §4.4 "Two successors of one epoch" (keep the head, seal under neither, report, ask offering both; a device already on one branch stays and reports); only the account's own counting checkpoint or the person picks; a later epoch built on a branch picks nothing, since the key that signed a fork can sign its continuation. Amendment notes on D-246 and D-255 withdraw the lower-kid rule | ENCRYPTION §4.4 (new paragraph, vectors) | D-470 (revised), D-246, D-255 |
| 5 (low) An epoch wrap's exchange key: "one of its exchange keys" (§4.8) against "the current one" (§4.4), and no rule for a receiving device | Accepted. Stated once in §4.4 "Which exchange key a wrap goes to": the recipient's current applied root's exchange key, else `stale_key`, for epochs and account-addressed grants alike (§4.8's two rows now say so). A receiving device never refuses or ignores a record for another account's wrap (it can't tell whose view is stale); every wrap sets the recipient's floor, so an older key only narrows, and one below the recipient's verified revoking root makes a `revoke` due | ENCRYPTION §4.4 (new paragraph, refusals, vectors), §4.8 `key.space_epoch`, `key.space_grant` | D-474 (revised) |

Also in revision 2: D-342's row brought onto this branch from the integration branch (cited by
§4.9 and §13 point 7); stage 2's section markers now say signed off, as the status table does.
D-320, cited in §4.11 as "D-320's rule", has no row on either branch (left for the orchestrator).

What the reviewers should attack first in revision 2:

1. **The holder recursion of finding 1.** Is H well defined and computable on every device from
   records it can hold (along the chain from the anchor, one step behind a suspect anchor)? Can
   the joiner rule (an account the epoch before lists nowhere) be used by the operator, by
   withholding a grant, to bring back an account a suspect signature made a holder, beyond the
   stated case of a writer misled before it verified the change?
2. **The proof sketch.** Is every authority use really monotone in H (L1, rules 2 and 3, due,
   Left out, a tainted head), and does anything still read a stored earlier evaluation?
3. **The cost.** How often an honest account is left out after a sign-out (Q59), and whether a
   tainted head that stops sealing can be used to stall a chat (a false reset shown).
4. **The `leave` check.** Can "at least one account left out is absent" still let a stale
   `leave` drop a rejoined account where the inviting device's standing choice (rule 1) doesn't
   repair it (an invitation from a device that is then lost)?
5. **The fork rule.** A device already on one branch stays there: can a signed-out key use that
   to keep a device sealing on a branch it made, past the freshness limit already stated?

## Stage 3 revision 3 (E0d r3, 2026-12-01, Gemini 4 Hydrogen)

Answers the independent review `F:\DunBuild\revisit-scratch\reviews\e0d-hydrogen.md` (1 blocker,
6 high, 4 medium, 1 low; docs only, no Rust/TS/Kotlin/fixture changes). **Ready for Opus + Astra
review.**

| Finding | Disposition | Where | Decision |
| --- | --- | --- | --- |
| 1 (blocker) L2/Ask anchor drops own account across leave-rejoin & collapses epoch-1 suspect anchor to `{this account}` | Accepted. L2, L3, L4 and Ask each establish the device's current anchor (keeping `this account`). Epoch-1 anchors (`after: null`) use base `{this account} ∪ anchor.members`; later anchors (`after != null`) with suspect signature and missing `p` repair `p` and refuse accepting or writing successors rather than collapsing blindly to `{this account}` | ENCRYPTION §4.4 (Holders, L2–L4/Ask, Proof sketch step 3, `space_due.json` `epoch1_suspect_anchor` / `missing_p_suspect_anchor` / `leave_rejoin_l2`) | D-470, D-473 (r3) |
| 2 (high) L2/Forget 1-hop `p.members` launders suspect `E2'` / `G` into `E4`; non-owner internal guest DoS via false `reset`; invariant proof step 3 & grant assumption | Accepted. L2/Ask anchor recursion traces backward along held `after` predecessors in `K` using full `H(p)` rather than 1-hop `p.members`. Unaccepted `reset` of another account never taints a head or halts sealing where this account cannot write a `revoke` successor (internal-space non-owner guests / shared-space guests). Invariant states grants held fixed and proof step 3 uses `"no longer counts on p"` | ENCRYPTION §4.4 (successor table `revoke`, Holders, Tainted head / halted writes, Invariant & proof step 3, `space_due.json` `misled_writer` / `internal_false_reset`) | D-473 (r3) |
| 3 (high) Internal-space ordering (`channel.set_permission` vs `start`), D-454 guest `let_in_at`/channel-override `history`, shared-space guests omitted from `members`, and guest `revoke` permission error (`perms.rs:374`) | Accepted. Defined space **participants** (owner, `space_member.is_present`, or active guest with `channel_permission` account `view` override / `scope_access`, internal + shared). Aligned §4.4, §4.5, §4.8, §5.5, §5.6, §9.2, `due/*.json`, `a36`/`a42`/`a53b`, and §13 points 27–28 with participants and D-454 (`let_in_at` vs channel-override `history`, `start` after `channel.set_permission` + `keys::due` recovery, guest exemption from authoring `key.space_epoch` / account-addressed `key.space_grant`) | ENCRYPTION §4.4, §4.5, §4.8, §5.5, §5.6, §9.2, §11.2–§11.3, §13 points 27–28 | D-474, D-477 (r3) |
| 4 (high) Sealing/pushing continues when `leave` or non-tainted `revoke` is due, and catch-up Step 4 pushes stale outbox ops before Step 5 due successors | Accepted. Any due `leave` or `revoke` successor halts new sealing (`pending_seal` for messages, edits, attachments) and holds space outbox pushes until applied; epoch-writing holders skip the 0–30 s random wait when writes wait (`Epochs go alone`); Catch-up writes due `leave`/`revoke` successors (step 4) before resealing/pushing held or `stale_key` outbox ops (step 5) | ENCRYPTION §4.4 (successor table, halting writes rule, Catching up, `space_due.json`, `space_catchup.json`), §4.8 `Epochs go alone`, §5.5 step 4, §5.6 step 4 | D-474, D-475 (r3) |
| 5 (high) L2/Ask newcomers cannot read earlier `after`-chain epochs when signer rotated/left, and accepted `reset` leaves entitled epochs unwrapped by `rule 3` | Accepted. Devices open any older live epoch `x` on `head`'s `after` chain (`kid(opened SK_x) == x_next.after`) wrapped to them (`x.grants` or entitled `key.space_grant`). `rule 3` and §5.9 step 4 treat an entitled epoch whose newest wrap addresses a pre-`reset` key as having no usable wrap once the `reset` is accepted | ENCRYPTION §4.4 (`rule 3`, Older epochs), §5.9 step 4 | D-473, D-474 (r3) |
| 6 (medium) `CK(A, s, m)` not rotated on non-`leave`/`revoke` omissions/wrap-root bumps, obsolete `to = key:<kid>` wrapping, unentitled older-epoch `to = key:<kid>` bypass, missing `card:<space>` `stale_key` / `to = account:...` ban | Accepted. `CK(A, s, m+1)` rotates on every own root change and whenever any successor omits a holder of `CK`'s wrapped epoch or raises a wrap root regardless of `reason`; devices hold space cards and root-rotated `CK` wraps while `leave`/`revoke` is due. §4.8 and §8.2 require `to = key:<kid>` to be the current live epoch (`stale_key`), require all accounts in `to`'s epoch to be entitled to `kid` when `kid` is an older epoch, forbid `card:<space>` to `account:...`, and enforce current `card:<space>` (`stale_key`) on both `key.space_grant` and space `card.set` | ENCRYPTION §4.4 (Space card keys, What the server refuses), §4.5 Space cards, §4.8 `card.set`/`key.space_grant`, §8.2, §11.2 `cards.json`/`due/*.json` | D-474, D-327 (r3) |
| 7 (high) DM auto-`start` / `L4` auto-accept on suspect `E1`, and `space.leave` in DMs contradicting "no leaves" | Accepted. DM pending `start` exists only on the device that initiated `POST /spaces {kind: "dm"}` or explicitly confirmed sealing a plain DM (other side waits and asks); `L4` requires non-suspect signature (`e ≥ rev_B`); DM holders cut to `{A, B} ∩ participants` on successors so `space.leave` triggers a `leave` successor naming only the remaining present account | ENCRYPTION §4.4 (Keys/epochs, Holders, L4, Ask, DMs, refusals, `space_ask.json`), §4.8 `key.space_epoch`, §5.1 step 6, §9.2 | D-470, D-473 (r3) |
| 8 (medium) Ancestor fork where a branch turned suspect skips fork rule, already-branched device keeps sealing, Catch-up Step 2 misses ancestor forks, `L2` branch ambiguity | Accepted. Fork rule triggers on any two verifying live successors of `head` or any ancestor on its chain (even if one turned suspect), halts sealing on either branch until resolved (even if `head` is already on one), Catch-up step 2 scans all live epochs branching from any ancestor on the chain, and `L2` picks a branch only while the device has no head on either branch (conflict otherwise) | ENCRYPTION §4.4 (Two successors, Checkpoints, Catching up step 2, `space_link.json` `revoked_fork`/`fork_no_checkpoint`) | D-470 (r3) |
| 9 (medium) `key.sealed` HLC last-writer-wins skew, `null` shadow ordering, missing current-root `stale_key`, no `keys::due` re-checkpoint, `key.carry` skipped when account has only `key.sealed` | Accepted. Log reduction filters counting `key.sealed` ops first, reduces per `(scope, device)` to single greatest by `(root_epoch, op.hlc, op.id)`, and ignores `(scope, device)` if winner is `null` (`Forget`). §4.8/§4.4 require `key.sealed.root` = current applied root (`stale_key` otherwise); `keys::due` re-checkpoints accepted `head` under current root if missing; §4.8 requires `key.carry` when account has any `key.audience` OR any `key.sealed` | ENCRYPTION §4.4 (Checkpoints, Forget, refusals, `space_checkpoint.json`, `keys/carry.json`), §4.8 (`key.carry`, `key.sealed`, Who writes what), §4.11 | D-472, D-476 (r3) |
| 10 (medium) `rule 1` granting earlier `leave` epoch to no-`history` joiner leaks prior epoch, `Own epochs` missing non-participant `members` conflict, `"Give keys"` lost across restarts/concurrent epochs | Accepted. `rule 1` grants a later-applied successor only when the invitation had `history` (without `history`, write a `join` successor on top of the winner); `Own epochs` lists `members` naming a non-participant among `conflict` causes; `"Give keys"` (`rule 5`) persists locally across restarts and concurrent epochs until the recipient holds the current epoch or leaves | ENCRYPTION §4.4 (Own epochs, rule 1, rule 5, Left out, `space_race.json` `rejoin_in_flight_two`, `space_due.json`), §4.8 `key.space_epoch`, §5.5 step 4 | D-471, D-474 (r3) |
| 11 (low) Unaccepted `reset`/chain break wrap rule in §4.4 conflicted with §4.7 and `revoked_grant_reset` | Accepted. Aligned §4.4 (`Keys and epochs`, `Which exchange key a wrap goes to`, refusals) with §4.7: an account with an unaccepted `reset` or broken chain has no verified current exchange key (listed in `members`, omitted from `grants`, served via `rule 3` once accepted). Split `revoked_grant_reset` before vs after acceptance | ENCRYPTION §4.4, `space_due.json` `revoked_grant_reset` | D-474 (r3) |
| 12 (low) §4.8 shape checks, `reset` Ask warning, `message.edit` attachment AD on `stale_key`, `Seal now` keyless `members`, §12 summary | Accepted. Tightened §4.8 shape rules for `key.space_epoch` (`reason == "start"` iff `after == null`, `covers` iff `history` with `0 ≤ from ≤ until < 2⁵³`, sorted unique `members`, 26-char `at`, 22-char `kid`, 86-char `sig.s`) and `key.space_grant` (`sig` iff `to = account:...`, 86-char `sig.s`, 26-char `at`, `c` 167 vs 80 chars). Extended Ask warning to shown `reset` (`e < rev_x`); noted queued `message.edit` `attachments` AD reseal on `stale_key`; clarified §9.2 `Seal now` omits keyless participants from `start.members` until `"Give keys"` (D-479); updated §12 | ENCRYPTION §4.4 (Ask, Files), §4.8, §9.2, §12 | D-470, D-474, D-478 (r3) |
| Renumbering & doc hygiene | Lane E's collided `D-260` (sealed member profile parts; Lane A owns `D-260`) renumbered to `D-486` (reserved in `NUMBERS.md`) across `DECISIONS.md`, `ENCRYPTION.md`, and `OPEN_QUESTIONS.md` (`crates/chorus-core/src/seal/classes.rs` comments still cite `D-260`, left untouched in docs-only pass). Confirmed `D-320` belongs on unmerged branch `t3/stage1-concurrency-crash-fixes` (no row on `t3/revisit-lane-e`) | DECISIONS, ENCRYPTION §2.2/§4.11/§12, OPEN_QUESTIONS Q44 | D-486 |

What Opus and Astra should attack first in revision 3:

1. **Held `after`-chain anchor recursion and missing-`p` repair (Findings 1–2):** If a device starts by L2/Ask on `E3` and an earlier predecessor on its held `after` chain has a missing predecessor `p` plus a suspect signature, repairing `p` before deciding holders blocks acceptance safely; can an adversarial server still craft an alternating suspect/non-suspect `after` chain or withhold `p` indefinitely to stall or widen beyond the missing-epoch availability failure?
2. **Participant definition, guest write exemptions, and halted writes (Findings 3–4):** Non-owner internal-space guests and shared-space guests are exempt from authoring `key.space_epoch`, yet any due `leave` or verified `revoke` halts new sealing (`pending_seal`) on all participants until an epoch-writing holder applies the successor (while an *unaccepted reset* never halts a guest). Is that boundary clean, and do D-454's `let_in_at` / channel-override `history` rules align cleanly with `key.space_grant` and Q54 (`min(member_floor, let_in_at)`)?
3. **`to = key:<kid>` current-live target and `CK(A, s, m+1)` rotation triggers (Finding 6):** Requiring `to = key:<target_kid>` to name the space's current live epoch (`stale_key` otherwise) and verifying every account in `target_kid` is entitled to `kid` prevents smuggling older epochs through a later live epoch; can a concurrent own root rotation + space successor violate `"never wrap CK(A, s, m+1) under an epoch with a due revoke"`, or miss any omitted-holder transition?
4. **Ancestor fork detection and DM starter-only `L4` (Findings 7–8):** Scanning all live epochs branching from `h` or any ancestor on the chain in Catch-up step 2 catches ancestor forks, and stopping sealing on both branches prevents continuing on an unverified branch; when both DM peers simultaneously initiate `POST /spaces {kind: "dm"}` (or confirm sealing an existing DM), verify `L4` (`not suspect`) converges cleanly to the server's epoch-1 winner without opening a forged pre-reset epoch.
5. **Checkpoint log reduction `(root_epoch, op.hlc, op.id)` and `key.carry` requirement (Finding 9):** Since filtering counting `key.sealed` ops happens *before* reducing per `(scope, device)` and null winners after `Forget` drop the `(scope, device)` entry rather than falling back to an older checkpoint, check whether a stale-root checkpoint + `keys::due` re-checkpointing preserves monotonicity across `reset` and carry drops.
6. **Concurrent `join` without `history` vs `leave` (`rule 1` + `rejoin_in_flight_two`) and `Seal now` (Findings 10, 12):** Writing a `join` successor on top instead of granting `D1`'s `leave` epoch closes pre-rejoin leaks when invited without `history`, and allowing `members` on `key.space_epoch` to narrow (`Seal now` omitting keyless participants) avoids server `conflict`; check termination if multiple members repeatedly race `leave` and `join` without `history`.


## E0d r3 Opus review (revision 4, 2026-12-04, claude-opus-5.5)

Answers `F:\DunBuild\revisit-scratch\reviews\e0d-r3-opus.md` (1 blocker, 2 high, 3 medium, 4 low,
nits; "not sign off") with the owner's answers of 2026-12-04 (D-490, D-491, D-492). Docs only: no
Rust, TypeScript, Kotlin or fixture changes; no build or verify run (lane B's E1 code on this
branch waits for a shared gate). **Ready for re-review.**

| Finding | Change | Fix taken | Commit |
| --- | --- | --- | --- |
| A (blocker) honest sign-out drops every joiner after epoch 1 | Owner's option (a), D-490: per-device **sign-out marks** `h0(B, r)`: a device links what it holds, then marks the furthest epoch among its head and its account's checkpoints; B's old-root signatures on records the mark covers keep counting, grants of the marked epoch do not (D-483). No head: the furthest recorded mark in the account's checkpoints, else their furthest epoch, else the anchor. Carry-proof field: `key.sealed.marks` under the `sealed` MAC. Invariant and proof step 1 restated over marks recorded once. Vectors `signout_keeps_earlier_joiners`, `signout_drops_current_grant`, `signout_mark_from_checkpoint`, `signout_mark_withheld_record`; `revoked_fork` rewritten (accepted-before-verify keeps counting: freshness) | Review's (a), with one refinement: the mark is taken after linking what the device already holds, so a device offline across the sign-out keeps what an honest server applied before B's new root (the operator controls order anyway) | b10c1660 |
| B (high) permanent missing-`p` halt; pre-join records' delivery unspecified | §4.4 Delivery and §4.8: every live epoch and account-addressed grant delivered in full to every current participant; line 1214's claim rewritten. The halt's exit: after a full sync, the ask re-anchors with a person-vouched base. A record before the anchor signed under a pre-reset root the device never held is vouched by the anchor (bounded by what the anchor lists). Vectors `missing_p_permanent_reanchor_by_ask`, `reset_before_newcomer_vouched` | Review's smallest fix, plus the pre-reset vouching rule for the reset case the review named | b10c1660 |
| H (low) internal guest after a false owner `reset` | Ask text: the reset warning is the recovery path; pushes refused `stale_key` until opened; `internal_false_reset` extended to E3 by ask | Review's fix | b10c1660 |
| C (high) fork freeze has no exit, fires on restores, revoked-key DoS | Halt only when both branches count or the device's own does not; a suspect other branch goes to Sync issues only. `fork_choice(f)` recorded at the ask (or an L2 pick) ends the halt for good; Forget clears choices. Catch-up step 3 points to the rule. Vectors `fork_restore_honest`, `fork_suspect_other_branch_no_halt`; `revoked_fork` and `fork_no_checkpoint` updated | Review's smallest fix | 2430f17c |
| D (medium) a carry's root change undoes Forget | Reduce first among MAC-verifying checkpoints, then require the winner to count; a null or non-counting winner leaves the entry inactive; the carry names only a counting non-null winner (§4.4, §4.8, §4.11); `keys::due` rewrites a null checkpoint under the current root. Vector `forget_races_root_carry` | Review's smallest fix | 47e4e5d2 |
| E (medium) rule 3's reset clause lets a non-counting wrap drive a key write | Rule 3 serves only accounts in H(m); "holding it from before a reset" removed; proof step 5 unchanged; What is left says accepting a reset re-grants all held history. Vector `reset_regrant_ignores_suspect_wrap` | Simpler than the review's wording: "in H(m)" already means the wrap counted | 656551b9 |
| J (low) key-addressed smuggling checked only at write | Server refuses (`forbidden`) an account-addressed grant of T to Y while an applied key-addressed grant under T wraps an epoch Y is not entitled to (§4.4 refusals, §4.8). Vector `regrant_key_smuggle_refused` | Review's first option | 656551b9 |
| K (low) epoch ↔ D-454 entitlement | §4.4 **Entitlement**: by applied time against the floor; a guest's earliest `let_in_at`; any override with `history` gives all; the epoch in force at the floor is not entitled. The window before a `join` applies is accepted and documented (r3 behaviour, not a change). `join` row: `view` for an account not already a participant. Vector `entitlement_by_applied_time` | Review's "accept and document" option for the window | 656551b9 |
| F (medium) DM start lost with its device; existing DMs frozen | D-491: existing plain DMs seal automatically (devices that knew them plain, either side; the first epoch 1 applied wins, the loser takes it by L4: refuse, don't merge); a new DM's pending start belongs to the creating account (`space.create` author) on any of its devices; `existing_dm` defined (no creator). L4 rewritten; Hydrogen 7 kept for new DMs. §5.1 step 6, §9.2. Vectors `dm_start_creator_device_lost`, `dm_existing_plain_autoseal`, `dm_existing_dm_call` | Owner's answer | 480cb293 |
| G (medium) shared-space guests make holders | D-492: `members` entries `[account id, role]`; server checks role; in shared spaces only `member`-tagged signatures count; guests' whole-space key stated in §1.1, §1.3 and §4.4 What is left beside D-477; `space-epoch` signature covers roles. Vector `shared_guest_grant_not_counted` | Owner's answer (the review's second option) | 1c47d5b1 |
| L (low) guest waits silently on an offline writer | Header "Waiting for @owner / a member to update this chat's keys" while a successor it can't write is due. Vector `guest_waits_for_writer`. This surfaces an existing wait; behaviour is unchanged | Review's fix | 12fa1d08 |
| M (low) cross-branch citations | §4.4's header names D-454, Q54 and `ACCESS.md` §2.7/§4.4 as access-lane dependencies not on this branch, like D-320; also in the r4 report | Review's fix | 12fa1d08 |
| Nits | D-327's stage 3 note bracketed as a draft E5 lifts; internal pending writes released under `P` if `view` is removed before `start` (vector `internal_view_removed_before_start`); the traceback treats a non-verifying predecessor as missing (b10c1660); L4 reads `rev_B` rather than the marks; `classes.rs` D-260 citations stay deferred to lane B E1 fix-r8 | Review's | 12fa1d08 |

No new open questions: every user-visible change is one of the owner's three answers or a fix of a
defect the review named (the fork exit, the missing-predecessor exit, the waiting header). Records:
D-490, D-491, D-492 added; D-470, D-472, D-473, D-474, D-477 and D-327 carry r4 notes.

What the re-review should attack first:

1. **Marks (D-490).** Linking before marking, the no-head fallbacks (recorded mark, furthest
   checkpoint, anchor), and whether `marks` on a null checkpoint survive root changes through
   `keys::due`. Can a dishonest server use the account-checkpoint fallback to widen beyond the
   stated freshness limit?
2. **Pre-reset vouching.** Is "a record strictly before the anchor, under a pre-reset root the
   device never held, verifies as vouched" bounded by what the anchor lists in every case,
   including grants of earlier epochs that keep an account from being a joiner?
3. **Forks.** The halt condition by what counts now, and `fork_choice` with a third successor.
4. **DMs (D-491).** "Knew it as a plain chat" as a device-local fact, the race between both
   sides, and L4 for an `existing_dm` caller.
5. **Roles (D-492).** The role of a holder that only a grant made (it takes the role of the
   newest epoch that lists it; none makes it a guest), and Give keys recipients writing a
   successor before any epoch lists them.

## E0d r4 Astra review

Revision 5 answers the review of d096e6f0 on 2026-12-04. The design replaces ancestry-based
sign-out coverage, pre-reset traceback and role inheritance. Space authorities now name the
specific record and admission they accept. A separate account register survives Forget.
A person can vouch for the roster shown at a new anchor. New historical grants still require
their own evidence. E0d remains open pending two independent reviews before E5.

| R4 finding | Revision 5 rule and proposed E5 check | Design commits |
| --- | --- | --- |
| High 1 · Late grant of an ancestor | Freeze exact previously validated references. With the same E40 head, a grant of E2 received before the freeze can qualify for regrant, while one first delivered afterwards cannot. B's grant of E40 is excluded in both cases. | `427b2b2c` |
| High 2 · Forget and device turnover | Carry the account's restrictive register independently of device heads, including null heads and revocation of its writer. Intersect differing permissions for the same revocation. A checkpoint binds the register version it used. Exercise a racing carry and an incomparable branch. | `427b2b2c`, `bcb3bc4c` |
| High 3 · Pre-reset authority | L2 imports the precise current roster and its authenticated evidence. Ask shows the roster, roles and signer. Neither anchor establishes historical grant rights. Test conflicting historical rosters under identical kids, a missing old signer and a rejected grant in a checkpoint proof. | `427b2b2c`, `bcb3bc4c` |
| High 4 · Revoked fork sibling | From an undecided parent follow the sole counting child. A stored choice covers every sibling at that parent. Test a third child, later loss of authority and restart. | `9b60503b`, `bcb3bc4c` |
| High 5 · Rewrap cancels retirement | Any observed wrap of the secret to a retired key keeps it retired. Adopt a fresh secret before releasing writes. For each historical regrant require its own valid holder, original wrap evidence and entitlement. Test old and new wraps in both sync orders. | `775df7d0` |
| High 6 · New DM misclassified as plain | Persist positive local evidence of an established plain chat. First sync with the peer key pending, restart and verification still lead to Ask for the non-creator. The established plain DM auto-start race retains L4. | `9b60503b` |
| High 7 · Role inherited across membership | Bind the holder's role, admission source and membership term, plus the writer's term on each signature. A demotion retires the term even when view survives. Test role changes, a grant-only member, an old-term grant delivered after rejoin, and a non-counting promotion. | `427b2b2c`, `e2456f89`, `bcb3bc4c` |
| High 8 · D-454 floor reversed | Take the earliest currently applicable floor. A guest who joins keeps G; a member who leaves loses J and keeps only their active view override at G. Check equality, last-override removal and override history. | `775df7d0`, `2bbacd80` |
| Medium · Mark capacity | Content-addressed pages bind all permissions, including empty ones, through fixed-size pointers. Test 1,025 and 2,049 boundaries, a single set exceeding 256 KiB, partial upload, corrupt pages and a checkpoint whose required register is missing. | `427b2b2c`, `bcb3bc4c` |
| Medium J · Nested older keys | Check all reachable older space epochs at recipient and edge application in a serialized transaction. Exercise T → M → O in both write orders, including a history range straddling the floor. | `775df7d0`, `2bbacd80` |
| Clarification H · Reset and successor in one sync | Apply the raw shown-reset test before automatic linking in either order. A non-writing guest keeps the old head for reading; the new step requires the warned Ask. | `427b2b2c`, `bcb3bc4c` |

The proposed cases are in ENCRYPTION §4.4. The wire records, MACs and signatures are in
§§4.8–4.9. Re-review should independently check register publication against root rotation
and Forget, the distinction between a vouched current row and a historical regrant, and role
loss followed by rejoin under the same signing root. D-454/Q54 are on the access lane.
No new Q or decision number. The bounded-page capacity rule and register carry are stage 3
extensions. E1 code and executable fixtures were outside this docs-only revision.

## E0d r5 Opus review

Opus reviewed a683b732 and withheld sign-off. R6 addresses the two High findings, Medium B–F
and Low L1–L4. The cases below are proposed E5 fixtures in ENCRYPTION §4.4. No implementation
or executable fixtures are part of this revision.

| Finding | R6 change and review case | Commits |
| --- | --- | --- |
| A · paginated sign-out | Journal the observed cutoff and prefix digest, finish the space sync, union compatible own-device observations, intersect only at a verified fork. Replay E37 → E40 with B's E38 grant arriving after r; test a missing B-signed step, a backdated repair page and both publication orders. | `b8f22827`, `06e83271` |
| B2 · guest alone sees rotation due | The guest publishes exact public refs. A writer checks them and rotates or signs its current head. The guest's person can accept disputed earlier admissions for sealing only. Positive retired-key exposure still requires a fresh secret; the member can explicitly replace it. Test silence, disagreement, replay and the guest-only refused wrap. | `a1ecfaf6`, `06e83271` |
| B · permanent retirement veto | Resolve the membership-ending op to its exact interval and recheck on complete sync. On own-device sign-out rebuild from surviving local journals. Test a false leave, D3's empty cut and forged term ends. | `25310071` |
| C · forced Ask promotion | Display known guest and blocked promotion; a counting fresh member admission must support the new role/term. Repeat with first join, forged self-promotion and a genuine admission. | `a1ecfaf6` |
| D · unbounded data and rewrites | Content-addressed AVL nodes, checkpoint re-anchoring with exact live dependencies, fail-closed compaction and SPEC §9 budgets. Test 16,384 rows, a rebalancing delete, combined cold import cap and Ask at overflow. | `3acefa82`, `06e83271` |
| E · stale rules | Define rotation from H and qualifying wraps. Remove the Ask-signer history route, restore the fixed-input narrowing invariant and the never-member guest grant vector; update §13 point 32 and the §11.1 E5 gate. | `b8ba68a5` |
| F · stage 2 liveness | D-493 explicitly extends test 4 at E5. A named applied register may be superseded, and an omission cannot block a root. Clients repair before using dependent authority. Test V+1 between batch construction and application, and first-register omission. | `bab134d5`, `06e83271` |
| L1–L3 · wraps, waits, forks | Outsider grants affect neither floors nor exposure. After a full unsuccessful repair offer the incomplete-keys Ask or fresh member evidence. When a stored choice loses authority, show eligible siblings and the held, verifiable applied branch. | `3acefa82`, `b8ba68a5`, `06e83271` |
| L4 · attribution and history | D-490–D-492 match the recorded owner rows at d096e6f0. D-470 and D-472–D-476 retain the r2–r4 histories. R5/r6 mechanics have separate writer attribution. | `9ebb3729`, revision handoff |

D-493 is reserved in the shared number ledger. No new Q entry. D-454, D-483, D-490,
D-491 and D-492 retain their settled owner scope. Next: two independent reviews of r6
before E5, including the new prefix commitment, the guest's sealing-only exception and
the E5 carry amendment.

## E0d r6 Opus review

Opus reviewed 7cc89ae9 and withheld sign-off (`e0d-r6-opus.md`). r6 closed every r5 finding, but
three new High routes dropped an honest member or let a revoked signer count. Revision 7
(Claude Opus 5.5, 2026-12-05, written as the design sub-agent for this round) applies one
organizing rule from the orchestrator, recorded as D-494: **only positive evidence makes a key
change due.** A missing, unconfirmable or not-yet-paged record is *unknown*. The device holds
writes in that space, repairs, asks surviving own devices to re-attest, and then offers the
warned incomplete-keys Ask. A successor written for another reason lists unknown rows unwrapped.
The cases below are proposed E5 fixtures in ENCRYPTION §4.4. No code or executable fixtures.

| Finding | R7 change and review case | Commits |
| --- | --- | --- |
| High R1 · late device re-admits a revoked signer through the union | A device takes a peer's ref only inside its own digest-checked prefix through its own journaled cutoff. A device with no cut uses the earliest eligible cutoff. Exposure stays per device (§1.1, D-490). Vector `late_device_cannot_readmit`: D1 refuses E41, D2 alone follows it, and X is never in a successor D1 writes. The High A sequence still keeps Y. | `a939612d` |
| High R2 · Ask blocks new holders, then the device rotates them out | The Ask caps only positive knowledge: a known guest stays a guest, retired terms stay retired, and known removals apply. A new holder or term is accepted when a known current member signed its admission or the offered epoch. Other rows are "Not accepted" and unknown, so they never cause a `revoke` and are listed unwrapped. Vector `ask_keeps_member_admitted_holder`, which includes the guest-signed and old-root variants. | `20fd11ab` |
| High R3 · a missing cut counted as denial | "Only positive evidence" (D-494) is stated once and applied to the `revoke` trigger, the race redo, the rebuild, a missing cut on a new device or after a carry without the register, a restore with no observation, unrepaired refs, derivations and compaction. Vectors `missing_cut_holds_not_drops` (new phone with D2 offline then online, restore, carry without the register) and `unknown_row_listed_unwrapped`. | `4ac50f4a` |
| Medium N1 · DECISIONS rows carry r4 mechanics | D-490, D-491 and D-492 each end with an italic "mechanics amended" note attributed to the writer. It covers no marks, no role inheritance, and "not suspect" meaning the raw threshold. The owner's words are byte-identical. The R7 notes follow the R6 notes. | `71aae036` |
| Medium N2 · cut size and inconsistent caps | A cut is scoped from a base at the account's oldest head or checkpoint through H, plus the current rows' dependencies. Refs outside the scope are never negative evidence. Permit rows coalesce refs with a device set. The 16,384-row cap now covers a space's two pointers together, so a published pair fits the 32,768-object import. At a bound the writer refuses its own publication and keeps its journal, and readers hold and Ask. There is never a silent drop. SPEC §9 row and storage vectors updated. | `8d907a3b` |
| Medium N-M1 · fork intersection drops branch admissions | At a proved split, each device uses its own branch's union plus the common prefix and never intersects. A device with no head below the split follows the fork rules. Vector `fork_keeps_branch_admission`. §13 point 32 updated. | `a939612d` |
| Low N3 · guest exit repeats each successor | The receipt also covers later successors that keep the same rows unchanged, until new negative evidence arrives. The remaining per-dispute cost is stated as an exit. | `fad62c4b` |
| Low N4 · stale lines | The §4.4 header names D-490–D-494 and this section. The page-packing vector is restated as a combined-cap and node-size case. The late-grant vector adds the bounded own-device exception. | `fad62c4b`, `8d907a3b`, `a939612d` |
| Low N5 · implicit re-attest | A surviving device must re-attest its own journal for every space before it uses any carried permission after an own-device sign-out. | `4ac50f4a` |

D-494 is reserved in the shared number ledger. No new Q entry: every user-visible path reuses
an existing screen (the incomplete-keys Ask and its Sync issues entry, "Not accepted — a member
needs to admit them", the guest waiting line, Give keys). D-454, D-483, D-490, D-491, D-492
and D-493 keep their scope. Next: two independent reviews of r7 before E5. They should start
with the R1 bound for a device without its own cut, the listed-unwrapped rule for unknown rows
(can it delay a real removal?), and the cut base when an old checkpoint resurfaces.

## E0d r7 Astra review

GPT-6.2-astra reviewed revision 7 at `814f974e` and withheld sign-off. These r8 changes and proposed E5 cases answer that review.

| Finding | Draft change | E5 case |
| --- | --- | --- |
| H1 · peer cut restores a local exclusion | Test the receiver's frozen-head exclusion and exact positive refusals after union, including in imported dependencies. A missing proof for a journaled cutoff holds writes. | `local_head_grant_veto`, both publication orders |
| H2 · unwrapped listing becomes authority | Separate signed delivery, unresolved carriage and an independently verified admission. Ask and L2 preserve the distinction through rule 3. | `unwrapped_keep_is_not_admission`, `ask_keeps_member_admitted_holder` |
| H3 · projection omits a known holder | Require account-specific evidence on the original successor, conflict retry and server apply. Preserve a row omitted only by the projection. | `projection_gap_during_leave` |
| H4 · reset sole owner cannot resume an internal chat | D-495 (Q61), confirm a new authority chain in the same space. Guests accept the owner reset and the specific new anchor. Old ciphertext stays under its old keys. | `internal_owner_reset_restart` |
| M1 · later register exceeds another device's import budget | Bound the immutable pair in each checkpoint. Compare the register at apply and charge newer restrictions to the same cold-read budget. An over-limit mixed pair holds and Asks. | `later_register_exceeds_checkpoint_pair`, `bounded_checkpoint` |
| M2 · catch-up releases held writes | Composer, catch-up and stale retries share the current write decision. Sign-out evaluates §4.4 per space after the stage 2 batch. | `outbox_waits_for_cut`, including sign-out without exposure |

The cases above are design vectors. Opus reviewed r8 without sign-off.

## E0d r8 Opus review

Claude Opus 5.5 reviewed `efee36a6` and found all six r7 findings closed. Revision 9 addresses the following findings. E5 still needs two independent sign-offs.

| Finding | Revision 9 change | Proposed E5 case or text check |
| --- | --- | --- |
| H1 · no member can restart a shared chat or DM | The sole shared-space member or either reset DM participant can start fresh keys in place. The existing DM id, exact-parent race and each peer's warned Ask are covered. | `shared_sole_member_reset_restart`, `dm_both_reset_restart` |
| M1 · Q61 pending and history loss only disclosed | Recorded the owner's D-495/Q61 and D-497/Q62 answers. Starting requires confirmation of the roster and of lost history. | `internal_owner_reset_restart` |
| M2 · first wrap blocked after admitter leaves | Rule 3 accepts an admission the issuer validated on its own L1 path while the signer counted. Ask and L2 still require independent evidence from a known current member. | `first_wrap_after_admitter_leaves`, `unwrapped_keep_is_not_admission` |
| M3 · unchecked recipient keys at restart | The confirmation shows comparison status per recipient and offers the §4.7 fingerprint comparison. What is left names the first-contact substitution risk. | `shared_sole_member_reset_restart` compares G1 only |
| L1 · misplaced paragraphs and stale references | Retirement evidence follows Role transitions. The three rebuild references name Rebuilding after an own-device sign-out. | §4.4 |
| L2 · stale `leave` refusal | A `leave` needs an evidenced end of last access for an omitted holder. | Own epochs, Server apply and §4.8 agree |
| L3 · stage 1/2 guarantee weakened | Restored the signed-off wording for roots and audience/card epochs. Space rows may still be unwrapped. | §4.8 Epochs go alone |
| L4 · operator ordering can cost a member access | What is left describes freezing E40 before delivery of E41 and recovery with Give keys. | `local_head_grant_veto` |

These are design vectors for E5. Revision 9 awaits independent review.

## E0d r9 Opus review (sign off)

Reviewed `efee36a6..b37d5e8c` (revision 9, written by GPT-6.2-astra) on 2026-12-06: **sign off**, no Blocker or High.
Notes: `F:/DunBuild/revisit-scratch/reviews/e0d-r9-opus.md`. All r8 findings closed (H1 restart for shared spaces and DMs per
D-497; M1 D-495/D-497 recorded, Q61/Q62 answered; M2 first wrap after the admitter left; M3 fingerprint status at restart; L1-L4).

To fix in the text before E5 codes these paths (no further full round):

- M1: who may start a restart is too narrow (two members both reset; an owner without a key who never reset while the only
  holder resets). Allow a restart whenever no present member's current key was given the old key (the DM check), with a
  warned Ask for each other member, so D-497 "no chat becomes permanently unwritable" holds.
- M2: rule 3's past-admission allowance (lines ~1474-1477) also covers grants, contradicting the departed-member rule (~1018-1020).
  Limit it to admissions inside, or carried by, an accepted successor; add the negative vector.
- L: after a reset the restarter cannot verify the server's member and guest lists (operator can hide a member or add a guest):
  list in "What is left". L: add ENCRYPTION section pointers to the D-495 and D-497 rows.

Fixed 2026-12-06 by Claude Opus 5.5 (Foxglove), text only, no rule outside these paths changed:

- M1: Start new chat keys is eligible when no present member's current exchange key was given the current
  secret (roster wrap or detached grant); any present member of a shared space may start, accepting each other
  member's reset; each other participant opens the warned Ask; the server checks the same condition. A
  restart wraps to its starter, so no second restart applies on its segment. Vectors
  `shared_two_members_reset_restart`, `owner_left_out_member_reset_restart`.
- M2: rule 3's departed-signer allowance covers only admissions embedded in, or carried by, an accepted successor
  row; a detached grant on the epoch current at the signer's retirement is dropped. Negative case added to
  `first_wrap_after_admitter_leaves`.
- L (lists): "What is left" names the hidden member and the injected guest; the restart screen lets the starter
  remove an unrecognised guest first; a present member's device that still holds the parent refutes the restart
  and shows it in Sync issues.
- L (rows): D-495 and D-497 have a bold lead-in and ENCRYPTION pointers; the owner's words are unchanged.

## Stage 1 on this branch (checked 2026-12-06, Claude Opus 5.5)

Stage 1 is signed off, but not on this branch. History (`git log --all -- docs/ENCRYPTION.md`):

- Rewritten in round 4 (`366f0d93`), reviewed in rounds 5–12 (`reviews/stage1-r5-*` to `stage1-r11-*`), signed off at
  `c91b6ed7` on `t3/stage1-concurrency-crash-fixes`; reopened for the web vault (rounds 13–16, `stage1-r13-astra` to
  `stage1-r15-h`, owner D-345a one active tab) and signed off again by the orchestrator at `08587d5f` (2026-11-18,
  after `stage1-vault-final-astra`; triage section "Stage 1 signed off (orchestrator, 2026-11-18)" on that branch).
- On that branch stage 2 was then merged in (`ac606914`, `46874d5d`, `73b7c48f`) and reworked over eight more rounds
  (D-348–D-365). Those rounds are not signed off: `stage-merge-r4-final-sol62` and `stage-merge-r5-hydrogen` say "not
  sign off"; D-357 (durable history, Q30) was parked at `6b63f854` and gates E4 only.
- None of those commits is an ancestor of `t3/revisit-lane-e`, `main` or `integration`. This branch's stage 1 text is
  the round 4 rewrite plus three imports: `aa884992` (lane A's `upgrade_required` precedence), `e1e567a4` (the
  signed-off recovery code and root MAC) and D-487. D-306–D-309, D-320–D-323, D-336, D-337 and D-343–D-345a are not
  here; the owner rows D-341 and D-343–D-347 are on `integration` (`a1909a50`) but not here.

So the status row did not just go stale: this branch does not hold the signed-off text. What is owed before E2 builds
from this branch: bring stage 1's sections as signed off at `08587d5f` into this branch, keeping stage 2 (`f57633e3`)
and stage 3 (r9 + the r9 fixes) as they are here, and have two model families check the result, read-only, with the
question "did any signed-off statement of stages 1, 2 or 3 get lost or changed". No new design review of stage 1 is
owed. Whether the unsigned stage merge rounds (D-348–D-365) come along is the orchestrator's choice: they gate E4,
not E2. The status row now says this; it does not claim the text here is signed off.

## E0e stage 4 Opus draft (2026-12-06, Claude Opus 5.5, Foxglove)

Stage 4 reviewed against stages 1–3 as they stand on this branch (stage 3 at r9 plus the r9 fixes) and revised. Binding
owner decisions: D-341, D-345, D-346, D-466, D-494, D-495/D-497 (D-341, D-345 and D-346 are on `integration`,
`a1909a50`, not yet in this branch's DECISIONS). Rule applied throughout: refuse, don't merge (D-320); only positive
evidence makes a change due (D-494); every halt names an exit.

| # | Found | Change | Where |
| --- | --- | --- | --- |
| S1 | Contradiction: E6 reseals `space.create` (plain name/icon/description), whose authority digest stage 3 boundary digests bind; a reseal would read as a fork | `space.create`'s authority object leaves out those three fields (D-498); stage 2 is unaffected (post fingerprints bind only ops with `auth`, sealed when written) | §4.9, §9.4 "Digests stay" |
| S2 | Contradiction: the wire row required history-epoch members to be participants *during* `covers`, while §4.4 grants old epochs to current participants entitled to the whole range (a member with space-level `history` who joined later was refused) | History members are current participants entitled to the whole `covers`, current role and term (D-499) | `key.space_epoch` row (history clauses only; E5 writes no history epoch) |
| S3 | Gap: no writer, eligibility, sources, overlap rule or device acceptance for history epochs; cuts named only "joins without history" (stale against D-454 floors) | Writer = non-guest epoch writer holding the live epoch from a head with nothing due/unknown and no open restart choice; cut at every entitlement floor of a current participant; sources cite the live epoch's rows; server refuses overlap or post-epoch-1 ranges (`conflict`); devices take it as an older key reached from an accepted live epoch | §9.4 History epochs |
| S4 | Gap: Q56/D-479 promises internal pre-guest history to guests, but §9.4 refused any reseal of a sealed op (`already_sealed`) and those messages are under `P` | One reseal `P` → covering history epoch, owner only | §9.4 "Internal history under `P`" |
| S5 | Gap: "envelope keys must be ones the scope has" | The key a new write would need now (§8.2), history epoch for space messages; `stale_key` otherwise, device reseals | §9.4 |
| S6 | Gap: concurrent sealing devices; loser's uploaded blobs | `already_sealed` means done; loser blobs go by the unreferenced-upload rule | §9.4 |
| S7 | Unexitable state from stage 3: plain messages from before a restart cannot join the new segment | Owner D-501 (answers Q63): never-encrypted messages are sealed under history epochs of the new segment; anything ever sealed stays on its side. Stage 3 amendment, needs a two-family review | §4.4 Start new chat keys, §9.4, vector `restart_seals_never_sealed_history` |
| S8 | Contradiction with D-345: holders "follow or are followed by"; `key.share` check the same | Mutual follows, verified exchange key, current exchange key (`stale_key`), one push batch refused whole | §5.8, `key.share` row |
| S9 | Gap: two live splits, retired splits, no `rid` in a request, unbounded requests, no exit below threshold, holder reset | Current split; request names `rid`; ≤ 3 open requests; requester can cancel; step 8 exits (new request, code, Start over); retired splits stop being served | §5.8, §4.9 |
| S10 | Gap: nothing keeps a split current when a holder stops qualifying | Owner D-502 (answers Q64): warn before the person's own action drops a holder; on positive evidence offer (never force) a remake with the remaining friends or a replacement; old split retires at the next root change | §5.8 |
| S11 | Stale: token revocation "writes `key.token {revoked: true}`" while stage 1 says roots alone retire | Root change `reason: token` naming `token:<id>` as an intent; `key.token.revoked` for display; revoking change rotates spaces by `revoke` | §6.9 |
| S12 | Stale: §9.5 deletes offsite objects (parked, D-466) and deletes backup files by hand (D7 catalogue, D-484) | Delete through the backup tool's catalogue; offsite resumes only from a sealed backup | §9.5 step 4 |
| S13 | Stale: cold archive "if G5 has landed" (G5 parked, D-444); D-341 not mentioned | Both named | §9.3, §9.4 |

Not changed: the request/release cryptography (§4.9 tags, Shamir), the `resealed` frame and replica comparison, the
SQLite scrub, D-346 (per-member sealing stays outside stages 1–4).

Reviewers should check:

1. D-498: that no stage 3 rule reads `space.create`'s name, icon or description through a digest, and that no other
   kind a stage 2 or 3 digest binds can be plain when E6 runs (I found none: membership and key ops carry no sealed
   field).
2. S2: the history clauses of the `key.space_epoch` row against §4.4 entitlement (1950–1952) and rule 4.
3. That a history epoch's writer check (nothing due, no unknown row, no open restart choice) cannot hold forever: each
   of those has its own stage 3 exit.
4. The `P` → history reseal: that the owner, the only author of pre-guest messages, cannot use it to widen anything
   beyond what Q56 promised (guests entitled by `history`).
5. §5.8: that "made apart from a root" for a split matches stage 1 as signed off (D-308 limits *stage 1* code keys
   to roots; stage 1 lists a `key.recovery` with epoch e as an addition under e).
6. D-501 (owner): that a new-segment history epoch can only seal ops with no envelope, that it adds no cross-segment
   key edge, and that "never encrypted" is checkable by the server (no envelope in the stored payload). This amends
   signed-off stage 3 and needs its own two-family review.
7. D-502 (owner): the warning list in §5.8 (unfollow, remove follower, block, a smaller split) and the offer texts.

Status: stage 4 is a revised draft, not signed off; it needs two independent reviews (two model families) before E6–E8.

## Stage 1 merged into lane E (2026-12-06, Claude Opus 5.5, Foxglove)

Orchestrator decision: merge `08587d5f` (stage 1's re-sign-off) only, not the stage 1 branch's tip, whose stage-merge
rounds (D-348–D-365) are not signed off. This is a real merge, so `c91b6ed7`, `08587d5f` and every hash the stage 1
reviews cite stay reachable. Plan: `F:/DunBuild/revisit-scratch/stage1-into-laneE-merge-plan.md`. Every difference from
the sign-off texts, with its reason: `F:/DunBuild/revisit-scratch/stage1-merge-diffs.md`.

- **Code and fixtures:** the 43 conflicted files on the stage 1 side were byte-identical to lane E's own `e2a8a2d8`
  (an ancestor), so lane E's versions were kept. No code or fixture byte changed.
- **ENCRYPTION.md:** resolved against the shared round 4 text (`366f0d93` = `65e6af7b`). Stage 1 sections are
  stage 1 verbatim except the listed cross-edits: later stage 2/3 sign-offs, owner decisions D-340/D-343/D-347, lane
  B's E1 fixes in §3.3 and §4.1. Stage 2, 3 and 4 sections are lane E verbatim.
- **DECISIONS.md:** D-306–D-309, D-320–D-323, D-336, D-337, D-343, D-344, D-345a, D-347 added; one copy per number.
- **The section "Stage 1 on this branch" above is now history**; the status table row 1 says stage 1 is merged.

**Open after this merge (block E4, not E2):** three stage 1/2 contradictions that only the unsigned D-348–D-350 settle
on the stage 1 branch. (1) A refused root: stage 2 §4.11 drops the whole batch; stage 1 §4.2 and §5.6 keep the proposal
unsettled. (2) Rebuilding a refused E4 batch's `carry`, `posts`, `seen`, `carry_mac` vs stage 1's one unchanged
proposal and its receipt. (3) SYNC's 500-op / 1 MB push frame vs a complete key-change batch. Stage 2's follow-up 5
(SYNC §6.2 all-or-nothing push batch) is also not in this branch's SYNC.md. The stage 1 text stands meanwhile.

**For the two reviewers (two model families), read-only:** did any signed-off statement of stages 1, 2 or 3 get lost or
changed? Diff the stage 1 sections against `08587d5f`, stage 2 against `f57633e3` (+D-493), stage 3 against
`08b32bc2`; every difference must be on the list in `stage1-merge-diffs.md`. Look hardest at §1.1/§1.3 (word-level
merges), §4.8 "Epochs go alone", §6.2 (the vault bullet with stage 2's fallback), §9.2, §11.2, and the two lane B
edits to stage 1 text that no stage review covered (§3.3, §4.1).

## D-504 algorithm field (stage 1 amendment, 2026-12-06, Claude Opus 5.5, Foxglove)

Owner decision D-504 (words in DECISIONS.md): every public-key record names its algorithm; `p256` is the only value;
anything else is refused; built in E2. Stage 1 is otherwise signed off; this amendment awaits **two reviews (two model
families)** before E2a builds it. Report: `F:/DunBuild/revisit-scratch/d504-report.md`.

- **Fields:** `seal_alg` (seal-key registration and `device.seal_alg`, `key.device`, the §5.8 recovery request),
  `exchange_alg` and `sign_alg` (`key.root`, `GET /accounts/{id}/keys`), `alg` (`key.recovery`, also inside
  `key.root.recovery`). One value, `"p256"`, for both uses: the slot says ECDH or ECDSA. Missing → `bad_request`;
  another string → `unsupported_alg` (new API code); a key not of that algorithm → `bad_point`.
- **Not in any statement, on purpose.** The brief asked for the field inside the MAC/signature bytes so it can't be
  swapped. E1a-3 (`33c67220`) already built every stage 1 statement (root fields, `device`/`recovery` MACs,
  `seal_sig`, `approve`/`request`/`link`/`proof`, the recovery secret, the fingerprint) with more than 100 vectors in
  `fixtures/crypto/`; putting `lp(alg)` in them changes E1's formats, which the brief said to stop on. Instead the
  binding comes from the SPKI every statement already covers: its algorithm identifier names the algorithm, the
  statement's purpose and position name the slot, a reader refuses a field that disagrees with the key's bytes, and a
  later stage must give each value its own SPKI OID per slot (§4.9 "Where it is bound"). Swapping the field therefore
  changes nothing a reader accepts. Reviewers: check that argument; the alternative (statement bytes change, E2a
  regenerates the stage 1 vectors) is spelled out in the report.
- **Unchanged:** `kid(Q)`, ECIES, wrap AD, wrap lists, envelopes, MACs, signatures, version labels. Wraps and
  signatures take the algorithm from the recipient's or signer's key record; lengths (167, 168, 86) are `p256`'s.
- **Sections:** status table row 1, §2.4 `device` row, §4.1, §4.2 (keys endpoint, "A root record checks out"),
  §4.8 rows `key.root`/`key.device`/`key.recovery` and server tables, §4.9 "Algorithm names" and "Algorithm agility"
  (new), §5.8 steps 4 and 7 (stage 4 text, not signed off), §8.2, §11.2 `alg.json`.

**For the two reviewers, read-only:** is the field on every public key a record or registration carries (look for
any SPKI the list misses)? Does the SPKI-binding argument hold for every statement, including `seal_sig`'s text form
and the recovery secret's anchor? Do the refusal codes fit API.md? Does any E1 byte change?

## E0e r2 (Neon + Astra stage 4, Hydrogen D-504)

Fix round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `19cd4984`. Reviews:
`reviews/e0e-stage4-neon.md` and `reviews/e0e-stage4-astra.md` (range `10279466..08b32bc2`, both not sign off),
`reviews/d504-hydrogen.md` (sign off with M1) and `reviews/d504-astra.md` (not sign off, local corrections).
Commits: `68af40aa` (stage 3 amendment, restart), `7112cdef` (§9.4), `111b4e5c` (§5.8), `cfd3a18e` (§6.9),
`483ed44e` (D-504), `29153baf` (fixtures, privacy_audit). Every finding was checked against the text first.

**Stage 3 amendments in this round (both reviewers re-check these as stage 3 text, not only stage 4):**

1. `68af40aa` §4.4 **Start new chat keys** eligibility: "no present member's current exchange key was given the
   current secret" becomes "no exchange key on any present member's current root chain since that account's latest
   applied `reset` (or its first root) was given it", for devices and the server alike; the server also requires a
   wrap to the starter's current exchange key in a space restart; the second-restart guard now holds across ordinary
   rotations. A member with no applied root does not block; one not fully synced makes the action wait. A refuting
   member already wrapped by the restart opens the warned Ask from Sync issues. D-497's agent text (not the owner's
   words) follows. Vector `restart_chain_since_reset`.
2. `68af40aa` §4.4 boundary sentence (H1): old secrets and anything sealed under them or the old `P` never cross;
   D-501's never-encrypted messages are the one thing that does. Restart copy names D-501 (Astra L1); guest removal
   depends on the starter's role (Neon L1).
3. `68af40aa` status row 3 and §11.1 E5: E5 adopts D-498's `space.create` authority object from its first boundary
   digest (M3).
4. `7112cdef` §4.8 `key.space_epoch` row's history clauses (the row is stage 3; its history clauses are stage 4):
   sources, `parent`, author in `members`.

Also touched in a signed-off stage 1 row: the `key.recovery` row gains `replaces?` and clauses marked "Stage 4,
`shares` only" (`111b4e5c`); nothing changes for `kind: code`, and the `recovery` MAC layout is unchanged.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon B1 / Astra comparison Blocker: restart eligibility on the newest key only | Agree | Chain since latest reset; starter wrap checked by the server; second restart guarded; refuting-member path | `68af40aa` |
| Neon B2 / Astra H3: `roster` as a source; grant-only holders; missing `parent`; subset rule | Agree | Sources `keep` or the counting admission grant of `after`; `parent` = `after`'s statement; keyless/unknown omitted; grant-only members wrapped without the inviter; row text | `7112cdef` |
| Neon B3.1 / Astra H4: guest-free internal space refused `stale_key` | Agree | The old-op exception applies only with an applied epoch 1; otherwise the owner's current `P` | `7112cdef` |
| Neon B3.2 / Astra H1: asides and members-only messages could reach a history key | Agree | Visibility first: they and their edits and files stay under the author's `P`; reseal refused `already_sealed`; D-501 path seals still-plain ones under current `P` | `7112cdef` |
| Neon B3.3 / Astra H4: attachments, `attachment.set`, edits, forwards | Agree | "Old message ops" take the key of their message (visibility and `received_at` of the message); unlisted attachment under `P`; stop between transactions | `7112cdef` |
| Neon B3.4: `segment == null` guard on the `P` reseal | Agree | Original segment only | `7112cdef` |
| Neon B4.1 (race A, stale-root/pre-reset/signing-out batches) / Astra H6 | Agree | `key.recovery.epoch` and the wrap must be the current root (`stale_key`) | `111b4e5c` |
| Neon B4.2 (race B) / Astra H6 | Agree | Held/waiting/current; the adder restates the split under the newest root (same rid, new epoch, server rules); waiting splits never shadow; "Saved" only once held | `111b4e5c` |
| Neon B4.3 / Astra M3 (concurrent splits, D-320) | Agree | Plain `replaces` compare-and-set outside the MAC; a restatement loses to a split held meanwhile; the person chooses again | `111b4e5c` |
| Neon B4.4 (row key `kind`) | Already fixed by the stage 1 merge (`83cfa301`): row key `rid` | Restatement keeps every statement | `111b4e5c` |
| Neon H1 | Agree | Boundary sentence | `68af40aa` |
| Neon H2 / Astra comparison High | Agree | History epoch accepted when its writer counts at the device's head now; otherwise a `via=read` grant written as a due item when the writer leaves or rotates | `7112cdef` |
| Neon H3.1–H3.2 / Astra H7: former or blocked friends still notified and releasing | Agree | D-345 checked at request and release (mutual follow, no block); shares already delivered can't be recalled (What is left) | `111b4e5c` |
| Neon H3.3: superseded splits requestable | Agree | Requests and releases only for the current split; a request whose split stops being current takes no releases | `111b4e5c` |
| Neon H3.4: step 7 "retires the old one" | Agree | The fresh split retires the old one at the next root after it is held | `111b4e5c` |
| Neon H4 / Astra M6: vectors | Agree | Stage 4 fixtures block; a37 (D-487), a39, a40, a41, a48 | `29153baf` |
| Neon M1 / Astra M5: token revocation | Agree | D-320 proposal; bearer disabled first; crash order from the receipt; `revoked: false` at creation; non-content tokens by DELETE alone | `cfd3a18e` |
| Neon M2 / Astra M4: `key.share` checks | Agree | `1 ≤ x ≤ holders`, distinct, one per holder, `c` 168, batch completeness incl. the wrap | `111b4e5c` |
| Neon M3 | Agree | E5 adopts D-498 | `68af40aa` |
| Neon M4 / Astra M3: D-502 copy and offer | Agree | Block, threshold up/down, turning off, N < T, capped "any T of N", fewer than two friends, recheck before save, effective-follow evidence | `111b4e5c` |
| Neon L1 | Agree | Role-dependent guest removal | `68af40aa` |
| Neon L2.1 | Agree | §11.1 E7 row | `111b4e5c` |
| Neon L2.2: bind `rid` in the `request` tag | Declined | The tag layout is in §4.9's stage 1 table, built with E1's statement builders; changing it changes E1 bytes. N already drops a release whose `rid` differs, and the server now takes releases only for the current split, so a redirected confirmation wastes at most one code | — |
| Astra H2: history key writer entitlement; projected permissions | Agree for the writer; partly for recipients | Writer must be entitled to the whole piece (server: author in `members`). Internal spaces (text under the owner's `P`): only the owner's own verified `history` choice. Shared spaces and DMs: the range is all plain text the operator already serves, so projected floors decide; a wrap gives nobody text the operator could not hand them. No qualifying writer: nothing written, `seal-status` lists it | `7112cdef` |
| Astra H5: older backup vs "never encrypted" | Agree | Restoring seal (a replica re-sends its sealed copy, accepted under an older key of the scope); without one, the residual is stated in *Before a restart* and What is left | `7112cdef` |
| Astra M1: keyless members; DM after a leave | Agree | No applied root: holds nothing, doesn't block, gets no wrap; unsynced: wait. DM with one present participant: not covered by D-497's words, owner question Q65 (default: not offered) | `68af40aa` |
| Astra M2: floors moving between proposal and apply; same-millisecond messages | Agree | Server checks no floor inside `covers` in the apply transaction; loser recomputes; range by `seq`, `until ≤` epoch 1's time | `7112cdef` |
| Astra L1 | Agree | Restart copy | `68af40aa` |
| Hydrogen M1.1 / Astra D-504 #2: gate vs D-504 checks; `null`/number | Agree | §4.9 "Algorithm checks, in order" referenced from §4.1, the §4.8 rows, §5.8, §8.2; shape checks before state checks | `483ed44e` |
| Hydrogen M1.2: `key.device` equality before `bad_point` | Agree | Parse first, then compare | `483ed44e` |
| Hydrogen M1.3 / L3 / Astra D-504 #2: ordering and device-side vectors | Agree | `alg.json` ordering, below-gate, off-curve, no-fallback, stored-record cases | `483ed44e` |
| Hydrogen L1 | Agree for §4.2 rotation; no change for the chain summary and §4.7 pin (sound, as the review says) | Rotation reads `device.seal_alg` | `483ed44e` |
| Hydrogen L2 | Agree | Status row 4 names D-504; step 4 "`seal_alg` and `seal_key`"; step 5's holder read includes `seal_alg` | `111b4e5c`, `483ed44e` |
| Hydrogen L3: HTTP status | Agree | `400` stated in §4.9; API.md's error list is E2a's (its writer has the same instruction) | `483ed44e` |
| Astra D-504 #1: device rows without a seal registration | Agree | Key, algorithm and signature null together until a successful PUT; storage vectors | `483ed44e` |
| Astra D-504 #3: byte-identical fresh signatures; wrong file names | Agree | Compare statement bytes and deterministic MACs, verify stored signatures, cite the real E1 files | `483ed44e` |
| Astra D-504 #4: holder checks `seal_alg` before the tag | Agree | §5.8 step 5; zero-release vector in `recovery_request.json` | `111b4e5c`, `29153baf` |
| Astra D-504 #5: agility note; "encryption key record or seal-key registration"; D-504 quote | Agree | Signature lifetime, 256 KiB per-op cap first, illustrative order; intro wording; the quote is now the owner's actual words, the rest marked as the orchestrator's summary | `483ed44e` |

**Owner questions from this round:** Q65 (a DM where one person left and the other lost every key). To confirm, not
blocking: D-504 puts no algorithm field on wraps (the recommendation the owner said yes to named "key and wrap
records"); a wrap's algorithm is always its recipient key's, and a field would change E1's wrap bytes.

**Verification:** docs only; `scripts/verify.py --changed` passed its docs stages (tokens, projection, API, script
tests, `cargo fmt`) and stopped at `cargo clippy` on this machine's missing `kernel32.lib` (environment, no code
changed).

## E0e r3 (Neon r2 re-check, D-505, D-506)

Fix round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `25536b7e`. Review:
`reviews/e0e-r2-neon.md` (range `19cd4984..25536b7e`: stage 3 amendments sign off, D-504 ready, stage 4 not sign
off). Owner decisions D-505 (answers Q65, "Offer it") and D-506 ("Keep as designed", "Keep it"). Astra's re-check of
the same range had not arrived when this round ended. Commits: `1b9f9229` (D-505, D-506, Q65), `c0c75447` and
`62471330` (§5.8), `aa37d3a7` (§9.4), `78eac8a7` and `47e0b094` (§6.9). Every finding was checked against the text first.

**Stage 3 amendments in this round (re-check as stage 3 text):**

1. `1b9f9229` §4.4 **Start new chat keys**, D-505: a new DM case. When the other person's `space.leave` is applied
   (positively known, else nothing is offered) and the one still in the DM lost every key, that one may start new
   chat keys for themselves alone. Eligibility is the existing condition over the one present participant; the person
   who left is not checked (they may still hold the parent secret, since the `leave` successor may never have been
   written). Server: the starter is the only present account, `members` exactly the starter, a reset of the starter
   after the parent superseding every exchange key of it given the parent secret, one wrap to its current key, plus
   the checks every restart has. Warned copy names the person who left. A returning person is a new admission, gets
   the new segment only when given it, opens the same warned Ask, never refutes it. The two-person DM case, shared
   and internal spaces, and D-494 are unchanged. Vector `dm_one_present_reset_restart`; status row 3 notes it.
2. `aa37d3a7` §4.4 vector `restart_seals_never_sealed_history` (D-501) and §9.4 *Before a restart* (D-501 text):
   the backup case now uses a pre-epoch-1 message E6 had sealed under an old-segment history epoch (or the old `P`),
   restored only by its author's device; M3 (sealed at write under E3) is no longer claimed to be restorable plain.

Also touched in signed-off stage 1 text (stage 4 only, E1 bytes unchanged): the `key.recovery` row gains
`replaces_mac` (`shares` only) and the §4.9 MAC table gains `split-replaces` and `recovery-off`; the `recovery` MAC
layout is untouched.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon B1: unauthenticated `replaces` lets a server invert split replacement | Agree | `replaces_mac` under `Kmac` of `epoch` (`split-replaces`: `lp(rid) lp(replaces)`), remade on restatement; a `shares` record without a valid one is no split and shows in Sync issues, which is no more than withholding it; server: present on `shares`, absent on `code`; tampered-`replaces` cases in `recovery_split.json` and a47. The analogy to `key.device.link` is gone | `c0c75447`, `62471330` |
| Neon H1.1: `kid\|to` `conflict` invented; deadlock on a second rotation or departure | Agree | Removed from §9.4 and the fixture; a later grant of the same `kid\|to` applies (stage 3 has no duplicate refusal), devices open any counting one | `aa37d3a7` |
| Neon H1.2: due trigger only on the writer; rule 4 recipients missed | Agree | New *Reading grants as a due item*: H is due for any entitled participant it was given to (H's `members`, rule 4, a reading grant) whenever no wrap to a key on its chain since its reset is signed by an account counting now; rechecked on every departure, revoking change or reset; 0–30 s wait, dropped when a counting grant arrives; authority per §4.4 rule 3 | `aa37d3a7` |
| Neon H1.3: `after == head` excluded | Agree | "the device's head or an older live epoch reached from it" | `aa37d3a7` |
| Neon H2.1: M3 under H in the backup case | Agree | Vector rewritten with a pre-epoch-1 P1 sealed under H0 (and internal under the old `P`); *Before a restart* says why post-epoch-1 messages never come back plain | `aa37d3a7` |
| Neon H2.2: restoring seal ownership and `KeyRule` | Agree | Only a device of the op's author account restores (others `404`, they keep their copy, "Sealed copy differs"); the key must be one the op's `KeyRule` and visibility allow (history epoch for public space messages, the author's `P` for asides, members-only, unlisted attachments and internal spaces, the `KeyRule` family for account ops; never a live epoch); `reseal_race.json` refusals | `aa37d3a7` |
| Neon M1: turning friends recovery off has no wire op | Agree | `key.recovery_off {rid, epoch, mac}` (`recovery-off` MAC): current root (`stale_key`), current split (`conflict`, D-320); applied: no current split, shares/requests/releases stop, retired at the next root; a later split has `replaces` null; withheld record = the split-not-yet-retired residual. Row in §4.8, E7 row, fixtures | `c0c75447` |
| Neon M2: restatement racing an ordinary root gets `conflict` | Agree | `stale_key` when `epoch` or the wrap's root is not current; the adder re-reads (held → done, else restates); `conflict` kept for a reset, inactive author device, retired or turned-off split, stale `replaces`; `bad_input` for other field changes or a missing wrap | `c0c75447` |
| Neon L1: history source tags under `conflict`; "counting" in the server column | Agree | `admit`, `guest`, `roster` on a history epoch are `bad_input`; server column says "an applied account-addressed grant of this space to that account whose `target` is `parent`" | `aa37d3a7` |
| Neon L2: `key.share` ingest omits the block check | Agree | "with no block either way" | `c0c75447` |
| Neon L3: when the "not saved" notice clears | Agree | When a newer split is held, after a reset, or after turning off; the Sync issue can be dismissed, the Settings line stays until then | `c0c75447` |
| Neon L4: "revoke it again" after `DELETE /tokens/{id}` hid the token | Agree | The notice carries "Revoke again"; Settings → Advanced → API tokens keeps listing it as "Disabled, keys not changed" from the root's roster and `key.token` | `78eac8a7`, `47e0b094` |
| Neon L2.2 (r2, declined) | Neon agrees with the decline | — | — |

**Owner decisions recorded:** D-505 (Q65 answered "Offer it"; removed from OPEN_QUESTIONS), D-506 (D-504 "Keep as
designed": no algorithm field on wraps; "Keep it": a blocked or no-longer-mutual recovery friend is out from that
moment). D-497's, D-500's, D-502's and D-504's agent text point to them.

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r4 (Neon r3 re-check)

Fix round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `47800e78`. Review:
`reviews/e0e-r3-neon.md` (range `25536b7e..47800e78`: stage 1 rows, E1 bytes, owner decisions and the D-501 vector
clean; B1, M1, M2, L1–L4 closed; stage 3 amendment D-505 and stage 4 not sign off). Astra's re-check of `47800e78`
had not arrived when this round ended. Commits: `8188bea9` (D-505), `ee3e7ecf` (§9.4 reading grants), `3edb09fb`
(§9.4 restoring seal), `f28bd7f9` (§5.8). Every finding was checked against the text first; all five hold.

**Stage 3 amendment in this round (re-check as stage 3 text):**

1. `8188bea9` §4.4 **Start new chat keys**, D-505: the server and the device now check one condition, word for word:
   the starter has an applied reset, and no exchange key on its current root chain since its latest applied reset
   was given the parent secret (parent's `grants` or a detached grant). The order "a reset that follows the parent"
   is gone: it refused the honest case where B's device wrote the `revoke` successor E6 after A's reset, listing A
   unwrapped, and B then left, so A was offered the action and refused `conflict` for ever. The reset may come before
   or after the leave. A remaining person who never reset is still not offered it (not widened). Vector
   `dm_one_present_reset_restart`: accepts Neon's trace; refuses a reset before E5 where E5 (or a detached grant)
   wrapped a key of A's reset chain, and an A that never reset. D-505's agent text says the same. The two-person DM
   rule ("at least one reset must follow the parent") is unchanged: there it always holds.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon S3-H1: D-505 server order check contradicts device eligibility; wedge after an unwrapped `revoke` successor | Agree | As above. Neon's side note (the D-505 eligibility sentence lacked "since its first root if it never reset"): answered by requiring an applied reset on both sides, which is what the owner's answer covers | `8188bea9` |
| Neon S4-H1: a non-counting `via=read` grant can be laundered into a counting one | Agree | A holder knows H was given to P only from a record it verified while its signer counted at its head (a cut that attests it too): P in `members` of H as taken (writer counting, or reached by a counting reading grant, which vouches for H), or a rule-4 / `via=read` grant that counted when first verified; recorded then. A grant first seen after its signer stopped counting records nothing and makes nothing due. Laundering case in `history_reading_grant.json` and a47; D-499 text | `ee3e7ecf` |
| Neon S4-M1: restoring seal bans live epochs for non-message Space ops | Agree | The live-epoch ban is scoped to message ops; `space.create`, `space.set`, `space.set_roles`, `channel.create`, `channel.set` accept an applied live epoch of that space in any segment (or the author's `P` in an internal space sealed before epochs); wording fix for audience/card vs item `keys`; accepted case in `reseal_race.json` | `3edb09fb` |
| Neon S4-M2: withheld `key.recovery_off` plus a `replaces: null` split gives two current splits | Agree, fixed at the source | A new split's `replaces` is the account's **base**: its current split, else the split turned off since the last root change; null only when neither. So a withheld `key.recovery_off` still leaves one line (the new split replaces the turned-off one). Restatement of such a split after a root retired the turned-off one applies. Defence as Neon asked: two held splits that would each be current → neither is current, "Your recovery friends don't match across your devices." in Settings and Sync issues, a root names neither, until a sync settles it or a reset. `key.recovery` row, D-500 text, `recovery_split.json` | `f28bd7f9` |
| Neon S4-L1.1: step 7 ignores an applied `key.recovery_off` | Agree | Step 7 adopts nothing and says "Recovery with these friends was turned off" when an applied `key.recovery_off` whose MAC verifies under the adopted roots names the split; fixture case | `f28bd7f9` |
| Neon S4-L1.2: §4.8 server tables omit `key_recovery_off` | Agree | Added (stage 4) | `f28bd7f9` |
| Neon info (L4): DESIGN.md groups API tokens under Advanced → Data, the web mounts it at Settings → Data → API tokens | Noted, no change here | ENCRYPTION already names the real screen (`47e0b094`); the DESIGN.md grouping is outside this docs round | — |

**Owner decisions recorded:** none new.

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r5 (Neon r4 re-check)

Fix round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `91b81b16`. Review:
`reviews/e0e-r4-neon.md` (range `47800e78..91b81b16`: stage 3 amendment D-505 signed off; S3-H1, S4-M1, S4-L1 closed;
S4-H1 partly closed, S4-M2 closed with a follow-up; stage 4 not sign off). Astra's re-check of `91b81b16` had not
arrived when this round ended. Commits: `2832f25c` (§9.4), `4cba9d92` (§5.8). D-505 is unchanged. Both findings were
checked against the text first and hold.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon S4-H2: a counting participant never given H, with a server flipping `history`, signs a `via=read` grant of H holding random bytes, then signs out or leaves, and an honest holder wraps the real H to it | Agree | Each device keeps, per H, the accounts it knows were given H, built only from what it verified: H's `members` as read when it took H, plus the signer of the reading grant it took H by (that grant opened to H's `kid`) and its own account; then the recipient of a rule-4 or `via=read` grant that counted when verified and whose signer was already in the set. A counting grant whose signer is not in the set yet waits and records once its signer is recorded, if it still counts then (the same set whatever the arrival order). A grant from a signer never in the set, or a key-addressed one, records nobody and makes nothing due. Oracle case (to C and to accomplice Z, also on an honest server after a `history` change no holder made) and an ordered-chain accept case in `history_reading_grant.json`; a47; D-499 text. Neon's optional server check (the author of a `via=read` grant entitled to `kid`) declined: a flipped `history` makes the author entitled, so it stops neither variant, and the device rule closes both | `2832f25c` |
| Neon S4-M3.1: device and server bases differ after a root that missed `key.recovery_off(S1)` and kept S1 | Agree | One rule on both sides: the **base** is the split held under the newest root, named in no root's `revoked`, that no split held under that root replaces; the current split is the base unless an applied `key.recovery_off` names it. Step 2, the `key.recovery` row and Turning it off now all point at it; a root that missed the turn-off does not retire the split, so the base is still S1 | `4cba9d92` |
| Neon S4-M3.2: which turned-off split is the base after S1 → off → S2 → off → S3 | Agree | Same rule: S1 is replaced by S2, so the base is S2; vector | `4cba9d92` |
| Neon S4-M3.3: "no split held after it" over-rejects the restated split itself | Agree | The exception now reads: the account has no base and `replaces` names a split an applied `key.recovery_off` turned off that a root has retired since; the restated split's own earlier statement does not count. Two-base defence widened from "current" to "base": in that state the device also sets up no new split until it settles | `4cba9d92` |

**Owner decisions recorded:** none new. One small behaviour addition to flag for review: in the "don't match" state
(only reachable with a dishonest server) the device sets up no new split until a sync settles it or a reset.

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r6 (Neon r5 re-check)

Fix round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `7f475068`. Review:
`reviews/e0e-r5-neon.md` (range `91b81b16..7f475068`: D-505 unchanged; S4-H2 and S4-M3 closed; two new, stage 4 not
sign off). Astra's re-check (Codex) reviews the tip after this round. Commit: `9c1da3f2` (§4.8, §5.8, §9.4
`recovery_split.json`, D-500). D-505 is unchanged. Both findings were checked against the text first and hold.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon S4-M4: checking a restatement's `replaces` against the base (not the current split) lets a waiting split undo a later `key.recovery_off` (S1 restated under e + 1 or e + 2 after off(S0)), revive after a newer split was held, turned off and retired, or revive an already-replaced S0 when e + 1 missed both | Agree | A restatement is `conflict` once a `reset` root, another `shares` split (a different `rid`) or any `key.recovery_off` applied after its first statement, in the account's applied order (`kind: code` records and the same `rid`'s own restatements do not count); this also makes the retired-turn-off exception need the turn-off before the first statement. The adder does not restate then and drops the split; devices apply the same rule in scope order and never take a refused restatement as holding its split. Vectors for all four traces (trace 1 under e + 1 and e + 2), plus still-applied cases (racing ordinary roots; S1 off, S2, e + 1 revoking or keeping S1, restate S2; a code record between); D-500 text. Trace 3 ends with neither S0 nor S1 restatable: "not saved" shows and the person chooses again (refuse, don't merge, D-320) | `9c1da3f2` |
| Neon S4-L2.1: the two-base settling list names `key.recovery_off`, which no longer settles under the base rule and pulls against "a root names every turned-off held split in `revoked`" | Agree | Took the second of Neon's two options: in the two-base state the device's root still retires a held split a MAC-valid `key.recovery_off` names (the person turned it off), and that root settles it; otherwise names neither. Settling list now: the withheld linking split, or a root (its own included) naming one in `revoked`; a new split naming one of them does not settle it | `9c1da3f2` |
| Neon S4-L2.2: a record naming one of them does not settle two `replaces: null` bases; the withheld-link shape is missing from the parenthetical | Agree | Parenthetical now "for instance" and adds A (null) and C naming a withheld B | `9c1da3f2` |
| Neon S4-L2.3: `recovery_split.json` still says "would each be current" and doesn't pin the setup block | Agree | Vector says "the base", covers the withheld-link shape, B arriving settling it, a new split naming A leaving two bases, no new split offered, and the turned-off one retired by the device's root | `9c1da3f2` |

**Owner decisions recorded:** none new. Behaviour to flag for review: a waiting split is no longer restated after
the person turned recovery with friends off or set up another split on another device; and in the "don't match"
state a device's root retires one of the two splits if a valid `key.recovery_off` names it.

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r7 (split lifecycle simplified)

Design round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `e048019a`. Review:
`reviews/e0e-r6-neon.md` (range `7f475068..e048019a`: D-505 unchanged; S4-M4 closed; S4-M5 and S4-M6 open, stage 4
not sign off). The orchestrator asked not to patch §5.8 case by case again (rounds r3 to r6 each found new edge
cases) but to write the invariants down and replace the rules with the simplest model that keeps them. Commit:
`1bb58cf5` (§4.8 `key.recovery` and `key.recovery_off` rows, §4.9 `split-line` and `recovery-off`, §5.8, §11.1
E7 row, `recovery_split.json`, `recovery_offers.json`, a47, D-500). D-505, D-502 and D-506 are unchanged.

**Model.** Every split and every turn-off since the newest reset is one record on the account's recovery line,
numbered by `line` (plain for the server; under `line_mac`, purpose `split-line`, for a split and under the
turn-off's own `mac` for a `key.recovery_off`; E1's `recovery` MAC is untouched). The server applies only the next
number (`conflict`, D-320). The head (highest number) is what the person last chose; only a new record moves it,
roots never do. The current split is the head when it is a split held under the newest root. Each root retires every
split below the head. The adder restates its split only while it is the head. Two records with one number at the top
is "don't match"; a gap changes nothing. The `replaces` field, the base, the two-base defence, the restatement
"followed by" order rule and the retired-turn-off exception are gone. §5.8 "What the line keeps" lists the
invariants.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon S4-M5: in the two-base state, retiring the split a `key.recovery_off` names lets a withheld link (A, [B], C, off(C)) make A current | Agree | Gone with the two-base state: the head is the highest number, so the device's head is off(C) [4] with B withheld; recovery stays off, no "don't match", its root revokes A and C | `1bb58cf5` |
| Neon S4-M6: A, B (replaces A), off(B), then an honest racing root keeping A makes A current again | Agree | Roots never move the head: the head is off(B) [3] on the server and every device; A's requests and releases refused; the next informed root revokes A and B | `1bb58cf5` |

**Behaviour to flag (owner question in the report):** while the head is a waiting split (a racing root missed it),
the account has no current split; the earlier draft kept the replaced split current until the new one was restated.
A turn-off may name a waiting head. S4-M4 trace 3 (S0, S1, e + 1 missing both) now ends with S1 restated and
current, not "not saved".

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r8 (D-508: root-owned splits)

Design round by Claude Opus 5.5 (Foxglove), 2026-12-06, on `t3/revisit-lane-e` from `365d9ab9`. Review:
`reviews/e0e-r7-neon.md` (range `e048019a..365d9ab9`: the r7 line closes S4-M5, S4-M6 and all ten traces; D-502,
D-505, D-506 unchanged; new S4-H3, S4-H4, S4-M7, S4-M8, S4-M9, S4-L3, S4-L4; stage 4 not sign off). Owner decisions:
D-507 ("Pause recovery", the r7 question), then the same day D-508 ("Adopt Neon's model",
`reviews/recovery-friends-alt-neon.md`), which supersedes D-507. The round started as a patch of the r7 line (records
counted only under the newest root or its carry, a pause for unconfirmed records); the orchestrator stopped it for
D-508, and none of that patch is in the tree. D-502, D-505 and D-506 owner words are unchanged.

**Model (D-508).** A split among friends is made, replaced and turned off only by a `key.root` with the new reason
`friends`, carried in its `recovery` and retired in its `revoked`, as a code key is. The current split is the one
`kind: shares` recovery key in the newest root's roster; every other root keeps it. Shares are checked first
(`POST /recovery/shares/check`, stateless: `ok`, `stale_key`, `conflict`, `forbidden`, `bad_input`), so the signed
root is never refused for a holder change. Racing key changes compete for one epoch (D-320): the loser is discarded,
"not saved", and the friends before stay current. Step 7 is §5.7 step 3's walk. Gone: `line`, `line_mac`,
`key.recovery_off`, the `split-line` and `recovery-off` MAC purposes, additions, waiting splits, restatements, "don't
match". Stage 1 amendment, spec only (E1's bytes unchanged, checked against `crates/chorus-core/src/keys/root.rs` and
`fixtures/crypto/root_mac.json`): the reason `friends`, a device's split checks in "A root record checks out", and the
server's author check on every `key.root` but `setup` and `reset`.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Neon S4-H3: a signed-out device with an older `Kmac` and the operator forges a high-`line` record that overrides later splits, gets them revoked, blocks step 7 and uses up the line | Agree | Gone with the line (D-508): no split record exists apart from a root, and a signed-out device cannot make a root after the one that revoked it (`chain` needs the newer signing key) | `6ed45bf9` |
| Neon S4-H4: in the D-307 window (or from a keyless device) the honest server applies a garbage-MAC line record and moves its head past every honest device | Agree | Gone with the line; the server's author check on `key.root` and on the check call refuses a revoked or keyless device from the moment the sign-out root applies | `6ed45bf9` |
| Neon S4-M7: a `stale_key` retry takes the next `line` and silently undoes another device's change | Agree | Gone: a friends change is one proposal at a fixed epoch; a racing change discards it and the person chooses again | `6ed45bf9` |
| Neon S4-M8: a head split named in an adopted root's `revoked` is a fifth, unspecified state | Agree | Gone: the current split is read from the newest root's roster only | `6ed45bf9` |
| Neon S4-M9: line records verified under dropped roots outlive an approval | Agree | §4.2's approval bullet: the current split is read from the approved chain alone and an own `friends` proposal on a dropped root is settled as discarded | `6ed45bf9` |
| Neon S4-L3: the tampered-`line` vector contradicts §5.8 | Agree | Gone with `line`; `recovery_split.json` rewritten for D-508 | `6ed45bf9` |
| Neon S4-L4: step 7's own-split check, restatement wrap target, device `line` parity, stale phrasing | Agree | Gone with the line and restatements; step 7's stale "retires at the next root change" now says the `friends` root retires it | `6ed45bf9` |

**Behaviour to flag:** each friends change makes other accounts give this account new chat keys, as after a sign-out
(D-508 accepts it); other accounts see the reason `friends` (§1.2). Step 7 has one message for a replaced or
turned-off split. The check call is stateless (Neon's proposal stored one staged set per device).

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r9 (Hydrogen r8 review)

Design round by Claude Opus 5.5 (Foxglove), 2026-12-07, on `t3/revisit-lane-e` from `925f06a3`. Reviews:
`reviews/e0e-r8-hydrogen.md` (range `365d9ab9..925f06a3`: E1 bytes, owner words, wording and every trace pass but
S4-H4; stage 1 amendment and §5.8 not sign off) and, folded in at the orchestrator's request, Astra's narrowed
re-check `reviews/e0e-r2-astra.md` at `365d9ab9` (D-504 sign off; stage 3 amendments `68af40aa`, `1b9f9229`,
`8188bea9` sign off; stage 4 outside §5.8 not sign off). Status rows: stage 1 signed off with D-504, stage 3 signed
off with the restart-eligibility and D-505 amendments; D-508's stage 1 amendment and stage 4 stay awaiting reviews.
Owner words in D-502, D-505, D-506, D-507 and D-508 unchanged.

**Stage 1 amendment changes (flagged):** `setup` if and only if epoch 1 (server `bad_input`, device refuses); the
author check's revocation part on every `key.root`, a reset's pusher included (named in no applied `revoked` since
the newest reset, that reset's own included), the "holds the root below" part still skipped at `setup` and `reset`;
a device's new checks that a roster names nothing its own `revoked` names and that every `recovery` entry is in the
roster; a `friends` root revoking only the previous split and its roster naming no split but the new one (server and
device). §5.9's N (invited after every reset before it) and a left-out but unrevoked device can still start over.

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Hydrogen H1: `setup` unconstrained to epoch 1 and `reset` exempt from the revocation check let a D-307-window or left-out device advance the head | Agree | §4.8 `key.root`: `setup` iff epoch 1; revocation check on all roots, root-below check skipped only at `setup`/`reset`; §4.2 device reason check; `root.json` and `recovery_split.json` vectors (reset from a revoked device `conflict`, setup above epoch 1 `bad_input`, §5.9's N accepted); D-508 row's E0e r9 note | `709315fb` |
| Hydrogen M1: §4.2 lacks the split refusals `recovery_split.json` expects | Agree | §4.2 "A root record checks out": `friends` root's `revoked` only the previous split, no code key in `recovery`, roster no split but the new one (other roots: no split but the previous), roster ∩ `revoked` empty, every `recovery` entry in the roster; §4.8 tightened to match. Declined in part: a device-side check against names revoked by *earlier* roots for devices and tokens (reasons given then: a device's first root may come without the history, which was wrong, since D-322's walk keeps every revoked name since the newest reset; the server refuses inactive devices and dead tokens; a holder that wraps further already holds the key. The check was added in E0e r10, Hydrogen L-new-1) | `709315fb` |
| Hydrogen M2: `/recovery/shares/check` `forbidden` handling; holder count and 1:1 shares in `bad_input` | Agree | §5.8 step 2: `forbidden` → sign nothing, sync, "Your recovery friends were not saved: this device has to catch up with this account's keys first."; `bad_input` adds 2–10 holders, one share per holder, malformed `rid`; vectors | `709315fb` |
| Hydrogen M3: §4.9 "a split made later anchors at the root current then" | Agree | §4.9 and §4.2: every recovery key anchors at the root it is made with (`friends` and `code` included), drawn before that root is signed | `709315fb` |
| Hydrogen L1: "newest root whose key.recovery…" antecedent | Agree | Reworded | `709315fb` |
| Hydrogen L2: turn-off unsettled string, `friends` in §4.2's templates and "after all", step 7 anchor, "replaced it" | Agree | "Turning off recovery with friends…"; §4.2 template for `friends` with "saved after all" / "turned off … after all"; dropped-root "not turned off"; step 7 "anchored at that `friends` root"; "replaced or turned it off" | `709315fb` |
| Hydrogen L3: pin e + 1 across `stale_key`; extra vectors | Agree | Step 2: the device keeps e + 1, and a newer own root means "not saved", never e + 2 by itself; vectors for `key.share` outside a friends batch, token/code-key revocation in a `friends` root, S4-M7 | `709315fb` |
| Hydrogen L4: §5.7 "or by the next root" | Agree | "retired by the root the new one is made with, and a turned-off split by its `friends` root" | `709315fb` |
| Astra 1 (High): restored ciphertext crosses the D-501 restart boundary | Agree in part | A restoring seal under the earlier segment's key replaces a D-501 seal of that op (both orders), and the author's device moves the rest of the group; the residual with no kept copy is an owner question (Q66), default the current spec, since D-501's owner words name only never-encrypted messages and the server can't tell them apart | `9803d125` |
| Astra 2 (High): projected permissions authorize the initial historical wrap | Agree in part | Internal space: rule 4's kept intent on the writing device only; a second owner device leaves the guest out. Shared space/DM: recorded as D-509 (design, the stage 4 reviewers to check): the epoch's first recipients only follow the projected floors, since the text is still plain on the server; later grants need rule 4. Vectors | `9803d125` |
| Astra 3 (High): token-revocation `conflict` reported as lost; token root makes every space successor due | Agree | §6.9: `conflict` leaves the receipt unsettled ("not confirmed yet", no retry), applied when the device adopts its own root, discarded only on another adopted root or a dropped base; per-space D-494 exposure for the `revoke` successor; `token_revoke.json` | `9803d125` |
| Astra 4 (Medium): a message and its file across a restart | Agree | One key per message group across a restart, checked by the server from the group's stored payloads; D-501's epoch only for a wholly unsealed group; an unentitled author device leaves the op pending; vectors in both orders | `9803d125` |
| Astra 5 (Medium): restoring seal must name the exact leaf; lost blobs | Agree | Restoring seal's history epoch must cover the message's `received_at`; a lost sealed blob is uploaded again, resealed under the same key, or the op stays plain and pending; vectors | `9803d125` |

**Behaviour to flag:** Q66 (owner) for the restored no-copy residual; D-509 records the existing shared-space
behaviour as an explicit exception (if reversed, members admitted without a kept intent lose old messages at sealing
until `history` is given again); new strings "Turning off recovery with friends…", "Your recovery friends were not
saved: this device has to catch up with this account's keys first.", the `friends` "after all" lines, and the token's
"The token can no longer be used. Changing its keys is not confirmed yet." / "Disabled, key change not confirmed yet".

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r10 (Astra's D-508 review, D-510)

Reviews: Hydrogen r9 (`reviews/e0e-r9-hydrogen.md`, at `a60cf2c5`: stage 1 amendment and §5.8 sign off, Lows
L-new-1..3) and Astra (`reviews/d508-astra.md`, at `a60cf2c5`: 1 Blocker, 5 High, 4 Medium, 1 Low; both not sign
off). Scope: §5.8 and D-508's stage 1 amendment only; §9.4 (older history) is on hold and untouched. D-510 (owner,
answers Q66: "Seal with the new keys") recorded; it is §9.4's existing default, so no spec text changes. Owner words in
D-502, D-505 to D-508 and D-510 verbatim. E1's bytes unchanged: the `request` tag is untouched; `vouch` is a new MAC
label (`chorus-recovery-vouch/1`) under the same `Ka_h`, `split` a new signature purpose, both on stage 4 records.

**Stage 1 amendment changes (flagged):** the server verifies `self` on every `key.root` and, but at `setup` and
`reset`, `chain` by the applied root below's `sign_public` (`bad_input`); the roster-or-`key.device` test is stated as
a record check, not possession (§4.2 says which actor checks what). A device's root check adds: its roster names
nothing a root below it since the newest reset revoked, and each `recovery` entry has a rid no root below it since
the newest reset revoked or carried. §5.9 step 3: an N named in a winning root's `revoked` (or signed out) keeps its
reset unsettled, keeps the code for now and is sent to a new device invite, distinct from a lost race it may retry.
Wording: "holds no split" (L-new-3), "neither named in the roster nor added by an applied `key.device`" (L-new-2).

| Finding | Verdict | Fix | Commit |
| --- | --- | --- | --- |
| Astra 1 (Blocker): a keyless N has no independent evidence that the split and anchor are its account's | Agree | Each `key.share` carries `split` = the split's `alg`, `public`, `threshold`, `holders` and a `split` signature by the `friends` root's own `G` (new §4.9 purpose); each holder device checks it against the account's verified chain (§4.7) and keeps its copy ("What a holder keeps"), refusing a split a later `friends` root or reset retired. Each release carries `vouch` = HMAC under `Ka_h` (label `chorus-recovery-vouch/1`) over account, request id, N's device and seal key, holder, rid, `alg`, `public`, `threshold`, `holders` and anchor, computed from the holder's own copy. N accepts a split and anchor only with `threshold` distinct agreeing vouches; disagreement is never settled by majority ("answers don't match", nothing adopted). Soundness checked: 80-bit code, online guess only through a person typing once per holder device, direction separated by label, request id and device bind against replay, fresh codes per request; residuals stated (TOFU pins of `threshold` holders; a signed-out device's earlier `friends` key only against holders kept from every later root) | `8764c920` |
| Astra 2 (High): author check records an addition, not possession | Agree | Server verifies `chain` by the root below's `sign_public` (and `self`), so only a holder of the root below takes the next epoch on an honest server; §4.2 states which actor checks what; vectors for a recovering device's applied addition (accepted) and a garbage-MAC addition (refused), reset exemption kept | `8764c920` |
| Astra 3 (High): start over again after a reset that revoked N loops forever | Agree | §5.9 step 3: N named in an applied `revoked` since the newest reset, or signed out, can't start over or be approved; it says so and points to a new invite; a lost race that doesn't revoke N keeps the retry; `root.json` vectors in both cases | `8764c920` |
| Astra 4 (High): after a lost race the old friends are not always current | Agree | Step 3, the race paragraph, turn-off and the remake bullet: the current split is what the winning root left (friends before / winner's friends / none / none after a reset), shown however late the loser learns; D-508's owner words unchanged in DECISIONS, the general rule in its E0e r10 note; vectors for replacing and disabling devices in each order, a reset, late delivery | `8764c920` |
| Astra 5 (High): a holder's normal key rotation has two outcomes | Agree | Separate outcomes: rotation takes part as before (opens through `prev`, no offer, 2 of 2 stays usable); reset still delivered and notified but can't open, offer shown; unfollow/block cut off at once (D-506), offer shown; fixture fixed | `8764c920` |
| Astra 6 (High): a missing wrap reported as retirement | Agree | Step 7: retirement only on positive evidence (a later root with signed reason `friends`, or a `reset`); a missing or unopenable wrap or a chain gap keeps N keyless, keeps the secret and syncs again ("Still getting this account's keys…"); vectors | `8764c920` |
| Astra 7 (Medium): no historical rid freshness check on devices | Agree | §4.2: a root's roster names nothing revoked since the newest reset, and a new `recovery` rid none revoked or carried since then, checked bottom-up on a first walk; scope stated (the server's all-time unused-rid check covers before the reset); vectors for reintroduction after an intervening root, apart from a bare roster reference | `8764c920` |
| Astra 8 (Medium): the warning and a concurrent split have no common freshness check | Agree | The unfollow, remove-follower and block ops carry `recovery_seen` (the warned split's rid); from E7 the server refuses one whose other account holds a share of a different current split (`conflict`), and the device warns again. No new step for the person in the normal flow, so no owner question. DATA_MODEL's op rows gain the field with E7 | `8764c920` |
| Astra 9 (Medium): release lacks a live-request check; N lacks an expected-request comparison | Agree | Step 6: stored only while the request is open (else `conflict`, "This request was cancelled or has expired."); step 7: N uses only its own request's answer and drops releases of another request (the vouch binds the request id too); vectors | `8764c920` |
| Astra 10 (Medium): fixture expectations beyond device evidence | Agree | Share-batch completeness is server-only (`bad_input`), with reader vectors that an incomplete delivery is not refused; "can only withhold" and "a signed-out device changes nothing" qualified to the real chain, naming stage 1's false-continuation limit; S4-H3 adds the earlier offline observation and its correction on approval | `8764c920` |
| Astra 11 (Low): stage 3 restart enumeration omits `friends` | Agree | §4.4's ordinary-root list adds `friends`; `restart_chain_since_reset` adds a `friends` root with and without an exposed head | `8764c920` |
| Hydrogen L-new-1: false premise in the r9 triage; device check against earlier revocations | Agree | Device check added (Astra 7); the r9 triage row now marks the withdrawn reason | `8764c920` and this commit |
| Hydrogen L-new-2: "holds no wrap of the root below" wording | Agree | Step 2, `root.json`, `recovery_split.json` now say "neither named in the roster nor added under it by an applied `key.device`" | `8764c920` |
| Hydrogen L-new-3: "its `recovery` none" | Agree | "its `recovery` holds no split" (§4.2, §4.8) | `8764c920` |

**Behaviour to flag:** new strings "This recovery share is no longer in use.", "This request was cancelled or has
expired.", "Your recovery friends' answers don't match. Use your recovery code, or ask again.", "Still getting this
account's keys…", and §5.9's "Another of your devices started this account over, or signed this device out, at the
same moment, so this device can't finish starting over. Keep the recovery code shown here for now. Ask for a new device
invite: approve that device from the one that signed this one out, or start over on it."; a second warning if another
device saved new friends while this one was warning. Not changed (out of scope, noted): §5.7 step 3 reads a code
root with no wrap to the code key as "replaced" the same way (stage 1, signed off); API.md's release and request shapes
gain `vouch`, and DATA_MODEL's follow/block ops `recovery_seen`, when E7 is built.

**Verification:** docs only; no builds, `scripts/verify.py` not run (it starts cargo).

## E0e r11 (simplified models, D-511 to D-514)

The owner chose product limits that replace two looping sections with simpler models (NUMBERS.md D-511 to D-514;
the quoted answers are the owner's words, recorded verbatim in DECISIONS). Each part is its own commits. E1's bytes
unchanged: `crates/chorus-core/src/keys` and `fixtures/crypto` untouched; a root's `reason` is `lp(reason)` free text
in E1 (only `reset` is special), and E1's `check_kind` (2 ≤ threshold ≤ holders ≤ 10) and `shamir::recover` stay as
built (E7 narrows the first; §5.8 no longer uses the second's subset search).

### Part A: §5.8 recovery with friends (D-511, "Always any 2 friends")

Built on Neon's split commitment (`reviews/recovery-trust-neon.md`, Limit 1). 2 to 5 friends, threshold always 2;
the split's id `rid` is SHA-256 over the account, the anchor (`e₀`, `G_e₀`), `public` and each friend's (account,
`x`, share hash); the `friends` root's reason is `friends:<rid>` (turn-off: `friends:<random>`); the `split`
signature is gone; `vouch` = request fields + `rid`. Deleted: the Advanced threshold picker, the threshold
warnings and the capped "any T of N" remake, the `split` signature purpose and its holder/server checks, seven
`vouch` fields, the 252-subset search, the two-quorum "answers don't match" rule and message, and the r7/r8
"What it keeps" invariant list (its content now sits in "The current split" and "Racing another key change").
§5.8: 308 lines → 285; the fixtures for §5.8 113 → 134 lines (new cases for every finding below, old threshold
and signature cases removed).

**Stage 1 amendment changes (flagged):** `key.root.reason` gains the form `friends:<43 characters>` (server:
`bad_input` otherwise; a `friends` root's tag is its new split's rid, or no record's rid when turning off; a
device checks the same). §4.2 (who checks what), §4.8 (`key.root`'s `chain` note) and §8.2 now say one thing: the
server verifies `self` and `chain` with public keys, the only signatures it verifies; a `chain` that verifies shows
that the root below's signing key authorized the public statement, not that the pushing device holds that root
(a signature names no device and can be passed on) nor that `mac`, `roster`, `revoked`, `wraps` or `recovery`
are right or usable (devices check those). §8.2's "can't check a signature" now names this one exception.

| Finding (`reviews/d508-astra-r10.md`) | Verdict | Fix |
| --- | --- | --- |
| 1 (Blocker): N takes the quorum from the record it authenticates; code channel unspecified | Agree; impossible by construction | The number needed is 2, fixed in the app, never read from a record or asked (D-511). N's screen says to read each friend their own code outside Chorus and never give one person two codes. §5.8 "What it holds against" states why fewer than 2 dishonest friends with the operator can't make N adopt a false account (two valid releases need two codes, so two people; the honest one vouches only for the rid the account's root signed; the rid fixes every share, so the other release counts only if genuine) and plainly that 2 can |
| 2 (High): an old signing key can certify a second split at `e₀`; TOFU direction reversed | Agree | The split is named in root `e₀`'s signed statement; a holder device that verified `e₀` refuses any other statement for it (§4.7), whatever later roots it has seen. Residual stated exactly: a holder device that had not verified `e₀`, shown a false `e₀` by a device signed out since with the operator, counts as a dishonest friend; remaking the split later does not change that for a device that has verified none of the later roots (Neon's "closes completely" claim not copied: the operator can withhold the later roots). TOFU direction corrected (a holder that pinned a false key risks what it sends the account) |
| 3 (High): server `self`/`chain` overstated; §8.2 contradicts §4.8 | Agree | Stage 1 amendment above; fixture: a root whose `chain` verifies but whose `mac` or wraps no device accepts is applied by the server and refused by devices |
| 4 (Medium): two-quorum disagreement not observable; wait vs fail ambiguous | Agree | Rule and message deleted. Each release is valid (vouch under that friend's code, share matches its hash in `rid`) or ignored; three states: waiting, recovered (2 valid), expired or cancelled |
| 5 (Medium): 7-day deadline not enforced by N; code erasure unclear | Agree | N records `until` (its own clock + 7 days, kept across restarts), takes releases only before it, erases every code at 2 valid releases, at `until` and at cancel; syncing afterwards uses the opened secret (or kept `Kf` if the record must be read again), never a new vouch |
| 6 (Medium): a reset is not on the `chain` walk; a forged reset is not proven retirement | Agree | Step 7's second outcome: roots since the newest reset starting above `e₀` → "This account may have been started over on another device. Use your recovery code, or start over.", nothing adopted, never "no longer active"; gaps and missing wraps stay retryable |
| 7 (Medium): `recovery_seen` tracks the rid but not eligibility | Agree | `recovery_seen: {rid, left}`; `left` counted by follows and blocks only, as the server counts (a friend's reset, which the server can't see, is never in it, so it never wedges an op); fixture: two devices each unfollowing a different friend of 3 |
| 8 (Medium): a holder can't authenticate its own share | Agree | `rid` commits to each share's hash; the holder checks its decrypted share against it before showing "You hold a recovery share"; N checks every release the same way, so no combination search |

Neon's proposal checked rather than copied: its share hash also bound `e₀` (redundant, `rid` binds it; dropped);
its `recovery_seen` carried the sorted eligible ids (a count is enough for the warning's truth, and a list would
differ from the server's view on a friend's reset); its "how many friends" question and its residual for a
forgotten threshold disappear under Limit 1.

**Behaviour to flag:** new strings "Pick 2 to 5 recovery friends. Any 2 of them can help you get back in if you
lose your devices.", "Call or meet each friend and read them their own code. Give each friend only the code
shown for them, and never two codes to one person.", "@b is one of your recovery friends. …" (was "@b holds one of
your recovery shares. … and you need T."), "You'll have N recovery friends instead of M. Any 2 of them can help
you recover.", "This account may have been started over on another device. Use your recovery code, or start
over."; removed: "Your recovery friends' answers don't match. …", "Your recovery friends will be any T of N …", "More
friends will have to answer …", the Advanced threshold setting, "(any T of N)" on the remake offer. Not changed:
API.md and DATA_MODEL gain `split` (description), `vouch` and `recovery_seen {rid, left}` when E7 is built.

### Part B: §9.4 older history (D-512 "Someone taps Share", D-513 "Forward what you want", D-514 "First one stays")

Built on Neon's v2 (`reviews/history-alt-neon-v2.md`) with limits L-A, L-B2 and L-C, and its answer to Q-B taken as
the agent's default (a guest seals its own old messages in a shared space). Each author makes `key.history` keys for
its own old public messages (shared spaces and DMs only), first wrapped to everyone entitled by the projected floors
with keys (D-509's rule, now under D-512); a device takes one while the author's signature counts at its head now,
else only through a share a member writes when someone taps "Share old history"; internal pre-guest messages stay
under the owner's `P` (D-513); sealing is write-once and by whole groups (D-514).

Deleted: the history epochs as `key.space_epoch` rows (their writer, entitlement, rows, server and devices rules),
"Reading grants as a due item" with the `given(H)` set, its waiting queue and the 0–30 s wait, "waiting for a history
key", the internal `P` → history reseal and its kept-intent rule, the Order-2 rule that a restoring seal replaces a
D-501 seal, and the fixtures `history_epoch.json` and `history_reading_grant.json` (replaced by `history_key.json`).
§9.4: 273 lines → 229; its fixtures 77 → 61 lines; seal modes 4 → 1 (plain → sealed, fresh or restoring); background
history loops on devices 3 → 1 (each author seals its own groups); the `key.space_epoch` row loses five history
clauses. Added: the `key.history` row and `space-history` signature (§4.8, §4.9), "Whole groups", the §10 size row.

**Stage 3 text touched (flagged; no stage 3 rule on live epochs changed):** the history clauses of the
`key.space_epoch` row were stage 4 draft text inside a stage 3 row and are removed (its `covers` field and the
`reason: history`; the statement's `covers` byte stays `u8(0)`, so a live epoch's bytes don't change); the
`key.space_grant` row gains a stage 4 pointer to `key.history`; §4.4 "Keys and epochs" no longer calls a history epoch
an epoch, §4.4 "Internal spaces" and "Entitlement" and §5.5 step 1 now say internal pre-guest messages stay under `P`
(D-513), all three stage 4 pointers; D-501's own vector (`restart_seals_never_sealed_history`, a stage 3 amendment
that is not signed off) names D-514 and gives the internal case the owner's current `P`. Left in place and never
reached: §4.4 Nested older keys' edge to a history epoch and its vector (`T → M → O` with O a history epoch), since a
history key is never key-addressed. §4.4's other sentences about history epochs (detached grants signed `via=read`,
reading grants counting at the head, entitlement to the whole `covers`) now read "history key" and hold.

| Finding | Verdict (checked at `b18a28ae` and in the code named) | Outcome |
| --- | --- | --- |
| Hydrogen B1: vouched and normal paths accept forged keys | Agree | Taking one: K's own signature must count at the head now (a revoking root of A after its signing root, or A gone, stops it) or a share's signer must be a holder of the head, entitled to all of `covers`, counting now; A must hold `after` by §4.4's H(m), which excludes `via: read` recipients |
| Hydrogen B2: omitted participants and Rule-4 recipients stranded | Agree; closed by L-A | Server requires a wrap to every entitled participant with a non-reset root (no author, a guest included, can lock members out); anyone left out or arriving later gets keys by Share old history, a person's tap, so nothing is stranded for lack of a background rule; no `given(H)` |
| Hydrogen H1: D-509 floors applied to restarted internal spaces | Agree; closed by L-C | No internal history keys at all |
| Hydrogen H2: lowered-floor wedge, wording, `H_int` | Agree | A key is usable only in the current segment, at the author's current root, with no current floor inside; new keys avoid only usable keys, so a lowered floor never wedges and a raised one only retires a key for new seals; `H_int` gone (L-C) |
| Hydrogen H3: `restore_rank`, pre-restart `P`, AD re-seal, SYNC §7.3, archive, partial groups | Agree; 1–4 gone with L-B2 | No ranks: first seal stays; a restoring seal goes back as a whole group and seals any op it kept no copy of (or whose blob is gone) fresh under the same key, so file fields and AD stay consistent; whole-group savepoints with per-group answers; the archive moves whole groups; a partly sealed group (damaged server only) is finished under its own key or left plain |
| Hydrogen H4: §4.8/§4.9 contract, `to = key:`, D-504 lengths, `seal_key` guards | Agree | `key.history` row and `space-history` bytes; key-addressed grant of a history key `bad_input`; lengths by algorithm; internal → `P`, no epoch → plain scope, `seq` below epoch 1's; "public" is `PUBLIC_MESSAGE_SQL` (checked: `visibility.rs` treats a thread under a non-public message as non-public) |
| Hydrogen M1: per-author size | Agree, own numbers | ~400 + 235 bytes per recipient per key; §10 row and §9.4 What is left (50 authors × 5 ranges × 50 people ≈ 3 MB); I did not copy v2's ~430 figure |
| Hydrogen M2: one attachment listed by two messages | Agree (checked: `ingest.rs` checks only the owner) | `P` if any listing message is not public, else the earliest listing message's group only |
| Hydrogen L1/L2 | Agree | D-510 cited; D-509 sentence in What is left; `space_history` rebuilt from the log; key records are never archived (§4.8); author = op account checked |
| Neon r9 N1: Order-2 restoring seal | Closed by D-514 | First seal stays; a replica that can't open the newer payload keeps its copy and lists nothing |
| Neon r9 N2: stale vector | Closed | `restart_seals_never_sealed_history` now matches D-514 (its "if first, wins" was right under write-once) |
| Neon r9 N3: internal second device, kept intent, D-509 residual | Closed by D-513 and What is left | |
| Neon r9 N4: cross-segment rule-4 grant for H0; internal partial group | Closed | No history key crosses a restart; a partly sealed group is finished only under its own key by an author device holding it, else left plain |
| Astra r2 1: restoration changes who can read | Owner decided (D-510, D-514) | Stated in What is left; no person-facing warning is possible (it follows an operator restore) |
| Astra r2 2: projected permissions for initial wraps | Owner decided (D-512 keeps the rule) | Internal spaces have no history keys |
| Astra r2 3: token revocation | Out of scope (closed per Neon r9) | |
| Astra r2 4: a message and its file across a restart | Closed | Whole groups in one transaction |
| Astra r2 5: exact leaf on restore; lost blobs | Closed | Restoring seal names a key of the op's author whose `covers` holds the message; blob rule kept |

Not copied from v2: its `after_grant` field (§4.4's H(after) already requires a counting admission, so a reader needs
no pointer); its claim of "~11 rules (~75 lines)" (the written section is longer, mainly the carried-over Replicas,
Files and Exports text); its overlap scope by `sig.e` is kept but stated as "usable" so devices and server read it
the same way.

**Behaviour to flag:** new strings "Waiting for someone to share old history", "Share old history", "Share old
history with @p? They'll be able to read the messages from before this chat was encrypted that you can read.",
"Earlier messages here are private to @o." (replacing D-479 Q56's line that older history arrives later). A later
member, a person who sets up or resets later, and sometimes a newly linked phone now wait for a member's tap (D-512);
a guest can't tap it; a share stops serving devices that hadn't opened it once its signer leaves or signs out a
device. Not changed: API.md (`key.history`, per-group `POST /ops/seal` answers) and DATA_MODEL (`space_history`) when
E6 is built.

**Verification:** docs only; no builds, `scripts/verify.py` not run.

## E0e r12 (Hydrogen and DeepSeek r11 reviews)

Reviews at `25739cc8`: Hydrogen (`reviews/e0e-r11-hydrogen.md`: 2 High, 4 Medium, 1 Low with four parts; not sign off)
and DeepSeek (`reviews/e0e-r11-deepseek.md`: 2 High, 3 Medium, 4 Low, its finding 8 raised to High after reading
Hydrogen; not sign off). Owner decisions D-511 to D-514 unchanged; no new mechanism, no new owner question. Docs
only: `crates/` and `fixtures/` unchanged. §5.8: 285 lines → 293 (step 7's cancel, the sign-out residual); §9.4:
229 → 247 (the counting test written out, the Share condition, the whole-group answers, the file trade-offs).

**Where the two reviews disagree** (DeepSeek's "After reading Hydrogen's review"), decided:
- `key.space_grant`'s account-addressed branch (Hydrogen 6 calls it stale wording, DeepSeek 1 a High): **DeepSeek is
  right.** As written the branch requires an epoch kid, an epoch statement as `target`, a signed role and term, and
  reads `via: read` as "no holder authority", so an honest server refuses every share `bad_input` and the signed
  bytes are undefined. That is a refusal, not a word, so it is fixed as a High (below).
- §4.4 Older epochs are for reading (Hydrogen 6: wording; DeepSeek 3: a taking path): **DeepSeek is right.** Its
  key-addressed clause is a rule devices run, so it now says outright that a history key is taken by none of its
  paths, and a device shown a key-addressed grant of one ignores it.
- D-510/D-514 restore convergence (Hydrogen's summary: clean; DeepSeek 2: §4.4 contradicts it): **DeepSeek is
  right.** §9.4 and both vectors were consistent; §4.4's boundary prose (two places) still said only never-encrypted
  messages cross. Fixed in §4.4, which is the loser under DECISIONS > spec.
- A guest's own history key (DeepSeek 8 Low, raised to High; Hydrogen 1 High): **one finding, High**, fixed once.

**Stage 3 text touched (flagged for the stage 3 reviewers):** §4.4 Start new chat keys' boundary (both places) now
lets a message that is plain on the server cross: never encrypted (D-501), or an older backup's restored plain copy
of a once-sealed message not re-sealed first by its author (D-510, D-514); a message whose stored copy is sealed
stays on its side. Nested older keys' edge to a history epoch and `space_due.json`'s history sub-case are removed;
the detached-grant sentence no longer names a history epoch; Older epochs are for reading says a history key is not
taken by any of its paths. The `key.space_grant` row's account-addressed and key-addressed branches exclude a
`key.history`, and the history share is a separate stage 4 branch. No live-epoch rule changed; the `space-grant`
bytes of every epoch grant are unchanged (a history share signs `via` = `history`, so its bytes never equal one).

| Finding | Verdict | Fix | Fixture case |
| --- | --- | --- | --- |
| Hydrogen 1 / DeepSeek 8 (High): *Taking one* reads a guest author's key through §4.4's member-only counting rule, so no member takes it; "unless a cut attests K" is undefined | Agree | §9.4 Taking one writes the test out and says it is its own, not §4.4's grant-signer rule: K verifies under A's pinned chain at `sig.e`; A is a row of H(`after`), member or guest, `sig.e` at or above A's signing floor; A still a participant; no verified revoking root and no shown unaccepted reset of A above `sig.e`. The cut clause is gone (a cut never hashes a `key.history`). A share still needs a member signer (§4.4's rule, D-492) | `history_key.json`: guest author's key taken by members, then shareable; guest gone or with an unaccepted reset → not taken; a cut changes nothing |
| Hydrogen 2 (High): reset then rotate wedges the author (`conflict`) | Agree | `key.history` row: anyone with an applied `reset` anywhere on their chain may be left out (the server can't tell whether the author accepted it), not only one whose newest root is a reset; a participant who never reset must still be wrapped | `history_key.json`: reset at 5, sign-out at 6, left out → applied; never-reset left out → `conflict`; later share once accepted |
| Hydrogen 3 (Medium): Share old history ignores the recipient's post-reset keys | Agree | §9.4 Sharing: the button shows unless something counting reaches the person now, a wrap in `grants` while K's signature counts or a counting share, addressed to a key on their chain since their latest reset | `history_key.json`: wrapped at `X₁`, reset to `X₂` → shown; share to `X₂` → not shown; share to `X₁` → still shown |
| Hydrogen 4 (Medium): §5.8 residual misses a holder that verified `e₀` but not a later sign-out | Agree | What it holds against: any holder device that has not verified the sign-out root (or one above it), whether before `e₀` or after; the false root can be a `friends` root naming another split; remaking after the sign-out helps only devices that verify a root at or above it | `recovery_split.json`: verified `e₀`, not `e₀ + 1` → takes the false split (stated limit); verified real `e₀ + 1` → refuses; after a remake above the sign-out → refuses |
| Hydrogen 5 (Medium): §4.2 lacks the split bounds and the `friends:<tag>` shape | Agree | §4.2 "A root record checks out": `reason` one of §4.8's seven forms, `friends:` plus exactly 43 characters of canonical base64url; a split has `threshold` 2 and 2 to 5 distinct holders (E1's wider `check_kind` stays as built) | `recovery_split.json`: threshold 3, 6 holders, no tag, wrong length (already), and 43 non-canonical characters, each refused by a device |
| Hydrogen 6 (Medium): Nested older keys' history edge and vector; "history epoch" wording | Agree (and see DeepSeek 3 for `:1904`, DeepSeek 1 for `:3152`) | Edge and `space_due.json` sub-case removed; Nested older keys says a history key is never O; "history epoch" gone from §4.4 (detached grants, Entitlement, both boundary places), §4.8 and the restart vector; the stage 3 status row records it | `history_key.json`: a key-addressed grant naming a history key as `kid` or `key:<kid>` → `bad_input`, never taken; `space_due.json` T → M → O without the history variant |
| Hydrogen 7a / DeepSeek 7 (Low): `space_history` missing from Server tables | Agree | Added to §4.8's list (stage 4, E6) | `history_key.json`: rebuilding `space_history` from the log gives the same rows |
| Hydrogen 7b (Low): an author who left and came back without `history` can't seal its own old messages | Agree (checked: `visibility.rs` `history_sql` always serves an account its own messages) | The author's own floor is aside in the `key.history` row and §9.4 Ranges and Then: a key seals only its author's messages | `history_key.json`: own floor inside → applied and wrapped to the author; another's floor inside → `conflict` |
| Hydrogen 7c (Low): "each still plain, else `bad_input`" against `already_sealed` | Agree | Whole groups: every still-plain op of the group; a group held wholly sealed answers `already_sealed` (or `200` with the same payloads); partly sealed is the existing case | `old_message_ops.json`: a whole group already sealed by another device → `already_sealed`, never `bad_input` |
| Hydrogen 7d (Low): restoring seal of internal space ops under `P` "sealed before it had epochs" | Agree | Restoring seal: the author's applied `P` when the space is internal (D-513), whenever restored | `reseal_race.json`: internal `space.create` and `channel.create` under the owner's `P`, restored after the space gained epochs → accepted |
| DeepSeek 1 (High): "Share old history" can't be written: the `key.space_grant` row refuses it and its signed bytes are undefined | Agree | One definition: a **history share**, its own branch of the `key.space_grant` row: `kid` an applied `key.history`, `target` its reference, `via` = `history` (a new value, so `read` keeps its stage 3 meaning and the bytes never equal an epoch grant's), no role or term (signed as empty text), the signer a present member with its `by_term`, the recipient entitled to all of `covers`, current segment, none of the epoch/role/term/Nested checks. §4.9's `space-grant` row and §9.4 (Taking one, Sharing) name the same shape; the `key.history` row points to it | `history_key.json`: share statement bytes; applied; `via: read` on a history kid and `via: history` on an epoch `bad_input`, guest signer and unentitled recipient `forbidden`, `to = key:` `bad_input`, old segment or old exchange key `stale_key` |
| DeepSeek 2 (High): §4.4's restart boundary forbids D-510/D-514's crossing | Agree | §4.4 Start new chat keys (both places) states the rule: a message plain on the server crosses, never encrypted or an older backup's restored plain copy not re-sealed first; a stored sealed copy stays on its side | `restart_seals_never_sealed_history` (already tested P1 under H; now listed as the case for this prose) |
| DeepSeek 3 (Medium): §4.4 still opens a history key through a key-addressed grant | Agree | Older epochs are for reading: a history key is taken by none of its paths, only by §9.4 Taking one; a key-addressed grant of one is ignored; the key-addressed row branch refuses a `key.history` as `kid` or target | `history_key.json` (as Hydrogen 6) and privacy a47: a key-addressed history grant under the live epoch, which no device takes |
| DeepSeek 4 (Medium): the "usable" parenthetical strands first recipients after an ordinary root change | Agree | Parenthetical rewritten: an older root's key is not used for new seals but still counts for taking while its signature does; adding a device strands nobody | `history_key.json`: A adds a device; a first recipient's unopened device takes K directly; A's new seals use a new key |
| DeepSeek 5 (Medium): §8.2 doesn't admit a history key as an envelope key | Agree | §8.2: the `KeyRule` list and "every key id the server compares" name `key.history` for an old public message op sealed in place or restored; a new write naming one `stale_key` | `old_message_ops.json`: ingest accepts the history key on a seal; a new write naming one → `stale_key` |
| DeepSeek 6 (Low): step 7 outcomes 1 and 2 leave the request open and codes live | Agree | Both outcomes: N cancels the request, erases every code, the releases and what it opened, offers the recovery code or Start over | `recovery_request.json`: both outcomes delete the request, free its place, erase codes, offer the code and Start over |
| DeepSeek 9 (Low): the file trade-offs are not in What is left | Agree | What is left states both: a file under `P` when one listing message is not public, and one sealed only with its earliest public group | `old_message_ops.json` (cases already there) named as the stated trade-offs |

**Strings:** none new or changed. Step 7 outcomes 1 and 2 now offer the recovery code and Start over with their
existing messages; "Share old history" shows in more cases (after a recipient's reset) and in one fewer (after an
ordinary root change of the author, the first recipients take the key themselves).

**Verification:** docs only; `git diff 25739cc8 -- crates fixtures` empty; no builds, `scripts/verify.py` not run.

## E0e r13 (Hydrogen and Seaglass r12 re-checks)

Re-checks at `1c9c8462`: Hydrogen (`reviews/e0e-r12-hydrogen.md`: 1 High, 1 Low with three parts; not sign off) and
Seaglass (`reviews/e0e-r12-seaglass.md`: 1 High, 2 Medium, 1 Low; not sign off). Both close every r11 finding in
ENCRYPTION.md. Owner decisions D-511 to D-514 are unchanged (D-512's agent clause is updated, its owner words
are not). No new mechanism. One new owner question (Q67, wording only). Docs only: `crates/` and `fixtures/` are
unchanged. §9.4: 247 → 254 lines (the guest author's member wrap, two *What is left* clauses).

**Hydrogen 1, the rule chosen.** Of the three ways the brief named, the server-checkable one: a guest author's
`key.history` must wrap at least one current member (`conflict` otherwise). A member author satisfies it with its
own wrap.
- *Rejected: "a reset member may be left out only while the author hasn't accepted the reset".* The server can't
  see what the author's person accepted (that is why r12 widened the test), so a dishonest guest could still
  claim it hasn't accepted and leave every member out.
- *Rejected: the conditional form ("whenever an entitled member with keys exists").* It leaves the keyless case
  open: a guest that makes a key while no entitled member has keys strands every member who sets up later,
  because a guest can't share (D-492). The unconditional rule makes the guest wait instead.
- *The honest guest:* when every entitled member is keyless, or has a reset or key change its person has not
  accepted, its device makes no key. Those messages stay plain, and the server already serves them to the
  members. It makes the key once its person accepts one member. That member can then share the key to the
  others. r12's reset-then-rotate fix stays: the other reset members may still be left out.
- *The dishonest guest:* a key with no member in `grants` is `conflict`. A member's wrap must be at that
  member's current exchange key (the row's existing `stale_key` check), so it is one the member's devices can
  open, unless the guest puts a `c` there that doesn't open. The server can't tell (§8.2). That hides only the
  guest's own old messages, which deleting them would do anyway. *What is left* now says so.

| Finding | Verdict | Fix | Fixture case |
| --- | --- | --- | --- |
| Hydrogen r12 1 (High): a guest author can leave out every member who ever reset; no member can then get the key, since guests can't share | Agree | The `key.history` row: a guest author's `grants` must include at least one current member, else `conflict`. §9.4 *First recipients*: a guest that can wrap no entitled member makes no key and waits; the messages stay plain. *What is left*: both residuals. Reasoning above | `history_key.json`: every entitled member reset (long ago or not yet accepted), guest-only key → `conflict`; the same key with one member → applied, and that member's share reaches the others; a guest that has accepted no member's reset, or that has no entitled member with keys, makes no key and the messages stay plain; a member author leaving out every member who reset → applied |
| Hydrogen r12 2 (Low, three parts): D-512's stale agent clause; §4.9's wrap table has no row for a history key; a history share's `bad_input` clause doesn't name a stray `role`/`term` | Agree | (1) Same fix as Seaglass 1 and 2. (2) A wrap-table row: a history key to an account, `what` kid(`K`), `to` `account:<id>/<exchange kid>`, context `space:<id>`. (3) The history-share branch: a `role` or `term` present is `bad_input` | `history_key.json`: a history share with a `role` or `term` → `bad_input`. The wrap context is already covered by the existing `space-history` and share cases |
| Seaglass 1 (High): D-512's agent clause says `via: read` | Agree | D-512's agent clause (owner words untouched) now names the history share: `via: history`, the `key.history` kid and its exact reference as `target`, no role or term, to the current exchange key, current segment, a present member's signature, never a guest's | None needed: DECISIONS text only; the share's cases are in `history_key.json` already |
| Seaglass 2 (Medium): D-512's agent clause says "non-reset root" | Agree | The same clause now gives the r12 rule (wrap everyone with an applied root and no applied `reset` anywhere on its chain; anyone who ever reset, or has no root, may be left out) plus r13's guest rule | `history_key.json`'s reset-then-rotate case (r12) is the one this matches |
| Seaglass 3 (Medium): `history_key.json`'s refused list says "a floor inside" | Agree | Now "another participant's floor inside", matching the row and the own-floor case | `history_key.json` (the refused list itself) |
| Seaglass 4 (Low): the three Start new chat keys confirmations name only never-encrypted messages | Agree it's incomplete; the strings are unchanged | Strings a person sees need the owner (AGENTS.md). Owner question Q67 proposes wording; the current strings stand until it is answered. §4.4 notes, beside the first string, that the strings don't name restored plain copies and points to Q67. The rule itself was already right (r12) | None: wording only. The rule's case is `restart_seals_never_sealed_history` (unchanged) |

**Stage 3 text touched (flagged for the stage 3 reviewers):** §4.4 Start new chat keys gains one note after the
first confirmation string (pointing to Q67); no string or rule changed. The `key.space_grant` row's history-share
branch (stage 4) adds `role`/`term` to its `bad_input` list. §4.9's wrap table gains a stage 4 row. No live-epoch
rule or signed byte changed.

**Strings:** none changed. Proposed in Q67 (owner to approve). The "Share old history" button's own conditions are
unchanged. A guest's device may now make a history key later than before (after its person accepts a member).

**Verification:** docs only; `git diff 1c9c8462 -- crates fixtures` empty; no builds, `scripts/verify.py` not run
(a deploy gate's timing tests needed the machine quiet).

## E0e r14 (Hydrogen and SubQ r13 re-checks, D-518)

Re-checks at `db1919fb`: Hydrogen (`reviews/e0e-r13-hydrogen.md`) and SubQ (`reviews/e0e-r13-subq.md`) both sign
off. SubQ raised two Lows; the owner answered Q67 (D-518). No rule widened, no new mechanism, no new owner question.
Docs only: `crates/` and `fixtures/` are unchanged. §9.4: 254 → 268 lines (the *What is left* residuals, one
clause in *Sharing old history*).

**SubQ 1, the choice: (a), document; (b) not taken.** (b) would let *Taking one*'s wrap branch accept `K` when it
verifies at `sig.e` under `A`'s pinned chain and `A` held `after` then, with no check that `A` still counts. That
is a few lines, but it opens a trust hole:
- *Taking one*'s liveness checks are what stop a stale signing key. A sign-out is a revoking root, and so is a
  reset once accepted (§4.4 "For a signer that has reset"). Either one says the old root's key may be in
  someone else's hands. With (b), that key and the operator could make a new `K` naming an old `after` (one
  `A` held), wrap it to members and seal `A`'s still-plain old messages under it. Members' devices would take it,
  which §9.4 says cannot happen ("a new history key needs A's current signing key").
- A device can't tell a `K` made before the sign-out from one made after it without trusting the operator's
  applied times. So the check can't be narrowed to "made while `A` counted" either.
- The loss is bounded. It needs the author to stop counting before any wrapped member's device syncs. It hides
  only that author's old messages. A guest let back in with no revoking change counts again.

So the residual is stated, not removed.

| Finding | Verdict | Fix | Fixture case |
| --- | --- | --- | --- |
| Owner D-518 (answers Q67): keep the Start new chat keys confirmations' current wording | Applied | D-518 in DECISIONS (owner, 2026-12-07, NUMBERS.md text plus an agent's note); Q67 removed from the table and listed as answered; §4.4's note now reads "D-518: the shown text stays as is; the rule covers restored plain copies"; the stage table's r13 entry says Q67 was answered | None: wording only. The rule's case `restart_seals_never_sealed_history` is unchanged |
| SubQ r13 1 (Low): a member wrapped in a guest's key can't take it once the guest leaves or resets before that member's device opened it, and no member holds it to share; the `key.history` row's "no author ... keeps members from its old messages" overclaims | Agree; (a) | The `key.history` row: the claim is now "makes a key that leaves out an entitled member who never reset", plus a note that a wrap is taken only while the key's signature counts, pointing to *What is left*. §9.4 *Sharing old history*: the wrapped members can share a guest's key only once their devices have opened it, which needs the guest to still count. *What is left*: that residual (any author who leaves, signs out a device or resets; a member author can still share, a guest can't), why it stays (reasoning above), and the single-holder residual (if every member whose device opened a key leaves, is removed, or loses or resets its devices before sharing, the rest never get it) | `history_key.json`: a guest's key `[G, M]` with `M` offline; `G` leaves, signs out a device or resets first → not taken, no Share shown, messages waiting. `M` opened it first → `M`'s share reaches the others. `G` let back in with no revoking change → taken again. `M` the only opener, leaving before sharing → the others never get it |
| SubQ r13 2 (Low): "a `role` or `term` present" doesn't say whether `null` counts | Agree; chose "non-null" | The history-share branch: "no `role` and no `term` (each absent or null, signed as empty text)", and `bad_input` for "a non-null `role` or `term`" (a null one is read as omitted). Why non-null: §4.9 already signs `lp(term, empty if null)` and an empty `role` for a history share, so null and absent sign the same bytes and accepting null adds no ambiguity. It also spares clients whose serialisers emit optional fields as null | `history_key.json`: a non-null `role` or `term` → `bad_input`; both null → applied, with the same bytes as the share with both omitted |

**Stage 3 text touched (flagged for the stage 3 reviewers):** only §4.4's note beside the first Start new chat
keys string (now D-518). No string, rule or signed byte changed.

**Strings:** none changed (D-518).

**Verification:** docs only; `git diff db1919fb -- crates fixtures` empty; no builds, `scripts/verify.py` not run
(a deploy gate is running).
