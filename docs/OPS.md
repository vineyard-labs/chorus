# Chorus — operations

Two supported ways to run the server (D-062):

- **Windows PC** (§1–§6): an NSSM service behind Caddy, reachable only over Tailscale, same
  pattern as Arbor. This is how it started.
- **Linux server on the public internet** (§9): a systemd service behind Caddy, built and packed
  on the PC by `scripts/pack-linux.ps1`, installed by `deploy/linux/install.sh`.

**Where it runs now (D-094, D-095, 2026-10-31):** `chorus.vayne.garden` is the Linux install on
`ns2-up-net-nz` (Vultr), public on 149.28.134.169 (80/443 open, SSH tailnet-only; §9). Deploy with
`pwsh scripts/deploy-linux.ps1 [-Android]` (not `deploy.ps1`, which only updates the retired PC
copy; `-Android` still stages the APK through the PC install's `app\android`), make invites with
`pwsh scripts/invite.ps1`, look at it with `ssh root@ns2-up-net-nz` (Tailscale SSH: root only,
with a browser check now and then). The PC install in `~\selfhost\chorus` is the fallback: to go
back, point the Cloudflare A record at 100.68.254.40 again and start the PC's Chorus service (its
data is as of the move; ns2 has everything since).

---

## 1. Layout on the PC

```
~/selfhost/
  Caddyfile                     existing; add the chorus block below
  chorus/
    app/chorus-server.exe       deployed binary (+ web/ static build)
    data/chorus.db              SQLite (WAL: chorus.db-wal, chorus.db-shm)
    data/blobs/ab/cd/<sha256>   content-addressed attachments
    data/exports/<job>.zip      export bundles (API.md §4): deleted after 24 h, or 1 h after a download
    backups/                    nightly snapshots
    chorus.toml                 config
    logs/
    install.ps1 / uninstall.ps1 / check.cmd   (written by M12.1; the owner runs them as admin)
```

Existing services the owner already runs: Caddy (`*.vayne.garden`, Cloudflare DNS-01 TLS) and
**ntfy at `ntfy.vayne.garden` → 127.0.0.1:2586**. Chorus reuses that ntfy as its UnifiedPush
distributor; no second ntfy.

## 2. Network

- Chorus listens on `127.0.0.1:5250` only.
- Caddy block (M12.1 appends it; mirrors Arbor):

  ```
  chorus.vayne.garden {
  	import common
  	reverse_proxy 127.0.0.1:5250
  }
  ```

- DNS: Cloudflare A record `chorus` → the PC's Tailscale IP (DNS only, not proxied), same as
  memos/arbor. Result: valid TLS (needed for PWA service workers and App Links), reachable only by
  tailnet members.
- App Links: the server serves `/.well-known/assetlinks.json` with the release signing cert.
- Other people on the tailnet: they need to be invited to the tailnet (or the node shared with
  them) by the owner — Tailscale admin step, documented in the README.

## 3. Config (`chorus.toml`)

```toml
[server]
listen = "127.0.0.1:5250"
# lan_listen = "0.0.0.0:5251"             # Chorus Home only (D-071, HOME.md): TLS for phones on the wifi
# metrics = true                          # GET /api/v1/metrics for an admin session (§7); off by default
# worker_threads = 1                      # optional; default: one async worker per available CPU
# db_readers = 2                          # read-only WAL pool, 1..16; 2 MiB page cache per reader
# disk_alarm_gb = 5                       # disk alarm floor for the data and backups volumes (OPS §7); 0 = off
# sync_queue_bytes = 131072               # bound on one device's queued outgoing data (§7, SYNC.md §6.6); 0 = off
# sync_queue_ops = 512                    # … and on its queued ops; past either it is closed with slow_consumer
# sync_cooldown_ms = 5000                 # a device closed as slow_consumer waits this long (doubling, max 60 s)
#                                         # before its next hello, pull or push; 0 = off
public_url = "https://chorus.vayne.garden"
data_dir = "C:/Users/pcuser/selfhost/chorus/data"

[push]
ntfy_url = "https://ntfy.vayne.garden"      # UnifiedPush distributor
# ntfy_token = "…"                           # if ntfy has auth enabled
# fcm_service_account = "/etc/chorus/fcm-service-account.json"   # Firebase service account (D-096);
#   root:chorus 0640. With it, /server lists "fcm" and phones without a push app register FCM tokens.
# concurrency = 4                            # pushes sent at once, one per device (SCALING §2); 1..=64
# timeout_seconds = 10                       # a push with no answer by then is a failed push; 1..=300

[backup]
dir = "C:/Users/pcuser/selfhost/chorus/backups"
time = "04:00"
keep_daily = 14
keep_weekly = 8
keep_monthly = 12

# An older [offsite] section is ignored with one warning and nothing else (D-466); offsite backups
# are parked (§5). The local backups above are unaffected.

[limits]
max_blob_mb = 100
snapshot_threshold = 20000
# blob_quota_mb = 1024                     # stored files per account (D-167); 0 = no limit,
#                                          # override one account with `chorus-server account quota`

[security]
tailscale_whois = false                      # D-034 optional second factor
webhook_targets = "internal"                 # internal (tailnet/LAN, never loopback) | public | any; push endpoints too (API.md §2.1)
rate_burst = 50                              # API requests per token/session (else per address)
rate_per_second = 10                         # sustained; 0 turns request limits off
sync_sockets_per_account = 20                # open sync sockets per account; a new one closes the oldest
sync_sockets_per_address = 30                # sync sockets per address not signed in yet; more get 429
sync_frame_burst = 200                       # frames a sync socket may send at once …
sync_frames_per_second = 50                  # … and sustained; 0 turns the frame budget off
```

Every option also has a default in code; the file may be empty.

## 4. CLI

```
chorus-server serve                     # what the service runs
chorus-server invite --kind system|person [--expires 7d]   # prints URL + QR in terminal
chorus-server invite --kind device --account <account>     # new device link; refused while the account is
                                                           # suspended (its devices still sign in and read)
chorus-server account suspend <account> [--reason "why"]   # D-167: read and export only, nothing deleted
chorus-server account resume <account>                     # write again (both are idempotent)
chorus-server account quota <account> <MiB>|none           # stored-file quota; `none` = config default,
                                                           # 0 = no limit for this account
chorus-server account show <account>                       # suspension, quota, bytes and files used, the log
chorus-server backup [--to path]        # online backup (VACUUM INTO: no free pages, D-457) + blob manifest
chorus-server restore --from <snapshot> --into <new dir> [--old-data <old data dir>]
                                        # verifies, bumps epoch (SYNC.md §7.3). --old-data: the data
                                        # directory it replaces, server stopped; it is only read. Give it
                                        # whenever that directory still exists: see "Restores and
                                        # history branches"
chorus-server rebuild [--in-place]      # rebuild all projections from the op log, server stopped: built in a
                                        # fresh file (no journal), checked, swapped in (R19); --in-place: the old way
                                        # Both keep legacy post history the log can't rebuild, and refuse (changing
                                        # nothing) if a post with such history has no post.create left in the log (D-107)
chorus-server export --account <id> --kind full|csv|sqlite
                                        # may run beside the server; if something is deleted for good
                                        # meanwhile it keeps no files and says so: run it again.
                                        # It writes into .unfinished-export-<hex> beside where the export
                                        # goes, the working copy of a sqlite export too, and renames
                                        # that when it is whole. A run that was stopped
                                        # leaves it: in data/exports the next deletion takes it away; with
                                        # --to <dir> it lies beside <dir>, the command prints its name
                                        # first, and you delete it
chorus-server import-account --from <bundle.zip> [--handle NEW] [--check]   # one account from another
                                        # server's export bundle, server stopped (R27): ids, authors,
                                        # times and files kept; any clash or damage refuses it all;
                                        # key records the bundle doesn't say its server accepted
                                        # are left out (its encryption setup starts over only if
                                        # no accepted setup came with the rest);
                                        # prints a one-time device invite. --check: every check,
                                        # key records too, then report only
chorus-server check                     # integrity_check, digests, orphan blobs, config
chorus-server purge --message <id> | --op <id> | --account <id> [--yes] [--online]
                                        # the only true erase (D-053): asks to confirm; erases every
                                        # store data_locations.rs declares and rebuilds projections in
                                        # one transaction (D-457), then finishes the files, the audit
                                        # line and the scrub - recorded in the same commit, so a run
                                        # that dies there is finished by the next purge or start
                                        # (D-462). Drops the authors' export bundles (D-458). Logs to
                                        # data/purge.log.
                                        # (A held change that a person deletes for good in the app is
                                        # erased by the running server, without this command; its line
                                        # in purge.log has "held_change". Its export files go at once,
                                        # the scrub waits for the next backup, which does it first: see
                                        # "Nightly backups" in this file for how long that stops writes.
                                        # If its line can't be written, /admin/health counts it under
                                        # held_erases_unlogged; backups go on, and each tries it again.)
                                        # Refuses while the server is running unless --online: writes
                                        # stop for the whole purge, about a minute per GB of database
                                        # (device pushes retry, web actions fail), so prefer a quiet
                                        # time or stop the service. Needs free RAM and disk about the
                                        # size of the database (a VACUUM copies it, on disk, into the
                                        # data directory). Refuses a database that needs migrating:
                                        # start the server once first.
                                        # --account removes a non-admin account (e.g. a test
                                        # account) with everything it wrote; admins are refused.
                                        # Every purge's file phase takes data/.upload-purge.lock,
                                        # which the server creates (0664, owned by the service);
                                        # finishing a purge's record takes data/.purge-finish.lock;
                                        # and
                                        # the CLI refuses while a server holds data/.server.lock
                                        # unless --online. Run every
                                        # CLI subcommand on a service host as `sudo -u chorus
                                        # chorus-server ...` so files it creates stay the service's.
                                        # What stays: devices and old backups keep copies -
                                        # devices that synced keep their own, and backup and
                                        # pre-migration snapshots taken before the purge keep one
                                        # until rotation removes them (the command lists how many).
                                        # Quotes and forwards of a purged message are other
                                        # people's own messages (D-460); the webhook retry queue
                                        # and socket buffers hold a copy for up to about 14 h; and
                                        # a follower's front history about a purged member/state/
                                        # front op goes (D-461). Offsite copies uploaded by an older
                                        # build are out of this machine's reach; offsite is parked
                                        # (D-466), so delete any from the bucket by hand.
chorus-server seed --to <new dir>       # test data for the SPEC §9 budgets
chorus-server may-use [--data <dir>]    # may this program use the data (or backup) in that directory? Only
                                        # reads, and may run beside the server. Exit code 0: yes, or there
                                        # is no database yet; else no, and why (§6 "Data with held changes")
chorus-server reconcile-status          # after a restore: is the restore window open, which devices are back
chorus-server reconcile-close           # close it once they all are (it closes by itself 7 days after)
                                        # (both also in the web app: Your data → Server health, admins)
chorus-server migrate                   # run pending schema migrations (also automatic on serve)
```

## 5. Backups (D-043, D-515)

Each local backup is a **self-contained** directory under `[backup].dir` (default `<data_dir>/backups`):

```text
<backup_dir>/
  .chorus-backups          JSON marker {"format":1,"pool_id":"<32 hex>"}
  .chorus-backup.lock      the one exclusive advisory lock every change in the folder takes
  chorus-<stamp>-<hex>/    chorus.db (VACUUM INTO), manifest.json (format 1), verified.json,
                           blobs/<aa>/<bb>/<sha256> (hard-linked where the filesystem allows)
  pre-migrate-<ms>.db      automatic copy taken before a schema migration (kept 2-deep per install)
  .chorus-restores         append-only JSONL record of restores made from snapshots here
  blobs/                   legacy shared pool from older builds (swept and removed as legacy snapshots age out;
                           a legacy snapshot with a missing or unreadable manifest stops the sweep, and only
                           blobs/<aa>/<bb>/<sha256> files are removed: anything else there stays, with the pool;
                           snapshots in folders you made count too, see "Folders you made" below)
  .staging-*, .deleting-*  in-progress writes or removals; swept immediately on the next lock acquisition
```

Three rules govern local backups (D-443, D-466, D-515):

1. **One verification path and one marker (`verified.json`).** `backup::create`, `backup::rotate`, and
   `backup::restore` all run the same `stage` verification path (`backup::check_restorable`): bounded
   manifest parsing (64 MiB / 500,000 blobs), database SHA-256, attachment inventory match against
   `blob WHERE is_complete = 1`, every attachment's SHA-256 and size, SQLite `PRAGMA integrity_check`,
   migrating a private copy in scratch to the current schema, and verifying that `project::rebuild`
   reproduces every authoritative projection. Only `check_snapshot` invokes the single `write_marker`
   function, recording the SHA-256 of the exact `manifest.json` bytes checked. A snapshot that fails
   verification is never published.
2. **Never delete the last good backup (D-484).** Rotation considers only verified snapshots on the
   live installation and history branch (`(instance_id, branch_id)`). `keep_daily.max(1)`,
   `keep_weekly`, and `keep_monthly` select keepers; before deleting any older snapshot, `may_delete`
   re-verifies a retained keeper *now* via `check_restorable` and requires strictly newer
   `(purge_generation, last_op_seq)` (with a newer directory name), or equal counters in a later clock
   second with `keeper.blobs ⊇ doomed.blobs` (same-second copies tie and both stay). A snapshot whose
   data or database is damaged in place, or whose rebuilt projections differ from its own, loses
   `verified.json` (while transient I/O or disk errors leave `verified.json` intact), so a damaged copy
   never displaces a healthy one. Doomed snapshots are renamed to `.deleting-chorus-*` and removed
   with `remove_dir_all`.
3. **One source scan guards the choke points (`tests/choke_points.rs`).** It rejects any production
   code outside the allow-listed `(file, function)` pairs that re-implements restore/verification
   primitives, writes or reads `verified.json`, spells the snapshot layout or eligibility SQL, or
   deletes a published snapshot without `may_delete`.

- **Hard-linked blobs and standalone copies.** When staging a snapshot, each complete attachment is
  hard-linked from the newest verified snapshot's `blobs/` (or from an older build's shared
  `<backup_dir>/blobs/`) after verifying its SHA-256 and size. If no valid backup copy exists, or if
  `hard_link` fails (`EXDEV`, `EMLINK`, or an unsupported filesystem), Chorus copies and stream-hashes
  the attachment from live `data/blobs/` (also self-healing any bit-rotted backup copy). Copying a
  single `chorus-<stamp>-<hex>/` folder elsewhere produces a standalone restorable backup.
- **Directory adoption and ownership.** Opening `<backup_dir>` creates it (`0700` on Unix; protected
  owner-only ACL on Windows) if missing, rejects symlinks/junctions and world-writable directories
  (`chmod 700` to fix), and tightens permissions. If `.chorus-backups` is missing, Chorus
  automatically adopts the folder and writes `.chorus-backups` when the folder is empty or clearly
  holds Chorus backups (at least one parseable `chorus-<stamp>-<hex>/manifest.json` or valid SQLite
  `pre-migrate-<digits>.db`). Unknown entries beside them (such as a hand-made `pre-deploy1-…/`) are
  left untouched. A non-empty folder with no Chorus backups is refused untouched with a plain error
  message. Plain-text `.chorus-backups` markers from older builds are upgraded to JSON (preserving
  `.chorus-pool-id` if present), and obsolete integration-era protocol files (`.chorus-pool`,
  `.chorus-capture`, `.chorus-reclaim-pending`, `.chorus-pool-id*`, `.unfinished-writer-*`,
  `.unfinished-pre-migrate-*`) and `server_meta` keys (`backup_pool_*`, `purge_pool_owed*`) are swept
  without blocking startup.
- **Threat model (D-424, D-517).** Other OS accounts on the same machine are kept out by owner-only
  permissions (`0700`/`0600` on Unix; owner-only protected ACL on Windows) and refusing world-writable
  backup directories. A hostile process running as Chorus's own OS user is out of scope.
- **Switching folders or moving disks (D-516).** Changing `[backup].dir` in `chorus.toml` works right
  away; the old backup folder stays on disk until you remove it. Copying or moving `<backup_dir>` to a
  new disk or machine (`rsync -aH`, `cp -a`) or remounting works with no manual SQL or rebinding.
- **Nightly backups and manual `chorus-server backup` (D-484).** Both always take a new copy (rotation
  bounds an idle server, not a skip). Before capturing, `backup::create` runs `purge::finish_before_backup`
  so a backup never captures a post-purge generation while live purged files still exist. Every
  database copy uses `VACUUM INTO` (zero free pages, zero WAL, D-457). If a purge commits while a
  snapshot is being built, the `.staging-*` directory is discarded immediately and the backup is taken
  again, up to five times in all. After a person deleted a held change for good (§4, `purge`), the next
  backup, nightly or by hand, **first rewrites the live database, and the server's writes stop for that
  long: about a minute per GB**, once per backup, whatever the number of tries (device pushes retry by
  themselves, web actions fail). With a large database, back up by hand at a quiet time. A manual
  `backup` refuses an unmigrated database ("start the server once, then back up").
- **Purges and old snapshots (OPS §4, D-515).** Pre-purge snapshots keep their own `chorus.db` and
  hard-linked `blobs/` until rotation removes them (the purge CLI lists how many predate the purge).
  When rotation removes the last snapshot hard-linking a purged attachment, the OS frees the blocks
  immediately. If an older build left a shared `<backup_dir>/blobs/` pool, rotation's legacy sweep
  removes files no remaining legacy (no-local-`blobs/`) snapshot or parked `.retiring-*` /
  `.unfinished-chorus-*` recovery copy names, nor a snapshot in a folder you made that lacks its own
  copy (next bullet), and removes `<backup_dir>/blobs/` once empty.
- **Folders you made in the backup folder** (such as ns2's `pre-deploy1-20261123/` and
  `before-*/`, an older build's `backup --to <folder>`). Rotation and the sweep never change
  them; they only read them. For the legacy sweep, any folder that is not Chorus-shaped counts as a
  snapshot if it holds a `manifest.json`, and so does each folder one level down that holds one. A
  blob such a snapshot names stays in the old shared pool unless the snapshot has its own copy where
  a restore of it looks: `<snapshot>/blobs/`, else `<snapshot>/../blobs/` (an older build's
  `backup --to` put it there). A manifest there that cannot be read stops the sweep (logged), and so
  does a folder the server cannot list. To restore such a snapshot:
  - With `<folder>/blobs/` beside it (every hand-made folder on ns2 as of the 2026-12-07 audit):
    `chorus-server restore --from <folder>/chorus-<stamp>-<hex> --into <new dir>`, as is.
  - Without it (a snapshot moved into the folder by hand), the restore stops with "the attachment
    … is missing from the backup", because its attachments are still in `<backup_dir>/blobs/`. Link
    them in beside it first, then restore: `sudo -u chorus cp -al <backup_dir>/blobs <folder>/blobs`
    on the Linux server (hard links on the same disk; `cp -a` copies). The snapshot then holds its own copies and the next sweep may
    empty the shared pool. Don't move the snapshot back to the top of `<backup_dir>`: rotation would
    treat it as an ordinary snapshot and may delete it.
- **Restores and history branches.** `chorus-server restore --from <snapshot> --into <new dir>`
  resolves attachments from `<snapshot>/blobs/` first and falls back to `<snapshot>/../blobs/` for
  legacy snapshots, verifies everything in a private `chorus-restore-<hex>/` scratch, migrates older
  schemas on the copy (leaving the snapshot untouched), bumps `epoch`, rotates `db::generation`, starts
  a new `branch_id`, opens the reconcile window, records one JSONL line in `.chorus-restores` if
  writable, and atomically publishes `--into` (never overwriting an existing destination). Copies from
  before a restore stay on disk until you delete them; `/admin/health` reports how many in
  `backups_before_restore`.
- **Restores and what people deleted for good.** A backup is older than some deletions. With `--old-data
  <old data dir>` the restore copies that directory's `purge.log` into the new one and deletes again the held
  changes that people deleted for good in the app after the backup (IDENTITY §8.7, D-555). It prints what it did, by
  op id, and a `warning:` line for all it could not. The same lines are in `restore-report.txt` in the new directory.
  No `warning:` means that the old log and the old database agree, and that the new one has all they say:
  - no `--old-data`, or no `purge.log` there: nothing is known, and such a change may be back;
  - damaged lines (a crash can cut the last one short; a line that was changed by hand counts as damaged): passed
    over, the others count;
  - deleted in the old database, but not named by its `purge.log`: the ids, and nothing is deleted for them;
  - an old database that is missing, can't be read or is another server's: nobody can tell whether the log is whole;
  - `purge.log` older than the old database: the lines it lacks are read from the database, and written;
  - `purge.log` newer than the old database (which somebody put back by other means), a line of another server or
    of the history after another restore, or one that does not fit the backup: the content is kept.
  Nothing is lost by restoring again with other arguments into another directory. An operator's own purges
  (`chorus-server purge`) are **not** done again: those that the backup doesn't have are named by their `run`. Look
  them up in the copied `purge.log` and run them again. One that was not finished in the old data has a line with
  `"unfinished_run"` there: `to_purge` are the op ids it was to delete. If it is finished after all, its own line
  follows, and both stay. What a restore deleted is still in the new database's
  free pages until its first start, which rewrites the file.
- **Pre-migration copies.** Before every schema migration or automatic projection rebuild
  (`project::PROJECTION_VERSION`), Chorus takes a `VACUUM INTO` copy into
  `.staging-pre-migrate-<ms>.db` and renames it to `pre-migrate-<ms>.db` (recording the live
  file's state in `.chorus-pre-migrate` so repeated failed starts reuse the newest copy instead of
  writing another full copy on every restart). If this copy fails, Chorus
  refuses to migrate or rebuild. Once a current-schema backup runs, `rotate_pre_migration` keeps the newest 2
  `pre-migrate-*.db` copies per `instance_id` (leaving other installations' copies alone). A database
  migrated by another build (`last_migration` unknown to this binary) is refused.
- **Interrupted-rebuild leftovers (`chorus.db.before-rebuild-<ms>`).** If a swapped rebuild
  (`rebuild_swap`) is interrupted right after swapping the new `chorus.db` into place, the next
  server start checks that `chorus.db` is a valid Chorus database with at least as many ops as
  `chorus.db.before-rebuild` and moves the leftover aside to `chorus.db.before-rebuild-<ms>` in
  `data_dir` (refusing startup with a plain message naming both files if `chorus.db` is empty,
  invalid, or has fewer ops). Nothing rotates `chorus.db.before-rebuild-<ms>`, and `chorus-server
  purge` reports them because they still hold pre-purge content; delete them once the server has
  started and run fine.
- **Going back to the previous program after a migration or projection rebuild.** Not for data with held changes:
  see §6 "Data with held changes" first. For all other data: with the service stopped, move the
  migrated/rebuilt `chorus.db` aside **together with its `chorus.db-wal` and `chorus.db-shm`** (a `-wal` left
  next to the copy you put back belongs to the newer database and damages it), copy the newest
  `pre-migrate-<ms>.db` to `data/chorus.db` (owned by the service user), put the previous program back
  (`app.old` on Linux) and start it. The deploy-2 rehearsal (2026-12-07) verified this on a 500k-op
  copy. If you roll back without restoring `pre-migrate-<ms>.db` (e.g. when no migration ran and you
  keep the live `chorus.db`), `server_meta.projection_version` keeps the newer stamp (such as `1`)
  over any old-style rows the older build projects afterwards: on a later upgrade to a higher
  `PROJECTION_VERSION` it rebuilds automatically anyway, whereas re-upgrading to the same
  `PROJECTION_VERSION` skips the rebuild (which matters if the older build projected ops whose rules
  changed, because nightly backups will refuse with `projection mismatch after rebuild`). Running
  `rebuild` with the *older* binary does not fix this (it copies `projection_version` across under
  old rules); to force a rebuild after upgrading again, stop the service and run the *new*
  `chorus-server rebuild` (or delete `projection_version` from `server_meta` before starting the
  newer server). The previous program cannot restore snapshots a newer build made with their own `blobs/`
  (it only looks in the shared pool), and its own `backup` may rotate them; take what you need from
  them before going back.
- **Errors and health.** Server logs and CLI stderr show the plain reason and configured path so an
  operator can act on them. HTTP `GET /admin/health` stays concise and path-free (`last_backup`,
  `backups_before_restore`, `last_error: "local nightly backup failed"`, and `purge` state).
- Phone replica: the owner's Android holds the full account scope; after a restore, it
  reconciles anything newer than the backup (SYNC.md §7.3). While the restore window is open, an
  admin's *Your data* page shows "Restore in progress — N of M devices back" with a Close button
  (`GET /admin/health` → `restore_window`, `POST /admin/reconcile/close`); close it once every
  device that matters is back.
- Export on demand from any client (DATA_MODEL.md §7).

**D-488 backup and recovery rollout.** The [restore evidence contract](RESTORE_AUTH.md#4-rollout-and-remaining-verification)
specifies how an operator-trusted older snapshot keeps the records it contains, and how a newer
snapshot will verify protected rows before allowing replay. D-489 keeps the latest signed public
catalogue, its trusted revision and digest, and the pinned verification key in independent operator
custody. The active receipt private key has separate custody. A device-only unsigned protected row beyond the trusted
backup cannot restore authority under the future gate. Phase 1 defines the format. Current backup
and restore commands continue to use format 1.

**A Link in an older backup (E2a, ENCRYPTION §5.2).** A device invite that carried a Link keeps it
in `device_link`: the account's root wrapped under a secret that only the invite URL's fragment ever
held, which the server never sees. A backup taken while the Link was `pending` still holds it, also
after a rotation expired it or an account purge deleted it from the live database. The file alone
gives nobody the root, but someone who kept the whole URL or QR has the secret. So a **restore marks
every pending Link `expired`**: since the snapshot one may have been used or rotated away, and the
server can't tell. Someone holding an unused, still good link sees it refused as expired and the person
makes a new one; someone holding an old one gets no root. (A rebuild is no restore: Links stay.)

**Out-of-band restores (I2a2a, D-544).** Always restore using `chorus-server restore`: it bumps
`server_meta.epoch` with a unique per-restore branch suffix (`<n>-<branch>`) and sets the durable
`held_erase_fence_seq` before the server starts so pre-restore held items cannot be erased by D-262
and devices reconcile cleanly even on repeated restores of the same snapshot. Out-of-band restores
(VM/disk snapshots or raw `chorus.db` copies bypassing `chorus-server restore`) set no erase fence
and bump no epoch, so do not use them to roll back a live database.

**Held-evidence quarantine repair (I2a2a, D-544, D-546).** If an account's `identity_ledger_checkpoint`
or `front_held`/`identity_ledger_win`/provenance integrity check fails (or a checkpoint row is
missing for an account whose `identity.holds_on` preference was set or purged), the server logs an
error, preserves the raw rows without re-signing them, and marks that account `quarantined = 1`
(sticky across restarts, live writes, rebuilds, purges, and backups). Under D-546, the quarantined
account still sees its own front history and can keep recording switches privately; followers and
spaces see nothing uncertain, uncertain remaps/reversals stay masked from lineage, and D-262 erase
is blocked until repair. Unrelated accounts keep working and nightly backups continue verifying them
with a health warning for the quarantined account.

**A held ledger that does not replay.** The backup check also folds each account's log again from
nothing and compares. If one account's ledger is whole but differs from that fold, **no backup of the
server is made**, on purpose: the error is `held ledger of account <id>: replay ... mismatch` and names
the command below. Followers are not affected meanwhile, and the check is never to be loosened.

To clear a quarantine, either restore an earlier verified backup taken before the corruption, or use
the repair; for a ledger that does not replay, use the repair. Stop the server and run:

```
chorus-server account repair-held <account-id-or-handle>
```

`repair-held` rebuilds the account's held-evidence tables from its op log, advances
`held_erase_fence_seq` so pre-repair items cannot be erased via D-262 without original proof,
clears `quarantined`, and refreshes derived projections. It does nothing to an account that is in order.

- **It never lets out what was held.** A change the old ledger kept back and the log alone would let
  through is marked unproven (D-544): the owner sees such a switch, a split or merge waits for review,
  and followers and spaces get neither until the owner confirms it or records a new switch. The command
  prints how many. An older "apply" on the review of such a change does not count as that confirmation;
  the owner decides again.
- **The turn-on was purged** (D-546): held review stays on from the purged record. If the log cannot
  say what was held (another front or remap change was purged too, or several records may have been the
  turn-on), everything after the turn-on is marked that way.
- **It can refuse.** If something would still come out, the account stays (or becomes) quarantined and
  the command fails and says so. The ledger's evidence and the op log stay as
  they were, so running it again is safe. (The erase fence still moves, for every account: older held
  items then need their original proof to be erased.) Backups of the server go on; only an older backup brings that account's sharing back.

### Offsite backups are parked (D-466)

Offsite backups are parked (D-466); copy the local backup directory off the machine yourself until
then. The uploader, receipts, the monthly check and the restore drill were reviewed on
`t3/offsite-parked` and come back after track E. An older `chorus.toml` that still has an
`[offsite]` section starts normally, logs one warning that it is ignored, and makes local backups
exactly as before; the `chorus-server offsite` commands no longer exist. A `chorus-offsite-<id>/`
scratch left by an older build's check is owner-only and safe to delete by hand.

## 6. Deploy / update

- `scripts/deploy.ps1` (M12.1): builds the release binary and web bundle, stops the service,
  copies to `~/selfhost/chorus/app`, starts the service, checks `/api/v1/server`. `-Android` also
  publishes the APK for in-app updates; `-AndroidOnly` publishes only the APK and leaves the running
  server and web app untouched (for Android-only changes). `adb install -r` of the published APK
  updates a connected phone in place.
- The web build writes `whats-new.txt` into `web/dist` from `android/whats-new.txt` (its `#` lines
  dropped; `web/plugins/whats-new.ts`), so the web update sheet's "What's new" needs no separate
  step: rewrite the Android file for the deploy and build the web app as usual.
- Migrations are forward-only, run automatically on start after the pre-migration backup.
- **Data with held changes (D-556).** The first release that runs held changes writes `held_activated_seq` into the
  database when its server first starts, before it serves anything. From then on **there is no way back to an older program or an older copy of the
  database**:
  - Never put back a `pre-migrate-<ms>.db` or another copy from before. What everybody wrote since would be gone from
    the server.
  - Never start an older program on this data. One without held changes says "This data uses held changes. Upgrade
    Chorus Server to a version that supports held changes before you start, verify or restore it." and stops, before
    it writes anything. Programs from before this check don't know to stop: they would show everybody what waits.
  - If a new release has a fault, keep the data as it is and install a bundle with the fix.
  - `app.old` may be used again only if it says itself that it may: `sudo -u chorus /opt/chorus/app.old/chorus-server
    may-use --data /opt/chorus/data`.
  - A backup of such data that is refused with that sentence is a good backup. It stays marked as verified; restore it
    with a program that supports held changes.
  - **Start the server first after that upgrade.** Until it has started once, `rebuild`, `check`, `backup`, `purge` and
    the other commands say "held changes have not begun on this data yet: start the server once, then run this again"
    and change nothing. A backup from before the upgrade is checked and restored as usual; the restored copy begins
    when its server starts (D-558).
  - "This data has N records of held changes, but held changes never began on it" means that the data is from a test
    version, or damaged. The new program doesn't start on it and has changed nothing. Go on with the version that ran
    before, and don't try to repair it by hand.
  - `held_changes_since_seq` in `GET /admin/health` says whether held changes have begun here: `null` is no, a number
    is the last op from before.

  The scripts ask by themselves. `deploy-linux.ps1` (also with `-NoBuild`) asks the program in the bundle it sends,
  before the bundle's `install.sh` runs (`scripts/ask-linux-bundle.sh`). A program without `may-use` is refused: only
  the program's own yes counts. `install.sh` asks again once the service is stopped and before it moves anything, also about the
  snapshot of an `--import`. If the answer is no, it starts the service again and nothing has changed.
- Android releases: signed APK built locally (`scripts/android-release.ps1`); served for friends
  at `https://chorus.vayne.garden/download/android` with an in-app "Update available" check
  (compares `/api/v1/server` → `android_latest`), silent OTA where Android allows it
  (CLIENTS.md §5a). `scripts/android-release.ps1` also copies the APK to
  `~/selfhost/chorus/app/releases/` and bumps `android_latest`. Obtainium-compatible.
- Service install: the owner runs `install.ps1` as admin (agents never install services).

## 7. Observability

- Structured logs (JSON lines) in `logs/`, rolled daily, 14 days.
- `GET /admin/health`: DB/WAL size, op count (maintained on every insert, not counted per request),
  connected devices, pending notifications, suspended accounts, remaps whose plan the last start had no
  time to unpack or that failed (`remaps_waiting_to_unpack`; the next start goes on, and the log names
  what failed), whether held changes have begun here and after which op (`held_changes_since_seq`, §6), ntfy
  reachability, last backup,
  last error, and the disk alarm (§7 below).
- Optional Prometheus `GET /api/v1/metrics` (Advanced; `[server] metrics = true`, off by default and
  then a 404). Same guard as `/admin/health`: an admin device's session token as the bearer, so
  Caddy can stay public and no ordinary account or anonymous caller reads it. Aggregates only (API.md §8
  lists them): database writer wait and hold by class, reader pool wait and snapshot hold by class,
  peers and sockets, catch-up time and size,
  socket queue depth, digest, fan-out and push timings, ingest counters, blob bytes, memory, disk.
  The counters are always collected (a few atomic adds per event); the setting only serves them.
  `curl -s -H "Authorization: Bearer $TOKEN" https://host/api/v1/metrics`.
  The existing `chorus_db_lock_{wait,hold}_seconds` histograms measure the writer; the new
  `chorus_db_reader_{wait,hold}_seconds` histograms measure pooled readers, with the same fixed
  `class` labels. An in-memory database has no WAL pool and reports its reads on the writer.
  Catch-up/registration/fan-out stay on the writer in G2. Session refreshes (once a minute) and
  every API-token use still write bookkeeping: those requests take the writer and revalidate
  credentials after returning their initial reader, retaining the writer for their remaining DB work.
  Blob GET/HEAD also retain the writer because they can repair upload completion metadata.
  Front/search/feed/stream reads that can rebuild a stale named-front cache also use the writer.

- **Page caches (2026-12-24):** the one writer connection keeps up to 16 MiB of the database in memory
  (`db/pool.rs` `WRITER_CACHE_KIB`), 14 MiB more than before, once per server; each reader keeps 2 MiB.
  A push that changes more than fits spills to the WAL and depends on the disk. Applying a remap that
  moves 5,000 old switches to Trash held the writer about 5 s with 2 MiB and 4.3 s with 16 MiB on the
  owner's PC; while other work kept the disk busy, up to 9 s and 4 s. Everybody else's push waits that
  long and is then answered as usual: that wait has no limit, SQLite's 5 s apply only to another
  connection.
- Digest cache counters: `chorus_digests_total{result="cached"|"recomputed"|"dropped"}` count
  digest responses from the table, full refolds (including new window cutoffs), and actual
  rows invalidated, respectively. A miss fills on the writer; a read-only snapshot refolds without
  filling. Drops count rows, not invalidation events, and include conservative space invalidation,
  window replacement, restore and purge. Like other process counters they can include work later rolled back; they
  describe attempted work, not durable-log cardinality. The existing filtered/plain digest timers
  now measure reference computations only. Look for hits and near-zero refolds during a warm
  full-replica storm; cold fills and changed window cutoffs still refold.
- Held ops: `chorus_ops_held_total{reason="suspended"|"slow_mode"|"blob_pending"|"unknown_parent"|
  "rate_limited"|"other"}` counts the ops the server answered `later` (a retry the device will make)
  rather than storing or refusing, and `chorus_ops_total{result="held"}` is their sum. They used to
  be counted as `result="rejected"`, which made a suspended or slow-mode device look like it was
  being refused; look for a held count that stays high with the same reason (a device retrying
  forever). A refused op is still `result="rejected"`.

- A catch-up opens one read snapshot per segment (at most 64 pages and 2 MiB) and drops it before
  the lane is given back, so no snapshot outlives a segment; `chorus_snapshot_oldest_seconds` is its
  age while one is open (it pins the WAL, so a value that keeps growing is the thing to look at when
  the WAL grows). `chorus_wal_bytes` is the WAL's size. `chorus_catchup_spooled_files` and
  `chorus_catchup_spooled_bytes` are the catch-up pages currently spilled to unlinked files: a
  device holds one segment at most (2 MiB, plus a page; `[server] sync_catchup_pages` bounds it),
  and `[server] sync_catchup_spools` (default 16; `0` turns it off) bounds the whole server, so the
  file count follows the slow devices, not the history's size.
  `chorus_catchup_spool_permits_in_use` is how many of those server-wide permits are held now (by a
  spooled segment, or by a catch-up about to stage one).

- **Uploads in progress** (D-167, finding 5). An unfinished upload holds the bytes it declared
  against its account's quota, so it is visible in `reserved` rather than `usage`. One account may
  have at most 16 open at once (`MAX_OPEN_UPLOADS` in `blobs.rs`; a 17th answers `429
  too_many_uploads`, which clients retry once one finishes or is dropped, so a runaway client cannot
  fill the shard directories). Expiry counts from the last chunk received - a continuation renews
  the clock - and the sweep drops uploads untouched for a week (`UPLOAD_TTL_MS`), removing the row
  and its `.part`. If a `.part` cannot be removed (another process holds it), the row stays, with
  its reservation, so the next sweep retries; the failure is logged once per file, not every sweep.
  A quota cut does not delete what is already uploaded or parked: an upload whose bytes are whole
  waits in `verified`/`renamed` (and is not counted against `reserved` or the 16 slots) until the
  quota allows its grant, or until it expires a week after the last chunk. Lowering `blob_quota_mb`
  therefore stops new uploads and defers finished ones, and raising it lets them finish on the next
  sweep or start.
  The indexes those queries seek with are in `0029_operator_powers.sql`
  (`blob(uploaded_by, is_complete)`, `blob(is_complete, stored_at)`) and `0031_blob_upload_sweep_index.sql`
  (`blob_upload(stored_at, hash, account_id)`, the expiry sweep's keyset order). A chunk takes the writer twice
  - to check who may write and claim the range, and to settle the finished file - and **never**
  across the bytes, the `fsync` or the hash, so a 100 MB upload cannot hold up pushes, sends or
  sign-ins; one request per account's upload of a blob hash is allowed between those two moments,
  and a second gets the retryable `409 upload_offset_conflict`. In-progress uploads are per account
  (`blob_upload`; the part is `<hash>.<account>.part`), so two accounts may send the same bytes at
  once; the first finished upload becomes the shared file and a later one becomes a proof of it.

- **Disk alarm** (D-167). `[server] disk_alarm_gb` (default 5; gibibytes; 0 turns it off) is the  free-space floor for two volumes: the one holding `data_dir` (database, blobs, export work) and
  the one holding the backups directory. `/metrics` carries `chorus_disk_free_bytes{volume="data"|
  "backups"}`, `chorus_disk_alarm{volume=…}` (1 below the floor, 0 at or above) and
  `chorus_disk_alarm_configured_bytes`; `/admin/health` carries the same under
  `disk.{threshold_bytes, volumes.{data,backups}.{free_bytes,alarm}}`, and `chorus-server check`
  prints it and exits non-zero while an alarm is on, so a nightly `check` notices a filling disk.
  `last_backup` is on the same page: watch its age too. Nothing here can fail a request or hold an
  async worker — the syscall runs on the blocking pool the handlers already use, and an unknown
  answer is a missing series, never a false alarm.
  **To add the Windows side:** there is no safe call in the crates this workspace pins
  (`GetDiskFreeSpaceExW` is in `windows-sys`, which is `unsafe`, and the workspace forbids
  `unsafe_code`), so on Windows both volumes read `null`/absent — the PC install is the stopped
  fallback and the live server is Linux. The safe crate to add is `sysinfo` (`default-features =
  false, features = ["disk"]`), pinned to the then-current minor, used only in
  `crates/chorus-server/src/disk.rs`; it would also give `chorus_process_resident_bytes` on Windows,
  which is Linux-only today for the same reason.
- Socket queues are bounded per device (`[server] sync_queue_bytes`, default 128 KiB, and
  `sync_queue_ops`, default 512; SYNC.md §6.6). `chorus_socket_queue_bytes` and
  `chorus_socket_queue_ops` are the totals across open sockets now;
  `chorus_socket_queue_bytes_high_water` and `_ops_high_water` are the true peaks of one socket's
  queue, taken at admission rather than sampled at dequeue; `chorus_socket_queue_closed_total`
  counts the sockets closed for going past a bound (each was sent `slow_consumer` and reconnects
  through the paged catch-up). The 128 KiB default bounds that memory at 1500 devices × 128 KiB =
  197 MB (20.6% of the 955 MB budget), and 512 ops × 1500 = 768 k queued ops; a device that gets
  that far behind on one core is closed rather than allowed to grow. `0` turns either bound off.
  A single frame is always admitted into an empty queue, so one op larger than the bound still makes
  progress (the peak may then exceed the bound by that frame). The older
  `chorus_socket_queue_depth*` series still sample depth in frames at dequeue, for continuity.

## 8. Dev setup (for agents)

- `cargo run -p chorus-server -- serve --dev` → data in `./data-dev`, port 5251, relaxed auth
  (dev invite printed on start), CORS for Vite.
- `npm run dev` in `web/` → Vite on 5252 proxying `/api` to 5251.
- Android emulator reaches the dev server at `http://10.0.2.2:5251` (cleartext allowed only in
  the debug build's network security config).
- Seed data: `chorus-server seed --members 300 --switches 20000 --messages 100000 --to data-seed`
  for performance testing against the SPEC §9 budgets. The destination must be a new directory;
  the command refuses to overwrite even an empty existing directory. Omit `--to` only when the
  configured data directory does not exist yet.
- Browser end-to-end suite (the v1 flows in three browsers): `bash scripts/e2e-web.sh` starts
  its own server on a temporary data directory; `web/e2e/README.md` also shows how to run it
  against a live server. CI runs it as the `e2e` job.
- Parallel Windows worktrees normally keep the shared `CARGO_TARGET_DIR`, but should serialize their
  gates: another build can hold/replace a test executable after Cargo's build lock is released.
  If a test is **never executed** with `os error 32` (file in use), wait for overlapping Cargo
  work to finish and rerun the gate. CLI tests also use the shared `debug/chorus-server.exe`:
  another worktree can replace it mid-suite, causing tests to execute the wrong CLI (e.g.
  `unrecognized subcommand 'seed-demo'`). Rebuild from the intended worktree once builds are
  quiet, then rerun the gate. Both collisions occurred during the demo-seed gate on 2026-10-27.
  When serialization isn't possible, give one worktree its own `CARGO_TARGET_DIR` with
  `CARGO_PROFILE_DEV_DEBUG=line-tables-only`, `CARGO_PROFILE_TEST_DEBUG=line-tables-only` and
  `CARGO_INCREMENTAL=0` to limit disk use.

- A fresh checkout needs the generated core inputs before `scripts/verify.py`'s web and Android
  stages: `npm ci` in `web/` and `pwsh scripts/build-web-core.ps1` (the wasm package the web bundle
  imports from `web/src/lib/core/pkg`), and `pwsh scripts/build-android-core.ps1` (cargo-ndk native
  libs plus the UniFFI Kotlin bindings the Android app compiles against; needs `cargo-ndk`, the two
  Android Rust targets and an NDK - the script finds `ANDROID_NDK_HOME`, `NDK_HOME`, or the SDK's
  `ndk`). Both write into gitignored directories, so a clean checkout has neither; without them the
  stages fail on a missing package rather than on a real regression. `--changed` skips both stages
  unless the change can affect them (D-118).

G2's full mode repeats b/d across eight empty-replica connections of the newly enrolled heavy
device (`CHORUS_LOAD_REST_TRIALS`, small mode defaults to one). REST uses eight concurrent samplers
at idle and in each active window. The b wall/lock totals sum all eight windows; b's latency
quantiles are per catch-up. Samples started after a window ends are excluded. G1 had only four
d samples per route; run7 with one faster G2 window still had just 31–37, which prompted this repeat.

`crates/chorus-server/tests/load.rs` seeds a database in-process (accounts, friend groups, a big
shared space per group, small shared spaces, DMs, a weighted history), starts the real server
binary on it with `/metrics` on, and drives it with headless devices on the real client engine
over real WebSockets: cold sync of every device, a connect storm, steady-state sends (latency
send to receive), a brand-new device of the heaviest account catching up while REST reads run, and
a reconnect storm. Steady traffic also performs the everyday acts real use does, so the storm
scenarios after it measure the workload that invalidates digests: **5% of messages are followed by
an edit** of one of the same device's own recent messages, **1% by a delete** of an older one,
**a role definition and a space-permission change every two minutes** (denying `pin` to `everyone`),
and **a spare channel archived and unarchived every three minutes** (one `channel.create` opens the
channel, in the big shared space, so the REST samplers' channel is untouched). They are rare on
purpose: each such op drops the digest rows of that space's members by design, so a frequent one
would refold a large scope for every account in it, over and over. None of them changes what
anybody may see, so the "every device equals the server's digest with no repairs" settle check
still means what it says; they are the ops whose *invalidation* cost is being measured. It prints one table, the server's lock, digest and fan-out numbers per scenario
(read from `/metrics`), and a `LOAD_JSON {...}` line (also appended to `CHORUS_LOAD_OUT`) so runs
can be diffed. The small default (12 accounts, 36 devices, 3 000 history ops, about 12 s) and a
six-device delayed-recipient regression are in the gate and assert correctness only. The full
run is `#[ignore]`; the recorded G1 baseline used this command:

```
. F:\DunBuild\chorus-env-revisit.ps1      # or chorus-env.ps1: MSVC and the F: target dir
Get-PSDrive F                           # stop below 5 GB free
$env:CHORUS_LOAD_SEED_DIR = 'F:\DunBuild\revisit-scratch\seed-500k'
$env:CHORUS_LOAD_DIR = 'F:\DunBuild\revisit-scratch\run6' # must not exist; ~1 GB for this run
$env:CHORUS_LOAD_OPS = '500000'
$env:CHORUS_LOAD_OUT = 'F:\DunBuild\revisit-scratch\run6.jsonl'
cargo test --profile gate -p chorus-server --test load load_full -- --ignored --nocapture
```

`CHORUS_LOAD_ACCOUNTS`, `_DEVICES`, `_OPS` (seeded history), `_SECONDS` (steady state), `_RATE`
(messages per second), `_WAVE` (cold-sync devices per wave), `_GROUP` (accounts per friend group),
`_KEEP=1` (keep the run directory), `_OUT` (append the JSON line there),
`_SEED_ONLY=1` (seed and stop). The full run's defaults are the D-164 target (500 accounts, 1 500
devices, 2 000 000 history ops), but the recorded baseline used 500 000 history ops (509 826
including setup): seeding took 1 568.7 s, about half of it in the notifier. See NOTES "Load
baseline" for the per-kind costs, results and budgets still missed; 2 M remains the target.

**VPS-shaped load.** Set `CHORUS_LOAD_VPS=1` for one async server worker and one logical CPU.
The harness sets the child's process affinity with PowerShell on Windows or `taskset -apc` on
Linux, and confines its own existing threads to the remaining allowed CPUs. At least two CPUs
must be available. The effective affinity is printed; a failure fails the test. This does not
limit RAM: the same tables print peak server memory in decimal MB against the live VPS's 955 MB.
Keep a default PC-shaped run beside it for comparison with G1/G2. A pending migration is run on the disposable copy through the normal CLI (including its
backup) before waiting for the socket, and timed separately. A large old seed can take longer
than the test server's 30 s socket-start deadline to migrate. Startup including that upgrade is
also reported, outside every scenario timing. Do not run a gate/build beside either measurement.
`[server] worker_threads` is optional in normal installations too; a positive number overrides
Tokio's default in both the CLI server and Chorus Home's service/restart loop.

Every run compares **every device** to the server's visibility-filtered digests, in two rounds
with no intervening server writes, within 120 s. Empty outboxes alone do not prove convergence:
an ack can arrive while another socket is still draining its catch-up or fan-out. Settling does
not issue pulls or reconnects, so it cannot repair a lost live delivery to make the test pass.
Rejected ops, repairs and unexpected closes fail the run. The old `_VERIFY` toggle is removed;
the server comparison is always on, including for the full run. Scenario measurements stop
before this final validation. Successful runs delete their directory unless `_KEEP` is set;
failed runs leave it for inspection. Remove any full run's copy after saving its numbers.

**Reusing a seeded database.** Set `CHORUS_LOAD_SEED_DIR` to a folder. The first run seeds into
`<folder>/data` and writes `<folder>/seeded.json` (accounts, session tokens, spaces); later runs
copy `chorus.db` from there into their own `CHORUS_LOAD_DIR` and skip seeding, so a run never
changes the kept database and G2/G3 can re-run the same scenarios on the same data. The kept
database is about 1.85 KB an op (this 509 826-op seed: 942 985 216 bytes). Its sessions have a
60-day TTL starting at the virtual setup 31 days before seeding, leaving about 29 days of reuse.
Account and device counts must match the seed; `_OPS` only controls creation of a new seed.
Keep the seed offline and unmodified: only a checkpointed `chorus.db` is copied, not an active WAL.
An existing run directory, or a seed database missing its manifest, is refused.
Seeding runs the notifier in virtual time (without it every switch gets slower as the pending
queue grows: 14 ms at 20 k ops, 89 ms at 100 k).

### Demo data for visual checks (never on the real server)

`seed-demo` creates the fictional **The Lanterns**, **The Junipers**, and **Driftwood** systems
for comparing Android/web chat with the owner's Figma screens. Use a separate config, port,
data directory, and client login. Never point this command or demo server at the real server's
directory (`C:/Users/pcuser/selfhost/chorus`), and never import this dataset into it.
`--to` is mandatory and refuses any existing directory, including an empty one. A failed seed
leaves its partial directory for inspection; choose another new destination to retry.

Create `F:/DunBuild/chorus-demo/demo.toml` with the following contents (create its parent directory,
but leave `data` absent):

```toml
[server]
listen = "127.0.0.1:5265"
public_url = "http://127.0.0.1:5265"
data_dir = "F:/DunBuild/chorus-demo/data"
# For the web UI, add web_dir = '<absolute path to this worktree>/web/dist' after building it.

[backup]
dir = "F:/DunBuild/chorus-demo/backups"
```

From the worktree root, using the freshly built binary (or substitute `chorus-server` if on PATH):

```powershell
$demoServer = Join-Path $env:CARGO_TARGET_DIR 'debug/chorus-server.exe'
& $demoServer --config F:/DunBuild/chorus-demo/demo.toml seed-demo --to F:/DunBuild/chorus-demo/data
```

Output includes `account lanterns: <uuid>`, `account junipers: <uuid>`, and
`account driftwood: <uuid>`, followed by the device-invite command for The Lanterns.
Replace its `<toml>` placeholder with `F:/DunBuild/chorus-demo/demo.toml`:

```powershell
& $demoServer --config F:/DunBuild/chorus-demo/demo.toml invite --kind device --account <lanterns-uuid>
& $demoServer --config F:/DunBuild/chorus-demo/demo.toml serve
```

Keep that foreground server running. In another terminal, forward its port to the connected phone:

```powershell
adb reverse tcp:5265 tcp:5265
```

Enrol a **debug Android build** with the printed device-invite URL, which starts with
`http://127.0.0.1:5265/i/`. The debug network-security config already permits cleartext to
`127.0.0.1`; the invite's `public_url` must therefore use that same address and port. Use a
separate debug installation/login from the real account. For web, open the isolated server in
a separate browser profile and use a fresh device invite (invites are single-use). No service,
Caddy, Tailscale, or firewall changes are needed.

The fixture includes the four coloured members and Body presence (started two hours ago),
Day-to-day group, five internal text channels, a three-reply thread, member DM, pin, quote,
two heart reactions, forward, single-choice Dinner plan poll with three votes and a server-derived
2 Soup / 1 Rice / 0 Pasta tally, mutual follows, three shared spaces, and a Junipers DM.
Quiet room uses the existing account notification preference `notify_channel:<id> = "none"`.
Per-member reading is on; Amarynthe has twelve General messages after her read mark. The
account has one unread foreign message in each shared space and the Junipers DM. Internal
account unread badges are skipped: clients exclude same-account messages, even from another
member. Opening a channel advances read marks. To reset visual checks, seed a new directory
and start with fresh demo-only client data/a fresh browser profile; existing replicas retain
their own read marks. Clear only the isolated demo installation's data, never the real client's.

The seed has no Journal posts. For the Notifications screen and Journal › Friends (D-127),
`node scripts/demo-journal-activity.mjs http://127.0.0.1:<port> <lanterns> <junipers> <driftwood> <account>`
adds cross-account posts, replies, hearts, a quote and a follow request over the sync socket
(device invite codes for the three accounts, then a `--kind system` account invite code).

Names, content, entity IDs, authored-op IDs, choices and read positions are reproducible. Times
move with the seed run: General spans yesterday and today in Asia/Manila, with today's messages
within the last three hours. Normal server-generated tally UUIDs, notification IDs/draws and
database metadata remain random; they do not change the content graph or counts. Every authored
op is validated and projected by ordinary ingest, with only account/device/scope bootstrap done
directly, like `seed`; no restore bypass or hand-written tally is used. Historical friend fronts
are revealed by the normal notification scheduler before the command finishes.

## 9. Linux server (public VPS)

The walkthrough for the owner is `deploy/linux/README.txt` (first install, moving from the PC,
updates). What differs from the PC:

- **Build**: `pwsh scripts/pack-linux.ps1 [-WithData] [-NoBuild]` builds a static x86_64 musl
  binary in the `rust:1.98-bookworm` image through Docker in WSL (repo mounted read-only; target
  and registry cache in `F:\DunBuild\chorus-linux`), builds the web app, and writes
  `chorus-linux-<git describe>.tar.gz` with `install.sh`, `files/` and `README.txt`.
  `-WithData` adds `chorus-server backup` output from the PC install as `import/`.
- **Stamps**: each build says which commit it came from, and packing refuses what doesn't fit
  (`scripts/build-stamp.ps1`). A stamp holds `commit`, `dirty`, `builtAt` and, for a single file, its `sha256`; an
  APK's also holds the `versionCode` and `versionName` read from the APK itself (`aapt2` of the Android SDK).

  | What | Stamp | Packing with `-NoBuild` |
  | --- | --- | --- |
  | Web app | `web/dist/build-info.json` (also served by the site) | refused unless it is from HEAD; from another commit: `-WebCommit <sha>` |
  | Linux program | `chorus-server.build-info.json` beside it, and in the bundle's `app/` | the same with `-ServerCommit <sha>`; always refused when the sha256 differs |
  | Android app | `app\android\build-info.json` in the PC install, from `deploy.ps1 -Android` or `-AndroidOnly` | refused unless APK, `chorus.json` and stamp belong together; an app from before there were stamps may lack one, with a warning. `-AndroidVersion 0.1.<n>`: only that version, with a stamp. `-ApkSha256 <hex>`: only that very file, since two builds can have one version |

  - Something without a stamp is packed only when its commit is named. That is taken on trust, so compare the printed
    `app-*.js` name or sha256 with what you expect.
  - A checkout with uncommitted or untracked files, or one that moves to another commit during the build, gets no stamp. `-AllowDirty`
    builds anyway, marks the stamp, and is needed again to pack it with `-NoBuild`, or to publish that APK again.
  - `deploy.ps1 -Android -NoBuild` publishes an APK only with its stamp, and as the version it is. An older app may be used again that
    way, or by staging its saved `app\android` folder whole.
  - Publishing makes the three files in `app\android.new` and then renames the folder, so an interruption leaves the old app or none, never
    a mixture. If `app\android` is missing and `android.old` is there, packing says so: publish again.
  - One pack or deploy at a time on a PC, whatever the `-Out` folders: both hold `%LOCALAPPDATA%\Chorus\pack.lock`, and a second one is refused.
    Windows lets go of it when the process ends, so there is never one to delete. Another PC is not stopped: they would share the upload
    folder on the server, so deploy to one server from one PC.
  - `deploy-linux.ps1` takes the same options and sends the bundle that run packed, not the newest in the folder.
- **Test**: `pwsh scripts/test-linux.ps1 [-Keep]` boots a throwaway Debian 12 container running
  systemd (Docker in WSL, `deploy/linux/test/`), installs the newest bundle for
  `https://localhost` (Caddy's local CA), checks HTTPS, headers, the sync WebSocket and the
  systemd sandbox score through Caddy, reruns it as an update, then imports a snapshot of
  `./data-dev`. First run 2026-09-24: all passed (after fixing the static link and Caddy's log
  file ownership).
- **Layout**: `/opt/chorus/{app,data,backups}` (data and backups owned by the `chorus` user),
  `/etc/chorus/chorus.toml`, unit `chorus.service` (sandboxed: only data and backups writable),
  Caddy site `/etc/caddy/sites/chorus.caddy`, imported from the main Caddyfile.
- **File descriptors** (D-167): the unit sets `LimitNOFILE=8192`. 1 500 connected devices are
  1 500 sync sockets (Caddy proxies each one, so the server sees one connection per device);
  double that for a reconnecting device holding its new socket while the old one closes (3 000);
  the writer plus the reader pool at its maximum of 16, each SQLite connection with its database,
  `-wal` and `-shm` (51); one open file per blob download or upload in flight, budgeted at 512;
  and about 100 for export jobs, backups, temp files, listeners and the journal. That is roughly
  3 700, so 8 192 leaves 2x headroom and is still low enough that a descriptor leak reaches the
  limit (and `Too many open files` in the journal) rather than consuming kernel memory quietly.
  Raise it if the instance outgrows about 3 000 devices. **Caddy has its own descriptor limit**
  for the same sockets — check `systemctl show caddy -p LimitNOFILE`; the packaged unit wants
  `1048576`, and Caddy's default from systemd is whatever `DefaultLimitNOFILE` says, which on
  older systems is 1024. `deploy/linux/test/check.sh` asserts the server's limit after an install.
- **Updates**: rerun `install.sh` from a newer bundle; it swaps `app/` and restarts. It waits up to
  10 minutes for `/api/v1/server` to answer while the service stays active (the first start after an
  upgrade copies the database to `pre-migrate-<ms>.db` and migrates it before answering) and keeps
  the previous program in `/opt/chorus/app.old` until then; if the restart fails or the service
  stops, it prints the journal and how to go back, or how to go forward if the data has held changes (§6). Before it
  moves anything it asks the new program whether it may use the data. No binary watcher (`CHORUS_RESTART_ON_CHANGE` is a
  Windows deploy trick). The server stops cleanly on SIGTERM.
- **Moving data**: `install.sh --import [--replace-data]` goes through `chorus-server restore`
  (checksums, integrity, projection rebuild, epoch bump), so devices re-send anything newer. With
  `--replace-data` the data that was there is its `--old-data`: it stays in place, with the server stopped, until the
  copy is whole. Then two moves follow: `data` to `data.before-import-<time>`, the copy to `data`. While they run,
  `/opt/chorus/import-swap` names the first folder. If the script is stopped between them there is no `data`; the
  next `install.sh`, whatever its options, sees that file, prints the two commands to choose from (finish, or go
  back) and does nothing else.
  Keep the same domain and move its DNS record; devices remember the address.
  `pack-linux.ps1 -WithData` leaves three plaintext copies of the database: the staging directory
  beside the bundle (removed by the script once the bundle exists), the tar.gz itself, and
  `import/` beside the unpacked bundle on the server. Keep the bundle where only you can read it,
  delete it after the import, and delete the unpacked bundle's `import/` too: install.sh names it
  but never deletes an operator's own file.
- **Moving one account** (a home PC ↔ a VPS, or between friends' servers): export it in the
  app (Your data → Export, the full bundle), stop the target server, run
  `chorus-server import-account --from chorus-<handle>-<date>.zip` there (`--check` first to see
  what it will do), start it, and add a device with the invite it prints. The account keeps its
  id, so its history, follows and shared spaces line up as other accounts arrive: messages it
  wrote in someone else's space stay unreadable until that space's owner is imported too, and
  follows wait for the accounts they name. Custom emoji (server-wide) stay behind. The old
  server's copy isn't touched; delete the account there (`purge --account`) once the move is
  done if you mean to move rather than copy.
- **Exposure**: public, not tailnet-only. Invites stay the only way in; `webhook_targets =
  "public"` keeps webhooks and push endpoints off the host's own services (Caddy admin API,
  other apps; the configured `ntfy_url` is the one exception, reached at its checked address);
  `tailscale_whois` is meaningless there. Backups land on the same disk: copy them off the box.
  Caddy's access log redacts `?token=` (the OBS overlay and EventSource streams carry API tokens
  in the URL).
  Sync sockets that don't sign in within 15 s are closed; each device keeps at most 5 open
  sign-in challenges. API requests are rate limited in the server (`ratelimit.rs`): 50 burst /
  10 per second per token or session (else per client address), sign-in 20 burst / 1 per second
  per address; over it, `429 rate_limited` with `Retry-After`. Blob reads aren't counted.
  The sync socket has its own limits (`[security]` `sync_*`, above): an account keeps at most 20
  open sockets (a 21st closes its oldest with the error frame `too_many_connections`); an
  address may hold 30 sockets that haven't signed in yet (more are refused with `429
  too_many_connections`; signing in or closing frees the slot); and each socket may send 200
  frames at once, 50 a second sustained, else it's closed with `rate_limited`. Apps send a
  handful of frames a second (pushes go 500 ops a frame, 4 in flight; a 5 000-op catch-up is
  about a dozen frames), so only a broken or hostile client meets these. The web app is served with a strict Content-Security-Policy (same origin
  only, plus `wasm-unsafe-eval` for the core); blob downloads are `private`, `nosniff` and
  sandboxed, so an uploaded file never runs as a page. The address comes from Caddy's `X-Forwarded-For`, trusted only on
  loopback connections. For floods below HTTP (SYN, many sockets), use the provider's firewall
  or fail2ban on `/var/log/caddy/chorus.log`.
- **Tailnet-only (`install.sh --tailnet --cf-token-file <file>`)**: the same server, reachable
  only over Tailscale, as on the PC. The DNS record points at the machine's Tailscale address, so
  Let's Encrypt can't reach it: Caddy proves the domain through Cloudflare's DNS instead (the
  `caddy-dns/cloudflare` module, added with `caddy add-package`; the apt package is then held, so
  update Caddy with `caddy upgrade`). The token lives in `/etc/caddy/cloudflare.env` (root, 0600),
  loaded by a `caddy.service.d/cloudflare.conf` drop-in. The firewall is left alone (no public
  80/443) and `webhook_targets` stays `internal`, the PC's default. Later runs of `install.sh`
  keep the mode. `chorus.vayne.garden` ran this way on `ns2-up-net-nz` (D-094) until it went
  public (D-095). To go public from it: open 80/443 in ufw, point the A record at the public IP,
  then delete the `tls { dns cloudflare … }` block from the site, the caddy drop-in and
  `/etc/caddy/cloudflare.env`, `apt-mark unhold caddy && apt-get install --reinstall caddy`, and
  set `webhook_targets = "public"`. Updates go out with `pwsh scripts/deploy-linux.ps1
  [-Android]` and invites come from `pwsh scripts/invite.ps1` (D-093).
- **Coexisting with the selfhost VPS bundle** (memos, ntfy, Arbor, …): that bundle's Caddyfile
  imports `/etc/caddy/sites/*.caddy`, so Chorus's site survives its reinstalls. Chorus can use
  that ntfy as its push distributor (`ntfy_url`).

## Sharing remaps (D-565 to D-567)

On by default since I3x. To switch it off, set `CHORUS_REMAP_SHARING=off` in the service's environment and restart:

```sh
sudo systemctl edit chorus     # [Service]
                               # Environment=CHORUS_REMAP_SHARING=off
sudo systemctl restart chorus
```

The variable only turns it off. Any other value, or none, leaves the program's own default.

| While it is off | |
| --- | --- |
| Friends | read the recorded names at their next load; notifications they already got stay as they are |
| The person who shared | **Share…** is refused ("Sharing is switched off on this server right now."); **Stop sharing** still works |
| What was set | stays. Archiving, deleting or reversing still ends a share, and the minute pass goes on |
| Switched on again | names that were released show again at once, without a new wait |

**The way back.** Once the release with migrations `0054_remap_share`, `0055_access_notice` and `0056_item_attachment_lookup` has started on the data, an
older program refuses it ("this database was written by a newer build") and changes nothing; a backup made since is refused the same way.
If the release has a fault, try the variable first when only sharing is at fault. Otherwise install the **fallback**: the
same code built with `ENABLED = false` in `crates/chorus-server/src/remap/share.rs`. Build it before the deploy and keep it
beside the release. Never put back an older program or a `pre-migrate-<ms>.db`.

```powershell
# before the release's own build, on a branch whose one commit more is that line (only the program is built)
pwsh scripts/pack-linux.ps1 -ServerOnly
Copy-Item F:\DunBuild\chorus-linux\target\x86_64-unknown-linux-musl\release\chorus-server* <folder>   # with its stamp
# after the release's Android build: keep its app, for another one may be staged by then
Copy-Item -Recurse <PC install>\app\android <folder>\android

# also write down the sha256 of the program and of the APK somewhere else, and compare before installing
# to install it: from the release's checkout and web bundle, with the release's own Android app staged again
Copy-Item <folder>\android\* <PC install>\app\android\ -Force   # three files, the stamp among them
pwsh scripts/deploy-linux.ps1 -NoBuild -Server <folder>\chorus-server -ServerCommit <the fallback's commit> -AndroidVersion 0.1.<n> -ApkSha256 <the hash written down when it was built>
```

**After a restore** every share is off, also one that was on in the backup, because somebody may have stopped it since.
The command says "Remap sharing is off after a restore. Share again if you want to." Tell the people who shared: only they can turn it
on again, and their friends wait again.

## Pause or resume held review (D-557)

On the service host, run the appropriate command as the service user.

```sh
sudo -u chorus /opt/chorus/app/chorus-server --config /etc/chorus/chorus.toml held pause
sudo -u chorus /opt/chorus/app/chorus-server --config /etc/chorus/chorus.toml held resume
```

The command prints the database path after committing. A push already writing can finish first.
No restart is needed. Either command can be repeated, including while the service is stopped.
A backup carries the setting it captured. After a restore, check before reopening the service with
`sudo -u chorus /opt/chorus/app/chorus-server --config /etc/chorus/chorus.toml check`.
The startup log warns when paused. Admin health reports `held_paused`.

New decisions, placements and deletions wait on devices. Ordinary switches, remaps, evidence,
notifications, backups and cleanup of recorded deletions continue. Devices retry automatically,
including confirmed deletions that still qualify. Resuming does not enable held review on a build
that has it off.
