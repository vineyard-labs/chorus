# Instructions for agents working on Chorus

Chorus is built by two AI agents taking turns — **Claude Opus 5.5** and **GPT-6-sol** — with a human
owner (Vayne) who answers product questions. Either agent may stop at any point because it ran out
of usage. Everything the next agent needs must therefore be **in the repo**, not in a chat.

## Read order (every session, before touching code)

1. `PROGRESS.md` — the **Now** section and your task's own line on the board, not the whole file.
2. `docs/DECISIONS_INDEX.md` — compact index of all settled decisions (look up full text in `docs/DECISIONS.md` by `D-xxx` only when touching a rule). **Do not re-litigate or re-ask these.**
3. The sections you need of the spec doc(s) for your task (the board names them), and of `docs/NOTES.md`
   for the traps in your area (`grep "^## " docs/NOTES.md` lists them). Search these; they are long.
4. `docs/OPEN_QUESTIONS.md` — if your task touches one, use the stated default and move on.
5. `docs/REPO_MAP.md` — where crates, test suites, clients, fixtures, and scripts live.

## The working loop

```
python scripts/t.py                # the tests of the files you have changed
python scripts/t.py search blobs:: # tests by name, in Rust, web and Android
python scripts/t.py --check        # type-check the whole Rust workspace, tests and wasm included
python scripts/verify.py --changed # the end of a task: every stage your work can affect
```

### When to run what (D-563)

| When | Run | Not |
| --- | --- | --- |
| While editing, and before each commit | `t.py`, green. `t.py --check` too when you changed a signature or type that other files use | `verify.py` in any form |
| At the end of a task (before a hand-off, review or merge), or after 10 commits if the task is longer: `t.py` says when | `verify.py --changed`, once | a full run |
| Before a merge into the integration branch or `main`, and before a deploy: once for the whole batch | `verify.py --android`, then `verify.py --perf` | once per lane, task or review round |

- A commit that only touches docs or `PROGRESS.md` needs no run.
- After a failure: fix, check that test with `t.py`, then repeat the run that failed, not a wider one. `--changed`
  counts from the last run that passed in this checkout and leaves out the stages nothing since then can affect.
- A review round's fixes are commits (first row). The run at the end covers them all.
- What passed stays passed: do not repeat a run on the same files, or because only docs changed since.

### How to run it

- The scripts share the machine between checkouts (`scripts/machine.py`): three runs at a time, one gate at a time,
  and as many compilers as free memory allows. "waiting for a place" is a queue, not a hang: do not kill it, start a
  second one, or go round it with a bare `cargo`, which takes all 12 threads and has run the PC out of memory.
- Both scripts set up the build environment and a target folder of this checkout's own: a plain shell is enough.
- Run both in the background when your tool has a time limit: a killed run stops its compilers and has to start over.
- Iterate with `t.py`, not with `verify.py` or `cargo test --profile gate`: an edit to a test result takes about
  a minute there (rebuild: 38 s server, 62 s core) and far longer on `gate`. Never `cargo -p`: it compiles a second
  copy of every dependency (`docs/NOTES.md`, "Sharing the PC"). It prints only failures; the log it names has everything.
- `verify.py` runs to the end and reports every failure at once. Fix them all, check each with `t.py`, then
  run it again.
- Do not edit a crate's sources while a build of it is running (`docs/NOTES.md`, "The compile cache").
- Keep modules small enough to read whole. A module's tests go in a `tests.rs` beside it. A new integration
  test joins a suite (`guards/`, `api/`, `sync/`, `storage/`, `identity/`; core's `suite/`), because each
  binary of its own costs a link. Only a test that reads process-wide state gets its own binary, and its
  header says why.

## The spec set

| Doc | What it owns |
| --- | --- |
| `docs/SPEC.md` | Product: concepts, features, what is v1 and what is later |
| `docs/DATA_MODEL.md` | SQLite schema, op catalogue, analysis views, naming conventions |
| `docs/SYNC.md` | Offline-first sync protocol, clocks, merge rules, convergence tests |
| `docs/API.md` | HTTP/WebSocket/SSE surface, webhooks, exports |
| `docs/NOTIFICATIONS.md` | Switch + chat notifications, privacy ceilings, delay/fuzz/digest |
| `docs/DESIGN.md` | Visual system, screen inventory, Basic vs Advanced settings |
| `docs/CLIENTS.md` | Android app, home-screen widget, web PWA specifics |
| `docs/OPS.md` | Running on the owner's PC over Tailscale, backups |
| `docs/POLLS.md` | Polls (UI3): poll definition, account-scoped votes, server-derived tallies (D-081, D-086) |
| `docs/HOME.md` | Chorus Home: one-click install on a home PC, home-wifi transport (D-071) |
| `docs/ENCRYPTION.md` | Encryption on the devices (track E, R10): threat model, plain and sealed fields, envelope, key tree and epochs, flows, sealing old history in place (D-170 to D-179) |
| `docs/IDENTITY.md` | The identity model (track I, R01–R06 with R08, R09): the resolver in `chorus_core::identity`, its consumers, remap and lineage, relations with effects, subsystems, blends, layers and locks, held changes, view conditions, the version gate (D-180 to D-195) |
| `docs/IDENTITY_STEP2.md` | Identity step 2 (D-533 to D-540): custom relationships, effects, holds and release — slices, dependencies, deploy pairings, D-443 choke points and scans, preview contract and exact owner-facing copy |
| `docs/REMAP_SHEET.md` | The remap screens, web and Android: every step and sentence, and the ops they write (`fixtures/remap_batch/`) |
| `docs/ACCESS.md` | The access model: `can(subject, action, object, now)`, the nine ordered gates, the reference evaluator in core, the one `access/` module, the differential test (D-445 to D-454) |
| `spec/` | PSDS, the open data format for plural systems (draft); its own decisions live in `spec/DESIGN_NOTES.md` |

If two docs disagree: DECISIONS > DATA_MODEL/SYNC (for data) > SPEC > the rest. Fix the loser in the
same commit and note it in the log.

## Handoff protocol

- **Starting a task:** `python scripts/board.py start <id> <you> "<next step>"` (or edit *Now* in
  `PROGRESS.md` by hand: task id, your name, date, next concrete step; mark it `[~]`). Commit.
- **Finishing an atomic piece:** `python scripts/board.py done <id> <you> "<log line>"` (ticks
  `[x]`, adds a log line); commit together with the work.
- **Stopping mid-task:** update *Now* → *Next concrete step* + *Notes* with: files touched, what is
  half-done, what the failing test says, what you were about to try. Commit even if the work is
  WIP (prefix the message `wip:`); never leave uncommitted changes.
- **Discovering something non-obvious** (a library trap, a platform limit, a reason a design had to
  change): write it into the relevant doc or `docs/NOTES.md`, not just the commit message.
- **Changing the spec:** add a `D-xxx` entry to `docs/DECISIONS.md` (what, why, who) and update the
  doc. Spec changes that alter user-visible behaviour need the owner's approval — add them to
  `docs/OPEN_QUESTIONS.md` and use the existing spec until answered.

## Engineering rules

- **Atomic commits**, conventional-ish prefixes (`feat(core):`, `fix(server):`, `docs:`, `test:`,
  `chore:`). One logical change per commit. Tests land with the code they test.
- **Each commit's own tests pass; the wider runs come at the end of a task and of a batch** ("When to run what"
  above, D-563). Merges and deploys need the full run with `--android` and the wall-clock budgets (`--perf`, which
  runs only them, one at a time, with the machine to itself; the gate's `-Perf`).
- **`chorus-core` is pure**: no IO, no clocks, no randomness except through passed-in parameters.
  Everything that must behave identically on server, Android and web lives there.
- **Conformance fixtures** in `fixtures/` are the cross-language contract (see SYNC.md §9). If a
  Kotlin or TypeScript fallback ever reimplements core logic, it must pass the same fixtures.
- **Never lose user data.** No destructive migration without a backup step; the op log is
  append-only; "delete" is a tombstone op; hard deletes happen only through explicit purge ops.
- **Pin versions.** Record pinned toolchain/library versions in `docs/DECISIONS.md` §Versions when
  you add them. Do not bump majors casually.
- **Performance budgets** in SPEC.md §9 are requirements, not aspirations. Add a bench or test when
  you implement something on a budget path.
- **Privacy invariants** in NOTIFICATIONS.md §5 are requirements. A follower must never be able to
  learn more (or earlier) through the API than through their notifications.
- **One choke point per rule (D-443).** Each question the server or core answers ("may this
  account read/see/speak here", "which message is this op about", "what is this thread's
  ancestry", "what state is this upload in and how is it recovered") has exactly one function or
  SQL generator that answers it. Every route, reader, job and client calls it; none re-derives it.
  Guard it with a test that scans the source and fails if the question is answered anywhere else
  (an allow-list names the one module), plus one table-driven matrix over every caller. A fix
  that patches one site of a rule instead of routing that site through the choke point is not done.
- **A registry of where user data lives (D-443).** Every table, column, file and directory that
  can hold user content (text, names, attachments, derived copies such as notification bodies,
  search indexes, export bundles, archive files) is declared once in a data-location registry.
  Purge, backup, restore, export and the backup verifier iterate that registry; a test fails when a
  schema or storage change adds user content that is not registered. Purges also scrub what the
  storage engine keeps after deletion (e.g. SQLite free pages) before the next backup.
- **Reserve numbers before using them.** While several branches run in parallel, take decision
  (`D-xxx`), open-question (`Qxx`) and migration numbers from the shared ledger named in the
  orchestrator handoff (REVISIT: `F:\DunBuild\revisit-scratch\NUMBERS.md`) and write your
  reservation there first; never pick "the next free number" from your own branch.
- Keep the UI cozy and quiet: fewer controls in Basic, everything else behind Advanced
  (DESIGN.md §6). When unsure whether an option is Basic, it is Advanced.

## Environment notes (owner's machine)

- Windows 11, PowerShell + Git Bash. Since 2026-10-31 the server runs on `ns2-up-net-nz` (Linux,
  public behind Caddy, D-094/D-095): deploy with `scripts/deploy-linux.ps1`, not `deploy.ps1`.
  SSH to it is tailnet-only (`ssh root@ns2-up-net-nz`). The PC's own install is a stopped fallback.
- Android device is a Samsung phone. `JAVA_HOME` may point at an old JRE — use Android Studio's
  bundled JBR for Gradle.
- Agents must not install Windows services or change system settings; write the script and tell
  the owner to run it.
- The public repo follows the owner's house standard (README skeleton, MIT, disclosure card) —
  see README.md.
