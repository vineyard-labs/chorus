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

# Offsite encrypted backups (D-165; §5 has the setup): off unless endpoint, bucket and recipient
# are all set. The secret never lives here: see credentials_file or the environment variables.
# [offsite]
# endpoint = "https://s3.example.net"
# bucket = "chorus-backups"
# region = "us-east-1"
# prefix = "chorus"
# path_style = true
# recipient = "age1…"
# credentials_file = "/etc/chorus/s3-credentials"
# part_bytes = 8388608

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
chorus-server offsite keygen --out <file>                 # ON YOUR PC, never the server: make the age
                                                          # identity; prints only the public half
chorus-server offsite receipts                            # ON THE SERVER: one `--object … --bytes … --sha256 …`
                                                          # line per upload, newest first (D-425)
chorus-server offsite check --identity <file> --work <dir> <receipt flags>
                                                          # ON YOUR PC, monthly: download, verify against the
                                                          # receipt, decrypt, run restore's checks; publishes nothing
chorus-server offsite restore --identity <file> --into <new data dir> <receipt flags>
                                                          # ON YOUR PC: the same, then `restore` publishes it
chorus-server offsite list                                # what storage holds
chorus-server rebuild [--in-place]      # rebuild all projections from the op log, server stopped: built in a
                                        # fresh file (no journal), checked, swapped in (R19); --in-place: the old way
                                        # Both keep legacy post history the log can't rebuild, and refuse (changing
                                        # nothing) if a post with such history has no post.create left in the log (D-107)
chorus-server export --account <id> --kind full|csv|sqlite
chorus-server import-account --from <bundle.zip> [--handle NEW] [--check]   # one account from another
                                        # server's export bundle, server stopped (R27): ids, authors,
                                        # times and files kept; any clash or damage refuses it all;
                                        # prints a one-time device invite. --check: report only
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
                                        # which the server creates (0664, owned by the service), and
                                        # the CLI refuses while a server holds data/.server.lock
                                        # unless --online. Run every
                                        # CLI subcommand on a service host as `sudo -u chorus
                                        # chorus-server ...` so files it creates stay the service's.
                                        # What stays: devices, old backups and offsite objects keep
                                        # copies - devices that synced keep their own, backup and
                                        # pre-migration snapshots taken before the purge keep one
                                        # until rotation removes them (the command lists how many),
                                        # and every offsite object uploaded before the purge keeps
                                        # one until the bucket's lifecycle rule expires it. A purge
                                        # that must reach the offsite ones needs the bucket's objects
                                        # older than the purge deleted by hand: the server never
                                        # deletes from the bucket (D-425). Quotes and forwards of a
                                        # purged message are other people's own messages (D-460);
                                        # the webhook retry queue and socket buffers hold a copy for
                                        # up to about 14 h; and a follower's front history about a
                                        # purged member/state/front op goes (D-461).
chorus-server seed --to <new dir>       # test data for the SPEC §9 budgets
chorus-server reconcile-status          # after a restore: is the restore window open, which devices are back
chorus-server reconcile-close           # close it once they all are (it closes by itself 7 days after)
                                        # (both also in the web app: Your data → Server health, admins)
chorus-server migrate                   # run pending schema migrations (also automatic on serve)
```

## 5. Backups (D-043)

- Nightly at `backup.time`: a snapshot directory `backups/chorus-<stamp>-<rand>/` with
  `chorus.db` (`VACUUM INTO`: rows and none of the source's free pages or WAL, D-457) and
  `manifest.json` (database sha256, blob list); blobs are immutable and copied once into
  `backups/blobs/` (D-064). A purge that commits while a snapshot is being taken bumps
  `purge_generation`; the copy carries the value it was taken at, so the backup notices it is
  stale and takes the snapshot once more instead of publishing one that keeps what the purge
  erased. `chorus-server restore --from <snapshot> --into <new dir>` verifies checksums, integrity
  and a projection rebuild, then bumps the epoch.
- A snapshot is built under `backups/.unfinished-chorus-<stamp>-<rand>/` and renamed to
  `chorus-<stamp>-<rand>/` with one rename only once it is complete, current and synced. What an
  interrupted run leaves under the unfinished name is never listed, never counts as tonight's
  backup and never takes a place in rotation; the next backup removes it once it is a day old, and
  the purge command counts it among the copies that predate a purge.
- Before the rename, the snapshot must pass the restore's own reader: a manifest within its bounds
  (64 MiB, 500,000 attachments) that lists exactly the attachments the copied database marks
  complete. A snapshot the restore would refuse is not kept, the night records
  `local nightly backup failed`, and rotation does not run, so the last good snapshot stays. (An
  installation that outgrows the bound gets that alarm every night: raise the bound in the writer
  and the reader together.)
- Chorus takes over a backup directory (`backup.dir`, or `backup --to <dir>`) only when it is new,
  empty, already marked with `.chorus-backups`, or holds nothing but what Chorus makes there (an
  older build's snapshots, pool and pre-migration copies); it then writes the marker and makes the
  directory owner-only. A directory holding anything else (a shared project folder) is refused
  with its permissions and ACL untouched: name an empty or new directory instead.
  The backup and the pre-migration copy take the restore's protections on that directory: on Unix
  a backup directory under an ancestor another account could replace (writable by others and not
  sticky) is refused before anything is created; on Windows the directory and its ancestors are
  held open against renames while the snapshot or the copy is written.
- Snapshot directories, the shared `backups/blobs/` pool and the pre-migration copies are
  owner-only (0700/0600, or a protected owner-only ACL on Windows; an older pool is tightened on
  the next backup), and a snapshot is reported only once its directory entries are synced.
  Snapshots made before 2026-11-22 keep the permissions they were made with: `chmod 700` each old
  `chorus-*` directory once (or the backups directory itself) if other accounts can traverse its
  parent. The restore stages owner-only too and reports success only after the published tree and
  its parent directory are synced.
- Rotation per `keep_*`. Only plain directories count as snapshots: a symlink or junction named
  like one is ignored, never followed. **Pre-migration snapshots** (`pre-migrate-<ms>.db`, taken
  before every migration) are kept two-deep once a nightly snapshot on the current schema exists:
  they are a rollback aid, not an archive. A purge never writes them, so a snapshot taken before it
  keeps a copy of its target until rotation removes it; the purge command says how many predate it.
- Before every migration: automatic backup, refuse to migrate if it fails. A database migrated by
  another build (its `last_migration` name is not one of this binary's) is refused rather than
  silently skipped.
- `GET /admin/health` and Settings → Data show "Last backup: 04:00 today · 212 MB", and the purge
  state (`purge.scrub_pending`, what work remains, the last failure).
- Phone replica: the owner's Android holds the full account scope; after a restore, it
  reconciles anything newer than the backup (SYNC.md §7.3). While the restore window is open, an
  admin's *Your data* page shows "Restore in progress — N of M devices back" with a Close button
  (`GET /admin/health` → `restore_window`, `POST /admin/reconcile/close`); close it once every
  device that matters is back.
- Export on demand from any client (DATA_MODEL.md §7).

### Offsite encrypted backups (D-165, D-425)

**Threat model (D-424).** In scope: a hostile or broken storage provider (any response, body,
listing, redirect, size or timing), leaked or misconfigured credentials,
corrupted/oversized/truncated/forged data, crashes and power loss at any step, operator mistakes
(wrong or existing destination, re-running a command, odd but valid paths, malformed config), and
other OS users on the same machine (file permissions). Out of scope: a hostile process running as
the same OS user as the server or the operator (it can already read the data and keys directly).

**The design in one paragraph (D-425).** An offsite backup is the ordinary local snapshot above,
written as one tar (`snapshot/manifest.json`, `snapshot/chorus.db` and the blobs that manifest
lists), encrypted with `age` to the owner's offline key and uploaded as **one object** per attempt:
`<prefix>/<server id>/<UTC date>-<backup id>-<attempt>.age`. Nothing else goes to storage (no
sidecar, no index). For each upload the server records a **receipt** (object key, ciphertext bytes,
SHA-256) in its own database before it counts the night as a success. Checking or restoring takes
a receipt: the object is downloaded into an owner-only scratch directory, never past the receipt's
byte count, and its size and digest must equal the receipt before anything is decrypted. The
decrypted snapshot then goes to the ordinary `chorus-server restore` path, which does all the
verification and the publication (the check runs the same verification and publishes nothing).
The server holds only the public half of the key, so the check and the restore run where the key
is: on the owner's PC. The server **never deletes** anything offsite: retention is the bucket's
lifecycle rule.

**A purge does not reach the offsite copies.** A `chorus-server purge` rewrites the live database
and empties the local copies it can, but devices that synced, backups taken before it and **every
offsite object uploaded before it** keep a copy until their own rotation or the bucket's lifecycle
rule removes them, and an `offsite restore` of an old object brings the purged text back (`offsite
objects` in `data_locations::FILES`). A purge that must reach the offsite copies needs the bucket's
objects older than the purge deleted by hand, once the purge has finished; the server never deletes
from the bucket (D-425), and the purge command reminds you when offsite is configured. No object of
a snapshot taken before a purge can appear after it: right before an upload completes its object,
it checks in one transaction that no purge has committed since its snapshot was taken (otherwise it
aborts the upload, records a failed night, and the next night uploads a newer snapshot) and records
that it is publishing; a purge refuses while that record is fresh ("an offsite backup is being
published right now"; run it again a few minutes later, nothing was changed). So every offsite copy
of what a purge erased completed before the purge did, and "delete the objects older than the
purge" covers all of them. Unfinished multipart parts of an abandoned upload are aborted, and the
bucket's `AbortIncompleteMultipartUpload` rule removes any a crash left.

**Owner setup, once.**

1. On your own PC (never on the server): `chorus-server offsite keygen --out offsite.key`. It
   writes the private key (owner-only, refuses to overwrite) and prints the public half. Keep the
   file safe and backed up in two places; without it no offsite backup can be read, and nobody can
   recover it. `offsite.recipient` goes in `chorus.toml`.
2. Make a bucket, and credentials with only object read/write/list on that bucket where the
   provider allows (no bucket deletion, no policy changes).
3. Set the bucket's lifecycle rule for retention (e.g. expire objects after 90 or 365 days) **and**
   an `AbortIncompleteMultipartUpload` rule after one day: the server never deletes, so the expiry
   rule is the only retention there is, and the abort rule cleans up parts left by a crash or a
   failed completion. Keep objects at least a month longer than you leave between checks.
4. Put the credentials where the service can read them, not in `chorus.toml`: the environment
   variables `CHORUS_S3_ACCESS_KEY_ID` and `CHORUS_S3_SECRET_ACCESS_KEY` (and
   `CHORUS_S3_SESSION_TOKEN` for temporary credentials), or a file named by
   `offsite.credentials_file`: the access key id on the first line, the secret on the second, an
   optional session token on the third. On Linux the file must be owned by the service user and
   readable by nobody else: `chown chorus:chorus` and `chmod 0600` (a `root`-owned 0600 file is
   refused because the service, which runs as `chorus`, cannot read it; and a group- or
   other-readable mode is refused by name, never read). On Windows restrict its ACL to the service
   account. An environment variable that is set wins over the file. The owner's PC needs the same
   `[offsite]` section and read access to the bucket for `check` and `restore`.

```toml
[offsite]
endpoint = "https://s3.example.net"        # no bucket in it; https:// unless on this machine (D-464):
                                           # MinIO here: http://127.0.0.1:9000
bucket = "chorus-backups"
region = "us-east-1"                       # what the bucket was made in (SigV4 signs it)
prefix = "chorus"                          # objects: <prefix>/<server id>/<UTC date>-<backup id>-<attempt>.age
path_style = true                          # true for MinIO and most self-hosted gateways;
                                           # false for provider virtual-host style (bucket.endpoint)
recipient = "age1…"                        # from `offsite keygen`, on your PC
credentials_file = ""                      # or use the environment variables above
part_bytes = 8388608                       # 8 MiB parts; at least 5 MiB and a multiple of 64 KiB
```

All three of `endpoint`, `bucket` and `recipient` must be set; otherwise offsite is off and the
nightly job skips it quietly. `region` defaults to `us-east-1`, `path_style` to true, `part_bytes`
to 8 MiB. `part_bytes` is validated when the config is loaded: at least 5 MiB (a real provider's
minimum for every part but the last) and a multiple of 64 KiB (what keeps a part a whole number of
chunks). Every request is signed and may carry a session token, so the endpoint must be `https://`
unless it is a storage server on this machine (a loopback address or `localhost`, D-464): a remote
`http://` endpoint is refused at load and before any request. (`check_days` is gone with the server-side check, D-425; a config that still has it is
refused at load, so delete the line.) The prefix and bucket end up in every object key, every receipt and the
`offsite receipts` output, so a routing value that carries an age private key (`AGE-SECRET-KEY-1…`,
any case), one of the active credentials, or (in the prefix or bucket) an access key id or a long
run of mixed letters and digits is refused at load and again before any request, with a fixed
message that does not repeat it.

**What runs, and when.** After the nightly local snapshot has finished, is on disk and is closed
(once a day; a late start catches up), the snapshot is written as a `ustar` tar, encrypted with
`age` to the recipient and uploaded in parts as one stream. Each file is hashed as it is packed and
compared with the snapshot's own manifest, so a same-size change on disk after the snapshot was
made aborts the upload instead of becoming a backup. Nothing holds the whole backup: the uploader
keeps one part (8 MiB by default) plus at most one queued 64 KiB chunk, and no second copy is
written to disk; the manifest is held in memory at about 120 bytes per blob (12 MB at 100,000
blobs). Measured, with the default 8 MiB part, each memory test in a process of its own: the
200 MB test reads 39.1 MiB (about 8 MiB of it the in-process stand-in's buffered request body); the
100,000-blob test (about 51 MB of tar) reads about 50 MiB and allows 70 MiB. Control requests
(list, start, part, complete, abort) time out after 120 s. When the upload completes, its receipt is
written to `server_meta` in one synchronous transaction; only then does the night count as a
success. A failure never touches the local snapshot: the error is logged without secrets, the
failure time is recorded, and the next night tries again under a new key (a retry never replaces a
completed object, so a receipt you already hold stays valid). A file of 8 GiB or more (a large
database) is written with GNU tar's base-256 size, which GNU tar, bsdtar and Python's `tarfile`
read. One object holds at most 10,000 parts of `part_bytes` (about 80 GiB at the 8 MiB default and
cap): a snapshot that cannot fit fails before anything is sent and is recorded as a failed upload,
the same alarm as any other, so the local and offsite backups never drift apart unnoticed.

**What the night proves storage holds (D-459).** Two checks, both a listing of one exact key: no
download, no key, no new state.

- **Now (a):** right after the provider answers the completion, the server lists the object it just
  completed and requires its size to equal the ciphertext bytes it sent, *before* it writes the
  receipt. A provider that acknowledged a completion it did not store, or stored short, makes that
  night fail with no receipt. When the receipt list shows a gap, that is the first thing to suspect.
- **About 35 days old (b):** after a good night, the server lists the newest receipt at least about
  35 days old and records a failure if the object is missing or shorter than the receipt says. This
  is what catches a lifecycle rule set to a few days by mistake, or a leaked key that deleted the
  older objects: last night's object is always still there, so every monthly check would pass.
  `GET /admin/health` then says `"last_failure": "an older offsite copy is missing or short"`.
  Nothing is repaired or deleted: check a newer receipt, then fix the bucket's rule or credentials
  and keep a copy of the older objects you still need. A probe that could not get an answer at all
  (a network error, a 5xx, a credentials problem, or a listing with a record that has no valid key
or size) is not that alarm: it records
  `"checking an older offsite copy failed"` instead, and the object is probed again the next night.

**Reading the result.** `GET /admin/health` has an `offsite` object: whether it is configured, the
public recipient, `last_success_at` (the newest receipt's time), `last_upload` (its bytes and
SHA-256), `last_failure_at`, and `receipts_readable` (false when the stored receipts do not parse
or any one is not the shape this server writes: then no receipt field is shown, `offsite receipts`
fails with "the recorded offsite receipts are damaged" and prints no flags, and the next upload
fails rather than overwrite them). `/metrics` (admin, `[server] metrics = true`)
has `chorus_offsite_last_success_timestamp` and `chorus_offsite_last_failure_timestamp` (seconds
since the epoch; 0 = never). Both are read from the database the same way, so a restart does not
reset them. **Alert on the age of `last_success_at`, not on `last_failure_at`:** a failed attempt is
recorded, but a crash or a deploy restart during an upload is not (the next start sees today's
snapshot and skips the day), and it shows only as a success time that stops advancing. Neither
carries a credential or a routing value (endpoint, bucket, prefix, object key). The server log has
the reason for a failure.

**Receipts.** On the server, `chorus-server --config /etc/chorus/chorus.toml offsite receipts` (as the `chorus` user)
prints the recorded receipts, newest first, one line per upload, each exactly the flags the owner's
commands take:

```
--object chorus/<server id>/2026-11-22-1a2b3c4d-9f8e7d6c.age --bytes 52431872 --sha256 <64 hex>
```

The server keeps the last 400 (about a year). Receipts live in the database, so they are in every
later local snapshot too. Keep a copy of a few recent lines off the server (with the key is fine:
a receipt is not secret): if the server is lost, a receipt is what lets a restore prove the object
it downloads is the one this server uploaded.

**The owner's monthly check (a few minutes).** On your PC, with the key:

```
ssh root@ns2-up-net-nz sudo -u chorus /opt/chorus/app/chorus-server --config /etc/chorus/chorus.toml offsite receipts | head -1
chorus-server --config chorus.toml offsite check --identity offsite.key --work D:\chorus-check <paste the line>
```

Then check one old receipt as well, because the newest object is the one a too-short lifecycle rule
or a leaked key cannot have removed: the server's own nightly probe (D-459) does this, and your
monthly pass should prove it downloads and restores too. Take the 35th newest receipt (about a month
old) and paste it the same way; on Linux the receipts pipe is
`... offsite receipts | sed -n 35p`. A missing object there means the bucket's expiry rule is too
short; a failure after decryption means that older snapshot itself is broken, which is why the local
snapshots are kept.

`--work` is an existing directory with room for the backup twice; nothing is left in it. The check
downloads the object (only while it keeps making progress: at least 32 KiB in any 60 s window, and
no more than the receipt's bytes), compares its size and SHA-256 with the receipt, decrypts and
unpacks it, and runs every check `chorus-server restore` runs (manifest, database digest, every
blob's size and digest, the manifest against the database's complete blobs, `integrity_check`,
migration to this build's schema, and a rebuild compared with the snapshot's projections), on a
private staged copy it then removes. It prints `Verified: <object>` and the steps, or `FAILED` and
why, and exits non-zero on failure.

**A restore drill (do one after setup, then yearly).** Same receipt, into a new directory:

```
chorus-server --config chorus.toml offsite restore --identity offsite.key --into D:\chorus-drill\data <paste the line>
```

The result is a data directory exactly as `chorus-server restore` publishes it (epoch bumped,
restore window open): point a scratch `chorus.toml`'s `data_dir` at it and `serve` on another port
to look around, or `chorus-server --config <that> check`. Delete it afterwards. For a real
recovery, restore into the new server's data directory path (it must not exist yet), copy
`chorus.toml`, and start the service; devices reconcile as after any restore (SYNC.md §7.3).

**What the restore guarantees.** A destination that exists, appears during the restore, or has a
`..` component is refused before anything is downloaded; so is a receipt that is malformed. The
download and the unpacked tree live in an owner-only `chorus-offsite-<id>/` scratch directory
beside the destination (0700/0600, or a protected owner-only ACL on Windows), and the ordinary
restore stages its own owner-only `chorus-restore-<id>/` there too and publishes with one exclusive
move (Windows, Linux, macOS), syncing what it made first. Cleanup removes only entries the run can
still identify as its own. A wrong key, a changed object, an unlisted extra file in the archive, a
corrupt final `age` chunk, or any check the ordinary restore makes leaves the destination absent.
Choose a trusted destination parent: on Unix a group- or other-writable parent is refused; Windows
needs a volume with persistent ACLs. A run that is **interrupted** (Ctrl-C, a crash, power loss) is
the one case cleanup cannot cover: it can leave a `chorus-offsite-<id>/` (and possibly a
`chorus-restore-<id>/`) in the `--work` directory or beside the destination. They are owner-only
and hold the plaintext snapshot; the next check or restore in the same directory removes any that
is a day old (only directories named exactly like that), and you may delete them by hand sooner
once no run is going. Do not keep the work folder in a synced one if you would rather not have it
there at all. `deploy/linux/install.sh --import` works in `/opt/chorus/import-work/` (0700, the
`chorus` user): it is removed when the import ends, however it ends, and a leftover from a killed
run is removed at the installer's next start. Both are declared in `data_locations::FILES`
("recovery scratch", "installer import staging").

**Space needed.** The ciphertext and the unpacked tree are on the destination's volume together
while decrypting (the ciphertext is then removed), and the unpacked tree and the restore's staged
copy while restoring: allow about twice the backup.

**Without Chorus.** The decrypted tar is the whole database and every attachment in plaintext, so
work in a new owner-only directory from the start. On Linux or macOS:

```
umask 077
mkdir -m 700 chorus-recovery && cd chorus-recovery
age -d -i offsite.key -o set.tar <object>.age
tar -xf set.tar
```

On Windows, make the directory inside your own profile (`%USERPROFILE%`, which other accounts
cannot read) or restrict a new one first:
`mkdir C:\chorus-recovery && icacls C:\chorus-recovery /inheritance:r /grant:r "%USERNAME%:(OI)(CI)F"`.
Every file in the tar is mode 0600; it has no directory entries, so the directories follow the
umask. That gives `snapshot/` and `blobs/`; `chorus-server restore --from snapshot --into <new data
dir>` (with the `blobs/` beside `snapshot/`) applies it with every check. That path cannot compare
the object with a receipt, so compare `sha256sum <object>.age` with one yourself. Delete the whole
`chorus-recovery` directory (with `set.tar`) when you are done.

**When something fails.** A failed attempt shows in `last_failure_at` and the server log, and is
retried the next night; one bad night heals itself. (A crash or restart during the upload records
nothing: watch the age of `last_success_at`.) If uploads keep failing: check the credentials,
the clock (SigV4 refuses more than 15 minutes of skew) and the bucket's reachability. If the
monthly check fails: (1) "not the one the receipt names" means the object changed in the bucket:
treat that copy as untrusted, keep the local snapshots, and check an older receipt; (2) a missing
object usually means the lifecycle rule expired it: check a newer receipt and lengthen the rule;
(3) a failure after decryption is a broken snapshot: run `chorus-server check` on the server and
keep the local snapshots. The server never repairs or deletes an offsite object.

**First real run, what to check.** The tests use a stand-in in the test process, never a real
bucket. On the first real upload, check: the provider's URL style (`path_style`) and `region`; that
the credentials may `ListObjectsV2` under the prefix as well as read/write; that the part size the
provider allows is at least what `part_bytes` says (5 MiB minimum except the last part); that the
server's clock is within 15 minutes of real time; that the lifecycle rule aborts incomplete
multipart uploads after a day; and then do the restore drill above. Some gateways want
`UNSIGNED-PAYLOAD` for streamed bodies; this client hashes each part instead, which needs no
special permission.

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
