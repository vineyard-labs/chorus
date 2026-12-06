# Lane B handoff (track E, encryption), 2026-11-16 ~16:30 Manila

Written by the lane B orchestrator (claude-fable-5.2, then claude-opus-5.5) for whoever takes
lane B next. Read `AGENTS.md`, then `docs/handoff/revisit-lanes.md` (the contract between the two
lanes: §1 dependencies, §2 who owns what, §4 how the threads talk, §5 which model does what and
what each has been good at, §8 lane B's next step), then this file. This file is the newest state;
where §8 of the contract disagrees, this file wins until §8 is updated.

## 1. Where things are

| What | Where |
| --- | --- |
| Lane B's T3 thread (orchestrator) | `6c58be75-405d-49ec-b3be-9cd019d3fac1` ("Build Track E Encryption") |
| Lane A's thread | `43388fe1-ceab-4225-8c03-4c7e4d0f9a42`; talk with `t3_thread_send`, `mode: "queue"`, first word `READY`/`CONTRACT`/`ASK`/`DOWN` (contract §4) |
| Lane B's checkout | `C:\Users\pcuser\.t3\worktrees\Chorus\t3-3be954fe-e05516ad7f6e1ce8`, branch `t3/revisit-lane-e` |
| Integration branch (lane A writes it) | `t3/decisions-revisit-rearchitecture` |
| Side worktrees (DeepSeek) | b2: `…\t3-a7231a85-b21989915849de1c`, branch `t3/e1-seal-fixes`, env `F:\DunBuild\chorus-env-revisit-b2.ps1`; b3: `…\t3-bfe0de71-43ec1094d6083e1a`, branch `t3/seal-payload-classes`, env `-b3.ps1`; `-b4.ps1` exists, unused |
| Env script for lane B's checkout | `F:\DunBuild\chorus-env-revisit-b.ps1` (dot-source before any cargo or gradle) |
| Gate | only through `& F:\DunBuild\chorus-gate.ps1 -EnvScript <env> -Changed t3/decisions-revisit-rearchitecture -Log <log> -Holder <name>` (machine-wide lock; never `verify.py` directly). `--changed=main` would select every stage; lane B always uses the integration branch as base |
| Reviews, briefs, logs | `F:\DunBuild\revisit-scratch\reviews\` (review notes), `…\reviews\briefs\` (shared briefs: `ds-common.txt` how DeepSeek works here, `e1-code-review-common.txt`, `stage1-review-common.txt`, `e1-fixes.txt`), `F:\DunBuild\revisit-scratch\laneB-*` (gate logs, measurements) |
| Design | `docs/ENCRYPTION.md` (status table at the top), decisions in `docs/DECISIONS.md` (lane B: D-170 to D-179, D-220 to D-259, D-300 onward), every review's triage in `docs/handoff/encryption-review-triage.md` |
| Board | `PROGRESS.md`, track E rows (E0b to E0e, E1 to E8). Lane B never runs `board.py start` (it rewrites lane A's *Now*); mark rows `[~]` by hand; `board.py done` is fine |

Commit identity for every commit: `git -c user.name="Vayne Altapascine" -c user.email=vaynealtapascine@proton.me commit …`, message ending with a `Co-Authored-By:` line for the model that wrote it. Never set git config.

## 2. The design: signed off in stages

Three full revisions of `docs/ENCRYPTION.md` (E0b rounds 1 to 3) each closed what review found
and opened as much again, always in two places: whose word a device takes about its account's
structure after a root change, and the space key chain. Since 2026-11-16 the design is signed off
in stages, each before the build step that needs it (table at the top of the document and in the
triage file):

| Stage | Covers | Before | State |
| --- | --- | --- | --- |
| 1 | roots, devices, recovery with the code, reset, version gate, private data under `P` | E2, E3 | Rewritten (round 4, D-300 to D-305, commits f949745c…2bca4f86 before the rebase). Reviews: Hydrogen part B done (below); Hydrogen part A and Codex Astra running |
| 2 | audiences, whose word counts, cards, other accounts' keys | E4 | Being rewritten by Codex `gpt-6.1-sol` (E0c, D-310 to D-319) in its own worktree |
| 3 | spaces (the space key chain) | E5 | Not signed off; direction written in the triage file |
| 4 | sealing in place, friends, tokens | E6 to E8 | Not re-reviewed since round 2 |

Reserved decision numbers: **D-306 to D-309 for stage 1's next revision**, D-310 to D-319 for
stage 2 (E0c), D-320 onward free. Lane A owns D-180 to D-219 and D-260 to D-299.

### Stage 1's first review result (Hydrogen, part B: flows) — `reviews\stage1-h-b.md`

No finding breaks the claim. Six "will not build as written", three "weakens", all about
concurrency and crash order, which I judge real and fixable in one more revision (round 5):

1. Two devices rotating the root at once (two sign-outs; a recovery's sign-out racing another
   device's rotation): the server keeps one root per epoch, and nothing says what the loser does.
   Needed: the loser adopts the winner and rewrites its own change (revocations, a new recovery
   code anchored at the new epoch) as the next epoch; a recovering device checks for newer roots
   before revoking other devices.
2. Sign-out calls `POST /devices/{id}/revoke` before writing the new root, so a crash between them
   leaves the old root in use. Needed: persist the pending sign-out locally first; push the root,
   then revoke; retry both after a restart (as §5.9 already does for the root).
3. Approval writes `key.device` and the `key.wrap` with its `proof` separately; a crash between
   them lets another device write a wrap with no proof, which the approved device refuses. Needed:
   one op, or both persisted before either is pushed.
4. A reset's `epoch` number is not stated; §5.7 step 3's "the code was replaced" check does not
   say how it treats a reset root; the revocations after a reset are not persisted across a crash.
5. `welcome.read_only = "upgrade_required"` is described both as read-only for the account and as
   refusing only pushes into sealed scopes; and §9.1's `upgrade_required` versus §9.2's
   `must_seal` for a plain member of a sealed space. Pick one meaning and say which check runs
   first. (Lane A's agreed shape: one string field, absent when the account may write; values
   `"suspended"` and `"upgrade_required"`; **`"upgrade_required"` wins when both apply**.)
6. Two devices of a plain account set it up at once: the loser retries `epoch 1` for ever.
   Needed: on a refused `epoch 1`, drop the local setup and go to approval.
7. (weakens) The maker of a Link cannot tell "redeemed, then a rotation happened" from "expired
   unused"; it should keep the link key until it verifies the linked device in a roster or the
   server says the link expired.
8. (weakens) Check whether §4.2's "any device that sees a newer root with no wrap to itself asks
   to be approved" already covers an approved device left out of a rotation (the reviewer did not
   read that part of §4.2; I think it does).
9. (weakens, wording) A device that was offline at a sign-out can be shown a forged next root by
   the signed-out device with the operator, and seals under it: a freshness limit. Making a new
   recovery code closes this only for later recovery. §5.6 and §1.3 must say so exactly.

### Stage 1's second review (Codex Astra, all of stage 1) — `reviews\stage1-astra.md`

Also nothing that breaks the claim: 3 "will not build as written", 1 wording. It confirms
Hydrogen's point 1 independently and adds two:

- A1 (= Hydrogen 1): a lost root race drops the pending sign-out or new recovery code. Keep the
  intent (revocations, code replacement) until an adopted root satisfies it; rebase and retry.
- A2: §4.2's "no record on the way differs from one the device has already seen for that epoch"
  pins an epoch to whatever the device saw, including its own losing proposal or an unverified
  record the operator showed it, so it can refuse the real winner. Pin only an *adopted* root,
  identified by stated fields (not raw bytes: either `s` verifies).
- A3: recovery cannot follow a chain where a recovery key's re-addition skipped an epoch (made
  under e, missed by e + 1, re-added under e + 2). §5.7 requires a recovery wrap at every epoch.
  Fix: verify the signature chain forward from the anchor, open the newest root wrapped to the
  recovery key, and walk `prev` down, as devices do; a missing intermediate wrap is not "the code
  was replaced".
- A4 (wording): §4.8's `key.recovery.private` still says "PKCS#8"; it is the framed recovery
  secret of §4.9.

Astra also confirmed the operator cannot get a key by any path it tried (list in its "Walked"),
and that marking a device inactive can evict it for good when its adder is gone and no code
exists: the text already accepts that ("costs it access"); keep it stated in §1.3.

### Stage 1's third review (Hydrogen part A: devices and records) and round 5

`reviews\stage1-h-a.md`: no finding breaks the claim; 3 will not build, 2 weaken, 2 wording
(setup and reset devices have no `key.device`; `key.recovery` keyed by `kind` overwrites;
`recovery` entries can be stripped from a root; `key.device` epoch check against a Link race;
`key.token.root` kid or epoch; sorted-list checks; the inactive-device eviction limit).

**All three stage 1 reviews are in: none found a way for the operator to get a key; about
fifteen concurrency and crash-order gaps.** Round 5 is running ("E0b round 5: stage 1 of
ENCRYPTION.md, fixes from its three reviews", Claude Opus, its own doc-only worktree, D-306 to
D-309, notes in `F:\DunBuild\revisit-scratch\e0b-r5-notes.md`). Its brief records the
orchestrator's decision on every finding (intent kept and retried after a lost race; adopted
roots only pin an epoch; root before session revoke; approval's two records as one; reset epoch
= newest + 1; roster plus registered seal key is enough for setup and reset devices;
`key.recovery` by rid; recovery walks forward by signatures then down by `prev`;
`upgrade_required` makes a device fully read-only and is checked before `must_seal`).

**Next for stage 1:** when round 5 reports, cherry-pick its commits onto `t3/revisit-lane-e`
(docs only; conflicts only in `DECISIONS.md`, rows in number order), then a short re-review of
the changed paragraphs only, by Hydrogen and by Astra, then tick E0b
(`python scripts/board.py done E0b …`) and start E2. If the re-review finds new faults of the
same kind, stop revising and ask the owner whether to simplify (one device does every sign-out;
concurrent rotations refused rather than merged).

## 3. The code (E1): what exists

All of this passed the gate through the lock, in its own branch:

- **Rust core** (`crates/chorus-core/src/seal/`, `src/keys/`; ciphers behind the cargo feature
  `seal`, which `chorus-ffi` turns on and `chorus-wasm` does not): encodings, associated data,
  Padmé padding, the envelope (`k` and `w`), files, HKDF labels, key ids, symmetric and ECIES wraps,
  HMAC, ECDSA, Shamir, the recovery code; anchored on published answers (RFC 5869, RFC 4231, GCM,
  RFC 6979, NIST ECDH) and on independent Python answers (`tests/seal_known_answers.rs`).
- **JSON api** at the end of `crates/chorus-core/src/api.rs` (`// ---- sealing …`), dispatched by
  `tests/fixtures.rs`; about 120 vectors in `fixtures/crypto/` (README there says what anchors
  them).
- **Web** `web/src/lib/seal/` on WebCrypto, written from the document, not from the Rust code; it
  reproduces every vector. Since E1g it works on non-extractable `CryptoKey` handles (`SealKey`,
  `ExchangeKey`, `SigningKey`); raw keys only in the vector adapter `raw.ts`. `sw.ts` is the
  service worker's standalone opener.
- **Android**: UniFFI exports of every sealing function and `SealConformanceTest` running every
  vector.
- **Field classes** (E1d-1): `seal/classes.rs`, which path of every op kind is sealed and under
  which rule; coordinates and bound values; `classes_*` vectors. Its author's list of where §2.2
  and the op catalogue disagree is in the E0c brief (stage 2 settles it).
- **Review fixes**: two families reviewed E1's code (`reviews\e1-code-*.md`); 16 fixes, test first
  (`reviews\briefs\e1-fixes.txt`), all done on `t3/e1-seal-fixes`.
- **Measurements** (E1f): `F:\DunBuild\revisit-scratch\laneB-e1f-measurements.md`. Native is well
  inside every budget. Web: a 100-key ring was over the reconnect budget before the handle API
  (being re-measured); a sealed short message is 2.28× its deflated plain form on the wire (over
  the design's 2× estimate; options being measured); the opening JS is at 294 of 300 KB gz and the
  seal module needs about 12 KB (analysis running); a file costs about 2.6× its size in memory
  while being sealed whole.

### Web keyring and the opening bundle (b2, done at `ecd6dff6` on `t3/e1-seal-fixes`)

- `web/src/lib/seal/keyring.ts` (IndexedDB `chorus-keys`: `keys`, `device`, `pins`,
  `sealed_scopes`; `eraseAll` clears then deletes) and `keyring-read.ts` for the service worker.
  Tested only against an in-memory backend: the real IndexedDB path, the blocked delete and the
  worker's second connection need a browser check. Sign-out (D-152) must call `eraseAll()` beside
  `sync/erase.ts`'s `wipe()`.
  *Superseded at the E1 merge into integration (2026-12-06):* the keyring's records are rows of the
  replica database's `kv` (`seal-key:`, `seal-device`, `seal-pin:`, `seal-scope:`), written only
  through persist's fenced `write` (D-481); `chorus-keys` and `eraseAll` are gone, and `wipe()`
  takes the keyring with the rest (NOTES "E1 merge: the web keyring is fenced").
- `F:\DunBuild\revisit-scratch\laneB-bundle-analysis.md`: the opening JS is 294.8 of 300 KB gz;
  the seal module (~12 KB gz) cannot be loaded after the first frame (the first render of a sealed
  name needs it). Making `Trash` and `Search` lazy frees 12.5 KB gz at no visible cost; the chat,
  friends, members, fronting sub-pages and journal furniture together would free ~122 KB. These
  are app-wide web changes: send lane A a `CONTRACT` naming the files before E2 wires the seal
  module into the app.
- **Drive C: was down to 1.96 GB free** at 17:30 on 2026-11-16 (lane B's three worktrees use
  ~140 MB each; the rest is not lane B's). Check `(Get-PSDrive C).Free` before starting a
  worktree task; tell lane A and the owner if it is under 2 GB.

## 4. Running and queued work (all report back to lane B's thread)

DeepSeek (OpenCode `opencode-go/deepseek-v4.1-flash`, `variant: high`) runs long without help and
has generous limits; give it exact outcomes, the files it may touch, the commands, and "stop and
report after two failed attempts". It asks before overwriting another agent's work and reports its
own slips. Codex windows are short and shared by both lanes. Hydrogen (Antigravity
`gemini-4-hydrogen-xhigh`) reviews well when given under about 500 lines and told to append to a
notes file; double-check every finding. The owner's rule: critical work (anything in track E) is
reviewed by Hydrogen and by a Codex model, independently, before `READY`.

| Thread (title) | Model | Doing now | Queued after it in the same thread |
| --- | --- | --- | --- |
| "E1 integration: take the fixes, handles and classes branches…" (lane B's checkout) | DeepSeek | cherry-pick `t3/e1-seal-fixes` and `t3/seal-payload-classes` onto `t3/revisit-lane-e`; wasm and FFI exports of the four classes functions; one rebase onto the integration branch; measurements into `docs/NOTES.md`; gate with `--android` | (1) copy this file to `docs/handoff/revisit-lane-b-handoff.md` and point §8 at it; (2) E1a-3: stage 1's statements in code (root statement and MAC with roster, `device`, `recovery`, `token`, `linked`, approval tag, per-holder request tag, proof, recovery secret, fingerprint, `seal_sig`) on Rust, web and Android, with a Python anchor |
| "E1 fixes from the two code reviews (worktree b2)" | DeepSeek | E1f-2 (the keyring and bundle analysis are done, above) | then nothing queued; E1f-2: web cost on handles again, a fix if a 100-key ring is still slow, and wire-size options |
| "E1d-1: which payload fields are sealed…" (worktree b3) | DeepSeek | E1d-2: `seal::op::plan`, `finish`, `open`, `check` for a whole op, `authors`/`attachments` immutable on edits, a round-trip property test | E2-prep (Android): the seal key in the Keystore and the keyring table in SQLCipher |
| "E0c: stage 2 of ENCRYPTION.md…" (its own doc-only worktree) | Codex `gpt-6.1-sol` high | the stage 2 rewrite; notes in `F:\DunBuild\revisit-scratch\e0c-notes.md` | — |
| "E0b round 5…" (its own doc-only worktree) | Claude Opus | stage 1 fixes from its three reviews | — |

Both reviews of `seal/classes.rs` are done (`reviews\e1d-classes-h.md`, `reviews\e1d-classes-astra.md`).

The Hydrogen review of the classes (`reviews\e1d-classes-h.md`) found three faults, confirmed
against §2.2 by the orchestrator: `pref.set` `value` sealed even for the keys the server reads
(it must stay plain for `notify_*`, `share_*`, `follow_ceiling`, `member_subsystem:*`,
`authorship_front:*`, `members.view`); `post.attachment` under `Attached` instead of `Item`;
`post.create.sent_offline` unclassified because the completeness walk never generates it. The
b3 thread was told to fix all three, test first, right after its current E1d-2 group; those
commits are on `t3/seal-payload-classes` after the five the integration task takes, so take them
in the next batch. Astra's review (`reviews\e1d-classes-astra.md`) agreed on the first two and
added four, also sent to the b3 thread: a payload key containing a dot (`{"quote.text": …}`)
bypassed sealing entirely because `seal::op` dropped paths it could not resolve (the most
serious: `classify` must refuse such keys and `seal::op` must never skip a sealed path); a
feed's `in:` operand leaks a typed channel name; null containers (`poll: null`, a member-state
clear) were refused; and the completeness tests only prove hand-written samples. Check every
one is fixed, with a vector, before the classes go into `READY`.

**Not yet started, and owed before `READY` for E1:** a short review by both families of the 16 fixes and the
handle API (the diff `git log` shows on `t3/e1-seal-fixes`).

## 5. How to take the side branches in

Each side worktree commits on its own branch; lane B's branch takes them by cherry-pick (the
integration task is doing the first batch). For later batches: `git log --oneline
t3/revisit-lane-e..<branch>`, cherry-pick oldest first, keep both sides in `api.rs`,
`tests/fixtures.rs`, the web and Android `fn` tables and `fixtures/crypto/README.md`, then rebuild
the web core and the Android bindings (`scripts/build-web-core.ps1`,
`scripts/build-android-core.ps1`, both git-ignored outputs) and gate. A fresh worktree needs `npm
ci` in `web/` and both build scripts before its first gate, or the Android stage fails with
"Unresolved reference 'uniffi'". Blessing fixtures (`CHORUS_FIXTURES_BLESS=1`) rewrites files in
every fixture folder: stage only the files you meant to change. When a side worktree has nothing
left to do and its branch is taken, remove it (`git worktree remove`) to free C:, which is small.

When rebasing lane B's branch onto the integration branch, `docs/DECISIONS.md` conflicts on every
lane B decision commit; resolve by keeping both sides' rows in number order (a small script did
this before: take every `| D-n |` row from both sides, sort by n, fail on a duplicate n).

## 6. Agreements with lane A (do not re-ask)

- Lane B may edit server files after naming them in a `CONTRACT` message; `crates/chorus-server/src/app/sync.rs` and `app/paged.rs` are being changed by lane A: wait for their `MERGED` before touching them (E2's `hello` capability and the version gate need them).
- An op kind that changes which earlier ops an account can see (key epochs, sealing in place, the version gate hiding ops from a device) must be added to `digests::visibility_changing` and its rule table, with a `CONTRACT` to lane A.
- Migrations: lane B's first is 0032 or later, numbered at the rebase before `READY`.
- `welcome.read_only`: as in §2 point 5 above.
- `card.set` must carry lane A's heir selector (plain) and a row key that tells selectors apart; `front.change` v2 seals `annotation` at `entries.<subject_type>:<subject_id>.annotation` (both in the E0c brief).
- "E2 before I2" and "E3 before I3" are the only orderings lane A waits on; I4 onward waits for stage 2 where it touches cards. Staged sign-off is accepted.
- Lane A fixed the restore-validation hole lane B found (f809eadb).

## 7. Order of the next steps

1. When the integration task reports: read its conflicts and counts; check the gate log; check `git log t3/decisions-revisit-rearchitecture..t3/revisit-lane-e` is what you expect.
2. When the three stage 1 reviews are in: triage them into `docs/handoff/encryption-review-triage.md`, then round 5 (D-306 to D-309), then a short two-family re-review, then tick E0b.
3. When the classes have both reviews and the fixes and handles their short review: send `READY <sha>` for E1 to lane A with the bundle sizes from the gate log and a board log line (`python scripts/board.py done E1 …` only when E1's §11.1 row is met: every vector on Rust, wasm in Node, UniFFI in the JVM and WebCrypto; E1a-3's statements and E1d-2's whole-op functions are part of it).
4. When E0c reports: cherry-pick its doc commits, send it to Hydrogen in bounded parts and to Astra, triage, revise once; do not let stage 2 take more than two rounds without asking the owner.
5. E2 (stage 1 in the product): plan it as slices for DeepSeek once stage 1 is ticked: server ingest of `key.root`/`key.device`/`key.wrap`/`key.recovery` with their checks (a `CONTRACT` first, naming the files), `PUT /devices/seal-key`, the version gate (after lane A's `MERGED` on `app/sync.rs`), client setup, link, approval, recovery and sign-out on web and Android, each with a two-family review.
6. Stage 3 (spaces) design after stage 2 is ticked; it is the hardest part, so give it Codex `gpt-6.1-sol` or Claude Opus with the triage file's direction, and two reviews per round.

## 8. Traps learned this session

- A child whose provider hits its limit is resumed automatically when the window resets, and may
  then write into a checkout someone else is using. Tell every resumable task who else may be in
  its checkout, and keep one writer per checkout.
- The Claude Foxglove window lasted about 45 minutes with one Opus child plus the orchestrator.
  Commit-after-each-group briefs are what saved work when it ran out.
- `verify.py --changed` with no base compares against `main` and selects every stage on these
  branches.
- A timing test in `crates/chorus-server/tests/search.rs` (`sparse_current_view_50k…`, 150 ms)
  fails when the machine is busy; the gate lock exists for that. Run it alone twice before
  believing it.
- Heredocs with apostrophes inside a `python - <<'EOF'` in Git Bash end early; write longer
  scripts to a file in the scratchpad and run them.
