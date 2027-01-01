# Chorus — sync

D-090 member customization uses existing account-scoped field-level ops. Profile drafts and
Reorder previews remain local until Save/Apply. Reorder compares the opening eligible members'
position keys with the current model before writing; a concurrent order/membership change asks
the user to reopen rather than applying stale neighbours. Applied fractional positions converge
through ordinary member LWW registers and deterministic ID ties (DATA_MODEL.md §3). No new
wire capability or projection cache version is required. D-091 specifies ASCII-only folding
for unset member positions: all non-ASCII UTF-16 units are preserved, avoiding runtime Unicode
version differences. Valid stored fractional positions are unchanged. The profile save planner
preflights changed field IDs and chooses safe concurrent-definition reuse on the replica's serial
worker, before emitting member/field operations; untouched legacy values remain untouched.

Offline-first. Every client can do everything it is allowed to do while disconnected, for as long as
it likes, and converges cleanly when it reconnects. The server can also be off (the PC is asleep)
while phones keep working.

---

## 1. Invariants (tests enforce these)

1. **No lost writes.** An op created on any device is eventually stored on the server, unless the
   server rejects it for permission/validation, in which case the device shows it in *Sync issues*.
2. **Idempotent.** Delivering the same op any number of times, in any order, has the same effect as
   once. The op `id` is the idempotency key, within an account: the server answers a duplicate with
   its stored stamp only to the account that wrote it, or to a restore copy of an op ordinary
   sync would hand this device: the account holds the stored op's scope (`ingest::can_access`) and
   `access::read::receives` admits the op, so an aside or its thread stays hidden from a member of
   its space, and everything from an account outside the scope (Astra d547 r2 H1, r3). The restore window (§7.3)
   does not matter here: ordinary sync hands over that stamp anyway. `MemServer` models only scope
   visibility here. An op whose id another account's op already has is judged as if the id were free and
   refused `unprocessable` where it would be stored, never told of the other op (`ingest::accept_op`,
   `MemServer::accept`; Astra d547 H1). Ids are random UUIDv7s, so only one who already knows an id
   can meet it; a fully valid op reusing a known id is refused where a fresh one is taken, which a
   shared id space cannot hide (PluralKit import ids are derived, NOTES).
3. **Order-independent projection.** Projected state is a deterministic function of the *set* of
   ops, not of arrival order. (This is what makes resync boring.)
4. **Convergence.** Two replicas holding the same set of ops for a scope have byte-identical
   projections for that scope. Checked with digests (§6.4).
5. **Local-first latency.** A local action updates the local projection before any network I/O.
6. **Privacy at the boundary.** A device never receives an op or view it may not read (§4.2).

## 2. Topology

```
 Android (full replica of own account)  ─┐
 Web PWA (windowed replica)             ─┼─ WebSocket /api/v1/sync ─ chorus-server ─ SQLite
 Other accounts' devices                ─┘                               │
                                                                        ntfy (UnifiedPush tickles)
```

Star topology; devices never sync peer-to-peer. The server is the only place ops get a `seq`.

## 3. Time

### 3.1 HLC

Every op carries a hybrid logical clock used for LWW tie-breaks and deterministic ordering.

- Encoding: `"<physical ms, 12 hex>-<counter, 4 hex>-<device short_id, 8 hex>"`, e.g.
  `01a0c27d1e3f-0002-a1b2c3d4`. String comparison = clock order; the device id makes it total.
- Send/create: `pt = max(prev.pt, now)`; `c = (pt == prev.pt) ? prev.c + 1 : 0`.
- Receive: standard HLC merge with the remote HLC, so a device's clocks never go backwards even if
  its wall clock does.
- Guard: if a remote HLC is more than 24 h ahead of local `now`, accept the op but don't advance the
  local HLC past `now + 1 min` (a single broken clock must not poison everyone).

HLC is for *ordering writes*. It is **not** the time shown to humans.

### 3.2 Human time: `occurred_at`

Each op records:

| Field | Meaning |
| --- | --- |
| `device_at` | device wall clock at creation |
| `mono` | monotonic clock at creation (Android `SystemClock.elapsedRealtime()`; web omits) |
| `boot_id` | Android boot count/ID (`Settings.Global.BOOT_COUNT`) so `mono` is comparable |
| `tz_offset_min` | device UTC offset at creation |
| `time_source` | `auto` (now) or `user` (the user typed a time, e.g. "switched at 13:40") |

On every handshake and every ~60 s ping, the device and server exchange a clock sample
(NTP-style: `t0` device send, `t1` server, `t2` device receive; `offset = t1 − (t0 + t2)/2`). The
device stores `(offset, wall, mono, boot_id)` of its latest sample.

The server computes `occurred_at` for each incoming op:

1. `time_source = user` → use the user's time as-is (they typed the real time).
2. Op has `mono` and its `boot_id` equals the current session's boot id →
   `occurred_at = sample.server_time − (sample.mono − op.mono)`. Immune to wall-clock changes.
3. Else → `occurred_at = device_at + offset`, where `offset` is the sample taken on the connection
   that uploaded the op (the best estimate we have). If `|offset| < 2 s`, use `device_at` untouched.
4. Clamp to `≤ received_at`. If the result is > 1 year from `received_at`, use `received_at` and
   mark the op `time_suspect` (shown as a small "time uncertain" note).

The ack returns `occurred_at`; the client rewrites its local row, so all replicas agree. Clients
apply the same rules locally *before* the ack when they already have a fresh sample, so the jump
is usually zero.

## 4. Scopes, cursors, visibility

### 4.1 Scopes

Every op belongs to exactly one scope:

| Scope | Contains | Replicated to |
| --- | --- | --- |
| `account:<id>` | members, groups, states, fields, front ops, posts, relationships, lists, feeds, buckets, follows (as target), prefs, drafts, stages | that account's devices only |
| `server` | custom emoji set (D-054) | every device |
| `space:<id>` | channels, messages, reactions, read marks, attachments of that space (incl. the internal space) | devices of accounts that are present members of the space |

Followers never receive `account:` ops of others. They receive **views** (§4.3). A follow lives
in the target's scope; `follow.request` and `follow.set_prefs` are written there by the server on
the follower's behalf (`POST /follows`, `PUT /follows/{id}/prefs`) and are refused from clients,
so nobody can sign someone else up for their switches.

**An entity lives in the scope it was made in (D-119).** Projection folds every op on an entity id
into its row, so ingest refuses an op on an entity whose earlier ops are in another scope, even a
scope the author may write (their own account): otherwise anyone could approve their own follow,
set its ceiling, join a bucket, or open, rename or delete another system's member, group, field,
feed or channel. Element sets keyed by the entity (a group's members, a bucket's followers, a
space's members) count as their parent's. `account.set` and `system.set` name the scope's own
account. The one exception is `follow.set_prefs`, kept in the follower's scope by the server.
Payload ids an op names must be its author's too (if the server knows them): a field value's
member and field, a highlight's profile, a member added to a group, the attachments of a message
or post. An id the server hasn't seen yet passes (made offline, still on its way).

### 4.2 Filtering inside a scope

`chorus-core::visibility::can_read(account, op, state)` is the one function deciding delivery.
Notable filters inside `space:` scopes: `system_only` messages go only to the author's account;
reactions/edits to such messages likewise; read marks (`read.*`) go only to the account that
wrote them (no read receipts as ops: per member, they'd show another account who was fronting; the opt-in receipts of D-131 are a separate view, below); channel permissions (`view`, SPEC §5.1) decide which
channels of a space an account receives, and the `history` permission (D-133) whether a member receives
messages the server got before its latest join, or a guest those from before it was let in (D-454, DATA_MODEL §4.4) — this is how a single internal channel is shared with an
outside account (a *guest*: it gets the space's scope but only that channel's ops). Permission
resolution is one SQL rule on the server (`chorus-server/src/access/rights.rs`, DATA_MODEL §4.4): clients
never decide delivery (the same rule is in `chorus_core::perms` only so they can hide controls).
Because different accounts see different
subsets, the digest (§6.4) is computed per *(scope, account)*. When an op that changes the rule's
inputs is accepted (`channel.set_permission`, `space.set_permission`, `space.set_role`,
`space.set_roles`, `space.join`, `space.leave`), every connected device of that scope (except the pusher) gets a `caught` frame
with its fresh digest; a device that gained or lost a channel sees a mismatch and re-pulls the
scope (§6.5), which fetches what it may now see and evicts what it may not. Devices that were
offline repair the same way at their next catch-up. (The pusher is a manager and keeps `view`
unless it denied itself; it repairs at its next catch-up.)

**Read receipts across accounts (D-131, D-157)** are not ops and not part of any digest. A device
asks `GET /channels/{id}/reads` (API.md) when a shared or DM chat opens and also gets a live
`{"t":"read",...}` frame; both are computed from the reader's stored account-level read mark and
both accounts' `share_reads` prefs at that moment (`chorus-server/src/receipts.rs`), clamped to
the asker's own messages with `chorus_core::ticks::upto`. A pref that flips needs no frame: the
next fetch or relay checks again, and a device drops what it holds for a channel when it
re-fetches. Own-system ticks use the account's own `read_state` member rows, which already sync.

### 4.3 Views (read-only, for other accounts)

For content owned by another account (their profile, posts, member directory, follower front
state), the server sends **view records**: already-privacy-filtered projected rows.

- Kinds: `member`, `group`, `post`, `relationship`, `list`, `feed`, `field_def`, `front`.
- Each has `(kind, id, view_version, row | null)`; `null` = no longer visible (evict).
- One cursor per account: `view_seq`. The server keeps a `view_log(account_id, view_seq, kind, id)`
  and regenerates rows on demand.
- `front` views come from `follower_front_view` only — they already include delay/fuzz
  (NOTIFICATIONS.md §5). There is no path to the raw front for a follower.

### 4.4 Cursors

Each device stores `cursor[scope] = highest seq applied` and `view_seq`. Seq is global on the
server; a scope's ops are a subsequence. New scope (joined a space) → cursor 0 → snapshot (§6.3).

## 5. Merge rules

All merge logic is in `chorus-core` and runs identically on server and clients.

### 5.1 LWW-F (field-level last-writer-wins)

Row has `clocks: {field: hlc}`. An op setting field `f` with `hlc h` applies iff `h > clocks[f]`.
Two offline edits to *different* fields both survive; to the *same* field, the later HLC wins. Row
creation is itself an op; a `set` for a row that doesn't exist yet is kept in the log and applies
when the create arrives (projection is over the set of ops, §1.3).

Text fields (bios, descriptions) are LWW as a whole — no character-level merge. The loser is not
lost: the client that lost shows a one-time "your edit to Kai's bio was replaced by a newer edit
from Desk PC · View" notice, and the old text is in the op log.

### 5.2 SET (LWW element set)

Membership-like relations (group members, reactions, bucket assignment, list items, highlights,
space membership) keep `added_hlc` / `removed_hlc` per element; present iff
`added_hlc > removed_hlc`. Add wins over a concurrent remove only if it is later.

### 5.3 Groups tree cycle guard

`parent_id` is LWW. Two offline moves can create a cycle (A under B on one device, B under A on
another). Projection computes `effective_parent_id`: for every cycle in the raw parent graph, the
edge whose `parent_id` clock is **highest** is ignored (that group shows at the root). Deterministic
regardless of order. The UI shows a gentle "Stars was moved to the top level because of
conflicting moves" notice.

### 5.4 APP (append-only objects)

Messages, posts, attachments, switches: the create op creates the row keyed by op/entity id.
Edits append a revision; the displayed revision is the one with the highest HLC (`revision_count`
counts all). Delete is LWW on `deleted_at`; an edit after a delete doesn't resurrect.

Message order in a channel: `(occurred_at, id)`. Offline messages therefore slot in at their
original time with `sent_offline = 1` (D-039). Unread computation uses `received_at`, not position,
so late-arriving old messages still count as unread and the channel shows a "3 new messages above"
jump pill.

### 5.4a Deletes and restores

`deleted_at` is LWW like any field: `*.delete` sets it, `*.restore` clears it; the later HLC
wins, so a restore on one device and a delete on another resolve deterministically. Devices may
**evict** deleted or old content locally (to save space) — eviction is local only, never an op,
and the Trash view fetches evicted items from the server on demand.

### 5.5 Read marks

`read.mark` moves forward only: the stored mark is the max by message order. Never backwards
(unless the user explicitly "mark unread", which is `read.set` — LWW).

### 5.6 TL — the front timeline fold

Input: all front ops of an account. Steps (in `chorus-core::front`):

1. Drop ops targeted by a `front.retract` (retracts themselves are LWW: a retract can be
   un-retracted by `front.unretract` in Advanced).
2. Apply `front.amend`s: for each target, the amend with the highest HLC defines its
   `occurred_at` / `entries` / `note`.
3. Sort by `(occurred_at, hlc, id)`.
4. Fold from an empty front:
   - `switch`: state := entries (normalized).
   - `add`: if subject present → update its level/primary; else insert at `position` (default
     end of its level group).
   - `remove`: delete subject if present (no-op otherwise).
   - `update`: modify level/primary/position of a present subject (no-op if absent).
   - Normalize after each step: stable order `front` entries, then `cocon`, then `present`,
     preserving relative order; at most one `is_primary` (keep the first; if none and there are
     `front` entries, none is primary — the UI then uses the first as default speaker).
5. Each step yields a snapshot → `switch.resulting_front`.
6. Diff consecutive snapshots → `front_interval` rows. A subject's interval continues while its
   `(level, is_primary)` is unchanged; order changes don't split intervals.
7. `front_daily` recomputed for the local days touched.

Incremental: when an op lands at time `t`, recompute from the last snapshot strictly before `t`.
Back-dated inserts typically touch a handful of switches.

### 5.7 Concurrent switch review (D-037)

Every op carries `seen_seq`: the device's cursor for that scope when it created the op. Two front
ops A and B are **concurrent** iff they come from different devices and neither had seen the
other: `A.seq > B.seen_seq && B.seq > A.seen_seq` (ops not yet acked count as unseen).

A `front_review` is created when concurrent A and B satisfy `|A.occurred_at − B.occurred_at| ≤
review_window` (default 120 s, Advanced 0–30 min) **and** their `resulting_front`s differ. Nothing
is dropped: the timeline already contains both. The review card offers keep both / keep A / keep
B / merge (union of entries at the later time, as a new `front.switch`). Resolutions are ordinary
ops (`front.retract`, `front.switch`, `front.review_resolve`).

Reviews are computed by the server (it knows `seq`) and sync down as rows.

## 6. Protocol

### 6.1 Transport

- `wss://chorus.<domain>/api/v1/sync`, JSON text frames, permessage-deflate. One connection per
  device (web: one per browser profile, elected with the Web Locks API; other tabs talk to the
  leader over `BroadcastChannel`).
- Auth: `hello` carries a session token; if it is expired or unknown, the server replies `error`
  `unauthenticated` and closes, and the device renews over REST by signing
  `nonce‖device_id‖server_instance_id` with its key (API.md §2), then connects again. A device
  signed out from another one gets the same `error` mid-connection, on its next frame, and its
  renewal is refused: `403 signed_out` from `/auth/session`, with `signed_out.at` and `wipe_at`
  (D-152); `403 forbidden` from an older server or for a device it doesn't know; `401 bad_key`
  for a key that no longer matches (D-153). §6.5 says what the web client does with each.
- Fallback when WebSockets are blocked: `POST /api/v1/sync/push`, `GET /api/v1/sync/pull` long
  poll with the same payloads. Typing is WebSocket-only: the HTTP fallback ignores typing and never queues it.

### 6.2 Frames

```jsonc
// C→S, first frame
{"t":"hello","device_id":"…","token":"…","epoch":"<server instance>:<epoch>",
 "cursors":{"account:…":1234,"space:…":998},"view_seq":77,
 "digests":{"account:…":{"count":1234,"xor":"9f…"}},
 "clock":{"wall":1790000000000,"mono":81234567,"boot_id":"41"},
 "core":"1.2.0","app":"android 1.0.3","outbox":12,
 "window":1782000000000,          // optional: a windowed replica (§6.5)
 "fence":7,                       // optional: a web tab's lock generation (§6.5 fencing, D-481)
 "caps":["seal1"]}                // optional: what this core can read and write (ENCRYPTION §9.1;
                                  // `seal1` = envelopes v1). Absent = none. A device below what its
                                  // account needs (`account.needs`) is the version gate's (§6.5).
                                  // The server keeps only the names it knows, once each
// and, only from a device that states `access1` (D-453, §6.5 "A lost chat"):
// "known_channels":{"<space>":{"<channel or thread>":["<id of its channel.create op>"]}},
// "lost_channels":{"<channel or thread it hides>":1789999000000}

// S→C
{"t":"welcome","server_time":1790000000123,"epoch":"…","account_id":"…","offset_ms":-340,
 "scopes":["account:…","space:…"],"snapshot":["space:new…"],"core_min":"1.0.0",
 "reconcile":false,
 "read_only":"suspended",   // optional: absent when the account may write; "upgrade_required" wins
 "enabled_caps":["ident2","ident4","seal1"]}   // optional: sorted exact names the release enables (D-536);
                                                // absent on an older server means [] (never a release fallback)
// and, only for a device that stated `access1` (D-453, §6.5 "A lost chat"):
// "access":[{"channel":"…","space":"…","state":"gone","since":1789999000000}]

// C→S: outbox, in creation order, ≤ 500 ops (BATCH_OPS) or 1 MiB of encoded ops (BATCH_BYTES) per
// batch; a unit (§6.5) heavier than that goes alone; nothing over MESSAGE_MAX_BYTES (8 MiB) is read
{"t":"push","batch":"b-17","ops":[{…op envelope…}]}          // "restore":true for reconcile pushes

// S→C
{"t":"ack","batch":"b-17","results":[
  {"id":"…","seq":1250,"occurred_at":1789999000000,"received_at":…,"account_id":"…","device_id":"…"},
  {"id":"…","error":{"code":"forbidden","retry":false,"message":"…"}}]}

// S→C: catch-up and live, per scope, seq-ordered
{"t":"ops","scope":"space:…","ops":[{…,"seq":1251}],"to":1251}

// S→C: views
{"t":"views","records":[{"kind":"front","id":"acct…","ver":9,"row":{…}}],"to":80}

// S→C: end of catch-up for a scope, with the digest the device should now have
{"t":"caught","scope":"space:…","to":1251,"digest":{"count":1251,"xor":"9f…"}}

// C→S: (re)pull a scope, e.g. after a digest mismatch
{"t":"pull","scope":"space:…","after":0}

// both directions, every ~60 s
{"t":"ping","clock":{…}}  /  {"t":"pong","server_time":…}

// S→C when membership changes
{"t":"scope","add":["space:…"],"remove":["space:…"]}

// S→C, only to a device that stated `access1` (D-453, §6.5 "A lost chat"): the account may no longer
// view this channel or thread ("gone"), or may again ("back")
{"t":"access","channel":"…","space":"…","state":"gone","since":1790000000000}

// C→S: ephemeral composer activity; null = unsigned/account speaker
{"t":"typing","channel":"…","member":null,"audience":"all","state":"start"}
// audience: all | system (system-only OR chosen-member draft); state: start | stop
// S→C: only other devices; until is server wall time in ms
{"t":"typing","channel":"…","account":"…","member":null,"state":"start","until":1790000006000}

// S→C before the server closes the socket
{"t":"error","code":"unauthenticated"|"too_many_connections"|"rate_limited"|…,"message":"…"}
```

**Capability acknowledgement (D-536; IDENTITY §11.1).** A writable `welcome` alone does not say
which capabilities the server supports; it only says the account may write. `welcome.enabled_caps`
is the server's explicit acknowledgement: the sorted exact names the server release enables (once
each, from its canonical release constant). Absent on an older server means the empty set
(`enabledCaps = []`). Clients keep separate facts: exact server support (`acknowledges(cap)`, used
by `needs_for_ops`), whether the latest active welcome is writable (`read_only` absent; suspended,
`upgrade_required` and unknown values stay read-only), the capabilities this build states in
`hello.caps`, and the active server/account (never signed out). An editor writer gate
(`mayWriteCapability(cap)`) requires the acknowledged exact name, a writable current welcome, the
client build stating that capability, and the active server/account: never infer support from
`read_only` being absent, and never fall back to the release's enabled set. The R2c wire field and
client plumbing record the acknowledgement. Web and Android state `ident1`, `ident2`, `ident3`, `ident4`
and `ident4m` (`STATED_CAPS`); they stated `ident3` one release before the server enabled it (D-556 (f)), which changed
nothing until it did, and a server that leaves `ident1` and `ident4m` out is the way back from those (D-562): core's `replica::held::wanted` and the writer gate each ask for both sides. A grant is
bound to the server and account whose welcome gave it: an account or server change, sign-out or
erase clears it, and a later welcome replaces it (an absent acknowledgement is the empty set and
the new `read_only` state). A welcome on the current socket invalidates the previous grant before
core validation and installs only after core accepts the frame (a malformed refused welcome leaves
no grant); multi-tab messages carry the lock generation and a new syncing generation clears any old
grant. Before any acknowledgement for the current server and account, offline writers stay
disabled; after one, going offline keeps the acknowledgement and writable state and gated writes
queue in the outbox as ordinary ops. `chorus_core::api::needs_for_ops(prefix, ops, enabledCaps)`
filters by that acknowledged set (`[]` answers `[]`). The acknowledgement on the wire landed with
R2c; R2r added only the core helper and this contract.

Socket limits (OPS.md §9): an account's 21st open socket closes its oldest
(`too_many_connections`); a socket sending more than 200 frames at once or 50 a second sustained
is closed (`rate_limited`). Both are configurable. The client simply reconnects with its usual
backoff.

Typing (D-087) is ephemeral transport, **never an op**. It is never stored in the op log,
projections, exports, PluralSpec, notifications, SSE or webhooks. The server silently drops
invalid typing: the account needs the channel's `view` permission and its space scope, and a
non-null speaker must be a live member owned by that account. Recipients must still have `view`
and scope access at delivery; the pushing device is excluded.

Other devices of the same account receive typing in every space. Other accounts receive it only
in non-internal spaces, with `audience: "all"` and the sender's account-level `pref.set`
(`device: ""`) `share_typing: true`. The default is **false**. Even a guest allowed to view an
internal channel never receives the internal system's typing. A system/chosen-member draft
never announces activity outside the account. Advanced settings call the pref “Show when we're
typing in shared chats”. Shared typing is an explicit chat-activity side channel, independent of
follower front reveals (NOTIFICATIONS §5); it must not be inferred from front state.

At most one `start` per device/channel per 2 seconds is accepted; additional starts are dropped.
A start expires at server `now + 6000`; a stop clears it. Clients refresh while drafts change and
stop on send, clear, channel/speaker/audience changes or disposal. They drop offline typing and
clear received state on disconnect. No catch-up/replay. Disconnecting or replacing a socket
relays stops for active channels. Where several devices type as the same account/member,
stopping one preserves the latest remaining expiry. Clients expire entries locally with the
welcome clock offset. Labels name only own or already-visible members; otherwise use the
account display name (or “Someone”).

### 6.3 Session flow

1. **hello → welcome.** Server checks epoch (§7.3), computes offset, lists granted scopes.
2. **Push outbox** in creation order while the server streams catch-up. Batches are pipelined up to
   4 in flight. Each ack assigns `seq`/`occurred_at`; rejected ops move to *Sync issues* and are
   reverted locally (§6.5). **An answer counts only for what its batch carried** (r17, every row,
   ordinary or protected): an ack names its batch, and it changes a row, its hold or its retry
   counters only when that batch is in flight on this connection and carried that row's id. An
   ack of a batch the connection does not have out (an old socket's, a replay), or a result for an
   id its batch did not carry, changes nothing: the row stays pending, goes again after a
   reconnect, and takes that flight's answer (the server dedupes by id). Before, an old success
   stamped an ordinary pending row, and its real flight's success then saw a `seq` and could not
   correct it. A retry (`retry: true`) of a row no longer on its way (confirmed meanwhile, refused,
   given up) holds and counts nothing, and drops a hold it had. Protected restore copies also need
   the exact frozen record (§7.3). Tests: `a_late_answer_settles_no_ordinary_row_outside_its_flight`,
   `a_retry_holds_no_row_that_already_has_a_seq`.
3. **Catch-up**: for each scope, server sends ops with `seq > cursor`, oldest first, in pages of
   at most 1 000 ops. `welcome` comes first (the client's epoch and scope handling runs before any
   op, and the device is **not** a peer yet), then the catch-up is **segmented**: one segment pages
   at most `[server] sync_catchup_pages` pages (default 64; 256 KiB payload/metadata budget per
   page; one larger op may still advance a page) and at most 2 MiB spooled, from a fresh read-only
   WAL snapshot, and then gives the catch-up lane back, so a long history never holds one lane
   permission or one snapshot across its whole length (a snapshot pins the WAL until it closes;
   `/metrics` reports the oldest open one and the spool). Per-scope cursors carry across segments.
   Each segment records the **visibility witness** (`digests::visibility_version`) read from its own
   snapshot and is published under a short writer hold only if that witness and the account's scope
   list are unchanged — anything that could change which earlier ops someone can see bumps the
   witness before it is accepted, so what is queued is exactly what the account may see under the
   state that writer holds. A changed witness costs **that segment only**: it is staged again from
   the cursors the device has actually been sent, so a reconnect loses at most one segment. The
   segment's prefix keeps at most 64 KiB in memory, then spills into an unlinked temporary file; a
   socket's next segment is not staged until its queue has drained below its byte bound, so a slow
   device costs its own time and one segment of spool, nothing else.
   The final segment's handoff, under the writer, folds a bounded tail (2 048 ops and one 256 KiB
   page per scope) into the prefix, appends each scope's `caught` digest **at that sequence** and a
   `scope` frame for a scope gained or lost since `welcome`, queues everything and registers the
   peer. Live fan-out uses that same writer, so it cannot enter between enqueue and registration. A
   pull pauses live ops for its own scope until its frames are queued; other scopes keep receiving
   live ops. These are ordinary `ops` and `caught` frames, not a new wire snapshot format.
   A tail longer than the allowance is **another segment**; there is no writer-held drain. A digest
   that is not cached is refolded **outside** the writer (in `oplog`-sized pages) and the handoff
   only adds a bounded delta to it, so the work under the writer at a handoff does not grow with the
   history. After 8 discarded segments the device is told
   `{"t":"error","code":"catchup_restarting"}` and closed; it reconnects with its cursors, so no
   progress is lost and the lane is not held by a device that cannot finish. The server never resets
   a cursor to zero. A restore (epoch change) during a catch-up closes it the same way, and the
   reconnect takes the reconcile path above. The lane semaphore is fair and is released between
   segments, so other devices' catch-ups are admitted between segments.
4. **Digest check** after catch-up (§6.4); mismatch → re-snapshot that scope (outbox preserved).
   A page published before an op becomes hidden or visible is what the account could see when it was
   sent; the digest computed at the handoff then disagrees with what the device holds and it
   re-pulls that scope, which is the same one-round repair a catch-up always ends with. Only a pull
   from zero must be exact, because the client sweeps what it did not receive and does not compare
   again — and its segments are validated the same way, so a page it has been sent is never one the
   account could not see at the time.

5. **Live**: new ops are pushed as they're accepted (fan-out to every connected device that can
   read them, including other devices of the same account).

### 6.3a A slow device's socket

Each socket's outgoing queue is bounded in accounted bytes and in ops (`[server]
sync_queue_bytes`, default 128 KiB, and `sync_queue_ops`, default 512; OPS.md §7). Fan-out,
catch-up and the socket's own replies only count and enqueue: no sender ever waits for a device.
A device that goes past either bound (or one frame over it while its queue is empty — a single
large op still makes progress) is told `{"t":"error","code":"slow_consumer"}` and closed. It
reconnects with its existing cursors and catches up through the paged path above, so nothing is
lost, per-connection order stays `seq` order, and a client that already saw a frame sees it again
only if it had not advanced its cursor past it, which the engine tolerates (ops are idempotent
by id). A stalled device costs its bounded queue, its socket and whatever part of one paged prefix
is resident (at most 64 KiB); it cannot slow another device, the writer or fan-out. Frames that
arrive while the socket's work waits for a lane are kept in order, but bounded too (8 frames and
4 MiB, each charged from the same frame budget): a client that keeps sending is closed with
`rate_limited` rather than growing memory before its Hello or while a catch-up holds the lane. A
fan-out frame is split so it never exceeds the byte bound (and never carries more than 512 ops),
and a push batch is capped at four times the client's own `BATCH_OPS` (2 000 ops), refused with a
retryable `rate_limited` beyond it. Pausing the live stream instead and resuming from a cursor was
rejected: it needs the queued ops kept (the memory the bound exists to cap) or re-read from the log
per device, and it makes "complete" depend on a resumption that a permanently dead device never
reaches.

**A busy database (D-519).** Every write transaction the server begins takes SQLite's write lock at
`BEGIN` (IMMEDIATE), so a lock another connection holds for a moment (a backup publishing its
snapshot, an online purge, an operator command) is waited for under the busy timeout, and the hello,
push or catch-up simply goes on. One held longer is answered `{"t":"error","code":"busy"}` and the
socket closes, at any step: the device reconnects after its backoff with its cursors and sends its
outbox again (a batch that got `busy` was not stored), as after `slow_consumer`. Never `internal`,
which is kept for the server's own faults.

### 6.4 Digests

Per (scope, account): `count` and `xor` = XOR of `sha256(op.id)` truncated to 128 bits over all
applied, readable ops. Order-independent and incrementally maintainable on both sides. If counts
and XORs match, invariant 3 guarantees identical projections. A **full projection hash** (sha256
of canonical JSON rows) is available in Developer settings for debugging.

The server keeps a rebuildable `scope_digest` row per (scope, account), filled by the same full
visibility refold on a miss. Accepted ops update warmed rows inside their own writer transaction
(and savepoint): count/XOR include the op only when the account can read it; the watermark moves
even for hidden ops. Duplicate or rolled-back ops do not contribute. Hello, catch-up and rechecks
read those rows, with no change to `caught` or any other frame.

Projection changes that can alter older visibility invalidate space rows before projecting:
space/channel and permission/history/membership changes, message changes, late referenced sends
and attachment links. This is conservative across spaces because files can be reused and offline
references can precede targets. Ordinary new-message appends retain the rows, including across a
connect/reconnect storm; account and server rows survive space invalidations. A stale watermark is
a miss. A windowed space digest (D-075) is cached at its cutoff too, with at most four window rows
beside that pair's full-replica row. A fifth cutoff evicts the least recently used window;
ordinary appends update all rows according to their cutoffs. Snapshot hits skip the `used_at`
write, and the final writer-held lookup records the use, preserving the LRU across read-snapshot
hellos. Window-specific rows cannot grow without bound. Upgrade,
rebuild, restore and purge leave rows correct or empty. The reference implementation remains
independent, and property tests, every chaos step (§9.3) and load final verification compare stored
rows with it. Aggregate hit/recompute/drop counters are in OPS §7.

**The version gate's digests (ENCRYPTION §9.1, E2a).** A device below its sealed account's gate is
sent no op holding an envelope, so its digest is its own filtered view: the same refold with that one
more rule, in every scope (it never takes the account-scope or no-foreign-op shortcuts), at hello,
at the handoff and in a fan-out recheck — no repair loop. Its digest is never a row: it is folded
from the log each time and never read, stored, touched or extended (`digests::digest_for`), so every
row stays a capable reader's and the rule version stays `"3"`. The fan-out's per-batch memos are
keyed by the gate flag too (two devices of one account may differ).

The same conservative invalidation cases advance `server_meta.digest_visibility_version` in
the accepting transaction, even when the cache is empty. Clearing the derived table advances it
too. The snapshot handoff rejects an unpublished draft when this witness or its granted scopes
changed, and restarts from zero so newly visible older ops are included. An unchanged witness
proves that adding the complete visible new tail to the snapshot digest is sufficient; a miss
can then be seeded without refolding history under the writer. The result is checked through
`digests::digest_in` before enqueue. No page from a rejected draft reaches the device. Existing
pre-connect divergence still uses the normal digest repair protocol; pending restore history
is preserved because staging never removes/re-adds a scope as a reset.

### 6.5 Client engine

**Units (D-547).** Some changes are several ops that must never
arrive apart: a relationship's recorded change (IDENTITY §5.5) ends the old row, starts a new one
(on a v1 row, a v1 patch and a v2 patch) and may post a Journal note; the old row's end alone, or
the new row without its dates and overrides, would change history and could grant access neither
state grants. A device writes them as one **unit** (`Replica::create_unit_with`, `createUnit` on the
web and Android): every op of it carries the optional envelope field `unit`, the ids of all its ops
in the order they were made (2 to `MAX_UNIT` = 64, this op's own among them; `op::validate_new`
refuses any other shape). The field is on the op itself, so it survives every place the outbox goes:
the saved rows, a reload, another tab's handoff (`adopt_local`).
- **The pump** (`fill_batch`) puts a unit in one batch or none: met in the outbox, it takes every
  still-unsent op of the unit, in unit order, or closes the batch before it when it does not fit
  (the unit opens the next one). It waits whole: while one of its ops is in flight or held, or
  waits on an op outside the unit that is not accepted yet (the dependency rule below, with the
  unit's own creations not counted: inside a unit a dependent rides with its parent). Restore
  copies carry no unit (the server never stores it, and a device clears it when a copy is stamped
  as accepted, `Stamp::apply`, or demoted for a restore, `demote_for_restore`). When the pump has
  to break a cycle (`break_cycle`) a unit is one node: it waits on what any op of it waits on outside
  it, a unit with an op in flight or held is left out (its ack or tick brings the next pump), and a
  unit is never what is sent to break a cycle, so a second pump, or a held parent's tick, never
  releases a unit ahead of an op it needs; another cycle of the queue is still broken.
  `cancel_held` gives up every op of the unit still in the outbox, held or not (and any sync
  issue an older server left for one), and refuses while one of them is in flight.
  **Known limit:** a cycle made only of units (each waiting, through an op outside it, on another
  unit) has no op the pump may send to break it, so it waits until something outside changes. No
  flow writes such a queue (a relationship change, a dual replacement and their notes name nothing
  outside themselves that waits on them); it is a limit of recovering a malformed queue only, and
  an op that is not of a unit on the same cycle is still sent to break it.
  **Size.** A unit goes in one push, so its ops encoded as sent (each naming the whole unit) may
  weigh at most `UNIT_MAX_BYTES` (6 MiB, under the server's 8 MiB `MESSAGE_MAX_BYTES`). `createUnit`
  refuses a heavier one before adding anything (`too_large`, "This change is too large to send in
  one piece. …", shown as it is); one an older build queued is refused on the device at the next
  frame, as a change in Sync issues, never sent again. A unit that does not fit in what is left of
  a batch (`BATCH_BYTES`, `BATCH_OPS`) opens the next push, alone if it is heavier than a batch.
  Tests: `a_unit_never_splits_across_batches` (one, two and three places left in a batch),
  `a_unit_waits_whole_and_carries_its_own_dependents`, `a_held_unit_goes_again_whole`,
  `a_unit_is_stamped_sent_together_and_cancelled_whole`, `a_waiting_unit_stays_waiting_on_every_pump`,
  `a_free_op_of_a_held_unit_does_not_block_an_unrelated_cycle`,
  `a_unit_after_a_nearly_full_batch_opens_the_next_push`,
  `a_queued_unit_too_heavy_to_send_is_refused_on_the_device`,
  `a_unit_too_heavy_to_send_is_refused_before_anything_is_added`.
- **The server** (`app/sync.rs`, `accept_unit`) first asks `sync::unit_refusal` (the one check,
  shared with `MemServer`): each op's unit shape (`op::unit_shape`; else `bad_unit`, before any
  lookup) and no op of it twice in the run (`bad_unit`), then whether it arrived whole (below). Then it judges a run of ops naming the same unit in one
  savepoint, in order. Any op refused or held rolls the whole unit back, and `sync::unit_answers`
  (the one place, shared with `MemServer`) answers it: the deciding op (the first refused for good
  other than `upgrade_required`, else the first refused for good, else the first held) keeps its
  answer, the others are refused `unit_refused` (`A change it goes with was refused: …`) or held
  `unit_waiting` for the same wait, so the device sends them again together. A unit refused only
  `upgrade_required` is refused so whole, so the upgrade's recovery (D-528, `relist_upgraded`)
  sends every op of it again together; a unit any op of which was refused for good on another
  ground stays refused, nothing of it relisted. An op of the unit stored before this push (a
  duplicate) keeps its stored answer: the rollback cannot take it back. Companions never get the trigger's code: a device judges `unknown_parent` expiry per op
  and would refuse a companion apart from its unit. A unit that did not arrive whole (an op of it
  neither in the run nor stored before **by the same account**: another account's op id is never
  looked at) is refused `incomplete_unit`. Each op of a unit is counted in the metrics once, by its
  final answer after the unit is decided (`ingest::Outcome`): a held unit is all held, a refused one
  all refused, an op stored before a duplicate; nothing is counted on a storage error, and the
  accepted counter never goes down (Astra d547 r2). The stored op and what is sent on carry no `unit`, a restore
  re-push included. The answer codes are core's (`UNIT_WAITING`, `UNIT_REFUSED`, `BAD_UNIT`,
  `INCOMPLETE_UNIT`): `tests/guards/unit_choke_point.rs` fails if any other source spells them, if any
  server source uses a decision constant (only `UNIT_WAITING`, in `accept_unit`'s held chain), if
  `accept_unit` builds an answer itself, if `unit_refusal` and `unit_answers` are not called inside
  `accept_unit` and `MemServer`'s push, or if the
  accepted counter is ever decremented (D-443); it checks itself against a local
  completeness answer, one built by a helper in another module, and a call moved elsewhere. Also `a_unit_counts_each_op_once_by_its_final_answer`,
  `a_restore_push_never_gets_the_stamp_of_an_op_it_cannot_receive`. Tests: `a_unit_is_taken_whole_or_not_at_all`,
  `a_unit_meets_foreign_ids_stored_ops_repeats_and_holds` (a real slow-mode hold, held whole, taken
  whole later), `another_accounts_stored_op_is_never_a_duplicate`,
  `an_op_stored_before_keeps_its_answer_when_its_unit_is_refused`, `a_unit_run_with_a_repeated_op_is_refused`,
  `an_upgrade_brings_back_no_part_of_a_unit_refused_for_good`,
  `a_unit_is_answered_whole_and_companions_wait_on_their_own_code`,
  `the_reference_server_takes_a_unit_whole_or_not_at_all`, `a_stamped_copy_carries_no_unit`,
  `a_broken_cycle_never_sends_a_held_unit_member`, `cancelling_a_held_op_gives_up_its_unheld_companions`,
  `an_upgrade_brings_back_the_whole_unit`, `a_copy_demoted_for_a_restore_carries_no_unit`,
  `the_reference_server_checks_a_unit_as_the_server_does`, `a_held_unit_does_not_block_an_unrelated_cycle`.
  A server from before units ignores the field and judges the ops one by one; they still arrive in
  one batch. The web journal (`journal.ts`) keeps one key per row by design: a tab lost mid-write can
  leave part of a unit, which a server with units refuses `incomplete_unit` (nothing applied).

**Held ops (D-076).** An ack error with `retry: true` and `retry_after_ms` holds that op: `pump`
skips it until then, `tick(now)` sends it once the time has come, `held()` lists them for the UI
and `cancel_held(id)` drops one before it is sent (it leaves through `Changes.removed`). Other
retryable errors stay pending and go again with the next pump, as before. A closed Android app wakes at the
deadline for every deferred op except answers to held changes and the ops in their units (`review` in
`held()`, read by `HeldMessages.nextWakeAt`). A paused server puts those off for another minute each time,
so they go with the periodic sync or when the app is opened.

D-557 uses the usual retry answer (`held_paused`, 60,000 ms). Companions can get `unit_waiting`.
Only a matching batch and still-pending op count. The pause indication lasts through a retry in flight,
until the last such op gets another answer or leaves the queue. A new account starts clear. The reason
lives in the syncing tab or app only, so after a restart or tab takeover the indication can wait for the next answer.

The deadline is saved with the outbox (`MemStore::held`, D-468): a tab taking over and a restart send nothing before the time
the server gave (`a_retry_deadline_survives_a_takeover_and_a_restart`). Cancelling a held op pumps at
once on both hosts (the web's `cancelHeld`, Android's `cancelHeld` call `tick`), so a dependent that
waited on it goes without another event.

**A dependent of a held op (same batch).** The server judges a batch's ops in order. When it
answers a **creating** op `later` without storing it (`slow_mode`, `blob_pending`, `unknown_parent`),
a later op in the **same** batch that names that op's entity — a typed `(table, entity)` from
`chorus_core::sync::deps`, matched in the same table (`"poll"` matching a `"message"` or `"post"`) —
is answered `later` too, with the same code and wait, and nothing is stored for either. So a message
and a reaction (or pin, thread, vote as that member) sent together into a slow-mode channel are both
held, not the parent held and the child refused for good ("no such message" is not retryable, so a
client would have dropped it). Both go again with their own ids, which ingest accepts idempotently.
Only creating ops hold anything (`op::creates`, through `sync::stored_dep`): a `poll.nudge`
`nudge_cooldown` or a `channel.set` `blob_pending` holds no sibling, so an edit or a rename behind
it is judged normally. New clients will not batch a dependent with its parent; installed ones still
do. A thread that names a held message is held with it, whatever its own id; the table makes the
hold exact in the other direction: a held (or refused) same-UUID thread never holds or poisons an
edit or pin on the message.
**A parent that has not arrived (D-167 finding 6).** An op is never sent before the op that
creates what it names: it waits while any op of this device it has not had accepted yet creates
that entity — one in flight or held, or still pending anywhere in the outbox, ahead of it or
**behind** it — and that includes the copies a restore puts back into the outbox (SYNC §7.3): a
restoring create is on its way like a new one, so a reaction or reply on a message whose restored
copy is held (its file not on the restored server yet) waits for it too. **Restore copies obey the
same rule among themselves**: a restored reaction never leaves in the batch after its restored
message while that message is in flight or held — outside the restore window the server judges both
as fresh ops, and its same-batch hold does not reach into the next batch, so the reaction would be
refused for good (`a_restoring_reaction_waits_across_a_batch_boundary`). A restore copy waits only
for other restore copies, never for a new op (it was accepted once, after its parents, which are on
the server or in the restore set), so the two queues cannot wait on each other in a cycle. The rule
does not depend on the outbox being in creation order: an outbox saved by an older build, a tab
adopting another's ops (`adopt_local`) or two
tabs writing in the same millisecond can leave a dependent first, and the engine holds it
(`ClientEngine::pump`, `fill_batch`). The entities created by pending new ops come
from `ClientStore::pending_creates`, recomputed once per `pump`: a pass over the outbox ids (a
10 000-op outbox costs one pass per pump, and `pending` walks past the remembered blocked ids, so at
most `MAX_IN_FLIGHT` passes, not one per op). The restore copies' come from
`ClientStore::restoring_creates`, indexed by created pair once per connection and again only when
copies are added (`ClientStore::restore_version`), so a 40 000-op restore is classified once, not
on every pump of its drain (`a_large_restore_is_classified_once_not_once_per_pump`). An entry of
that index holds nothing once its op has left: every check asks `ClientStore::unaccepted` first, so
an acked, refused, pulled, forgotten or cancelled copy never needs an event to release what waits on
it. Whether an op is a restore copy — asked for every new op on every pump, and on every ack,
sweep and trim — is an index lookup (`MemStore::restoring` is a `RestoreQueue`: the ordered list it
always was, saved as that list, plus an index), so 10 000 fresh writes behind a 40 000-op restore
cost 10 000 lookups (160 000 comparisons) a pump, not 400 million comparisons
(`a_mixed_outbox_costs_no_quadratic_restore_lookups`). The classifier is
`chorus_core::sync::created_dep`, the one
answer to "which `(table, entity)` does this op create" (D-443), so the send rule and
`parent_state` cannot disagree about an upsert-only parent. Both sides of the comparison are
`(table, entity)` pairs
(`crate::sync::Dep`), so a thread sharing its parent message's UUID never collides or falsely
blocks. An op is never blocked by the entity it creates itself,
and `waiting()` reports how many ops the last pump found waiting, for the UI's "N waiting to
sync". A true cycle — two pending ops each naming what the other creates — cannot resolve by
waiting: one of it goes and the server decides (a well-formed client does not make one). That
check runs only after the walk has read the *whole* queue - a scan cut short by the bound may stop
before the creator a dependent names, which is a chain, not a cycle - and it re-reads the queue
against the in-flight set rather than only the ops the call examined (a pump skips what an earlier
one remembered, and one of those may name an op that has since gone in flight: that is waiting, not
cycling). It follows "waits for" links from the first op until one repeats and sends the earliest
member of that cycle — never an op that only names the cycle, such as a reaction ahead of it,
which would be refused for good (`a_cycle_behind_a_long_head_sends_a_member_of_the_cycle`).

**The pump always resumes.** After every pump while connected, either a batch is in flight (its
ack pumps again), or every op of both queues has been read in that pump or is remembered as
waiting on a creator that is still unaccepted — in flight, held (the host's held timer calls
`tick`), or blocked in turn on one of those, or on a cycle the rule above breaks. So a walk cut
short by `PUMP_SCAN` with nothing in flight does not stop there: no ack would come and the host
has no timer for it, so the same pump carries on past what it remembered (each op is read at most
once). A welcome alone sends a creator behind thousands of blocked dependents
(`a_welcome_sends_a_creator_behind_a_long_blocked_head`); with a batch in flight the bound holds
and the next ack resumes the walk.

The server refuses such an op for good (`forbidden`, `retry: false`: it cannot tell "not there
yet" from "never there"), and a refused op is never sent again, so this is what keeps a dependent
offline write — a reaction to a message held through a suspension, a send into a channel made
offline, an op by a member made offline — from being lost when a held parent is answered after it.
Waiting for the same batch matters because the server answers a batch op by op and can hold the
parent (`slow_mode`, `blob_pending`) without storing it, then judge the dependent against a log
that lacks it. The cost is one round trip per level of dependency among unsent ops; independent
ops are not delayed, and a head of blocked ops does not hold up the batch (`fill_batch` walks past
them, bounded by `PUMP_SCAN` while a batch is in flight). "Creates what it names" is exact: a create, an append (a message, a
post, an attachment), or a `set` on a table whose only writes are upserts. An edit, a reaction, a
read mark or a `set` on an existing row of a table that has create ops never blocks anything. On an
upsert-only table every `set` counts as creating, because the client cannot tell the first one from
a later rename: a `bucket.set` that only renames an existing bucket still holds a `bucket.assign`
behind it for one round trip, and it counts as the row's creator in `parent_state` and in a
dismissal (a refused or dismissed rename marks its dependents `Rejected`, like a refused send).
Neither can change an answer: a confirmed `set` in the store wins in `table_dep_state`, and
`parent_state` is read only on an `unknown_parent` ack.

The clocks are part of the answer (SYNC 3.1): `absorb` observes the HLCs of the ops another tab
broadcast, and the builder (`add_ops`) advances past every saved op it loads even when no
`hlc_last` was saved, so
an op this device makes is always newer than everything it already holds — two tabs in the same
millisecond included. The outbox's own HLC sort (`relist_unsent`) is display order; nothing about
safety relies on it.

**Any tab may take over, a restore included (D-467, D-469).** A tab asks for the sync lock *before*
it reads the saved outbox; a tab that got it read only what was on disk while no other tab could
change it, and syncs as a fresh start. A tab that did not get it follows. When the lock comes to it
later (the syncing tab closed), it waits for its own saves, builds its replica again from what is
saved, exactly as a reload does (the one builder, below), and connects only after that. Restore
copies on their way are no exception: D-467 refused that takeover, and since the takeover's build is
the reload's (D-468) the owner lifted the refusal (D-469). The tab that takes over carries the
restore on from what the last syncing tab saved, so it never meets a demoted copy from its own
memory, which is what rounds 4 to 7 kept reconciling (`a_takeover_never_meets_a_restore_copy`).
D-467's other rules still hold through the takeover: nothing local is deleted or swept while the
window is open, and a cancelled op is never sent again. A tab from which the browser takes the lock
while it is still open (another tab steals it) stops syncing and writing the shared metadata at
once, and follows; if the lock comes back it takes over the same way. `web/src/lib/sync/restore-takeover.test.ts`
takes over during a restore with the real core and compares the result with a cold start from the
same saved state.

**What is saved is the truth: one builder, one writer (D-468, ACCESS-core-deps r9).** Eight rounds
patched the paths by which a tab's memory and the disk disagreed one at a time; these invariants
remove the paths.

- **One builder.** Exactly one function turns what a device saved into a replica's working state:
  `Replica::begin` (the saved metadata) → `Replica::add_ops` (every saved row, in slices) →
  `Replica::settle_saved` (through `adopt` or `restore`). A cold start, a reload, the journal of the
  last page (it is written to the disk first and read like any row), a web tab taking over, and
  Android all come through it: on the web through `SyncClient.openSaved`, on Android through its one
  `CoreReplica.restore`. Each saved row is admitted against the saved metadata by
  `MemStore::admit_saved`, the single cancellation and scope filter: a row a saved tombstone names
  that the server never stamped is not loaded and leaves the disk
  (`a_cold_start_never_shows_or_sends_a_row_its_tombstone_names`); a server copy of a tombstoned op
  ends the tombstone; a confirmed row or restore copy of a scope the saved list no longer names is
  forgotten, the device's own unsent ops staying to be refused with a reason
  (`a_takeover_forgets_a_scope_the_last_syncing_tab_lost`). The saved retry deadlines come back with
  the metadata. Nothing of a previous tab's memory is unioned over it: a tombstone in memory applies
  only through the tab's own writes, which reach the disk before the build reads it, and never
  removes a newer saved copy (`an_old_tombstone_never_deletes_a_newer_saved_copy`). Guarded by
  `crates/chorus-server/tests/saved_state_choke_point.rs`, a scan of core, the web client and the
  Android data layer with a planted second builder of each kind.
  Saved rows are whole records (D-488 Phase 2C): `admit_saved` admits or refuses a receipt with its
  body, and treats a receipt-bearing row as a server copy even after a demotion cleared its `seq`
  (a tombstone never removes it; a lost scope forgets it). `settle_saved` then checks the restore
  markers (`MemStore::settle_restore_markers`): a marker whose row is missing or confirmed goes, an
  unconfirmed receipt-bearing row without one gets it back, and no receipt-bearing row stays in the
  local order. `relist_unsent` and `adopt_local` never make server history a fresh write of this
  device: `adopt_local` takes only ops without server stamps, since a demoted copy keeps them. The
  legacy JSON facade's `restore`, `add_ops`, `absorb` and `adoptLocal` refuse a row that carries a
  receipt rather than drop it (`raw_ops_legacy_saved_and_handoff_entry_points_refuse_receipts`).
- **One writer of the shared metadata.** Only the syncing tab saves the metadata (outbox, tombstones,
  cursors, scopes, refusals, deadlines). A tab that follows saves only the ops it makes and sends
  them to the syncing tab. A person's action there that changes the shared metadata — dismissing a
  refused op from *Sync issues*, cancelling a held op — goes to the syncing tab over the tabs'
  channel and is answered once that tab has saved it; with no syncing tab answering, it is refused
  with *"Chorus syncs in another tab of this browser: use that one."* and nothing changes. It is never
  applied only in the follower's memory (`web/src/lib/sync/onewriter.test.ts`).
- **Hidden is not deleted.** A pending restore copy written by another account is not shown — not in
  the projection, its revisions or search, not in *Sync issues* if the server refuses it, not by
  its status — until the server accepts it or sends its own copy (the one read rule, next). The server may hold such a copy
  for good (the account is suspended, or no longer reads that history) and no catch-up can tell, so
  the device must not keep showing what only its own old copy says. It stays on the device (D-467
  rule 2: nothing local is deleted while the window is open) and shows again once confirmed
  (`a_held_restore_copy_of_another_account_is_not_readable_until_confirmed`). The device's own
  account's copies stay shown. **Owner-confirmed (D-469, 2026-11-29):** this hiding is the intended
  behaviour, not a regression to fix; reviewers need not raise it again.
- **One device-side read rule (ACCESS-core-deps r11).** One function decides whether a stored op may
  be shown on this device, and as what: `MemStore::readable(id, Read)` (its body is
  `MemStore::admits`), with `Read::Content` (the projection and its incremental refresh,
  revisions, front histories, search — which reads the projection — and notifications rendered
  from the model), `Read::Issue` (*Sync issues*, whose text can be read and copied: web
  `SyncIssuesPage`, Android `Chorus.refreshIssues`, both from `Replica::sync_issues` through
  `MemStore::issues`) and `Read::Status` (the Fixed list's `op_status`, a held message's entity).
  `shown`, `visible` and `issues` are that rule; nothing else in core compares an op's author with
  this account. Exports are built by the server, never from a device's copy. The cold-start
  snapshot is shown only under the rule it was taken under: it carries `MemStore::shown_key` (a key
  of this account, the scope list, the restoring list, the refusals and the tombstones), and
  `readSnapshot` checks it against the saved metadata before the first display (CLIENTS §4.3), so a
  snapshot taken before a restore demoted another account's copy, or before a space went, is
  never shown while the ops are read; the builder then validates the rest (`adopt`). **One
  consistent head read (r12):** `loadHead` reads the device, the metadata, the clock, the snapshot
  and the commit count in one IndexedDB transaction; a tab opening reads it again right before the
  first display and checks the snapshot against the metadata of that same read, with nothing
  awaited in between. A commit the syncing tab tells of before or while the tab opens is kept (the
  tab listens before it reads): the snapshot on screen is checked against the disk at once, and a
  build that started from an older head is done again from the newer one before anything of it is
  shown (`web/src/lib/sync/head.test.ts`). What remains is the ordinary lag of any follower: a
  commit that lands after the display's read is shown once the tab has heard of it. Tests:
  `a_refused_restore_copy_of_another_account_is_not_in_sync_issues` in core (`replica.rs`), on the
  web (`readrule.test.ts`, real core) and on Android (`RefusedRestoreCopyTest`, the phone's
  `CoreReplica`); `cold_start_does_not_show_stale_snapshot_during_restore_or_scope_revocation`
  (`readrule.test.ts`, ops read slowly). Guarded by
  `crates/chorus-server/tests/device_read_choke_point.rs`: a second author rule in core, a
  `Replica` function outside the named sync machinery (or the wasm, UniFFI or JSON binding)
  reading stored ops or refusals past the rule, a web read of stored ops outside `loadOps`, a
  snapshot parsed outside `readSnapshot` or without the core's check, and an Android query of
  stored rows beyond the one restore, each with a planted bypass.
- **Fencing: the syncing tab is whoever holds the current lock generation (ACCESS-core-deps r11).**
  Rounds 6–10 closed web tab races one at a time (a lock taken while a tab still opened, a save
  that finished after the lock went); this removes the class. IndexedDB keeps a counter, the lock
  generation, with the metadata it guards (since r12 the `kv` record `lock_grant`: `gen`, a
  counter that only grows; `token`, a fresh random 128-bit value per grant, which the fence
  compares; `store`, a random value naming this copy of the database). A tab the Web Lock is
  granted to claims a new grant in its own transaction **before it reads anything**
  (`claimGeneration`). **The fence survives a wipe (r12):** erasing a signed-out copy (`wipe`)
  clears everything but this record, and moves it on itself — a new generation, a new token, a
  new `store` — so a write fenced before the wipe and still queued in any tab (the syncing tab's
  save, or another tab's own ops, whose fence carries the `store` it opened) is refused after it,
  whatever generation a later enrolment's first tab gets
  (`wipe_then_reenrol_does_not_admit_old_fenced_save`, `fencing.test.ts`). **Every IndexedDB write
  is fenced (r13, Kimi r12 finding 2):** a write on behalf of the account — the device record a
  renewal or a sign-out saves, a device setting, a staged upload and what the uploader writes back
  — carries the copy of the database the tab opened (`store` of its first head read) and, where it
  matters, the device or account it was for, taken when the work began (`onBehalf`); its
  transaction aborts unless the copy is still that one and the stored device still that device of
  that account. An enrolment carries the copy that is there when it starts (`enrolling`). Only the
  two writes that move the fence itself, `claim` and `wipe`, are unchecked. So a renewal, a file
  being hashed or a setting begun before another tab erased the copy (or a new device enrolled)
  writes nothing after it: `eraseKept` need not wait for them, the fence cancels them
  (`wipe_then_reenrol_does_not_admit_old_renewal`, `wipe_does_not_admit_a_pre_wipe_blob_stage`,
  `owned.test.ts`). The offline file cache is not IndexedDB: the uploader reads the fence right
  before it keeps a file there, which leaves a window of one cache write.
  Every write the syncing tab makes to the shared state — ops, removals, tombstones, the outbox and
  the rest of the metadata, the clock, the snapshot — is one transaction that first reads the
  stored generation and aborts unless it is the tab's own (`write` in `persist.ts`, the one way
  the web client writes IndexedDB). A change made while the tab synced is written under the
  generation it held then, whole, or not at all: never downgraded to a follower's ops-only save.
  The socket opens only after such a check (`open`), and every frame the engine makes leaves only
  after the save before it committed under the fence (`changed` → `sendFenced`); **nothing is
  sent after a failed save** (the frames wait for the next save that commits, on the socket they
  were made for). **Every socket write — the hello, pushes, pings, typing — goes through one
  `sendFenced` (r12, D-481)**, which writes in order and reads the grant again from IndexedDB
  immediately before each write, with nothing awaited between that read and the write: a tab whose
  lock went after its save committed sends nothing and steps down
  (`lock_steal_after_commit_before_send_does_not_push_cancelled_op` and the storage-failure case,
  `web/src/lib/sync/sendfence.test.ts`). **The server enforces it too (D-481):** a check in the
  browser cannot close the gap between the check and the write, so `hello` carries the tab's lock
  generation (`fence`), the server keeps the newest it has seen per device (in memory; after a
  restart the first hello sets it, and every tab checks its grant before it opens a socket), and it
  refuses a hello from an older one, refuses every push from a socket whose hello said an older
  one, and closes such a socket as soon as a newer hello arrives, each with the error code
  `stale_tab`. Hello publishes its generation under the same database writer that each fenced
  push holds while checking the generation and committing the batch. People never see the error:
  the tab steps down and builds again from what is saved. A hello
  without `fence` (Android, one process; an older web build) is not fenced
  (`a_push_from_an_older_tab_generation_is_refused`, `sync_e2e`). **What remains:** a push that
  reached the server before the new tab's hello is an ordinary push that raced whatever the new tab
  does next. **If the new tab cancels that op (a held message, D-076), the cancel becomes a delete
  (owner, D-482):** the server already has the message, so once its copy reaches the syncing tab the
  cancel is an ordinary `message.delete` of it, sent by that tab. Others may briefly see the message,
  then see it deleted, as after any delete; this browser shows it deleted. The intent is saved with
  the cancel's tombstone, under the fence (`cancelled` in the metadata), and the delete op is made in
  the same change that clears it, with an id derived from the cancelled op's: a reload or a takeover
  between the cancel and the copy, or between the delete and its ack, sends one delete, and the
  server keeps one. Only an op the person cancelled is ever deleted (core
  `a_cancel_that_raced_a_sent_copy_deletes_it_once`; web
  `a_cancel_that_raced_a_fenced_out_send_deletes_it_once`, `sendfence.test.ts`). `lead()` takes the
  generation and refuses without it. A fence that fails writes nothing, sends nothing, and the tab
  steps down (`stepDown`, the one way a tab stops syncing): it closes its socket, builds its replica
  again from what is saved (what it held only in memory was never written) and follows. IndexedDB
  runs transactions over the same store in the order they were made, so a tab that raised the
  generation reads only after every write fenced with the old one has committed, and every such
  write made after that fails: **a stale tab cannot write or send by construction, whatever its
  awaits were doing when the lock went.** An action done for a follower (a dismissal, a cancel) is
  acknowledged only after its fenced transaction committed; if the fence failed the follower gets
  the one-tab refusal above and nothing is acknowledged. A tab that doesn't sync writes only the
  ops it made, each only if no copy is stored, so it never replaces another tab's copy. Tests:
  `web/src/lib/sync/fencing.test.ts` (`startup_lock_steal_before_open_completes_never_leads`, paused
  in the head read and in an op slice; `lock_steal_during_cancel_save_does_not_ack_or_resend`, a
  slow earlier save), with the real core and the real `persist.ts` over a fake IndexedDB that keeps
  the transaction order (`browser.test.kit.ts`); guarded by
  `crates/chorus-server/tests/fenced_writes_choke_point.rs`, which fails on an IndexedDB write
  outside `write`, on the shared state written with an open fence, or on a frame put on the socket
  outside the fenced path, each with a planted violation.
- **A tab that doesn't sync derives from the disk, never from deltas (ACCESS-core-deps r12, D-481).**
  Every save of the syncing tab that changes the shared state — ops, removals, or metadata alone (a
  restore demotion, a refusal, a dismissal, the scope list, the account) — raises a commit count
  in the same transaction (`kv` key `commit`), and the syncing tab tells the other tabs the new
  count (`changed`, nothing else). A follower's replica is always what the one builder (`openSaved`,
  D-468 A) makes of what is saved: when it hears of a count above the one it was built from, it
  builds again (`rebuild`), one build at a time, going round once more if a newer count came
  meanwhile. Nothing is applied to it from a message, so it can hold no state the read rule cannot
  see (a confirmed copy the syncing tab demoted, a refusal it saved) and shows exactly what a cold
  start from the same disk shows. Until a build is done it shows the last one. **A build is one
  commit (r13):** the head and the op slices are separate transactions, so every build reads the
  commit count again after its last slice and is discarded, before it is installed, when the count
  moved or a newer commit was heard (CLIENTS §4: a displayed replica is one commit;
  `a_follower_never_publishes_a_mixed_head_and_op_slice_build`). Tests:
  `web/src/lib/sync/followers.test.ts` (`a_refused_restore_copy_of_another_account_is_not_shown_in_a_second_tab`;
  `a_follower_equals_a_cold_start_after_every_commit`, random sequences of commits in either tab,
  reconciles, refusals, dismissals and a lost space, compared with a cold start after each).
  Guarded by `saved_state_choke_point.rs`, which fails on an `.absorb(` in the web client.

**What the person gave up stays given up, in every tab.** Cancelling a held op (D-076) or
dismissing a refused one takes it out of both queues and leaves a tombstone in the saved outbox
(`MemStore::dropped`, kept until a server copy of the op arrives). `MemStore::wants` — no server
`seq`, not refused, not given up — is the one answer to "is this op still on its way"; both queue
walks, the creator index, the outbox count, `relist_unsent` and `adopt_local` ask it.
A tab that missed the removal when the syncing tab closed builds its replica from the disk at
takeover, where the copy is gone and the tombstone filters any row a journal put back, instead of
sending it again (`takeover_does_not_replay_what_was_given_up`: a cancelled or dismissed restore
copy, metadata from an older build that still lists it, and a cancelled new op; the restore cases
take over since D-469 and still send nothing). Only a copy newer than the decision retires a
tombstone when a replica opens: a confirmed one (a `seq`) or one carrying a receipt. A demoted
unsigned protected copy (server stamps, no `seq`, no receipt) is not newer: the tombstone stays and
the copy leaves the disk (`reopening_keeps_the_dismissal_of_a_stale_unsigned_protected_copy`, r17).

**Suspended accounts (D-167).** While an account is suspended the server refuses every op it pushes
with `{"code":"suspended","retry":true,"retry_after_ms":30000}`: the held-op path above keeps the op
on the device (never `reject`, so nothing is lost) and sends it again half a minute later, without a
push/ack spin. Pulls, catch-up and digests are unaffected, so the device still reads everything it
may read, and an account resumed later gets its queued writes accepted on the next try. REST writes
answer `403 suspended`, uploads `403 suspended`, and a new sign-in `403 suspended`; exporting stays
possible (D-167: read and export, no writes).

**A lost chat (D-453, ACCESS §4.5).** A chat this account can no longer view is hidden on the device and
kept, never deleted. *The server and core support this; web and Android state `access1` from slice B3 on.* The rules, all in `sync/kept.rs`:
- **What is lost.** Only `gone` and `back` with a channel, space and positive `since` count. Every `since`
  the server gives comes from one clock of its own (`access::notices::stamp`), whether the notice is in its log or
  only in a welcome: each is later than all before it, also within a millisecond and after the PC's clock was set
  back. The device ignores older and tied notices. It saves the last notice for each chat with the metadata (`MemStore::access`). Lost with a chat are its messages, everything
  about them, the files only they carry, and every thread under them at any depth, named or not (`Lost`,
  the one answer to "is this op of a lost chat"). A message can come after what names it (an edit, a thread,
  its file), as one's own words do from a server that still sends them: what is lost is then worked out
  again before anything is shown or swept (`look_again`). The server names every thread that goes with a chat
  (ACCESS §4.5), because a windowed device may not hold the message a thread hangs under.
- **What nobody can place.** An op about a message the device does not hold, or a file none of its messages
  carries, names no chat. While any chat is lost, unresolved rows and their descendants are
  hidden with the first notice, before a restore push or a sweep (`unplaced`). A crash before a thread's
  own notice therefore leaves its confirmed replies hidden. Canonical redelivery can place them again.
  While links are missing, even a pending op or a row the server still counts stays out of the projection.
  A file needs a readable carrier. A visible local draft counts, a refused or hidden draft does not.
- **Where it goes.** Confirmed ops of it move to `MemStore::kept`, before anything of the frame is swept or
  forgotten. Nothing that reads the stored ops meets them: not the projection, search or unread counts, not
  the digest, a sweep, a window trim or a lost space. On the disk a kept op is its ordinary row with the
  `seq` negated, saved in the transaction every change is saved in, so neither host's storage changed and
  sign-out and erasing clear it with the rest. `seq` 0 says that the server was restored since, so it may
  not have the op. A kept row whose `seq` is still positive is one the server goes on sending (the account's
  own words, until the server hides those too): hidden, and counted in the digest as the server counts it.
  After a `back` it is counted no more, so the repair brings its copy too.
- **Unsent words stay in the outbox**, out of view with the chat, and the server answers them like any
  other. A copy accepted just as the chat went is kept with it.
- **How it comes back.** `back` puts nothing into view: it asks for one digest check, the check finds the
  difference, and the repair brings the server's copies, each of which replaces a kept one. So what was
  erased for good meanwhile never shows again, and what changed is as the server has it now.
  A narrower history grant can omit old rows. They stay hidden on disk and outside the digest until replacement, explicit erasure or window expiry. After a restore of the server and digest
  agreement on a check made after the `back`, the account's own that it may lack go to it as restore copies
  (§7.3).
  That can open a restore window in the middle of a connection, while another scope is being repaired: the
  check each remembered scope gets when it closes (D-467) is made for that one too, or its repair, whose
  answer the window put aside, would never end. **Another account's copies are not offered**: a chat can come
  back weeks after the restore, when the server takes a copy it lacks as the pusher's own (D-067), and no
  device can tell whether the window is still open. They stay on the device, hidden, until the server has them
  from somebody else.
- **Back without gone.** A device that was away the whole time may hear only the `back`. It hides what it
  holds of the chat first and shows what the server sends, as if it had heard both: a purge meanwhile (D-053)
  changed an op under its old `seq`, which no digest shows.
- **A restored server** (`reconcile`) sends its whole list of lost chats in the welcome, and a chat not on it
  is not lost. Nothing of a hidden chat is pushed to it before the chat is back; a restore copy still waiting
  in the outbox when its chat goes (saved before the app closed, say) leaves the outbox and is hidden too.
- **A loss the log does not know** (the backup predates the grant, or the loss predates the log). The server
  never names a hidden chat by itself. An `access1` device lists the chats it holds in `hello.known_channels`,
  each with the ids of its `channel.create` ops, and the welcome answers for those alone, before a restore copy
  or a repair goes. The answer is `gone` for each the account can't view, except one that is *merely missing*:
  the device gave such an id, the log does not have it, and the account may view the space. A restored backup
  lacks that chat and the device's copies bring it back, also over an ordinary hello after the connection
  dropped mid-restore. The id is the proof of having seen the chat: it is random and reaches a device only with
  the chat. Without a right one, a hidden chat and one that never existed get the same answer on every hello.
  A hello writes nothing to the log, so a grant made while the device is away leaves no `back` there: the
  device says what it hides in `hello.lost_channels`, and the welcome answers `back` for what it can view
  again. A grant while the socket is open, or between its welcome and the end of its catch-up, is told the
  same way: the socket keeps what only its welcome told of (`access::notices::ended`). The device also keeps the synced ops of a whole lost `space:` scope hidden in `kept`.
- **Order the server owes:** `gone` before the `caught` that no longer counts the chat and before the
  `scope` that removes its space; `back` after neither. In `welcome` the list comes first by itself.
- **Older and newer apps.** A core from before this stops at a frame type it does not know, so `access` goes
  only to a device that stated `access1`; it ignores `welcome.access`. A store from before opens as it was.
  A prior reader can display, sweep or re-push kept rows on reconcile, so each host's database is **fenced
  before it states `access1`**: IndexedDB version 4 and Room version 4 change no row, and an older app refuses
  the file (`hosts_state_access_only_behind_the_storage_fences`, `upgrade.test.ts`, `ReplicaMigrationTest`).
- **What the screens show.** `MemStore::lost_chats` (`lostChats` on both hosts) is the one answer to "is this
  chat lost, and since when": `since` for every lost chat and thread, `last` (its place in the list), and the
  channel and space `rows` of those it can name, shaped as in the projection, so each host lists and names them
  by the rules of any other chat (D-097, D-098, pins, archive, clear). Nothing else has them: search, Home,
  forwarding, unread counts and the widgets read the projection, and the inbox items the server told of before
  are left out by `since`. Opened, a lost chat has no channel, so there is nothing to write in or mark read; given
  back, it is held as lost until the server has gone through it again, and never gives way to another chat. That
  goes by `since`, so a link to a chat this device cannot name (its row never came) opens the same pane, headed "Chat".
- **A push sent before the loss can come after it**, to a browser with no tab open or a phone with no process.
  What it says is shown only once this device's copy says the chat is readable. The web's service worker has no
  core: `save` writes `since` to the kv record `lost` in the transaction of the metadata it comes from, and the
  worker reads that, and the device record with it: a signed-out browser keeps its copy until the wipe and tells
  nothing of it (the sign-out removes `lost` in its own transaction). The same check answers for a push about anything
  else, which needs only a device that is signed in (D-569, NOTIFICATIONS §1). Android waits for the replica to open (up to 8 s) and asks it. Where the copy cannot say (no
  record yet, a failed, refused or slow read, an erased or signed-out copy) the notification says only that something is waiting, names
  nothing and opens no chat. For a lost chat Android shows nothing; a browser has to show something for each push, so
  there it is that same notification. Every model Android makes of the replica carries what is lost
  (`replicaModel`), so a widget drawn in a new process leaves those chats out too.
- **Taken off the list (D-568).** The device setting `lost_chats_removed` keeps chat → `since`: this loss of it is
  not listed here. Nothing kept goes, no op is written, and a chat that is back, or lost another time, is listed.
- **Limits.** What an app deleted before it could keep is not on the device any more; only the catch-up after
  a `back` brings it. A purge by the operator (D-053) rewrites
  an op in place under its old `seq`, which no device that already has the op is told of, hidden or not:
  a kept copy then stays on the disk, out of view, until canonical replacement, explicit erasure or window expiry.

Tests: `sync/kept/tests.rs` (`no_order_of_what_can_happen_loses_a_word`,
`what_was_erased_never_comes_back_into_view`, `lost_and_back_at_any_moment_of_a_repair`), the simulator
(§9.2, `replicas_converge_with_lost_chats`), and `fixtures/sync/access.json` over each host's own storage
(`web/src/lib/sync/access.test.ts`, Android's `LostChatTest`).

**After an update (`upgrade_required`, IDENTITY §11.2, D-185, D-528).** A `welcome` without
`read_only` says this device states everything its account needs. The engine then drops the refusals
whose code is `upgrade_required`, and only those, puts their ops back in the outbox in `(HLC, id)`
order, and sends them as they were written (`ClientStore::relist_upgraded`): the ids, payloads,
times and `seen_seq` are the stored rows', so one that landed after all is answered as a duplicate.
It is saved with the metadata, like any refusal. It reads saved refusals as well as the
session's own, an older build's included. Under any `read_only` value nothing is dropped. Tests:
`chorus-core/tests/upgrade_recovery.rs` (web and Android run the same cases) and the server's
`version_gate::what_an_outdated_device_wrote_lands_once_after_it_updates`.

**Refused for now, and the turn-on first (D-551).** `upgrade_required` with `retry: true` says that the
account is not let in to what the op needs yet. Nothing on this connection can change that, so the
engine parks the op (`ClientEngine::parked`): it stays in the outbox, is no Sync issue, and goes again
after the next `welcome` (with `retry_after_ms`, after that long). Whoever lets the account in closes
its sockets, so that welcome comes at once. The account's held-review turn-on (IDENTITY §8.2) is one more
dependency of the send order: `Creators` treats it as the op that creates what every `front.*`, `remap.*`
and `front.review_resolve` of the account names, and it goes in a push of its own. While the device does
not know yet whether the account has one (`TurnOn::Asking`: from the `welcome` to the evidence, at most to
the scope's `caught`), those ops wait as well; after a refusal for now they do not. Without `ident3` on
both sides nothing is written and nothing waits (`cap_off_outbox_unchanged`, in core and, with what the
apps really state, in web's `held-release.test.ts` and Android's `HeldReleaseTest`).
A remap with a plan that the person undid before it was sent leaves the outbox without a trace, and its
`remap.reverse` goes like any op. It is not one of the `cancelled` above: the reversal answers for a copy
that an earlier connection brought, or still brings (D-551 (d)).

On the web, the same writable welcome clears every upload refused for `upgrade_required` in
one transaction for this device and account before sending files. A welcome during a flush
waits its turn. A failed transaction retries, and a failed send leaves the other files ready.
Other refusals still wait for Retry. A read-only welcome pauses sends, including timer retries.
Only the syncing tab is welcomed, so only it sends: Retry in another tab asks it to (`flush` on the
tabs' channel), and a file added or retried during a flush goes in that flush.

**A dependent across batches (`unknown_parent`).** When the parent is not in the same batch, the
device decides from what it knows of the op that creates the entity (`ClientStore::parent_state`):
its own creating op still unconfirmed (held by slow mode, waiting for an upload, offline, or being
restored) — the dependent waits for it with no time or attempt cap, because the parent's own hold
already bounds the wait; a creating op it rejected or dismissed from *Sync issues* — the dependent
goes to *Sync issues* at once; a creating op it has confirmed that the server no longer knows (it
was erased) — the same; a parent it has never had — the dependent waits at most 5 answers or
5 minutes (`UNKNOWN_PARENT_MAX_RETRIES`, `UNKNOWN_PARENT_MAX_HOLD_MS`), then goes to *Sync issues*.
This holds only for ops the server answers with `unknown_parent`: today `message.edit` and poll
vote, close and nudge. A reaction, a pin or a new thread on a message the server has not accepted
yet is refused for good (`forbidden`) — a known gap, PROGRESS.md I-D3c.

Local tables mirror the server's (`op` with `seq` nullable for pending ops, plus projections).

```
user action
  → core builds op (id, hlc, device_at, mono, seen_seq…)
  → local transaction: insert op (pending) + apply to projection
  → UI updates (≤ budget)
  → outbox notifies sync worker
```

- **Apply**: `core.apply(op, state)` for the entity; for TL ops, `core.front.refold(from_t)`.
- **Revert** (rejected op or snapshot replacement): `core.reproject(entity_id, ops_for_entity)`
  rebuilds that entity from its remaining ops. This is the generic undo; there is no hand-written
  inverse per op.
- **Duplicates**: incoming op whose id is already local → set its `seq`, no re-apply.
- **Repair** (`caught` digest ≠ local): the engine re-pulls the scope from 0, remembering which
  ids arrive while it is repairing. It **sweeps** — drops the confirmed ops of the scope that were
  not delivered (`ClientStore::evict`; pending and restoring ops stay) and reports them in
  `Changes.removed` so storage deletes them too — only at a `caught` whose digest equals what the
  repair was sent (`ClientStore::digest_kept`). A `caught` carries no request id, and one can arrive
  from a cursor check sent earlier or unasked from live fan-out (a permission change) before the
  repair's own answer; sweeping at that one dropped visible history the repair had not sent yet. By
  landing on the server's digest the sweep can never remove what the server says the device should
  hold, whichever `caught` it is. A `caught` whose digest the device already equals ends the repair
  with nothing to sweep. Any other `caught` leaves it waiting, and when no pull of the engine's own
  is still out for the scope, the repair starts again: what the sweep is judged against can hold
  more than the snapshot, because the server stops live fan-out for a scope only once it has
  processed the pull, so an op fanned out in between is recorded as arrived while the pull's
  snapshot (taken after a permission change hid it) does not contain it. The engine never has a
  cursor check of its own out beside a repair of the same scope ("Sync everything now" skips a
  scope with a pull out). Repairs are bounded per connection (`REPAIR_ATTEMPTS`, three in a row
  without the digests agreeing; a check that agrees starts the count again), so a divergence a full
  pull cannot settle stops pulling and is left to the next catch-up: a device agrees with the
  server, or knows it does not and retries later, but never a pull loop
  (`an_early_caught_never_sweeps_what_the_repair_has_not_sent`). This is how a device forgets a
  channel it lost `view` on (§4.2). A scope that goes away (`scope.remove`, or missing from
  `welcome`) is forgotten (`ClientStore::forget`): its confirmed ops *and* the copies it was
  restoring to a restored server go; only the device's own unsent ops stay, to be refused with a
  reason. An ack for a batch whose scope went away while it was in flight forgets that scope
  again: the server acks an op its account already has by id before asking about access, which would
  otherwise confirm it on a device that no longer reads the scope (found by the simulator, §9.2).
- **Nothing is swept while a restore is pending (D-467).** While a restore copy (§7.3) is pending
  — held ones included — a `caught` moves the cursor and nothing else: no comparison, repair,
  sweep or window trim. The scope is remembered. When the last copy is answered (accepted, refused,
  given up, or gone with its scope), each remembered scope gets one check, a pull from its cursor,
  and the window trim runs once; the engine looks on every frame and every tick. The server acks a
  copy it has by id before asking about access, so a copy confirmed during the window may be one the
  account no longer sees: that check finds it and its repair sweeps it. Until then it stays on the
  device: a copy held through a suspension keeps the window, and what the account lost meanwhile,
  until it is answered (the cost D-467 accepts), off the screen when another account wrote it (D-468). A scope the server says the account left is still
  forgotten at once: that is the server's statement, not a check's inference
  (`nothing_is_swept_while_a_restore_is_pending`).
- **Backoff**: reconnect immediately on network change (Android `ConnectivityManager` callback,
  web `online` event) and on a push tickle; otherwise exponential 1 s → 5 min with ±30 % jitter.
- **Liveness and sign-out (web, D-148)**: the connection is one state machine,
  `web/src/lib/sync/lifecycle.ts` (`offline → connecting → live`, `renewing`, `signed-out`), and
  every move goes through `SyncClient.move`, which owns the socket, the reconnect timer and the
  heartbeat. While live, the syncing tab sends `ping` once **25 s** pass without any frame from
  the server and gives the socket up (reconnecting with the backoff) if nothing at all arrives
  in the **10 s** after it; any frame counts as life, so a busy socket never pings, and a
  `pong` goes no further than that. A socket not welcomed within 35 s is given up too. An
  `unauthenticated` error moves to `renewing`: no socket and no reconnect timer, one renewal at
  a time, and the next connection only after it settles (straight away the first time; through
  the backoff if the server refuses the new session again before a `welcome`). A renewal
  refused for good (`403 signed_out`, `403 forbidden` or `401 bad_key`, §6.1) ends in
  **`signed-out`**: no socket, timer or retry on `online` or focus, and the app shows onboarding
  (CLIENTS §4.1, D-153). A plain `401 unauthenticated` (a stale nonce), network errors, 5xx and
  rate limits back off as before. Android's OkHttp pings every 25 s.
- **The signed-out copy (web, D-152, D-153)**: the replica, outbox and blobs stay on disk,
  unopened, until `wipe_at`; the times are kept on the device record (`signed_out`, with the
  clock offset of the last `welcome`, so `wipe_at` is compared by the server's clock), so a
  reload opens no socket. Without a `wipe_at` (`forbidden`, `bad_key`) nothing is erased on a
  timer. Once `wipe_at` has passed (checked when the answer comes, at every start and by a timer
  while the page is open) `web/src/lib/sync/erase.ts` erases the copy: every IndexedDB store
  (ops, metadata, snapshot, device record and key, device settings, staged uploads), the
  offline file cache, the unsaved-ops journal and per-account localStorage keys, the tabs'
  drafts, and the push subscription; the other tabs follow over the bus. Enrolling again picks
  the copy up when the invite is a device link of the same account (`POST /auth/invite` says
  its `account_id`): the new device opens the old one's ops and metadata, the core re-lists ops
  without a `seq` (`relist_unsent`), and they go out under the new device, which the server
  stamps at ingest; an op the server already had from the old device is acked by id, once
  (`web/src/lib/sync/relink.test.ts`). Any other enrolment erases the copy first, once the
  person has confirmed it. Nothing else erases it.
- **Android background**: WorkManager unique work `sync` with `NetworkType.CONNECTED`, expedited
  when the outbox is non-empty; the widget's switch op enqueues it. Its socket lease ends only when
  `Replica::settled()` — live, no catch-up, check or repair of the engine's own due, no check
  waiting for a restore window, no restore copy pending (held ones included) — and the new outbox
  holds only held ops (D-467). The app does not count scopes itself: a check an ack or a closing
  window asks for keeps the lease until its `caught`, and so does the repair and sweep it starts
  (`the_background_socket_waits_for_the_check_the_last_restore_ack_asks_for`).
- **Windowed web replica** (R23, D-075): a browser tab not set to "keep everything" (CLIENTS
  §4.3) keeps only the message-family ops (`message.*`, `reaction.*`, `attachment.*`, `read.*`)
  the server received in the last 90 days; channels, spaces, permissions and the account scope
  are always kept. The rule is `sync::outside_window(op, window)`, and the device says its window
  in `hello.window` (epoch ms). The digest problem — an evicted op mustn't look missing — is
  solved by both sides leaving the same ops out, so nothing evicted is remembered: for that
  connection the server skips those ops in catch-up, live fan-out and repair pulls, and
  computes `caught` digests without them (`crate::access::read::visible_digest_in`); the device drops
  them at connect (`ClientStore::trim`, before the hello's digests are taken) and when an ack
  confirms one (`trim_ids`), reporting them in `Changes.removed`. It's by **received** time, not
  written time: a message written offline months ago that arrived today is newer than any
  backup, so the tab keeps it (it may be what brings it back after a restore, §7.3). A windowed
  device isn't a backup of history older than its window; full replicas (the installed app,
  Android) are. Older history reads over REST (`GET /channels/{id}/messages?before=`), shown
  read-only above what the tab holds. Turning "keep everything" on reconnects without a window:
  the digests no longer match, so the scopes are pulled again (the repair, above).

## 7. Failure scenarios

| Scenario | Behaviour |
| --- | --- |
| Phone offline for days | Works normally; ops queue; on reconnect pushes (pipelined), pulls, digest check. Budget: 5 000 ops ≤ 10 s. |
| PC/server off | All clients offline-mode; banner "Server asleep · changes saved on this device". Notifications for others resume when it's back (delay rules applied from real switch time, never "catching up" with a flood — see NOTIFICATIONS.md §6). |
| Both offline, both switch | Both kept, merged by real time; review card if concurrent and close (§5.7). |
| Phone clock wrong by hours | Corrected via mono/boot or offset (§3.2); HLC guard prevents poisoning. |
| Phone rebooted while offline | `boot_id` differs → offset method; accuracy ≈ drift since last sample. |
| Connection drops mid-batch | Unacked ops stay pending, re-sent; server dedupes by id. |
| Server crashes mid-ingest | Each batch is one SQLite transaction (op insert + projection); either fully applied or not. |
| Op rejected (e.g. lost permission while offline) | Shown in *Sync issues* with reason; local state reverted; user can copy text of a rejected message. Android's Retry (F10.4) writes the same op again under a new id (same kind, scope, entity, acting `member_id` and payload) before letting the refused one go; a retry the server takes shows under *Fixed* for a week (device-local, `Replica::op_status`). |
| New device joins | Snapshot of each scope + views, then live. |
| Newer client, older server | Server stores unknown kinds; if `core_min` > client core, client shows "Update Chorus" and stays read-only for sync (keeps queuing locally). |
| Device revoked | The socket's next frame gets `error unauthenticated` and is closed; renewal answers `403 signed_out` with `at` and `wipe_at` (API §2.2). The device goes back to onboarding with a line saying it was signed out, keeps its copy until `wipe_at` (two days after, or at once if the person signing it out chose that) and then erases it, unsynced writes included. A device link for the same account before then picks the copy back up; any other enrolment erases it first. A `401 bad_key` (the key no longer matches) also goes back to onboarding, with nothing erased on a timer (D-152, D-153, §6.5). |
| Server restored from an older backup | See §7.3. |

### 7.3 Epochs and restore

`server_meta` stores `instance_id` and `epoch`. Restoring a backup bumps `epoch`. A device whose
`hello.epoch` differs (or whose cursor exceeds the server's max seq) enters **reconcile**:

1. Server replies `welcome` with `reconcile: true` and its max seq per scope.
2. Device **demotes every confirmed op** of those scopes back into its outbox, flagged
   `restore`, keeping their stamps except `seq`. Seqs from the old epoch are meaningless — the
   restored server reuses them — so they can't be used to pick what to send. Because the ops are
   in the outbox, they are retried like any pending op if the connection drops mid-way (the
   simulator found that fire-and-forget re-pushes could strand ops).
3. Restore pushes carry `restore: true`. While the server's **restore window** is open (from the
   restore until an admin closes it with `chorus-server reconcile-close`, after
   `reconcile-status` shows every device back, or 7 days after the restore at the latest, D-067),
   the server keeps a restore-pushed op's original
   author, device and times and only assigns a new `seq`; known ids are no-ops.
   Outside the window, unseen restore pushes are treated as fresh ops from the pusher,
   including `validate_new` and its current value rules. An old shape that no longer passes those
   rules gets a non-retryable `bad_request`. Who gets the stored stamp of an already-known id is §1
   invariant 2's rule, the same in and out of the window. A copy of an op this device no longer
   receives is refused; the device keeps it, refused and unconfirmed, because the refusal cannot
   say whether the server has the op and dropping it could lose the only copy.
   The claimed
   author still passes the ownership checks (scope, payload references, speaker, private asides;
   D-123); only the checks that depend on current state are skipped.
4. Device pulls each scope from zero; ops it already holds are replaced by the server's copies.
   Until its last restore copy is answered it compares, repairs and sweeps nothing (§6.5,
   D-467); then each scope gets one check from its cursor. A web tab that takes over meanwhile
   carries the restore on from what was saved (§6.5, D-469).
   A held change deleted for good (IDENTITY §8.7 "After a restore", D-555) follows the server's own record: the
   copies that only say it was deleted (its tombstone, the decision) are let go if they are refused for good,
   and the server's content replaces a tombstone that its new epoch does not confirm.
5. Files: the restored server's blobs are as old as its backup, so a file uploaded since (for an
   op the device restores, or one still in its outbox) is gone. After every `welcome` and `caught`
   the device asks core which blobs those ops name (`restoring_blobs()`, which answers once each time
   restore copies were added: at the reconcile, when a lost chat is back (§6.5), and after a start with
   copies still in the saved outbox:
   `blob_hash`, `thumb_blob_hash`, `avatar_blob`, `banner_blob`) and queues an upload of each
   one it has a copy of (the web app: a blob still queued or kept in its cache; `HEAD` first, so
   one the server has is skipped). Found by the chaos test (§9.3).

**Server-authored records (D-488, enforcement pending).** The
[v1 evidence format and rollout](RESTORE_AUTH.md) define how future restore replay will authenticate
server records returned by a device. An operator-trusted older backup preserves the rows it contains.
An unseen protected device copy needs valid same-lineage evidence and the existing standing checks
once enforcement is active. Upgraded clients will retain evidence through demotion and re-push,
including integers beyond JavaScript's safe range. Phase 1 supplies the codec and byte fixtures.
Restore pushes of receipt-bearing copies (Phase 2C, core only): a record-aware pump
(`ClientEngine::pump_records`, `Replica::on_frame_records`/`on_records`/`tick_records`/
`create_records`) freezes each batch's whole records when it fills it, in `fill_batch` and in the
cycle break alike, and keeps the same records in flight. `Outgoing::to_wire` writes the push once
in Rust, in the usual `push` shape with each op as its record, so a later receipt refresh or
canonical replacement never joins a different body or receipt to that batch; a retry after a
disconnect freezes the stored record again. Without receipts the text is the legacy push's, byte
for byte. The legacy pump and facade never select a receipt-bearing copy: it stays parked.
`restoring_blobs()` lists the files of every unsent record, receipt-bearing ones included.
A restore copy is *protected* when it carries a receipt, or when it is a server copy (it has the
server's stamps) whose body claims server authority: the `server` device, a server-only kind
(`follow.request`, `follow.set_prefs`, `message.poll_tally`, `post.poll_tally`, `remap.unpacked`)
or an erasure tombstone (`server_auth::claims_server_authority`, RESTORE_AUTH §3). A protected copy takes only
the ack of the restore batch this connection has in flight that carried exactly the record it holds
(the frozen record, or the bare op of a legacy batch). That ack gives it the ack's `seq` and nothing
else of the stamp. It leaves the restore queue and goes on `MemStore::awaiting_canonical`, saved with
the outbox. It keeps its body, stamps and receipt, and the read rule's pre-ack ceiling: another
account's copy stays hidden, and this account's own copy reads "pending". Any other answer leaves the
copy queued as it is, to go again: a stale, replayed or unmatched ack, a batch that froze an older
record, or a bare stamp. A refusal follows the same match. An ack of a row that already has a `seq`
(confirmed, delivered or awaiting) is bookkeeping only, and an ack never brings back a row this device
no longer holds. Only an authoritative delivery (the whole record, receipt or not) or a removal that
takes the row (a repair's sweep, a lost scope, the window trim once no restore copy is pending) clears
an awaiting marker. A new reconcile makes the copy a restore copy again. When saved state is read back,
a marker whose row is missing or has no `seq` goes. A protected copy that lost its restore marker is a
restore copy again, never a fresh write. The server's receipt-aware push decoding and negotiation come
later; until then no host may use the record-aware output.
A copy that replaces another under the same id is classified by body and by receipt separately
(`Record::change_to` → `CopyChange::{Same, Evidence, Body}`). The body is compared by representation
(`op::same_copy`): every envelope field and stamp, an integer never equal to a float, floats by their
binary64 bits (so `-0.0` is not `0.0`), object members in any order, unknown keys included. The
derived `==` is not used for this, because it calls the two signed zeros equal. The server can replace a
body under the same id, `seq` and stamps: an awaiting copy's canonical record, or a purge's tombstone
re-delivered by a repair or a pull from zero. So the projector's two sync paths skip only an identical
copy, and a changed body recomputes the keys of the old and the new copy. The delta then carries them,
and web and Android search index from that delta. The projection snapshot digest names each copy by a
hash of its whole body (`projector::copy_hash`). A snapshot of the old body is therefore not adopted on
a cold open. Its `PROJECTION_VERSION` is 10, so every v9 snapshot is rebuilt once. A v9 digest names
only ids and stamps, so it cannot show that a body changed since. `take_copy` (another tab's copy) and
the ack's frozen-batch match use the same comparison. A receipt-only change is still saved with the
row. The projector then compares bodies, finds them equal and does no work, unless the read rule's
answer changed with it. Scope sync digests stay id-only.
The JSON facade has a second, record-aware contract beside the legacy one (`JsonReplica::*_records`, the
same names in wasm and UniFFI); a host keeps to one. Its change packet is
`{"v":2,"ops":[{"id","record_format":1,"json"}],"removed","meta_json"?,"hlc_last","local_ids"}`: `json` is
the whole record and `meta_json` the metadata, both Rust-written text a host stores and hands back
unchanged. `local_ids` names the rows this device wrote itself and has not sent (create, import, another
tab's handoff, a cancel's delete op); only those may go into a same-device journal or handoff. The saved-row
reader takes a `{"id","record_format":1,"json"}` row (its id must be the record's) or a bare record, so old
saved arrays open as before, and the legacy readers refuse the new rows. Frame lists are JSON arrays of
complete wire strings. A delivered Ops page is checked whole before anything of it is observed or applied, on
both decoding paths of both contracts: every row's `scope` is the page's and its `seq` is in `1..=to` (r16
finding 4; the saved-row and restore-push readers still take demoted, seq-less records). The first frame
`on_frame_records` refuses stops that socket's stream: the replica
disconnects, and every later frame of the socket, `caught` included, is refused unapplied until the next
`connect`, whose hello resumes from the last accepted cursor; the host closes the socket and reconnects.
Record pushes stay off: the facade pumps with `Egress::Unsigned`, so a receipt-bearing restore copy stays
parked as on the legacy contract, and only Phase 2 negotiation may turn record pushes on once the server
decodes them. The web host is on this contract, behind IndexedDB version 3 (CLIENTS §4.1 "Storage
format"); so is Android, behind Room version 2 (CLIENTS §2.3 "Storage format").

This is how "phone as full replica" (D-043) restores data written after the last backup. A CLI
`chorus-server reconcile-status` (and, for admins, `GET /admin/health` → `restore_window` and the
web app's *Your data* page) shows which devices have reconciled since the restore: a device
is back when it says `hello` with the new epoch and an empty outbox (`reconcile.rs`). The hello's
`outbox` counts both queues, new ops and the restore copies not yet accepted
(`ClientStore::outbox_len`, also the replica's pending count): a device that saved the new epoch
and reconnects with copies still unanswered is not back
(`a_device_with_restore_copies_pending_is_not_back`). An admin
closes the window with `reconcile-close` or `POST /admin/reconcile/close`.

## 8. Attachments and blobs

- Blobs are content-addressed (`sha256`). Upload: `HEAD /api/v1/blobs/<hash>` → missing/partial
  → `PUT` chunks with `Content-Range` (resumable). Client uploads the blob *before* pushing the
  `attachment.create` op when online; when offline both queue, blob first.
- An op may reference a blob the server doesn't have yet (uploaded from a device that went offline
  mid-upload): viewers see a placeholder "Still uploading from Juniper's phone".
- Naming a blob is what lets an account read it back, so an op may name a stored blob only if its
  author uploaded it, sent the same bytes since (`blob_holder`, API.md §5), or can read it now (a
  forward copies a readable file) (D-119). Otherwise the op is held (`blob_pending`, retried after
  30 s) until the device's own upload of those bytes is done.
- Thumbnails (≤ 480 px WebP) are generated by the uploading client and uploaded as their own blob,
  so viewers never need the original to render a list.
- Download rules (Advanced): originals on Wi-Fi only / always / never; thumbnails always.

## 9. Testing the sync (required, M1.9 + M2)

### 9.1 Conformance fixtures

`fixtures/<area>/<case>.json`:

```json
{
  "description": "add co-fronter back-dated before a switch",
  "ops": [ { "…op envelope with occurred_at…" } ],
  "expect": { "current_front": [ … ], "front_interval": [ … ], "reviews": [] }
}
```

Areas: `hlc`, `time`, `lww`, `set`, `groups_cycle`, `front`, `review`, `text_entities` (`fixtures/text/`, headings: `headings_*`, D-134),
`speaker_parse`, `feed_query`, `visibility`, `digest`, `sync` (D-453: what a server sends around a lost chat, step by step, what the device answers, shows and stores; `fixtures/sync/README.md`), `poll` (D-081/D-086; test-only helper
adapters documented in `fixtures/poll/README.md`), `search` (message search: the web's word
index runs these too, `web/src/lib/search.test.ts`). `ticks` (D-131: `ticks_for` and `ticks_upto`; the web and Android clients call the same core). `member_state` (D-138/D-159/D-527: reading a member's state, clear on leave, the shared part, and `validate_op` for its pref; test-only adapters in `fixtures/member_state/README.md`; the web and Android state readers run the `parse_*` and `clear_on_leave_*` vectors, and the `last_leaves_*` ones through a replica). `perms` (D-133: `space_perms`, the permission rule with channel and space levels; the clients call the same core through wasm/UniFFI). `welcome_caps` (D-536: the welcome `enabled_caps` acknowledgement and the exact-name writer gate; `fixtures/welcome_caps/README.md`). `handover` (D-132: `handover_view`, delivery at the next switch, unread, checklist and "last fronted"; `fixtures/handover/README.md`), and `text/hashtags.json` (`note_tags`, Notes' tag chips); the clients call the same core through wasm/UniFFI. Rust runs all of them in CI. Any non-Rust
reimplementation must run them too.

### 9.2 Convergence simulator

A deterministic, seeded simulator in `chorus-core` tests (proptest):

- N devices (2–6) across 1–3 accounts, one server model.
- Random ops (all kinds), random wall-clock skew (±3 h) and drift, random reboots. Chat
  structure too: channels and threads (`channel.*`, `parent_message_id`), messages into them
  (replies, attachments), `message.forward` with its snapshot, `attachment.create`/`.set`.
- Scope grants and revocations while devices are connected (`MemServer::set_access` sends the
  `scope` frame): the second account joins and leaves the shared space and gains and loses the
  first account's internal space (like a guest). `MemServer` has no channel permissions; the
  end-to-end chaos test (§9.3) covers those against the real rule.
- In a second run of the same seeds, channels and threads lost and given back at any moment
  (`MemServer::set_view`, D-453), with and without the account's own words still sent: the phone must hold
  at every step every op it ever held and show none of a chat it knows it lost, digests agree while
  chats are hidden, and once all are back nothing is hidden and everything above holds.
- Random network: partitions, drops mid-batch, duplicated and reordered delivery, server restarts,
  one "restore from backup" event.
- At quiescence assert: every device's projection for each scope it holds == server projection
  == projection built from the server log sorted by seq **and** by a random shuffle; digests equal;
  no op lost; each rejected op has a reason; each device holds exactly the scopes its account
  has now and nothing of the ones it lost. "Lost" allows one case: an op in a scope its author's
  account lost, which a restore then dropped (its devices had forgotten it, and nobody may
  restore an op for an author without access).

Implemented in `crates/chorus-core/tests/converge.rs` against `sync::ClientEngine` and the
reference `sync::MemServer`. Default run: 300 seeds (~25 s release, a few minutes debug). Long run:
`CHORUS_SIM_SEEDS=10000 cargo test -p chorus-core --release --test converge`. Rerun one seed with
`CHORUS_SIM_SEED=<n>`; `CHORUS_SIM_STATS=1` prints per-run counts. Snapshots are op pages
(the device is an op replica, which `reproject` needs); table-row snapshots are a later
optimization.

### 9.3 End-to-end chaos test

`crates/chorus-server/tests/chaos.rs` (R20) runs the real server binary on a temporary data
directory and six headless devices on the real `ClientEngine` over real WebSockets: three
accounts (two systems and a person), two devices each. Setup: B and C follow A, A makes a shared
space with both and a DM with C, and shares one channel of its internal space with C (a guest).
Then a seeded run of steps; every step checks stored scope/account digests against full
visibility refolds in one SQLite snapshot, and picks a device and an action:

- ops of every chat kind, chosen from what the device's own projection offers (like its UI):
  sends (replies, `system_only` asides, attachments with a real blob upload), edits, deletes and
  restores, forwards, reactions, pins, read marks, channels and threads created, renamed,
  archived, deleted and restored, `channel.set_permission` churn on role and account targets
  (including the guest's channel), `space.set_role`, members and front switches;
- follows ended and asked again, C leaving the shared space and A adding people back (REST);
- a socket dropped right after pushing a burst (acks never read), a push sent twice, a device
  offline for a few steps;
- twice per run, `kill -9` of the server right under a burst of pushes, restarted a few steps
  later (devices keep writing offline meanwhile);
- an online backup (`chorus-server backup`) at 30 % of the run and, at 70 %, a restore from it
  into a new data directory (a new op log, a new epoch: every device reconciles, §7.3).

The desks "keep everything" (they download the files of what they receive), and every device
re-sends files after a reconcile like the apps do. B's phone is a windowed browser tab (§6.5,
D-075) with a 1.5 s window taken at each connect, so reconnects trim it (tens of ops a run): it
must hold exactly the visible ops its window keeps, with the digest `visible_digest_in` gives.
What a run does depends only on its seed; the timing is real. At quiescence (every device online, outboxes and upload queues empty, no frames
for 600 ms), per device against the final database:

- its scopes are the account's (`ingest::scopes_of`); for each scope it holds exactly the ops
  `crate::access::read::op_visible_to` allows the account, with the server's stamps, and the same
  digest as `visible_digest`; nothing in scopes it doesn't have;
- its outbox is empty; every rejected op has a code and a message;
- a final `recheck` of every scope repairs nothing, and repairs stayed bounded (a repair per
  permission change, reconnect or restore is normal; a loop is not);
- its incremental projection equals a fresh `model::project` of the same ops, and each phone's
  projected messages (ids and text) per channel equal what `GET /channels/{id}/messages` lists
  for its account (the server's SQL projection);
- every attachment's file is on the server, unless no device holding the op has a copy (a file
  whose only copy is on a device that lost the op can't come back);
- **no leaks**: every `ops` frame is recorded with its arrival time. Per op log (one before the
  restore, one after), the log is replayed through `project::after_insert` into a fresh
  database, and each frame's ops must be visible to its account (`ingest::can_access` and
  `op_visible_to`) at some state it could have been sent from: between the frame's `to` and the
  last op the server had received when the frame arrived (`received_at` is stamped before the
  op commits, on the same clock). Visibility inside a scope depends only on that scope's ops,
  so only the states after the scope's own ops are asked. The test also plants two leaks (an op
  of A's account scope and one of A's asides, "delivered" to C) and checks they are reported.

Default: 2 seeds of 160 steps (~15 s debug) in `cargo test`. Longer:
`CHORUS_CHAOS_SEEDS=20 CHORUS_CHAOS_STEPS=300 cargo test --release -p chorus-server --test
chaos -- --nocapture`; one seed with `CHORUS_CHAOS_SEED=<n>`; `CHORUS_CHAOS_TRACE=<n>` prints
more of the action trace on failure. A failing seed keeps its data directory (databases,
server logs) under `target/tmp/chaos-<seed>-*`.

Found so far: files uploaded after the last backup were lost by a restore (fixed: §7.3 step 5),
and a finished blob sent again by another account was refused, which stalled the web upload
queue for good (fixed: API.md §5).

D-114: search does not broaden replica scopes. Local offline results use the latest confirmed +
pending replica and recorded front, including permissions already received. Online-only foreign
post results are discarded on query/scope/session/projection changes; they are not persisted as
new grants. Revocation on a disconnected device takes effect once the existing sync repair
receives it, as for chat; search does not claim remote revocations can arrive offline.


The UI11b/main integration also shares `fixtures/ui_search_subsystems.json` across Rust server
canonical/optimized SQL/FTS/context, web SearchVisibility and native SearchVisibility tests.
It checks the D-110 membership relation under D-114's literal recorded-Body search view; it
creates no new sync scope or follower-front grant.
