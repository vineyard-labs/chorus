# D7 offsite backups — round 2 (review fixes) — handoff

Branch `t3/offsite-backups` in checkout `C:\Users\pcuser\.t3\worktrees\Chorus\t3-fc581e2f-eca3b9ab02ecbd86`.
Reviewed tip: `5ea28299` (both re-reviews). Round-2 tip: `4ba9241f`, tree clean.

Read with `docs/OPS.md` §Offsite backups, `docs/SPEC.md` G4, DECISIONS `D-165`, and the two reviews
(`reviews/d7c-rereview-astra.md`, `reviews/d7c-rereview-hydrogen.md`; both "not merge" at `5ea28299`).

## Commits (one per review item, test first)

| Item | Review | Commit | Fix |
| --- | --- | --- | --- |
| 1 | A2/H1 | `35fc77ef` | completion body + final detail pass through the credential scrub |
| 2 | A1 | `31db5a34` | staging dir and temp ciphertext acquired exclusively, cleaned only when owned |
| 3 | A3 | `79ebe0bc` | `run_check` fetches `state.last_upload.object`; `check` requires that record (size + SHA-256) |
| 4 | A5 | `69cad714` | whole-object GETs use a second client with no total timeout; 60 s idle read kept |
| 5 | A4/H3 | `54119ccd` | `Set::entries` is an iterator; 100k full upload measured; sampler runs to completion and a failed sample fails |
| 6 | A6 | `be362aa3` | age header ends at `--- <MAC>` |
| 7 | A9 | `1b3d5a7c` | truncated page without token refused; repeated token refused; 1,024-page bound |
| 8 | A10 | `b99e2f08` | `offsite::health` reads the state on a blocking thread; `snapshot_disk`/`snapshot` async |
| 9 | A11/H2 | `b46a7499` | canonical URI absolute, host lowercased, CR/LF refused in host and header names |
| 10 | A7/A8 | `f9c5c446` | every credential fixture created 0600; OPS says `chorus:chorus 0600` |
| 11 | H4/H5 | `05e6d878` | post-stream hash mismatch aborts the multipart; mid-restore target test |
| — | docs | `16262433`, `4ba9241f` | "newest object" wording, reflow |

Per-commit gate: `python scripts/verify.py --changed=HEAD` in the lane env. Final full gate:
`& F:\DunBuild\chorus-gate.ps1 -EnvScript F:\DunBuild\chorus-env-revisit.ps1 -Changed main
-Log F:\DunBuild\revisit-scratch\d7d-offsite-final-gate.log -Holder deepseek -Extra --android`
→ exit 0, `verify passed` (rust 886 s, wasm, web check/test/build, FFI, Android lint + unit tests
247 s). `CHORUS_BUDGET_SCALE=1.5` was set for the final gate: the 50k sparse-search budget test
failed once on time during another lane's build, and passed alone at 107.9 ms of 150 ms.

## Measurements (item 5)

- 200 MB set, 8 MiB part, sampler over the whole upload: 41,775,104 bytes (39.8 MiB); bound is
  `2 * part + 32 MiB`. Replaces the documented 12 s figure (28.3 MB).
- 100,000 blobs (empty files, ~51 MB of tar), 8 MiB part: 52,252,672 bytes (49.8 MiB) after the
  iterator; 80,220,160 (76.5 MiB) on the parent with 5 MiB parts. Bound is
  `2 * part + 12 MB manifest + 10 MB manifest text + 32 MiB harness`.
- Tests now configure 8 MiB everywhere (the shared `storage_config` was 5 MiB).

## Findings that did not hold / caveats

- A4's "test sets 5 MiB": the *memory* test already set 8 MiB; the 5 MiB was the shared config.
- A11's missing leading `/`: true of `canonical_uri`, but every caller already passes a leading
  `/`; no live request was malformed. Lower-casing and CR/LF were real.
- A7 is Unix-only; the mode check is `#[cfg(unix)]`, so no red (and no new test run) on Windows.
- H5 is a test gap: the mid-restore target check already existed and the new test passes on the
  parent too. H4 has no test by design (only reachable through a stream bug; a production seam to
  corrupt a part would be worse than the guard).

## Pre-existing failure found by the full gate (not this branch)

`rest_fuzz::every_route_survives_what_callers_can_throw_at_it` failed once on seed
`10098152358324360321` (gate attempt 2). Reproduced identically with `crates/chorus-server/src`
reverted to `5ea28299`, so it precedes this work. Diagnosis: `POST /api/v1/spaces` by account **B**
legitimately adds `space:<new>` to B's `scope_access`, and `b_rows` compares B's rows across the
whole run, so "nothing A does changes B's rows" counts B's own successful request. It needs a
per-request (A-only) comparison in `tests/rest_fuzz.rs`; do not change the route. Gate attempt 3
(random seed) passed.

## Next

1. Independent Hydrogen re-review of `5ea28299..4ba9241f` (all 11 items and the docs), report
   `reviews/d7d-rereview-hydrogen.md`; fix verified findings with failing regression tests, re-gate,
   and request a new focused review. Second-family review still owed before integration.
2. After a clean review: local failure-matrix evidence (interrupted upload, corrupt manifest /
   object, ownership-safe cleanup, wrong key, bounded memory, large slow transfer, monthly
   integrity distinction) as a runnable test + a short report. Local stand-in only; no R2.
3. Operator runbook gaps to record in OPS once the matrix exists.
