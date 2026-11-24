# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered,
move the answer into DECISIONS.md and delete it here.

All questions from the 2026-09-23 spec round are answered (D-045 to D-054). Q14 (export bundle) and Q15 (fronting feeds) were answered on 2026-09-24 (D-068, D-069); Q16 (Android release key) on 2026-09-25 (D-072); Q17 (slow mode offline) on 2026-09-26 (D-076). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q54 | **Guest who joins a space without `history` (`docs/ACCESS.md` §2.7, §4.4, §8):** Carol is let into `#plans` as a guest at `G` and later joins the space at `J > G` without space-level `history`. Should her floor stay `G` (hiding nothing she could already read as a guest) or move to `J` (sweeping `[G, J)` from her device)? | **Earliest applicable floor** (`min(member_floor, let_in_at)` when both apply, and none with channel account-override `history`; an alternative inside G4, so joining never hides pre-join guest messages). |

Q18 (past-history corrections while following) was answered 2026-10-25: keep following (D-083).
Q19 (additional-front follower access) was answered 2026-10-25: explicit grants are required (D-084).
Q24 (a friend's member count) was answered 2026-11-08: only what is shared (D-138).
Q25 (delivered notifications whose source is gone) was answered 2026-11-11: they leave the list while it is gone (D-149).
Q26 (asking again after a no) was answered 2026-11-11: a silent 30-minute cooldown (D-150).
Q27 (forwards) was answered 2026-11-11: they notify like messages (D-151).
Q28 (a signed-out device's copy) was answered 2026-11-11: kept two days then erased, or erased at once if chosen; the device goes back to onboarding (D-152, D-153).
Q20 (mentions, reading and chat availability) was answered 2026-10-25: separate per-front layer selections using the channel's selected front, preserving existing defaults (D-085).
Q21 (typing default), Q22 (“Also send to” in threads) and Q23 (votes of archived or deleted members) were answered 2026-11-14: each default stands (D-161).
Q47 (other accounts and a subsystem profile) was answered 2026-11-22: only the subsystem's own posts (D-452). Q48 (own messages after losing view) and Q51 (devices after losing access) were answered 2026-11-22: hidden everywhere, export keeps your words, devices hide without deleting (D-453). Q49 (guests and join history) was answered 2026-11-22: from when they were let in, unless allowed history on the channel (D-454). Q50 (settle wait) and Q52 (test time) were answered 2026-11-22: defaults stand (D-449, D-450).
