# Repository Map

Quick index of where code, specs, conformance fixtures, tests, and tooling live in Chorus.

## Workspace & Crates (`crates/`)

| Path | Purpose | Key areas |
| --- | --- | --- |
| `crates/chorus-core/` | Pure domain logic (no IO, clocks, or RNG; `chorus-core/src/`) | `op.rs`, `projector.rs`, `lww.rs`, `sync/`, `replica/`, `perms.rs`, `feed.rs`, `emoji.rs`, `front*.rs`, `identity/` (resolver; `condition.rs` conditions and offset schedules, `held.rs` held changes, `preview.rs` effect-change preview D-545, `release.rs` release planner, `explain.rs` owner copy), `relationship_view.rs` (what the relationship screens show and write), `schedule.rs` (time_rules upkeep), `seal/`, `access/`, `api.rs` |
| `crates/chorus-server/` | Axum HTTP/WS server & SQLite storage (`crates/chorus-server/src/`) | `app.rs`, `app/http/*.rs`, `app/{sync,paged,jobs,queue,reads,work}.rs`, `access/*.rs`, `db.rs` + `db/pool.rs`, `blobs.rs`, `backup.rs`, `data_locations.rs`, `project.rs`, `notifier.rs` + `notifier/worker.rs` (its pass), `holds.rs` (what a failure holds back), `digests.rs`, `profiles.rs`, `space_fronts.rs`, `remap.rs`, `identity_release.rs` (release journal) |
| `crates/chorus-server/migrations/` | SQLite schema migrations (`0001_init.sql`..`0048_identity_release.sql`) | Check `F:\DunBuild\revisit-scratch\NUMBERS.md` before adding new migration numbers on parallel lanes |
| `crates/chorus-wasm/` | `wasm-bindgen` exports of `chorus-core` for web (`src/lib.rs`) | Rebuilt into `web/src/lib/core/pkg/` via `scripts/build-web-core.ps1`, which also writes `web/fixture-core/`: the same core plus what only the fixture tests call (`src/fixtures.rs`, feature `fixtures`), never shipped |
| `crates/chorus-ffi/` | UniFFI Rust exports of `chorus-core` for Android (`src/lib.rs`) | Rebuilt into `android/app/src/main/jniLibs/` + `android/core-bridge/` via `scripts/build-android-core.ps1`; `--features cli` gates `uniffi-bindgen` |

## Test Suites

- **Run them with** `python scripts/t.py` (what you changed, or by name), and `scripts/verify.py --changed` at the end of a task (AGENTS.md, "When to run what").
- **Core unit tests**: `crates/chorus-core/src/**/tests.rs`
- **Core integration** (`crates/chorus-core/tests/`):
  - `suite/` — purity, choke points, crypto/seal known answers, identity (conditions, held, preview, release), projector, text/front proptests, remap batch, `welcome_caps`, `perf`
  - `access_fixtures.rs` — cross-layer access model conformance
- **Server unit tests**: `crates/chorus-server/src/**/tests.rs`
- **Server integration** (`crates/chorus-server/tests/`):
  - `guards/` — every source scan (D-443 choke points, SQL, op targets, ancestry, device reads, saved state, conditions, units); `access_choke_point.rs` and `access_callers.rs` beside it
  - `api/`, `sync/`, `storage/`, `identity/` — the suites; `common/` holds their shared helpers (`World`, `TestDir`, `in_parallel`, the source lexer)
  - `access_differential.rs` — the server against the access reference over generated worlds
  - `identity_cache.rs`, `identity_load.rs`, `rebuild_log.rs`, `blob_disconnect.rs` — alone, because they read process-wide state

## Clients (`web/`, `android/`)

- **Web (`web/src/lib/`)**: Svelte 5 + Vite PWA; generated core bindings in `core/` (wrapper `core/index.ts`), UI components in `ui/`, view/helper logic alongside Vitest tests (`*.test.ts`), mounted Svelte component test helpers in `testing/mounted.ts`, pure chat helpers in `chat-view.ts`.
- **Android (`android/`)**: Kotlin + Jetpack Compose (`app/src/main/kotlin/garden/vayne/chorus/`), UniFFI bridge in `core-bridge/`, domain/data logic in `data/` (`Seal` in `data/seal/`), screens/components in `ui/` (`Chat.kt` is the pane; `ChatMessageCard.kt`, `ChatAttachments.kt`, `ChatLabels.kt`, `ChatGestures.kt`; `RelationshipsScreen.kt`, etc.), widgets in `widget/`. Gradle config cache/caching enabled (`org.gradle.caching=true`).

## Contracts, Fixtures & Tooling

- **Shared schema & contracts**: `chorus-schema.ts`, `fixtures/` (cross-language conformance vectors for `core`, `web`, and `android`), `spec/` (PSDS draft).
- **Spec & project docs (`docs/`)**:
  - Cold-start index: `PROGRESS.md`, [DECISIONS_INDEX.md](DECISIONS_INDEX.md), [OPEN_QUESTIONS.md](OPEN_QUESTIONS.md), [NOTES.md](NOTES.md)
  - Full settled ledger (lookup by `D-xxx`): [DECISIONS.md](DECISIONS.md)
  - Active handoffs: [handoff/README.md](handoff/README.md) (finished ones live in `docs/archive/`)
  - Domain specs: `SPEC.md`, `DATA_MODEL.md`, `SYNC.md`, `API.md`, `NOTIFICATIONS.md`, `ACCESS.md`, `ENCRYPTION.md`, `IDENTITY.md`, `REMAP_SHEET.md`, `DESIGN.md`, `CLIENTS.md`, `OPS.md`, `POLLS.md`, `HOME.md`
- **Verification & build scripts (`scripts/`)**:
  - `t.py` — the edit-and-test loop: the tests of the changed files, of named files, or by name
  - `verify.py` — main gate (`--changed`, `--android`, `--perf`, `--quick`, `--offline`, `--fail-fast`; enforces `decisions-index.py --check`, `projection-check.py`, `api-check.py`, `unittest`)
  - `buildenv.py`, `steps.py` — shared by both: the build environment, and running a step quietly
  - `machine.py`, `passes.py` — shared by both: a place on the PC and its limits, and what `verify.py` last passed here (D-563)
  - `decisions-index.py` — generates and verifies `docs/DECISIONS_INDEX.md` from `docs/DECISIONS.md`
  - `projection-check.py` / `api-check.py` — checks projector/op alignment and server/spec route parity
  - `board.py` — updates `Now`, `Board`, and `Log` in `PROGRESS.md` (`start`, `done`)
  - `build-web-core.ps1` (runs `web/build-core.mjs`: cargo, wasm-bindgen, Binaryen, D-541) / `build-android-core.ps1` — rebuild wasm / UniFFI client bindings
