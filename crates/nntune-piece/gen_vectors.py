#!/usr/bin/env python3
import json
import struct

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

SUB = 16 * 1024
LABEL = b"nntune-piece-v2"


def hkdf(salt, ikm, info):
    return HKDF(hashes.SHA256(), 32, salt, info).derive(ikm)


def lp(b):
    return struct.pack(">I", len(b)) + b


def keypair(secret_hex):
    key = ec.derive_private_key(int(secret_hex, 16), ec.SECP256R1())
    return key, key.public_key().public_bytes(Encoding.X962, PublicFormat.UncompressedPoint)


# RFC 5869 test case 1 (first OKM bytes), to show this HKDF is the standard one.
okm = HKDF(hashes.SHA256(), 42, bytes.fromhex("000102030405060708090a0b0c"),
           bytes.fromhex("f0f1f2f3f4f5f6f7f8f9")).derive(bytes.fromhex("0b" * 22))
assert okm.hex().startswith("3cb25f25faacd57a")

# RFC 5903 section 8.1 P-256 keys.
c_sec = "c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433"
s_sec = "c6ef9c5d78ae012a011164acb397ce2088685d8f06bf9be0b283ab46476bee53"
c_key, c_pub = keypair(c_sec)
s_key, s_pub = keypair(s_sec)
assert c_pub[1:9].hex().upper() == "DAD0B65394221CF9"
assert s_pub[1:9].hex().upper() == "D12DFB5289C8D4F8"
shared = c_key.exchange(ec.ECDH(), s_key.public_key())
assert shared == s_key.exchange(ec.ECDH(), c_key.public_key())

play, track, epoch, piece = b"play-0001-aaaa", b"track-0001", 3, 2
salt = bytes(range(0x10, 0x20))
expires = 1796774400
transport = hkdf(play, shared, LABEL + lp(struct.pack(">Q", epoch)) + lp(track) + lp(c_pub) + lp(s_pub))
piece_key = hkdf(salt, transport, LABEL + lp(play) + lp(struct.pack(">Q", epoch)) + lp(struct.pack(">I", piece)))


def header(play, epoch, piece, salt, expires):
    return struct.pack(">BH", 2, len(play)) + play + struct.pack(">QI", epoch, piece) + salt + struct.pack(">Q", expires)


def seal(key, head, pt):
    n = max(1, -(-len(pt) // SUB))
    out = head
    for i in range(n):
        out += AESGCM(key).encrypt(b"\0" * 8 + struct.pack(">I", i), pt[i * SUB:(i + 1) * SUB],
                                   head + struct.pack(">IB", i, i == n - 1))
    return out


def pattern(n):
    return bytes((i * 7 + 3) & 0xFF for i in range(n))


head = header(play, epoch, piece, salt, expires)
sealed = {name: seal(piece_key, head, pattern(n)) for name, n in
          [("empty", 0), ("short", 100), ("two_full", 2 * SUB)]}
H, S = len(head), SUB + 16
two = sealed["two_full"]

geometry = []
for total, ms, probes in [
    (30_000_000, 180_000, [0, 1, 1_000_000, 29_999_999, 30_000_000]),
    (1_000_000, 20_000, [1, 500_000, 1_000_000]),
    (400_000, 5_000, [1, 400_000]),
    (3, 100_000, [1, 2, 3]),
    (18_000_000_000_000_000_000, 3_600_000, [1, 18_000_000_000_000_000_000]),
    # Just under a 10 second boundary, then one just over it that loses a piece
    # if the bytes per piece are rounded up.
    (4_761_818, 239_999, [4_761_818]),
    (20_294_306, 599_999, [20_294_306]),
    (4_041_018, 240_001, [4_041_018]),
]:
    pb = max(1, min(total, total * 10_000 // ms))
    count = min(total, -(-ms // 10_000))
    ns = sorted({0, 1, count - 2, count - 1} & set(range(count)))
    geometry.append({
        "plaintext_bytes": total, "duration_ms": ms, "piece_count": count,
        "ranges": [[n, n * pb, total if n == count - 1 else (n + 1) * pb] for n in ns],
        "first_out_of_range": count,
        "audio_ms": [[b, -(-b * ms // total)] for b in probes],
    })

slot = {"play_id": play.decode(), "epoch": epoch, "piece": piece}
vec = {
    "_generated_by": "crates/nntune-piece/gen_vectors.py (Python cryptography; RFC 5903 section 8.1 keys)",
    "_plaintext": "byte i = (i * 7 + 3) mod 256",
    "geometry": geometry,
    "geometry_invalid": [[0, 1000], [1000, 0]],
    "agreement": {
        "client_scalar": c_sec, "server_scalar": s_sec,
        "client_pub": c_pub.hex(), "server_pub": s_pub.hex(), "shared": shared.hex(),
        "play_id": play.decode(), "epoch": epoch, "track_id": track.decode(),
        "transport": transport.hex(),
    },
    "piece_key": {**slot, "salt": salt.hex(), "derived": piece_key.hex()},
    "sealed": [{"name": k, "plaintext_len": n, "sealed": sealed[k].hex()}
               for k, n in [("empty", 0), ("short", 100), ("two_full", 2 * SUB)]],
    "sealed_header": {**slot, "expires_at": expires, "header_len": H},
    "negative": [
        {"name": "wrong_epoch", "op": "expect_slot", **{**slot, "epoch": epoch + 1}},
        {"name": "wrong_play", "op": "expect_slot", **{**slot, "play_id": "play-0002-aaaa"}},
        {"name": "wrong_piece", "op": "expect_slot", **{**slot, "piece": piece + 1}},
        {"name": "flip_version", "op": "flip", "at": 0},
        {"name": "flip_play_id", "op": "flip", "at": 5},
        {"name": "flip_expires_at", "op": "flip", "at": H - 1},
        {"name": "flip_first_chunk", "op": "flip", "at": H + 7},
        {"name": "flip_last_tag", "op": "flip", "at": len(two) - 1},
        {"name": "truncate_inside_tag", "op": "truncate", "len": len(two) - 1},
        {"name": "truncate_whole_last_chunk", "op": "truncate", "len": H + S},
        {"name": "truncate_header_only", "op": "truncate", "len": H},
        {"name": "truncate_inside_header", "op": "truncate", "len": H - 1},
        {"name": "append_one_byte", "op": "append", "hex": "00"},
        {"name": "append_empty_chunk", "op": "append", "hex": "00" * 16},
        {"name": "swap_chunks", "op": "swap_chunks"},
    ],
}
print(json.dumps(vec, indent=1))
