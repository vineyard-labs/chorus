# Repository Map

Quick index of where code, specs, conformance fixtures, tests, and tooling live in Chorus.

## Workspace & Crates (`crates/`)

| Path | Purpose | Key areas |
| --- | --- | --- |
| `crates/chorus-core/` | Pure domain logic (no IO, clocks, or RNG; `chorus-core/src/`) | `op.rs`, `projector.rs`, `lww.rs`, `sync/`, `replica/`, `perms.rs`, `feed.rs`, `emoji.rs`, `front*.rs`, `identity/` (resolver; `condition.rs` conditions and offset schedules, `held.rs` held changes, `preview.rs` effect-change preview D-545, `release.rs` release planner, `explain.rs` owner copy), `relationship_view.rs` (what the relationship screens show and write), `schedule.rs` (time_rules upkeep), `seal/`, `access/`, `api.rs` |
| `crates/chorus-server/` | Axum HTTP/WS server & SQLite storage (`crates/chorus-server/src/`) | `app.rs`, `app/http/*.rs`, `app/{sync,paged,jobs,queue,reads,work}.rs`, `access/*.rs`, `db.rs` + `db/pool.rs`, `blobs.rs`, `backup.rs`, `data_locations.rs`, `project.rs`, `notifier.rs`, `digests.rs`, `profiles.rs`, `space_fronts.rs`, `remap.rs`, `identity_release.rs` (release journal) |
| `crates/chorus-server/migrations/` | SQLite schema migrations (`0001_init.sql`..`0048_identity_release.sql`) | Check `F:\DunBuild\revisit-scratch\NUMBERS.md` before adding new migration numbers on parallel lanes |
| `crates/chorus-wasm/` | `wasm-bindgen` exports of `chorus-core` for web (`src/lib.rs`) | Rebuilt into `web/src/lib/core/pkg/` via `scripts/build-web-core.ps1` |
| `crates/chorus-ffi/` | UniFFI Rust exports of `chorus-core` for Android (`src/lib.rs`) | Rebuilt into `android/app/src/main/jniLibs/` + `android/core-bridge/` via `scripts/build-android-core.ps1`; `--features cli` gates `uniffi-bindgen` |

## Test Suites

- **Core unit tests**: `crates/chorus-core/src/**/tests.rs` (run with `cargo test -p chorus-core --lib`)
- **Core integration (`7` binaries in `crates/chorus-core/tests/`)**:
  - `access_fixtures.rs` — cross-layer access model conformance
  - `suite/main.rs` — purity, choke points, crypto/seal known answers, identity, projector, text/front proptests, remap batch, `perf`
  - `identity_conditions.rs`, `identity_held.rs`, `identity_preview.rs`, `identity_release.rs`, `welcome_caps.rs` (added on the integration branch as standalone binaries; candidates for `suite/`)
- **Server unit tests**: `crates/chorus-server/src/**/tests.rs`
- **Server integration (`19` binaries in `crates/chorus-server/tests/`)**:
  - `access_callers.rs`, `access_choke_point.rs`, `access_differential.rs`
  - `identity_cache.rs`, `identity_load.rs`, `rebuild_log.rs` (kept standalone for global `tracing` interest caching)
  - `guards/main.rs` — D-443 choke-point, SQL/op-target/ancestry/device-read/saved-state source guards
  - `api/main.rs`, `sync/main.rs`, `storage/main.rs`, `identity/main.rs`
  - `condition_choke_point.rs`, `unit_choke_point.rs`, `external_release_reader.rs`, `identity_fast_path.rs`, `identity_lineage_access.rs`, `identity_release.rs`, `identity_release_writers.rs`, `identity_time_rules.rs` (added on the integration branch as standalone binaries; candidates for `guards/` and `identity/`)

## Clients (`web/`, `android/`)

- **Web (`web/src/lib/`)**: Svelte 5 + Vite PWA; generated core bindings in `core/` (wrapper `core/index.ts`), UI components in `ui/`, view/helper logic alongside Vitest tests (`*.test.ts`), mounted Svelte component test helpers in `testing/mounted.ts`, pure chat helpers in `chat-view.ts`.
- **Android (`android/`)**: Kotlin + Jetpack Compose (`app/src/main/kotlin/garden/vayne/chorus/`), UniFFI bridge in `core-bridge/`, domain/data logic in `data/` (`Seal` in `data/seal/`), screens/components in `ui/` (`Chat.kt`, `ChatGestures.kt`, `RelationshipsScreen.kt`, etc.; the Chat.kt split from main 59469750 is to redo on current code), widgets in `widget/`. Gradle config cache/caching enabled (`org.gradle.caching=true`).

## Contracts, Fixtures & Tooling

- **Shared schema & contracts**: `chorus-schema.ts`, `fixtures/` (cross-language conformance vectors for `core`, `web`, and `android`), `spec/` (PSDS draft).
- **Spec & project docs (`docs/`)**:
  - Cold-start index: `PROGRESS.md`, [DECISIONS_INDEX.md](DECISIONS_INDEX.md), [OPEN_QUESTIONS.md](OPEN_QUESTIONS.md), [NOTES.md](NOTES.md)
  - Full settled ledger (lookup by `D-xxx`): [DECISIONS.md](DECISIONS.md)
  - Active handoffs: [handoff/README.md](handoff/README.md) (finished ones live in `docs/archive/`)
  - Domain specs: `SPEC.md`, `DATA_MODEL.md`, `SYNC.md`, `API.md`, `NOTIFICATIONS.md`, `ACCESS.md`, `ENCRYPTION.md`, `IDENTITY.md`, `REMAP_SHEET.md`, `DESIGN.md`, `CLIENTS.md`, `OPS.md`, `POLLS.md`, `HOME.md`
- **Verification & build scripts (`scripts/`)**:
  - `verify.py` — main gate (`--quick`, `--changed`, `--android`, `--offline`, `--perf`; enforces `decisions-index.py --check`, `projection-check.py`, `api-check.py`, `unittest`)
  - `decisions-index.py` — generates and verifies `docs/DECISIONS_INDEX.md` from `docs/DECISIONS.md`
  - `projection-check.py` / `api-check.py` — checks projector/op alignment and server/spec route parity
  - `board.py` — updates `Now`, `Board`, and `Log` in `PROGRESS.md` (`start`, `done`)
  - `build-web-core.ps1` (runs `web/build-core.mjs`: cargo, wasm-bindgen, Binaryen, D-541) / `build-android-core.ps1` — rebuild wasm / UniFFI client bindings
