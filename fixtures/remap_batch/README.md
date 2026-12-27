# Remap batches

What the remap sheet writes, on web and Android alike: the same choices make the same ops in the
same order (IDENTITY §4.1, §4.4, §4.6, §4.7, §4.11; slice I3b/I3c). Web runs these in
`web/src/lib/remap.test.ts`.

```jsonc
{
  "build": "record",          // or "reverse", "apply_again"
  "input": {
    "account_id", "remap_id",
    "op_ids": [],             // fresh ids, taken one per op in the order the ops are written
    "members": {id: {name, active}},   // active: neither archived nor deleted
    "inside": [],             // local only: everyone inside the root
    "draft": {scope, root, effective_at, until_at, entries, new_members: [{id, name}],
              maintainer},    // §4.5: a member id or null; may be absent
                              // an entry also has "pass_to" (which heir gets passed handles; default the first)
    "answers": {
      "archive": {id: bool},  // the person's own ticks; absent = the preview's "ticked"
      "groups": [{group, member}],     // heirs to add to a group too
      "trash": []             // members whose counted switches move to Trash
    },
    "preview": {members: [{entry, archive, create}], past_switches},   // the parts of core's answer used here
    "handles": {member: [claimed]},
    "switches": {member: [{id, front, at}]},   // what the preview was given; front null = no named fronts
    "unarchive": []           // "reverse" only
  },
  "expect": {"ops": []}       // exactly these, or {"error": "…"}: the line shown, nothing written
}
```

The payload has `maintainer` when the draft names one and an entry is `ended`, and no such key otherwise
(never null): the key is what makes an account need `ident4m`. The sheets offer active members the
remap doesn't change; a draft that names another one is written as it is, and core reads it
(`maintainer.json`). The same holds with a plan (`../remap_batch_v2/plan_v2.json`).

`companion_ids` names every op before `remap.create`; the retractions after it are not companions.
A remap of more than 500 changes, or with more than 5000 companions, is refused with "This remap is
too big to record at once. Split it into smaller ones." (a unit test on each side, not a file here).
