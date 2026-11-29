# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered,
move the answer into DECISIONS.md and delete it here.

All questions from the 2026-09-23 spec round are answered (D-045 to D-054). Q14 (export bundle) and Q15 (fronting feeds) were answered on 2026-09-24 (D-068, D-069); Q16 (Android release key) on 2026-09-25 (D-072); Q17 (slow mode offline) on 2026-09-26 (D-076). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-260 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q55 | **"Give keys" for a present member who can't read a chat's new messages (E0d stage 3 draft, D-474, 2026-11-29).** A sealed chat's member can be left without its newest keys: the server added them without a member's device acting, or a member's device that wrote the new keys didn't count how they got them. Should members whose role allows inviting see "Can't read new messages" on that member with a "Give keys" button (after a screen naming the account and whether its fingerprint was compared), or should the member just be invited again? Recommendation: the button, under the member list, for people with `invite` only; it is the only repair that doesn't remove and re-add. | Show it to members with `invite` (ENCRYPTION §4.4 Left out, §13 point 28). |
| Q56 | **A guest of an internal channel and that channel's older messages (E0d draft, D-477, 2026-11-29).** Before an internal space has its first guest, its messages are sealed with the owner's private key, which a guest can never hold. Today a guest sees the whole channel's history. Should a guest see nothing older than the first guest's arrival until the history is sealed again for the chat (stage 4, later), or should giving the first guest access reseal that channel's older messages at once (slower, more work on the owner's device)? Recommendation: wait for stage 4; say on the guest's side "Older messages aren't shared with guests yet". | Older messages stay unreadable to the guest until stage 4 (ENCRYPTION §4.4 Internal spaces, §13 point 27). |
| Q57 | **Being added back to a chat you left (E0d draft, D-470, 2026-11-29).** With encryption, a device that left a chat and is added back can't confirm the new keys by itself. Should it show "@x added you back to S" for the person to open (as a first invitation is), or join quietly when the person who re-added them is someone the device already trusts? Recommendation: ask; leaving was a choice, and a quiet path is a second rule to get wrong. | Ask (ENCRYPTION §4.4 Link or ask, §13 point 30). |

Q18 (past-history corrections while following) was answered 2026-10-25: keep following (D-083).
Q19 (additional-front follower access) was answered 2026-10-25: explicit grants are required (D-084).
Q24 (a friend's member count) was answered 2026-11-08: only what is shared (D-138).
Q25 (delivered notifications whose source is gone) was answered 2026-11-11: they leave the list while it is gone (D-149).
Q26 (asking again after a no) was answered 2026-11-11: a silent 30-minute cooldown (D-150).
Q27 (forwards) was answered 2026-11-11: they notify like messages (D-151).
Q28 (a signed-out device's copy) was answered 2026-11-11: kept two days then erased, or erased at once if chosen; the device goes back to onboarding (D-152, D-153).
Q20 (mentions, reading and chat availability) was answered 2026-10-25: separate per-front layer selections using the channel's selected front, preserving existing defaults (D-085).
Q21 (typing default), Q22 (“Also send to” in threads) and Q23 (votes of archived or deleted members) were answered 2026-11-14: each default stands (D-161).
