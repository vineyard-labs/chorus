# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered,
move the answer into DECISIONS.md and delete it here.

All questions from the 2026-09-23 spec round are answered (D-045 to D-054). Q14 (export bundle) and Q15 (fronting feeds) were answered on 2026-09-24 (D-068, D-069); Q16 (Android release key) on 2026-09-25 (D-072); Q17 (slow mode offline) on 2026-09-26 (D-076). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-486 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q63 | **Plain messages from before a chat's restart (E0e stage 4, 2026-12-06).** A chat sealed and then restarted after total key loss (D-495, D-497) before E6 sealed its old plain messages cannot put them in the new key chain (signed-off stage 3: a history range from before a restart stays out of the new segment). Keep them plain on the server, listed by `seal-status`, or allow one history epoch in the new segment for messages that were never sealed (they carry no old key; it reopens stage 3's segment rule for this one case)? Recommendation: keep them plain; it needs a total key loss before E6 runs, and stage 3 stays as signed off. | They stay plain and `seal-status` lists them (ENCRYPTION §9.4). |
| Q64 | **A recovery friend stops qualifying (E0e stage 4, 2026-12-06).** When a friend holding a recovery share unfollows (either way), deletes their account or starts over, should the device remake the split automatically with the friends who remain (if at least the threshold remain) and ask the person to choose a replacement, or only tell the person and wait? Recommendation: remake it automatically and ask for a replacement, because D-345 says only mutual friends hold shares and the person may not open Settings for weeks; below the threshold, say friends recovery is off until they choose again. | Remake automatically with the remaining friends and ask for a replacement (ENCRYPTION §5.8). |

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
