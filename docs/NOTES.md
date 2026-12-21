# Notes

- Group relationships (2026-12-21). `form: "v2"` also belongs on sparse note and visibility
  writes for v2-only rows. Without it, the replica picks v1 and ingest rejects a form conflict.
  A group end alone sets no ident4 bit. Functional types and advanced row fields can set it,
  and non-bridge Contains needs ident1. Use the existing device review with the planned ops.
  On Android the first relationship can predate the chat snapshot. Read its type from
  `authorshipProjection` when `identityProjection` is absent.

Non-obvious findings: library traps, platform limits, reasons a design had to change. Grouped by
area; add new findings to the right section (one or two lines, date + agent if useful). Keep the
conclusion here and the investigation in the commit. The pre-2026-11-05 notes, with the full
perf and review write-ups, are in `git show a9c3c2e:docs/NOTES.md`.

## Identity release journal (R2f2a, 2026-12-18)

- R2f2b should call `identity_release::stage` with the complete eligible `PlanInput` for
  each source and audience in the transaction that read access. Keep cause and path ids
  stable. Staging recovers prior schedules privately. Use `released_view` for reads.
  Missing journal means empty. Seed a new conservative plan on first entitlement or restore.
- The five-second job advances staged time boundaries across ordinary switches and
  card renames. Access, relation and policy edits park a due revision with its schedules
  intact. On the next worker tick R2f2b must drain `needs_restage` for viewers and spaces,
  re-read access and call `stage` in the same transaction. Successful staging clears
  the flag. Enqueue the next boundary after release. A switch that changes condition
  output needs its own fact from the producer, as specified in IDENTITY §10.2.
  Only the notices returned after commit may invalidate other caches.
- A withheld fact keeps the complete revision staged. Facts can affect the same
  front, selector, directory or count partition. The planner gives us complete
  observables without a per-fact inverse. Dropping one action could still reveal
  its change through another or remove the previous interpretation. R2f2b must
  supply a complete eligible replacement when access changes. Preserve the prior
  aggregate schedules until commit even when the replacement names new causes.
- Check proofs against the stored JSON before applying schema defaults. A new planner
  may change the due. Wait for the later of the stored and recomputed dues. A withheld
  replacement carries its predecessor's due in the proof-covered `withheld_floor`.
  Quarantine and access parking disable the timer while retaining the due as a floor.
  To repair a quarantined audience, rebuild its complete plan from trusted source data
  and current access and call `identity_release::stage` in the same write transaction.
  It logs replacement, keeps authenticated schedules and the readable due, and clears
  an invalid old view. Do not clear quarantine or edit the due by hand.
- Core's `plan_with_schedules` captures per-reader draws inside the planner. A space's
  combined due alone cannot reproduce them. Use `revision_due` for mixed edits so a
  new fact cannot outrun a stricter pending reveal.

## Identity effect previews (R2p, 2026-12-18)

- `identityPreviewType(cfg, moment, change)` and `identityPreviewRelation(cfg, moment, change)`
  take three JSON strings and return JSON. Use the resolver bridge inputs below, adding
  `moment.names` (id to display name, including chats, types and groups) and
  `moment.terminology` (word to preferred word). Pass a complete proposed `RelType` or
  `Relation`, including ids and unchanged fields. A sparse op patch could silently clear fields.
  The editor supplies device warnings from `needsForOps` and its device list.
- A nonempty `blocking_rows` stops preview. The five row counts overlap. `future`,
  `false_condition`, `set_aside`, `impossible_conditions` and `incomplete` contain row ids.
  `scenarios` lists changed chat answers only. A stored membership change and a visibility
  change can differ when nobody is here. Remap previews include `speaker_changes` for private
  DMs where changed speakers differ from readers, keyed by chat id with [before, after] ids.
- Exhaustive-or-warn enumeration over a scoped supported-input gate and sub-config (D-545):
  preview collects every non-expired effective row (`expand::preview_rows`, any type, skipping
  non-edited rows whose merged effects are all `None` and whose type is neither exclusive nor
  reciprocal) in the connected component of the edited rows (including loaded chat
  membership/exclusions/parent chains and non-reversed remaps). Both `"now"` (deferred to
  Stage 4 when chats are loaded) and every enumerated assignment resolve only the restricted
  sub-config (`sub_before`, `sub_after`, `relevant_chats`, keeping any stable legacy Contains
  bridge row competing with a kept `member_subsystem` entry in any state including expired),
  so unrelated rows/chats elsewhere in the account do not affect cost or trigger the gate.
  Before enumerating, the supported-input gate verifies every relevant row/member uses only
  constructs the atoms represent 100% faithfully: no future or expiring non-reversed remaps
  touching the component or relevant condition members (`effective_at > at` or `until_at > at`),
  an active non-following Body front with no multi-target (shared/split) past-remap entry
  hitting an atom, valid conditions with no recurring `time` windows, and `present` leaves
  naming a member resolving to at most one active member on Body (including finished 1-to-1 /
  many-to-1 remaps) with no explicit presence layers (`group`, `anyone`, named fronts, and
  explicit layers stay outside the gate). Turning an atom off clears every Body entry (any
  layer, including old past-remapped ids) that resolves to that member. Any full-gate or
  budget bailout withholds all rendered lines, marks all relevant rows `incomplete`, withholds
  `no_access_change`, and uses `"Some changes weren't fully checked (<N> relationship[s]). They
  may change access."` (partial results with uncovered conditional/timed facts keep `"Some
  conditional changes ... They may change access too."`).
- Combined atom and deterministic work budget (`ATOM_CAP = 8` counting presence atoms plus
  future `since_at`/`until_at` boundaries, `MAX_ASSIGNMENTS = 256`, `MAX_ROW_EVALS = 4_000` on
  `assignments * rel_rows`, unified pre-enumeration `MAX_WORK_BUDGET = 30_000` over
  `assignments * (edge_work + chat_weight + rel_rows * chat_weight / 8 + chats * rel_rows^2 / 256
  + trans_work * (6 + 2 * chats))` where `edge_work = 4*edges + edges^2/128 + 5*front_entries`,
  `edges` sums expanded end-size products weighted by live effects per side, and `trans_work`
  sums `rows * targets` per connected transitive/inseparable component — checked before any
  stage-3 graph resolution and applied to single-assignment edits too — plus
  `MAX_CHANGED_FACTS = 2_000` runtime cap and `MAX_STAGE4_WORK = 4_000` / `MAX_SCENARIOS = 32`
  for stage-4 probes): if any cap is exceeded, preview does NOT sample — it marks all relevant
  rows `incomplete` (cutting supplementary stage-4 probes never suppresses exact lines). Never
  describe a cap hit as proof a condition cannot match. Within the gate and caps, an edited
  row whose condition never holds in any enumerated assignment is reported in
  `impossible_conditions`.
- For very large type edits, the row cap alone can be conclusive before building the
  adjacency map. If every acting row directly touches an edited end or is itself edited,
  the set of warning ids is already complete. In that case `over_row_cap` keeps only the
  edited type for the banner counts (reciprocal units and exclusive claims are per type).
  It defers to the ordinary component walk for remaps, subsystem preferences, edited group
  ends or edited conditions, and whenever any acting row might be outside the component.
- Exact §6.3 guarantee, first local midnight dates, and per-line chat annotations (D-545,
  asserted in debug builds over all enumerated assignments; the gate guarantees those
  assignments cover the supported input space): for every enumerated assignment (cached by
  `(interval_idx, eligibility_before, eligibility_after)`), preview diffs before and after facts
  and exact affected chat sets per `(assignment, fact)`. Future boundaries render
  `"Starting <date>"` only when `cfg.time_rules` covers both sides of the boundary, the
  boundary falls on exact local midnight of a later civil day, and `boundary - 1 ms` lies on an
  earlier local day (rejecting repeated 00:00 midnights on DST fall-back); mid-day boundaries,
  repeated midnights, or missing timezone coverage mark causing/gating rows `incomplete` rather
  than guessing UTC. Each changed fact's exact change-set `S` is covered by up to `ATOM_CAP`
  sound §6.3 cubes whose union equals `S`; a cube carries `(N chats: ...)` only for chats
  affected in every assignment of that cube (splitting off subsets with extra affected chats as
  exact conditional lines, or marking rows `incomplete` if no exact cover exists). Thus every
  changed fact and chat annotation in every assignment is exact, or else `incomplete_warning` is
  shown — never silent and never false.

## Identity resolver bridge (R2r, 2026-12-18)

- `identityResolve(cfg, moment)` in wasm/UniFFI is one shared `chorus_core::api::identity_resolve`.
  `cfg` takes exactly one of `{config}` (fixtures) or `{projection, account}` (devices, through
  `identity::device_config`). `moment.presence` is a folded `front_system::System` (missing = empty;
  a `front_projection::Current` shape errors because `System`'s fields are required); hosts pass
  `projection.front_systems[account].system`, not `Current`.
- `Counted.dual_groups` is `#[serde(skip)]` and filled in the same `display_rules` pass as hidden
  lists/fronts (`dual_groups_of`), so `Counted` fixture JSON stays byte-identical and
  `identityResolve` does not run a second graph pass.
- `listed` is the ordered direct `Counted.edges[listed]` list (serialized `Edge`s including
  relation/reltype); no transitive closure or external `others`. `nextExpiryMs` is
  `identity::timed_bounds(&cfg, at).1` strictly after `at`, null when `i64::MAX` (no finite
  boundary). `closedCycles` is `Settle::closed`, falling back to `expand::closed_cycles` only
  when unsettled.
- Query inputs fail closed in `identity::access::resolve_queries` (the D-443 `may_speak` scan
  stays strict): absent query/key leaves results null; `listed: null` is `"any"`, `[]` is
  `{"only":[]}`; `maySpeak`/`profilePosts` require a non-empty own member id in `cfg.members`
  (unknown/empty gives `false`/`[]`); malformed chat `listed` fails closed.
- `relationTemplates(account)` returns the four D-540 templates keyed `contains`, `dual`,
  `equivalent`, `overseer` (no `duality`), each the `dualTemplate` shape `{id, patches:[v1,v2]}`.
  `needsForOps(prefix, ops, enabledCaps)` calls `sync::needs_for(prefix.chain(ops), enabledCaps)`
  with the explicit acknowledged caps (older writable welcome with no acknowledgement = `[]`,
  never release defaults).
- Wasm size checkpoint (fresh builds at base 70128695 and after R2r): shipped
  `web/dist/assets/chorus_wasm_bg-*.wasm` grew from 1,804,144 B raw / 557,862 B gz9 (544.8 KB) to
  1,842,808 B raw / 570,044 B gz9 (556.68 KB). D-524 set a 560 KB (573,440 B) ceiling; D-542 raised it to 640 KB (655,360 B) on 2026-12-18.
  R2p and I2a2a have 3,396 B of compressed headroom between them.

## Identity conditions (R2b, 2026-12-15)

- `identity::condition` owns the grammar, recorded-presence predicates, integer UTC/offset time
  conversion, condition expiry window, condition id extraction and schedule renewal merge. A
  presence switch can change eligibility without changing config: `GraphCache` compares the
  condition truth vector as well as the config revision, release caps and `timed_bounds` window.
- Schedule renewals keep offsets before their cutover; a timezone change without a replacement
  schedule ends future coverage until a matching-zone renewal arrives. The optional `tz_clock`
  also refuses a renewal from an older winning timezone write, even if the zone name matches.
  Projection uses canonical HLC/op-id order on devices, the server and rebuilds.
- Time ranges are half-open, with equal endpoints covering the whole local day. An overnight
  range belongs to its starting weekday. Core checks zone identifier syntax and explicit integer
  transitions; selecting an actual IANA zone, initial history + 365-day coverage and the <90-day
  renewal policy belong to the device schedule writers (R2d1/R2e1), never an OS lookup in core.
- `system.time_rules` is a derived column: the existing `system` entry in `project::DERIVED`
  registers it with purge, backup, restore and export. Core projection version 15 and server
  projection version 5 rebuild previously opaque v2 schedules/conditions and repair v4's numeric
  boolean condition storage; config version 3 refuses old cached resolver inputs. No release
  capability is enabled by this slice.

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
  `web/src/lib/lazy-screens.ts`), wasm ≤ 640 KB gz (D-108, raised by D-524 and D-542). Notes or handoffs quoting 200 KB JS / 300 KB wasm predate those decisions.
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

## D7 round 14a local backup handoff

The typed shared and exclusive claims in `private_fs.rs` own the pinned root. The Unix
`HeldDir` in `private_fs/held.rs` uses directory-relative no-follow opens and stats, preserves
native names and syncs open directories. Windows pins the root and ancestors, then holds each
opened child against deletion and rejects reparse points. A snapshot directory with a non-link
reparse tag still counts as a candidate, so a refused open blocks cleanup. Windows retains the
ordinary publication contract and reports `Unsupported` for the pool cleanup directory barrier.

- `PoolLock`, `CaptureLock`, the pool ID and local reclaim marker use the open root. Capture
  state and its per-snapshot receipt are written and synced through opened handles.
  `pool_references` reads marker presence and a bounded manifest from each held snapshot
  directory. Purge, direct reclaim, after-writer reclaim and rotation's reclaim share that
  rule and clean the shards belonging to their claim. Sibling digest, file sync, replacement
  and unlink use the same shard handle. Cleanup syncs leaf to root, including surviving
  ancestors when a purge shard is already absent. Purge checks the original root and
  configured spelling before returning durable hashes to the queue.
- The shared writer opens or creates the shard under its claim, reads the existing hash there,
  writes and syncs the part, and publishes or removes that part within the same directory.
  Snapshot staging, scratch lock, manifest creation, final no-replace rename and root sync
  also use held directories. Moving the root before a subsequent location check can leave an
  interrupted attempt in the original directory for a later sweep.
- Round 14b and round 15 cover the held-entry work described in round 14 design §3. The round 16
  handoff below records the merge gate and first-deploy requirements. Offsite stays parked under D-466.

## D7 round 14b snapshot rotation handoff

Rotation selects candidates relative to the exclusive pool claim. A candidate retains a
directory handle throughout selection and comparison. Rotation reads the marker, bounded
manifest and attachments from held directories. The shared restore staging code checks held
files and changes the marker in the opened snapshot. For comparisons and the full check, SQLite
opens one owner-private database copy at a time under the live data directory, outside the
backup pool. The ranking pass checks each copied database's manifest checksum. The keeper check
runs at most once for a keeper in a pass and streams attachments without staging duplicate blobs.
The registry declares the strict `chorus-rotation-<16 hex>/` name, purge reports it, and rotation uses
the existing abandoned-scratch cleanup in the data directory.

For deletion, rotation rechecks both published names against the opened directories and uses
the same root's no-replace move to the retirement recovery name. It confirms the moved identity and keeper
again before unlinking anything. On Unix a no-replace rename has no inode comparison argument.
If the source changes at the move itself, the unexpected entry stays in the recovery namespace.
The moved name fences cleanup from the instant it becomes visible. A matched copy can return to
its original slot in the same pass if the keeper check fails and the slot is free. An occupied
slot, identity error, interruption or unexpected nested entry can leave material in recovery.
Windows releases the doomed child handle for the native move and reopens the result to confirm
its identity. The root, ancestors and surviving keeper remain pinned. The fixtures model same-user
moves at explicit phase boundaries. Trusted directory and ACL checks remain the boundary against
other local users modifying the namespace.

The reference scan used by reclaim and purge refuses recovery entries before dropping canonical
bytes, repair siblings or owed rows. Rotation also refuses them at selection. The strict parser
and data-location registry cover both the retirement namespace and old ambiguous unfinished
names. New writers use a distinct staging namespace and keep the age and run-lock sweep.
Recovery is deliberately conservative. Even an empty left-over directory or a torn writer stage
under the legacy name can block cleanup across the pool. New captures can accumulate, reclaim
stays pending once armed, and affected purge debt stays queued. Later work needs durable
pre-move intent and post-check authorization to recover safely after a process restart, including
after a partial unlink. A visible recovery name fences the retirement's output. It cannot describe
an independently moved directory that disappeared before the retirement made its outbound move.

Ranking still reads and hashes every eligible database into private staging under the exclusive
claim and retains one descriptor per candidate. Validate disk and handle bounds, cleanup progress
under resource failures, and the peak lock duration on both native platforms before the first D7
deploy (D-496).

Targeted verification passed on 2026-12-04 with 220 Windows and 236 native Linux fixtures and
source guards. Both ran the post-move interruption and writer-stage sweep cases. Linux also ran
the root and child replacement, occupied rollback, repair sibling and ambiguous legacy cases.
Windows covered rename denial, private ACLs and the unconfirmed pool directory durability barrier.
Windows formatting and all-target server Clippy passed. The Linux source matched staged tree
`44e403cb77d3eacb49a3c148b65cf06a659e5044` byte for byte before and after testing on Ubuntu WSL
ext4 as a non-root user in a network-disabled container. Exact timings and remaining resource
checks are in `F:/DunBuild/revisit-scratch/d7-r14b-verification-sol.md`.

Round 15 covers writer and restore verification, scratch sweeps, rollback files and root admission.

**Round 15 writer.** On Unix, SQLite capture and readback use owner-private scratch under the
server data directory. The writer streams the database into its opened stage, then verifies
that stage and the claimed pool through directory handles. The stage stays open through the
Unix move. Publication checks the source before the move and the result before parent sync.
If the native move returns a different identity, the writer attempts to park that entry in the
recovery namespace and reports an error. Unix provides no way to condition the atomic rename
on the expected inode. Windows retains the stage identity while releasing the handle that
denies delete sharing. The private working copies use the registered rotation scratch names.

**Round 15 rollback copies.** The startup migration waits for a synced rollback image and
exclusive publication under the capture claim. Unix uses the data-side private SQLite workspace,
then streams the compact image to the opened pool and reads its digest and size back. The workspace
needs space for one additional database image. A rollback name collision advances the numeric
stamp without replacing the existing file or recapturing the database. A filesystem that cannot
make the exclusive move may use a hard link for regular-file publication. An interrupted link can
leave the same image under both names. The age sweep uses the same installation check as before.
Rollback retention reads SQLite from a private copy of the opened file, confirms the selected
identity before moving it out of the published namespace, and checks the moved identity before
unlinking. A move with an unexpected identity leaves the file intact.
Rollback retention needs temporary space for one full rollback image and reads each candidate
in full when deciding which published copies can be removed, on both Unix and Windows. With
two or fewer published names it skips those reads. Old staged images still get checked for
cleanup. The hard-link publication path verifies the linked identity before allowing migration.

**Round 15 root admission and sweeps.** Unix creates missing pool components relative to the
nearest opened ancestor, retaining the canonical name chosen at admission. Legacy evidence
reads a held manifest and streams the opened database into private data-side scratch before
reading its installation identity. A changed root blocks binding. Unix age sweeps keep the
abandoned-run lock while removing entries through opened directories. Writer cleanup only
accepts its recorded stage identity, and a substituted directory at a sweep's original name
stays untouched.

**Round 16 (D-496).** The selected `backup.dir` stays recorded in the live database while a purge
record or pooled cleanup is outstanding. Startup, backup and purge refuse a change before retrying
the queue. A background batch uses the selected path, and settlement rechecks the selection and
purge generation before clearing rows. Earlier D7 test installations with conflicting pool bindings
keep the debt queued until its origin can be established.
D7 merged under D-496. The first-deploy round adds exact origin/run/hash tickets, preserves
legacy hash-only debt until historical evidence can identify its pool, and resumes private,
versioned pool enrollment on the same directory after an interruption. The Windows rollback
writer pins its stage before SQLite opens the path. Capture failures remove the matching stage,
and retention reports an error if it cannot safely park an image. Legacy evidence is copied
before taking the SQLite writer reservation.

**D7 first-deploy resource check (2026-12-07, Windows).** The ignored test seeds 30,000 log rows
with 1,211-byte synthetic payloads and 96 distinct 512 KiB attachments. It samples apparent
filesystem bytes and total process handles, probes the live SQLite writer, and times held file
locks and binding transactions. Start/peak/end columns are for each operation. Busy time is
sampled, while the lock timings are measured inside the guards.

| Operation | Wall ms | Peak SQLite busy sample ms | Disk bytes start/peak/end | Handles start/peak/end | Longest measured guard |
| --- | ---: | ---: | --- | --- | --- |
| Backup, injected storage exhaustion | 1,732.87 | 3.00 | 94,593,024 / 138,524,204 / 94,609,802 | 113 / 156 / 134 | Pool 1,699.26 ms |
| Backup | 10,738.16 | 1.50 | 94,609,802 / 327,094,146 / 188,866,464 | 134 / 182 / 134 | Shared pool 10,711.96 ms |
| Purge finish, failed pool barrier | 1,179.59 | 337.58 | 144,941,450 / 189,189,400 / 143,634,976 | 135 / 143 / 135 | Finisher 71.51 ms |
| Purge pool retry, injected confirmed barrier | 2.62 | 0.21 | 143,634,976 / 143,643,216 / 143,643,216 | 135 / 137 / 135 | Pool 0.85 ms |
| Pool switch | 1.60 | 1.42 | 143,643,216 / 143,647,336 / 143,647,336 | 138 / 140 / 138 | SQLite binding writer 1.52 ms |

Backup's peak capture guard was 1,630.52 ms on success. The failure left no published
snapshot or unfinished writer stage. Its final process count was 21 handles above its starting
count. The following phases returned to their own baselines. Purge removed the file and scrubbed
the database and WAL while keeping the origin ticket after the injected barrier failure. The
next retry injected a successful barrier to exercise receipt handling on Windows. Pool switches
under outstanding debt and SQLite writer contention preserved the previous selection.

Repeat from the repo on either native platform, with `CARGO_TARGET_DIR` on a private native
filesystem. Windows handle sampling uses Python 3 on PATH. The native Linux runner can use
its existing offline Cargo cache.

```sh
cargo test --offline -p chorus-server --lib d7_predeploy_resources -- --ignored --nocapture --test-threads=1
```

Before the first deploy, the orchestrator runs the native Linux resource test and applies the
read-only ns2 data-directory trust check from
`F:/DunBuild/revisit-scratch/d7-predeploy-report.md` against OPS §5.

**Recheck 2026-12-04 (round 14b, Opus).** Clean for the round: no Blocker or High. The Medium and
the two actionable Lows are fixed. A fenced pool no longer makes the nightly report a failed
backup: the published copy is the night's backup, pre-migration copies rotate regardless (they
never touch the pool), and `server_meta.last_error` records source `backup_rotation` with the
recovery entries, which `/admin/health` reports as a distinct message plus `entries` (not
"local nightly backup failed"). `chorus-server backup` prints a fenced rotation on stderr and still
rotates pre-migration copies; stdout stays the snapshot path. The minute purge drain now warns
once per blocked cause instead of every 60 s. Captures still accumulate one per night while an
entry exists - rotation cannot delete by design - so the entry is still an owner task. Fixtures
added: a retirement killed between unlinks, an unexpected nested directory in a parked copy, and
(on Windows) the keeper-invalidated rollback that republishes the parked copy. The two recovery
fixtures stay Unix-only; run them on the Linux runner, they do not execute on Windows. L4's
resource costs and versioned enrollment remain open.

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
- `chorus-core` must stay pure. For new sorts in core use `chorus_core::sort` (`by`, `by_key`,
  `ord`): each std sort instantiation costs ~4 KB of wasm. Its ordered maps and sets are
  `chorus_core::map`'s, never the std ones: see "Compact maps" below. Avoid serde
  internally tagged enums and `flatten` (use `tagged!`); with `#[serde(remote = "Self")]` call
  `<T as Deserialize>::deserialize`, not `T::deserialize`. `wasm-opt -Oz`, `opt-level = "s"` and fat
  LTO don't help gzip size. The core `editor` feature is enabled by `chorus-ffi` only.
- **The identity resolver costs the web core ~60 KB gz** (I3p, 2026-12-12). At 79ed89a1 the wasm
  was 472.5 KB gz; the lineage readers add 7.6 KB, and anything that takes an `identity::Config`
  from JSON adds ~25 KB for the parse alone and ~35 KB more for stages 2-3 and the preview: 540 KB
  gz with `remapPreview`. That passed D-108's 500 KB, so the owner raised the budget to 560 KB
  (D-524) and the preview ships in the one core. The real headroom was
  ~3 KB (557.4 KB at bef03b18). I3b added the remaps reader and `create_batch` (+5 KB) and moved the
  identity code's std sorts and `collect()`ed maps and sets onto `chorus_core::sort` (-5 KB): 557.3 KB.
  I3u's upgrade recovery added 0.4 KB: 557.7 KB, 2.3 KB left. D1a's device `Config` builder shares this code, but measure every addition. To see
  what is large, build with `CARGO_PROFILE_WASM_STRIP=none` and sum the code section by function name;
  D1a on 365cc710 measured 568.7 KB gz before sharing the device loader and reading the
  projected remap columns directly. Using sorted slices for the lineage join and reciprocal
  units, and shared sorts for handles, acknowledgments and canonical keys brought the combined
  build to 558.6 KB gz. Keep the JSON projection and the in-memory projection on the same
  `lineage::projected` reader and the preview and `identityShown` on `device_config`. Measure with
  `node web/build-core.mjs`, then
  gzip -9 of `chorus_wasm_bg.wasm` (the gate's bundle line reads the same bytes after `npm run build`).
- **Compact maps** (2026-12-12, for D-524's budget). In core write
  `use crate::map::{Map as BTreeMap, Set as BTreeSet};` (inline: `crate::map::Map`), never
  `std::collections::BTreeMap`; `tests/choke_points.rs` fails on it. Native builds cannot see the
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
- G3b side work (blobs, pushes, export repair; 2026-11-16, DeepSeek V4.1 Flash): three of the
  hot paths in SCALING §2 were closed together because each is small and independent.
  **Blobs.** `get_blob` streams: the file is read in 256 KiB pieces on the blocking pool
  (`tokio::fs`, as `export_download` already did) into `Body::from_stream`, so a download holds
  one piece plus a buffer instead of up to `max_blob_mb`, and the async worker never touches the
  disk. `Content-Length` is written by the handler rather than left to the body's size hint:
  hyper frames a response by an explicit `Content-Length` even when the body is a stream
  (`proto/h1/role.rs`, `Encoder::length(existing_con_len)`), so the response stays one
  non-chunked message and a client sees the same status, headers, range handling and bytes as
  before. `blob_bytes` counts each piece as the client takes it and `blob_download_seconds` is
  observed when the body ends **or is dropped**, so a client that leaves stops both; there is no
  `Drop`-vs-`Content-Length` mismatch because a short file read is an error frame (the connection
  ends) rather than a silently truncated body. `recover_complete` still repairs under the writer.
  A `Drop` guard in an `async fn` is a rustc trap worth remembering: `drop(guard)` before an
  `await` does **not** make the future `Send` — the error is a `Handler` bound failure, and the
  `conn ... maybe used later` note only appears when the future is checked for `Send` directly.
  Ending the guard's scope in a block (`let x = { let conn = …; x };`) does work. **Pushes.**
  `push::deliver` replaces the notifier's one-at-a-time loop: one *group* per device (a device's
  pushes keep the order they were decided in — a later notification must never overtake an
  earlier one to the same phone), groups at `push.concurrency` at once (default 4, 1..=64), and
  `tokio::time::timeout(push.timeout_seconds)` per push (default 10, 1..=300). A timeout becomes
  `Sent::Failed` — the failure an unreachable endpoint already gets, so `push_failures` grows and
  the next notification retries; it is also counted separately as
  `chorus_push_timeouts_total{transport}` while `chorus_push_total{transport,outcome="failed"}`
  keeps its meaning. Outcomes are still recorded per push on the writer after its send, so no
  database guard crosses an await. **Export repair.** `exports::named_rows` asked
  `fronts::current` whether the account has named fronts; `current` repairs a stale cache by
  writing, which fails on an export's `read_snapshot` (the export answered 500). It now asks the
  new `fronts::configured`, which folds the same question from the account's ops without
  touching the cache, so the export is one consistent snapshot, identical rows either way, and
  nothing is written through it. `fronts::current` is unchanged, so the HTTP routes that
  deliberately take the writer keep repairing. The old "Out of G2's scope" bullet is gone.
  **G4 operator powers** (D-167; same lane, same day).
  - `LimitNOFILE=8192` in `deploy/linux/files/chorus.service`, derived at the load target: 1 500
    sync sockets doubled for reconnect churn (3 000), the writer plus the reader pool at 16 with
    database/`-wal`/`-shm` each (51), ~512 open blob files for downloads and uploads in flight, and
    ~100 for exports, backups, temp files, listeners and the journal — about 3 700, so 2x
    headroom while a leak still reaches the limit. `deploy/linux/test/check.sh` asserts it after an
    install. Caddy has its own limit for the same sockets; OPS §9 says to check it.
  - Disk alarm: `[server] disk_alarm_gb` (5 GiB default) over two volumes, the data directory and
    the backups directory. `/metrics` carries `chorus_disk_free_bytes{volume=…}` (absent where the
    platform can't say), `chorus_disk_alarm{volume=…}` and `chorus_disk_alarm_configured_bytes`;
    `/admin/health` carries `disk.{threshold_bytes, volumes.{data,backups}.{free_bytes,alarm}}`;
    `chorus-server check` prints it and exits non-zero while an alarm is on. The syscall runs on
    the blocking pool the two handlers already use (a network share can block for seconds), and an
    unknown answer is a missing series, never a false alarm. Unix asks `statvfs` through `rustix`
    (already a dependency, as the export jobs did); **Windows has no safe call** among the pinned
    crates — `GetDiskFreeSpaceExW` is in `windows-sys`, which is `unsafe`, and the workspace
    forbids `unsafe_code` — so it reports `null` and the PC install shows "unknown". The safe crate
    to add is `sysinfo` (`default-features = false, features = ["disk"]`), pinned; it would also
    give the Windows resident-memory gauge.
  - Quota (`accounts.rs`, migration 0029): charge = `blob.size` for completed blobs the account
    uploaded **plus** completed `blob_holder` rows it did not upload, so a file it can merely read
    is free and re-sending another account's bytes is not a way around the limit. Refused with
    `507 quota` and `retry:false` at the first chunk (size known from `Content-Range`) and again at
    the completing chunk; a refused completion removes only that upload's own `.part`. A lowered
    quota never deletes or hides anything. The override is a row in `account_operator`, not an op,
    and `chorus-server account show` prints use, files and the operator log.
  - Suspension: `account_operator.suspended_at` + `operator_log`. Enforced where ops are accepted
    (`ingest::accept_op`, after the idempotency check so a re-sent op the server already has is
    still acknowledged) with the D-076 held ack — `suspended`, `retry: true`,
    `retry_after_ms: 30000` — so an **unmodified** client keeps the op and retries later instead of
    rejecting it, without a push/ack spin; and at every REST write (`writing`/`writing_principal`
    helpers in `app/http.rs`) and uploads. Reads, catch-up, digests, exports and
    blob reads are untouched, so a suspended account is indistinguishable from a quiet one to
    everyone else; its pending reveals still fire on time. A session renewal is not a write and is
    not refused (review finding 1 / G3 below).
  - Review finding 1 (**G3**): **a sign-in that cannot prove it holds the device's key learns
    nothing about the account.** The first version of D-167 refused a suspended account's device
    *before* checking its signature, so a request with a wrong signature answered `403 suspended`
    while a quiet account's answered a plain auth error: device ids are not secrets (they travel in
    synced ops), so anyone could probe the suspension bit. The second merge took the session
    handler back to checking the challenge and nothing else — a wrong signature, an empty one and a
    nonce that is not this device's all answer `401 unauthenticated` with the identical body for a
    suspended and a quiet account, a device that does not exist answers `403 forbidden`, and no
    session row is written in either case (`tests/operator.rs`
    `a_failed_sign_in_learns_nothing_about_a_suspended_account`). See G5 for what an existing
    device learns after authenticating.
  - Review finding 7 (**G5**, and the owner's decision): **an enrolled device of a suspended
    account signs in and reads; only a new device is refused.** A 30-day session can lapse during a
    long suspension, and the first version refused every suspension victim's sign-in, which left
    the account unable to read or export until the operator resumed it — the one thing D-167 keeps
    open. `POST /auth/session` now signs in as usual and answers `suspended: true` (with the
    session, `expires_at` and `is_admin`), so the device learns of the suspension only after
    proving it holds its key; its writes are the usual `suspended` refusals. Enrolling a *new*
    device is refused at redemption, and the API's answer is exactly an invalid code's (`400`, the
    code not used up): the caller has authenticated nothing, so it must not learn that the account
    exists or is suspended. `chorus-server invite --kind device` refuses for a suspended account
    with a plain reason (the operator is not an unauthenticated stranger). `accounts::resolve` is
    the one id-or-handle lookup the CLI commands share now. Tests: `tests/operator.rs`
    `an_enrolled_device_signs_in_while_suspended_and_learns_of_it` (a real P-256 signature, the
    notice, reads and export work, a write is refused, a resume clears the notice),
    `a_new_device_cannot_enrol_on_a_suspended_account` (the refusal equals an invalid code's, the
    code still enrols after a resume, then it is used up) and
    `the_cli_refuses_a_device_invite_for_a_suspended_account` (the binary: refusal with a reason,
    a quiet account's link prints, an unknown account is its own error).
  - Review of `c02ea715` by the second reviewer **and** the orchestrator, five defects, all fixed
    together (the rule above):
    (P-1) a head of blocked ops starved everything behind them — `pending` was asked for 500
    candidates and filtered afterwards, so 500 reactions on one held message made every later call
    select the same 500 and break. `fill_batch` now walks past them (blocked ids join the skip set,
    the next page is asked for) until the batch is full or the outbox ends, with `PUMP_SCAN`
    (2 000) candidate ops per batch as the stated bound: one `pump` sends at most four batches, so
    it makes at most four passes over the outbox — linear in its size, never quadratic. Test:
    600 blocked sends at the head of a 10 000-op outbox, the first four batches still go out and
    the scan count stays under `MAX_IN_FLIGHT * PUMP_SCAN`.
    (P-2) the rule was not transitive: a blocked op was neither in flight nor held, so an op naming
    only *it* went out early. A blocked op's entity now joins the blocked set for the rest of the
    walk, across the batch boundary too. Test: A held, B naming A, 600 independents, C naming only
    B — neither B nor C goes until A, then B, then C are accepted.
    (P-3) a parent and its dependent could ride in the same batch; the server can hold the parent
    (`slow_mode`, `blob_pending`) and then judge the dependent against a log without it — a
    permanent refusal. An op chosen for the batch now blocks later candidates like an in-flight one,
    at the cost of one round trip per level of dependency (SYNC §6.5). Tests: core (the send alone,
    then the reaction after its ack) and `tests/sync_e2e.rs`
    `a_send_and_its_reaction_do_not_ride_in_one_batch` (a non-manager's send into a one-second
    slow-mode channel and a reaction to it, written together; it fails on `c02ea715` with the
    reaction in the sync issues). The *server's* half of this — within a batch, an op naming the
    entity of one just answered `later` gets the same `later` — would live in `push()` in
    `app/sync.rs`, which this branch must not touch: **follow-up for the integration lane**, for the
    clients already installed.
    (P-4) every in-flight op's entity blocked later ops, so a `channel.set` held for 30 s retries
    delayed every message into that channel and an in-flight `reaction.add` stopped later ops on the
    same message. Only ops that *create* their entity block now (`creates_entity`: catalogue
    `Create`/`Append`, or a `Set` on a table that only upserts, `op::set_upserts`). Tests: a held
    `channel.set` does not delay a send into the channel, a held `channel.create` does.
    (P-5) `Replica::relist_unsent` appended unlisted ops behind whatever the metadata listed, so a
    restart could put a parent after its dependent. The whole order is merged by clock now; test:
    metadata listing only the newer op, restored order is parent first.

- Catch-up review (same night, `ClientEngine` repair): **a repair pull can deliver less than the set
  its sweep is judged against**, and the old code ended the repair without comparing digests. The
  server stops live fan-out for a scope only once it has processed the pull, so an op fanned out in
  between is recorded in the repair's set as if the pull had delivered it; a permission change that
  hides it from the pull's snapshot then leaves the device holding an op it may not see. `caught`
  now always compares the digest after the sweep: one that still differs starts another repair
  (`start_repair`), bounded per connection (`REPAIR_ATTEMPTS = 3`, first plus two more) and left to
  the next connect past that — never a pull loop. Telling the repair's own ops from live ones is not
  possible without a wire change (both are `ops` frames, and the pull's snapshot boundary is not on
  the wire), so the digest is the authority. A non-repair `caught` that arrives while a pull is
  queued sweeps with an empty/partial set — a momentary whole-scope eviction that the pull's pages
  re-deliver, nothing lost — and is no longer trusted to end the repair. Tests: the incident frame
  by frame (`a_repair_leaves_no_op_its_pull_did_not_deliver`, which fails without the digest check),
  the bound (`a_mismatch_that_never_settles_stops_repairing_on_this_connection`), and the existing
  repair test whose third differing digest now repairs once more before stopping. No fixture pins
  the repair.

- `put_blob` (`blobs.rs`, review follow-up): **the database writer is no longer held while an  upload's bytes are written, synced or hashed.** The writer is taken twice — to authenticate, check
  the chunk and *claim* it (`received = end+1`, so a second request for the same range answers 409
  instead of writing over it), and to settle the completed file (hash verdict, final quota check,
  rename, `is_complete`) — and the file work runs between, on the same blocking lane as before. The
  bytes on disk are the truth on entry: a crash between claiming and writing leaves the row ahead of
  the file, so `received` is clamped to the part's length (or 0 if the part is gone) and the upload
  resumes from what is there. The remaining trade-off, stated on purpose: two chunks of one upload
  written *concurrently* from different devices are no longer serialized by the writer; the final
  hash catches any interleaving and the upload restarts — no silent corruption. Test:
  `tests/blob_streaming.rs` `a_read_answers_while_a_large_upload_is_being_hashed` (one async worker,
  in-memory database so a read takes the writer: a `GET /members` answers while an 80 MB upload is
  being hashed; it fails when a writer-sized sleep is put back under the guard).

- G4 (review finding 4, abandoned partial uploads): **an upload in progress holds the bytes it
  declared.** `accounts::reserved` sums the declared sizes of an account's incomplete files and
  `fits_uploading` adds them to the completed usage, so a client that sends first chunks under many
  hashes (each declaring a total within the quota) stops at the quota — before, `usage` counted only
  completed files, so each first chunk saw zero used and the volume could be filled while `account
  show` reported nothing. The first chunk is checked against the quota plus every reservation; a
  completion checks `usage + the *other* reservations` (its own reservation becomes the stored file,
  so it is never charged twice); the "another account's completed file" prove path keeps the old
  `fits` (there is no reservation of its own). `blobs::expire_uploads` drops uploads untouched for a
  week (`UPLOAD_TTL_MS`, the restore window) — row and `.part` — and finishes one whose complete file
  is already in place (a crash after the verified rename) instead of dropping it; it is bounded to
  200 rows per call and runs from the notifier tick at most once a minute, so the writer is taken
  for a moment. `chorus-server account show` still reports stored files only (a reservation is not a
  file).
  Tests: `tests/operator.rs` `abandoned_first_chunks_stop_at_the_quota` (eight 128 KiB reservations
  fill a 1 MiB quota, the ninth is 507 `quota`, nothing is stored) and
  `a_completed_upload_frees_its_reservation_and_counts_once` (two files at the limit, a third 507,
  the stored ones still read); `blobs::tests::abandoned_uploads_are_dropped_and_a_renamed_file_is_completed`
  (stale: row and part gone; fresh: untouched; renamed: finished, bytes kept).

- G6 (review finding 5, operator state and its audit log): **each operator change and its log line are
  one write.** `accounts::suspend`, `resume` and `set_quota` run the row change and the `operator_log`
  insert in one transaction (`unchecked_transaction` on the connection the CLI or a test already
  holds), so a crash or a full disk between the two can no longer leave an account suspended with no
  record, or a quota changed with no line. Idempotence stays inside it: the `INSERT .. WHERE` /
  `UPDATE .. WHERE` reports no change and nothing is logged. Test:
  `accounts::tests::a_failed_log_leaves_the_account_unchanged` (a trigger that aborts `operator_log`
  inserts makes suspend and set_quota fail with the account untouched; a resume of a suspended
  account fails and leaves it suspended; with the trigger gone the same call goes through and is
  logged once).

- G7 (review finding 8, the web uploader): **a refused upload no longer starves the queue.** A file
  over the quota answers `507 quota` with `retry: false`, and the uploader threw on the status inside
  the loop that `flushUploads` wrapped as a whole: that file was retried every ten seconds for ever
  and every file behind it never reached the server. `uploads.ts` now reads the server's answer: a
  refusal with `error.retry === false` (quota, suspension, too large, a bad hash) is an
  `UploadRefused`, so `flushUploads` stores the reason on that upload (`persist.ts`: an optional
  `blocked {code, message, at}` on `BlobUpload`, `blockBlob`/`retryBlob`/`blockedBlobs`; the bytes
  stay in the browser), keeps going with the files behind it, and schedules no retry for it. 409
  (another tab advanced that upload), 408 and 429 stay retryable. Sync issues lists a blocked upload
  with the server's message and a Retry button (`retryUpload`: clear the mark, flush again), so the
  retry is the person's rather than every ten seconds. Tests: `web/src/lib/sync/uploads.test.ts`
  (507 marks the first file blocked with its code and message while the next uploads; a blocked one
  is sent again only after `retryBlob`; a 409 is a race, not a refusal). The web suite, `npm run
  check` and the bundle build pass with it.

- Held outcome metric: **a hold is not a refusal.** `ingest::accept` now counts a `later` ack
  (`retry` with `retry_after_ms`: suspended, slow mode, a blob that has not arrived, an unseen poll,
  a rate limit) as `chorus_ops_total{result="held"}` and, by its code, as
  `chorus_ops_held_total{reason=...}` (`HELD_REASONS` in `metrics.rs`, with `other` for a new
  reason). Before, they were lumped into `result="rejected"`, so a suspended or slow-mode device
  looked like it was being refused; a genuine refusal is still `rejected`. OPS §7 says what to look
  for (a held count high on one reason = a device retrying). Test: `tests/metrics.rs`
  `a_held_op_is_counted_by_reason` (a suspended account pushes one op over the socket: held by
  `suspended`, `result="held"` grew, `rejected` did not).

- Order-independent dependent ops (second review of the ordering rule, A and B; `reload_meta` was
  removed in ACCESS-core-deps r9, D-468, a takeover now builds from what is saved): the outbox order
  can be wrong without a restart — `reload_meta` appends this tab's ops after another tab's list,
  `adopt_local` appends another tab's op, and `relist_unsent` returns before its sort when nothing
  is unlisted — and its HLC sort was not creation order across tabs anyway (`absorb` did not
  observe what it stored; a restore with no `hlc_last` could mint at or below a pending op).
  Safety no longer depends on it: `fill_batch` holds an op whose named entity is created by **any**
  unaccepted op of this device (in flight, held, chosen earlier in the batch, blocked earlier in
  the walk, or pending anywhere in the outbox, before or after it), excluding the entity the op
  itself creates. `ClientStore::pending_creates` (MemStore override: no op copies) is recomputed
  once per `pump`; `pending` walks past the remembered blocked ids, so a pump is a small number of
  linear passes. A true two-op cycle sends the earliest. `absorb` observes the HLCs it stores and
  `restore` takes the newest restored op as a clock floor even without `hlc_last`; the HLC sort in
  `relist_unsent` stays as display order only. `waiting()` is the UI's "N waiting to sync".
  Tests: `sync::tests::a_head_of_more_blocked_ops_than_the_scan_bound_still_lets_the_outbox_through`
  (3 000 blocked at the head, the independent op behind them goes on the second pump, then every
  dependent in order), `a_cycle_of_two_pending_ops_does_not_deadlock` (and
  `a_cycle_remembered_from_an_earlier_pump_still_lets_one_go`: the escape reads the outbox rather
  than only what the call examined, because the walk skips what it remembered and the convergence
  simulator caught the outbox stalling that way), and in `replica.rs`
  `a_dependent_before_its_parent_in_the_outbox_still_goes_second` (both `reload_meta` and
  `adopt_local`), `a_tab_that_absorbed_an_op_mints_its_next_one_above_it`,
  `a_restore_without_a_saved_clock_still_mints_above_its_pending_ops`. Each fails with its fix
  reverted (the dependent shares the first batch with its parent and goes first; the clocks come
  out equal-or-older).

- One quota sum (Hydrogen's finding 1 on the operator commits): every point that adds bytes to an
  account asks `accounts::fits_uploading`, which is `usage + the declared bytes of the account's
  *other* uploads in progress + the bytes being added <= limit`. The first chunk passes the upload's
  own total with `except = None` (nothing is reserved yet); completion passes the total with
  `Some(&hash)` so its own reservation is not counted twice; `prove` passes the stored size with all
  reservations counted. The completion call used `add = 0` and excluded the completing upload, so a
  quota lowered mid-upload passed and a proof followed by finishing an upload stored twice the
  limit. Tests: `tests/operator.rs` `a_quota_lowered_during_an_upload_refuses_its_completion` and
  `proving_a_file_cannot_spend_the_bytes_an_upload_reserves`, both failing on the previous commit.

- The invite peek reveals no suspension (Hydrogen's finding 4): `POST /auth/invite` answered a
  suspended account's device invite with `200 {kind: "device", account_id}` while redeeming the same
  link said it was invalid, so a stranger holding it learned both the account and its state.
  `peek_invite` now asks `accounts::suspended` for a device invite and answers `BadInvite`, exactly
  as an unknown code; system/person invites are unaffected. Test: the G5 redeem test peeks the
  suspended link (same status and body as `not-a-code`) and again after the resume (200, the account
  id back, before it is redeemed).

- The CLI stores the account id (Hydrogen's finding 6): `invite --kind device --account <handle>`
  resolved the account for the suspension check, then passed the operator's raw text to
  `auth::create_invite`, so a handle that was not the id made the invite name a non-account and
  redemption failed with an internal error. The resolved id is passed now. Test:
  `the_cli_stores_the_id_a_device_invite_names` (an account whose id is a UUID and whose handle is
  `alice`: the stored `account_id` is the id, and the code redeems in-process onto that account).

- Uploads in progress are bounded and their clock is the last chunk (Hydrogen's finding 5 and Sol's
  finding 7). (a) A continuation updates `stored_at` with `received`: expiry counts from the last
  chunk, so a slow but live upload is not swept between two of its parts. (b) One account may have
  at most `MAX_OPEN_UPLOADS` (16) incomplete uploads; each is a row, a shard directory and a `.part`
  and holds its declared bytes, so a 17th answers `429 too_many_uploads` - and `BlobError` now marks
  a 429 retryable in the body, which it did not before (the web uploader already retries 429 by
  status). (c) `expire_uploads` keeps the row (and its reservation) when the `.part` unlink fails
  with anything but `NotFound`, because expiry only walks rows and dropping it would forget the
  bytes for ever; the warning is logged once per file per process (`UNREMOVED`) and the next sweep
  retries. Both quota/expiry queries are indexed by the two `CREATE INDEX IF NOT EXISTS` lines added
  to `0029_operator_powers.sql` (blob is otherwise a full scan per query). Tests:
  `a_continuation_renews_an_uploads_expiry`, `incomplete_uploads_per_account_are_capped`,
  `an_abandoned_upload_whose_part_cannot_be_removed_is_retried` (a non-empty directory stands in
  for a held file, then is released). OPS 7 states the cap and the sweep rule.

- The upload's file work holds no lane, and one request per hash (Hydrogen's findings 2 and 3):
  `put_blob` is three steps now - `claim_chunk` on the writer (auth, suspension, the row, the range
  claim, the quota and the cap), `write_chunk` on a blocking thread with *no* lane permit and no
  database guard (create/truncate, write, `fsync`, and the hash when the chunk completes), and
  `settle_chunk` on the writer (verdict, final quota, rename, mark complete). `db_task` holds its
  lane permit for the whole closure, and the Write lane has one permit, so the old single closure
  made every push, send, switch and sign-in wait for a 100 MB write and hash; the same is true of
  the new upload of a second tab. A per-hash `UploadClaim` on `Shared::open_uploads` is held from
  phase 1 to the rename and travels into the write and settle closures, so a cancelled request does
  not release it while its blocking write is still running; a second request gets
  `409 upload_offset_conflict` (retryable) instead of writing the same part file, and the hash that
  is checked is the bytes that are renamed. A chunk that starts at zero is always accepted now (the
  row's offset is reset by its update, and the write truncates), so an upload whose `.part` already
  holds all its bytes after a crash can be restarted instead of answering 409 until expiry.
  Tests: `blob_streaming.rs` `a_write_answers_while_a_large_upload_is_being_hashed` (a
  `POST /tokens` during the hash of an 80 MiB file must take a fraction of the upload's remaining
  time; on the old code it waits for the whole closure), `two_requests_for_one_upload_do_not_interleave`
  (same range and from zero both 409 while the first is hashing; the stored bytes still match) and
  `an_upload_whose_part_is_already_full_can_start_again` (a simulated crash: full part, incomplete
  row, restart from 0 finishes it). Each fails with its fix reverted. The exact pre-fix interleaving
  (a second request slipping between the first's hash and its rename) cannot be replayed without
  hooks inside the old single closure; the second test asserts the invariant that makes it
  impossible - and it fails if the claim is removed, because a start-from-zero chunk would then be
  accepted instead of refused.
- The cycle escape only fires after the whole outbox was read (D1's second review, finding 2): with
  3 000 dependents ahead of the pending creator they name, the walk stopped at `PUMP_SCAN` and the
  escape treated the truncated view as a cycle, sending a dependent before its parent (refused for
  good). It now requires the walk to have exhausted the outbox, and its own re-check against the
  current in-flight set must reach the end too (a truncated re-check proves nothing and leaves the
  outbox as it is). Test: `sync::tests::a_scan_cut_short_by_the_bound_is_not_a_cycle` (nothing on
  the first pump, the creator on the second).

- A refusal is counted as a rejection (D1's second review, finding 1): `ingest::accept` counted any
  op it did not store and did not hold as a duplicate, so `ops_rejected` never moved for a real
  refusal (`bad_request`, `forbidden`) while `duplicate` did - it read as if the server had simply
  seen the op before. The order is now accepted / held (`later`) / rejected (an error without a
  hold) / duplicate (no error: the id was already in the log). Test:
  `tests/metrics.rs::a_refused_op_is_counted_as_rejected_not_as_a_duplicate` (a `member.set`
  carrying `account_id` is refused `bad_request` with `retry: false` over the socket; rejected +1,
  duplicate unchanged; it fails on the previous code). The counter-delta tests in that file now take
  turns under one lock - the counters are process-wide and the tests run in parallel, so one
  test's traffic cannot land in another's window.

- In-progress uploads are per account (D1's second review, finding 3): `blob` is shared by hash once
  a file is complete (D-119), but two accounts may be sending the same bytes at once and each needs
  its own row, part file, offset and reservation. A new `blob_upload(hash, account_id)` table holds
  the unfinished ones (migration 0030 - a provisional number for the orchestrator), the part is
  `<hash>.<account>.part`, the claim is per (hash, account), `reserved` and the 16-upload cap count
  that table, and `head_blob` shows only the caller's own upload. Promotion writes the `blob` row
  for the first account to finish; a later account sending the same verified bytes becomes a
  `blob_holder` of that file instead of a second copy, so it may name the hash and is charged its
  size (D-167 finding 1). `may_name` reads `blob`, so another account's unfinished upload is "not
  there yet" and its ops are not held `blob_pending` on account of it. Test:
  `tests/operator.rs::an_unfinished_upload_is_per_account` (Alice one chunk, Bob the whole file,
  Alice finishing into a holder of it; it fails on the old shared-row code with 403 for Bob). Rows
  left incomplete in `blob` by an upgrade are deleted by the migration: an unfinished upload is not
  stored data, and the client re-sends it.

- Expiry moves past rows it cannot remove (D1's second review, finding 4): `expire_uploads` took the
  oldest 200 rows on every call, so a row whose part cannot be unlinked sat at the head of every
  sweep and rows 201+ were never reached - their reservations, and the bytes behind them, stayed
  for ever. The sweep now continues after a process-wide keyset cursor `(stored_at, hash, account)`,
  ordered the same way, and starts over after a short page: a stuck row is retried when the scan
  wraps, not at the head of every page. A restart begins at the start, which costs one extra pass
  over the oldest rows. Test: `blobs::tests::a_stuck_head_does_not_starve_the_sweep` (200 stuck
  rows, then one abandoned upload behind them: the next sweep removes it; it fails with the cursor
  removed).

- A proof's file read is off the writer (D1's second review, finding 5): `prove` ran inside the
  writer phase, reading up to a 4 MiB chunk from the stored file while holding the database writer
  and the Write lane. It is now a `Chunk::Prove` step like an upload: phase 1 reads only the
  `blob_holder` row (the offset and how much has matched) and checks the quota, the bytes are
  compared with the stored file on a blocking thread with no writer and no lane permit
  (`compare_range`), and a second writer phase records the holder (`settle_prove`). No test fails on
  the previous code: the window is one bounded read (about a millisecond from the page cache), too
  small to time without a hook inside the old phase, so this one is verified by the code path; the
  proof's semantics stay covered by `tests/blobs.rs::resume_range_and_stranger_denied` and the
  hash-mismatch cases, which pass unchanged.

- The disk metrics' HELP/TYPE lines are written once (D1's second review, finding 6): they sat inside
  the per-volume loop, so a scrape saw `# HELP chorus_disk_free_bytes` and its `# TYPE` (and the
  alarm pair) twice - duplicate metadata for one metric, which Prometheus treats as an error and
  drops the family. The metadata is emitted once, before the loop, and only when at least one
  volume has a value (an unknown answer stays a missing series with no metadata). Test:
  `metrics::disk_tests::the_disk_help_lines_are_written_once`, with a synthetic two-volume report.

- A timed-out token fetch is a timed-out push (D1's second review, finding 7): `Fcm::send` builds its
  HTTP client with the push timeout, and the OAuth token request runs under it; when that request
  timed out the error was mapped to `Outcome::Failed`, so the push was recorded as a failure of the
  endpoint and never counted in `chorus_push_timeouts_total` (F2's promise). The error chain is
  checked for a `reqwest::Error` whose `is_timeout` is set, and answered `Outcome::Timeout`. Test:
  `fcm::tests::a_token_request_that_times_out_is_a_timeout` - a listener that never answers the
  token endpoint, with the module's own generated service account; it fails on the previous code.

- A HEAD that finds every byte of an upload on disk finishes it (interrupted-upload lead, 2026-11-18):
  the final chunk updates `blob_upload.received` in phase 1, before the bytes are written, hashed
  and promoted. A crash or a failed write between those moments leaves the row at the size with no
  stored file, and `head_blob` answered `206` with `upload-offset` = size - so the web uploader's
  `send()` (which stops when the offset reaches the file size) recorded the file as uploaded and
  dropped it from the queue with nothing stored; expiry then deleted the part. HEAD now reads what
  is actually on disk, heals `received` down to it, answers `206` with that offset when it is short
  (so the client resumes the part that really exists), and - when the part is complete - hashes it
  off the writer (`file_matches`, the same check as the final PUT) and promotes it under a claim,
  answering `200`. A part that does not hash to its name is dropped with its row and answered `404`,
  so the next attempt starts clean. The uploader also no longer treats a `206` whose offset is the
  file size as done: it begins again from zero (always allowed; the server truncates and verifies).
  Tests: `tests/blob_streaming.rs::a_full_part_left_by_a_crash_is_finished_by_a_head` and
  `::a_head_after_a_lost_write_answers_what_is_on_disk` (both fail on the previous HEAD with the
  `206`/size answer), and `web/src/lib/sync/uploads.test.ts` (the queue-progress test now asserts
  the second file is actually uploaded and every answer used; a new case asserts a `206` at the end
  offset still sends the whole file and only then finalizes).

- A stale upload cannot finish a file someone else stored (review of the D1 range, 2026-11-19,
  finding 1). Moving unfinished uploads to `blob_upload` kept the stored file shared by hash, and
  two recovery paths still treated "the bytes are on disk at the declared size" as "this upload's
  last write landed": expiry promoted any stale row whose `dest` matched the size, and `claim_chunk`
  promoted a row with `received == size` and no part. Either way an account that had claimed the
  final chunk (which sets `received` before the bytes are written) of a hash another account later
  stored got a `blob_holder` and could read a private file it never sent: expiry checked only the
  length, and the claim path never hashed. Both now require that no `blob` row exists - an account's
  own rename that crashed before the SQLite update leaves none, while a file another account
  promoted does - expiry also requires every byte claimed and the part gone, and the claim path
  drops the stale row and answers the retryable `409 upload_offset_conflict` (or `200` when the
  caller can already read that file). Tests:
  `blobs::tests::expiry_does_not_promote_a_strangers_file` (one byte claimed, Bob's file complete:
  no holder, row swept) and
  `tests/operator.rs::a_stale_upload_row_cannot_finish_a_strangers_file` (full-length garbage after
  a claimed final chunk: 409, no holder, 404 on the read, Bob's file intact); both fail on the
  previous code.
 `tests/blobs.rs`'s partition proptest expects a duplicate of the
  every other duplicate is still `409`.
- `welcome.read_only` (the queue's item 4; ENCRYPTION 9.1). One optional string on the welcome,
  absent when the account may write: `"suspended"` today (D-167: a suspended account reads and
  exports, and writes nothing) and `"upgrade_required"` for a device below what the account needs
  (track E supplies that flag through `read_only_value(upgrade_required, suspended)`, which gives the
  upgrade the priority when both apply). The engine keeps the last value verbatim
  (`ClientEngine::read_only`), so a client that does not know a value still treats the connection as
  read-only. The server computes it after authentication (never before: G3's rule) from
  `accounts::suspended`, and both welcome builders - the reconcile one and the paged catch-up -
  send it. Tests: `sync::tests::a_welcome_says_when_the_account_may_not_write` (no key when writable,
  `"suspended"` when not, an unknown value kept, and the priority) and `sync_e2e`'s
  `a_welcome_says_when_the_account_may_not_write` (a normal socket has no field; a suspended
  account's says `"suspended"`; it fails when the server stops sending it). API 6a and SYNC 6.2
  document the field; a client ignores it if it does not know it.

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
with the unchanged `crate::access::read::visible_digest_in` reference, inside a savepoint on the writer.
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
| other `message.*` (edit, delete, restore, `poll_close`; `pin`/`unpin`/`poll_tally` were never risky) | **nothing** | `visibility`, `channel_id`, `received_at`, `account_id`, a thread's parent and (since the E1 merge, D-227) `attachments` are create-only, the text is not read, and no predicate reads `deleted_at` or a poll's state | — (the narrowing; `a_message_edit_naming_a_file_links_nothing`, and the proptest compares every pair after these ops) |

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
`REVISE_IMMUTABLE_FIELDS`). It could change `attachments` until the E1 merge, which made the risky
edit rule above; since D-227 (`authors` and `attachments` joined `REVISE_IMMUTABLE_FIELDS`) an edit
links no file, and the rule is gone.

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
- The client engine never rides a dependent with the op that creates what it names (D-167 P-3,
  D-443), so an e2e test that wants to prove the **server's** same-batch `held` propagation must
  push the batch by hand (`Device::push_raw`, built from `Device::op` so the ops never enter the
  outbox). A test that instead queues the chain and expects one ack with `[parent, dependent]`
  will see one batch per level and is testing the client, not the server.
- A duplicate op id is a duplicate only within an account (SYNC §1 invariant 2, Astra d547 H1,
  R2d2b r5): another account's stored op is never answered with its stamp. The one case where an
  id is predictable is a PluralKit import (`import.rs`: UUIDv5 of the PK system's ids, with no
  account in it). Two accounts importing the same PK export now see the second refused
  `unprocessable` (before: silently answered with the first account's stamps and never stored), and
  the refusal tells the second account that someone imported that system. Putting the account in
  the v5 namespace would fix both, at the cost of a re-import by the same account after the change
  not matching its old ids: an open follow-up, not changed here.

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

## 2026-11-18: sealing paths, the created op, and the seal key's losses (lane B, E1d)

`seal::classes::classify` now records a typed segment list beside each path's text (`Key`, `Id`,
`Index`) and `seal::op` resolves paths by those, never by re-splitting the text. The reason is worth
keeping: an array's element name is decided by the tables, not by the payload — an array is
id-addressed when the tables list a `…*.id` entry for it (`poll.options`, `handover.checklist`,
`roles`, quoted attachments) and index-addressed otherwise (`quote.items`, `forward_snapshot`, a
feed's `args`). `id_addressed` derives that from `SEALED`/`PLAIN_PATHS`, so a new array needs its
`.id` entry to be addressable by id, and `classify` refuses an id-addressed array whose elements
lack an id or repeat one. The reviewer's `quote.items` example with `"id": "0"` cannot occur: an
`id` there has no class, so the op is refused before the shadow ever mattered. Duplicate ids in an
id-addressed array were the live shape, and are now refused.

The JSON entry points (`seal_op_plan`, `seal_op_open`, `seal_bound`) take the creating op for an
edit as `{"account_id": …, "payload": {…}}`; a bare payload is refused, because it would silently
bind the editing account (3.3 says the creating op's). `plan` also refuses a sealed value outside
3.4's domain (fractions, integers over 2^53 − 1, nesting past `envelope::MAX_DEPTH`) by calling
`envelope::canonical_value`, and `Slot::canonical` is the unpadded canonical text: `seal_k`/`seal_w`
pad once. The JSON reader allows for the containers around a sealed leaf, including split member
states and quoted attachments. The shared parser bounds nesting before deserialization, so
decrypted plaintext is capped at the leaf limit without serde_json refusing the last valid level.

Android, the seal key (ENCRYPTION 4.1, 4.10): `SealKeyProvider` uses one process-wide lock. Reads
return the saved key or raise `SealKeyLostException`, even when all local evidence has vanished.
A readable legacy file regains its marker before returning the key. New-device enrollment checks
both the marker and the wrapping alias before generating. On a registered device, key loss goes
through explicit re-approval (5.2). Sign-out erases the wrapped file, marker and alias. Its pending
flag lets deletion failures retry after a restart.

What the JVM tests do and do not prove: `SealKeyProviderTest` runs the file, the one-time creation
under the shared lock, the unique temporary name, the typed loss for a *changed* wrapping key (the
GCM tag fails) and for a *missing* one (the wrapper has no key, as `getKey` returning null does),
erase, and the "never regenerate" rule; the wrapper is a plain JCA AES-256-GCM key.
`KeyringTest` covers the chunking against a fake DAO. `SealBackupExclusionsTest` pins the manifest's
`allowBackup="false"` and the source's `noBackupFilesDir`, not a real backup. **Not executed
anywhere**: `AndroidKeyStore` itself (key generation, a `KeyPermanentlyInvalidatedException` after a
Keystore reset or a new enrolment, `UnrecoverableKeyException`), a Room migration of a populated SQLCipher
database to `seal_keys` on a device (version 3 since the E1 merge; JVM SQLite runs of 2 → 3 and 1 → 3 are in `SealKeyMigrationTest`), and `SealKeyDao`'s SQL against real SQLite/SQLCipher. Those need
an instrumented/emulator run and are not claimed.

Then next: `crates/chorus-server` reads sealed ops (`seal::op::check` at ingest) and the keyring
wire-up (E3), in lane E.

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

## 2026-11-25: a fresh worktree needs its core bindings before the gate's `--android`

`scripts/build-android-core.ps1 -Debug` writes the UniFFI Kotlin bindings (`android/core-bridge/src/main/kotlin/uniffi/`) and the native libs (`android/core-bridge/src/main/jniLibs/`); both are gitignored, so a fresh worktree has neither and the gate's Android stage fails every `core-bridge` test with `Unresolved reference 'uniffi'`. Worse, that run leaves the app module's incremental state poisoned: after generating the bindings, `:app:compileDebugKotlin` then dies with `BackendException: Backend Internal error: Exception during IR lowering ... OutOfMemoryError` though the same sources compile cleanly afterwards. Delete `$env:CHORUS_GRADLE_BUILD_DIR\app` and rerun. Generate the bindings once per worktree, before the first gate.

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
a delta of at most `HANDOFF_OPS` (`crate::access::read::digest_between`); a `scope` frame for a scope gained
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

- HEAD reads this account's own upload first, and owes the same checks as the last PUT (review of the
  D1 range, finding 2). `head_lookup` looked at the stored `blob` before the caller's `blob_upload`,
  unlike `claim_chunk`: when another account promoted the same hash while this upload ran, a readable
  file made HEAD answer 200 and the client dropped the upload, leaving her row and part holding
  quota and one of the 16 open-upload slots until expiry; an unreadable one answered 404 and hid the
  bytes she still had on disk. HEAD now resumes her own part first (206 with the on-disk offset),
  and when nothing is on disk it drops the dead row and answers 200 if she may read the stored file,
  else 404. Promoting a complete part also owes `fits_uploading` (`Some(hash)`, as `settle_chunk`
  does) and refuses a suspended account's resume (404, so the PUT that follows gives the reason and
  the client sets the file aside). A rename whose part vanished meanwhile answers 404, not 500. The
  expiry sweep now takes the open-upload set and skips any row a request is writing, so a HEAD or a
  final PUT cannot have its part removed mid-hash. Tests:
  `tests/operator.rs::head_resumes_the_callers_own_upload_over_another_accounts_file` (206 at her two
  bytes, not 404), `::a_stale_upload_row_with_no_part_is_cleared_on_head` (row gone),
  `::head_does_not_promote_a_full_part_over_quota` (507, nothing stored, part and row dropped) and
  `blobs::tests::expiry_leaves_an_upload_a_request_is_writing`; the first three fail on the previous
  HEAD (404, row kept, 200).

- A proof takes the upload claim and owes the quota at the end (review of the D1 range, finding 3).
  Phase 1 checked `fits_uploading` and released the writer; `settle_prove` then inserted the holder
  with no second check and no claim, so two proofs of different hashes that both started under one
  limit could both land (1.2 MiB stored on a 1 MiB quota), and two requests for one hash could
  overwrite each other's holder row - a late, mismatching chunk could turn a finished proof back
  into an unfinished one. A prove step now carries an `UploadClaim` like an upload, `settle_prove`
  re-checks `fits_uploading` for the final chunk (and drops the holder on refusal), and its upsert
  is guarded with `WHERE NOT blob_holder.is_complete` so a finished proof is never reopened. Tests:
  `blobs::tests::a_proof_cannot_settle_over_the_quota` (two 600 KiB proofs on a 1 MiB quota: the
  second is 507 and no holder is left) and `::a_finished_proof_is_not_reopened` (a late chunk keeps
  `is_complete` and `matches`); they are white-box and cannot compile against the previous
  signature, and the quota test fails against the previous settle logic (both proofs settle).
- The upload table has the index its sweep walks, and a purge takes unfinished uploads with it
  (review of the D1 range, finding 4). `expire_uploads` runs every minute with a keyset range and an
  order on `(stored_at, hash, account_id)`, which without an index was a full scan plus a temporary
  sort; `0031_blob_upload_sweep_index.sql` adds it, and OPS names it. `purge::drop_account_rows`
  deleted `blob_holder` but not `blob_upload`, so a purged account's unfinished rows and part files
  survived until expiry; the purge now deletes the rows in its transaction and removes the
  `<hash>.<account>.part` files after it. Tests:
  `blobs::tests::the_sweep_has_an_index_for_its_range` (the query plan names `blob_upload_sweep`)
  and `::purging_an_account_takes_its_unfinished_upload`; both fail on the previous schema/code.
- Docs and client match the per-account uploads (review of the D1 range, findings 5 and 6):
  API §5 no longer promises `403 into another account's unfinished upload` (it is a `409
  upload_offset_conflict`, and the other account's upload is never visible), DATA_MODEL shows
  `blob_upload`, and the uploader stops treating a `HEAD 403` as "already stored" (it is set aside
  with its reason now, and a test asserts that) and rejects a `206` without an `upload-offset`
  instead of reading it as zero. `tests/blobs.rs`'s mismatch test now checks the real part name
  (`.alice.part`); it was asserting on a path that never existed.

- The second review of the D1 range found the upload paths still racy in five ways; all are closed.
  (1) A HEAD arriving while a PUT was writing a first chunk deleted or rewound the caller's
  `blob_upload` row (the part is not on disk yet at that moment), dropping the quota and the slot and
  leaving a part file nothing walks. `head_lookup` now takes the upload claim before touching the
  row: if a request owns it, HEAD answers the row's offset and changes nothing. (2) `expire_uploads`
  filtered the open uploads out of the fetched page and then reset the cursor when the filtered page
  was short, so a page of uploads in flight restarted the sweep every minute and starved the rows
  behind it; the cursor is now taken from the fetched page (200 rows or the end of the pass) before
  filtering. (3) A part file that would not unlink aborted `purge::run` after its transaction had
  committed, leaving later parts, unreferenced blobs and the purge log undone; the part loop now
  logs a warning and continues. (4) The stale-row branch of `claim_chunk` answered 200 to anyone who
  could read the stored file, not only its uploader or a holder, so a 200 could be followed by a
  refused `attachment.create`; the predicate is now uploader-or-holder, like the first branch.
  (5) A HEAD whose part vanished between the lookup and the read answered 500 (the io kind was
  flattened into a string) and a suspended account could still resume a proof; the read keeps its
  kind and a missing part answers 404, and the holder branch refuses a suspended account too.
  Tests: `blobs::tests::head_leaves_an_upload_a_request_is_writing`,
  `::a_page_of_uploads_in_flight_does_not_reset_the_sweep`,
  `::purging_an_account_tolerates_a_part_it_cannot_remove` and
  `::a_suspended_account_does_not_resume_a_proof` - all four fail on the previous code (the row
  deleted, the cursor reset, `run` returning an error, 206 instead of 404). The 500 path and the
  uploader-or-holder predicate have no dedicated test: the first needs a part to vanish between two
  statements in one writer phase, and the second needs a readable-but-not-held blob (a post's
  visibility) for one request; both are one-line predicates covered by reading.

- Revoking a device is idempotent (D-352, API 2.1). The handler looked the device up with
  `revoked_at IS NULL`, so a caller that lost the 204 and retried got 404 for its own device, and
  `auth::revoke_device` overwrote `revoked_at` and `wipe_on_signout` unconditionally. Ownership is
  now checked without the filter (an unknown id and another account's device - active or revoked -
  still get one identical `404 not_found`), and the first revocation is decided and committed under
  the writer in one transaction: `revoke_device` updates only `WHERE revoked_at IS NULL` and returns
  whether it applied, so a repeat preserves the original `at`, `wipe_at` and wipe choice and still
  deletes any session (a no-op). Self-revoke and a malformed body stay `400`. Tests in
  `tests/operator.rs`: `a_lost_revoke_reply_is_retried_without_moving_the_first_choice` (both wipe
  choices, retried with the opposite, with the renewal's `signed_out.at`/`wipe_at` checked),
  `a_stranger_gets_the_same_404_whether_or_not_the_device_is_signed_out` (unknown, other account's
  active and revoked: identical body; a refused probe revokes nothing; self and bad JSON 400) and
  `concurrent_revokes_settle_on_one_revocation` (eight first requests at once, one verdict, a later
  repeat cannot move it). The first and third fail on the previous lookup (404 instead of 204); with
  the lookup fixed but the update left blind, the first fails again (`revoked_at` moved by a
  millisecond and the wipe choice flipped), so both halves of the contract have a failing parent.

- The spooled catch-up gauges follow the spool's real life (review of the D1 range, round 3,
  finding 1; the code came in with the merge at `71b201a0`). `Prefix::push` counted a file when it
  spilled and the frames written afterwards, but not the records it drained from memory; `deliver`
  took the file out of the prefix, so `Drop` saw none and never gave the file or its bytes back, and
  a spooled prefix dropped before delivery subtracted the drained bytes it had never added - a `u64`
  underflow that turned `chorus_catchup_spooled_bytes` into ~u64::MAX. The drained records are
  counted now, and one `release_spool` (called before the file is taken in `deliver` and the test
  reader, and from `Drop`) gives back exactly what was added, so a delivered prefix returns the
  gauges to baseline and a discarded one can never wrap. Test:
  `app::paged::tests::the_spooled_gauges_are_released` (spill, deliver, then spill and drop; it
  fails on the previous accounting with the gauges left at `(1, 40036)` after delivery).
- A quota refusal on HEAD is read from its status, not its body (review of the D1 range, round 3,
  finding 2). `head_settle` answers `507` after dropping the refused upload, but a HEAD carries no
  body, so the uploader's `refused()` found nothing, threw a plain error and stalled the queue for
  ten seconds before sending a chunk that could only be refused again. A `507` from HEAD is now
  `UploadRefused('quota')`, so the file is set aside with its reason and the files behind it go in
  the same pass. Test: `uploads.test.ts`'s `a quota HEAD without a body is set aside and the queue
  moves on` (it fails on the previous code: the file is retried, not blocked).

- A verified upload's rename is attributed before it happens (review round 2, Sol-1 / GLM-1). The
  rename to the shared path runs before `promote`'s INSERT, and a crash between the two leaves the
  file in place with no `blob` row - exactly the state the stale-row recovery paths treated as "this
  account's own rename crashed". An account that had claimed the final chunk (which sets
  `received == size` before writing) and sent nothing could then adopt a file another account had
  verified, on its next PUT or in the expiry sweep, and with it read and naming rights over bytes it
  never sent. The absence of a blob row is not evidence of whose rename landed. A
  `blob_promotion(hash, account_id, size, mime, at)` record (migration 0032) is now written in the
  same writer phase before the rename, by the final PUT and by a HEAD that finishes a complete part.
  Only the record's account may finish the promotion; another account's attempt answers the
  retryable `409 upload_offset_conflict` and keeps its part, which becomes a holder once the owner's
  blob row exists. The expiry sweep finishes a rename only for the account in the record; a stale
  row with no record is dropped and its file left for an operator, never attributed by absence. A
  record whose blob row exists is stale and is cleared by the next promotion; a purge deletes the
  account's records. Tests:
  `tests/operator.rs::a_crashed_promotion_can_only_grant_the_verifying_account` (Alice's stale row
  over Bob's verified-but-unrecorded destination answers 409, takes no blob or holder, and Bob's
  recorded retry becomes the uploader; it fails on the previous code with 200 and a stolen file) and
  the updated `blobs::tests::abandoned_uploads_are_dropped_and_a_renamed_file_is_completed` (a
  rename with a record is promoted; the same file without one is not, and stays on disk unowned).

- The upgrade keeps every legacy upload (review round 2, Sol-2). Migration 0030 deleted every
  incomplete `blob` row. Before this table an unfinished upload was one of those rows (per hash, part
  at `<hash>.part`), and the old code finished a verified file whose rename had outrun the DB update
  by marking its row complete - so deleting the row made that verified file unreadable and orphaned
  on disk, and an ordinary partial lost its reservation and the row that would clean its bytes up.
  0030 now copies every incomplete row into `blob_upload` with `legacy = 1` instead of deleting it,
  and 0032 records a promotion for a legacy row that had claimed every byte (the old store was per
  hash, so its uploader is the only account that could have renamed the file). `blob_upload.legacy`
  makes `part_for_upload` adopt `<hash>.part` into `<hash>.<account>.part` on first touch (a failed
  rename leaves the old name usable, so no bytes are lost); the expiry sweep and a purge remove both
  names. Test: `blobs::tests::upgrade_preserves_legacy_blob_recovery_and_resume` - a pre-0030 DB
  with one partial and one verified rename is migrated: both rows are kept and marked, the declared
  sizes still hold their quota, the offset is 1024 with the bytes present under the adopted name, and
  the rename is finished from its record into a complete, readable blob. It cannot run against the
  old schema because the column is part of the fix; the deleted rows are the `DELETE FROM blob WHERE
  is_complete = 0` that the old 0030 ran.

- A remembered blocked op survives the next pump even when it is not a creator (review round 2,
  Sol-3). `blocked_pending` keeps ops the walk found waiting on an unreached creator, so a head of
  them does not spend the scan budget. Its prune kept an entry only when the blocked op's *own* id
  was in `pending_creates` - true for `message.send` dependents (they create their message), false
  for a reaction or a read mark. Three thousand reactions ahead of their pending message were
  therefore re-examined every pump: the scan hit `PUMP_SCAN`, nothing was chosen, the walk had not
  exhausted the outbox (so no cycle escape) and the outbox stalled for ever. An entry now stays
  while the entity it waits on is still an unreached creator (`hard` or `soft`); the op it belongs
  to need not create anything, and an entry whose op is no longer pending is harmless (one skipped
  id until its blocker resolves). Test:
  `sync::tests::noncreating_dependents_cannot_hide_their_pending_creator` - 3 000 `reaction.add`
  ahead of their `message.send`: the first pump sends nothing and remembers 2 000, the second sends
  only the message. It fails on the previous prune (the second pump sends nothing).

- An unreadable stored blob answers like an absent one (review round 2, Sol-4). A proof's phase 1
  checked `fits_uploading` against the stored file's true size, so a large private blob answered 507
  where an absent hash answered 202: the endpoint told a caller that a private file existed and how
  big it was before any bytes were proved. Until a proof completes, the caller's declared `total` is
  what is charged (a proof only finishes when `total` equals the stored size, `matches`, so a small
  lie stores nothing), and the settle re-checks the quota against the real size. The same branch now
  also applies the open-item cap to unfinished holder rows (`MAX_OPEN_UPLOADS`, 429
  `too_many_uploads`), as the upload path does to its rows, so proofs cannot open unbounded rows.
  Test: `tests/operator.rs::unreadable_and_absent_blobs_have_identical_upload_responses` - the same
  under-quota first chunk against an absent hash and Bob's private blob larger than Alice's quota:
  identical status and offset, no complete holder, and the blob stays 404 for her; on the previous
  code the private one answered 507 against the absent one's 202/400.
- Recovering an interrupted rename owes the quota (review round 2, Sol-5). The two paths that finish
  a verified rename whose `blob` row a crash prevented - the account's retried PUT and the expiry
  sweep - promoted with no final quota check, so a quota the operator lowered meanwhile was ignored.
  Both now go through `recover_promotion`: the same `fits_uploading(.., Some(hash))` as the last PUT
  and HEAD, and the check and the promotion in one IMMEDIATE transaction, so the operator CLI's own
  SQLite connection lands its quota change wholly before or after the decision. Refused, nothing is
  changed: the PUT answers 507 and the row, its `blob_promotion` record and the file stay for a retry
  once space is freed; the sweep leaves them for a later pass. Tests:
  `tests/operator.rs::recovering_a_renamed_upload_honours_a_lowered_quota` (507 and no stored use,
  then 200 once raised; on the previous code the first retry answered 200) and
  `blobs::tests::expiry_recovery_honours_a_lowered_quota` (not promoted over the limit, promoted
  under it; on the previous code it promoted at once).
- An upload's settle re-checks the suspension (review round 2, Sol-6). The claim checked it before
  the bytes were written, hashed or compared, which takes seconds for a large file; a suspension
  that landed meanwhile still stored the file or granted the holder. `settle_chunk` and
  `settle_prove` now answer `403 suspended` and `head_settle` answers `404` (as HEAD's phase 1 does
  for a suspended account), all under the writer, and none of them drops anything: the part and its
  row stay, so after a resume a HEAD finishes the upload. Test:
  `blobs::tests::suspending_between_upload_claim_and_settle_blocks_promotion` (all three settles
  store and grant nothing while suspended; after the resume the kept upload finishes; on the
  previous code the last PUT stored the file). The review's second half - a suspended device may
  not revoke another device - does not hold: DATA_MODEL.md §4.1a says signing a device out stays
  possible while suspended, because it only removes access (a suspended owner can still secure the
  account after losing a phone; 7c6e74c1), and `a_suspended_account_reads_and_exports_but_writes_nothing`
  pins it. Changing that is a user-visible rule for the owner.
- A part that will not unlink is never forgotten (review round 2, Sol-7 and GLM-4). The expiry sweep
  only walks `blob_upload` rows, so a cleanup that deleted the row after a failed unlink orphaned the
  file for good, and released its quota while it still used the disk. Now: a refused last chunk or
  HEAD (mismatch, quota) uses `drop_upload`, which keeps the row while the part is still there, so
  the reservation and the sweep's next try stay; HEAD's failed rename keeps the row of the verified
  part it could not move. Where the row must go anyway - a part made redundant by another account's
  stored file, a purged account's parts, expiry's legacy `<hash>.part` - the file goes into
  `blob_cleanup(hash, account_id, name, at)` (migration 0034, number provisional): purge writes a
  record for every part in the commit that deletes the rows and forgets the ones it then unlinks;
  the others write one when the unlink fails. Each expiry sweep retries up to 200 records first. A
  record names only a file beside a valid hash (`<hash>.<account>.part` or `<hash>.part`), and one
  whose file a live upload of the same account tracks again is that upload's: the record is dropped
  (or, for a legacy row, left for the row's own expiry). Test:
  `blobs::tests::failed_part_cleanup_is_retried_after_reopen` (a purge, a proof and a refused last
  chunk over held parts; the records survive a reopen and the sweep removes the files once they can
  go, leaving the part its row still tracks; on the previous code the refused chunk's row was
  dropped).
- A device revocation decides inside one transaction (review round 2, Sol-8). D-352 asks for the
  authentication, the ownership lookup and the revoke in one SQLite transaction; the handler ran the
  first two before it, so the operator CLI's own connection could delete the target (or revoke the
  caller's session) in between, and the handler answered 204 for a guarded update that matched
  nothing. `device_revoke` now opens `BEGIN IMMEDIATE` on the writer before `who` and runs the
  lookup and `revoke_device` inside it (`revoke_owned_device`), rolling back on any refusal or a
  failed commit. No test can place the CLI's write between two statements deterministically; the
  new `tests/operator.rs::revoke_receipt_survives_a_database_reopen` covers the restart half the
  review asked for (first replies discarded, a real restart on the same database with a new
  connection and listener, retries with the opposite choice answer 204 with the original time and
  choice, and each device's renewal learns exactly those) - it passes on the previous code too, as
  D-352's storage was already durable.
- A spool is counted until its delivery ends (review round 2, Sol-9). The round-3 gauge fix released
  `chorus_catchup_spooled_files`/`_bytes` as delivery began, but a slow socket keeps the spool's
  handle - and its unlinked file's disk bytes - open for as long as the delivery waits, so both
  gauges read zero while the disk was still in use. `Prefix::deliver` now reads through a second
  handle (`try_clone`) and keeps the prefix alive until the future ends; its `Drop` releases the
  gauges once, whether the delivery finished, failed or was cancelled. Test:
  `app::paged::tests::a_spool_is_counted_while_the_sink_is_blocked` (a sink that never takes a
  frame parks the delivery; the gauges still show the spool; cancelling gives both back; on the
  previous code they read `(0, 0)` while it waited). The two gauge tests take turns on a lock, as
  the gauges are process-wide.

## Purge scrub and database copies (D-457, 2026-11-23)

SQLite leaves deleted rows' bytes in free pages and freed cells, and the online backup API copies
pages verbatim, so before D-457 the first backup after a purge carried the purged text again (D10
r6 finding 4). It is not only the purge's own deletes: a message edited before it was purged left
its first text in a freed cell long before. So `secure_delete` during the purge would not be
enough; the purge rewrites the whole file (`VACUUM`) and truncates the WAL, and every copy of the
database (`db::backup_to`: backups, pre-migration snapshots, the restore verifier) is `VACUUM
INTO`, which writes rows, not pages.

Measured on a copy of the 500k-op seed (510k ops, 899 MB, SQLite 3.53, this PC). With other lanes'
tests running: backup API copy 10.3 s, `VACUUM INTO` 10.9 s (and 5% smaller), in-place `VACUUM`
32.6 s, `wal_checkpoint(TRUNCATE)` 0.1 s. Quiet machine, gate-profile binary: `chorus-server purge
--message` 44.5 s end to end (one transaction for the rewrite and the rebuild, then the scrub), of
which `VACUUM` alone is 18.8 s, so the scrub is about 40% of a purge at this size (~20 s per GB).
The purge already held the write lock for its rebuild; writes from a running server wait (or hit
`busy_timeout`) during the scrub as they did during the rebuild. A reader holding old pages for longer
than 30 s leaves `purge_scrub` set in `server_meta`; the next start scrubs before serving.

### Round 2 and D1 round 7 (2026-11-23/24)

- **The scrub built the database in RAM.** `db.rs`'s `pragmas` set `temp_store = MEMORY` on every
  connection, so the `VACUUM`'s new-database copy lived in memory: at the seed that was a ~900 MB
  temp database on top of the rebuild's 256 MB cache, and on the 955 MB VPS it is an OOM kill that
  leaves `purge_scrub` set - which then stopped the server from starting, every restart (systemd
  `Restart=always`). Measured on a copy of the 500k seed (943 MB, gate-profile binary, this PC):
  a one-message purge end to end **82.7 s, peak RSS 688 MB**; the same database's scrub alone
  (`purge_scrub` set, then `chorus-server migrate`) **15.4 s, peak RSS 275 MB**, with
  `temp_store = FILE` and the temp directory in the data directory. The scrub restores the
  connection's pragmas after itself; the temp directory is one process-global (SQLite), so scrubs
  in one process take a mutex (tests run in parallel).
- **`PRAGMA temp_store_directory` is still supported** by the bundled SQLite 3.53.2 (it is
  deprecated, and the pragma fails with "not a writable directory" if the path it is *restored* to
  no longer exists - restore it best-effort only).
- **Do not trust `state = 'verified'` instead of hashing.** It looked like a cheap way to stop
  re-hashing parked uploads, but the drop-order crash state (row kept, attribution gone, stale
  destination, part present) is exactly a `verified` row whose part no longer matches; trusting it
  promotes garbage as verified bytes (`a_drop_removes_the_attribution_before_it_unlinks` catches
  it). The quota check before the hash is the safe saving.
- **The purge's file phase needs the upload lock for every target kind**, not only account purges:
  a Message or Op purge unlinks a shared destination too, and a rename landing between the check
  and the unlink loses the file the uploader just promoted. The guard is taken after the commit
  (the rebuild is inside the transaction) and released before the scrub.
- **Purge finishers are serialized by their own lock, never the upload lock** (`.purge-finish.lock`,
  `blobs::PurgeFinishGuard`). The finisher lock ensures two callers finishing the same committed
  `purge_pending` record cannot replay a phase (or audit line) the first already finished, without
  making attachment-free purges wait on in-flight uploads (`an_op_purge_does_not_take_the_upload_purge_lock`).
  The upload lock is taken exclusively only around the file phase when the record has files, and the
  finisher lock is released once the record is deleted, before the scrub. (D-515 removed the old
  shared-pool re-queueing that originally motivated the lock.)
- **A scrub must clear only the marker it captured before `VACUUM`.** A later purge can
  commit after the earlier scrub's `VACUUM` and have its WAL checkpointed by that scrub.
  Each rewrite now records its purge generation in `purge_scrub` in the same commit. The
  scrub reads the marker only once the pending file work is gone and deletes it after the
  checkpoint only if it still matches, in one SQLite write. The old marker value `1` still
  works on recovery and is distinct from the first generation's marker.
- **`still_needed` is `blobs::destination_may_go` now** (one answer for the purge, a dropped
  upload, the orphan repair and the cleanup sweep), and `forget_promotion` is the one step that
  deletes a rename record while keeping its destination tracked. Two source-scan tests fail if a
  module outside `blobs.rs` re-derives either question.
- **A D1-built database must be discarded at this merge.** Its 33 entries and this line's 35 have
  the same prefix by number only; `migrate` now records `last_migration` and refuses a name this
  binary does not know (a D1 name is one of those). Nothing else detects it.
- **`PRAGMA temp_store` is per connection, `temp_store_directory` is not**: a second connection
  that scrubs while the first is still in its VACUUM sees the other's directory.
- **The tombstone keeps structure, not content.** `TOMBSTONE_KEYS` is the one list; the aside
  check reads a purged parent's visibility from the tombstone when its row is gone, or erasing an
  aside would make its whole thread public.
- **`PRAGMA optimize`/`ANALYZE` fill `sqlite_stat4`** with sampled index keys (a handle, an emoji
  name) that `VACUUM INTO` copies: the purge clears the statistics tables in its transaction.

## Identity lane D3: benches, a primary below `front`, and the pref's op id (2026-11-17)

**Benches must run in `--release`, not in the `gate` profile.** IDENTITY §13's numbers (cold ≤ 10 ms,
warm ≤ 2 ms, `may_speak` ≤ 0.2 ms) were taken in release. The `gate` profile is LTO-off with 16
codegen units and is about twice as slow on the same shapes — the core bench
(`identity::tests::resolve_500_members`) fails its own 2 ms warm line under `--profile gate` on this
machine. `tests/identity_cost.rs` says so in its header; run it with
`cargo test --release -p chorus-server --test identity_cost -- --ignored --nocapture`.

**Default authors (R2d1, 2026-12-20).** REST posts without authors and the web composer both use
the counted authorship pool, even with no configured fronts or only display relationships. A
co-conscious member can now supply the REST default when nobody is on the front layer.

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

**CLOSED by ACCESS-0 (2026-11-27)** — see "ACCESS-0: the identity cache against the fan-out budget"
below. The numbers in this section are kept as the before-picture.

**The gap:** about 3.7–3.8 ms per recipient that pays a cold resolve on §13's world, times the
number of such recipients of one message (the bench's 1.4–1.7 ms/op with exclusions at depth 32 is
its tiny accounts). Who pays: DM recipients, and notified recipients with an exclusion on the
message's own chain. Bench at the D3 merge (release, 3 runs, ms/op at depth 32), before → after
finding 4: exclusions off the chain 1.54–1.77 → 0.39–0.42; exclusions on the chain with nobody
notified 1.30–1.85 → 0.26–0.32; exclusions on the chain, everyone notified, 1.46–1.90 → 1.62–1.67
(unchanged, the gap); DM 0.17–0.22 → 0.17–0.21 (tiny account). It closes with `identity_cache` (IDENTITY.md §3.3) or the
ACCESS.md tables. Any deploy containing D3 waits on it until the measured worst case meets SPEC §9
or the owner accepts the numbers (PROGRESS.md board).

## ACCESS-0: the identity cache against the fan-out budget (2026-11-27)

`identity_cache` (migration 0039) plus 4c closed I-D3d. `identity_load` keeps four bounded
process LRUs, all keyed on the database's random `server_meta.generation` and the op-driven
revisions, and all filled on the same transaction-safe key (`*_seq`, `*_op_id`; a rolled-back op can
never answer the next one):

- the resolved account at one `(config, presence)` revision with `[valid_from, valid_until)` bounds
  (front boundaries against the timed rows), plus a warm path that re-resolves a front change from
  the cached `Config` alone (1.4–1.5 ms in `identity_cost`);
- one space's `Chats` at its `(chats_seq, chats_op_id)`;
- an account's front boundaries at one presence revision (a binary search, not two `op` scans);
- stage 4's answer per `(identity entry, chats revision, channel)`.

Measured on §13's world (500 members, 400 chats, 32-deep chain) a warmed answer costs a few
microseconds; the same answer before was 0.37 ms (0.37 → 0.10 with the walk, which a fan-out does
once per op anyway).

Release, this machine, 3 runs (ms/op, budget 0.5; `cargo test --release -p chorus-server --test perf
fanout_identity_cache_gap -- --ignored --nocapture`):

| Shape | tiny, d32 | tiny, flat | §13 recipient, d32 fan-out | §13 d32 ingest | cache hits/op |
| --- | --- | --- | --- | --- | --- |
| `Dm` (open, 4c) | 0.098–0.102 | 0.034–0.038 | 0.121–0.124 | 0.52–0.54 | 0 (4c answers it) |
| `DmKept` (list = our member) | 0.045–0.057 | 0.045–0.060 | 0.335–0.348 | 0.77–0.83 | 1 |
| `SharedExcludingHere` (8–9 ring) | 0.441–0.476 | 0.296–0.326 | 0.428–0.439 | 0.86–0.87 | 8 |
| `SharedExcludingHereQuiet` (0 ring) | 0.274–0.283 | 0.176–0.283 | 0.275–0.284 | 0.72 | 0 (4a) |
| `SharedExcluding` (off chain) | 0.423–0.471 | 0.283–0.315 | 0.410–0.417 | 0.83–0.85 | 0 (4b) |

Before ACCESS-0 the tiny `SharedExcludingHere` was 1.62–1.67 / 0.41–0.44; it is now 0.44–0.48 /
0.30–0.33, and 8–9 restricted recipients each answer from the cache with no cold load (asserted:
`hits > 0` and `loads == 0` inside `ingest::accept`, 200 accepted ops per shape).

Two things this bench is **not** measuring, so the next reader does not misread the table:

- The §13 column titled "ingest" is the whole `ingest::accept` call (op rows, digests, projections,
  the fan-out). In this 32-level chain it is 0.52–0.87 ms/op **with the caches warm and with no
  identity data at all** (`identity_cache.rs`'s measurement: 0.60–0.72 ms/op for a world with a
  1-member recipient), so it is reported, not gated. The gate is the fan-out, which is the number
  every earlier table in this section measured.
- SPEC §9's 0.5 ms/op is an amortised ingestion budget; the deepest-thread fan-out alone sits at
  0.27 ms (no rings) and 0.44 ms (9 rings) at depth 32, which is most of the budget before any
  identity work. `deep_thread_chain_32_budgets` measured 0.415–0.455 / 0.269–0.328 ms/op in the same
  three runs.

`identity_cost` (release, same runs): load 1.93 ms (56% of cold), cold resolve 3.44 ms, warm
presence-only resolve 1.42 ms, 400 channel answers 7.37 ms (18 µs each), `may_speak` 18.8 µs.

**r2 re-check (2026-11-27).** After the nine review fixes, the same benches on a quiet machine, three
runs of `fanout_identity_cache_gap`: `Dm` 0.108–0.116, `DmKept` 0.302–0.334, `SharedExcludingHere`
0.414–0.425, quiet 0.267–0.273, off-chain 0.396–0.412 (§13 recipient, d32 fan-out), and 8 hits/op
with 0 cold loads on the cache shapes — inside the table above, so nothing shifted materially. (The
very first sample of a fresh binary read 0.504 for `SharedExcludingHere` and dropped to 0.414–0.425
once the pages were warm; the budget is gated on the steady state.) `deep_thread_chain_32_budgets`
0.411 / 0.277 ms/op at depth 32 / 0; `identity_cost`: load 1.73, cold 3.19, warm 1.55 ms, 400 answers
7.74 ms (19 µs each), `may_speak` 18.9 µs.

**r3 re-check (2026-11-27).** The chained revision ids (r3 M1) add one primary-key read per bumping
op on the write path and no work on the read path; the same release benches, three runs in one quiet
window: `Dm` 0.100–0.112, `DmKept` 0.298–0.306, `SharedExcludingHere` 0.408–0.471, quiet
0.270–0.303, off-chain `SharedExcluding` 0.419–0.472 (§13 recipient, d32 fan-out), 8 hits/op and **0
cold loads** on the cache shapes; the small-world (tight-world) shapes the same bench prints were
`SharedExcludingHere` 0.407–0.492, quiet 0.266–0.286, `SharedExcluding` 0.394–0.457 ms/op, all inside
the 0.5 ms/op gate. `deep_thread_chain_32_budgets` 0.486 / 0.270 ms/op at depth 32 / 0; `identity_cost`
load 1.68, cold 3.22, warm 1.47 ms, 400 answers 7.53 ms (19 µs each), `may_speak` 18.3 µs. (The
machine is shared with other agents' builds this round: an earlier attempt while three `cargo`
processes ran read 0.52–0.93 ms/op on shapes whose code path r3 does not touch; the numbers above
are from a window with none running, and the gate is on the steady state.)

**r4 re-check (2026-11-28).** Opus r4 M1′: the chained revision ids now hash the op **as stored**
(`stored_op_digest`: id, kind, v, scope, entity, member, HLC, `occurred_at`, `device_at` and the
canonical payload; `seq` excluded) instead of the id, because an id alone does not determine a stored
row — the server re-stamps `occurred_at` on every attempt and an outbox can resend a queued id with a
coalesced payload (ACCESS.md §4.3). That is one `serde_json` serialization of a small payload per
bumping op on the write path and **nothing** on the read path. One release run of
`fanout_identity_cache_gap` in a quiet window (no `cargo`/`rustc` running, no `gate.lock`): tiny world,
d32 / flat — `Dm` 0.100 / 0.036, `DmKept` 0.046 / 0.046, `SharedExcludingHere` 0.457 / 0.294, quiet
0.281 / 0.178, off-chain `SharedExcluding` 0.423 / 0.277 ms/op; §13 recipient shapes `Dm` 0.108,
`DmKept` 0.296, `SharedExcludingHere` 0.477, quiet 0.267, off-chain 0.397 ms/op, with 8 cache hits/op
and **0 cold loads** inside `ingest::accept`. All inside the 0.5 ms/op gate; the worst sample
(`SharedExcludingHere`, 0.477) is the same shape as r3's 0.492 and r2's 0.421, so the new work is not
visible at this resolution (an earlier run in the same round read 0.491 / 0.466 for it). The r4 N-a
fix (`ensure_copied_rows_kept` checking `server_meta` by key) is on the rebuild's swap path only.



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

- **The depth cap's order and hop count (ACCESS-core-cap).** `ancestry::walk` checks a cycle before
  the D-442 depth check, so a chain that revisits a channel at depth 32 is `Cycle` while one that
  only revisits past 32 is `TooDeep`; stage 4's `chat_at` must keep that order (the `seen` check is
  first, the `too_deep` guard after the channel lookup) or a 32-level cycle would start answering
  `too_deep`. A depth-32 chain also needs **32** parent hops in `exclusions`, not 31: §5.7 reads the
  root channel's own `chat_exclude:` row too, so the cap counts parent hops from the queried thread.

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

## ACCESS-1a review round 2: a differential that can fail, and the new budget (2026-11-28)

The first harness compared only allow/deny and retry, and three drift classifiers matched on
direction alone, so the leaks the test exists for went green (review r2 finding 2). What changed:

- **Answers are compared whole.** Tier A.1, A.3 and the A.4 probes compare `(code, text, retry)`
  with `judge_write` (`compare_answers`); one classifier, `classify_answer_drift`, names each listed
  difference by its exact condition (op kind, both full answers, and the world facts the entry is
  about, e.g. "the reply names an id the log has never seen, and every other id it names is one the
  sender may fetch"). Anything else is unlisted and fails.
- **A.4 is every standing x every hold-eligible kind, every fourth step.** Owner, member, guest or
  outsider, stranger x 15 kinds (`message.edit/delete/restore/pin/unpin/poll_close`, reactions,
  `handover.ack`, `checklist.set`, a thread's parent, `reply_to`, `forward_of_id`, `poll.vote`,
  `poll.nudge`); the two ops differ only in the target id. Each is also checked against the
  reference. Listed exceptions: §6.3's pre-1b unknown-reply pass (D-446, waiting on
  `ACCESS-core-deps`) and D-454's history floor. (Round 2 also listed the owner's thread on an
  unarrived parent; round 3 closed it: §6.3 stages no such exception, and members were already held.)
- **Receive for erased ids is checked every step** (`check_erased_target_receives`), and two
  never-seen ids join the read matrix every step. D-463's "an op naming a purged message syncs to
  whoever could read what the purge kept" is the reference's own `receives` rule now, not a drift
  entry: server-allows-reference-denies is the Leak class and is never listed.
- **The checks are proved to fail** (`access_differential_catches_planted_leaks`): a test-only
  `Plant` rewrites the real server's answers the way each regression the review names would (a
  reply into a hidden channel accepted, "that message was erased" told to every account, an op
  naming an erased message synced to everyone). The same case passes with no plant and fails with
  each one, at the check meant to catch it. Production code has no fault switch.

The stronger checks found real differences, fixed rather than listed: the server answered a
hidden or erased-by-another target with the permission, "private" or authorship text where §2.3
gives the never-seen answer (now `perms::target_hold`, before anything reads the target); poll
votes on unreadable polls were refused, not held; G0's member-ownership check ran after G1's scope
check; a restore by a non-deleter was told about `manage`; a send into another space's channel the
sender cannot view said "in another space". Four were the reference misreading a decision:
`receives` for ops naming an erased message (D-463), a vote on a readable non-poll message, a
second account's vote treated as a D-119 first-scope collision (D-086), and a thread on a live
message in a deleted chat held instead of `chat_read_only` (D-271).

Budget: A.4 is about 4 x 15 x 2 dry runs plus as many reference judgements every fourth step, so a
`--profile gate` step is now ~66-69 ms (was ~22 ms). `DEFAULT_GATE_CASES` is 40 (781 steps, 54 s on
the shared machine), `DEFAULT_DEBUG_CASES` stays 12 (244 steps, 30 s); every
`known_drift.json` entry still reproduces at both counts. `ACCESS_SEED` and `ACCESS_CASES` may be
set from the environment (`scripts/access-nightly.py` passes a date seed and >= 100 cases).

**Shared target directory trap.** Worktrees that share one `CARGO_TARGET_DIR` (the
`chorus-env-revisit-*.ps1` scripts) also share fingerprints for path dependencies, because cargo
hashes a workspace member's package id relative to the workspace root. When another worktree builds
its own `chorus-core` with a newer mtime, this worktree's build reuses it: here that showed up as
"cannot find `access` in `chorus_core`". Touching `crates/chorus-core/src/lib.rs` forces the local
copy to rebuild; do it before a gate in a worktree that shares the target directory.

## chaos: quiescence must allow for the hold cap (2026-11-29)

- `chaos` waits for every outbox to drain (`quiesce`). Its deadline was 90 s, but §2.3's hold cap
  retries a dependent op held with `unknown_parent` every 30 s and ends it after five tries, so a
  run that hits one needs about 150 s. Seed 1 does: a `channel.create` thread whose parent message
  the sender cannot see (round 7's send-to-an-unknown-channel refusal can leave such a parent
  unarrived in a permuted batch), which then waits the cap. The deadline is 240 s now, and the
  failure message prints each device's pending ops (kind, scope, entity, payload) so a sighting
  needs no re-run to diagnose. Round-7 report: the refusal itself is the brief's item 2a; the
  alternative, holding both halves, is a §2.3 change for the owner.

## ACCESS-1a review round 7: A.4 probes are derived from the catalogue (2026-11-29)

- **A hand list of probe kinds will always fall behind.** Every round found the next kind someone had
  not listed, so A.4 now asks `chorus_core::access::reference::named_targets(&op)` — the same
  construction `write_targets` builds the gates' targets from — which objects each write names, and
  probes every (kind, field) it reports against an existing-but-hidden object and a fresh id, for
  each author role the world offers. A new catalogue kind that names an object fails
  `every_catalogue_kind_that_names_an_object_has_an_a4_probe` until it has a probe. When adding a
  payload field that carries another object's id, add it to `named_targets` and to the probe
  template; the coverage test also checks every `spec.fields` `*_id`/`*_ids` against
  `NOT_NAMED_FIELDS`.
- **Post references were never targets in the reference.** `post.create`'s `reply_to`/`repost_of`/
  `quote.post_id`, `highlight.add`'s `post_id`, `post.react` and post reactions were absent from
  `write_targets`, so the reference allowed what the server refused and the server refused what it
  let through. They are `Reference` targets now, and both sides answer one account-scoped
  `unknown_parent` hold for a hidden and an unarrived post. That turns an honest offline quote or
  highlight of a not-yet-arrived post from a permanent refusal into a wait — the round-7 brief asked
  for it, and it is in the report for the owner to confirm.
- **An owner shortcut is a claim about where the target is (again).** `channel.*` was behind the same
  owner skip `read.*` had in rounds 5–6: with `foreign_space` now reach-first, an owner could delete
  a channel in another space, and a fresh channel id was accepted while a hidden one was named. The
  skip now needs `channel_space(entity)` to be absent (an op that arrived before its create — the
  offline create-then-set batch, §2.3's accepted create-only oracle) or the op's own space; a channel
  in another space takes the target rules and nothing is written.
- **Order matters for a referenced send.** `perms::pre_related_channel_denial` refuses a sender who
  cannot speak before judging `reply_to`/`forward_of_id`; the reference now asks the same `send`
  question (a new `Action::Speak` in G8) for a referenced `message.send`/`forward` before the
  references, so a non-speaker cannot learn anything from a reference in either.

## ACCESS-1a review round 8: holds are live-only, and the pair rule is the server's own (2026-11-30)

- **A hold added after the fact forgets the mode.** Round 7's post-reference hold was built in
  `related_refusal_denial` without reading `preserved`, so a restore replay of a preserved quote,
  reply, repost, highlight or post reaction to a post not yet restored was held and could be filed
  by the device's cap — the never-lose-user-data path regressed. Every hold now comes from
  `perms::WriteDenial::hold(preserved, …)` (the only way to build a retryable denial), `target_hold`
  reads the mode itself, and a §6.5 scan fails on an `unknown_parent` literal anywhere else. When
  adding a hold path, go through that constructor; a `Mode::Replay` table test over every hold site
  (`every_hold_site_answers_live_only`) catches one that does not.
- **"Hidden" must be asked with the action the rule asks.** A.4 chose its hidden half with
  `Action::Fetch` for every kind, but a direct write target is judged with `Exist` (§2.9): another
  account's aside is hidden to `Fetch` and visible to `Exist`, so pairing it with a fresh id reported
  a split both server and reference make, and the strict rule then flagged real code for it. The
  probe now uses `Fetch` only for references and poll targets.
- **A split both implementations share is still a leak.** The pair check used to continue whenever
  the reference split the same way; it now asserts `hidden == unknown` on the server alone and only
  lets a *named* slot differ (the D-446 first-scope list, the pre-1b reply/forward drift, or a half
  explained by `d454_guest_or_history_drift` on its exact condition). The `Plant::SharedSplit`
  control plants the same wrong answer on both sides and must fail.
- **`named_targets` is only as good as the reader survey beside it.** `KindSpec.fields` is empty for
  `Special`/`SetAdd` kinds, so a completeness test over it could not see a missing `account_id`, a
  permission `target_id` or an array id. `reader_id_fields(kind)` lists the payload ids the readers
  actually read and `named_targets` reports them (including `read.*`'s both ids and
  `attachments[].blob`/`authors[]`/`member_ids[]`); `write_targets` stays field-explicit so an
  extraction-only field never becomes a gate target. Keep the two tables in step when a reader starts
  reading a new id.

## ACCESS-1a review round 11: a restored emoji whose name is taken (D-485, 2026-11-30)

- **A rename only the server's projection knows never reaches a client.** Web and Android project
  the op log themselves (`chorus_core::projector`), each row from its own ops in HLC order, and know
  nothing of the server's arrival order, so a projection-only rename would leave both emoji named
  `:tada:` in every picker. The projection still renames when it writes the row (the store and a
  rebuild never hold two live emoji with one name), and ingest writes that name back as a
  server-authored `emoji.set`, a derived op returned with the ack. Its clock must beat every op on
  the emoji, not just the server's last clock: the restored op's clock is the device's, and a set
  that loses the name field (LWW) would bring the collision back on every replica.
- **A test world's clock is not real time.** The access fixtures advance `w.now` by 100 ms per op,
  so an op pushed after a replay at `w.now + 600` can carry an *older* clock than the server's
  derived op and lose LWW; set `w.now` past the replay before pushing the "later" op.

## ACCESS-1a review round 10: a refusal names its class where it is built (2026-11-30)

- **A list of "every site" kept by hand misses sites; a type that every refusal must name does
  not.** `perms::WriteDenial` is sealed and takes a `StandingSite` or a `LiveSite`, both generated
  from one `refusal_sites!` list that the replay table iterates, so a new refusal cannot be added
  without a class and a row. Two traps found on the way: the live code's "hidden equals unknown"
  suppressions (`channel_lacks_view`, `read_target_reachable`) must not run in a replay, where the
  reach check that followed them is skipped; and a cargo build can keep a stale `chorus-core` when a
  checkout's sources are older than the artifacts (a saved wip commit): touch the changed files or
  the server's tests judge an old reference.

## ACCESS-1a review round 9: the refusal of a skipped gate is skipped too (2026-11-30)

- **A gate that a replay skips also loses its refusal.** Round 8 made holds live-only but left
  permanent denials of G2–G4/G6–G8 running in a restore replay: `polls::nudge_denied`'s closed-poll
  and own-member branches (and its unreadable / no-such-poll / erased-poll ones) refused a preserved
  nudge the server had already accepted, and `visibility::related_write_refusal`'s channel, item,
  reference and post branches refused a preserved write because a target it had seen before is now
  out of reach. A restore replay now answers through one place: `perms::WriteDenial::live(preserved,
  …)` for a live-only permanent refusal (with `hold` for a retryable one), the reference-graph door
  returns before its reach checks, and `perms::replay_refusal` asks only §2.2's G5 pair — the
  same-space rule (`foreign_space`) and a send's reference to another account's non-public message
  (the reference's `refer_private`) — which live mode already asked inside `write_decision`.
  When adding a permanent refusal, decide which side of §2.2 it is on; the table tests compare a
  replay with `judge_write(..., Mode::Replay)` exactly, not just "not retryable".
- **An implicit field is still a target.** `post.react.target_id` is the post being reacted to, not
  the author's own reaction row, so it belongs in A.4's pairs; the round-8 skip hid a whole target
  family from the derived probes. A `PROBE_SKIPPED` entry now needs a reason that names the op's own
  entity or first-scope row, not a field whose id is something else.

## ACCESS-1a review round 6 (2026-11-29)

- **A shortcut keyed on "not elsewhere" still says yes to nowhere.** The round-5 owner skip in
  `read.*` asked `channel_space(..).is_none_or(..)`, so a channel the log never saw kept the owner's
  `view`; a channel-only `read.set` then answered `ok` for a fresh channel id and the view text for
  a foreign public one, an oracle. It now needs `channel_space(..) == Some(op space)`; the ordered
  offline flow (create then mark read, same batch) still passes because the batch loop projects each
  op before judging the next.

## ACCESS-1a review round 5 (2026-11-29)

- **An owner shortcut is a claim about where the target is.** `write_decision`'s owner skipped the
  `read.*` view check because `foreign_space` used to refuse every target in another space; once
  round 4 let an unreachable foreign target through (so it answers as unknown), the skip accepted it.
  Every account owns its internal space, so this was an oracle open to all. The shortcut now holds
  only for a channel in the op's own space. When a check is moved later, re-read the shortcuts that
  assumed it ran first.
- **Scans need a unit smaller than a file.** The round-4 choke points sit in files other rules allow
  whole, so `access_choke_point.rs` now treats a `const` item like a function for its allow-lists
  (`REFERENCE_KEYS`, `EXCLUDED_CHANNELS`). Core's `model::REVISE_IMMUTABLE_FIELDS` lists
  `reply_to` and `forward_of_id` for another reason (create-only fields) and is allowed by name.
- **Fan-out cost.** `queue` builds a message's sender once (per variant) and picks per recipient;
  `process_due` still asks the same rule at delivery.

## ACCESS-1a review round 4 (2026-11-29)

- **One reach question for `read.` targets.** `read.` is not hold-eligible, so 2.3's hidden-or-unknown
  answer is the view-first text; but `foreign_space` named "another space" before any reach check, so
  a public message in a space the reader never joined was distinguishable from an unknown id. Read
  targets now ask one reach rule (audience, history, ancestry and root `view`) before the space
  mismatch.
- **The deletion reason needs proof.** `read_only` mapped a thread's absent parent row to "The
  message this thread belongs to was deleted", which told a space's owner the parent had existed. A
  raw row delete keeps no D-463 tombstone, so it is the never-arrived case and takes 2.3's permission
  text; only a hop that resolved through a purge tombstone keeps `chat_read_only`.
- **Notification payloads are decided at delivery.** `queue` copied the author's member names and
  the first member's avatar; `process_due` now rebuilds title, sender and chat from the same
  `shown_sender` rule at the delivery clock, so a withdrawn or restored share is honoured. The
  reference's `NotifyPayload` gained `sender_avatar`, and A.5's set comparison tracks each row from
  enqueue to delivery or cancellation rather than only rows still pending at a `Deliver`.
- **Classifiers in the op's own terms.** Every alternative judgement now takes the subject and mode
  the op was actually judged by (an owner subject at a Live mode could match a device-standing or
  restore answer), and D-453's entry requires the decision's exact condition (own op, a row G0
  accepts, refused at or after reach). Negative controls: a world whose account needs identity level
  2, and a preserved replay whose live answer is nobody's entry.
- **A managed field is not a reference.** `reply_to_id` is the SQL column the projector derives from
  `reply_to`; ingest's reference checks read it too, so an otherwise ordinary send carrying only that
  ignored field was refused for a hidden target and held for an unarrived one. `op::REFERENCE_KEYS`
  is now the one list (reference, `perms`, `visibility`, the harness).
- **The page is compared, not just rebuilt.** Reader family 2 compares `messages::channels` and
  `messages::list` with the reference's sets both ways (100-row page bound), family 1 requires the
  spaces the account holds a scope for, and two plants prove an extra private item and a missing
  visible one are caught. The space list's completeness is bounded by the account's own scope rows:
  the server's `refresh_guest` counts no thread or special channel while the reference's reach does.
- **Search's cutoff on an erased hop.** The tombstone now keeps its occurrence time (`ErasedRecord`,
  `PurgeFact`), so clearing the channel that held an erased public parent at or after it hides the
  descendant in the reference too, as the server's `search_view` already did.
- **One exclusion decision.** The fan-out shortcut and search's `ChatReader` both ask
  `identity_load::exclusion_on_chain` (search keeps its per-request set cache).

## ACCESS-1a review round 3 (2026-11-28)

- **Drift is matched by re-judging, never by heuristics.** Each `known_drift.json` entry is accepted
  only when the reference, re-run with just that entry's legacy rule put back (today's history floor,
  an unarrived/hidden reference passing or refused as today, today's gate order, today's own-row
  read), gives the server's exact answer. The loader also checks the cited decision's row and the
  §6.3 class it permits. Two reference bugs surfaced this way: `chats_for` lost a thread's parent
  chat behind an erased parent, and G3 skipped the item rule for live ancestors on a chain with an
  erased hop (D-463, §2.7).
- **Search and stage 4.** `search_view::CurrentView` asks `identity_load::ChatReader` only for a chat
  with a `chat_exclude:` row on its chain (one pref read per view, at most one load and resolve).
  Resolving every DM/internal chat took `search.rs`'s 50k first-screen test to 157-186 ms against
  its 150 ms budget.
- **Budget.** With the wider A.3/A.4 probes, the notification sets and tier B's full matrices, the
  default 40 cases take ~82 s in `--profile gate` and the 12 debug cases ~45-49 s on the shared
  machine (round 2: 54 s / 30 s). The count stays 40 (Astra: meets §6.2's floor).

## Web Locks in tests: the request's promise settles when the holder lets go (2026-11-29, D-469)

`navigator.locks.request(name, cb)` returns a promise that settles only once the lock is released
(the promise `cb` returned settles), or rejects with `AbortError` when another context steals the
lock. Since D-469 `SyncClient` relies on that: when the request that held the lock settles and the
tab did not let go itself (`letLockGo`), the lock was taken from it while it is open, and it steps
down (`lockGone`: stops syncing and writing the shared metadata, follows). A fake lock manager whose
`request` resolves at once makes every tab step down right after it got the lock. The fakes in
`web/src/lib/sync/*.test.ts` resolve the request only when its holder lets go;
`restore-takeover.test.ts` adds `steal()`. Also there: a real-core web test can give each tab its
own module instance (`vi.resetModules()` + `vi.doMock('./persist', ...)` + a fresh `import`), so
each tab's disk writes are its own, while the globals (sockets, channel, locks) stay shared.

## A fake IndexedDB for fencing tests (2026-11-29, ACCESS-core-deps r11)

`web/src/lib/sync/browser.test.kit.ts` runs the real `persist.ts` over a fake of the `idb` package
(`vi.doMock('idb', ...)`), shared by the tabs of one test browser. Three traps, all found the hard
way:
- **Commit on a real turn, not a fake timer.** IndexedDB commits a transaction once a turn of the
  event loop passes with no request left on it. With `vi.useFakeTimers()`, a fake that commits on
  `setTimeout` never commits under a plain `await tab.start()`; the kit captures the real
  `setImmediate` at import and commits on it, and `settle()` waits for real turns as well as fake
  timers.
- **Hold back a read as a slow page, a write as a slow commit.** Transactions run one after another
  in the order they were made (that order is what the fencing relies on). A held-back *read* that
  kept its transaction open would block every later write of every tab, which no browser does:
  a paused `loadHead` is the page awaiting, not a stuck transaction. So `gate` delivers a read's
  result late while its transaction completes, and keeps a held-back write's transaction open
  (later ones wait, as they would behind a slow commit).
- **Name the kit `*.test.kit.ts`.** Vitest runs `*.test.ts` only, and the source scans skip
  `.test.` files, so a helper with that name is neither a test suite nor scanned as app code.

## Android on the record-aware contract (D-488 phase 2C, 2026-12-05)

- **The UniFFI Kotlin bindings are generated and gitignored** (`android/core-bridge/src/main/kotlin/uniffi/`).
  A worktree keeps whatever was generated last: after the FFI gains methods, regenerate them
  (`pwsh scripts/build-android-core.ps1 -Debug`, or only its `uniffi-bindgen generate --library` step against
  the host `chorus_ffi.dll`) or Kotlin won't see them. The jniLibs `.so` files are stale the same way.
- **The JVM tests' org.json refuses a duplicate key** (Android's own keeps the last). The receipt fixture
  has one, so a host that parses a frame first and drops what it can't read would drop a valid page in
  tests and maybe not on a phone. The host's look at a frame is optional; the core decides.
- **Room can't open on the JVM here** (no Robolectric, no device). The migration and storage tests run on a
  real SQLite file made from `app/schemas/*.json` (`RoomFiles.kt`); a device check of the real open
  helper (old APK with data → new APK, and the downgrade refusal) is still worth doing before a deploy.

## D7: offsite backups and the S3 stand-in (2026-11-17)

*Parked in full by D-466 (2026-11-28): this branch makes local backups only, and the offsite
uploader and these notes live on `t3/offsite-parked` until after track E. The notes below are kept
for when it returns.*

*Superseded in part by D-425 (2026-11-22): there is no sidecar manifest, no server-side monthly
check and no `offsite-state.json` any more; see "D7 simplified" below. The provider notes, the tar
and the memory notes still hold.*

**What an S3-compatible provider may differ in** (the stand-in accepts all of these, so none of it
is exercised by a test; the first real upload is the first external check):

- **URL style.** MinIO, Ceph/RADOS and most self-hosted gateways want path style
  (`endpoint/bucket/key`, `offsite.path_style = true`); AWS and most cloud providers want
  virtual-host style (`bucket.endpoint/key`). A virtual-host endpoint needs a DNS name that
  resolves `bucket.host`, not a bare IP.
- **Payload hash.** Some S3-compatible gateways and proxies insist on `UNSIGNED-PAYLOAD` (or a
  special trailer) for a streamed body, and some reject it. This client hashes each part body and
  signs that hash, which AWS documents and every gateway seen accepts; a gateway that rejects a
  signed payload hash needs `UNSIGNED-PAYLOAD` in `sigv4`'s `Payload` (already implemented, not
  wired to the client).
- **Part size.** A real provider requires every part but the last to be at least 5 MiB; the
  stand-in does not care. `offsite.part_bytes` defaults to 8 MiB and config validation refuses a
  value below 5 MiB; the uploader also caps the part it holds at 8 MiB (`MAX_BUFFERED`), so a
  larger configured value is accepted but the object is written in 8 MiB parts (the health answer
  reports the effective size).
- **`ETag` quotes.** A part's ETag comes back quoted (`"…"`) and may not be a plain MD5 for
  multipart or SSE-KMS objects; the client passes it back verbatim in the completion body, which is
  what the protocol wants.
- **Clock.** SigV4 refuses a request whose `x-amz-date` is more than 15 minutes off; the server's
  clock must be NTP-synced.
- **Consistency.** A list right after an upload may not show it on some providers; the monthly
  check therefore never trusts the listing: it reads the object the *state file* recorded uploading,
  and an object this server did not upload is never reported as verified.

**The age header does not name the recipient.** An `age` X25519 stanza carries an ephemeral share,
not the recipient's public key, so the server cannot prove from the ciphertext alone that it was
encrypted *to* the configured recipient. The monthly check therefore verifies the age magic, the
`X25519` stanza tag, the manifest's recorded recipient, and the size and SHA-256 of the whole
object; only the owner's identity proves decryption. D-165's "a monthly job restores the newest
one into a scratch directory and checks it" is impossible with only the public half; the check
plus `chorus-server offsite restore` are the two halves that are possible (reported to the owner).

**Why a tar.** The set is `manifest.json`, `chorus.db` and the blobs the manifest lists, already
on disk. A ustar tar of exactly those files (blobs at their sharded `blobs/<aa>/<bb>/<hash>` path,
so `backup::restore` finds them under `<into>/blobs`) means a restore needs no Chorus build: `age
-d` and `tar -xf` on any machine. The tar is written and read by hand in `offsite/set.rs` (only
regular files, names under 100 bytes or split into the prefix field, no absolute or `..` names on
unpack), because the workspace has no tar crate and adding one for this was unnecessary.

**Memory.** Upload: producer thread tar → age → a one-slot `tokio::mpsc` of 64 KiB chunks; the
async side keeps one `part_bytes` buffer. Peak is one part plus one chunk (`Uploaded::max_buffered`
reports the observed maximum; the 200 MB test asserts it stays at or under the part size). On a
part boundary the buffer is handed over whole, so a chunk that straddles a boundary is the only
case that copies, and with 64 KiB chunks and a part size that is a multiple of 64 KiB that case
does not arise. Restore streams the download into a temporary file beside the destination (the
owner's PC has the space; the server never restores), hashing as it goes, then decrypts and unpacks;
the temporary file is always removed.

**`db::backup_to` and the nightly job.** The offsite step runs after `backup::create` returns, not
inside it: the set must be finished and closed, and the upload must not hold the database writer or
the async worker. `backup::start_nightly` returns the snapshot path from its blocking task and only
then awaits `offsite::run_nightly`.

**The trap the 200 MB test found: `sha256_hex(&hasher.finalize())` hashes the digest again.**
`sha256_hex` takes bytes and returns hex(SHA-256(bytes)); passing it a finished digest computes the
hash of the hash, which is self-consistent between the producer and the manifest but never equal to
the object's SHA-256. `s3::hex` now formats a digest and `sha256_hex` is defined in terms of it, so
`hex(&hasher.finalize())` is the one correct form, and the invariant in `upload` (the bytes sent
must have the producer's length and hash) catches a dropped or duplicated chunk before completion.
The small tests hid this because they compared two double hashes; the large one compared against
the stand-in's own single hash of the stored object. Python's `hashlib` and `Get-FileHash` are what
settled which side was wrong.

**Traps the N4 reviews found, written down so they are not repeated.**

- **S3 completes a multipart upload with `200 OK` before the object is assembled.** The body can be
  `<Error>` even though the status is 2xx; a client that trusts the status marks a backup successful
  when nothing was committed. The client now reads the completion body, treats `InternalError`,
  `SlowDown` and `ServiceUnavailable` as retryable and anything else as terminal, and aborts the
  upload on failure; the `.json` manifest is written first so a half-finished object can never be
  "newest".
- **A stand-in that reads `HeaderMap::get` hides a duplicate header.** The client once sent
  `content-type` twice (from the signed headers and appended again), which real S3 either joins into
  a different canonical value or refuses, while `get` saw only the first. The stand-in now reads
  every value of each signed header and refuses a duplicate; the client sends what it signed, once.
- **On Windows, `Path::join` with an archive member escapes the directory.** `..\victim`,
  `C:\victim`, `C:relative` or `\\server\share\victim` passed the old `/`-only checks and
  `File::create` truncated the victim. Only the exact names the writer produces are unpacked now,
  checked as whole strings before a path is built, and restore unpacks into a staging directory it
  created and renames it to the target only when every check passed.
- **A counting global allocator cannot be used here.** The workspace sets `unsafe_code = "forbid"`,
  so the memory tests run each measured upload in a process of its own and sample *that* process's
  working set from `Get-Process` between two markers: the child writes an upload-start marker just
  before `offsite::upload`, then a done marker when it returns and waits for the sampler to write a
  stopped marker, so fixture setup and the post-upload hash/decrypt checks are never charged to the
  upload. With an 8 MiB part the 200 MB upload reads 39.1 MiB, including the in-process stand-in's
  request body; 100,000 blobs read about 50 MiB (repeated runs 49.7-50.4 MiB) and allow 70 MiB.
  Measuring the shared test binary instead made the bound depend on test order (the 144 MB
  round-trip test leaves allocator pages behind), and a sampler that does not stay for the whole
  upload undercounts. A measurement that returns no number fails the test on Windows; on a platform
  with no sampler the assertion is skipped explicitly, never passed on 0.
- **A virtual-host list signs the bucket host but must also address it.** With `path_style = false`
  the listing request went to the endpoint host while the signature named `bucket.endpoint`; the
  client now builds the wire target from `signed.path` and sends the signed `Host` in both styles.
- **Windows metadata-only handles do not pin directories.** Restore opens the canonical ancestors
  with directory-list access and omits delete sharing. It checks the immediate parent's ACL for
  delete-child grants that could override the scratch directory's own ACL. The key and staged tree
  get protected ACLs from the native creation calls. An NTFS alternate stream would use the ACL of
  its existing file, so it is refused as a key destination. Cleanup uses the native volume/file
  identity, which is independent of timestamps.

## D7 simplified: one object, a receipt, the ordinary restore (D-425, 2026-11-22)

**Shape.** Offsite is now the local snapshot as one `age` tar object per upload attempt, a receipt
(key, bytes, SHA-256) in `server_meta`, and an owner-side fetch that verifies the receipt before
decrypting and then calls `backup::restore` or `backup::check_restorable`. The owner-private
staging (`Scratch`, `EntryId`, `create_private_*`, the Windows ACL helpers) moved from
`offsite::nightly` into `private_fs`, shared by both paths, so the local backup no longer depends
on offsite code.

**Traps found on the way, written down so they are not repeated.**

- **SQLite URI authorities.** This bundled SQLite is built without `SQLITE_ALLOW_URI_AUTHORITY`, so
  `file://server/share/x` is refused ("invalid uri authority") and `file://localhost/share/x` is
  accepted but names `/share/x` on the *current drive*. A UNC share must be an empty authority with
  the share as the path: `file:////server/share/x` (Windows opens `//server/share` as UNC). The
  Windows test opens `\\localhost\<drive>$\...` when the admin share is reachable.
- **ATTACH by a lossy path silently makes a new file.** `ATTACH DATABASE ?1` with
  `to_string_lossy()` under a non-UTF-8 parent names a different path, which SQLite creates empty;
  the rebuild check then compared against nothing. Attach a `file:` URI built from the native bytes,
  `mode=ro` but not `immutable` (the staged copy's WAL must stay visible).
- **`synchronous = NORMAL` in WAL mode can lose the last commit on power loss.** The receipt write
  opens its own connection with `PRAGMA synchronous = FULL`, so a night counts as a success only
  once its receipt is durable.
- **Directory fsync.** Unix needs the parent directory synced after a rename or create for the entry
  to survive power loss; the standard library cannot open a directory on Windows for flushing, and
  NTFS journals directory changes, so `private_fs::sync_dir` is a no-op there.
- **Rotation and aliases.** `Path::is_dir` follows symlinks and junctions, and canonicalizing an
  alias before `remove_dir_all` deletes the directory it points at. Snapshots are now plain
  directories only (`symlink_metadata`, and on Windows the reparse-point attribute as well, since a
  junction is a reparse point too).
- **Health and corrupt manifests.** Summing blob sizes with `sum()` panics on overflow in debug
  builds, i.e. one corrupt manifest took the whole admin health handler down; use checked addition
  and skip that snapshot.
- **What a receipt proves.** Anyone with the public recipient can make a well-formed backup, so
  decryption proves nothing about origin. The receipt, obtained from the server rather than from
  storage, is what binds a restore to this server's upload; without one (the server is gone and no
  receipt was kept) the only check left is the owner comparing `sha256sum` by hand.

## D7 H1 re-review: the web tests need a fresh `web/src/lib/core/pkg` (2026-11-27)

Since D-541, `scripts/verify.py` rebuilds the bindings before web checks. For standalone npm
tests run `npm ci` in `web/` and `node web/build-core.mjs` from the root first. Stale bindings once
made ten validation fixtures fail with “expected to throw” even though Rust passed.

**Binaryen trap (D-541).** Keep the explicit feature flags in the shared build. The stripped
baseline lacks `target_features`, so Binaryen rejects `memory.copy` without them. Never use
`--all-features` (compact imports failed in Node 26.12.1). Retaining names changes imports and
exports, so keep the matching JS glue. Measure gzip-9 on the shipped file. Smaller raw wasm
can compress worse (`-Oz` alone added 91,013 bytes gzipped on 0fdbf7d5).

## Sealing cost (E1f, 2026-11-16)

Measured by hand on the owner's PC (Ryzen 5 5600X, Windows 11), six times-tabulated runs with the
gate lock free and no `rustc` running. Code: `chorus-core` at the E1f commit and
`web/src/lib/seal/` at the same commit; the class table (which field is sealed, E1d) is not merged
here, so a payload is sealed directly at `text` with the associated data §3.3 gives a message's
text. The full table, the raw logs and the per-run notes are in
`F:\DunBuild\revisit-scratch\laneB-e1f-measurements.md`.

Reproduce (both print 5 000 envelopes from the same fixed xorshift32 sequence, so the byte totals
must agree between the languages):

```
. F:\DunBuild\chorus-env-revisit-b.ps1
cargo test -p chorus-core --features seal --profile gate --test seal_cost -- --ignored --nocapture --test-threads=1

cd web; $env:SEAL_COST='1'
npx vitest run src/lib/seal/cost.bench.test.ts --disableConsoleIntercept
```

`--test-threads=1` because the two `#[ignore]`d tests in one binary otherwise run at once and
measure each other wrong; `--disableConsoleIntercept` because vitest otherwise swallows the
`console.log` of a passing test, so the run printed no numbers at all.

1. **Reconnect with 5 000 queued ops ≤ 10 s: comfortable on native.** 17–20 ms to seal all 5 000
   and 41–47 ms to open them with a small key ring, still under 0.5 s with a ring of 100. Sealing
   is nowhere near this budget on Android.
2. **The same budget on the web is tight to over.** 0.88–0.95 s to open 5 000 with a ring of 1,
   but 11.6–12.4 s with a ring of 100: 200 of an open's 204 `crypto.subtle` calls at that size were
   kid derivations, one HKDF per held key per open. Precomputed kid → key, and `CryptoKey` handles
   (E1g), are what makes this comfortable; without them a large ring breaks the budget on any
   client.
3. **"A short message's op is about 2× on the wire" is over, and it is the base64 that does it.**
   A `k` envelope is 1.78× the plain payload but **2.28×** the deflated plaintext that sync frames
   carry; a `w` envelope for 3 audiences is 3.70×. If 2× is a budget, the envelope's base64url
   (or binary in the frame) is the first thing to change.
4. **Files: 1.02–1.03× the file size on the wire, and fast; memory is the cost.** A 50 MB file
   seals in ~0.2 s and opens in ~0.17–0.24 s (≈220–320 MB/s of AES-GCM), but peaks at ~2.6× the
   file size above baseline, so a phone sealing photos this way wants the chunked path rather than
   the whole-file one.
5. **Sizes look comfortable except the web's opening-JS headroom.** The Android `.so` is 2.64–3.28
   MiB per ABI (the ciphers' share of it is not separable without a second checkout, so §10's
   150–250 KB estimate stays untested), the wasm is 340 KB gz of its 500 KB budget, and the opening
   JS is **294 KB gz of its 300 KB budget with 6 KB left** while the seal module that must live in
   it gzips to 11.8 KB before minification. That budget is likely to fail in E2 unless the opening
   script imports less.

One caveat on the numbers: **the web numbers for a large key ring were taken before the handle API
(E1g).** It removed the per-open key-id derivation, which is what made a ring of 100 take 11.6–12.4 s
and 204 `crypto.subtle` calls an open, so those rows (open with a ring of 10 and 100, `k` and `w`)
must be measured again with `cost.bench.test.ts` as it stands now; the other web rows and every
native and byte row are unaffected.

### 2026-11-18: runtime handle purposes

TypeScript readonly does not prevent JavaScript mutation. Seal handles now freeze
the public object and retain purpose beside the CryptoKey in the private WeakMap.
Crypto dispatch and keyring persistence validate the private purpose. Regression
covers Reflect.set, defineProperty, wrong-purpose encryption and persistence.


### 2026-11-18 (later): b2 second F1 re-review

Hydrogen re-reviewed `06186fe4..15880253` read-only: **MERGE**, F1-R1 closed, all seven F1 items
pass; five non-blocking findings (handle minting through the exposed constructor; the worker's
`aesKey` lacks `instanceof CryptoKey`; device records are validated twice and fields read twice;
two stale comments; two test gaps). The saved notes are
`F:\DunBuild\revisit-scratch\reviews\b2-f1-rereview2-hydrogen.md`.

The constructor finding is fixed here (wip): `Handle` takes a module-private symbol token and its
prototype is frozen, so `new (handle.constructor)('seal', key)` throws; `crypto.test.ts` proves it
and fails on the pre-fix code. The other four findings remain; they are web-only edits.

**Blocker:** a changed-base gate now covers 198 files (the base branch moved) and runs
rust+wasm+android; the Android stage crashed twice with "Gradle daemon disappeared", and that run
brought F: from 3.26 GiB free to 0.06 GiB. Builds, gates and reviewer sessions are stopped until
F: is back above the 8 GiB rule; no other lane's process or artifact was touched (only stale
`F:\DunBuild\tmp\chorus-catchup-writes-*` test temp and one idle antigravity run folder were
removed). Next: gate this commit alone, fix the remaining four findings with regression tests,
gate, then commission a focused re-review.


### 2026-11-19: b2 F2 fixes, and the gate base they were verified against

`5791f245` (the constructor fix) is gated: the follow-up gate uses the **immutable base
`15880253`**, not `HEAD` (which would omit a committed WIP) and not the moving
`t3/decisions-revisit-rearchitecture` ref (which selected 198 unrelated files and ran
rust+wasm+android).

The other four findings from `reviews/b2-f1-rereview2-hydrogen.md` are fixed in the same round:

- **F2-2:** the worker's `aesKey` requires a real `CryptoKey` (`bad_key`), so a lookalike object or
  a page-side opaque handle is refused before any crypto instead of reaching WebCrypto
  (`open_failed`) or being reported as `bad_length`. Regression in `sw.test.ts`; it fails on the
  pre-fix code.
- **F2-3:** `storedFromRecord`, `deviceRecords` and `halvesBelong` read each record field exactly
  once, so a getter cannot hand one value to the checks and another to the record; the IndexedDB
  backend is a store again (a device record is validated once, in `openKeyring`). Two regressions in
  `keyring.test.ts` (both fail before).
- **F2-4:** the persistence comments in `sw.ts` and `index.ts` say what the code does: the keyring
  keeps each half's key beside its purpose and rebuilds the handle on read; a handle is never stored.
- **F2-5:** `sources.test.ts` fails if any file outside `lib/seal/` imports `seal/handles` or
  `seal/raw`, and `keyring.test.ts` refuses a one-usage handle on `putKey`.

Second-family sign-off is still pending, and the branch has no JVM seal coverage (no seal surface in
`chorus-ffi` here; lane-e runs that suite after its binding rebuild).


### 2026-11-19 (later): round 3 residual findings

Hydrogen's focused review of `15880253..da096e21` returned MERGE with three non-blocking findings,
all fixed here:

- **test gap, `sources.test.ts`:** the walk now skips the exact `lib/seal` directory (not any name
  ending in `seal`, so a future `unseal/` cannot hide), recognises an internal import written with an
  explicit extension (`seal/handles.ts`, `seal/raw.js`), and fails if it scanned nothing. A pattern
  test pins the cases, including that `web/src/lib/handles.ts` (the app's own UI module) is not one.
- **`sw.ts` `openK`:** passes `key?.seal`, so the exported function gives `bad_key` for a missing key
  instead of throwing a TypeError on `key.seal` (the regression fails on `da096e21`).
- **`keyring-read.ts`:** `storedKey` and `isHalf` read every field once, so the getter-swap class is
  closed at the store's boundary too (`indexedDbBackend().putKey` calls `storedKey` directly); the
  regression fails on `da096e21`.


### 2026-11-19 (later still): round 4 residual findings

Hydrogen's narrow review of `da096e21..5058b379` returned NOT MERGE with three minor findings, all
fixed:

- **`sources.test.ts` on Windows:** the walk built child paths with `'/'` while the skip target came
  from a `'\\'`-resolved path, so the exact seal directory was never skipped and only the test's
  current imports (`./handles`) hid it. The walk now uses `node:path`'s `join`/`resolve` throughout,
  and asserts the seal directory was never visited (the assertion fails on the old mixed
  separators).
- **`storedKey` halves:** `asHalf` rebuilds each half as a fresh `{ purpose, key }` from the values
  it checked, so an extra field or a `key` getter cannot ride into the record or be read again by the
  store (`indexedDbBackend().putKey`); the regression fails on `5058b379`.
- **Worker arguments:** `open`/`openW` answer `no_key` for a nullish key list or nullish entries, and
  `unwrap` answers `bad_length` for a wrap that is not bytes, instead of throwing a TypeError; the
  regressions fail on `5058b379`.


### 2026-11-19 (final): round 5 clean

Hydrogen's narrow review of `5058b379..f6a7a5b5` returned **MERGE with no findings in the delta**: the
three round-4 fixes PASS and the F2/F1 spot-check is clean (condensed in the scratch at
`reviews/b2-f1-rereview5-hydrogen.md`). Two informational, pre-existing shape-trust notes in `sw.ts`
are accepted as limits: `buildAd` expects an `SwAdInput`, and the worker's `ad`/`context` bytes always
come from `buildAd`/`concat`; a future untrusted caller should guard them with `SwError`.

Review chain: F1 range `06186fe4..15880253` MERGE (5 findings) → `15880253..da096e21` MERGE (3
findings) → `da096e21..5058b379` NOT MERGE (3 findings) → `5058b379..f6a7a5b5` MERGE, no findings.
Every fix landed with a regression that fails on the previous tip, and every commit since `15880253`
is gate-verified against that immutable base (web stages: the delta is web-only).


### 2026-11-20: the second-family review's blockers (B1-B5)

The independent review of `0b60ccc2` (`reviews/b2-final-sol62.md` in the revisit scratch)
found five blocking issues; each was checked against the code, given a regression that fails on
`0b60ccc2`, and fixed in its own commit:

- **B1, a `SealKey` assembled from two secrets:** a handle proves its purpose, not its secret, so
  `{ ...a, seal: b.seal }` passed every per-half check and sealed under B's key an envelope labelled
  A. A held key is now one frozen `{ kid, seal, wrap }` registered when it is issued (`importSecret`,
  or the keyring's reader from a validated stored record: stored halves are trusted local data,
  §4.10); `seal`, `sealMulti`, `open`, `wrap`, `unwrap` and `unwrapSecret` take only an issued key
  (`bad_key`) and the keyring's `putKey` only an issued key (`bad_input`). Regressions:
  `handles.test.ts` and `keyring.test.ts`, "(B1)".
- **B2, device bytes changed during the check:** `deviceRecords` kept references to the caller's
  three public byte arrays across the asynchronous ECDH and signature proofs, so a caller could
  change the SPKI after WebCrypto imported it and the store received bytes that were never proved.
  It now copies the three arrays before anything awaits and checks, stores and returns only the
  copies (reads go through the same function). Regression: `keyring.test.ts`, "(B2)".
- **B3, numbers the wasm binding changed:** a `u32` parameter takes a JS number modulo 2^32 and
  truncates a fraction, so `sealFilePlan(2 ** 32, …)` planned an empty file and `sealIsPaddedLen(2 **
  32)` answered for 0; `JSON.stringify` turned a bound -0 into 0 and NaN, an infinity or a hole into
  `null`. `layout.ts` now checks before the call: a file length that is not a `u32` is `bad_size`
  (as `filePlan` and `file::plan`), an epoch or a Shamir count `bad_input`, a padding length past
  2^32 uses `./pad`'s copy of core's arithmetic (so the predicate answers for 2^32, the padding of
  2^32 - 1 bytes), and the AD input is checked as the worker's `buildAd` checks it. Regressions:
  `seal.test.ts`, "(B3)".
- **B5, the worker's `openK` ignored the key id:** the exported helper opened a `k` envelope with
  whatever key it was handed, so an envelope relabelled to another id still opened under the key
  that sealed it, where `open`, the page and core answer `no_key`. `openK` now requires the key's id
  to be the envelope's (`no_key`; a missing key stays `bad_key`). Regression: `sw.test.ts`, "(B5)".
- **B4, plaintext the web opened and core refuses:** both web readers stripped a leading BOM
  (`TextDecoder`'s default) and accepted what `JSON.parse` accepts, so `EF BB BF null`, a string or
  member name escaping a lone surrogate, and `1e400` (an infinity) opened on the web and were
  `bad_input` in core (`serde_json`). The decoders now keep the BOM (`ignoreBOM: true`, as
  `String::from_utf8` does), and the page's `checkOpened` and the worker's copy refuse lone
  surrogates in strings and member names and non-finite numbers, beside the depth rule. Five shared
  `seal_open` vectors pin it on Rust, the page and the worker (`envelope_open_bom`,
  `_lone_surrogate`, `_lone_surrogate_name`, `_number_overflow`, and the `_surrogate_pair` control);
  the first four fail on the web before the fix.
- **`MAX_DEPTH` comments:** every comment on this branch already says 126; the remaining mentions of
  128 are `serde_json`'s own container limit, which is correct. The stale 128 comments the handoff
  names are in b3's `op.rs`/`NOTES.md`, not on this branch.
- **B4 gate is still open (committed `wip:`):** the change adds `fixtures/`, so its gate runs every
  stage. Run 1 failed only on `chorus-server`'s `sparse_current_view_50k_first_screen_stays_within_budget`
  (152.9 ms against 150 ms). Run 2, that test alone, also failed, but it overlapped another lane's
  gate. No file under `crates/` changed since `15880253`, so the test is unrelated to this change.
  Before it, `cargo test -p chorus-core --features seal --test fixtures` passed with the new vectors,
  and the web seal suite and `npm run check` are clean. Next: run the full gate once more while the
  machine is quiet, then drop the `wip:`.


### 2026-11-21: b2 F2 encryption review fixes

The page and service-worker readers share the plaintext parser. Rust checks the syntax of every
source member before duplicate names collapse, with a 127-container source limit. The 126-container
sealed-value limit applies to the surviving object. Rust's default serde_json number parser rounds
its integer significand before scaling, so JavaScript's Number conversion can overflow where Rust
is finite, and vice versa. Shared vectors exercise both directions, overwritten strings and
numbers, and the two source nesting boundaries.

WebCrypto captures BufferSource arguments when a native operation starts. Any argument the module
needs for a later operation or for serialization must be captured before yielding. The page and
worker clear their temporary byte buffers when finished, including when a crypto operation rejects.
The worker accepts only frozen tuples issued by the validated IndexedDB reader or its fixture
importer. The keyring still treats IndexedDB as trusted local storage.

During this round a cached Cargo fixture executable reported three old nested-number failures
against the current fixture files. Updating the source file timestamp forced a rebuild without a
source change, and the complete Rust fixture runner passed.

### 2026-11-21: b2 F3 encryption review fixes

- **A byte argument is a `Uint8Array`, nothing else (F3-A1, F3-O1).** `new Uint8Array(x)` is not a
  copy for every `x`: over an `ArrayBuffer` it is a *view* of the caller's storage, so a cleanup
  that zeroes "its copy" erased the caller's secret; over a number it is that many zero bytes, and
  over `undefined` it is empty (an ECIES wrap of no secret at all). `bytes.copy`, `lp`, `lp32` and
  `concat` now read the intrinsic `%TypedArray%` tag and length and refuse anything else with
  `bad_input` (the worker with its own `SwError`), as core refuses a byte argument that is not
  base64url text. WebCrypto also reads an absent `additionalData` as empty, so the worker checks the
  AD and a wrap context before any decrypt.
- **Opened numbers are serde_json's doubles, not the nearest ones (F3-A2).** The opener in core
  accepts any JSON number a writer sealed, and serde_json 1.0.151 without `float_roundtrip` (nothing
  in the workspace enables it) is not correctly rounded: it rounds a u64 significand to a double and
  then multiplies or divides once by the nearest double to 10^|e| (repeatedly by 1e308 past the
  table). `1.0000000000000003` opens as `1.0000000000000004` in Rust, where `Number()` gives
  `…02`. `opened-json.ts`'s `serdeNumber` is a step-by-step copy of `de.rs`; every number token
  that is not an integer of at most 19 digits goes through it, and the source is rewritten where it
  differs from `JSON.parse`. Six `envelope_open_number_*` vectors (significand, scaled exponent,
  negative exponent, past-u64 integer, subnormal past the table, smallest normal) pin it on Rust,
  the page and the worker; their `expect` is written in ryu's float form so the Rust runner compares
  a float with a float. If serde_json is bumped or `float_roundtrip` is enabled, re-derive
  `serdeNumber` and these vectors.
- **A JSON array is its own indexed data (F3-A4).** `for…of` reads an array through
  `Symbol.iterator`, which an own property or a patched prototype can point at other values, while
  `JSON.stringify` (and so the wasm check and core) reads the indexed elements. The page, the worker
  and the wasm wrapper now read the wrap list and each pair through `elements.ts`'s
  `jsonElements`: own data elements, each read once, a hole or an accessor refused.
- **A lone surrogate is refused on the page as in the worker and core (F3-O2).** `TextEncoder`
  and wasm-bindgen's string passing both write U+FFFD for an unpaired surrogate, so a wrap `what`
  of `'\uD800'` collided with `'�'` on the page while the worker refused it. The page's `lpText`
  and every string argument of the layout wrappers now refuse a non-string or a lone surrogate with
  `bad_input` before anything awaits. An envelope read as a parsed value is where the web and core
  can still part: serde refuses a lone surrogate anywhere in that text before any field is read, so
  both envelope parsers walk the whole value first (`boundary.ts`'s `wellFormedDeep`) and answer
  `bad_input` before the version, a length or an alphabet — as far as the parsed value still shows
  the text, which is not every place core looks (laneB F6; vectors `f6_envelope_*_lone_surrogate`;
  what a duplicate member hides is the F7 entry below).
- **Core had two judges of a bound value, and the one plan used judged nothing (laneB F6).**
  `seal::ad::bound_text` refuses what §3.4 forbids a writer to bind (-0, a fraction, an exponent,
  a larger integer, an object, a boolean, a list holding anything but strings), but `classes.rs` had
  its own private `bound_text` that only wrote `canonical(value)`, and plan, open and `seal_bound`
  all went through it (`check` builds no bound value at all: it judges what is already sealed, so it
  reached neither judge): an `attachment.create` with `size: -0` planned and bound the
  text `-0.0`, which a JavaScript reader re-serialising the op writes as `0` (an unopenable value).
  `classes.rs` now asks `ad::bound_text`. A -0 at a plain path is still never judged (Rust plans it),
  and the web's whole-op wrappers hand it to core as `-0` (`boundary.ts`'s `opText`). Vectors
  `f6_op_plan_bound_negative_zero` (refused) and `f6_op_plan_plain_negative_zero` (planned).

### 2026-11-23: F7 — the envelope's own text, and what a parsed value cannot show

An envelope read as a **parsed value** cannot see what core's `serde_json::from_str` refuses in the
envelope's *text*, and F6's `wellFormedDeep` (which walks the value) is not a substitute for it:

- a duplicated member: core reads the first, `JSON.parse` keeps the last, so the overwritten one can
  hold a lone surrogate the walk never sees — a value the web **accepted** where core refuses;
- a number outside a double's range: `1e400` arrives as `Infinity`, so `$s` is not an integer
  (`bad_envelope`) where core refuses the token (`bad_input`);
- nesting past serde's own limit: 128 containers, because serde counts the outermost value as a
  level; `{"$s":2,"x":[[…]]}` was `newer_version` where core answers `bad_input`. That limit is one
  container below a sealed plaintext's 128 (§3.4), which core counts on the source itself
  (`envelope::parse_bounded`) rather than through serde.

`opened-json.ts`'s source scan is now `serdeJson(source, containers)`; `parseOpenedJson` is the
plaintext form (`MAX_DEPTH` 128, §3.4) and the envelope text form passes the new `SERDE_DEPTH`
(127). The page's `parseEnvelopeText`/`checkEnvelopeText` and the worker's copies read the text
through that scan and then run the **same judge** as the parsed forms (`parseEnvelope`): one judge,
two doorways. The fixture adapters hand the vector's text — never its parsed value — to the text
forms, so `seal_envelope_check` now pins the web against core's codes. Vectors
`f7_envelope_duplicate_lone_surrogate`, `f7_envelope_version_overflow`,
`f7_envelope_unknown_member_too_deep`, and `f7_envelope_unknown_member_depth_limit` as the control;
six web failures before the fix (three per implementation: accepted, `bad_envelope`,
`newer_version`).

The parsed readers also read an envelope twice: `plainObject` walked the live value and then copied
it, so a Proxy that answers differently on a second read could show the walk a well-formed nonce and
the copy a lone surrogate, and the field answered a length or alphabet code instead of `bad_input`.
The walk is now of the copy itself: each member's name is checked as it is copied, `plainObject` deep-copies
nested arrays once via `elements.ts`'s `jsonArrayCopy` so every wrap pair and list element is read
once, and `jsonArrayCopy` bails out at the first hole or accessor in O(own keys) without stepping
through sparse holes; the regressions are a Proxy whose `getOwnPropertyDescriptor` lies from its
second read and sparse-array wrap inputs (`envelope.test.ts`).

What the text forms do not close (E1d's job): every reader that takes an envelope **already parsed**
still cannot see those three cases, because the text is gone by the time it is called —
`parseEnvelope`/`snapshotEnvelope`/`checkEnvelope`/`open`, `layout.sealEnvelopeCheck` (the wasm
binding re-parses a snapshot), `raw.open`, and the worker's `parseEnvelope`/`openK`/`openW`/`open`/
`swFixtureApi.open`. `checkEnvelopeText` (exported by `index.ts`) is the only web check that answers
as core does today; at E1d the op opener reads the op's text and hands each envelope's source to it.
F6's claim is narrowed accordingly: a lone surrogate is refused anywhere **the text keeps** — every
member and value a duplicate did not overwrite.

### 2026-11-22: b2 and b3 integrated into lane E; one nesting limit again

Lane E now carries b2 (`t3/e1-seal-fixes` to `3241a107`) and b3 (`t3/seal-payload-classes` to
`f4bf188c`), cherry-picked with `-x`; each conflict resolution is its own `integrate:` commit that
says which side's fix it kept (usually both).

**The nesting limit is 128 containers, counted on the source.** b2 had lowered `MAX_DEPTH` to 126
because serde_json's own recursion limit (128) refused `{"value": …}` around a deeper value before
the check could answer, and its web reader copied serde's budget (127 source containers, 126 for the
surviving value). b3 then gave core its own bounded reader (`envelope::parse_bounded`, serde's
`unbounded_depth` feature with the limit disabled after counting), so serde no longer decides, and
ENCRYPTION §3.4 and D-305 both say 128. Every reader now counts the plaintext's source brackets,
overwritten duplicate members included, and refuses the 129th container: core (`parse_bounded`,
`check_depth`, `canonical_value`) and the page and worker (`opened-json.ts`). The shared vectors are
`envelope_{seal,open}_depth_{limit,over}` (128 and 129) and `envelope_open_duplicate_depth_*` (128
and 129 source containers). The Rust fixture runner reads vector files without serde's limit, since
a 128-deep answer sits one container deeper in its file.

### 2026-11-28: fix round 4 - what "already sealed" means to a writer

- **Plan and finish share one rule for what still needs sealing (F1).** A value at a sealed path that
  parses as a well-formed envelope of a version this build reads is already sealed: `plan` gives it
  no slot, so a retry plans the empty list, and `finish` accepts the empty list and gives the op back
  unchanged. Before this, plan exempted such a value from the §3.6 file-key rule but still returned
  the envelope's canonical JSON as a slot's plaintext, so a caller that sealed it produced an
  envelope inside an envelope that every reader refuses at a file-key path. A value whose `$s` is a
  version this build cannot read is **content** on the write side: a caller's own JSON may be any
  object, so the writer seals what it is given and leaves "needs a newer Chorus" to the reader
  (`open_plan`'s `newer` list). Do not widen `needs_sealing` to newer versions: every payload value
  then becomes unsealed by shape, and `check` reports `newer_version` for an op plan accepted (the
  props generator found exactly that).
- **A bound number's spelling only survives in text (F2).** `ad::bound_token` (Rust) and
  `boundTextOf` (worker) judge a bound value from the wire's own token, so `12e0`, `12.0`, `-0` and
  `9007199254740992` are refused before anything normalises them. `api::seal_ad` takes `boundJson`
  (tokens) beside `bound` (parsed values), never both; the page's split `sealOpOpenPlan` takes the
  op's text only; the worker's `buildAd` reads tokens only and `buildAdFromValues` is the separate
  local builder. Vectors `ad_bound_tokens` (same AD bytes as `ad_attachment_file_key`) and
  `ad_bound_token_{exponent,fraction,negative_zero,big_int}`.
- **Default features must build every core test target (F3).** `cargo test -p chorus-core` with no
  flags is the check the gate runs for the default feature set; a seal-only test file without
  `#![cfg(feature = "seal")]` (or a feature-gated fixture dispatch arm for a keyless API) fails the
  whole run to compile. The keyless refill (`seal_op_open_finish`) exists without the feature and its
  vectors run there.
- **A stale slot or refill list costs one pass (F4).** `finish`/`open_finish` compare their sorted
  list with the payload's with `same_paths`, not with a `contains` scan per path, and answer one
  `slots do not match the sealed paths` error; the API discarded the missing/extra detail anyway.

### 2026-11-28: fix round 5 - one read of a record, for the writer and the reader

- **The writer reads a record exactly as its reader does, once (`seal::op` `Held` + `review`).** Every
  present sealed path is read as plaintext, a readable v1 envelope (its rule's form and a padded
  ciphertext), a later version, or something that looks sealed and is not readable. `plan` and
  `finish` require the writer's acceptance of it — no slot for an envelope, a refusal for a card that
  carries a wrap list, a refusal for anything the reader would refuse — and the AD budget is measured
  over every field that will carry an envelope, including the already-sealed ones. Rounds 2-4 each
  fixed one path (a file-key slot, a retry, a partly sealed message) that the writer produced and its
  own reader refused; the state read is what stops the next one.
- **A field of a later version refuses the retry; it is not content.** Round 4's note said a newer
  value is content on the write side. Round 5's review showed the consequence: `{"$s":2}` was sealed
  as an object, so opening the v1 envelope delivered the object and the marker was gone (§3.1 says
  the marker wins "whatever else the envelope holds"). The writer now refuses the record, which also
  keeps the property "plan accepted ⇒ `check` passes" true; the generator in `seal_op_props` found
  the other branch immediately when the field was preserved instead.
- **`finish` re-reads its own output, but cannot re-measure the AD.** `finish(kind, payload, slots)`
  has no op coordinates, account or creating op, so it checks the states of the finished payload
  (envelope form, padded size, nothing left plaintext) and leaves the budget to `plan`. That is sound
  because finishing replaces values only at sealed paths and §3.3 binds no sealed value: the bound
  data, and its measured length, are the ones plan accepted. A caller that finishes without planning
  can still hand over a record over the cap; do not grow `finish` a second budget, give it the op
  parts if that ever matters.
- **A padded-size check belongs to the reader's state.** `Held` refuses a ciphertext whose
  `c - 16` is no Padmé size as `bad_size`, so `open_plan` answers it before the cipher would fail
  `bad_padding`, and `check` still says `bad_size` (§8.2). The keyless tests in `open_tests` build
  their envelopes through `pad::padded_len` for the same reason.
- **Blessing fixtures rewrites all of them.** `CHORUS_FIXTURES_BLESS=1` re-serialises every case
  through `serde_json`'s sorted map, so 173 existing files picked up key-order diffs that had nothing
  to do with the change. Bless only what you added (or restore the rest with
  `git checkout-index -f -- <paths>`), and read the new `expect` before committing it.
- **The gate lock can look like a hung test run.** `chorus-env-revisit-b.ps1` waits up to 12 minutes
  while `F:\DunBuild\revisit-scratch\gate.lock` is fresh, and a gate process that dies mid-build
  leaves the lock behind. Before debugging a `cargo`/`vitest` command that "hangs", check that file
  and whether its pid is still alive.
- **The worker's local AD builder takes one form.** `buildAdFromValues` now refuses a non-null
  `boundJson` as `buildAd` refuses `bound`: both forms present used to mean one was silently
  dropped, and a token table alone meant an AD with no bindings.
- **A bound token takes its range from `bound_text`.** Only the spelling (no fraction, exponent,
  leading zero, negative zero) is the wire's; the parsed value goes through the one bound-value judge,
  so the canonical range has one answer for both forms.
- **The sources guard looks for judgement, not a read.** A file-key member read is a rule copy only
  where the value's length (or a comparison with 32) is judged; a forwarded read is not, and a
  destructured alias or an assignment from the read is followed to its check. Keep every pattern
  bounded: one unbounded `{...}` window still ran over every production source and took minutes.

### 2026-11-29: fix round 6 - the writer returns only what every reader accepts, by construction

- **One acceptance function and one limits function (`seal::op::accept`, `seal::op::limits`).**
  Round 5 shared the per-field state read but still composed acceptance five times, and the limits
  lived in three places, so the payload cap and the per-value `lp` limit were each missed by a writer
  exit. Every writer exit and every reader now calls `accept`, whose `Reader` table is the only
  place a state becomes an answer, and `limits` is the only place a limit is applied: the 256 KiB
  payload cap (`op::MAX_PAYLOAD_BYTES`), the per-value `lp` limit and the 65 535 bound pairs
  (`ad::ad_len`, which `ad::ad` asks before building), and the 8 MiB AD total (D-465). The source
  scan `acceptance_and_limits_are_one_function_each` fails when either leaks into another function;
  if you add a limit, put it in `limits`, not in a consumer.
- **`finish` takes what `plan` took.** `finish(op, created, input, slots)`: `input` is the plan's
  digest (`plan_input`, SHA-256 over the op's kind, identity parts, payload and creating op), so an
  op changed between the two calls (an attachment added) is refused instead of finished into
  envelopes that bind the old list. This supersedes round 5's note that `finish` cannot re-measure
  the AD: it now runs the whole acceptance, bindings included, on its output. On the wire
  `seal_op_plan` answers `{input, slots}` and `seal_op_finish(op, created, {input, slots})`.
- **`plan` judges its own output.** It builds the record each slot will become with the smallest
  envelope its value can take (a `k` envelope over the padded plaintext) and asks `accept` about
  that, so a text that fits as plaintext but not once sealed is refused before anything is
  encrypted. A `w` envelope is larger; `finish` measures the real one.
- **The refill is a writer exit too.** `open_finish`'s output is a plaintext record a device plans
  again, judged by the `Plain` reader: a refilled value that looks sealed is refused, since a plan
  would keep it as an envelope rather than seal it as content.
- **A reseal starts from plaintext (`seal::op::reseal`, `api::seal_op_reseal`, `sealOpReseal`).**
  `plan` keeps a well-formed envelope already in the record, which is right for the `must_seal`
  retry of fields this device sealed for this op, but a writer holds no keys to tell whether that
  envelope is under the current epoch or binds the record's current values. After `stale_key` the
  device calls `reseal` on its pending plaintext (or the op opened with `open`); handed a sealed op
  it refuses with "a reseal starts from plaintext" instead of planning nothing and resending the
  stale envelopes (r5 review finding 4; ENCRYPTION.md §8.2).
- **A `w` envelope binds at most one `lp` of AD.** Each wrap carries the field's whole AD as
  `lp(context)` (§3.5), so a message whose `attachments` list is just under one `lp` (5 461 ids)
  seals `k` but can never seal `w`: `cipher::seal_w` refuses, and a hostile record carrying a `w`
  envelope there failed every reader `open_failed` while plan and finish passed it. `limits` now
  refuses that field `too_long` for writer and readers alike. The property test found it.
- **The property test reports what it reached** (`every_writer_success_opens_with_the_reader`,
  run with `--nocapture`): per kind, records sealed and opened vs skipped (with the reason), and per
  class, writer successes vs refusals. It fails when a kind with a sealed path is never sealed or a
  class never reaches the side it exists for, so a regression that makes `plan` refuse cannot turn
  it into a no-op. Its last round carries every listed path, since the 1-in-3 picks never drew the
  sealed fields of some kinds; `card.set` (SEALED_AHEAD) is generated by hand.
- **`-0` and `0` plan to different digests.** The digest binds the op as written; the slots are
  the same. A test comparing a whole plan across the two compares `.slots`.
- **§3.6's file-key rule is part of `accept` (fix-r7 item 1).** Round 6 kept it as a separate
  check in `plan` and in the readers, so a caller that sealed a bad `avatar_key` itself (§3.3's AD
  does not depend on the sealed value, so the good record's plan gives the slots) got it back from
  `finish`, and `open` refused the result. `accept` now refuses a plaintext file key (or a card's own
  avatar key) that is not `b64(F)` for 32 bytes for the `Writer` and `Plain` readers: `plan`,
  `reseal` and `finish` on their input, and the refill on its output. `open` asks the same `Plain`
  acceptance about the values it opened (`opened_failures`), so a bad key still fails at its own
  path. The one copy outside `accept` is `value_problem`, the rule exposed whole to the page's
  WebCrypto opener, and the source scan allows exactly that. The shared vector
  `ops_finish_attachment` finished a 3-byte key (`Fh3k`); it now finishes the 32-byte key the plan
  and open vectors use, and the short key is `ops_finish_attachment_short_key_refused`.
- **The refill measures (fix-r7 item 2).** `open_finish(op, created, opened)` takes the op's parts
  and the creating op, as `open_plan` does, and asks `accept` with `Bind::Measure` on its input and
  its output. Round 6's refill took only the kind and payload and skipped every binding, so a
  sealed message one byte past one `lp` of `attachments` (or many quote items past the 8 MiB AD
  total) refilled into a record `plan` and `reseal` refuse. On the wire it is
  `seal_op_open_finish(op, created, slots)` (wasm `sealOpOpenFinish`, UniFFI, the page's
  `sealOpOpenFinishJson(op, created, slots)`; `openOpPlanned` passes the creating op's text it
  planned with). The source scan fails when any call of `accept` passes `Bind::Skip`, but the
  server's keyless check, allowed by (file, function).
- **`check` refuses past the cap before it classifies (fix-r7 item 3).** It used to classify the
  payload and then hand the classification to `accept`, so an over-cap record got a full field walk
  before its refusal, against §8.3. `check` now asks `accept(Reader::Server, …, None)` directly, and
  `accept` applies the cap first; `check_classified` remains only for a test that passes a
  fabricated classification.

### 2026-12-03: E1 round 9 copied attachment compatibility

The review pin, `4b4ea132`, was outside `main`. A first-party source scan found E1 whole-op
sealing in core, boundary wrappers and fixtures. The Web and Android snapshot callers still
emitted plaintext copies. There was no evidence of persisted E1 copies using the previous
id-addressed coordinates. E1 fixtures use the signed §2.2 decimal positions and §3.3 binding
order. E3/E5 own acceptance, projection and emission. If persisted copies using the old
coordinates are discovered, resolve compatibility before using the new coordinates on those
records.

## E1 merge: the web keyring is fenced (2026-12-06, Claude Opus 5.5)

Lane E kept the web keyring (`web/src/lib/seal/keyring.ts`, `keyring-read.ts`) in an IndexedDB
database of its own, `chorus-keys`. Integration's D-481 fencing scan
(`crates/chorus-server/tests/fenced_writes_choke_point.rs`) allows nothing but `sync/persist.ts` to
reach IndexedDB, so the merge failed it with no textual conflict. The orchestrator's rule was an
allow-list entry only if every keyring write is add-only or idempotent per key id and the database
closes on `versionchange`. The second held (`blocking()` closed the connection). The first did not:
a `keys` row is idempotent (the kid is `kidSecret` of the same secret both halves derive from), and
`sealed_scopes` is add-only, but `pins` is replaced when the person accepts a new key (ENCRYPTION
§4.7) and `device` is one overwritten record. A tab that lost the lock could have put an older pin
over a newer one. So the keyring now writes through the fenced writer:

- Its records are rows of the replica database's `kv`: `seal-key:<kid>`, `seal-device`,
  `seal-pin:<account>`, `seal-scope:<scope>` (all under `persist.KEYRING_PREFIX`). An IndexedDB
  transaction cannot span two databases, so a fence check in `chorus` could never cover a write in
  `chorus-keys`. Same database, no schema change and no version bump (`kv` takes any key).
- `persist.ts` stores and returns them unread: `keyringPut` / `keyringErase` are `write(['kv'],
  fence, …)`; `keyringGet`, `keyringFind` (cursor presence, for a pin's "no row" vs "unreadable
  row") and `keyringScan` are plain reads, which the service worker can make too.
- `indexedDbBackend(fence)` takes the syncing tab's grant (`KeyringFence`, `{ gen, token }`) and
  nothing else, checked at run time too. A write on behalf of the device or of a tab's own ops is
  admitted by the copy's `store` alone, which a lock handover keeps, so a tab that lost the lock
  could still write with one (Neon's review of the merge). `openKeyring(backend)` has no default. A
  lost grant or a wipe since refuses the write whole (`FenceLost`): `keyring-indexeddb.test.ts`,
  "writes nothing once another tab claimed the lock" and "refuses every fence but the syncing tab's
  grant".
- `wipe()` (D-152) clears the keyring with the rest of `kv`; `eraseAll` and its blocked-delete path
  are gone, and `Keyring.erase()` deletes only the keyring rows, fenced.
- `allKeysForRole` scans the `seal-key:` rows and filters by role after validation (no index; a
  device holds few keys).

This matches ENCRYPTION §4.10's later design, where the keyring entries are vault records in the
same database written only by the tab holding the `chorus-active` lock. Nothing in the app calls the
keyring yet (E3 wires it), so no stored data moves.

## D7 local backups simplified (D-515 to D-517, 2026-12-07)

Replaced D7's shared `backups/blobs/` pool, origin-scoped `purge_pool_owed*` tickets, versioned
enrollment / `(st_dev, st_ino)` pinning, `.retiring-*` permanent fencing, `.capture-order` epoch
allocator, five overlapping locks, and same-user TOCTOU machinery (`private_fs/held.rs`, `PinnedDir`,
`HeldDir`) with self-contained snapshots:

- Each snapshot `chorus-<stamp>-<hex>/` holds its own `chorus.db` (`VACUUM INTO`), `manifest.json`
  (format 1), `verified.json`, and `blobs/<aa>/<bb>/<sha256>` hard-linked from the newest verified
  snapshot or legacy `<backup_dir>/blobs/` when hash-verified (falling back to copying from live
  `data/blobs/` on `EXDEV`/`EMLINK`/unsupported or corruption).
- One exclusive lock `.chorus-backup.lock` serializes mutating backup operations and immediately
  sweeps crashed `.staging-*` / `.deleting-*` entries and obsolete integration-era protocol files.
- One JSON marker `.chorus-backups` (`{"format":1,"pool_id":"..."}`) is auto-created for empty
  folders and unmarked legacy Chorus folders (such as `ns2`'s `cff36c05` layout with `chorus-*`,
  `pre-migrate-*.db`, `blobs/`, and hand-made `pre-deploy1-*` left untouched).
- `private_fs` keeps owner-only permissions (`0700`/`0600` Unix, protected owner-only ACL Windows),
  world-writable directory refusal, and `Scratch` RAII (D-424, D-517).
- `deploy/linux/install.sh` keeps `app.old` until `chorus.service` is active and `/api/v1/server`
  returns 200, then removes it (printing rollback steps on failure).
- (r3, 2026-12-07) The legacy pool sweep also reads snapshots in folders the owner made in the
  backup folder (the folder itself and one level down; OPS §5 "Folders you made"). Why: an older
  build's `backup --to <folder>` is self-contained, but a snapshot moved into such a folder by hand
  keeps its attachments only in the shared pool, and the sweep would have deleted them. ns2's audit
  (2026-12-07) found every hand-made folder self-contained, so this is defence in depth. Restore
  looks only in `<snapshot>/blobs/` and `<snapshot>/../blobs/`, so such a moved snapshot needs
  `cp -al <backup_dir>/blobs <folder>/blobs` before `restore --from`.
- (r3) `install.sh` waits up to 600 s (not 30) for the first answer: the first start after an
  upgrade takes the pre-migration copy and migrates before it listens. A synchronous
  `systemctl restart` failure now prints the same rollback steps instead of exiting under `set -e`.

## E2a: the version gate, the key records, and a shared target dir (2026-12-06, Claude Opus 5.5)

- **A gated device's hello (digest option B).** A device below its sealed account's gate
  (`crate::access::read::Reader::gated`) never reads, stores, touches or extends a `scope_digest` row: its
  digest is refolded from the log with the gate's filter at every hello, handoff and recheck
  (`digests::digest_for`), and it never takes `visible_digest_in`'s two `oplog::digest` shortcuts.
  So `digests::RULE_VERSION` stays `"3"` and no migration was needed. Measured
  (`cargo test -p chorus-server --profile gate --test version_gate measure -- --ignored --nocapture`,
  this PC, one account scope of `member.set` ops, 1 % holding an envelope): 50 000 ops — capable
  `oplog::digest` 17.6 ms, gated refold 97.3 ms; 200 000 ops — 76.3 ms vs 395.8 ms. Against SPEC
  §9 (reconnect fully synced ≤ 10 s; a switch on other devices ≤ 1 s) that is well inside; gated
  devices are rare and transient (they must update). Option A (a gate column in the cache key,
  rule version 4) stays unneeded unless an account scope grows past a few million ops.
- **One choke point each.** "Does this op hold an envelope" is `chorus_core::seal::op::holds_envelope`
  (sealed paths of `seal::classes`, `looks_sealed`; a `$s` object in a payload it can't classify
  counts, so an old core is never sent what might be sealed). The device filter is
  `crate::access::read::receives(conn, Reader, op)`; the gate is `accounts::gate` over `accounts::needs`
  (the one reader of `account.needs`). Key-record checks are `chorus_core::keys::records`, asked by
  both the server (`keys::Sql`) and the access reference (`World::keys`), so the replay differential
  holds for every new refusal site.
- **Shared code is not shared state (E2a r3).** `keys::records` makes the two sides judge a record
  alike, but which records reach the fold is each side's: the server projects only what it admitted
  (`server_meta.key_records_after_seq`), so the reference's `Facts` carries the same line, and a
  harness that builds `Facts` from a database must read it (`access_common::key_admission_line`).
  Any later rule that makes the server skip stored ops needs the same fact in the reference.
- **The access reference must answer every new refusal site.** `access_damaged`'s replay table
  compares each standing site's server answer with `judge_write(.., Mode::Replay)` exactly; a new
  site needs the reference to ask the same rule (hence the shared core functions) and a row.
- **Migration columns added in Rust.** `0040`'s `device`/`account` columns are added by
  `db::key_root_columns` only if missing: the tests that rewind a database one migration and migrate
  again would fail on a second `ALTER TABLE ADD COLUMN`, and rebuilding `device` or `account` would
  have to carry every foreign key pointing at them. A later migration that runs 0040's SQL by hand
  (`execute_batch` loops in tests) must call `db::migrate` for the columns.
- **`0040_key_root` was `0041_key_root` before the merge.** E2a reserved 0041 behind ACCESS-1b's 0040
  and merged first, so it was renamed to follow 0039 (count-tracked, no gaps; ACCESS-1b moves to
  0041). A database an E2a-branch build migrated records `last_migration = 0041_key_root` at count
  37 and is refused by every later build ("migrated by a different build"): recreate such test or
  dev databases. Nothing deployed ever ran it (ns2 is at 36).
- **New key tables moved the projection golden pin without a `PROJECTION_VERSION` bump (merge,
  2026-12-08).** The golden digest hashes every `DERIVED` table, empty ones included, so adding
  `key_root` … `key_recovery` changed it; hashed without them it was the old pin exactly. A bump would
  make every install rebuild at first start for nothing: 0040's admission line keeps every `key.*`
  op stored before it out of the projection, so an upgraded database already equals its rebuild.
  Bump only when the output for an existing log changes; re-pin when only the table list grows.
- **Never share `CARGO_TARGET_DIR` with a concurrent checkout.** Cargo's fingerprints for workspace
  members use workspace-relative paths, so two worktrees on different branches building into one
  target dir overwrite each other's `libchorus_server` rlib, and an integration test links the
  other branch's library (here `db::MIGRATIONS.len()` was 36 inside `purge_stores`, 37 in the lib
  tests). E2a built into `F:\DunBuild\chorus-target-e2a`; since the merge it is integration code
  and builds into the integration's target.
- **Key checks on a long history (r2, Astra 12).** The question "is this name in any root's roster"
  scanned every roster's JSON under the one writer. It is now a seek in `key_roster`. Measured
  (`cargo test -p chorus-server --profile gate --test keys_ops measure_key -- --ignored --nocapture`,
  this PC, a database file, 2 000 rotations with a roster of 12, one thread pushing key records without
  pause and one pushing ordinary ops through the same locked connection; each op its own commit), before
  → after, p50 (p99): a wrap naming nobody's roster 18.8 ms (28.5) → 0.05 ms (0.08); a rotation
  6.7 ms (8.7) → 0.8 ms (27.3; not traced, probably a WAL checkpoint); an ordinary op beside them 17.2 ms (28.7) → 0.24 ms
  (28.3), alone 0.15 ms (about 2). Far inside SPEC §9 (a switch on other devices ≤ 1 s). Ingest parses a key record
  once for its checks; the projection parses it again, from the stored op, as a rebuild must.
  A permission change that rechecks a chat still refolds its digest once per (account, window) with a
  gated device online, the price of any cold digest there (2 µs an op, measured above).
  The root's author check (D-508, 2026-12-08: revoked since the newest reset, holds the root below)
  reads the `revoked` of every root since the newest reset (`json_each`, no index): on the same
  2 000 rotations, `--release`, a rotation p50 1.3 ms (p99 19.0), the rest unchanged. Roots are rare;
  if an account ever rotates far more, project the revoked names into a table keyed by name.
- **`alg.json` and `root.json` are case tables**, not `fn` fixtures: core's `tests/fixtures.rs` skips
  them by name; `keys::records`' tests and the server's `keys_ops` run them.
- **Two test-environment traps seen in E2a r3 (2026-12-08, Fox).** Neither is from E2a's code; both
  are recorded so the next agent doesn't blame its own change.
  - `purge_stores` never removes its `purge-stores-*` worlds from `CARGO_TARGET_TMPDIR` (about 68 a
    run). With 936 left over in one lane's target dir, the Windows gate failed three runs in a row in
    the pool tests (`a_purge_waits_for_an_active_backup…`, `a_purge_that_cannot_take_the_pool…`,
    `a_transient_backup_root_error…`; pool tests of the backup code D-515 replaced), at
    `Connection::open` after `backup::hold_pool_share`:
    "unable to open database file". The same code passed in a fresh target dir, and passed again
    after the leftovers were deleted. The same binary run alone passed every time, even with the
    leftovers. So this is a correlation, not a proven cause. If those three fail together, clear
    `<target>/tmp/purge-stores-*` first.
  - On Linux (WSL Docker, `--memory=8g`), `load::load_small` fails now and then: the server logs
    `sync error error=database is locked`, and the new device gets an `internal` error frame.
    Baseline `73d226cd` failed it 1 run in 3; the r3 tip passed 3 of 3. A busy database there
    surfaces as `internal`, not as a retry. That is a real follow-up, but not a key-record one.
    In E2a r4's full Linux run it failed again with another symptom, "steady state: 249 of 660
    deliveries arrived" (no `database is locked`), while it passed alone 3 of 3 at both the r4 tip
    and its base: it fails under the full suite's load, not alone. (The `database is locked` /
    `internal` half is D-519, the next section, merged into integration after E2a.)

## A deferred transaction cannot wait for the write lock (D-519, 2026-12-08, Claude Opus 5.5)

- **The trap.** SQLite calls the busy handler (`busy_timeout`) only when a transaction *starts*.
  A DEFERRED transaction that has read and then writes must upgrade its read lock, and if another
  connection holds the write lock at that moment SQLite returns `SQLITE_BUSY` ("database is locked")
  **at once**: waiting could deadlock, so the busy handler is skipped. rusqlite's `transaction()`
  and `unchecked_transaction()` are DEFERRED by default, and a bare `SAVEPOINT` outside a
  transaction begins a DEFERRED one too.
- **How it showed.** `load::load_small` failed on Linux about 1 run in 2 (3 of 6 on `main`
  01c52eca, WSL Docker `rust:1.98-bookworm`): "steady state: N of 660 deliveries arrived", with
  `sync error error=database is locked` in the server log. Every lock error fell within ~0.1 s of
  the test server's nightly backup publishing its snapshot (the clock in the container is UTC, so
  past `backup.time` 04:00 every run takes one at start). `backup::take` holds an IMMEDIATE
  reservation on its own connection around the publishing rename and directory fsyncs; a push on the
  writer (`conn.transaction()`, read first, then insert) upgraded into it and failed, and the
  device got `internal`. Windows hit the same window less often (its fsyncs are shorter).
- **The rule now.** `db::open` and `Db::new` set `TransactionBehavior::Immediate`
  (`db::write_immediately`); top-level savepoints go through `db::savepoint`. The server's single
  writer (D-164) means taking the lock at `BEGIN` costs nothing. A still-busy database after
  `busy_timeout` is the wire code `busy` (`app::failure`), never `internal`.
  `tests/choke_points.rs::every_write_transaction_begins_immediate_in_one_place` keeps it so.
- **Reproducing on Linux.** `F:/DunBuild/revisit-scratch/busyfix/linux.sh` (a loop over the
  `load` test binary in Docker, as a non-root user, with each failing run's server log kept;
  `locked-linux.ps1` runs it under the machine's gate lock). Two traps: the test server takes its
  nightly backup at start only once the container's local time is past `backup.time` (04:00), so
  pass `TZ=UTC-14` (POSIX: UTC+14) to put every run in the window; and extract a source tarball
  with `tar -m`, or its git-commit mtimes are older than the last build and cargo silently runs
  the previous binary. Results (2026-12-08): `main` 15 of 26 runs failed; the fix 40 of 40 passed.
- **Merged into integration after E2a (2026-12-08, Fox).** The failure scan
  (`a_failure_reaches_the_wire_through_app_failure_only`) caught E2a's `keys::register_seal` turning
  a SQLite error into `Refused { code: "internal", message: e.to_string() }`: the text reached the
  caller and a busy database answered `500 internal`. It now returns
  `anyhow::Result<Result<(), Refused>>` like `keys::device_invite`, so the error keeps its source
  and goes through `failure::api`. D7's new `db::open_existing` (a writable `open_with_flags`) runs
  the same pragmas as `db::open`, so it begins IMMEDIATE too.

## ACCESS-1b stage A: the access module's read side and the recorded root (2026-11-28)

- **Where things went** (`docs/handoff/access-1b-plan.md` has the table): `ancestry.rs` is now
  `access/chain.rs` whole, with the message-structure SQL (`message_meta_sql` family, erased vs never
  seen) and `message_channel`; the permission evaluator is `access/rights.rs`; the item rule (asides,
  the history window, `stored_public`) is `access/item.rs`; every read composition and the receive
  rule (`op_recipients`, `op_visible_to`, the digest pages, `backfill_for_public_send`, the REST
  `message_sql`, `readable_by`, `live_channel`) is `access/read.rs`; `subject::of` replaces
  `perms::message_target`; `state::of` replaces `perms::read_only`. `visibility.rs` keeps only the
  write half and `perms.rs` the write decisions until stage C. `CurrentView` (search's `find`) waits
  for stage B with `access::identity`.
- **Name-based guards follow file names.** `data_locations.rs`'s parent-channel scan keys on the
  file name (`chain.rs`, `read.rs`; since Astra A-6 the path under `src/`, `access/chain.rs`), `ancestry_invariants` on `access/chain.rs` and on the list
  of public items there (a new public fn in `chain.rs` must be classified one-hop or whole-chain), and
  `access_choke_point` fails on a stale allow entry, so a move shows up as both a leak and a stale
  entry until the lists are edited in the same commit.
- **The recorded root is a fixpoint, not a walk.** `channel.root_channel_id`/`depth` place a root
  channel at `(id, 0)` and a thread at its parent channel's root one deeper (same non-empty space,
  ≤ 32); nothing else is placed. The projector re-places a channel after every `channel.*` op (a
  `channel.set` payload may name the columns: the generic `.set` writes any payload key that is a
  column) and settles the space's unplaced threads when a channel is placed or a waited-on message
  arrives; a rebuild and the 0041 migration (reserved as 0040; E2a merged first) run `fill_roots` once. `tests/channel_root.rs` pins it
  equal to `walk` after every op in 40 arrival orders, across a purge (the tombstone's `channel_id`),
  a late root, the depth cap and a replayed migration. Readers still walk in stage A.
- **Trap: Python on Windows writes CRLF** in text mode. Scripts that rewrite sources must open with
  `newline=''` (`cargo fmt` turns most files back, not all).

## ACCESS-1b: integration merged in (60da0ba6, 2026-12-08)

- **Every rule integration changed in a function 1b had moved now lives in `access/`.** E2a's
  version gate (`Reader`, `gate_passes`, `receives`, `visible_digest_for`, `Reader` on the digest
  pages) is in `access::read`; Wave 11's G0 row shape (`message_row_shape_sql`) is in `access::item`
  and `access::read`'s REST rules (`live_message_sql`, `message_in_verified_channel_sql`) apply it, so
  `one`, `list`, `readable_by` and polls get it in one place; the roster release (`roster_for`) is in
  `access::redact`; the r4-high-1 absent-parent text is `access::state::Closed::ParentUnknown`, worded
  by `perms::closed_denial` (the sealed `WriteDenial` stays in `perms` until stage C). The notification
  sender (`activity::ShownSender`) stays in `activity.rs`: it is payload rendering. (Stage B moved its
  whole access question, shared space + not the author + `names_hidden`, into
  `access::redact::SenderNames`.)
- **A poll's parent message reads by the REST device rule *and* r12 #4.** `polls::readable` asks
  `access::read::device_message_sql` (Astra A-4) and, for the author's own message, also
  `access::read::channel_visible` (ACCESS-1a r12 #4, Wave 11 Hydrogen F4). REST keeps D-453's own-row
  reading until slice 1c; the two answers differ there on purpose.
- **Trap: building a database "one migration behind" with a bare `execute_batch`.** Since 0040 adds
  columns in Rust (`db::key_root_columns`), a hand-run `MIGRATIONS[..n]` loop leaves them out and the
  next rebuild fails on `account.sealed_at`. Use `db::apply_bare(conn, name, sql)` per migration
  (`db::migrate_to` does). And never assert that a named migration is `MIGRATIONS.last()`: find its
  position.

## ACCESS-1b stage B: notify, export, redact, scope, blob and `find` in `access/` (2026-12-11)

- **`find` is `access::read::CurrentView`.** `search_view.rs` is gone: the view and search's SQL filter
  (`read::find_message_sql`) are in `access::read`, the clear-chat cutoff and the audience parse in
  `access::item` (`every_cutoff` is the one `chat_hidden:` reader), the search card in
  `access::redact`, the D-097/D-098 kept-chat predicate in `access::identity`. A struct defined in
  `read.rs` with `impl` blocks in `item.rs` and `redact.rs`; its fields are `pub(in crate::access)`.
- **`find` is not `fetch` for a `members` aside.** `find` (search, its cards, blob reads) shows a
  `members` aside only while one of its listed members is in the reader's *current* front (D-114),
  even to its own author; `fetch` (`messages::one`) shows an author its own aside always. A test world
  with no front sees the two disagree; `tests/access_callers.rs` puts Ash in front for that reason.
- **Rows for surfaces inside `access/`** are keyed to their `access/` file: the call-site scan only
  tracks `access::read` callers outside `access/`, and its stale check exempts `access/` rows.

## Android remap sheet (I3c, 2026-12-12)

- The system document picker can pause the activity long enough for the sync socket to close.
  On return the URI arrives before sync is ready. Wait for the pending writes to reach the server
  before starting the full export. Checking once left an empty document on the emulator.
- Back can hide a Material sheet before its dismiss callback. On Keep editing, mount the drawer
  again with the retained step and draft so the selection stays visible.

## `verify.py --perf` silently skipped core's ignored benches (2026-12-15, Claude Opus 5.5)

- Core's speed benches (`identity::tests::resolve_500_members`, `front_history`/`front_effective`
  `ten_thousand_*`) are `#[ignore = "release performance check"]` so a plain `cargo test` never
  times them. The perf pass ran each `TIMING_TESTS` name with `--nocapture <name>` only, so libtest
  reported them as `ignored` and the pass went green without measuring anything. Every gate since
  4fb74b47 (2026-11-29) has this gap; writers' own bench runs (with `--ignored`) were the only check.
- Fixed: `verify.perf_args` adds `--include-ignored` (scripts/test_verify.py guards it). Each list
  entry already matches exactly one test (`listed_tests`), so nothing else ignored is swept in.
- Warm-up (2026-12-20): `--perf` runs the first selected timing test once untimed and discards its result before the timed loop so binaries, page cache and CPU frequency are warm.
- Reading a gate log: a budget test that says `ignored` in the perf section is a gate bug, not a pass.

## Identity R2a2: reference/server refusal order for foreign-scope relation writes (2026-12-17)

- A `relationship.set` (and `field.set_value`, `highlight.*`, `group.*_member`) written into
  another account's scope and naming that account's members is refused by both sides, but at
  different gates: the access reference answers G0 `foreign_reference` ("that member belongs to
  another account"), while the server answers G1 `scope_writable` ("account:... not writable").
  Both refuse with `forbidden`, so it is not a safety gap. `access_differential_with_relations_matches_reference`
  writes foreign-scope rows in the writer's own scope to avoid this known ordering difference;
  fixing the server's ingest gate order belongs to a later ingest slice, not R2a2.

## Offline sync budget on a bounded socket (2026-12-17)

- A 500-op desktop push can fill the phone's outgoing queue even when both devices read
  concurrently. In the 5,000-op reconnect test, the server sent `slow_consumer` after the
  first 20 account ops. The phone then missed the messages until it reconnected (SYNC
  section 6.3a). Treating the close as a timeout obscured the cause.
- Keep the real queue limits. On an explicit slow-consumer error, the test phone uses
  the clients' exponential backoff with zero jitter (1, 2, 4 seconds). A refused hello
  keeps the backoff growing until a welcome. The server cooldown is unknown to the phone.
  The same ten seconds include retries and paged catch-up. Both outboxes must drain and
  confirmed op IDs must match. This server test does not measure device storage or jitter.
  The stalled-reader test separately checks the queue bound and closure.

## Member scope lookup index (I-S2, 2026-12-17)

- `ingest::foreign_scope` stays the one D-119 ownership rule; for `member` only it asks two ordered
  ranges (`scope < ?2` / `scope > ?2`) in one `UNION ALL` statement, serving `op_member_scope`
  (migration 0046: partial covering `(entity_id, scope, status, kind)` `WHERE status = 'applied' AND
  kind IN (...)` in catalogue order). Other home tables keep the `scope <> ?2` query.
- **SQLite traps:** a partial index's `IN (...)` list only matches with the same literal order as
  the index predicate (catalogue order here); reversing it drops the index. With `ANALYZE` statistics
  on a log with many unique message entities, `scope <> ?2` (no stats: scans same-scope entries; with
  stats: may fall back to `op_entity`) and `scope < ?2 OR scope > ?2` (no multi-index OR split) are
  not safe; the two ordered branches keep `SEARCH op USING COVERING INDEX op_member_scope
  (entity_id=? AND scope<?/scope>?)` before and after `ANALYZE`. Tests:
  `ingest::member_scope_tests` (bundled SQLite 3.53.2).

## Relationship condition storage and live schedule needs (I-S2, 2026-12-17)

- The relationship condition column holds JSON text. Serialize every present non-null
  condition value as JSON before binding: the generic SQLite binding stores booleans as
  1/0 and strings as raw text, which the loader would decode as numbers or other JSON
  types (string `"null"` even becomes an absent condition). Malformed string conditions
  such as `"true"`, `"null"` or an encoded object stay strings and fail closed as invalid;
  SQL NULL still clears the condition. The server's version 5 projection rebuild replays
  the source ops through the same conversion, so a version 4 database (whose booleans
  were stored as numeric text `'1'`/`'0'`) is repaired automatically on startup.
- A live system.set can introduce ident4 before the next startup. Pass the applied op and
  its account scope to accounts::sync_needs so the next push sees the same requirements
  as a rebuild. The rule for which fields require the capability stays in core needs_for.

## Current front reads during ingestion (I-S2, 2026-12-18)

- Plain messages in internal spaces have no alert-pool work until a candidate's rule
  asks whether they are fronting. Resolve the authors once when checking the first
  candidate and reuse the alert pool for the rest of that message.
- A read-only lookup with no named front events can skip loading the switch history.
  A positive index probe still requires decoding the events because legacy or purged
  events may leave no usable named front.
- The current identity cache bypasses historical reads. Its lower bound is the latest
  applied front event or interval edge. Migration 0047 indexes the event time. Separate
  maxima over interval starts and ends avoid collecting and sorting the entire history
  on each switch. The legacy interval query uses disjoint open and later-ending ranges
  so the end of an interval remains exclusive.

## The one external relation reader (R2f2b, 2026-12-19, Claude Opus 5.5)

- Another account reads relations and directory `others` only through
  `identity_release::visible_relations` / `released_others`, from the `relations` part of its
  released revision (`release::Observable::relations`; null in every revision that never had a
  relations part, so older revisions and validators are unchanged; a part trimmed to nothing
  stays present, so the viewer does not fall back to the baseline). The owner reads its own live rows through
  `identity_release::own_relations` (its profile and the Journal profile), and nothing else may.
- Staging: `identity_release::on_op` after live ingest of relationship, reltype, member, group,
  bucket, follow and remap ops, for every viewer with a permitted reveal path
  (`notifier::reveal_paths`: an active follow whose ceiling shares the current front or sends
  switch notifications). The worker's `identity_release::tick` restages parked rows, releases
  what is due, then restages each released source so its next time bound is scheduled.
- Deploy baseline (round 2, orchestrator finding): what external viewers saw under the
  pre-R2f2b profile rule is not a new fact (§15.25 withholds only new facts). At startup
  `identity_release::activate` (called from `open_and_migrate`'s startup step) seeds, once per
  database and atomically with `server_meta.identity_relations_baseline_at`, one baseline row per
  account in `identity_release_viewer` under the reserved audience `*baseline` (a validated
  `Released`, so backup verify, purge and the data-location registry already cover it). Each row
  carries `gates`: the row's, its member's and its same-account end's audiences at activation
  plus every different audience any of them has had since, and a viewer must be in all of them.
  A viewer with no released relations part reads the baseline through its gates and the read-time
  restrictions; the first release to a viewer replaces it for that viewer. Every staging pass
  first refreshes the baseline: a deleted row, deleted type, gone member or member end, or an
  edited note/target/type name drops the row (the old text is withdrawn at once; the new one is a
  new fact), and a changed audience is appended to the gates, so a narrowing removes at once and
  widening back never returns the row without a release. A viewer with no reveal path (a
  non-follower) keeps the baseline minus restrictions forever and is never shown a new fact.
  A restart or a restore of an activated database seeds nothing; a restore of an older database
  is seeded from what it holds. Accounts activated with no relation rows have no baseline row:
  every relation they add later is new. Accounts without relation rows see no change and pay one
  `EXISTS` probe per relevant op.
- An end that is another account's member (a `member` target there, or an `account` target's
  self member) is judged by that account, so its audience is no gate here: the baseline row
  records the end's audience at activation (`end`), is never seeded when the end is closed, and
  is dropped for good when that member closes (archive, delete) or its audience changes in any
  way, widening included (fail closed). A `member.*` op also restages every other account with a
  relation ending at that member or its account (`relations_ending_at`), so the drop happens in
  the op's transaction and followers get the end's return as a new fact at a reveal. A
  same-account member end that is archived counts the same: the row leaves the baseline (round 3,
  review finding 2; `a_baseline_relation_to_another_accounts_hidden_end_waits_to_return`).
- D-543 also covers changes in bucket and follow membership, including mutual follows. The
  baseline records drops by source, relation and viewer in `identity_baseline_hidden`. Both the
  source's historical gates and foreign ends are judged in the changed account. A first grant
  checks the old restriction before projection. Losing access blocks that viewer until a release,
  even if no read occurred during the gap. Account purge removes drops for that viewer or
  source without changing the validated baseline of an unrelated source.
  Keep the bucket.set pre-check even on name edits. A set can upsert a missing bucket with
  existing assignments, and after projection a rename and an upsert look alike. A set does not
  clear a deletion tombstone today. The reopen test explicitly simulates that projection.
- Restrictions remove at once, including from the released revision itself (`trim_released`):
  otherwise a row hidden by a privatization would come back, unreleased, the moment it was made
  public again (the property test found this). A row that only ran out of time stays until the
  release its time bound scheduled: a clock passing never changes an external read.
- Only v2 (`ends`) rows carry `since_at`/`until_at`; a v1 row with them is refused as a form
  conflict, and a sparse edit of a v2 row must say `"form": "v2"`. The profile listing still
  shows v1 (`from_member_id`) rows only, as it did before R2f2b (7bb95faf listed only
  `from_member_id` rows); v2 rows reach other accounts through `others`.
- `one_shown` may come from the row, its type or its template: the config is loaded (for core's
  `one_shown_external`) only when some live row or its type has one, which keeps loads (and the
  identity-cache load counters) unchanged for every other account.
- Test helpers: `common::identity::World::op` always sends v1; use `push` (it stamps
  `op::patch_version`) for v2 relation writes.
- Build trap found on the way (owner's machine): `~/.cargo/config.toml` sets
  `rustc-wrapper = "kache"`, a content-addressed compile cache. Editing a source file while a
  cargo build of that crate is running can store the *old* code under the *new* text's key; from
  then on every build of exactly that text links stale code, even after a touch or a clean
  fingerprint. Symptom: a test whose outcome flips when any unrelated line (a print) changes.
  Never edit while a build runs; to confirm, rebuild with `$env:RUSTC_WRAPPER=''` after touching
  the file. The poisoned R2f2b text was never committed.
