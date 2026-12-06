#!/usr/bin/env python3
"""Stage 1's vectors, computed outside the Rust code (ENCRYPTION.md §4.1, §4.2, §4.8, §4.9).

This is the independent anchor for `fixtures/crypto/`'s stage 1 cases: the statement bytes, the
MACs, the tags, the proofs, the fingerprints, the recovery secret's framing and the comparison
code's text, all built here from the document with nothing but the standard library. ECDSA
signatures are pinned below so regeneration preserves them. This script computes the signed
statements independently, and the cross-language fixture runners exercise the signatures.

    python crates/chorus-core/tests/stage1_vectors.py            # print what it computes (JSON)
    python crates/chorus-core/tests/stage1_vectors.py --check    # compare with the files, exit 1 on a difference
    python crates/chorus-core/tests/stage1_vectors.py --write     # write the files (the args are here)

The Rust test runs the default mode and compares its JSON with the vectors; `--write` is how the
files were made, so a reader can regenerate them and see that the expects are not Rust's output.
"""
import base64
import hashlib
import hmac
import json
import os
import re
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
FIXTURES = os.path.abspath(os.path.join(HERE, "..", "..", "..", "fixtures", "crypto"))

# Device-produced P-256 signatures over this script's independently computed statements.
ROOT_SELF_SIG = "hH9WFkFnQZnwdNczV0SZGjcA359B77joAlk6THIW6ztSxGNTePEKvvHI03vOJ2uwuPGhWfMKdZhpuvouyWZScg"
ROOT_CHAIN_SIG = "HnlWGnAzPYALC1hxwzHHB0J5mBvtkEsd42jb6kol8KcU5Po9xg60crvOVxR-rCqd7j8UZJqNbhWTl7yyF2YuKA"
DEVICE_SIG = "SvwQ-aeUA8j5nRHsdbSsGU1MEIBRQzMEJJerIFZIPwxgNj3A3ZL-2iv8b05N_zMF6Pj9pXMt1o6ywSQBXXNXRQ"

# G4's signature (scalar 3, the key of `root_chain.json`) over ROOT's root-self statement: a valid
# signature that is not by ROOT's own signing key. It came from the web build once (`seal_sign` over
# that statement); the anchor states its expected answer as a constant, as it does for every ECDSA
# vector, and this one is the case where "valid" and "the record's own key" differ.
OTHER_KEY_SIG = ("hWYoJZg0p6aKfwCvN8Wi_MwV1atwcxsEnNQW2D_-yVlGWUsSi2BHz0F4zgXp8Q6-Bk_D3ThoJ699miVV1"
                 "zWRxQ")

# A 91-byte canonical SPKI whose coordinates are x = y = 0: the shape every reader checks, not a
# point on P-256. A9's vector signs a root that carries it, so the signature is genuine but the
# exchange key it names is unusable.
OFF_CURVE_EXCHANGE = ("MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE" + "A" * 86)
# That record's `root-self` signature (device-produced; the anchor states the expected answer).
OFF_CURVE_EXCHANGE_SIG = "sqrFce1JecXYkfdvFMJlWKEJDs-Unadrp1gdi4ZVc7qX6PYSnTostJ0QhQmBPD_ARrsiqpo4w-YpJT2nW4R1XA"

# ---- §4.9's encodings ----


def u8(n):
    return bytes([n])


def u16(n):
    return struct.pack(">H", n)


def u32(n):
    return struct.pack(">I", n)


def lp(x):
    return u16(len(x)) + x


def lpt(s):
    return lp(s.encode())


def ls(xs, sort=True):
    # §4.9's "sorted" is bytewise ascending: the UTF-8 encoding's bytes, which for valid text is
    # the code points' order (a `str` sort would be too, but the rule is the bytes). Where the
    # document says the record's own order (`revoked`), the caller's list goes in as given.
    if sort:
        xs = sorted(xs, key=lambda s: s.encode())
    return u16(len(xs)) + b"".join(lpt(x) for x in xs)


def b64(x):
    return base64.urlsafe_b64encode(x).decode().rstrip("=")


def unb64(s):
    return base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))


def hkdf(ikm, label):
    """HKDF-SHA256, salt empty, info = label, 32 bytes (an empty salt is HashLen zero bytes)."""
    prk = hmac.new(b"", ikm, hashlib.sha256).digest()
    out, block, i = b"", b"", 1
    while len(out) < 32:
        block = hmac.new(prk, block + label.encode() + bytes([i]), hashlib.sha256).digest()
        out += block
        i += 1
    return out[:32]


def tag(key, statement):
    return b64(hmac.new(key, statement, hashlib.sha256).digest())


def mac_statement(purpose, account, fields):
    return b"chorus-mac/1\x00" + lpt(purpose) + lpt(account) + fields


def sig_statement(purpose, account, e, fields):
    return b"chorus-sig/1\x00" + lpt(purpose) + lpt(account) + u32(e) + fields


def labelled(label, parts):
    return label + b"\x00" + b"".join(lp(p) for p in parts)


CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

# ---- the recovery code (ENCRYPTION.md \u00a74.9, D-342) ----

# The list is the file core compiles in, so the anchor and Rust read the same bytes; the document
# pins those bytes by their SHA-256 (UTF-8, LF, a final LF included).
BIP39_PATH = os.path.join(HERE, "..", "src", "keys", "bip39_english.txt")
BIP39_SHA256 = "2f5eed53a4727b4bf8880d8f3f199efc90e58503646d9ff8eff3a2ed3b24dbda"


def bip39_words():
    with open(BIP39_PATH, encoding="utf-8", newline="") as f:
        text = f.read()
    if hashlib.sha256(text.encode()).hexdigest() != BIP39_SHA256:
        raise SystemExit("the BIP-39 list in core is not the one ENCRYPTION.md pins")
    words = text.split("\n")
    assert words[-1] == "" and len(words) == 2049, "2048 words and a final LF"
    return words[:-1]


WORDS = bip39_words()
ASCII_SPACE = " \t\n\f\r"


def recovery_code(s):
    """The 128 bits and the first four of SHA-256(s), most significant first, as twelve 11-bit
    indices into the list, joined by single spaces (\u00a74.9)."""
    bits = "".join(f"{b:08b}" for b in s) + f"{hashlib.sha256(s).digest()[0]:08b}"[:4]
    return " ".join(WORDS[int(bits[i * 11:(i + 1) * 11], 2)] for i in range(12))


def decode_recovery_code(typed):
    """\u00a74.9's five steps, raising ValueError("typo") exactly where the document says so."""
    tokens = [tok for tok in re.split("[" + re.escape(ASCII_SPACE) + "]+", typed.strip(ASCII_SPACE)) if tok]
    if len(tokens) != 12:
        raise ValueError("typo")
    indices = []
    for token in tokens:
        folded = "".join(chr(ord(c) + 32) if "A" <= c <= "Z" else c for c in token)
        if folded not in WORDS:
            raise ValueError("typo")
        indices.append(WORDS.index(folded))
    bits = "".join(f"{i:011b}" for i in indices)
    s = bytes(int(bits[i:i + 8], 2) for i in range(0, 128, 8))
    if bits[128:] != f"{hashlib.sha256(s).digest()[0]:08b}"[:4]:
        raise ValueError("typo")
    return s


def assert_typo(typed):
    try:
        decode_recovery_code(typed)
    except ValueError:
        return
    raise SystemExit(f"the anchor decodes {typed!r}, but the vector says typo")



def crockford(x):
    bits = "".join(f"{b:08b}" for b in x)
    bits += "0" * (-len(bits) % 5)
    return "".join(CROCKFORD[int(bits[i:i + 5], 2)] for i in range(0, len(bits), 5))


def group4(s):
    return "-".join(s[i:i + 4] for i in range(0, len(s), 4))


def uncrockford(typed, n):
    """Decode what a person types: case, spaces and hyphens ignored, I/L as 1, O as 0."""
    symbols = []
    for ch in typed:
        # ASCII only, as Rust's `to_ascii_uppercase`: `'ß'.upper()` is 'SS', `'ı'.upper()` is 'I'
        # and `'ſ'.upper()` is 'S', which would make a character outside the alphabet into one
        c = ch.upper() if ch.isascii() else ch
        if c in " -":
            continue
        if c in "IL":
            c = "1"
        if c == "O":
            c = "0"
        if c not in CROCKFORD:
            raise ValueError("bad_code")
        symbols.append(CROCKFORD.index(c))
    want = -(-n * 8 // 5)
    if len(symbols) != want:
        raise ValueError("bad_code")
    bits = "".join(f"{v:05b}" for v in symbols)
    if len(bits) > n * 8 and int(bits[n * 8:] or "0", 2) != 0:
        raise ValueError("bad_code")
    return bytes(int(bits[i:i + 8], 2) for i in range(0, n * 8, 8))


# ---- the keys the vectors use (scalars 1, 2, 3 from `seal_keypair`) ----

X1_SPKI = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEb_A7lJJBzh2t1DUZ5pYOCoW0GmmgXDKBA6orzhWUyhY8T3U6Vb8B3FP2wLDH7ueLQMb_fSWpbiKCuYnO9xwUSg"
G5_SPKI = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEVQ9HEAPz35fD31Bqx5f2ch-xoft7j2-D0iRJimXIjiQTYJPXAS5QmnNxXL0LAKPMD_S1wBs_-hlqsfsycDa45g"
G4_SPKI = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEWRq3ceu8_W2cuQlNEGUordGmnUTCwfYn8InsWLnGGt-fTmq_DQRcDGk6PGitfJfKcr5k3vSib-zSY92YqSeA8A"
G5_PKCS8 = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgKhRANCAARVD0cQA_Pfl8PfUGrHl_ZyH7Gh-3uPb4PSJEmKZciOJBNgk9cBLlCac3FcvQsAo8wP9LXAGz_6GWqx-zJwNrjm"
G4_PKCS8 = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwOhRANCAARZGrdx67z9bZy5CU0QZSit0aadRMLB9ifwiexYucYa359Oar8NBFwMaTo8aK18l8pyvmTe9KJv7NJj3ZipJ4Dw"
DEVICE_SPKI = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEcxA-wws8z1fargjpNTSu8USjWUDPa7uhKgz3y9XWWmTYLIyZ6dPEX5JFupsnmCya6o7B25SxnER5WULA6yKqMg"
DEVICE_PKCS8 = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAShRANCAARzED7DCzzPV9quCOk1NK7xRKNZQM9ru6EqDPfL1dZaZNgsjJnp08RfkkW6myeYLJrqjsHblLGcRHlZQsDrIqoy"

# the stand-in SPKIs of the vector's fabricated keys never appear: every field is a real encoding
# except the seal key, which is scalar 1 and is printed by the Rust one-off that made this file

KID = lambda n: b64(bytes((n + i) & 0xFF for i in range(16)))

RK5 = KID(0x01)
P5 = KID(0x11)
RK1 = KID(0x21)
P1 = KID(0x31)
KID_D1 = KID(0x41)
KID_D2 = KID(0x51)
KID_R1 = KID(0x61)

KMAC = bytes([0x5A]) * 32
KMAC2 = bytes([0x5B]) * 32
LINK = bytes(range(16))
CODE = bytes(range(10))
CODE2 = bytes((i * 7 + 3) & 0xFF for i in range(10))

AT = "019a1b2c3d4e-0007-00000001"
AT1 = "019a1b2c3d4e-0007-00000002"

# lengths that are not their statement's: a tag and a Kmac are 32 bytes, a code is 10, a Link is 16
SHORT = b64(bytes([1, 2, 3]))
SHORT_CODE = b64(bytes(9))
SHORT_LINK = b64(bytes(15))
LENGTH = "a length that is not its statement's is `bad_length` before any key is derived or used (ENCRYPTION 4.9)"

ROOT = {
    "account": "acc_vayne",
    "epoch": 5,
    "kid": RK5,
    "p": P5,
    "exchange_spki": X1_SPKI,
    "sign_spki": G5_SPKI,
    "reason": "signout",
    "at": AT,
}
ROOT1 = dict(ROOT, epoch=1, kid=RK1, p=P1, reason="setup", at=AT1, sign_spki=G4_SPKI, exchange_spki=X1_SPKI)
ROSTER = [["device:d1", KID_D1], ["device:d2", KID_D2], ["recovery:r1", KID_R1]]
REVOKED = ["device:d0", "token:t1"]
DEVICE = {"account": "acc_vayne", "device_id": "dev_new", "seal_spki": DEVICE_SPKI}
RECOVERY = {
    "account": "acc_vayne",
    "rid": "rid_1",
    "kind": "code",
    "public_spki": G5_SPKI,
    "private": "c2VhbGVkLXByaXZhdGUtaGFsZi0zMmJ5dGVzLWxvbmc",
}
RECOVERY_SHARES = dict(RECOVERY, rid="rid_2", kind="shares", threshold=2, holders=["acc_b", "acc_a", "acc_c"])
SECRET = {
    "account": "acc_vayne",
    "anchor_epoch": 5,
    "sign_spki": G5_SPKI,
    "private_pkcs8": G5_PKCS8,
}
TOKEN = {
    "account": "acc_vayne",
    "token_id": "tok_1",
    "root": RK5,
    "ring": "QUJD" * 20,
    "revoked": False,
}
PROOF = {"account": "acc_vayne", "device_id": "dev_new", "root_kid": RK5, "sign_spki": G5_SPKI}


def js(o):
    return json.dumps(o, sort_keys=True, separators=(",", ":"))


def obj(**kw):
    o = dict(kw)
    return js(o)


# ---- the cases ----


def root_fields(rec):
    return u32(rec["epoch"]) + lpt(rec["kid"]) + lpt(rec["p"]) + lp(unb64(rec["exchange_spki"])) + lp(
        unb64(rec["sign_spki"])) + lpt(rec["reason"]) + lpt(rec["at"])


def root_mac(rec, kmac, roster, revoked, below=None):
    """§4.9's `root` MAC: the fields, the roster and `revoked` in the record's own order, then
    `lp(below)`, the 43-character mac of the root below (empty at epoch 1 and at a reset)."""
    tail = (u16(len(roster)) + b"".join(lpt(to) + lpt(kid) for to, kid in roster)
            + ls(revoked, sort=False) + lpt(below or ""))
    return tag(kmac, mac_statement("root", rec["account"], root_fields(rec) + tail))


def root_sig(rec, signer, key_pkcs8):
    e = rec["epoch"] if signer == "self" else rec["epoch"] - 1
    purpose = "root-self" if signer == "self" else "root"
    return b64(sig_statement(purpose, rec["account"], e, root_fields(rec)))


def link_statement(d):
    return labelled(b"chorus-linked/1", [d["account"].encode(), d["device_id"].encode(), unb64(d["seal_spki"])])


def seal_sig_input(d):
    return "chorus-seal-key\n" + d["device_id"] + "\n" + d["seal_spki"]


def recovery_secret(s):
    return b"chorus-recovery-key/1\x00" + lpt(s["account"]) + u32(s["anchor_epoch"]) + lp(
        unb64(s["sign_spki"])) + lp(unb64(s["private_pkcs8"]))


def fingerprint(d):
    fp = hashlib.sha512(labelled(b"chorus-fingerprint/1", [d["account"].encode(), unb64(d["sign_spki"])])).digest()[:60]
    return [f"{int.from_bytes(fp[5 * i:5 * i + 5], 'big') % 100000:05d}" for i in range(12)]


def approve_statement(d):
    return labelled(b"chorus-approve/1", [d["account"].encode(), d["device_id"].encode(), unb64(d["seal_spki"])])


def request_statement(d):
    return labelled(b"chorus-recovery-request/1",
                    [d["account"].encode(), d["device_id"].encode(), unb64(d["seal_spki"]), d["holder"].encode()])


def proof_statement(d):
    return labelled(b"chorus-approved/1",
                    [d["account"].encode(), d["device_id"].encode(), d["root_kid"].encode(), unb64(d["sign_spki"])])


def error(code):
    return {"error": True, "message": code}


PUT = {}


def put(name, fn, args, description, expect, partial=False, ecdsa=False, computes=("statement",)):
    assert name not in PUT, name
    PUT[name] = {
        "args": args,
        "description": description,
        "fn": fn,
        "expect": expect,
        "_partial": partial,
        "_ecdsa": ecdsa,
        "_computes": list(computes),
    }


def build():
    PUT.clear()
    root = js(ROOT)
    root1 = js(ROOT1)

    put("root_fields.json", "seal_root_fields", [root],
        "a root's one statement: epoch, kid, p, both SPKIs, reason and at (ENCRYPTION 4.9)", b64(root_fields(ROOT)))
    put("root_fields_epoch1.json", "seal_root_fields", [root1],
        "the same fields at setup, epoch 1 (ENCRYPTION 4.9)", b64(root_fields(ROOT1)))
    compressed = b64(b"\x02" + unb64(X1_SPKI)[27:59])
    bad = dict(ROOT, exchange_spki=compressed)
    put("root_fields_bad_spki.json", "seal_root_fields", [js(bad)],
        "a compressed SPKI is not a key, so it has no statement (ENCRYPTION 4.9)", error("bad_point"))
    # Every statement builder judges its key before it length-prefixes a text, as core's
    # `fields()`/`mac_fields()`/`statement()` do (F4 A5). Each case gives two bad arguments at once:
    # one field past a u16be's 65 535 bytes and a point that is not canonical. `bad_point` is the
    # answer on both sides, never `too_long`. A 65 536-byte text is the smallest that cannot fit.
    LONG = "x" * 65536
    put("root_fields_long_kid_bad_exchange.json", "seal_root_fields",
        [js(dict(ROOT, kid=LONG, exchange_spki=compressed))],
        "an overlong kid and a compressed exchange key together are bad_point: the key is judged "
        "before a text is length-prefixed (ENCRYPTION 4.9)", error("bad_point"))
    put("root_mac_long_kid_bad_roster.json", "seal_root_mac",
        [js(dict(ROOT, kid=LONG, roster=[["device:d1"]], revoked=[], kmac=b64(KMAC)))],
        "The roster shape is checked before writing the root's fields.", error("bad_input"))

    # §4.9's `root` MAC: the fields, the roster and `revoked` **in the record's own order**,
    # then `lp(below)`, the 43-character mac of the root below, empty at epoch 1 and at a reset
    # (round 5). The roster and `revoked` must already be sorted by ASCII with no name twice — a
    # device refuses a record whose lists are not (§4.2) — so the statement carries the
    # order it is given, and a successor's MAC commits to its predecessor's exact MAC.
    ROSTER1 = [["device:d1", KID_D1]]
    epoch1_tag = root_mac(ROOT1, KMAC, ROSTER1, [])
    put("root_mac_epoch1.json", "seal_root_mac",
        [js(dict(ROOT1, kmac=b64(KMAC), roster=ROSTER1, revoked=[]))],
        "the first root of a chain has no root below: lp(empty) ends the MAC (ENCRYPTION 4.9)",
        epoch1_tag)
    tag1 = root_mac(ROOT, KMAC, ROSTER, REVOKED, epoch1_tag)
    put("root_mac.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag))],
        "the root MAC over the fields, the roster, revoked in order and the epoch-1 root's MAC "
        "(ENCRYPTION 4.9)", tag1)
    put("root_mac_roster_reordered.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=list(reversed(ROSTER)), revoked=REVOKED, below=epoch1_tag))],
        "the roster is in the statement in the record's order: swapped entries are another MAC",
        root_mac(ROOT, KMAC, list(reversed(ROSTER)), REVOKED, epoch1_tag))
    put("root_mac_revoked_unsorted.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=list(reversed(REVOKED)), below=epoch1_tag))],
        "revoked is in the statement in the record's order too, so an unsorted list is another MAC "
        "(a device refuses such a record, 4.2)", root_mac(ROOT, KMAC, ROSTER, list(reversed(REVOKED)), epoch1_tag))
    RESET = dict(ROOT, epoch=9, reason="reset", at=AT1)
    put("root_mac_reset.json", "seal_root_mac",
        [js(dict(RESET, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED))],
        "a reset starts a chain again, so its MAC has no root below either (ENCRYPTION 4.9)",
        root_mac(RESET, KMAC, ROSTER, REVOKED))
    put("root_mac_missing_below.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED))],
        "above epoch 1 the mac of the root below is part of the statement, and its absence is "
        "refused (ENCRYPTION 4.9)", error("bad_input"))
    put("root_mac_below_at_epoch1.json", "seal_root_mac",
        [js(dict(ROOT1, kmac=b64(KMAC), roster=ROSTER1, revoked=[], below=epoch1_tag))],
        "epoch 1 has no root below, so naming one is refused (ENCRYPTION 4.9)", error("bad_input"))
    put("root_mac_below_at_reset.json", "seal_root_mac",
        [js(dict(RESET, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag))],
        "nor has a reset (ENCRYPTION 4.9)", error("bad_input"))
    put("root_mac_below_not_base64.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below="!" * 43))],
        "the mac of the root below is base64url: 43 characters outside the alphabet are "
        "bad_base64 (ENCRYPTION 4.9)", error("bad_base64"))
    put("root_mac_below_spare_bits.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below="A" * 42 + "B"))],
        "decoding is strict: the unused low bits of the last character must be zero, so a text "
        "that is not canonical base64url is bad_base64 (ENCRYPTION 4.9)", error("bad_base64"))
    put("root_mac_below_multibyte.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below="A" * 42 + "\u00e9"))],
        "the predecessor's text is a MAC's 43 *bytes*: 43 code units of which one is two UTF-8 "
        "bytes is bad_length (ENCRYPTION 4.9)", error("bad_length"))
    put("root_mac_short_below.json", "seal_root_mac",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below="AAA"))],
        "the mac of the root below is a MAC's 43 characters (ENCRYPTION 4.9)", error("bad_length"))
    put("root_mac_check.json", "seal_root_mac_check",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=tag1))],
        "a device checks the root MAC it computed itself: true", True)
    put("root_mac_check_wrong_key.json", "seal_root_mac_check",
        [js(dict(ROOT, kmac=b64(KMAC2), roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=tag1))],
        "another Kmac does not make the same MAC: false",
        tag1 == root_mac(ROOT, KMAC2, ROSTER, REVOKED, epoch1_tag))
    put("root_mac_check_wrong_below.json", "seal_root_mac_check",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=root_mac(ROOT, KMAC, ROSTER, REVOKED), tag=tag1))],
        "a different root below is a different statement, so the MAC does not check: false", False)
    moved = dict(ROOT, at=AT1)
    put("root_mac_check_changed_at.json", "seal_root_mac_check",
        [js(dict(moved, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=tag1))],
        "one changed field (at) breaks the MAC: false",
        tag1 == root_mac(moved, KMAC, ROSTER, REVOKED, epoch1_tag))
    # A9: the MAC path is an acceptance boundary too. A record whose exchange key has the canonical
    # shape but is not on P-256 is refused even with a genuine MAC.
    off_root = dict(ROOT, exchange_spki=OFF_CURVE_EXCHANGE)
    off_tag = root_mac(off_root, KMAC, ROSTER, REVOKED, epoch1_tag)
    put("root_mac_check_off_curve_exchange.json", "seal_root_mac_check",
        [js(dict(off_root, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=off_tag))],
        "a root whose exchange key is not a point on P-256 is refused even when its MAC verifies "
        "(ENCRYPTION 4.9)", error("bad_point"))
    # §4.9 gives a Kmac and a tag 32 bytes: a shorter one is not a shorter secret, it is bad_length
    put("root_mac_short_kmac.json", "seal_root_mac",
        [js(dict(ROOT, kmac=SHORT, roster=ROSTER, revoked=REVOKED, below=epoch1_tag))], LENGTH, error("bad_length"))
    put("root_mac_check_short_tag.json", "seal_root_mac_check",
        [js(dict(ROOT, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=SHORT))], LENGTH,
        error("bad_length"))
    # `reason` gains `code` (D-337, round 8): a new recovery code made on its own. The statement's
    # layout is unchanged, so lp("code") is the only difference from a sign-out's fields; the roster
    # is the previous one plus the new code key, `revoked` names the old code key only.
    KIND_CODE = KID(0x81)
    ROOT_CODE = dict(ROOT, epoch=6, kid=KIND_CODE, p=KID(0x91), reason="code", at=AT1)
    put("root_fields_code.json", "seal_root_fields", [js(ROOT_CODE)],
        "a `code` root's fields: lp(\"code\") is the only difference from a sign-out's (ENCRYPTION 4.8, D-337)",
        b64(root_fields(ROOT_CODE)))
    ROSTER_CODE = ROSTER[:2] + [["recovery:r2", KID(0x71)]]
    put("root_mac_code.json", "seal_root_mac",
        [js(dict(ROOT_CODE, kmac=b64(KMAC), roster=ROSTER_CODE, revoked=["recovery:r1"], below=tag1))],
        "a `code` root's MAC: the new code key added, the old one revoked, the sign-out's MAC below "
        "(ENCRYPTION 4.8, D-337)",
        root_mac(ROOT_CODE, KMAC, ROSTER_CODE, ["recovery:r1"], tag1))
    self_st = root_sig(ROOT, "self", G5_PKCS8)
    put("root_self.json", "seal_root_sig", [js(dict(ROOT, signer="self", signing_pkcs8=G5_PKCS8))],
        "self: a signature by G-e with e = the epoch over the root fields (ENCRYPTION 4.9)",
        {"statement": self_st, "sig": ROOT_SELF_SIG}, partial=True)
    chain_st = root_sig(ROOT, "chain", G4_PKCS8)
    put("root_chain.json", "seal_root_sig", [js(dict(ROOT, signer="chain", signing_pkcs8=G4_PKCS8))],
        "chain: a signature by G-e-1 with e one below, over the same fields (ENCRYPTION 4.9)",
        {"statement": chain_st, "sig": ROOT_CHAIN_SIG}, partial=True)
    put("root_chain_epoch1.json", "seal_root_sig", [js(dict(ROOT1, signer="chain", signing_pkcs8=G4_PKCS8))],
        "epoch 1 has no previous signing key, so no chain (ENCRYPTION 4.8)", error("bad_input"))
    # One refusal order for a root signature on both sides (F4 A3): the signer and the epoch it
    # needs, then each root key in the fields' order (exchange before signing), then the signature
    # and the key it names. Each pair gives two bad arguments at once.
    put("root_sig_chain_epoch1_bad_exchange.json", "seal_root_sig",
        [js(dict(ROOT1, signer="chain", exchange_spki="not!b64", signing_pkcs8=G4_PKCS8))],
        "a chain at epoch 1 has no previous signing key, refused before the exchange key's text is "
        "decoded (ENCRYPTION 4.8)", error("bad_input"))
    put("root_sig_chain_epoch1_bad_exchange_check.json", "seal_root_sig_check",
        [js(dict(ROOT1, signer="chain", exchange_spki="not!b64", signing_spki=G4_SPKI, sig=OTHER_KEY_SIG))],
        "the same order on the check side: bad_input, not the key's bad_base64 (ENCRYPTION 4.8)",
        error("bad_input"))
    put("root_sig_bad_exchange_bad_sign_spki.json", "seal_root_sig",
        [js(dict(ROOT, exchange_spki=compressed, sign_spki="not!b64", signer="self", signing_pkcs8=G5_PKCS8))],
        "the exchange key is validated before the signing key's text is decoded: bad_point, not "
        "bad_base64 (ENCRYPTION 4.9)", error("bad_point"))
    put("root_sig_bad_exchange_bad_sign_spki_check.json", "seal_root_sig_check",
        [js(dict(ROOT, exchange_spki=compressed, sign_spki="not!b64", signer="self",
                 signing_spki=G5_SPKI, sig=OTHER_KEY_SIG))],
        "the same key order on the check side (ENCRYPTION 4.9)", error("bad_point"))
    put("root_self_check.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki=G5_SPKI, sig=ROOT_SELF_SIG))],
        "a self signature verifies under G-e (ENCRYPTION 4.9)", True, ecdsa=True)
    put("root_self_check_wrong_key.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki=G4_SPKI, sig=ROOT_SELF_SIG))],
        "the same signature under G-e-1 does not verify: false", False, ecdsa=True)
    # G4's own signature over ROOT's root-self statement (ROOT's sign_spki is G5): well formed and
    # valid, but not by the key the record names, so it is not this root's `self` (§4.7, §4.9)
    put("root_self_check_other_key_sig.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki=G4_SPKI, sig=OTHER_KEY_SIG))],
        "a valid signature by another key is not this root's self signature: false", False, ecdsa=True)
    # A9: a genuine `root-self` signature over a record whose exchange key has the canonical shape
    # but is not a point on P-256. Acceptance refuses the record rather than treating it as usable.
    put("root_self_check_off_curve_exchange.json", "seal_root_sig_check",
        [js(dict(ROOT, exchange_spki=OFF_CURVE_EXCHANGE, signer="self", signing_spki=G5_SPKI,
                 sig=OFF_CURVE_EXCHANGE_SIG))],
        "a valid signature over an exchange key that is not a point on P-256 is bad_point (ENCRYPTION 4.9)",
        error("bad_point"))
    # §4.8: a root's epochs start at 1, and only `self` and `chain` sign one
    put("root_fields_epoch0.json", "seal_root_fields", [js(dict(ROOT, epoch=0))],
        "a root epoch starts at 1, so epoch 0 has no statement (ENCRYPTION 4.8)", error("bad_input"))
    put("root_mac_epoch0.json", "seal_root_mac",
        [js(dict(ROOT, epoch=0, kmac=b64(KMAC), roster=ROSTER, revoked=REVOKED))],
        "epoch 0 has no root fields to MAC (ENCRYPTION 4.8)", error("bad_input"))
    put("root_self_epoch0.json", "seal_root_sig",
        [js(dict(ROOT, epoch=0, signer="self", signing_pkcs8=G5_PKCS8))],
        "epoch 0 has no root-self statement (ENCRYPTION 4.8)", error("bad_input"))
    put("root_chain_epoch0.json", "seal_root_sig",
        [js(dict(ROOT, epoch=0, signer="chain", signing_pkcs8=G4_PKCS8))],
        "epoch 0 has no epoch below it, so no chain (ENCRYPTION 4.8)", error("bad_input"))
    put("root_sig_unknown_signer.json", "seal_root_sig",
        [js(dict(ROOT, signer="owner", signing_pkcs8=G5_PKCS8))],
        "only `self` and `chain` sign a root: any other signer is bad_input (ENCRYPTION 4.9)",
        error("bad_input"))

    dev_tag = tag(KMAC, mac_statement("device", "acc_vayne", lp(b"dev_new") + lp(unb64(DEVICE_SPKI))))
    put("device_mac.json", "seal_device_mac", [js(dict(DEVICE, kmac=b64(KMAC)))],
        "a key.device MAC over the device id and the seal key's SPKI (ENCRYPTION 4.9)", dev_tag)
    put("device_mac_check_wrong_key.json", "seal_device_mac_check",
        [js(dict(DEVICE, kmac=b64(KMAC2), tag=dev_tag))],
        "another Kmac does not make the device MAC: false",
        dev_tag == tag(KMAC2, mac_statement("device", "acc_vayne", lp(b"dev_new") + lp(unb64(DEVICE_SPKI)))))
    put("device_mac_short_kmac.json", "seal_device_mac", [js(dict(DEVICE, kmac=SHORT))], LENGTH, error("bad_length"))
    put("device_mac_long_id_bad_spki.json", "seal_device_mac",
        [js(dict(DEVICE, device_id=LONG, seal_spki=compressed, kmac=b64(KMAC)))],
        "an overlong device id and a compressed seal key together are bad_point, not too_long: "
        "`mac_fields` judges the key first (ENCRYPTION 4.9, F4 A5)", error("bad_point"))
    put("device_mac_check_long_id_bad_spki.json", "seal_device_mac_check",
        [js(dict(DEVICE, device_id=LONG, seal_spki=compressed, kmac=b64(KMAC), tag=dev_tag))],
        "the same order on the check side (ENCRYPTION 4.9, F4 A5)", error("bad_point"))
    put("device_mac_check_short_tag.json", "seal_device_mac_check",
        [js(dict(DEVICE, kmac=b64(KMAC), tag=SHORT))], LENGTH, error("bad_length"))

    link_st = b64(link_statement(dict(DEVICE, account="acc_vayne", device_id="dev_new")))
    put("linked_statement.json", "seal_linked_statement",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI)],
        "the statement the link key's HMAC covers, which only the Link's maker can make (ENCRYPTION 4.9)", link_st)
    link = tag(hkdf(LINK, "chorus/v1/link"), link_statement(dict(DEVICE, account="acc_vayne", device_id="dev_new")))
    put("linked.json", "seal_linked",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI, link_secret=b64(LINK))],
        "the linked tag: HMAC under HKDF(L, chorus/v1/link), 43 characters (ENCRYPTION 4.9)", link)
    put("linked_check_wrong_secret.json", "seal_linked_check",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI, link_secret=b64(bytes(16)), tag=link)],
        "another Link secret does not check the tag: false",
        link == tag(hkdf(bytes(16), "chorus/v1/link"),
                    link_statement(dict(DEVICE, account="acc_vayne", device_id="dev_new"))))
    # the Link's secret is 16 bytes (§4.2): 15 is not a shorter secret, and the tag is 32 bytes
    put("linked_short_secret.json", "seal_linked",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI, link_secret=SHORT_LINK)],
        LENGTH, error("bad_length"))
    put("linked_check_short_tag.json", "seal_linked_check",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI, link_secret=b64(LINK), tag=SHORT)],
        LENGTH, error("bad_length"))
    put("linked_long_id_bad_spki.json", "seal_linked",
        [obj(account="acc_vayne", device_id=LONG, seal_spki=compressed, link_secret=b64(LINK))],
        "an overlong device id and a compressed seal key together are bad_point, not too_long: "
        "`LinkTag::statement` judges the key first (ENCRYPTION 4.9, F4 A5)", error("bad_point"))

    put("seal_sig_input.json", "seal_seal_sig_input", [obj(device_id="dev_new", seal_spki=DEVICE_SPKI)],
        "the text seal_sig signs: chorus-seal-key, the device id and the seal key, no frame (ENCRYPTION 4.1)",
        seal_sig_input(dict(DEVICE, device_id="dev_new")))
    put("seal_sig.json", "seal_seal_sig",
        [obj(device_id="dev_new", seal_spki=DEVICE_SPKI, device_pkcs8=DEVICE_PKCS8)],
        "seal_sig: ECDSA by the device key over that text (ENCRYPTION 4.1)",
        {"statement": seal_sig_input(dict(DEVICE, device_id="dev_new")), "sig": DEVICE_SIG}, partial=True)
    # One refusal order for the signature checks on both sides (F3 H2): the statement, then the
    # signature's own shape, then the signing key's text and point, then the `self` rule. Each pair
    # below gives two bad arguments at once.
    put("seal_sig_check_bad_spki_short_sig.json", "seal_seal_sig_check",
        [obj(device_id="dev_new", seal_spki=DEVICE_SPKI, device_spki=compressed, sig=SHORT)],
        "the signature is checked before the device key: a short signature is bad_signature, not the "
        "key's bad_point (ENCRYPTION 4.1)", error("bad_signature"))
    put("seal_sig_check_bad_b64_spki_short_sig.json", "seal_seal_sig_check",
        [obj(device_id="dev_new", seal_spki=DEVICE_SPKI, device_spki="not!b64", sig=SHORT)],
        "a malformed device key text is behind the signature's own check too (ENCRYPTION 4.1)",
        error("bad_signature"))
    put("seal_sig_check_missing_key_short_sig.json", "seal_seal_sig_check",
        [obj(device_id="dev_new", seal_spki=DEVICE_SPKI, sig=SHORT)],
        "A missing verification key is an invalid argument before signature bytes are read.", error("bad_input"))
    put("seal_sig_check_wrong_device.json", "seal_seal_sig_check",
        [obj(device_id="dev_other", seal_spki=DEVICE_SPKI, device_spki=DEVICE_SPKI, sig=DEVICE_SIG)],
        "a seal_sig for another device id does not verify: false", False, ecdsa=True)

    tok_tag = tag(KMAC, mac_statement("token", "acc_vayne", lpt("tok_1") + lpt(RK5) + lpt(TOKEN["ring"]) + u8(0)))
    put("token_mac.json", "seal_token_mac", [js(dict(TOKEN, kmac=b64(KMAC)))],
        "a key.token MAC: id, root kid, the wrapped ring and the revoked byte (ENCRYPTION 4.9)", tok_tag)
    put("token_mac_check_revoked.json", "seal_token_mac_check",
        [js(dict(TOKEN, revoked=True, kmac=b64(KMAC), tag=tok_tag))],
        "flipping revoked changes the byte in the MAC: false",
        tok_tag == tag(KMAC, mac_statement("token", "acc_vayne", lpt("tok_1") + lpt(RK5) + lpt(TOKEN["ring"]) + u8(1))))
    put("token_mac_check_short_tag.json", "seal_token_mac_check",
        [js(dict(TOKEN, kmac=b64(KMAC), tag=SHORT))], LENGTH, error("bad_length"))
    put("token_mac_bad_revoked_long_id.json", "seal_token_mac",
        [js(dict(TOKEN, revoked="false", token_id=LONG, kmac=b64(KMAC)))],
        "The revoked flag must be a Boolean before the token id is length-prefixed.", error("bad_input"))

    rec_tag = tag(KMAC, mac_statement("recovery", "acc_vayne",
                                      lpt("rid_1") + lpt("code") + lp(unb64(G5_SPKI)) + lpt(RECOVERY["private"]) + u8(0) + ls([])))
    put("recovery_mac.json", "seal_recovery_mac", [js(dict(RECOVERY, kmac=b64(KMAC)))],
        "a key.recovery MAC for the code: threshold 0 and no holders (ENCRYPTION 4.9)", rec_tag)
    shares_tag = tag(KMAC, mac_statement(
        "recovery", "acc_vayne",
        lpt("rid_2") + lpt("shares") + lp(unb64(G5_SPKI)) + lpt(RECOVERY_SHARES["private"]) + u8(2)
        + ls(RECOVERY_SHARES["holders"])))
    put("recovery_mac_shares.json", "seal_recovery_mac", [js(dict(RECOVERY_SHARES, kmac=b64(KMAC)))],
        "a split's MAC: the threshold byte and the holders sorted (ENCRYPTION 4.9)", shares_tag)
    put("recovery_mac_astral_holders.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, holders=["acc_\U0001F600", "acc_\uFFFD"], kmac=b64(KMAC)))],
        "holders are sorted by UTF-8 bytes: an astral name sorts after U+FFFD (ENCRYPTION 4.9)",
        tag(KMAC, mac_statement("recovery", "acc_vayne",
                                lpt("rid_2") + lpt("shares") + lp(unb64(G5_SPKI)) + lpt(RECOVERY_SHARES["private"])
                                + u8(2) + ls(["acc_\U0001F600", "acc_\uFFFD"]))))
    put("recovery_mac_check_wrong_key.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY, kmac=b64(KMAC2), tag=rec_tag))],
        "another Kmac does not make the recovery MAC: false",
        rec_tag == tag(KMAC2, mac_statement("recovery", "acc_vayne",
                                           lpt("rid_1") + lpt("code") + lp(unb64(G5_SPKI)) + lpt(RECOVERY["private"])
                                           + u8(0) + ls([]))))
    put("recovery_mac_check_short_tag.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY, kmac=b64(KMAC), tag=SHORT))], LENGTH, error("bad_length"))
    put("recovery_mac_long_rid_bad_spki.json", "seal_recovery_mac",
        [js(dict(RECOVERY, rid=LONG, public_spki=compressed, kmac=b64(KMAC)))],
        "an overlong rid and a compressed public key together are bad_point, not too_long: "
        "`mac_fields` judges the key first (ENCRYPTION 4.9, F4 A5)", error("bad_point"))
    put("recovery_mac_fractional_threshold_bad_spki.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=2.5, public_spki=compressed, kmac=b64(KMAC)))],
        "A non-integer threshold is refused before the recovery key is read.", error("bad_input"))
    put("recovery_mac_check_fractional_threshold_bad_spki.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY_SHARES, threshold=2.5, public_spki=compressed, kmac=b64(KMAC), tag=shares_tag))],
        "A recovery check also refuses the threshold before reading the recovery key.", error("bad_input"))
    # a threshold is one byte: 258 is refused, not written as 2 (ENCRYPTION 4.9's u8)
    # the writer builds the statement before it reads the Kmac (F3 A6), so a bad record is the
    # statement's code, not the secret's
    put("recovery_mac_rule_short_kmac.json", "seal_recovery_mac",
        [js(dict(RECOVERY, threshold=2, kmac=SHORT))],
        "a code with a threshold is bad_input before the Kmac is read (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_threshold_over_255.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=258, kmac=b64(KMAC)))],
        "a recovery threshold above 255 is refused, not truncated to a byte (ENCRYPTION 4.9)",
        error("bad_input"))
    # §4.8's rules per kind: a code has no threshold and no holders; a split has 2 <= t <= holders
    # <= 10, and its holders are distinct (one person holding two shares is not two of them)
    put("recovery_mac_code_with_threshold.json", "seal_recovery_mac",
        [js(dict(RECOVERY, threshold=2, kmac=b64(KMAC)))],
        "a code's recovery key has no threshold (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_code_with_holders.json", "seal_recovery_mac",
        [js(dict(RECOVERY, holders=["acc_a"], kmac=b64(KMAC)))],
        "a code's recovery key has no holders (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_shares_no_threshold.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=None, kmac=b64(KMAC)))],
        "a split needs its threshold (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_shares_threshold_one.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=1, kmac=b64(KMAC)))],
        "a split's threshold is at least 2: one holder is no recovery with friends (ENCRYPTION 4.8)",
        error("bad_input"))
    put("recovery_mac_shares_eleven_holders.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=2, holders=[f"acc_{i}" for i in range(11)], kmac=b64(KMAC)))],
        "a split has at most 10 holders, which bounds the subsets a recovering device tries "
        "(ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_shares_duplicate_holder.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=2, holders=["acc_a", "acc_b", "acc_a"], kmac=b64(KMAC)))],
        "a split's holders are distinct: a repeated account would be two of the two needed "
        "(ENCRYPTION 4.8, 1.1)", error("bad_input"))
    # An unpaired UTF-16 surrogate has no UTF-8. The web's encoder would write U+FFFD for it and
    # make this the MAC of two "acc_\ufffd" holders; Rust's JSON parser refuses the escape outright
    # (serde: a lone leading surrogate), so both answer bad_input, for two different reasons.
    put("recovery_mac_surrogate_holder.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, threshold=2, holders=["acc_\ud800", "acc_\ufffd"], kmac=b64(KMAC)))],
        "a lone UTF-16 surrogate has no UTF-8, so it is no statement text at all (ENCRYPTION 4.9)",
        error("bad_input"))

    secret = b64(recovery_secret(SECRET))
    put("recovery_secret.json", "seal_recovery_secret", [js(SECRET)],
        "a recovery secret: label, account, the anchor's epoch and signing key, the private half (ENCRYPTION 4.9)",
        secret)
    put("recovery_secret_decode.json", "seal_recovery_secret_decode", [secret],
        "the same secret back to its four parts (ENCRYPTION 4.9)", SECRET)
    put("recovery_secret_trailing.json", "seal_recovery_secret_decode", [b64(unb64(secret) + b"\x00")],
        "a trailing byte after the private half is refused (ENCRYPTION 4.9)", error("bad_input"))
    wrong = b"chorus-recovery-kez/1\x00" + unb64(secret)[22:]
    put("recovery_secret_wrong_label.json", "seal_recovery_secret_decode", [b64(wrong)],
        "a wrong label is not a recovery secret (ENCRYPTION 4.9)", error("bad_input"))
    # the anchor epoch is u32be (§4.9): its high bit is a value, not a sign
    high = dict(SECRET, anchor_epoch=2 ** 31 + 1)
    high_secret = b64(recovery_secret(high))
    put("recovery_secret_high_epoch.json", "seal_recovery_secret", [js(high)],
        "an anchor epoch above 2^31 keeps its high bit in u32be (ENCRYPTION 4.9)", high_secret)
    put("recovery_secret_decode_high_epoch.json", "seal_recovery_secret_decode", [high_secret],
        "the same secret back: the anchor epoch is unsigned, not a negative number (ENCRYPTION 4.9)", high)
    put("recovery_secret_negative_epoch.json", "seal_recovery_secret",
        [js(dict(SECRET, anchor_epoch=-1))],
        "a negative anchor epoch is refused, not wrapped to 0xffffffff (ENCRYPTION 4.9)", error("bad_input"))
    # the encoder's refusal order is Rust's `RecoverySecret::encode`: the signing key before the
    # private half, so a compressed key and an empty PKCS#8 together are `bad_point`
    put("recovery_secret_bad_spki_empty_pkcs8.json", "seal_recovery_secret",
        [js(dict(SECRET, sign_spki=compressed, private_pkcs8=""))],
        "the signing key is refused before the private half: a compressed SPKI with no PKCS#8 is "
        "bad_point (ENCRYPTION 4.9)", error("bad_point"))
    # F4 A4: the epoch before both keys' text, then the decoded signing key before the private
    # half's text. Each gives two bad arguments at once.
    put("recovery_secret_negative_epoch_bad_spki.json", "seal_recovery_secret",
        [js(dict(SECRET, anchor_epoch=-1, sign_spki=compressed))],
        "a negative anchor epoch is refused before the signing key is read (ENCRYPTION 4.9)",
        error("bad_input"))
    put("recovery_secret_bad_spki_bad_pkcs8.json", "seal_recovery_secret",
        [js(dict(SECRET, sign_spki=compressed, private_pkcs8="not!b64"))],
        "a compressed signing key is refused before the private half's text is decoded: bad_point, "
        "not bad_base64 (ENCRYPTION 4.9)", error("bad_point"))
    # U+FEFF is a character, not a byte-order mark to strip: Rust's `from_utf8` keeps it, so a web
    # decoder that strips it returns another account than the one the record was made for
    bom = dict(SECRET, account="\ufeffacc_vayne")
    put("recovery_secret_decode_bom.json", "seal_recovery_secret_decode", [b64(recovery_secret(bom))],
        "a leading U+FEFF in the account survives decoding: the text is decoded exactly (ENCRYPTION 4.9)",
        bom)

    put("approve_code.json", "seal_approve_code", [obj(a=b64(CODE))],
        "the 10 secret bytes as a person reads them: 16 Crockford characters in four groups (ENCRYPTION 4.9)",
        group4(crockford(CODE)))
    put("approve_code_decode.json", "seal_approve_code_decode", [group4(crockford(CODE)).lower().replace("-", " ")],
        "a typed code back to its bytes, ignoring case, spaces and hyphens (ENCRYPTION 4.9)", b64(CODE))
    put("approve_code_decode_bad.json", "seal_approve_code_decode", ["0000-0000-0000-000"],
        "a code of the wrong length is refused (ENCRYPTION 4.9)", error("bad_code"))
    # Crockford is ASCII (§4.9): three characters outside it whose Unicode upper-case is a symbol
    for name, typed in [
            ("sharp_s", "0000-0000-0000-00\u00df"),      # 'ß'.upper() is 'SS'
            ("dotless_i", "0000-0000-0000-00\u0131"),    # 'ı'.upper() is 'I', which reads as 1
            ("long_s", "0000-0000-0000-00\u017f")]:      # 'ſ'.upper() is 'S'
        put(f"approve_code_decode_{name}.json", "seal_approve_code_decode", [typed],
            "a typed code is ASCII: a character outside Crockford is bad_code, whatever it upper-cases to "
            "(ENCRYPTION 4.9)", error("bad_code"))
    ka = hkdf(CODE, "chorus/v1/approve")
    approve = tag(ka, approve_statement(DEVICE))
    put("approve_tag.json", "seal_approve", [js(dict(DEVICE, a=b64(CODE)))],
        "the approve tag under Ka = HKDF(a, chorus/v1/approve) (ENCRYPTION 4.9)", approve)
    put("approve_check_wrong_code.json", "seal_approve_check",
        [js(dict(DEVICE, a=b64(CODE2), tag=approve))],
        "another code does not make the tag: false", approve == tag(hkdf(CODE2, "chorus/v1/approve"), approve_statement(DEVICE)))
    # the code is 10 bytes (§4.9): nine is `bad_length`, not a shorter key, and a tag is 32 bytes
    put("approve_short_code.json", "seal_approve", [js(dict(DEVICE, a=SHORT_CODE))], LENGTH, error("bad_length"))
    put("approve_check_short_code.json", "seal_approve_check",
        [js(dict(DEVICE, a=SHORT_CODE, tag=approve))], LENGTH, error("bad_length"))
    put("approve_check_short_tag.json", "seal_approve_check",
        [js(dict(DEVICE, a=b64(CODE), tag=SHORT))], LENGTH, error("bad_length"))
    put("approve_long_id_bad_spki.json", "seal_approve",
        [js(dict(DEVICE, device_id=LONG, seal_spki=compressed, a=b64(CODE)))],
        "an overlong device id and a compressed seal key together are bad_point, not too_long: "
        "`ApproveTag::statement` judges the key first (ENCRYPTION 4.9, F4 A5)", error("bad_point"))

    holder = dict(DEVICE, holder="acc_friend")
    request = tag(ka, request_statement(holder))
    put("request_tag.json", "seal_request", [js(dict(holder, a=b64(CODE)))],
        "a request tag with the holder's account id last in its statement (ENCRYPTION 4.9)", request)
    put("request_check_other_holder.json", "seal_request_check",
        [js(dict(holder, a=b64(CODE), tag=tag(ka, request_statement(dict(holder, holder="acc_other")))))],
        "another holder's request does not check under this one: false",
        False)
    put("request_short_code.json", "seal_request", [js(dict(holder, a=SHORT_CODE))], LENGTH, error("bad_length"))
    put("request_long_id_bad_spki.json", "seal_request",
        [js(dict(holder, device_id=LONG, seal_spki=compressed, a=b64(CODE)))],
        "the request's seal key is checked before the overlong device id (ENCRYPTION 4.9)",
        error("bad_point"))

    proof = tag(ka, proof_statement(PROOF))
    put("proof_tag.json", "seal_proof", [js(dict(PROOF, a=b64(CODE)))],
        "the proof: the approved root's kid and signing key under the device's code (ENCRYPTION 4.9)", proof)
    put("proof_check_wrong_root.json", "seal_proof_check",
        [js(dict(PROOF, a=b64(CODE), tag=tag(ka, proof_statement(dict(PROOF, root_kid=KID(0x71))))))],
        "a proof for another root does not check: false", False)
    put("proof_short_code.json", "seal_proof", [js(dict(PROOF, a=SHORT_CODE))], LENGTH, error("bad_length"))
    put("proof_long_kid_bad_spki.json", "seal_proof",
        [js(dict(PROOF, root_kid=LONG, sign_spki=compressed, a=b64(CODE)))],
        "the proof's signing key is checked before the overlong root kid (ENCRYPTION 4.9)",
        error("bad_point"))

    # The recovery code (\u00a74.9, D-342): twelve BIP-39 English words for 16 secret bytes and a
    # four-bit checksum. The canonical string is lowercase, single ASCII spaces, nothing around it.
    secret = bytes(range(16))
    put("recovery_code_encode.json", "seal_recovery_code", [b64(secret)],
        "the code for bytes 00 to 0f: twelve BIP-39 English words, single spaces (ENCRYPTION 4.9)",
        recovery_code(secret))
    put("recovery_code_all_zero.json", "seal_recovery_code", [b64(bytes(16))],
        "all-zero s is eleven \"abandon\" and \"about\" (ENCRYPTION 4.9, 11.2)", recovery_code(bytes(16)))
    put("recovery_code_all_ff.json", "seal_recovery_code", [b64(bytes([0xFF] * 16))],
        "all-ff s is eleven \"zoo\" and \"wrong\" (ENCRYPTION 4.9, 11.2)", recovery_code(bytes([0xFF] * 16)))
    put("recovery_code_decode.json", "seal_recovery_code_decode", [recovery_code(bytes(16))],
        "the canonical string back to its 16 secret bytes (ENCRYPTION 4.9)", b64(bytes(16)))
    messy = "  " + "\t".join(recovery_code(bytes(16)).upper().split(" ")) + " \n"
    assert decode_recovery_code(messy) == bytes(16)
    put("recovery_code_decode_messy.json", "seal_recovery_code_decode", [messy],
        "uppercase, tabs and spaces around the words: A-Z folds to a-z and ASCII whitespace splits "
        "(ENCRYPTION 4.9)", b64(bytes(16)))
    zero_words = recovery_code(bytes(16)).split(" ")
    # one word whose low bit differs keeps the secret's bits and breaks the checksum, deterministically
    flipped = WORDS[WORDS.index(zero_words[11]) ^ 1]
    # §11.2 names "a leading U+FEFF": JS's `String.prototype.trim` strips U+FEFF, U+00A0 and U+3000
    # at the ends (and Python's `.strip()` also strips U+0085), so the boundary matters and not only
    # the between-words cases above
    for edge, lead in [("leading_bom", "\ufeff"), ("leading_no_break_space", "\u00a0"),
                       ("leading_ideographic_space", "\u3000")]:
        assert_typo(lead + recovery_code(bytes(16)))
        put("recovery_code_decode_" + edge + ".json", "seal_recovery_code_decode", [lead + recovery_code(bytes(16))],
            "a leading " + {"leading_bom": "U+FEFF", "leading_no_break_space": "U+00A0",
                            "leading_ideographic_space": "U+3000"}[edge] +
            " is part of the first token, not whitespace to trim (ENCRYPTION 4.9)", error("typo"))
    for name, typed, why in [
            ("recovery_code_decode_typo", " ".join(zero_words[:11] + [flipped]),
             "a word whose low bit differs changes only the four checksum bits, which no longer match"),
            ("recovery_code_decode_malformed", " ".join(zero_words[:11]),
             "eleven words is not a code"),
            ("recovery_code_decode_thirteen_words", recovery_code(bytes(16)) + " zoo",
             "thirteen words is not a code"),
            ("recovery_code_decode_unknown_word", "zzz " + " ".join(zero_words[1:]),
             "a word that is not in the list is a typo"),
            ("recovery_code_decode_no_break_space", recovery_code(bytes(16)).replace(" ", "\u00a0", 1),
             "a no-break space is part of a token, so that token is not a word"),
            ("recovery_code_decode_next_line", recovery_code(bytes(16)).replace(" ", "\u0085", 1),
             "U+0085 is not one of the five ASCII whitespace code points"),
            ("recovery_code_decode_bom", recovery_code(bytes(16)).replace(" ", "\ufeff", 1),
             "U+FEFF is part of a token, not a separator"),
            ("recovery_code_decode_ideographic_space", recovery_code(bytes(16)).replace(" ", "\u3000", 1),
             "an ideographic space is part of a token"),
            ("recovery_code_decode_fullwidth",
             recovery_code(bytes([0x4F] * 16)).replace("stable", "st\uff41ble", 1),
             "a full-width letter is not its ASCII letter: no NFKD, no case folding"),
            ("recovery_code_decode_kelvin",
             recovery_code(bytes([0x4F] * 16)).replace("kidney", "\u212aidney", 1),
             "the Kelvin sign lowercases to k under Unicode folding; it is not k here")]:
        assert_typo(typed)
        put(name + ".json", "seal_recovery_code_decode", [typed], why, error("typo"))
    put("fingerprint.json", "seal_fingerprint", [obj(account="acc_vayne", sign_spki=G5_SPKI)],
        "the fingerprint: SHA-512 of the account and the pinned signing key, 12 groups of five digits "
        "(ENCRYPTION 4.7)", fingerprint(dict(account="acc_vayne", sign_spki=G5_SPKI)))
    # One refusal order (§4.9 as the E2 design reads it): the statement and every public input
    # first, then the tag, then the secret. Each of these gives two bad arguments at once, and both
    # sides must answer the same code.
    put("root_mac_check_bad_spki_short_kmac.json", "seal_root_mac_check",
        [js(dict(bad, kmac=SHORT, roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=tag1))],
        "a bad statement beats a bad Kmac: the root is refused before the secret is read",
        error("bad_point"))
    put("root_mac_check_short_tag_short_kmac.json", "seal_root_mac_check",
        [js(dict(ROOT, kmac=SHORT, roster=ROSTER, revoked=REVOKED, below=epoch1_tag, tag=SHORT))],
        "the tag is public and comes before the secret: a short tag is bad_length, not the Kmac's",
        error("bad_length"))
    put("device_mac_check_bad_spki_short_kmac.json", "seal_device_mac_check",
        [js(dict(DEVICE, seal_spki=compressed, kmac=SHORT, tag=dev_tag))],
        "a bad seal key beats a bad Kmac on the device MAC too", error("bad_point"))
    put("recovery_mac_check_rule_short_kmac.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY, threshold=2, kmac=SHORT, tag=rec_tag))],
        "the record's kind rule is refused before the Kmac is read", error("bad_input"))
    put("linked_check_bad_spki_short_secret.json", "seal_linked_check",
        [js(dict(DEVICE, seal_spki=compressed, link_secret=SHORT_LINK, tag=link))],
        "a bad seal key beats a short Link secret", error("bad_point"))
    put("approve_check_bad_spki_short_code.json", "seal_approve_check",
        [js(dict(DEVICE, seal_spki=compressed, a=SHORT_CODE, tag=approve))],
        "a bad seal key beats a short code: the statement is built before the code is read",
        error("bad_point"))
    put("root_sig_check_other_key_malformed_sig.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki=G4_SPKI, sig=SHORT))],
        "a malformed signature is bad_signature even where the answer would have been false on the "
        "signer's key", error("bad_signature"))
    put("root_sig_check_bad_spki_short_sig.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki="not!b64", sig=SHORT))],
        "the signature is checked before the signing key: bad_signature, not the key's bad_base64 "
        "(ENCRYPTION 4.9)", error("bad_signature"))
    put("root_sig_check_epoch0_bad_spki.json", "seal_root_sig_check",
        [js(dict(ROOT, epoch=0, signer="self", signing_spki="not!b64", sig=SHORT))],
        "the statement is checked first: epoch 0 is bad_input (ENCRYPTION 4.8)", error("bad_input"))
    put("root_fields_epoch0_bad_spki.json", "seal_root_fields",
        [js(dict(ROOT, epoch=0, exchange_spki="not!b64"))],
        "epoch 0 is refused before the key text is decoded (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_rule_bad_spki.json", "seal_recovery_mac",
        [js(dict(RECOVERY, threshold=2, public_spki="not!b64", kmac=b64(KMAC)))],
        "the kind rule is refused before the public key text is decoded (ENCRYPTION 4.8)",
        error("bad_input"))
    put("root_sig_check_other_key_bad_spki.json", "seal_root_sig_check",
        [js(dict(ROOT, signer="self", signing_spki=b64(unb64(G4_SPKI)[:90]), sig=OTHER_KEY_SIG))],
        "a key that is not a canonical point is bad_point before the signer is compared",
        error("bad_point"))
    put("root_sig_bad_spki_bad_pkcs8.json", "seal_root_sig",
        [js(dict(bad, signer="self", signing_pkcs8="not base64!"))],
        "a bad statement beats a bad private key: the statement is built before the key is parsed",
        error("bad_point"))
    # the recovery secret, where the label and each field are read whole before the rest
    put("recovery_secret_decode_one_byte.json", "seal_recovery_secret_decode", [b64(b"\x01")],
        "one byte is a truncation inside the label, so bad_length, not a byte-by-byte bad_input",
        error("bad_length"))
    bad_frame = (b"chorus-recovery-key/1\x00" + lpt(SECRET["account"]) + u32(SECRET["anchor_epoch"])
                 + lp(unb64(compressed)) + u16(0) + b"\x00")
    put("recovery_secret_decode_bad_spki_trailing.json", "seal_recovery_secret_decode", [b64(bad_frame)],
        "a non-canonical signing key is bad_point before the end of the input is judged",
        error("bad_point"))
    empty_pkcs8 = recovery_secret(dict(SECRET, private_pkcs8="")) + b"\x00"
    put("recovery_secret_decode_empty_pkcs8_trailing.json", "seal_recovery_secret_decode",
        [b64(empty_pkcs8)],
        "an empty private half is bad_length before the end of the input is judged",
        error("bad_length"))
    # The lengths Hydrogen's review listed as uncovered: every check that takes a tag, a MAC key or
    # a code has a short one, on each entry point, so a new one cannot skip the rule silently.
    put("token_mac_short_kmac.json", "seal_token_mac", [js(dict(TOKEN, kmac=SHORT))], LENGTH, error("bad_length"))
    put("recovery_mac_short_kmac.json", "seal_recovery_mac",
        [js(dict(RECOVERY_SHARES, kmac=SHORT))], LENGTH, error("bad_length"))
    put("linked_check_short_secret.json", "seal_linked_check",
        [obj(account="acc_vayne", device_id="dev_new", seal_spki=DEVICE_SPKI, link_secret=SHORT_LINK, tag=link)],
        LENGTH, error("bad_length"))
    put("request_check_short_code.json", "seal_request_check",
        [js(dict(holder, a=SHORT_CODE, tag=request))], LENGTH, error("bad_length"))
    put("request_check_short_tag.json", "seal_request_check",
        [js(dict(holder, a=b64(CODE), tag=SHORT))], LENGTH, error("bad_length"))
    put("proof_check_short_code.json", "seal_proof_check",
        [js(dict(PROOF, a=SHORT_CODE, tag=proof))], LENGTH, error("bad_length"))
    put("proof_check_short_tag.json", "seal_proof_check",
        [js(dict(PROOF, a=b64(CODE), tag=SHORT))], LENGTH, error("bad_length"))
    # the same kind rules on the check side, not only the MAC's
    put("recovery_mac_check_code_with_threshold.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY, threshold=2, kmac=b64(KMAC), tag=rec_tag))],
        "a code has no threshold, and a check refuses the record it could not MAC (ENCRYPTION 4.8)",
        error("bad_input"))
    put("recovery_mac_check_shares_no_threshold.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY_SHARES, threshold=None, kmac=b64(KMAC), tag=shares_tag))],
        "a split without a threshold is refused by a check too (ENCRYPTION 4.8)", error("bad_input"))
    put("recovery_mac_check_shares_eleven_holders.json", "seal_recovery_mac_check",
        [js(dict(RECOVERY_SHARES, threshold=2, holders=[f"acc_{i}" for i in range(11)], kmac=b64(KMAC),
                 tag=shares_tag))],
        "at most ten holders, on the check side as well (ENCRYPTION 4.8)", error("bad_input"))
    return PUT


# ---- the three modes ----


def stage1_files():
    """Every fixture whose `fn` this script knows: those are the stage 1 vectors (and no other)."""
    fns = {case["fn"] for case in PUT.values()}
    out = []
    for name in sorted(os.listdir(FIXTURES)):
        if not name.endswith(".json"):
            continue
        try:
            with open(os.path.join(FIXTURES, name), encoding="utf-8") as f:
                fn = json.load(f).get("fn")
        except (OSError, ValueError):
            continue
        if fn in fns:
            out.append(name)
    return out


def stage0_cases():
    """Stage 0 cases shared by the Rust and web adapters, including paired refusals."""
    key = b64(KMAC)
    nonce = b64(bytes(12))
    envelope = {"$s": 1, "k": RK5, "n": nonce, "c": b64(bytes(16))}
    compressed = b64(bytes([2]) + unb64(X1_SPKI)[27:59])
    g5 = unb64(G5_SPKI)
    ecies = dict(ephemeral=b64(bytes([2]) * 32), ephemeral_pkcs8=G5_PKCS8,
                 ephemeral_jwk={"x": b64(g5[27:59]), "y": b64(g5[59:91])},
                 recipient_spki=compressed, nonce="!", secret=key, what="env", to="device:d1")
    cases = [
        ("seal_short_nonce_bad_ad", "seal_seal", [obj(key=key, nonce=SHORT, ad="!", value=None)],
         "The nonce's length is checked before AD is decoded.", error("bad_length")),
        ("multi_bad_content_short_audience", "seal_seal_multi",
         [obj(content_key="!", nonce=nonce, ad="", value=None, audiences=[dict(key=SHORT, wrap_nonce=nonce)])],
         "The content key is decoded before an audience key is checked.", error("bad_base64")),
        ("multi_bad_value_bad_audience", "seal_seal_multi",
         [obj(content_key=key, nonce=nonce, ad="", value=1.5, audiences=[dict(key=key, wrap_nonce="!")])],
         "The value is checked before an audience nonce is decoded.", error("bad_input")),
        ("open_newer_version_short_key", "seal_open", [obj(envelope={"$s": 2}, keys=[SHORT], ad="!")],
         "The envelope version is checked before held keys and AD.", error("newer_version")),
        ("open_short_key_bad_ad", "seal_open", [obj(envelope=envelope, keys=[SHORT], ad="!")],
         "Held key length is checked before AD is decoded.", error("bad_length")),
        ("wrap_short_nonce_bad_secret", "seal_wrap",
         [obj(key=key, nonce=SHORT, secret="!", what="env", to="device:d1")],
         "The nonce's length is checked before the secret is decoded.", error("bad_length")),
        ("ecies_bad_recipient_bad_nonce", "seal_ecies_wrap", [js(ecies)],
         "The recipient point is checked before the nonce is decoded.", error("bad_point")),
        ("verify_bad_key_bad_statement", "seal_verify", [compressed, "!", ROOT_SELF_SIG],
         "The verification key is checked before the statement is decoded.", error("bad_point")),
        ("file_seal_bad_thumb_bad_prefix", "seal_file_seal",
         [obj(file_key=key, thumb="false", prefix="!", plain="")],
         "The thumbnail flag is checked before the prefix is decoded.", error("bad_input")),
        ("file_open_bad_thumb_bad_blob", "seal_file_open", [obj(file_key=key, thumb=None, blob="!")],
         "The thumbnail flag is checked before the blob is decoded.", error("bad_input")),
        ("mac_empty_key", "seal_mac", ["", SHORT],
         "An empty HMAC key is bad_length: Kmac is 32 bytes.", error("bad_length")),
        ("envelope_wide_version", "seal_envelope_check", [js({"$s": 2**53, "n": "!"})],
         "A newer version is reported before a malformed nonce.", error("newer_version")),
        ("envelope_unknown_proto_member", "seal_envelope_check", [js(dict(envelope, __proto__=None))],
         "Every unknown member, including __proto__, is refused.", error("bad_envelope")),
        # lbf4 H1: a fixed-length base64url argument is judged by its length (from the text's length)
        # before its alphabet, as core's `enc::unb64_len` does: "!!" is one byte, so bad_length
        ("b64len_envelope_nonce", "seal_envelope_check", [js({"$s": 1, "n": "!!", "c": b64(bytes(16)), "k": RK5})],
         "A fixed-length field's length is judged from its text before its alphabet.", error("bad_length")),
        ("b64len_envelope_kid", "seal_envelope_check", [js({"$s": 1, "n": nonce, "c": b64(bytes(16)), "k": "!!"})],
         "The key id's length is judged before its alphabet.", error("bad_length")),
        ("b64len_envelope_wrap_kid", "seal_envelope_check",
         [js({"$s": 1, "n": nonce, "c": b64(bytes(16)), "w": [["!!", b64(bytes(60))]]})],
         "A wrap's key id's length is judged before its alphabet.", error("bad_length")),
        ("b64len_envelope_wrap", "seal_envelope_check",
         [js({"$s": 1, "n": nonce, "c": b64(bytes(16)), "w": [[RK5, "!!"]]})],
         "A wrap's length is judged before its alphabet.", error("bad_length")),
        ("b64len_open_nonce", "seal_open",
         [obj(envelope={"$s": 1, "n": "!!", "c": b64(bytes(16)), "k": RK5}, keys=[key], ad="")],
         "The opener judges the nonce's length before its alphabet.", error("bad_length")),
        ("b64len_file_prefix", "seal_file_seal", [obj(file_key=key, thumb=False, prefix="!!", plain="")],
         "A file prefix's length is judged before its alphabet.", error("bad_length")),
        ("b64len_approve_code", "seal_approve_code", [obj(a="!!")],
         "The comparison code's length is judged before its alphabet.", error("bad_length")),
        ("b64len_approve", "seal_approve", [js(dict(DEVICE, a="!!"))],
         "The approve key's code is judged by length before its alphabet.", error("bad_length")),
        ("b64len_device_mac_check_tag", "seal_device_mac_check", [js(dict(DEVICE, kmac=key, tag="!!"))],
         "A tag's length is judged before its alphabet.", error("bad_length")),
        # lbf4 H5: the fingerprint decodes the pinned key before it reads the account
        ("fingerprint_bad_account_bad_spki", "seal_fingerprint", [js({"account": 5, "sign_spki": "!"})],
         "The pinned key's text is decoded before the account is read.", error("bad_base64")),
        # lbf4 opus 1: forms of `$s` a JS reader cannot tell apart from their integer read alike on
        # every reader (`1.0` is 1, `2.0` is 2, u64::MAX rounds to 2^64 in JS and is newer either way)
        ("version_float_one", "seal_envelope_check", ['{"$s":1.0,"n":"!"}'],
         "An integer-valued float version is that integer: 1.0 reads as 1 and the nonce answers.",
         error("bad_base64")),
        ("version_float_two", "seal_envelope_check", ['{"$s":2.0,"n":"!"}'],
         "2.0 is a newer version, as 2 is.", error("newer_version")),
        ("version_u64_max", "seal_envelope_check", ['{"$s":18446744073709551615,"n":"!"}'],
         "The largest u64 is a newer version on every reader (JS rounds it to 2^64).", error("newer_version")),
        ("ad_long_coordinate_bad_bound", "seal_ad",
         [obj(scope="x" * 65536, table="message", row="m1", path="text", bound=[["attachment", True]])],
         "Bound values are read before writing the coordinate lengths.", error("bad_input")),
    ]
    return {
        f"f4_{name}.json": {"fn": fn, "args": args, "description": description, "expect": expect}
        for name, fn, args, description, expect in cases
    }


def main():
    cases = build()
    stage0 = stage0_cases()
    mode = sys.argv[1] if len(sys.argv) > 1 else "--print"
    if mode == "--write":
        for name, case in sorted({**cases, **stage0}.items()):
            out = {k: v for k, v in case.items() if not k.startswith("_")}
            with open(os.path.join(FIXTURES, name), "w", encoding="utf-8", newline="\n") as f:
                json.dump(out, f, indent=2, sort_keys=True, ensure_ascii=False)
                f.write("\n")
        print(f"wrote {len(cases) + len(stage0)} vectors")
        return 0

    computed, ecdsa_only, problems = {}, [], []
    for name, case in cases.items():
        want = {k: v for k, v in case.items() if not k.startswith("_")}
        path = os.path.join(FIXTURES, name)
        if case["_ecdsa"]:
            ecdsa_only.append(name)
        elif case["_partial"]:
            computed[name] = {key: want["expect"][key] for key in case["_computes"]}
        else:
            computed[name] = want["expect"]
        if not os.path.exists(path):
            problems.append(f"{name}: no such vector")
            continue
        with open(path, encoding="utf-8") as f:
            have = json.load(f)
        if have.get("fn") != want["fn"]:
            problems.append(f"{name}: fn differs from the case this script computes")
            continue
        if have.get("args") != want["args"]:
            problems.append(f"{name}: args differ from the case this script computes")
            continue
        if have["expect"] != want["expect"]:
            problems.append(f"{name}: python {want['expect']!r}, vector {have['expect']!r}")

    # a stage 1 vector this script does not know would be one that is only pinned by Rust
    for name in stage1_files():
        # a stage 0 case may use a stage 1 `fn` (the b64len cases): it is compared below instead
        if name not in cases and name not in stage0:
            problems.append(f"{name}: a stage 1 vector this script cannot compute")
    for name, want in stage0.items():
        path = os.path.join(FIXTURES, name)
        if not os.path.exists(path):
            problems.append(f"{name}: no such vector")
            continue
        with open(path, encoding="utf-8") as f:
            if json.load(f) != want:
                problems.append(f"{name}: stage 0 vector differs from this script")

    if problems:
        for p in problems:
            print(p, file=sys.stderr)
        return 1
    if mode == "--check":
        print(f"{len(computed)} stage 1 and {len(stage0)} stage 0 vectors agree with this script; "
              f"{len(ecdsa_only)} are ECDSA only")
        return 0
    json.dump({"files": computed, "ecdsa_only": ecdsa_only, "stage0": sorted(stage0),
               "fns": sorted({c["fn"] for c in cases.values()})},
              sys.stdout, indent=2, sort_keys=True)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
