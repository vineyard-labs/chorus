# The remap sheet: words, steps and payloads

Owns the words, the order of steps and the ops of the remap screens, web and Android
(IDENTITY §4, D-520). Both apps say exactly this and write exactly what `fixtures/remap_batch/`
says. Change a sentence here and in both apps in one commit. Core works out every fact
(`remapPreview`); the sheet only words it.

Names in this file are examples: **Wren, Kai, Moss** (who changes), **Ember, Ash** (who takes over),
**Foxglove, San Tiago** (two members who share one subsystem). A name is the member's display name,
else their name. Lists of names: "Wren", "Wren and Kai", "Wren, Kai and Moss"; past five names:
"Wren, Kai, Moss and 4 more" (three names, then the count). Dates: "1 Dec 2026", with a time where it says so: "1 Dec 2026,
14:05" (the device's own locale and zone).
`[fixed]` marks IDENTITY §13.1's strings: never reword them.

## 0. Where it is

Members › the view menu (the sliders icon) › last row **Advanced** (icon sliders) › a menu titled
**Advanced** with one row: **Remap**, under it "When members change, or become someone else".
It opens the Remap page (web `#/members/remap`). A person account (D-003) never sees it.

## 1. The Remap page (the list)

- Title: **Remap**
- Line under it: "Record when members change: who went dormant, who was created again, who took over. Nothing already written is changed."
- Button: **New remap** (primary)
- Empty list: "No remaps yet" (empty state, action **New remap**)
- Every remap in core's order (`remaps()`, oldest date first). One card each:
  - first line, the date with its time: "1 Dec 2026, 14:05"; with an end: "1 Dec 2026, 14:05 until 1 Mar 2027, 09:00"
  - second line, what: "Everyone" / "Some members" / "Inside Foxglove"
  - one line per change (§7's change line). More than five: the first four, then a link "Show all 12"
  - a pill **Reversed** when it is
  - button **Reverse**, or **Apply again** when reversed
- After recording, above the list (until the page is left): "Remap recorded." Offline: "Remap recorded on this device. Your other devices get it when you're online."

## 2. The sheet: order of steps

Title **New remap** on every step. Subtitle: the step's question. Footer: **Back** (quiet; on the first
step **Cancel**) and the step's own button. Closing it (the X, Escape, back on the first step) with
at least one change asks: title "Discard this remap?", line "Nothing has been recorded.", buttons
**Discard** (danger) / **Keep editing**.

1. "What changed?" → 2. "Who changed?" (2a who, 2b what happened, 2c who takes over) → 3. "When?" →
4. "Check it over" (the preview) → 5. "Save an export first?" → 6. "Record this remap?"

### Step 1: "What changed?"
Three choices, the first one picked:
- **Some members** — "One or more members changed." (`partial`)
- **Inside a subsystem** — "Only members inside one subsystem changed." (`local`)
- **Everyone** — "The whole system changed. Every member is named." (`full`)

With "Inside a subsystem": a heading **Which subsystem?** and the active members who hold one, each with
"4 members inside". After picking Foxglove, a heading **Inside Foxglove** and everyone inside, however
deep. A member another holder (outside Foxglove's own tree) also contains has the line "Also inside San
Tiago". No subsystem at all: "No one here has a subsystem yet." and the choice can't go on.
Button: **Next**

### Step 2: "Who changed?"
The changes so far, one card each (the change line, its mode's explanation is not repeated, two
buttons with accessible names "Edit Wren's change" / "Remove Wren's change"). Then **Add a change**.
With no change yet the step opens 2a at once.
For "Everyone": "Still to name: Kai, Moss and Ash." (nothing when all are named), and in 2a a
button **Pick everyone left**.

**The maintainer** (IDENTITY §4.5): under **Add a change**, only while a change is **Lineage ended** and the account may
write `ident4m`. Label **Temporary maintainer (optional)**, line "Keeps private chats open instead of closing them. Doesn't take over relationships."
Then the active members no change has in its "who" (someone who takes over is offered), one at a time; pressing the chosen one again takes
it back. Nobody is chosen at first. Search when over 8. The choice goes when the last ended change goes, or when a change moves that member;
it doesn't come back by itself. If the capability goes before **Record remap**, the remap is written without it.
The list isn't there at all while the server's Welcome doesn't name `ident4m`. What a stored maintainer does is not asked
of the capability: it goes on (D-560, D-562).
Button: **Next**

**2a. "Who changed?"** Line: "Pick several only if the same thing happened to all of them."
Pick one or more. "Some members" and "Everyone": active members, then a folded **Archived** part. "Inside a
subsystem": the members inside. A member in another change is not offered. Search when over 8. Button: **Next**

**2b. "What happened to Wren?"** (several: "What happened to Wren and Kai?")

| mode | label | explanation |
| --- | --- | --- |
| dormant | **Goes dormant** | They rest. Their name and history stay theirs. |
| recreated | **Created again, keeping their history** | A new version of them carries on with their history and chats. |
| replaced | **Replaced by someone new** | Someone else takes over their place, history and chats. |
| shared | **Partly replaced (both carry on)** | They stay, and someone else shares their place, history and chats. |
| unknown | **Unknown for now** | You're not sure yet. They keep their name, history and chats. |
| ended | **Lineage ended** | Nobody takes over. Their history stays as it was written. |

Nothing is preselected. Button: **Next**, or **Done** for dormant, unknown and ended.

**2c. Who takes over** (recreated, replaced, shared only). The question, by mode:
- recreated: "Who are they now?"
- replaced: "Who takes over?"
- shared: "Who shares with them?"

First, labelled **New member**: a name field (placeholder "Name") and **Add**; each added name is a ticked row with
"New, visible to only us" and can be unticked. Then, labelled **Or someone who is here**: active members, any number, never one who is in this change's own
"who". Search when over 8.
Then, folded, **More**:
- **Earlier records show** — "As recorded" (`keep`) / "As Ember" (`heirs`) / "Both" (`both`). Default: recreated and replaced "As Ember". Several heirs: "As Ember and Ash".
  Shared has only two: "As recorded" (`keep`) / "As Wren and Ember" (`both`, the default): `heirs` would say the same.
- **Handles** — only when someone in "who" has claimed handles, a line "@wren, @wrenny", then "Keep on Wren" (default) / "Pass to Ember" (one per heir: "Pass to Ash"). Several in "who" with handles: "Keep on Wren and Kai".
Button: **Done**

### Step 3: "When?"
Two choices: **Now** (default) / **Another time**, which shows a date and a time ("It can be in the past.").
Folded **More**: **Ends on** (a date and time, empty), line "Leave it empty if it doesn't end."
"Now" is fixed to the moment step 4 opens.
Button: **Preview**

### Step 4: "Check it over"
First line: "Nothing is changed yet." Then, in this order, only what applies (§3). Folded **More** last.
Button: **Next**

### Step 5: "Save an export first?"
Text: "A full export is a copy of everything, kept outside Chorus. It's there if you ever want to look back."
Buttons: **Save a full export first** (primary) / **Continue without** (secondary).
"Save a full export first" starts the D-068 full export in place (the export card both apps have) and the
buttons become **Next** (primary; disabled until the file was taken: on the web after Download) / **Continue without**.
Offline, instead of the first button being usable: it is disabled, with "The export needs a connection. You can continue without it."

### Step 6: "Record this remap?"
The change lines again, the date, and:
- "Ember will be created." / "Ember and Ash will be created." (when any)
- "Wren will be archived." / "Wren and Kai will be archived." (when any)
- "3 switches will move to Trash." / "1 switch will move to Trash." (when any)
- always: "You can reverse a remap later."
- with a maintainer chosen: core's line for each device that would have to update (`relationshipWarnings` over the
  `remap.create`), e.g. "Old phone will be read-only until it updates Chorus." It never holds the button back.
Button: **Record remap** (primary)

## 3. The preview, part by part

Section labels, in this order: "Who changes", "Chats they join", "Chats they leave", "Archive", "Switches after the date",
"Counting", "When it ends", "Good to know" (parts 10, 11 and 12 below). A label is left out with its part.

Core answers everything (`remapPreview`); the sheet only words it. Preview again after every answer.

1. **Refusal**, when `settled` is false: nothing else is shown, no Next. Title "This remap can't be recorded",
   text "Chorus can't work out who is who after it. Nothing was changed." then one sentence per stage:
   stage 2 "Fronts: settled." / "Fronts: still changing after 8 rounds."; stage 3 "Subsystems and
   relationships: settled." / "Subsystems and relationships: still changing after 8 rounds."; each closed
   cycle: "These go round in a circle: Wren, Kai." (Round 1: "after 1 round.")
2. **Who changes**: the change lines. Each member core says is created: "Ember is new and starts visible to only us."
   A date after now: "This date is in the future. New members and archiving happen as soon as you confirm; the rest starts on 1 Dec 2027."
3. **Chats they join** (from `gains`, `private_chat` first, then `chat`), one block per heir:
   "Ember will see:" then one row per chat: its name, and under it "Private chat · was Wren's" /
   "Members' chat · was Wren's" (`via`). Without "was" when Wren keeps seeing it too (no loss of that chat for `via`): "Private chat · Wren's". When `via` is the heir itself: just "Private chat" / "Members' chat".
   A chat hidden right now by D-155 ("show private chats only while someone in it is here") is named by its members instead
   of its title: "A chat with Wren and Kai". More than six rows for one heir: five, then "Show all 9".
4. **Chats they leave** (from `losses`, same order), one block per member: one line, "Wren will stop seeing: “Night crew”, “Sam”."
   A member whose change is **dormant** is left out here: their losses stand beside the archive tick (5).
   A chat in `dangling` with `no_longer_present`: "“Wren & Kai”: Wren is no longer present. Nobody here will see this chat."
   (several: "Wren and Kai are no longer present.")
   A chat in `dangling` with `maintainer`: "“Wren & Kai”: Wren is no longer present. The temporary maintainer keeps this chat open."
   Who that is stands under "Chats they join", as core's gains have it ("Private chat · was Wren's"). Members of a dangling chat are not repeated in the leave list for it.
5. **Archive**: a tick per `members[].archive`: "Archive Wren", as core ticks it.
   `beyond_us`: "Friends who can see Wren will see Wren archived as soon as you confirm." [fixed]
   A dormant member's chat losses, while ticked: "Archiving takes Wren out of: “Night crew”, “Wren & Kai”."
   A tick the person changes goes back as `inputs.archive: {"<member>": true|false}`, and preview again.
6. **Swapped members**, when `swapped` is not empty: "Wren and Ember swap places, so each goes on as the other."
   Question **Archive the swapped members?** — "Keep them" (default) / "Archive them" → `inputs.archive_swapped`.
   ("swap places" for two; more: "Wren, Kai and Ember trade places, so each goes on as another.") With "Archive them", their ticks appear in 5.
7. **Switches after the date**, when `past_switches` is not empty. Per member, one line per row:
   "3 switches after 1 Dec 2026 name Wren." [fixed] ("1 switch after 1 Dec 2026 names Wren.")
   One choice per member: "Read them as Ember" [fixed] (default) / "Move them to Trash" [fixed].
   Several rows for one member: each row's line gets " They read as Ember." / " They read as Ash." and the first choice is "Read them as shown above".
   No heirs (an ended lineage): the first choice is "Keep them as recorded".
   While Trash is chosen: "You can bring them back in Front history, under Saved entries. A switch that names several people moves as a whole."
8. **Counting**, per row of `converging`: "Wren and Kai both read as Ember now." (three or more: "Wren, Kai and Moss all read as Ember now.";
   the heir themself among them: "Ember and Wren both read as Ember now.") Question **Count as one in polls and reactions?** (a switch, on by default),
   and under it, only while it is on, "Reactions count as one on your devices. Polls still count each vote, and friends see separate counts." Off writes `counts: split` on every change
   that shares a member with it.
9. **Ends on** (`bounded`), one line per member whose reading changes: "After 1 Mar 2027, history written between 1 Dec 2026 and 1 Mar 2027 still reads as Ember; access goes back to Wren."
10. **Fronting now** (`fronting`): "Wren is fronting now. Friends see no change in the front." ("Wren and Kai are fronting now. …")
11. **Other remaps** (`conflicts` `overlap`), information, never red:
   dates overlap: "Another remap also changes Wren, from 1 Dec 2026. Both apply, in date order."
   dates don't overlap: "Wren was also in a remap from 1 Dec 2026 until 1 Mar 2027. The dates don't overlap." (a later one: "Wren is also in a remap from …")
12. **Also inside** (`also_inside`): "Kai is also inside San Tiago."
13. **Everyone**, `missing` not empty (someone arrived since step 2): "Still to name: Kai." and no Next.
14. Always last before More: "Friends keep seeing the names as they were recorded." [fixed]

**More** (the rest of `gains`, `losses`, `dangling`, `conflicts`):
- `contains` gain, the row is the `via` member's own link: "Ember holds Foxglove's subsystem."; otherwise "Ember counts as inside Foxglove."
- `contains` loss, the row is that member's own link: "Foxglove no longer holds the subsystem."; otherwise "Kai no longer counts as inside Foxglove."
- `group`: "Ember counts as in “Night crew”." / "Wren no longer counts as in “Night crew”."
  After the gains, one tick per gained group and heir, off: "Add Ember to “Night crew” too", and once above them: "Counting as in a group doesn't change the group's own list. Tick to add them there too."
- `relation`: "Ember has Wren's relationship “Partner” with Ash." / "Wren no longer has the relationship “Partner” with Ash."
- `list`: "Ember is in the list “Favourites”." / "Wren leaves the list “Favourites”." (lists themselves are not edited)
- `sticky`: "Ember speaks by default in “general”." / "Wren no longer speaks by default in “general”."
- `notify_rule`: "Ember follows Wren's notification rules."
- `dangling` `inactive` and `conflicts` `degenerate`, `set_aside`: "The relationship “Partner” between Wren and Ash rests: one side has nobody left." / "…rests: both sides are the same member now." / "…rests: another one takes its place." For a subsystem link: "A subsystem link rests: …" with the same endings.
- handles that pass: "@wren passes from Wren to Ember."

## 4. Checks before anything is written

`problem(input)` in the fixtures; the first one found is shown where the person is, as an error line:
- "Pick who changed."
- "Choose what happened to Wren."
- "Pick who takes over, or name a new member."
- "Give the new member a name."
- "Wren is in two changes. Keep one."
- "Wren can't take over from themselves. Choose “Partly replaced” instead."
- "Pick a subsystem."
- "Kai isn't inside Foxglove."
- "Still to name: Kai and Moss."
- "Choose a date and time."
- "Finish the date and time, or clear it." (a half-typed one; never read as "doesn't end")
- "“Ends on” must be after the start."
- "Ember would have 7 handles. A member can have up to 5."
- "Ember is archived. Unarchive them first."
- "This remap is too big to record at once. Split it into smaller ones."
- "Add a change first."

At **Record remap** the sheet previews once more. If the answer differs from the one shown, nothing is
written, step 4 comes back with "Something changed while you were looking. Nothing was recorded; check it over again."
If this device's core refuses the batch, nothing is written: "Nothing was changed. " and core's reason.
If the server refuses the remap later (Sync issues): title "Remap not recorded", line "Nobody reads as anyone else.
Members it created or archived stay that way." and the server's reason. A refused reversal: title "Remap not reversed".

## 5. Reverse and Apply again (ops in the fixtures, `reverse.json`)

**Reverse** asks: title **Reverse this remap?**
- "Everyone reads as they did before it. Nothing written since is lost."
- members its companions created: "Ember stays, as an ordinary member." ("Ember and Ash stay, as ordinary members.")
- handles or groups its companions changed: "Passed handles and group changes stay as they are."
- members its companions archived who are still archived: a tick each, "Unarchive Wren", on when only us can see
  them, otherwise off with "Friends who can see Wren will see Wren again as soon as you confirm."
- button **Reverse** / **Cancel**
Writes `remap.reverse {reversed: true}`, then one `member.unarchive` per tick.

**Apply again** asks: title **Apply this remap again?**, line "Members read the way it says again, from 1 Dec 2026. Nothing else changes.",
button **Apply again** / **Cancel**. Writes `remap.reverse {reversed: false}`.

**Never promise that a passed handle stays.** A remap's edits count at the moment it was confirmed
(D-548), so a list of handles edited earlier on a device that was offline can still come in after it, and
wins. Say what the remap does ("@wren passes from Wren to Ember."), never "Ember keeps @wren from now on".

## 6. The batch (`fixtures/remap_batch/`)

Order: `member.create` (per change, then per heir, as the preview's `create`), `member.archive` (the ticked ones),
`member.set {handles: []…}` for every member whose handles pass, then `member.set {handles: [...]}` for every heir that
receives some (its own kept ones first), `group.add_member`, then `remap.create`
with every op so far in `companion_ids`, then one retraction per switch moved to Trash (oldest first; not companions).
Scope is always `account:<account id>`. `op_ids` are taken one per op in that order.

- The switches to move are exactly those the preview counted: of the list you gave it in `inputs.switches`,
  that member's switches from the earliest `first` to the latest `last` of their `past_switches` rows.
  If their number is not the rows' `count` sum, refuse ("Something changed while you were looking…").
- A switch names a member when one of its own `entries` is that member (core's history rows: a full switch or an add), and it is not retracted.
  Every front of the account is read, Body and named ones, deleted fronts too.
- An account with named fronts writes `front.change {action: retract}` on the switch's front; one without (no `front_systems`)
  writes the legacy `front.retract`, with the op's own id as its entity (undo today takes another fresh id; either is fine to the server, the fixture has the op's own; `front: null` there).
- `maintainer` (IDENTITY §4.5) is in the payload only when one is chosen and an entry is `ended`; otherwise there is no
  such key, because the key alone makes the account need `ident4m`. The sheet offers it in step 2 (`maintainer.json`). The preview gets the same key, under the same rule.
- A new member is created with `name`, the app's default colour `#C0694E` and `visibility: {"mode":"private"}`.
- Core's calls: `Replica.remaps(account)` → `{"remaps": [Remap + "companions": [{id, kind, entity_id}]]}`, which is also
  what goes in the preview's `config.lineage`; `Replica.createBatch(ops, now)` → every op checked first, then all written,
  or none; `Replica.setCaps(["ident2"])` before `connect`; `Inputs.archive` (§3.5).
  `containsRowId(account, member)` → the id a preview's `contains` lines use for that member's subsystem link, to name whose subsystem it is.

## 7. The change line

"Wren → Ember · Created again, keeping their history"; several: "Wren and Kai → Ember"; shared: "Wren + Ember · Partly replaced (both carry on)";
without heirs: "Wren · Goes dormant". The label is §2b's, always.

## 8. What the preview is given (both apps build the same input)

- `config.members`: every own member (archived and deleted too) with `archived`, `deleted`, `is_self`, `visibility`.
- `config.groups`: `kind`, `parent`, `deleted`, `members` (present memberships, oldest key order = sorted by id).
- `config.prefs`: `hide_private`; `member_subsystem: {member: [group id or null, "000000000000-0000-00000000"]}` from the `member_subsystem:` prefs.
- `config.types`, `config.relations`: the account's live `relationship_type` and member-to-member `relationship` rows:
  type `{id, is_symmetric, directional: !is_symmetric}`; row `{id, type_id, ends}` with roles `from`/`to`, or `peer`/`peer` when symmetric.
- `config.lineage`: `Replica.remaps()` as it is.
- `at`: now. `presence`: `front_systems[account].system`, or, without named fronts, `{layers: {}, fronts: {<account>: {id, name: "Body",
  own: [...today's entries, layer_id = level], authorship_layers: null, notification_layers: null}}}`.
- `chats`: every live `member_dm` channel: `kind`, `space` (`internal`/`dm`/`shared`), `listed` = `member_ids` as stored (in a DM
  space the friend's member too; core leaves out who isn't ours), `null` when it isn't a list of strings; `archived`, `deleted: false`.
- `inputs`: `lists` (member lists; feeds' `from:` are names, not ids, and stay out), `sticky` (`autoproxy:` prefs in mode
  `member` or `members`), `notify_rules` (number of rules set in `notify_member:<id>`), `handles` (claims), `switches` (above),
  `polls` (open polls voted in), `reactions` (present reactions), `archive_swapped`, `archive`.

## 9. Waiting, searching and failing

- Search field (member lists in 2a, 2c and the subsystem list): placeholder "Search members"; nothing found: "No one matches."
- While the preview is worked out (only when it takes longer than a moment): "Working out what changes…"
- The preview could not be worked out (core threw): title "The preview didn't work", text "Nothing was changed. Try again, or go back and check the changes.", button **Try again**; under it, small, core's reason. No Next.
- While the front history is still being read for the preview: the same "Working out what changes…"
- Export while it runs: the export card's own words, as Settings has them. The sheet adds under it: "You can go on when the export is saved."
- Export failed: the card's own error, and the sheet's "The export didn't finish. Nothing was changed." with **Try again** (primary) / **Continue without**.
- While the remap is written: the button reads "Recording…" and cannot be pressed twice.

## After a remap: how records, lists and profiles read (I3d web, I3e Android)

Web and Android say exactly this. Nothing recorded is rewritten; only what is shown changes. On web
the one module that asks is `web/src/lib/lineage.ts` (`lineage.test.ts` scans for another). Names
are examples: a name is the display name, else the name. Dates are the sheet's date words in the
device's own locale and zone.

### Which reading
- Authorship of messages, posts, switches and front time: core `lineage_resolve_many`, `record`,
  `written_at` = the record's own time (`occurred_at`), `at` = now.
- Only our own records (our account, or one still waiting to sync). Never another account's.
- `ended` with nobody left: the record stays as recorded, no note.
- An account with no remaps does nothing at all.

### Author line (messages, posts)
- One heir: the heir's name, face and colour; under the name, small and quiet: `recorded as Wren`
- Several (`past: both`, or several heirs): the first one's face, all names: `Wren and Ember`, `Ember, Ash and Kit`.
  The same note under it. (Two people who wrote together keep today's ` & `.)
- Written with the old id after the remap: `recorded as Wren before the remap reached this device`
  Rule: the record's time is at or after the start of a remap whose change names the recorded member and is
  *recreated* or *replaced*.
- After *shared* both carry on (D-530): a record written from the remap on shows only its writer, with no note.
  Core answers this; the apps add no rule. Records from before it still follow `past`.
- Several recorded names changed: `recorded as Wren and Kai`.
- The recorded name in the note opens that member's profile (heir's name opens the heir's).
- Grouped messages: a new author line starts when the names or the note differ from the message above.

### Reactions (messages, posts), on our own devices (D-564, IDENTITY §4.9)
- Wren and Kai both reacted with a heart, and both count as Ember: the chip shows 1. Who reacted: `Ember (from Wren and Kai)`.
  One of them alone: `Ember (from Wren)`. With "count as one" off, or without a remap: as recorded, `Wren, Kai`.
- Other accounts' reactors each count by themselves, named or `Someone`.
- The chip is marked as ours when the person speaking is in that count, or a reaction of theirs would join it.
- Tap on a marked chip: the whole count goes, everyone's reaction in it, and the chip drops by one. Any other chip: adds the speaker's own.
  The emoji palette does the same on a count that is several of ours as one. On any other, the palette adds the speaker's own on
  the web (also when they have it: nothing to see) and answers like the chip on Android. If one of them may not react here now, nothing goes, and it says so:
  `Nothing changed: not everyone in this reaction may react here now.`
- "React as Ember?" (asked once, where others see the name) adds Ember's or does nothing, whatever arrived while it was open.
- The sheet for several members lists everyone as recorded, so one of them can still be taken away alone. For a post: every
  active member of ours, also somebody who is another member now. A hold opens it with nobody picked to speak too. Save writes
  what the person changed in it and nothing else: somebody else's reaction that came or went meanwhile stays as it is.
- A tap on a post acts as whoever fronts, as who they are now; nobody fronts: the first of ours by the name shown, never somebody
  who is another member now.
- Order, on both apps, whatever arrived first: emoji by the emoji; under one emoji the counts, and the names in one, by the
  recorded member's id; `Someone` last.

### Private chats of someone who ended
- Core's `closed_for_us` decides, never the app's own reading of the lineage, wherever stored rows make core answer for chats
  (a live maintainer always does). On web one function answers: `chat-visible.ts` `privateChatState`.
- Closed: `Wren is no longer present` (several: `Wren and Kai are no longer present`), and `You can't write here any more.`
- Kept open: in Chat info `Kept open by Moss after Wren's remap.`, a link to the remap that ended Wren. Moss is whoever the
  maintainer reads as now, not everyone who sees the chat through them. Several: `Kept open by Moss and Ember after Wren and Kai's remap.`
  Only while the chat may be looked at. The line under the title and the note about whose private chat it is name Moss.
- The other side of the chat sees none of this.

### Mentions
- `@Wren` stays as written. Its tooltip: `Reads as Ember` / `Reads as Wren and Ember`. Nothing when it reads as itself.
  Not only on hover: a screen reader says it after the name, and it shows while the keyboard is in that message or post.
  No extra tab stop per mention.

### Reply privately (in our own chats)
- Writes to whoever the message reads as; of several, the first who is still here.
- Not offered when that is the person speaking now, or someone who has become them.
- The person who pressed it stays the speaker in the chat it opens. The line over the composer says who the message reads as: `Replying to Ember`.

### Switch history
- A line's subject reads the same way at that switch's time: `Ember started fronting`, face Ember, under it `recorded as Wren`.
- The long note ("before the remap…") only on a line where they came in; plain when they moved or left.
- Several heirs: `Wren and Ember are present` (plural).
- A switch from Wren to Ember when both read as Ember: `Ember started fronting`, never "Ember took over from Ember".
  Compare the ids read, not names: nobody takes over from, joins or "left" while someone who reads as them is still there.
- When a shared lineage makes two entries read as some of the same people, name only who came or went (Wren's older switches read as both):
  `Ember took over from Wren`, `Ember joined Wren`, `Wren joined Ember`, `Wren left`.
- The Journal's "Violet fronting · 3h" rows read the same way, each person once.
- Saved entries: names read the same way, one note line under the entry.
- The lanes and Insights: a stretch is cut where a remap changes who it reads as (another member's remap is no cut); each part counts for whoever it reads as.
  The same person is never counted twice for the same time.
- Log a past switch: a person added for a time after the remap shows as the heir, with the note.

### Member list and profile (one quiet line under the status line; both can show)
- `dormant since 1 Dec 2026` · `unknown since 1 Dec 2026` · `lineage ended 1 Dec 2026`
- From the newest remap in force that names them. Nothing for the other kinds.
- Front hours, last fronted and the message count on a profile all count for whoever each record reads as.

### Profile, under **More** (folded): **Lineage**
Only when a remap in force (or one that has ended) touches them. Oldest first. Each line opens the Remap list at that remap, with the keyboard and screen reader on it.
- `Became Ember on 1 Dec 2026` (several: `Became Ember and Ash on 1 Dec 2026`)
- `Was Wren until 1 Dec 2026` (on the heir, one became one)
- `Wren and Ash became Kit on 1 Dec 2026` (several became one, or one became several, on an heir; several-to-one on each of them too)
- shared, on both sides: `Shares a lineage with Ember since 1 Dec 2026`
- `Dormant since 1 Dec 2026` · `Unknown since 1 Dec 2026` · `Lineage ended 1 Dec 2026`
- A remap with an end adds: `, until 1 Mar 2027`

## 10. Remaps with a plan: what core gives, for the sheets of I2b and I2c (D-551)

Not built in the apps yet. Core gives codes and entries; the words live here and in both apps. What the sheet writes
with a plan is `fixtures/remap_batch_v2/plan_v2.json`; `fixtures/remap_batch/` stays what it writes without one.

- `Replica.remaps(account)` adds `plan` (as written: `{edits, trash}`) and `unpacked`
  (`[{part, outcomes: [{result, why?, indexes}]}]`, empty until the server has made the plan) to a remap that has a plan.
- `syncIssues()` has two that are not a refused op:
  - code `made_before_update` (kind `remap.create`, its payload has the entries): title "Remap not recorded", line
    "Made before the update: make this remap again." **Without** "Members it created or archived stay that way.":
    of what the sheet wrote only the new members were sent, as ordinary private members. They are there to pick in the
    remap made again; its archives, handles, groups and moves to Trash are not made.
    One case differs: the connection was lost halfway through sending the batch before the update (or it had over 500
    ops), and the server has some of it. Core says so in the issue's payload: `partial_sent` is true when it has anything
    of the batch but new members (an archive, a handle list, a group, a move to Trash), and then "Members it created or
    archived stay that way." is added after all. `new_members` is how many new members the batch made.
    **For I2b (web) and I2c (Android):** neither app reads them yet. The cases both must pass are in
    `fixtures/identity/held/sync_issues.json`.
  - kind `remap.unpacked`, code `remap_unpacked`, `entity_id` the remap, payload `{unpacked}` as the list has it: name
    the entries by their `indexes` in the list row's `plan[part]` (`edits`: `{kind, entity_id?, payload}`; `trash`: op ids of
    switches), the `refused` outcomes only; `superseded` ones say nothing. One issue for a remap, on each device; Dismiss
    is that device's own. `message` is empty.
- `why` is one of `taken` (somebody else has the handle), `deleted` (the member was deleted), `gone` (the member, group
  or switch is no longer there), `id_taken` and `unprocessable` (it can't be made as things are now). Say which entry it
  is about by name; a code this list lacks reads as `unprocessable`.

## 11. Sharing a remap with friends (I3x, D-565 to D-567, D-569)

The words of "Share this remap", "Stop sharing?" and "Other shared remaps" are in `fixtures/remap_share_copy.json`, and
both apps are tested against it. What they say when something is missing:

- A member whose row is gone has no name any more and is called **Someone** wherever a sentence names them: "They see
  Someone again."
- A Save or a Stop that got no answer: "The server didn’t answer. This may not have been saved.", with **Check again** and
  **Stop sharing** in reach.
- **Check again** was answered, and nothing it says settles that write: "Still not sure this was saved. You can check again
  or stop sharing." The line stays until a Stop is answered or the server has another revision, also after the sheet is
  closed and opened again. Another Save or Stop without an answer begins at the line above again.
