# Sealing conformance (ENCRYPTION.md §3 and §4.9)

These are the vectors for track E's envelope, associated data, padding, wraps, files, codes and
sharing: the bytes `docs/ENCRYPTION.md` fixes in §3 and §4.9. They use the normal
`{description, fn, args, expect}` fixture format and run with
`cargo test -p chorus-core --test fixtures --features seal` (also part of the verification gate).
They are the cross-language contract, so the Rust core, the wasm core, the UniFFI bindings and
the WebCrypto implementation must all produce the same `expect` for the same `args`.

Every byte string in an argument or result is base64url **without padding** (the RFC 4648
alphabet with `-` and `_`, no `=`, no whitespace, and the unused low bits of the last character
zero). Decoding is strict, so each byte string has exactly one text. A `null` or absent `context`
means no context bytes.

Errors are stable short codes, not messages: `bad_base64`, `bad_length`, `bad_padding`,
`bad_envelope`, `newer_version`, `typo`, `bad_code`, `no_key`, `open_failed`, `bad_key`,
`bad_point`, `redraw`, `bad_signature`, `bad_file`, `bad_header`, `bad_size`, `not_enough`,
`no_subset`, `unknown_label`, `unknown_purpose` and `too_long`, plus `bad_input` for malformed
arguments. In this folder an expected error must match the code exactly; in the other folders any
error is accepted. Cases whose `fn` needs the `seal` feature are skipped, not failed, when the
feature is off.

Randomness is always passed in, because core never draws any. The vectors therefore fix it:
nonces are 12 bytes of one repeated byte (`a1`, `b1`, …), file prefixes are seven bytes of `07`,
Shamir coefficients are the stated byte ranges, and ephemeral P-256 keys are 31 zero bytes
followed by `01`, `03` or `04` (every such scalar is a valid private key). Envelope content keys,
audience keys and secrets are 32 bytes of one repeated byte (`11`, `22`, …), and the values sealed
are small fixed strings. The private keys are the smallest valid scalars, so a WebCrypto
implementation can rebuild the same public keys and signatures; core signs deterministically
(RFC 6979), so `sig_sign` is fixed bytes while a WebCrypto signature only has to verify.

| `fn` | Arguments | Result |
| --- | --- | --- |
| `seal_padded_len` | `len` (bytes) | The padded length of `len` (§3.4) |
| `seal_is_padded_len` | `n` | `true` when `n` is a length padding can produce |
| `seal_pad` | `plain_b64` | The padded bytes of the plaintext |
| `seal_unpad` | `padded_b64` | The plaintext of padded bytes; `bad_padding` otherwise |
| `seal_ad` | `{scope, table, row, path, bound: [[name, value], …]}` (JSON text) | The associated data of §3.3, each bound value taken as its canonical JSON text; `bound` may be absent or `null` |
| `seal_envelope_check` | envelope (JSON text) | `{form: "k", kids: [kid], nonce, ct_len}` or `{form: "w", kids: [kid, …]}` in list order; the parse error's code otherwise |
| `seal_wrap_ad` | `what`, `to`, `context_b64` | `"chorus-wrap/1" 0x00 lp(what) lp(to) lp(context)` |
| `seal_mac_statement` | `purpose`, `account`, `fields_b64` | `"chorus-mac/1" 0x00 lp(purpose) lp(account) ‖ fields` |
| `seal_sig_statement` | `purpose`, `account`, `e`, `fields_b64` | `"chorus-sig/1" 0x00 lp(purpose) lp(account) u32be(e) ‖ fields` |
| `seal_kid_public` | `spki_b64` | `kid(Q)` = the first 16 bytes of SHA-256(SPKI), base64url (22 characters) |
| `seal_recovery_code` | `secret_b64` (16 bytes) | The recovery code: twelve BIP-39 English words, one space between them (4.9, D-342) |
| `seal_recovery_code_decode` | `typed` | The 16 secret bytes; `typo` for anything that is not twelve words of the list with the right four checksum bits |
| `seal_shamir_split` | `secret_b64` (32 bytes), `t`, `n`, `random_b64` (32·(t − 1) bytes) | The `n` shares in x order, each `u8(x) ‖ y` (33 bytes) |
| `seal_shamir_combine` | shares (JSON array of base64url) | The secret, over exactly the shares given; `not_enough` when the list is empty |
| `seal_file_plan` | `len`, `prefix_b64` (7 bytes) | `{padded_len, blob_len, chunks: [{index, last, nonce, plain: [start, end], blob: [start, end]}]}` |
| `seal_hkdf` | `input_b64`, `label` | 32 bytes of HKDF-SHA256 with an empty salt and that label; `unknown_label` for another text |
| `seal_kid` | `secret_b64` | `kid(S)` = the first 16 bytes of HKDF(S, `chorus/v1/kid`), base64url (22 characters) |
| `seal_keypair` | `scalar_b64` (32 bytes) | `{pkcs8, spki, point, jwk, jwk_public}`; `redraw` for zero or a scalar at or above the curve order |
| `seal_seal` | `{key, nonce, ad, value}` (JSON text) | The `k` envelope of the value's canonical JSON text |
| `seal_seal_multi` | `{content_key, nonce, ad, value, audiences: [{key, wrap_nonce}, …]}` (JSON text) | The `w` envelope, its list sorted by key id |
| `seal_open` | `{envelope, keys: [b64, …], ad}` (JSON text) | The opened value itself; `no_key` when none of the keys is named, `open_failed` when the bytes or the associated data are wrong |
| `seal_wrap` | `{key, nonce, secret, what, to, context}` (JSON text) | A symmetric wrap (80 characters for a 32-byte secret) |
| `seal_unwrap` | `{key, wrapped, what, to, context}` (JSON text) | The secret; `open_failed` when the `what`, `to` or `context` differs |
| `seal_ecies_wrap` | `{ephemeral, nonce, recipient_spki, secret, what, to, context}` (JSON text) | An ECIES wrap (167 characters for a 32-byte secret, 168 for 33) |
| `seal_ecies_unwrap` | `{private_pkcs8, wrapped, what, to, context}` (JSON text) | The secret; `bad_point` when `E` is not on the curve |
| `seal_mac` | `key_b64`, `statement_b64` | HMAC-SHA256 of the statement, 32 bytes |
| `seal_mac_verify` | `key_b64`, `statement_b64`, `tag_b64` | `true` when the tag matches, in constant time |
| `seal_sign` | `private_pkcs8_b64`, `statement_b64` | ECDSA P-256/SHA-256 `r ‖ s`, 64 bytes, deterministic |
| `seal_verify` | `spki_b64`, `statement_b64`, `sig_b64` | `true` when it verifies, `false` when a well-formed signature does not; `bad_point`/`bad_signature` for a malformed key or signature |
| `seal_file_seal` | `{file_key, thumb, prefix, plain}` (JSON text) | `{blob, size, hash}`, `hash` the SHA-256 of the blob |
| `seal_file_open` | `{file_key, thumb, blob}` (JSON text) | The plain file; `open_failed` when a chunk does not open, `bad_header`/`bad_size`/`bad_file` for a malformed blob |
| `seal_classes` | `kind` | `[{path, rule, field}]`: the kind's sealed payload paths and the rule naming their key, sorted by path (2.1) |
| `seal_classify` | op (JSON text: `{kind, scope?, entity_id?, account_id?, payload?}`) | `{sealed: [{path, rule, field}], plain: [path]}` for that payload, concrete paths (an array element by its id, else its index), both sorted (2.2) |
| `seal_coordinates` | op (JSON text), `path` | `{scope, table, row, path}`: where that sealed value lives (3.3) |
| `seal_bound` | op (JSON text), `path`, creating op (JSON text `{account_id, payload}`, or empty) | `[[name, value], .]`: the plain values the envelope binds, in 3.3's order, `null` where absent; an edit's creating op supplies the item's values and its account |
| `seal_op_plan` | op (JSON text), creating op (JSON text `{account_id, payload}`, or empty) | `{input, slots: [{path, rule, field, coordinates, bound, ad, canonical}]}`, the slots sorted by path: what to seal in that op, each value's associated data and its canonical JSON text unpadded (`seal_k`/`seal_w` pad once) (3.3, 3.4). `input` is core's digest of the op and creating op planned, handed back to `seal_op_finish`. A record the reader would refuse once sealed (a limit of 3.3 or 8.3 measured over the whole record, already-sealed fields and the smallest envelope of each slot included) is `bad_input` |
| `seal_op_reseal` | op (JSON text), creating op (as for `seal_op_plan`) | `seal_op_plan`'s answer, for 8.2's `stale_key` retry: the op's plaintext reseals exactly as it plans (`ops_reseal_plain_message`), and an op that still holds an envelope or a later-version field at a sealed path is `bad_input` (`ops_reseal_sealed_refused`, `ops_reseal_partly_sealed_refused`): a writer without keys cannot vouch for an envelope already sealed |
| `seal_op_finish` | op (JSON text), creating op (as for `seal_op_plan`), `{input, slots: [{path, envelope}]}` | The op with each envelope at its path. An `input` that is not the plan's digest of this op and creating op, a slot list that does not name exactly the planned paths, and a finished record any reader would refuse are `bad_input` |
| `seal_op_open` | op (JSON text), creating op (JSON text `{account_id, payload}`, or empty), keys (`{"<rule>": [b64, .]}`, `{"audience:<field>": [. .]}`) | `{ok: true, op, locked?, newer?}` or `{ok: false, failures: [[path, code], .]}`. On success every sealed path holds the opened value or `null`; `locked` names the paths no held key opens and `newer` those whose envelope is a later version, so a reader must consult those lists before reading a null as absent (8.3, 3.1). Any failure delivers nothing |
| `seal_op_open_finish` | op (JSON text), creating op (as for `seal_op_open_plan`), `[{path, value}]` | The op with each opened value put back at its path: exactly the plan's paths, each once, a locked or newer field as `null` (a newer field takes exactly `null`, never content); a list that does not match, a sealed path that is not an envelope or a plain value shaped like one, and a refilled record a writer could not plan again (an opened value that looks sealed, a file key that is not 32 bytes, a binding past one `lp` value or the 8 MiB AD total: `ops_open_finish_retry_lp_refused`, `ops_open_finish_aggregate_ad_refused`, with `ops_open_finish_retry_lp_control` at the limit) are `bad_input` |
| `seal_op_check` | op (JSON text) | `{ok, failures: [[path, code], .]}`: the server's keyless view (8.2) — `must_seal`, `bad_envelope`, `bad_size`, `newer_version` |

The `ops_*retry_*` files are the writer's retry rule (laneB E1 fix-r5): one read of the record as
its reader reads it, so `plan` and `finish` never return one the reader refuses. A field of a later
version refuses the record rather than being written over or sealed as content
(`ops_plan_retry_newer_refused`, `ops_finish_retry_newer_refused`); a card carrying a wrap list is
refused on the retry path too (`ops_plan_retry_card_wraps_refused`,
`ops_finish_retry_card_wraps_refused`); and a partly sealed record names only its plaintext fields,
while its AD budget counts the fields already sealed as well
(`ops_plan_retry_partly_sealed_control`, `ops_finish_retry_partly_sealed_control`).

Stage 1's records (§4.1, §4.2, §4.8, §4.9) take one object holding the record's fields. The root
object is `{account, epoch, kid, p, exchange_spki, sign_spki, reason, at}`; a MAC entry point adds
`kmac` (32 bytes) and the record's own lists, and a check adds `tag` or `sig`.

| `fn` | Arguments | Result |
| --- | --- | --- |
| `seal_root_fields` | root object (JSON text) | The root fields of §4.9: `u32be(epoch) lp(kid) lp(p) lp(SPKI(Xₑ)) lp(SPKI(Gₑ)) lp(reason) lp(at)` |
| `seal_root_mac` | root object + `kmac`, `roster: [[to, kid], …]`, `revoked` (both in the record's own order), `below` (the mac of the root below as its 43-character text; absent at epoch 1 and at a reset) | The `root` MAC over the fields, the roster, `revoked` and `lp(below)`; 43 characters |
| `seal_root_mac_check` | the same + `tag` | `true` when the tag is this record's MAC |
| `seal_root_sig` | root object + `signer` (`self` or `chain`), `signing_pkcs8` | `{statement, sig}`: `root-self` with `e` = the epoch, or `root` with `e` one below (none at epoch 1: `bad_input`) |
| `seal_root_sig_check` | root object + `signer`, `signing_spki`, `sig` | `true` when the signature verifies under that key |
| `seal_linked_statement` | `{account, device_id, seal_spki}` | `"chorus-linked/1" 0x00 lp(account id) lp(device id) lp(SPKI(seal key))` |
| `seal_linked` | the same + `link_secret` (16 bytes) | The `link` tag: HMAC under `HKDF(L, "chorus/v1/link")`, 43 characters |
| `seal_linked_check` | the same + `tag` | `true` when that Link secret made the tag |
| `seal_device_mac` | `{account, device_id, seal_spki, kmac}` | The `device` MAC over `lp(device_id) lp(SPKI(seal key))` |
| `seal_device_mac_check` | the same + `tag` | `true` when the tag is this record's MAC |
| `seal_seal_sig_input` | `{device_id, seal_spki}` | The text `seal_sig` signs: `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI)`, no trailing newline |
| `seal_seal_sig` | `{device_id, seal_spki, device_pkcs8}` | `{statement, sig}`: ECDSA by the device key over that text (86 characters) |
| `seal_seal_sig_check` | `{device_id, seal_spki, device_spki, sig}` | `true` when the device's own key made it |
| `seal_token_mac` | `{account, token_id, root, ring, revoked, kmac}` | The `token` MAC over `lp(token_id) lp(root) lp(ring) u8(revoked)` |
| `seal_token_mac_check` | the same + `tag` | `true` when the tag is this record's MAC |
| `seal_recovery_mac` | `{account, rid, kind, public_spki, private, threshold?, holders?, kmac}` | The `recovery` MAC over the rid, kind, public SPKI, private text, `u8(threshold, 0 if none)` and the holders sorted |
| `seal_recovery_mac_check` | the same + `tag` | `true` when the tag is this record's MAC |
| `seal_recovery_secret` | `{account, anchor_epoch, sign_spki, private_pkcs8}` | The recovery secret of §4.9, base64url |
| `seal_recovery_secret_decode` | the secret (base64url) | `{account, anchor_epoch, sign_spki, private_pkcs8}`; `bad_input` for a wrong label or a trailing byte, `bad_point` for a second SPKI encoding |
| `seal_approve_code` | `{a}` (10 secret bytes) | The code as a person reads it: 16 Crockford characters in four groups |
| `seal_approve_code_decode` | `typed` | The 10 bytes; `bad_code` when it is not one |
| `seal_approve` | `{a, account, device_id, seal_spki}` | The `approve` tag under `Ka = HKDF(a, "chorus/v1/approve")` |
| `seal_approve_check` | the same + `tag` | `true` when that code made the tag |
| `seal_request` | the `approve` object + `holder` | The `request` tag, the holder's account id last in its statement |
| `seal_request_check` | the same + `tag` | `true` when it is this holder's tag under that code |
| `seal_proof` | `{a, account, device_id, root_kid, sign_spki}` | The `proof` tag over the approved root's kid and signing key |
| `seal_proof_check` | the same + `tag` | `true` when the code made it for that root |
| `seal_fingerprint` | `{account, sign_spki}` | 12 groups of five digits: `SHA-512("chorus-fingerprint/1" 0x00 lp(account) lp(SPKI(G)))[0..60]` (§4.7) |

A `seal_ecies_wrap` input also carries the ephemeral key in the two forms a platform can import
(§4.9: "a vector gives the ephemeral private key (PKCS#8 and JWK), which every platform
imports"): `ephemeral_pkcs8` (base64url of the PKCS#8) and `ephemeral_jwk` (the JWK object) for
the same scalar as `ephemeral`. WebCrypto cannot import a raw scalar, so the web reads the PKCS#8;
native code can keep using `ephemeral`. The Rust entry point ignores the two extra fields, so
`expect` is unchanged.

The `envelope_` files also cover the refusals of §3.1: a newer `$s` is `newer_version` whatever
else the object holds, and both of `k` and `w`, neither of them, an unknown key, an unsorted `w`
list, a repeated key id and a wrong-length nonce are `bad_envelope` or `bad_length`. A member named
`__proto__` is an unknown key like any other (`envelope_open_proto_version`, where it is the only
`$s`, and `envelope_open_proto_extra`, a valid envelope with one added): every reader sees it as a
member and refuses it, never as the copy's prototype. `$s` is an integer of any size: 2, 2⁵³ and
2⁶⁴ are all `newer_version` (`envelope_check_version_2p53`, `_2p64`), and a fraction is
`bad_envelope` (`envelope_check_version_fraction`). An integer-valued float is that integer, since
a JS reader keeps no trace of it once parsed and core's writers never write one.

An envelope's own text is read by core's `serde_json` parser before any field, and three things it
refuses exist only in the text: a duplicated member (core reads the first and `JSON.parse` keeps the
last, so the overwritten one can carry a lone surrogate: `f7_envelope_duplicate_lone_surrogate`), a
number outside a double's range (`f7_envelope_version_overflow`, `$s` = `1e400`) and nesting past
serde's limit (`f7_envelope_unknown_member_too_deep`: 128 containers, with
`f7_envelope_unknown_member_depth_limit` at 127 as the control — serde counts the outermost value as
a level, one container fewer than the sealed-value rule below). All four are `bad_input`, and a
reader handed the parsed value instead of the text cannot see any of them.

The number rule is about every leaf, not the root: a fraction, an integer above 2⁵³ − 1 or negative
zero inside a list or an object is `bad_input` too (`envelope_seal_nested_float_refused`,
`_nested_big_int_refused`, `_nested_negative_zero_refused`). A nested `1000.0` or `1e3` is refused
by core, which reads the token, and cannot be by a browser, which sees only `1000` after
`JSON.parse`; that case is a Rust unit test rather than a vector.

A key that is not 32 bytes is `bad_length` everywhere a key is an argument, before any crypto and
never as `no_key` or `open_failed`: a held key (`envelope_open_key16`), a wrap key
(`wrap_unwrap_key16`), `Kmac` (`mac_key16`) and the secret a kid is taken of (`kid_secret_short`).

A sealed value nests at most 128 containers (§3.4, D-305), and every reader answers `bad_input` one
past it: `envelope_seal_depth_limit` / `envelope_open_depth_limit` are the deepest a compliant writer
seals (the value is 128 arrays around `null`), and `_depth_over` is 129. Core reads its JSON with its
own source bound (`envelope::parse_bounded`), not serde's 128-container recursion limit, so the api's
`{"value": …}` wrapper costs nothing, and the runners read these files without that limit too.

An opened plaintext must be a value core's parser accepts, not only one `JSON.parse` does:
`envelope_open_bom` (a UTF-8 byte order mark, then `null`), `envelope_open_lone_surrogate` and
`_lone_surrogate_name` (the JSON escape of an unpaired surrogate in a string and in a member name)
and `envelope_open_number_overflow` (`-1e400`, nested) are all `bad_input` on every reader, never a
value with a stripped BOM, a malformed string or an infinity. `envelope_open_surrogate_pair` is the
control: an escaped pair is one character and opens. Each is authenticated under the fixture key,
so only the plaintext bytes differ.
The duplicate-member vectors check raw tokens before their values are replaced: an overwritten
lone surrogate or overflowing number is still rejected, and a valid duplicate keeps its last value.
The `_duplicate_depth_accepted` and `_duplicate_depth_rejected` vectors pin that the limit counts the
plaintext's source, overwritten members included: 128 source containers open (the surviving value is
`{"v":0}`), 129 are `bad_input` even though the deep member is replaced.
The `_number_rounded_overflow` and `_number_rounded_finite` vectors pin both directions of the
rounding difference near the largest finite double.

`kid_public_off_curve` is the one rule for a public key that is not a point: `kid(Q)` is a hash of
the canonical 91 bytes, so the encoding has a kid (`FhPubfxu6YoU7IG0Hq45pQ`, computed with node's
SHA-256) and nothing that *uses* a key accepts it — `ecies_wrap_off_curve_spki` and
`sig_verify_off_curve_spki` are both `bad_point`, as every ECIES wrap, wrap and signature check gets
its `PublicKey` from the one parser that checks the point.
The
`ad_` files are the bound-value tables of §3.3 for a message, a post, a quoted item, a forwarded
snapshot, an attachment file key and a card. The `classes_` files are §2.1's classes: one op of
every kind (`seal_classify`), plus where a sealed value lives (`seal_coordinates`) and what it
binds (`seal_bound`) — `classes_<kind>.json` with `_2`, `_3`… for a kind's other payload shapes,
`classes_coordinates_<table>.json` and `classes_bound_<case>.json`. The four `fn`s have their wasm,
FFI and WebCrypto-adjacent entry points, so every runner executes them: the web suite through
`web/src/lib/seal/layout.ts`, Android through the UniFFI bindings. The `ops_` files are one op
through the whole seal/open path: `ops_plan_<case>` (what to seal, its AD and canonical text),
`ops_finish_<case>` (the envelopes put back), `ops_check_<case>` (the server's keyless check, with
the refusals for a plain sealed path, an envelope at a plain path and an unpadded ciphertext) and
`ops_open_<case>` (opened with the keys each rule names; a wrong key leaves every path locked, and a
wrong tag beside a readable field is a refusal). Rust, Android (UniFFI) and the web run all four:
the web's `seal_op_open` goes through the page's own opener (`web/src/lib/seal/op.ts`), which core's
keyless `seal_op_open_plan`/`seal_op_open_finish` feed and WebCrypto fills, so a vector's `fn` is
dispatched by name and a file with no implementation fails the run — there is no pending list. The
Android runner dispatches the keyless refill (`seal_op_open_finish`) as well as the whole-op opener.
The round 9 copy vectors use an independent implementation of §3.3 framing, HKDF and AES-GCM.
`ops_plan_copied_attachments` pins the decimal coordinates, the exact field binding order and
the AD bytes. The open vectors use the same bytes and mutate one bound value at each copied
location. The deep single-key retry vectors open the same wire record with and without its
older field's key. The over-payload vector pins a single terminal failure in every reader.
The service worker runs every file whose `fn` it implements (`seal_ad`, `seal_envelope_check`,
`seal_open`, `seal_unwrap`), chosen by `fn`, not by file name. The Rust run skips `seal_op_open`
without the `seal` feature; the keyless refill runs under the default features too. A `seal_ad`
vector gives its bound values as parsed values (`bound`) or as the wire's own tokens (`boundJson`),
which are judged as written: the `ad_bound_token_*` vectors are the number spellings §3.4 refuses. The
`sig_verify_wrong_statement` case is `false`
rather than an error: a signature that parses but does not verify is an answer, not a refusal.
`shamir_combine_too_few` shows that combine cannot know a threshold: one share alone gives a value
that is not the secret, and `shamir_combine_none` is the only count it can refuse.

## Where the expected values come from

Blessing (`CHORUS_FIXTURES_BLESS=1`) rewrites `expect` from the Rust code's own output, so a
vector says "this is what core does", and the web (and, for the layouts, the wasm core) proving the
same bytes is what makes it a cross-language contract. That is one kind of answer. These are the
others, in order of how much they prove:

**Anchored by something outside this repository's code.** The primitives are pinned to published
answers in `crates/chorus-core/src/keys/crypto.rs` and `seal/enc.rs`: RFC 5869 HKDF-SHA256 (cases 1
and 3), RFC 4231 HMAC-SHA256, the GCM specification's test case 16 (AES-256, 60-byte plaintext,
20-byte AD), RFC 6979 A.2.5 (P-256/SHA-256, both signatures and the public coordinates), NIST CAVS
P-256 ECDH count 0 (the 32-byte shared x), RFC 4648 base64url, and FIPS 197's GF(2⁸)
multiplication examples for Shamir's field.

**Anchored by an answer computed independently of this crate** — by hand, or with another
implementation, and never blessed:

- `crates/chorus-core/tests/seal_known_answers.rs`: padding lengths through 1 MiB, the padded sizes
  below 80, base64url and Crockford literals, two complete recovery codes, the exact 2-of-3 and
  3-of-5 Shamir shares (which fix the coefficient order), the AD/wrap/MAC/signature frames built
  byte by byte, and the empty, exact-chunk and three-chunk file plans.
- `crates/chorus-core/src/keys/code.rs` tests: one recovery code and one full fingerprint computed
  with node's SHA-256/SHA-512 and written out from the document's Crockford rule.
- `fixtures/crypto/ecies_shared_x_leading_zero.json`: the ephemeral point, the ECIES key and the
  wrap were computed with Node's WebCrypto (OpenSSL's ECDH) and the document's HKDF/AES-GCM, and
  the shared x starts with `00` — so the vector fails if either implementation strips that zero
  from the 32-byte HKDF input. The rust code reproduces it.
- Every stage 1 vector (`root_`, `device_`, `linked_`, `seal_sig_`, `token_`, `recovery_`,
  `approve_`, `request_`, `proof_`, `fingerprint_`): `crates/chorus-core/tests/stage1_vectors.py`
  builds the same bytes from §4.1, §4.2, §4.8 and §4.9 with nothing but Python's standard library,
  and `tests/stage1_vectors.rs` holds the folder to its answer. The script pins the
  device-produced ECDSA signatures and computes their statements independently. `--write`
  preserves the signature bytes and verification inputs, and `--check` compares them.
- The `f4_` vectors use the same script. They check which error wins when several stage 0
  inputs are invalid and pin the result of using an empty HMAC key.

**Anchored only by having been produced by the Rust code and reproduced by the web.** Every other
`expect` in this folder: the composed envelope, wrap, ECIES and file ciphertexts, the `kid` and
HKDF outputs, the PKCS#8/SPKI encodings, and core's RFC 6979 signature in `sig_sign`. A change both
implementations share — a mistyped HKDF label, a swapped ECIES salt — would move these numbers with
them, so what stands against that is the primitive anchoring above and the doc's own review, not
the vector. Treat a re-blessed diff in these files as "both implementations changed", never as
"verified".

