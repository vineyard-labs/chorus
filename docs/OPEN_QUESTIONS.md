# Open questions

Owner planning worksheet: [Decisions to revisit](DECISIONS_REVISIT.md) covers fronting, identity, relationships, views, scripting and architecture. Its draft prompts do not change the defaults below or authorize implementation.

Non-blocking. Each has a **default** that implementers use until the owner answers. When answered, move the answer into DECISIONS.md and delete it here.

Previously answered questions (`Q14`–`Q29`, `Q47`–`Q54`, `Q58`–`Q71`, `Q73`) now live in [DECISIONS_INDEX.md](DECISIONS_INDEX.md) and [DECISIONS.md](DECISIONS.md). Add new ones below.

| # | Question | Default until answered |
| --- | --- | --- |
| Q44 | **A sealed member part whose own audience and the profile's do not nest (D-486 reading, 2026-11-22).** A part is sealed under one audience key, but a viewer must pass both the profile's audience and the part's (`profiles.rs`). Which key seals a part when its override is wider than the profile (pronouns "Everyone here" on a "Friends" profile), or when the two are unordered (a bucket on a "Following" profile)? | The narrower gate: an override inside the profile is used, a wider one is held to the profile, followers and following meet in friends, and anything else unordered is sealed "Only us" (`classes::member_part_audience`). Nobody reads a part the server would not show them; a part set wider than its profile shows only to the profile's audience. |
| Q46 | **D-442 (D3 r8):** Threads nest at most 32 levels under a root channel (creating deeper is refused with `"Threads can't nest deeper than 32 levels"`; any pre-existing chain deeper than the cap fails closed and is logged once). Keep 32 or change the cap? | **32 levels** (refuse deeper on `channel.create`; fail closed if pre-existing). |
| Q72 | **Duality beside Dual (D-522).** The earlier Duality (R03: "two halves of one whole") is not treated as the same fragment; a Dual is. Ship both, or is Dual the one kind? | **Step 1 ships only Dual; decide before step 2 (I4).** |
