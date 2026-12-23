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
    crate::sort::ord(&mut seen);
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is sealed twice", pair[0]));
    }
    crate::sort::ord(&mut want);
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
    let newer: crate::map::Set<&str> = verdict.newer.iter().map(|(path, _)| path.as_str()).collect();
    let mut seen: Vec<&str> = Vec::with_capacity(opened.len());
    for (path, _) in opened {
        seen.push(path);
    }
    crate::sort::ord(&mut seen);
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is opened twice", pair[0]));
    }
    let mut expected: Vec<&str> =
        verdict.fields.iter().map(|field| field.path.as_str()).chain(newer.iter().copied()).collect();
    crate::sort::ord(&mut expected);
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
    arrays: crate::map::Map<usize, crate::map::Map<String, usize>>,
}

impl IdIndex {
    /// Every array of `root` that has an `id`-bearing element, in one pass over the payload and
    /// with no recursion, so a deeply nested value cannot overflow the stack.
    fn new(root: &Value) -> Self {
        let mut arrays = crate::map::Map::new();
        let mut stack: Vec<(&Value, usize)> = vec![(root, 0)];
        while let Some((value, depth)) = stack.pop() {
            match value {
                Value::Array(items) => {
                    let mut by_id = crate::map::Map::new();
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
mod tests;

/// The keyless half of opening an op (§8.3): [`open_plan`] names every sealed path with the AD and
/// envelope to open, and [`open_finish`] puts the opened values back. No cipher is involved, so
/// these run in core's default build (the web's opener is WebCrypto's) and `open` is only the loop
/// between them.
#[cfg(test)]
mod open_tests;
