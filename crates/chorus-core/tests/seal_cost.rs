//! What sealing costs natively (ENCRYPTION.md §10, E1f). By hand only, because a timing on a
//! shared machine says nothing in a gate:
//!
//! ```text
//! . <env>; cargo test -p chorus-core --features seal --profile gate --test seal_cost -- --ignored --nocapture
//! ```
//!
//! It seals 5 000 values the way a chat does — one `k` envelope per message text of 20 to 400
//! characters from a fixed sequence (below, no randomness: core draws none and this must repeat
//! exactly), associated data from `seal::ad::ad` with the coordinates and bound values of §3.3 —
//! then opens them all with key rings of 1, 10 and 100 held keys, and the same for `w` envelopes
//! with three audiences. The budget it bears on is "Reconnect with 5 000 queued ops ≤ 10 s".
//!
//! It also seals and opens a 5 MB and a 50 MB file (§3.6), and prints the plain and sealed byte
//! totals the wire budget is estimated from.

// the ciphers exist only with the `seal` feature, so this binary compiles to nothing without it:
// `cargo test -p chorus-core` with the default features must build every test target (fix-r4 F3)
#![cfg(feature = "seal")]

use std::time::Instant;

use chorus_core::seal::ad::{Coordinates, ad};
use chorus_core::seal::cipher::{self, Audience};
use chorus_core::seal::envelope::Envelope;
use chorus_core::seal::file;
use serde_json::json;

/// How many envelopes each measurement builds.
const COUNT: usize = 5_000;

const ACCOUNT: &str = "0192f8c2-0000-7000-8000-0000000000a1";
const SPACE: &str = "0192f8c2-0000-7000-8000-0000000000d1";
const CHANNEL: &str = "0192f8c2-0000-7000-8000-0000000000c1";
const AUTHOR_B: &str = "0192f8c2-0000-7000-8000-0000000000b1";

/// The words the texts are drawn from, one string split on spaces: a one-per-line list is what
/// rustfmt makes of the array, and that is 161 lines for nothing. Ordinary chat English, so what the
/// plaintext deflates to is like a real message, and ASCII only, so nothing here leans on emoji or
/// CJK. The web measurement has the same words in the same order.
const WORDS: &str = "the a and but so I we you they it is was will can not no yes today tomorrow yesterday morning \
    evening night work home walk coffee tea lunch dinner ready tired happy quiet loud cold warm rain \
    sun wind snow window door book music song film game cat dog friend family house street train bus \
    car phone message reply later soon maybe always never often again because really actually still \
    already about around between without together conversation interesting difficult important \
    beautiful wonderful something everything nothing everyone remember forget wonder think said \
    asked told heard saw went came left stayed found lost tried kept started finished waiting coming \
    going done okay sure thanks please sorry hello goodbye well then there here when where why how \
    what who which one two three four five ten hundred first last next other same different little \
    big long short good bad nice fine hard easy slow fast early late open closed inside outside \
    above below";

/// xorshift32: the fixed pseudo-random sequence both this and the web measurement use, so the two
/// produce the same 5 000 texts.
struct Seq(u32);

impl Seq {
    const SEED: u32 = 0x2545_f491;

    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

/// 5 000 message texts of 20 to 400 characters (ASCII, so characters are bytes).
fn texts() -> Vec<String> {
    let mut seq = Seq(Seq::SEED);
    let mut out = Vec::with_capacity(COUNT);
    let words: Vec<&str> = WORDS.split(' ').collect();
    for _ in 0..COUNT {
        let want = 20 + (seq.next() % 381) as usize;
        let mut s = String::new();
        while s.len() < want {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(words[(seq.next() as usize) % words.len()]);
        }
        s.truncate(want);
        if s.ends_with(' ') {
            s.pop();
            s.push('.');
        }
        out.push(s);
    }
    out
}

/// A deterministic id-shaped row name, so every envelope's AD is its own.
fn row(i: usize) -> String {
    format!("0192f8c2-0000-7000-8000-{i:012x}")
}

/// The associated data of a message's text (§3.3: it binds account, channel, authors and
/// attachments), built the way a client would, once per message.
fn message_ad(i: usize) -> Vec<u8> {
    let (scope, entity) = (format!("space:{SPACE}"), row(i));
    let at = Coordinates { scope: &scope, table: "message", row: &entity, path: "text" };
    let bound = vec![
        ("account", json!(ACCOUNT).to_string()),
        ("channel_id", json!(CHANNEL).to_string()),
        ("authors", json!([ACCOUNT, AUTHOR_B]).to_string()),
        ("attachments", json!([]).to_string()),
    ];
    ad(&at, &bound).expect("ad")
}

/// A nonce that differs per envelope and repeats between runs (nothing here tests nonce reuse).
fn nonce(i: usize) -> [u8; 12] {
    let mut n = [0x5a; 12];
    n[..4].copy_from_slice(&(i as u32).to_be_bytes());
    n
}

/// A key ring of `n` keys, the last of which is the key the values are sealed under: a lookup that
/// scans the ring then does its whole walk before it finds the key.
fn ring(n: usize) -> Vec<[u8; 32]> {
    let mut ring: Vec<[u8; 32]> = (1..n).map(|i| [i as u8; 32]).collect();
    ring.push(SEAL_KEY);
    ring
}

/// The one key the `k` envelopes are sealed under, always the last of a ring.
const SEAL_KEY: [u8; 32] = [0xee; 32];

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn line(what: &str, total_ms: f64, count: usize) {
    println!("{what:<44} total {total_ms:9.1} ms   {:8.1} µs/envelope", total_ms * 1000.0 / count as f64);
}

#[test]
#[ignore = "by-hand measurement: run with --ignored --nocapture"]
fn envelopes_5000() {
    let texts = texts();
    let ads: Vec<Vec<u8>> = (0..COUNT).map(message_ad).collect();

    // The plain payload is the JSON text of the value that sits at the path: `{"text": "…"}`.
    let payloads: Vec<String> = texts.iter().map(|t| json!({"text": t}).to_string()).collect();

    let t = Instant::now();
    let sealed: Vec<Envelope> = (0..COUNT)
        .map(|i| cipher::seal_k(&SEAL_KEY, &nonce(i), &ads[i], payloads[i].as_bytes()).expect("seal k"))
        .collect();
    let seal_ms = ms(t);
    line("seal k (one key)", seal_ms, COUNT);

    // Opening, with the envelope as it arrives: parse the JSON, then open with what is held.
    let wire: Vec<String> = sealed.iter().map(|e| e.to_value().to_string()).collect();
    for held in [1usize, 10, 100] {
        let ring = ring(held);
        let t = Instant::now();
        for (i, text) in wire.iter().enumerate() {
            let env = Envelope::from_json(text).expect("envelope");
            let plain = cipher::open(&env, cipher::held_in(&ring), &ads[i]).expect("open");
            assert_eq!(plain.as_slice(), payloads[i].as_bytes());
        }
        line(&format!("open k (ring of {held})"), ms(t), COUNT);
    }

    // The same value for three audiences: an item key wrapped under each audience key.
    let audiences: Vec<([u8; 32], [u8; 12])> = (0..3)
        .map(|a| {
            let mut wrap_nonce = [0x33; 12];
            wrap_nonce[0] = a;
            ([0xa1 + a; 32], wrap_nonce)
        })
        .collect();
    let content_key = [0x11; 32];
    let t = Instant::now();
    let sealed_w: Vec<Envelope> = (0..COUNT)
        .map(|i| {
            let aud: Vec<Audience<'_>> =
                audiences.iter().map(|(key, wrap_nonce)| Audience { key, wrap_nonce }).collect();
            cipher::seal_w(&content_key, &nonce(i), &aud, &ads[i], payloads[i].as_bytes()).expect("seal w")
        })
        .collect();
    line("seal w (3 audiences)", ms(t), COUNT);

    let wire_w: Vec<String> = sealed_w.iter().map(|e| e.to_value().to_string()).collect();
    for held in [1usize, 10, 100] {
        // The ring that matters to a `w` envelope is the audience keys plus the reader's own.
        let mut ring = ring(held);
        for (key, _) in &audiences {
            ring.push(*key);
        }
        let t = Instant::now();
        for (i, text) in wire_w.iter().enumerate() {
            let env = Envelope::from_json(text).expect("envelope");
            let plain = cipher::open(&env, cipher::held_in(&ring), &ads[i]).expect("open w");
            assert_eq!(plain.as_slice(), payloads[i].as_bytes());
        }
        line(&format!("open w (audience keys + ring of {held})"), ms(t), COUNT);
    }

    // Sizes: the plain value against the envelope that takes its place in the op (item 3).
    let plain_bytes: usize = payloads.iter().map(String::len).sum();
    let sealed_bytes: usize = wire.iter().map(String::len).sum();
    let sealed_w_bytes: usize = wire_w.iter().map(String::len).sum();
    println!(
        "\nsizes over {COUNT}: plain {plain_bytes} B, k sealed {sealed_bytes} B ({:.2}×), \
         w/3 sealed {sealed_w_bytes} B ({:.2}×)",
        sealed_bytes as f64 / plain_bytes as f64,
        sealed_w_bytes as f64 / plain_bytes as f64
    );
    println!(
        "per envelope: plain {:.1} B, k sealed {:.1} B, w/3 sealed {:.1} B",
        plain_bytes as f64 / COUNT as f64,
        sealed_bytes as f64 / COUNT as f64,
        sealed_w_bytes as f64 / COUNT as f64
    );
    for (name, sealed) in [("k", &sealed), ("w", &sealed_w)] {
        let ct: usize = sealed.iter().map(|e| e.ct.len()).sum();
        println!("{name}: ciphertext only {:.1} B per envelope (padding and tag included)", ct as f64 / COUNT as f64);
    }
}

/// One file key for every size; the prefix is the 7 bytes §3.6 fixes for a vector.
const FILE_KEY: [u8; 32] = [0x77; 32];
const FILE_PREFIX: [u8; file::PREFIX_LEN] = [0x07; file::PREFIX_LEN];

#[test]
#[ignore = "by-hand measurement: run with --ignored --nocapture"]
fn files_5mb_and_50mb() {
    for mb in [5usize, 50] {
        let len = mb * 1024 * 1024;
        // An LCG rather than a constant: a compressible buffer would flatter both sides.
        let mut x = 0x1234_5678u32;
        let plain: Vec<u8> = (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        let t = Instant::now();
        let blob = cipher::file_seal(&FILE_KEY, false, &FILE_PREFIX, &plain).expect("seal");
        let seal_ms = ms(t);
        let t = Instant::now();
        let back = cipher::file_open(&FILE_KEY, false, &blob).expect("open");
        let open_ms = ms(t);
        assert_eq!(back, plain);
        println!(
            "{mb:>2} MB file: seal {seal_ms:7.1} ms, open {open_ms:7.1} ms, blob {} B ({:.3}× of the file)",
            blob.len(),
            blob.len() as f64 / plain.len() as f64
        );
    }
}
