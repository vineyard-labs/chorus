# Identity resolver fixtures

The conformance contract for `chorus_core::identity` (`docs/IDENTITY.md` §11.5): one JSON file per
area, each a `description` and a list of `cases`. They are written by hand from the document's
rules — not blessed from the resolver — so a case that disagrees with the code is a bug in one of
them, and the diff says which.

They name no Rust type, so the wasm (web vitest) and UniFFI (Android JVM) conformance runs can
carry the same files once those bridges export the resolver. Until then `chorus-core/tests/identity.rs`
runs them.

| File | Pins |
| --- | --- |
| `contains/*.json` | stage 3 with containment only: §5.3 steps 1–5, §5.4's Contains template, §5.6's pref fallback and cycles |
| `access/*.json` | stage 4: §5.3 step 5's pools, D-097/D-098/D-110/D-155 chats, §5.6's per-subsystem switches, §5.9's profile posts |
| `worked/r05.json` | §12.4's worked example (a subsystem inside a subsystem) |

## A case

```json
{
  "name": "what it is",
  "why": "the rule of docs/IDENTITY.md it pins",
  "config": { ... },           // identity::Config (§1.2)
  "at": 100,                   // the moment, in ms
  "presence": { ... },         // a front_system::System: who is present where
  "chats": { ... },            // identity::access::Chats, for the stage-4 queries
  "reader": null,              // "Read as", devices only
  "expect": {
    "counted": { ... },        // the whole stage-3 value (§1.3)
    "closed": [["a", "b"]],    // §1.6 closed cycles; omitted when there are none
    "queries": [ { "call": "chat", "channel": "dg", "expect": { ... } } ]
  }
}
```

`presence` is the folded `System`, not a `front_projection::Current`: the loader resolves it, which
is what stage 2 does anyway (`presence::resolve` wraps `System::resolve`). A front that should
behave like today's unconfigured Body needs `"authorship_layers": null` and
`"notification_layers": null`; `front_system::Front`'s serde defaults are the *new front* ones.

`expect.counted` is compared whole: `here`, `edges`, `present_edges`, `shown`, `present`,
`authorship_layers_unset`, `hidden_fronts`, `hidden_lists`, `exclusive_set_aside`. Empty maps, lists
and vectors are omitted (`skip_serializing_if`), so `"present"` is always present (Body's five
purposes always are) and `"edges"` may be missing.

`present` is `{front: {purpose: pool}}` for every front the presence resolved: the default speaker
and the readers read a named front's pool as well as Body's.

`authorship_layers_unset` names the fronts whose `authorship_layers` are unconfigured (D-080): today's
default speaker prefers the `front` layer for those and the listed order otherwise, so a consumer
needs that flag beside the pool.

`expect.queries[].call` is one of `chat` (fields: `channel`, optional `reader`), `may_speak`
(`channel`, `member`), `side` (`speakers`), `profile_posts` (`member`), `audience` (optional `listed`;
the value is `"any"` or `{"only": [...]}`).

## Reading an answer

Reason (`§1.5`) objects are `{"here": {front, layers}}`, `{"edge": {relation, reltype, effect,
from, to}}`, `{"listed": {chat, member}}`, `{"default": {rule}}` or the string `"read_as"`. A pool
entry is `{"member", "layers", "primary", "why"}`: recorded seeds first and then breadth-first
discovery (§1.3), each with the layer it is recorded in (none for an inferred entry) and whether it
is primary (never, for an inferred one, §1.4). `layers` and `primary` are written only when set.

`chat_exclude` is not applied in this slice, and a row's `condition` makes it inactive (§5.3 step 1;
I4 evaluates conditions).

An edge is `{from, to, relation, reltype, kind, transitive}`; `transitive` is the deciding type's
flag, because §5.3 step 5 lets a path use at most one edge whose flag is false.

`default` rules stage 4 uses: `hide_private`, `hide_private_off`, `not_limited`, `shared_space`,
`thread_parent`, `malformed`, `archived_channel`, `deleted_channel`, `too_deep` (a thread chain
deeper than D-442's 32 levels; `access/depth.json`).

Edge lists are sorted by `(to, from, relation)`; `side` and `closed` are sorted. `kept` and
`speakers` are in `kept_to`'s order: the listed members as listed, then everyone inside them,
breadth-first (`with_parts`' append order).

## Adding a case

Write what the document says, not what the resolver prints. If they disagree, re-derive from the
document before changing either; a deliberate change to a pinned answer is a decision entry, not an
edit.
