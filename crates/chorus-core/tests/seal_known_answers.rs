//! Known-answer tests for track E's layouts and ciphers (ENCRYPTION.md §3, §4.9).
//!
//! Every expected value here was computed independently of this crate: from the document, by
//! hand, or with another implementation. A failure means the code disagrees with the answer, so
//! the answer stands and the test is marked `#[ignore = "disagrees with the independent answer:
//! …"]` until the code is understood. Nothing here is blessed from the implementation.

use chorus_core::keys::{code, shamir, statement};
use chorus_core::seal::{ad, enc, error::Error, file, pad};

#[test]
fn padded_len_answers() {
    for (len, padded) in [
        (0u64, 32u64),
        (9, 32),
        (31, 32),
        (32, 36),
        (33, 36),
        (35, 36),
        (36, 40),
        (63, 64),
        (64, 72),
        (100, 104),
        (1000, 1024),
        (5000, 5120),
        (65_535, 65_536),
        (65_536, 67_584),
        (1_048_576, 1_081_344),
    ] {
        assert_eq!(pad::padded_len(len), padded, "padded_len({len})");
    }
}

#[test]
fn padded_sizes_between_32_and_80() {
    let got: Vec<u64> = (32..80).filter(|&n| pad::is_padded_len(n)).collect();
    assert_eq!(got, [32, 36, 40, 44, 48, 52, 56, 60, 64, 72]);
}

#[test]
fn unpad_undoes_pad_for_every_length_to_300() {
    let bytes = |n: usize| -> Vec<u8> { (0..n).map(|i| ((i * 31 + 7) % 256) as u8).collect() };
    for n in 0..=300usize {
        let x = bytes(n);
        assert_eq!(pad::unpad(&pad::pad(&x).unwrap()).unwrap(), &x[..], "len {n}");
        // a plaintext whose own end looks like the marker still comes back whole
        let mut y = x.clone();
        if y.len() >= 3 {
            let end = y.len();
            y[end - 3..].copy_from_slice(&[0x80, 0x00, 0x00]);
        }
        assert_eq!(pad::unpad(&pad::pad(&y).unwrap()).unwrap(), &y[..], "len {n}, marker at the end");
    }
}

#[test]
fn base64url_answers_and_refusals() {
    assert_eq!(enc::b64(b"hello"), "aGVsbG8");
    assert_eq!(enc::b64(&[0xfb, 0xff]), "-_8");
    assert_eq!(enc::b64(&[0x00]), "AA");
    assert_eq!(enc::b64(&[]), "");
    assert_eq!(enc::unb64("aGVsbG8", "x").unwrap(), b"hello");
    for bad in ["aGVsbG8=", "a", "AB", "a b", "+/"] {
        assert!(enc::unb64(bad, "x").is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn crockford_answers_and_refusals() {
    let bytes: Vec<u8> = (0..=9).collect();
    assert_eq!(enc::crockford(&bytes), "000G40R40M30E209");
    assert_eq!(enc::crockford(&[0xff]), "ZW");
    assert_eq!(enc::uncrockford("000g-40r4 0m3o-e2o9", 10).unwrap(), bytes);
    assert!(enc::uncrockford("ZZ", 1).is_err());
    assert!(enc::uncrockford("000U40R40M30E209", 10).is_err());
}

#[test]
fn recovery_code_answers() {
    // §4.9 (D-342): twelve BIP-39 English words for the 16 secret bytes and a four-bit checksum.
    // These strings were checked against the anchor (`tests/stage1_vectors.py`) and the vectors.
    let secret: [u8; 16] = core::array::from_fn(|i| i as u8);
    assert_eq!(
        code::recovery_code(&secret),
        "abandon amount liar amount expire adjust cage candy arch gather drum buyer"
    );
    assert_eq!(code::recovery_code(&[0xff; 16]), "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong");
    assert_eq!(
        code::recovery_code(&[0x00; 16]),
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
    );
    // the same code in what a person types: uppercase, tabs and runs of spaces
    assert_eq!(
        code::decode_recovery_code("ABANDON\tamount  liar amount expire adjust cage candy arch gather drum buyer ")
            .unwrap(),
        secret
    );
    // a word that is not in the list, and one fewer word, are both typos
    assert_eq!(
        code::decode_recovery_code("zzz amount liar amount expire adjust cage candy arch gather drum buyer")
            .unwrap_err(),
        Error::Typo
    );
    assert_eq!(
        code::decode_recovery_code("abandon amount liar amount expire adjust cage candy arch gather drum").unwrap_err(),
        Error::Typo
    );
    // the twelfth word carries the checksum: another word of the list breaks it
    let text = code::recovery_code(&secret);
    let words: Vec<&str> = text.split(' ').collect();
    let flipped = if words[11] == "buyer" { "buzz" } else { "buyer" };
    let broken = format!("{} {flipped}", words[..11].join(" "));
    assert_eq!(code::decode_recovery_code(&broken).unwrap_err(), Error::Typo);
}

#[test]
fn shamir_answers() {
    let secret: [u8; 32] = core::array::from_fn(|i| i as u8);

    let rand_2of3: Vec<u8> = (100..=131).collect();
    let shares = shamir::split(&secret, 2, 3, &rand_2of3).unwrap();
    let got: Vec<String> = shares.iter().map(|s| enc::b64(s)).collect();
    assert_eq!(
        got,
        [
            "AWRkZGRsbGxsZGRkZHx8fHxkZGRkbGxsbGRkZGScnJyc",
            "AsjLzs3U19LR0NPW1ezv6un4-_795Ofi4eDj5uUHBAEC",
            "A6yuqKq8vri6vL64upyemJqMjoiKnJ6YmpyemJqHhYOB",
        ]
    );
    for a in 0..3 {
        for b in a + 1..3 {
            assert_eq!(shamir::combine(&[shares[a], shares[b]]).unwrap(), secret, "shares {} and {}", a + 1, b + 1);
        }
    }

    let rand_3of5: Vec<u8> = (0..64).map(|i: u8| i.wrapping_mul(7).wrapping_add(3)).collect();
    let shares = shamir::split(&secret, 3, 5, &rand_3of5).unwrap();
    let got: Vec<String> = shares.iter().map(|s| enc::b64(s)).collect();
    assert_eq!(
        got,
        [
            "AQkIOxp9HA8OAQATMhV0BwYZGOsKLQwfHhEQA-IFJBcW",
            "Ai5DpIlhzMtmHQZhjL9JjuNIJe9ZqoeAts1gB8dvgsWo",
            "AydKnZAY1cJvFA94taYwh-pBLBZAk56Jv8RpHj52u8yh",
            "BKzeKNqkTdYSPmOj50NraxmT4aN8bpwHtJhcnGzlobrI",
            "BaXXEcPdVN8bN2q63loSYhCa6FplV4UOvZFVhZX8mLPB",
        ]
    );
    for a in 0..5 {
        for b in a + 1..5 {
            for c in b + 1..5 {
                assert_eq!(
                    shamir::combine(&[shares[a], shares[b], shares[c]]).unwrap(),
                    secret,
                    "shares {}, {} and {}",
                    a + 1,
                    b + 1,
                    c + 1
                );
            }
        }
    }
}

#[test]
fn associated_data_answers() {
    let at = ad::Coordinates { scope: "account:a1", table: "member", row: "m1", path: "name" };
    let none: [(&str, &str); 0] = [];
    let want = [
        &b"chorus-seal/1\0"[..],
        b"\0\x0a",
        b"account:a1",
        b"\0\x06",
        b"member",
        b"\0\x02",
        b"m1",
        b"\0\x04",
        b"name",
        b"\0\0",
    ]
    .concat();
    assert_eq!(ad::ad(&at, &none).unwrap(), want);

    let bound = [("avatar_blob", "\"h1\"")];
    let want = [
        &b"chorus-seal/1\0"[..],
        b"\0\x0a",
        b"account:a1",
        b"\0\x06",
        b"member",
        b"\0\x02",
        b"m1",
        b"\0\x04",
        b"name",
        b"\0\x01",
        b"\0\x0b",
        b"avatar_blob",
        b"\0\x04",
        b"\"h1\"",
    ]
    .concat();
    assert_eq!(ad::ad(&at, &bound).unwrap(), want);
}

#[test]
fn wrap_statement_answer() {
    let want = [&b"chorus-wrap/1\0"[..], b"\0\x03", b"env", b"\0\x07", b"key:abc", b"\0\0"].concat();
    assert_eq!(statement::wrap_ad("env", "key:abc", b"").unwrap(), want);
}

#[test]
fn file_plan_answers() {
    let prefix = [7u8; 7];

    let empty = file::plan(0, &prefix).unwrap();
    assert_eq!((empty.padded_len, empty.blob_len), (32, 11 + 32 + 16));
    assert_eq!(empty.chunks.len(), 1);
    assert!(empty.chunks[0].last);

    let exact = file::plan(65_535, &prefix).unwrap();
    assert_eq!(exact.padded_len, 65_536);
    assert_eq!(exact.chunks.len(), 1);
    assert_eq!(exact.chunks[0].plain, 0..65_536);
    assert!(exact.chunks[0].last);
    assert_eq!(exact.blob_len, 11 + 65_536 + 16);

    let three = file::plan(150_000, &prefix).unwrap();
    assert_eq!(three.padded_len, pad::padded_len(150_000));
    assert_eq!(three.chunks.len(), 3);
    assert_eq!(three.chunks.iter().filter(|c| c.last).count(), 1);
    assert!(three.chunks[2].last && !three.chunks[0].last && !three.chunks[1].last);
}

#[cfg(feature = "seal")]
#[test]
fn cipher_answers() {
    use chorus_core::keys::crypto::{self, WrapFor};
    use chorus_core::seal::cipher::{self, Audience};
    use chorus_core::seal::envelope;
    use chorus_core::seal::envelope::Sealer;

    let key = [0x11u8; 32];
    let other = [0x22u8; 32];
    let ad = b"chorus-seal/1 ad";
    let plain = br#"{"name":"Kai"}"#;

    // a `k` envelope opens with its key and its associated data
    let env = cipher::seal_k(&key, &[0xa1; 12], ad, plain).unwrap();
    let back = envelope::Envelope::from_value(&env.to_value()).unwrap();
    assert_eq!(cipher::open(&back, cipher::held_in(&[key]), ad).unwrap(), plain);
    assert_eq!(cipher::open(&back, cipher::held_in(&[key]), b"other ad").unwrap_err(), Error::OpenFailed);
    assert_eq!(cipher::open(&back, cipher::held_in(&[other]), ad).unwrap_err(), Error::NoKey);
    let mut flipped = back.clone();
    flipped.ct[0] ^= 1;
    assert_eq!(cipher::open(&flipped, cipher::held_in(&[key]), ad).unwrap_err(), Error::OpenFailed);

    // a `w` envelope opens for each audience key alone
    let keys = [[0x33u8; 32], [0x44u8; 32], [0x55u8; 32]];
    let audiences = [
        Audience { key: &keys[1], wrap_nonce: &[0xb2; 12] },
        Audience { key: &keys[0], wrap_nonce: &[0xb1; 12] },
        Audience { key: &keys[2], wrap_nonce: &[0xb3; 12] },
    ];
    let env = cipher::seal_w(&[0x66u8; 32], &[0xa1; 12], &audiences, ad, plain).unwrap();
    let back = envelope::Envelope::from_value(&env.to_value()).unwrap();
    for k in keys {
        assert_eq!(cipher::open(&back, cipher::held_in(&[k]), ad).unwrap(), plain);
    }
    // the `w` list is in kid order, sorted by its base64url text
    let Sealer::Wraps(wraps) = &back.sealer else { panic!("a w envelope") };
    let kids: Vec<String> = wraps.iter().map(|(kid, _)| enc::b64(kid)).collect();
    let mut sorted = kids.clone();
    sorted.sort();
    assert_eq!(kids, sorted);

    // wrap and ECIES wrap lengths from §4.9
    let f = WrapFor { what: "env", to: "key:abc", context: b"" };
    let w = crypto::wrap(&key, &[0xc1; 12], &[0x77u8; 32], f).unwrap();
    assert_eq!((w.len(), enc::b64(&w).len()), (60, 80));
    let e = crypto::secret_from_scalar(&[1u8; 32]).unwrap();
    let q = crypto::secret_from_scalar(&[2u8; 32]).unwrap().public_key();
    let w = crypto::ecies_wrap(&e, &q, &[0xc2; 12], &[0x77u8; 32], f).unwrap();
    assert_eq!((w.len(), enc::b64(&w).len()), (125, 167));
    let w = crypto::ecies_wrap(&e, &q, &[0xc2; 12], &[0x77u8; 33], f).unwrap();
    assert_eq!((w.len(), enc::b64(&w).len()), (126, 168));

    assert_eq!(crypto::kid_secret(&key).len(), 22);
}
