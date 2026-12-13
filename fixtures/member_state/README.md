# Member state conformance (D-122, D-138, D-159, D-527)

The normal `{description, fn, args, expect}` format, run by `cargo test -p chorus-core --test
fixtures`. Expected results are hand-written, not blessed.

The Rust runner has four **test-only** adapters. The three for `chorus_core::member_state` have no
wasm or UniFFI export, so no size cost; the clients keep their own readers and run the `parse_*` and
`clear_on_leave_*` vectors. The clients ask the replica's `lastLeaves` for `front_last_leaves`:

| `fn` | `args` | Result |
| --- | --- | --- |
| `member_state_parse` | `[value]` | `{tags, note, at, clear_on_leave, audience}` (audience normalised: `{mode}` or `{mode: "buckets", bucket_ids}`, private when absent or malformed), or `null` when the value holds no state |
| `member_state_shown` | `[value, [[start_at, end_at or null], …]]` | `{left, shown}`: `left` is `last_leave`, the end of the newest stretch nothing continues (touching or overlapping intervals are one stretch; `null` when they never left), `shown` is `shown_own`. The intervals are the member's in the fronts being looked at: all of the account's own fronts on our screens, the one front shown to a friend |
| `front_last_leaves` | `[account, ops]` | `{member: ms}`, `front_effective::last_leaves`: the same `last_leave` for every member over all of the account's fronts together, straight from the operations; no entry for someone who never left |
| `member_state_shared` | `[value]` | the part friends may see, `{tags, note?}`, or `null` |

`validate_*` use the real `validate_op` (`op::validate_new`) on a `pref.set` of a
`member_status:` key.

Client readers: web `fronting-display.ts` `status()` (`web/src/lib/fronting-display.test.ts`) and
Android `FrontingDisplay.status()` (`FrontingDisplayTest`) read every `parse_*` case to the same
tags, note, at, clear-on-leave and audience.

The same two run every `clear_on_leave_*` case: web `lastLeave` and `statusShowing`, Android
`FrontingDisplay.lastLeave` and `statusShowing`. Every `last_leaves_*` case goes through a real
replica: web `last-leaves.test.ts`, Android `NamedHistoryTest`.
