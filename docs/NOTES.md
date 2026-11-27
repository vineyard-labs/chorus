# Notes

Non-obvious findings: library traps, platform limits, reasons a design had to change. Grouped by
area; add new findings to the right section (one or two lines, date + agent if useful). Keep the
conclusion here and the investigation in the commit. The pre-2026-11-05 notes, with the full
perf and review write-ups, are in `git show a9c3c2e:docs/NOTES.md`.

## Disks (owner's PC)

- **C: is always nearly full** (~26 MB free on 2026-11-05). Build on F:: `CARGO_TARGET_DIR=F:\DunBuild\chorus-target`,
  `CHORUS_GRADLE_BUILD_DIR=F:\DunBuild\chorus-gradle`, `GRADLE_USER_HOME=F:\DunBuild\gradle`.
  `verify.py` defaults the Cargo target there; `deploy.ps1` uses `F:\DunBuild\chorus-target-deploy`.
  A `Chorus\target` on C: has filled the drive twice; delete it if it appears.
- `deploy.ps1 -AndroidOnly` (called by `deploy-linux.ps1 -Android`) copies the APK into
  `C:\Users\pcuser\selfhost\chorus\app\android`, so an Android deploy needs ~50 MB free on C:.
- F: fills too. Safe to delete: `F:\DunBuild\chorus-target\debug` (46 GB once), any `incremental`
  folder, `cargo clean --profile dev`. Not Chorus's, leave alone: `F:\DunBuild\target`.
  Keep usage down with `CARGO_INCREMENTAL=0` and `CARGO_PROFILE_DEV_DEBUG=line-tables-only`,
  `CARGO_PROFILE_TEST_DEBUG=line-tables-only` (full debug info hit LNK1318 PDB errors).
- **Check F: before trusting a failed build** (2026-11-18: 20 MB free). A full F: does not fail like
  a full disk: `rustc` died with `0xc0000409` (`STATUS_STACK_BUFFER_OVERRUN`) compiling an unrelated
  test, the next run read the truncated rlib back as `invalid metadata`/E0786 plus hundreds of
  nonsense type errors, and the run after that failed to link (`LNK1180 insufficient disk space`,
  `LNK1318 PDB`). Deleting `chorus-target-handles` artifacts older than a day freed 5.7 GB and the
  same tree then passed untouched. `(Get-PSDrive F).Free` first, then read the error.
- The ignored 1M-op perf tests need ~5 GB: set `CHORUS_PERF_DIR` to a roomy drive (a failed run
  leaves its copy in the temp folder otherwise).

## Build environment (owner's PC)

- A fresh shell has no MSVC environment: `aws-lc-sys` fails on `windows.h` / `kernel32.lib`.
  Dot-source `F:\DunBuild\chorus-env.ps1` (process-only LIB/INCLUDE for Windows SDK 10.0.22000.0
  and MSVC 14.51.36231, plus the F: target dirs).
- `pwsh -File F:\DunBuild\chorus-verify.ps1 [args]` = env + `scripts/build-web-core.ps1` +
  `verify.py --quick --offline [args]`, logged to `F:\DunBuild\chorus-verify.log`
  (`CHORUS_TREE=<worktree>` to run elsewhere). It always adds `--quick`; for the full pre-deploy
  gate source `chorus-env.ps1` and run `python scripts/verify.py --android --offline` yourself.
- Running `gradlew` by hand (e.g. `:app:compileDebugKotlin --offline`, ~20 s warm): `chorus-env.ps1` doesn't set
  `GRADLE_USER_HOME`; without `F:\DunBuild\gradle` an offline build fails with "Plugin com.android.application
  was not found" (verify.py sets it). Set it and `JAVA_HOME` to the JBR first (UI21, 2026-11-08).
- `JAVA_HOME` may point at Java 8: Gradle needs Android Studio's JBR
  (`C:\Program Files\Android\Android Studio\jbr`; `verify.py` sets it).
- `android/local.properties` needs the escaped drive colon for lint:
  `sdk.dir=C\:/Users/pcuser/AppData/Local/Android/Sdk`.
- dl.google.com is sometimes unreachable: run Gradle `--offline` (Google artifacts must be
  cached). `settings.gradle.kts` limits `google()` to androidx/com.android/com.google groups, so
  Maven Central libraries still resolve online. No new Android dependencies without a reason.
- A Gradle daemon inherits the shell's output handles: piping `gradlew` or wrapping it in a
  backgrounded `pwsh -File` can hold the shell open long after the build. Redirect to a file or
  end with `gradlew --stop`. `--parallel` gains nothing here; measure with a warm daemon.
- Agents must not install services or change system settings. The PC's own Chorus/ChorusHome
  services are Manual + stopped since 2026-10-31 (the server runs on ns2). Some agent harnesses
  refuse emulator launches or server restarts as "blocked by policy": don't retry or bypass,
  record it and move on.

## Windows and shell traps

- In PowerShell, bare `bash` is WSL and can't see the Windows build. Use
  `C:/Program Files/Git/bin/bash.exe` for Git Bash scripts (e2e, `F:/DunBuild/chorus-commit.sh`).
- Git Bash: set `MSYS_NO_PATHCONV=1` for `adb shell` device paths; heredocs mangle backslashes —
  edit Rust source with the editor tool, not sed/python.
- Run the deploy scripts from PowerShell. `pack-linux.ps1` calls `tar.exe` expecting Windows'
  bsdtar; a deploy where GNU tar answered failed packing (2026-11-03).
- Python helper scripts: Windows paths in ordinary string literals turn `\a \b \r \0` into
  control bytes (this corrupted `deploy.ps1` once). Use raw strings.
- Python `open(p, 'w')` on Windows writes CRLF. Git stores LF (`.gitattributes`), but the working
  copy turns CRLF and every touched file shows as modified; pass `newline=''` (2026-11-07).
- Another worktree running the gate on the shared `F:\DunBuild\chorus-target` can replace
  `gate\chorus-server.exe` mid-run (a CLI test then saw the other tree's schema). Give a long-lived
  worktree its own `CARGO_TARGET_DIR` (2026-11-07, UI18 used `chorus-target-handles`).
- PowerShell: `$x = if (...) { @() } else { @('--release') }` unwraps to a string and `@x` splats
  characters; write `$x = @(if (...) { '--release' })`. Don't name a variable `$profile`.
- Windows locks a running exe/DLL (rename works, overwrite doesn't). Run test servers from a copy
  outside the target dir; `deploy.ps1` swaps the PC binary by rename (the server exits when its
  binary changes and NSSM restarts it).
- A test data directory must be deleted by a guard, not at the end of a test: an assertion panic
  skips the tail, and the gate then keeps a directory per failed run (the `paged-*` and
  `signed-out-pages-*` folders inside the cargo target dir were exactly that). `tests/common`
  `TestDir` and `app::TestDir` delete on drop and retry, because Windows refuses while the SQLite
  connection is open; a file-backed `tests/sync_e2e.rs` server aborts its router task when the
  `Server` is dropped, so the socket tasks end and the database closes before the directory goes
  (2026-11-17).
- Windows discards a response the client already received when the server closes with unread
  request body (RST). `drain.rs` reads leftovers after early answers (401/404/413/415/429): keep
  that layer outermost. Sync sockets send Close and drain before dropping for the same reason.
- No git identity is configured globally: commits use the owner identity through env vars
  (`GIT_AUTHOR_NAME="Vayne Altapascine"`, `GIT_AUTHOR_EMAIL=vaynealtapascine@proton.me`, same
  for committer), as `F:/DunBuild/chorus-commit.sh` does.

- Tool-written Kotlin can lose its escapes: a file arrived with real newlines inside `'
'` and `"
"` literals (UI21 wave 6). Check `git diff` for a quote closed on the next line before building; bash heredocs also eat backslashes, write patch scripts with the editor tool.
- The feed editor's live preview counts only our own posts (`FeedRules.matches`, Android); `feed_filter` is not in the FFI, and the grammar has no content-warning key, so F6.7's "Hide posts with content warnings" switch is not built (2026-11-09, UI21).

## Gate (`scripts/verify.py`)

- `--changed` (stages a change can affect, D-118) is enough to commit; `--quick` while iterating;
  a **full run with `--android` before any deploy**. The `gate` profile's first build takes ~8 min
  and 4 GB, then ~100 s after a server change.
- After a `chorus-core` change run `scripts/build-web-core.ps1` before web tests (they otherwise
  run the old wasm and fail new fixtures). After changing `chorus-ffi` exports run
  `scripts/build-android-core.ps1 -Debug`: the UniFFI Kotlin bindings and `.so` files are ignored
  build outputs; rebuild both ABIs and the bindings together (checksums change with any exported
  type). A fresh worktree needs generated bindings before JVM tests.
- Timing budgets in tests use SPEC §9's numbers on the reference machine (the owner's PC, through
  `verify.py`). `CHORUS_BUDGET_SCALE` widens them on slower hosts; CI sets 2 after a GitHub runner
  took 180 ms on the 150 ms 50k-search first screen (2026-11-07). A new timing assert should read it.
- Budgets checked by `verify.py`: the web JS that opens the app ≤ 300 KB gz (D-116; since D-156 the
  entry script and its static imports, not every chunk; over budget, move a screen into
  `web/src/lib/lazy-screens.ts`), wasm ≤ 500 KB gz (D-108). Notes or handoffs quoting 200 KB JS / 300 KB wasm predate those decisions.
- Several worktrees sharing `F:\DunBuild\chorus-target` can see each other's artifacts as fresh
  (clippy: `no profiles in the root` with the module present; CLI tests running another tree's
  `debug/chorus-server.exe`; `os error 32` on a test exe). `touch` the crate's `lib.rs`, serialize
  gates, or give the worktree its own `CARGO_TARGET_DIR` (OPS.md §8).
- Android JVM tests load the host `chorus-ffi` DLL through JNA; their Gradle tasks declare that
  DLL and `fixtures/` as inputs. Keep those inputs when moving build dirs, or Rust-only changes
  leave the tests `UP-TO-DATE`. App-module tests calling the real core need the plain JNA jar and
  `jna.library.path`.
- A web message-search timing test (16 ms) can fail under Gradle load; rerun before chasing it.
- `F:\DunBuild\chorus-gate.ps1` takes the machine-wide lock (`F:\DunBuild\revisit-scratch\gate.lock`)
  **itself** (create-new, 5 s retries, then a 25-minute stale timeout). Do not pre-create that file to
  "reserve" a slot: the script treats an existing lock as another lane's and waits out the whole
  timeout before deleting it, which looks exactly like a stuck gate (2026-11-20). Run the script and
  let it queue; for any other one-off heavy `cargo`, take the same lock the same way and remove it in
  `finally`. A `cargo fmt`/`cargo test` started outside the lock can hang on another gate's package
  cache lock - format with the toolchain's `rustfmt.exe` directly when that happens.

## Fixtures and the shared core

- `CHORUS_FIXTURES_BLESS=1 cargo test -p chorus-core --test fixtures` rewrites *every* fixture file
  (key order and spacing), not only the new ones: revert the others before committing (2026-11-09, UI21).
  Revert by directory: `git checkout -- fixtures/*.json` is a git glob that also reaches into
  `fixtures/<area>/` and silently undoes the blessed new ones.

- **When client code reads projection rows, build its test model from ops through `project`,
  never from hand-written rows.** 0.1.706 opened every chat as "Private chat" because the clients
  and the hand-written `ui_search*.json` fixtures used the server's SQL shape
  (`owner_account_id`, `space_member.is_present`) that the core projection never had.
- Cross-language JSON fixtures need JS-safe integers (`i64::MIN` breaks through
  `JSON.stringify`). Ordering positions decode as u64 and clamp to a u32 ceiling so wasm32 and
  native agree.
- Bump `PROJECTION_VERSION` when a projection's shape or behaviour changes (clients rebuild their
  cached UI snapshot from retained ops); the SQL front cache has its own version.
- `chorus-core` must stay pure. For new sorts/collections in core use `chorus_core::sort`
  (`by`, `by_key`, `map`, `set`): each std sort instantiation costs ~4 KB of wasm. Avoid serde
  internally tagged enums and `flatten` (use `tagged!`); with `#[serde(remote = "Self")]` call
  `<T as Deserialize>::deserialize`, not `T::deserialize`. `wasm-opt`, `opt-level = "s"` and fat
  LTO don't help gzip size. The core `editor` feature is enabled by `chorus-ffi` only.
- UniFFI: an error field named `message` clashes with `Throwable.message` (call it `reason`);
  `uniffi.toml` sets `disable_java_cleaner` for minSdk 29; `cargo ndk` needs `--lib`; the host
  bindgen must use the same profile as its DLL.
- Android, JBR and Node ship different Unicode case tables: fallback name ordering uses
  ASCII-only folding (D-091). Android's tables can also lag Rust's for new characters.
- **Open: `to_markup` cannot round-trip close-crossing entities** (found 2026-11-18 by
  `chorus-core --test text_props`, `serialize_then_parse_is_stable`, seed `cc 6c942cb9…`). Input
  `_~~_[_@kai_🌌](https://a.b)` parses to `text "~~@kai🌌"` with `Italic 0..6`, `TextLink(url) 2..8`
  and `Mention(kai) 2..6` — a link that *crosses* the italic's end. `to_markup` pops through the
  crossing link, closes and reopens it (`*\\~\\~[@kai](https://a.b)*[🌌](https://a.b)`), and the
  reparse cannot rejoin the two links: `TextLink 2..6` + `TextLink 6..8` instead of one `2..8`. The
  fix is a semantic choice (clip or extend one entity when the parser builds the set), not a
  serializer patch; the failing case is not pinned in `text_props.proptest-regressions` so it does
  not keep every lane's gate red. Whoever owns text markup: decide which entity wins, then pin it.

## Server and SQLite

- G2 module move (2026-11-15, gpt-6.1-sol): shared state remains in `app.rs`; HTTP/router,
  sync/ordered fan-out, and background jobs/lifecycle moved to `app/http.rs`, `app/sync.rs`,
  and `app/jobs.rs`. `api-check.py` and `tests/rest_fuzz.rs` read router source rather than
  compiling a router inventory, so their source paths moved too (assertions unchanged).
  The §Versions Server libs row in DECISIONS still points at `app.rs`; the G2 implementer was
  explicitly forbidden to edit that file. Its ordering reference should now be `app/sync.rs`.
- G2 `Db` (2026-11-15, gpt-6.1-sol): `db/pool.rs` owns one writer plus a condition-variable
  pool of actual `SQLITE_OPEN_READ_ONLY` connections, also `query_only=ON`. File-backed DBs
  must already use WAL. A reader lease begins a deferred read transaction and rolls it back
  before returning the connection, so permission checks and results share one snapshot;
  the next lease sees prior committed writes. Guards are !Send, like the old writer guard.
  Catch-up (including pulls), peer registration and fan-out still take the writer without a gap.
  G3's paged/snapshot catch-up was deliberately not started. Backups, exports' own snapshots
  and CLI connection opening remain unchanged.
- G3 review fixes (2026-11-15, gpt-6.1-sol): private-memory `Db::read` now uses
  `query_only=ON` and a deferred transaction on the serialized writer, undoing both on drop
  and promotion. It is a reader for auth decisions even though its wait/hold metrics still
  describe the physically held writer. This makes the ordinary in-memory HTTP suite fail on
  writes through a classified read, as file-backed production does.
- The whole `verify.py --changed=HEAD` gate passed with query-only memory readers; no
  additional misclassified read site was exposed beyond health. File-backed regressions cover
  both restore timestamp branches and invalid-token requests while the writer is held.
- All six G2 review findings held. `admin_health` now deliberately takes the writer: its
  restore-window snapshot can initialize a missing restore timestamp or persist expiry, and
  expiry must stay closed after a clock rollback. API tokens are checked on the snapshot before
  promotion and rechecked on the writer before recording use. Socket frame revocation checks,
  typing receive and disconnect use readers; `push` now rechecks revocation under its writer
  before starting the batch (there was no such check in ingest). The expiry-promotion regression
  gives the reader a live credential, waits for its lease to return, then expires it while the
  writer remains held, so a reader-side rejection cannot pass the test.
- G3a restore-flag validation follow-up (2026-11-15, gpt-6.1-sol): the additional finding held.
  `ingest::accept_op` now decides whether the restore window is open before choosing structural
  versus new-write validation. A `restore: true` flag outside the window no longer bypasses
  `validate_new`. Inside the bounded window, old confirmed history still uses the lenient shape
  check and retains its author/device/times, as SYNC §7.3 requires. Outside it, an unseen old-shape
  op that fails today's value rules gets `bad_request`, `retry:false`; an already-stored id remains
  idempotently acknowledged. Tests cover closed and expired windows, legitimate open-window
  history and a duplicate after closure. The final whole query-only gate passed without exposing
  another misclassified read site beyond health (not merely through its load tests).
- Pool cleanup no longer expects a live transaction: it rolls back only when needed, restores
  query-only state, and replaces an unrepairable connection. Even if reopening itself fails, an
  empty slot is returned and a waiter notified; acquisition retries that slot rather than losing
  capacity permanently. Cleanup does not panic during caller unwinding. Tests cover unwinding
  after an ended transaction, dirty idle snapshots, replacement slots, memory write refusal and
  promotion restoring the writer. Permanent file/open failures still fail acquisition, with
  capacity and notification preserved.
- Default `[server] db_readers = 2` (accepted 1..16). Every shared connection deliberately sets
  `cache_size=-2048` (2 MiB). Readers set `mmap_size=0`; their configured page-cache budget is
  **4 MiB by default, 32 MiB at the maximum**, plus the writer's 2 MiB. The writer retains its
  existing 256 MiB mmap setting. This is not a hard bound on total SQLite memory: connection
  structs, up to 256 cached statements each, SQL-dependent temp tables/results and application
  buffers are additional. No dependency was added. The full process peak is measured below.
- A GET is not necessarily a DB read. `auth::authenticate` refreshes session expiry and device
  last-seen once a minute; `api_data::principal` writes API-token `last_used_at` every use.
  Shared-state credential helpers first validate on a reader. When a refresh is due, they
  return the snapshot **before** waiting for the writer, revalidate on the writer (including
  revocation and expiry at the time the writer is acquired), then retain it for the rest of the
  handler. A regression expires a session while its refresh waits for the writer and requires
  a 401 after that wait. Tokens always promote. No reader
  writes are swallowed or deferred; auth errors and bookkeeping semantics are unchanged.
  Thus fresh-session REST reads bypass catch-up, but refresh/token requests can still wait.
  `push_vapid`/push preparation can create VAPID keys; blob GET/HEAD can call `recover_complete`
  to repair metadata after a crash: those intentionally remain writer sites.
- `fronts::current` can rebuild a stale named-front cache, including writes to derived tables.
  Nine HTTP front/search/feed/stream acquisitions that can call it intentionally use the writer,
  even on GET. The new file-backed HTTP regression also checks lazy repair of an invalid cache.
  Channel pages, follower views and profiles do not use that repair path and remain pooled reads.
- G2 acquisition audit: HTTP 45 read / 46 write; sync 0 / 6; jobs 1 / 3; blobs 0 / 3;
  Home 1 / 2 = **47 read / 60 write (107 total)**. The original 108 sites became 107 because
  session creation and its following admin-bit query now share one writer guard. HTTP reads
  may promote for the bookkeeping above. Push registration's preliminary auth check releases
  its reader before DNS/await and reauthenticates on the writer; export/report/download and
  push/webhook completion records also reacquire writers after IO. No SQL transaction spans
  those waits, and none reads a just-written value from an earlier pooled snapshot.
  `metrics_text` and `admin_health` move their large log counts to `spawn_blocking`; other
  handlers retain their previous async/blocking placement. The new WAL tests cover real reader
  isolation, read-only flags/query-only, exhaustion/return, memory fallback, a REST response
  with the writer held, expiry refreshes, API-token bookkeeping and the new metric series.
  The expiry-race test must release its deliberately held writer from an OS thread: waiting
  for a Tokio timer while the promoting request blocks an async worker stranded the test.
  Production lock holders still release synchronously without awaits; G2 does not widen that
  existing async SQLite pattern. The test also consumes responses before graceful shutdown.
- Suggested §Versions Server libs replacement for the orchestrator (DECISIONS is read-only in
  this task): "D-164/G2: `Db` has one writer and a configurable read-only WAL pool (default 2,
  2 MiB page cache each). Catch-up + peer registration + fan-out still share the writer, keeping
  per-connection order = seq order (`app/sync.rs`); private memory DBs serialize on the writer."
- **The load numbers are from a 12-thread PC and the live server has one core** (2026-11-15,
  orchestrator's review of G2). The server builds its runtime with `Runtime::new()`
  (`main.rs:211`, `lib.rs:67`), which has one async worker per core, and nearly all SQLite runs
  synchronously on those workers (six `spawn_blocking` uses in `app/http.rs`, none in
  `app/sync.rs`). On the VPS that is one worker: while a catch-up runs its SQLite, no other
  request is polled at all, whichever connection it would use, so G2's reader pool cannot help
  there. It is also the likely reason the REST tails did not improve on the PC (run8). Two
  consequences for G3: database work has to run on blocking threads, so the one core is
  time-sliced between a catch-up and a read; and the load harness needs a VPS-shaped mode (the
  server under test limited to one worker and one core) whose numbers are the ones that count.
- Out of G2's scope: `exports::named_rows` calls `fronts::current` on exports' own read-only
  snapshot. If its named-front cache is invalid, that existing lazy repair can attempt a write
  and fail. Normal startup backfills caches, but the invalid-cache export case was not repaired
  here; `exports.rs` and its connection opening were explicitly left alone.
- Migrations must be idempotent (`IF NOT EXISTS`, delete-then-fill): restore tests rerun them by
  lowering `schema_version`. SQLite has no `ADD COLUMN IF NOT EXISTS`, so three `tests/posts.rs`
  cases that lower it to 17 also drop `bucket.icon` (0019); undo any new `ADD COLUMN` there too.
  Prefer building a real old schema from the migration prefix for upgrade tests.
- The workspace forbids `unsafe_code`; platform calls go through safe crates already locked.
- Op field names differ from columns (`reply_to` → `reply_to_id`, `repost_of` →
  `repost_of_id`); `scripts/projection-check.py` fails when a catalogue field has no column or
  handler.
- Query traps: rusqlite's `conn.execute`/`query_row` re-prepare every time — use the statement
  cache (`query_cached`) on hot paths; a `json_extract` index is used only with the identical
  expression; steer `kind IN (…) AND scope = ?` with `+scope`. `perms::can_sql` uses `perm_*`
  aliases because a nested `channel c` silently shadowed the outer query's.
- FTS5 tables are plain (own text copy), not external-content; `DELETE FROM` one is slow, so
  rebuild drops and recreates it.
- Ingest returns an `Accepted` bundle (the op plus server-derived ops from its savepoint): keep it
  until post-commit fan-out or live clients miss derived updates. Each op has its own savepoint;
  value rules apply to new ops only (`validate_new`), so old logs still replay.
- `chorus-server rebuild` builds into a fresh file and swaps (~27 s for 1M ops on the PC; budget
  60 s). In-place rebuilds (purge, restore) are slow on Windows because of the single commit.
  A rebuild folds the front only up to the op being replayed (`REPLAYED_UPTO`): review cards are
  never withdrawn, so folding the whole log would differ from live ingest. Free buffers on the
  thread that allocated them (glibc cross-thread frees cost ~5 µs each).
- The server has no IANA timezone database: daily totals use a fixed UTC offset; clients split
  intervals at DST transitions before calling core.
- Search cursors carry no bm25 score (it depends on unreadable rows); visibility filtering runs
  before LIMIT. Blob GET/HEAD return the same "missing" for unreadable and absent hashes.
- Post history (D-107, migration 0018) is derived: a base plus compact diffs regenerated by
  rebuild; the log keeps every full edit payload.
- `account` (handles, kind) is a server-owned table, not derived: rebuilds keep manual changes,
  so back it up before editing it on the server.
- G3b 5b.2 (review of `f15d9fda`): **queued socket work for a socket that has gone is not started,
  and a failed one closes cleanly.** The socket task now waits for its work lane with the client's
  stream still polled: a close or a dead connection marks the socket gone and cancels the queued
  dispatch (a pipelined text frame is kept for the next turn), and `db_task_while` checks "still
  wanted" again on the blocking thread after the lane is acquired, before any database work. So a
  device that disconnects while its hello waits for the one catch-up lane costs neither the lane nor
  a `peers` entry. A dispatch that returns a `JoinError` (a panic, or a backing task failure) now
  takes the normal teardown — the last frames are flushed and a close frame is sent — instead of
  aborting the writer and dropping the socket out from under it. That abort exposed a real bug in
  `app/queue.rs`: the writer task held a `Queue` handle (to charge items back), which kept the
  channel open, so a writer could never end on its own and the two-second close always timed out.
  The counters are now their own `Arc` (`queue::Counters`), the writer holds only those, and the
  channel closes when the socket's `Queue` is dropped.
  Tests: `app::sync::tests::a_hello_queued_for_a_socket_that_closed_never_runs` (the catch-up lane
  is held, a client sends a hello and goes away, and afterwards no peer is registered and the
  device's `clock_offset_ms` is untouched) and `a_panicking_dispatch_closes_the_socket_cleanly`
  (a test hook makes one hello's dispatch panic; the client receives a close frame instead of a
  reset). The first fails without the cancel, the second without the clean close.
- G3b 5b.3 (review of `f15d9fda`): **two handlers no longer do file IO on the async worker.**
  `server_info` read (or created) the Chorus Home certificate there; it now does that in
  `spawn_blocking`, once per data directory (the certificate cannot change while the server runs;
  the cache is keyed by the data directory because a test process serves several instances).
  `android_latest` read `chorus.json` there; it now does that in `spawn_blocking` and caches the
  answer for a minute, so a burst of update checks costs one read.
- HTTP push/pull sync fallback is specified in SYNC.md but not implemented.
- G3b 5b.4 (review of `f15d9fda`): **the lane bounds and the off-worker property are tested.**
  `app::work::tests::the_three_lanes_are_bounded_as_designed` asserts all three (Read two, Write one,
  Catch-up one) rather than only the catch-up lane, so deleting a bound fails a test.
  `tests/metrics.rs` `a_timer_and_a_read_complete_while_a_write_waits_for_the_writer` runs one async
  worker with the writer held: a timer fires and a read is answered while a write request is still
  waiting, which fails if REST handlers run their SQLite on the async worker again. Both were run
  with the rest of the workspace in the gate before this commit (5b.3 and 5b.4 are independent and
  additive; they shared one gate run).


- G3b 5c.9 (Hydrogen A5): **a device closed for not keeping up waits before its next catch-up.**
  The queue bound closes a slow socket (`slow_consumer`), and nothing stopped that device from
  reconnecting at once: a persistently slow one looped close -> reconnect -> catch-up -> overflow,
  taking the one Catch-up lane and the writer twice per round. `Shared.cooldowns` now keeps a
  per-device wait: every `slow_consumer` close records a strike and the next hello, pull or push is
  refused for `[server] sync_cooldown_ms << (strikes - 1)`, capped at 60 s (`sync_cooldown_ms`
  default 5 000, 0 turns it off). A hello or pull is refused with `Frame::Error { code:
  "slow_consumer", message: "… retry after N ms" }` **before** any scope, digest or page work (the
  frame's work still takes its lane, as every frame's does, and returns at once), through a new
  `HelloStart::Refused`, so no session exists and nothing registers; a push
  is answered with the existing retryable `rate_limited` + `retry_after_ms` per op (`AckResult::later`),
  so the device's own outbox waits instead of paying the writer. Entries are pruned after
  `COOLDOWN_HOLD_MS` (5 min) so a device that stops being slow starts over, and the map keeps at most
  1 024 devices, dropping the soonest to expire. Healthy devices never enter it. Tests:
  `app::sync::tests::a_slow_device_waits_longer_each_time_and_the_map_is_bounded` (growth, cap, off,
  expiry, bound) and `a_slow_device_waits_before_its_next_catch_up` (an overflow while a pull waits;
  the reconnect is refused with `slow_consumer` naming the wait, no `Welcome` is sent, and the
  refusal left the Catch-up lane and the spool permits free).
- G3b 5c.10 (D2, first half): **a session-authenticated GET no longer promotes its snapshot in
  place.** `Shared::authenticate` refreshes a due session (once a minute) through `conn.promote()`,
  which gives back the Read lane and then waits for the writer on the blocking thread while holding
  both, and stalls outright with `worker_threads = 1`. The pair `who_lazy` + `session_repair`
  (`app/http.rs`) now lets such a GET answer on the Read lane and, when the session is due, run the
  same body again on the Write lane through `db_task_lazy_write` (the permit is given back *before*
  the writer is asked for). Twelve session GETs moved onto it (follows list, follower view, spaces
  list, space authors, space fronts, notifications, an account's view/members/targets, one member
  profile, a person's alert status, incoming alerts) plus `emoji_list`, which promoted by hand. The
  body is a pure read, so an error is not retried (unlike `lazy_repair`). The API-token half
  (`principal`, 27 Read-lane sites) and deleting the promote branches in `Shared::authenticate`/
  `Shared::principal` are the rest; the exact list and the `worker_threads = 1` test recipe are in
  `F:\DunBuild\revisit-scratch\d2-handoff-D2-analysis.txt`. Test:
  `sync_e2e::a_get_whose_session_is_due_for_its_refresh_still_answers_and_moves_the_expiry` (expiry
  pushed two minutes back, GET answers 200, expiry moved forward - only the writer pass does that).- G3b 5c.13 (D2, final step): **a read-only snapshot can no longer authenticate in place.** With
  every GET on the lazy path (`5c.10`-`5c.12`), `Shared::authenticate` and `Shared::principal` are
  writer-only: the `conn.promote()` branch is gone, each starts with
  `debug_assert!(!conn.is_reader())`, and `Guard::promote` is deleted (nothing else used it). `D2` is
  done. A new Read-lane handler that authenticates with `authenticate` instead of
  `authenticate_on_read` now fails loudly in tests (`db_task_lazy_write` + `*_on_read` is the pattern,
  `lazy_repair` for a `Principal`). The pool's unit test that exercised `promote` became
  `a_read_snapshot_is_read_only_and_a_writer_is_its_own_lease`. Verified by gate `d2j` on `ba658975`,
  including `metrics::wal_rest_reads_bypass_the_writer_and_bookkeeping_still_writes` (a due session
  refresh still writes the device touch; an API-token read still records `last_used_at`; both with
  `worker_threads = 1`).
- G3b 5c.12 (D2, fourth slice): **the last promote-on-read sites are gone.** The three streaming
  export GETs (`export_ops`, `export_csv`, `export_sqlite`) took the Read lane only to get a
  `Principal` and then streamed outside it; they now run `db_task_lazy_write` + `lazy_repair` and
  take the account id, so the `export` scope is checked on whichever pass answered. `/metrics` got a
  `require_admin_lazy` twin (`who_lazy` + the `is_admin` lookup) and runs its body through
  `db_task_lazy_write`; the push-registration pre-check no longer authenticates with `who` on a
  temporary reader. **D2 is now one step from done: delete the `conn.promote()` branches in
  `Shared::authenticate` (`app.rs:234`) and `Shared::principal` (`app.rs:254`) and put a
  `debug_assert!(!conn.is_reader())` in both** — every remaining caller passes a writer. That last
  step is deliberately left for the next session because it changes behaviour for any site missed,
  and the list of what to re-grep is in
  `F:\DunBuild\revisit-scratch\d2-handoff-D2-analysis.txt`.
- G3b 5c.11 (D2, second half): **the API-token GETs use the lazy path too.** Twenty Read-lane
  `principal(&s, …)` sites moved onto `lazy_repair`: `export_latest`, `job_get`, `tokens_list`,
  `members_list`, `search_posts`, `feeds_list`, `space_channels`, `channel_messages`,
  `channel_reads`, `message_thread`, `message_revisions`, `profile_one`, `lists_list`,
  `list_timeline`, `me`, `member_one`, `groups_list`, `fields_list`, `states_list`, `webhooks_list`.
  `lazy_repair` already did the right thing for a token: `principal_on_read` answers `None` for one
  (a token records `last_used_at` on every use), so the body runs once, on the writer, and a session
  principal that is not due answers on the Read lane without ever asking for the writer. The four
  `posts_principal` GETs (`posts_list`, `posts_activity`, `post_one`, `post_revisions`) went with
  them, through a `posts_principal_lazy`/`posts_repair` pair that adds the `read:posts` scope check
  to the same two steps; `posts_list` used to rewrite its query in place, which a closure that runs
  twice cannot do, so it builds the effective `PostQuery` instead. The last promote-on-read sites
  went the same way in `G3b 5c.12` (the three streaming export GETs, `/metrics`' admin check and the
  push-registration pre-check). What is left of D2 is **only** deleting the `conn.promote()` branches
  in `Shared::authenticate`/`Shared::principal` (with a `debug_assert!(!conn.is_reader())`), which is
  now safe to do - see `F:\DunBuild\revisit-scratch\d2-handoff-D2-analysis.txt`. Existing coverage
  that exercises this path: `metrics::wal_rest_reads_bypass_the_writer_and_bookkeeping_still_writes`
  (a due session refresh still writes the device touch, an API-token read still records
  `last_used_at`, both with `worker_threads = 1`) and
  `metrics::refresh_due_reads_release_the_read_lane_while_they_wait`.
- G3b 5c.8 (N3 reviews, Ha6/Hb5): **the tests that were meant to prove the publish check now do,
  and the pending loop's three other exits have tests.** 
  `a_change_between_a_snapshot_and_its_publish_is_not_published_and_the_next_segment_sees_it`
  ignored `check`'s repairs and never looked at what was published, so it passed with the witness
  check removed. It now requires no **digest** repair (`check` counts a repair only for a `Caught`
  the client cannot match; a `Scope` frame's pull of the scope it grants is normal) and that no op
  the account may no longer see appears in any `Frame::Ops`; with the witness check disabled it
  fails on the `deny` case. New: `a_close_before_the_registration_leaves_no_peer` (a test-only gate
  just before `register` in `advance`'s handoff: the client closes while it is held, the gate opens,
  and the real registration path runs — not `register` with the flag preset; the teardown removes a
  peer inserted at that point, so this test alone cannot distinguish the check),
  `a_close_frame_while_the_work_waits_stops_the_socket` (the Close arm: the socket tears down and
  the held hello never runs), `a_queue_overflow_while_the_work_waits_closes_the_socket`
  (`slow_consumer` from the overflow arm) and `a_newer_socket_evicts_one_whose_work_waits`
  (`too_many_connections` from the close-notify arm). The test hooks are `Gate`s that are cloned out
  of their mutex before waiting: a receiver awaited under the hook's lock blocked every other
  test's hello.
- G3b 5c.7 (N3 reviews, Hb2/Hb3): **typing work is cancelled with its socket, and a closing hello
  takes no `Signed` slot.** A typing frame awaited `db_task_while` in the socket loop, so a close,
  a disconnect, an overflow or an eviction was not seen while it waited for a Read permit — and the
  frame was then applied for a socket that had gone. It now runs as a dispatched task under the
  same `select!` watchers as a frame's work (stream, overflow, close notify), aborting on the
  client's end. Separately, `hello_start` runs on the blocking thread: a socket that closed while
  it ran still reached `Signed::add`, taking a slot past the account's limit and evicting a healthy
  socket. The gone flag is checked in `hello_start` before `Welcome` and again in `dispatch` before
  `Signed::add`; such a socket sends no Welcome, registers nothing and takes no slot. Tests:
  `app::sync::tests::typing_work_stops_when_the_client_closes_while_it_waits` (every Read permit
  held, the frame arrives, the client goes, the permits are returned: a test-only counter proves
  the work never ran) and `a_socket_that_closes_during_its_hello_cannot_evict_a_healthy_one` (a
  test-only hold inside `hello_start`, a one-slot account: with the checks disabled the healthy
  socket is evicted and the test fails on the slot count; with them it stays and answers a ping).
- G3b 5c.6 (N3 reviews, Ha5): **restarts are consecutive, not lifetime.** The witness is
  server-wide, so a large catch-up on a busy server met more unrelated bumps than `MAX_DISCARDS` in
  total, was closed with `catchup_restarting`, and the reconnect met the same fate. Publishing a
  segment is progress and now resets `Catchup.discards` (the handoff's final enqueue too), so the
  bound counts a run of restarts with no progress between them. The cold digest base is still
  refolded whenever the witness moved: the server **cannot soundly** decide whether a bump touched
  *this* account's inputs — permissions are read when a digest is refolded, not recorded per account
  or per scope, so there is nothing to compare against the base; a per-scope witness would be a new
  table and invalidation path. Kept, therefore: the refold, with the reset bounding the loop. Test:
  `app::paged::tests::a_catch_up_survives_more_witness_bumps_than_the_discard_bound` — ~20 segments,
  a channel created in a space the account is not in before every other segment: 10 bumps past the
  bound, the catch-up still reaches its `Caught` with every visible op and exact digests; with the
  reset removed it gives up instead.
- G3b 5c.5 (N3 reviews, Ha2/Hb4): **the Drain wait sees the socket die, and the writer releases
  what it leaves behind.** `SocketStep::Drain` awaited `progress.changed()` alone, so a client that
  went away, a close notify, an eviction or an overflow were not seen; and a writer that exited
  with items still queued (a failed send) simply dropped their counts, so the wait could never end
  while `run_socket` held the `Signed` slot and the queue. The wait is now a `select!` over
  progress, the stream (pipelined text frames are kept, bounded, exactly as the dispatch loop
  does), overflow and the close notify, and it re-checks `gone`/`queue.closed()` at the top; the
  writer releases every item left in its channel when it exits (`Queued::discard`), so the counts a
  waiter watches do reach zero. Test:
  `app::sync::tests::a_client_that_disappears_during_drain_is_torn_down` — a pull's paged segment
  blocked in the writer, one item queued behind it, the client dropped: on the parent (`55f6fc34`,
  with the old wait and no release) the `Signed` slot is still held after 10 s; now the socket is
  gone in well under a second.
- G3b 5c.4 (N3 reviews, S3/Ha3): **the spool gauges are charged and released exactly once.** The
  bytes migrated out of memory when a prefix spilled were never added to the byte gauge, and
  `Prefix::deliver`/`frames` take the file, so `Drop` (which checked `file.is_some()`) skipped both
  decrements on every *delivered* prefix; an undelivered drop then subtracted the uncharged
  migrated bytes (underflow). The gauges now live in `SpoolStats` (per state, beside the permit
  semaphore), `push` charges every record written to the file (migrated ones included), and a
  `spool_stats` field set at spill — not the file handle — drives the single decrement in `Drop`,
  so delivery, a witness discard, a closed slow socket and a socket that goes away all return to
  `(0, 0)`. `/metrics` reads the file/byte gauges from `Live` like the permit count. Test:
  `app::paged::tests::spool_gauges_return_to_zero_on_delivery_and_on_drop` (with the old
  `file.is_some()` rule it fails at `(1, 122994)` against `(0, 0)`).
- G3b 5c.3 (N3 reviews, S2/H-2): **spooled segments hold a server-wide permit.** Each socket's
  spool outlives the catch-up lane, so many slow devices could hold one file each with nothing
  bounding the total. `Shared.spools` is a `paged::SpoolStats` (per state, not a process global):
  a semaphore of `[server] sync_catchup_spools` (default 16; 0 = off) and the in-use count. A
  catch-up takes a permit with `try_acquire` before staging; with none free it returns the new
  `SocketStep::WaitSpool` and `run_socket` waits for one **outside** the lane and the workers,
  watching the stream, the close notify, overflow and the gone flag, then hands it to the next
  `advance`. A permit that a segment does not spend stays with the catch-up; when the segment
  spills the permit moves into the `Prefix` and is released by its RAII guard on delivery or drop.
  Waiting before staging (rather than inside `advance`) is what keeps an idle waiter from holding
  the permit the running catch-up needs for its next segment. `/metrics` reports
  `chorus_catchup_spool_permits_in_use`. Test:
  `app::sync::tests::spooled_segments_share_a_server_wide_permit` — one permit: A's spilled prefix
  holds it, B gets `WaitSpool`, delivering A's prefix returns it and B stages (with the acquire
  disabled the test fails on B staging).
- G3b 5c.2 (N3 reviews, S1/Ha1): **one paged catch-up segment per socket at a time.** A catch-up
  prefix past `MEMORY_PREFIX` is spooled to an unlinked file and its *resident* bytes are 0, so the
  queue charged it 64 bytes, `advance`'s `queued_bytes > room` never held, and a socket that read
  nothing staged segment after segment — ~1 000 × 2 MiB spools and descriptors. `queue::Counters`
  now counts outstanding `Paged` items separately (`paged_outstanding`, charged in
  `admit_outside`, released with the item, visible to `progress`); `advance` returns `Drain` while
  one is outstanding, and `run_socket`'s drain wait uses the same condition. Test:
  `app::sync::tests::a_socket_that_reads_nothing_holds_one_spooled_segment` — 300 KiB of messages,
  one page per segment, the queue never drained; the parent leaves 4 paged items queued, now one,
  with one spool file.
- G3b 5c.1 (N3 reviews of `acfcdf6a`, Hb1): **a cursor past the log gives up instead of holding
  the one catch-up lane, and the handoff's delta bound is the scope's own ops.** `handoff` checked
  `origin_gt(scope, last)`, but `last` starts at the cursor, so a `Pull { after }` with
  `after > max_seq` never tripped it: the delta (global seq arithmetic, `last - base_at`) was then
  far past `HANDOFF_OPS`, `publish` answered `NeedDigest` for ever, and `advance` called `prepare`
  and looped **inside the one Catchup-lane permit** — every other device's catch-up waited. The
  origin is now compared with the scope's `max_seq` before the digest step, so that Pull is
  `GiveUp` (the socket gets `catchup_restarting`; the reconnect's Hello sees the cursor past the
  log and reconciles). The delta bound is `scope_after(base_at, HANDOFF_OPS + 1).len() >
  HANDOFF_OPS` — the same indexed query the delta reads — so 10 000 ops in *other* scopes no
  longer turn a one-op delta in a quiet scope into a cold refold. Each `NeedDigest` round counts
  like a discard (`Catchup::note_discard`) and gives up past `MAX_DISCARDS`. Tests:
  `app::paged::tests::a_pull_past_the_log_gives_up_before_the_digest_step` and
  `a_big_global_seq_gap_does_not_refold_a_quiet_scope` (both fail on `fc9b2837`), and
  `sync_e2e::a_pull_past_the_log_gives_up_and_leaves_the_catch_up_lane_free` (the error arrives
  within 3 s and another device's hello completes; on the parent the pull spun and that hello
  never ran).
- G3b 5b.1 (review of `f15d9fda`): **a read that needs the writer no longer holds its Read permit.**
  `Guard::promote` gives the lane back (`app::work::release_read_lane`; the permit lives in a
  thread-local for the duration of a Read-lane blocking task and is cleared when it ends) before it
  blocks in `db.write()`, so two requests waiting for a long catch-up no longer occupy both Read
  permits. The trade-off, stated on purpose: a promoted request continues *without* a lane permit,
  so several can wait for the writer at once; the writer itself serializes them, and what the
  release buys is that reads which never needed the writer keep flowing.
  **The GETs that took the Write lane for a possible lazy repair now read first**
  (`db_task_lazy_write`): `front_now`, `front_switches`, `front_intervals`, `front_daily`,
  `front_reviews`, `search_messages`, `search_message`, `feed_items` and `stream` run the same body
  on a read snapshot and ask for the writer only when it fails (a `fronts::current` repair cannot
  write there) or when the credential needs its bookkeeping (`principal_on_read`: an API token's
  `last_used_at`, a session due for its once-a-minute refresh). `push_vapid` does the same for a key
  pair that does not exist yet. `admin_health` uses `health::snapshot_db` under its guard and
  `health::snapshot_disk` (sizes, last backup, free space) with **no guard held**; `snapshot` stays
  as the composition of the two for other callers. Answers are unchanged: the same body runs on
  either lane, and a real error surfaces from the writer attempt with the same code.
  Tests: `tests/metrics.rs` `refresh_due_reads_release_the_read_lane_while_they_wait` (one worker,
  file database, writer held by an OS thread: two refresh-due reads return their snapshots and wait
  for the writer, and a third fresh-session read still completes — it times out if the lane is not
  released) and `a_front_get_reads_without_the_writer_and_repairs_with_it` (a valid front cache is
  served while the writer is held; a stale one is still repaired on the writer).

- Notifier cost and history size (2026-11-16, DeepSeek V4.1 Flash): **one notification statement
  was the whole reason seeding 2 M ops took 6.2 h.** Seeding spent 18 585 s of 22 228 s (83.6 %) in
  the harness's virtual-time drain, and the drain per 20 000-op window rose 6 s → 304 s while every
  ingest cost stayed flat (front.switch 4.99–8.47 ms, message.send 1.21–1.77 ms). The cause was
  `notifier::sent_today`: it counts a follower's switch notifications delivered in the last day,
  runs once for **every** switch reveal/delivery in a tick, and filtered on columns no index covers
  (`recipient_account_id`, `kind`, `delivered_at >`); `EXPLAIN QUERY PLAN` said `SCAN notification`.
  The 2 M seed had 323 195 notification rows (102 590 delivered switches, 209 299 DMs, 11 306
  cancelled) and one call on the finished seed cost **245–330 ms**; the 102 590 reveals of the whole
  seed account for 18 466 s of the 18 585 s measured (the table was smaller early on, so the average
  call was ~180 ms), leaving ~0.6 % for everything else the drain did.
  **What the live tick paid was the same, per delivery, not per tick:** on a copy of the 2 M seed
  (never opened for writing), `notifier::process_due` took **0.04–0.06 ms with nothing due,
  245.6 ms with one switch due, 26 374 ms with a hundred due** — the idle tick was already fine
  (`notification_due` handles it), and the cost of work grew with the history instead of the work.
  **Fix:** migration `0031_notifier_scale` adds `notification_recipient_kind_delivered
  (recipient_account_id, kind, delivered_at)`; `sent_today` and the two inbox reads
  (`list_for`, `switch_items`, which full-scanned the same way) become index seeks. Same three
  numbers afterwards: **0.05 ms / 1.4–2.0 ms / 0.39–1.6 s** (the cold first access after opening the
  file was 29 ms for one). One count query fell to **0.021 ms**, 14 000×. The index build took
  **29 s and 18.3 MB** on the 2 M copy (911 180 → 915 643 pages) as a bare statement, 39 s with the
  server's own pragmas; it is additive, replayable and needs no backfill. Through
  `open_and_migrate` the same upgrade took **325 s**, because any pending migration first writes a
  pre-migration backup of the whole database and `db::backup_to` pauses 25 ms every 100 pages (about
  four minutes for 3.73 GB on its own) — that part is not this migration's cost, but it is what a
  live upgrade of a 2 M-op server actually pays.
  Nothing about what is delivered, to whom, or when changed: only the lookup path did, the reveal
  order (`ORDER BY due_at, id`), the delays, fuzz, digest and ceiling logic are untouched, and
  `tests/notifier.rs`, `tests/post_alerts.rs` and `tests/privacy_audit.rs` pass unchanged.
  `tests/notifier_scale.rs` builds a queued reveal plus **300 000 delivered notifications** and
  times one tick at both sizes: fixed, one reveal costs 0.130 ms with no history and 0.132 ms with
  300 000 (one full scan of the same table is 45.8 ms); with the index dropped the same test fails
  at 72.99 ms against a 4.11 ms bound.
  **What this does not fix:** `notification` keeps every delivered row forever — 209 299 of the
  2 M seed's rows are delivered DMs and 102 590 delivered switches. With the index the tick no
  longer scans them, but the table and its inbox reads still grow without bound. Pruning or
  archiving delivered notifications needs a decision (never lose user data: the inbox is user data),
  so none is taken here.
  **The harness, not the server:** `drain_notifier` loops `while process_due(..).handled > 0`, and
  `handled` counts only the switch rows of one 500-row batch, while each call also drains activity
  with its own 500-row batch; a virtual-time drain therefore depends on how many batches the
  *switches* need. That is seeding-only and left alone (`tests/load.rs` is another agent's file).

## Load baseline

G1, 2026-11-15, gpt-6.1-sol. Local Windows 11 Pro (10.0.26200), AMD Ryzen 5 5600X
(6 cores / 12 threads), 48 GiB RAM. `gate` profile, real server in a separate process, real
WebSockets and the core client engine; the harness keeps op-id hashes/digests rather than full
client projections. Loopback networking; no UI rendering, phone, tailnet or VPS measurement.
Build environment: `F:\DunBuild\chorus-env-revisit.ps1`, target `chorus-target-handles`.

### The run5 mismatch was an unfinished harness check

The old final loop sent a pull for every scope, slept 1.5 s and stopped as soon as all outboxes
were empty. An author's ack does not mean another socket has consumed that op; nor does sending
a pull mean its final `caught` has returned. Full-run server verification was also off by default.

The XOR of run5's 925-op and 924-op digests identifies exactly one id: SHA-256's first 16 bytes
match `01a1de1f-5bdd-7768-a215-9d2c371fd041`. A read-only query of run5's database found:

- Scope `space:01a13e5e-230f-7087-aac9-6087be83d895`, seq **513176**, the last accepted op.
- Kind `message.send`, text `written offline`, author account **465** (`a0465`), device
  `01a13e5e-230f-7d02-a514-2c769e3a4a29` (harness device 1395).
- Created offline at `1794727959517`, received at `1794728023582` (Unix milliseconds). This is
  scenario e's queued write, after account 458 had connected, not a missing seeded-history op.
  The recipient's exact connect timestamp was not logged in run5; the test orders every cold
  connect, then scenario a, before creating these offline writes for e.

`settle_waits_for_inbound_with_empty_outboxes` reproduces that condition on a real server with
3 accounts, 6 devices and 60 history ops: it pauses a recipient's inbound stream while commands
still run, lets its sibling's write be acked, and proves the outboxes are all empty while their
digests differ. The new check observes the lag and passes only after the recipient resumes;
the initial run needed 7 rounds (5 lagging), 0.68 s, with **no pull, reconnect or repair**.
The full run below likewise checks passive delivery, instead of covering up a lost op with a pull.

The check now compares each device's complete scope map to a read-only, transactionally
consistent server snapshot, using `scopes_of` and `visible_digest_in` for its account. It requires
two matching rounds at the same max op seq, within 120 s, with no pending/rejected ops, repairs or
unexpected closes. Targets are reused only while the append-only log's max seq is unchanged.
Server digest verification is mandatory at all sizes. All of this validation happens after the
scenario metrics, outside their timings. No server or core code changed.

### Dataset and seed cost

The preserved seed is `F:\DunBuild\revisit-scratch\seed-500k`: **500 accounts, 1 500 devices,
1 124 spaces, 500 000 history ops, 509 826 total ops**, **942 985 216 bytes** of checkpointed DB
(1.85 KB per logged op). SHA-256:
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3`.
Run copies never open this seed for writing. The seed's manifest contains local test sessions;
do not publish it. Setup is dated 31 days before seeding, so the 60-day sessions have about
29 days remaining when created.

Run5 created this seed in **1 568.7 s (26.1 min)**, including **808.5 s** processing the notifier
in virtual time. That is **319 history ops/s** including the notifier and setup, or approximately
**658 history ops/s** excluding notifier time. The saved log reports rounded per-kind means for
each 20k-op window, not exact whole-run sums; the unweighted averages below are labelled as such.
The harness now also prints exact cumulative per-kind counts/times for future fresh seeds.

| History kind | Count | Mean of 25 window means, ms/op | Window mean range, ms/op | Last 20k, ms/op |
| --- | ---: | ---: | ---: | ---: |
| `front.switch` | 10 051 | 3.982 | 3.27–4.35 | 3.95 |
| `message.send` | 370 311 | 1.486 | 1.38–1.56 | 1.46 |
| `message.edit` | 19 803 | 1.099 | 1.00–1.16 | 1.07 |
| `reaction.add` | 49 845 | 0.260 | 0.24–0.28 | 0.26 |
| `read.mark` | 49 990 | 0.238 | 0.20–0.25 | 0.24 |

The other 9 826 ops are account/member/channel/space/follow setup. The history is weighted toward
group hubs and a few heavy accounts; follows form hubs and rings, with home spaces, shared clubs,
small crews and DMs. The notifier is drained every 2k ops and at the end, rather than leaving an
unrealistic month-long pending backlog (which previously made switches 14 ms at 20k and 89 ms
at 100k). Its drain cost still grows substantially over this dataset.

**Why 500k rather than D-164's 2 M:** this captures the current bottlenecks before G2/G3 using an
already expensive preserved seed. The 500k seed alone took 26 minutes, with growing notifier
cost; a 2 M DB would be roughly 3.7 GB, plus a run copy and build artifacts on the disk shared by
two lanes. F: had 23.6 GiB free before this run; the stop floor is 5 GB. This was a baseline-size
choice, not a claim that 2 M was impossible or tested. **D-164's 2 M target remains unmet.**

### Full run (run6)

The command in OPS.md's "Load mode" section reused that seed, with the full defaults except
`CHORUS_LOAD_OPS=500000`: cold waves of 100 devices, 30 s at 100 messages/s. The real server
used its normal single-connection database lock; the test config disables request/frame limits
and the per-address socket cap so those do not throttle a loopback fleet. No build or gate ran
concurrently with the measurements.

**Passed in 414.28 s** (including startup, idle read sampling and final verification; seeding
was reused). All **1 500 devices** matched the server's **3 330 (account, scope) digests**
(9 990 device/scope comparisons per round), twice at the same server op seq. Final verification
took **26.92 s**, two matching rounds, zero lagging rounds, **zero pending/rejected ops, zero
repairs, zero unexpected closes**. This run needed no extra delivery time or pulls after e;
the delayed-recipient test above exercises the wait when it is needed. Run5's exact lost-frame
timing cannot be replayed after that process exited, but its identified final write and the
small regression establish the harness race; no persistent delivery failure reproduced.

Server peak working set: **1 474.4 MB after cold sync, 1 476.5 MB at the end** (decimal MB,
Windows `PeakWorkingSet64`, server process only). Final `/metrics` DB size: **949 620 736 bytes**.
The successful run removed its database copy; run5's copy was also removed after the read-only
investigation. The original seed's SHA-256 above was identical before and after run6. Logs and
JSON remain in `F:\DunBuild\revisit-scratch\run6.log` / `run6.jsonl`; all the headline data is
also recorded below so a handoff does not depend on those scratch files.

The printed table (ms; digest columns are count × mean ms):

```text
scenario        wall s    p50 ms   p95 ms   p99 ms   max ms   busy%  waitp50  waitp95  waitp99  holdp95   dig-filt dig-plain
cold            205.98   11133.9  14383.1  15007.4  16277.1     100  2500.00  2500.00  2500.00   250.00  5490x11.1 4500x 0.6
a                69.85   36616.7  66377.2  69022.2  69770.5     100  1000.00  1000.00  1000.00   100.00  5490x11.0 4500x 0.6
c                30.01      27.4     85.3    134.7    616.5      83     0.05   100.00   250.00    10.00     0x 0.0    0x 0.0
b                 1.02     656.8    656.8    656.8    656.8     123    50.00   250.00   500.00    10.00     5x12.1    3x 5.6
d:channel_page    1.02      49.5     89.5     89.5     89.5       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:follower_view   1.02      54.3    146.7    146.7    146.7       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:profile         1.02      64.6    255.2    255.2    255.2       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
e                73.27   35401.4  68930.5  72325.6  73138.8     100   500.00  1000.00  1000.00   100.00  5490x11.1 4500x 0.6
```

`cold` is initial sync of the fleet in waves; `a` is a simultaneous connect storm with current
replicas; `c` measures message send-to-receive; `b` is a brand-new device of account 0 catching
up while others send; `d:*` are REST samples during b; `e` reconnects all devices at once, 300
with one offline message each. Reconnect latencies end at initial `caught`, before the final
all-device convergence check; they are not full offline-outbox drain times.

Lock classes from the scenario `/metrics` deltas (not percentages of CPU). Unlisted classes
had no measured acquisitions; the REST work in d is included in b's metrics, so d's zeros are
**not independent measurements** of its locks/digests/fan-out/queues.

| Scenario | Class | Hold total s | Wait p95 ms | Hold p95 ms | Holds |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | catchup | 205.234 | 2500 | 250 | 1500 |
| cold | notifier | 0.003 | 2500 | 0.25 | 41 |
| cold | other | 0.232 | 0.05 | 250 | 1 |
| a | catchup | 69.697 | 1000 | 100 | 1500 |
| a | notifier | 0.001 | 1000 | 0.25 | 14 |
| a | other | 0.224 | 0.05 | 250 | 1 |
| c | ingest | 24.035 | 0.05 | 25 | 3000 |
| c | notifier | 0.317 | 50 | 100 | 6 |
| c | other | 0.417 | 100 | 0.1 | 3001 |
| b | catchup | 0.213 | 100 | 250 | 1 |
| b | ingest | 0.695 | 0.05 | 10 | 100 |
| b | rest_read | 0.023 | 250 | 10 | 12 |
| b | notifier | 0.082 | 0.05 | 100 | 1 |
| b | other | 0.235 | 250 | 0.1 | 101 |
| e | catchup | 70.510 | 1000 | 100 | 1500 |
| e | ingest | 2.539 | 0.05 | 10 | 300 |
| e | notifier | 0.045 | 1000 | 50 | 15 |
| e | other | 0.203 | 1000 | 0.1 | 301 |

Wait/hold percentiles are histogram bucket estimates. The top finite bucket is 10 s; values
above it are clipped to 10 s by the summary helper. Metrics scrapes acquire the same lock;
their counter delta spans the scrapes, while wall time ends before the last scrape finishes.
In particular b's **123% busy is a measurement-window artifact**, not parallel lock ownership:
some lock holds continue between the scenario timer stopping and the scrape acquiring the lock.
Use the absolute hold totals and the device latencies as well as that ratio.

| Scenario | Server hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames | Filtered digests count × mean ms | Plain digests count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 1522.8 | 3 639 924 | 0 | 0 | 0 | 0 | 20 | 5490 × 11.135 | 4500 × 0.591 |
| a | 552.6 | 0 | 0 | 0 | 0 | 0 | 20 | 5490 × 11.012 | 4500 × 0.611 |
| c | 0 | 0 | 3000 | 3000 | 5.05 | 1500 | 20 | 0 | 0 |
| b | 313.1 | 9479 | 100 | 100 | 4.63 | 1501 | 20 | 5 × 12.077 | 3 × 5.564 |
| e | 501.2 | 2595 | 300 | 300 | 5.07 | 1200.3 | 20 | 5490 × 11.126 | 4500 × 0.607 |

The server hello timer includes token checking through queuing the last catch-up frame;
client catch-up latency includes the network and consuming those frames. Queue high-water is
**process-wide cumulative**, sampled at dequeue; a later row's 20 does not imply a new peak.
The queue is unbounded at this baseline. Scenario c observed **41 655** message deliveries.
During e, the mean peer count is lower because devices register while offline writes are pushed.

REST latency at idle versus during b, with 30 idle samples and **only 4 samples per route during
b** (too few for reliable tail estimates):

| Route | Idle p50 ms | Idle p95 ms | During p50 ms | During p95 ms |
| --- | ---: | ---: | ---: | ---: |
| channel page (50 messages) | 5.226 | 6.581 | 49.5 | 89.5 |
| follower view | 0.334 | 0.497 | 54.3 | 146.7 |
| profile | 0.843 | 1.229 | 64.6 | 255.2 |

### SPEC §9 budgets: what this baseline does and does not establish

- **Ingestion ≥ 2 000 ops/s: did not hold for this seed workload.** It achieved 319 history
  ops/s including notifier work, approximately 658 excluding it. The live run offered 100
  messages/s, so its successful 100/s is not a saturation benchmark proving any larger capacity.
- **Reconnect ≤ 10 s: did not hold under the fleet storm.** Scenario e's p95 initial catch-up
  alone was 68.93 s (max 73.14 s), before any final verification; a was 66.38 s p95. This storm
  is not the exact seven-days-offline/5 000-queued-ops workload, which remains untested here.
  A single fresh heavy-account device did catch up within 10 s (656.8 ms), but that does not
  establish the specified queued-offline budget.
- **Channel first screen ≤ 150 ms: the server-only proxy held** in these samples (89.5 ms p95
  during b, 6.6 ms idle). It is a 50-message HTTP page on this dataset, not a rendered first
  screen of a 50k-message channel on web/Android, so the actual SPEC UI budget is unverified.
- **Switch visible on another device ≤ 1 s p95: unverified.** The steady message-delivery p95
  was 85.3 ms (max 616.5 ms), but the timed traffic sends messages, not switches.
- Widget local switch ≤ 150 ms, local message render ≤ 50 ms, 60 fps history, 500-member search
  ≤ 16 ms, Android cold start ≤ 1 s, web bundle sizes and 1M-op rebuild ≤ 60 s are **not measured
  by this harness**. In particular a send-to-receive latency is not local rendering latency.

This completes G1's baseline, not G3's load-target acceptance. The fleet's single lock is nearly
fully occupied during connects/reconnects, with 5 490 filtered and 4 500 plain digest recomputes
per storm, while REST latency also rises during a single fresh catch-up. These are the numbers
to repeat after G2/G3, at the same seed first, then at the full 2 M target.

Validation: `python scripts/verify.py --changed` passed (184 s: quick consistency checks,
formatting, workspace clippy with warnings denied, full workspace `gate` tests including both
small load tests). The ignored full load passed separately as above. No Android gate, deploy,
live-server change or push was run; ignored 1M-op ingestion/rebuild and seven-day sync-budget
tests were not run for this baseline.

### After G2 (run7)

G2, 2026-11-15, gpt-6.1-sol. Same machine, `gate` profile, preserved 500k seed,
500 accounts, 1,500 devices, cold waves of 100, and 30 s at 100 messages/s. Default
`db_readers=2`, 2 MiB page cache each, readers read-only/query-only with mmap disabled.
No build or gate ran concurrently with the measurement. The seed DB SHA-256 was
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3` before and after.

Eight concurrent REST samplers now run at idle and during b, replacing G1's single
sampler. Idle has 240 samples per route; during b only requests started before its stop
signal count (their in-flight responses finish). G1 had 30 idle and **only 4 during-b
samples per route**, so its tail estimates and the two runs' sampler pressure differ.

Server peak working set: **1490.7 MB after cold sync,
1492.4 MB at the end** (decimal MB, Windows PeakWorkingSet64).
Final DB size: **949,551,104 bytes**. Seeding was reused, not measured again.

The scenario table (ms; digest columns are count × mean ms):

```text
scenario        wall s    p50 ms   p95 ms   p99 ms   max ms   busy%  waitp50  waitp95  waitp99  holdp95   dig-filt dig-plain
cold            180.13    9745.0  11581.5  12364.2  13135.1     100  2500.00  2500.00  2500.00   250.00  5490x10.1 4500x 0.5
a                66.48   33751.0  63180.7  65746.3  66423.5     100   500.00  1000.00  1000.00   100.00  5490x10.5 4500x 0.6
c                30.00      27.5    105.3    228.3   1132.3      81     0.05   100.00   250.00    10.00     0x 0.0    0x 0.0
b                 0.51     438.4    438.4    438.4    438.4     117    10.00   500.00   500.00    10.00     5x14.2    3x 6.7
d:channel_page    0.51      16.2     95.1     97.6     97.6       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:follower_view   0.51       5.9     77.4    263.6    263.6       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:profile         0.51      11.9    259.7    265.3    265.3       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
e                72.96   35899.1  68917.1  72045.0  72813.0     100   500.00  1000.00  1000.00   100.00  5490x11.1 4500x 0.6
```

Writer lock by class (d is included in b; d rows are not independent metric deltas):

| Scenario | Class | Hold total s | Wait p95 ms | Hold p95 ms | Holds |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | catchup | 179.413 | 2500 | 250 | 1500 |
| cold | notifier | 0.003 | 2500 | 0.25 | 36 |
| cold | other | 0.243 | 0.05 | 250 | 1 |
| a | catchup | 66.33 | 1000 | 100 | 1500 |
| a | notifier | 0.001 | 1000 | 0.1 | 13 |
| a | other | 0.201 | 0.05 | 250 | 1 |
| c | ingest | 23.944 | 0.05 | 25 | 3000 |
| c | notifier | 0.248 | 100 | 100 | 6 |
| c | other | 0.124 | 100 | 0.1 | 3000 |
| b | catchup | 0.239 | 25 | 250 | 1 |
| b | ingest | 0.351 | 0.05 | 10 | 50 |
| b | other | 0.003 | 500 | 0.1 | 50 |
| e | catchup | 70.352 | 1000 | 100 | 1500 |
| e | ingest | 2.436 | 0.05 | 10 | 300 |
| e | notifier | 0.004 | 500 | 5 | 15 |
| e | other | 0.01 | 1000 | 0.05 | 300 |

Reader pool by class (a lease returned before a credential promotion also counts here):

| Scenario | Class | Hold total s | Pool wait p95 ms | Hold p95 ms | Holds |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | other | 0 | 0.05 | 0.25 | 1 |
| a | other | 0 | 0.05 | 0.5 | 1 |
| c | other | 0.248 | 0.05 | 250 | 1 |
| b | rest_read | 0.226 | 25 | 10 | 101 |
| b | other | 0.206 | 0.05 | 250 | 1 |
| e | other | 0.217 | 0.05 | 250 | 1 |

Wait/hold percentiles remain histogram bucket estimates; the top finite bucket is 10 s.
Writer busy% uses writer hold totals only. Reader holds can overlap each other and writes,
so their summed duration is not writer busy time. Scrapes now use a pooled reader (with
writer promotion for a due session refresh); window-boundary effects still apply.

| Scenario | Server hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames | Filtered digests count × mean ms | Plain digests count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 1327 | 3639924 | 0 | 0 | 0 | 0 | 20 | 5490 × 10.134 | 4500 × 0.536 |
| a | 526.6 | 0 | 0 | 0 | 0 | 0 | 20 | 5490 × 10.477 | 4500 × 0.583 |
| c | 0 | 0 | 3000 | 3000 | 4.93 | 1500 | 20 | 0 × 0 | 0 × 0 |
| b | 254.8 | 9479 | 50 | 50 | 4.5 | 1500.9 | 20 | 5 × 14.236 | 3 × 6.677 |
| e | 494.3 | 3335 | 300 | 300 | 4.79 | 1102.3 | 20 | 5490 × 11.1 | 4500 × 0.608 |

Queue high-water is still cumulative and sampled at dequeue; G2 retains the unbounded queue.

REST latency (ms); G1 during-b columns have **n=4** each:

| Route | G1 idle p50 / p95 | G1 during p50 / p95 | G2 idle p50 / p95 (n) | G2 during p50 / p95 / p99 (n) |
| --- | ---: | ---: | ---: | ---: |
| channel_page | 5.226 / 6.581 | 49.5 / 89.5 | 11.115 / 20.706 (240) | 16.224 / 95.142 / 97.594 (37) |
| follower_view | 0.334 / 0.497 | 54.3 / 146.7 | 1.363 / 6.166 (240) | 5.94 / 77.422 / 263.637 (31) |
| profile | 0.843 / 1.228 | 64.6 / 255.2 | 6.293 / 12.264 (240) | 11.878 / 259.717 / 265.339 (33) |

| Fleet measure | G1 | After G2 |
| --- | ---: | ---: |
| Cold wall s | 205.98 | 180.13 |
| Connect storm wall s | 69.85 | 66.48 |
| Fresh device catch-up ms | 656.79 | 438.4 |
| Reconnect storm wall s | 73.27 | 72.96 |
| Server peak MB | 1476.5 | 1492.4 |

Run7 **passed in 385.43 s**. All 1,500 devices matched all 3,330 (account, scope) server digests
twice at the same op seq (9,990 device/scope comparisons per round); final verification took
26.91 s, two rounds, zero lagging rounds, pending/rejected ops, repairs or unexpected closes.
The harness removed its run directory after completion; `run7.log` and `run7.jsonl` remain in
`F:\DunBuild\revisit-scratch`. The seed's hash above was identical before/after.

**What improved:** b's sampled REST requests made **zero writer acquisitions**, versus G1's
12 with 250 ms writer wait p95. Their 101 reader leases had **25 ms pool wait p95**, 10 ms hold
p95; the separate WAL HTTP regression also returns a REST response while the writer is held.
All three REST medians fell. Cold sync was 12.5% faster and fresh catch-up 33.3% faster in this
single run; connect-storm wall time fell from 69.85 to 66.48 s. Digest counts/algorithm and
fan-out scope scans did not change, so these timings are not evidence of G3's fixes.

**What did not improve / got worse:** reconnect wall time was essentially unchanged (73.27 →
72.96 s); catch-up/ingest still serialize. The HTTP tails still rose during b: channel p95 was
95.1 ms (G1 89.5), profile 259.7 ms (255.2), while follower view improved to 77.4 ms (146.7).
G2's eight-sampler idle tails also rose, so this is not a controlled equal-pressure comparison.
The writer lock is removed from these reads, but end-to-end tail delay remains; async-worker
blocking/scheduling and CPU contention are follow-up suspects, not causally isolated here.
Steady message p95 worsened **85.3 → 105.3 ms** and p99 **134.7 → 228.3 ms**. Peak server memory
rose **1,476.5 → 1,492.4 MB**, still far above the 955 MB VPS; G3's memory work remains necessary.
SPEC §9 reconnect and the full 2 M-op target remain unmet; no phone/UI budgets were measured.

Run7's 31–37 during-b samples per route still make a thin tail (p99 is the maximum). The
harness therefore repeats the empty-replica b/d window eight times in full mode, returning
the newly enrolled device to an empty local store each time. Production code is unchanged
from `4d0baf8`; the following rerun strengthens the REST sample rather than adding idle
requests after catch-up. G1's four-sample column remains explicitly labelled.

#### Repeated-window full run (run8)

G2, 2026-11-15, gpt-6.1-sol. Same machine, `gate` profile, preserved 500k seed,
500 accounts, 1,500 devices, cold waves of 100, and 30 s at 100 messages/s. Default
`db_readers=2`, 2 MiB page cache each, readers read-only/query-only with mmap disabled.
No build or gate ran concurrently with the measurement. The seed DB SHA-256 was
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3` before and after.

Eight concurrent REST samplers now run at idle and during b, replacing G1's single
sampler. Idle has 240 samples per route; during b only requests started before its stop
signal count (their in-flight responses finish). G1 had 30 idle and **only 4 during-b
samples per route**, so its tail estimates and the two runs' sampler pressure differ.

Server peak working set: **1469.4 MB after cold sync,
1470.7 MB at the end** (decimal MB, Windows PeakWorkingSet64).
Final DB size: **950,976,512 bytes**. Seeding was reused, not measured again.

Full mode now uses eight empty-replica b/d windows of the same newly enrolled device.
The b/d wall times sum active windows, and b latency quantiles are per catch-up (n=8).
B metric deltas span those windows plus their in-flight completions and delivery checks;
b has 750 accepted traffic ops, versus 100 in G1 and 50 in run7. Do not compare its aggregate
wall/hold totals as a single catch-up. Cold/a/c/e keep their original fleet workloads.

The scenario table (ms; digest columns are count × mean ms):

```text
scenario        wall s    p50 ms   p95 ms   p99 ms   max ms   busy%  waitp50  waitp95  waitp99  holdp95   dig-filt dig-plain
cold            193.79   10683.6  13097.7  14170.0  15620.6     100  2500.00  2500.00  2500.00   250.00  5490x10.6 4500x 0.6
a                70.48   35755.3  66993.0  69734.1  70379.9     100  1000.00  1000.00  1000.00   100.00  5490x11.1 4500x 0.6
c                30.01      30.9    101.8    177.9    889.3      85     0.05   100.00   250.00    10.00     0x 0.0    0x 0.0
b                 7.58     641.6   1120.5   1120.5   1120.5     110    25.00   500.00   500.00    10.00    40x13.7   24x 7.7
d:channel_page    7.58      18.7    289.0    457.1    617.2       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:follower_view   7.58       5.1    212.0    471.7    601.0       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
d:profile         7.58      11.7    296.7    368.5    468.2       0     0.00     0.00     0.00     0.00     0x 0.0    0x 0.0
e                72.73   35781.7  69261.4  71806.6  72599.2     100   500.00  1000.00  1000.00   100.00  5490x11.1 4500x 0.6
```

Writer lock by class (d is included in b; d rows are not independent metric deltas):

| Scenario | Class | Hold total s | Wait p95 ms | Hold p95 ms | Holds |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | catchup | 193.139 | 2500 | 250 | 1500 |
| cold | notifier | 0.003 | 2500 | 0.25 | 38 |
| cold | other | 0.186 | 0.05 | 250 | 1 |
| a | catchup | 70.314 | 1000 | 100 | 1500 |
| a | notifier | 0.001 | 1000 | 0.25 | 14 |
| a | other | 0.195 | 0.05 | 250 | 1 |
| c | ingest | 25.021 | 0.05 | 25 | 3000 |
| c | notifier | 0.357 | 100 | 250 | 6 |
| c | other | 0.136 | 100 | 0.1 | 3000 |
| b | catchup | 1.976 | 100 | 500 | 8 |
| b | ingest | 6.204 | 0.05 | 25 | 750 |
| b | notifier | 0.09 | 250 | 100 | 2 |
| b | other | 0.032 | 500 | 0.1 | 758 |
| e | catchup | 70.365 | 1000 | 100 | 1500 |
| e | ingest | 2.215 | 0.05 | 10 | 300 |
| e | notifier | 0.016 | 1000 | 25 | 15 |
| e | other | 0.211 | 1000 | 0.05 | 301 |

Reader pool by class (a lease returned before a credential promotion also counts here):

| Scenario | Class | Hold total s | Pool wait p95 ms | Hold p95 ms | Holds |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | other | 0 | 0.05 | 0.25 | 1 |
| a | other | 0 | 0.05 | 0.5 | 1 |
| c | other | 0.218 | 0.05 | 250 | 1 |
| b | rest_read | 2.446 | 10 | 10 | 1095 |
| b | other | 0.213 | 0.05 | 250 | 1 |
| e | other | 0 | 0.05 | 0.5 | 1 |

Wait/hold percentiles remain histogram bucket estimates; the top finite bucket is 10 s.
Writer busy% uses writer hold totals only. Reader holds can overlap each other and writes,
so their summed duration is not writer busy time. Scrapes now use a pooled reader (with
writer promotion for a due session refresh); window-boundary effects still apply.

| Scenario | Server hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames | Filtered digests count × mean ms | Plain digests count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 1440.8 | 3639924 | 0 | 0 | 0 | 0 | 20 | 5490 × 10.593 | 4500 × 0.567 |
| a | 558.7 | 0 | 0 | 0 | 0 | 0 | 20 | 5490 × 11.114 | 4500 × 0.616 |
| c | 0 | 0 | 3000 | 3000 | 5.34 | 1500 | 20 | 0 × 0 | 0 × 0 |
| b | 290 | 75865 | 750 | 750 | 5.35 | 1500.9 | 20 | 40 × 13.712 | 24 × 7.745 |
| e | 488.9 | 3516 | 300 | 300 | 4.65 | 1048.6 | 20 | 5490 × 11.084 | 4500 × 0.588 |

Queue high-water is still cumulative and sampled at dequeue; G2 retains the unbounded queue.

REST latency (ms); G1 during-b columns have **n=4** each:

| Route | G1 idle p50 / p95 | G1 during p50 / p95 | G2 idle p50 / p95 (n) | G2 during p50 / p95 / p99 (n) |
| --- | ---: | ---: | ---: | ---: |
| channel_page | 5.226 / 6.581 | 49.5 / 89.5 | 12.249 / 23.34 (240) | 18.659 / 288.991 / 457.132 (382) |
| follower_view | 0.334 / 0.497 | 54.3 / 146.7 | 1.301 / 3.845 (240) | 5.142 / 211.996 / 471.723 (344) |
| profile | 0.843 / 1.228 | 64.6 / 255.2 | 7.349 / 14.726 (240) | 11.738 / 296.672 / 368.49 (369) |

| Fleet measure | G1 | After G2 |
| --- | ---: | ---: |
| Cold wall s | 205.98 | 193.79 |
| Connect storm wall s | 69.85 | 70.48 |
| Fresh device catch-up ms | 656.79 | 641.6 |
| Reconnect storm wall s | 73.27 | 72.73 |
| Server peak MB | 1476.5 | 1470.7 |

Run8 **passed in 410.17 s**. Every one of the 1,500 devices matched the server's 3,330
(account, scope) digests twice at a stable seq, with zero pending/rejected ops, repairs,
unexpected closes or lagging verification rounds; verification took 26.71 s. The harness
removed `run8/`; `run8.log` / `run8.jsonl` remain beside run7's logs on F:. The preserved seed
DB SHA-256 remained identical. F: finished with 24.5 GiB free, above the 5 GB floor throughout.

**The lock split is demonstrated, not a tail-latency win.** Across eight b/d windows,
**1,095 REST reader leases took zero writer acquisitions**, with **10 ms pool wait p95** and
10 ms read hold p95. G1's 12 REST acquisitions waited on the writer (250 ms p95). The held-writer
HTTP regression independently checks this isolation. Run8's REST medians are lower than G1,
but its much better sampled HTTP tails are **worse**: p95 channel 289.0, follower 212.0,
profile 296.7 ms (G1 89.5/146.7/255.2, with just four observations each). Idle p95 is now
23.3/3.8/14.7 ms under eight samplers. Pool wait/hold is not the entire request; this does
**not** establish that end-to-end REST reads are immune to a catch-up's scheduling/CPU effects.
The leftover blocking async socket work is a follow-up; it was not moved into G3's snapshot
catch-up or redesigned here. The owner/orchestrator should not read G2 completion as a claim
that these HTTP tails meet the product budgets or that the cause of every delay was isolated.

**Fleet comparison:** cold wall time was 193.79 s versus 205.98 s at G1 (run7 was 180.13 s,
showing local run variation). Connect storm was slightly worse, 70.48 versus 69.85 s.
Reconnect storm was effectively unchanged, 72.73 versus 73.27 s; its per-device p95 was
69.26 versus 68.93 s. Eight fresh catch-ups had median **641.6 ms**, p95/max **1,120.5 ms**;
G1 had a single 656.8 ms observation, so it supplies no comparable fresh-device tail.
Steady message p95 remained worse (**101.8 versus 85.3 ms**), as did p99 (177.9 versus 134.7).
Run8 peak memory was slightly lower (1,470.7 versus 1,476.5 MB), while run7 was higher
(1,492.4 MB): there is no demonstrated consistent memory improvement, and every run exceeds
the 955 MB VPS. Digest recomputation, per-device fan-out, unbounded queues, blob buffering
and serial notification pushes remain G3 work. The full 2 M-op and UI/device budgets remain
unverified; the reconnect budget is still missed in a fleet storm.

Validation: the module move passed full non-Android `verify.py` (318 s). The Db implementation
passed `verify.py --changed=HEAD` (164 s), including unchanged existing assertions plus the new
real-WAL/read-only/snapshot/pool-exhaustion/memory-fallback and HTTP credential/expiry/cache-repair
regressions. The eight-window harness passed a three-window smoke run and its changed gate
(163 s). Both ignored full runs passed separately as above. No Android gate, deploy, live-server
operation or push was run, and no dependency was added. DECISIONS.md remained untouched as
instructed; the suggested §Versions replacement is in "Server and SQLite" above.

### VPS-shaped baseline (G3 first half, before incremental digests)

2026-11-15, gpt-6.1-sol. G2 review fixes are `497453f2`; optional worker count and load shape
are `9e791784` (preserved as WIP during the session pause; both runs below have since passed). Same preserved 500k seed, 500 accounts / 1,500 devices, cold waves of
100, eight concurrent REST samplers and eight b/d windows, 30 s at 100 messages/s. The whole
`verify.py --changed=HEAD` gate and a small VPS-shaped load passed before these runs. No build,
gate or other load ran beside either measurement. Both full runs converged twice against the
full server reference with no repairs, rejected ops or unexpected closes, and deleted their run
copies after saving the JSON/logs under `F:/DunBuild/revisit-scratch`.

**These VPS-shaped numbers are the baseline that counts from here on.** The real server remains
a child process; `worker_threads=1` selects one async worker, and the harness sets Windows
process affinity to mask **1** for the server and **4094** for all harness threads. The Linux
path uses `taskset -apc` to apply disjoint allowed CPU lists to every existing thread (not run
on this Windows machine). This is one logical CPU, loopback and a Windows working-set peak in
decimal MB; it is not a production VPS measurement or a RAM cap. Memory is printed against its
955 MB. The PC-shaped run keeps default workers/affinity for comparison with G1/G2. Linux peak
RSS reporting is now decimal MB too (previously it divided KiB by 1024 and labelled that MB).

Seed schema is 25 here; no migration was required. Startup is reported separately below. Seed
SHA-256 before and after both runs remained
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3`.
F: was checked before each full run and stayed above the 5 GB stop floor. Histogram quantiles
are bucket estimates; latency quantiles are harness samples. Queue high-water is still sampled
at dequeue and cumulative, not a bounded-queue guarantee.

#### VPS-shaped baseline (run9-vps)

Peak server memory **1377.0 MB / 955 MB (144.2%)**; after cold sync 1375.5 MB. Final DB 951,308,288 bytes. Startup including copied-DB upgrade: 0.528 s.

| Scenario | Wall s | p50 ms | p95 ms | p99 ms | Max ms | Writer busy % | Writer wait p95 ms | Hold p95 ms | Filtered count × mean ms | Plain count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 279.12 | 15796.4 | 23748.8 | 24920.6 | 24970.8 | 93.8 | 0.05 | 500.00 | 5490 × 14.340 | 4500 × 0.759 |
| a | 80.53 | 42637.2 | 76466.8 | 79805.5 | 80388.4 | 99.0 | 0.05 | 100.00 | 5490 × 12.638 | 4500 × 0.661 |
| c | 30.02 | 54.6 | 567.8 | 1065.0 | 1401.0 | 77.6 | 0.05 | 25.00 | 0 × 0.000 | 0 × 0.000 |
| b | 9.56 | 829.0 | 1393.5 | 1393.5 | 1393.5 | 89.7 | 0.05 | 25.00 | 40 × 11.746 | 24 × 7.591 |
| d:channel_page | 9.56 | 106.1 | 531.5 | 581.5 | 585.3 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:follower_view | 9.56 | 118.7 | 468.2 | 577.6 | 578.2 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:profile | 9.56 | 118.7 | 408.4 | 511.7 | 516.4 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| e | 123.31 | 82607.1 | 118987.5 | 122349.9 | 123045.5 | 98.8 | 0.05 | 250.00 | 5490 × 18.817 | 4500 × 1.082 |

REST samplers (8 concurrent; eight fresh-replica catch-ups):

| Route | Idle p50 / p95 ms | During p50 / p95 ms | Idle / during samples |
| --- | ---: | ---: | ---: |
| channel_page | 12.9 / 39.9 | 106.1 / 531.5 | 240 / 186 |
| follower_view | 4.3 / 17.4 | 118.7 / 468.2 | 240 / 147 |
| profile | 7.7 / 21.6 | 118.7 / 408.4 | 240 / 165 |

Writer and reader leases (wall windows are the main table above; d is included in b):

| Scenario | Connection / class | Hold s | Wait p95 ms | Hold p95 ms | Leases |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | writer / catchup | 261.560 | 0.05 | 500.00 | 1500 |
| cold | writer / notifier | 0.008 | 0.05 | 0.25 | 56 |
| cold | writer / other | 0.271 | 0.05 | 500.00 | 1 |
| cold | reader / other | 0.000 | 0.05 | 0.25 | 1 |
| a | writer / catchup | 79.506 | 0.05 | 100.00 | 1500 |
| a | writer / notifier | 0.001 | 0.05 | 0.25 | 16 |
| a | writer / other | 0.202 | 0.05 | 250.00 | 1 |
| a | reader / other | 0.000 | 0.05 | 0.50 | 1 |
| c | writer / ingest | 22.973 | 0.05 | 25.00 | 3000 |
| c | writer / notifier | 0.325 | 0.05 | 250.00 | 6 |
| c | reader / other | 0.519 | 0.05 | 0.25 | 3001 |
| b | writer / catchup | 1.867 | 0.05 | 500.00 | 8 |
| b | writer / ingest | 6.668 | 0.05 | 25.00 | 950 |
| b | writer / notifier | 0.042 | 0.05 | 25.00 | 2 |
| b | reader / rest_read | 1.025 | 0.05 | 10.00 | 498 |
| b | reader / other | 0.335 | 0.05 | 0.25 | 959 |
| e | writer / catchup | 119.281 | 0.05 | 500.00 | 1500 |
| e | writer / ingest | 2.251 | 0.05 | 25.00 | 300 |
| e | writer / notifier | 0.010 | 0.05 | 0.25 | 25 |
| e | writer / other | 0.230 | 0.05 | 250.00 | 1 |
| e | reader / other | 0.035 | 0.05 | 0.25 | 301 |

| Scenario | Hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 174.37 | 3639924 | 0 | 0 | 0.000 | 0.0 | 20 |
| a | 53.00 | 0 | 0 | 0 | 0.000 | 0.0 | 20 |
| c | 0.00 | 0 | 3000 | 3000 | 4.440 | 1500.0 | 20 |
| b | 233.43 | 75872 | 950 | 950 | 4.375 | 1500.9 | 20 |
| e | 79.51 | 3558 | 300 | 300 | 4.490 | 987.9 | 20 |

#### PC-shaped baseline beside it (run10-pc)

Peak server memory **1488.2 MB / 955 MB (155.8%)**; after cold sync 1485.7 MB. Final DB 950,759,424 bytes. Startup including copied-DB upgrade: 0.516 s.

| Scenario | Wall s | p50 ms | p95 ms | p99 ms | Max ms | Writer busy % | Writer wait p95 ms | Hold p95 ms | Filtered count × mean ms | Plain count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 191.41 | 10698.6 | 12676.6 | 13513.0 | 14795.7 | 99.8 | 2500.00 | 250.00 | 5490 × 10.598 | 4500 × 0.549 |
| a | 69.09 | 35438.3 | 65789.7 | 68398.0 | 69023.0 | 100.2 | 1000.00 | 100.00 | 5490 × 10.891 | 4500 × 0.615 |
| c | 30.01 | 26.3 | 79.9 | 105.1 | 212.1 | 79.9 | 100.00 | 25.00 | 0 × 0.000 | 0 × 0.000 |
| b | 6.55 | 516.8 | 917.3 | 917.3 | 917.3 | 105.9 | 500.00 | 25.00 | 40 × 12.198 | 24 × 7.288 |
| d:channel_page | 6.55 | 17.3 | 176.5 | 442.5 | 564.5 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:follower_view | 6.55 | 3.0 | 125.0 | 218.2 | 405.2 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:profile | 6.55 | 10.2 | 162.6 | 316.1 | 462.9 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| e | 72.55 | 35180.5 | 68450.6 | 71619.4 | 72432.2 | 100.2 | 1000.00 | 100.00 | 5490 × 11.041 | 4500 × 0.620 |

REST samplers (8 concurrent; eight fresh-replica catch-ups):

| Route | Idle p50 / p95 ms | During p50 / p95 ms | Idle / during samples |
| --- | ---: | ---: | ---: |
| channel_page | 11.1 / 19.4 | 17.3 / 176.5 | 240 / 499 |
| follower_view | 1.4 / 4.5 | 3.0 / 125.0 | 240 / 463 |
| profile | 6.6 / 12.5 | 10.2 / 162.6 | 240 / 481 |

Writer and reader leases (wall windows are the main table above; d is included in b):

| Scenario | Connection / class | Hold s | Wait p95 ms | Hold p95 ms | Leases |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | writer / catchup | 190.722 | 2500.00 | 250.00 | 1500 |
| cold | writer / notifier | 0.003 | 2500.00 | 0.25 | 38 |
| cold | writer / other | 0.205 | 0.05 | 250.00 | 1 |
| cold | reader / other | 0.000 | 0.05 | 0.25 | 1 |
| a | writer / catchup | 69.030 | 1000.00 | 100.00 | 1500 |
| a | writer / notifier | 0.001 | 1000.00 | 0.25 | 14 |
| a | writer / other | 0.217 | 0.05 | 250.00 | 1 |
| a | reader / other | 0.000 | 0.05 | 0.50 | 1 |
| c | writer / ingest | 23.747 | 100.00 | 25.00 | 3000 |
| c | writer / notifier | 0.236 | 50.00 | 100.00 | 6 |
| c | reader / other | 0.536 | 0.25 | 0.25 | 3001 |
| b | writer / catchup | 1.844 | 100.00 | 500.00 | 8 |
| b | writer / ingest | 5.067 | 500.00 | 25.00 | 650 |
| b | writer / notifier | 0.026 | 25.00 | 50.00 | 1 |
| b | reader / rest_read | 3.141 | 10.00 | 10.00 | 1443 |
| b | reader / other | 0.292 | 10.00 | 0.25 | 659 |
| e | writer / catchup | 70.272 | 1000.00 | 100.00 | 1500 |
| e | writer / ingest | 2.244 | 1000.00 | 10.00 | 300 |
| e | writer / notifier | 0.014 | 1000.00 | 25.00 | 15 |
| e | writer / other | 0.197 | 25.00 | 250.00 | 1 |
| e | reader / other | 0.023 | 0.05 | 0.25 | 301 |

| Scenario | Hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 1416.43 | 3639924 | 0 | 0 | 0.000 | 0.0 | 20 |
| a | 545.70 | 0 | 0 | 0 | 0.000 | 0.0 | 20 |
| c | 0.00 | 0 | 3000 | 3000 | 5.024 | 1500.0 | 20 |
| b | 265.25 | 75854 | 650 | 650 | 4.924 | 1500.9 | 20 |
| e | 493.38 | 3381 | 300 | 300 | 4.694 | 1076.9 | 20 |

The single async worker removes most measured mutex waiting by running the SQL holders one
at a time, but it also prevents unrelated handlers from being polled during each catch-up.
Small lock-wait histograms therefore do not establish small request tails. Catch-up is still
built and queued under the writer, every warm reconnect still scans each scope for its digest,
and memory remains above 955 MB. G3's second half still owns scheduling, paging and backpressure.

#### For the second half of G3

- Keep the writer's ordering through the catch-up tail / peer registration, while paging from a
  read snapshot on blocking threads. Nearly all current sync SQL still blocks async workers.
- Bound the socket queue and measure its true enqueue peak: the current sampled dequeue depth
  does not explain or cap the process's memory peak.
- Fan-out still visits every peer and rechecks scopes per device.

### Incremental digest implementation and invalidation audit (G3a)

`digests.rs` keeps the full `scope_digest` row for each (scope, account), plus up to four D-075
window cutoffs beside it (a phone and a browser of one account usually ask with different ones).
Migration 0026 creates the disposable table and three narrow
indexes (`op_target_ref`, `op_parent_ref`, `channel_parent_message`) used to detect late sends;
migration 0027 adds `used_at`, the per-pair counter that orders those cutoffs. A miss refolds
with the unchanged `visibility::visible_digest_in` reference, inside a savepoint on the writer.
A read-only snapshot can read or refold but never fill. Every row carries the scope's max seq:
a stale watermark is a miss, never an answer. The SQLite integer count is checked when written
and converted back to the core's u64 on read; the schema enforces a nonnegative count and a
16-byte XOR. No dependency was added.

`project::after_insert` surrounds projection with invalidation and incremental maintenance, so
normal ingest, server-derived ops (including poll tallies), imports and restore accepts use the
same path. The op, its projection and the digest changes share the existing writer transaction
and per-op savepoint: duplicates contribute nothing and a failed/rolled-back op undoes its cache
changes too. After an ordinary append, each warmed row adds the id iff the exact visibility and
window rules allow it, and advances its watermark even when it excludes the op.

Visibility cases traced from `visibility.rs`, `perms.rs`, `project.rs` and `ingest.rs`:

| Later change / dependency | Cache treatment |
| --- | --- |
| `space.create`, `space.set`, `space.join`, `space.leave`, `space.set_role`, `space.set_roles`, `space.set_permission`, `space.set_sharing` | Invalidate space rows. Includes membership vs guest status, scope grants/removals, custom/base role permissions, whole-space `view`/`history`, the current stretch's `joined_at` (D-133), and owner/kind dependent rules. Sharing/renames are conservatively included even when they only affect views. |
| Every `channel.*` kind | Invalidate space rows. Includes creation of an unknown channel, inherited thread permissions and its parent, overrides granting/revoking guest access, special owner-only channels, archive/delete/restore and renames. |
| A late `message.send` / `message.forward`, duplicate create or existing subject; earlier edits, reactions, handovers/checklists or threads under its id | Invalidate space rows. Global indexed `entity_id`, `$.message_id`, `$.target_id`, `$.parent_message_id` and projected thread-parent checks find the earlier dependencies before projection, including refs accepted while their target was unknown (`backfill_for_public_send` and more). |
| A send/forward with attachments; `message.edit`, delete/restore and other message changes | Invalidate space rows before changing the message or its attachment links. Accounts can gain/lose earlier attachment ops and thread descendants when a message's visibility, channel, parent, received time or links change. Conservative even for text-only edits or LWW losers. |
| Completely new send/forward without files or earlier references | Increment warmed rows exactly; no invalidation. A connect/reconnect itself also never invalidates. The storm regression checks that ordinary sends retain every warmed row. |
| Message pin/unpin/poll tally; reaction, read, attachment metadata, handover/checklist ops | Append using `op_visible_to`. Those projections do not alter the message/channel/member/history/link lookups for earlier ops. A later target/channel/link arrival is covered above. Own ops always remain readable; others' read marks remain excluded. |
| D-075 cutoff unchanged / changed (forward or backward) | Update every warmed full and window row on append, each by its own cutoff. A new cutoff is refolded and stored beside the pair's other ones after a reference refold; a fifth evicts the pair's least recently used cutoff, so rows stay bounded and the full row is never evicted. Non-space digests are never window-filtered. |
| Purge | Clear all rows in the same transaction as payload erasure, before the rebuild. Keeping op ids keeps plain/own counts and XORs, but erasing message projections can change another account's filtered subset, so retaining its old digest would be wrong. |
| Upgrade, in-place or swapped rebuild, restore | Migration starts empty. Rebuild clears the table and skips cache maintenance while replaying, ending empty. Restore verification permits the disposable cache to differ from its emptied rebuild; it still compares the authoritative projections, and opening the restore window clears the restored cache. Replayed ops then follow normal maintenance. |

Invalidation deliberately crosses space boundaries: attachment ids can be reused in another
space by their owner, and an offline reference can precede a target created elsewhere. Clearing
space rows is conservative and safe; account/server rows survive. Ordinary sends and storms do
not perform that clearing.

That table above is G3a's *predicate* (which kinds are risky) and it is still what decides the
witness and the checkpoint; G3b narrowed **which rows** each of those kinds drops — everyday acts
(edits, deletes, archives, renames, settings, poll closes) now drop none, and the rest drop only
the accounts whose answers can have moved (`digests::invalidate`). The authoritative table is
"Rule-deletion check (G3b)" below. This first version favors exactness over retaining unaffected space
rows during permission/history/visibility churn; narrowing those invalidations can follow if
measurements call for it (G3b did narrow them — see below). Follows, buckets, profile/sharing policies and notifier releases change
REST/views, not the raw-op visibility predicates; their account-scope ops increment normally.
Future physical op rewrites or compaction must invalidate/update this cache in their transaction.

The 500k old-seed migration probe took 65.013 s including pre-migration backup and backfill.
The first post-change full load consequently hit the helper's 30 s socket-start deadline before
measuring a scenario; its disposable copy was removed, with the pristine seed unchanged.
`load.rs` now detects a pending migration and runs/times the normal `migrate` CLI on the copy
before waiting for the socket. Startup/upgrade costs remain outside scenario timings and are
printed separately; no reconnect or request budget was relaxed.

The property test found and shrank one missed dependency to three ops: two creates of the
same thread naming different unknown parents, then the first parent arriving in another scope.
The current channel row named only the second parent, but `visible_with` tests each historical
create's own payload. Late sends must therefore check `$.parent_message_id` in the log as well
as the projected channel. Migration 0026 adds that index; the minimized sequence is a named
regression and a saved proptest seed. This was an implementation defect caught before commit.

Proof: every chaos step checks stored rows against independent full refolds in one SQLite
snapshot, including window rows; final load settling checks stored rows and still compares every
device to full reference digests. A shrinking property test covers random arrival/HLC orders,
asides, late edits/sends/forwards, attachments, threads, reactions, channel/space permission and
history changes, roles, joins/leaves and deletion/restoration. Lifecycle regressions exercise
migration, read-only misses, window replacement, transaction rollback, backup/restore, purge and
both rebuild paths. Aggregate `chorus_digests_total` counters expose table answers, refolds and
actual rows dropped; like other process counters they include attempted work later rolled back.

#### Order-independent projectors (G3b)

Astra's HIGH finding: the special projector for `space.set_roles` overwrote `space.roles` on
**arrival**, while the generic entity fold (`space.set`, and a rebuild) uses the core's per-field
LWW (HLC, then the first applied). Two definitions arriving newest-first therefore left the table
holding the *older* one; a later rename refolded the space by the core rule, flipped `roles`, and
the narrowed invalidation (which dropped nothing for a rename) kept a digest that excluded the now
visible message — a device could end incomplete while matching. The same held for `space.set_role`
(a role assignment) and, harmlessly, for `highlight.reorder`.

Every special projector was checked against the core fold and the class fixed:

| Projector | Order-independent because |
| --- | --- |
| `space.set_roles`, `space.set_role` | the winner's clock and op id are kept on the projected row (`roles_hlc`/`roles_op`, `role_hlc`/`role_op`; migration 0028, provisional) and an op writes only when its `(hlc, id)` beats the stored pair: the greatest HLC wins and an equal HLC goes to the **smallest op id**, which is exactly what the fold keeps (`model::dedupe` applies ascending `(hlc, id)`; `lww::Clocks::wins` is a strict `>`). One primary-key read, no scan of the log. |
| `channel.set_permission`, `space.set_permission`, `handover.ack`, `checklist.set`, `message.poll_tally`, `post.poll_tally`, `field.set_value`, `poll.vote`, `pref.set` | `newer_than_stored` compares the stored HLC (fixed-width, so text order is HLC order) and only the winner writes; on an exact tie the first applied keeps it, as the core does. |
| `space.set_sharing`, `front.review_resolve` | per-field clocks from `lww::apply_fields`, or a refold from the log. |
| `message.poll_close`, `post.poll_close` | the earliest close wins in any order (D-136), as the core model does. |
| `poll.nudge` | the SQL guard compares HLCs per (poll, account, member). |
| `follow.request` | fills `target_account_id` only when it is null (idempotent). |
| `read.mark` / `read.set` | refolded from the log (`read_state_scan`). |
| `highlight.reorder` | the same stored-winner rule as the roles (`sort_hlc`/`sort_op`); it is a display key, never a predicate. |
| `message.pin`/`unpin`, `follow.*` (rest) | the generic entity fold. |

Astra's follow-up review of `76f5518a` found that first fix still decided an exact tie by arrival
(`seq`): of two ops with the SAME HLC, the first to arrive won, while the core fold and a rename's
refold keep the smaller op id — so a role denial could lose to a grant, and reversing arrival
changed who could see the space. The winner queries also grew with the log (a reorder's `EXISTS`
scanned every earlier reorder of every account: 195 ms at 200 000, under the single writer). Both
are now the same mechanism: the winning op's clock and id live on the projected row (`space`:
`roles_hlc`/`roles_op`; `space_member`: `role_hlc`/`role_op`; `highlight`: `sort_hlc`/`sort_op`;
migration **0028, provisional** — the seed branch adds 0031, so the number is renumbered at merge).
`project::special` reads that pair, parses the clock and compares as a clock (`lww_beats`), and
writes value + pair only when it wins; a rebuild replays the log through the same rule, and
`prepare` (the fold a `space.set` rename runs) carries the pair it just chose, because it rewrites
`roles` too. The migration backfills all three pairs from the log — greatest HLC, smallest id at an
equal HLC — and rewrites the value the old arrival-order projector may have picked. Its own
`ORDER BY hlc DESC, id ASC` uses text, which is clock order: the HLC string is fixed-width
(`{:012x}-{:04x}-{:08x}`) and `chorus_core`'s `string_order_equals_clock_order` proptest pins that;
the projector itself parses the stored clock and compares `Hlc`s.

**A missing row is the same rule's other half** (Hydrogen, `76f5518a`): `space.set_role` and
`highlight.reorder` wrote with an `UPDATE`, so a write that arrived **before** the `space.join` /
`highlight.add` it applies to updated nothing, and the later add then wrote the default (role
`member`, a null sort key) — while the core fold keeps the field whichever order it sees. Both now
write through `INSERT .. ON CONFLICT` as an invisible placeholder: `space_member` gets its `role`
and role pair with `joined_hlc` NULL, so `is_present` is 0, it grants no `scope_access`, and every
read that must not see a non-member filters `is_present` (`spaces::list`'s guest check is reached
only through `scope_access`); the later join's `element_set` writes only the clock columns
(`joined_hlc`/`left_hlc`, `joined_at`), so the role survives. `highlight` works the same way with
`added_hlc` NULL until its add. Test:
`projection::a_role_and_a_reorder_before_their_add_give_the_same_row_in_both_orders` — one
database per arrival order, the two rows identical in everything the fold owns (`joined_at` is a
receipt time by D-133, so it is asserted only to be present), equal to `model::project` and to a
rebuild; on the parent the write-first order ends with role `member` and a null sort key.

Proof: `projection::an_equal_clock_write_keeps_the_smallest_op_id_whatever_the_arrival_order` runs
all three kinds × both arrival orders × both id orders (12 cases) and requires live ==
`chorus_core::model`'s fold == `project::rebuild`, with the winning clock and id stored; it fails if
the projector keeps the first arrival. `projector_scale::a_reorder_costs_its_own_work_not_the_reorder_history`
builds 200 000 reorders of one highlight, replays them, and times one more: **0.028 ms with no
history, 0.027 ms with 200 000**, against **195 ms** for the old `EXISTS` on the same history.

The first finding's other proofs still stand:
`incremental_digests::an_older_role_definition_arriving_last_cannot_undo_a_newer_one` is Astra's
exact sequence (role definition at HLC 200 granting `view`, an offline HLC-100 one arriving
after it, warm digest, rename, refold); it fails on `49ebfc64` and passes now, and it also asserts
the incremental role projection equals `project::rebuild`'s. `an_older_role_assignment_arriving_last…`
does the same for `space.set_role`. `tests/ingest_fuzz.rs::malformed_ops_never_fail_a_batch` now
reassigns each batch's clocks in reverse rank, so every case arrives in the wrong order relative to
its HLCs, and still requires every table to equal a rebuild. The narrowed-rule property test's
generator no longer ties the space to the permission flag (so opposing role definitions can land in
one space) and scrambles its HLCs against arrival order with occasional ties.

The rule this forces: an op that runs the generic fold of a *space* must drop the rows of the
accounts whose answers that space can affect, because the fold recomputes every space column —
`roles` among them — and a projector that is not provably identical to the fold can move a
visibility input. `digests::invalidate` therefore drops present members' and owner's space rows for
`space.set` (it used to drop nothing). `channel.set`/`archive`/`unarchive`/`delete`/`restore` stay
no-drop: the channel row is written only by the generic fold, its visibility inputs
(`space_id`/`kind`/`parent_message_id`) are create-only, and no predicate reads `archived_at` or
`deleted_at`. The `message.*` no-drop kinds are the same case on the message row.
**One predicate, three questions (Hydrogen C1, C3).** `visibility_changing` is now only "may this
change which earlier ops someone can see": the eleven kinds proved not to move a predicate input
(`space.set_sharing`, `channel.set`/`archive`/`unarchive`/`delete`/`restore`, a plain
`message.edit`, `message.delete`/`restore`, `message.poll_close`, pins, tallies) no longer bump the
witness or force a scope recompute; anything unrecognised in a space stays risky. `scope_changing`
is the separate, narrower question the fan-out index asks (space-level ops, a guest's
`channel.set_permission`, and now `channel.create`), so an ordinary edit or permission change no
longer costs a `scopes_of` query per connected account. `digests::invalidate` lists every no-drop
kind explicitly and every unknown `channel.*`/`message.*` default is now "drop everywhere", so a
kind added later is safe until someone proves it. The property test's generator chooses the space
and the account independently of its flag (opposing role definitions in one space) and scrambles
HLCs against arrival order with occasional ties.

**A guest's early override (Hydrogen, `76f5518a`).** An account override on a channel that does not
exist yet granted nothing: `perms::refresh_guest` finds it only by joining `channel_permission` to
`channel`, and the `channel.set_permission` projector calls it only when that join yields a space.
Nothing asked again when the channel arrived, so the guest never got the space — and a connected
guest's socket never received a `Scope` frame for it, before or after. Two changes make the late
create complete the early override: `project_insert` refreshes the channel's account-target
overrides after a `channel.create` projection (`refresh_channel_guests`), and `scope_changing`
includes `channel.create`, so connected accounts' scope lists are recomputed and the fan-out index
rebuilt. Tests: `projection::a_guest_override_before_its_channel_grants_the_scope_when_the_channel_arrives`
(the grant appears only with the create) and
`sync_e2e::a_guest_override_before_its_channel_streams_once_the_channel_arrives` (a live guest gets
the `Scope` frame, the channel op and then a message; with only one of the two changes it fails at
"the created channel grants the early override").

**A special channel is the one thing the early override must not reach** (Hydrogen's follow-up):
`special_denied` refuses an override on a special channel, but an override that named the channel
*before it existed* cannot see what it will become. `refresh_guest`'s EXISTS now counts only normal,
live text channels (`special IS NULL`, not a thread, not deleted), mirroring `special_denied`, so a
`channel.set_permission` that is later answered by a Notes (or Handover) channel create, or by a
thread, grants nothing — no `scope_access`, no `Frame::Scope`, no `space.create`/`space.set` ops, no
row in `GET /spaces`. Test:
`projection::an_early_override_does_not_share_a_special_or_thread_channel` (the Notes channel and a
thread grant nothing; a normal channel in the same space still grants).
#### Rule-deletion check (G3b)

Two reviews found that the first version of `tests/incremental_digests.rs` proved less than it
claimed: the property test passed a new window cutoff every step, so the row it compared was
always a miss (a recompute against a recompute), comparisons ran on an empty cache after every
invalidating op, and several invalidation rules had no test that could fail.

**G3b narrowed which rows each rule drops.** Until now any "risky" op deleted every `space:*` row
for every account, so everyday acts (an edit, a delete, an archive) threw away every device's
digest and the next reconnect refolded the whole log — the cost incremental digests exist to
remove. `before_project` then kept its witness and its set of risky kinds exactly as they were
(see "no behaviour a client can see changes": the paged catch-up restarts on any of them) and only
the deletion is narrowed, in `digests::invalidate`. Two facts decide every rule:

- **What visibility reads.** `visibility.rs` answers from: `space.owner_account_id`,
  `space.kind`, `space.roles`, `space_member.is_present/role/joined_at`, `space_permission`,
  `channel_permission`, `channel.space_id/kind/parent_message_id/special`, `message.channel_id/
  visibility/received_at/account_id`, and `item_attachment`. `perms.rs` reads those same rows
  (plus nothing else). No predicate reads `space.set`'s fields, a channel's name/settings/
  `archived_at`/`deleted_at`, a message's text, `deleted_at` or a poll's state, and `kind`,
  `space_id`, `parent_message_id` and a message's `visibility` are **create-only**
  (`op::validate` refuses them on a `Set`/`Revise`), so those ops change no input at all.
- **Scopes are not isolated.** An op in scope T can name a message, channel or file of scope S
  while it is unknown (`foreign_space` only checks what is already projected), and its visibility
  is then decided by S's permissions. So a drop is "every space scope, for these accounts" unless
  the op changes no visibility input. The property test found exactly this the first time it ran
  with the narrower version: a `space.set_roles` in one space changed an op's visibility in
  another, because the other scope's op named a message of the first.

| Op (kind) | What it drops now | Why exactly that (from `visibility.rs`, `perms.rs`) | Fails when narrowed one step further |
| --- | --- | --- | --- |
| Gate: the op's scope is not `space:*`, or no row is stored | nothing; returns before any lookup | no account- or server-scope kind starts with `space.`/`channel.`/`message.`, and no account/server-scope op is read by a space's visibility at all (follows, buckets, blocks, prefs change views and notifications, not predicates) | — (work-saving gates) |
| `space.join`, `space.leave` | every `space:*` row **of the named account** (all accounts if the payload names none) | `perms::is_member`, `can_sql`'s `space_member` join and the history rule's `joined_at` change for that account only; other accounts' answers do not read its membership | drop nothing: `new_message_storm_preserves_warmed_rows_and_rollback_preserves_digests` (the leave) and the proptest |
| `space.set_role` | every `space:*` row of the named account | a role assignment changes that account's base set and role overrides, for this space's items | drop nothing: proptest |
| `space.set_roles` | every `space:*` row of this space's **present members and owner** | a role definition is read as each holder's base set (`base_sql`); the owner's rows are dropped with them (harmless, one query) | only the op author's row: `space_role_definition_and_assignment_hide_earlier_messages` and the proptest |
| `space.set_permission`, account target | every `space:*` row of that account | `can_space_sql`'s account-level override, and it is the only level a guest is affected by | drop nothing: `a_guest_override_reveals_earlier_channel_messages` and the proptest |
| `space.set_permission`, role or everyone target | every `space:*` row of present members and owner | `can_space_sql`'s role levels; a guest has no role, so `role IS NULL` returns before any role rule and a guest cannot be affected | only the op author's row: `a_space_history_denial_hides_messages_from_before_a_rejoin` |
| `space.set` | every space row of the space's **present members and owner** | the op runs the generic fold of the whole space row, which recomputes `roles` (read by `perms.rs`) as well as names/settings; the projectors are order-independent now, but a refold is where a future visibility column would appear | only the op's own space's rows, or nothing: the proptest and `settings_sharing_archive_and_edits_keep_every_warm_row_and_a_rename_drops_them` |
| `space.set_sharing` | **nothing** | its fields are a view/notification policy, never a predicate, and its own projector keeps per-field clocks | — (the proptest compares every pair after it) |
| `reaction.add`, `reaction.remove`, `read.mark`, `read.set`, `attachment.create`, `attachment.set`, `handover.ack`, `checklist.set` | **nothing**, and the witness does not move either | the rows they write are read by no predicate: a reaction, an ack and a checklist tick travel with their message (`visibility.rs` asks about the message; `visible_attachment_sql` joins `item_attachment` to `message`, so an attachment's own columns decide nothing), and a read mark is the account's own state and reaches nobody. They used to take the unknown-kind default (`Ok(true)`): the witness moved for every one of them and every catch-up segment staged at that moment was discarded for nothing — a read mark is one op in ten at 2 M ops (D8) | — (the proptest compares every pair after each; the witness side is `ordinary_space_kinds_leave_the_witness_alone_and_an_unknown_one_drops_every_row`) |
| `space.create` | every `space:*` row | the space row decides whether this space's items are visible at all — to members, the owner **and** guests (`can_sql`'s join on `space`), and to other scopes' ops that name them | drop nothing or only members: proptest |
| any **other** space-scoped kind (including one added later) | every `space:*` row | a kind nobody proved is exactly where a new visibility input would appear, so it is risky in `visibility_changing` and must drop every row: the witness has already moved, and a surviving row would be a stale answer behind it. `invalidate`'s final branch used to return 0 here — "not space-, channel- or message-scoped" — which no kind reaching it is, since `visibility_changing` only says yes for `space:*` | drop nothing: `ordinary_space_kinds_leave_the_witness_alone_and_an_unknown_one_drops_every_row` (an unproven `poll.cast`) |
| `channel.create` | every `space:*` row | a channel that did not exist becomes visible to members and owner, and a repeat create can move an id an old or forged log already had elsewhere (`foreign_space` refuses it now, a pre-check log can still be replayed) | drop nothing: `a_late_channel_create_reveals_messages_that_named_it` and the proptest |
| `channel.set_permission`, account target | every `space:*` row of that account | `can_sql`'s account override decides `view`/`history` for it, for this space's channels, threads and messages | drop nothing: `a_guest_override_reveals_earlier_channel_messages` and the proptest |
| `channel.set_permission`, role or everyone target | every `space:*` row of present members and owner | `can_sql`'s role levels; guests are answered before any role rule | only the op author's row: `renames_settings_sharing_archive_and_edits_keep_every_warm_row` |
| `channel.set`, `channel.archive`, `channel.unarchive`, `channel.delete`, `channel.restore` | **nothing** | the create-only fields cannot change, and no predicate reads a channel's name, settings, `archived_at` or `deleted_at` | — (the narrowing; asserted by `renames_settings_sharing_archive_and_edits_keep_every_warm_row`) |
| `message.send`, `message.forward` that are risky (a file, or an earlier reference to the id) | every `space:*` row | the message becomes visible, its `attachment.create` op can live in another space, and an op elsewhere that named it becomes visible with it | any narrowing: the five `late ...`/`attach` regressions and the proptest |
| `message.edit` whose payload carries `attachments` | every `space:*` row | the link set changes; the `attachment.create` op it reaches can be in another space | any narrowing: `a_message_edit_that_links_a_file_reveals_the_earlier_attach_op` |
| other `message.*` (edit without `attachments`, delete, restore, `poll_close`; `pin`/`unpin`/`poll_tally` were never risky) | **nothing** | `visibility`, `channel_id`, `received_at`, `account_id` and a thread's parent are create-only, the text is not read, and no predicate reads `deleted_at` or a poll's state | — (the narrowing; the proptest compares every pair after these ops) |

**The witness was narrowed later (the 76f5518a review).** `visibility_changing` returned `Ok(true)` for
everything it did not recognise in a space, and an unrecognised kind reached `invalidate`'s last
branch, which returned 0 rows. So the eight everyday kinds above both moved the witness (every
in-flight catch-up segment staged at that moment was thrown away) and dropped nothing. They are now
listed as proven no-effect, so they move no witness; and the last branch of `invalidate` is
`everywhere()`, because every kind that reaches it is space-scoped and unproven — the one place a
new visibility input would appear, where a surviving row would answer from before the witness moved.
The table's witness assertions are
`ordinary_space_kinds_leave_the_witness_alone_and_an_unknown_one_drops_every_row`.

The property test now keeps **five spaces warm for four accounts**: three shared spaces with all
three accounts present in each, a DM with account 2 in it, and the owner's internal space with a
special channel and one message in it (`can_sql`'s `dm`/`internal`/`special` branches), plus the
guest account (`GUEST`, in no space): **20 (scope, account) pairs**. After **every** op it (a) runs
`digests::verify` — every surviving row must still equal an independent full refold, in every scope
and for every account and window, which is exactly what a drop that is too narrow breaks — and (b)
warms and compares **every (scope, account) pair** at two cutoffs against the reference. The named
regressions call `after_change`, which checks survivors *before* any refill can mask them, then
rebuilds, applies one ordinary append and compares.

The generator's kind space now covers (C2): sends with and without a visibility; forwards, edits
and deletes/restores; a payload-keyed edit and a payload-keyed reaction target; a thread parent
before its parent message; channel and space permission changes at every target level (account,
role, everyone), including a **guest** account target and permissions other than `view`/`history`;
`channel.set`/`space.set` carrying `settings`, `member_ids`, `category`, `topic` and `description`;
edits carrying `visibility`, `channel_id` and `attachments: []` (the structural fields the model
drops on a revise, and the empty file list); `space.delete`/`restore`; pins; `poll_close` and a
`poll_tally`; `reaction.remove`; read marks; `attachment.set`; and, as whole steps, a **leave
followed by a join of the same account** (a rejoin a history rule can hide messages behind), an op
in an `account:` scope, and one in the `server` scope.

The generator's ids and arms after the `76f5518a` review. `apply_step` derives an op id from what
the op is **and its position in the generated sequence** (`author|scope|kind|entity|clock|step|
payload`, 80 hash bits into `new_id`), never from the arrival `seq`: at an equal clock the core keeps
the smallest id, so an id that grew with arrival could make the same ops answer differently in two
arrival orders, while the step keeps two otherwise identical steps in one run from colliding on one
id (an id that repeated would hit the `op.id` primary key). The whole steps (a rejoin, an unproven
kind, an `account:` op, a `server` op) live on one modulus, `% 44`, disjoint from the 40 tuple arms
on `% 40`, so no step steals a kind from them. New arms: `read.set`; a `space.set_role` for the
guest (who is never joined in this fixture), with roles other than `custom`; a guest's
`channel.set_permission` allow and revoke on the channel ids a late `channel.create` may make (so
"the override before its channel" happens whenever the create lands later — the step order is
random, not forced); and an unproven `poll.cast` in a space, inserted and projected without
`op::validate` (what an older server sees when a newer client pushes one). Still not expressible,
and worth adding when a rule starts to depend on it: a `space.set_role` that arrives before a
**join in the same run** (only the leave-then-join pair exists; the guest has no join at all), a
`highlight.reorder` before its `highlight.add` (the fixture has no highlights), a `front.*` kind,
and a message whose `attachment.create` sits in a **different** space.

Each rule above was then narrowed one step further (dropped entirely, or reduced to the op
author's own row) and `cargo test --profile gate -p chorus-server --test incremental_digests` run;
the last column is what failed. `a_space_history_denial_hides_messages_from_before_a_rejoin` was
added because the first narrowing of `space.set_permission` (role target) to the author's row
passed: the setup joins every account *before* its messages, so denying `history` hid nothing for
them. It now leaves and rejoins one account, so the history rule really does hide an earlier
message and a stale row shows up.

Two of the regressions use op shapes the clients do not produce: an edit anchored to an entity
that is not the message (only `payload.message_id` names it) and a reaction whose entity is not
its target (only `payload.target_id` names it). `op::validate` accepts both - it checks the
envelope, not which entity a payload points at - and the reference digest decides their
visibility from the payload, so the cache's rule has to as well.

The proptest also found that `message.edit` cannot change a message's `visibility` (it is in
`REVISE_IMMUTABLE_FIELDS`), but it can change `attachments`, which is what the `message.*` rule
protects: a linked file makes an earlier `attachment.create` reachable.

**Everyday acts in the load run.** The steady traffic of `tests/load.rs` now also performs what
real use does, at rates stated in OPS.md's "Load mode": 5% of messages are followed by an edit of
the same device's recent message, 1% by a delete of an older one, a role definition and a
space-permission change (denying `pin` to `everyone`) every 5 s, and a spare channel archived and
unarchived every 60 s. None of them changes what anybody may see — they are the acts whose
*invalidation* cost was measured, not a repair — so `settle`'s "every device equals the server's
digest with zero repairs" still means something. Before this, the storm scenarios measured a
workload that never edited, deleted, archived or changed a role.

#### Several window cutoffs per pair (G3b)

A pair used to keep one window row, so a phone and a browser of one account evicted each other's
row on every connect and pull, and each one refolded the log again. It now keeps its full row plus
four cutoffs. Which cutoff to evict cannot be read off the table: it is `WITHOUT ROWID` and holds
no insertion order, and the watermark (`at_seq`) is the same for every row of a pair. Process
memory was the alternative and was rejected: rows outlive the process, and a restart would have to
guess the order. Migration 0027 therefore adds `used_at`, a counter that only moves per pair
(`max(used_at) + 1`, so no clock and no global state decides), and both a fill and a windowed hit
record it; an ordinary append leaves it alone, so ops do not reorder what the devices actually
asked for. A fifth cutoff deletes the row with the smallest `used_at` (ties by cutoff); the full
row (`window_at = i64::MIN`) is excluded from eviction. A windowed cache hit pays one point
UPDATE for this, which a read-only snapshot skips; a full-row hit costs nothing extra.

The tests cover it: two cutoffs of one pair stay warm across alternating reads and stay equal to
the reference after further appends; a fifth evicts exactly the least recently used; and twelve
cutoffs in a row leave the full row and the four newest windows, every one still equal to an
independent refold.

### After incremental digests

2026-11-15/16, gpt-6.1-sol, source `66cc0ac7`. Same preserved seed and parameters as the
VPS-shaped baseline above; one worker / CPU mask 1 versus default PC workers/affinity. The
whole `verify.py --changed=HEAD` gate passed, including all six digest regressions/property
tests and every-step chaos reference checks, before measuring. Runs were serial, with no gate,
build or other load alongside them. Both converged twice against the full reference, with no
repairs, rejected ops or unexpected closes; stored table rows were also checked against full
refolds in the final snapshot. Each successful run removed its copy after saving its numbers.

The kept seed is still schema 25 and its SHA-256 remained
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3`.
Migration 0026 therefore ran on each **copy**, with the normal pre-migration backup. A separate
copy's `chorus-server migrate` command, including backup and startup backfill, took **65.0130842 s**;
its schema became 26 and that probe copy/backup was removed. `db::backup_to` copies 100 pages
per step with 25 ms pauses, so this command time includes the deliberately throttled backup;
it is not an isolated timing of index construction. The load startup/upgrade times
are below (not part of scenario timings). F: stayed above 5 GB; Linux affinity and a real VPS
were not run. Peak Windows working set is decimal MB; RAM was measured against 955 MB, not capped.

| Measure | VPS baseline | VPS after | PC baseline | PC after |
| --- | ---: | ---: | ---: | ---: |
| Cold sync s | 279.12 | 186.75 | 191.41 | 135.47 |
| Connect storm s | 80.53 | 2.23 | 69.09 | 2.14 |
| Reconnect storm s | 123.31 | 4.19 | 72.55 | 3.76 |
| Steady delivery p95 ms | 567.79 | 103.50 | 79.86 | 78.39 |
| Channel page p95 during catch-up ms | 531.55 | 248.00 | 176.47 | 110.54 |
| Peak server MB | 1377.01 | 1377.37 | 1488.20 | 1486.28 |

VPS: reconnect 123.31 → 4.19 s; cold sync 279.12 → 186.75 s. Observed increases: Peak server MB (1377.01 → 1377.37).
Channel p95 is still above 150 ms; peak memory is still above 955 MB.

PC: reconnect 72.55 → 3.76 s; cold sync 191.41 → 135.47 s. No headline measure increased.
Channel p95 is within 150 ms; peak memory is still above 955 MB.

#### VPS-shaped after incremental digests (run11-vps)

Peak server memory **1377.4 MB / 955 MB (144.2%)**; after cold sync 1376.1 MB. Final DB 953,520,128 bytes. Startup including copied-DB upgrade: 66.088 s.

| Scenario | Wall s | p50 ms | p95 ms | p99 ms | Max ms | Writer busy % | Writer wait p95 ms | Hold p95 ms | Filtered count × mean ms | Plain count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 186.75 | 10218.1 | 15491.7 | 15954.8 | 16033.7 | 91.9 | 0.05 | 250.00 | 1830 × 12.515 | 1500 × 0.662 |
| a | 2.23 | 1292.5 | 2097.9 | 2152.5 | 2166.9 | 62.1 | 0.05 | 2.50 | 0 × 0.000 | 0 × 0.000 |
| c | 30.01 | 30.2 | 103.5 | 178.7 | 228.5 | 64.2 | 0.05 | 10.00 | 0 × 0.000 | 0 × 0.000 |
| b | 6.53 | 513.2 | 646.1 | 646.1 | 646.1 | 74.1 | 0.05 | 25.00 | 0 × 0.000 | 0 × 0.000 |
| d:channel_page | 6.53 | 56.9 | 248.0 | 313.6 | 337.1 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:follower_view | 6.53 | 40.9 | 168.8 | 277.0 | 311.4 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:profile | 6.53 | 45.8 | 163.1 | 233.7 | 265.1 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| e | 4.19 | 1540.7 | 3864.1 | 4093.1 | 4111.8 | 79.8 | 0.05 | 10.00 | 0 × 0.000 | 0 × 0.000 |

REST samplers (8 concurrent; eight fresh-replica catch-ups):

| Route | Idle p50 / p95 ms | During p50 / p95 ms | Idle / during samples |
| --- | ---: | ---: | ---: |
| channel_page | 9.2 / 29.1 | 56.9 / 248.0 | 240 / 270 |
| follower_view | 1.8 / 14.0 | 40.9 / 168.8 | 240 / 230 |
| profile | 3.8 / 13.8 | 45.8 / 163.1 | 240 / 248 |

Writer and reader leases (wall windows are the main table above; d is included in b):

| Scenario | Connection / class | Hold s | Wait p95 ms | Hold p95 ms | Leases |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | writer / catchup | 171.352 | 0.05 | 250.00 | 1500 |
| cold | writer / notifier | 0.006 | 0.05 | 0.50 | 37 |
| cold | writer / other | 0.180 | 0.05 | 250.00 | 1 |
| cold | reader / other | 0.000 | 0.05 | 0.25 | 1 |
| a | writer / catchup | 1.384 | 0.05 | 2.50 | 1500 |
| a | reader / other | 0.224 | 0.05 | 250.00 | 1 |
| c | writer / ingest | 19.019 | 0.05 | 10.00 | 3000 |
| c | writer / notifier | 0.239 | 0.05 | 100.00 | 6 |
| c | reader / other | 0.464 | 0.05 | 0.25 | 3001 |
| b | writer / catchup | 0.835 | 0.05 | 250.00 | 8 |
| b | writer / ingest | 3.981 | 0.05 | 10.00 | 650 |
| b | writer / notifier | 0.023 | 0.05 | 25.00 | 1 |
| b | reader / rest_read | 1.224 | 0.05 | 5.00 | 748 |
| b | reader / other | 0.254 | 0.05 | 0.25 | 659 |
| e | writer / catchup | 1.318 | 0.05 | 2.50 | 1500 |
| e | writer / ingest | 2.018 | 0.05 | 25.00 | 300 |
| e | writer / notifier | 0.010 | 0.05 | 10.00 | 1 |
| e | reader / other | 0.299 | 0.05 | 0.25 | 301 |

| Scenario | Hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 114.23 | 3639924 | 0 | 0 | 0.000 | 0.0 | 20 |
| a | 0.92 | 0 | 0 | 0 | 0.000 | 0.0 | 20 |
| c | 0.00 | 0 | 3000 | 3000 | 3.737 | 1500.0 | 20 |
| b | 104.36 | 75861 | 650 | 650 | 3.644 | 1500.9 | 20 |
| e | 0.88 | 4204 | 300 | 300 | 3.572 | 860.1 | 20 |

| Scenario | Table answers | Full refolds | Rows dropped |
| --- | ---: | ---: | ---: |
| cold | 6660 | 3330 | 0 |
| a | 9990 | 0 | 0 |
| c | 0 | 0 | 0 |
| b | 64 | 0 | 0 |
| e | 9990 | 0 | 0 |

#### PC-shaped after incremental digests (run12-pc)

Peak server memory **1486.3 MB / 955 MB (155.6%)**; after cold sync 1484.6 MB. Final DB 952,979,456 bytes. Startup including copied-DB upgrade: 64.654 s.

| Scenario | Wall s | p50 ms | p95 ms | p99 ms | Max ms | Writer busy % | Writer wait p95 ms | Hold p95 ms | Filtered count × mean ms | Plain count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 135.47 | 7351.3 | 9531.0 | 10183.3 | 10980.0 | 99.6 | 2500.00 | 250.00 | 1830 × 9.940 | 1500 × 0.524 |
| a | 2.14 | 954.6 | 1683.2 | 2045.7 | 2068.3 | 70.3 | 25.00 | 2.50 | 0 × 0.000 | 0 × 0.000 |
| c | 30.05 | 26.2 | 78.4 | 98.0 | 174.6 | 78.7 | 100.00 | 25.00 | 0 × 0.000 | 0 × 0.000 |
| b | 4.01 | 313.2 | 461.5 | 461.5 | 461.5 | 105.2 | 250.00 | 50.00 | 0 × 0.000 | 0 × 0.000 |
| d:channel_page | 4.01 | 14.3 | 110.5 | 199.7 | 227.1 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:follower_view | 4.01 | 3.2 | 60.9 | 110.0 | 145.3 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:profile | 4.01 | 9.6 | 77.9 | 128.0 | 177.7 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| e | 3.76 | 1536.7 | 3202.9 | 3494.7 | 3617.5 | 94.2 | 100.00 | 10.00 | 0 × 0.000 | 0 × 0.000 |

REST samplers (8 concurrent; eight fresh-replica catch-ups):

| Route | Idle p50 / p95 ms | During p50 / p95 ms | Idle / during samples |
| --- | ---: | ---: | ---: |
| channel_page | 12.1 / 20.8 | 14.3 / 110.5 | 240 / 460 |
| follower_view | 1.6 / 5.5 | 3.2 / 60.9 | 240 / 428 |
| profile | 7.6 / 15.1 | 9.6 / 77.9 | 240 / 447 |

Writer and reader leases (wall windows are the main table above; d is included in b):

| Scenario | Connection / class | Hold s | Wait p95 ms | Hold p95 ms | Leases |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | writer / catchup | 134.728 | 2500.00 | 250.00 | 1500 |
| cold | writer / notifier | 0.002 | 2500.00 | 0.25 | 27 |
| cold | writer / other | 0.195 | 0.05 | 250.00 | 1 |
| cold | reader / other | 0.000 | 0.05 | 0.25 | 1 |
| a | writer / catchup | 1.500 | 25.00 | 2.50 | 1500 |
| a | writer / notifier | 0.000 | 0.05 | 0.25 | 1 |
| a | reader / other | 0.330 | 0.05 | 500.00 | 1 |
| c | writer / ingest | 23.293 | 100.00 | 25.00 | 3000 |
| c | writer / notifier | 0.353 | 50.00 | 100.00 | 6 |
| c | reader / other | 0.667 | 0.25 | 0.25 | 3001 |
| b | writer / catchup | 1.015 | 100.00 | 250.00 | 8 |
| b | writer / ingest | 3.189 | 250.00 | 10.00 | 400 |
| b | writer / notifier | 0.017 | 100.00 | 25.00 | 1 |
| b | reader / rest_read | 3.014 | 10.00 | 10.00 | 1335 |
| b | reader / other | 0.291 | 10.00 | 0.25 | 409 |
| e | writer / catchup | 1.480 | 100.00 | 2.50 | 1500 |
| e | writer / ingest | 2.048 | 100.00 | 10.00 | 300 |
| e | writer / notifier | 0.010 | 50.00 | 10.00 | 1 |
| e | reader / other | 0.268 | 0.05 | 0.25 | 301 |

| Scenario | Hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 1013.05 | 3639924 | 0 | 0 | 0.000 | 0.0 | 20 |
| a | 11.74 | 0 | 0 | 0 | 0.000 | 0.0 | 20 |
| c | 0.00 | 0 | 3000 | 3000 | 5.112 | 1500.0 | 20 |
| b | 161.67 | 75849 | 400 | 400 | 5.029 | 1500.8 | 20 |
| e | 21.13 | 4643 | 300 | 300 | 3.575 | 869.7 | 20 |

| Scenario | Table answers | Full refolds | Rows dropped |
| --- | ---: | ---: | ---: |
| cold | 6660 | 3330 | 0 |
| a | 9990 | 0 | 0 |
| c | 0 | 0 | 0 |
| b | 64 | 0 | 0 |
| e | 9990 | 0 | 0 |

The warm full-replica storms now read table rows instead of walking history: the counters
above show whether any refolds or invalidations remained. Cold sync still reads, filters,
serializes and queues every visible op; only its repeated digest walks are removed. Fan-out still
visits the fleet and catch-up/registration still holds the writer. Those paths and the sampled,
unbounded socket queue are for G3's second half; files and notification pushes were untouched.

REST b/d uses eight fresh catch-ups and the same send rate, but faster catch-ups shorten the
active windows and thus the accepted-op and REST sample counts. The tables preserve those
counts; they are not equal-duration pressure samples. A single run of each shape cannot separate
small regressions from scheduler/cache noise. D-164's 2 M-op target, real network/device/UI budgets
and any deployment remain unverified. G3 is not marked done.

## G3b: measurements (2026-11-16)

**Two VPS-shaped full runs were attempted and neither completed, so G3's acceptance criteria are
NOT established.** Both are recorded here exactly as measured; the failures were in the environment
(or in the load harness's own traffic), not in a budget being missed. No budget was changed.

The shape is the one that counts: the real server binary limited to one async worker
(`worker_threads = 1`) and pinned to one logical CPU, the harness on the others, the kept
500k-op / 500-account / 1 500-device seed (schema 25, migrated on each run's copy in 64.4 s
including the throttled pre-migration backup), eight concurrent REST samplers, 30 s at 100 msg/s.
Each run took the machine-wide gate lock for its whole length.

### Run 1 (`d2-run-vps`, 2 137 s): the everyday acts were far too frequent

Cold sync 189.70 s; connect storm 2.50 s; steady state 30.31 s at **delivery p95 320.6 ms**
(the incremental-digest baseline was 103.5 ms). Then scenario b stalled: the newly enrolled heavy
device had not caught up after 30 minutes, the REST samplers had died, and the run aborted.
Cause, found in the run's own numbers: the role-definition, space-permission and channel-archive
acts I added to steady traffic were firing every 5 s and every 60 s. Each of those ops drops the
digest rows of the space's members **by design**, so each one refolded a large scope for every
account in it, repeatedly, on the one core the server has. That is the invalidation cost the
narrowed rules exist to avoid, paid ~12 times a minute. The rates are now "occasional" (every two
and three minutes, OPS.md "Load mode"), which is what the text asks for.

### Run 2 (`d2-run-vps`, 1 078 s): the same stall at scenario b

Cold sync **182.53 s** (p95 per device **11 807.7 ms**, 3 639 924 catch-up ops queued); connect
storm **3.13 s** (p95 2 961.8 ms); steady state 30.01 s at **delivery p95 54.9 ms** — the frequent
invalidation was the whole of run 1's regression. Scenario b (eight empty-replica catch-ups of the
newly enrolled heavy device while eight REST samplers read) then failed: the samplers died with
`WSAENOBUFS` (10055, "the system lacked sufficient buffer space or because a queue was full") and
the new device had not caught up when the harness's 1 800 s guard fired. The run's database reached
1 118 146 560 bytes with a 1 006 956 872-byte WAL, and three of the run's eight samplers could not
even `connect`.

What that means: **cold sync, the connect storm and steady-state delivery are measured and are no
worse than the incremental-digest baseline** (186.75 → 182.53 s, 2.23 → 3.13 s, 103.50 → 54.9 ms).
The three acceptance criteria — channel-page p95 during a catch-up ≤ 150 ms, reconnect p95 ≤ 10 s,
peak server memory < 955 MB — were **not measured**, because the run cannot get past scenario b on
this machine. The peak memory of the earlier baseline was 1 377 MB, and nothing in G3b changes the
dominant cost (a warm 500k-op replica's pages are serialized and delivered per device); the queue
bound and the narrowed invalidation reduce memory and work but were not shown to bring it under
955 MB.

Everything is in place to finish the measurement on a machine that can complete the run: the
harness, the queue's peaks, `chorus_fanout_scope_index`, and the narrowed invalidations whose cost
scenario c now shows. What is missing is a run that reaches b, d and e. Next time: check whether
the WAL's growth (1 GB) is being checkpointed under the catch-up load before blaming the harness,
and consider seeding a smaller fleet so the full sequence can run to the end.

## G3b: measurements (2026-11-21)

2026-11-21, DeepSeek V4.1 Flash (lane D2), source `90324d05` — the integration branch after the D9
scale fixes were merged. Shape: the real `chorus-server` binary with `worker_threads = 1` and
Windows affinity mask **1** (harness on 4094), the kept 500k-op seed at
`F:\DunBuild\revisit-scratch\seed-500k` (500 accounts / 1,500 devices, 509,826 ops; SHA-256 still
`131072401d411267eb9bd008c48fae3ab4e2285faa324b0ee0b3910fa37fd8d3` after every run), eight
concurrent REST samplers, 30 s at 100 msg/s, cold waves of 100, eight empty-replica catch-ups, and
the everyday-act rates as OPS.md "Load mode" now states them (5% of sends edited, 1% deleted, a role
definition and a space permission every two minutes, the spare channel archived and unarchived every
three). Each run copied the seed to D: and migrated the copy to schema 30 (the kept seed is still
schema 25), deleting the copy after saving its numbers; F: stayed at 9.21 GB (8.6 GiB) free
throughout both full runs. Each run held the machine-wide gate lock
(`F:\DunBuild\revisit-scratch\gate.lock`) for its whole length — create-new
with 5 s retries and the 25-minute stale rule, timestamp refreshed every 20 s, removed in `finally`
— and nothing else was run beside it.

**Acceptance on this shape: channel page p95 during a catch-up PASS (44.3 ms ≤ 150 ms); peak server
memory PASS (610.2 MB < 955 MB); reconnect p95 FAIL (55.2 s, budget 10 s).** The run converged: every
device matched the server's 3,330 (account, scope) digests twice at a stable seq, the 3,330 stored
digests equalled full refolds at seq 515,087, and there were **no repairs, no rejected ops and no
unexpected closes**. G3 is not done and the board is not ticked here; the reconnect budget is missed
by a wide margin and has to be attacked before it can be.

### The three attempts

1. **Run 1** (`vps-500k`, 472 s total): cold 167.15 s, connect storm 4.98 s, steady state 49.75 s at
   delivery p95 21,675.6 ms, b 21.58 s, channel page p95 43.6 ms, reconnect 50.21 s (per device p95
   48.9 s), peak 607.5 MB. Converged. One other lane's `rustc` was visible in the machine samples
   for the whole run.
2. **Run 2** (442 s total): recorded in full below. Same numbers within noise (cold 167.98 s, steady
   46.41 s at p95 18,611.3 ms, reconnect 56.27 s, peak 610.2 MB). One other `rustc` process was
   visible for the whole run as well.
3. **Attempt 3** was made to rule the shadow compiler out, and started only after 30 s with no
   `rustc` on the machine; every 20 s sample during it showed `rustc=0` (the only other CPU user was
   OBS at about 4 s of CPU per 20 s). It reproduced the steady state (**46.99 s, delivery p95
   19,476.6 ms**) and then failed the harness's own delivery guard during the b phase:
   `steady state during the catch-up: 51273 of 55487 deliveries arrived` — 4,214 expected live
   deliveries had not arrived when the guard's 60 s ran out. The slow steady state and the missing
   deliveries are therefore properties of this tip on one core, not of the other lane's compile.

### Against the earlier shapes

| Measure | run11-vps (2026-11-15, incremental digests) | 2026-11-16 run 2 (aborted at b) | run 1 (2026-11-21) | run 2 (2026-11-21) |
| --- | ---: | ---: | ---: | ---: |
| Cold sync s | 186.75 | 182.53 | 167.15 | 167.98 |
| Connect storm s | 2.23 | 3.13 | 4.98 | 6.07 |
| Steady delivery p95 ms | 103.50 | 54.9 | 21,675.6 | 18,611.3 |
| Channel page p95 during catch-up ms | 248.00 | not reached | 43.6 | 44.3 |
| Reconnect storm wall s | 4.19 | not reached | 50.21 | 56.27 |
| Reconnect per-device p95 s | 3.86 | not reached | 48.9 | 55.2 |
| Peak server MB | 1,377.4 | not reached | 607.5 | 610.2 |

Memory is now **well inside** the 955 MB VPS and the channel page is **five times better** than the
incremental-digest baseline; the reconnect storm is **fourteen times worse**. That trade is the
headline of this measurement.

#### VPS-shaped, 500k seed, run 2

Peak server memory **610.2 MB / 955 MB (63.9%)**; after cold sync 607.3 MB. Final DB 981,299,200
bytes. Copied-DB migration including the throttled pre-migration backup: 74.145 s (schema 25 → 30);
server startup including it 74.668 s. Total 442 s; the copy was deleted afterwards.

| Scenario | Wall s | p50 ms | p95 ms | p99 ms | Max ms | Writer busy % | Writer wait p95 ms | Hold p95 ms | Filtered count × mean ms | Plain count × mean ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 167.98 | 6183.1 | 11022.6 | 11964.1 | 12645.8 | 6.0 | 0.05 | 5.00 | 1830 × 12.422 | 1500 × 0.814 |
| a | 6.07 | 3075.0 | 5876.9 | 5990.9 | 6011.5 | 77.4 | 0.05 | 1.00 | 0 × 0.000 | 0 × 0.000 |
| c | 46.41 | 7327.1 | 18611.3 | 23861.7 | 31602.3 | 96.2 | 0.05 | 50.00 | 0 × 0.000 | 0 × 0.000 |
| b | 16.61 | 1958.9 | 2631.9 | 2631.9 | 2631.9 | 219.7 | 0.05 | 100.00 | 5 × 74.676 | 1 × 39.608 |
| d:channel_page | 16.61 | 11.5 | 44.3 | 91.8 | 152.3 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:follower_view | 16.61 | 1.9 | 16.9 | 32.7 | 121.3 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| d:profile | 16.61 | 6.1 | 27.4 | 64.2 | 131.6 | 0.0 | 0.00 | 0.00 | 0 × 0.000 | 0 × 0.000 |
| e | 56.27 | 34818.7 | 55215.2 | 56038.1 | 56133.3 | 51.3 | 0.05 | 2.50 | 1825 × 12.374 | 499 × 2.150 |

REST samplers (8 concurrent; eight fresh-replica catch-ups of the newly enrolled heavy device):

| Route | Idle p50 / p95 ms | During p50 / p95 ms | Idle / during samples |
| --- | ---: | ---: | ---: |
| channel_page | 10.4 / 34.8 | 11.5 / 44.3 | 240 / 2718 |
| follower_view | 1.6 / 13.7 | 1.9 / 16.9 | 240 / 2688 |
| profile | 5.4 / 20.6 | 6.1 / 27.4 | 240 / 2701 |

Writer and reader leases (wall windows are the main table above; d is included in b; b's `busy %`
is hold time over the summed windows, so the settle time between them makes it exceed 100%):

| Scenario | Connection / class | Hold s | Wait p95 ms | Hold p95 ms | Leases |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | writer / catchup | 10.112 | 0.05 | 5.00 | 4740 |
| cold | writer / notifier | 0.004 | 0.05 | 0.50 | 33 |
| cold | writer / other | 0.000 | 0.05 | 0.50 | 1 |
| cold | reader / catchup | 156.116 | 0.05 | 250.00 | 3240 |
| cold | reader / other | 0.000 | 0.05 | 0.25 | 1 |
| a | writer / catchup | 4.699 | 0.05 | 1.00 | 4500 |
| a | writer / notifier | 0.000 | 0.05 | 0.10 | 1 |
| a | reader / catchup | 0.669 | 0.05 | 0.50 | 3000 |
| a | reader / other | 0.000 | 0.05 | 0.50 | 1 |
| c | writer / ingest | 41.724 | 0.05 | 50.00 | 3179 |
| c | writer / notifier | 2.921 | 0.05 | 1000.00 | 9 |
| c | reader / ingest | 0.195 | 0.05 | 0.10 | 3179 |
| c | reader / other | 0.000 | 0.05 | 0.50 | 1 |
| b | writer / catchup | 0.071 | 1000.00 | 2.50 | 40 |
| b | writer / ingest | 35.096 | 0.05 | 50.00 | 1780 |
| b | writer / rest_read | 0.004 | 0.05 | 5.00 | 1 |
| b | writer / notifier | 1.335 | 0.05 | 1000.00 | 8 |
| b | writer / other | 0.000 | 0.05 | 0.50 | 1 |
| b | reader / catchup | 6.071 | 0.05 | 500.00 | 32 |
| b | reader / ingest | 0.116 | 0.05 | 0.10 | 1780 |
| b | reader / rest_read | 17.890 | 0.05 | 5.00 | 8107 |
| b | reader / other | 0.004 | 0.05 | 1.00 | 9 |
| e | writer / catchup | 22.839 | 0.05 | 1.00 | 4500 |
| e | writer / ingest | 6.042 | 0.05 | 5.00 | 301 |
| e | writer / notifier | 0.010 | 5000.00 | 10.00 | 12 |
| e | reader / catchup | 27.516 | 0.05 | 100.00 | 3000 |
| e | reader / ingest | 0.020 | 0.05 | 0.25 | 301 |
| e | reader / other | 0.000 | 0.05 | 0.50 | 1 |

| Scenario | Hello mean ms | Catch-up ops queued | Accepted ops | Fan-outs | Fan-out mean ms | Mean peers visited | Queue high-water frames |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| cold | 826.43 | 3639924 | 0 | 0 | 0.000 | 0.0 | 1 |
| a | 1.61 | 0 | 0 | 0 | 0.000 | 0.0 | 1 |
| c | 0.00 | 0 | 3179 | 3179 | 0.496 | 15.4 | 1 |
| b | 1468.27 | 75946 | 1780 | 1780 | 0.892 | 15.5 | 1 |
| e | 33.61 | 5836 | 300 | 300 | 0.490 | 19.1 | 3 |

Queue high-water is the bounded queue's own peak (frames): one frame at most in every scenario but
the reconnect storm's three, so the A5/bounded-queue path is not what is costing the run.

### Where the time goes

- **Steady state (c): the writer cannot take 100 msg/s on one core.** 3,179 of the offered messages
  were accepted in a 46.41 s window (about 68/s), `writer / ingest` held the writer for 41.72 s —
  96% of the window — at **13.1 ms per accepted op** (p95 50 ms). The offered rate outruns it, so a
  backlog builds and delivery latency is a queue, not a request: 43,254 deliveries with p50
  7,327 ms and p95 18,611 ms. Baseline run11 ingested the same traffic at 6.3 ms an op and kept up.
  Attempt 3 shows some deliveries were still missing 60 s after the traffic stopped.
- **Reconnect storm (e): catch-up lease work, not digests.** 1,500 devices returned at once; each
  took five catch-up leases (4,500 writer catch-up holds for 22.84 s at 5.1 ms each, 3,000 reader
  catch-up holds for 27.52 s at 9.2 ms each) — 50 s of single-core lease work, which is the 56.27 s
  wall and the 34.8 s median device. `hello_ms_mean` 33.6 ms is consistent with the 1,825 filtered digests at
  12.4 ms each (about 15 ms per device). run11's reconnect storm took **1,500** writer catch-up
  holds totalling 1.32 s (0.9 ms each) and no reader catch-up leases at all, and its digest count at
  the same 12.8 ms mean was identical — so the extra time is the number and cost of the leases the
  reconnect path now takes, not the digest work.
- **Cold sync and b are fine.** Cold is 167.98 s, better than run11's 186.75 s, with 3,639,924
  catch-up ops queued and page reads from the reader pool (156.12 s of reader holds over 3,240
  leases). The eight fresh catch-ups (b) took 2.08 s each at p50 1.96 s, with the REST samplers at
  44.3 ms p95 — ten times more REST samples during the window than run11 took (2,718 against 270)
  because the windows are longer, and still inside the channel-page budget.
- **Memory is the good news:** 610 MB peak, down from 1,377 MB, with a 21 MB WAL in the failed
  attempt's left-behind copy (the 2026-11-16 attempt had reached a 1,007 MB WAL). The bounded queue
  and the narrowed invalidations are doing what they were built for.

### What this leaves

The reconnect budget is the one criterion that is far from met and it degrades in the direction of
"more devices, more leases each". The next step is to count and remove the per-device lease round
trips in hello/reconnect (5 per device now, 0.9 ms each in run11 versus 5 ms and 9 ms now) before
re-running; the steady-state ingest cost (13.1 ms an op, and its 60 s delivery tail in attempt 3)
is the second. Nothing here was tuned to pass: no budget, rate, seed or shape was changed, and no
server code was touched for these numbers. **The 2 M-op seed (D-164) was not run** — the 500k shape
does not currently complete reliably, so a 2 M run would not have been interpretable.

Recorded evidence, both raw and derived, is under `F:\DunBuild\revisit-scratch\d2-step6\`:
`vps-500k.log` + `vps-500k.jsonl` (run 2, the recorded measurement), `vps-500k-run1.jsonl` (run 1's
`LOAD_JSON` line; its log was overwritten by the next attempt's), `vps-500k-attempt3.log` (attempt
3, which failed at b), `smoke-vps.*` (the small VPS-shaped smoke run that preceded them), `cpu-*.txt`
(the 20 s machine samples for each) and `locked-run.ps1`/`run-load.ps1`/`tables.py` (the lock-held
runner and the table generator).

Two traps worth keeping: `load_full` calls `params(true)`, so the harness's small defaults never
apply and a "smoke" run must state `CHORUS_LOAD_ACCOUNTS`/`_DEVICES`/`_OPS`/`_SECONDS`/`_RATE`
explicitly (an unset one starts seeding 2 M ops); and a lane's `cargo` that is merely waiting is not
compiling, so the load runner drains on `rustc` (as `chorus-gate.ps1` does) rather than on `cargo`,
which otherwise waits out a hung test from another lane.

## Security

- D-133's history rule (`visibility::history_sql`) is evaluated per message row. A late joiner's
  digest over 100k ops costs 0.54 s (0.46 s with history allowed), but a REST page *before* the
  join scans every hidden older row and evaluates `can_space` on each: 621 ms for 50k hidden rows
  (`tests/perf.rs` `history_rule_budget`, gate profile, 2026-11-14). Clients shouldn't page back
  past "history starts here"; a floor in `messages::list` would fix it if it matters.
- The history rule trusts `received_at`. Restore pushes keep their original stamps (ingest
  `preserved`), but an op re-pushed outside the restore window gets a new `received_at` and so
  counts as "after" any join that happened in between.

- Ingest is where ownership is decided (D-119): projection folds every op on an entity id into its
  row, whatever scope it came from, so a check that only asks "may the author write this scope?"
  lets anyone change anything whose id they learn. New op kinds: give them a `home_table` in
  `ingest.rs`, and list payload ids that must be the author's in `foreign_reference`. Every new
  attack goes in `tests/privacy_audit.rs` as a test that fails while the hole is open.
- Naming a blob hash grants reading it (`blobs::can_read` trusts one's own attachments and
  avatars), so ingest checks hashes too (`unproven_blob`) and a re-upload proves the bytes.
- `scripts/privacy-audit.sql` counts, read-only, the ops D-119 now refuses that were accepted
  before it (the server was public from 2026-10-31). Run it on a copy of the live database:
  `sqlite3 -readonly <copy>/chorus.db < scripts/privacy-audit.sql` (no rows = nothing found;
  on 2026-11-06 it was empty on the seeded demo). Old ops still re-project on a rebuild; a
  cleanup would be a purge of those op ids.

## Sync

- Acks carry the full stamp (account, device, received_at); after a restore old-epoch seqs are
  reused, so reconcile re-pushes everything; unconfirmed reconcile pushes are demoted to the
  outbox, never fire-and-forget. A digest repair sweeps ops the re-pull didn't deliver.
- Live fan-out skips the writing device: a test fixture that writes through a separate socket
  with the app's device id must reconnect the app afterwards.
- Typing (D-087) is WebSocket-only and bypasses the core Frame decoder (server `app/typing.rs`,
  web `sync/typing.ts`, Android `data/Typing.kt`).

## Web

- Svelte 5 memoizes prop expressions (`people.get(a)?.avatar_blob` passes a derived string), so
  a child effect re-runs only when the value changes; avatars still flashed because each
  `AvatarImage` loaded its own object URL. `blob-url.ts` now shares one per hash (2026-11-07).
- Chasing repaints: a Playwright trace with `disabled-by-default-devtools.timeline.invalidationTracking`
  names the nodes re-inserted per action (Paint events' clips are whole layers, not dirty rects);
  a MutationObserver that tells moved nodes from new ones finds re-created images.
- One browser, several tabs: a Web Locks leader owns the replica and socket; other tabs hand ops
  over a `BroadcastChannel`. State read from the sync client must be copied into `$state` to be
  reactive.
- Files in `public/` (fonts, icons) must be listed in the service-worker cache explicitly.
- Build a local `web/src/lib/core/pkg`; a junction to another checkout makes Vite serve HTML for
  the wasm.
- The main checkout's `web/node_modules` has repeatedly been found incomplete (no vite) before a
  deploy: `npm ci --prefer-offline`.
- Live e2e from Git Bash, after `cargo build -p chorus-server` and `npm run build`:
  `CHORUS_E2E_CHANNEL=chrome CARGO_TARGET_DIR='F:\DunBuild\chorus-target' bash scripts/e2e-web.sh --no-build`.
  Playwright's pinned Chromium is absent; use installed Chrome. `page.goto('/#/chat')` can report
  ERR_ABORTED (the app rewrites the hash): click through instead.
- Ops reach IndexedDB a moment after they show (write-behind). Unsaved ones go to localStorage
  (`chorus-unsaved-ops`) on `pagehide` and back into IndexedDB at the next start; core's
  `relist_unsent` re-queues them. Without it, a reload right after an offline send lost the message.
- e2e: `page.goto` waits only for `commit` (the app rewrites its address while loading, and a new
  tab can be taken over by the service worker); a spec that restarts its server fires `online`.
  Run one spec with `bash scripts/e2e-web.sh --no-build -- e2e/<spec>.ts --max-failures=1`.
- Service worker takeover stalls under Playwright, not in a plain Chrome (2026-11-13). Playwright
  attaches its debugger to service workers, and with it attached a new worker can sit in
  `waiting` or `activating` for minutes; a navigation that needs it then hangs. Seen three ways:
  failure.spec's second tab after the new-version test (first `goto` ERR_ABORTED, the next never
  committed, `page.waitForTimeout` hung behind it until the 2-minute timeout; about one full run
  in three, on the build before D-156 too, never when the spec ran alone); the same test's wait
  for the takeover (`expect(...).toBe(0)` after 90 s, two of nine full runs); and a Playwright
  page on the live site across the 06e066f deploy, whose reload timed out after 60 s with the
  new worker `installed`. The same steps in a Chrome driven over raw CDP attached to the page
  only (a private server on a copy of `dist`, its `sw.js` cache name changed to make a new
  version, three rounds each way): the new worker installs in 2-5 s, activates about 30 s later
  when the old one goes idle or at once when the page reloads, and every reload took 60-110 ms.
  So a failure at those two places in failure.spec is the tool: rerun before reading anything
  into it. The spec waits for the takeover, posts to the worker and calls
  `registration.update()` as it polls, puts `sw.js` back only in `afterAll` (putting it back at
  once queued a third worker), and waits on a timer of its own; that made it rarer, not gone.
- `activate` in `plugins/service-worker.ts` deletes every `chorus-*` cache but its own, so with
  three versions in quick succession the second one's late activation deletes the cache the third
  has just filled (seen in the spec: `waiting=installed`, its cache gone); that page then has no
  offline shell until the next version. It takes two deploys within the idle wait of one open
  page. Not fixed. `CHORUS_E2E_PORT` must not be 5398: failure.spec starts its own server there.
- Typed row caches assume rows are replaced, not mutated: fixtures must replace a changed row.

## Android

- Building Android in a worktree while another checkout builds (2026-11-06, claude-opus-5.5): give the worktree its own
  `CHORUS_GRADLE_BUILD_DIR` (two checkouts sharing `F:\DunBuild\chorus-gradle` overwrite each other's outputs), copy
  `android/local.properties` and the gitignored `android/core-bridge/src/main/kotlin/uniffi/` bindings from the main
  checkout, and when `chorus-ffi` is unchanged point `CARGO_TARGET_DIR` at the existing host build instead of
  rebuilding it for the new path (a second copy of the target costs gigabytes).

- The owner's phone is a Samsung Galaxy A56 (SM-A566B) with their **real account**: inspect only.
  Mutations go to the emulator (headless with 3 GB; Gboard hangs under memory pressure, so cap
  `CARGO_BUILD_JOBS=2` while it runs) against a demo server (OPS.md §8, "Demo data").
- Phone/emulator against a local server: `adb reverse tcp:<port> tcp:<port>`, a device invite
  from `chorus-server --config <toml> invite --kind device --account <id>`, then open
  `http://127.0.0.1:<port>/i/<code>`. Debug builds allow cleartext to loopback only. Removing the
  reverse doesn't close open sockets: force-stop the app to test offline.
- Push without a server (debug builds): write a payload to `/data/local/tmp/p.json` and
  `am broadcast -n garden.vayne.chorus/.data.DebugPushReceiver --es payload "$(cat …)"`.
- FCM is the default whenever a Firebase token exists, unless a UnifiedPush distributor is picked
  in Settings → Advanced (an installed ntfy app used to take over silently). Firebase files live
  in `C:\Users\pcuser\selfhost\fcm\` (`google-services.json` is read by the build, no
  google-services plugin); the service account is on ns2 at `/etc/chorus/fcm-service-account.json`.
  UnifiedPush discovery needs the `<queries>` manifest entry.
- Self-update: a phone set up by `adb install` has no installer of record; the first in-app update
  needs "Install unknown apps", later ones install silently when the app is left.
- Battery Saver cuts background network: WorkManager defers sync until the app opens.
- `member_dm` is the schema's kind for members' DMs, not `dm`.
- A labelled return out of Compose's inline `key(...) { }` (e.g. `?: return@key`) compiles and
  runs in debug, but the release dexer (R8 `dexBuilderRelease`) fails with "Method name
  '<anonymous>' in class '$$$$$NON_LOCAL_RETURN$$$$$' cannot be represented in dex format". Use
  an `if` instead. The gate builds debug only, so `deploy-linux.ps1 -Android` is where it shows
  (2026-11-06); `gradlew :app:dexBuilderRelease --offline` checks it in about a minute.
- Compose (pinned 1.7.6): `produceState` keeps its old value while a new key loads — key results
  by request identity; a `ModalBottomSheet` keeps the anchor of small loading content (reserve the
  final size); the Hanken variable font needs explicit `FontVariation` weights; rich-text undo
  provenance needs `TextFieldState`/`InputTransformation`, never inferred from text.
- Material 3 (1.3.1) text fields with a `label`: while the field is empty and unfocused the layout
  ignores the given content padding and reserves 16 dp above and below (`calculateHeight` lerps to
  `TextFieldPadding * 2`), so a labelled field can't be shorter than 56 dp and shrinks when focused.
  `ChorusField` (D-125) draws its label itself, above the text, and passes none to the DecorationBox.
- Compose `animateItem()` doesn't animate a lazy list's first layout, so it suits chats (new
  messages fade in, opening a chat doesn't). Keep `@Suppress` directly above the statement it
  covers when inserting lines in a lazy item.
- Never put large drafts in saved-state Bundles (Binder ~1 MB limit crashed a big bio): drafts
  live in the encrypted Store KV with only a reference in the Bundle.
- `Chorus.create` can throw after its SQLite commit (cancellable `withContext`): Journal
  reconciles a send by looking for the chosen post id in the op log, never by retrying blindly.
- `am kill` right after Home may leave the process alive; check the PID changed.

- Emulator text entry: `adb shell input text` into a fresh field can trigger Android's "Try out your stylus" tutorial, which eats the input. `adb shell settings put secure stylus_handwriting_enabled 0` (emulator only) stops it (2026-11-08, UI20).
- A drag handle inside a `Drawer` needs `scroll = false`: the drawer's `verticalScroll` takes the vertical drag before a child's `detectDragGestures` does, so rows never move (Home sections, 2026-11-08, UI21). Keep such drawers short enough not to need scrolling.
- The headless emulator can hang at boot with qemu stuck near 175 MB: kill it, delete `~/.android/avd/<name>.avd/*.lock`, and relaunch with `-no-snapshot -gpu swiftshader_indirect` (2026-11-08, UI21).
- A state read only inside `SideEffect { }` is not a composition read: the scope doesn't recompose when it changes. Chat's focused-route report missed `newChat` (set from a nested scope), so the bottom bar stayed on New message; read the value into a `val` first (2026-11-09, UI21).
- After a `chorus-core` change, an APK still carries the old core until `scripts/build-android-core.ps1` rebuilds `jniLibs` (ignored): `verify.py` only builds the host `chorus-ffi` for JVM tests, so those pass while the emulator shows the old projection (2026-11-09, UI21 Trash).
- Google's code scanner (`play-services-code-scanner`, F1.1 Link device) needs Play services' `barcode_ui` module; the manifest asks for it at install. Its first Gradle resolve needs dl.google.com (cached in `F:\DunBuild\gradle` since 2026-11-09), then `--offline` works (UI21).
- A fresh worktree's Android build needs `android/local.properties` and the generated core bindings (`android/core-bridge/src/main/{kotlin,jniLibs}`, ignored); copy them from the main checkout when the core hasn't changed, else run `scripts/build-android-core.ps1` (UI20).

## Deploy and ops

- Production is `ns2-up-net-nz` (Linux, Caddy, public; SSH tailnet-only as root).
  `pwsh scripts/deploy-linux.ps1 [-Android] [-NoBuild]` builds the static musl server in Docker
  under WSL (`pack-linux.ps1`, bundles in `F:\DunBuild\chorus-linux`), copies it over and runs
  `install.sh`. `deploy.ps1` alone only updates the stopped PC copy. See OPS.md.
- Migrations take a pre-migrate backup on ns2 (`/opt/chorus/backups/pre-migrate-*.db`); take a
  verified backup by hand before risky manual changes.
- What's live: `GET https://chorus.vayne.garden/api/v1/server` and `/api/v1/android/latest`
  (version and changelog).
- Invites: `pwsh scripts/invite.ps1` (over ssh, or `-Local`).

## 2026-11-08: a one-off rustc error in the gate

`cargo test --profile gate` once failed on `#[tokio::test]` in `tests/rest_fuzz.rs` with "cannot determine resolution for the attribute macro ... import resolution is stuck", right after clippy had compiled the same file. Rebuilding that target alone worked and the next full gate passed. If it shows up with no change near the macro, rebuild before investigating.

## 2026-11-08: an Android deploy can run the PC out of commit

`deploy-linux.ps1 -Android` crashed the Gradle daemon ("insufficient memory", `hs_err_pid*.log` and `replay_pid*.log` left in `android/`; delete them) with about 4.5 GB of Windows commit free, though RAM was not full. It fails before anything is uploaded, and a retry passed. Lots of browser tabs and other apps are what eat the commit.

## G3b step 1: blocking database work (2026-11-16)

Socket dispatch (hello/pull/push and read-only frame checks), typing/disconnect, synchronous
HTTP/Home handlers, the DB portions of async HTTP handlers, webhook bookkeeping and notifier
preparation use `Shared::db_task`. It acquires admission asynchronously before `spawn_blocking`:
two read tasks, one write task and one catch-up task per server. Independent lanes reserve read
capacity when catch-ups/writes wait for the writer; four runnable tasks are deliberately small
for the one-core host. Both direct exports and export-job builds use their separately bounded export slot.
The permit lives inside the blocking closure, so cancelling its waiter cannot admit another
catch-up while the cancelled task is still running. Task-local metric classes are installed on
the blocking thread, and every DB guard is created and dropped there without an await.

This step preserves the old writer-held catch-up/registration/fan-out ordering. Each socket waits
for one dispatch result before processing its next frame. The single-worker WAL REST regression
checks that a held catch-up writer does not stop a fresh-session read; an executor test checks
that blocked/cancelled catch-up work leaves both a read lane and the runtime available. The push
sending/recording loop and blob/export implementation files are owned by the other checkout and
were deliberately left for that integration. No dependency or version change.

Next numbered step: page catch-up from a read snapshot and reconcile old visibility changes at
the atomic writer-held tail/registration handoff; the queue is still unbounded at this commit.

Catch-up design constraint found while preparing step 2: directly publishing snapshot pages
before the handoff can expose an old op that a concurrent permission/history/membership change
has since hidden. A new-sequence tail cannot retract that page. Nor is `Scope` remove/add a safe
general reset: `ClientStore::forget` removes historical copies queued for restore, so it could
discard history the restored server has not received yet. Validate old visibility before
publishing a snapshot prefix; ordinary concurrent appends must still be handled as a tail,
without restarting every busy scope. Staging that unpublished prefix on disk is one candidate;
retaining its typed ops would bring back the memory problem. This is a design note, not an
implemented paging mechanism.

For the next implementation, both hello and pull need the atomic prefix/tail/registration
handoff. Pull already has a registered peer: simply taking it out while building one scope
also suppresses live delivery of its other scopes, which must be reconciled on return. A
read-only window digest hit deliberately skips `used_at`; a short final writer-held digest
lookup can record use so moving most hellos to readers does not turn the four-cutoff LRU into
insertion order. Do not narrow `digests::before_project` to implement the validation.

The first step-1 gate stopped on the existing sparse-search timing test (157.3254 ms versus
150 ms), and the next reached it at 264.2835 ms; other checkouts were building. No search code
or budget was changed. The orchestrator added a machine-wide gate lock: from this point every
gate must use `F:\DunBuild\chorus-gate.ps1 -EnvScript F:\DunBuild\chorus-env-revisit.ps1
-Changed HEAD -Log <path> -Holder codex`. It drains compiles and keeps other builds out. If the
quiet-machine sparse-search test still fails, report it without further retries. Gate logs are under
`F:\DunBuild\revisit-scratch\g3b-step1-*.log`. For background commands use an explicit `pwsh -File`
script that dot-sources the environment: a Windows PowerShell `-Command` attempt here reached
Cargo without the SDK include paths or the intended target, while `pwsh -File` printed the
correct `chorus-target-handles` and SDK environment. No environment script was edited.

## G3b step 2: snapshot pages and atomic handoff (2026-11-16)

`app/paged.rs` builds serialized op pages on a dedicated read-only WAL connection, reused across
snapshot leases to retain its bounded statement/page caches. It does not
occupy the short-lease reader pool (tested with `db_readers=1`), and the one catch-up work lane
bounds bulk connections. `oplog::scope_page` limits a page to 1,000 ops and roughly 256 KiB of
payload/metadata before decoding the next payload; a single larger op still makes progress.
Only 64 KiB of the unpublished serialized prefix stays in RAM. Larger prefixes use a file
opened read/write and immediately unlinked; Rust's standard Windows file sharing permits this,
and the OS releases the deleted file on close/crash. Tests exercise the real Windows spill path.
The socket drains the single prefix item completely before consuming subsequent live frames.
No database guard survives into that asynchronous delivery.

Ordering: while holding the writer, validate the draft, append its bounded tail and `caught`
frames, enqueue the prefix, then register the peer. A push/fan-out needs the same writer, so it
can neither commit in an enqueue/registration gap nor enqueue live ops before the prefix.
Pull leaves its peer registered and pauses durable delivery only for the requested scope;
its writer-held handoff enqueues the replacement prefix before unpausing that scope. Other
scopes and other devices keep receiving live ops. A revoked device is rechecked under the
handoff writer. A failed pull closes instead of leaving a silently paused peer live.

Completeness: the existing `before_project` invalidation predicate is unchanged, including
the conservative all-space deletion. Those same risky cases now also increment the opaque
`server_meta.digest_visibility_version`, in the same accepting savepoint, even if no digest
row is warm. `digests::clear` increments it too. The early "no warm rows" optimization could not
remain ahead of this witness: a snapshot may be computing the first row. A rollback undoes the
witness along with the op. New ordinary message appends leave it alone. A changed witness or
scope list discards every unpublished page and retries from zero, including late public-send
backfill and history/membership changes to earlier ops. With the same witness, the complete
visible new tail plus the snapshot digest equals the current set; a missing row can be seeded
from that sum, then checked/read using `digests::digest_in`, without a writer-held full refold.
A tail beyond 4,096 total ops or a per-scope byte page restarts the draft to bound the handoff.

Snapshot digest hits are read-only and skip `used_at`. Every successful writer handoff calls
`digest_in` again, which records window use and preserves the four-cutoff LRU even when almost
all hello reads use snapshots. Hit counters now include both snapshot and validation lookups;
compare scenario timings, not a raw hit-count ratio, with G3a. The seed helper changes no
invalidation rule and introduces no dependency, schema migration or client frame.

Deterministic tests commit between pages: ordinary appends, view denial and grant, leaving and
joining a scope, history denial, leave/rejoin with denied history, a late public send revealing
an earlier reaction, and making a previously public message private. Full and windowed devices
compare every final op id and stamp with an independent full visibility walk, and their client
engines request no repair. A writer race at registration verifies prefix-before-live ordering.
Cold-cache mutation/rollback and window-LRU handoff tests cover the witness and read-only hits.
The normal client repair protocol for stale data already held before connecting remains in
place; staging never uses scope removal as a general reset and cannot discard pending restore
copies. Restore reconciliation hellos skip building an unused prefix and retain their old flow.

**Decision (D-164, "no behaviour a client can see changes"): no wire change.** A reconnecting client
that already holds a confirmed op which became hidden to it — while it was offline, or while its
catch-up pages were being read — is cleaned up by the existing digest repair, exactly as it was
before paging existed. `tests/sync_e2e.rs`
`a_hidden_confirmed_op_is_evicted_by_the_digest_repair` proves it with the real client engine and a
populated replica, in three rounds: a view denial on one channel; the history rule after a
leave+rejoin in one batch (both travel in one `push`, so the account never loses the scope and no
`Scope` remove is used); and a whole scope queued for restore while a channel is denied. Each
round costs **one repair round trip** (one `pull` from zero for the affected scope, then the
`sweep` at its `caught`), the device ends with exactly the op ids the server's
`visible_digest_in`/`op_visible_to` say it may see, the unsent op it held is pushed and kept, and
its restore copies are all re-sent. No op kind can change a message's `visibility` after its send
(`REVISE_IMMUTABLE_FIELDS`, D-123), so "a message made private" cannot happen literally; the second
round is the nearest real shape, a message the account was present for becoming unreadable through
the history rule. After the acks, a restore copy of an op the account may no longer see is swept
like any confirmed op (8 of 9 stayed in this run because those channels were still visible); it is
never dropped before the server has acknowledged it.

## G3b: the catch-up redesigned in segments (2026-11-17)

Two independent reviews of `e5a59794` found the same three high defects (Astra's text:
`reviews/g3b-1b-astra.md`; the addendum: `d2d-catchup-astra.txt`): a hello's staged pages were
published at the handoff even if a permission change in between had removed `view` or `history`
(N1-1); the spool grew with the whole history and a device that quit at 95 % had received nothing
(N1-2); and the handoff refolded digests and could drain an unbounded suffix while holding the only
writer (N1-3). All three hold on that commit. This is the design the reviews asked for, and it
replaces the old draft/handoff (`paged::finish`) and item 2 of the earlier catch-up brief.

**Welcome first, and the device is not a peer yet.** `hello_start` still authenticates, reads the
scopes and decides `reconcile` under the writer, and now sends `welcome` there. Nothing is
registered until the final handoff, so no live frame can interleave with a device's pages, and the
tail at the handoff covers everything accepted meanwhile (including the device's own ops, if it
pushed while catching up).

**A segment is validated, not predicted.** `paged::stage` opens its own read snapshot, reads the
account's scope list, records the **visibility witness** from that same snapshot, and pages at most
`[server] sync_catchup_pages` pages (default 64) and 2 MiB into a prefix. `paged::publish`, under a
short writer hold, re-reads the scope list and the witness: unchanged → the segment is queued and
the device's published cursors advance; changed → the segment is thrown away and staged again from
the published cursors. That is N1-1: nothing is queued unless the account may see it under the
state the writer holds at that moment, and it is why an op "staged before, published after" a
change cannot happen. The cost of a change is one segment, not the catch-up: the client's cursor
is what the restart resumes from. Nothing is ever reset to zero.

**The spool is one segment.** `SEGMENT_BYTES` (2 MiB) plus one page that crossed it is the cap; the
resident part is `MEMORY_PREFIX` (64 KiB) before it spills to an unlinked file. After publishing,
`advance` returns `SocketStep::Drain` and `run_socket` waits on the queue's own progress watch
until the next segment fits within `sync_queue_bytes`, so a slow device costs its own time and one
segment; a reconnect resumes from the cursor it really has (a dropped socket loses at most the pages
in flight). Metrics: `chorus_catchup_spooled_files` and `chorus_catchup_spooled_bytes` are the live
spool (H-2). The bound on *staged* segments is structural: they exist only inside the single
catch-up lane.

**The handoff is bounded (N1-3).** Under the writer: a tail of at most `HANDOFF_OPS` (2 048 ops,
one 256 KiB page per scope); a `caught` digest per scope built from a **base computed outside the
writer** (`paged::prepare` → `digests::digest_at`, a cached row or a refold in 1 000-op pages) plus
a delta of at most `HANDOFF_OPS` (`visibility::digest_between`); a `scope` frame for a scope gained
or lost since `welcome`; then the enqueue and `register`/unpause in the same hold. A tail that does
not fit is **another segment** — the writer-held drain is gone (H-1). `digests::remember` stores the
computed digest at the current end when the row is cold (and touches the window LRU, as the old
`digest_in` did), so one device's refold warms the row for the next. A pull from zero is no longer
special-cased: every segment is validated, so its pages are exact without an `exact` flag.

**Bounds and what happens at them.** 8 discarded segments (a witness that keeps moving, or a scope
list that keeps changing) → `catchup_restarting` and a close; the device reconnects with its
cursors. A restore mid-catch-up (epoch change) closes the same way and the reconnect reconciles.
Fairness is unchanged: the lane is one fair semaphore released between segments, and a discard
releases it too (`Again`).

**H-3.** A pull's scope is removed from `peer.paused` on every exit — including `Gone` (the account
lost the scope mid-pull), not just after a handoff. **B2** is met by construction: `register` now
takes the scope list the final handoff validated under its writer, so a scope gained while the
pages were built is indexed before any live op (a `scope` frame tells the client to pull it).

**Client engine, checked as the design requires.** (1) `Frame::Ops` is stored and the cursor
advanced in any state (`chorus-core/src/sync.rs:515`), so pages arriving after `welcome` and before
a scope's `caught` are handled exactly as the old single-prefix pages were. (2) A client pushing
its outbox right after `welcome` is accepted while its catch-up runs (the socket buffers incoming
frames while a segment works, and `resume` runs the next segment before them); ops accepted in that
window are either in the pages or in the handoff's tail, and the device is registered in the same
hold as the tail, so nothing is lost or sent twice in a way the engine mishandles (ops are
idempotent by id). (3) A socket that closes between segments: the client reconnects with the
cursors its pages advanced and the digests check at the next end. No wire change; `chorus-core` was
not touched.

**Tests.** `app::paged` now drives segments the way the socket does and covers: a change between a
segment's snapshot and its publish, for the same eight cases as before and at two window cutoffs,
ending exact with the server's digest (the N1-1 property at unit level); a repair pull that keeps
its segments exact; a push accepted during the handoff arriving before the digest; the window LRU
touched only at the handoff; rollbacks and ordinary appends moving no witness. `tests/sync_e2e.rs`:
`a_permission_change_between_segments_never_sends_what_it_hides` (a guest member loses `view` on a
channel mid-catch-up: the repair that follows re-delivers no op of it, and the device ends with
exactly the visible set and the server's digest);
`a_catch_up_holds_one_segment_and_resumes_from_its_published_cursor` (one page per segment, writes
continuing, the socket dropped after three pages: the spool stays one prefix, the reconnect resumes
after the cursor it had, and it ends complete); `a_cold_digest_handoff_holds_the_writer_within_a_bound_at_two_sizes`
(every catch-up writer hold is in the 250 ms histogram bucket at 10 000 and at 40 000 ops, and the
handoff count grows). `catch_up_within` now proves what it says (H-4): it fails on a repair from the
engine and on `engine.repairs != 0`, instead of matching a `Pull` frame the server never sends. The
existing paging, repair and restart tests pass unchanged.

**Weaker than asked, and why.** (a) The e2e N1-1 test cannot assert "no frame *received* after the
change carries a hidden op" exactly: frames queued before the change can arrive after it. It asserts
the property where it is observable — the digest repair that the change forces re-delivers nothing
of the channel — and the unit test covers the publish-time rule for every op kind. (b) The
`history` variant of N1-1 is at unit level only: an account whose messages the history rule hides
needs a leave/rejoin before the history exists, which the HTTP fixture does not build. (c) H-2's
"a stated bound on catch-ups holding a staged segment" is met by the single catch-up lane rather
than a second semaphore, and the metric is the spool, not a count of staged segments. (d) H-4's
"the restart bound reached and `catchup_restarting` sent" and "two slow catch-ups interleaving
fairly" are not new tests; the restart bound is unchanged in shape and the fairness is the same
fair semaphore as before.

## G3b: where the review lists stand (2026-11-17)

Done and committed on this branch tonight, each with the gate green before its commit:

- **C2** (the digest property test's generator): the guest account in the warm and check sets and as
  a permission target, a rejoin of one account, role/account permission targets and permissions
  other than view/history, the settable view fields of `channel.set`/`space.set`, edits naming
  structural fields, a DM, an internal space and a special channel, `space.delete`/`restore`, pins,
  `poll_close`/`poll_tally`, `reaction.remove`, read marks, `attachment.set`, and `account:` and
  `server` scope ops. Five spaces × four accounts are warmed and compared after every op.
- **Temp files**: a drop guard for every file-backed test (`tests/common::TestDir`,
  `app::TestDir`); the `paged-*` and `signed-out-pages-*` folders inside the target dir cannot come
  back, and `tests/sync_e2e.rs`'s file-backed servers own their directory and delete it on drop.
- **The catch-up redesign** (N1-1, N1-2, N1-3, H-1, H-2, H-3, B2): see the section above.
- **A1 with 4d and B2**: registration checks the socket's liveness under the peers lock; B2 by the
  handoff's validated scope list.
- **A2**: the pending loop notices a clean Close, an overflow and a closed account; typing work
  stops with the socket.
- **A6 with 4b**: frames kept while work waits are bounded (8 frames, 4 MiB) and charged on arrival.
- **A4**: what is charged is what is held (2× JSON + 256), one fan-out frame is split at the byte
  bound and 512 ops, and a push batch over 2 000 ops is refused retryably. NOTES' arithmetic redone.
- **B1**: `/metrics` takes the peers lock on the blocking lane, not the async worker.
- **D1**: `/admin/health`'s disk scan runs on the Read lane.
- **A7**: the high-water gauges count only queued frames; the stalled-device test stalls a replica
  whose cursor had advanced and reconnects that same store.
- **The parent/dependent batch rule** (step 5 above): a dependent of an op the same batch held is
  held with it, not refused.
- **d2b item 3**: reconcile is decided from the epoch and the scopes the account still holds.
- **d2b item 4**: the remaining witness kinds are pinned by a unit test (`message.delete`/`restore`,
  narrowed out by C1, are pinned the other way: they must *not* discard).

Not done, with the reason:

- **A5** (a device closed for its bound is held off before its next catch-up). Not started.
- **D2** (`Guard::promote` parks an OS thread on the writer; the read should re-enter through the
  Write lane as a queued future). Not started: it is a redesign of the read/write boundary that the
  lazy routes already use, and it needs its own tests with `worker_threads = 1`.
- **B3** (the fan-out reference test's coverage: a windowed device, a paused scope, a revoked guest
  override, `account:`/`server` ops, a two-space batch). Not started.
- **Step 6** (the measurements): not run. `t3/seed-large-load-db` is not merged, no migrated seed
  copy was made, and neither shape ran tonight. The step-3 tests establish the bounds; the numbers
  are still owed.

## G3b: the applied-op count is maintained (D8 audit, 2026-11-17)

`/metrics` and `/admin/health` each ran `SELECT count(*) FROM op WHERE status='applied'` on every
request: **14.7 s cold and 1.07 s warm at 2 009 826 ops** on the one core (D8's audit, its #3 and
#4). The count is now kept in `server_meta.op_applied_count`:

- `oplog::insert` bumps it **in the caller's transaction**, so a rolled-back batch rolls the count
  back with it. It is the only production writer of `op`: `ingest::accept` and the importer write
  through it. Nothing else changes `status` (the column allows `rejected`/`superseded`, but no code
  writes them) and nothing deletes an op row: a purge rewrites the target's payloads and keeps the
  rows, an in-place rebuild swaps projection tables, and `rebuild_swap` copies `server_meta` with
  the log, so the counter travels with it.
- `Shared::new` fills it once from the real count when the key is absent — a database written before
  this change — so the first scrape after the upgrade does not pay the scan. `oplog::applied_count`
  also counts once (and stores it when the connection may write) for a fixture that never booted the
  server, so no test has to know about the key.
- Both routes read the counter; `/admin/health` still reports the same `op_count` field.

Test: `tests/op_count.rs` — filled once, after ingest, after a rolled-back batch, after a purge,
after an in-place rebuild and after a swap rebuild, and through `health::snapshot_db`.

## G3b: every caller of the full-scope digest (D8 audit, 2026-11-17)

`oplog::digest` (every op id of a scope) and `visibility::filtered_digest` (the reference refold in
1 000-op pages) are both O(scope): **3.1 s per 19 301-op scope**, 0.16 ms/op (D8's audit, #5). The
callers that can run on a request or connect path, and what each does now:

| caller | path | now |
| --- | --- | --- |
| `paged::prepare` → `digests::digest_at` | a hello or pull catch-up (connect) | **outside the writer**, on the one catch-up lane; a current `scope_digest` row is one query, a cold one refolds once and the handoff stores it (`digests::remember`). This is step 3's redesign, and it is the only connect-path refold left |
| `fan_out` → `digests::digest_in` | a push whose batch re-checks a scope | one query when the row is warm; a cold row refolds **under the ingest writer**. `digests::rechecking` now excludes overrides that name no `view`/`history`, so the load traffic's "deny `pin` to everyone" (which used to drop every member's row and refold every digest every 5 s) costs nothing; a `view`/`history` change or a membership/role change still re-checks, and that is exactly the set of accounts whose visible set may have changed |
| `digests::verify` (→ `visible_digest_in`) | the invariant check | tests (`incremental_digests`) and the chaos harness only; the load harness compares the clients' digests with what they were sent, not with a refold |
| `visibility::visible_digest` / `visible_digest_in` | the reference | the independent reference (`visibility_digest.rs`, `permissions`, `privacy_audit`, `perf`), and `digests.rs` itself |
| `project::rebuild` / `rebuild_swap` | the CLI | replays the whole log; allowed to be proportional to history |

The `rechecking` narrowing is also in `visibility_changing` and `invalidate`: a permission override
that names only `send`, `react`, `thread`, `pin`, `manage`, `attach`, `poll`, `aside` or `invite`
moves no predicate input, so it neither bumps the witness nor drops a row. The property test covers
both halves (`a_permission_change_that_names_no_view_or_history_keeps_every_warm_row`, and the
paged test that a segment staged before such an op is still published).

Not done: the fan-out's cold refold is still under the writer for a role-wide `view`/`history`
change (worst case one refold per connected account whose row was dropped). Making that cheaper
needs either a wire change or a forced per-client repair; both are worse than a rare exact refold,
and the everyday churn no longer reaches it.

## G3b step 1b: the catch-up finishes under load (2026-11-16)
Two independent reviews of `08a1ef3a` found, from the code, why scenario b never finished: `hello`
and `pull` ran `build` + `finish` in an unbounded loop while holding the **single** catch-up lane,
and every `None` reset every cursor to zero. A `None` came from a changed scope list *and* from a
changed visibility witness *and* from a tail over 4 096 ops, so under steady traffic a device with a
long history re-paged from zero for ever; a pull could stay paused for ever; and the read snapshot
was held across the whole build, pinning the WAL (the 1 GB WAL in the run). Cancellation could not
be seen either: nothing had been queued, so `!tx.is_closed()` was always false. All of that is
fixed here, and the fixes are the ones the reviews asked for.

**Segments.** `paged::stage` opens a **fresh read snapshot per segment** and pages at most 64 pages
(per-scope cursors carried across segments), then returns; `SocketStep::Again` sends the socket
round the loop and the work lane is released in between. One snapshot is therefore never older
than one segment, so a WAL checkpoint can run past it; `/metrics` gained
`chorus_snapshot_oldest_seconds` (the age of the oldest open catch-up snapshot, `db::Db::
oldest_snapshot_ms`) next to the existing `chorus_wal_bytes`.

**The handoff.** `paged::finish` runs under the writer: it re-validates the account's scope list
(a hello) or the single scope (a pull), folds a bounded tail (4 096 ops and one 256 KiB page per
scope) into the prefix, computes each scope's digest **at that sequence, under the writer**, with
`digest_in`, appends `caught`, and then `sync.rs` sends `Welcome`, enqueues the prefix and registers
the peer — all before the guard is dropped. A `caught` digest is therefore never seeded from a
snapshot and can never be a stale prediction; `digests::seed_snapshot` (the prediction seed) is
gone.

**Bounded attempts, and what the bound does.** A tail over the allowance asks for another segment,
which continues from the staged cursors (progress, not a restart). After 8 handoffs that still find
a tail, the remainder is read in the same bounded pages **while the writer is held**: the log cannot
grow under that guard, so the pass terminates, and memory stays one page. At most 4 restarts are
allowed. A hello restarts when its account's scope list changed (a new scope has no pages yet; a
lost one must not be delivered). A pull from zero — the repair path, whose end the client sweeps
without re-checking the digest — also restarts when the visibility witness changed, because its
pages must be exact. At the bound the device gets
`{"t":"error","code":"catchup_restarting"}` and the socket closes; it reconnects with its cursors,
so it loses no progress and stops holding the lane. The server never resets a cursor to zero.

**Fairness.** The catch-up lane is one fair semaphore and the permit is released between segments,
so a waiter queued behind a long catch-up is admitted before that catch-up's next segment: a
catch-up holds the lane for one segment of pages at a time, never for a whole history.

**Cancellation.** The page callback checks the socket's `gone` flag (set by `run_socket` when the
client closes or dies) and `queue.closed()`, so a dead client stops at the next page instead of
finishing its build for nobody. `!tx.is_closed()` alone could not see it, exactly as the review
said: nothing had been queued yet.

**A witness change does not throw a hello's pages away.** The digest computed at the handoff is the
truth at that sequence, so if an op became hidden (or a late public send revealed an earlier one)
while the pages were being built, the device's digest disagrees and it re-pulls that scope — the
same repair a catch-up already ends with. Discarding the pages there would reintroduce the
starvation the reviews found. Only the `after: 0` repair pull must be exact (above). This leans on
`digest_in` being computed at the handoff rather than predicted: a stale seeded digest is the one
form of this that a client cannot detect.

**Measured (new tests in `tests/sync_e2e.rs`, file-backed server so the snapshots are real).**
`a_long_history_catch_up_finishes_under_steady_writes`: 60 000 ops of history in one scope, a
second device of the same account sending through REST at 100 msg/s for the whole catch-up, and a
third device with an empty replica; it registered in **5.2 s** (the test's stated bound is 90 s)
and ended holding exactly the server's visible ids, with the server's digest, and no repair.
`two_new_devices_finish_their_catch_ups_together`: two empty replicas at once, both complete and in
order (3.3 s). `many_catch_ups_do_not_grow_the_wal`: six catch-ups of a 20 000-op scope leave the
WAL at **17 407 032 bytes after the first and after the sixth** (the test allows +8 MiB), and
`oldest_snapshot_ms()` is `None` after each. `tests/db_pool.rs::
an_open_snapshot_has_an_age_and_none_when_it_closes` covers the gauge. The 5 000-line paging test
now calls `staged`/`publish` helpers, and its `check` asserts every `caught` digest is the truth at
its `to` — so a stale digest fails it — with the exact op-set assertion only where the client asked
for no repair.

Not done here: the witness is still global and conservative (Hydrogen's C1 narrows it so ordinary
edits and deletes stop bumping it), and the cold-digest refold is still unbounded in memory
(Astra's finding 5, item 2). Both are the next items, before the measurements.
## G3b: the bounded socket queue (2026-11-16)

`app/queue.rs` replaces `mpsc::UnboundedSender<Outgoing>` behind each socket with an accounting
gate in front of an unbounded channel: every sender (fan-out under the writer, the paged catch-up,
the socket's own replies, typing, live read receipts) only counts and enqueues, and none of them can
wait for a slow device. A frame that would take the queue past either bound is refused, the queue is
marked overflowed (once, and counted), and `run_socket` closes that socket with
`{"t":"error","code":"slow_consumer"}`. The device reconnects with its cursors and catches up through
the paged path, so it ends complete and in order; a stalled device holds at most its bound plus one
frame, and cannot slow another device, the writer or fan-out.

**Bounds and arithmetic.** `[server] sync_queue_bytes` defaults to 131 072 (128 KiB) and
`sync_queue_ops` to 512; 0 turns either off. 1 500 devices × 128 KiB = **196.6 MB, 20.6% of the
955 MB budget**, and 1 500 × 512 = **768 000 queued ops**. What is charged is what is held: an op
costs `2 × its JSON length + 256` (a parsed `Op` — its Strings and its `serde_json::Value` payload
tree — is two to three times its text; the earlier text-only count understated a stalled queue by
that factor), a fan-out frame is **split** so it never exceeds the socket's byte bound and never
carries more than 512 ops, and a frame with no ops costs its own serialization plus 64 bytes. A
paged catch-up prefix is charged at its *resident* size only (at most 64 KiB; the rest is already
spilled to an unlinked file). One frame is always admitted into an empty queue, so a single op
larger than the bound still makes progress — the same rule as `oplog::scope_page` — and the peak
can exceed a bound by that one frame. A push batch is capped at 4 × `BATCH_OPS` (2 000 ops, four
times what an honest client sends): beyond it every op is answered the retryable `rate_limited` and
nothing is stored, so one 8 MiB frame of tiny ops cannot become unbounded work under the writer.

**What is counted** is what the queue keeps in memory: an op at `2 × its JSON length + 256` (a
parsed `Op` is two to three times its text; the text-only count was A4's undercount), computed once
per fan-out, not once per device; a 64-byte allowance per frame; and a paged catch-up prefix at its
*resident* size only (at most 64 KiB; the rest is already spilled to an unlinked file). One fan-out
frame is **split** at the socket's byte bound and at 512 ops, so one 8 MiB push cannot land whole in
every empty device queue. That is why a cold replica of 3.6 M ops does not trip the bound: it is one
spooled item, not queued payload. A prefix and the closing `slow_consumer` frame are admitted past
the bound - the first because it is the catch-up the device needs and its memory is capped elsewhere,
the second so the device learns why it is being closed. The high-water gauges are raised only for a
frame that was really queued, so a refused one no longer overstates the peak (A7).

**Closing, not pausing.** Pausing a device's live stream and resuming from its cursor was rejected:
resuming needs either the queued ops kept (exactly the memory the bound exists to cap) or a
re-read from the log per device, and a permanently dead device would never resume, so its
"complete" would never arrive. Closing reuses the existing vocabulary and the existing, already
bounded catch-up. Per-connection order stays `seq` order because the queue is one FIFO fed under the
writer (registration still happens after the prefix is queued); on reconnect the paged path
re-delivers anything the device had not received, and ops are idempotent by id. No send is awaited
anywhere, so nothing new holds a database guard across an await.

**The close itself.** The socket's `select!` gains an overflow branch; the closing error frame is
admitted past the bound, then the usual teardown runs with one change: the writer task is awaited for
at most `CLOSE_WITHIN` (2 s) and then aborted, because a device that reads nothing would otherwise
keep the task (and its socket) forever. A device that reads gets the error and a close frame; one
that does not gets a dropped connection, which its reconnect handles.

**Metrics.** `chorus_socket_queue_bytes` / `_ops` (totals now), `chorus_socket_queue_bytes_high_water`
/ `_ops_high_water` (true peaks of one socket's queue, taken at admission, not sampled at dequeue),
`chorus_socket_queue_closed_total` (devices closed for a bound), documented in API.md and OPS.md §7,
plus the older dequeued-depth series. `python scripts/api-check.py` passes unchanged.

**Tests.** `app::queue` unit tests prove the bound is enforced at enqueue, that a refused frame is
not charged, that one frame is admitted into an empty queue, that the op bound binds on its own,
and that 0 turns a bound off. `tests/sync_e2e.rs`
`a_stalled_device_is_closed_at_its_queue_bound_and_catches_up_in_order` starts a server with
96 KiB / 128 ops, sends a real hello from a raw socket that then never reads, and floods about 1 MB
in 8 KiB messages while another device of the same account measures delivery: that device's p95 was
**16.5 ms** (bound stated in the test: 2 s), 120 of 120 messages arrived, the stalled device was
counted closed, one socket's queue peaked at **106 776 bytes** (98 304 + one admitted 8 KiB frame),
and reconnecting with the real client engine ended with exactly the server's visible op ids, in
`seq` order, with matching digests.

## G3b: a device signed out during its pages (2026-11-16)

The review left one question from step 2: with catch-up now paged from a snapshot, can a device
signed out while its pages are being read still receive ops accepted after its sign-out? It cannot,
and the reason is the writer: `pull` rechecks `auth::device_active` in its own writer block *before*
`paged::finish` reads the tail, and everything from that recheck to the enqueue of the prefix and
the un-pause of the scope holds the writer. A sign-out (`DELETE /devices/{id}`) needs that same
writer, as does accepting an op, so either the sign-out is before the recheck (the device is closed
with `unauthenticated` and nothing is queued) or it is after the handoff (the frames were built
from the log as it stood before it, so they contain no op accepted after it). The same holds for a
`hello`, which rechecks at its handoff, and for `push`, which rechecks before it starts a batch.

Proof: `app::sync::tests::a_device_signed_out_during_its_pages_receives_no_later_ops` builds a
40 000-op scope, starts a real `pull` for it on another thread, waits until the scope is paused
(the pull is past its first writer block and reading pages), then takes the writer, signs the
device out, accepts one more op and lets the pull continue. It asserts that no `ops` frame was
queued at all and that the device was told `unauthenticated`. Deleting the handoff recheck makes it
fail, so the test is about that check and not about the timing.

## G3b: fan-out indexed by scope (2026-11-16)


`Shared::peers` is now `app::Peers`: the devices by id, plus a `by_scope` index (scope → device
ids) kept in step in the same lock, so a fan-out touches only the devices that hold a scope its
batch carries. Registering a device, replacing it and removing it update both; a scope change
re-indexes that device (an account's scope list is only recomputed when an op could have changed
it — `digests::visibility_changing`, the predicate `before_project` already acts on, so there is one
list of such kinds and not two). Visibility is decided once per (account, op), not once per
(device, op), and the end-of-catch-up digest once per (account, scope, window).

The frames a device receives are unchanged, and their order is unchanged because a device's frames
are per-device: the scope pass sends `scope` frames first (as before), then `ops` in scope order,
then `caught` in scope order. The candidate devices are collected from the index in id order, so
the fan-out is also deterministic now, which the load harness's numbers do not depend on but the
test does.

`/metrics`: `chorus_fanout_peers` now counts the devices a fan-out *considered* (those holding a
scope it carries) rather than every connected device, and the new gauge
`chorus_fanout_scope_index` is the index's size in (scope, device) pairs (API.md, OPS.md §7).

Proof: `app::sync::tests::the_indexed_fan_out_sends_exactly_the_reference_frames` keeps the old
fan-out as `fan_out_reference` under `#[cfg(test)]` and runs the same batches through both — public
messages, an aside, a reaction, an edit, a batched pair, view denial, a guest grant, a
role/permission change, leave, rejoin, a read mark, delete/restore and a late public send with a
reply — comparing every device's exact sequence of frames after each batch. Breaking the index
(skipping the re-index after a scope change) fails it at the first batch; narrowing the
recompute gate to `space.*` fails it at the guest grant, which is the case a `channel.*` op changes
someone's scope list.

Not changed: `reads::relay` still walks every device per read mark to find the viewers of a
channel; read marks are few and the walk is account-filtered, and it must stay byte-identical to
the reference (the differential test compares its frames too).

Next numbered step: narrowing the digest invalidation, then the reviews left over from step 2 and
the measurements of both kept-seed shapes under the machine-wide lock.

## Identity lane D3: benches, a primary below `front`, and the pref's op id (2026-11-17)

**Benches must run in `--release`, not in the `gate` profile.** IDENTITY §13's numbers (cold ≤ 10 ms,
warm ≤ 2 ms, `may_speak` ≤ 0.2 ms) were taken in release. The `gate` profile is LTO-off with 16
codegen units and is about twice as slow on the same shapes — the core bench
(`identity::tests::resolve_500_members`) fails its own 2 ms warm line under `--profile gate` on this
machine. `tests/identity_cost.rs` says so in its header; run it with
`cargo test --release -p chorus-server --test identity_cost -- --ignored --nocapture`.

**A primary cannot sit below the `front` layer.** `front::normalize` keeps at most one primary and
only on the `front` level; a `co-conscious` primary is cleared. So "today's legacy `default_author`
reads only `front`, the resolver's pool also holds a `co-conscious` primary" is not a difference
today's data can produce. The real fourth difference between `default_author` and the resolver is a
person account with something fronting: the resolver speaks as the person's own member (D-003
"always the speaker"), `default_author` asks what is fronting first.

**`pref` keeps no op id.** The projection's `lww_keyed` writes the winning value and its `hlc`, not
the op id, so §3.6's equal-clock tie-break has nothing to compare on a `member_subsystem:` pref; the
loader supplies the empty id (which loses to any id). Nothing competes with a pref today because
there are no relation rows; when a link row and its pref are written in one batch, the row's op id
is what the tie-break compares.

**The gate's 150 ms search budget test fails while another checkout's workspace test runs.** It
passes alone at 117–132 ms; four gate attempts tonight failed only on it (154–171 ms) with every
other stage green. The common brief's rule applies: run it alone twice, gate once more, then report
without looping.

## Notification fan-out: the identity_cache gap against the ingest budget (2026-11-23, D3 r9, r10)

SPEC §9 asks for 2 000 ops/s of ingestion, 0.5 ms per op, and `activity::on_op` runs inside the
ingest call. Two release benches in `tests/perf.rs` (`--ignored`) measure it with every recipient
notified (`notify_channel: all`), so the queue runs and inserts for each:

- `deep_thread_chain_32_budgets`: a shared space, 9 recipients, none with a `chat_exclude:` pref, a
  message in a 32-deep thread and a flat control. **Meets the budget** since D3 r10.
- `fanout_identity_cache_gap`: a DM (1 recipient) and a shared space whose 9 recipients each have a
  `chat_exclude:` pref, at depth 32 and flat. **Fails today and is kept strict on purpose**; do not
  loosen it.

What the cost is made of:

- The sync rule (`visibility::op_recipients`) walks the chain once per op (`visibility::Chains`).
- Each recipient's chat policy is worked out once per op (`identity_load::chat_policy_after`, D3
  r10; before, `queue` resolved every notified recipient a second time and walked the chain again).
  In a shared space, an account without a `chat_exclude:` row on this chain is answered from the
  walk, one space read and one `pref` range read, with no load and no resolve. That answer is exactly the full resolve's
  (`fanout_agreement::the_chat_policy_shortcut_equals_the_full_resolve`).
- A DM recipient, or one with a `chat_exclude:` row on the message's chain, still pays one cold
  load and resolve. Until the D3 merge's review finding 4 the trigger was account-wide and
  sticky (one row on any channel of any space, even a cleared one, put the account on the slow
  path in every shared space it is in) and paid whether or not the recipient was notified (`on_op`
  worked out the policy for every account whose level is not `none`, before knowing whether it
  rang). Now: (a) outside a DM, `on_op` works out a policy only for an account it would notify
  (there the policy can only take an account out; `Kept::Members` needs a DM space), and (b)
  only a row on one of the walk's hops counts (stage 4 reads no other key there). Both are exact:
  `fanout_agreement::judging_only_notified_recipients_queues_the_same` and
  `the_chat_policy_shortcut_equals_the_full_resolve` (with exclusions on and off a chain). What
  is left: DMs, and notified recipients who excluded someone on this very chain. A larger DM
  shortcut (review finding 4c: well-formed lists, no own members on the root's list, no exclusion
  on the chain → open) was not done.
- Its cost is **per recipient × that account's identity data**: `identity_load::load` reads all
  of its prefs, members, groups and states and every chat of every space it is in. On the
  benches' tiny accounts that is about 0.05–0.15 ms. On §13's world (500 members, 400 chats) the
  repo's own measurement (`tests/identity_cost.rs`, release, this machine) is load 2.1–2.2 ms and
  **cold load + resolve 3.7–3.8 ms**: a DM message costs about 3.8 ms/op (≈7.5× the 0.5 ms
  budget), and 9 such recipients about 34 ms/op (≈70×). So the bench's DM case passing says
  nothing about a real DM.
- The fan-out's per-recipient statements (`pref`, names, the notification insert) are cached
  (D3 r10); uncached, they cost more than the policies.

Numbers (release, owner's PC under normal desktop load, ms per op, 3 runs each):

| Code | shared d32 | shared flat | DM d32 | DM flat | exclusions d32 | exclusions flat |
| --- | --- | --- | --- | --- | --- | --- |
| r9 (`4f8e2b95`), realistic bench | 3.446 / 3.099 / 3.240 | 1.001 / 1.125 / 1.014 | 0.537 / 0.602 / 0.498 | 0.206 / 0.183 / 0.166 | 4.596 / 4.686 / 4.481 | 1.240 / 1.155 / 1.301 |
| policy once, shortcut (`584094b1`) | 0.542 / 0.534 / 0.513 | 0.403 / 0.460 / 0.406 | 0.207 / 0.219 / 0.223 | 0.116 / 0.113 / 0.106 | 1.572 / 1.670 / 1.544 | 0.604 / 0.578 / 0.610 |
| + cached statements (D3 r10 final) | 0.398 / 0.382 / 0.480 | 0.253 / 0.250 / 0.266 | 0.153 / 0.166 / 0.171 | 0.060 / 0.066 / 0.050 | 1.409 / 1.736 / 1.423 | 0.425 / 0.421 / 0.380 |

(Round 9's own bench notified nobody, so its 1.43–1.77 ms/op skipped the queue entirely.) The
shared case's margin is thin (0.48 in one run): anything added per recipient on that path needs a
bench run.

**The gap:** about 3.7–3.8 ms per recipient that pays a cold resolve on §13's world, times the
number of such recipients of one message (the bench's 1.4–1.7 ms/op with exclusions at depth 32 is
its tiny accounts). Who pays: DM recipients, and notified recipients with an exclusion on the
message's own chain. Bench at the D3 merge (release, 3 runs, ms/op at depth 32), before → after
finding 4: exclusions off the chain 1.54–1.77 → 0.39–0.42; exclusions on the chain with nobody
notified 1.30–1.85 → 0.26–0.32; exclusions on the chain, everyone notified, 1.46–1.90 → 1.62–1.67
(unchanged, the gap); DM 0.17–0.22 → 0.17–0.21 (tiny account). It closes with `identity_cache` (IDENTITY.md §3.3) or the
ACCESS.md tables. Any deploy containing D3 waits on it until the measured worst case meets SPEC §9
or the owner accepts the numbers (PROGRESS.md board).

## What D3 leaves for ACCESS.md (2026-11-23, D3 r10)

`docs/ACCESS.md` does not exist yet. The identity resolver branch (D3, `t3/identity-core-resolver`)
deliberately left these for it; each has a PROGRESS.md row under track I (I-D3a to I-D3e).

- **Refusal parity (I-D3a).** A write naming a message hidden from its author and one naming an
  unknown id are refused differently: `forbidden` "you don't have the view permission in this
  channel" against an `unknown_parent` hold, and a repeat `message.send` on a hidden id against a
  fresh id. The prober must already hold the id (80 random bits; its sources are quotes and
  forwards, which already showed the content) and learns one bit: the message exists and is hidden
  from it. Equal answers need ACCESS.md's one "may see" function on the stored channel.
- **The "erased" existence hint (I-D3b).** `perms::target_erased` (the creating op is in the log:
  `message.send`, `message.forward`, `post.create`; purge keeps the kind) has no scope filter, so a
  guest of any space naming a purged id from another space learns "erased" rather than "no such
  message". Before the purge, `foreign_space` already answered "that message is in another space"
  for the same id, so the purge leaks nothing new. A scope filter is not a one-liner: a vote's
  scope is `account:` while the poll's send is in `space:`.
- **Held dependents (I-D3c, not ACCESS.md's but before it).** Only ops the server answers with
  `unknown_parent` wait for a parent across batches (SYNC.md "A dependent across batches"). A
  reaction (`perms.rs`, "no such message"), a new thread ("the thread's message isn't here yet",
  but a permanent `forbidden`) or a pin (`need(None, "pin")`, "no such channel") on the device's
  own slow-mode-held message is refused for good. The owner skips the presence check, so a thread
  on its own held parent is accepted, and a reply in it is then told "The message this thread
  belongs to was deleted" (`read_only` on `MissingParentMessage`) although the parent arrives
  later — a second answer to "was this erased" next to `target_erased` (D-443). Smallest fix: one
  `perms::missing_target`, and `read_only` answering `unknown_parent` for a missing parent that is
  not `target_erased`; the device side already handles it through `ParentState`.
- **The fan-out cost (I-D3d).** See "Notification fan-out: the identity_cache gap" above. The
  ACCESS.md tables are one of the two ways to close it (the other is `identity_cache`).
- **Copies of chain visibility (I-D3e).** (a) SQL `ancestry::visible_channel_sql` — batched digest
  pages, REST reads and the notification delivery recheck; (b) Rust `ancestry::chain_admits` — sync
  per op and fan-out, which share `visibility::op_recipients`; (c) `visibility::channel_accessible`
  / `message_accessible` — related-write checks; (d) `search_view::CurrentView::channel_visible`;
  (e) since the D3 merge, `search_view::CurrentView::kept_chat_visible` — integration's D-098
  kept-chat check for REST reads (`messages`, `receipts`). Integration wrote (e) as a loop of its
  own capped at 8 levels, which hid threads 8 to 32 deep from REST reads; the merge rewrote it over
  one `ancestry::walk` (root's list only, malformed list on any hop closed, a missing parent
  closed), sharing `kept_chat_rule` with (d).
  `tests/fanout_agreement.rs` pins (a) against (b), whole and windowed. ACCESS.md slice 1 merges
  them into one.

## ACCESS-1a: the differential budget, the replay oracle, and drift triage (2026-11-27)

`crates/chorus-server/tests/access_differential.rs` on the ACCESS-1a branch, `--profile gate`,
in-memory SQLite, fixed seed `ACCESS_SEED = 0x000A_CCE5_51A0_5EED` (`RngSeed::Fixed`, ChaCha;
`PROPTEST_CASES` does not reach it, `ACCESS_CASES` does, `DEFAULT_DEBUG_CASES`/`DEFAULT_GATE_CASES`
when it is unset):

| Run | Cases (+ baseline) | Steps | Wall | us/step |
| --- | --- | --- | --- | --- |
| verify (`DEFAULT_GATE_CASES`) | 88 | 1683 | 36.7 s | 21.8 ms |
| `ACCESS_CASES=24` | 24 | 453 | 11.0-11.5 s | 24-25 ms |
| `--quick` debug (`DEFAULT_DEBUG_CASES`) | 12 | 229 | 9.6 s | 42 ms |

`ACCESS.md` §6.2 assumed 80 ms/step; the measured step is ~22 ms in `--profile gate` (the 1a read
matrix is unbatched, but worlds are <= 45 objects and the write probes roll back inside a
SAVEPOINT), so 88 cases buy ~37 s of real work against the 50 s line while keeping §6.2's floor of
12 cases. Two runs with the same seed produced identical step counts and identical drift hit maps;
only the wall clock moved. `python scripts/verify.py` runs the whole workspace under
`PROPTEST_CASES=64`, which this test ignores on purpose.

Three findings from triaging the first runs:

- **An accepted op id is replay, not an access decision.** `ingest::accept` answers with the
  original op's ack and applies nothing (`SYNC.md` §4.2). The harness judged the replayed
  `message.send` with `judge_write`, so a deleted-space denial arrived as an "unlisted" mismatch.
  It now checks the replay contract itself (same ack, no new op, payload never applied) and skips
  the judgement: one of §6.1's accepted oracles, beside the three id-collision cases it names.
- **A read-matrix difference may only be attributed to a documented product change.** D-453 (the
  author's own message after losing `view`), D-454 (the guest/member history floor, decided from
  the reference's own floor inputs rather than by direction), or the pre-Row-4 `CurrentView` front
  source. The last is accepted only for a live, public message the account can still `Fetch`, so
  the difference is Find-specific; a hidden, deleted, or unfetchable hit fails the build as a
  leak. The earlier blanket "find -> search drift, anything else -> guest drift" mapping would
  have swallowed exactly the leaks §6.3 says are fixed in 1a and never listed.
- **The pre-1b search drift needed a purpose-built case.** Alpha fronts `AlphaSub`,
  `chat_exclude:` hides all his own members in `#open` (reference Find folds it in G7
  `chat().visible`), then Bravo posts there. `CurrentView::message` answers from
  `api_data::current_front` without the exclusion and returns the message. All ten
  `fixtures/access/known_drift.json` entries reproduce on both suites; none is a leak.
