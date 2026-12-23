# Welcome capability acknowledgement fixtures

`welcome_caps/cases.json` pins the D-536 / SYNC §6.2 `welcome.enabled_caps` contract across
runtimes:

- `crates/chorus-core/tests/suite/welcome_caps.rs` parses every `welcome` into `Frame::Welcome`, checks
  `welcome_caps` (the core's field; absent or empty serializes away), refuses malformed
  `enabled_caps`, and checks the canonical sorted release helper against
  `ENABLED_CAPS_FOR_RELEASE`.
- `web/src/lib/sync/caps.test.ts` runs the pure web parser, support acknowledgement, writable state
  and writer gate (`caps.ts`) over the same cases, plus malformed, owner-change and real wasm-core
  refusal cases.
- `android/app/src/test/kotlin/garden/vayne/chorus/data/CapabilityAckTest.kt` runs
  `CapabilityAck` over the same cases, plus malformed, owner-change and real-core refusal cases.

Fields per case:

- `welcome`: a full `t: "welcome"` frame; `enabled_caps` is optional and absent on an older
  server (empty set, never the client's release list).
- `expect.welcome_caps`: what the core keeps from `enabled_caps` (exact strings; empty when
  absent).
- `expect.granted_caps`: the server acknowledgement for `device_account` on `server` (support
  only; a welcome naming another account grants nothing).
- `expect.ident4`: whether the server support acknowledgement `acknowledges("ident4")` is true.
- `expect.read_only`: the parsed `welcome.read_only` value (`null` when writable).
- `expect.writable`: whether the latest active welcome is writable (no `read_only`, right
  account); independent of capability acknowledgement.

A writable `welcome` (no `read_only`) alone grants nothing. A grant is never inferred from
`read_only` being absent, and never falls back to `ENABLED_CAPS_FOR_RELEASE`. It belongs to the
server and account whose welcome gave it; an account/server change, sign-out or erase clears it.
The server acknowledgement (`acknowledges`, `needsForOps`) is separate from the editor writer gate
`mayWriteCapability`: the gate also requires the latest active welcome to be writable, the client
build to state that capability in `hello.caps`, and no signed-out state. R2c keeps web and Android
`hello.caps` at `ident2` only; `ident4` is stated only in the writer-complete R2d1/R2e1 integration,
so `ident4` is never enabled by this client patch even when the fixture acknowledges it. Offline
with no acknowledgement for the current server/account stays disabled; after an acknowledgement,
going offline for that same server/account keeps the acknowledgement and writable state and gated
writes queue in the outbox as ordinary ops. A welcome on the current socket invalidates the
previous grant before core validation and installs a replacement only after core accepts it.
