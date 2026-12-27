# Subsystem switches

What the seven switches of a subsystem write (IDENTITY §5.6), on web and Android alike. `chorus-core` proves in
`tests/suite/subsystem_switches.rs` that it takes every write here and that each does what its switch says. The
apps run the same cases against their own table; they never edit this folder.

```jsonc
{
  "account_id", "names": {id: name},
  "switches": [               // the table, in the order of the sheet
    {"switch": "see",         // what `flip` and the states call it
     "label": "Chats of everyone inside come with {member}",
     "default": false,        // with the shipped Contains type; `present`: a list, empty
     "effects": [["see", "forward"]]}      // [effect, direction], or ["present", purpose, direction]
  ],
  "base": [],                 // ops every case starts with: the members and groups
  "cases": [{
    "name", "why",
    "input": {
      "account_id", "member", // the subsystem member whose sheet it is
      "now",                  // milliseconds
      "op_ids": [],           // fresh ids, taken one per op in the order the ops are written
      "flip": {"switch", "to"},     // `to`: true or false; for `present` all the purposes that are to be on, sorted
      "projection": {"rows": {"relationship_type", "relationship", "pref", "member_group"}},   // read this: all a flip needs
      "history": []           // the ops behind it, after `base`; an app may load both into a replica instead
    },
    "expect": {"before": {}, "after": {}, "ops": []}     // every switch's state, and exactly these ops
                              // or {"blocked": {"relationship": id}} or {"blocked": {"unlinked": true}}:
                              // no switch can be turned, nothing is written
  }]
}
```

## Reading a switch

1. **The group** is the one the pref `member_subsystem:<member>` names now. Its value and its `op_id` are in the pref
   row's fields. An unsent pref has no account in its key (`||member_subsystem:…`) and wins over the sent one.
2. **The type** is the account's own Contains type, or the shipped one while the account has none
   (`relationTemplates(account).contains`: its id and its two patches).
3. **The row** is `containsRowId(account, member)`. Its effects count only when the group they were written for, the
   `to` end of `ends`, is the pref's group. Otherwise it says nothing. (`explicit_ends` says who won the link, not
   whose switches these are: leave it to core.)
4. **One direction of an effect** is what the row says, or what the type says when the row says `"inherit"` or
   nothing. It is on only when that is `true`; `null` and `false` are off. A stored word stands for a pair:
   `"both"` is true and true, `"forward"` true and null, `"back"` null and true, `"off"` false and false, `null` null and null.
   A direction or purpose missing from a stored object is `"inherit"` in a row and null in a type.
5. **A switch is on** when all its effects are. `present` is a list: the purposes that are on.

**Blocked:** the switches can be turned only while the link in force is this member in the pref's group. Don't work it out:
ask core `subsystemLink(projection, account, member, now)`, before the sheet shows them and again before a flip is written.

- `{"group": id}`: turn away.
- `{"relationship": id}`: another relationship decides it. It is another one of the Contains type for this member, or the
  row itself when a newer write moved it to another group or it is over, or something else that sits at the row's id. The
  switches are disabled, with `<M>'s relationship with <Group> decides this. Remove it to use these switches.` and the
  button `Open relationship`.
- `{"unlinked": true}`: a newer delete unlinked them, or the group is gone. The switches are disabled, with
  `<M> isn't linked to <Group> right now. Choose the subsystem again to use these switches.` and no button.
- `null`: the pref names no group, so there is no subsystem and no switch.

Nothing is written while it is blocked.

## Writing a flip

One unit (`createUnit`, never a plain batch), in this order:

1. when the account has no Contains type: its two `reltype.set` patches from `relationTemplates`, as they are;
2. one `relationship.set` on the row, whole:
   - `form: "v2"`, `type_id`, both `ends` with the pref's group, `visibility: {"mode": "private"}`;
   - `migration_source`: the pref's op id, always. With it the write chooses no link, so a flip made offline never undoes
     somebody's newer unlink or move;
   - **all ten effects**, every time:
     - each direction the turned switch is for: `"inherit"` when the type already reads as asked (on, or off in either
       way, `null` or `false`); otherwise `true` for on and `null` for off. Never `false`: that would also refuse what
       another relationship, a dual for one, gives. For `present` only the purposes that change are turned;
     - **every other direction and purpose exactly as the row had it**, `true`, `null`, `false` or `"inherit"`, if its
       effects count, and `"inherit"` if they don't. A `false` stays `false`: as `null` it would let through what it
       refuses, and nobody asked for that;
     - a pair of directions is `{"forward", "back"}`, or just `"inherit"` when both are. `present` names all five
       purposes, or is just `"inherit"` when all are.

A purpose or a direction is on or off by itself; a switch for two effects (`chat`) that is not turned leaves each as it
was, even when only one of them is on.

Every flip, the way back too, makes the account need `ident1` and `ident4`: ask `relationshipWarnings` with these ops
before the first one.
