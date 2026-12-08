//! One error type for track E's layouts and ciphers (`seal` and `keys`).
//!
//! Each variant has a stable [`Error::code`] that the api layer reports, so the vectors in
//! `fixtures/crypto/` can say which refusal they expect and every binding can match on it.

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An `lp` input over 65 535 bytes, an `ls` list over 65 535 entries, an `lp32` input over
    /// 4 GiB (ENCRYPTION.md §4.9: core never truncates).
    #[error("{0} is too long to encode")]
    TooLong(&'static str),
    #[error("{0} is not base64url without padding")]
    BadBase64(&'static str),
    #[error("{what} has the wrong length: {got} bytes")]
    BadLength { what: &'static str, got: usize },
    /// Malformed input that has no more specific variant.
    #[error("{0}")]
    BadInput(String),
    /// Not an envelope of a version this build knows the layout of.
    #[error("{0}")]
    BadEnvelope(String),
    /// `$s` names a version this build doesn't know: the field needs a newer Chorus (§3.1).
    #[error("envelope version {0} needs a newer Chorus")]
    NewerVersion(u64),
    /// Padding is not `0x80` followed by `0x00` bytes (§3.4).
    #[error("bad padding")]
    BadPadding,
    /// A length that is not a Padmé size, or a blob whose length can't be one (§3.4, §3.6).
    #[error("{0} is not a padded size")]
    BadSize(&'static str),
    /// A recovery code whose check bytes don't match (§4.9): "That code has a typo".
    #[error("That code has a typo")]
    Typo,
    /// Text that is not Crockford base32 of the right length.
    #[error("not a valid code")]
    BadCode,
    /// The reader holds none of the keys an envelope names.
    #[error("no key held for this envelope")]
    NoKey,
    /// Authentication failed: wrong key, wrong associated data, a changed byte.
    #[error("could not open: wrong key, wrong associated data or changed bytes")]
    OpenFailed,
    /// A sealed path holds a plain value: inside a sealed scope every listed path is always an
    /// envelope (ENCRYPTION.md §2.1, §8.2).
    #[error("a sealed field is not an envelope")]
    MustSeal,
    /// A key that is not valid for its use (a private key not on P-256, a zero key, …).
    #[error("invalid key: {0}")]
    BadKey(&'static str),
    /// An encoded P-256 point that is not on the curve, or not in uncompressed form.
    #[error("invalid point")]
    BadPoint,
    /// 32 random bytes that are zero or not below the curve order: draw again (§4.9).
    #[error("ephemeral scalar is zero or not below the curve order: draw again")]
    Redraw,
    #[error("signature does not verify")]
    BadSignature,
    /// A file blob with chunks missing, reordered, or a wrong last flag (§3.6).
    #[error("file is truncated or its chunks are out of order")]
    BadFile,
    #[error("not a Chorus file blob")]
    BadHeader,
    /// Fewer Shamir shares than the threshold.
    #[error("not enough shares")]
    NotEnough,
    /// No subset of the shares gave the right secret.
    #[error("no subset of the shares gives the secret")]
    NoSubset,
    #[error("unknown label {0:?}")]
    UnknownLabel(String),
    #[error("unknown purpose {0:?}")]
    UnknownPurpose(String),
    /// An algorithm field naming a value this build does not accept (D-504, ENCRYPTION §4.9
    /// "Algorithm names"): anything but `p256` today, compared as bytes.
    #[error("unsupported algorithm")]
    UnsupportedAlg,
}

impl Error {
    /// Stable machine name, reported by `api` and matched by the vectors.
    pub fn code(&self) -> &'static str {
        match self {
            Error::TooLong(_) => "too_long",
            Error::BadBase64(_) => "bad_base64",
            Error::BadLength { .. } => "bad_length",
            Error::BadInput(_) => "bad_input",
            Error::BadEnvelope(_) => "bad_envelope",
            Error::NewerVersion(_) => "newer_version",
            Error::BadPadding => "bad_padding",
            Error::BadSize(_) => "bad_size",
            Error::Typo => "typo",
            Error::BadCode => "bad_code",
            Error::NoKey => "no_key",
            Error::OpenFailed => "open_failed",
            Error::MustSeal => "must_seal",
            Error::BadKey(_) => "bad_key",
            Error::BadPoint => "bad_point",
            Error::Redraw => "redraw",
            Error::BadSignature => "bad_signature",
            Error::BadFile => "bad_file",
            Error::BadHeader => "bad_header",
            Error::NotEnough => "not_enough",
            Error::NoSubset => "no_subset",
            Error::UnknownLabel(_) => "unknown_label",
            Error::UnknownPurpose(_) => "unknown_purpose",
            Error::UnsupportedAlg => "unsupported_alg",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
