# `sync`: a lost chat, step by step

`access.json` (D-453, SYNC §6.5 "A lost chat"): what a device is sent when its account loses sight of a chat
and gets it back, and what it must answer, show and store. The device starts empty and states `caps`.

Each case is a list of steps. Do one, then save as the app does:

- `open`: with `again`, a new replica from what was stored (a restart, another tab taking over); with `clock`,
  connect with that reading.
- `closed`: the socket is gone.
- `frame`: read this frame at `now`; `out` is what the core wants sent.
- `create`: write this op at `device` time with these `random` bytes; `out` as above.
- `check`: `shown`, the message texts in view, sorted; `stored`, every stored row's id with its `seq` (negative or
  0: kept and hidden; null: not sent yet); `lost`, what the core tells the screens of the lost chats (`lostChats`).

Run by Rust (`sync/kept/tests/shared.rs`), web (`web/src/lib/sync/access.test.ts`) and Android (`LostChatTest`), each over
its own storage. The Rust test makes the file from the reference server: `CHORUS_FIXTURES_BLESS=1`, then
review the diff.
