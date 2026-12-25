# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered, move the answer into DECISIONS.md and delete it here.

Previously answered questions (`Q14`–`Q29`, `Q47`–`Q54`, `Q58`–`Q73`) now live in [DECISIONS_INDEX.md](DECISIONS_INDEX.md) and [DECISIONS.md](DECISIONS.md). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-486 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q46 | **D-442 (D3 r8):** Threads nest at most 32 levels under a root channel (creating deeper is refused with `"Threads can't nest deeper than 32 levels"`; any pre-existing chain deeper than the cap fails closed and is logged once). Keep 32 or change the cap? | **32 levels** (refuse deeper on `channel.create`; fail closed if pre-existing). |
| Q75 | **A switch that had come into effect, and that the server's operator later purged (I2a2c step 6, D-553).** Your device keeps its own copy of what an operator purges (D-463), and until held review it went on showing that switch in your front history. With held review on, should it still? | **No: it leaves your own front and history too.** That is what the server and any newly linked device show. The copy stays on the device, but no screen, search or history reaches it. Without held review nothing changes: such a switch stays visible until the day held review is turned on. (A held switch that never came into effect is left out in any case.) |
