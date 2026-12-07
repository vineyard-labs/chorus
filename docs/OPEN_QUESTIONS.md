# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered,
move the answer into DECISIONS.md and delete it here.

All questions from the 2026-09-23 spec round are answered (D-045 to D-054). Q14 (export bundle) and Q15 (fronting feeds) were answered on 2026-09-24 (D-068, D-069); Q16 (Android release key) on 2026-09-25 (D-072); Q17 (slow mode offline) on 2026-09-26 (D-076). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-486 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q67 | **The Start new chat keys confirmations don't name restored plain copies (Seaglass, E0e r12 review, 2026-12-07).** Since D-510 and D-514, a restart also seals, under the new keys, an older backup's restored plain copy of a message that was encrypted before the restart, when no device of its author re-sealed it first. The three confirmations in ENCRYPTION §4.4 name only never-encrypted messages, and the restart one says "Messages already encrypted stay readable only to people who still hold the old keys", which such a message makes slightly untrue. Proposed: replace "Earlier messages that were never encrypted will be sealed with the new keys." (both restart confirmations) with "Earlier messages that aren't encrypted on the server, because they never were or a backup brought them back, will be sealed with the new keys.", and "Earlier messages that were never encrypted can be sealed with the new keys." (the other participants' Ask) with "Earlier messages that aren't encrypted on the server, because they never were or a backup brought them back, can be sealed with the new keys." | The current strings stand. The rule itself is unchanged either way: what crosses a restart is a message plain on the server (D-501, D-510, D-514). |

Q66 (a restored plain copy of a message sealed before a chat's restart, when no device kept the sealed copy) was answered 2026-12-07: seal it with the new keys, as ENCRYPTION §9.4 already says (D-510).

Q65 (a DM where one person left and the other lost every key) was answered 2026-12-06: offer it; the one still in the DM may start new chat keys for themselves alone (D-505).

Q63 (plain messages from before a chat's restart) was answered 2026-12-06: they are sealed under the new keys, a narrow stage 3 exception for never-encrypted messages that needs a two-family review (D-501).

Q64 (a recovery friend stops qualifying) was answered 2026-12-06: warn before your own action weakens recovery; offer, never force, a new split with or without a replacement (D-502).

Q61 (can a sealed internal chat resume after its sole owner loses every key?) was answered 2026-12-05. Start new chat keys in the same space with owner confirmation and each guest's warned Ask (D-495).

Q62 (does the same restart apply when a shared space's only member loses every key, or both people in a DM do?) was answered 2026-12-05. Yes in both cases (D-497, ENCRYPTION §4.4).

Q59 (who a device sign-out leaves out of a chat's next key) was answered 2026-11-30: no extra screen; Give keys in the member list (D-483).
Q55 (Give keys), Q56 (a first guest and older internal history) and Q57 (being added back) were answered 2026-11-29: each default stands (D-479).
Q18 (past-history corrections while following) was answered 2026-10-25: keep following (D-083).
Q19 (additional-front follower access) was answered 2026-10-25: explicit grants are required (D-084).
Q24 (a friend's member count) was answered 2026-11-08: only what is shared (D-138).
Q25 (delivered notifications whose source is gone) was answered 2026-11-11: they leave the list while it is gone (D-149).
Q26 (asking again after a no) was answered 2026-11-11: a silent 30-minute cooldown (D-150).
Q27 (forwards) was answered 2026-11-11: they notify like messages (D-151).
Q28 (a signed-out device's copy) was answered 2026-11-11: kept two days then erased, or erased at once if chosen; the device goes back to onboarding (D-152, D-153).
Q20 (mentions, reading and chat availability) was answered 2026-10-25: separate per-front layer selections using the channel's selected front, preserving existing defaults (D-085).
Q21 (typing default), Q22 (“Also send to” in threads) and Q23 (votes of archived or deleted members) were answered 2026-11-14: each default stands (D-161).
