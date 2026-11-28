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
    matches!(path, "file_key" | "avatar_key" | "banner_key")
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

/// The file-key rule of §3.6 as one stable answer for a consumer outside core: why `value` cannot
/// stand at `path` (a file key or a card's own `avatar_key` that is not `b64(F)` for 32 bytes), or
/// `None` when it can. `api::seal_op_value_problem` is its only caller: the page asks core rather
/// than keeping a second copy of the rule (laneB E1 fix-r2 F6, D-443).
pub fn value_problem(path: &str, value: &Value) -> Option<&'static str> {
    file_key_problem(path, value).then_some("bad_input")
}

/// The most associated-data bytes one op's plan may build. A message's every sealed field binds
/// its `attachments` list, so N fields over an M-byte list are N × M bytes of AD; a hostile record
/// with many fields and a long list would make a reader allocate far more than its own size before
/// any tag is checked. The plan is refused `bad_input` past this cap, which is checked from lengths
/// before any AD is built (laneB E1 Astra A2, documented as D-465).
pub const MAX_PLAN_AD_BYTES: usize = 8 * 1024 * 1024;

/// Whether this payload is past the size the server accepts ([`crate::op::MAX_PAYLOAD_BYTES`], the
/// same canonical JSON text `op::validate` measures). The open entry points refuse it as one
/// `bad_input` before classify, resolve or build anything, so a reader's work follows the size of
/// the records the server stores rather than a hostile op's (laneB E1 fix-r2 F3).
fn over_payload_cap(payload: &Value) -> bool {
    serde_json::to_vec(payload).map_or(true, |text| text.len() > crate::op::MAX_PAYLOAD_BYTES)
}

const AD_FRAME: &[u8] = b"chorus-seal/1\0";

/// The exact byte length of [`ad::ad`] for these coordinates and bound values laid end to end as
/// separate slices — the shared ones and the field's own — without joining them, or `None` when it
/// cannot be represented (the same inputs then fail in `ad::ad`). Measuring by reference is what
/// keeps a refused field from costing anything proportional to the shared list (R4).
fn ad_len_of(coordinates: &OwnedCoordinates, parts: &[&[(String, String)]]) -> Option<usize> {
    let mut total = AD_FRAME.len();
    for text in [coordinates.scope.as_str(), coordinates.table, coordinates.row.as_str(), coordinates.path.as_str()] {
        total = total.checked_add(2)?.checked_add(text.len())?;
    }
    total = total.checked_add(2)?; // u16be(m)
    for part in parts {
        for (name, value) in *part {
            total = total.checked_add(2)?.checked_add(name.len())?;
            total = total.checked_add(2)?.checked_add(value.len())?;
        }
    }
    Some(total)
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

/// §3.3's associated data for one field, measured but not built: the coordinates, the field's own
/// bound values and the exact byte length `ad::ad` would produce for them.
struct Binding {
    coordinates: OwnedCoordinates,
    extra: Vec<(String, String)>,
    len: usize,
}

/// Why §3.3 cannot bind one field: the code its reader answers (`bad_input`), and what was missing
/// or refused, for the writer's error text.
struct BindingProblem {
    code: &'static str,
    detail: String,
}

/// One present sealed path of one record, read once: what it holds ([`Held`]) and, for a field
/// whose value will carry an envelope (plaintext the writer seals, or one already there), the
/// binding §3.3 asks for.
struct Field<'a> {
    path: String,
    rule: KeyRule,
    held: Held<'a>,
    binding: Result<Binding, BindingProblem>,
}

/// One record's sealed paths as its reader reads them (§3.1–§3.3), from one classification:
/// the writer's [`plan`] (including a retry over a partly or fully sealed record) and the reader's
/// [`open_plan`] both read this, so neither can accept a record the other refuses (laneB E1
/// fix-r5).
struct Review<'a> {
    fields: Vec<Field<'a>>,
    /// §3.3's shared bound values, computed once, and only when a field binds them.
    common: Result<Vec<(String, String)>, BindingProblem>,
    /// Whether the fields that carry an envelope in the finished record together bind more than
    /// [`MAX_PLAN_AD_BYTES`] (D-465). Measured over every such field — the ones still plaintext
    /// and the ones already sealed — because the reader will bind all of them once the writer is
    /// done (laneB E1 fix-r5 finding 2).
    over_ad: bool,
}

/// Read a record's sealed paths once, with §3.3's binding measured for each. `Err` is a path
/// `classify` produced that the payload cannot resolve — never a skip.
fn review<'a>(
    op: OpParts<'a>,
    classified: &classes::Classified,
    index: &IdIndex,
    created: Option<classes::Created<'_>>,
) -> Result<Review<'a>, String> {
    let presented = present(op.kind, classified, op.payload, index)?;
    let mut fields = Vec::with_capacity(presented.len());
    let mut common: Option<Result<Vec<(String, String)>, BindingProblem>> = None;
    let mut ad_bytes = 0usize;
    let mut over_ad = false;
    for sealed in presented {
        let held = held(sealed.rule, sealed.value);
        // a later version and a value that is no envelope bind nothing: the reader answers those
        // without building an AD, so they never count against the op's budget (§8.3)
        let binds = matches!(held, Held::Plain(_) | Held::Envelope(..));
        let binding = if binds && !over_ad {
            // the shared values once for the whole op, never once per field (A1); the field's own
            // bindings are validated first, and the shared list is measured by reference, so a
            // refused field copies nothing proportional to the list (R4)
            let shared = common.get_or_insert_with(|| {
                classes::bound_common(op.kind, op.account_id, op.payload, created)
                    .map(|(_, bound)| bound)
                    .map_err(|detail| BindingProblem { code: "bad_input", detail })
            });
            let binding = (|| {
                let problem = |detail: String| BindingProblem { code: "bad_input", detail };
                let coordinates = classes::coordinates_classified(op, classified, &sealed.path).map_err(problem)?;
                let extra = classes::bound_extra(op.kind, op.payload, &sealed.path, created).map_err(problem)?;
                let shared = shared
                    .as_ref()
                    .map_err(|problem| BindingProblem { code: problem.code, detail: problem.detail.clone() })?;
                let len = ad_len_of(&coordinates, &[shared, &extra]).ok_or_else(|| problem(String::new()))?;
                Ok(Binding { coordinates, extra, len })
            })();
            // the running total stops at the first field past the cap, so a hostile record is
            // refused from lengths alone before any later field is looked at (A2, D-465)
            if let Ok(binding) = &binding {
                match ad_bytes.checked_add(binding.len) {
                    Some(total) if total <= MAX_PLAN_AD_BYTES => ad_bytes = total,
                    _ => over_ad = true,
                }
            }
            binding
        } else {
            Err(BindingProblem { code: "bad_input", detail: String::new() })
        };
        fields.push(Field { path: sealed.path, rule: sealed.rule, held, binding });
    }
    Ok(Review { fields, common: common.unwrap_or_else(|| Ok(Vec::new())), over_ad })
}

/// The first way a record is not one this build's reader accepts (§3.1–§3.3, §8.3), as
/// `(path, code, reason)`: a value that looks sealed but is not an envelope it reads, an envelope
/// its rule forbids or whose ciphertext is no padded size, a binding §3.3 cannot build, or the op's
/// AD past the cap (an empty path, as §8.3 answers that one). Plaintext is not a problem here:
/// [`plan`] seals it, and a reader answers `must_seal` per field. The writer's plan and finish
/// require `None` of their own input and output, so a record the reader would refuse is never
/// returned as a writer's result (laneB E1 fix-r5).
fn unreadable<'r>(review: &'r Review<'_>) -> Option<(String, &'static str, Option<&'r str>)> {
    if review.over_ad {
        return Some((
            String::new(),
            "bad_input",
            Some("the op's sealed fields bind more than the associated data cap"),
        ));
    }
    for field in &review.fields {
        match &field.held {
            Held::Bad(code) => return Some((field.path.clone(), code, None)),
            // a later version is not this build's to rewrite: an op this build cannot fully read is
            // one it refuses to re-seal, rather than one it alters or hands to `check` to refuse
            // (§3.1; laneB E1 fix-r5 finding 3)
            Held::Newer(_) => {
                return Some((
                    field.path.clone(),
                    "bad_input",
                    Some("the field's envelope is of a later version this build cannot rewrite"),
                ));
            }
            // a plaintext field is the writer's own work, not a value the record's reader refuses
            Held::Plain(_) => {}
            Held::Envelope(..) => {
                if let Err(problem) = &field.binding {
                    let reason = (!problem.detail.is_empty()).then_some(problem.detail.as_str());
                    return Some((field.path.clone(), problem.code, reason));
                }
            }
        }
    }
    None
}

/// [`unreadable`] as the writer's error: `{kind}: {path}: {code}`, with the path omitted for the
/// op-level AD refusal as §8.3 answers it, and the reason in brackets when there is one.
fn unreadable_error(kind: &str, review: &Review<'_>) -> String {
    let Some((path, code, reason)) = unreadable(review) else {
        return format!("{kind}: the record is readable");
    };
    let reason = reason.map_or_else(String::new, |reason| format!(" ({reason})"));
    if path.is_empty() { format!("{kind}: {code}{reason}") } else { format!("{kind}: {path}: {code}{reason}") }
}

/// The containers the op entry points (`api::seal_op_*`) allow around a sealed value, on top of the
/// value's own [`envelope::MAX_DEPTH`]: the op object, the payload object and up to five within the
/// payload (for example around `quote.items.<i>.attachments.<id>.filename`).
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
/// The record is read once, as its reader reads it ([`review`]): a value that is already a
/// well-formed envelope (§3.1) gets no slot, so planning a sealed op is the empty list (a retry
/// does not seal twice) and `finish` leaves it as it stands; a field of a later version makes the
/// record one this build cannot rewrite, so it is refused rather than sealed over or written as
/// content; and anything else the reader would refuse is refused here instead of being sealed
/// around ([`unreadable`]). The AD budget is measured over every field that will carry an
/// envelope — the plaintext ones and those already sealed — so a plan can never hand a caller a
/// record the reader refuses as too expensive (D-465, laneB E1 fix-r5 findings 1–3).
///
/// A sealed path must leave room for its envelope: the op the caller finishes is read again by
/// `finish`, `check` and `open` within [`OP_DEPTH`], so a value whose position (the op object, the
/// payload and every container on its path) plus a `w` envelope would pass that bound is refused
/// here, before anything is sealed, rather than sealed into an op no reader accepts (b3-r3 A2).
pub fn plan(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> Result<Vec<Slot>, String> {
    let classified = classes::classify(op.kind, op.payload)?;
    // one index of the payload's id-addressed arrays for the whole op (F3)
    let index = IdIndex::new(op.payload);
    // a plain value shaped like an envelope is what `check` and `open` refuse (`bad_envelope`,
    // §3.1): refused here, by the same test, before anything is sealed around it (laneB F5, Astra 8)
    if let Some(path) = plain_envelopes(&classified, op.payload, &index).first() {
        return Err(format!("{}: {path}: bad_envelope (a plain value shaped like an envelope)", op.kind));
    }
    let review = review(op, &classified, &index, created)?;
    // the reader's own acceptance of this record: a value it cannot read is never sealed around
    // (laneB E1 Astra A4, fix-r5 findings 1 and 3)
    if unreadable(&review).is_some() {
        return Err(unreadable_error(op.kind, &review));
    }
    let Review { fields, common, .. } = review;
    // only plaintext is planned: a value that is already an envelope has nothing to seal, so a
    // caller re-planning a sealed op gets the empty list and cannot seal an envelope twice (F1)
    let mut slots: Vec<Slot> = Vec::with_capacity(fields.len());
    for field in fields {
        let Held::Plain(value) = field.held else { continue };
        let path = field.path;
        // every field with an envelope has a binding: `unreadable` answered None above
        let Binding { coordinates, extra, .. } =
            field.binding.map_err(|problem| format!("{}: {path}: {} ({})", op.kind, problem.code, problem.detail))?;
        let position = 1 + classified.segments(&path).map_or(0, <[_]>::len);
        if position + ENVELOPE_DEPTH > OP_DEPTH {
            return Err(format!("{}: {path}: bad_input (no room for its envelope within {OP_DEPTH})", op.kind));
        }
        // §3.6: a file key (or a card's avatar key) is `b64(F)` for 32 bytes; a writer that holds
        // another string cannot seal a key any reader would use, so it is refused before encryption.
        // This is the reader's own rule (`open` and `open_finish` call the same function on the
        // opened value), so no slot leaves `plan` that the writer's own reader rejects (fix-r4 F1)
        if file_key_problem(&path, value) {
            return Err(format!("{}: {path}: bad_input (a file key is the base64url of 32 bytes)", op.kind));
        }
        // §3.4: a fraction, an integer outside ±(2^53 - 1) or nesting past the limit has no text
        // every platform reproduces, so it can never be a sealed value: the same check the
        // single-value entry points use refuses it here, before anything is encrypted
        let canonical =
            envelope::canonical_value(value).map_err(|e| format!("{}: {path}: {}", op.kind, e.code()))?.into_bytes();
        let mut bound = copy_common(
            common.as_ref().map_err(|problem| format!("{}: {path}: {} ({})", op.kind, problem.code, problem.detail))?,
        );
        bound.extend(extra);
        let ad = ad::ad(&coordinates.borrow(), &bound).map_err(|e| format!("{}: {path}: {}", op.kind, e.code()))?;
        slots.push(Slot { path, rule: field.rule, coordinates, bound, ad, canonical });
    }
    Ok(slots)
}

/// Put each envelope at its path (a value in §3.1's form) and return the payload. Refuses a slot
/// list that does not name exactly the paths [`plan`] returned for this payload: a sealed value
/// can never be left plain by mistake, and no envelope can be put at a path that is not sealed. A
/// sealed path that already holds an envelope needs no slot ([`held`]), so finishing a sealed op
/// with the empty list gives it back unchanged.
///
/// The finished payload is read once more as the reader reads it ([`held`]): a card carrying a
/// wrap list, a value that looks sealed but is not an envelope, a ciphertext that is no padded
/// size, or a path left plaintext is a writer error, never a returned op (laneB E1 fix-r5
/// finding 1). The AD budget is [`plan`]'s: finishing replaces values only at sealed paths, and
/// §3.3 binds no sealed value, so the whole record's bound data — and its measured length — is the
/// one plan accepted.
pub fn finish(kind: &str, payload: &Value, sealed: &[(String, Value)]) -> Result<Value, String> {
    let classified = classes::classify(kind, payload)?;
    let index = IdIndex::new(payload);
    let presented = present(kind, &classified, payload, &index)?;
    // the paths that still hold plaintext, and their rules, read once with the reader's own states
    let mut want: Vec<&str> = Vec::with_capacity(presented.len());
    let mut rules: std::collections::BTreeMap<&str, KeyRule> = std::collections::BTreeMap::new();
    for field in &presented {
        if matches!(held(field.rule, field.value), Held::Plain(_)) {
            want.push(field.path.as_str());
            rules.insert(field.path.as_str(), field.rule);
        }
    }
    let mut seen: Vec<&str> = Vec::with_capacity(sealed.len());
    for (path, envelope) in sealed {
        seen.push(path);
        // a slot is an envelope this build just sealed: a later version or a malformed value is
        // the caller's error, not a value to put in place
        let env = envelope::Envelope::from_value(envelope).map_err(|e| format!("{kind}: {path}: {}", e.code()))?;
        if let Some(rule) = rules.get(path.as_str())
            && let Some(code) = envelope_form_problem(*rule, &env)
        {
            return Err(format!("{kind}: {path}: {code}"));
        }
        // §3.4: the server refuses a ciphertext that is not a padded size, and the cipher could
        // never unpad it — a slot that is not one is a caller bug, not an op to return
        if !pad::is_padded_len((env.ct.len() - envelope::TAG_LEN) as u64) {
            return Err(format!("{kind}: {path}: bad_size"));
        }
    }
    // one sorted pass names a duplicate, rather than comparing every name with every other (A1)
    seen.sort_unstable();
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is sealed twice", pair[0]));
    }
    let mut expected: Vec<&str> = want.clone();
    expected.sort_unstable();
    if !same_paths(&seen, &expected) {
        // no per-path scan of the other list: a stale list missing one of many paths answers at
        // once, and a same-length list costs one comparison per path (laneB E1 fix-r4 F4)
        return Err(format!("{kind}: slots do not match the sealed paths"));
    }
    let mut out = payload.clone();
    // the clone's own id index, built before the first write (F3; see `open_finish`)
    let out_index = IdIndex::new(&out);
    for (path, envelope) in sealed {
        let segments =
            classified.segments(path).ok_or_else(|| format!("{kind}: the sealed path {path} has no segments"))?;
        if !set(&mut out, segments, envelope.clone(), &out_index) {
            return Err(format!("{kind}: {path} is not in the payload"));
        }
    }
    // the reader's acceptance of the writer's own output: every sealed path holds an envelope it
    // reads (or one of a later version, left as it stands), and no path is left plaintext
    let out_index = IdIndex::new(&out);
    if let Some((path, code)) = finish_held(kind, &classified, &out, &out_index)? {
        return Err(if path.is_empty() { format!("{kind}: {code}") } else { format!("{kind}: {path}: {code}") });
    }
    Ok(out)
}

/// The reader's structural acceptance of a finished payload, without keys: every present sealed
/// path holds an envelope this build reads at its rule and padded, or one of a later version, and
/// none is left plaintext. `None` when the reader would accept it. The paths are the ones
/// `classified` names, so the walk is the same [`present`] one the readers use.
fn finish_held(
    kind: &str,
    classified: &classes::Classified,
    payload: &Value,
    index: &IdIndex,
) -> Result<Option<(String, &'static str)>, String> {
    for field in present(kind, classified, payload, index)? {
        match held(field.rule, field.value) {
            Held::Plain(_) => return Ok(Some((field.path, "must_seal"))),
            Held::Bad(code) => return Ok(Some((field.path, code))),
            // a field of a later version is not this build's to finish (see `unreadable`)
            Held::Newer(_) => return Ok(Some((field.path, "bad_input"))),
            Held::Envelope(..) => {}
        }
    }
    if let Some(path) = plain_envelopes(classified, payload, index).first() {
        return Ok(Some((path.clone(), "bad_envelope")));
    }
    Ok(None)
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
/// whole op, as in [`open`], and so is one whose sealed fields together bind more AD than plan
/// accepts (D-465, §8.3). The states and the bindings are [`review`]'s, the same read [`plan`]
/// makes, so a plan's success is this reader's success (laneB E1 fix-r5).
pub fn open_plan(op: OpParts<'_>, created: Option<classes::Created<'_>>) -> OpenPlan {
    let refused = |()| OpenPlan { slots: Vec::new(), failures: vec![(String::new(), "bad_input")], newer: Vec::new() };
    // F3: the payload cap first, so a hostile op's size never reaches classify or a per-field scan
    if over_payload_cap(op.payload) {
        return refused(());
    }
    let classified = match classes::classify(op.kind, op.payload) {
        Ok(classified) => classified,
        Err(_) => return refused(()),
    };
    let index = IdIndex::new(op.payload);
    // A1: one classification for the whole op, and one set of shared bound values; A2: the AD
    // expansion is measured before it is built and refused past the cap as one bad_input
    let review = match review(op, &classified, &index, created) {
        Ok(review) => review,
        Err(_) => return refused(()),
    };
    if review.over_ad {
        return refused(());
    }
    let Review { fields, common, .. } = review;
    let mut slots = Vec::with_capacity(fields.len());
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    let mut newer: Vec<(String, u64)> = Vec::new();
    for field in fields {
        let path = field.path;
        let (parsed, value) = match field.held {
            Held::Plain(_) => {
                failures.push((path, "must_seal"));
                continue;
            }
            // §3.1: a newer `$s` is "needs a newer Chorus", not a malformed envelope; it is kept
            // apart from the failures so a readable sibling still opens (A10)
            Held::Newer(version) => {
                newer.push((path, version));
                continue;
            }
            Held::Bad(code) => {
                failures.push((path, code));
                continue;
            }
            Held::Envelope(parsed, value) => (parsed, value),
        };
        // the binding was measured over the whole record already; a field it could not bind is one
        // this reader answers `bad_input` for (as plan refuses the record)
        let Ok(Binding { coordinates, extra, .. }) = field.binding else {
            failures.push((path, "bad_input"));
            continue;
        };
        let common = match &common {
            Ok(common) => common,
            Err(_) => {
                failures.push((path, "bad_input"));
                continue;
            }
        };
        // R4: the copy is made only once the budget has accepted this field
        let mut bound = copy_common(common);
        bound.extend(extra);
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
    // §3.1: a plain value must not look sealed; the server refuses such an op as a new write
    for path in plain_envelopes(&classified, op.payload, &index) {
        failures.push((path, "bad_envelope"));
    }
    crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
    crate::sort::by(&mut newer, |a, b| a.0.cmp(&b.0));
    OpenPlan { slots, failures, newer }
}

/// Put each opened value back at its path and return the payload (§8.3). Refuses a slot list that
/// is not exactly the sealed paths of this payload — a missing, extra or duplicate path — a sealed
/// path whose value is no envelope, and a plain value shaped like an envelope (`bad_envelope`,
/// §3.1). Nothing is changed unless the whole list matches.
pub fn open_finish(kind: &str, payload: &Value, opened: &[(String, Value)]) -> Result<Value, String> {
    // F3: the refill boundary applies the same payload cap, before classify or any lookup
    if over_payload_cap(payload) {
        return Err(format!("{kind}: bad_input (the payload is past {} bytes)", crate::op::MAX_PAYLOAD_BYTES));
    }
    let classified = classes::classify(kind, payload).map_err(|_| format!("{kind}: bad_input"))?;
    let index = IdIndex::new(payload);
    let want = present(kind, &classified, payload, &index).map_err(|_| format!("{kind}: bad_input"))?;
    // every sealed path present must still hold an envelope this build reads: an opened value
    // belongs where one was. A later version this build cannot read is not an error, but it is
    // refilled as null only (R7)
    let mut newer: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for sealed in &want {
        match held(sealed.rule, sealed.value) {
            Held::Plain(_) => return Err(format!("{kind}: {}: must_seal", sealed.path)),
            // §3.1: a later `$s` does not fail the record; the value is refilled as null beside the
            // values this build could read (A10), and nothing else may stand in for it (R7)
            Held::Newer(_) => {
                newer.insert(sealed.path.as_str());
            }
            Held::Envelope(..) => {}
            Held::Bad(code) => return Err(format!("{kind}: {}: {code}", sealed.path)),
        }
    }
    if let Some(path) = plain_envelopes(&classified, payload, &index).first() {
        return Err(format!("{kind}: {path}: bad_envelope (a plain value shaped like an envelope)"));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(opened.len());
    for (path, _) in opened {
        seen.push(path);
    }
    seen.sort_unstable();
    if let Some(pair) = seen.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(format!("{kind}: {} is opened twice", pair[0]));
    }
    let mut expected: Vec<&str> = want.iter().map(|p| p.path.as_str()).collect();
    expected.sort_unstable();
    if !same_paths(&seen, &expected) {
        // as `finish`: a length difference answers at once, a same-length one in one pass (F4)
        return Err(format!("{kind}: slots do not match the sealed paths"));
    }
    let mut out = payload.clone();
    // the clone's own id index: a set replaces a leaf, which can give an array a new address, so the
    // index is built over the value that is written (F3)
    let out_index = IdIndex::new(&out);
    for (path, value) in opened {
        // R7: a field whose envelope is a later version has no content this build can vouch for, so
        // its refill is exactly null; anything else is the caller's error, not an opened value
        if !value.is_null() && newer.contains(path.as_str()) {
            return Err(format!("{kind}: {path}: bad_input (a field of a newer version is refilled as null)"));
        }
        // §3.6: the refill is a reader boundary too — a caller cannot hand back a file key that
        // decodes to another length, or a card whose avatar key does (Astra A3). A `null` is not
        // judged: it is the refill of a locked or newer field (§8.3, §3.1), the only legitimate
        // null at a sealed path, and a key the reader never opened has no length to check
        // (laneB E1 fix-r2 F1)
        if !value.is_null() && file_key_problem(path, value) {
            return Err(format!("{kind}: {path}: bad_input (a file key is the base64url of 32 bytes)"));
        }
        let segments =
            classified.segments(path).ok_or_else(|| format!("{kind}: the sealed path {path} has no segments"))?;
        if !set(&mut out, segments, value.clone(), &out_index) {
            return Err(format!("{kind}: {path} is not in the payload"));
        }
    }
    Ok(out)
}

/// Open every sealed value of an op: ask `resolve` for the keys each slot's rule names and open it
/// with the associated data [`plan`] builds (§8.3). A value whose key the device does not hold yet
/// is reported as locked and a later-version field as newer; both leave their path `null` and never
/// hide a sibling that opened. Any other failure — a tag that does not verify, bad padding, bad
/// JSON, a plain value where an envelope belongs — fails the record as a whole, with nothing
/// opened. The classification, the AD and the refill are [`open_plan`]'s and [`open_finish`]'s:
/// this is the cipher loop between them (D-443).
#[cfg(feature = "seal")]
pub fn open(
    op: OpParts<'_>,
    created: Option<classes::Created<'_>>,
    resolve: impl Fn(KeyRule, Option<&'static str>, &[[u8; envelope::KID_LEN]]) -> Vec<[u8; 32]>,
) -> Result<Opened, Vec<(String, &'static str)>> {
    let OpenPlan { slots, mut failures, newer } = open_plan(op, created);
    let mut opened: Vec<(String, Value)> = Vec::with_capacity(slots.len());
    let mut locked: Vec<String> = Vec::new();
    for slot in slots {
        let keys = resolve(slot.rule, slot.field, &slot.kids);
        // the opener's own refusal code (`bad_input`), as `api::seal_open` and the page's and
        // worker's openers answer: one code for "the plaintext is no JSON value" (laneB F8, Neon 7)
        let result = cipher::open(&slot.parsed, cipher::held_in(&keys), &slot.ad)
            .and_then(|plain| envelope::parse_bounded(&plain, envelope::MAX_DEPTH));
        match result {
            Ok(value) if file_key_problem(&slot.path, &value) => failures.push((slot.path, "bad_input")),
            Ok(value) => opened.push((slot.path, value)),
            // §8.3: a key the device does not hold yet leaves that field locked, not the record
            Err(Error::NoKey) => locked.push(slot.path),
            Err(e) => failures.push((slot.path, e.code())),
        }
    }
    if !failures.is_empty() {
        crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
        return Err(failures);
    }
    // the refill needs every sealed path present: locked and newer values stay `null`, and the
    // caller learns which paths they are from the answer
    let newer_paths: Vec<String> = newer.iter().map(|(path, _)| path.clone()).collect();
    let mut refill = opened;
    for path in locked.iter().chain(newer_paths.iter()) {
        refill.push((path.clone(), Value::Null));
    }
    let op = open_finish(op.kind, op.payload, &refill).map_err(|_| vec![(String::new(), "bad_input")])?;
    Ok(Opened { op, locked, newer: newer_paths })
}

/// The server's keyless view of a sealed op (§8.2): every sealed path present holds a well-formed
/// envelope with a Padmé-size ciphertext (`must_seal`, `bad_envelope`, `bad_size`), and no plain
/// path holds an object with `$s` (`bad_envelope`). Every failure as `(path, code)`; empty passes.
pub fn check(kind: &str, payload: &Value) -> Vec<(String, &'static str)> {
    let Ok(classified) = classes::classify(kind, payload) else {
        return vec![(String::new(), "bad_input")];
    };
    check_classified(kind, &classified, payload)
}

/// [`check`] for a payload that is already classified. A sealed path the payload cannot resolve is
/// `bad_input`, never a silent pass. Each path's state is [`held`]'s — the same read the writer and
/// the readers make — with the server's own answers: `must_seal` for a plaintext field,
/// `newer_version` for an envelope of a later version (§8.2 refuses it as a new write), and the
/// parse, form or `bad_size` code otherwise.
fn check_classified(kind: &str, classified: &classes::Classified, payload: &Value) -> Vec<(String, &'static str)> {
    let mut failures: Vec<(String, &'static str)> = Vec::new();
    let index = IdIndex::new(payload);
    for sealed in match present(kind, classified, payload, &index) {
        Ok(p) => p,
        Err(_) => return vec![(String::new(), "bad_input")],
    } {
        match held(sealed.rule, sealed.value) {
            Held::Plain(_) => failures.push((sealed.path, "must_seal")),
            Held::Envelope(..) => {}
            Held::Newer(_) => failures.push((sealed.path, "newer_version")),
            Held::Bad(code) => failures.push((sealed.path, code)),
        }
    }
    for path in plain_envelopes(classified, payload, &index) {
        failures.push((path, "bad_envelope"));
    }
    crate::sort::by(&mut failures, |a, b| a.0.cmp(&b.0));
    failures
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
    }

    pub(crate) fn note_id_visit() {
        ID_VISITS.with(|c| c.set(c.get() + 1));
    }

    // the readers are only read by the seal-gated tests: without the ciphers they would be dead code
    #[cfg(feature = "seal")]
    pub(crate) fn id_visits() -> usize {
        ID_VISITS.with(Cell::get)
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
        assert!(open_finish("message.send", &over, &[]).is_err(), "the refill boundary refuses it too");

        // one well under the cap is still classified, so the cap is not off by a payload
        let under = json!({"channel_id":"ch1","authors":["m1"],
            "text":"x".repeat(crate::op::MAX_PAYLOAD_BYTES - 500),"entities":[]});
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &under), None);
        assert!(planned.failures.iter().all(|(_, code)| *code == "must_seal"), "{:?}", planned.failures);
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

    #[test]
    fn a_locked_or_newer_field_does_not_hide_a_readable_sibling() {
        // §8.3: a missing key leaves the field locked and §3.1: a newer envelope shows so; neither
        // fails the record beside a field that opened (Astra A10)
        let payload = json!({"name":"Kai","display_name":"Kai",
            "field_visibility":{"name":{"mode":"private"}},"visibility":{"mode":"friends"}});
        let record = parts("member.set", "account:acc", Some("mem1"), &payload);
        let slots = plan(record, None).unwrap();
        let sealed = finish("member.set", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("member.set", &payload, &seal_all(&slots)).unwrap();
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
        let mut later = finish("attachment.create", &file, &seal_all(&slots)).unwrap();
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
        let err = finish("card.set", &plain, &[("card".to_string(), w)]).unwrap_err();
        assert!(err.contains("bad_envelope"), "{err}");
        // the retry path as well: planning the record as it stands names no slot (the card parses
        // as an envelope) and finishing it with that empty list used to give the card back
        // unchanged, though `check` and `open_plan` refuse it (laneB E1 fix-r5 finding 1)
        let err = plan(parts("card.set", "account:acc", Some("c1"), &wrapped), None).unwrap_err();
        assert!(err.contains("card") && err.contains("bad_envelope"), "{err}");
        let err = finish("card.set", &wrapped, &[]).unwrap_err();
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
        let sealed = finish("attachment.create", &good, &seal_all(&slots)).unwrap();
        // the refill is a reader boundary too: a caller cannot hand back a short key
        let short_key: Vec<(String, Value)> = slots
            .iter()
            .map(|s| {
                let value = if s.path == "file_key" { json!("Fh3k") } else { good[s.path.as_str()].clone() };
                (s.path.clone(), value)
            })
            .collect();
        let err = open_finish("attachment.create", &sealed, &short_key).unwrap_err();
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
        let finished = finish("message.send", &partly, &seal_all(&slots)).unwrap();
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
        let err = finish("message.send", &payload, &[("entities".to_string(), any_envelope())]).unwrap_err();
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
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        assert_eq!(sealed["cw"], Value::Null);
        assert!(check("message.send", &sealed).is_empty());
    }

    #[test]
    fn finish_refuses_a_slot_list_that_does_not_match() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let mut sealed = seal_all(&slots);
        assert!(finish("message.send", &payload, &sealed).is_ok());
        // missing one, and one that is not a sealed path (same length, so its cost is one pass)
        let short = vec![sealed[0].clone()];
        let err = finish("message.send", &payload, &short).unwrap_err();
        assert!(err.contains("do not match"), "{err}");
        // an envelope at a plain path
        sealed.push(("channel_id".into(), sealed[0].1.clone()));
        let err = finish("message.send", &payload, &sealed).unwrap_err();
        assert!(err.contains("do not match"), "{err}");
        // the same path twice
        let twice = vec![sealed[0].clone(), sealed[0].clone()];
        assert!(finish("message.send", &payload, &twice).unwrap_err().contains("twice"));
        // not an envelope
        let not = vec![(slots[0].path.clone(), json!("plain"))];
        assert!(finish("message.send", &payload, &not).is_err());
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
        assert!(finish("message.send", &payload, &sealed).is_ok());
        // the same count of slots, one of them renamed: same length, so every position is compared
        let mut renamed = sealed.clone();
        renamed[0].0 = "not_a_sealed_path".into();
        tests_counter::reset();
        assert!(finish("message.send", &payload, &renamed).unwrap_err().contains("do not match"));
        let compares = tests_counter::path_compares();
        assert!(compares >= sealed.len(), "one comparison per position, not fewer: {compares}");
        assert!(compares <= 2 * sealed.len(), "{compares} path comparisons for {} paths", sealed.len());
        // a stale list missing one path answers at once: the lengths differ before any comparison
        let mut short = sealed.clone();
        short.pop();
        tests_counter::reset();
        assert!(finish("message.send", &payload, &short).unwrap_err().contains("do not match"));
        assert_eq!(tests_counter::path_compares(), 0, "a length difference needs no comparison");
        // the refill boundary is the same match over the reader's path list
        let sealed_payload = sealed_everywhere(&payload);
        let opened: Vec<(String, Value)> =
            open_plan(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None)
                .slots
                .iter()
                .map(|slot| (slot.path.clone(), Value::Null))
                .collect();
        assert!(open_finish("message.send", &sealed_payload, &opened).is_ok());
        let mut stale = opened.clone();
        stale[0].0 = "not_a_sealed_path".into();
        tests_counter::reset();
        assert!(open_finish("message.send", &sealed_payload, &stale).unwrap_err().contains("do not match"));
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
        let mut sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        sealed["channel_id"] = sealed["text"].clone();
        assert_eq!(check("message.send", &sealed), vec![("channel_id".into(), "bad_envelope")]);
        // a ciphertext that is not a Padmé size (§3.4)
        let mut unpadded = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        let mut ct = super::super::enc::unb64(unpadded["text"]["c"].as_str().unwrap(), "c").unwrap();
        ct.push(0);
        unpadded["text"]["c"] = json!(super::super::enc::b64(&ct));
        assert_eq!(check("message.send", &unpadded), vec![("text".into(), "bad_size")]);
        // a malformed envelope
        let mut bad = finish("message.send", &payload, &seal_all(&slots)).unwrap();
        bad["text"] = json!({"$s":1});
        assert_eq!(check("message.send", &bad), vec![("text".into(), "bad_envelope")]);
    }

    #[test]
    fn open_reports_every_failing_path_and_changes_nothing() {
        let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
        let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("pref.set", &payload, &[(slots[0].path.clone(), env.to_value())]).unwrap();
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
        let sealed = finish("message.edit", &edit, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.edit", &edit, &seal_all(&slots)).unwrap();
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
        assert!(finish("message.send", &aliased, &[]).is_err());
        assert_eq!(check("message.send", &aliased), vec![(String::new(), "bad_input")]);
        let failures = open(parts("message.send", "space:s1", Some("msg1"), &aliased), None, resolve_all).unwrap_err();
        assert_eq!(failures, vec![(String::new(), "bad_input")]);
        // the same alias nested inside a forward snapshot
        let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "forward_of_id":"m0","forward_snapshot":[{"message_id":"m0","authors":[],"occurred_at":1,
            "text":"a","entities":[],"text.x":"secret"}]});
        assert!(plan(parts("message.forward", "space:s1", Some("msg2"), &snapshot), None).is_err());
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
        assert_eq!(plan(parts("channel.create", "space:s1", Some("ch1"), &sealed), None).unwrap(), Vec::new());
        assert_eq!(finish("channel.create", &sealed, &[]).unwrap(), sealed);
        // the normal contract on the same case: the 32-byte key plans, seals, finishes and opens back
        let plain = json!({"avatar_key":super::super::enc::b64(&[0x44; 32]),"avatar_blob":[],"color":[]});
        let slots = plan(parts("channel.create", "space:s1", Some("ch1"), &plain), None).unwrap();
        assert_eq!(slots.len(), 1, "{slots:?}");
        assert_eq!(slots[0].path, "avatar_key");
        let finished = finish("channel.create", &plain, &seal_all(&slots)).unwrap();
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
        assert_eq!(plan(local, None).unwrap(), Vec::new());
        // the same op after ingest stamped the account is still the empty plan
        let stamped = OpParts { account_id: Some("acc"), ..local };
        assert_eq!(plan(stamped, None).unwrap(), Vec::new());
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
        assert_eq!(plan(parts, None).unwrap(), Vec::new());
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
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
                let sealed = finish(kind, &payload, &envelopes).unwrap();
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
        let sealed = finish("message.edit", &edit, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.send", &honest, &seal_all(&slots)).unwrap();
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
        let mut sealed = finish("message.send", &honest, &seal_all(&slots)).unwrap();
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
                        let sealed = finish("message.send", &payload, &seal_all(&slots)).unwrap();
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
        let sealed = finish("message.send", &payload, &envelopes).unwrap();
        assert_eq!(
            open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err(),
            vec![("text".into(), "bad_input")]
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
        let finished = open_finish("member.set", &payload, &nulls).unwrap();
        assert_eq!(finished["name"], Value::Null);
        assert_eq!(finished["display_name"], json!("Kai"));
        // the same list with content where the record said newer is the caller's error
        let filled = vec![("display_name".to_string(), json!("Kai")), ("name".to_string(), json!("cached Kai"))];
        let err = open_finish("member.set", &payload, &filled).unwrap_err();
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
            "message.send",
            &payload,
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
        assert!(open_finish("message.send", &payload, &full()).is_ok());
        // one missing
        let short = vec![("text".to_string(), json!("hi"))];
        assert!(open_finish("message.send", &payload, &short).unwrap_err().contains("do not match"), "{short:?}");
        // one extra
        let mut extra = full();
        extra.push(("channel_id".to_string(), json!("ch1")));
        assert!(open_finish("message.send", &payload, &extra).unwrap_err().contains("do not match"));
        // the same path twice
        let twice = vec![
            ("text".to_string(), json!("hi")),
            ("text".to_string(), json!("again")),
            ("entities".to_string(), json!([])),
        ];
        assert!(open_finish("message.send", &payload, &twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn open_finish_refuses_a_payload_whose_sealed_values_are_not_envelopes() {
        let payload = sealed_message();
        let opened = [("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
        // a plain value where an envelope belongs (§2.1)
        let mut plain = payload.clone();
        plain["text"] = json!("plain");
        assert!(open_finish("message.send", &plain, &opened).unwrap_err().contains("must_seal"));
        // a malformed envelope
        let mut malformed = payload.clone();
        malformed["text"] = json!({"$s": 1});
        assert!(open_finish("message.send", &malformed, &opened).unwrap_err().contains("bad_envelope"));
        // an envelope on a plain path (§3.1)
        let mut spoofed = payload.clone();
        spoofed["channel_id"] = payload["text"].clone();
        assert!(open_finish("message.send", &spoofed, &opened).unwrap_err().contains("bad_envelope"));
        // an op that cannot be classified at all
        let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"x"});
        assert!(open_finish("message.send", &aliased, &[]).is_err());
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
}
