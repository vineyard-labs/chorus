# REVISIT in two lanes (2026-11-15)

The owner asked for the worksheet build (`revisit-plan.md`, D-163) to run under two Fable
orchestrators at once, with the Codex and Gemini subscriptions doing part of the work. This file is
the contract between the two. Both orchestrators read it before anything else and change it only on
the integration branch.

## 1. What can run side by side

The plan's order is G, E, I, F. Three things in it are real dependencies, and the lanes keep them:

- **G2 before any other server edit.** G2 splits `app.rs` and replaces the database handle.
  Nobody but lane A edits `crates/chorus-server/` until lane A sends `MERGED G2`.
- **E2 before I2.** They share one version gate (D-178).
- **E3 before I3.** From I3 on, identity records hold content, and no identity record is ever
  stored plain (plan §1). I1 holds only flags and screens, so it does not wait.

Everything else is free. Track E is the longest chain and its first steps need nothing from G, so
it starts now. E1 does not start before E0b: the review of the design (`encryption-review-triage.md`)
confirmed holes that change what E1's fixtures fix (associated data, key-id length, wrap contexts).

| Phase | Lane A: server, then identity | Lane B: encryption |
| --- | --- | --- |
| 1 | G1 baseline, G2, I0 accepted (review, D-180 to D-195, board) | E0b (the design revised for its review), then E1 |
| 2, after `MERGED G2` | G3, G4 | E2 |
| 3 | I1, then I2 once E2 is merged | E3, E4 |
| 4 | I3 to I7 once E3 is merged; G5 before F | E5 to E8 |
| 5 | F is split when both lanes reach it; F0 (the design) goes to whichever lane is waiting first | |

A lane that is waiting on the other takes the next doc-only item (F0's design, a review) and does
not start work the table gives the other lane.

## 2. The lanes

| | Lane A | Lane B |
| --- | --- | --- |
| Thread | `43388fe1-ceab-4225-8c03-4c7e4d0f9a42` (Decisions Revisit Rearchitecture) | `6c58be75-405d-49ec-b3be-9cd019d3fac1` (Build Track E Encryption) |
| Claude account | Claude (`claudeAgent`) | Claude Foxglove (`claudeAgent_fox`) |
| Worktree | `C:\Users\pcuser\.t3\worktrees\Chorus\t3-3804a7ea-b3108edbfb0de0fa` | `C:\Users\pcuser\.t3\worktrees\Chorus\t3-3be954fe-e05516ad7f6e1ce8` (the E0 checkout, reused) |
| Branch | `t3/decisions-revisit-rearchitecture`, the **integration branch** | `t3/revisit-lane-e`, cut from the integration branch |
| Build env | `. F:\DunBuild\chorus-env-revisit.ps1` | `. F:\DunBuild\chorus-env-revisit-b.ps1` |
| Tracks | G, I, the merges, the full gate, deploys | E |
| Owns | `crates/chorus-server/**`, `scripts/`, `docs/OPS.md`, `SCALING.md`, `IDENTITY.md`, the resolver module in `chorus-core`, `PROGRESS.md` *Now* | the crypto module in `chorus-core` and its wasm, UniFFI and WebCrypto bindings, the key and sealing code on Android and web, `docs/ENCRYPTION.md` |
| D-numbers | D-180 to D-219 (D-180 to D-208 used by IDENTITY.md), then D-260 to D-299 | D-220 to D-259 (used up 2026-11-16), then D-300 to D-339 |
| Demo ports | 5310 to 5319 | 5320 to 5329 |

A lane that needs a change in a file the other owns asks for it (`CONTRACT`, §4). After
`MERGED G2`, lane B may edit the server files its slice needs; it names them in a `CONTRACT`
message first.

## 3. Shared files

- **`PROGRESS.md`.** The *Now* block is lane A's. Lane B never runs `board.py start` (it rewrites
  *Now*); it marks its row `[~]` by hand and keeps its own next step in §8 below. Both lanes use
  `board.py done`, which only ticks the row and appends a log line. Two log lines landing at the
  same place is a conflict to resolve by keeping both.
- **`docs/DECISIONS.md`.** Each lane takes numbers only from its range. Gaps are fine.
- **Migrations.** A migration takes its number at the rebase just before `READY`. If the
  integration branch gained one meanwhile, renumber.
- **`Cargo.lock`, `docs/DATA_MODEL.md`, `docs/SYNC.md`, `docs/API.md`, `fixtures/`.** Edit your own
  section or folder. On a `Cargo.lock` conflict take the integration branch's file and let Cargo
  add your crates again.
- **The gate.** `verify.py --changed` compares against `main`, and these branches already differ
  from it in `scripts/` and the server, so it selects every stage, Android included. Lane A's
  uncommitted work uses `--changed=HEAD`; lane B uses
  `--changed=t3/decisions-revisit-rearchitecture` and says so in each `READY`.
- **The web opening budget** is 300 KB and stood at 291 KB (D-116, D-156). E1 and I1 both add core
  code. Each `READY` states the measured size; whoever would break the budget fixes it before
  sending.

## 4. Merging, and how the two threads talk

Lane A is the only writer of the integration branch. The orchestrators talk with `t3_thread_send`
(`mode: "queue"`), one line first, details after:

| First word | Sent by | Meaning |
| --- | --- | --- |
| `HELLO` | B | Lane B is up; its thread id |
| `READY <sha>` | B | Rebased on the integration branch, `verify.py --changed` passed; what the slice is, the opening bundle size, the board log line |
| `MERGED <slice> <sha>` | A | The integration branch now holds it. Lane B rebases before its next commit. Lane A also sends this for its own slices that lane B is waiting on (G2, I-anything touching core) |
| `CONTRACT` | either | "I am about to change this shared thing": a wire field, an op shape, a core type, a file you own |
| `ASK` | either | A question the other lane can answer from its work |
| `DOWN` | either | Out of usage. State is committed at this sha; next step is in the repo |

On `READY`, lane A finishes its current commit, runs `git merge t3/revisit-lane-e`, runs
`verify.py --changed` on the result and answers `MERGED`. If the merge fails the gate, lane A sends
the failing output back and lane B fixes it on its branch. Neither lane reads the other's whole
thread; `t3_thread_read` with `limit: 3` is enough to see its last message. If the other thread
shows `failed` in `t3_thread_list`, it is out of usage: carry on, and do not take over its slice
unless the owner says so.

Each orchestrator delegates with `delegate_task` (T3 rules in its system prompt). A child works in
its lane's worktree, one writer at a time; reviewers are read-only. Child worktrees cost disk on
C:, which is full, so use `isolation: "worktree"` only for a doc-only task.

## 5. Who does what

Measured on 2026-11-15: a Fable orchestrator with one Opus and one Sonnet child on the same Claude
account used up a five-hour window in 46 to 70 minutes, twice. So the Claude accounts are kept for
orchestration and judgement, and the other subscriptions carry the building.

| Work | Model | Notes |
| --- | --- | --- |
| Orchestrating, D-entries, reading diffs before a merge | Fable 5.2, medium effort, one per Claude account | At most one Claude child per lane at a time, on the lane's own account |
| Server Rust, Android Kotlin, large mechanical refactors (the `app.rs` split) | Codex `gpt-6.1-sol`, high | The repo's long-standing second builder (AGENTS.md); its own quota |
| Design docs, the crypto core, resolver semantics | Opus 5.5: Antigravity's `claude-opus-5-5-high` first, the lane's Claude account second | Antigravity's Opus is billed to the Gemini subscription |
| Web slices, fixtures, tests, doc sync | Codex `gpt-6.1-sol` or Sonnet 5.5 | |
| Review of every slice before `READY` or before lane A commits, and of each design doc | Antigravity `gemini-4-argon-high`, read-only | A reviewer is never the family that wrote the code. Verify each finding against the code before acting: the 2026-11-05 Gemini review found real holes and also made wrong claims (`gemini-review-triage.md`) |
| Lookups | Haiku 5.5 or `gemini-3.8-flash-high` | |

`gpt-6-astra`, `gemini-4-argon` and `gemini-4-hydrogen` have not built anything in this repo. Give
each a review before a build, and record here what it was good at.

**Critical work gets two independent checks (owner, 2026-11-16):** Gemini 4 Hydrogen (XHigh)
and a Codex model, `gpt-6.1-sol` or `gpt-6-astra` (the provider lists Astra as
`gpt-6-astra`), each reading the commits without the other's notes. Use Astra where Sol wrote
the code. Critical means: a mistake could lose user data, leave a device incomplete while
telling it that it is complete, deliver something to someone who may not see it or earlier
than their reveal, or weaken what encryption claims. On lane A so far that is the sync socket
(catch-up, ordering, the bounded queue, fan-out), the digests and their invalidation, ingest
validation, suspension and the write paths, backups and restore, and every identity rule that
decides what another account sees. On lane B it is every part of track E. The orchestrator
still checks each finding against the code before acting on it. Codex's window is short, so
its review briefs say to write each finding to the notes file at once.

Learned so far:

- **`gpt-6.1-sol`, high** (G1, 2026-11-15): found the load harness race from the digest XOR,
  wrote a regression test, recorded the baseline with its caveats. Reliable on a long brief.
- **`gemini-4-argon-high`** (review of ENCRYPTION.md, 2026-11-15): eight findings that break the
  design's claim, all confirmed; one of 23 false against the code. Its line numbers were wrong;
  find places by section.
- **Antigravity dies when a task reads too much**: "context summarization: checkpoint summary
  exceeded the max output token limit" after about 190 steps, and the work is lost (the first
  review of the 1 800-line IDENTITY.md). Give it at most about 500 lines of document per task,
  tell it to read source in ranges, and have it append findings to a file under
  `F:\DunBuild\revisit-scratch\reviews\` as it goes. Three such reviews of IDENTITY.md then all
  finished. For the same reason a revision of a long document does not go to Antigravity, its
  Opus included: use Codex or the lane's own Claude Opus.
- **The Antigravity quota is small.** It ran out at 20:03 Manila on 2026-11-15 ("You have reached
  your Antigravity quota for this period") after eight finished reviews and five more that were
  ten minutes in; lane A used all of it. When it is out, a review still goes to a family that
  did not write the work: Codex-written work to a Claude model on the lane's own account (one
  child at a time), Claude-written work to Codex `gpt-6-astra`. A review that nothing is waiting
  on waits for the quota instead. Spend Antigravity on reviews of what is about to be built on,
  not on everything.
- **Argon is out for the week** (owner, 2026-11-15). **`gemini-4-hydrogen-xhigh` has its own
  quota and works as a reviewer**: on its first task (the re-review of IDENTITY.md §7 to §8) it
  followed the brief, kept its notes file, gave a per-finding verdict and six findings; the one
  checked against the text holds (the clash test picks its branch from unamended times while its
  folds use amended ones). Use it where the table says Argon, with the same limits on how much
  it reads.
- **Codex's window is short too.** It hit its limit at 20:22 and again at about 23:50 on
  2026-11-15, the second time after about 45 minutes of one implementation task plus lane B's two
  review children; it comes back five hours after the window opened (23:05, then 04:05). Both
  lanes share it. So one Codex task at a time across both lanes on the critical path, commits
  after every numbered step, and a design pass that can go to the lane's own Opus goes there
  while the orchestrator is only waiting (an unused Claude window is lost at its reset).
- **DeepSeek V4.1 Flash** (OpenCode, `opencode-go/deepseek-v4.1-flash`, variant `high`; added
  by the owner 2026-11-16 for implementation and execution). Measured in three steps:
  (1) five line-exact edits: done as written, and where the brief was wrong (a helper it said
  other code used had no other caller, which fails clippy) it kept the function, allowed the
  warning and said so; (2) outcomes without code (make the digest tests fail when the cache is
  wrong, prove it by deleting each invalidation rule in turn; keep four window cutoffs per
  pair): it found the twelve rules itself, found two that no client-shaped op could reach and
  wrote the payload-only shapes that do, chose a migration over a hack and said why, and
  updated DATA_MODEL because it would otherwise disagree. Both passed the gate and review by
  reading. It is fast (level 2 took about an hour including two gates) and its reports are
  honest about what went wrong. (3) three small features with the design left to it (streamed
  blob downloads, concurrent pushes with a timeout, an export fix): done with a behaviour
  inventory first, sensible rejected alternatives and tests that tell old from new; the review
  confirmed them correct and found one design weakness it had inherited (sending inside the
  reveal tick) and two test gaps. (4) decisions instead of requirements (D-167: quota, disk
  alarm, suspension): it chose the held ack so a suspended device loses nothing, listed every
  write path with a verdict, refused to let an admin suspend itself, and wrote a sound design
  for the offsite backups. It flagged its own mistake (three commits that do not build alone).
  The owner says its limits are generous and it runs long without help: **it is now the main
  implementer**, in several worktrees at once (§8a). Codex and Opus are kept for what it
  cannot do or for a second opinion; Hydrogen reviews everything it writes.
  How to brief it: say what must be true and how it will be judged, name the files it must not
  touch, give the exact build and commit commands, and tell it to stop and report after two
  failed attempts. It has not yet been tried on concurrency-critical code.
- **One writer per checkout, enforced by asking.** Codex resumed by itself at its limit reset
  while DeepSeek was working in the same checkout; it noticed the uncommitted file and asked.
  A task that resumes on a timer must be told who else may be in the checkout. A second
  implementer gets its own worktree and its own build directory
  (`F:\DunBuild\chorus-env-revisit-c.ps1`) and is merged by the orchestrator.
- **`gpt-6.1-sol`, high, on a design revision** (I0b, 2026-11-15): went through 29 findings,
  rejected one as wrong and one as overstated with reasons, redesigned five rules instead of
  patching them, in about an hour.

## 6. The machine

- 12 threads, 48 GB RAM: two Cargo builds at once are fine. **Disk is the limit.** F: had 22.7 GB
  free on 2026-11-15 after the caches of finished worktrees were deleted; a lane's Cargo target
  grows to about 7 GB and a seeded load database is about 1.8 KB an op. C: has about 6 GB; build
  nothing there. Check `Get-PSDrive F` before a load run or a first build and stop under 5 GB.
- **Since D-563 the scripts queue for the machine themselves (`scripts/machine.py`), and AGENTS.md, "When to run
  what", says which run is due.** What follows is how it was done before.
- **One gate at a time, on a quiet machine.** With three checkouts building, the gate's timing
  tests fail (sparse search, budget 150 ms, measured 157 and 264 ms beside another build).
  Every gate, in every checkout, runs through `F:\DunBuild\chorus-gate.ps1 -EnvScript <the
  checkout's env script> -Changed <base> -Log <path> -Holder <who>`: it takes the lock
  `F:\DunBuild\revisit-scratch\gate.lock`, lets running compiles drain, runs `verify.py`,
  releases the lock. Each `chorus-env-revisit*.ps1` waits before any command while someone
  else holds the lock (a lock older than 25 minutes is stale). A load run takes the same
  lock. A side checkout's env script also sets `CARGO_BUILD_JOBS=4`. The env scripts live
  outside the repo, in `F:\DunBuild`: `chorus-env-revisit.ps1` (integration checkout),
  `-b.ps1` (lane B), `-c.ps1` (lane A's side worktree).
- `F:\DunBuild\target` (63 GB, last used 2026-10-16) is the Dun project's, not ours. Only the owner
  deletes it.
- Kept because scripts name them: `chorus-target-deploy`, `chorus-gradle-deploy` (`deploy.ps1`),
  `chorus-ui-gradle` (`chorus-build-env.ps1`), `chorus-linux` (`deploy-linux.ps1`).
- The full gate with `--android`, the emulator and any deploy are lane A's, one at a time, and a
  deploy still needs the owner (D-163). Lane B asks with `ASK` when a slice needs the emulator.

## 7. State when this was written

- G1: `/metrics` and the load mode are committed (80a74c5, 432d951). Seed reuse and its OPS.md
  section are uncommitted in lane A's worktree; no baseline is in NOTES yet. A 500 k-op seeded
  database is kept in `F:\DunBuild\revisit-scratch\seed-500k`.
- I0: a full draft of `docs/IDENTITY.md` is committed as `wip:` on `t3/identity-model-design-i0`
  (4dc2dbc); its D-180 to D-195 are not in DECISIONS.md. Reviewed in three parts by Gemini 4 Argon
  on 2026-11-15: 29 findings, 13 rated blocking, 9 of those confirmed so far
  (`identity-review-triage.md`). Board row I0b is the revision, lane A's.
  **Revised** by `gpt-6.1-sol` on branch `t3/revise-identity-review` (dff2c95, 2 305 lines, every
  finding given a verdict in that branch's triage file; D-196 to D-203 added). **Re-reviewed** in
  five parts by Gemini 4 Hydrogen (`F:\DunBuild\revisit-scratch\reviews\identity-r2-partA.md` to
  `partE.md`): of the 29 first findings most are resolved and nine partly; 26 new findings, six
  rated blocking, three of those checked and confirmed (the clash test's branch uses unamended
  times, `late` and `lineage` holds share one item id, a `one_shown` row's presence condition
  reaches a follower's reveal). Next: one more revision pass on that branch for these 26, a
  re-review of the changed rules only, then merge and record D-180 to D-203. After that the
  rules are tested by each slice's fixtures, not by another whole-document review.
  **Merged 2026-11-16** (6971bf4a): the second pass and the final check's ten points (none
  blocking) were done by `claude-opus-5-5`; D-180 to D-208 are in DECISIONS.md; every finding of
  all three rounds has a verdict in `identity-review-triage.md`. Docs IDENTITY.md has moved
  ahead of, to be brought in line by the slice that builds each part: DATA_MODEL (the `to_kind`
  check and NOT NULL `from_member_id` against rows with no v1 form, `composition_version`, held
  item ids), ENCRYPTION §2.2 and §4.5 (the `card.set` selector fields; lane B's file),
  NOTIFICATIONS §5 rules 10 and 11 (the per-space revision, state-only delivery), FRONTS
  (assembly order, `fallback_layers`, `replaces`), POLLS (only active ballots are grouped,
  `merged_heirs`), SYNC §5.7 (clash times, overlap). IDENTITY §15 lists 34 open points with the
  default built on, for the owner.
- E0: written (D-170 to D-179), then reviewed by Gemini 4 Argon on 2026-11-15. Seven findings
  that break the document's own claim were confirmed against its text
  (`encryption-review-triage.md`). Board row E0b is the revision.
- G1: done (4c38350). The server peaked at 1 477 MB on the 500 k run; the VPS has 955 MB.
- G2: done (bca8a2c the split, a pure move; 4d0baf8 the `Db` handle; 68bbdc3 the numbers), so
  **the `MERGED G2` condition of §1 is met**: lane B may edit server files its slice needs after
  naming them in a `CONTRACT` message. Under review by Gemini 4 Argon; fixes, if any, land with
  G3. REST reads no longer take the writer, but their tails did not improve, and on the one-core
  VPS the pool cannot help until G3 moves SQLite off the async workers (NOTES, "Server and
  SQLite").

## 8. Lane B: next step

**Start here:** `docs/handoff/revisit-lane-b-handoff.md` (written 2026-11-16 by the lane B orchestrator).

*(lane B keeps this current: slice, next concrete step, files touched, what is half-done)*

- **The design is now signed off in stages** (2026-11-16, 10:50; the plan and the reasons are
  the last section of `docs/handoff/encryption-review-triage.md`, the board rows are E0b to E0e).
  Round 3 (D-254 to D-259) was re-reviewed by Hydrogen xHigh (`encryption-r3-part1.md`,
  `-part2.md` under `F:/DunBuild/revisit-scratch/reviews/`): 21 findings, 12 of them rules that
  honest devices cannot follow, again in the same two areas (whose word counts in an account
  after a root change; the space key chain). So: stage 1 (roots, devices, recovery with the
  code, account-private data: what E2 and E3 need) is rewritten now as round 4 by the lane's
  Claude Opus, D-300 to D-304 (lane B's numbers are D-300 to D-339 from here): the root record
  is the roster, what is born with a root travels inside it, a reset does not freeze devices,
  an internal space with no guest seals under `P`. Stages 2 (audiences, before E4), 3 (spaces,
  before E5) and 4 (sealing in place, friends, tokens) are marked "not signed off" in the
  document; the direction for 2 and 3 is written in the triage file.
- **After round 4:** two independent reviews of stage 1 only (Hydrogen xHigh in bounded parts
  and Codex `gpt-6-astra`, neither seeing the other's notes: the owner's rule for critical work,
  contract §5), fix, tick E0b, then E2.
- **E1's code is under the same two-reviewer rule** (running since 10:40): seven bounded
  Hydrogen tasks (`e1-code-h1a.md`, `h1b`, `h2`, `h3`, `hw1`, `hw2`, `hw3` in the reviews folder)
  and two Astra tasks (`e1-code-astra-rust.md`, `e1-code-astra-web.md`). The shared brief is
  `reviews/briefs/e1-code-review-common.txt`. Done at 11:10 except Astra, which stopped at its
  usage limit after 13 findings (back at 14:05; read what it adds when it resumes). Nothing
  breaks the claim. Both families found the same main faults: `cipher::open` stops at the first
  held key of a `w` envelope instead of trying the next; `$s: 0` reads as "newer version";
  compressed SPKI accepted; unbounded work in `shamir::recover` and `file::plan`; overflow in
  the padding arithmetic; JavaScript canonical JSON differs from serde_json for fractions, big
  integers and lone surrogates. The orchestrator's decision on each of the 16 items, test first,
  is the brief `reviews/briefs/e1-fixes.txt`: give it to DeepSeek **when E1c has finished** (same
  checkout), then gate, then `READY` for E1. Decided against two findings: readers keep
  refusing an unsorted wrap list (the document is being changed to say so, D-305), and a
  repeated JSON member is not an error (the last one stands in every parser used). Astra's
  point that the web module must take `CryptoKey` handles, not raw secrets, is E2's first job.
- **DeepSeek in parallel** (owner, 2026-11-16 11:20: use it for much more, it runs long without
  help). Lane B's side worktrees are made by T3 (`delegate_task` with `isolation: "worktree"`)
  and each has its own environment script: `F:\DunBuild\chorus-env-revisit-b2.ps1`, `-b3.ps1`,
  `-b4.ps1` (b4 unused). Running or queued, each thread listed in lane B's thread:
  - **b2:** the 16 review fixes (`reviews/briefs/e1-fixes.txt`), then, queued in the same
    thread, E1g: the web seal module on `CryptoKey` handles with raw keys only in a vector
    adapter (§4.10; Astra's integration finding).
  - **b3:** E1d-1: `op::SEALED`, `PLAIN_PATHS`, the completeness test over `CATALOGUE` and the
    fuzzers, `seal::coordinates`, `seal::bound_values`, `classes_*` vectors. It is told to add
    only new files and one new block in `api.rs`, and to list every place where §2.2 and the op
    catalogue disagree.
  - **lane B's own checkout:** E1c, then, queued in the same thread, E1f: by-hand measurements
    of sealing cost (5 000 envelopes in Rust and on WebCrypto, sizes before and after deflate,
    files, library sizes) written to `F:\DunBuild\revisit-scratch\laneB-e1f-measurements.md`
    for the orchestrator to copy into NOTES.
  - **Merging:** each side worktree commits on its own branch; the orchestrator cherry-picks
    onto `t3/revisit-lane-e` (b2 first, then b3; conflicts are expected only in `api.rs` and the
    conformance tests' tables), runs the gate through the lock, and has the two reviewer
    families look at b3's tables before `READY`. C: had 3.8 GB free when they started: each
    worktree's `web/node_modules` costs about 0.4 GB; remove finished worktrees.
  - **Next for DeepSeek once round 4 has landed and been reviewed:** E1a-3 (stage 1's
    statements in code: the root statement with `self`, `chain`, `mac` and the roster, device,
    recovery and link statements, approval tags and proof, the recovery secret layout,
    `seal_sig`, fingerprints, with vectors), then E2's pieces.
- **E1, built so far** (all through the full gate on 2026-11-16, 05:30, before the rebase):
  - 227fa23c* `seal` and `keys` in `chorus-core`, ciphers behind the `seal` feature, anchored on
    published answers (Opus). (*hashes changed at the rebase; `git log --grep E1a`.)
  - 9a6e4331*, f3d56683* the api layer (31 functions), `tests/seal_known_answers.rs` against
    values computed independently in Python, 97 vectors in `fixtures/crypto/`, `seal` on in
    `chorus-ffi` (DeepSeek V4.1 Flash; no independent answer disagreed with the core).
  - Android unit tests need the generated UniFFI bindings (`scripts/build-android-core.ps1`,
    output ignored by git); a fresh worktree fails `:core-bridge:compileDebugUnitTestKotlin`
    without them.
- **E1b, done (DeepSeek V4.1 Flash; gate passed through the lock, 787 web tests):** wasm exports of the layout functions,
  `web/src/lib/seal/` on WebCrypto written from the document and the vectors (it is told not to
  read `seal/cipher.rs` or `keys/crypto.rs`), a vitest that runs every file of
  `fixtures/crypto/`, and the service worker's own small opener. Its list of vectors it could
  not reproduce from the document is the independent check of §3 and §4.9.
- **E1, running: E1c (DeepSeek V4.1 Flash):** UniFFI exports of the 31 sealing functions and
  `SealConformanceTest` in `android/core-bridge` running every file of `fixtures/crypto/`.
- **E1, next, one writer per path at a time:**
  - E1a-3: what round 2 and 3 changed in §4.9: the MAC and signature purposes with their
    fields, root statements, `seal_sig`, secret codes with tags and proof, the recovery secret
    layout, fingerprints, release records; vectors `mac_*`, `sig_*`, `code_*`, `recovery_*`,
    `fingerprint_*`, `release_*`. After round 3 lands.
  - E1d: `op::SEALED` and the classes test, `seal::coordinates`, plan, finish, open and check,
    `authors` and `attachments` in `REVISE_IMMUTABLE_FIELDS`, the fuzzers.
  - E1e: `keys::due`, the chains, the race (`fixtures/keys/`). Only when the space chain is
    settled; the account half can go first.
  - E1f: §10's measurements into NOTES; `READY`.
- **Models, as lane B has found them:** DeepSeek V4.1 Flash followed a 30-function api
  contract over someone else's code, wrote and read back 97 vectors, found and fixed the
  missing generated bindings that broke the Android stage, and reported its own slip; it asks
  before overwriting another writer's files. Gemini 4 Hydrogen xHigh, given under 400 lines and
  a list of findings to re-attack, returned 24 concrete findings with steps, of which the
  orchestrator found none wrong on reading. `gpt-6-astra` (high) reviewed the whole document in
  two tasks without trouble and its findings were the most fundamental.
- **From lane A:** migrations 0026 and 0027 are taken (lane B's first is 0028 or later, numbered
  at the rebase before `READY`); a new op kind that changes which earlier ops an account can see
  must invalidate in `digests.rs` (send `CONTRACT`); `crates/chorus-server/src/app/sync.rs` is
  being rewritten, so `hello`/`caps` work for E2 needs `CONTRACT` and lane A's `MERGED` first;
  IDENTITY.md needs `card.set` to carry a heir selector (plain) and a row key that tells
  selectors apart, and `front.change` v2 seals `annotation` at
  `entries.<subject_type>:<subject_id>.annotation` (IDENTITY §3.2, §4.8): take these into
  ENCRYPTION §2.2, §3.3 and §4.5 before E4, and answer with `CONTRACT` if §3.3's row key
  disagrees.
- The Claude Foxglove window lasts about 45 minutes with one Opus child and the orchestrator
  working; it was empty from about 01:15 to 05:30 on 2026-11-16.

## 8a. Lane A's parallel DeepSeek lanes (2026-11-16)

The owner cleared the Dun project's build folders (52 GB), so several build directories fit.
Each lane has its own checkout and its own env script in `F:\DunBuild`; all gates go through
the lock (§6). The briefs are in `F:\DunBuild\revisit-scratch\reviews\briefs\`
(`ds-common.txt` is the shared "how to work here"); reviews land in
`F:\DunBuild\revisit-scratch\reviews\`. Lane A's orchestrator merges every branch.

| Lane | Checkout and branch | Env script | Work | Brief |
| --- | --- | --- | --- | --- |
| D1 | `t3-0a506175…`, `t3/stream-blobs-parallel-pushes` | `chorus-env-revisit-c.ps1` | Done: streamed blobs, concurrent pushes, export fix, G4's D-167 half (quota, disk alarm, suspension, fd limit). Queued: merge the integration branch in, the review's five findings, its own follow-ups, then the offsite backups (D-165: the `age` crate and hand-rolled SigV4, both approved under D-163) | in its thread |
| D2 | the integration checkout | `chorus-env-revisit.ps1` | Finish G3b after Codex's steps 1 and 2: close step 2 with no wire change (the existing digest repair, per D-164), bound the socket queue, index fan-out by scope, narrow digest invalidation, measure both shapes | `d2-g3b-finish.txt` |
| D3 | own worktree | `-d.ps1` | I1, core part only: `chorus_core::identity` with containment, fixtures first, agreement with today's code, the 500-member bench. Nothing stored or wired (the encryption prerequisite of IDENTITY §13) | `d3-identity-core.txt` |
| D4 | own worktree | `-e.ps1` | Tests only: pin today's behaviour at every server row of IDENTITY §2, so rewiring cannot change it by accident | in its thread |
| D5 | own worktree | `-f.ps1` | Execution only: seed the 2 M-op load database (`F:\DunBuild\revisit-scratch\seed-2m`) for D-164's target | in its thread |

Reviews running (Hydrogen, brief `rv-g3b.txt`): Codex's blocking lanes (`f15d9fda`), its paged
catch-up (`08a1ef3a`), DeepSeek's operator powers. Merge order when they report: D1's branch
into the integration branch at a D2 commit boundary (D1 merges the integration tip into its own
branch first, so the final step is a fast-forward or a clean merge); D4's tests any time; D3
after lane B's next READY, since both add modules to `chorus-core/src/lib.rs`. After D1 is in:
add `welcome.read_only` (`"suspended"`, sharing the field with `"upgrade_required"`, D-178) in
`app/sync.rs`, record `age` and `hmac` in §Versions, tick G3 and G4, tell lane B (migration
0029 is `0029_operator_powers.sql`; its own start at 0030).

### State at 19:00 on 2026-11-16

- **D2**, first pass done on the integration branch (`eda71ab8` to `0d26f636`): the hidden-op
  case closed with no wire change, the bounded queue, the fan-out index, narrowed digest
  invalidation, the read-lane fixes. **G3's measurements did not complete**: on the VPS-shaped
  run a new device never finished its catch-up under traffic and the WAL grew to 1 GB. The two
  reviews of Codex's paged catch-up (Hydrogen, Astra: `g3b-step2-astra.md`; Hydrogen's text is
  in `briefs/d2b-g3b-catchup-fixes.txt`) had found the cause: the retry loop resets every
  cursor to zero and has no bound, the read snapshot stays open across all pages, spill files
  are unbounded. Second pass running from that brief; it ends with both load shapes and one
  run on the 2 M-op seed. Its first-pass commits are under review by Hydrogen (three tasks) and
  Astra (`briefs/rv-g3b2.txt`; notes `g3b2-*.md`).
- **D1** (`t3/stream-blobs-parallel-pushes`, tip `cd92bc92` when it reported): merged the
  integration branch once, fixed the push timeout, typing while suspended and the cross-account
  follow bug. Queue, in order: merge the integration branch again; Astra's finding that a
  resume between batches can lose dependent offline writes (`g4-operator-astra.md`); uploads
  without the writer held; push delivery out of the reveal tick; partial uploads in the quota
  and their expiry; the clients' handling of a final upload refusal; sign-in for an enrolled
  device of a suspended account (allowed, decided 2026-11-16) and no new devices; then the
  offsite backups. Twice it produced a commit that does not build alone (`35fca85f` needs
  `cd92bc92`); it has been told to keep the tree clean between items.
- **D3** (`t3/identity-core-resolver`, `c1f28020`): the identity resolver's first slice in
  core, 30 fixtures, agreement tests, the bench inside its targets (cold resolve about 1.2 ms
  against 10). Seven SPEC QUESTIONS marked in the code for the orchestrator to settle. Under
  Hydrogen review (`i1-core-hydrogen.md`). Not merged.
- **D4** (`t3/identity-server-consumer-tests`, `b3ea98b7`): 55 tests pinning today's answers at
  IDENTITY §2's server rows; D2 merges it first thing in its second pass. It found one place
  where two routes answer differently (a kept chat readable through the messages route and
  hidden from search and blob reads) and eight server call sites missing from §2's table.
- **D5/D6** (env `-f`): the 2 M-op seed is at `F:\DunBuild\revisit-scratch\seed-2m` (3.73 GB,
  schema 27, sessions valid to 2026-12-15; six hours to make, 84 % of it in the notifier,
  whose drain per window grows with the history). The same thread is now finding and fixing
  why the notifier's cost grows with history size; it may add migration 0031.
- Decided by the orchestrator today, for the owner to overturn: no wire change for a device
  holding an op that has become hidden (the existing digest repair, per D-164); `age` and
  hand-rolled SigV4 with `hmac` for the offsite backups; an enrolled device of a suspended
  account still signs in, a new device is not enrolled; `welcome.read_only` is one string and
  `"upgrade_required"` wins over `"suspended"`.

### Overnight queue, 00:30 on 2026-11-17

Left running for the orchestrator's absence. Briefs are in
`F:\DunBuild\revisit-scratch\reviews\briefs\`; nothing below is merged or accepted yet.

| Lane | Where | Doing | Brief |
| --- | --- | --- | --- |
| D2 | integration checkout | Second pass: the catch-up fixes (`e5a59794` done), Astra's four findings, Hydrogen's fifteen, then merge `t3/seed-large-load-db`, then measure on migrated copies of the seeds (`seed-2m-m31`, `seed-500k-m31`). If a target is still missed it reports the evidence and stops | `d2b-…`, `d2c-hydrogen-findings.txt`, steer of 00:20 |
| D1 | `t3/stream-blobs-parallel-pushes` (`617b3b02` at 23:50) | Finding 6 fixed in the client engine (`c02ea715`). Queue: G5, uploads without the writer, G4, G6, G7, push sends out of the reveal tick, the `held` metric, `welcome.read_only` (server and engines, no UI), OPS §8, merge integration again, offsite backups | in its thread |
| D3 | `t3/identity-core-resolver` (`df3ab123`, R1 to R5 done) | Finish R6 to R8 and the bench; then a read-only loader of the resolver's inputs on the server and agreement tests against today's server functions. No call site switched, nothing stored | `d3b-…`, `d3c-identity-shadow.txt` |
| D7 | D4's checkout, new branch `t3/identity-client-consumer-tests` (env `-e`) | Tests only: pin today's answers at the Android rows of IDENTITY §2 | `d7-android-identity-tests.txt` |
| D8 | D6's checkout, `t3/seed-large-load-db` (env `-f`) | Scale audit on a copy of the 2 M seed: every statement whose cost grows with history, routes and jobs timed, what the cold archive (D-166) would remove; additive indexes only, in `0033_scale_indexes.sql`. Inventory lands in `F:\DunBuild\revisit-scratch\d8-plans.md` | `d8-scale-audit.txt` |

Done and waiting for the orchestrator: **D6**, `9c9a3d49` on `t3/seed-large-load-db`: the
notifier scanned `notification` once per delivered switch (250 ms at 2 M ops, 99 % of the
seeding time); `0031_notifier_scale.sql` adds one index, one reveal now costs the same with
300 000 notifications of history as with none. D2 merges it before measuring.

Reviews running (two per change, brief `rv-night.txt`): `e5a59794` by Astra
(`g3b-1b-astra.md`) and Hydrogen; `c02ea715` with the hand-resolved merge `35535d68` by Sol
(`d1-pump-merge-sol.md`) and Hydrogen. Hydrogen cannot write notes files: its findings are
in its task results.

Still to review before anything merges: D2's second pass after `e5a59794`, D3's R1 to R8,
D1's items after `617b3b02`, D8's indexes. Each by Hydrogen and a Codex model.

Migration numbers are provisional until merge (§3). Held by lane A so far: 0026 and 0027
(merged), 0029 (D1), 0031 (D6), 0033 (D8). Lane B: start at 0034.

Drive C: was at 2.5 GB free at 23:50 (lane B reported 1.96 GB at 17:30). Worktrees are 18 MB
each without `node_modules`, so removing them frees nothing; no lane may run `npm ci` in a
new checkout until the owner has freed space.

### State at 06:30 on 2026-11-17

Overnight results. Nothing below is merged into the integration branch unless it says so;
D2 is the integration checkout's one writer, so merges wait for a D2 item boundary.

- **D2** (integration branch): `76f5518a` (order-independent projectors, the witness narrowed
  and split from `scope_changing`; committed while builds were dying for lack of memory, gated
  since), `5333a3ee` (C2, the property test's generator widened), `606d7032` (file-backed tests
  clean up). Now on the catch-up redesign (`briefs/d2d-catchup-astra.txt`, both reviews of
  `e5a59794` found the same three high defects: revoked content published, never finishing
  with an unbounded spool, whole-scope refolds under the writer). Then the rest of the review
  lists, the server half of the same-batch rule, the `count(*)` in `/metrics`, then measure.
  Plan: `briefs/d2e-remaining.txt`; its running notes: `d2e-running-notes.txt`.
- **D1** (`t3/stream-blobs-parallel-pushes`): `d913992f` G5, `6b4e1be3` the dependent-op rule
  fixed after two reviews (starvation, not transitive, parent and dependent in one batch, every
  op blocking, restart order), `73fded2d` repair checked by digest, `5016ebe7` test cleanup,
  `1504c92a` uploads without the writer, `19469cfc` upload reservations and expiry, `6d89afa6`
  operator change and audit line in one transaction, `8f3d8d07` the web uploader's 507. Queue:
  `held` metric, push sends out of the reveal tick, `welcome.read_only`, OPS §8, merge. The
  offsite backups moved to D7.
- **D3** (`t3/identity-core-resolver`): R1 to R8 and Q5 fixed in eleven commits (`f43fb847` to
  `4bc03ef9`), 50 fixture cases, bench inside its targets (cold 1.1 ms, warm 1.0 ms, may_speak
  40 µs). Its list of what it built beyond §1.2/§1.3 is for the orchestrator to amend
  IDENTITY.md from (in its report). Now on the third pass (`briefs/d3c-identity-shadow.txt`:
  a read-only loader on the server and agreement tests), integration already merged in
  (`07a58619`).
- **D7** (was D4's checkout): Android tests at IDENTITY §2's rows done on
  `t3/identity-client-consumer-tests` (`85c1a15b`, `b24609b7`, `4ea98776`; 43 tests; tests
  only; to merge). Found seven places where Android disagrees with itself or the document and
  a dozen Android call sites missing from §2 (in its report). Now on the offsite backups (D-165)
  on `t3/offsite-backups` (`briefs/d7b-offsite-backups.txt`). It is told to report one conflict
  in D-165: the server holds only the public key, so it cannot itself restore and check a
  backup; the brief builds a server-side integrity check and an owner-run restore command.
- **D8** (`t3/seed-large-load-db`): scale audit of all 665 statements on a copy of the 2 M seed
  (`F:\DunBuild\revisit-scratch\d8-plans.md`). No index added: none turned a scan into a
  seek. Worst: message search 87 s for a common word; the author card 12 s per message;
  `count(*)` over `op` in `/metrics` 14.7 s cold; `oplog::digest` 3.1 s per 19 000-op scope.
  Cold archive (D-166): 98.8 % of `read.mark` ops are superseded (9.8 % of op rows) but none
  is older than 90 days in a 30-day seed. Backup of 3.73 GB takes 278 s, 228 s of it the
  throttle. Now **D9**: rewriting search and the author card with equivalence tests
  (`briefs/d9-scale-rewrites.txt`); the metrics count and the digest went to D2.

Reviews running (brief `rv-morning.txt`): M1 D3's second pass (Hydrogen; a Codex review to
follow when Codex has room), M2 D1's engine fixes (Hydrogen, Sol: `d1-pump2-sol.md`), M3 D1's
operator fixes (Hydrogen; Codex to follow), M4 `76f5518a` (Hydrogen, Astra:
`g3b-76f5-astra.md`).

Machine: memory ran out overnight (74 of 80 GB committed, most of it outside the builds);
every env script now caps parallel compiles (6 for the integration checkout, 3 elsewhere) and
sends temp files to `F:\DunBuild\tmp`. Tests had left 341 directories in the temp folder on
C:; cleared, and the tests now remove what they create.

### Morning reviews, 2026-11-17 (all eight done)

Every finding below was routed to the lane that owns the code; none is fixed yet.

- **M1, D3's second pass** (Hydrogen; Astra `i1-core2-astra.md`): two ways access is wider
  than the document allows (a deleted Contains type still applies through pref-only links; an
  empty expanded end does not make a row inactive), a legacy row without a group end not
  stopping the bridge, an exponential cycle search (display only), stage 3 missing the legacy
  authorship flag. D3 does them before continuing its third pass.
- **M2, D1's engine fixes** (Sol `d1-pump2-sol.md`; Hydrogen): the scan bound brings the
  starvation back past 2 000 blocked ops; the outbox order can still put a dependent before its
  parent (another tab taking over, same-millisecond clocks, a restart without `hlc_last`). D1
  is making the rule independent of outbox order and fixing the clock.
- **M3, D1's operator fixes** (Hydrogen, condensed in `briefs/d1c-operator-hydrogen.txt`; Sol
  `d1-operator2-sol.md`): quota bypass at completion and on `prove`, the upload holding the
  single Write lane, a same-hash interleave once it is released, the invite peek revealing
  suspension, expiry and partial-upload bounds, the CLI storing a handle, expiry forgetting a
  file it failed to delete.
- **M4, `76f5518a`** (Astra `g3b-76f5-astra.md`; Hydrogen): equal-HLC ties decided by arrival,
  winner queries growing with history and counting unapplied ops, reactions/read marks/
  attachments bumping the witness on every op (would keep catch-ups restaging), the
  invalidation default dropping nothing for unknown kinds, a role set before the join lost, a
  guest override before the channel's creation never applied.

### Lane A runs lane B too, from 2026-11-17 midday

Lane B's orchestrator account is out of usage until 2026-11-22; the owner told lane A to take
its work over. Lane B's handoff (`F:\DunBuild\revisit-scratch\laneB-handoff.md`, also on
`t3/revisit-lane-e` as `docs/handoff/revisit-lane-b-handoff.md`) stays the reference for
track E. Where lane B's work stood:

- `t3/revisit-lane-e` (`98f725b6`): E1 core, web, Android, the sixteen review fixes, the web
  key handles, the field classes, and stage 1's statements in code (E1a-3, 41 vectors anchored
  by Python). Side branches not yet in it: `t3/e1-seal-fixes` (web keyring, derive only the
  needed key, cost on handles) and `t3/seal-payload-classes` (whole-op sealing, the seven
  class fixes, Android Keystore seal key and keyring table). A DeepSeek task is cherry-picking
  them in and merging the integration branch in (`briefs/lb-integ2.txt`); no history rewrite,
  because the reviews below read commits by hash.
- None of that DeepSeek work had a review. Running now, two families each
  (`briefs/rv-laneb.txt`): L1 the fixes, handles and keyring (Hydrogen in four parts, Astra);
  L2 whole-op sealing and the class fixes (Hydrogen in two parts, Sol); L3 Android key
  storage (Hydrogen, Sol); L4 stage 1's statements (Astra now, Hydrogen after).
- Stage 1, round 5 (`t3/stage1-concurrency-crash-fixes`): group 1 committed (`1f2dd222`,
  D-306) before the account ran out; continued on Claude Opus (`briefs/e0b-r5.txt`).
- Stage 2 (E0c, `t3/rewrite-encryption-audiences`, Sol, `293ba081`..`583af76f`, D-310 to
  D-317): rewritten, awaiting its two reviews.
- Lane A's own: D2's catch-up redesign (`acfcdf6a`) and socket liveness (`11b45cd2`) are under
  review (`briefs/rv-midday.txt`, Hydrogen in two parts, Sol).

Merging `t3/revisit-lane-e` into the integration branch waits for those reviews and their
fixes, and for a D2 item boundary.

### Orchestrator handoff (from 2026-11-17 evening)

The current state of both lanes, every running task with its thread id, the owner's decisions of
2026-11-17 and the merge plan are kept in one living file outside the repo, appended as work moves:
`F:\DunBuild\revisit-scratch\ORCHESTRATOR-HANDOFF.md`. It is newer than every state block above.
A new orchestrator reads it right after this file.

## 9. Starting lane B

A new top-level T3 thread: provider **Claude Foxglove**, model **Fable 5.2**, the existing worktree
of §2, full access. First message:

> You are the lane B orchestrator for the Chorus REVISIT build. Read AGENTS.md, then
> `docs/handoff/revisit-lanes.md` on branch `t3/decisions-revisit-rearchitecture`: it is your
> contract. In this worktree run `git switch -c t3/revisit-lane-e t3/decisions-revisit-rearchitecture`.
> Write your thread id into §2 of that file, commit, and send `HELLO` to lane A (thread
> `43388fe1-ceab-4225-8c03-4c7e4d0f9a42`) with `t3_thread_send`. Then do what §8 of the contract
> says: first E0b, the revision of `docs/ENCRYPTION.md` for `docs/handoff/encryption-review-triage.md`,
> then track E from E1 in the order of `docs/handoff/revisit-plan.md` §3.3, delegating as §5 of the
> contract says. Do not edit `crates/chorus-server/` until lane A sends `MERGED G2`. Do not deploy.
