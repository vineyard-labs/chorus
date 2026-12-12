//! Sealing and opening a whole op (ENCRYPTION.md §3.3, §8.2, §8.3).
//!
//! [`plan`] says what has to be encrypted and with which associated data; the caller seals each
//! slot with the key its rule names and [`finish`] puts the envelopes back into the op. [`open`]
//! reads an op back through [`open_plan`] and [`open_finish`], and [`check`] is the server's
//! keyless view of a sealed op at ingest.
//!
//! None of these decides which key seals a value: that policy (§4) is the caller's, so plan is
//! pure and `check` needs no keys at all. [`plan`] is also the definition of the associated data:
//! [`open`] and [`check`] build exactly the paths and AD it would, so a value can only be opened
//! where it was sealed.
//!
//! A sealed path whose value is `null` is absent, not sealed: §3.6 says a null file key is never
//! sealed, and the same reading keeps an empty `cw` out of every message. Everything else at a
//! sealed path must be an envelope (§2.1).

use serde_json::Value;

#[cfg(feature = "seal")]
use super::cipher;
use super::classes::{self, KeyRule, OpParts, OwnedCoordinates, Segment};
use super::error::Error;
use super::{ad, envelope, pad};

/// Why an envelope cannot stand for a value of `rule` (§3.5): a card is never a `w` envelope; each
/// is sealed under its card key. Readers, the keyless check and the writer's finish all use this
/// one rule, so a multi-audience card is refused wherever it is met (laneB E1 Astra A4).
fn envelope_form_problem(rule: KeyRule, env: &envelope::Envelope) -> Option<&'static str> {
    match (rule, &env.sealer) {
        (KeyRule::Card, envelope::Sealer::Wraps(_)) => Some("bad_envelope"),
        _ => None,
    }
}

/// Whether `path` names a sealed file key (§3.6): the record's `file_key`, `avatar_key` or
/// `banner_key`, each carried as the JSON string `b64(F)` for 32 bytes of `F`.
fn is_file_key_path(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("file_key" | "avatar_key" | "banner_key"))
}

/// Whether `value` is a sealed file key: a JSON string that decodes to exactly 32 bytes (§3.6).
fn is_file_key(value: &Value) -> bool {
    value.as_str().is_some_and(|text| super::enc::unb64(text, "file_key").is_ok_and(|bytes| bytes.len() == 32))
}

/// Why a value a writer plans, a reader opened or a caller refills cannot stand at `path` (§3.6):
/// a file key that is not `b64(F)` for 32 bytes, or a card whose `avatar_key` (inside the card's own
/// value, not a sealed path) is not. `None` when the value is fine.
fn file_key_problem(path: &str, value: &Value) -> bool {
    if is_file_key_path(path) {
        return !is_file_key(value);
    }
    // §4.5's card carries its avatar key inside the card, so `card` is judged whole: absent or null
    // is a card without an avatar, anything else must decode to 32 bytes
    if path == "card" {
        return match value.get("avatar_key") {
            None | Some(Value::Null) => false,
            Some(avatar) => !is_file_key(avatar),
        };
    }
    false
}

/// The state of a value present at a sealed path, read once as this build's reader reads it: the
/// one classification the writer's plan, finish and retry and both readers share (laneB E1
/// fix-r5). Nothing downstream decides again whether a value is sealed, broken or of a later
/// version.
enum Held<'a> {
    /// Plaintext: the writer seals it, a reader answers `must_seal`.
    Plain(&'a Value),
    /// An envelope this build reads, accepted at this path's rule and padded (§3.1, §3.4, §3.5).
    Envelope(envelope::Envelope, &'a Value),
    /// An envelope of a `$s` this build cannot read: "needs a newer Chorus", and the record does
    /// not fail (§3.1). A reader reports it and leaves the field null; the writer refuses the
    /// record rather than sealing over it or writing its object as content (laneB E1 fix-r5
    /// finding 3, superseding fix-r4's "a newer value is content").
    Newer(u64),
    /// A value that looks sealed but is not an envelope this build can accept where it stands,
    /// with the code its reader answers (`bad_envelope`, a parse code, `bad_size`).
    Bad(&'static str),
}

/// Read one value at a sealed path as the reader reads it. The order is §3.1's (version first, in
/// `Envelope::from_value`), then the rule's envelope form (§3.5: a card is never a `w` envelope),
/// then §3.4's padded length — a ciphertext the cipher could never unpad, which `check` refuses
/// as `bad_size` and `open` would fail as `bad_padding`. One answer for the writer and every
/// reader, so a writer can never emit a field its own reader refuses (laneB E1 Astra A4, fix-r5).
fn held(rule: KeyRule, value: &Value) -> Held<'_> {
    if !envelope::looks_sealed(value) {
        return Held::Plain(value);
    }
    match envelope::Envelope::from_value(value) {
        Err(Error::NewerVersion(version)) => Held::Newer(version),
        Err(e) => Held::Bad(e.code()),
        Ok(parsed) => match envelope_form_problem(rule, &parsed) {
            Some(code) => Held::Bad(code),
            // §3.1's `c` is at least the tag's length (the parse checked it), so the subtraction
            // cannot wrap
            None if !pad::is_padded_len((parsed.ct.len() - envelope::TAG_LEN) as u64) => Held::Bad("bad_size"),
            None => Held::Envelope(parsed, value),
        },
    }
}

/// Whether `path` names a sealed `feed.set` query operand (`query_ast...value` or
/// `query_ast...from.name`), which `classes::classify`'s `walk_query_node` requires to be a JSON
/// string. No other op kind has a sealed path under `query_ast.`, and plain `feed.set` operands
/// (`flag`/`kind`/`has`) are never in `classified.sealed`.
fn is_feed_word_path(path: &str) -> bool {
    path.starts_with("query_ast.") && (path.ends_with(".value") || path.ends_with(".from.name"))
}

/// The one plain-value acceptance rule for a value standing at a sealed `path` under `rule`
/// (§3.1, §3.4, §3.5, §3.6; laneB E1 r7 findings 2, 4 & 5, D-443): shared by [`accept`]
/// (`Reader::Plain`), [`value_problem`] (for the page's opener via `api::seal_op_value_problem`),
/// and the split refill.
fn plain_value_problem(rule: KeyRule, path: &str, value: &Value) -> Option<(&'static str, Option<&'static str>)> {
    if let Err(e) = limits(Limit::ValueDepth(value)) {
        return Some((e.code, Some(e.reason)));
    }
    match held(rule, value) {
        Held::Plain(v) if file_key_problem(path, v) => {
            Some(("bad_input", Some("a file key is the base64url of 32 bytes")))
        }
        Held::Plain(v) if is_feed_word_path(path) && !v.is_string() => {
            Some(("bad_input", Some("a feed query operand must be a word")))
        }
        Held::Plain(_) => None,
        Held::Envelope(..) => Some((
            "bad_input",
            Some(
                "a plaintext record holds no envelope: a reseal starts from plaintext, since a writer without keys cannot vouch for an envelope already sealed (§8.2)",
            ),
        )),
        Held::Newer(_) => {
            Some(("bad_input", Some("the field's envelope is of a later version this build cannot rewrite")))
        }
        Held::Bad(code) => Some((code, None)),
    }
}

/// The plain-value acceptance rule (§3.1, §3.4, §3.5, §3.6) as one stable answer for a consumer
/// outside core: why `value` cannot stand at `path` (a file key or a card's own `avatar_key` that
/// is not `b64(F)` for 32 bytes, an opened value that looks like an envelope, or excessive
/// nesting), or `None` when it can. `api::seal_op_value_problem` and the native opener call this rule so the page and
/// Rust/Android never diverge (laneB E1 fix-r2 F6, r7 findings 2 & 5, D-443).
pub fn value_problem(path: &str, value: &Value) -> Option<&'static str> {
    // `"card"` is the sole `KeyRule::Card` path in `classes::SEALED` / `SEALED_AHEAD`
    let rule = if path == "card" { KeyRule::Card } else { KeyRule::Private };
    plain_value_problem(rule, path, value).map(|(code, _)| code)
}

/// The most associated-data bytes one op's sealed fields may bind together. A message's every
/// sealed field binds its `attachments` list, so N fields over an M-byte list are N × M bytes of
/// AD; a hostile record with many fields and a long list would make a reader allocate far more than
/// its own size before any tag is checked. A record past it is refused `bad_input` with an empty
/// path, measured from lengths before any AD is built (laneB E1 Astra A2, documented as D-465).
pub const MAX_PLAN_AD_BYTES: usize = 8 * 1024 * 1024;

/// One limit to apply to a record: its payload, a plaintext slot's room for its envelope, or one
/// field's §3.3 binding with the AD the record's earlier fields already bind.
enum Limit<'m> {
    /// The payload as the reader sees it, sealed fields included.
    Payload(&'m Value),
    /// An authenticated or directly supplied plaintext value read into a sealed slot.
    ValueDepth(&'m Value),
    /// A borrowed replacement envelope before it is copied into the finished payload.
    EnvelopeDepth(&'m Value),
    /// A plaintext slot's container depth (`1 + segments.len()`, counting the outer op and payload),
    /// which must leave room for a `w` envelope within [`OP_DEPTH`] (b3-r3 A2, r7 finding 3).
    SlotDepth { position: usize },
    /// One field's binding — its coordinates, the record's shared bound values and the field's own,
    /// measured by reference — and the running AD total of the record.
    Binding {
        coordinates: &'m OwnedCoordinates,
        shared: &'m [(String, String)],
        extra: &'m classes::ExtraBounds,
        total: &'m mut usize,
        /// The field holds a `w` envelope, whose every wrap binds this AD as one `lp` value.
        wrapped: bool,
    },
}

/// Why a limit refuses: the code a reader answers, whether it refuses the whole record (an empty
/// path, §8.3) or one field, and the reason for a writer's error text.
struct Exceeded {
    code: &'static str,
    record: bool,
    reason: &'static str,
}

/// Whether `root` nests more than `max_depth` JSON containers (objects/arrays), walked iteratively
/// so deeply nested payloads never overflow the call stack.
fn exceeds_depth(root: &Value, max_depth: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
    while let Some((value, depth)) = stack.pop() {
        match value {
            Value::Array(items) => {
                if depth >= max_depth {
                    return true;
                }
                for item in items {
                    if item.is_array() || item.is_object() {
                        stack.push((item, depth + 1));
                    }
                }
            }
            Value::Object(map) => {
                if depth >= max_depth {
                    return true;
                }
                for item in map.values() {
                    if item.is_array() || item.is_object() {
                        stack.push((item, depth + 1));
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Every limit a reader or the server applies to a record, and the only place one is applied
/// (laneB E1 fix-r6, r7 finding 3, D-443): the [`OP_DEPTH`] nesting bound (payload container depth
/// `<= OP_DEPTH - 1`, matching `api::class_op` with its outer op wrapper, and each planned slot
/// leaving room for a `w` envelope of [`ENVELOPE_DEPTH`] containers), the 256 KiB payload the
/// server accepts (the same [`crate::op::MAX_PAYLOAD_BYTES`] and the same canonical JSON text
/// `op::validate` measures, §8.3), the 65 535 bytes one `lp` value holds and the 65 535 bound pairs
/// one AD holds (§3.3, §4.9, asked of [`ad::ad_len`], the predicate `ad::ad` asks too), the 65 535
/// bytes of AD a `w` envelope's wraps can bind (§3.5's `lp(context)`), and the 8 MiB of AD one op's
/// sealed fields bind together ([`MAX_PLAN_AD_BYTES`], D-465). [`accept`] calls it over the whole
/// record as the reader sees it — already-sealed fields included — for the writer's input and
/// output and for every reader, so no writer can return a record a reader refuses for its size or
/// depth. Checked arithmetic throughout: a 32-bit build refuses rather than wrapping.
fn limits(limit: Limit<'_>) -> Result<(), Exceeded> {
    match limit {
        Limit::Payload(payload) => {
            // outer `op` is 1 container, matching `api::class_op`'s `parse_bounded(..., OP_DEPTH)`;
            // checked before `serde_json::to_vec` or `classes::classify` (laneB E1 r7 finding 3)
            if exceeds_depth(payload, OP_DEPTH - 1) {
                return Err(Exceeded {
                    code: "bad_input",
                    record: true,
                    reason: "the payload nests deeper than the op depth limit",
                });
            }
            // Count the canonical bytes and stop at the cap without allocating a full copy.
            let mut remaining = RemainingBytes(crate::op::MAX_PAYLOAD_BYTES);
            if serde_json::to_writer(&mut remaining, payload).is_err() {
                return Err(Exceeded {
                    code: "bad_input",
                    record: true,
                    reason: "the payload is past the 256 KiB the server accepts",
                });
            }
            Ok(())
        }
        Limit::ValueDepth(value) => {
            if exceeds_depth(value, envelope::MAX_DEPTH) {
                return Err(Exceeded {
                    code: "bad_input",
                    record: false,
                    reason: "the plaintext nests deeper than the value depth limit",
                });
            }
            Ok(())
        }
        Limit::EnvelopeDepth(value) => {
            if exceeds_depth(value, ENVELOPE_DEPTH) {
                return Err(Exceeded {
                    code: "bad_input",
                    record: false,
                    reason: "the replacement envelope nests deeper than an envelope",
                });
            }
            Ok(())
        }
        Limit::SlotDepth { position } => {
            if position.saturating_add(ENVELOPE_DEPTH) > OP_DEPTH {
                return Err(Exceeded {
                    code: "bad_input",
                    record: false,
                    reason: "no room for its envelope within the op depth limit",
                });
            }
            Ok(())
        }
        Limit::Binding { coordinates, shared, extra, total, wrapped } => {
            let [parent, row] = extra.groups();
            let len = ad::ad_len(&coordinates.borrow(), &[shared, parent, row]).map_err(|e| Exceeded {
                code: e.code(),
                record: false,
                reason: "a coordinate or bound value is past one lp, or the AD past 65 535 bound pairs",
            })?;
            // §3.5, §4.9: each wrap of a `w` envelope binds the field's whole AD as `lp(context)`,
            // so a wrapped field's AD is one lp value too; past it no wrap can be built or opened
            // (laneB E1 fix-r6 item 4, found by the property test)
            if wrapped && u16::try_from(len).is_err() {
                return Err(Exceeded {
                    code: "too_long",
                    record: false,
                    reason: "a w envelope's wraps bind its AD as one lp value, at most 65 535 bytes",
                });
            }
            match total.checked_add(len) {
                Some(sum) if sum <= MAX_PLAN_AD_BYTES => {
                    *total = sum;
                    Ok(())
                }
                _ => Err(Exceeded {
                    code: "bad_input",
                    record: true,
                    reason: "the op's sealed fields bind more than the associated data cap",
                }),
            }
        }
    }
}

/// A local byte counter for the canonical JSON serializer.
struct RemainingBytes(usize);

impl std::io::Write for RemainingBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 =
            self.0.checked_sub(bytes.len()).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::FileTooLarge))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn payload_limit(payload: &Value) -> Result<(), Failure> {
    limits(Limit::Payload(payload)).map_err(|e| Failure::at("", e.code, Some(e.reason.to_string())))
}

/// One slot's copy of the shared bound values, counted in test builds: the plan copies them for a
/// field it will open, and never for one it is about to refuse (laneB E1 fix-r3 R4).
fn copy_common(common: &[(String, String)]) -> Vec<(String, String)> {
    #[cfg(test)]
    tests_counter::note_copied_bytes(common.iter().map(|(name, value)| name.len() + value.len()).sum());
    common.to_vec()
}

/// One value to seal: where it lives, what its envelope binds, its associated data and its
/// plaintext (the value's canonical JSON text, §3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub path: String,
    pub rule: KeyRule,
    pub coordinates: OwnedCoordinates,
    /// The plain values the envelope binds, in §3.3's order, as `(name, canonical JSON text)`.
    pub bound: Vec<(String, String)>,
    /// `seal::ad::ad` over the coordinates and the bound values (§3.3).
    pub ad: Vec<u8>,
    /// The value's canonical JSON text, unpadded (§3.4). `cipher::seal_k` and `cipher::seal_w` pad
    /// their input, so this is what a caller seals as it stands: `seal_k(key, nonce, &slot.ad,
    /// &slot.canonical)`. Padding it first would pad twice, and the value would not open.
    pub canonical: Vec<u8>,
}

/// What [`plan`] answers: the slots to seal, and a digest of the input it planned ([`plan_input`]).
/// [`finish`] takes the digest back and refuses an op or creating op that is not the one planned, so
/// envelopes bound to one payload can never be finished into another (laneB E1 fix-r6 item 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// SHA-256 over the planned op's kind, identity parts and payload and the creating op: opaque
    /// to a caller, which only hands it back to [`finish`].
    pub input: [u8; 32],
    pub slots: Vec<Slot>,
}

/// A plan reads as its slots: `plan.iter()`, `plan.len()` and `&plan[..]` are the slots in path
/// order, as before the digest was added.
impl std::ops::Deref for Plan {
    type Target = [Slot];

    fn deref(&self) -> &[Slot] {
        &self.slots
    }
}

/// The digest [`plan`] returns and [`finish`] checks: SHA-256 over a framed encoding of everything
/// a plan reads — the op's kind, scope, entity id, account id and event id (each marked present or
/// absent), its payload as canonical JSON text, and the creating op's account and payload. Any
/// change between the two calls (an attachment added, another creator, another row) is a different
/// digest. Core's JSON maps are sorted, so the same op always has the same text. Both payloads
/// must fit the depth and byte limits before the digest is computed. Callers finishing a plan
/// normally use [`Plan::input`].
pub fn plan_input(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> Result<[u8; 32], String> {
    payload_limit(op.payload).map_err(|failure| failure.error(op.kind))?;
    if let Some(creator) = created {
        payload_limit(creator.payload).map_err(|failure| failure.error(op.kind))?;
    }
    Ok(plan_input_digest(op, created))
}

/// Both payloads have passed the depth and size limits before entering this serializer.
fn plan_input_digest(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> [u8; 32] {
    #[cfg(test)]
    tests_counter::note_plan_digest();
    use sha2::{Digest, Sha256};
    fn part(hash: &mut Sha256, text: Option<&str>) {
        match text {
            None => hash.update([0u8]),
            Some(text) => {
                hash.update([1u8]);
                hash.update((text.len() as u64).to_be_bytes());
                hash.update(text.as_bytes());
            }
        }
    }
    let mut hash = Sha256::new();
    hash.update(b"chorus-seal-plan/1\0");
    for text in [Some(op.kind), op.scope, op.entity_id, op.account_id, op.event_id] {
        part(&mut hash, text);
    }
    part(&mut hash, Some(&envelope::canonical(op.payload)));
    part(&mut hash, created.map(|c| c.account_id));
    part(&mut hash, created.map(|c| envelope::canonical(c.payload)).as_deref());
    hash.finalize().into()
}

/// The smallest envelope a slot's value can become: a `k` envelope (§3.1) over its padded
/// plaintext (§3.4). A `w` envelope is larger by its wrap list, so a record of these is a lower
/// bound on the finished one: [`plan`] refuses what even this cannot fit, and [`finish`] measures
/// the real envelopes.
fn smallest_envelope(canonical_len: usize) -> Value {
    let ct = pad::padded_len(canonical_len as u64) as usize + envelope::TAG_LEN;
    envelope::Envelope {
        nonce: [0; envelope::NONCE_LEN],
        ct: vec![0; ct],
        sealer: envelope::Sealer::Key([0; envelope::KID_LEN]),
    }
    .to_value()
}

/// A sealed path of this payload that holds a value, with the typed segments that resolve it and
/// the value itself.
struct Present<'a> {
    path: String,
    rule: KeyRule,
    value: &'a Value,
}

/// The sealed paths of this payload that hold a value, in classify's order (§2.2). A `null` is
/// absent (§3.6). A path `classify` produced that this payload cannot resolve is an error, never a
/// skip: an unresolvable sealed path is exactly how a value would go out in the clear.
fn present<'a>(
    kind: &str,
    classified: &classes::Classified,
    payload: &'a Value,
    index: &IdIndex,
) -> Result<Vec<Present<'a>>, String> {
    let mut out = Vec::with_capacity(classified.sealed.len());
    for (path, rule) in &classified.sealed {
        let Some(segments) = classified.segments(path) else {
            return Err(format!("{kind}: the sealed path {path} has no segments"));
        };
        let Some(value) = at(payload, segments, index) else {
            // a path a consumer cannot find is exactly how a value would stay plain: refuse it
            return Err(format!("{kind}: the sealed path {path} cannot be resolved in the payload"));
        };
        if !value.is_null() {
            out.push(Present { path: path.clone(), rule: *rule, value });
        }
    }
    Ok(out)
}

/// Which reader judges a record. Every reader reads the same states ([`held`]) and applies the
/// same [`limits`]; this names how it answers each state, in [`accept`] and nowhere else:
///
/// | state | `Writer` | `Plain` | `Sent` | `Opener` | `Server` |
/// | --- | --- | --- | --- | --- | --- |
/// | plaintext | seal it | seal it | `must_seal` | `must_seal` | `must_seal` |
/// | readable envelope | keep it | `bad_input` | keep it | open or refill | pass |
/// | later version | `bad_input` | `bad_input` | `bad_input` | listed `newer` | `newer_version` |
/// | anything else | its code | its code | its code | its code | its code |
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// The writer's input ([`plan`], [`finish`]): plaintext is what it seals. A later version is
    /// not this build's to rewrite, so the record is refused rather than sealed over (§3.1; laneB
    /// E1 fix-r5 finding 3).
    Writer,
    /// A reseal's plaintext input. Every sealed field is plaintext or absent; a value that looks
    /// sealed is refused, since a plan would keep it as an envelope rather than seal it as content.
    Plain,
    /// A record as the writer hands it over ([`finish`]'s output, [`plan`]'s predicted output):
    /// every sealed field holds an envelope this build reads.
    Sent,
    /// The sealed input of [`open_plan`] and [`open_finish`] (§8.3). A later version is
    /// "needs a newer Chorus", kept apart so a readable sibling still opens.
    Opener,
    /// [`check`], the server's keyless view (§8.2): a later version is refused as a new write.
    Server,
}

/// Whether [`accept`] measures §3.3's binding of each field: only a reader that has the op's
/// coordinates and, for an edit, the creating op can.
#[derive(Clone, Copy)]
enum Bind<'c> {
    Skip,
    Measure(Option<classes::Created<'c>>),
}

/// One way a reader refuses a record or one of its fields: `(path, code)`, an empty path for the
/// whole record (§8.3), and a reason for a writer's error text.
struct Failure {
    path: String,
    code: &'static str,
    reason: Option<String>,
}

impl Failure {
    fn at(path: &str, code: &'static str, reason: Option<String>) -> Self {
        Self { path: path.to_string(), code, reason }
    }

    /// As a writer's (or the refill's) error: `{kind}: {path}: {code} ({reason})`, the path left out
    /// for a whole-record refusal as §8.3 answers it.
    fn error(&self, kind: &str) -> String {
        let reason = self.reason.as_ref().filter(|r| !r.is_empty()).map_or_else(String::new, |r| format!(" ({r})"));
        if self.path.is_empty() {
            format!("{kind}: {}{reason}", self.code)
        } else {
            format!("{kind}: {}: {}{reason}", self.path, self.code)
        }
    }
}

/// §3.3's associated data for one field, measured by [`limits`] but not built.
struct Binding {
    coordinates: OwnedCoordinates,
    extra: classes::ExtraBounds,
}

/// What the reader goes on with at one sealed path: plaintext the writer seals, or an envelope it
/// keeps, opens or refills.
enum Accepted<'a> {
    Seal(&'a Value),
    Open(envelope::Envelope, &'a Value),
}

/// One accepted field, with its binding when [`Bind::Measure`] asked for it.
struct Judged<'a> {
    path: String,
    rule: KeyRule,
    value: Accepted<'a>,
    binding: Option<Binding>,
}

/// A reader's verdict on one record: the fields it goes on with, the ones it refuses (in classify
/// order, then the plain paths shaped like envelopes), the later-version fields an opener lists
/// apart, the record's classification and its shared bound values.
struct Verdict<'a, 'c> {
    classified: std::borrow::Cow<'c, classes::Classified>,
    fields: Vec<Judged<'a>>,
    failures: Vec<Failure>,
    newer: Vec<(String, u64)>,
    common: Vec<(String, String)>,
}

/// The reader's acceptance of one record (§3.1–§3.6, §8.2, §8.3), and the one place a record's
/// states and limits become answers (laneB E1 fix-r6, D-443). Every writer exit ([`plan`] on its
/// input and its predicted output, [`finish`] on its input and its output) and every reader
/// ([`open_plan`], [`open_finish`], [`check`]) calls it, so a writer can return only what the
/// reader accepts: the payload cap first, then one classification, then each present sealed path
/// read once ([`held`]) with its binding measured against the record's [`limits`], then the plain
/// paths shaped like envelopes. `Err` refuses the whole record (an empty path); `classified` reuses
/// a classification the caller already has. The writer passes the same copy binding cache to its
/// two acceptance passes because it replaces only sealed leaves.
fn accept<'a, 'c>(
    reader: Reader,
    op: OpParts<'a>,
    bind: Bind<'_>,
    classified: Option<&'c classes::Classified>,
    copies: &mut classes::CopyBindings,
) -> Result<Verdict<'a, 'c>, Failure> {
    let record = |code: &'static str, reason: String| Failure { path: String::new(), code, reason: Some(reason) };
    // F3: the payload cap first, so a hostile op's size never reaches classify or a per-field scan
    payload_limit(op.payload)?;
    let classified = match classified {
        Some(classified) => std::borrow::Cow::Borrowed(classified),
        None => std::borrow::Cow::Owned(classes::classify(op.kind, op.payload).map_err(|e| record("bad_input", e))?),
    };
    // one index of the payload's id-addressed arrays for the whole op (F3)
    let index = IdIndex::new(op.payload);
    let presented = present(op.kind, &classified, op.payload, &index).map_err(|e| record("bad_input", e))?;
    let mut fields = Vec::with_capacity(presented.len());
    let mut failures: Vec<Failure> = Vec::new();
    let mut newer: Vec<(String, u64)> = Vec::new();
    // §3.3's shared values once for the whole op, never once per field (A1)
    let mut common: Option<Result<Vec<(String, String)>, String>> = None;
    let mut ad_total = 0usize;
    for sealed in presented {
        let path = sealed.path;
        // the state, and the code this reader answers for a plaintext field (the writer seals it)
        let (value, plain_code) = if reader == Reader::Plain {
            if let Some((code, reason)) = plain_value_problem(sealed.rule, &path, sealed.value) {
                failures.push(Failure::at(&path, code, reason.map(str::to_string)));
                continue;
            }
            (Accepted::Seal(sealed.value), None)
        } else {
            match held(sealed.rule, sealed.value) {
                // §3.6: a file key (or a card's own avatar key) is `b64(F)` for 32 bytes. A plaintext
                // record holding another value is one its reader refuses once opened, so the writer's
                // input refuses it here, the one place a record is accepted
                // (laneB E1 r6 review finding 1, fix-r7 item 1)
                Held::Plain(value) if reader == Reader::Writer && file_key_problem(&path, value) => {
                    failures.push(Failure::at(
                        &path,
                        "bad_input",
                        Some("a file key is the base64url of 32 bytes".into()),
                    ));
                    continue;
                }
                Held::Plain(value) if reader == Reader::Writer => (Accepted::Seal(value), None),
                Held::Plain(value) => (Accepted::Seal(value), Some("must_seal")),
                Held::Envelope(parsed, value) => (Accepted::Open(parsed, value), None),
                // §3.1: a later `$s` is "needs a newer Chorus" for a reader, a new write the server
                // refuses, and a record a writer of this build cannot rewrite
                Held::Newer(version) => {
                    match reader {
                        Reader::Opener => newer.push((path, version)),
                        Reader::Server => failures.push(Failure { path, code: "newer_version", reason: None }),
                        Reader::Writer | Reader::Sent => failures.push(Failure {
                            path,
                            code: "bad_input",
                            reason: Some("the field's envelope is of a later version this build cannot rewrite".into()),
                        }),
                        Reader::Plain => unreachable!("Reader::Plain handled above"),
                    }
                    continue;
                }
                Held::Bad(code) => {
                    failures.push(Failure { path, code, reason: None });
                    continue;
                }
            }
        };
        if matches!(reader, Reader::Writer | Reader::Plain) && matches!(value, Accepted::Seal(_)) {
            let position = 1 + classified.segments(&path).map_or(0, <[_]>::len);
            if let Err(e) = limits(Limit::SlotDepth { position }) {
                failures.push(Failure::at(&path, e.code, Some(e.reason.to_string())));
                continue;
            }
        }
        // §3.3's binding of a field that carries (or will carry) an envelope, measured against the
        // record's limits over every such field — plaintext and already sealed alike — because the
        // reader binds all of them once the writer is done (laneB E1 fix-r5 finding 2). The field's
        // own values are validated first and the shared list measured by reference, so a refused
        // field copies nothing proportional to the list (R4).
        let binding: Result<Option<Binding>, Failure> = match bind {
            Bind::Skip => Ok(None),
            Bind::Measure(created) => 'measure: {
                let coordinates = match classes::coordinates_classified(op, &classified, &path) {
                    Ok(coordinates) => coordinates,
                    Err(e) => break 'measure Err(Failure::at(&path, "bad_input", Some(e))),
                };
                let segments = classified.segments(&path).expect("present resolved the sealed path");
                let extra = match classes::bound_extra(op.kind, op.payload, &path, segments, created, copies) {
                    Ok(extra) => extra,
                    Err(e) => break 'measure Err(Failure::at(&path, "bad_input", Some(e))),
                };
                let shared = common.get_or_insert_with(|| {
                    classes::bound_common(op.kind, op.account_id, op.payload, created).map(|(_, bound)| bound)
                });
                let shared = match shared {
                    Ok(shared) => shared,
                    Err(e) => break 'measure Err(Failure::at(&path, "bad_input", Some(e.clone()))),
                };
                let wrapped =
                    matches!(&value, Accepted::Open(parsed, _) if matches!(parsed.sealer, envelope::Sealer::Wraps(_)));
                let limit =
                    Limit::Binding { coordinates: &coordinates, shared, extra: &extra, total: &mut ad_total, wrapped };
                match limits(limit) {
                    Ok(()) => Ok(Some(Binding { coordinates, extra })),
                    // the running total stops at the first field past the cap, so a hostile record is
                    // refused from lengths alone before any later field is looked at (A2, D-465)
                    Err(e) if e.record => return Err(record(e.code, e.reason.to_string())),
                    Err(e) => Err(Failure::at(&path, e.code, Some(e.reason.to_string()))),
                }
            }
        };
        match (plain_code, binding) {
            // a reader answers plaintext by its state; its binding still counted above
            (Some(code), _) => failures.push(Failure { path, code, reason: None }),
            (None, Ok(binding)) => fields.push(Judged { path, rule: sealed.rule, value, binding }),
            (None, Err(failure)) => failures.push(failure),
        }
    }
    // §3.1: a plain value must not look sealed; every reader refuses it, and a writer never seals
    // around it (laneB F5, Astra 8)
    for path in plain_envelopes(&classified, op.payload, &index) {
        failures.push(Failure {
            path,
            code: "bad_envelope",
            reason: Some("a plain value shaped like an envelope".into()),
        });
    }
    let common = common.and_then(Result::ok).unwrap_or_default();
    Ok(Verdict { classified, fields, failures, newer, common })
}

/// The containers the op entry points (`api::seal_op_*`) allow around a sealed value, on top of the
/// value's own [`envelope::MAX_DEPTH`]: the op object, the payload object and up to five within the
/// payload (for example around `quote.items.<i>.attachments.<j>.filename`).
pub const OP_WRAPPER_DEPTH: usize = 7;

/// How deeply a whole op's JSON may nest where the op entry points read it.
pub const OP_DEPTH: usize = envelope::MAX_DEPTH + OP_WRAPPER_DEPTH;

/// The containers an envelope occupies where its value stood: a `w` envelope's object, its wrap
/// list and one `[kid, wrap]` pair (a `k` envelope needs only the first).
const ENVELOPE_DEPTH: usize = 3;

/// What to seal in this op: a slot for every sealed path present that still holds plaintext (§3.3).
/// `created` is the op that created the item for an edit, whose values its envelopes bind
/// ([`classes::bound_values_opt`]).
///
/// The record is judged by the reader's own acceptance ([`accept`]): a value that is already a
/// well-formed envelope (§3.1) gets no slot, so planning a sealed op is the empty list (a retry
/// does not seal twice) and `finish` leaves it as it stands; a field of a later version makes the
/// record one this build cannot rewrite, so it is refused rather than sealed over or written as
/// content; and anything else the reader would refuse is refused here instead of being sealed
/// around. Every limit is measured over every field that will carry an envelope — the plaintext
/// ones and those already sealed — so a plan can never hand a caller a record the reader refuses
/// (D-465, laneB E1 fix-r5, fix-r6).
///
/// A sealed path must leave room for its envelope: the op the caller finishes is read again by
/// `finish`, `check` and `open` within [`OP_DEPTH`], so a value whose position (the op object, the
/// payload and every container on its path) plus a `w` envelope would pass that bound is refused
/// here, before anything is sealed, rather than sealed into an op no reader accepts (b3-r3 A2).
///
/// The plan's own output is judged as the reader will judge the finished record: each slot's path
/// holding the smallest envelope its value can become ([`smallest_envelope`]), every limit measured
/// over that whole record. A record that cannot fit even so is refused here; [`finish`] measures the
/// real envelopes (laneB E1 r5 review finding 1, fix-r6 item 2).
///
/// A retry may hand back a record with some fields already sealed (`must_seal`: the device seals
/// what is left and sends again), and `plan` keeps each well-formed envelope as it stands. A writer
/// without keys cannot tell under which epoch or binding such an envelope was sealed, so this is
/// right only for envelopes this device sealed for this exact op; a reseal after §8.2's
/// `stale_key` starts from plaintext through [`reseal`] instead (laneB E1 r5 review finding 4).
pub fn plan(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> Result<Plan, String> {
    plan_from(Reader::Writer, op, created)
}

/// [`plan`] for §8.2's `stale_key` retry: "the device reseals pending ops under current keys and
/// sends again". A reseal starts from the op's plaintext — the device's pending copy, or the op
/// opened with its keys ([`open`]) — because a writer without keys cannot vouch for an envelope
/// already in the record: it may be sealed under the stale epoch or bind values the record no
/// longer holds. So a record that still holds an envelope (or a later-version field) at any sealed
/// path is refused with an error naming it, never planned around and resent; from plaintext it is
/// exactly [`plan`], and [`finish`] takes its digest. Before using [`Opened::op`] for a retry,
/// require both [`Opened::locked`] and [`Opened::newer`] to be empty. Their nulls are placeholders;
/// null in pending plaintext remains an ordinary absent value.
pub fn reseal(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> Result<Plan, String> {
    plan_from(Reader::Plain, op, created)
}

/// The body of [`plan`] and [`reseal`]: `input` is the reader that judges the writer's input
/// (`Writer` keeps an envelope already present, `Plain` refuses it).
fn plan_from(input: Reader, op: OpParts<'_>, created: Option<classes::Created<'_>>) -> Result<Plan, String> {
    let kind = op.kind;
    if let Some(creator) = created {
        payload_limit(creator.payload).map_err(|failure| failure.error(kind))?;
    }
    let mut copies = classes::CopyBindings::default();
    let verdict = accept(input, op, Bind::Measure(created), None, &mut copies).map_err(|f| f.error(kind))?;
    // the reader's own acceptance of this record: a value it cannot read is never sealed around
    // (laneB E1 Astra A4, fix-r5 findings 1 and 3)
    if let Some(failure) = verdict.failures.first() {
        return Err(failure.error(kind));
    }
    let Verdict { classified, fields, common, .. } = verdict;
    // only plaintext is planned: a value that is already an envelope has nothing to seal, so a
    // caller re-planning a sealed op gets the empty list and cannot seal an envelope twice (F1)
    let mut slots: Vec<Slot> = Vec::with_capacity(fields.len());
    for field in fields {
        let Accepted::Seal(value) = field.value else { continue };
        let path = field.path;
        // the writer's acceptance measured every field's binding and slot depth, or refused the
        // record above
        let Some(Binding { coordinates, extra }) = field.binding else {
            return Err(format!("{kind}: {path}: bad_input (no binding)"));
        };
        // §3.6's file-key rule is the writer's acceptance (`accept`), so no slot leaves `plan` that
        // the writer's own reader rejects (fix-r4 F1, fix-r7 item 1). §3.4: a fraction, an integer outside ±(2^53 - 1) or nesting past the limit has no text
        // every platform reproduces, so it can never be a sealed value: the same check the
        // single-value entry points use refuses it here, before anything is encrypted
        let canonical =
            envelope::canonical_value(value).map_err(|e| format!("{kind}: {path}: {}", e.code()))?.into_bytes();
        let mut bound = copy_common(&common);
        bound.extend(extra.groups().into_iter().flatten().cloned());
        let ad = ad::ad(&coordinates.borrow(), &bound).map_err(|e| format!("{kind}: {path}: {}", e.code()))?;
        slots.push(Slot { path, rule: field.rule, coordinates, bound, ad, canonical });
    }
    // the reader's acceptance of the record this plan will become, before anything is sealed
    let mut predicted = op.payload.clone();
    let predicted_index = IdIndex::new(&predicted);
    for slot in &slots {
        let segments = classified
            .segments(&slot.path)
            .ok_or_else(|| format!("{kind}: the sealed path {} has no segments", slot.path))?;
        if !set(&mut predicted, segments, smallest_envelope(slot.canonical.len()), &predicted_index) {
            return Err(format!("{kind}: {} is not in the payload", slot.path));
        }
    }
    let sent = accept(
        Reader::Sent,
        OpParts { payload: &predicted, ..op },
        Bind::Measure(created),
        Some(&*classified),
        &mut copies,
    )
    .map_err(|f| f.error(kind))?;
    if let Some(failure) = sent.failures.first() {
        return Err(failure.error(kind));
    }
    Ok(Plan { input: plan_input_digest(op, created), slots })
}

/// Put each envelope at its path (a value in §3.1's form) and return the payload. Refuses a slot
/// list that does not name exactly the paths [`plan`] returned for this payload: a sealed value
/// can never be left plain by mistake, and no envelope can be put at a path that is not sealed. A
/// sealed path that already holds an envelope needs no slot, so finishing a sealed op with the
/// empty list gives it back unchanged.
///
/// The finished payload is judged once more by the reader's acceptance ([`accept`]): a card
/// carrying a wrap list, a value that looks sealed but is not an envelope, a ciphertext that is no
/// padded size, a path left plaintext, a binding the reader cannot build or a record past a limit
/// is a writer error, never a returned op (laneB E1 fix-r5 finding 1, fix-r6).
///
/// `op` and `created` are the ones planned, and `input` is the [`Plan::input`] plan returned for
/// them: an op whose payload, identity or creating op changed between the two calls (an attachment
/// added, so every envelope binds a list the record no longer holds) is refused before anything is
/// put in place (laneB E1 r5 review finding 3, fix-r6 item 2).
pub fn finish(
    op: OpParts<'_>,
    created: Option<classes::Created<'_>>,
    input: &[u8; 32],
    sealed: &[(String, Value)],
) -> Result<Value, String> {
    let kind = op.kind;
    if plan_input(op, created)? != *input {
        return Err(format!("{kind}: bad_input (the op or its creating op is not the one planned)"));
    }
    let mut copies = classes::CopyBindings::default();
    let verdict = accept(Reader::Writer, op, Bind::Measure(created), None, &mut copies).map_err(|f| f.error(kind))?;
    if let Some(failure) = verdict.failures.first() {
        return Err(failure.error(kind));
    }
    // the paths that still hold plaintext, as the writer's acceptance read them
    let mut want: Vec<&str> = verdict
        .fields
        .iter()
        .filter(|field| matches!(field.value, Accepted::Seal(_)))
        .map(|field| field.path.as_str())
        .collect();
    let mut seen: Vec<&str> = sealed.iter().map(|(path, _)| path.as_str()).collect();
    // one sorted pass names a duplicate, rather than comparing every name with every other (A1)
    seen.sort_unstable();
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is sealed twice", pair[0]));
    }
    want.sort_unstable();
    if !same_paths(&seen, &want) {
        // no per-path scan of the other list: a stale list missing one of many paths answers at
        // once, and a same-length list costs one comparison per path (laneB E1 fix-r4 F4)
        return Err(format!("{kind}: slots do not match the sealed paths"));
    }
    let classified: &classes::Classified = &verdict.classified;
    let mut out = op.payload.clone();
    // the clone's own id index, built before the first write (F3; see `open_finish`)
    let out_index = IdIndex::new(&out);
    for (path, envelope) in sealed {
        // `present` skips `Value::Null`, so a `null` slot would otherwise vanish from `Reader::Sent`
        // and silently wipe the planned field (laneB E1 r7 finding 1)
        if envelope.is_null() {
            return Err(format!("{kind}: {path}: must_seal (a planned slot cannot be null)"));
        }
        let segments =
            classified.segments(path).ok_or_else(|| format!("{kind}: the sealed path {path} has no segments"))?;
        limits(Limit::EnvelopeDepth(envelope))
            .map_err(|e| Failure::at(path, e.code, Some(e.reason.to_string())).error(kind))?;
        if !set(&mut out, segments, envelope.clone(), &out_index) {
            return Err(format!("{kind}: {path} is not in the payload"));
        }
    }
    // the reader's acceptance of the writer's own output: every sealed path holds an envelope it
    // reads, none is left plaintext, and the record is within every limit
    {
        let output = OpParts { payload: &out, ..op };
        let sent = accept(Reader::Sent, output, Bind::Measure(created), Some(classified), &mut copies)
            .map_err(|f| f.error(kind))?;
        if let Some(failure) = sent.failures.first() {
            return Err(failure.error(kind));
        }
        if sent.fields.len() != verdict.fields.len() {
            return Err(format!("{kind}: bad_input (a planned slot disappeared on finish)"));
        }
    }
    Ok(out)
}

/// One sealed value to open: where it lives, the key its rule names, the associated data [`plan`]
/// builds, and the envelope as it stands.
#[derive(Clone, Debug)]
pub struct OpenSlot {
    pub path: String,
    pub rule: KeyRule,
    /// The audience field whose key opens it; `None` for every other rule ([`KeyRule::field`]).
    pub field: Option<&'static str>,
    pub coordinates: OwnedCoordinates,
    /// The plain values the envelope binds, in §3.3's order, as `(name, canonical JSON text)`.
    pub bound: Vec<(String, String)>,
    /// The associated data §3.3 binds this value's path, row and bound values to.
    pub ad: Vec<u8>,
    /// The key ids the envelope names, in its own order: what the caller is asked for.
    pub kids: Vec<[u8; envelope::KID_LEN]>,
    /// The envelope as the payload carries it, for a caller that opens it with its own cipher.
    pub envelope: Value,
    /// The parsed envelope, kept so [`open`] does not read the same value twice (D-443). Only the
    /// cipher build reads it: the web opens `envelope` with WebCrypto.
    #[cfg(feature = "seal")]
    parsed: envelope::Envelope,
}

/// What to open in one op (§8.3): the slots to open, the paths that are already refused, and the
/// paths whose envelope is a later version this build cannot read. One failure is `(path, code)`;
/// an empty path means the op itself could not be classified.
#[derive(Clone, Debug)]
pub struct OpenPlan {
    pub slots: Vec<OpenSlot>,
    pub failures: Vec<(String, &'static str)>,
    /// Sealed paths holding an envelope of a `$s` newer than this build (§3.1): the field shows
    /// "needs a newer Chorus", and the record does not fail. Kept apart from `failures` so a newer
    /// field beside a readable one does not hide it (laneB E1 Astra A10).
    pub newer: Vec<(String, u64)>,
}

/// What opening one op produced (§8.3): the payload with every value that opened put back and the
/// other sealed paths left `null`, and the paths that are locked (no key held yet) or hold a newer
/// envelope. A locked field beside a readable one never hides it (laneB E1 Astra A10).
#[derive(Clone, Debug)]
pub struct Opened {
    pub op: Value,
    pub locked: Vec<String>,
    pub newer: Vec<String>,
}

/// What to open in this op, without a cipher: a slot for every sealed path present, with the AD
/// [`plan`] builds and the envelope as it stands. A sealed path holding a plain value is
/// `must_seal`; a malformed envelope is its parse code; a plain path holding something shaped like
/// an envelope is `bad_envelope` (§3.1). A path that cannot be classified is `bad_input` for the
/// whole op, as in [`open`], and so is one past a record limit (the payload cap, or sealed fields
/// that together bind more AD than plan accepts: D-465, §8.3). The verdict is [`accept`]'s, the
/// same one [`plan`] asks, so a plan's success is this reader's success (laneB E1 fix-r5, fix-r6).
pub fn open_plan(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> OpenPlan {
    prepared_open(op, created).0
}

/// Keep the classification for native refill. A terminal refusal has no classification to use.
fn prepared_open(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> (OpenPlan, Option<classes::Classified>) {
    // The payload and AD caps refuse the whole record before the cipher or refill can run.
    let mut copies = classes::CopyBindings::default();
    let verdict = match accept(Reader::Opener, op, Bind::Measure(created), None, &mut copies) {
        Ok(verdict) => verdict,
        Err(failure) => {
            return (
                OpenPlan { slots: Vec::new(), failures: vec![(failure.path, failure.code)], newer: Vec::new() },
                None,
            );
        }
    };
    let Verdict { classified, fields, failures, mut newer, common, .. } = verdict;
    let mut failures: Vec<(String, &'static str)> = failures.into_iter().map(|f| (f.path, f.code)).collect();
    let mut slots = Vec::with_capacity(fields.len());
    for field in fields {
        let path = field.path;
        // an opener's verdict holds envelopes only, each with its measured binding
        let (Accepted::Open(parsed, value), Some(Binding { coordinates, extra })) = (field.value, field.binding) else {
            failures.push((path, "bad_input"));
            continue;
        };
        // R4: the copy is made only once the limits have accepted this field
        let mut bound = copy_common(&common);
        bound.extend(extra.groups().into_iter().flatten().cloned());
        let ad = match ad::ad(&coordinates.borrow(), &bound) {
            Ok(ad) => ad,
            Err(e) => {
                failures.push((path, e.code()));
                continue;
            }
        };
        let kids: Vec<[u8; envelope::KID_LEN]> = match &parsed.sealer {
            envelope::Sealer::Key(kid) => vec![*kid],
            envelope::Sealer::Wraps(wraps) => wraps.iter().map(|(kid, _)| *kid).collect(),
        };
        slots.push(OpenSlot {
            field: field.rule.field(),
            path,
            rule: field.rule,
            coordinates,
            bound,
            ad,
            kids,
            envelope: value.clone(),
            #[cfg(feature = "seal")]
            parsed,
        });
    }
    crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
    crate::sort::by(&mut newer, |a, b| a.0.cmp(&b.0));
    (OpenPlan { slots, failures, newer }, Some(classified.into_owned()))
}

/// Put each opened value back at its path and return the payload (§8.3). Refuses a slot list that
/// is not exactly the sealed paths of this payload — a missing, extra or duplicate path — a sealed
/// path whose value is no envelope, and a plain value shaped like an envelope (`bad_envelope`,
/// §3.1). Nothing is changed unless the whole list matches.
///
/// `op` and `created` are the op as it arrived and the op that created its item, as [`open_plan`]
/// took them: the refill measures each wire field's §3.3 binding against the same limits as the
/// opener. Replacing sealed leaves leaves these bindings intact. Each provided plaintext and the
/// final payload have their own depth limits, independent of headroom for a future envelope.
pub fn open_finish(
    op: OpParts<'_>,
    created: Option<classes::Created<'_>>,
    opened: &[(String, Value)],
) -> Result<Value, String> {
    let kind = op.kind;
    // F3: the refill boundary applies the same limits, before classify or any lookup; every sealed
    // path present must still hold an envelope this build reads, since an opened value belongs where
    // one was. A later version is not an error, but it is refilled as null only (R7)
    let mut copies = classes::CopyBindings::default();
    let verdict = accept(Reader::Opener, op, Bind::Measure(created), None, &mut copies).map_err(|f| f.error(kind))?;
    // the first failure in path order, as `open_plan` sorts them (§8.3): a plain path holding an
    // envelope (`channel_id`) is named before the bindings it breaks
    if let Some(failure) = verdict.failures.iter().min_by(|a, b| a.path.cmp(&b.path)) {
        return Err(failure.error(kind));
    }
    let newer: std::collections::BTreeSet<&str> = verdict.newer.iter().map(|(path, _)| path.as_str()).collect();
    let mut seen: Vec<&str> = Vec::with_capacity(opened.len());
    for (path, _) in opened {
        seen.push(path);
    }
    seen.sort_unstable();
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is opened twice", pair[0]));
    }
    let mut expected: Vec<&str> =
        verdict.fields.iter().map(|field| field.path.as_str()).chain(newer.iter().copied()).collect();
    expected.sort_unstable();
    if !same_paths(&seen, &expected) {
        // as `finish`: a length difference answers at once, a same-length one in one pass (F4)
        return Err(format!("{kind}: slots do not match the sealed paths"));
    }
    for (path, value) in opened {
        if value.is_null() {
            // The split protocol uses null for locked/newer fields. Cipher callers validate
            // authenticated nulls before they add any of these placeholders.
            continue;
        }
        if newer.contains(path.as_str()) {
            return Err(format!("{kind}: {path}: bad_input (a field of a newer version is refilled as null)"));
        }
        if let Some(code) = value_problem(path, value) {
            return Err(Failure::at(path, code, None).error(kind));
        }
    }
    refill_payload(op, &verdict.classified, opened.iter().map(|(path, value)| (path.clone(), value.clone())))
        .map_err(|failure| failure.error(kind))
}

/// Only the values at already classified sealed leaves change. Their shape is checked before
/// refill, and the plain AD inputs stay the same. Envelope headroom applies to new writer slots;
/// the reader checks the actual input wire depth, per-value plaintext depth and final payload.
fn refill_payload(
    op: OpParts<'_>,
    classified: &classes::Classified,
    values: impl IntoIterator<Item = (String, Value)>,
) -> Result<Value, Failure> {
    let mut out = op.payload.clone();
    let index = IdIndex::new(&out);
    for (path, value) in values {
        let segments = classified.segments(&path).ok_or_else(|| Failure::at(&path, "bad_input", None))?;
        if !set(&mut out, segments, value, &index) {
            return Err(Failure::at(&path, "bad_input", None));
        }
    }
    payload_limit(&out)?;
    Ok(out)
}

/// Open every sealed value of an op: ask `resolve` for the keys each slot's rule names and open it
/// with the associated data [`plan`] builds (§8.3). A value whose key the device does not hold yet
/// is reported as locked and a later-version field as newer; both leave their path `null` and never
/// hide a sibling that opened. Any other failure — a tag that does not verify, bad padding, bad
/// JSON, a plain value where an envelope belongs — fails the record as a whole, with nothing
/// opened. The cipher runs between the shared open planning and refill (D-443).
#[cfg(feature = "seal")]
pub fn open(
    op: OpParts<'_>,
    created: Option<classes::Created<'_>>,
    resolve: impl Fn(KeyRule, Option<&'static str>, &[[u8; envelope::KID_LEN]]) -> Vec<[u8; 32]>,
) -> Result<Opened, Vec<(String, &'static str)>> {
    let (OpenPlan { slots, mut failures, newer }, classified) = prepared_open(op, created);
    let Some(classified) = classified else { return Err(failures) };
    let mut opened: Vec<(String, Value)> = Vec::with_capacity(slots.len());
    let mut locked: Vec<String> = Vec::new();
    for slot in slots {
        let keys = resolve(slot.rule, slot.field, &slot.kids);
        // the opener's own refusal code (`bad_input`), as `api::seal_open` and the page's and
        // worker's openers answer: one code for "the plaintext is no JSON value" (laneB F8, Neon 7)
        let result = cipher::open(&slot.parsed, cipher::held_in(&keys), &slot.ad)
            .and_then(|plain| envelope::parse_bounded(&plain, envelope::MAX_DEPTH));
        match result {
            Ok(value) => match value_problem(&slot.path, &value) {
                Some(code) => failures.push((slot.path, code)),
                None => opened.push((slot.path, value)),
            },
            // §8.3: a key the device does not hold yet leaves that field locked, not the record
            Err(Error::NoKey) => locked.push(slot.path),
            Err(e) => failures.push((slot.path, e.code())),
        }
    }
    if !failures.is_empty() {
        crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
        return Err(failures);
    }
    let newer: Vec<String> = newer.into_iter().map(|(path, _)| path).collect();
    let nulls = locked.iter().chain(&newer).map(|path| (path.clone(), Value::Null));
    let op = refill_payload(op, &classified, opened.into_iter().chain(nulls))
        .map_err(|failure| vec![(failure.path, failure.code)])?;
    Ok(Opened { op, locked, newer })
}

/// The server's keyless view of a sealed op (§8.2): every sealed path present holds a well-formed
/// envelope with a Padmé-size ciphertext (`must_seal`, `bad_envelope`, `bad_size`), and no plain
/// path holds an object with `$s` (`bad_envelope`). Every failure as `(path, code)`; empty passes.
/// It asks [`accept`] directly, which applies the payload cap before it classifies: a record past
/// the cap is refused before any field is read (§8.3; laneB E1 r6 review finding 3, fix-r7 item 3),
/// and one that cannot be classified is one `bad_input`.
pub fn check(kind: &str, payload: &Value) -> Vec<(String, &'static str)> {
    let op = OpParts { kind, scope: None, entity_id: None, account_id: None, event_id: None, payload };
    server_failures(accept(Reader::Server, op, Bind::Skip, None, &mut classes::CopyBindings::default()))
}

/// The server's answer to its verdict: a whole-record refusal as one `(path, code)` (an empty
/// path), else every field's failure sorted by path.
fn server_failures(verdict: Result<Verdict<'_, '_>, Failure>) -> Vec<(String, &'static str)> {
    let verdict = match verdict {
        Ok(verdict) => verdict,
        Err(failure) => return vec![(failure.path, failure.code)],
    };
    let mut failures: Vec<(String, &'static str)> = verdict.failures.into_iter().map(|f| (f.path, f.code)).collect();
    crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
    failures
}

/// Does this op hold an envelope (ENCRYPTION §9.1)? The **one** answer to that question: the
/// version gate withholds such ops from a device below its account's gate (the server's per-op
/// filter, pages, digests and fan-out all ask this, never `$s` themselves).
///
/// An op holds one when a value at one of its kind's sealed paths ([`classes::SEALED`], resolved
/// by [`classes::classify`]) is an envelope ([`envelope::looks_sealed`]). A payload with no `$s`
/// object anywhere answers no at once, without classifying. One that cannot be classified (a kind
/// this build does not know, a malformed payload) and has a `$s` object somewhere answers yes: an
/// old core is never sent what might be sealed. Key records (§4.8) are all plain, so they never
/// hold one and still reach every device.
pub fn holds_envelope(kind: &str, payload: &Value) -> bool {
    if !any_object_with_sealed_key(payload) {
        return false;
    }
    match classes::classify(kind, payload) {
        Ok(classified) => {
            let index = IdIndex::new(payload);
            classified.sealed.iter().any(|(path, _)| {
                classified.segments(path).and_then(|s| at(payload, s, &index)).is_some_and(envelope::looks_sealed)
            })
        }
        Err(_) => true,
    }
}

/// Whether any object in `root`, at any depth, looks like an envelope. Iterative, so a deep value
/// cannot overflow the stack.
fn any_object_with_sealed_key(root: &Value) -> bool {
    let mut stack = vec![root];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(map) => {
                if envelope::looks_sealed(value) {
                    return true;
                }
                stack.extend(map.values());
            }
            Value::Array(items) => stack.extend(items.iter()),
            _ => {}
        }
    }
    false
}

/// The plain paths of this payload whose value looks like an envelope (§3.1: an object with `$s`).
/// One definition for [`plan`], which refuses the op, and [`check`] and [`open`], which report each
/// as `bad_envelope`: a plan can never produce an op its checker or reader rejects (Astra 8).
fn plain_envelopes(classified: &classes::Classified, payload: &Value, index: &IdIndex) -> Vec<String> {
    classified
        .plain
        .iter()
        .filter(|path| {
            classified.segments(path).and_then(|s| at(payload, s, index)).is_some_and(envelope::looks_sealed)
        })
        .cloned()
        .collect()
}

/// A count of the element visits an `Id` segment makes, for the regression that pins opening an op
/// to work linear in its size (laneB E1 fix-r2 F3). Test builds only; per thread, as the tests run
/// in parallel.
#[cfg(test)]
pub(crate) mod tests_counter {
    use std::cell::Cell;

    thread_local! {
        static ID_VISITS: Cell<usize> = const { Cell::new(0) };
        static COPIED_BYTES: Cell<usize> = const { Cell::new(0) };
        static PATH_COMPARES: Cell<usize> = const { Cell::new(0) };
        static PLAN_DIGESTS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note_id_visit() {
        ID_VISITS.with(|c| c.set(c.get() + 1));
    }

    // the readers are only read by the seal-gated tests: without the ciphers they would be dead code
    #[cfg(feature = "seal")]
    pub(crate) fn id_visits() -> usize {
        ID_VISITS.with(Cell::get)
    }

    pub(crate) fn note_plan_digest() {
        PLAN_DIGESTS.with(|count| count.set(count.get() + 1));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn take_plan_digests() -> usize {
        PLAN_DIGESTS.with(|count| count.replace(0))
    }

    /// One comparison of two path names in a slot-list match: the bound the mismatch diagnostics
    /// must stay inside (laneB E1 fix-r4 F4).
    pub(crate) fn note_path_compare() {
        PATH_COMPARES.with(|c| c.set(c.get() + 1));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn path_compares() -> usize {
        PATH_COMPARES.with(Cell::get)
    }

    /// The bytes of a shared bound list a plan copied for one slot: a field the opener refuses must
    /// not pay for the list it never uses (laneB E1 fix-r3 R4).
    pub(crate) fn note_copied_bytes(bytes: usize) {
        COPIED_BYTES.with(|c| c.set(c.get() + bytes));
    }

    #[cfg(feature = "seal")]
    pub(crate) fn copied_bytes() -> usize {
        COPIED_BYTES.with(Cell::get)
    }

    #[cfg(feature = "seal")]
    pub(crate) fn reset() {
        ID_VISITS.with(|c| c.set(0));
        COPIED_BYTES.with(|c| c.set(0));
        PATH_COMPARES.with(|c| c.set(0));
    }
}

/// Count one element visit or one indexed lookup of an `Id` segment; nothing in a production build.
#[inline]
fn note_id_visit() {
    #[cfg(test)]
    tests_counter::note_id_visit();
}

/// Whether two sorted, duplicate-free path lists name exactly the same paths: a length difference
/// answers at once, and otherwise one comparison per position. Neither list is scanned for each
/// path, so a stale slot or refill list costs linear work (laneB E1 fix-r4 F4). Test builds count
/// the comparisons (`tests_counter::path_compares`) so the regression can assert the bound.
#[inline]
fn same_paths(seen: &[&str], expected: &[&str]) -> bool {
    if seen.len() != expected.len() {
        return false;
    }
    // every position is compared, not only those before the first difference: the work follows the
    // list's length (a fix that scans the other list per path would be quadratic), and a test build
    // can count exactly one comparison per position (laneB E1 fix-r4 F4)
    let mut same = true;
    for (a, b) in seen.iter().zip(expected) {
        #[cfg(test)]
        tests_counter::note_path_compare();
        same &= a == b;
    }
    same
}

/// A sealed path's rule, resolved by the payload.
fn id_of(value: &Value) -> Option<&str> {
    value.get("id").and_then(Value::as_str)
}

/// The element positions of every id-addressed array in one payload, built once per op: an `Id`
/// segment is then one map lookup, not a scan of the array, so opening N sealed fields behind an
/// array of K elements costs O(N + K) rather than N × K (laneB E1 fix-r2 F3). Keyed by the address
/// of the array's elements, which does not move while the payload is only read. Ordered maps, not
/// hashed ones: core holds no automatically seeded hash state (laneB E1 fix-r3 R9).
struct IdIndex {
    /// Each array's id text to its element position. The texts are copied, so the index never
    /// borrows the payload: one built over a clone can be used while the clone is written in place.
    arrays: std::collections::BTreeMap<usize, std::collections::BTreeMap<String, usize>>,
}

impl IdIndex {
    /// Every array of `root` that has an `id`-bearing element, in one pass over the payload and
    /// with no recursion, so a deeply nested value cannot overflow the stack.
    fn new(root: &Value) -> Self {
        let mut arrays = std::collections::BTreeMap::new();
        let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
        while let Some((value, depth)) = stack.pop() {
            match value {
                Value::Array(items) => {
                    let mut by_id = std::collections::BTreeMap::new();
                    for (position, item) in items.iter().enumerate() {
                        if let Some(id) = id_of(item) {
                            note_id_visit();
                            // the first element of an id wins, as `iter().find` answered
                            by_id.entry(id.to_string()).or_insert(position);
                        }
                        stack.push((item, depth + 1));
                    }
                    if !by_id.is_empty() {
                        arrays.insert(items.as_ptr() as usize, by_id);
                    }
                }
                Value::Object(map) => {
                    for value in map.values() {
                        stack.push((value, depth + 1));
                    }
                }
                _ => {}
            }
        }
        Self { arrays }
    }

    /// The position `id` names in `items`: from the index, or by a scan when `items` is not the array
    /// the index was built over (a refill may have replaced a value since), which answers exactly as
    /// `iter().find` did. A position whose element no longer carries that id is stale, so the scan
    /// answers instead.
    fn position(&self, items: &[Value], id: &str) -> Option<usize> {
        note_id_visit();
        if let Some(by_id) = self.arrays.get(&(items.as_ptr() as usize))
            && let Some(&position) = by_id.get(id)
            && items.get(position).and_then(id_of) == Some(id)
        {
            return Some(position);
        }
        items.iter().position(|value| {
            note_id_visit();
            id_of(value) == Some(id)
        })
    }
}

/// The value at a path, resolved by the typed segments [`classes::classify`] produced: an object
/// key finds a key, an `Id` finds the array element carrying that `id`, and an `Index` finds the
/// element at that position. An id-addressed array is never searched by index and an
/// index-addressed one never by id, so `{"id": "0"}` cannot stand in for the first element (§2.1).
fn at<'a>(root: &'a Value, segments: &[Segment], index: &IdIndex) -> Option<&'a Value> {
    let mut cur = root;
    for segment in segments {
        cur = match (cur, segment) {
            (Value::Object(map), Segment::Key(key)) => map.get(key)?,
            (Value::Array(items), Segment::Id(id)) => items.get(index.position(items, id)?)?,
            (Value::Array(items), Segment::Index(index)) => items.get(*index)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Put `value` at a path in place, resolved exactly as [`at`] does; `false` when the path does not
/// resolve. `index` is built over this payload, before the first write: a value replaced here can
/// change an array's address, so a lookup that no longer matches falls back to a scan in
/// [`IdIndex::position`] rather than answering from a stale entry.
fn set(root: &mut Value, segments: &[Segment], value: Value, index: &IdIndex) -> bool {
    let Some((last, rest)) = segments.split_last() else { return false };
    let mut cur = root;
    for segment in rest {
        cur = match (cur, segment) {
            (Value::Object(map), Segment::Key(key)) => match map.get_mut(key) {
                Some(v) => v,
                None => return false,
            },
            (Value::Array(items), Segment::Id(id)) => match index.position(items, id) {
                Some(position) => match items.get_mut(position) {
                    Some(v) => v,
                    None => return false,
                },
                None => return false,
            },
            (Value::Array(items), Segment::Index(index)) => match items.get_mut(*index) {
                Some(v) => v,
                None => return false,
            },
            _ => return false,
        };
    }
    match (cur, last) {
        (Value::Object(map), Segment::Key(key)) => match map.get_mut(key) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        },
        (Value::Array(items), Segment::Id(id)) => match index.position(items, id) {
            Some(position) => match items.get_mut(position) {
                Some(slot) => {
                    *slot = value;
                    true
                }
                None => false,
            },
            None => false,
        },
        (Value::Array(items), Segment::Index(index)) => match items.get_mut(*index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// [`holds_envelope`] needs no cipher, so its tests run in every build.
#[cfg(test)]
mod envelope_held {
    use super::holds_envelope;
    use serde_json::json;

    fn env() -> serde_json::Value {
        json!({"$s": 1, "k": "kkkkkkkkkkkkkkkkkkkkkk", "n": "n", "c": "c"})
    }

    #[test]
    fn an_op_holds_an_envelope_only_at_a_sealed_path() {
        let plain = json!({"channel_id": "c1", "authors": ["m1"], "text": "hi", "entities": []});
        assert!(!holds_envelope("message.send", &plain));
        let sealed = json!({"channel_id": "c1", "authors": ["m1"], "text": env(), "entities": []});
        assert!(holds_envelope("message.send", &sealed));
        // an envelope-shaped value at a plain path is not a sealed field (validate_new refuses it)
        let at_plain = json!({"channel_id": env(), "authors": ["m1"], "text": "hi", "entities": []});
        assert!(!holds_envelope("message.send", &at_plain));
        // key records are all plain: they never hold one, and reach every device (§2.2, §9.1)
        assert!(!holds_envelope("key.wrap", &json!({"kid": "k", "to": "device:d", "c": "c"})));
        assert!(!holds_envelope("key.wrap", &json!({"kid": "k", "to": "device:d", "c": env()})));
    }

    #[test]
    fn what_cannot_be_classified_is_withheld_if_it_might_be_sealed() {
        assert!(!holds_envelope("future.kind", &json!({"text": "plain"})));
        assert!(holds_envelope("future.kind", &json!({"text": env()})));
        assert!(holds_envelope("future.kind", &json!({"deep": [{"x": {"y": env()}}]})));
    }
}

#[cfg(all(test, feature = "seal"))]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: [u8; 32] = [0x11; 32];

    fn parts<'a>(kind: &'a str, scope: &'a str, entity: Option<&'a str>, payload: &'a Value) -> OpParts<'a> {
        OpParts {
            kind,
            scope: Some(scope),
            entity_id: entity,
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload,
        }
    }

    /// Seal every slot under one key, with nonces derived from the slot's position (§3.2: the
    /// caller supplies them). The slot carries the value's canonical JSON text unpadded and
    /// `cipher::seal_k` pads it once (§3.4), so the ciphertext covers exactly `slot.canonical`.
    fn seal_all(slots: &[Slot]) -> Vec<(String, Value)> {
        slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let nonce = [i as u8 + 1; 12];
                let env = cipher::seal_k(&KEY, &nonce, &slot.ad, &slot.canonical).expect("a test key seals");
                (slot.path.clone(), env.to_value())
            })
            .collect()
    }

    fn resolve_all(_rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]) -> Vec<[u8; 32]> {
        vec![KEY]
    }

    /// A message with `n` quote items: 2n + 2 sealed fields, each sharing the same bound values.
    fn quote_message(n: usize, attachments: Vec<Value>) -> Value {
        let items: Vec<Value> = (0..n)
            .map(|i| {
                json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": "1",
                       "text": "x", "entities": []})
            })
            .collect();
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"attachments":attachments,
               "quote":{"message_id":"q0","items":items}})
    }

    /// A well-formed `k` envelope, as a sender's record carries one at a sealed path: only the
    /// reader's per-field work matters here, not what it opens.
    fn any_envelope() -> Value {
        json!({"$s":1,"c":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
               "k":super::super::enc::b64(&[0x33;16]),"n":"AAAAAAAAAAAAAAAA"})
    }

    /// `payload` with a well-formed envelope at every sealed path of a message: the shape a reader
    /// meets once the sender has sealed the op, so `open_plan` resolves each field's coordinates and
    /// bound values instead of stopping at `must_seal` (R10).
    fn sealed_everywhere(payload: &Value) -> Value {
        let classified = classes::classify("message.send", payload).expect("a known kind");
        let mut sealed = payload.clone();
        for (path, _) in &classified.sealed {
            let segments = classified.segments(path).expect("a classified path");
            let index = IdIndex::new(&sealed);
            assert!(set(&mut sealed, segments, any_envelope(), &index));
        }
        sealed
    }

    #[test]
    fn opening_classifies_the_payload_once_however_many_fields_it_has() {
        // A1: opening used to reclassify the whole payload for every sealed field, so N quote items
        // cost N complete classifications before the first tag was checked.
        let mut counts = Vec::new();
        for n in [2usize, 4, 8] {
            let payload = quote_message(n, Vec::new());
            classes::tests_counter::reset();
            let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
            assert_eq!(planned.failures.len(), 2 * n + 2, "{:?}", planned.failures);
            counts.push(classes::tests_counter::get());
        }
        assert_eq!(counts, vec![1, 1, 1], "one classification per op, not one per field");
        // R10: with valid envelopes at every sealed path the reader resolves each field's
        // coordinates and bound values, so a reader that classified the payload per field instead of
        // once is a count this fails; the plaintext case above never reaches those calls.
        let mut sealed_counts = Vec::new();
        for n in [2usize, 4, 8] {
            let sealed = sealed_everywhere(&quote_message(n, Vec::new()));
            classes::tests_counter::reset();
            let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
            assert_eq!(planned.slots.len(), 2 * n + 2, "{:?}", planned.failures);
            sealed_counts.push(classes::tests_counter::get());
        }
        assert_eq!(sealed_counts, vec![1, 1, 1], "one classification through the read path too");
        // planning one record classifies it once too
        let payload = quote_message(8, Vec::new());
        classes::tests_counter::reset();
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
        assert_eq!(classes::tests_counter::get(), 1);
        // F3: resolving a path must not rescan an id-addressed array per field. `poll.options` is
        // id-addressed, so `n` options are `n` sealed paths through one array: the visits an `Id`
        // segment makes are linear in the payload (one per element as the index is built, one per
        // lookup), and a per-slot scan costs n × n.
        let mut visits = Vec::new();
        for n in [4usize, 8, 16] {
            let payload = poll_message(n);
            classes::tests_counter::reset();
            tests_counter::reset();
            let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
            assert_eq!(planned.failures.len(), n + 3, "{:?}", planned.failures);
            visits.push(tests_counter::id_visits());
            assert!(tests_counter::id_visits() <= 4 * n + 10, "{n} options: {} visits", tests_counter::id_visits());
        }
        assert!(visits[2] <= 2 * visits[1] && visits[1] <= 2 * visits[0], "linear, not squared: {visits:?}");
        // R5: the classifier's duplicate-id check is work on the same path, not only the resolution
        // after it. Scanning every earlier id is N(N−1)/2 comparisons; the sorted set the classifier
        // now keeps is about N log N, and the count is every comparison it makes.
        let mut compares = Vec::new();
        for n in [8usize, 16, 32, 64] {
            let payload = poll_message(n);
            classes::tests_counter::reset();
            assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
            let count = classes::tests_counter::id_comparisons();
            // every element is named at least once, and the set names it in O(log n) comparisons
            assert!(count + 1 >= n, "{n} options: {count} id comparisons is too few to have named them");
            assert!(count <= 12 * n, "{n} options: {count} id comparisons");
            compares.push(count);
        }
        // doubling the array at most triples the work; a quadratic scan would quadruple it
        for pair in compares.windows(2) {
            assert!(pair[1] <= 3 * pair[0], "not n log n: {compares:?}");
        }
    }

    /// A message with `n` poll options, each with a sealed `text`: `n` sealed paths through one
    /// id-addressed array.
    fn poll_message(n: usize) -> Value {
        let options: Vec<Value> = (0..n).map(|i| json!({"id": format!("o{i}"), "text": "x"})).collect();
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
               "poll":{"question":"q","multiple":false,"options":options}})
    }

    #[test]
    fn an_op_past_the_payload_cap_is_refused_before_any_per_field_work() {
        // F3: 256 KiB is the payload size `op::validate` lets the server store, and the only bound a
        // hostile record was missing. The reader refuses a bigger op as one bad_input before it
        // classifies, resolves or builds anything, so its cost follows the size the server accepts.
        let over = json!({"channel_id":"ch1","authors":["m1"],
            "text":"x".repeat(crate::op::MAX_PAYLOAD_BYTES),"entities":[]});
        classes::tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &over), None);
        assert!(planned.slots.is_empty());
        assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
        assert_eq!(classes::tests_counter::get(), 0, "the cap is checked before the first classification");
        let failures = open(parts("message.send", "space:s1", Some("m1"), &over), None, |_, _, _| {
            panic!("a terminal refusal must not ask for keys")
        })
        .unwrap_err();
        assert_eq!(failures, vec![(String::new(), "bad_input")]);
        assert_eq!(classes::tests_counter::get(), 0, "the public opener must not classify a terminal refusal");

        // the server's keyless check too: §8.3 refuses the record before any field is read, so `check`
        // asks `accept` directly rather than classifying first (laneB E1 r6 review finding 3)
        assert_eq!(check("message.send", &over), vec![(String::new(), "bad_input")]);
        assert_eq!(classes::tests_counter::get(), 0, "check refuses past the cap before it classifies");
        assert!(
            open_finish(parts("message.send", "space:s1", Some("m1"), &over), None, &[]).is_err(),
            "the refill boundary refuses it too"
        );

        // one well under the cap is still classified, so the cap is not off by a payload
        let under = json!({"channel_id":"ch1","authors":["m1"],
            "text":"x".repeat(crate::op::MAX_PAYLOAD_BYTES - 500),"entities":[]});
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &under), None);
        assert!(planned.failures.iter().all(|(_, code)| *code == "must_seal"), "{:?}", planned.failures);
    }

    #[test]
    fn public_open_classifies_a_successful_record_once() {
        let plain = quote_message(4, Vec::new());
        let input = parts("message.send", "space:s1", Some("m1"), &plain);
        let planned = plan(input, None).unwrap();
        let sealed = finish(input, None, &planned.input, &seal_all(&planned)).unwrap();
        classes::tests_counter::reset();
        let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap();
        assert_eq!(opened.op, plain);
        assert_eq!(classes::tests_counter::get(), 1);
    }

    #[test]
    fn copied_children_share_a_snapshot_binding_even_when_the_parent_is_invalid() {
        for valid in [true, false] {
            for rows in [1usize, 12] {
                let attachments: Vec<_> = (0..rows)
                    .map(|i| json!({"id": format!("a{i}"), "filename": any_envelope(), "mime": any_envelope()}))
                    .collect();
                let payload = json!({
                    "channel_id": "ch1",
                    "quote": {"items": [{
                        "message_id": "m0",
                        "authors": ["m".repeat(30_000)],
                        "occurred_at": if valid { json!(1) } else { json!(true) },
                        "text": any_envelope(),
                        "attachments": attachments,
                    }]},
                });
                classes::tests_counter::take_copy_parents();
                let op = parts("message.send", "space:s1", Some("m1"), &payload);
                let read = open_plan(op, None);
                assert_eq!(classes::tests_counter::take_copy_parents(), 1, "{rows} copies, valid={valid}");
                let fields = 2 * rows + 1;
                assert_eq!(read.slots.len(), if valid { fields } else { 0 });
                assert_eq!(read.failures.len(), if valid { 0 } else { fields });
                if valid {
                    let mut pending = payload.clone();
                    pending["quote"]["items"][0]["text"] = json!("newly sealed");
                    let retry = OpParts { payload: &pending, ..op };
                    let planned = plan(retry, None).unwrap();
                    assert_eq!(classes::tests_counter::take_copy_parents(), 1);
                    assert!(finish(retry, None, &planned.input, &seal_all(&planned)).is_ok());
                    assert_eq!(classes::tests_counter::take_copy_parents(), 1);
                }
            }
        }
    }

    #[test]
    fn finish_preflights_both_payloads_before_digest_serialization() {
        let original = json!({"channel_id": "ch1", "authors": ["m1"]});
        let edited = json!({"message_id": "m1", "text": "new"});
        let creator = classes::Created { account_id: "acc", payload: &original };
        let op = parts("message.edit", "space:s1", Some("m1"), &edited);
        let planned = plan(op, Some(creator)).unwrap();
        assert_eq!(plan_input(op, Some(creator)).unwrap(), planned.input);
        let deep = (0..OP_DEPTH).fold(Value::Null, |value, _| Value::Array(vec![value]));
        let large = json!({"text": "x".repeat(crate::op::MAX_PAYLOAD_BYTES)});
        for rejected in [&deep, &large] {
            tests_counter::take_plan_digests();
            let changed_op = OpParts { payload: rejected, ..op };
            let changed_creator = classes::Created { payload: rejected, ..creator };
            for error in [
                finish(changed_op, Some(creator), &planned.input, &[]).unwrap_err(),
                finish(op, Some(changed_creator), &planned.input, &[]).unwrap_err(),
            ] {
                assert!(error.contains("payload"), "{error}");
            }
            assert_eq!(tests_counter::take_plan_digests(), 0);
        }
        assert!(finish(op, Some(creator), &planned.input, &seal_all(&planned)).is_ok());
        assert_eq!(tests_counter::take_plan_digests(), 1);
    }

    #[test]
    fn a_rejected_bound_value_copies_none_of_the_shared_binding() {
        // R4: every field of a message binds the whole `attachments` list. A quote item whose
        // `occurred_at` is not a bound value (a bool) is refused per field, and copying the shared
        // list into each such field before the refusal is field-count × list-size work that no tag
        // ever follows. The extra bindings are validated first and the shared list is measured by
        // reference, so a refused field copies nothing.
        let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
        let items: Vec<Value> = (0..20)
            .map(|i| {
                json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": true,
                       "text": "x", "entities": []})
            })
            .collect();
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "attachments":long,"quote":{"message_id":"q0","items":items}});
        // a sealed record: every sealed path holds a well-formed envelope, so the reader reaches the
        // bound values of each field instead of stopping at `must_seal`
        let sealed = sealed_everywhere(&payload);
        // one copy of the shared binding, as an accepting field's slot holds it: §3.3's order puts
        // the shared values first, so the leading run that is not a quote value is the whole list
        let accepting = quote_message(20, long.clone());
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &accepting), None).unwrap();
        let common_bytes: usize = slots[0]
            .bound
            .iter()
            .take_while(|(name, _)| !name.starts_with("quote."))
            .map(|(name, value)| name.len() + value.len())
            .sum();
        assert!(common_bytes > 50_000, "the shared list is long: {common_bytes}");
        tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
        assert_eq!(planned.slots.len(), 2, "{:?}", planned.slots);
        assert_eq!(planned.failures.len(), 40, "{:?}", planned.failures);
        assert!(planned.failures.iter().all(|(_, code)| *code == "bad_input"), "{:?}", planned.failures);
        assert_eq!(
            tests_counter::copied_bytes(),
            2 * common_bytes,
            "only the two fields that accept the binding copy it, not the 40 refused ones"
        );
        // the same through the public opener: still two copies, and the failures are the plan's
        tests_counter::reset();
        let failures = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap_err();
        assert_eq!(failures.len(), 40, "{failures:?}");
        assert_eq!(tests_counter::copied_bytes(), 2 * common_bytes);
        // a record whose quote values are all bound copies it for every field, so the counter is live
        tests_counter::reset();
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &accepting), None).unwrap();
        assert_eq!(slots.len(), 42);
        assert_eq!(tests_counter::copied_bytes(), 42 * common_bytes);
    }

    #[test]
    fn a_record_whose_associated_data_expands_past_the_cap_is_refused_before_it_is_built() {
        // A2: every field of a message binds the whole attachment list. 200 fields over a list of
        // 5 000 ids would build tens of megabytes of AD, so the plan is refused as one bad_input
        // from lengths alone; the same record with a short list plans normally.
        let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
        let hostile = quote_message(200, long);
        // a sealed record: every sealed path holds an envelope, as a hostile sender's would
        let classified = classes::classify("message.send", &hostile).unwrap();
        let envelope = json!({"$s":1,"c":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                              "k":super::super::enc::b64(&[0x33;16]),"n":"AAAAAAAAAAAAAAAA"});
        let mut sealed = hostile.clone();
        for (path, _) in &classified.sealed {
            let segments = classified.segments(path).unwrap();
            let index = IdIndex::new(&sealed);
            assert!(set(&mut sealed, segments, envelope.clone(), &index));
        }
        classes::tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
        assert!(planned.slots.is_empty(), "no slot is built past the cap");
        assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
        assert_eq!(classes::tests_counter::get(), 1);
        let err = plan(parts("message.send", "space:s1", Some("m1"), &hostile), None).unwrap_err();
        assert!(err.contains("associated data"), "{err}");

        let small = quote_message(2, (0..3).map(|i| json!(format!("att_{i}"))).collect());
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &small), None).is_ok());
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &small), None);
        assert!(planned.failures.iter().all(|(_, code)| *code == "must_seal"), "{:?}", planned.failures);
    }

    /// The size of a payload as the server measures it (`op::validate`).
    fn wire_len(payload: &Value) -> usize {
        serde_json::to_vec(payload).unwrap().len()
    }

    #[test]
    fn a_writer_never_returns_a_record_past_the_payload_cap() {
        // laneB E1 r5 review finding 1: sealing grows a record (padding, tag, base64url, envelope),
        // and neither plan nor finish measured the result, so a 200 KB text planned and finished
        // into a record every reader refuses as one `bad_input` (§8.3, the 256 KiB `op::validate`
        // accepts). Plan now refuses from the smallest envelope each slot can become.
        let message = |len: usize| json!({"channel_id":"ch1","authors":["m1"],"text":"x".repeat(len),"entities":[]});
        let big = message(200_000);
        assert!(wire_len(&big) < crate::op::MAX_PAYLOAD_BYTES, "under the cap as plaintext");
        let err = plan(parts("message.send", "space:s1", Some("m1"), &big), None).map(|p| p.len()).unwrap_err();
        assert!(err.contains("bad_input") && err.contains("256 KiB"), "{err}");
        // the control: 150 KB plans, finishes within the cap and opens
        let small = message(150_000);
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &small), None).unwrap();
        let sealed = finish(
            parts("message.send", "space:s1", Some("m1"), &small),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &small), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(wire_len(&sealed) <= crate::op::MAX_PAYLOAD_BYTES);
        let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap();
        assert_eq!(opened.op, small);

        // finish measures exactly: a `w` envelope is larger than the `k` one plan counts, so a
        // display name whose `k` record just fits is refused once sealed for eighty audiences
        let member = |len: usize| json!({"display_name":"x".repeat(len),"visibility":{"mode":"friends"}});
        let fits = (180_000..200_000)
            .step_by(512)
            .filter(|len| plan(parts("member.set", "account:acc", Some("mem1"), &member(*len)), None).is_ok())
            .max()
            .expect("a display name that plans");
        let payload = member(fits);
        let slots = plan(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap();
        let as_k = finish(
            parts("member.set", "account:acc", Some("mem1"), &payload),
            None,
            &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(wire_len(&as_k) <= crate::op::MAX_PAYLOAD_BYTES);
        let keys: Vec<[u8; 32]> = (0..80u8).map(|i| [i.wrapping_add(0x40); 32]).collect();
        let nonces: Vec<[u8; 12]> = (0..80u8).map(|i| [i; 12]).collect();
        let audiences: Vec<cipher::Audience<'_>> =
            keys.iter().zip(&nonces).map(|(key, wrap_nonce)| cipher::Audience { key, wrap_nonce }).collect();
        let wrapped: Vec<(String, Value)> = slots
            .iter()
            .map(|slot| {
                let env = cipher::seal_w(&KEY, &[9; 12], &audiences, &slot.ad, &slot.canonical).unwrap();
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let err = finish(
            parts("member.set", "account:acc", Some("mem1"), &payload),
            None,
            &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
            &wrapped,
        )
        .unwrap_err();
        assert!(err.contains("bad_input") && err.contains("256 KiB"), "{err}");
    }

    #[test]
    fn finish_refuses_an_op_that_is_not_the_one_planned() {
        // laneB E1 r5 review finding 3: `finish` took no op parts, so a caller that planned
        // `attachments: ["a1"]` and added "a2" before finishing got a record whose every envelope
        // binds the old list; every reader fails it `open_failed`. The plan's digest is checked now.
        let planned = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
        let op = parts("message.send", "space:s1", Some("m1"), &planned);
        let slots = plan(op, None).unwrap();
        let envelopes = seal_all(&slots);
        let mut grown = planned.clone();
        grown["attachments"] = json!(["a1", "a2"]);
        let err =
            finish(parts("message.send", "space:s1", Some("m1"), &grown), None, &slots.input, &envelopes).unwrap_err();
        assert!(err.contains("not the one planned"), "{err}");
        // another row, another account or another creating op is another op too
        let moved = parts("message.send", "space:s1", Some("m2"), &planned);
        assert!(finish(moved, None, &slots.input, &envelopes).is_err());
        let other = OpParts { account_id: Some("acc_other"), ..op };
        assert!(finish(other, None, &slots.input, &envelopes).is_err());
        let creating = json!({"channel_id":"ch1","authors":["m1"],"text":"x","entities":[]});
        let creator = classes::Created { account_id: "acc", payload: &creating };
        assert!(finish(op, Some(creator), &slots.input, &envelopes).is_err());
        // the op that was planned finishes and opens
        let sealed = finish(op, None, &slots.input, &envelopes).unwrap();
        assert_eq!(
            open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op,
            planned
        );
    }

    #[test]
    fn the_refill_never_returns_a_record_a_writer_refuses() {
        // laneB E1 fix-r6 item 2: the refill is a writer exit too. Its output is the plaintext
        // record a device plans again (a reseal starts from it), so an opened value that looks
        // sealed — which a plan reads as an envelope, not content — is refused, not returned.
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
        let op = parts("message.send", "space:s1", Some("m1"), &payload);
        let sealed = finish(op, None, &slots.input, &seal_all(&slots)).unwrap();
        let fine = vec![("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
        assert_eq!(open_finish(parts("message.send", "space:s1", Some("m1"), &sealed), None, &fine).unwrap(), payload);
        for opened in [json!({"$s": 1}), json!({"$s": 2}), any_envelope()] {
            let refill = vec![("entities".to_string(), json!([])), ("text".to_string(), opened.clone())];
            assert!(
                open_finish(parts("message.send", "space:s1", Some("m1"), &sealed), None, &refill).is_err(),
                "{opened} was refilled"
            );
        }
    }

    #[test]
    fn a_wrapped_field_binds_at_most_one_lp_of_ad() {
        // laneB E1 fix-r6 item 4, found by the property test: each wrap of a `w` envelope binds the
        // field's whole AD as `lp(context)` (§3.5), so a field whose AD passes 65 535 bytes (a bound
        // list just under one lp, plus the coordinates) can be sealed `k` but never `w`. A retry that
        // carried such a `w` envelope planned and finished, and every reader failed it `open_failed`.
        let message = |attachments: usize| {
            let list: Vec<Value> = (0..attachments).map(|i| json!(format!("att_{i:05}"))).collect();
            json!({"channel_id":"ch1","authors":["m1"],"attachments":list,"text":"hi","entities":[]})
        };
        let payload = message(5_461);
        let op = parts("message.send", "space:s1", Some("m1"), &payload);
        let slots = plan(op, None).unwrap();
        assert!(slots.iter().all(|s| s.ad.len() > usize::from(u16::MAX)), "the AD passes one lp");
        // a `k` seal finishes and opens
        let sealed = finish(op, None, &slots.input, &seal_all(&slots)).unwrap();
        assert!(open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).is_ok());
        // a `w` envelope there (sealed over no AD, since no honest one can exist) is refused by the
        // writer on a retry and by the opener
        let keys = [[0x70u8; 32], [0x71u8; 32]];
        let nonces = [[1u8; 12], [2u8; 12]];
        let audiences: Vec<cipher::Audience<'_>> =
            keys.iter().zip(&nonces).map(|(key, wrap_nonce)| cipher::Audience { key, wrap_nonce }).collect();
        let mut wrapped = sealed.clone();
        wrapped["text"] = cipher::seal_w(&KEY, &[9; 12], &audiences, &[], b"\"hi\"").unwrap().to_value();
        let retry = parts("message.send", "space:s1", Some("m1"), &wrapped);
        let err = plan(retry, None).unwrap_err();
        assert!(err.contains("text") && err.contains("too_long"), "{err}");
        assert_eq!(open_plan(retry, None).failures, vec![("text".to_string(), "too_long")]);
        // and so is a finish whose slot is such an envelope
        let w_slots: Vec<(String, Value)> = seal_all(&slots)
            .into_iter()
            .map(|(path, env)| if path == "text" { (path, wrapped["text"].clone()) } else { (path, env) })
            .collect();
        assert!(finish(op, None, &slots.input, &w_slots).unwrap_err().contains("too_long"));
    }

    #[test]
    fn a_reseal_starts_from_plaintext() {
        // laneB E1 r5 review finding 4, fix-r6 item 3: a writer without keys cannot tell under which
        // epoch or binding an envelope already in a record was sealed, so `plan` keeps it as it
        // stands — right for a `must_seal` retry of fields this device sealed, wrong for §8.2's
        // `stale_key` retry, which would resend the stale envelopes. `reseal` is that retry's entry:
        // it refuses any envelope, so the device starts from plaintext.
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let op = parts("message.send", "space:s1", Some("m1"), &payload);
        let first = plan(op, None).unwrap();
        let sealed = finish(op, None, &first.input, &seal_all(&first)).unwrap();
        let sealed_op = parts("message.send", "space:s1", Some("m1"), &sealed);
        assert!(plan(sealed_op, None).unwrap().is_empty(), "plan keeps a well-formed envelope");
        let err = reseal(sealed_op, None).unwrap_err();
        assert!(err.contains("bad_input") && err.contains("a reseal starts from plaintext"), "{err}");
        // partly sealed: the envelope that is still there is named
        let mut partly = payload.clone();
        partly["text"] = sealed["text"].clone();
        let err = reseal(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap_err();
        assert!(err.contains("text") && err.contains("a reseal starts from plaintext"), "{err}");
        // a later version is no plaintext either
        let mut later = payload.clone();
        later["text"] = json!({"$s": 2});
        assert!(reseal(parts("message.send", "space:s1", Some("m1"), &later), None).is_err());
        // from plaintext it is a fresh plan: the same slots and digest, finished and opened
        let again = reseal(op, None).unwrap();
        assert_eq!(again, first);
        let resealed = finish(op, None, &again.input, &seal_all(&again)).unwrap();
        assert_eq!(open(sealed_op_of(&resealed), None, resolve_all).unwrap().op, payload);

        fn sealed_op_of(payload: &Value) -> OpParts<'_> {
            OpParts {
                kind: "message.send",
                scope: Some("space:s1"),
                entity_id: Some("m1"),
                account_id: Some("acc"),
                event_id: Some("op_1"),
                payload,
            }
        }
    }

    #[test]
    fn a_locked_or_newer_field_does_not_hide_a_readable_sibling() {
        // §8.3: a missing key leaves the field locked and §3.1: a newer envelope shows so; neither
        // fails the record beside a field that opened (Astra A10)
        let payload = json!({"name":"Kai","display_name":"Kai",
            "field_visibility":{"name":{"mode":"private"}},"visibility":{"mode":"friends"}});
        let record = parts("member.set", "account:acc", Some("mem1"), &payload);
        let slots = plan(record, None).unwrap();
        let sealed = finish(record, None, &plan_input(record, None).unwrap(), &seal_all(&slots)).unwrap();
        let read = |_: KeyRule, field: Option<&'static str>, _: &[[u8; 16]]| -> Vec<[u8; 32]> {
            if field == Some("visibility") { vec![KEY] } else { Vec::new() }
        };
        // the friends-visible display name opens; the private name is locked
        let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, read).unwrap();
        assert_eq!(opened.locked, vec!["name".to_string()]);
        assert_eq!(opened.newer, Vec::<String>::new());
        assert_eq!(opened.op["display_name"], json!("Kai"));
        assert_eq!(opened.op["name"], Value::Null);

        // the same record with the name's envelope at a later version: newer, not failed
        let mut later = sealed.clone();
        later["name"] = json!({"$s":2});
        let opened = open(parts("member.set", "account:acc", Some("mem1"), &later), None, resolve_all).unwrap();
        assert_eq!(opened.newer, vec!["name".to_string()]);
        assert_eq!(opened.locked, Vec::<String>::new());
        assert_eq!(opened.op["display_name"], json!("Kai"));
        assert_eq!(opened.op["name"], Value::Null);
    }

    #[test]
    fn a_locked_or_newer_file_key_does_not_fail_the_record() {
        // §3.6 makes a sealed file key `b64(F)` for 32 bytes, but a field the reader cannot open is
        // still §8.3's *locked* (or §3.1's *newer*) one: its refill is null, and null is not a key of
        // the wrong length, so the profile's other parts still open (laneB E1 fix-r2 F1).
        let good_key = super::super::enc::b64(&[0x44; 32]);
        let payload = json!({"display_name":"Kai","banner_blob":"bn","banner_key":good_key.clone(),
            "field_visibility":{"banner":{"mode":"private"}},"visibility":{"mode":"friends"}});
        let slots = plan(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap();
        let sealed = finish(
            parts("member.set", "account:acc", Some("mem1"), &payload),
            None,
            &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        let read = |_: KeyRule, field: Option<&'static str>, _: &[[u8; 16]]| -> Vec<[u8; 32]> {
            if field == Some("visibility") { vec![KEY] } else { Vec::new() }
        };
        let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, read).unwrap();
        assert_eq!(opened.locked, vec!["banner_key".to_string()]);
        assert_eq!(opened.newer, Vec::<String>::new());
        assert_eq!(opened.op["banner_key"], Value::Null);
        assert_eq!(opened.op["display_name"], json!("Kai"));

        // the same for a file key whose envelope is a later version: `newer`, not bad_input
        let file = json!({"blob_hash":"h1","thumb_blob_hash":"h2","size":12,"filename":"a.txt",
            "file_key":good_key});
        let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap();
        let mut later = finish(
            parts("attachment.create", "space:s1", Some("att1"), &file),
            None,
            &plan_input(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        later["file_key"] = json!({"$s":2});
        let opened = open(parts("attachment.create", "space:s1", Some("att1"), &later), None, resolve_all).unwrap();
        assert_eq!(opened.newer, vec!["file_key".to_string()]);
        assert_eq!(opened.locked, Vec::<String>::new());
        assert_eq!(opened.op["file_key"], Value::Null);
        assert_eq!(opened.op["filename"], json!("a.txt"));
    }

    #[test]
    fn a_card_is_never_a_multi_audience_envelope() {
        let kid = super::super::enc::b64(&[0x33; 16]);
        let ct = super::super::enc::b64(&[0u8; 48]);
        let nonce = super::super::enc::b64(&[0u8; 12]);
        let wrap = super::super::enc::b64(&[0u8; 60]);
        let k = json!({"$s":1,"c":ct.clone(),"k":kid.clone(),"n":nonce.clone()});
        let w = json!({"$s":1,"c":ct,"n":nonce,"w":[[kid, wrap]]});
        let payload = json!({"of_type":"member","of_id":"m1","card":k});
        assert!(check("card.set", &payload).is_empty(), "{:?}", check("card.set", &payload));
        let wrapped = json!({"of_type":"member","of_id":"m1","card":w.clone()});
        assert_eq!(check("card.set", &wrapped), vec![("card".to_string(), "bad_envelope")]);
        let planned = open_plan(parts("card.set", "account:acc", Some("c1"), &wrapped), None);
        assert_eq!(planned.failures, vec![("card".to_string(), "bad_envelope")]);
        // the writer's finish refuses it too
        let plain = json!({"of_type":"member","of_id":"m1","card":{"name":"Kai"}});
        let err = finish(
            parts("card.set", "account:acc", Some("c1"), &plain),
            None,
            &plan_input(parts("card.set", "account:acc", Some("c1"), &plain), None).unwrap(),
            &[("card".to_string(), w)],
        )
        .unwrap_err();
        assert!(err.contains("bad_envelope"), "{err}");
        // the retry path as well: planning the record as it stands names no slot (the card parses
        // as an envelope) and finishing it with that empty list used to give the card back
        // unchanged, though `check` and `open_plan` refuse it (laneB E1 fix-r5 finding 1)
        let err = plan(parts("card.set", "account:acc", Some("c1"), &wrapped), None).unwrap_err();
        assert!(err.contains("card") && err.contains("bad_envelope"), "{err}");
        let err = finish(
            parts("card.set", "account:acc", Some("c1"), &wrapped),
            None,
            &plan_input(parts("card.set", "account:acc", Some("c1"), &wrapped), None).unwrap(),
            &[],
        )
        .unwrap_err();
        assert!(err.contains("card") && err.contains("bad_envelope"), "{err}");
    }

    #[test]
    fn a_file_key_must_decode_to_exactly_32_bytes() {
        // §3.6: the reader refuses a key that doesn't decode to 32 bytes. The writer is held to the
        // same rule, so it cannot seal one no reader will deliver (Astra A3).
        let good_key = super::super::enc::b64(&[0x44; 32]);
        let bad = json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,"filename":"a.txt","file_key":"Fh3k"});
        let err = plan(parts("attachment.create", "space:s1", Some("att1"), &bad), None).unwrap_err();
        assert!(err.contains("file_key"), "{err}");
        let good =
            json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,"filename":"a.txt","file_key":good_key.clone()});
        let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &good), None).unwrap();
        let sealed = finish(
            parts("attachment.create", "space:s1", Some("att1"), &good),
            None,
            &plan_input(parts("attachment.create", "space:s1", Some("att1"), &good), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        // the refill is a reader boundary too: a caller cannot hand back a short key
        let short_key: Vec<(String, Value)> = slots
            .iter()
            .map(|s| {
                let value = if s.path == "file_key" { json!("Fh3k") } else { good[s.path.as_str()].clone() };
                (s.path.clone(), value)
            })
            .collect();
        let err =
            open_finish(parts("attachment.create", "space:s1", Some("att1"), &sealed), None, &short_key).unwrap_err();
        assert!(err.contains("file_key"), "{err}");

        // a card's avatar key is inside the card value: absent or null is a card with no avatar,
        // anything else must be b64(F) for 32 bytes
        let card = json!({"of_type":"member","of_id":"m1","card":{"name":"Kai","avatar_blob":"h","avatar_key":"Fh3k"}});
        let err = plan(parts("card.set", "account:acc", Some("c1"), &card), None).unwrap_err();
        assert!(err.contains("card"), "{err}");
        let no_avatar =
            json!({"of_type":"member","of_id":"m1","card":{"name":"Kai","avatar_blob":"h","avatar_key":null}});
        assert!(plan(parts("card.set", "account:acc", Some("c1"), &no_avatar), None).is_ok());
        assert!(!file_key_problem("file_key", &json!(good_key)));
        assert!(file_key_problem("card", &json!({"avatar_key":"Fh3k"})));
        assert!(!file_key_problem("card", &json!({"avatar_key":null})));
    }

    #[test]
    fn finish_refuses_a_file_key_its_reader_rejects() {
        // laneB E1 r6 review finding 1: the file-key rule was a separate decision in `plan`, not part
        // of the reader's acceptance, so a caller that sealed a bad `avatar_key` itself and called
        // `finish` directly got back a record `open` refuses. §3.3's AD does not depend on the sealed
        // value, so the good record's plan gives exactly the slots such a caller would build.
        let with_key = |key: Value| json!({"display_name":"Kai","avatar_blob":"ab","avatar_key":key,"visibility":{"mode":"private"}});
        let bad = with_key(json!("x"));
        let op = parts("member.set", "account:acc", Some("mem1"), &bad);
        assert!(plan(op, None).unwrap_err().contains("avatar_key"), "plan refuses the key");
        let good = with_key(json!(super::super::enc::b64(&[0x44; 32])));
        let slots = plan(parts("member.set", "account:acc", Some("mem1"), &good), None).unwrap();
        assert!(slots.iter().any(|s| s.path == "avatar_key"), "{slots:?}");
        let envelopes: Vec<(String, Value)> = slots
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let canonical = if s.path == "avatar_key" { b"\"x\"".to_vec() } else { s.canonical.clone() };
                (s.path.clone(), cipher::seal_k(&KEY, &[i as u8 + 1; 12], &s.ad, &canonical).unwrap().to_value())
            })
            .collect();
        let err = finish(op, None, &plan_input(op, None).unwrap(), &envelopes).unwrap_err();
        assert!(err.contains("avatar_key") && err.contains("bad_input"), "{err}");
        // the same slots with the good key finish and open: only the key's value is refused
        let good_op = parts("member.set", "account:acc", Some("mem1"), &good);
        let sealed = finish(good_op, None, &slots.input, &seal_all(&slots)).unwrap();
        let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, resolve_all).unwrap();
        assert_eq!(opened.op, good);
        // a reseal from plaintext is the writer too
        assert!(reseal(op, None).unwrap_err().contains("avatar_key"));
    }

    #[test]
    fn a_partly_sealed_retry_is_budgeted_over_the_whole_record() {
        // laneB E1 fix-r5 finding 2: the budget is the one the reader will apply to the finished
        // record, so a retry counts the fields that already hold an envelope too. Before this, the
        // hostile record below planned one slot (its plaintext `text`) and finished into an op the
        // reader refuses with the op-level `bad_input`; the writer refuses it now, from lengths.
        let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
        let payload = quote_message(200, long);
        let classified = classes::classify("message.send", &payload).unwrap();
        let partially = |payload: &Value| {
            let mut out = payload.clone();
            for (path, _) in &classified.sealed {
                // every sealed path but the top-level plaintext `text`
                if path == "text" {
                    continue;
                }
                let segments = classified.segments(path).unwrap();
                let index = IdIndex::new(&out);
                assert!(set(&mut out, segments, any_envelope(), &index));
            }
            out
        };
        let partly = partially(&payload);
        // the reader refuses the record as it stands, with the op-level `bad_input`
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &partly), None);
        assert!(planned.slots.is_empty(), "{:?}", planned.slots);
        assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
        // and so does the writer, from the same measurement over every current field
        let err = plan(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap_err();
        assert!(err.contains("associated data"), "{err}");
        // an entirely sealed retry is measured too, not accepted before any AD is counted
        let mut sealed = partly.clone();
        let text = classified.segments("text").unwrap();
        let index = IdIndex::new(&sealed);
        assert!(set(&mut sealed, text, any_envelope(), &index));
        let err = plan(parts("message.send", "space:s1", Some("m1"), &sealed), None).unwrap_err();
        assert!(err.contains("associated data"), "{err}");

        // the control: a small record under the cap retries exactly the plaintext field left
        let small = quote_message(2, (0..3).map(|i| json!(format!("att_{i}"))).collect());
        let classified = classes::classify("message.send", &small).unwrap();
        let mut partly = small.clone();
        for (path, _) in &classified.sealed {
            if path == "text" {
                continue;
            }
            let segments = classified.segments(path).unwrap();
            let index = IdIndex::new(&partly);
            assert!(set(&mut partly, segments, any_envelope(), &index));
        }
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap();
        assert_eq!(slots.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), vec!["text"]);
        let finished = finish(
            parts("message.send", "space:s1", Some("m1"), &partly),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(check("message.send", &finished).is_empty(), "{:?}", check("message.send", &finished));
    }

    #[test]
    fn a_retry_never_rewrites_a_field_of_a_later_version() {
        // laneB E1 fix-r5 finding 3: §3.1 makes a later `$s` "needs a newer Chorus", not the
        // caller's JSON. A retry used to seal `{"$s":2}` as content, so opening the v1 envelope
        // delivered the object and the marker was gone; the writer now refuses the record and
        // leaves the reader's answer alone.
        let mut payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        payload["text"] = json!({"$s":2});
        let err = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap_err();
        assert!(err.contains("text") && err.contains("bad_input"), "{err}");
        // the reader still shows the field as newer beside the plaintext sibling it cannot read
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
        assert_eq!(planned.newer, vec![("text".to_string(), 2)]);
        assert!(planned.failures.iter().all(|(path, _)| path == "entities"), "{:?}", planned.failures);
        // finishing refuses it rather than writing over it, even with the slot list plan gives for
        // the plaintext fields
        let err = finish(
            parts("message.send", "space:s1", Some("m1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
            &[("entities".to_string(), any_envelope())],
        )
        .unwrap_err();
        assert!(err.contains("text") && err.contains("bad_input"), "{err}");

        // the same at a file-key path, which the old retry failed in the plaintext key check
        let mut file = json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,
            "filename":"a.txt","file_key":super::super::enc::b64(&[0x44; 32])});
        file["file_key"] = json!({"$s":2});
        let err = plan(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap_err();
        assert!(err.contains("file_key"), "{err}");
        let planned = open_plan(parts("attachment.create", "space:s1", Some("att1"), &file), None);
        assert_eq!(planned.newer, vec![("file_key".to_string(), 2)]);
    }

    #[test]
    fn plan_finish_open_round_trip_a_message() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"Morning, all.","entities":[],
            "attachments":["a1"],"quote":{"message_id":"m0","offset":0,"length":7,"text":"Morning","entities":[]}});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "quote.entities", "quote.text", "text"]);
        assert!(slots[0].ad.starts_with(b"chorus-seal/1\0"));
        // the slot's plaintext is the canonical text itself, not a padded copy of it: `seal_k`
        // pads once, and the round trip below proves these bytes are the ones a caller seals
        assert_eq!(slots[0].canonical, b"[]");
        assert!(!pad::is_padded_len(slots[0].canonical.len() as u64));
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(envelope::looks_sealed(&sealed["text"]));
        assert_eq!(sealed["channel_id"], json!("ch1"));
        assert!(check("message.send", &sealed).is_empty(), "{:?}", check("message.send", &sealed));
        let opened = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op;
        assert_eq!(opened, payload);
    }

    /// The value a slot carries is exactly what a caller hands the cipher: seal `slot.canonical`
    /// with `cipher::seal_k`, put it back with `finish` and `open` reads the value again. A padded
    /// slot would be padded a second time here and `open` would fail on every field.
    #[test]
    fn a_slot_seals_as_it_stands() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let text = slots.iter().find(|s| s.path == "text").unwrap();
        assert_eq!(text.canonical, br#""hi""#);
        let env = cipher::seal_k(&KEY, &[7; 12], &text.ad, &text.canonical).unwrap();
        // the ciphertext is one padded length over the canonical text (§3.4)
        assert!(pad::is_padded_len((env.ct.len() - envelope::TAG_LEN) as u64));
        assert_eq!(cipher::open(&env, cipher::held_in(&[KEY]), &text.ad).unwrap(), text.canonical);
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert_eq!(
            open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op,
            payload
        );
    }

    #[test]
    fn a_null_sealed_value_stays_absent() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw":null});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        assert_eq!(slots.len(), 2, "{slots:?}");
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert_eq!(sealed["cw"], Value::Null);
        assert!(check("message.send", &sealed).is_empty());
    }

    #[test]
    fn finish_refuses_a_slot_list_that_does_not_match() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let mut sealed = seal_all(&slots);
        assert!(
            finish(
                parts("message.send", "space:s1", Some("msg1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
                &sealed
            )
            .is_ok()
        );
        // missing one, and one that is not a sealed path (same length, so its cost is one pass)
        let short = vec![sealed[0].clone()];
        let err = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &short,
        )
        .unwrap_err();
        assert!(err.contains("do not match"), "{err}");
        // an envelope at a plain path
        sealed.push(("channel_id".into(), sealed[0].1.clone()));
        let err = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &sealed,
        )
        .unwrap_err();
        assert!(err.contains("do not match"), "{err}");
        // the same path twice
        let twice = vec![sealed[0].clone(), sealed[0].clone()];
        assert!(
            finish(
                parts("message.send", "space:s1", Some("msg1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
                &twice
            )
            .unwrap_err()
            .contains("twice")
        );
        // not an envelope
        let not = vec![(slots[0].path.clone(), json!("plain"))];
        assert!(
            finish(
                parts("message.send", "space:s1", Some("msg1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
                &not
            )
            .is_err()
        );
    }

    #[test]
    fn a_mismatched_slot_list_is_refused_in_one_pass() {
        // F4: a stale list that names one wrong path used to build its "missing"/"extra" answer by
        // scanning the other list for every path — quadratic in the field count before any refusal.
        // Both lists are sorted and duplicate-free here, so one comparison per position is enough;
        // the old scan never calls the counter, so the lower bound fails on it.
        let n = 200usize;
        let payload = poll_message(n);
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
        assert_eq!(slots.len(), n + 3);
        let sealed = seal_all(&slots);
        assert!(
            finish(
                parts("message.send", "space:s1", Some("m1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
                &sealed
            )
            .is_ok()
        );
        // the same count of slots, one of them renamed: same length, so every position is compared
        let mut renamed = sealed.clone();
        renamed[0].0 = "not_a_sealed_path".into();
        tests_counter::reset();
        assert!(
            finish(
                parts("message.send", "space:s1", Some("m1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
                &renamed
            )
            .unwrap_err()
            .contains("do not match")
        );
        let compares = tests_counter::path_compares();
        assert!(compares >= sealed.len(), "one comparison per position, not fewer: {compares}");
        assert!(compares <= 2 * sealed.len(), "{compares} path comparisons for {} paths", sealed.len());
        // a stale list missing one path answers at once: the lengths differ before any comparison
        let mut short = sealed.clone();
        short.pop();
        tests_counter::reset();
        assert!(
            finish(
                parts("message.send", "space:s1", Some("m1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
                &short
            )
            .unwrap_err()
            .contains("do not match")
        );
        assert_eq!(tests_counter::path_compares(), 0, "a length difference needs no comparison");
        // the refill boundary is the same match over the reader's path list
        let sealed_payload = sealed_everywhere(&payload);
        let opened: Vec<(String, Value)> =
            open_plan(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None)
                .slots
                .iter()
                .map(|slot| (slot.path.clone(), Value::Null))
                .collect();
        assert!(open_finish(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None, &opened).is_ok());
        let mut stale = opened.clone();
        stale[0].0 = "not_a_sealed_path".into();
        tests_counter::reset();
        assert!(
            open_finish(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None, &stale)
                .unwrap_err()
                .contains("do not match")
        );
        let compares = tests_counter::path_compares();
        assert!(compares >= opened.len(), "{compares}");
        assert!(compares <= 2 * opened.len(), "{compares} path comparisons for {} paths", opened.len());
    }

    #[test]
    fn check_refuses_plain_sealed_and_unpadded() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        // a plain op is not sealed at all
        let failures = check("message.send", &payload);
        assert_eq!(failures, vec![("entities".into(), "must_seal"), ("text".into(), "must_seal")]);
        // an envelope where a plain value belongs (§3.1)
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let mut sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        sealed["channel_id"] = sealed["text"].clone();
        assert_eq!(check("message.send", &sealed), vec![("channel_id".into(), "bad_envelope")]);
        // a ciphertext that is not a Padmé size (§3.4)
        let mut unpadded = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        let mut ct = super::super::enc::unb64(unpadded["text"]["c"].as_str().unwrap(), "c").unwrap();
        ct.push(0);
        unpadded["text"]["c"] = json!(super::super::enc::b64(&ct));
        assert_eq!(check("message.send", &unpadded), vec![("text".into(), "bad_size")]);
        // a malformed envelope
        let mut bad = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        bad["text"] = json!({"$s":1});
        assert_eq!(check("message.send", &bad), vec![("text".into(), "bad_envelope")]);
    }

    #[test]
    fn open_reports_every_failing_path_and_changes_nothing() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        // a wrong key: every path is locked, and the result is still readable with nulls in place
        let wrong = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![[0x22; 32]];
        let opened = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, wrong).unwrap();
        assert_eq!(opened.locked, vec!["entities".to_string(), "text".to_string()]);
        assert_eq!(opened.newer, Vec::<String>::new());
        assert_eq!(opened.op["entities"], Value::Null);
        assert_eq!(opened.op["text"], Value::Null);
        // a plain value in a sealed path (§2.1) and an envelope in a plain one (§3.1)
        let mut mixed = sealed.clone();
        mixed["text"] = json!("plain");
        mixed["channel_id"] = sealed["text"].clone();
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &mixed), None, resolve_all).unwrap_err();
        // `entities` binds `channel_id`, and an object is no bound value (§3.4): refused as its AD is
        // built, before any cipher (it failed later as open_failed when core bound the object's
        // text, laneB F6)
        assert_eq!(
            failures,
            vec![("channel_id".into(), "bad_envelope"), ("entities".into(), "bad_input"), ("text".into(), "must_seal")]
        );
    }

    #[test]
    fn several_audiences_open_with_any_held_key() {
        let payload = json!({"device":"","key":"member_status:m1","value":{"at":1,
            "audience":{"mode":"friends"},"sealed":"env"}});
        let slots = plan(parts("pref.set", "account:acc", None, &payload), None).unwrap();
        assert_eq!(slots.len(), 1);
        let a = [0x33u8; 32];
        let b = [0x44u8; 32];
        let audiences =
            [cipher::Audience { key: &a, wrap_nonce: &[7; 12] }, cipher::Audience { key: &b, wrap_nonce: &[8; 12] }];
        let env = cipher::seal_w(&[0x55; 32], &[9; 12], &audiences, &slots[0].ad, &slots[0].canonical).unwrap();
        let sealed = finish(
            parts("pref.set", "account:acc", None, &payload),
            None,
            &plan_input(parts("pref.set", "account:acc", None, &payload), None).unwrap(),
            &[(slots[0].path.clone(), env.to_value())],
        )
        .unwrap();
        assert!(check("pref.set", &sealed).is_empty());
        for key in [a, b] {
            let held = move |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![key];
            let opened = open(parts("pref.set", "account:acc", None, &sealed), None, held).unwrap().op;
            assert_eq!(opened, payload);
        }
        let none = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| Vec::new();
        let opened = open(parts("pref.set", "account:acc", None, &sealed), None, none).unwrap();
        assert_eq!(opened.locked, vec!["value.sealed".to_string()]);
        assert_eq!(opened.op["value"]["sealed"], Value::Null);
    }

    #[test]
    fn an_edit_binds_the_creating_op() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
        let creator = classes::Created { account_id: "acc", payload: &created };
        let edit = json!({"message_id":"msg1","text":"hi!","entities":[]});
        let slots = plan(parts("message.edit", "space:s1", Some("msg1"), &edit), Some(creator)).unwrap();
        let bound: Vec<&str> = slots[0].bound.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(bound, vec!["account", "channel_id", "authors", "attachments"]);
        let sealed = finish(
            parts("message.edit", "space:s1", Some("msg1"), &edit),
            Some(creator),
            &plan_input(parts("message.edit", "space:s1", Some("msg1"), &edit), Some(creator)).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        // opened with the same created op
        let opened =
            open(parts("message.edit", "space:s1", Some("msg1"), &sealed), Some(creator), resolve_all).unwrap().op;
        assert_eq!(opened, edit);
        // without it the op cannot be opened at all: the creating op is required, not optional
        let failures = open(parts("message.edit", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err();
        assert_eq!(failures, vec![("entities".into(), "bad_input"), ("text".into(), "bad_input")]);
    }

    /// §3.3: an edit's envelopes bind the account of the op that *created* the item, not the
    /// editing op's. An edit by another account seals with the creator's binding and opens with it
    /// again; binding the editor's account instead would leave the value unopenable.
    #[test]
    fn an_edit_by_another_account_keeps_the_creators_binding() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":[],"text":"hi","entities":[]});
        let creator = classes::Created { account_id: "acc_creator", payload: &created };
        let edit = json!({"message_id":"msg1","text":"edited by the co-owner","entities":[]});
        let editor = parts("message.edit", "space:s1", Some("msg1"), &edit);
        let slots = plan(editor, Some(creator)).unwrap();
        assert_eq!(slots[0].bound[0], ("account".to_string(), "\"acc_creator\"".to_string()));
        let sealed =
            finish(editor, Some(creator), &plan_input(editor, Some(creator)).unwrap(), &seal_all(&slots)).unwrap();
        let sealed_parts = parts("message.edit", "space:s1", Some("msg1"), &sealed);
        let opened = open(sealed_parts, Some(creator), resolve_all).unwrap().op;
        assert_eq!(opened, edit);
        // the editor's own account is not the binding: opening with the edit's account as creator
        // fails
        let wrong = classes::Created { account_id: "acc", payload: &created };
        let failures = open(sealed_parts, Some(wrong), resolve_all).unwrap_err();
        assert_eq!(failures.len(), 2);
        assert!(failures.iter().all(|(_, code)| *code == "open_failed"), "{failures:?}");
    }

    /// §3.4's JSON domain at planning: a fraction, an integer outside ±(2^53 − 1) and nesting
    /// past the limit have no canonical text every platform reproduces, so plan refuses them
    /// rather than hand a caller bytes to seal. The check is `envelope::canonical_value`, the same
    /// one `seal_seal`/`seal_seal_multi` apply.
    #[test]
    fn plan_refuses_a_plaintext_outside_the_json_domain() {
        let message = |text: Value| json!({"channel_id":"ch1","authors":["m1"],"text":text,"entities":[]});
        for bad in [json!(1.5), json!(9007199254740992i64), json!(-9007199254740992i64)] {
            let payload = message(bad.clone());
            let err = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap_err();
            assert!(err.contains("bad_input"), "{bad}: {err}");
        }
        // the same number in a plain field is structure, not content: no slot, and no refusal
        let plain_float = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote":{"message_id":"m0","offset":1.5,"length":1,"text":"x","entities":[]}});
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &plain_float), None).is_ok());
        // a value nested past the limit is refused too, and the limit is the constant b2 shares
        // (`envelope::MAX_DEPTH`), never a number copied into this test
        let limit = envelope::MAX_DEPTH;
        let mut deep = json!("x");
        for _ in 0..=limit {
            deep = json!([deep]);
        }
        let payload = message(deep);
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_err());
        // exactly the limit's containers below the leaf are inside it
        let mut ok = json!("x");
        for _ in 0..limit {
            ok = json!([ok]);
        }
        let payload = message(ok);
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
        // the largest integer that is still canonical is sealed
        let payload = message(json!(9007199254740991i64));
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
        let text = slots.iter().find(|s| s.path == "text").unwrap();
        assert_eq!(text.canonical, b"9007199254740991");
    }

    /// A key that aliases a sealed path (a literal dot) must never become a slot that cannot be
    /// resolved and is silently dropped: the op is refused instead.
    #[test]
    fn an_aliased_sealed_path_is_refused_not_dropped() {
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote.text":"secret",
            "quote":{"message_id":"m0","offset":0,"length":1,"text":"x","entities":[]}});
        assert!(classes::classify("message.send", &aliased).is_err());
        assert!(plan(parts("message.send", "space:s1", Some("msg1"), &aliased), None).is_err());
        assert!(
            finish(
                parts("message.send", "space:s1", Some("msg1"), &aliased),
                None,
                &plan_input(parts("message.send", "space:s1", Some("msg1"), &aliased), None).unwrap(),
                &[]
            )
            .is_err()
        );
        assert_eq!(check("message.send", &aliased), vec![(String::new(), "bad_input")]);
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &aliased), None, resolve_all).unwrap_err();
        assert_eq!(failures, vec![(String::new(), "bad_input")]);
        // the same alias nested inside a forward snapshot
        let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "forward_of_id":"m0","forward_snapshot":[{"message_id":"m0","authors":[],"occurred_at":1,
            "text":"a","entities":[],"text.x":"secret"}]});
        assert!(plan(parts("message.forward", "space:s1", Some("msg2"), &snapshot), None).is_err());
    }

    /// [`check`] for a payload that is already classified: test-only helper for the regression
    /// that hands [`accept`] a classification the payload does not match.
    fn check_classified(kind: &str, classified: &classes::Classified, payload: &Value) -> Vec<(String, &'static str)> {
        let op = OpParts { kind, scope: None, entity_id: None, account_id: None, event_id: None, payload };
        server_failures(accept(Reader::Server, op, Bind::Skip, Some(classified), &mut classes::CopyBindings::default()))
    }

    /// A classified sealed path the payload cannot resolve is `bad_input` in `open` and `check`,
    /// never a skip (a skip is how a sealed value would go out in the clear). `plan`, by contrast,
    /// leaves out only a sealed path whose value is absent: a `null`.
    #[test]
    fn a_sealed_path_the_payload_cannot_resolve_is_refused_not_skipped() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        // no `classify` can produce this today: it is what a future path-encoding mismatch would
        // look like, and it must fail closed
        let fabricated = classes::Classified::for_test(
            vec![("text".to_string(), vec![Segment::Key("missing".to_string())], KeyRule::Space)],
            Vec::new(),
        );
        assert!(present("message.send", &fabricated, &payload, &IdIndex::new(&payload)).is_err());
        assert_eq!(check_classified("message.send", &fabricated, &payload), vec![(String::new(), "bad_input")]);
        // `open` classifies the op itself, so an op `classify` refuses is one `bad_input` failure
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote.text":"secret"});
        let op_parts = parts("message.send", "space:s1", Some("msg1"), &aliased);
        assert_eq!(open(op_parts, None, resolve_all).unwrap_err(), vec![(String::new(), "bad_input")]);

        // plan drops only the absent value: `cw: null` makes no slot, and every other sealed path
        // still does
        let nulls = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw":null});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &nulls), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "text"]);
    }

    /// laneB E1 fix-r3 (found by `seal_op_props`) and fix-r4: an object that merely *looks* sealed
    /// (an object with `$s`) at a file-key path was treated as an already-sealed value and exempted
    /// from the file-key rule, so the plan sealed an object that every reader answers `bad_input`
    /// for. Only a well-formed envelope is already sealed, and it now gets no slot at all: `plan`
    /// and `finish` read the same rule ([`needs_sealing`]), so no caller is ever handed an envelope
    /// to seal again — which opens to an object and fails the reader's file-key check.
    #[test]
    fn a_file_key_that_only_looks_sealed_is_refused_not_sealed() {
        let payload = json!({"avatar_key":{"$s":null,"text":false},"avatar_blob":[],
            "color":[[]],"member_ids":{"value":0,"w":0}});
        let err = plan(parts("channel.create", "space:s1", Some("ch1"), &payload), None).unwrap_err();
        assert!(err.contains("avatar_key"), "{err}");
        // a real envelope at that path is an already-sealed value: nothing to seal, and finishing
        // with the empty list gives the op back as it stands — a retry, not a second seal
        let sealed = json!({"avatar_key":any_envelope(),"avatar_blob":[],"color":[]});
        assert_eq!(plan(parts("channel.create", "space:s1", Some("ch1"), &sealed), None).unwrap().slots, Vec::new());
        assert_eq!(
            finish(
                parts("channel.create", "space:s1", Some("ch1"), &sealed),
                None,
                &plan_input(parts("channel.create", "space:s1", Some("ch1"), &sealed), None).unwrap(),
                &[]
            )
            .unwrap(),
            sealed
        );
        // the normal contract on the same case: the 32-byte key plans, seals, finishes and opens back
        let plain = json!({"avatar_key":super::super::enc::b64(&[0x44; 32]),"avatar_blob":[],"color":[]});
        let slots = plan(parts("channel.create", "space:s1", Some("ch1"), &plain), None).unwrap();
        assert_eq!(slots.len(), 1, "{slots:?}");
        assert_eq!(slots[0].path, "avatar_key");
        let finished = finish(
            parts("channel.create", "space:s1", Some("ch1"), &plain),
            None,
            &plan_input(parts("channel.create", "space:s1", Some("ch1"), &plain), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        let opened = open(parts("channel.create", "space:s1", Some("ch1"), &finished), None, resolve_all).unwrap();
        assert_eq!(opened.op, plain);
    }

    /// laneB E1 fix-r3 R1: an op with no sealed field has nothing to seal, so it is planned as the
    /// empty slot list — even before ingest stamps its account. `message.delete` carries only its
    /// documented `message_id` (`classes.rs`'s plain table), so a device could not submit an
    /// ordinary delete through the sealing writer at all. The missing-account refusal still holds
    /// the moment there is a sealed field to bind it with.
    #[test]
    fn a_local_op_with_nothing_to_seal_plans_as_an_empty_list() {
        let payload = json!({"message_id":"msg_1"});
        let local = OpParts {
            kind: "message.delete",
            scope: Some("space:s1"),
            entity_id: Some("msg_1"),
            account_id: None,
            event_id: Some("op_1"),
            payload: &payload,
        };
        assert_eq!(plan(local, None).unwrap().slots, Vec::new());
        // the same op after ingest stamped the account is still the empty plan
        let stamped = OpParts { account_id: Some("acc"), ..local };
        assert_eq!(plan(stamped, None).unwrap().slots, Vec::new());
        // the shared fixture is that same op on the wire
        let wire: Value =
            serde_json::from_str(include_str!("../../../../fixtures/crypto/ops_plan_local_delete_empty.json")).unwrap();
        let op_json = wire["args"][0].as_str().unwrap();
        let o: Value = serde_json::from_str(op_json).unwrap();
        let payload = o["payload"].clone();
        let parts = OpParts {
            kind: "message.delete",
            scope: o["scope"].as_str(),
            entity_id: o["entity_id"].as_str(),
            account_id: o["account_id"].as_str(),
            event_id: None,
            payload: &payload,
        };
        assert_eq!(plan(parts, None).unwrap().slots, Vec::new());
        // an op that does have a sealed field still needs the account it binds
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let unsent = OpParts {
            kind: "message.send",
            scope: Some("space:s1"),
            entity_id: Some("m1"),
            account_id: None,
            event_id: Some("op_1"),
            payload: &payload,
        };
        assert!(plan(unsent, None).unwrap_err().contains("account"));
    }

    /// Astra b3-1: an op that binds its account can never be sealed without one. A local op carries
    /// `account_id: None` until ingest stamps the session account (`replica.rs`), so planning it in
    /// that state used to bind `"account": null` and the stamped op then opened under different
    /// associated data. Planning must refuse a missing, null or empty account instead, and the
    /// correctly attributed op must still open.
    #[test]
    fn local_create_binds_the_account_that_ingest_will_stamp() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        for account in [None, Some("")] {
            let op = OpParts {
                kind: "message.send",
                scope: Some("space:s1"),
                entity_id: Some("m1"),
                account_id: account,
                event_id: Some("op_1"),
                payload: &payload,
            };
            let err = plan(op, None).unwrap_err();
            assert!(err.contains("account"), "{account:?}: {err}");
        }
        // with the account the device knows, the bound value is that account, and the same op opens
        // once ingest has stamped the same one
        let op = OpParts {
            kind: "message.send",
            scope: Some("space:s1"),
            entity_id: Some("m1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &payload,
        };
        let slots = plan(op, None).unwrap();
        let text = slots.iter().find(|s| s.path == "text").unwrap();
        assert_eq!(text.bound[0], ("account".to_string(), "\"acc\"".to_string()));
        let sealed = finish(op, None, &plan_input(op, None).unwrap(), &seal_all(&slots)).unwrap();
        let opened = open(
            OpParts {
                kind: "message.send",
                scope: Some("space:s1"),
                entity_id: Some("m1"),
                account_id: Some("acc"),
                event_id: Some("op_1"),
                payload: &sealed,
            },
            None,
            resolve_all,
        )
        .unwrap();
        assert_eq!(opened.op, payload);
    }

    #[test]
    fn member_profile_parts_use_their_existing_audiences() {
        // b3-r3 A3: the key is resolved from the member's authenticated profile state by
        // `classes::member_part_audience`, not assumed by the test. One audience, one key.
        fn key_of(audience: &Value) -> [u8; 32] {
            match audience["mode"].as_str() {
                Some("private") => [0x11; 32],
                Some("friends") => [0x22; 32],
                Some("followers") => [0x33; 32],
                Some("server") => [0x44; 32],
                other => panic!("no test key for {other:?}"),
            }
        }
        let cases = [
            // a missing override inherits the profile; an explicit narrower one wins
            (
                json!({"mode":"friends"}),
                json!({"birthday":{"mode":"private"}}),
                [("pronouns", "friends"), ("description", "friends"), ("birthday", "private")],
            ),
            // a null override is missing too
            (
                json!({"mode":"followers"}),
                json!({"pronouns":null,"description":{"mode":"friends"}}),
                [("pronouns", "followers"), ("description", "friends"), ("birthday", "followers")],
            ),
            // a profile narrower than a part's override still gates it: the part is sealed for the profile
            (
                json!({"mode":"friends"}),
                json!({"pronouns":{"mode":"server"},"birthday":{"mode":"followers"}}),
                [("pronouns", "friends"), ("description", "friends"), ("birthday", "friends")],
            ),
            // no override map at all
            (
                json!({"mode":"server"}),
                Value::Null,
                [("pronouns", "server"), ("description", "server"), ("birthday", "server")],
            ),
        ];
        for (visibility, field_visibility, want) in cases {
            let payload = json!({
                "pronouns":"they/them", "description":"Quiet mornings.", "description_entities":[],
                "birthday":"1990-01-01", "visibility":visibility, "field_visibility":field_visibility,
            });
            for (part, mode) in want {
                let audience = classes::member_part_audience(&payload, part);
                assert_eq!(audience["mode"], json!(mode), "{part} under {visibility} / {field_visibility}");
            }
            // the device's resolver: the authenticated profile state, here the payload itself
            let profile_key = |field: Option<&str>| {
                let part = field?.strip_prefix("field_visibility.")?;
                Some(key_of(&classes::member_part_audience(&payload, part)))
            };
            for kind in ["member.create", "member.set"] {
                let slots = plan(parts(kind, "account:acc", Some("mem_kai"), &payload), None).unwrap();
                assert_eq!(slots.len(), 4);
                let envelopes: Vec<_> = slots
                    .iter()
                    .enumerate()
                    .map(|(index, slot)| {
                        if slot.path == "description_entities" {
                            assert_eq!(slot.rule, KeyRule::Audience("field_visibility.description"));
                        }
                        let key = profile_key(slot.rule.field()).unwrap_or_else(|| panic!("{kind}: {slot:?}"));
                        let envelope = cipher::seal_k(&key, &[index as u8; 12], &slot.ad, &slot.canonical)
                            .expect("a test key seals");
                        (slot.path.clone(), envelope.to_value())
                    })
                    .collect();
                let sealed = finish(
                    parts(kind, "account:acc", Some("mem_kai"), &payload),
                    None,
                    &plan_input(parts(kind, "account:acc", Some("mem_kai"), &payload), None).unwrap(),
                    &envelopes,
                )
                .unwrap();
                let op = parts(kind, "account:acc", Some("mem_kai"), &sealed);
                let owner = open(op, None, |_, field, _| profile_key(field).into_iter().collect()).unwrap();
                assert_eq!(owner.op, payload);
                // a reader holding only the friends key opens exactly the parts resolved to friends
                let friends = key_of(&json!({"mode":"friends"}));
                let friend =
                    open(op, None, |_, field, _| profile_key(field).filter(|k| *k == friends).into_iter().collect());
                let mut closed: Vec<String> = ["birthday", "description", "description_entities", "pronouns"]
                    .into_iter()
                    .filter(|path| {
                        let part = if *path == "description_entities" { "description" } else { path };
                        classes::member_part_audience(&payload, part)["mode"] != json!("friends")
                    })
                    .map(String::from)
                    .collect();
                closed.sort();
                match friend {
                    Ok(opened) => {
                        let mut got = opened.locked.clone();
                        got.sort();
                        assert_eq!(got, closed, "{kind}: locked fields");
                    }
                    Err(failures) => panic!("{kind}: a locked field failed the record: {failures:?}"),
                }
            }
        }
    }

    /// Astra b3-2: an edit whose creating op is not loaded yet must not be planned with the edit's
    /// own payload and account. plan, bound and open all refuse it (`bad_input` in open), and the
    /// same op planned and opened with the actual creator round-trips.
    #[test]
    fn editing_waits_for_creation_context() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
        let creator = classes::Created { account_id: "acc_creator", payload: &created };
        let edit = json!({"message_id":"msg1","text":"hi!","entities":[]});
        let op = parts("message.edit", "space:s1", Some("msg1"), &edit);
        // without the creator: planning, the bound values and opening all refuse
        assert!(plan(op, None).unwrap_err().contains("creating op"));
        assert!(classes::bound_values_opt("message.edit", Some("acc"), &edit, "text", None).is_err());
        let slots = plan(op, Some(creator)).unwrap();
        let sealed = finish(op, Some(creator), &plan_input(op, Some(creator)).unwrap(), &seal_all(&slots)).unwrap();
        let sealed_op = parts("message.edit", "space:s1", Some("msg1"), &sealed);
        assert_eq!(
            open(sealed_op, None, resolve_all).unwrap_err(),
            vec![("entities".into(), "bad_input"), ("text".into(), "bad_input")]
        );
        // with it, the same op opens
        assert_eq!(open(sealed_op, Some(creator), resolve_all).unwrap().op, edit);
    }

    /// Astra b3-8: poll and checklist ids are legal data and may hold `.` or `*` (poll.rs,
    /// handover.rs accept them). They must be sealed in place — renaming one breaks votes and ticks —
    /// so the wire path escapes those characters while the id itself is kept for lookup, and an id
    /// without them keeps its exact path.
    #[test]
    fn seal_legacy_option_ids_without_renaming() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":[
                {"id":"v1.a","text":"Yes"},{"id":"opt_b","text":"No"},{"id":"a*b","text":"Maybe"}]},
            "handover":{"deliver":true,"checklist":[
                {"id":"c.1","text":"keys"},{"id":"d*2","text":"lamp"}]}});
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert!(paths.contains(&"poll.options.v1%2Ea.text"), "{paths:?}");
        assert!(paths.contains(&"poll.options.opt_b.text"), "{paths:?}");
        assert!(paths.contains(&"poll.options.a%2Ab.text"), "{paths:?}");
        assert!(paths.contains(&"handover.checklist.c%2E1.text"), "{paths:?}");
        assert!(paths.contains(&"handover.checklist.d%2A2.text"), "{paths:?}");
        let sealed = finish(
            parts("message.send", "space:s1", Some("m1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(check("message.send", &sealed).is_empty(), "{:?}", check("message.send", &sealed));
        // the ids are untouched, so a vote or a tick still references the element
        let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op;
        assert_eq!(opened, payload);
        assert_eq!(opened["poll"]["options"][0]["id"], json!("v1.a"));
        assert_eq!(opened["handover"]["checklist"][1]["id"], json!("d*2"));
        // a vote's choices are plain ids, unchanged by the escaping
        let vote = json!({"member_id":"m1","choices":["v1.a","a*b"]});
        let c = classes::classify("poll.vote", &vote).unwrap();
        assert!(c.plain.contains(&"choices".to_string()), "{c:?}");
    }

    #[test]
    fn paths_named_by_an_element_id_resolve() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],"multiple":false}});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "poll.options.a.text", "poll.options.b.text", "text"]);
    }

    /// The reviewer's `quote.items` input: at this tip it is refused, not sealed and not left
    /// plain — `quote.items.<i>.id` is not a path the tables give a class, so the element's id is
    /// an unknown field (`classify` says so). The flaw the finding points at is live in the
    /// id-addressed arrays, where an `id` is a legal field: see the tests below.
    #[test]
    fn an_unknown_id_on_a_quote_item_is_refused() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote":{"items":[
            {"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"TOP SECRET","entities":[]},
            {"message_id":"m1","authors":["m2"],"occurred_at":2,"id":"0","text":"decoy","entities":[]}
        ]}});
        assert!(classes::classify("message.send", &payload).is_err());
        assert!(plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).is_err());
        assert_eq!(check("message.send", &payload), vec![(String::new(), "bad_input")]);
        // three elements of an index-addressed array round trip with no id at all
        let honest = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote":{"items":[
            {"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"one","entities":[]},
            {"message_id":"m1","authors":["m1"],"occurred_at":2,"text":"two","entities":[]},
            {"message_id":"m2","authors":["m1"],"occurred_at":3,"text":"three","entities":[]}
        ]}});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &honest), None).unwrap();
        let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
        assert!(paths.contains(&"quote.items.2.text"), "{paths:?}");
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &honest),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &honest), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(check("message.send", &sealed).is_empty());
        assert_eq!(
            open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op,
            honest
        );
    }

    /// A path is resolved by the kind of segment it was built with: an `Id` never matches by
    /// position and an `Index` never matches an element's `id` (§2.1).
    #[test]
    fn a_path_resolves_by_its_own_kind_of_segment_only() {
        let payload = json!([{"id":"0","text":"a"},{"text":"b"}]);
        let key = |k: &str| Segment::Key(k.to_string());
        let index = IdIndex::new(&payload);
        assert_eq!(at(&payload, &[Segment::Index(0), key("text")], &index), Some(&json!("a")));
        assert_eq!(at(&payload, &[Segment::Id("0".into()), key("text")], &index), Some(&json!("a")));
        assert_eq!(at(&payload, &[Segment::Index(1), key("text")], &index), Some(&json!("b")));
        // element 1 has no id "1", so an id-addressed path does not reach it
        assert_eq!(at(&payload, &[Segment::Id("1".into()), key("text")], &index), None);
        // and an index-addressed path does not reach an element by what its `id` says
        let other = json!([{"id":"1","text":"first"},{"text":"second"}]);
        let other_index = IdIndex::new(&other);
        assert_eq!(at(&other, &[Segment::Index(0), key("text")], &other_index), Some(&json!("first")));
        assert_eq!(at(&other, &[Segment::Id("1".into()), key("text")], &other_index), Some(&json!("first")));
        let mut root = payload.clone();
        let root_index = IdIndex::new(&root);
        assert!(set(&mut root, &[Segment::Index(1), key("text")], json!("B"), &root_index));
        assert!(set(&mut root, &[Segment::Id("0".into()), key("text")], json!("A"), &root_index));
        assert_eq!(root, json!([{"id":"0","text":"A"},{"text":"B"}]));
    }

    /// An id-addressed array names its elements by `id`: two elements with one id, or an element
    /// with none, would give two values (or none) one name. The op is refused rather than sealed
    /// twice, in planning, at ingest and when opening. Before the fix, an element without an id
    /// took its index as its name, so a sibling whose `"id": "0"` matched it was sealed and checked
    /// in its place and the attacker's plaintext went out in the clear.
    #[test]
    fn a_duplicate_or_missing_element_id_is_refused() {
        let message = |options: Value| {
            json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "poll":{"question":"q","multiple":false,"options":options}})
        };
        let twice = message(json!([{"id":"a","text":"Yes"},{"id":"a","text":"ATTACKER PLAINTEXT"}]));
        assert!(classes::classify("message.send", &twice).is_err());
        let err = plan(parts("message.send", "space:s1", Some("m1"), &twice), None).unwrap_err();
        assert!(err.contains("two elements with the id"), "{err}");
        assert_eq!(check("message.send", &twice), vec![(String::new(), "bad_input")]);
        let failures = open(parts("message.send", "space:s1", Some("m1"), &twice), None, resolve_all).unwrap_err();
        assert_eq!(failures, vec![(String::new(), "bad_input")]);

        let borrowed = message(json!([{"text":"Yes"},{"id":"0","text":"ATTACKER PLAINTEXT"}]));
        let err = plan(parts("message.send", "space:s1", Some("m1"), &borrowed), None).unwrap_err();
        assert!(err.contains("non-empty id"), "{err}");
        assert_eq!(check("message.send", &borrowed), vec![(String::new(), "bad_input")]);

        // the shape an attacker would hand the server: a sealed op whose second option carries the
        // first's id and plaintext of its own. check must never pass it.
        let honest = message(json!([{"id":"a","text":"Yes"},{"id":"b","text":"No"}]));
        let slots = plan(parts("message.send", "space:s1", Some("m1"), &honest), None).unwrap();
        let mut sealed = finish(
            parts("message.send", "space:s1", Some("m1"), &honest),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &honest), None).unwrap(),
            &seal_all(&slots),
        )
        .unwrap();
        assert!(check("message.send", &sealed).is_empty());
        sealed["poll"]["options"][1]["id"] = json!("a");
        sealed["poll"]["options"][1]["text"] = json!("ATTACKER PLAINTEXT");
        assert!(!check("message.send", &sealed).is_empty(), "a duplicate id hid an unsealed value");

        // a checklist and a space's roles name their elements by id too
        let checklist = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "handover":{"deliver":true,"checklist":[{"id":"i1","text":"a"},{"id":"i1","text":"b"}]}});
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &checklist), None).is_err());
        let roles = json!({"roles":[{"id":"r1","name":"A"},{"id":"r1","name":"B"}]});
        assert!(plan(parts("space.set_roles", "space:s1", Some("sp1"), &roles), None).is_err());
    }

    /// The small exhaustive case the shadow bug lived in: a 2- or 3-element `poll.options` whose
    /// ids come from a set that includes the other elements' indices. Exactly the arrays with a
    /// distinct non-empty id on every element are sealed, and those round trip.
    #[test]
    fn element_names_are_unambiguous_for_two_and_three_element_arrays() {
        use std::collections::BTreeSet;
        const IDS: &[Option<&str>] = &[None, Some("0"), Some("1"), Some("2"), Some("a")];
        for n in 2..=3usize {
            let mut combos: Vec<Vec<Option<&str>>> = vec![Vec::new()];
            for _ in 0..n {
                combos =
                    combos.iter().flat_map(|c| IDS.iter().map(move |id| [c.as_slice(), &[*id]].concat())).collect();
            }
            for ids in combos {
                let options: Vec<Value> = (0..n)
                    .map(|i| {
                        let mut option = json!({"text": format!("option {i}")});
                        if let Some(id) = ids[i] {
                            option["id"] = json!(id);
                        }
                        option
                    })
                    .collect();
                let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                    "poll":{"question":"q","multiple":false,"options":options}});
                let distinct: BTreeSet<&str> = ids.iter().flatten().copied().collect();
                let named = ids.iter().all(Option::is_some) && distinct.len() == n;
                let planned = plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
                match planned {
                    Ok(slots) => {
                        assert!(named, "poll.options with ids {ids:?} was accepted");
                        let sealed = finish(
                            parts("message.send", "space:s1", Some("m1"), &payload),
                            None,
                            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
                            &seal_all(&slots),
                        )
                        .unwrap();
                        assert!(check("message.send", &sealed).is_empty(), "{ids:?}");
                        let opened =
                            open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op;
                        assert_eq!(opened, payload, "{ids:?}");
                        for i in 0..n {
                            assert!(envelope::looks_sealed(&sealed["poll"]["options"][i]["text"]), "{ids:?}");
                        }
                    }
                    Err(e) => assert!(!named, "poll.options with ids {ids:?} was refused: {e}"),
                }
            }
        }
    }

    #[test]
    fn open_reports_bad_input_when_decrypted_plaintext_is_not_valid_json() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let envelopes: Vec<(String, Value)> = slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let plain = if slot.path == "text" { b"{bad".as_slice() } else { &slot.canonical };
                let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).expect("a test key seals");
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &envelopes,
        )
        .unwrap();
        assert_eq!(
            open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err(),
            vec![("text".into(), "bad_input")]
        );
    }

    #[test]
    fn open_refuses_null_file_key() {
        // laneB E1 r7 finding 2: a sealed file_key, avatar_key or banner_key decrypting to `null`
        // must fail at its path with `bad_input` (ENCRYPTION.md §3.6), matching Web `openOp`.
        let good_key = super::super::enc::b64(&[0x44; 32]);
        let att = json!({
            "blob_hash": "h1", "thumb_blob_hash": null, "size": 12,
            "filename": "a.txt", "file_key": good_key,
        });
        let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &att), None).unwrap();
        let envelopes: Vec<(String, Value)> = slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let plain = if slot.path == "file_key" { b"null".as_slice() } else { &slot.canonical };
                let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let sealed = finish(
            parts("attachment.create", "space:s1", Some("att1"), &att),
            None,
            &plan_input(parts("attachment.create", "space:s1", Some("att1"), &att), None).unwrap(),
            &envelopes,
        )
        .unwrap();
        assert_eq!(
            open(parts("attachment.create", "space:s1", Some("att1"), &sealed), None, resolve_all).unwrap_err(),
            vec![("file_key".into(), "bad_input")]
        );

        // avatar_key and banner_key on member.set must likewise refuse decrypted `null`
        for field in ["avatar_key", "banner_key"] {
            let member = json!({
                "display_name": "Kai",
                field: good_key,
                "visibility": {"mode": "friends"},
            });
            let slots = plan(parts("member.set", "account:acc", Some("mem1"), &member), None).unwrap();
            let envelopes: Vec<(String, Value)> = slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let plain = if slot.path == field { b"null".as_slice() } else { &slot.canonical };
                    let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                    (slot.path.clone(), env.to_value())
                })
                .collect();
            let sealed = finish(
                parts("member.set", "account:acc", Some("mem1"), &member),
                None,
                &plan_input(parts("member.set", "account:acc", Some("mem1"), &member), None).unwrap(),
                &envelopes,
            )
            .unwrap();
            assert_eq!(
                open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, resolve_all).unwrap_err(),
                vec![(field.into(), "bad_input")],
                "field {field}"
            );
        }
    }

    #[test]
    fn value_problem_matches_plain_reader_on_looks_sealed() {
        // laneB E1 r7 finding 5: `value_problem` (used by Web `openOp` via `seal_op_value_problem`)
        // and `op::open` must answer the exact same failure code when a decrypted plaintext looks
        // like an envelope (`{$s: 1}`, a valid v1 envelope, an unpadded envelope, `{$s: 2}`, or a
        // `w` envelope at `card`).
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let valid_v1 = cipher::seal_k(&KEY, &[9; 12], b"inner", br#""hi""#).unwrap().to_value();
        let unpadded = envelope::Envelope {
            nonce: [9; 12],
            ct: vec![0x7a; 17 + envelope::TAG_LEN],
            sealer: envelope::Sealer::Key([0x33; 16]),
        }
        .to_value();
        let cases: &[(&str, Value, &str)] = &[
            ("broken envelope", json!({"$s": 1}), "bad_envelope"),
            ("valid v1 envelope", valid_v1, "bad_input"),
            ("unpadded v1 envelope", unpadded, "bad_size"),
            ("newer version envelope", json!({"$s": 2}), "bad_input"),
        ];
        for (label, inner, want) in cases {
            assert_eq!(value_problem("text", inner), Some(*want), "{label}: value_problem");
            let plain_bytes = serde_json::to_vec(inner).unwrap();
            let envelopes: Vec<(String, Value)> = slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let plain = if slot.path == "text" { plain_bytes.as_slice() } else { &slot.canonical };
                    let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                    (slot.path.clone(), env.to_value())
                })
                .collect();
            let sealed = finish(
                parts("message.send", "space:s1", Some("msg1"), &payload),
                None,
                &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
                &envelopes,
            )
            .unwrap();
            assert_eq!(
                open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err(),
                vec![("text".into(), *want)],
                "{label}: op::open"
            );
        }

        // a card path decrypting to a valid v1 `w` envelope violates KeyRule::Card -> `bad_envelope`
        let card_w = cipher::seal_w(
            &[0x55; 32],
            &[8; 12],
            &[cipher::Audience { key: &KEY, wrap_nonce: &[7; 12] }],
            b"inner",
            br#"{}"#,
        )
        .unwrap()
        .to_value();
        assert_eq!(value_problem("card", &card_w), Some("bad_envelope"));
        let card_payload = json!({"card": {"display_name": "Kai"}});
        let card_slots = plan(parts("card.set", "account:acc", Some("card1"), &card_payload), None).unwrap();
        let card_env = cipher::seal_k(&KEY, &[1; 12], &card_slots[0].ad, &serde_json::to_vec(&card_w).unwrap())
            .unwrap()
            .to_value();
        let card_sealed = finish(
            parts("card.set", "account:acc", Some("card1"), &card_payload),
            None,
            &plan_input(parts("card.set", "account:acc", Some("card1"), &card_payload), None).unwrap(),
            &[("card".into(), card_env)],
        )
        .unwrap();
        assert_eq!(
            open(parts("card.set", "account:acc", Some("card1"), &card_sealed), None, resolve_all).unwrap_err(),
            vec![("card".into(), "bad_envelope")]
        );
    }
}

/// The keyless half of opening an op (§8.3): [`open_plan`] names every sealed path with the AD and
/// envelope to open, and [`open_finish`] puts the opened values back. No cipher is involved, so
/// these run in core's default build (the web's opener is WebCrypto's) and `open` is only the loop
/// between them.
#[cfg(test)]
mod open_tests {
    use super::*;
    use serde_json::json;

    const KID: [u8; envelope::KID_LEN] = [0x33; 16];

    fn parts<'a>(kind: &'a str, payload: &'a Value) -> OpParts<'a> {
        OpParts {
            kind,
            scope: Some("space:s1"),
            entity_id: Some("msg1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload,
        }
    }

    /// A well-formed `k` envelope carrying a padded ciphertext for `plain` bytes: no cipher is
    /// needed to read one, and §3.4's padded-size rule holds (`ciphertext − tag` is a Padmé size).
    fn envelope(kid: [u8; envelope::KID_LEN], nonce: [u8; envelope::NONCE_LEN], plain: usize) -> Value {
        let ct = pad::padded_len(plain as u64) as usize + envelope::TAG_LEN;
        envelope::Envelope { nonce, ct: vec![0x7a; ct], sealer: envelope::Sealer::Key(kid) }.to_value()
    }

    fn message(text: Value, entities: Value) -> Value {
        json!({"channel_id":"ch1","authors":["m1"],"text":text,"entities":entities})
    }

    fn sealed_message() -> Value {
        message(envelope(KID, [1; 12], 32), envelope(KID, [2; 12], 32))
    }

    #[test]
    fn a_newer_field_is_refilled_as_null_and_never_with_content() {
        // R7: a field whose envelope is a later version is "needs a newer Chorus", and the keyless
        // refill is a public entry point (`seal_op_open_finish`). A caller handing back a cached
        // plaintext for it would produce an op that looks opened, so the refill must be null.
        let payload = json!({"display_name": envelope(KID, [1; 12], 32), "name": json!({"$s": 2}),
            "visibility": {"mode": "friends"}});
        let nulls = vec![("display_name".to_string(), json!("Kai")), ("name".to_string(), Value::Null)];
        let finished = open_finish(parts("member.set", &payload), None, &nulls).unwrap();
        assert_eq!(finished["name"], Value::Null);
        assert_eq!(finished["display_name"], json!("Kai"));
        // the same list with content where the record said newer is the caller's error
        let filled = vec![("display_name".to_string(), json!("Kai")), ("name".to_string(), json!("cached Kai"))];
        let err = open_finish(parts("member.set", &payload), None, &filled).unwrap_err();
        assert!(err.contains("name") && err.contains("bad_input"), "{err}");
        // and through the reader that produces the refill: the later field arrives as null
        #[cfg(feature = "seal")]
        {
            let opened =
                open(parts("member.set", &payload), None, |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| {
                    vec![[0x11; 32]]
                })
                .unwrap();
            assert_eq!(opened.newer, vec!["name".to_string()]);
            assert_eq!(opened.op["name"], Value::Null);
        }
    }

    #[test]
    fn open_plan_names_every_sealed_path_with_its_key_ad_and_envelope() {
        let payload = sealed_message();
        let op = parts("message.send", &payload);
        let planned = open_plan(op, None);
        assert!(planned.failures.is_empty(), "{:?}", planned.failures);
        let paths: Vec<&str> = planned.slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["entities", "text"]);
        let text = planned.slots.iter().find(|s| s.path == "text").unwrap();
        assert_eq!(text.rule, KeyRule::Space);
        assert_eq!(text.field, None);
        assert_eq!(text.kids, vec![KID]);
        assert_eq!(text.envelope, envelope(KID, [1; 12], 32));
        // the AD and bound values are the ones `plan` builds: one definition of §3.3's input. The
        // writer plans the plaintext, and AD does not depend on the value (§3.3), so the plaintext
        // op's plan is the same input the sealed one's opener names.
        let plain = message(json!("hi"), json!([]));
        let want = plan(parts("message.send", &plain), None).unwrap();
        let expected = want.iter().find(|s| s.path == "text").unwrap();
        assert_eq!(text.ad, expected.ad);
        assert_eq!(text.bound, expected.bound);
        assert_eq!(text.coordinates.path, expected.coordinates.path);
        // an audience rule names its field, so a caller resolves the key it seals with
        let member = json!({"display_name": envelope(KID, [3; 12], 32), "visibility": {"mode": "friends"}});
        let planned = open_plan(parts("member.set", &member), None);
        assert!(planned.failures.is_empty(), "{:?}", planned.failures);
        let name = planned.slots.iter().find(|s| s.path == "display_name").unwrap();
        assert_eq!(name.rule, KeyRule::Audience("visibility"));
        assert_eq!(name.field, Some("visibility"));
    }

    #[test]
    fn open_plan_reports_structural_and_envelope_failures_sorted() {
        let payload = json!({"channel_id": {"$s": 1}, "authors": ["m1"],
            "text": "plain", "entities": {"$s": 1, "c": "AA"}});
        let planned = open_plan(parts("message.send", &payload), None);
        assert!(planned.slots.is_empty(), "{:?}", planned.slots);
        assert_eq!(
            planned.failures,
            vec![
                ("channel_id".into(), "bad_envelope"),
                ("entities".into(), "bad_envelope"),
                ("text".into(), "must_seal"),
            ]
        );
    }

    #[test]
    fn open_plan_refuses_an_unclassifiable_payload_as_one_bad_input() {
        // an aliased path (a literal dot) is what `classify` refuses
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "quote.text":"secret"});
        let planned = open_plan(parts("message.send", &aliased), None);
        assert!(planned.slots.is_empty());
        assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
        // a sealed path a null leaves absent is not a slot; every other one still is
        let nulls = message(envelope(KID, [1; 12], 32), envelope(KID, [2; 12], 32));
        let mut nulls = nulls;
        nulls["cw"] = Value::Null;
        let planned = open_plan(parts("message.send", &nulls), None);
        assert_eq!(planned.slots.len(), 2, "{:?}", planned.slots);
    }

    #[test]
    fn open_finish_refills_every_path() {
        let payload = sealed_message();
        let finished = open_finish(
            parts("message.send", &payload),
            None,
            &[("entities".into(), json!([])), ("text".into(), json!("Morning, all."))],
        )
        .unwrap();
        assert_eq!(finished["text"], json!("Morning, all."));
        assert_eq!(finished["entities"], json!([]));
        assert_eq!(finished["channel_id"], json!("ch1"));
        assert_eq!(finished["authors"], json!(["m1"]));
    }

    #[test]
    fn open_finish_refuses_a_slot_list_that_does_not_match() {
        let payload = sealed_message();
        let full = || vec![("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
        assert!(open_finish(parts("message.send", &payload), None, &full()).is_ok());
        // one missing
        let short = vec![("text".to_string(), json!("hi"))];
        assert!(
            open_finish(parts("message.send", &payload), None, &short).unwrap_err().contains("do not match"),
            "{short:?}"
        );
        // one extra
        let mut extra = full();
        extra.push(("channel_id".to_string(), json!("ch1")));
        assert!(open_finish(parts("message.send", &payload), None, &extra).unwrap_err().contains("do not match"));
        // the same path twice
        let twice = vec![
            ("text".to_string(), json!("hi")),
            ("text".to_string(), json!("again")),
            ("entities".to_string(), json!([])),
        ];
        assert!(open_finish(parts("message.send", &payload), None, &twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn open_finish_refuses_a_payload_whose_sealed_values_are_not_envelopes() {
        let payload = sealed_message();
        let opened = [("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
        // a plain value where an envelope belongs (§2.1)
        let mut plain = payload.clone();
        plain["text"] = json!("plain");
        assert!(open_finish(parts("message.send", &plain), None, &opened).unwrap_err().contains("must_seal"));
        // a malformed envelope
        let mut malformed = payload.clone();
        malformed["text"] = json!({"$s": 1});
        assert!(open_finish(parts("message.send", &malformed), None, &opened).unwrap_err().contains("bad_envelope"));
        // an envelope on a plain path (§3.1)
        let mut spoofed = payload.clone();
        spoofed["channel_id"] = payload["text"].clone();
        assert!(open_finish(parts("message.send", &spoofed), None, &opened).unwrap_err().contains("bad_envelope"));
        // an op that cannot be classified at all
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"x"});
        assert!(open_finish(parts("message.send", &aliased), None, &[]).is_err());
    }

    #[test]
    fn an_open_slot_carries_the_creating_op_s_binding() {
        let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
        let creator = classes::Created { account_id: "acc_creator", payload: &created };
        let edit = json!({"message_id":"msg1","text": envelope(KID, [4; 12], 32),"entities": Value::Null});
        let op = parts("message.edit", &edit);
        let planned = open_plan(op, Some(creator));
        assert_eq!(planned.slots.len(), 1, "{:?}", planned.slots);
        // the slot's AD is the one `plan` binds with the creating op, not the edit's own account;
        // the writer's plan is over the plaintext edit, since a sealed value gets no slot (F1)
        let plain = json!({"message_id":"msg1","text":"hi","entities": Value::Null});
        let expected = plan(parts("message.edit", &plain), Some(creator)).unwrap();
        assert_eq!(expected.len(), 1, "{expected:?}");
        assert_eq!(planned.slots[0].ad, expected[0].ad);
        assert_eq!(planned.slots[0].bound, expected[0].bound);
    }

    /// `n` attachment ids of nine characters (`"att_00000"` is 11 bytes of canonical text), the first
    /// lengthened by `extra` characters: the canonical list is `12n + 1 + extra` bytes.
    fn attachment_ids(n: usize, extra: usize) -> Vec<Value> {
        (0..n)
            .map(|i| {
                let id = format!("att_{i:05}");
                json!(if i == 0 { format!("{id}{}", "0".repeat(extra)) } else { id })
            })
            .collect()
    }

    #[test]
    fn a_sealed_field_whose_binding_breaks_the_lp_limit_is_refused_by_the_writer() {
        // laneB E1 r5 review finding 2: the per-value `lp` limit was answered by `ad::ad` alone, so a
        // retry whose already-sealed fields bind an over-long value planned and finished while every
        // reader failed those fields `too_long`. 5 461 ids are 65 533 bytes of canonical list.
        let sealed_with = |extra: usize| {
            json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(5_461, extra),
                   "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32)})
        };
        // at the limit: one lp of exactly 65 535 bytes binds, and writer and reader agree
        let at_limit = sealed_with(2);
        assert_eq!(serde_json::to_string(&at_limit["attachments"]).unwrap().len(), 65_535);
        assert_eq!(plan(parts("message.send", &at_limit), None).unwrap().slots, Vec::new());
        let read = open_plan(parts("message.send", &at_limit), None);
        assert!(read.failures.is_empty() && read.slots.len() == 2, "{:?}", read.failures);
        // one byte past it: the reader fails both fields `too_long`, so the writer must refuse
        let past = sealed_with(3);
        assert_eq!(serde_json::to_string(&past["attachments"]).unwrap().len(), 65_536);
        let read = open_plan(parts("message.send", &past), None);
        assert_eq!(read.failures, vec![("entities".to_string(), "too_long"), ("text".to_string(), "too_long")]);
        let err = plan(parts("message.send", &past), None).unwrap_err();
        assert!(err.contains("too_long"), "{err}");

        // partly sealed: only the sealed quote item binds the long `authors`, and the plaintext
        // fields the writer would seal bind only the short shared values
        let authors: Vec<Value> = (0..7_000).map(|i| json!(format!("m_{i:05}"))).collect();
        let partly = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"attachments":[],
            "quote":{"message_id":"q0","items":[{"message_id":"q0","authors":authors,"occurred_at":"1",
                "text": envelope(KID, [3; 12], 32), "entities": envelope(KID, [4; 12], 32)}]}});
        let read = open_plan(parts("message.send", &partly), None);
        assert!(read.failures.contains(&("quote.items.0.text".to_string(), "too_long")), "{:?}", read.failures);
        let err = plan(parts("message.send", &partly), None).unwrap_err();
        assert!(err.contains("quote.items.0") && err.contains("too_long"), "{err}");
    }

    #[test]
    fn the_refill_measures_every_binding_a_writer_measures() {
        // The refill accepts the same sealed input and bindings as the opener. A sealed message
        // whose `attachments` list is one byte past the `lp` limit must still fail `too_long`.
        let sealed_with = |extra: usize| {
            json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(5_461, extra),
                   "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32)})
        };
        let refill = [("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
        let past = sealed_with(3);
        assert_eq!(serde_json::to_string(&past["attachments"]).unwrap().len(), 65_536);
        let err = open_finish(parts("message.send", &past), None, &refill).unwrap_err();
        assert!(err.contains("too_long"), "{err}");
        // the control at the limit refills, and the writer plans what it returns
        let at_limit = sealed_with(2);
        let record = open_finish(parts("message.send", &at_limit), None, &refill).unwrap();
        assert_eq!(record["text"], json!("hi"));
        assert!(plan(parts("message.send", &record), None).is_ok());

        // many sealed quote items over one long list bind more than the 8 MiB AD total (D-465): the
        // refill refuses the record as the opener does, and the same record with a short list refills
        let quoted = |ids: usize| {
            let items: Vec<Value> = (0..200)
                .map(|i| {
                    json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": "1",
                           "text": envelope(KID, [3; 12], 32), "entities": envelope(KID, [4; 12], 32)})
                })
                .collect();
            json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(ids, 0),
                   "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32),
                   "quote": {"message_id": "q0", "items": items}})
        };
        let opened = |payload: &Value| -> Vec<(String, Value)> {
            open_plan(parts("message.send", payload), None)
                .slots
                .iter()
                .map(|slot| {
                    let value = if slot.path.ends_with("entities") { json!([]) } else { json!("x") };
                    (slot.path.clone(), value)
                })
                .collect()
        };
        let small = quoted(3);
        let small_refill = opened(&small);
        assert_eq!(small_refill.len(), 402);
        let record = open_finish(parts("message.send", &small), None, &small_refill).unwrap();
        assert!(plan(parts("message.send", &record), None).is_ok());
        let hostile = quoted(5_000);
        assert_eq!(open_plan(parts("message.send", &hostile), None).failures, vec![(String::new(), "bad_input")]);
        let err = open_finish(parts("message.send", &hostile), None, &small_refill).unwrap_err();
        assert!(err.contains("associated data"), "{err}");
    }

    #[test]
    fn finish_refuses_an_overdeep_replacement_at_its_slot() {
        let payload = json!({"channel_id": "ch1", "text": "a message"});
        let op = parts("message.send", &payload);
        let planned = plan(op, None).unwrap();
        let mut too_deep = Value::Null;
        for _ in 0..OP_DEPTH {
            too_deep = Value::Array(vec![too_deep]);
        }
        let error = finish(op, None, &planned.input, &[("text".into(), too_deep)]).unwrap_err();
        assert_eq!(error, "message.send: text: bad_input (the replacement envelope nests deeper than an envelope)");
    }

    #[test]
    fn finish_refuses_null_in_planned_slots() {
        // laneB E1 r7 finding 1: `finish` must refuse `Value::Null` in any planned slot rather than
        // wiping the field to `null` (which `present` skips on `Reader::Sent`, returning a record
        // that erases plaintext or — on `feed.set` — that every reader refuses).
        let feed = json!({
            "name": "Therapy",
            "visibility": {"mode": "private"},
            "query_ast": {"op": "text", "value": "coping"},
        });
        let feed_op = parts("feed.set", &feed);
        let feed_planned = plan(feed_op, None).unwrap();
        let feed_paths: Vec<&str> = feed_planned.slots.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(feed_paths, vec!["name", "query_ast.value"]);
        let env_name = envelope(KID, [1; 12], 16);
        let env_word = envelope(KID, [2; 12], 16);
        // control: both slots sealed with valid envelopes
        let good_feed = finish(
            feed_op,
            None,
            &feed_planned.input,
            &[("name".into(), env_name.clone()), ("query_ast.value".into(), env_word.clone())],
        )
        .unwrap();
        assert!(check("feed.set", &good_feed).is_empty());
        // bug: null in `query_ast.value` must be refused by both `op::finish` and `api::seal_op_finish`
        let err = finish(
            feed_op,
            None,
            &feed_planned.input,
            &[("name".into(), env_name.clone()), ("query_ast.value".into(), Value::Null)],
        )
        .unwrap_err();
        assert!(err.contains("query_ast.value") && err.contains("must_seal"), "{err}");
        let feed_json = json!({
            "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
            "account_id": "acc", "id": "op_1", "payload": feed,
        })
        .to_string();
        let feed_slots_json = json!({
            "input": crate::seal::enc::b64(&feed_planned.input),
            "slots": [
                {"path": "name", "envelope": env_name},
                {"path": "query_ast.value", "envelope": Value::Null},
            ],
        })
        .to_string();
        let api_err = crate::api::seal_op_finish(&feed_json, "", &feed_slots_json).unwrap_err();
        assert_eq!(api_err, "bad_input");

        // message.send: null in `text` must be refused rather than silently erasing plaintext
        let msg = json!({"channel_id": "ch1", "authors": ["m1"], "text": "hi", "entities": []});
        let msg_op = parts("message.send", &msg);
        let msg_planned = plan(msg_op, None).unwrap();
        let env_entities = envelope(KID, [3; 12], 16);
        let env_text = envelope(KID, [4; 12], 16);
        let good_msg = finish(
            msg_op,
            None,
            &msg_planned.input,
            &[("entities".into(), env_entities.clone()), ("text".into(), env_text)],
        )
        .unwrap();
        assert!(check("message.send", &good_msg).is_empty());
        let err = finish(
            msg_op,
            None,
            &msg_planned.input,
            &[("entities".into(), env_entities.clone()), ("text".into(), Value::Null)],
        )
        .unwrap_err();
        assert!(err.contains("text") && err.contains("must_seal"), "{err}");
        let msg_json = json!({
            "kind": "message.send", "scope": "space:s1", "entity_id": "msg1",
            "account_id": "acc", "id": "op_1", "payload": msg,
        })
        .to_string();
        let msg_slots_json = json!({
            "input": crate::seal::enc::b64(&msg_planned.input),
            "slots": [
                {"path": "entities", "envelope": env_entities},
                {"path": "text", "envelope": Value::Null},
            ],
        })
        .to_string();
        let api_err = crate::api::seal_op_finish(&msg_json, "", &msg_slots_json).unwrap_err();
        assert_eq!(api_err, "bad_input");
    }

    #[test]
    fn finish_refuses_op_past_op_depth() {
        // laneB E1 r7 finding 3: `limits` must enforce `OP_DEPTH` (payload depth <= OP_DEPTH - 1,
        // and slot room `position + ENVELOPE_DEPTH <= OP_DEPTH`) so direct `finish` /
        // `api::seal_op_finish` cannot emit an op deeper than `OP_DEPTH` (135) that every JSON
        // reader refuses, and a too-deep payload is refused before `classes::classify`.
        let deep_feed = |nots: usize| -> (Value, String) {
            let mut node = json!({"op": "tag", "value": "deep"});
            for _ in 0..nots {
                node = json!({"op": "not", "arg": node});
            }
            let path = format!("query_ast.{}value", "arg.".repeat(nots));
            (json!({"name": "Deep", "visibility": {"mode": "private"}, "query_ast": node}), path)
        };
        let w_env = |nonce: [u8; 12]| -> Value {
            let ct = pad::padded_len(16) as usize + envelope::TAG_LEN;
            envelope::Envelope { nonce, ct: vec![0x7a; ct], sealer: envelope::Sealer::Wraps(vec![(KID, [0x42; 60])]) }
                .to_value()
        };
        let env_name = envelope(KID, [1; 12], 16);
        let env_deep = w_env([2; 12]);

        // 130 `not` nodes around `tag` -> plain op depth 133; adding a 3-container `w` envelope
        // reaches depth 136 > OP_DEPTH (135), so `plan`, `finish` and `api::seal_op_finish` refuse.
        let (too_deep, deep_path) = deep_feed(130);
        let deep_op = parts("feed.set", &too_deep);
        assert!(plan(deep_op, None).is_err());
        let input = plan_input(deep_op, None).unwrap();
        let slots = vec![("name".to_string(), env_name.clone()), (deep_path.clone(), env_deep.clone())];
        assert!(finish(deep_op, None, &input, &slots).is_err());
        let deep_op_json = json!({
            "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
            "account_id": "acc", "id": "op_1", "payload": too_deep,
        })
        .to_string();
        let deep_slots_json = json!({
            "input": crate::seal::enc::b64(&input),
            "slots": [
                {"path": "name", "envelope": env_name},
                {"path": deep_path, "envelope": env_deep},
            ],
        })
        .to_string();
        assert_eq!(crate::api::seal_op_finish(&deep_op_json, "", &deep_slots_json).unwrap_err(), "bad_input");

        // An already-wrapped 130-`not` payload (payload container depth 135 > OP_DEPTH - 1) is
        // refused by `limits` BEFORE `classes::classify` runs.
        let mut wrapped_deep = json!({"op": "tag", "value": env_deep});
        for _ in 0..130 {
            wrapped_deep = json!({"op": "not", "arg": wrapped_deep});
        }
        let wrapped_deep_payload =
            json!({"name": env_name, "visibility": {"mode": "private"}, "query_ast": wrapped_deep});
        #[cfg(feature = "seal")]
        classes::tests_counter::reset();
        assert_eq!(check("feed.set", &wrapped_deep_payload), vec![(String::new(), "bad_input")]);
        #[cfg(feature = "seal")]
        assert_eq!(classes::tests_counter::get(), 0, "depth cap must refuse before classify");
        #[cfg(feature = "seal")]
        classes::tests_counter::reset();
        assert_eq!(
            open_plan(parts("feed.set", &wrapped_deep_payload), None).failures,
            vec![(String::new(), "bad_input")]
        );
        #[cfg(feature = "seal")]
        assert_eq!(classes::tests_counter::get(), 0, "open_plan depth cap must refuse before classify");

        // Control: 129 `not` nodes + 3-container `w` envelope has total op depth 135 == OP_DEPTH
        // and passes `plan`, `finish`, `api::seal_op_finish`, `check`, and `open_plan`.
        let (at_limit, ok_path) = deep_feed(129);
        let ok_op = parts("feed.set", &at_limit);
        let planned = plan(ok_op, None).unwrap();
        assert_eq!(planned.slots.len(), 2);
        let ok_slots = vec![("name".to_string(), env_name.clone()), (ok_path.clone(), env_deep.clone())];
        let finished = finish(ok_op, None, &planned.input, &ok_slots).unwrap();
        assert!(check("feed.set", &finished).is_empty(), "{:?}", check("feed.set", &finished));
        let opened = open_plan(parts("feed.set", &finished), None);
        assert!(opened.failures.is_empty(), "{:?}", opened.failures);
        assert_eq!(opened.slots.len(), 2);

        let ok_op_json = json!({
            "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
            "account_id": "acc", "id": "op_1", "payload": at_limit,
        })
        .to_string();
        let ok_slots_json = json!({
            "input": crate::seal::enc::b64(&planned.input),
            "slots": [
                {"path": "name", "envelope": env_name},
                {"path": ok_path, "envelope": env_deep},
            ],
        })
        .to_string();
        let finished_json = crate::api::seal_op_finish(&ok_op_json, "", &ok_slots_json).unwrap();
        let checked: Value = serde_json::from_str(&crate::api::seal_op_check(&finished_json).unwrap()).unwrap();
        assert_eq!(checked["ok"], json!(true));
        let api_open: Value =
            serde_json::from_str(&crate::api::seal_op_open_plan(&finished_json, "").unwrap()).unwrap();
        assert_eq!(api_open["failures"], json!([]));
        assert_eq!(api_open["slots"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn open_finish_refuses_non_word_feed_operand() {
        // The opened-value check enforces the word type at a classified sealed feed operand,
        // including when a sibling comes back as a locked placeholder.
        let single_sealed = json!({
            "name": envelope(KID, [1; 12], 16),
            "visibility": {"mode": "private"},
            "query_ast": {"op": "text", "value": envelope(KID, [2; 12], 16)},
        });
        let op_single = parts("feed.set", &single_sealed);
        // control: string operand refills cleanly
        let ok = open_finish(
            op_single,
            None,
            &[("name".into(), json!("Therapy")), ("query_ast.value".into(), json!("coping"))],
        )
        .unwrap();
        assert_eq!(ok["query_ast"]["value"], json!("coping"));
        // non-word operand (123) refused by `open_finish`
        assert!(
            open_finish(op_single, None, &[("name".into(), json!("Therapy")), ("query_ast.value".into(), json!(123))],)
                .is_err()
        );

        // `from.name` operand must also be a word
        let from_sealed = json!({
            "name": envelope(KID, [1; 12], 16),
            "visibility": {"mode": "private"},
            "query_ast": {"op": "from", "from": {"type": "name", "name": envelope(KID, [2; 12], 16)}},
        });
        assert!(
            open_finish(
                parts("feed.set", &from_sealed),
                None,
                &[("name".into(), json!("From")), ("query_ast.from.name".into(), json!(123))],
            )
            .is_err()
        );

        // mixed locked sibling (`null` refill) + valid word passes; `null` + non-word (123) fails
        let pair_sealed = json!({
            "name": envelope(KID, [1; 12], 16),
            "visibility": {"mode": "private"},
            "query_ast": {
                "op": "and",
                "args": [
                    {"op": "text", "value": envelope(KID, [2; 12], 16)},
                    {"op": "tag", "value": envelope(KID, [3; 12], 16)},
                ],
            },
        });
        let op_pair = parts("feed.set", &pair_sealed);
        let ok_locked = open_finish(
            op_pair,
            None,
            &[
                ("name".into(), json!("Therapy")),
                ("query_ast.args.0.value".into(), json!("coping")),
                ("query_ast.args.1.value".into(), Value::Null),
            ],
        )
        .unwrap();
        assert_eq!(ok_locked["query_ast"]["args"][0]["value"], json!("coping"));
        assert_eq!(ok_locked["query_ast"]["args"][1]["value"], Value::Null);
        assert!(
            open_finish(
                op_pair,
                None,
                &[
                    ("name".into(), json!("Therapy")),
                    ("query_ast.args.0.value".into(), json!(123)),
                    ("query_ast.args.1.value".into(), Value::Null),
                ],
            )
            .is_err()
        );

        #[cfg(feature = "seal")]
        {
            let key = [0x11; 32];
            let other = [0x99; 32];
            let resolve = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![key];

            // single feed.set sealing 123 and sealing null
            let plain_single = json!({
                "name": "Therapy",
                "visibility": {"mode": "private"},
                "query_ast": {"op": "text", "value": "coping"},
            });
            let planned = plan(parts("feed.set", &plain_single), None).unwrap();
            for bad_bytes in [b"123".as_slice(), b"null".as_slice()] {
                let envs: Vec<(String, Value)> = planned
                    .slots
                    .iter()
                    .enumerate()
                    .map(|(i, slot)| {
                        let plain = if slot.path == "query_ast.value" { bad_bytes } else { &slot.canonical };
                        let env = cipher::seal_k(&key, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                        (slot.path.clone(), env.to_value())
                    })
                    .collect();
                let sealed = finish(parts("feed.set", &plain_single), None, &planned.input, &envs).unwrap();
                assert_eq!(
                    open(parts("feed.set", &sealed), None, resolve).unwrap_err(),
                    vec![("query_ast.value".to_string(), "bad_input")],
                    "plain {:?}",
                    std::str::from_utf8(bad_bytes)
                );
            }

            // mixed feed.set with a locked sibling (`args.1.value` under `other`)
            let plain_pair = json!({
                "name": "Therapy",
                "visibility": {"mode": "private"},
                "query_ast": {
                    "op": "and",
                    "args": [
                        {"op": "text", "value": "coping"},
                        {"op": "tag", "value": "calm"},
                    ],
                },
            });
            let planned = plan(parts("feed.set", &plain_pair), None).unwrap();
            // control: valid string beside locked sibling opens cleanly
            let control_envs: Vec<(String, Value)> = planned
                .slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let k = if slot.path == "query_ast.args.1.value" { &other } else { &key };
                    let env = cipher::seal_k(k, &[i as u8 + 1; 12], &slot.ad, &slot.canonical).unwrap();
                    (slot.path.clone(), env.to_value())
                })
                .collect();
            let control_sealed = finish(parts("feed.set", &plain_pair), None, &planned.input, &control_envs).unwrap();
            let opened = open(parts("feed.set", &control_sealed), None, resolve).unwrap();
            assert_eq!(opened.locked, vec!["query_ast.args.1.value".to_string()]);
            assert_eq!(opened.op["query_ast"]["args"][0]["value"], json!("coping"));
            assert_eq!(opened.op["query_ast"]["args"][1]["value"], Value::Null);

            // 123 or null beside locked sibling fails at `query_ast.args.0.value`
            for bad_bytes in [b"123".as_slice(), b"null".as_slice()] {
                let envs: Vec<(String, Value)> = planned
                    .slots
                    .iter()
                    .enumerate()
                    .map(|(i, slot)| {
                        let k = if slot.path == "query_ast.args.1.value" { &other } else { &key };
                        let plain = if slot.path == "query_ast.args.0.value" { bad_bytes } else { &slot.canonical };
                        let env = cipher::seal_k(k, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                        (slot.path.clone(), env.to_value())
                    })
                    .collect();
                let sealed = finish(parts("feed.set", &plain_pair), None, &planned.input, &envs).unwrap();
                assert_eq!(
                    open(parts("feed.set", &sealed), None, resolve).unwrap_err(),
                    vec![("query_ast.args.0.value".to_string(), "bad_input")],
                    "locked sibling with plain {:?}",
                    std::str::from_utf8(bad_bytes)
                );
            }
        }
    }

    /// Strip `//` and nested `/* ... */` comments from Rust source while respecting strings,
    /// raw strings, byte strings, and char literals so markers inside comments never trigger scans
    /// and braces inside strings never desync item spans.
    fn strip_rust_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0usize;
        while i < bytes.len() {
            // line comment
            if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // nested block comment
            if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                let mut depth = 1usize;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        if bytes[i] == b'\n' {
                            out.push('\n');
                        }
                        i += 1;
                    }
                }
                continue;
            }
            // raw string: r"...", r#"..."#, br"...", br#"..."#
            let raw_prefix = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
                Some(2usize)
            } else if bytes[i] == b'r' {
                Some(1usize)
            } else {
                None
            };
            if let Some(plen) = raw_prefix
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                let mut j = i + plen;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let hashes = j - (i + plen);
                    let start = i;
                    j += 1;
                    while j < bytes.len() {
                        if bytes[j] == b'"'
                            && j + 1 + hashes <= bytes.len()
                            && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                        {
                            j += 1 + hashes;
                            break;
                        }
                        j += 1;
                    }
                    out.push_str(&source[start..j]);
                    i = j;
                    continue;
                }
            }
            // normal or byte string literal
            let str_start = if bytes[i] == b'"' {
                Some(i)
            } else if bytes[i] == b'b'
                && i + 1 < bytes.len()
                && bytes[i + 1] == b'"'
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            {
                Some(i + 1)
            } else {
                None
            };
            if let Some(q) = str_start {
                let mut j = q + 1;
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j = (j + 2).min(bytes.len());
                    } else if bytes[j] == b'"' {
                        j += 1;
                        break;
                    } else {
                        j += 1;
                    }
                }
                out.push_str(&source[i..j]);
                i = j;
                continue;
            }
            // char or byte-char literal (distinguished from lifetime `'a`)
            if bytes[i] == b'\'' {
                let next = i + 1;
                if next < bytes.len() && bytes[next] == b'\\' {
                    let mut j = next + 2;
                    while j < bytes.len() && bytes[j] != b'\'' {
                        j += 1;
                    }
                    if j < bytes.len() {
                        j += 1;
                    }
                    out.push_str(&source[i..j]);
                    i = j;
                    continue;
                }
                if let Some(ch) = source[next..].chars().next() {
                    let after = next + ch.len_utf8();
                    if after < bytes.len() && bytes[after] == b'\'' {
                        out.push_str(&source[i..after + 1]);
                        i = after + 1;
                        continue;
                    }
                }
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// Skip past a string, raw string, or char literal starting at `i` in `text`, returning the
    /// index just after it, or `None` if `i` does not start a literal.
    fn skip_rust_literal(text: &str, i: usize) -> Option<usize> {
        let bytes = text.as_bytes();
        let raw_prefix = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
            Some(2usize)
        } else if bytes[i] == b'r' {
            Some(1usize)
        } else {
            None
        };
        if let Some(plen) = raw_prefix
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let mut j = i + plen;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + plen);
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"'
                        && j + 1 + hashes <= bytes.len()
                        && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                    {
                        return Some(j + 1 + hashes);
                    }
                    j += 1;
                }
                return Some(bytes.len());
            }
        }
        if bytes[i] == b'"' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j] == b'"' {
                    return Some(j + 1);
                } else {
                    j += 1;
                }
            }
            return Some(bytes.len());
        }
        if bytes[i] == b'\'' {
            let next = i + 1;
            if next < bytes.len() && bytes[next] == b'\\' {
                let mut j = next + 2;
                while j < bytes.len() && bytes[j] != b'\'' {
                    j += 1;
                }
                return Some((j + 1).min(bytes.len()));
            }
            if let Some(ch) = text[next..].chars().next() {
                let after = next + ch.len_utf8();
                if after < bytes.len() && bytes[after] == b'\'' {
                    return Some(after + 1);
                }
            }
        }
        None
    }

    /// Whether a `#[cfg(...)]` predicate references `test` as a standalone word.
    fn is_test_cfg(attr: &str) -> bool {
        let bytes = attr.as_bytes();
        for (at, _) in attr.match_indices("test") {
            let before_ok = at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
            let end = at + 4;
            let after_ok = end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
            if before_ok && after_ok {
                return true;
            }
        }
        false
    }

    /// A `.rs` file's production code: line endings normalised, comments stripped, and every
    /// `#[cfg(test)]` / `#[cfg(all(test, ...))]` module, function, or statement removed cleanly.
    fn production_source(source: &str) -> String {
        let no_comments = strip_rust_comments(&source.replace("\r\n", "\n"));
        let bytes = no_comments.as_bytes();
        let mut out = String::with_capacity(no_comments.len());
        let mut i = 0usize;
        while i < bytes.len() {
            if let Some(end) = skip_rust_literal(&no_comments, i) {
                out.push_str(&no_comments[i..end]);
                i = end;
                continue;
            }
            if no_comments[i..].starts_with("#[cfg(") {
                // find closing `]` of the attribute
                let mut j = i + 2;
                let mut bdepth = 1usize;
                while j < bytes.len() && bdepth > 0 {
                    if let Some(end) = skip_rust_literal(&no_comments, j) {
                        j = end;
                        continue;
                    }
                    match bytes[j] {
                        b'[' => bdepth += 1,
                        b']' => bdepth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                let attr = &no_comments[i..j];
                if is_test_cfg(attr) {
                    // skip whitespace and any stacked attributes on the same test item
                    let mut k = j;
                    loop {
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k + 1 < bytes.len() && bytes[k] == b'#' && bytes[k + 1] == b'[' {
                            k += 2;
                            let mut d = 1usize;
                            while k < bytes.len() && d > 0 {
                                if let Some(end) = skip_rust_literal(&no_comments, k) {
                                    k = end;
                                    continue;
                                }
                                match bytes[k] {
                                    b'[' => d += 1,
                                    b']' => d -= 1,
                                    _ => {}
                                }
                                k += 1;
                            }
                        } else {
                            break;
                        }
                    }
                    // scan forward to either `;` (statement/use/decl) or `{ ... }` (mod/fn/block),
                    // ignoring `;` inside `[T; N]` in function signatures
                    let mut item_end = k;
                    let mut sig_depth = 0usize;
                    while item_end < bytes.len() {
                        if let Some(end) = skip_rust_literal(&no_comments, item_end) {
                            item_end = end;
                            continue;
                        }
                        match bytes[item_end] {
                            b'(' | b'[' => sig_depth += 1,
                            b')' | b']' => sig_depth = sig_depth.saturating_sub(1),
                            b';' if sig_depth == 0 => {
                                item_end += 1;
                                break;
                            }
                            b'{' if sig_depth == 0 => {
                                item_end += item_len(&no_comments[item_end..]);
                                break;
                            }
                            _ => {}
                        }
                        item_end += 1;
                    }
                    for b in &bytes[i..item_end] {
                        if *b == b'\n' {
                            out.push('\n');
                        }
                    }
                    i = item_end;
                    continue;
                }
            }
            let ch = no_comments[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// The length of the item starting at `text`, through the brace that closes its first `{`,
    /// ignoring braces inside string or char literals.
    fn item_len(text: &str) -> usize {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut depth = 0usize;
        while i < bytes.len() {
            if let Some(end) = skip_rust_literal(text, i) {
                i = end;
                continue;
            }
            match bytes[i] {
                b'{' => depth += 1,
                b'}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        panic!("an unclosed item");
    }

    /// The length of the call starting at `text`, through the parenthesis that closes its first
    /// `(`, ignoring parentheses inside string or char literals.
    fn item_len_parens(text: &str) -> usize {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut depth = 0usize;
        while i < bytes.len() {
            if let Some(end) = skip_rust_literal(text, i) {
                i = end;
                continue;
            }
            match bytes[i] {
                b'(' => depth += 1,
                b')' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        panic!("an unclosed call");
    }

    /// The span of `fn name` (signature and body) in `text`.
    fn fn_span(text: &str, name: &str) -> std::ops::Range<usize> {
        let start = [format!("fn {name}("), format!("fn {name}<")]
            .iter()
            .filter_map(|sig| text.find(sig.as_str()))
            .min()
            .unwrap_or_else(|| panic!("fn {name} is gone"));
        start..start + item_len(&text[start..])
    }

    /// All `(fn_name, span)` ranges of functions in `text`, in source order.
    fn fn_spans(text: &str) -> Vec<(String, std::ops::Range<usize>)> {
        let bytes = text.as_bytes();
        let mut spans = Vec::new();
        for (at, _) in text.match_indices("fn ") {
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
                continue;
            }
            let rest = &text[at + 3..];
            let name_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            if name_len == 0 {
                continue;
            }
            let after = rest[name_len..].trim_start();
            if !(after.starts_with('(') || after.starts_with('<')) {
                continue;
            }
            // skip trait method signatures ending in `;` before `{`, ignoring `;` inside `[T; N]`
            let mut j = at + 3 + name_len;
            let mut sig_depth = 0usize;
            let mut has_body = false;
            while j < bytes.len() {
                if let Some(end) = skip_rust_literal(text, j) {
                    j = end;
                    continue;
                }
                match bytes[j] {
                    b'(' | b'[' => sig_depth += 1,
                    b')' | b']' => sig_depth = sig_depth.saturating_sub(1),
                    b'{' if sig_depth == 0 => {
                        has_body = true;
                        break;
                    }
                    b';' if sig_depth == 0 => break,
                    _ => {}
                }
                j += 1;
            }
            if has_body {
                let end = at + item_len(&text[at..]);
                spans.push((rest[..name_len].to_string(), at..end));
            }
        }
        spans
    }

    /// The innermost function enclosing byte offset `at` in `spans`, if any.
    fn enclosing_fn(spans: &[(String, std::ops::Range<usize>)], at: usize) -> Option<&str> {
        spans.iter().filter(|(_, r)| r.contains(&at)).min_by_key(|(_, r)| r.len()).map(|(n, _)| n.as_str())
    }

    /// Every standalone `accept(...)` call in `text` (not `fn accept(` or `.accept(`) whose
    /// enclosing `(rel_path, fn_name)` is not in `skip_allowed` and whose call text does not
    /// explicitly pass `Bind::Measure(`.
    fn unmeasured_accept_calls(rel_path: &str, text: &str, skip_allowed: &[(&str, &str)]) -> Vec<String> {
        let bytes = text.as_bytes();
        let spans = fn_spans(text);
        let mut offenders = Vec::new();
        for (at, _) in text.match_indices("accept(") {
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_' || bytes[at - 1] == b'.') {
                continue;
            }
            if text[..at].ends_with("fn ") {
                continue;
            }
            let call = &text[at..at + item_len_parens(&text[at..])];
            let function = enclosing_fn(&spans, at).unwrap_or_default();
            if !skip_allowed.contains(&(rel_path, function)) && !call.contains("Bind::Measure(") {
                offenders.push(format!("{rel_path}::{function}: {call}"));
            }
        }
        offenders
    }

    /// Collect all `.rs` files under `dirs` relative to workspace `root`, sorted by normalised path.
    fn collect_rs_files(root: &std::path::Path, dirs: &[&str]) -> Vec<(String, String)> {
        fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
                .map(|r| r.unwrap().path())
                .collect();
            entries.sort();
            for path in entries {
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    let raw = std::fs::read_to_string(&path).unwrap();
                    out.push((rel, raw));
                }
            }
        }
        let mut out = Vec::new();
        for d in dirs {
            walk(root, &root.join(d), &mut out);
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    #[test]
    fn acceptance_and_limits_are_one_function_each() {
        // laneB E1 fix-r6 item 1, r7 finding 6 (D-443): walk every production `.rs` file across
        // `chorus-core`, `chorus-wasm`, and `chorus-ffi` (stripping `#[cfg(...test...)]` items and
        // comments). Every limit is `limits`'s, every state-to-answer decision is `accept`'s, and
        // every production `accept(` call outside `skip_allowed` explicitly passes `Bind::Measure(`.

        // Self-test: indirect `Bind::Skip` (e.g. via a local variable) is caught because every
        // non-exempt call must explicitly pass `Bind::Measure(`.
        assert!(
            !unmeasured_accept_calls(
                "op.rs",
                "fn sneak() { let b = Bind::Skip; accept(Reader::Writer, op, b, None); }",
                &[],
            )
            .is_empty(),
            "indirect Bind::Skip must be caught"
        );
        assert!(
            unmeasured_accept_calls(
                "op.rs",
                "fn ok() { accept(Reader::Writer, op, Bind::Measure(created), None); }",
                &[],
            )
            .is_empty()
        );
        assert!(
            !production_source(
                "/* OP_DEPTH */ // OP_DEPTH\n#[cfg(test)]\nmod t { const X: usize = OP_DEPTH; }\n#[cfg(test)]\nfn f(_: &[u8; 32]) { let _ = OP_DEPTH; }\n"
            )
            .contains("OP_DEPTH")
        );

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let raw_files =
            collect_rs_files(&root, &["crates/chorus-core/src", "crates/chorus-wasm/src", "crates/chorus-ffi/src"]);
        assert!(raw_files.len() >= 30, "expected >= 30 Rust source files, found {}", raw_files.len());
        // A file its parent declares as `#[cfg(test)] mod x;` is test code, like an inline
        // `#[cfg(test)] mod tests { … }` that `production_source` strips (e.g. `server_auth/tests.rs`).
        let test_only = |rel: &str| -> bool {
            let Some((dir, file)) = rel.rsplit_once('/') else { return false };
            let name = file.trim_end_matches(".rs");
            let decl = format!("#[cfg(test)]\nmod {name};");
            [format!("{dir}.rs"), format!("{dir}/mod.rs")]
                .iter()
                .any(|parent| raw_files.iter().any(|(r, raw)| r == parent && raw.replace("\r\n", "\n").contains(&decl)))
        };
        let prod_files: Vec<(String, String)> = raw_files
            .iter()
            .filter(|(rel, _)| !test_only(rel))
            .map(|(rel, raw)| (rel.clone(), production_source(raw)))
            .collect();
        assert!(
            test_only("crates/chorus-core/src/server_auth/tests.rs") && !test_only("crates/chorus-core/src/seal/op.rs")
        );

        let op_rel = "crates/chorus-core/src/seal/op.rs";
        let op_raw = &raw_files.iter().find(|(r, _)| r == op_rel).expect("op.rs").1;
        let op_text = &prod_files.iter().find(|(r, _)| r == op_rel).expect("op.rs").1;
        assert!(
            prod_files.iter().any(|(r, _)| r == "crates/chorus-wasm/src/lib.rs")
                && prod_files.iter().any(|(r, _)| r == "crates/chorus-ffi/src/lib.rs")
                && prod_files.iter().any(|(r, _)| r == "crates/chorus-core/src/api.rs"),
            "cross-crate walk must cover core, wasm, and ffi"
        );
        // `check_classified` is test-only and must live inside `mod tests`, not production items
        let op_norm = op_raw.replace("\r\n", "\n");
        let op_before_tests = op_norm.split("#[cfg(all(test, feature = \"seal\"))]\nmod tests {").next().unwrap_or("");
        assert!(
            !op_before_tests.contains("fn check_classified("),
            "test-only `check_classified` must live inside `mod tests`"
        );
        // Finding 7: no accidental multi-space line-wrap gap in error reason
        assert!(!op_text.contains("since a writer  "), "collapse stray spaces in Reader::Plain error reason");
        // Merge-prep D-486: no stale `D-260` comments left in `crates/chorus-core/src/seal/`
        for (rel, raw) in &raw_files {
            if rel.starts_with("crates/chorus-core/src/seal/") && rel != op_rel {
                assert!(!raw.contains("D-260"), "{rel} still references D-260 (should be D-486)");
            }
        }
        assert!(!op_before_tests.contains("D-260"), "{op_rel} still references D-260 (should be D-486)");

        let op_span = |name: &str| fn_span(op_text, name);
        let limits = op_span("limits");
        for marker in [
            "MAX_PAYLOAD_BYTES",
            "MAX_PLAN_AD_BYTES",
            "OP_DEPTH",
            "ENVELOPE_DEPTH",
            "OP_WRAPPER_DEPTH",
            "ad_len(",
            "u16::MAX",
            "65_535",
            "65535",
            "serde_json::to_vec(",
        ] {
            let mut stray = Vec::new();
            for (rel, text) in &prod_files {
                let spans = fn_spans(text);
                for (at, _) in text.match_indices(marker) {
                    let line = text[..at].lines().last().unwrap_or_default().to_string() + marker;
                    let trimmed = line.trim_start();
                    let func = enclosing_fn(&spans, at).unwrap_or("");
                    let ok = match (rel.as_str(), marker) {
                        (r, _) if r == op_rel && limits.contains(&at) => true,
                        (r, "MAX_PLAN_AD_BYTES")
                            if r == op_rel && trimmed.starts_with("pub const MAX_PLAN_AD_BYTES") =>
                        {
                            true
                        }
                        (r, "OP_WRAPPER_DEPTH")
                            if r == op_rel
                                && (trimmed.starts_with("pub const OP_WRAPPER_DEPTH")
                                    || trimmed.starts_with("pub const OP_DEPTH")) =>
                        {
                            true
                        }
                        (r, "OP_DEPTH") if r == op_rel && trimmed.starts_with("pub const OP_DEPTH") => true,
                        (r, "ENVELOPE_DEPTH") if r == op_rel && trimmed.starts_with("const ENVELOPE_DEPTH") => true,
                        ("crates/chorus-core/src/api.rs", "OP_WRAPPER_DEPTH" | "OP_DEPTH")
                            if matches!(func, "class_op" | "created_op")
                                || trimmed.starts_with("use crate::seal::op::OP_WRAPPER_DEPTH") =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/op.rs", "MAX_PAYLOAD_BYTES")
                            if func == "validate" || trimmed.starts_with("pub const MAX_PAYLOAD_BYTES") =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/op.rs", "serde_json::to_vec(") if func == "validate" => true,
                        // D-488/D-489's restore-receipt codec (integration, met at the E1 merge): its
                        // strict reader and canonical writer bound a server-authored op's payload by
                        // the same constant `op::validate` does. Not a sealing limit.
                        ("crates/chorus-core/src/server_auth.rs", "MAX_PAYLOAD_BYTES")
                            if matches!(func, "parse_payload" | "write_payload" | "write_value" | "write_count")
                                || trimmed.starts_with("use crate::op::{MAX_PAYLOAD_BYTES") =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/server_auth/json.rs", "MAX_PAYLOAD_BYTES")
                            if func == "op_fields" || trimmed.starts_with("use super::{") =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/front_effective.rs", "serde_json::to_vec(")
                            if func == "fold_events" =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/front_history.rs", "serde_json::to_vec(") if func == "interval_id" => {
                            true
                        }
                        ("crates/chorus-core/src/seal/ad.rs", "ad_len(") if func == "ad" => true,
                        _ => false,
                    };
                    if !ok {
                        stray.push(format!("{rel}::{func}: {trimmed}"));
                    }
                }
            }
            assert!(stray.is_empty(), "the limit `{marker}` is applied outside `limits`: {stray:?}");
        }
        for marker in ["MAX_PAYLOAD_BYTES", "MAX_PLAN_AD_BYTES", "OP_DEPTH", "ENVELOPE_DEPTH", "ad_len("] {
            assert!(op_text[limits.clone()].contains(marker), "`limits` does not apply `{marker}`");
        }

        // Acceptance decision markers across all production files.
        let op_allowed = [
            op_span("accept"),
            op_span("held"),
            limits,
            op_span("plain_envelopes"),
            op_span("envelope_form_problem"),
            op_span("file_key_problem"),
            op_span("plain_value_problem"),
            op_span("value_problem"),
            op_span("payload_limit"),
        ];
        for marker in [
            "held(",
            "Held::",
            "limits(",
            "plain_envelopes(",
            "envelope_form_problem(",
            "is_padded_len(",
            "file_key_problem(",
            "plain_value_problem(",
        ] {
            let mut stray = Vec::new();
            for (rel, text) in &prod_files {
                let bytes = text.as_bytes();
                let spans = fn_spans(text);
                for (at, _) in text.match_indices(marker) {
                    // ignore method calls (`.held(`), identifier suffixes (`cancel_held(`), and
                    // unrelated `fn held(` method definitions (e.g. `Replica::held`)
                    if marker.ends_with('(')
                        && (text[..at].ends_with("fn ")
                            || (at > 0
                                && (bytes[at - 1].is_ascii_alphanumeric()
                                    || bytes[at - 1] == b'_'
                                    || bytes[at - 1] == b'.')))
                    {
                        continue;
                    }
                    let func = enclosing_fn(&spans, at).unwrap_or("");
                    let ok = match (rel.as_str(), marker) {
                        (r, _) if r == op_rel && op_allowed.iter().any(|r| r.contains(&at)) => true,
                        // Bound the borrowed envelope before finish clones it into the accepted payload.
                        (r, "limits(")
                            if r == op_rel
                                && func == "finish"
                                && text[at..].starts_with("limits(Limit::EnvelopeDepth(envelope))") =>
                        {
                            true
                        }
                        ("crates/chorus-core/src/seal/cipher.rs", "held(") if func == "open" => true,
                        ("crates/chorus-core/src/seal/pad.rs", "is_padded_len(") if func == "is_padded_len" => true,
                        ("crates/chorus-core/src/seal/file.rs", "is_padded_len(") if func == "parse" => true,
                        ("crates/chorus-core/src/api.rs", "is_padded_len(")
                        | ("crates/chorus-wasm/src/lib.rs", "is_padded_len(")
                        | ("crates/chorus-ffi/src/lib.rs", "is_padded_len(")
                            if func == "seal_is_padded_len" =>
                        {
                            true
                        }
                        _ => false,
                    };
                    if !ok {
                        let line = text[..at].lines().last().unwrap_or_default().trim_start();
                        stray.push(format!("{rel}::{func}: {line}{marker}"));
                    }
                }
            }
            assert!(stray.is_empty(), "an acceptance decision (`{marker}`) is made outside `accept`: {stray:?}");
        }
        assert!(
            op_text[op_span("accept")].contains("file_key_problem("),
            "`accept` does not apply §3.6's file-key rule"
        );
        for consumer in ["plan_from", "finish", "prepared_open", "open_finish", "check"] {
            assert!(op_text[op_span(consumer)].contains("accept("), "`{consumer}` does not ask `accept`");
        }
        // every production `accept(` call across all crates must explicitly pass `Bind::Measure(`,
        // except the server's keyless `check` which has no coordinates to measure with (r7 finding 6)
        let skip_allowed: &[(&str, &str)] = &[(op_rel, "check")];
        let mut unmeasured = Vec::new();
        for (rel, text) in &prod_files {
            unmeasured.extend(unmeasured_accept_calls(rel, text, skip_allowed));
        }
        assert!(
            unmeasured.is_empty(),
            "a writer exit or reader calls `accept` without `Bind::Measure(`: {unmeasured:?}"
        );
        // both writer entries are `plan_from` with their input reader (fix-r6 item 3)
        for entry in ["plan", "reseal"] {
            assert!(op_text[op_span(entry)].contains("plan_from("), "`{entry}` does not go through `plan_from`");
        }
        // the AD builder asks the same per-value predicate the limits ask
        let ad_text = &prod_files.iter().find(|(r, _)| r == "crates/chorus-core/src/seal/ad.rs").expect("ad.rs").1;
        let ad_fn = fn_span(ad_text, "ad");
        assert!(ad_text[ad_fn].contains("ad_len("), "`ad::ad` builds without asking `ad_len`");
    }
}
