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
| 2. Audiences and whose word counts in an account | §4.3, §4.5, §4.6, §4.7, §4.11's account half, §5.3, §5.4, §6.2 to §6.5 | E4 | Not signed off; direction below |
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
