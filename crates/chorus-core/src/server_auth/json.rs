//! Lexeme-preserving JSON reader for authenticated records. Other op readers use their existing
//! serde_json decoder and feature set.

use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Map, Number, Value};

use super::{EVIDENCE_FIELD, EvidenceV1, FormatError, MAX_OP_JSON_BYTES, MAX_PAYLOAD_BYTES, check_depth};

pub(super) fn payload(json: &str) -> Result<Value, FormatError> {
    let mut input = Input::new(json);
    let value = input.value(0)?;
    input.finish()?;
    Ok(value)
}

/// Probe only for a decoded top-level key. Skipping values avoids feature-dependent Value
/// semantics and strict numeric or duplicate-key checks on unsigned input.
pub(super) fn has_evidence(json: &str) -> Result<bool, FormatError> {
    let mut input = Input::new(json);
    if !input.take(b'{') || input.take(b'}') {
        return Ok(false);
    }
    loop {
        let (key, _) = input.token::<String>()?;
        if key == EVIDENCE_FIELD {
            return Ok(true);
        }
        input.expect(b':')?;
        input.token::<IgnoredAny>()?;
        if input.take(b'}') {
            return Ok(false);
        }
        input.expect(b',')?;
    }
}

pub(super) struct OpFields {
    pub fields: Map<String, Value>,
    pub payload: Value,
    pub evidence: Option<EvidenceV1>,
}

pub(super) fn op_fields(json: &str, read_evidence: bool) -> Result<OpFields, FormatError> {
    let mut input = Input::new(json);
    let mut evidence = None;
    let mut receipt_bytes = 0;
    let mut fields = input.object(|input, key, key_text| match key {
        EVIDENCE_FIELD if read_evidence => {
            let (_, text) = input.token::<IgnoredAny>()?;
            evidence = Some(EvidenceV1::parse(text)?);
            receipt_bytes = key_text.len() + 1 + text.len();
            Ok(Value::Null) // Retain the key for the usual duplicate check.
        }
        "payload" => {
            let before = input.rest.len();
            let payload = input.value(0)?;
            if before - input.rest.len() > MAX_PAYLOAD_BYTES {
                return Err(FormatError::Limit("payload JSON bytes"));
            }
            Ok(payload)
        }
        _ => input.scalar(),
    })?;
    input.finish()?;
    if evidence.is_some() {
        fields.remove(EVIDENCE_FIELD);
        // Exclude the receipt tokens and their comma, and charge surrounding whitespace to the body.
        let body_bytes = json.len() - receipt_bytes - usize::from(!fields.is_empty());
        if body_bytes > MAX_OP_JSON_BYTES {
            return Err(FormatError::Limit("op JSON bytes"));
        }
    }
    let payload = fields.remove("payload").ok_or(FormatError::MissingPayload)?;
    Ok(OpFields { fields, payload, evidence })
}

struct Input<'a> {
    rest: &'a str,
    original_len: usize,
}

impl<'a> Input<'a> {
    fn new(json: &'a str) -> Self {
        Self { rest: json, original_len: json.len() }
    }

    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\r', '\n', '\t']);
    }

    fn first(&self) -> Option<u8> {
        self.rest.as_bytes().first().copied()
    }

    fn syntax(&self) -> FormatError {
        FormatError::JsonSyntax(self.original_len - self.rest.len())
    }

    fn take(&mut self, expected: u8) -> bool {
        self.space();
        if self.first() == Some(expected) {
            self.rest = &self.rest[1..];
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), FormatError> {
        if self.take(expected) { Ok(()) } else { Err(self.syntax()) }
    }

    fn finish(&mut self) -> Result<(), FormatError> {
        self.space();
        if self.rest.is_empty() { Ok(()) } else { Err(self.syntax()) }
    }

    // Let serde_json validate primitive tokens and string escapes. The ignored-number path
    // checks syntax without converting the number. Keep the exact consumed slice for decoding.
    fn token<T: DeserializeOwned>(&mut self) -> Result<(T, &'a str), FormatError> {
        self.space();
        let mut tokens = serde_json::Deserializer::from_str(self.rest).into_iter::<T>();
        let value = tokens.next().transpose()?.ok_or_else(|| self.syntax())?;
        let (text, rest) = self.rest.split_at(tokens.byte_offset());
        self.rest = rest;
        Ok((value, text))
    }

    fn scalar(&mut self) -> Result<Value, FormatError> {
        self.space();
        match self.first() {
            Some(b'"') => Ok(Value::String(self.token::<String>()?.0)),
            Some(b'n' | b'f' | b't') => {
                let (_, text) = self.token::<IgnoredAny>()?;
                match text {
                    "null" => Ok(Value::Null),
                    "false" => Ok(Value::Bool(false)),
                    "true" => Ok(Value::Bool(true)),
                    _ => Err(self.syntax()),
                }
            }
            Some(b'-' | b'0'..=b'9') => {
                let (_, text) = self.token::<IgnoredAny>()?;
                Ok(Value::Number(decode_number(text)?))
            }
            _ => Err(self.syntax()),
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, FormatError> {
        check_depth(depth)?;
        self.space();
        match self.first() {
            Some(b'{') => self.object(|input, _, _| input.value(depth + 1)).map(Value::Object),
            Some(b'[') => self.array(depth + 1).map(Value::Array),
            _ => self.scalar(),
        }
    }

    fn object(
        &mut self,
        mut field: impl FnMut(&mut Self, &str, &str) -> Result<Value, FormatError>,
    ) -> Result<Map<String, Value>, FormatError> {
        self.expect(b'{')?;
        let mut fields = Map::new();
        if self.take(b'}') {
            return Ok(fields);
        }
        loop {
            let (key, key_text) = self.token::<String>()?;
            if fields.contains_key(&key) {
                return Err(FormatError::DuplicateKey);
            }
            self.expect(b':')?;
            self.space();
            let value = field(self, &key, key_text)?;
            fields.insert(key, value);
            if self.take(b'}') {
                return Ok(fields);
            }
            self.expect(b',')?;
        }
    }

    fn array(&mut self, value_depth: usize) -> Result<Vec<Value>, FormatError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        if self.take(b']') {
            return Ok(items);
        }
        loop {
            items.push(self.value(value_depth)?);
            if self.take(b']') {
                return Ok(items);
            }
            self.expect(b',')?;
        }
    }
}

fn decode_number(json: &str) -> Result<Number, FormatError> {
    // The existing reader treats the integral spelling -0 as negative floating zero.
    if json == "-0" || json.contains(['.', 'e', 'E']) {
        let num: f64 = json.parse().map_err(|_| FormatError::FloatOutOfRange)?;
        if num == 0.0 {
            let mantissa = json.split(['e', 'E']).next().unwrap_or(json);
            if mantissa.bytes().any(|b| matches!(b, b'1'..=b'9')) {
                return Err(FormatError::FloatOutOfRange);
            }
        }
        return Number::from_f64(num).ok_or(FormatError::FloatOutOfRange);
    }
    if json.starts_with('-') {
        json.parse::<i64>().map(Number::from).map_err(|_| FormatError::IntegerOutOfRange)
    } else {
        json.parse::<u64>().map(Number::from).map_err(|_| FormatError::IntegerOutOfRange)
    }
}
