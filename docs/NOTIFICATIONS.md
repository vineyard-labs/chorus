# Chorus — notifications

Two families:

- **Switch notifications** to *followers* (friends, partners, other systems) — the privacy-heavy
  part: per-switch, per-member and per-recipient rules, random delay, time fuzzing, digests.
- **Activity notifications** to the account's own devices — mentions, DMs, replies, review cards,
  follow requests.

---

## 1. Delivery

- **UnifiedPush via ntfy** on the tailnet (D-035). Each device registers a UnifiedPush endpoint
  (`device.push_endpoint`). The server POSTs to it — only where `security.webhook_targets`
  allows (https, never the host's own machine; API.md §2.1), checked at registration and send.
- Payloads are encrypted with **RFC 8291 (Web Push encryption)** using keys the app registered, so
  ntfy only relays ciphertext. Payload ≤ 3 KB: the rendered, already-filtered notification. If it
  would be larger, the server sends a **tickle** (`{"t":"sync"}`) and the app syncs, then renders.
- **FCM** (D-096): by default on Android, a phone with Google Play services and a Firebase-enabled
  build registers `fcm:<registration token>` as its endpoint (when `/server` lists the `fcm`
  capability), even if a UnifiedPush distributor app is also installed (UnifiedPush can still be
  chosen explicitly in Settings → Advanced, and is used automatically on Google-free phones). The
  server sends the same RFC 8291 record as one base64url data field `c` through the FCM HTTP v1
  API (`fcm.rs`, OAuth with the operator's service account, high priority, 1-day TTL), so Google
  relays only ciphertext. A plaintext over 2700 bytes becomes a tickle (FCM's 4 KB cap), which
  prompts the phone to pull from `GET /notifications?after=`. The operator's Firebase config is
  build input, not source: `~/selfhost/fcm/google-services.json` (or `-Pchorus.fcmConfig` /
  `CHORUS_FCM_CONFIG`); a build without it has no FCM.
- **Without push** (no distributor app, D-096): the Android app looks every 5 minutes
  (`NotifyCheck`, a self-rebooking WorkManager job; the 15-minute background sync looks too) at
  `GET /notifications?after=<last seen>` and shows what the server delivered since, exactly as the
  push would have. Android batches background work while the phone dozes, so it is "within a few
  minutes" when the phone is in use and slower when idle. The first look only notes where "new"
  starts. A persistent foreground WebSocket service remains a possible later fallback.
- **Web PWA:**
  - In-page notifications while it is open.
  - **Web Push** (D-061) once "Notify me in this browser" is on. It works in the built app only,
    since dev builds have no service worker. The payload is the same encrypted one, delivered
    through the browser's push service with a VAPID signature.
- **A push that arrives after the sign-out (D-569).** A push sent before this browser or phone was signed out can still
  come. Whatever its kind (chat, switch, post, poll, request), it then shows only "Something new is waiting in Chorus.",
  titled "Chorus", and opens no chat, post or person. One check decides it for every push, on the device, when the push
  arrives: `tellable` in `web/plugins/service-worker.ts` and `Push.tellable` on Android (fed by `Chorus.lostChats()`, null
  while signed out). The same check hides what is told of a lost chat (SYNC §6.5 "A lost chat"). A device that cannot say
  it is signed in (erased, storage that fails or takes too long) shows the same line, so a slow start can cost a
  signed-in device the words of a push. A device learns of a sign-out made elsewhere when it next
  asks the server; until then it shows a push as before. Android's widgets and lock-screen front draw nothing
  of the kept copy while signed out (D-153), and the unread widget counts nothing.
- Every notification is also a row in `notification` (history, debugging, "Notifications" screen).

## 2. The switch-notification pipeline

For each surviving switch `S` of account `A` (after projection), and each follower `F` with an
active follow on `A`:

```
S ─▶ settle ─▶ per-switch ─▶ visible diff for F ─▶ per-member ─▶ ceiling(A→F) ─▶ prefs(F)
                                                                            │
                                    schedule (delay) ◀──────────────────────┘
                                          │
                                 supersede / collapse ─▶ fuzz displayed time ─▶ deliver
                                          │
                                 reveal to follower view (§5)  ← happens even if F muted
```

1. **Settle.** Nothing is scheduled until `settle_s` (default 15 s, ≥ undo window) after the
   switch is accepted, so undone switches never notify. Retracting later cancels anything still
   pending.
2. **Per-switch** (`switch.notify`, chosen in the switcher; default `default`):
   `silent` (no notification, but still revealed on schedule — §5), `default`, `now` (skip random
   delay where the ceiling allows `allow_now`), `extra_delay` (adds the system's
   `extra_delay_range`). An extra delay lasts through the switches after it, until what it was for is told or
   is no longer so; one sent with `now` ends it (item 8, D-550).
3. **Visible diff.** Compute F's view of the front before and after (only subjects F may see;
   levels F may see). Hidden subjects are omitted or shown as "someone" per ceiling
   `hidden_subjects`. If the visible diff is empty → stop.
4. **Per-member** policy (`member.notify_policy`): `announce: everyone | buckets[…] | nobody`,
   optional `extra_delay_range`, and `announce_leaving: bool`. A member with `nobody` is treated as
   hidden for notifications even if visible on their profile.
5. **Ceiling** (system → follower, §3). Hard limits: which levels, min/max delay, fuzz, digest-only,
   max per day, whether switch-outs are sent.
6. **Prefs** (follower, §4). Can only narrow: fewer members/levels, quieter hours, digests, mute.
7. **Schedule.** `delay = uniform(min, max)` from the effective range, drawn once per
   (switch, follower) from a CSPRNG and persisted as `due_at` (restarts don't redraw).
   `due_at = S.occurred_at + settle + delay`. If `due_at` is already past (switch arrived late
   because the phone was offline), `due_at = now + uniform(0, 120 s)`.
8. **Supersede** (ceiling `stacking`):
   - `collapse` (default): a newer pending notification to F about A cancels older pending ones;
     the survivor describes the latest visible state ("Kai & June are fronting"). One that tells of an
     older change than an item it cancels takes that item's `due_at` if it is later (§3, D-549). So does one
     that cancels an item sent with `extra_delay`, as long as somebody who came or went by that item is
     still news to F; a newer one sent with `now` doesn't (D-550). An undo of what cancelled it brings that
     `due_at` back.
   - `sequence`: every switch is delivered, in order; `due_at` is bumped so order is preserved.
9. **Fuzz displayed time** (§3 `time`). The notification shows `displayed_time`, never the raw
   time. Guarantee: `displayed_time ≤ delivered_at` and non-decreasing per (F, A).
10. **Quiet hours** (from ceiling or prefs, whichever is stricter): hold until the end (collapsing)
    or drop, per prefs.
11. **Digest**: if digest-only (ceiling) or chosen (prefs), items go into the next digest instead
    of being delivered. Digest times: hourly, or daily at a time F picks (± random 0–20 min).
    Content: fuzzed, e.g. "Today at Stars: Kai (morning), June & Rin (evening)".
12. **Max per day**: beyond the limit, items fall into the next digest. An alert that quiet hours held is counted when
    they end, so several that waited do not go out together over the limit.

## 3. Ceiling (set by the followed account)

Stored as JSON: defaults on the account, per-bucket (`bucket.ceiling`), per-follow override
(`follow.ceiling`). Effective value per field: follow override → most permissive among the
follower's buckets → account default.

**While a switch is waiting (D-115, D-529, D-531).** A waiting reveal keeps what was planned at its
switch: who it shows, its time, its delay and whether it alerts. Each friend and front has its own.
When it falls due we ask once more what this friend may see *now*, and show only that part. The
friend's follow and front access, the sharing rules, the front's own notification layers, each status's audience, and whether a member,
group, custom state or tag was deleted (or a member archived) all count. This can take someone out, turn
a name into “Someone”, or drop a status. It never adds anyone, gives a name back to “Someone”, or
shows anything sooner. If nothing new is left, nothing is told, not even that something waited.

So the order of edits before the due time doesn't matter: someone hidden and then allowed again
still appears at the original time. An edit that makes the delay longer moves the reveal later at
once; nothing moves it earlier, and an edit that doesn't concern it leaves it alone. The delay is
the owner's: a member's extra delay counts for everyone new in the reveal, whatever the friend
chose to be alerted about.

**Who can appear, and when.** Someone a friend hasn't been shown, and who wasn't part of the
switch that is waiting, appears only with a real switch on that front, with that switch's time
and delay. If that switch is told late (a typed earlier time, a phone that was offline) and
sharing was edited after its time, it counts from when we were told. Undoing a switch, answering
a review card or correcting an old switch never brings them in or gives them a time or an alert.
Moving someone to or from a layer the friend sees, or making a front follow another, counts as a switch
for those people only. So does a member made offline who reaches us after the switch that named
them: they come in alone, from then on.

**One after another, or only the latest.** With `collapse`, a new switch replaces what waits. With
`sequence` it joins the end of the line, also when it goes back to who the friend already sees.
An older change that reaches us late (D-549) replaces what waits too, and brings none of it forward: its
reveal is due no sooner than each newer change it replaced was, whatever delay the older one asked for. It
shows who is in front now, so it says the time of the newest change in it, and alerts as that one asked. A
correction that joined what waited, and moved it, counts as a change from when it was made; so does a redo.

**An extra delay that waits (D-550)** is kept by the newer switches that take its place: all is told together,
at the later time, with the time and alert of the newest. Is nobody left who came or went by the switch it was
asked for (they left again, or came back), the newer switch has its own delay. A newer switch sent with `now` tells
everything that waits, after the settle time. Where the friend's ceiling doesn't allow `now`, it still ends the
extra delay, and the usual one is left. Undoing the switch that ended it, by `now` or by taking somebody back,
brings the extra delay back for whoever is news again, also when more was switched since or the mistake was told by
then, and however many of those later switches are undone too. Not if a `now` that stands ended it. The same if the
mistake's time or list is corrected instead, or a held switch is placed as somebody else (D-554), for friends and
spaces: a correction brings nobody in, but the next switch that tells of them does so no sooner than the extra delay.
(A mistake sent with `now` stands when it is corrected, so it has ended the extra delay.) An extra delay is over once
the friend was told, even if the alert still waits for a digest or the end of quiet hours. Who left, and may not be seen
any more, waits for none that is given back this way, and holds nobody else. Redoing the switch it was asked for
asks for it again, if the friend was not told of it yet.

**Undo.** The friend is left with what they would have had without the mistaken switch: a reveal
it had replaced waits again as it was, with its time, delay and alert. If the mistake was already
shown, the friend goes back to who they knew, after the usual delay and without an alert. Whoever they see and
who is in front once it is undone, by whatever switch, stays: nobody is told that they left. So with a
corrected switch, whether its time or its list, and with a redo. That holds for someone archived or deleted too, whether that was before the undo or after it; archiving someone who is
still in front tells the friend nothing. Undoing a change whose place an older one took leaves the older
one's reveal, with its own time and alert, when it was due. Taking away
access to a front, or deleting it, ends this for good: an undo never brings back something from before.

**A status that waits (D-138)** has its own delay, and holds back the reveal it joins. Made private,
changed or cleared before the friend saw it, the old one is never shown. One the friend
already sees goes after the usual delay. Already revealed history stays as it was.

Each bucket (D-115) has a name, an icon (one of the shared set in `fixtures/ui_bucket_controls.json`
or its own emoji), a colour and its ceiling. Basic shows the presets; Advanced shows every field below, each inherited until
customized, with the same controls for the account default, a bucket and a follow override.

**Named fronts (D-080, D-084):** front access is a separate limit from notification-layer
selection. Existing followers remain limited to Body until the owner explicitly grants additional
fronts in their visibility settings. Apply both the front grant and the front's selected layer
IDs before the existing member, ceiling, delay and reveal rules. Follower preferences can only
narrow that access. Custom layer IDs have independent meanings; do not translate them into
front/co-conscious/present roles.

The grant also covers front metadata. A visible front following an ungranted source must not
expose that source's ID, name, configuration, raw history or cause chain. Follower history and
statistics still derive from revealed follower records, never the owner's raw effective timeline.
The compatibility follower pipeline now reads configured Body's resolved notification pool,
restricted to the original layer IDs and existing ceiling. A private followed source's metadata
and raw cause/op IDs are omitted. Additional-front/custom-layer grants and their independent
reveal records are still pending; this path does not grant either implicitly. The running
clients do not expose those configuration controls yet.

```json
{
  "switch_notifications": true,
  "levels": ["front", "cocon"],
  "hidden_subjects": "omit",               // omit | someone
  "announce_leaving": false,
  "delay": { "min_s": 300, "max_s": 1200 },
  "extra_delay": { "min_s": 1800, "max_s": 7200 },   // added for switches sent as extra_delay
  "allow_now": true,
  "time": { "mode": "round", "round_min": 15 },  // exact | round | jitter | part_of_day | hidden
  "stacking": "collapse",                  // collapse | sequence
  "digest_only": false,
  "max_per_day": null,
  "quiet_hours": null,                     // {"from":"23:00","to":"08:00","tz":"system"}
  "share_current_front": true,             // follower view shows who is here now
  "share_history": false,                  // follower can browse (fuzzed) front history
  "share_stats": false,                    // front-time stats on profiles
  "fronts": [],                            // additional fronts this follower may see (D-084)
  "layers": []                             // custom layer IDs this follower may see (D-084)
}
```

`fronts` and `layers` are grants (D-084): an existing follower sees **Body only** and the original
three layers allowed by `levels`. A front's own notification-layer selection never grants access.
A granted front gets its own view per (follower, account, front), fed by that front's resolved
notification pool and passing the same ceiling, delay, fuzz, collapse and reveal rules as Body;
its pings read "Front name: …". Custom-layer entries need a `layers` grant on Body and granted
fronts alike, and ping only when the follower lists them in their prefs' `layers` (default none).
Across buckets both merge as unions. Presets never overwrite them (clients keep them, like the
sharing toggles). Revoking a grant hides the front at once, cancels its pending reveals and drops
its revealed view at the next change. Follower history/statistics, shared-feed `fronting:` and
avatar access stay Body-only.

`share_history` and `share_stats` (implemented, M6.3) add `history` and `stats` to the follower
view. Both are computed from `follower_front_log`, which gets a row only at reveal time, with the
fuzzed displayed time and without avatars.

- `history` is the last 30 days of revealed states, newest first, up to 50.
- `stats` is each name's share of revealed front time, rounded to 5 %. It counts **whole days
  only**: nothing after the start of today (UTC) counts, so it moves at a reveal or at midnight,
  never at a switch.

The web sets both in People → Advanced sharing default. They are kept out of the presets:
choosing a preset keeps them, and they never make a preset read as "Custom".

**Presets** (Basic UI shows only these, per follower or per bucket):

| Preset | Delay | Time shown | Other |
| --- | --- | --- | --- |
| Close — instant | 0 | exact | switch-outs on |
| Gentle | 5–20 min | rounded to 15 min | |
| Private | 30–90 min | part of day ("this evening") | co-con hidden |
| Digest | — | part of day | daily digest only |
| Off | — | — | no switch notifications; profile only |

The UI explains the difference in one line: *delay hides **when** you switched as it happens;
fuzzing hides the exact time afterwards — use both for real privacy.*

## 4. Prefs (set by the follower)

Prefs are the follower's alone (D-066): the server stores them in the follower's own scope and
never sends them to the followed account's devices or its `GET /follows` followers list.

```json
{
  "enabled": true,
  "subjects": { "mode": "all" },          // or {"mode":"only","ids":[…]} / {"mode":"except","ids":[…]}; group ids cover their members
  "levels": ["front"],
  "switch_outs": false,
  "delivery": "each",                     // each | digest_hourly | digest_daily
  "digest_time": "20:00",
  "quiet_hours": { "from": "23:00", "to": "08:00" },
  "quiet_behaviour": "hold",              // hold | drop
  "mute_until": null,
  "tz_offset_min": 540,                   // the follower's UTC offset, sent by their client
  "channel": "switches"                   // Android channel/sound choice
}
```

`quiet_hours` and `digest_time` here are the **follower's** local time, using `tz_offset_min`.
Clients send their current offset whenever they save prefs. Without it, the switch's (system's)
offset is used, as it always is for the ceiling's own `quiet_hours`.

## 5. The follower-view invariant (D-016)

A follower must not learn more, or earlier, from **any** surface than from their notifications
under the ceiling. Surfaces: profile "fronting now" badge, member "last fronted", stats, history,
feeds, API tokens, SSE stream, view sync.

**Shared remap names (D-565–567).** Releasing a name is a separate change. It sends no ping.
PUT and the minute pass admit readers who meet the audience, can open both profiles and may see
the replacement on a follow or the space strip. The strip uses the default ceiling and no buckets.
Readers admitted together wait for the longest delay across their permitting follows and shared
front strips, even on paths that cannot announce the replacement. Each space contributes its
chosen delay through 1.5 times that delay. Use the usual settle time, default switch timing and
both members' extra delays. At the deadline, reuse the group's original draws and acceptance time
with today's delays. A later deadline moves everyone together. A shorter delay or a departing
reader never brings the release forward. A released reader keeps the name while rights hold.
Each read checks rights again. Settlement drops readers who lost access, so rejoining starts a
fresh wait. With sharing switched off (OPS.md, "Sharing remaps") the pass continues and reads return no shared names.
So with no delay a name shows about 15 to 75 seconds after Share: the settle time, then the next pass.

Switches (including quiet hours and each digest item), chat alerts and post or reply alerts
use the recipient's released names at delivery. The inbox keeps that text even after Stop.
A switch uses only names permitted on the follow. Its recorded view, names, diff, route and
timing stay unchanged. Chat still withholds member names under D-133. Post subscriptions,
the selected face's member id and the linked post stay with the recorded authors.

Rules:

1. The server maintains `follower_front_view` per (follower, account, granted front; '' = Body). It is updated **only at
   reveal time** — the `due_at` computed in §2.7 — whether or not a notification is delivered
   (muted, silent switch, prefs-filtered, digest). Silent switches still reveal on the default
   schedule; `silent` means "don't ping", not "rewrite history". A late, older change never brings a
   waiting reveal forward (D-549), nor somebody the follower was not told of yet who was there before it synced
   (D-531): they have the usual delay from then. And only `now` ends an extra delay early, whether a
   mistake that took its place is undone or corrected (D-550, D-554).
   *Exception:* `switch_notifications: false` + `share_current_front: false` → never revealed.
2. `displayed_since` in the view is fuzzed with the same `time` rule.
3. View-sync frames for F are emitted at reveal time only. No version bumps, counters or `ETag`s
   that change at the real switch time are visible to F.
4. "Last fronted", stats and history shown to F are computed from **revealed** intervals, rounded
   to the fuzz granularity (part-of-day → date only).
5. Followers get no webhooks and no raw op access for other accounts.
6. Shared-space chat is a known side channel: a message authored as Kai reveals Kai is around at
   that time. The sharing screen says so plainly; systems can post with a "delay send" option
   (Advanced, per space) that holds outgoing messages for a random 0–N minutes. A system can
   also turn **member names** off in a shared space (D-133, `space.set_sharing`): other accounts
   there then get no author card for its members (name, avatar, profile link), its message
   notifications name and draw the system (account display name or @handle, account avatar), and
   its typing relays carry `member: null`. They still receive the opaque member ids in the
   messages' `authors`/segments/reactions, so a reader who can see a member some other way (a
   profile they may open, a follower view, cards cached from before) can still tell who wrote.
7. Typing indicators (D-087) are an explicit opt-in chat-activity side channel, never a
   notification or follower-front surface. Internal spaces relay only to the same account's
   other devices, including when a guest can view a channel. Shared/DM spaces relay across
   accounts only with the sender's account-level `share_typing: true` (default **off**), draft
   audience `all`, and current recipient channel/scope access. System-only and chosen-member
   drafts stay own-account. Member names must come only from own/already-visible member data;
   otherwise show the account display name. Nothing is persisted, exported, or sent over
   SSE/webhooks; disconnect and 6-second expiry clear activity. This opt-in does not grant or
   bypass any follower-front access, delay or reveal rule.
8. Read marks never leave the account (SYNC §4.2): with "track reading per member" on, a mark
   names the member who read, and another account would learn who was fronting and when.
9. Read receipts (D-131, D-157) are an explicit, reciprocal chat-activity side channel like typing
   (7), not a notification or a follower-front surface. They reveal that an account read, never
   which member, so only the account row of a read mark is ever used (a member row would name
   who was fronting, 8). They flow only when **both** accounts have `share_reads: true` (account
   pref, default **off**), only in `shared` and `dm` spaces (never `internal`, guests included),
   only while both accounts can view the channel now, and only for reading done after the later
   of the two switch-ons, so turning it on never reveals earlier reading and turning either side
   off hides everything again. The answer is clamped: the asker learns only "up to your message
   X", where X is their own latest undeleted message the reader could see, never the reader's
   mark (which could point at the reader's own aside) and never a time of reading. Nothing is
   persisted or replayed: a view computed on request (`GET /channels/{id}/reads`) and a live
   socket frame, never an op, SSE event, webhook, export, push or inbox item. Ticks between a
   system's own members need none of this: those marks already sync to the account's own devices.
   Receipts grant or bypass no follower-front access, delay or reveal rule.
10. Member states (D-138, D-159, D-527) are front-adjacent: "Tired" next to a name says that member is
   in the front. A state reaches a follower only on a shown member's entry in
   `follower_front_view`, and only at a reveal: the queued change snapshots, per follower, the
   states of the members it shows that are in each state's audience (the profile-part rule,
   `profiles::Viewer`) and still showing. One that clears on leave is gone once the member left
   that front after it was set, as this follower is shown the front: only the layers it shares
   and their ceiling lets through count, and no other front ever does, so neither a state that
   goes nor one that stays says where else the member was; a stretch the server can't place
   hides it. One set before the member came in goes out with their arrival's reveal.
   "Someone" entries carry nothing; only tags and note leave (`state:<id>` tags as the custom
   state's name), never `at` or the audience; history and stats never carry states. A state
   change, an audience change (bucket, follow either way, sharing policy) or a clear-on-leave
   that the follower can't see happen queues a **silent** reveal of the current front: it
   changes the entries only, never `since`, the history log or the inbox. Any reveal whose
   states differ from the ones before it is due no sooner than settle + the ceiling's delay after
   the server accepted the change (`states_due`), so a state set as someone switches in never
   shows early, and joining a reveal already planned keeps that reveal's ping and never makes it
   sooner. A snapshot still waiting is judged again when it is due (§3): a state no longer shared,
   cleared or changed by then is left out unless the follower already sees it. Not shown anywhere else: not on member profiles (`/accounts/{id}/members`), not in a DM
   with another account, not in shared feeds' `fronting:`.

11. **Fronting status shared with a space** (D-133, `space_fronts.rs`) is a sharing path of its
   own, off by default: an account that writes `space.set_sharing {fronts: true}` in a shared space
   lets the space's present members see its Body front through `GET /spaces/{id}/fronts`. What they
   see is what a follower with only the account's **default** ceiling would (no bucket, no
   per-follow override, no additional fronts): its levels and layers, `hidden_subjects`, and the
   members' `announce` policies (a member announced to nobody or only to buckets never appears).
   It lives in `space_front_view` and changes **only at reveal time**: a change is queued as
   `pending` with `due_at` = acceptance + settle + the space's own delay (`fronts_delay_min`,
   default 15, drawn between it and 1.5×) + extra delays (`notify: extra_delay`, a member's
   `extra_delay_range`), counted from when the server accepted the change, never from an earlier
   switch time and never shortened by `notify: now`; a newer change replaces the pending one with
   its own due time, but no sooner than the pending one's as long as anybody who came or went by it is still
   news to the space (D-550). A switch sent with `now`, with nothing newer known, drops that and has the space's
   whole delay from then. The extra delays that wait are kept in `waits`: undoing that `now`, or a mistaken
   switch, brings them back as for a friend (§3), and so does redoing the switch they were asked for. What
   held review takes back leaves what waits without moving it, unless somebody the space already sees goes: that is moved to a whole delay from then. Names are snapshotted when
   queued; no avatars, states, times, history, stats,
   inbox items or pings. Switching it off, leaving or being removed deletes the view at once (and
   switching it on again starts with a fresh delayed reveal); a viewer who leaves gets 404. The
   delay is the sharer's choice and may be shorter than its followers' ceiling: a space member who
   also follows can learn from the space first. Tested in `privacy_audit.rs` a30.

Tests (M8): for random switch sequences and ceilings, assert that the sequence of follower-visible
states over time (from every surface) equals the sequence of revealed states, and that no surface
changes between reveal times.

Implemented as `follower_surfaces_only_change_at_reveal_times` in
`crates/chorus-server/tests/api/notifier.rs`. It covers the follower view and the inbox; add any new
follower surface to its `surfaces` closure. A mutation that reveals one minute early fails it. Half its
worlds have held review on and remaps with plans (D-548). Held review itself changes none of these times:
`held_review_that_holds_nothing_changes_nothing` compares random histories with it and without it, and
`held_review_shows_a_leave_no_sooner` has each way in which somebody can leave while another reveal waits.
`nobody_comes_or_goes_before_their_changes_own_delay` (`notifier/random.rs`) checks the promise itself over random
histories, with held review on and off, for a friend and a space: whoever comes or goes is seen to no sooner than
the delay of the change that did it.

## 6. Late arrivals and server downtime

- Switches that reach the server late (offline phone) are scheduled from their real
  `occurred_at`; anything already overdue is delivered at `now + uniform(0, 2 min)`, collapsed per
  follower. No floods.
- Server restart: pending rows in `notification` are resumed by `due_at`.
- Delivery failure: retry with backoff for 24 h, then mark failed; the item still appears in the
  follower's in-app notification list on next sync.

## 7. Activity notifications (own account)

| Kind | Default | Notes |
| --- | --- | --- |
| Mention of a member | on | Per member: "notify me for mentions of Kai: always / only when Kai is fronting or co-con / never". `@front` pings current fronters. |
| DM (account-to-account) | on | |
| Member DM (internal) | on for recipients fronting | Per member toggle. |
| Private chat (D-098) | on while that member is fronting | The member's DM rule; the title says whose it is. |
| Reply to a post / message | on | |
| Reactions | off | |
| Nudged to vote on a poll (`poll_nudge`, D-136) | on | Our own members only; each named member's mentions rule; never the device that sent it. Off with `notify_chat.poll_nudge`. |
| A handover reaches whoever fronts next (`handover`, D-132) | on | Own account only. A `deliver: next_switch` handover rings once, when a live front op delivers it (`chorus_core::handover::delivered_at` over the Body front's folded history): "Handover from Amarynthe", its first line or "Checklist · N items", `message_id`/`channel_id`/`scope`, `t: message`. Never at sending, never from a rebuild or restore, never on the device that switched (or, if it was already delivered when it arrived, the device that sent it); a deleted one is dropped. Off with `notify_chat.handover`, or the Handover channel's level `none`. A `deliver: now` handover rings like any message there. |
| Channel messages | per channel: all · mentions · none | Default: internal channels "mentions" (Handover "all", Notes "none", D-132), shared spaces "mentions", DMs "all". |
| Review card | on | Concurrent switches need a look (SYNC.md §5.7). |
| Follow request | on | |
| Own switches from other devices | off | "Switched to Kai (from phone)" on the PC browser. |
| Sync issues | on | Rejected ops. |

Implemented (M8.4, `activity.rs`), for other accounts in shared spaces and DMs:

D-085 extends the pending named-front integration: channel front selection also determines
`@front` recipients and fronting-dependent chat alerts. Mention and chat-availability layer sets
are separate per-front purposes, independent of authorship, reading and switch-alert selections.
Resolve historical selections/configuration at the message's written time. Existing accounts
retain Body's original front/co-conscious defaults until configured; custom layer names/levels
never imply eligibility. Raw front/purpose metadata remains private to the owning account.

- The recipient's `pref` key `notify_channel:<channel id>` = `all` / `mentions` / `none` sets the
  channel level. DMs default to `all`, other channels to `mentions`, and `all` adds a `message`
  kind for plain messages.
- `notify_chat` = `{mention, dm, reply, message}` holds the per-kind switches, all on by default.
- The web sets the level in each channel's ⋯ menu, and the kinds under People.
- Who a mention reaches is core's rule (`chorus_core::mentions`, R22.3): `@member`; `@group`,
  every member of the group and its subgroups; `@account`, that account; `@front`, whoever was
  fronting or co-conscious in the named account (else the author's) when the message was
  *written* (its `occurred_at`: a message written offline at 10:00 pings who was here at 10:00).
  In a shared space or DM an account hears about any mention that reaches it; a mention never
  notifies an account that can't view the channel, and a guest of a channel shared out of an
  internal space hears about mentions there like any other account.
- **Only what sync would send (D-147).** Another account is notified of a message (any kind
  above: `dm`, `mention`, `reply`, `message`, `member_dm`) only if sync would send it that
  message (`crate::access::read::op_visible_to`): public, in a channel it may view, and not in a thread
  under a message it can't see. A thread is as private as its parent, so a thread under a
  system-only aside notifies nobody outside the account, whatever is said in it.
- **Forwards (D-151).** A `message.forward` notifies exactly like a `message.send` (every rule
  above, the own-space member rules and the visibility check). Its text is the forwarder's own
  comment, else "Forwarded a message"; never the forwarded words.
- **Listed only while the source can be read (D-149).** `GET /notifications` leaves out a chat
  item (`mention`, `dm`, `reply`, `message`, `member_dm`), a `poll_nudge`, or a `post` /
  `post_reply` whose message or post the reader can't read now (deleted, or no longer theirs:
  `messages::readable_by`, `posts::readable_sql`). Decided at read time, so a restore or regained
  access brings it back; nothing is erased. A client reading only `?after=` (Android's no-push
  poller) can't learn that an item it already showed has left; the inbox screens read the whole
  list and do.
- In your own internal space, a mention of one of your members (by name, through a group, or
  `@front`) and a member DM ping your account under each member's rule: `pref`
  key `notify_member:<member id>` = `{"mentions": rule, "dms": rule}`, where rule is `always`,
  `fronting` (fronting or co-con) or `never`. Mentions default to `always`, member DMs to
  `fronting`. The authors of the message never ping themselves. Channel levels apply here too
  (internal channels default to `mentions`), and so does `notify_chat` (with a `member_dm` kind).
  The push skips the device the message was written on. The member editor sets both rules.
- A private chat in a DM (D-098: a channel whose `member_ids` name some of your members) pings
  under those members' `dms` rule (default `fronting`) as a `member_dm`, instead of as a DM,
  mention or reply; a muted channel stays quiet. Its title ends "· for Kai" and `reply_as` is the
  first listed member, so an inline reply speaks as them (the server refuses anyone else there).
- Own switches from other devices: off unless `notify_chat.own_switch` is `true` (a checkbox under
  People → Recent). Queued after the 15 s settle; a newer switch replaces a pending one, an undone
  (retracted) switch is dropped, silent switches never ping, and the text is the front as it is at
  delivery ("Front changed on <device>: Kai & June · co-con Rin"). The writing device is skipped.
- Android inline reply (`data/Reply.kt`): chat notifications carry a Reply action; the text is
  queued as a `message.send` replying to the notified message, as the primary fronter (else the
  first fronter, else a person's own member), and the notification changes to "Sent as Kai".
  Built and unit-tested; needs a device check. Advanced "reply as mentioned member"
  (`notify_chat.reply_as_mentioned`, Settings → Advanced): the server adds `reply_as` (the first
  of the recipient's members the message mentions, never one of its authors) to the push, and the
  reply speaks as that member while they're active.

Android: `MessagingStyle` conversation notifications (`data/Push.kt`, `data/NotificationIcons.kt`),
stacked per channel (`chat:<channel_id>`) and opening directly to that chat when tapped. Each
message notification carries the icon of the chat or space being messaged — channel `avatar_blob`
photo, DM peer avatar/disc, shared-space disc, custom channel disc, or soft-teal `#` disc matching
`ChannelDisc` — resolved from `chat`/`sender` fields in the encrypted push (and `GET /notifications`)
with a local `Model` fallback so icons appear before sync catches up. On Android 11+ a long-lived
conversation shortcut places the chat icon at the front of the notification with the small Chorus
`"O"` badge tinted in Chorus teal in the bottom-right corner (`withChorusBadge` composites the same
corner badge directly when conversation shortcuts aren't used). Inline reply (`RemoteInput`) sends
as the current primary fronter (or `reply_as` when Advanced "reply as mentioned member" is on) and
works offline (queued op).

## 7b. Post alerts (D-106)

Another account may ask to hear about one member's new posts and journal entries (`PUT
/accounts/{id}/members/{member}/alerts`), only for a profile it may already open (D-101); a person
(singlet) has no member pages, so their followers ask by account (`/accounts/{id}/alerts`). The
member's account hears once (`alert_request`) and answers from Friends: Allow (the asker hears
`alert_accepted`) or Decline. A no is silent and sticks: the asker keeps seeing "requested" and
asking again pings nobody; an owner stopping someone's alerts later is the same no. Stored
server-side in `post_alert` (migration 0017; like follow requests' server half, not ops).

Once allowed, each live `post.create` by that member that is top-level (not a reply or a repost),
written in the last 24 hours, and readable by the subscriber at that moment (`posts::readable_sql`:
server-wide, followers, or a bucket they're in) queues one `post` notification per subscriber,
whichever of its authors they follow: "Kai posted" / "Kai wrote a journal entry", the text (an
entry's title; a content warning instead of what it covers), and `post_id`. Private posts never
notify, and nothing in it says who is fronting. It is delivered immediately, which reveals
nothing the subscriber couldn't already read (`GET /posts/{id}`). Android shows them on their own
"Post alerts" channel and opens the post; web opens `#/journal/post/<id>`.

**Replies to our posts (D-127).** A live reply (written in the last 24 hours) to another
account's post queues one `post_reply` notification to that account, if it may read the reply
then (`posts::readable_sql`) and hasn't turned journal replies off (`notify_chat.post_reply`,
on unless false): "Ash replied to your post", the reply's text (or its warning), `post_id` (the
reply) and `parent_id`. Replies within one account never notify it. Delivered like a post alert
(push payload `t: "post"`, opening the reply).

**A post's own choice (D-127).** `post.create` may carry `alerts`: `"none"` (the composer's
"Don't notify") queues neither post alerts nor a reply notification for it; `"delayed"` ("Random
delay") gives each recipient its own due time drawn uniformly from 5–60 minutes after the post
(`post_alerts::MIN_DELAY_MS`/`MAX_DELAY_MS`), so a ping doesn't say exactly when it was written.
The post itself is readable at once as usual; only the ping waits. Not stored on the post.

**Checked again when delivered (D-147).** A `post` or `post_reply` row, immediate or delayed, is
delivered only if, at that moment, the post (for `post_reply`, the reply) still exists undeleted
and its recipient may read it (`posts::readable_sql`), and for `post` the recipient still has an
active alert for one of its authors (`post_alerts::still_deliverable`, called from
`activity::process_due`). Otherwise the row is cancelled: nothing is pushed or listed. So a post
deleted or narrowed, a follow or bucket assignment that ended, or an alert declined during a
random delay leaves no ping behind. A notification already delivered leaves the list while its
post can't be read (D-149, §7).

## 7a. Implementation (`chorus_core::notify`)

All of §2–§5 that must agree everywhere is pure core code: `effective_ceiling` (layers + the
most-permissive bucket fold; a bucket that leaves a field unset inherits the account default for
it), `view` (the reveal), `diff` (what a follower is pinged about), `due_at` (settle + delay +
late-arrival spread; random draws are passed in and persisted by the server), `supersede`,
`quiet_until`, `route` (deliver / digest / reveal-only) and `displayed` (time fuzzing with the
≤ delivered, non-decreasing guarantee — property-tested in `tests/notify_props.rs`).
Member policy JSON: `{"announce": "everyone" | "nobody" | {"buckets": […]}, "announce_leaving":
bool, "extra_delay_range": {min_s, max_s}?}`. Leaving is announced when the ceiling and the
follower's `switch_outs` allow it and the member announces to everyone (or opted in with
`announce_leaving`).

## 8. Data model additions

- `member.notify_policy` JSON (default `{"announce":"everyone","announce_leaving":false}`).
- `bucket.ceiling` JSON (default `{}` = inherit account default).
- Account default ceiling in `account.settings.follow_ceiling`.
- `notification` table and `follower_front_view` (DATA_MODEL.md §4).
