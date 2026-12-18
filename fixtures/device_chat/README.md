# Device chat queries

Rust, wasm and UniFFI pass each case's `cfg` and `moment` to `identityResolve`.
Compare `chatAccess.visible` with `visible` and `maySpeak` with `speak`.
The tests exercise the default resolver and the device's list and composer view (IDENTITY §5.7).

A missing chat membership list means no limit. Explicit null, a scalar and a list containing
a non-string are malformed. All three must close both reads and speaking in either query mode.
This field is `moment.chats[id].listed`. The separate `query.listed` selects an audience query.

The runners are `device_chat_vectors` in core, the device chat test in the web identity suite,
and `deviceChatVectors` in Android's IdentityConformanceTest.
