//! D-488 v1 record evidence and canonical bytes. See docs/RESTORE_AUTH.md.
//!
//! The encoder defines the representation of an op to authenticate. Purpose eligibility, authority,
//! key custody and cryptography belong to the callers that will use this format.

use std::borrow::Borrow;
use std::io::{self, Write};
use std::ops::Deref;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::hlc::Hlc;
use crate::id::is_valid_id;
use crate::op::{MAX_PAYLOAD_BYTES, Op};
use crate::time::TimeSource;

pub(crate) mod json;

const KEY_ID_DOMAIN: &[u8] = b"chorus.server_auth.key_id\0";
const DOMAIN: &[u8] = b"chorus.server_auth\0";
const VERSION: u8 = 1;
const MAX_EVIDENCE_JSON_BYTES: usize = 8192;
const MAX_OP_JSON_BYTES: usize = 512 * 1024;
pub(crate) const EVIDENCE_FIELD: &str = "server_auth";
// An escaped field name uses up to six bytes per ASCII character, plus quotes, colon and comma.
const MAX_RECORD_JSON_BYTES: usize = MAX_OP_JSON_BYTES + MAX_EVIDENCE_JSON_BYTES + 6 * EVIDENCE_FIELD.len() + 4;
const MAX_FIELD_BYTES: usize = 4096;
const MAX_PAYLOAD_DEPTH: usize = 64;
const MAX_CANONICAL_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Authored,
    Baseline,
    Purge,
}

impl Purpose {
    fn parse(value: &str) -> Result<Self, FormatError> {
        match value {
            "authored" => Ok(Self::Authored),
            "baseline" => Ok(Self::Baseline),
            "purge" => Ok(Self::Purge),
            _ => Err(FormatError::InvalidPurpose),
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::Authored => 1,
            Self::Baseline => 2,
            Self::Purge => 3,
        }
    }
}

/// The closed set of signing suites for record evidence version 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum SigningSuite {
    #[serde(rename = "ml-dsa-65")]
    MlDsa65,
}

impl SigningSuite {
    fn parse(value: &str) -> Result<Self, FormatError> {
        match value {
            "ml-dsa-65" => Ok(Self::MlDsa65),
            _ => Err(FormatError::UnsupportedSuite),
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::MlDsa65 => 1,
        }
    }

    /// Fingerprint canonical public-key bytes. The signer/verifier checks key validity.
    pub fn key_id(self, public_key: &[u8]) -> Result<String, FormatError> {
        let key_bytes = match self {
            Self::MlDsa65 => 1952,
        };
        if public_key.len() != key_bytes {
            return Err(FormatError::InvalidPublicKeyLength);
        }
        let mut hash = Sha256::new();
        hash.update(KEY_ID_DOMAIN);
        hash.update([self.tag()]);
        hash.update(public_key);
        Ok(format!("{:x}", hash.finalize()))
    }

    fn valid_signature_encoding(self, signature: &str) -> bool {
        match self {
            // 3309 octets are exactly 4412 base64url characters, with no pad bits.
            Self::MlDsa65 => {
                signature.len() == 4412
                    && signature.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }
        }
    }
}

/// The optional top-level server_auth field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EvidenceV1 {
    v: u8,
    pub suite: SigningSuite,
    pub purpose: Purpose,
    key_id: String,
    signature: String,
}

impl EvidenceV1 {
    pub fn new(suite: SigningSuite, purpose: Purpose, key_id: &str, signature: &str) -> Result<Self, FormatError> {
        decode_key_id(key_id)?;
        if !suite.valid_signature_encoding(signature) {
            return Err(FormatError::InvalidSignatureEncoding);
        }
        Ok(Self { v: VERSION, suite, purpose, key_id: key_id.into(), signature: signature.into() })
    }

    pub fn parse(json: &str) -> Result<Self, FormatError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct EvidenceWire {
            v: u8,
            suite: String,
            purpose: String,
            key_id: String,
            signature: String,
        }

        if json.len() > MAX_EVIDENCE_JSON_BYTES {
            return Err(FormatError::Limit("evidence JSON bytes"));
        }
        require_object(json, "evidence")?;
        let evidence: EvidenceWire = serde_json::from_str(json)?;
        if evidence.v != VERSION {
            return Err(FormatError::UnsupportedVersion(evidence.v));
        }
        Self::new(
            SigningSuite::parse(&evidence.suite)?,
            Purpose::parse(&evidence.purpose)?,
            &evidence.key_id,
            &evidence.signature,
        )
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn signature(&self) -> &str {
        &self.signature
    }
}

/// An op record ready for lossless relay. Decode from raw JSON with [`parse_record`].
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Record {
    Unsigned(Op),
    WithEvidence(RecordWithEvidence),
}

impl Record {
    pub fn op(&self) -> &Op {
        match self {
            Self::Unsigned(op) => op,
            Self::WithEvidence(record) => record.op(),
        }
    }

    /// The local sequence is outside the canonical message.
    pub(crate) fn set_local_seq(&mut self, seq: Option<i64>) {
        match self {
            Self::Unsigned(op) => op.seq = seq,
            Self::WithEvidence(record) => record.op.seq = seq,
        }
    }

    /// The receipt, if the record carries one.
    pub fn evidence(&self) -> Option<&EvidenceV1> {
        match self {
            Self::Unsigned(_) => None,
            Self::WithEvidence(record) => Some(record.evidence()),
        }
    }

    /// How `new` differs from this copy under the same id ([`CopyChange`]). Use this, never the
    /// derived `==`, to decide whether a copy changed: that one calls `0.0` and `-0.0` equal.
    pub fn change_to(&self, new: &Record) -> CopyChange {
        if !crate::op::same_copy(self.op(), new.op()) {
            CopyChange::Body
        } else if self.evidence() != new.evidence() {
            CopyChange::Evidence
        } else {
            CopyChange::Same
        }
    }
}

/// How a new copy of a record differs from the one held under its id (D-488 phase 2C). The body
/// and the receipt are told apart because their readers differ: a body change (any envelope field
/// or stamp, or the payload by representation, [`crate::op::same_copy`]) is new content for the
/// projection, its snapshot digest and search; a receipt change alone is saved with the row but
/// shows nothing new, so the projector skips it unless the read rule's answer changed with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyChange {
    /// Byte for byte the same record (by representation).
    Same,
    /// The same body with a different receipt, or one gained or lost.
    Evidence,
    /// Another body under the same id.
    Body,
}

/// Pseudo-device id for server-authored ops (`follow.request`, `*.poll_tally`, D-086). Defined here,
/// outside the feature-gated access reference, so the classifier builds for every target (wasm).
pub const SERVER_DEVICE: &str = "server";

/// The kinds only the server writes (RESTORE_AUTH §3, ACCESS §2.2 G1): protected even when a copy
/// omits the server device marker, and refused from a device (`server_only_kinds_refused_from_devices`
/// asks the server and the access reference about every kind here).
pub const SERVER_ONLY_KINDS: &[&str] =
    &["follow.request", "follow.set_prefs", "message.poll_tally", "post.poll_tally", "remap.unpacked"];

/// Whether `op` claims server authority (RESTORE_AUTH §3): the **server** device, a server-only
/// kind, or an erasure tombstone. The kind and tombstone checks hold without the device marker.
/// The one core classifier of a protected body; it reads the op only, never a receipt.
pub fn claims_server_authority(op: &Op) -> bool {
    op.device_id.as_deref() == Some(SERVER_DEVICE)
        || SERVER_ONLY_KINDS.contains(&op.kind.as_str())
        || crate::op::is_purged(&op.payload)
}

impl From<Op> for Record {
    fn from(op: Op) -> Self {
        Self::Unsigned(op)
    }
}

impl Deref for Record {
    type Target = Op;

    fn deref(&self) -> &Op {
        self.op()
    }
}

impl Borrow<Op> for Record {
    fn borrow(&self) -> &Op {
        self.op()
    }
}

/// A format-checked receipt and the single authoritative body it accompanies. Verification of
/// the receipt and decisions about server authority belong to a separate boundary.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RecordWithEvidence {
    #[serde(flatten)]
    op: Op,
    #[serde(rename = "server_auth")]
    evidence: EvidenceV1,
}

impl RecordWithEvidence {
    pub fn op(&self) -> &Op {
        &self.op
    }

    pub fn evidence(&self) -> &EvidenceV1 {
        &self.evidence
    }

    /// A test record: any body beside a format-checked receipt. Nothing here verifies it.
    #[cfg(test)]
    pub(crate) fn for_test(op: Op, evidence: EvidenceV1) -> Self {
        Self { op, evidence }
    }
}

/// A test record carrying the authored fixture's receipt, with the signature's first character
/// changed when `refreshed` (a receipt refresh of the same body).
#[cfg(test)]
pub(crate) fn test_record(op: Op, refreshed: bool) -> Record {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("../../../fixtures/server_auth/bytes/v1.json")).expect("fixture");
    let mut evidence = fixtures[0]["server_auth"].clone();
    if refreshed {
        let signature = evidence["signature"].as_str().expect("signature");
        let first = if signature.starts_with('B') { "C" } else { "B" };
        evidence["signature"] = format!("{first}{}", &signature[1..]).into();
    }
    let evidence = EvidenceV1::parse(&evidence.to_string()).expect("fixture receipt");
    Record::WithEvidence(RecordWithEvidence::for_test(op, evidence))
}

/// Decode a combined record, preserving the caller's legacy decoder for proof-free input.
/// A top-level receipt, including an explicit null, selects strict decoding. The legacy decoder
/// gets the original JSON text only when the receipt is absent.
pub fn parse_record<'a>(
    json: &'a str,
    decode_unsigned: impl FnOnce(&'a str) -> Result<Op, serde_json::Error>,
) -> Result<Record, FormatError> {
    if !json::has_evidence(json)? {
        return Ok(Record::Unsigned(decode_unsigned(json)?));
    }
    if json.len() > MAX_RECORD_JSON_BYTES {
        return Err(FormatError::Limit("record JSON bytes"));
    }
    let raw = json::op_fields(json, true)?;
    let op = final_op(raw.fields, raw.payload)?;
    let evidence = raw.evidence.ok_or(FormatError::MissingEvidence)?;
    Ok(Record::WithEvidence(RecordWithEvidence { op, evidence }))
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("invalid record-auth JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("record-auth {0} must be a JSON object")]
    ObjectRequired(&'static str),
    #[error("unsupported record-auth version {0}")]
    UnsupportedVersion(u8),
    #[error("unsupported record-auth signing suite")]
    UnsupportedSuite,
    #[error("invalid record-auth purpose")]
    InvalidPurpose,
    #[error("invalid record-auth public key length")]
    InvalidPublicKeyLength,
    #[error("invalid record-auth signature encoding")]
    InvalidSignatureEncoding,
    #[error("invalid record-auth key ID")]
    InvalidKeyId,
    #[error("invalid record-auth installation ID")]
    InvalidInstanceId,
    #[error("missing final op stamp: {0}")]
    MissingStamp(&'static str),
    #[error("missing record-auth payload")]
    MissingPayload,
    #[error("missing record-auth evidence")]
    MissingEvidence,
    #[error("invalid final op HLC")]
    InvalidHlc,
    #[error("invalid final op time source")]
    InvalidTimeSource,
    #[error("record-auth limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid strict record-auth JSON near byte {0}")]
    JsonSyntax(usize),
    #[error("duplicate key in strict record-auth JSON")]
    DuplicateKey,
    #[error("record-auth payload must be a JSON object or null")]
    PayloadShape,
    #[error("record-auth payload integer is outside the i64/u64 domain")]
    IntegerOutOfRange,
    #[error("record-auth payload float overflows binary64 or rounds a nonzero value to zero")]
    FloatOutOfRange,
}

/// Strict JSON input for a final op body, after separating the optional evidence. The compatibility
/// defaults on Op serve old unsigned input. They cannot supply missing signed fields.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinalOpJson {
    id: String,
    kind: String,
    v: u32,
    scope: String,
    entity_id: Option<String>,
    hlc: Hlc,
    device_at: i64,
    tz_offset_min: i32,
    mono: Option<i64>,
    boot_id: Option<String>,
    time_source: String,
    seen_seq: i64,
    member_id: Option<String>,
    seq: Option<i64>,
    account_id: String,
    device_id: String,
    occurred_at: i64,
    received_at: i64,
}

/// Decode final op JSON without the top-level receipt. Keep raw JSON until this boundary and use
/// the resulting payload for both verification and projection.
pub fn parse_final_op(json: &str) -> Result<Op, FormatError> {
    if json.len() > MAX_OP_JSON_BYTES {
        return Err(FormatError::Limit("op JSON bytes"));
    }
    require_object(json, "op body")?;
    let raw = json::op_fields(json, false)?;
    final_op(raw.fields, raw.payload)
}

fn final_op(fields: serde_json::Map<String, Value>, payload: Value) -> Result<Op, FormatError> {
    let raw: FinalOpJson = serde_json::from_value(Value::Object(fields))?;
    let op = Op {
        id: raw.id,
        kind: raw.kind,
        v: raw.v,
        scope: raw.scope,
        entity_id: raw.entity_id,
        hlc: raw.hlc,
        device_at: raw.device_at,
        tz_offset_min: raw.tz_offset_min,
        mono: raw.mono,
        boot_id: raw.boot_id,
        time_source: parse_time_source(&raw.time_source)?,
        seen_seq: raw.seen_seq,
        member_id: raw.member_id,
        payload,
        seq: raw.seq,
        account_id: Some(raw.account_id),
        device_id: Some(raw.device_id),
        occurred_at: Some(raw.occurred_at),
        received_at: Some(raw.received_at),
        unit: Vec::new(),
    };
    write_op(&mut Vec::new(), &op)?;
    Ok(op)
}

fn require_object(json: &str, what: &'static str) -> Result<(), FormatError> {
    // Serde's struct deserializer also accepts positional arrays.
    if json.trim_start().starts_with('{') { Ok(()) } else { Err(FormatError::ObjectRequired(what)) }
}

/// Decode the two textual stamp columns of a raw SQLite row without the unsigned loader's
/// fallback values.
pub fn parse_stored_clock(hlc: &str, time_source: &str) -> Result<(Hlc, TimeSource), FormatError> {
    let hlc = hlc.parse().map_err(|_| FormatError::InvalidHlc)?;
    Ok((hlc, parse_time_source(time_source)?))
}

fn parse_time_source(time_source: &str) -> Result<TimeSource, FormatError> {
    match time_source {
        "auto" => Ok(TimeSource::Auto),
        "user" => Ok(TimeSource::User),
        _ => Err(FormatError::InvalidTimeSource),
    }
}

/// Strict payload parser for original JSON text from either SQLite or the relay.
pub fn parse_payload(json: &str) -> Result<Value, FormatError> {
    if json.len() > MAX_PAYLOAD_BYTES {
        return Err(FormatError::Limit("payload JSON bytes"));
    }
    let payload = json::payload(json)?;
    write_payload(&mut Vec::new(), &payload)?;
    Ok(payload)
}

fn decode_key_id(s: &str) -> Result<[u8; 32], FormatError> {
    let mut key = [0; 32];
    if s.len() != 2 * key.len() {
        return Err(FormatError::InvalidKeyId);
    }
    let nibble = |b| match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        _ => Err(FormatError::InvalidKeyId),
    };
    let (pairs, _) = s.as_bytes().as_chunks::<2>();
    for (out, chars) in key.iter_mut().zip(pairs) {
        *out = (nibble(chars[0])? << 4) | nibble(chars[1])?;
    }
    Ok(key)
}

fn signed_author<'a>(s: Option<&'a str>, field: &'static str) -> Result<&'a str, FormatError> {
    s.filter(|value| !value.is_empty()).ok_or(FormatError::MissingStamp(field))
}

/// Encode a locally finalized op or the result of strict decoding. Never use the forgiving
/// unsigned wire/row decoder for a record carrying evidence. The proof and local seq are excluded.
pub fn canonical_bytes(
    op: &Op,
    instance_id: &str,
    suite: SigningSuite,
    purpose: Purpose,
    key_id: &str,
) -> Result<Vec<u8>, FormatError> {
    if !is_valid_id(instance_id) {
        return Err(FormatError::InvalidInstanceId);
    }
    let key_id = decode_key_id(key_id)?;
    let mut out = Vec::new();
    out.extend_from_slice(DOMAIN);
    out.extend([VERSION, suite.tag(), purpose.tag()]);
    write_text(&mut out, instance_id, MAX_FIELD_BYTES)?;
    out.extend(key_id);
    write_op(&mut out, op)?;
    Ok(out)
}

fn write_op(out: &mut Vec<u8>, op: &Op) -> Result<(), FormatError> {
    let account_id = signed_author(op.account_id.as_deref(), "account_id")?;
    let device_id = signed_author(op.device_id.as_deref(), "device_id")?;
    let occurred_at = op.occurred_at.ok_or(FormatError::MissingStamp("occurred_at"))?;
    let received_at = op.received_at.ok_or(FormatError::MissingStamp("received_at"))?;
    if op.hlc.pt >= 1 << 48 {
        return Err(FormatError::InvalidHlc);
    }
    write_text(out, &op.id, MAX_FIELD_BYTES)?;
    write_text(out, &op.kind, MAX_FIELD_BYTES)?;
    out.extend(op.v.to_be_bytes());
    write_text(out, &op.scope, MAX_FIELD_BYTES)?;
    write_optional_text(out, op.entity_id.as_deref())?;
    write_text(out, &op.hlc.to_string(), MAX_FIELD_BYTES)?;
    out.extend(op.device_at.to_be_bytes());
    out.extend(op.tz_offset_min.to_be_bytes());
    match op.mono {
        None => out.push(0),
        Some(mono) => {
            out.push(1);
            out.extend(mono.to_be_bytes());
        }
    }
    write_optional_text(out, op.boot_id.as_deref())?;
    out.push(match op.time_source {
        TimeSource::Auto => 0,
        TimeSource::User => 1,
    });
    out.extend(op.seen_seq.to_be_bytes());
    write_optional_text(out, op.member_id.as_deref())?;

    write_payload(out, &op.payload)?;

    write_text(out, account_id, MAX_FIELD_BYTES)?;
    write_text(out, device_id, MAX_FIELD_BYTES)?;
    out.extend(occurred_at.to_be_bytes());
    out.extend(received_at.to_be_bytes());
    Ok(())
}

fn write_payload(out: &mut Vec<u8>, payload: &Value) -> Result<(), FormatError> {
    if !(payload.is_object() || payload.is_null()) {
        return Err(FormatError::PayloadShape);
    }
    let start = out.len();
    write_value(out, payload, 0, start)?;

    // Bound compact JSON without allocating a second copy. The depth check above precedes
    // serde's recursive serializer.
    let mut size = CompactSize { remaining: MAX_PAYLOAD_BYTES, exceeded: false };
    let compact = serde_json::to_writer(&mut size, payload);
    if size.exceeded {
        return Err(FormatError::Limit("compact payload JSON bytes"));
    }
    compact?;
    Ok(())
}

struct CompactSize {
    remaining: usize,
    exceeded: bool,
}

impl Write for CompactSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(remaining) = self.remaining.checked_sub(bytes.len()) else {
            self.exceeded = true;
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        };
        self.remaining = remaining;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn check_depth(depth: usize) -> Result<(), FormatError> {
    if depth > MAX_PAYLOAD_DEPTH { Err(FormatError::Limit("payload depth")) } else { Ok(()) }
}

fn write_text(out: &mut Vec<u8>, text: &str, max: usize) -> Result<(), FormatError> {
    if text.len() > max {
        return Err(FormatError::Limit("string bytes"));
    }
    out.extend((text.len() as u32).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

fn write_optional_text(out: &mut Vec<u8>, text: Option<&str>) -> Result<(), FormatError> {
    match text {
        None => out.push(0),
        Some(text) => {
            out.push(1);
            write_text(out, text, MAX_FIELD_BYTES)?;
        }
    }
    Ok(())
}

fn write_value(out: &mut Vec<u8>, value: &Value, depth: usize, start: usize) -> Result<(), FormatError> {
    check_depth(depth)?;
    let prefix = match value {
        Value::Null | Value::Bool(_) => 1,
        Value::Number(n) if n.is_f64() => 9,
        Value::Number(_) => 10,
        Value::String(text) => 5 + text.len(),
        Value::Array(_) | Value::Object(_) => 5,
    };
    check_payload_space(out.len() - start, prefix)?;
    match value {
        Value::Null => out.push(0),
        Value::Bool(false) => out.push(1),
        Value::Bool(true) => out.push(2),
        Value::Number(num) => {
            if let Some(unsigned) = num.as_u64() {
                out.extend([3, 0]);
                out.extend(unsigned.to_be_bytes());
            } else if let Some(signed) = num.as_i64() {
                out.extend([3, 1]);
                out.extend(signed.unsigned_abs().to_be_bytes());
            } else {
                let float = num.as_f64().filter(|n| n.is_finite()).ok_or(FormatError::FloatOutOfRange)?;
                out.push(4);
                out.extend(float.to_bits().to_be_bytes());
            }
        }
        Value::String(text) => {
            out.push(5);
            write_text(out, text, MAX_PAYLOAD_BYTES)?;
        }
        Value::Array(values) => {
            out.push(6);
            write_count(out, values.len())?;
            for value in values {
                write_value(out, value, depth + 1, start)?;
            }
        }
        Value::Object(fields) => {
            out.push(7);
            write_count(out, fields.len())?;
            // UTF-8 byte order is stable even with serde_json's preserve_order feature.
            let mut ordered: Vec<_> = fields.iter().collect();
            crate::sort::by(&mut ordered, |a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            for (key, value) in ordered {
                check_payload_space(out.len() - start, 4 + key.len())?;
                write_text(out, key, MAX_PAYLOAD_BYTES)?;
                write_value(out, value, depth + 1, start)?;
            }
        }
    }
    Ok(())
}

fn check_payload_space(used: usize, next: usize) -> Result<(), FormatError> {
    if next > MAX_CANONICAL_PAYLOAD_BYTES - used {
        return Err(FormatError::Limit("canonical payload bytes"));
    }
    Ok(())
}

fn write_count(out: &mut Vec<u8>, count: usize) -> Result<(), FormatError> {
    if count > MAX_PAYLOAD_BYTES {
        return Err(FormatError::Limit("payload entry count"));
    }
    out.extend((count as u32).to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests;
