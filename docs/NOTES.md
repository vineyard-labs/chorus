# Notes

> Standing implementation rules, platform traps, and environment notes. Historical round logs, benchmarks, and triage details live in [docs/archive/NOTES-2026-11-to-12.md](archive/NOTES-2026-11-to-12.md).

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
- The feed editor's live preview counts only our own posts (`FeedRules.matches`, Android); `feed_filter` is exported in FFI (`chorus_ffi::feed_filter`), while the grammar has no content-warning key, so F6.7's "Hide posts with content warnings" switch is not built (UI21).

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
  `web/src/lib/lazy-screens.ts`), wasm ≤ 560 KB gz (D-108, raised by D-524). Notes or handoffs quoting 200 KB JS / 300 KB wasm predate those decisions.
  Moving code behind `import()` used to make the opening script *bigger*: rolldown (Vite 8) put every
  module that both the opening script and a lazy file import into a shared chunk of its own, and each
  chunk costs gzip overhead (the remap screen alone: +3.1 KB for nothing new in the opening). Since
  I3b `vite.config.ts` keeps everything the opening imports in one chunk (`codeSplitting.groups`,
  tag `$initial`): 299.2 → 279.3 KB gz opening, 401 → 375 KB in all. The one stylesheet then has its
  rules in import order, as `vite dev` always had; a screen-by-screen pixel comparison of both builds
  showed no change. Measure with `npm run build` and verify.py's `bundle_budgets` arithmetic.
- Several worktrees sharing `F:\DunBuild\chorus-target` can see each other's artifacts as fresh
  (clippy: `no profiles in the root` with the module present; CLI tests running another tree's
  `debug/chorus-server.exe`; `os error 32` on a test exe). `touch` the crate's `lib.rs`, serialize
  gates, or give the worktree its own `CARGO_TARGET_DIR` (OPS.md §8).
- Android JVM tests load the host `chorus-ffi` DLL through JNA; their Gradle tasks declare that
  DLL and `fixtures/` as inputs. Keep those inputs when moving build dirs, or Rust-only changes
  leave the tests `UP-TO-DATE`. App-module tests calling the real core need the plain JNA jar and
  `jna.library.path`.
- A web message-search timing test (16 ms) can fail under Gradle load; rerun before chasing it.
- `blobs::tests::a_page_of_uploads_in_flight_does_not_reset_the_sweep` can fail only in a full gate
  run ("the sweep moved past the page in flight": 0, expected 1) and passes alone in 0.05 s (seen
  2026-11-27, `ACCESS-core-deps` r4). The sweep page cursor `EXPIRY_CURSOR` is process-global and
  `app::jobs` calls `expire_uploads` on its timer from tests that run a server: a short page from
  another database sets the cursor back to `None` between this test's two calls, which then re-reads
  the in-flight page. The test's `sweep_lock()` only serializes the tests that take it, not the job.
- `F:\DunBuild\chorus-gate.ps1` takes the machine-wide lock (`F:\DunBuild\revisit-scratch\gate.lock`)
  **itself** (create-new, 5 s retries, then a 25-minute stale timeout). Do not pre-create that file to
  "reserve" a slot: the script treats an existing lock as another lane's and waits out the whole
  timeout before deleting it, which looks exactly like a stuck gate (2026-11-20). Run the script and
  let it queue; for any other one-off heavy `cargo`, take the same lock the same way and remove it in
  `finally`. A `cargo fmt`/`cargo test` started outside the lock can hang on another gate's package
  cache lock - format with the toolchain's `rustfmt.exe` directly when that happens.

## Agent tooling (2026-11-29, DeepSeek, REVISIT wave 11)

- Wall-clock budget tests are named once in `scripts/verify.py` `TIMING_TESTS`. Every other run
  skips them (one `--skip` per name) and `--perf` runs only them, one at a time; both check the
  names against `cargo test -- --list`, so a renamed test fails the run instead of drifting out of
  the list. Merges and deploys run `--perf` (gate `-Perf`). Ratio-based scale tests
  (`search_scale`, `activity_scale`, `authors_scale`, `notifier_scale`) stay in the default run:
  they assert shapes and relative cost, not an absolute number of milliseconds; the web
  `search.test.ts` 16 ms tests also stay (vitest has no exclusion the test honours).
- Load-sensitive tests are named once in `scripts/verify.py` `LOAD_SENSITIVE_TESTS` and handled
  like `TIMING_TESTS` (skipped by default, run by `--perf` alone, the same name check): tests with
  no millisecond budget but a fixed wall-clock wait a loaded machine outruns, each passing alone.
  Today: `chaos` (`tests/chaos.rs`; its setup asserts "A's other device has the ack" after a
  fixed settle, the flake core-deps r7 and r13 gates hit) and
  `blobs::tests::a_page_of_uploads_in_flight_does_not_reset_the_sweep` (full-gate-only).
- `F:\DunBuild\chorus-gate.ps1` now touches `crates/chorus-core/src/lib.rs` (mtime only) and
  removes `chorus-acc-diff-*` directories older than 2 h in the env's `CARGO_TARGET_DIR` before
  verify (the differential test leaves them; they filled F: on 2026-11-28), and logs both.
- **Shared-target trap** (what the `lib.rs` touch is for): two worktrees on one
  `CARGO_TARGET_DIR` can reuse the other's `chorus-core` build through a path-dependency
  fingerprint ("cannot find access/identity", "no profiles in the root", another tree's test exe).
  Touch that `lib.rs` or `cargo clean -p chorus-core --profile gate` before a gate; give a
  long-lived worktree its own target.
- `F:\DunBuild\save-wip.ps1 -Worktree <path> -Lane <name> -CoAuthor <who>` saves a stopped lane's
  dirty tree as one `wip:` commit by explicit path (ignored files are never staged; refuses `main`,
  the integration branch, or a half-finished merge/rebase) and prints the hash.


- **Linker & fingerprint trap (Windows):** setting `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link` links cleanly, but toggling the env var between commands invalidates workspace fingerprints (~272 crates). Only opt in consistently inside `F:/DunBuild/chorus-env.ps1` if used.
- **Consolidated test suites & inline test extraction:** `crates/chorus-core/tests/` has 2 binaries (`access_fixtures`, `suite`) and `crates/chorus-server/tests/` has 11 binaries (`access_callers`, `access_choke_point`, `access_differential`, `identity_cache`, `identity_load`, `rebuild_log`, `guards`, `api`, `sync`, `storage`, `identity`). `rebuild_log` stays standalone because `tracing` caches global callsite interest process-wide. Large Rust modules place unit tests in `tests.rs` submodules (`#[cfg(test)] mod tests;`).
- **Gate single-compile & concurrency (`scripts/verify.py`):** compiles `--workspace --profile gate --no-run --message-format=json` once, lists tests across compiled binaries directly, runs compiled Rust binaries with a 2-worker pool (`--test-threads=4`), then runs `npm test` uncontended followed by concurrent `npm run check` + `npm run build` (`--perf` keeps every timing test strictly serial on the compiled `.exe`s without re-invoking Cargo); Gradle runs receive `-Pchorus.devVersion=true` so non-Android commits keep debug manifest/lint tasks `UP-TO-DATE`.

## Fixtures and the shared core

- `CHORUS_FIXTURES_BLESS=1 cargo test -p chorus-core --test suite -- fixtures` rewrites *every* fixture file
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
- `chorus-core` must stay pure. For new sorts in core use `chorus_core::sort` (`by`, `by_key`,
  `ord`): each std sort instantiation costs ~4 KB of wasm. Its ordered maps and sets are
  `chorus_core::map`'s, never the std ones: see "Compact maps" below. Avoid serde
  internally tagged enums and `flatten` (use `tagged!`); with `#[serde(remote = "Self")]` call
  `<T as Deserialize>::deserialize`, not `T::deserialize`. `wasm-opt`, `opt-level = "s"` and fat
  LTO don't help gzip size. The core `editor` feature is enabled by `chorus-ffi` only.
- **The identity resolver costs the web core ~60 KB gz** (I3p, 2026-12-12). At 79ed89a1 the wasm
  was 472.5 KB gz; the lineage readers add 7.6 KB, and anything that takes an `identity::Config`
  from JSON adds ~25 KB for the parse alone and ~35 KB more for stages 2-3 and the preview: 540 KB
  gz with `remapPreview`. That passed D-108's 500 KB, so the owner raised the budget to 560 KB
  (D-524) and the preview ships in the one core. The real headroom was
  ~3 KB (557.4 KB at bef03b18). I3b added the remaps reader and `create_batch` (+5 KB) and moved the
  identity code's std sorts and `collect()`ed maps and sets onto `chorus_core::sort` (-5 KB): 557.3 KB.
  I3u's upgrade recovery added 0.4 KB: 557.7 KB, 2.3 KB left. `verify.py` builds the wasm and runs `wasm-bindgen` when `wasm-bindgen` is on PATH; run `scripts/build-web-core.ps1` if iterating outside `verify.py` or if `wasm-bindgen` is not on PATH,
  or its web tests and bundle line are about the old core. D1a's device `Config` builder shares this code, but measure every addition. To see
  what is large, build with `CARGO_PROFILE_WASM_STRIP=none` and sum the code section by function name;
  D1a on 365cc710 measured 568.7 KB gz before sharing the device loader and reading the
  projected remap columns directly. Using sorted slices for the lineage join and reciprocal
  units, and shared sorts for handles, acknowledgments and canonical keys brought the combined
  build to 558.6 KB gz. Keep the JSON projection and the in-memory projection on the same
  `lineage::projected` reader and the preview and `identityShown` on `device_config`. Measure with
  `cargo build -p chorus-wasm --target wasm32-unknown-unknown --profile wasm`, `wasm-bindgen`, then
  gzip -9 of `chorus_wasm_bg.wasm` (the gate's bundle line reads the same bytes after `npm run build`).
- **Compact maps** (2026-12-12, for D-524's budget). In core write
  `use crate::map::{Map as BTreeMap, Set as BTreeSet};` (inline: `crate::map::Map`), never
  `std::collections::BTreeMap`; `tests/suite/choke_points.rs` fails on it. Native builds cannot see the
  difference (there `Map` *is* `BTreeMap`), but on wasm it is a `Vec` of entries plus one shared,
  non-generic index, because every std B-tree key/value type cost 2-5 KB of code. The same maps took the
  web core from 559.8 to 504.3 KB gz with the same output bytes, and 50k-op loads and projections are
  as fast as before (a node bench over the real exports: 55k ops restored, projected, absorbed in
  random pages). It has the `BTreeMap` methods core uses: if a new one is missing, the wasm build says
  so; add it to `map/compact.rs` and to the property test there. Two differences: `range` with its
  ends swapped is empty instead of a panic, and `iter_mut`/`retain`/`into_iter` first put the entries
  themselves in key order, so do not call them per op on a large map. `access/reference` keeps the std
  maps: it is never in the wasm. What is large now: deserializers from an owned `Value` (~295 KB raw,
  one per type already; only `Op` and `MemStore` are also read from text, on the cold-start path) and
  the hash maps in `projector.rs` and `sync.rs` (~36 KB raw, on hot paths).
- **Sizing two checkouts with one Cargo target:** cargo compares file times, not trees, so the second
  checkout's `wasm` build can be "Finished" in a second with the first one's code. Touch
  `crates/*/src/lib.rs` first.
- UniFFI: an error field named `message` clashes with `Throwable.message` (call it `reason`);
  `uniffi.toml` sets `disable_java_cleaner` for minSdk 29; `cargo ndk` needs `--lib`; the host
  bindgen must use the same profile as its DLL.
- Android, JBR and Node ship different Unicode case tables: fallback name ordering uses
  ASCII-only folding (D-091). Android's tables can also lag Rust's for new characters.
- **Open: `to_markup` cannot round-trip close-crossing entities** (found 2026-11-18 by
  `chorus-core --test suite -- text_props`, `serialize_then_parse_is_stable`, seed `cc 6c942cb9…`). Input
  `_~~_[_@kai_🌌](https://a.b)` parses to `text "~~@kai🌌"` with `Italic 0..6`, `TextLink(url) 2..8`
  and `Mention(kai) 2..6` — a link that *crosses* the italic's end. `to_markup` pops through the
  crossing link, closes and reopens it (`*\\~\\~[@kai](https://a.b)*[🌌](https://a.b)`), and the
  reparse cannot rejoin the two links: `TextLink 2..6` + `TextLink 6..8` instead of one `2..8`. The
  fix is a semantic choice (clip or extend one entity when the parser builds the set), not a
  serializer patch; the failing case is not pinned in `text_props.proptest-regressions` so it does
  not keep every lane's gate red. Whoever owns text markup: decide which entity wins, then pin it.

## Server and SQLite

- **A deferred transaction cannot wait for the write lock (D-519):** SQLite's `busy_timeout` runs only at `BEGIN`, so a `DEFERRED` transaction upgrading to a write fails immediately with `SQLITE_BUSY`. Never call bare `conn.transaction()`, `unchecked_transaction()`, or bare `SAVEPOINT`; always use `db::open` / `db::open_existing` / `db::write_immediately` (`TransactionBehavior::Immediate`) and `db::savepoint`. A still-busy database maps through `app::failure::api` to wire code `busy`, never `internal`.
- **Migration helper trap (since `0040_key_root`):** `0040` adds columns in Rust (`db::key_root_columns`), so never replay raw `MIGRATIONS[..n]` SQL alone; use `db::apply_bare(conn, name, sql)` / `db::migrate_to`, and never assert a named migration is `MIGRATIONS.last()`.
- **Access choke-point guards:** source guards in `tests/guards/` and `tests/access_choke_point.rs` track callers outside `access/` by path (`access/chain.rs`, `access/read.rs`); moving or adding public ancestry/access helpers requires updating the guard metadata in the same commit.
- Migrations must be idempotent (`IF NOT EXISTS`, delete-then-fill): restore tests rerun them by
  lowering `schema_version`. SQLite has no `ADD COLUMN IF NOT EXISTS`, so three `tests/api/posts.rs`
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
- **Server projection-rules version (`project::PROJECTION_VERSION`):** bump it in
  `crates/chorus-server/src/project.rs` (and update `PROJECTION_GOLDEN_PIN` for
  `projection_rules_golden_digest_matches_pinned_version`) whenever projection output changes for
  the same op log (columns, `clocks` metadata, derived tables, FTS). `server_meta.projection_version`
  records what built the stored projections (`0` when absent); `open_for_server` / `open_for_rebuild`
  (holding `.server.lock`) capture one `pre-migrate-<ms>.db` copy before migrating or rebuilding,
  and automatically run `project::rebuild_swap` when `stored < PROJECTION_VERSION` (fresh DBs and
  `rebuild_on` record the current version; equal versions skip rebuild; non-server CLI commands
  refuse with `project::NEEDS_REBUILD_MESSAGE` instead of racing `.server.lock`; a failed rebuild
  refuses startup with the pre-migration copy kept; a leftover `chorus.db.before-rebuild` beside
  `chorus.db` is moved to `chorus.db.before-rebuild-<ms>` and logged once). **Cost & restores:** a
  bump costs a `VACUUM INTO` copy plus `rebuild_swap` on the first start (~64.1 s copy + **34.5 s**
  rebuild on 509,845 ops, **103.45 s** end-to-end on the 500k `ns2-pristine` seed, `gate` profile,
  Windows 11 PC; second `migrate` **0.04 s**, `backup` **261.84 s**, inside `install.sh`'s 600 s
  wait). Restoring a snapshot taken before a `PROJECTION_VERSION` bump would fail `compare_rebuild`
  against current rules and clear `verified.json`, so `backup::stage` rebuilds the staged copy
  instead of comparing when `projection_version < PROJECTION_VERSION` (and compares when equal).
- The server has no IANA timezone database: daily totals use a fixed UTC offset; clients split
  intervals at DST transitions before calling core.
- Search cursors carry no bm25 score (it depends on unreadable rows); visibility filtering runs
  before LIMIT. Blob GET/HEAD return the same "missing" for unreadable and absent hashes.
- Post history (D-107, migration 0018) is derived: a base plus compact diffs regenerated by
  rebuild; the log keeps every full edit payload.
- `account` (handles, kind) is a server-owned table, not derived: rebuilds keep manual changes,
  so back it up before editing it on the server.
- HTTP push/pull sync fallback is specified in SYNC.md but not implemented.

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
- The client engine never rides a dependent with the op that creates what it names (D-167 P-3,
  D-443), so an e2e test that wants to prove the **server's** same-batch `held` propagation must
  push the batch by hand (`Device::push_raw`, built from `Device::op` so the ops never enter the
  outbox). A test that instead queues the chain and expects one ack with `[parent, dependent]`
  will see one batch per level and is testing the client, not the server.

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
- Ops reach IndexedDB a moment after they show (write-behind). This device's own unsaved writes
  (the core's `local_ids`) go to localStorage (one key per row, `chorus-unsaved-record:[...]`:
  Web Storage has no cross-window read-modify-write, so a shared key loses rows; an older Chorus
  wrote `chorus-unsaved-ops`, of which only this device's own unsent writes are imported, once
  (recorded in `kv`); that key is never written by this code, since an older tab may still be
  appending to it and Web Storage can't make a check-then-write atomic) when they are made (and
  again on `pagehide` for what didn't fit), and back into IndexedDB at the next start; a row
  localStorage can't take is shown as not saved yet until IndexedDB has it (r18: comparing the older
  key with what was imported and removing it when the page-close write hits the quota is not safe
  either: each browser process reads a cached copy of localStorage, so the compare can miss an
  older tab's append that already landed elsewhere);
  core's `relist_unsent` re-queues them. Without it, a reload right after an offline send lost the
  message.
- `web/src/lib/sync/persist.ts`: the fence scan (`fenced_writes_choke_point.rs`) reads any `.add(`,
  `.delete(`, `.put(` or `.clear(` in that file as an IndexedDB write, a `Set`'s included. Keep
  in-memory collections there as arrays (D-488 web host lane, 2026-12-04).
- IndexedDB `chorus` is at version 3 since the record-aware web host (D-488 phase 2C). A tab still
  running an older bundle blocks the upgrade until it closes (the new tab says so before mounting),
  and a stale cached bundle opening afterwards gets `VersionError` (it cannot open; reloading fixes
  it). `FakeIdb` in `browser.test.kit.ts` models these rules; no real-browser test covers them yet.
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

`cargo test --profile gate` once failed on `#[tokio::test]` in `tests/api/rest_fuzz.rs` with "cannot determine resolution for the attribute macro ... import resolution is stuck", right after clippy had compiled the same file. Rebuilding that target alone worked and the next full gate passed. If it shows up with no change near the macro, rebuild before investigating.

## 2026-11-08: an Android deploy can run the PC out of commit

`deploy-linux.ps1 -Android` crashed the Gradle daemon ("insufficient memory", `hs_err_pid*.log` and `replay_pid*.log` left in `android/`; delete them) with about 4.5 GB of Windows commit free, though RAM was not full. It fails before anything is uploaded, and a retry passed. Lots of browser tabs and other apps are what eat the commit.

## 2026-11-25: a fresh worktree needs its core bindings before the gate's `--android`

`scripts/build-android-core.ps1 -Debug` writes the UniFFI Kotlin bindings (`android/core-bridge/src/main/kotlin/uniffi/`) and the native libs (`android/core-bridge/src/main/jniLibs/`); both are gitignored, so a fresh worktree has neither and the gate's Android stage fails every `core-bridge` test with `Unresolved reference 'uniffi'`. Worse, that run leaves the app module's incremental state poisoned: after generating the bindings, `:app:compileDebugKotlin` then dies with `BackendException: Backend Internal error: Exception during IR lowering ... OutOfMemoryError` though the same sources compile cleanly afterwards. Delete `$env:CHORUS_GRADLE_BUILD_DIR\app` and rerun. Generate the bindings once per worktree, before the first gate.

