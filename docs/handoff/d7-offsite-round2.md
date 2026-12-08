# D7 offsite backups — round 2 (review fixes) — handoff

> **Historical (rounds 2-8).** On 2026-11-22 the owner simplified offsite (D-425): one object per
> upload, a receipt in `server_meta`, and the owner's check and restore through the ordinary
> `chorus-server restore` path. The sidecar, the state file, the server-side monthly check and the
> offsite publication described below are gone; `docs/OPS.md` §5 and `docs/NOTES.md` ("D7
> simplified") describe what exists now.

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

## Round 3 — Hydrogen's re-review of `5ea28299..28e4aa61` (2026-11-18)

Verdict: **not merge**. Report preserved at `reviews/d7d-rereview-hydrogen.md` (the reviewer could
not write it; this lane copied it). Every finding checked against the code:

- **H-1 (High):** the 200 MB memory test measured the whole shared test binary's working set, so
  the full suite read 56.64 MiB against the 48 MiB bound once the 144 MB round-trip test had run.
  Fix: each measured upload runs in a fresh child process (`measured_200mb_upload_child`,
  `measured_hundred_thousand_blobs_child`, `measured_in_a_fresh_process`).
- **M-1:** `check(cfg, None)` listed the bucket and picked `newest` before consulting the record.
  Fixed: the record decides the key; a test asserts `check(cfg, None)` returns the recorded object.
- **M-2:** the wire `Host` kept a bucket's capitals while `sign` lowercased the host. Fixed in
  `S3::object_host`; a mixed-case virtual-host test added.
- **M-3:** `get_bytes` used the download client, and a trickling peer could hold a download - and
  the nightly loop - for ever. Fixed: `get_bytes` on the control client; `get_within` with a
  deadline scaled to the object (`download_deadline` = 10 min + bytes / 32 KiB/s) for check and
  restore; tests for the trickle and for the manifest read.
- **L-1/L-2** (doc drift; global-counter tests; `newest` in the endless-token test; a mid-stream
  interruption test; the mid-restore TOCTOU note): **not started**.

State: the changes above are committed `wip:` **untested**. The build stopped on ENOSPC
(F: 0.06 GiB free at the time, C: 1.37 GiB); no gate and no review have seen them.

Next step: free space for this lane's build output on F: (stale `chorus-catchup-writes-*` scratch
in `F:\DunBuild\tmp` is D2's, not this lane's to delete; ask the orchestrator), then
`cargo test -p chorus-server --test offsite` and `--lib offsite`, fix L-1/L-2, run
`verify.py --changed=HEAD` through the gate script, commit, and request a focused Hydrogen
re-review of `4ba9241f..<new tip>`.

### Deletion protocol for scratch (owner/orchestrator, 2026-11-18)

Do **not** delete anything under `F:\DunBuild\tmp` from another lane on age, timestamps or an old
count. The catch-up scratch inventory changed after the blocker report (from 20
`chorus-catchup-writes-*` dirs to one, `chorus-catchup-writes-21820-1794989872288`), so no list
from a report is authoritative. D2's owner (or the orchestrator) must leave an explicit release
manifest at `F:\DunBuild\revisit-scratch\d2-scratch-release.txt` naming what may go; only then may
this lane remove those exact paths, each checked to be under `F:\DunBuild\tmp`. The parent deleted
nothing. Disk at 19:3x: F 1.70 GiB, C 2.28 GiB; builds/gates/reviewers stay stopped until there is
room.

### Repair queue (unchanged, in order)

1. Rebuild in the lane env; run `cargo test -p chorus-server --test offsite` and `--lib offsite` for
   the round-3 WIP (`da2c3db9`, untested).
2. L-1 doc drift and L-2 test gaps: NOTES/OPS/nightly/crypto text; dedicated counters for the
   blocking-job and health tests; `newest` in the endless-token test; a deterministic mid-stream
   upload-interruption test; the mid-restore TOCTOU note.
3. `verify.py --changed=HEAD` through `chorus-gate.ps1`; commit; **new** focused Hydrogen review of
   `4ba9241f..<tip>` (never a `thread_send` to the finished reviewer).
4. `rest_fuzz` seed `10098152358324360321`: reproduce, then assert B's row isolation across **A's**
   requests only (B's own `POST /api/v1/spaces` may change B's rows); separate gated commit and its
   own Hydrogen review.
5. Failure-matrix evidence (interrupted upload, corrupt manifest/object, ownership-safe cleanup,
   wrong key, bounded memory, large slow transfers, monthly integrity distinction) and the operator
   runbook gaps in OPS.

## Round 6 — Astra's second-family findings (2026-11-20 evening)

Astra's review of `5ea28299..5761fb35` was **not merge** with 13 findings
(`F:\DunBuild\revisit-scratch\reviews\d7-final-astra.md`). All thirteen were verified in the code and
fixed, one commit each, named `Astra R6-<n>`: `396b8a51` sidecar digest recorded and checked before
parsing; `a371e832` restore owns one private scratch (kept ciphertext handle, 0700 tree, no-replace
publish, disarmed cleanup); `30c030e8` identity file 0600 from creation, published tree 0700;
`c04a518a` health never echoes a pasted identity or URL secrets, validation refuses them;
`b1b296ec` untrusted values out of diagnostics (generic parse errors, summary uses measured data);
`4536b3b0` signed requests refuse redirects; `1d7640c8` control responses capped by bytes read;
`f66ac922` `backup::verify_snapshot` before publication (inner manifest, database digest, every
blob); `dd679e94` downloads stop at the advertised size, check uses the record's size; `cd77dfc0`
progress-based reads (`ProgressPolicy`, 32 KiB/60 s) replace the total deadline, OPS states the
minimum rate; `423ea5b1` `S3::for_each_page` and a streaming CLI list; `e703ba9f` XML-unescaped
listing keys and tokens; `9556537a` signer refuses raw host line breaks and a non-hex prehash.

Batch gate: `verify.py --changed=5761fb35` through `chorus-gate.ps1` (lane env `-e`), log
`F:\DunBuild\revisit-scratch\d7-round6-gate.log`, **exit 0, 900 s**, tip `9556537a`. Per-commit
targeted tests only (owner rule), each regression test seen red first; the two Unix-only mode tests
cannot run on Windows.

The round-6 report is `F:\DunBuild\revisit-scratch\d7-round6-report.md` (per finding: verification,
commit, test). A fresh-agent handoff for this lane is `F:\DunBuild\revisit-scratch\d7-handoff.md`.
No review was started from the lane (orchestrator schedules them); Astra's re-check is next.

**Not done:** Astra's round-6 re-check and the second-family sign-off (orchestrator); the real R2
bucket test (waits for merge and the owner's token); the Unix-only mode tests on Linux before merge.

## Round 4/5 — final state (2026-11-20 05:50)

**Gated code tip `5f5a0354`; docs-only commits above it (this note included) change no code.** Tree clean. Hydrogen's focused re-reviews after round 2:

- Round 3 (`090203cd`) = **not merge**: the 100k memory test read 80.4 MiB against 70 because the
  sampler's 25 ms poll could miss the done marker while the child loaded the whole ciphertext, and
  fixture setup was inside the sampled window. Fixed in `6764ca68` with a start/done/stopped
  handshake, streamed object hashing in the measured children, and a failure (not a 0) when nothing
  was sampled. Repeats: 49.57-50.50 MiB (100k), 39.02-41.23 MiB (200 MB).
- Round 4 (`6764ca68`) = **no blocking findings**, two Low: the sampler could wait 300 s and mask a
  pre-upload child panic; two OPS slips (restore `--identity`, what happens without a record).
  Both fixed in `5f5a0354`.

Gates (all through `chorus-gate.ps1`, lane env `-e`; `verify.py --changed=HEAD`):
`d7d-round3-gate.log` (exit 0), `d7d-round4-gate.log` (exit 0), `d7d-round5-gate.log` (exit 0).
Round 2's full gate with `--android` is `d7d-offsite-final-gate.log` (exit 0). Attempt logs named
`-attempt1` are kept where a transient crash preceded a green run.

Test counts on HEAD: `--lib offsite` 35 passed; `--test offsite` 49 passed, 2 ignored (the measured
children, run by their parents).

**Local failure matrix** (full table with commands in
`F:\DunBuild\revisit-scratch\d7-failure-matrix.md`; all local stand-in, no bucket):

| Failure mode | Tests |
| --- | --- |
| Interrupted upload (part retry, abort, producer dies mid-stream, 200 `<Error>`, manifest before object) | `a_part_that_fails_once_is_retried`, `an_aborted_upload_leaves_nothing`, `an_upload_that_loses_a_blob_mid_stream_aborts_the_multipart`, `a_200_with_an_error_body_is_not_a_completed_upload`, `a_completion_error_that_is_retryable_is_retried`, `a_completion_without_a_result_is_a_failure`, `the_manifest_is_written_before_the_object_is_completed` |
| Corrupt manifest/object, replacement, newer, removed | `the_monthly_check_proves_the_object_is_intact_and_notices_a_changed_one`, `the_check_catches_a_consistent_replacement_of_object_and_manifest`, `the_check_verifies_the_recorded_object_not_a_newer_one`, `a_removed_recorded_object_fails_the_check_rather_than_verifying_an_older_one`, `restore_validates_the_object_key_and_its_manifest`, `a_crafted_archive_cannot_write_outside_the_restore_directory` |
| Ownership-safe cleanup | `a_preexisting_staging_or_temp_name_is_never_reused_or_removed`, `a_restore_destination_that_appears_mid_restore_is_refused_and_left_alone`, `restore_refuses_a_parent_component_and_an_existing_destination` |
| Wrong key | `a_wrong_identity_and_a_changed_manifest_leave_nothing_behind`, `crypto::tests::another_identity_cannot_open_it` |
| Bounded memory | `the_upload_holds_one_part_and_not_the_backup`, `a_hundred_thousand_blobs_upload_one_entry_at_a_time`, `ten_eight_mib_parts_read_back_byte_for_byte` |
| Large/slow/dead transfers | `a_whole_object_download_is_not_cut_by_the_control_request_timeout`, `a_stalled_download_still_times_out_on_an_idle_read`, `a_download_with_a_size_scaled_deadline_is_cut_when_the_peer_trickles`, `a_small_object_read_keeps_the_control_deadline` |
| Secrets, modes, scheduling, health | `a_wrong_secret_is_refused_without_appearing_in_the_error`, `the_last_run_reaches_metrics_and_health_without_the_secret`, `an_echoed_secret_and_session_token_reach_no_error_state_or_health`, `a_completion_error_that_echoes_credentials_is_scrubbed`, the two `#[cfg(unix)]` mode tests, `no_check_before_an_upload_and_a_failed_check_is_retried_next_night`, `the_admin_health_answer_reads_the_offsite_state_off_the_async_worker` |

Runbook gaps found while assembling it are in `docs/OPS.md` (failed-check triage; reinstall and the
state file; restore space).

**Not done, and the order to do it in:**

1. ~~`rest_fuzz` seed `10098152358324360321`~~ - **done in `3bcf38bf`** (2026-11-20 evening):
   the whole-run before/after comparison counted B's own `POST /api/v1/spaces` (which grants B
   `space:<new>`) as an A change. The test now snapshots B's rows around each A-issued request only;
   B's own requests are not bracketed, and a change is attributed to the request that made it.
   Reproduced red with the recorded seed, forced the guard on for every caller once to prove the
   sweep still fires (it reported `POST /api/v1/spaces?... as B`), restored it, and the recorded seed
   plus six others pass. The server was not at fault and is unchanged. Gate:
   `F:\DunBuild\revisit-scratch\d7-restfuzz-gate.log`, exit 0, 604 s.
2. A second review family for the offsite work is still owed before integration (Hydrogen alone does
   not authorise it). Astra's review of `5ea28299..5761fb35` is running; findings may land on this
   branch on top.
3. Merge order and the D-165/§Versions entries remain the orchestrator's job.



