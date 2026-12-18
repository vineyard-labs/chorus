# Upgrade recovery

What an older build saved after the server refused it `upgrade_required`, reopened by this build
(IDENTITY §11.2). The saved state was **written by the older core itself** (the commit named in
`written_by`, through `JsonReplica`, as its web and Android hosts call it), so this also holds its
storage format. It is not regenerated: a newer core must read it as it is.

Run by `crates/chorus-core/tests/upgrade_recovery.rs`, `web/src/lib/core/upgrade-recovery.test.ts`
and Android's `UpgradeRecoveryTest`.

```jsonc
{
  "saved": {"device_id", "node", "meta": "<text>", "rows": [{id, record_format, json}], "hlc"},
  "ids": {"message", "switch", "read mark", "other refusal", "quiet chat", "dismissed", "reply", "waiting"},
                          // "dismissed" was refused too, then discarded by the person; "waiting" was
                          // written offline after the refusals and never answered
  "cases": [{
    "name",
    "caps": [],           // what the reopened build states
    "welcome": {},        // the server's answer, its "read_only" absent when every need is met;
                          // an old server omits "enabled_caps" (= [], D-536)
    "pushed": [],         // op ids put on the wire, in this order, each answered as landed; each is the
                          // saved row unchanged (id, payload, times, seen_seq). The outbox's own
                          // order: as written, but the read mark and the reply, which name the first
                          // message, wait for its answer
    "issues": []          // what Sync issues still lists then
  }]
}
```
