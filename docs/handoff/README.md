# Handoffs

Plans and briefs that are still live. Finished batch handoffs and review reports were removed on
2026-11-05; read any of them with `git show a9c3c2e:docs/handoff/<file>` (`git ls-tree --name-only
a9c3c2e docs/handoff/` lists them).

| File | Why it is still here |
| --- | --- |
| `ui6-implementation.md` | UI6 open slices 3/4/5/6/11 |
| `ui7-android-polish.md` | UI7 open slices and the owner's ordering |
| `ui11c-privacy-buckets.md` | what UI11c (D-115) does and deliberately leaves out |
| `ui5-android-2026-10-28.md` | Figma gap list cited by `docs/UI_REDESIGN.md` |
| `opus-remote-2.md` | export bundle design (D-068, `export_job.rs`) in its appendix |
| `opus-remote-5.md` | paused PluralSpec implementation plan R30–R34 (D-077) |
| `revisit-plan.md` | draft plan from `docs/DECISIONS_REVISIT.md`: groundwork, encryption, identity model, federation; needs the owner's approval per phase |
| `encryption-review-triage.md` | verdicts on the 2026-11-15 independent review of `docs/ENCRYPTION.md`; the input to board row E0b |
| `identity-review-triage.md` | verdicts on the 2026-11-15 independent review of the `docs/IDENTITY.md` draft; the input to board row I0b |
| `d1-upload-answers-for-clients.md` | blob `HEAD`/`PUT` answers D1's server adds (bodyless `HEAD 507`, a final-chunk `403 suspended`) that the Android uploader must read before that server ships |
| `revisit-lanes.md` | the REVISIT build split into two orchestrator lanes: who owns which tracks, files and D-numbers, how slices are merged, which model does what |
