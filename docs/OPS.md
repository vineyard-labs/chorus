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
chorus-server restore --from <snapshot> --into <new dir>   # verifies, bumps epoch (SYNC.md §7.3)
chorus-server rebuild [--in-place]      # rebuild all projections from the op log, server stopped: built in a
                                        # fresh file (no journal), checked, swapped in (R19); --in-place: the old way
                                        # Both keep legacy post history the log can't rebuild, and refuse (changing
                                        # nothing) if a post with such history has no post.create left in the log (D-107)
chorus-server export --account <id> --kind full|csv|sqlite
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
chorus-server reconcile-status          # after a restore: is the restore window open, which devices are back
chorus-server reconcile-close           # close it once they all are (it closes by itself 7 days after)
                                        # (both also in the web app: Your data → Server health, admins)
chorus-server migrate                   # run pending schema migrations (also automatic on serve)
```

## 5. Backups (D-043)

Four questions a local backup answers, kept apart (round 5, D-466):

1. **What may be deleted from the pool** and **does this snapshot count** are different questions.
   The keep set is built from *every published snapshot directory* - checked, unchecked, an older
   build's, and one whose check failed alike: a pool file any of them names is kept.
   `pool_references` fails closed on directory-read errors, oversized manifests, manifest I/O errors
   (other than `NotFound` on an unmarked directory), or *any* manifest error when `verified.json`
   is present (only an unmarked directory whose `manifest.json` is absent or truncated/unparseable
   JSON is skipped as an incomplete older write under a published name). A retirement recovery
   entry blocks rotation and pool cleanup before any attachment or repair sibling is removed or
   its purge debt is acknowledged. This also applies to the old unfinished namespace, where a
   complete, torn or missing manifest cannot prove whether a copy was ever published.
   The `verified.json` marker answers the second
   question (eligibility). Health, scheduling and retention read snapshots belonging to the live
   installation and history branch. If the live lineage cannot be established, none qualify.
   `pool_references` builds the keep set for purge and rotation. Only rotation deletes a published
   snapshot, after `may_delete` establishes that a retained keeper on the same installation and
   branch supersedes it and passes the restore check again.
   For strictly newer data, rotation compares the purge generation and last op in the log, as well
   as the snapshot name. Equal counters require a strictly later capture in the same pool and
   capture epoch and a keeper that lists every attachment the older copy lists. Copies named with
   the same clock second are retained until a keeper from a different second can replace them.
   A restore starts a new history branch. Copies taken before a restore, backups from other
   installations and backups whose installation cannot be identified stay on disk.
   The health field `backups_before_restore` counts snapshots on this installation's other branches.
   To remove one, delete its `chorus-<stamp>-<rand>/` directory from the backup directory; the next
   rotation reclaims the pool files only it named. `.chorus-restores` in the backup directory lists
   every restore made from it (when, the new branch, the branch it came from, the snapshot: ids and
   times only), and a snapshot's `manifest.json` names its `branch_id`, so you can tell which copies
   came before which restore. Before the answer the keeper must pass `check_restorable` (at most
   once per rotation) and still be a complete, verified snapshot.
2. **Owed pool work is its own append-only durable queue**: one `server_meta` row
   `purge_pool_owed:<hash>` per owed hash (round 6), never part of a purge record a later purge
   replaces. A purge adds the copies it may owe in its commit transaction, and finishing a record
   from an older build adds that record's rows too. A new purge never overwrites or clears a row.
   A retry takes the pool's exclusive claim and builds one keep set for up to 256 hashes.
   It preserves a canonical attachment named by any complete snapshot, removes unreferenced
   canonical copies and stranded siblings, and checks directory durability before acknowledging
   the cleanup. A busy pool, a recovery entry, a traversal or unlink error, or failed directory sync keeps the debt
   queued, including when an earlier retry already made the file disappear. The purge's live
   file phase can also settle a hash whose live bytes are still used.
   On Windows the service retries and can remove the files, but leaves the cleanup queued.
   The available unprivileged Windows operations do not establish that the backup volume's
   directory updates are durable before SQLite commits a queue change on another volume.
   Every start and purge pass that uses the selected pool attempts one batch. The nightly loop continues every minute
   for up to ten seconds. A round-5 JSON list under `purge_pool_owed` is converted to rows.
   The configured path and its resolved path identify an enrolled pool with `.chorus-pool-id`.
   An absent, unreadable, empty replacement, or differently marked root leaves debt queued.
   Restore the original volume at the configured path and retry. An empty, readable and unbound
   directory can settle debt only when the installation has tracked destinations since creation.
3. **A marker certifies exactly the manifest bytes the restore check read.** `check_restorable`'s
   staged path hands the digest of the bytes it parsed to the one marker writer, which refuses if
   `manifest.json` on disk is no longer those bytes; the answer is never taken from a manifest
   re-read after the check.
4. **One source scan guards both rules.** It rejects any production function outside the allowed
   `(file, function)` pairs that writes the marker's file name (the constant, `verified.json` or the
   part-file spelling) or calls a restore-verification primitive (`verify_rebuild`,
   `compare_rebuild`, `check_inventory`, `copy_hashed`, `PRAGMA integrity_check`, migrating a
   snapshot copy), with no other condition.

- Nightly at `backup.time`: a snapshot directory `backups/chorus-<stamp>-<rand>/` with
  `chorus.db` (`VACUUM INTO`: rows and none of the source's free pages or WAL, D-457) and
  `manifest.json` (database sha256, blob list); blobs are immutable and copied once into
  `backups/blobs/` (D-064). A purge that commits while a snapshot is being taken bumps
  `purge_generation`; the copy carries the value it was taken at, so the backup notices it is
  stale and takes the snapshot once more instead of publishing one that keeps what the purge
  erased. `chorus-server restore --from <snapshot> --into <new dir>` verifies checksums, integrity
  and a projection rebuild, then bumps the epoch and starts a new history branch (rule 1). It never unpacks into the directory it was run
  from: `--into` is a new, named destination whose parent must exist and be trusted, and if the
  staging directory cannot be created there the command stops with nothing written.
- A snapshot is built under `backups/.unfinished-writer-chorus-<stamp>-<rand>/` and renamed to
  `chorus-<stamp>-<rand>/` with one rename only once it is complete, current and synced. What an
  interrupted run leaves under the unfinished name is never listed, never counts as tonight's
  backup and never takes a place in rotation. A backup removes a marked writer stage after a day
  once no run holds it, and the purge command counts it among the copies that predate a purge.
  The older `.unfinished-chorus-<stamp>-<rand>/` name was shared with retirement. Its run marker
  establishes neither origin nor deletion authority, so an entry under that name stays for
  recovery. A directory an older build left under a final
  name with a half-written manifest is not a snapshot either: it counts for nothing and the nightly
  step only logs how many there are - nothing is deleted on the strength of a name.
- Before the rename, the snapshot must pass the restore's own check, with no exception for an older
  schema: `check_restorable` runs restore's own staged path - a manifest within its bounds
  (64 MiB, 500,000 attachments) that lists exactly the attachments the copied database marks
  complete, the database checksum, every attachment's bytes, SQLite's integrity, the migration of its
  copy and the projection rebuild - so a copy an unmigrated database produces is checked exactly as a
  restore would take it. A snapshot the restore would refuse is not kept, the night records
  `local nightly backup failed`, and rotation does not run, so the last good snapshot stays. (An
  installation that outgrows the bound gets that alarm every night: raise the bound in the writer and
  the reader together.) A manual `backup` refuses a database this build has not migrated with one
  message - start the server once, then back up - because the server migrates at start.
- **A backup counts once it has been restore-checked.** A passing check leaves `verified.json` inside
  the snapshot: a digest of the exact `manifest.json` it accepted, and nothing else. `verified.json`
  records the **last successful restore check until damage is observed**: "Last backup" in
  Settings → Data and in `/admin/health`, the nightly's "already taken today", and rotation's
  retention counts read `verified.json` for the live installation and history branch. They
  do not reread pooled files every time. Whenever `check_restorable` or a `restore` on a writable snapshot detects data or
  database damage while the manifest stays intact, it clears `verified.json` so a damaged snapshot
  whose marker was cleared (or a pre-restore copy on another branch) never satisfies today's nightly
  check, appears as "Last backup", or lets an older copy be deleted. A snapshot published before the marker existed (an upgrade)
  is checked once by the next rotation, which writes it: an upgrade neither hides a good old backup
  nor deletes one. The marker does not protect bytes: the pool's keep set is every complete
  snapshot's manifest, marked or not (rule 1 above). The nightly and `chorus-server backup` always
  take a copy, even when nothing changed since the last one (D-484): an idle server is bounded by
  rotation below, not by a skip.
- An unused backup directory can be created or adopted when the installation can establish
  that it has never used the destination. To enroll a deliberate new destination on an upgraded
  installation, use `backup --to <new dir>` while the old configured path is still in place.
  A directory that already holds backup files needs the Chorus marker. If an upgrade first saw
  the old volume missing, or an older build recorded only that the path had been used, adoption
  also requires a snapshot or rollback copy identifying the live installation. An
  ambiguous or substituted volume is refused before creating a marker or publishing a snapshot.
  Preserve and remount the original pool and keep `.chorus-pool-id` with its backups.
  A directory holding unrelated files, or only backup-like names without a marker, is left alone.
  On Unix trusted ancestors limit who can replace the directory. On Windows Chorus holds the
  canonical directory and its ancestors open against renames during backup or migration.
- **Switching pools (D-496).** Leave `backup.dir` pointing at the old pool until its pending purge
  work is finished and `purge.pool_owed` in `/admin/health` is zero. If you change it early, the
  server, `backup` and `purge` refuse and name the old path. Remount the original volume if needed,
  point `backup.dir` back at it, then start the service to retry cleanup. Switch once the queue has
  cleared. If Windows cannot confirm its directory flush, leave the old pool configured until the
  durability issue is resolved. Changing the setting selects where future backups go. Keep the
  previous pool with its snapshots and identity marker.
- Snapshot directories, the shared `backups/blobs/` pool and the pre-migration copies are
  owner-only (0700/0600, or a protected owner-only ACL on Windows). The next backup tightens an
  older pool's permissions. On Unix the snapshot's directory entries are synced before success.
  Snapshots made before 2026-11-22 keep the permissions they were made with: `chmod 700` each old
  `chorus-*` directory once (or the backups directory itself) if other accounts can traverse its
  parent. Restore staging is owner-only too. On Unix restore syncs the published tree and its
  parent directory before reporting success.
- Rotation per `keep_*`. One rotation at a time: it holds the pool's exclusive claim from before it
  chooses anything until after its reclaim, so a second rotation (the CLI's `backup` beside the
  nightly one), a run copying into the pool or a purge's pool step cannot interleave with it. A pool
  still busy after a short wait means this pass deletes nothing. A doomed copy moves to
  `.retiring-chorus-<stamp>-<rand>/` before retirement unlinks any of its contents. Rotation
  checks the moved directory's identity and the keeper again before it deletes. A retirement
  interrupted after the move leaves a recovery entry. Purge reports it among the copies that
  predate the purge. A later writer can publish a backup, while rotation and pool cleanup stay
  blocked. The sweep leaves recovery entries and their pooled bytes in place. Recovery after
  restart needs inspection of the surviving directories and pool evidence. Automatic recovery
  would require durable move intent and separate deletion authorization, with keeper and
  directory identities verified before any retry.
  Only plain directories count as snapshots: a symlink or junction named
  like one is ignored, never followed. Only a snapshot with the marker above takes a retention slot:
  one a restore would refuse is never counted, reported or deleted, and never lets an older copy go.
  Rotation reads the snapshot and its attachments from the pool it locked. Before deleting
  anything, it runs the restore's checks on the keeper it will cite for the deletion. SQLite
  uses an owner-only working copy in the server's data directory
  (`chorus-rotation-<id>/`). Rotation stages one snapshot database at a time there and reads
  the attachments from the locked pool to check their bytes. A later rotation sweeps a scratch
  directory an interrupted rotation left once it is a day old. On Unix the snapshot writer
  and pre-migration capture also use private `chorus-rotation-<id>/` work in the data directory.
  That directory must be outside the backup pool and must be trusted before a backup or the
  backup that precedes a migration can run. The data directory and its ancestors must be owned
  by the service user or root. Group and other users must lack write access, except on sticky
  ancestors such as `/tmp`. Restore and the Windows writer's check use `chorus-restore-<id>/`.
  When a snapshot fails data verification while its
  `manifest.json` stays intact (database checksum mismatch, missing or changed pool blob,
  attachment inventory mismatch, `integrity_check` failure, or SQLite corruption),
  `check_restorable` (and `restore` on a writable snapshot) clears `verified.json` so the damaged copy can no longer count in health,
  scheduling, or rotation. By contrast, manifest-level defects (`NotFound`, invalid JSON, oversized
  manifest — where the marker digest already rejects the snapshot) and post-checksum infrastructure
  or resource failures (disk full, I/O error, `CANTOPEN`/`BUSY`/`NOMEM`, failed rebuild staging or
  sync) leave `verified.json` intact so transient outages do not un-verify good snapshots and
  `pool_references` continues failing closed on the marked directory. A copy a restore would refuse never displaces the last restorable one, a
  doomed copy with no passing newer keeper stays. The pool's capture lock serializes allocation
  of an ordinal and the SQLite capture. A checksummed state file and per-snapshot receipts let
  the allocator detect missing, damaged or rolled-back state. Recovery starts a new epoch above
  the highest witnessed ordinal. Legacy manifests and different epochs cannot establish equal-counter
  deletion. Wall time still supplies names, retention buckets and diagnostics. Within a comparable
  epoch, a clock setback does not reverse capture priority.
  Published snapshots share attachments. A missing or changed pool file can affect several copies,
  even though a failed restore invalidates only the checked snapshot's marker. Check other copies
  that use the pool before relying on their markers.
  Before writing a pooled attachment Chorus arms deferred cleanup in that root. A revisit to an
  alternate destination with `backup --to` retries its cleanup, including work interrupted before
  a snapshot was published. The configured pool also reclaims orphaned files during rotation.
  A verified sibling can atomically replace a corrupt regular canonical file. During cleanup,
  Chorus recovers a referenced hash from a matching legacy sibling when the canonical hash is
  missing or damaged. It preserves the siblings if it cannot verify a replacement.
  If a marked snapshot has a missing or unreadable manifest, pool cleanup is blocked. Keep that
  snapshot and its pool while you recover the manifest or establish a verified replacement that
  preserves the data and attachments you need. Confirm that replacement before removing the
  damaged directory. A restore check interrupted by a crash can be swept after a day.
  **Pre-migration snapshots** (`pre-migrate-<ms>.db`, taken before every migration) are kept
  two-deep per installation once a snapshot on the current schema exists. Unknown and foreign
  rollback copies are kept. The files are staged under `.unfinished-pre-migrate-<ms>.db` and
  renamed once whole. Rotation can remove an old staging image only if it identifies this
  installation. A purge leaves rollback images intact and reports how many snapshots, rollback
  copies, staged copies and leftover restore checks predate it.
- A recovery entry fences pool cleanup, not the night's backup: the nightly still publishes that
  night's copy, still rotates the pre-migration databases (they never touch the pool), and the
  `/admin/health` last error names the entries that block rotation instead of reporting a failed
  backup. **Do not downgrade, or run an older `chorus-server` CLI beside the service, while one
  exists**: an older build does not recognise `.retiring-*`, so its pool cleanup can unlink bytes
  the parked copy still needs (and its age sweep can remove a legacy `.unfinished-chorus-*` stage).
  Versioned pool enrollment will fix this properly; until then, check and recover the entry with
  this build before changing versions.
- Before every migration: automatic backup, refuse to migrate if it fails. A database migrated by
  another build (its `last_migration` name is not one of this binary's) is refused rather than
  silently skipped; the error says "a different build" and never the stored name, and a database
  that cannot be opened never names the configured path (fixed categories - the path is not for a
  log or a service's stderr).
- `GET /admin/health` and Settings → Data show "Last backup: 04:00 today · 212 MB", the copies from
  before a restore that rotation keeps (rule 1; one line, only when there are any), and the purge
  state (`purge.scrub_pending`, what work remains, the last failure). "Last backup" names only the
  newest verified snapshot on the **live database's branch** (whose `verified.json` stays intact
  after restore-verification): an unverified snapshot, one damaged in place whose marker was
  cleared, or a pre-restore copy on another branch is never shown as "Last backup".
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
- Android releases: signed APK built locally (`scripts/android-release.ps1`); served for friends
  at `https://chorus.vayne.garden/download/android` with an in-app "Update available" check
  (compares `/api/v1/server` → `android_latest`), silent OTA where Android allows it
  (CLIENTS.md §5a). `scripts/android-release.ps1` also copies the APK to
  `~/selfhost/chorus/app/releases/` and bumps `android_latest`. Obtainium-compatible.
- Service install: the owner runs `install.ps1` as admin (agents never install services).

## 7. Observability

- Structured logs (JSON lines) in `logs/`, rolled daily, 14 days.
- `GET /admin/health`: DB/WAL size, op count (maintained on every insert, not counted per request),
  connected devices, pending notifications, suspended accounts, ntfy reachability, last backup,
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
- **Updates**: rerun `install.sh` from a newer bundle; it swaps `app/` and restarts. No binary
  watcher (`CHORUS_RESTART_ON_CHANGE` is a Windows deploy trick). The server stops cleanly on SIGTERM.
- **Moving data**: `install.sh --import [--replace-data]` goes through `chorus-server restore`
  (checksums, integrity, projection rebuild, epoch bump), so devices re-send anything newer.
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
