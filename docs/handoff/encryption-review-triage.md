# ENCRYPTION.md review triage (2026-11-15, claude-fable-5.2, lane A)

Gemini 4 Argon (High, via Antigravity) reviewed `docs/ENCRYPTION.md` read-only on 2026-11-15, the
design's first independent review. Its full text (23 findings) is not committed: it is in
`F:\DunBuild\revisit-scratch\reviews\encryption-review-2026-11-15.md` and in T3 thread
`thread:delegated-task:command%3Amcp%3A94cad3e5-95a7-4085-a4e0-2492e5fbe351%3Adelegate-task%3A3a81d77a-d6ca-4e37-9971-6e0bda298cae`.
Its line numbers do not match the file; find each place by section.

This file records what was checked, so nobody re-checks it. **Confirmed** = I read the section and
the finding follows from the text (or the code). **Wrong** / **Overstated** = checked and it does
not hold as written. **Not checked** = only the review says so; whoever revises the design checks
it first. Nothing here has been fixed. The revision is board row E0b and is lane B's, before E1:
E1's fixtures fix the associated data, key-id length and wrap contexts, which three findings
change.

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
| 20 | "Restore pushes skip the epoch check" (§8.2) | Partly | The server already limits restore pushes to a reconcile window (`ingest::restore_open`). The document should say the check is skipped only inside it |
| 7 | A device that already holds an op in plain "replaces its stored wire copy and keeps its opened copy" on a `resealed` frame without opening the new one (§9.4) | Confirmed (text) | It should open and compare before replacing |
| 11 | Key ids are 8 bytes (§4.9) | Overstated | Two of an attacker's own keys collide at 2³²; hitting an existing key id costs 2⁶⁴. Still cheap to widen, and the length is in E1's vectors, so decide before E1 |
| 17 | A guest of one internal channel holds the whole internal space's key (§4.4) | Already open point 5 | The review argues for the alternative (a key per guest channel) |
| 8 | Two devices racing to write an epoch: the loser's dependent ops in the same batch (grants, cards, an audience ring sealed under the losing root) may still be applied | Not checked | |
| 9 | The service worker must unwrap per-post item keys and multi-audience wraps, which §6.2 does not give it; after an epoch change it cannot open anything until a tab opens | Not checked | Plan §8 already lists web push under encryption as not prototyped |
| 16 | After a removal, profile parts are not resealed under the new audience epoch as cards are (§5.4); a later follower can walk `prev` back to keys that open posts narrowed before they followed | Not checked | |
| 22 | An attachment is written before its message or post, so neither the device's rule nor the server can tell which key it must be sealed under; §3.5 and §4.5 disagree on how cards are sealed | Not checked | Blocks E1's class table if true |
| 23 | The wrap context for a recovery release is not defined (§4.9); with more releases than the threshold and one bad, the device has no stated way to find the good set | Not checked | |
| 18 | More is plain than §1.2 and §1.4 say: claimed handles map member ids to names, individual poll votes are plain (§1.2 says "counts per option"), a member id seen on one public post is known everywhere | Partly | `poll.vote` is plain in §2.2; the rest not checked. Mostly wording of the claim |
| 10 | "Non-extractable" web keys (§4.10) protect little once the seal key can derive bits and the root wrap is stored beside it | Not checked | Wording |

## Wrong

| # | Finding | Verdict |
| --- | --- | --- |
| 21 | `qr.rs` handles only versions 2 to 6 and would panic on a longer invite; there is no `post.attachment` kind | Wrong on both: `qr.rs` encodes versions 1 to 10 (213 bytes) and returns `None` beyond; `post.attachment` is in the catalogue (`op.rs:342`). Its third point (the name `POST_SET_FIELDS`) was not checked |

## What the review checked and found sound

Not re-checked here: the AES-GCM nonce bounds for envelopes and files (§3.2, §3.6); the HKDF
labels' separation (§4.9); the padding (§3.4); the recovery code's 128 bits and that the server
cannot guess it offline (§4.2, §5.7); the link secret in the URL fragment (§5.2); join epochs
(§4.4); reveal timing with cards (§7); §0 items 1 to 4 and 8 to 13 against the code.

## About the reviewer

One of 23 findings was false against the code and one overstated its cost; all eight it rated as
breaking the central claim were confirmed. Worth using again on designs; every finding still has
to be checked.
