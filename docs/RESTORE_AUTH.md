# D-488 authenticated restore and signing suites

Phase 1 freezes the v1 evidence format and provides a pure core codec with conformance fixtures.
The current server and clients still use the existing wire envelope and replay rules. The rollout
below must land before using the format for recovery.

## 1. Evidence and its claims

The future optional top-level Op field **server_auth** has five required keys.

| Key | Value in format 1 |
| --- | --- |
| **v** | JSON integer **1**, the evidence version independent of the op's payload version |
| **suite** | JSON string **ml-dsa-65**, canonical suite byte **01** |
| **purpose** | JSON string **authored**, **baseline** or **purge** |
| **key_id** | 64 lowercase hexadecimal characters, the SHA-256 fingerprint specified below |
| **signature** | The 3,309 raw signature bytes in 4,412 unpadded base64url characters |

Use pure ML-DSA-65 as specified in [FIPS 204](https://csrc.nist.gov/pubs/fips/204/final).
Pass the canonical message bytes to ML-DSA with the empty FIPS 204 context. The message
already includes the Chorus domain. Compute **key_id** as SHA-256 over ASCII
**chorus.server_auth.key_id** followed by byte **00**, suite byte **01**, and the 1,952-byte
FIPS 204 public-key encoding. The codec checks representation and fingerprints the canonical
encoding. The cryptographic boundary in Phase 3 validates keys and proofs before granting authority.

Reject missing, unknown and duplicate fields, unsupported versions and unsupported suites.
Omission of **server_auth** represents absence. An explicitly null or malformed receipt fails.
Limit the receipt JSON value to 8 KiB. The verifier resolves the exact suite and key ID in the
trusted installation catalogue for the expected **instance_id**, the persistent lowercase UUID in
**server_meta**. The receipt alone supplies neither a trusted key nor a trusted lineage.

D-489 authorizes ML-DSA-65 as the first registered suite for D-488. Readers and writers use a closed
list of named suites. Each addition specifies its wire ID and canonical tag, signature and public-key
encodings, and an issuance and historical verification policy. A receipt selects its encoding.
The trusted catalogue decides which suites and keys carry authority. Unknown, mismatched and
unauthorized suites fail without trying another verifier. Format version and suite are independent.
The unpublished P-256 draft has no registered suite. The legacy backup path below handles pre-cutover
rows. A new cache generation or local op sequence leaves the signing lineage unchanged.

| Purpose | Attests to | Eligible issuer and record |
| --- | --- | --- |
| **authored** | The installation originally issued these final op fields | A trusted local writer or direct derived writer, after stamping and before committing a new server-authored row. Includes ordinary kinds issued by the server device, such as **follow.end** and a derived emoji rename. |
| **baseline** | The installation accepted these exact stored fields as legacy history | An offline, bounded scan of the closed set of protected rows from a trusted pre-cutover database, including supported legacy tombstones. |
| **purge** | The installation produced this minimal erasure replacement | The local purge transaction, after replacing the payload and discarding its superseded receipt. Historical attribution and times remain as stored, including a user device's ID. |

A receipt's purpose is immutable. Only **purge** can attest to a newly purged tombstone. Its
payload is the boolean **purged: true**, optionally the existing structural reference IDs from
**op::TOMBSTONE_KEYS**, and optionally **visibility** restricted to **{"mode": "<stored mode>"}**.
For a held change its owner deleted for good (D-553), the payload is exactly
**{"purged": true, "held_erase": true}** and nothing more, and the receipt is valid only for an op an
erase reaches: **identity::held::erase_reaches**, asked with the op's author as the account, so a
**front.*** or **remap.*** op in the account scope of its own author. (That function compares the scope
with the account it is given, and with none it takes any account's scope; whose op it is, the caller
must say.) Under any other op, **held_erase** fails the payload check. The scoped erase
(IDENTITY §8.7) issues that receipt in its own transaction, as the purge does.
Structural IDs must have their reference types. Ordinary historical validation and purge's existing
visibility semantics still apply. A legacy bare or supported structural tombstone can carry
**baseline** evidence and retains its semantics. Receipt issuance and replay must separately check
purpose eligibility. The codec can encode candidate fields without deciding whether a purpose is
authorized for them.

## 2. Canonical message

The encoder is **chorus_core::server_auth::canonical_bytes**. It takes the final typed op plus the
trusted lineage, signing suite, evidence purpose and key ID. The message begins with the literal ASCII
**chorus.server_auth** followed by byte **00**, byte **01** for evidence version 1, one suite byte
(**01** ML-DSA-65), and one purpose byte (**01** authored, **02** baseline, **03** purge). Next come the lineage as text and the key ID
as 32 raw bytes decoded from hex. Append the following fields in order.

| Field | Encoding |
| --- | --- |
| **id**, **kind** | text, text |
| **v** | u32 |
| **scope** | text |
| **entity_id** | optional text |
| **hlc** | text, exactly 12 lowercase hex digits, hyphen, four, hyphen, eight |
| **device_at**, **tz_offset_min** | i64, i32 |
| **mono**, **boot_id** | optional i64, optional text |
| **time_source** | one byte, 00 for **auto** or 01 for **user** |
| **seen_seq** | i64, retained from the original row |
| **member_id** | optional text |
| **payload** | one canonical JSON value as defined below |
| **account_id**, **device_id** | required nonempty text, text |
| **occurred_at**, **received_at** | required i64, i64 |

All counts and lengths use big-endian u32, all other integers use the specified big-endian width,
and signed envelope integers use two's complement. Text is its byte length followed by its UTF-8
bytes, with no normalization. Optional fields use byte **00** for absent or **01** followed by the
value. Missing and null optional fields yield absent. The empty string and numeric zero are values.
**seq**, the receipt itself, the epoch, and local bookkeeping such as **status**, **restored**,
**time_suspect** and generation are outside the message.

### Canonical JSON payload

The payload root is a JSON object or null. Interior values may use any of the following forms.

| Tag byte (hex) | Value | Following bytes |
| --- | --- | --- |
| **00** | null | none |
| **01**, **02** | false, true | none |
| **03** | integer | sign byte 00 for nonnegative or 01 for negative, then u64 magnitude |
| **04** | float | finite IEEE 754 binary64 bits in big-endian order |
| **05** | string | text |
| **06** | array | element count followed by the tagged values in array order |
| **07** | object | entry count followed by text keys and tagged values, sorted by unsigned UTF-8 key bytes |

A JSON number without a decimal point or exponent is an integer within **−2^63** to **2^64−1**.
Out-of-range integer lexemes fail instead of widening to a float. The legacy spelling **-0** is
the exception and gives floating negative zero, matching the existing reader. Decimal and exponent
forms are correctly rounded to binary64, including subnormals and the sign of zero. Non-finite
results and nonzero values that round to zero fail. There is one integer zero. Integer **1**,
floating **1.0**, integer **0**, floating **0.0**, and floating **-0.0** are distinct values where
their tags or bits differ. Compare canonical bytes when checking this parity. Host JSON equality
and numeric coercions can erase these distinctions. Preserve unknown payload keys, including
unknown kinds' payloads, after applying these rules. Reject repeated keys at every object depth,
including keys that match after decoding escapes.

### Decoding and limits

Strict final-body JSON allows the envelope fields above and optional **seq**. Pass the receipt
separately. When wiring the combined envelope, detect duplicate top-level keys and extract the
receipt without parsing the body through a generic JSON object or losing numeric lexemes. Route
any unknown authenticated envelope field through an explicitly versioned format. The strict reader
requires the fields listed without the optional designation, even where
the old **Op** decoder defaults them. Syntax, integer widths, clock shape, types and required final
stamps must be checked before signing or verifying. The encoder checks the stable identity and
encoding fields. Application shape and authorization still use the existing rules.

Limit strict op-body JSON to 512 KiB and each envelope string to 4,096 UTF-8 bytes. Limit original
payload text (the JSON value span in an envelope) and its compact typed serialization to 256 KiB
each. Limit canonical payload bytes to 2 MiB. The payload root has depth zero, and the largest permitted value depth is 64. Text lengths
and object or array counts in the payload are individually bounded by 256 KiB and 262,144 entries
respectively, in addition to the aggregate limits.

The strict JSON path retains the numeric lexemes and decodes object keys before checking for
duplicates. Ordinary op decoding keeps its existing serde_json features and behavior.

SQLite's op row stores JSON as TEXT, strings and the HLC as TEXT, and times/cursors as INTEGER.
Read columns with checked types and widths and pass the original HLC, time source and payload
through the strict core decoders. The unsigned **oplog** reader substitutes defaults for damaged
fields, and ordinary **serde_json::Value** parsing can widen an integer token or read decimal
rounding differently. Use the same strict decoded payload for evidence handling and the protected
op's projection. For legacy baseline, compare strict decoding against the existing stored semantics
before attestation, including exact numeric types and bits. A mismatch, damaged row or format-limit
failure requires local review. Preserve the backup and report the row with an authorized diagnostic.

The [byte fixtures](../fixtures/server_auth/bytes/v1.json) carry op bodies as JSON strings so fixture loaders
preserve numeric lexemes. The evidence signatures in those fixtures test syntax only. The shared
fixture key ID fingerprints the 1,952 test bytes formed by repeating 00 through ff and truncating
to length. Rust tests exercise the golden bytes and strict op JSON round trips. SQLite tests exercise the existing insert,
typed columns and raw decoder without adding evidence to the database.

## 3. Restore acceptance and recovery limits

An unseen replica record is protected if it claims the **server** device, has kind
**follow.request**, **follow.set_prefs**, **message.poll_tally**, **post.poll_tally** or
**remap.unpacked**, or is an erasure tombstone. The kind and tombstone checks still apply when the replica omits the server
device marker. A supplied receipt must follow the authenticated path, even if another input field
would otherwise allow ordinary unsigned replay. A protected record needs a matching purpose,
valid same-lineage evidence under an authorized suite and key, an open restore window and the standing checks in
[ACCESS §2.2](ACCESS.md#22-two-modes). Ordinary unsigned device history keeps the D-057/D-123
replay rules. No live device write gains server authority from a receipt, and a protected restore
copy outside the window becomes a restore issue.

For a known ID, preserve the stored row and return only the existing stamp acknowledgement.
Visibility-filtered pull or repair supplies the authoritative body and its evidence. Upgraded
clients keep a protected duplicate awaiting canonical replacement where the body could differ.
Restore authority is scoped to the replayed op. It gives the device no additional read, delivery
or export rights, and replay emits no live notifications or fresh recounts.

Reject missing proof for an unseen protected row, malformed or invalid proof, revoked keys and
wrong-lineage or unsupported-suite evidence as non-retryable restore issues. A missing same-lineage public key may be
recoverable. Keep that row unresolved with bounded explicit retry after operator catalogue repair.
Use target-independent standing responses and the existing concealment rules for local issues.
Keep unrelated outbox work flowing. Exact wire codes, compatible behavior for old clients, and
operator and owner-facing issue text remain rollout work.

Trusted older backups preserve the exact records they physically contain. Only the trusted offline
closed set can be attested as **baseline**. A timestamp, ID, device copy or claimed old client version
cannot join that set. Signed history may fill later gaps when the matching same-lineage catalogue
survives. A device-only unsigned protected record newer than every trusted backup cannot recover
server authority. A later trusted installation backup may supply such a row. Account bundles do not
carry installation trust. Preflight reports protected history without acceptable provenance and
retains the bundle for the operator. Cross-lineage reauthorization is outside this rollout.

A stored tombstone wins over an old body. A valid tombstone for an absent ID can replay its minimal
history subject to normal standing rules. A tombstone presented against a full stored body requires
operator review and must leave the stored row and administrative purge state untouched. A later
trusted post-purge snapshot or a trusted purge run in staging can recover the erasure. Recovering
from sources that all predate a lost purge cannot establish that it happened.

## 4. Rollout and remaining verification

1. **Phase 1, format.** Freeze evidence, canonical bytes and the strict codec. Run the Rust
   tests and changed-file gate before committing. Evidence fields, signing and gate enforcement
   enter the following phases.
2. **Phase 2, reader and relay.** Retain optional evidence plus one lossless authoritative op
   across WASM/IndexedDB and UniFFI/Room, acknowledgements, repair, demotion and re-push. Test
   old client compatibility, byte-exact ML-DSA-65 receipt relay and storage writer fencing. Advertise a versioned delivery/repair
   capability with resumable, visibility-filtered proof refresh. A drained outbox and a completed
   refresh are separate. Keep ordinary reconciliation and scope digests compatible. Invalidate
   affected projections and search when the body changes under a stable ID. A receipt-only refresh
   persists metadata. Choose the lossless client representation during this phase.
3. **Phase 3, local issuance and standing.** Reserve schema numbers in the shared ledger.
   Set up the dedicated local signer and catalogue. Route trusted local authoring and direct derived
   writers through a typed capability. Include startup and CLI writers. Common append, importer
   and replica ingress must never infer local origin from an op field. Verify strictly at the boundary
   and feed an independently testable provenance fact to the server and reference G1 evaluators.
   Audit all callers and classify denials in the standing-site registry. A temporary key failure
   rolls back the write as an operational error. Do not enable replica restore yet.
4. **Phase 4, operator recovery and erasure.** Wire strict row reading into backup verification,
   rebuild, import preflight and staged restore. Add the restartable offline baseline scan with a
   durable completion marker, key-catalogue recovery and explicit writer replacement. Keep format 1
   under operator custody and add format 2 with lineage, auth format/cutover state and a public
   catalogue fingerprint in addition to existing hashes. A damaged required receipt in format 2
   fails staging, retaining the source, with no legacy fallback. Preserve proofs through rebuild.
   Replace the receipt in the same transaction as a purge, register the new storage and scrub any
   old payload-dependent receipt from SQLite/WAL before backup. Exercise Linux and Home moves,
   format-1/2 recovery, pre-migration copies, key rotation, revocation and a clean recovery host.
5. **Phase 5, cutover.** Release compatible readers first. With exclusive writer ownership and a
   verified pre-migration backup, complete baseline and enable issuance and strict G1 together.
   Keep privileged replica recovery closed operationally during any mixed enforcement period.
   Verify format-2 backups and catalogue custody, rollback with a compatible binary, Android and
   web retention, and signature, migration, paging and restore budgets. Include the 4,412 signature
   characters per protected row in sync page, storage and backup measurements before enabling
   issuance. Preserve the cutover marker and newer data when rolling back.

### Key custody and rotation for Phases 3–5

Keep the dedicated active private key in a service-owner-restricted file. An independently pinned
ML-DSA-65 trust anchor authenticates the public catalogue under a separate signing domain.
Its private key is separate from the active receipt signing key. The catalogue binds the lineage,
a monotonic revision, and the suite, public key, and issuance epoch for each key ID. It records
the required suite and active key for each new issuance epoch, and which retired keys may verify
historical receipts. Allocate a fresh key to each issuance epoch and bind each key ID to one epoch. The authenticated key mapping establishes a receipt's epoch. A claimed op
timestamp or local SQLite sequence cannot select an older suite. Revocation overrides historical
authorization for unseen replica records regardless of claimed time.

Before activating a new issuance epoch, durably stage the new private key and export the
authenticated catalogue and its revision and digest to independent operator custody. Activate
under the writer lock. Publish compatible readers before switching the issuance suite. A later
anchor migration requires explicit operator approval and must preserve the trusted head across
interrupted rotations. Phase 3 specifies the exact catalogue bytes and Phase 4 rehearses their
recovery; Phase 1 defines the receipt bytes only.

Before opening restore replay, verify the catalogue against the pinned anchor and compare its
revision and digest with the independently trusted head. Require a catalogue matching that head
or one independently established as its authenticated successor. A same-revision digest conflict,
older revision, or missing trusted head keeps protected replica replay closed. An old snapshot
can have older key metadata; later keys and revocations come from the trusted catalogue.
A genuinely pre-cutover installation can provision its first catalogue to attest the closed set
of local legacy rows. That initial provisioning supplies no authority for device-only history.
Inconsistent lineage, fingerprints, active material or key mappings fail staging. If the writer
key is missing, validate recoverable history and explicitly activate a replacement. Keep signing keys out of
ordinary snapshots, databases, exports, logs and clients. An operator may keep a separate protected
offline private-key backup. Moving a lineage fences the old writer. An independent fork needs a
new lineage for future writes. Backup hashes detect damage against their manifest. The operator's
independently trusted custody establishes snapshot integrity. Record evidence confers no trust on
the database, grants or snapshot as a whole.
