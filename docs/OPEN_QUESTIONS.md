# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered,
move the answer into DECISIONS.md and delete it here.

All questions from the 2026-09-23 spec round are answered (D-045 to D-054). Q14 (export bundle) and Q15 (fronting feeds) were answered on 2026-09-24 (D-068, D-069); Q16 (Android release key) on 2026-09-25 (D-072); Q17 (slow mode offline) on 2026-09-26 (D-076). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-486 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q46 | **D-442 (D3 r8):** Threads nest at most 32 levels under a root channel (creating deeper is refused with `"Threads can't nest deeper than 32 levels"`; any pre-existing chain deeper than the cap fails closed and is logged once). Keep 32 or change the cap? | **32 levels** (refuse deeper on `channel.create`; fail closed if pre-existing). |
| Q68 | **Which dual half shows when neither is fronting (D-522).** The owner: "listed as one or the other in any given list (depending on who is 'active')". While one fronts, that one shows. When neither does: the one you mark "usually shown", or whoever fronted most recently? | **The one marked "usually shown"** (the first named; changeable in the dual sheet). |
| Q69 | **Can a member have more than one dual (D-522)?** For example Foxglove, San Tiago and a third alternate. | **No: one dual per member**, like Duality. |
| Q70 | **The members inside a dual's shared subsystem (D-522).** The owner: "foxglove and san tiago share the same subsystem members, but they act differently (but are ok being treated as equivalent to their foxglove/san tiago versions, even if they can diverge)". Does each member inside need a separate "Foxglove version" and "San Tiago version", or is one entry each, shared by both halves, right? | **One entry each, shared by both halves**; separate versions can be made later as ordinary members with their own duals. |
| Q71 | **What "essentially equivalent" shares once effects arrive (step 2, D-522).** Should a dual's halves share private chats (see and speak there), @front mentions, read marks and "only while fronting" alerts, while each still posts as themselves? | **Yes to all four; each posts as themselves.** |
| Q72 | **Duality beside Dual (D-522).** The earlier Duality (R03: "two halves of one whole") is not treated as the same fragment; a Dual is. Ship both, or is Dual the one kind? | **Step 1 ships only Dual; decide before step 2 (I4).** |
| Q73 | **A remap's access in step 1 (D-521).** After Wren is remapped to Ember, should Ember see and speak in Wren's private chats straight away (R02: "mapping confers access"), or only once step 2 lands? | **Straight away, in step 1 (slice I3f).** |

Q58 (a cancel that raced a send from a tab that lost the lock) was answered 2026-11-30: the cancel becomes a delete of the sent message (D-482).
Q60 (a restored emoji whose name a live one took) was answered 2026-11-30: stored and renamed to the first free `name_2`; the one the server received first keeps the name (D-485).

Q67 (the Start new chat keys confirmations don't name restored plain copies) was answered 2026-12-07: keep the current wording; the rule is unchanged (D-518).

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
Q29 (the monthly offsite check without the private key) was answered 2026-11-22: the owner runs it where the key is, against an upload receipt the server records (D-425).
Q20 (mentions, reading and chat availability) was answered 2026-10-25: separate per-front layer selections using the channel's selected front, preserving existing defaults (D-085).
Q21 (typing default), Q22 (“Also send to” in threads) and Q23 (votes of archived or deleted members) were answered 2026-11-14: each default stands (D-161).
Q47 (other accounts and a subsystem profile) was answered 2026-11-22: only the subsystem's own posts (D-452). Q48 (own messages after losing view) and Q51 (devices after losing access) were answered 2026-11-22: hidden everywhere, export keeps your words, devices hide without deleting (D-453). Q49 (guests and join history) was answered 2026-11-22: from when they were let in, unless allowed history on the channel (D-454). Q50 (settle wait) and Q52 (test time) were answered 2026-11-22: defaults stand (D-449, D-450). Q54 (guest who joins a space without history) was answered 2026-11-24: earliest applicable floor stands (D-454).
