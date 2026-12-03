"""Verify and decode MusicBrainz Live Data Feed packets for the mirror."""

import bz2
import hashlib
import http.client
import io
import json
import re
import subprocess
import tempfile
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from urllib.parse import urlencode

from check_feed_access import USER_AGENT
from etl import FIELD_COUNTS, decode_copy_text, validate_timestamp
from refresh import SCHEMA_SEQUENCE, RefreshError
from stream_extract import members, read_exact

HOST = "metabrainz.org"
ARCHIVE_LIMIT = 32 << 20
PACKET_TABLES = frozenset(FIELD_COUNTS) - {"recording_gid_redirect", "artist_gid_redirect"}  # ADR 0016
MEMBER_LIMIT = 48 << 20
METADATA = {"TIMESTAMP", "SCHEMA_SEQUENCE", "REPLICATION_SEQUENCE"}
PENDING = {"dbmirror_pending", "dbmirror_pendingdata"}
PENDING_PATHS = {f"mbdump/{name}": name for name in PENDING}
TABLE = re.compile(r'"musicbrainz"\."([a-z0-9_]+)"')
FIELD = re.compile(r'''"([a-zA-Z0-9_]+)"=(?:'((?:''|\\['\\]|\\(?!['\\])|[^'\\])*)')? ''')
ESCAPE = re.compile(r"''|\\['\\]")


@dataclass(frozen=True)
class Change:
    table: str
    operation: str
    key: dict
    values: dict


@dataclass(frozen=True)
class Packet:
    sequence: int
    timestamp: datetime
    digest: str
    changes: tuple[Change, ...]


def fetch(name, token, limit, missing_ok=False):
    conn = http.client.HTTPSConnection(HOST, timeout=20)
    try:
        target = f"/api/musicbrainz/{name}?{urlencode({'token': token})}"
        conn.request("GET", target, headers={"User-Agent": USER_AGENT})
        response = conn.getresponse()
        if response.status == 404 and missing_ok:
            return None
        if response.status == 404:
            raise RefreshError("sequence_gap")
        if response.status != 200:
            raise RefreshError("feed_unavailable")
        body = response.read(limit + 1)
        if len(body) > limit or not body:
            raise RefreshError("feed_response_size")
        return body
    except (OSError, http.client.HTTPException, ValueError):
        raise RefreshError("feed_unavailable") from None
    finally:
        conn.close()


def latest(token):
    try:
        filename = json.loads(fetch("replication-info", token, 4096))["last_packet"]
        match = re.fullmatch(r"replication-([1-9][0-9]{0,11})\.tar\.bz2", filename)
        if match:
            return int(match[1])
    except (KeyError, TypeError, ValueError):
        pass
    raise RefreshError("invalid_feed_metadata")


def verify(archive, signature, keyring, fingerprint, work):
    if not re.fullmatch(r"[A-F0-9]{40}|[A-F0-9]{64}", fingerprint):
        raise RefreshError("invalid_feed_signer")
    try:
        keyring = keyring.resolve(strict=True)
        with tempfile.TemporaryDirectory(dir=work) as directory:
            path = Path(directory)
            (path / "packet").write_bytes(archive)
            (path / "signature").write_bytes(signature)
            result = subprocess.run(
                ["gpgv", "--homedir", directory, "--keyring", str(keyring), "--status-fd", "1",
                 str(path / "signature"), str(path / "packet")],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env={}, timeout=20,
            )
    except (OSError, subprocess.SubprocessError):
        raise RefreshError("signature_verifier_failed") from None
    valid = [line.split() for line in result.stdout.splitlines() if line.startswith(b"[GNUPG:] VALIDSIG ")]
    if result.returncode or len(valid) != 1 or valid[0][-1] != fingerprint.encode():
        raise RefreshError("signature_mismatch")


def download(sequence, token, keyring, fingerprint, work):
    name = f"replication-{sequence}.tar.bz2"
    archive = fetch(name, token, ARCHIVE_LIMIT)
    signature = fetch(name + ".asc", token, 16 << 10)
    verify(archive, signature, keyring, fingerprint, work)
    checksum = fetch(name + ".md5", token, 4096, missing_ok=True)
    if checksum is not None:
        # Some mirrors expose a legacy sidecar. The authenticated signature is
        # required even when the checksum is present.
        match = re.fullmatch(rb"([0-9a-fA-F]{32})(?: [ *]" + re.escape(name.encode()) + rb")?\r?\n?", checksum)
        if not match or match[1].lower().decode() != hashlib.md5(archive, usedforsecurity=False).hexdigest():
            raise RefreshError("checksum_mismatch")
    return decode_packet(sequence, archive)


def packet_members(archive):
    found = {}
    with bz2.BZ2File(io.BytesIO(archive)) as source:
        for member in members(source):
            name = PENDING_PATHS.get(member.name, member.name)
            if member.isdir() or name in found or name not in METADATA | PENDING | {"COPYING", "README"}:
                raise ValueError("unexpected replication archive member")
            limit = MEMBER_LIMIT if name in PENDING else 64 << 10
            if not 0 <= member.size <= limit:
                raise ValueError("replication archive member too large")
            found[name] = read_exact(source, member.size)
    if not (METADATA | PENDING) <= found.keys():
        raise ValueError("missing replication archive member")
    return found


def copy_rows(blob, columns):
    if blob and not blob.endswith(b"\n"):
        raise ValueError("incomplete COPY row")
    for row in io.BytesIO(blob):
        fields = row[:-1].decode().split("\t")
        if len(fields) != columns or b"\0" in row:
            raise ValueError("invalid COPY row")
        yield fields


def unpack(text):
    text = decode_copy_text(text)
    fields = {}
    position = 0
    while position < len(text):
        match = FIELD.match(text, position)
        if match is None or match[1] in fields:
            raise ValueError("invalid packed field")
        fields[match[1]] = None if match[2] is None else ESCAPE.sub(lambda m: m[0][-1], match[2])
        position = match.end()
    if not fields:
        raise ValueError("empty packed data")
    return fields


def changes(pending, pending_data):
    operations = {}
    last_in_transaction = {}
    for raw_id, qualified, operation, xid in copy_rows(pending, 4):
        sequence = int(raw_id)
        if sequence <= 0 or sequence in operations or operation not in {"i", "u", "d"}:
            raise ValueError("invalid pending operation")
        transaction = int(xid)
        table = TABLE.fullmatch(decode_copy_text(qualified))
        allowed = table[1] if table and table[1] in PACKET_TABLES else None
        operations[sequence] = (transaction, allowed, operation)
        last_in_transaction[transaction] = max(last_in_transaction.get(transaction, 0), sequence)

    data = {}
    for raw_id, flag, payload in copy_rows(pending_data, 3):
        sequence = int(raw_id)
        if sequence not in operations or flag not in ("t", "f"):
            raise ValueError("invalid pending data")
        if operations[sequence][1] is not None:
            fields = data.setdefault(sequence, {})
            if flag in fields:
                raise ValueError("duplicate pending data")
            fields[flag] = unpack(payload)

    # SeqId is allocation order. Upstream replays the transactions in the
    # order of their last SeqId, then the changes within each transaction.
    ordered = sorted(operations, key=lambda seq: (last_in_transaction[operations[seq][0]], seq))
    for sequence in ordered:
        _, table, operation = operations[sequence]
        if table is None:
            continue
        fields = data.get(sequence, {})
        if fields.keys() != {"i": {"f"}, "u": {"t", "f"}, "d": {"t"}}[operation]:
            raise ValueError("missing or unexpected pending data")
        yield Change(table, operation, fields.get("t", {}), fields.get("f", {}))


def decode_packet(sequence, archive):
    try:
        files = packet_members(archive)
        if files["REPLICATION_SEQUENCE"].strip() != str(sequence).encode():
            raise RefreshError("sequence_gap")
        if files["SCHEMA_SEQUENCE"].strip() != str(SCHEMA_SEQUENCE).encode():
            raise RefreshError("schema_sequence_change")
        timestamp = datetime.fromisoformat(validate_timestamp(files["TIMESTAMP"].decode().strip()))
        return Packet(sequence, timestamp, hashlib.sha256(archive).hexdigest(),
                      tuple(changes(files["dbmirror_pending"], files["dbmirror_pendingdata"])))
    except (EOFError, OSError, UnicodeError, ValueError):
        raise RefreshError("invalid_replication_packet") from None
