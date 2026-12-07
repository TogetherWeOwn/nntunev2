"""Direct HTTPS leg of Velmora's Kofra smoke, for NNTune's production Environment."""

import base64
import hashlib
import http.client
import math
import os
import random
import re
import signal
import sys
import time
import uuid
from contextlib import closing
from urllib.parse import quote, urlencode, urlsplit
from xml.etree import ElementTree as ET

HOST = "s3.kofra.app"
ORIGIN = f"https://{HOST}"
BUCKET, REGION = "nntune-prod", "us-east-1"
PART_SIZE = 5 * 1024 * 1024
OBJECTS = ("single.bin", "multi.bin.enc", "ro-write-denial")
CONTENT_TYPE = "application/octet-stream"
SAMPLES = 40


class ProofError(Exception):
    pass


def require(condition, label):
    if not condition:
        raise ProofError(label)


def step(label, check, *args, **kwargs):
    started, status = time.monotonic(), "FAIL"
    try:
        result = check(*args, **kwargs)
        status = "PASS"
        return result
    finally:
        print(f"| {label} | {status} | {(time.monotonic() - started) * 1000:.1f} |", flush=True)


def credentials(env):
    require(tuple(env.get(f"KOFRA_S3_{part}") for part in ("ENDPOINT", "BUCKET", "REGION"))
            == (ORIGIN, BUCKET, REGION), "Kofra production target differs")
    pairs = {
        role: tuple(env.get(f"KOFRA_S3_{role}_{part}", "") for part in ("ACCESS_KEY_ID", "SECRET_ACCESS_KEY"))
        for role in ("RW", "RO")
    }
    for key_id, secret in pairs.values():
        require(re.fullmatch(r"[A-Za-z0-9]{1,128}", key_id) and re.fullmatch(r"[!-~]{1,256}", secret),
                "A production S3 pair is missing or malformed")
    require(all(a != b for a, b in zip(pairs["RW"], pairs["RO"])), "Production S3 pairs must be distinct")
    return pairs


def signed_request(method, url, body, headers, pair, presigned):
    from botocore.auth import S3SigV4Auth, S3SigV4QueryAuth
    from botocore.awsrequest import AWSRequest
    from botocore.credentials import Credentials

    creds = Credentials(*pair)
    request = AWSRequest(method=method, url=url, data=body, headers=headers)
    signer = (S3SigV4QueryAuth(creds, "s3", REGION, expires=60) if presigned
              else S3SigV4Auth(creds, "s3", REGION))
    signer.add_auth(request)
    return request


class Probe:
    def __init__(self, pairs, prefix, audio):
        self.pairs = pairs
        self.prefix = prefix
        self.audio = audio
        self.connection = http.client.HTTPSConnection(HOST, timeout=15)

    def call(self, method, status, name="", *, query=None, body=None, headers=None, role="RW",
             presigned=False, error=None):
        path = f"/{BUCKET}" + (f"/{self.prefix}{name}" if name else "")
        url = ORIGIN + path + (f"?{urlencode(query, quote_via=quote)}" if query else "")
        signed = signed_request(method, url, body, {"Accept-Encoding": "identity", **(headers or {})},
                                self.pairs[role], presigned)
        uri = urlsplit(signed.url)
        target = uri.path + (f"?{uri.query}" if uri.query else "")
        started = time.monotonic()
        try:
            self.connection.request(method, target, body=body, headers=dict(signed.headers))
            with self.connection.getresponse() as response:
                first = response.read(1)
                elapsed = (time.monotonic() - started) * 1000
                limit = 12 * 1024 * 1024 if method == "GET" and name else 256 * 1024
                data = first + response.read(limit)
                require(len(data) <= limit, "S3 response exceeded the probe size bound")
                require(response.status == status, f"{role} {method} {name or 'listing'}: "
                        f"expected HTTP {status}, received HTTP {response.status}")
                if error:
                    require(ET.fromstring(data).findtext("{*}Code") == error, f"Expected S3 error {error}")
                return response.headers, data, elapsed
        except (OSError, http.client.HTTPException):
            self.connection.close()
            raise ProofError(f"{role} {method} {name or 'listing'}: HTTPS request failed") from None

    def listing(self, uploads=False):
        query = {"uploads": ""} if uploads else {"list-type": "2"}
        query["prefix"] = self.prefix
        _, body, _ = self.call("GET", 200, query=query)
        root = ET.fromstring(body)
        item = "Upload" if uploads else "Contents"
        expected = "ListMultipartUploadsResult" if uploads else "ListBucketResult"
        require(root.tag.split("}")[-1] == expected and root.findtext("{*}IsTruncated") == "false"
                and root.findtext("{*}Bucket" if uploads else "{*}Name") == BUCKET
                and root.findtext("{*}Prefix") == self.prefix,
                "Incomplete or unexpected S3 listing")
        return root.findall(f"{{*}}{item}")

    def empty(self):
        return not (self.listing() or self.listing(uploads=True))

    def unversioned(self):
        _, body, _ = self.call("GET", 200, query={"versioning": ""})
        config = ET.fromstring(body)
        require(config.tag.split("}")[-1] == "VersioningConfiguration" and len(config) == 0,
                "Bucket versioning must be confirmed unset before writing synthetic objects")

    def abort_uploads(self):
        for upload in self.listing(uploads=True):
            key, upload_id = upload.findtext("{*}Key"), upload.findtext("{*}UploadId")
            require(key == self.prefix + OBJECTS[1] and upload_id, "Unexpected multipart upload under probe prefix")
            self.call("DELETE", 204, OBJECTS[1], query={"uploadId": upload_id})

    def cleanup(self):
        self.connection.close()
        failed = False
        try:
            self.abort_uploads()
        except (ProofError, ET.ParseError):
            failed = True
        for name in OBJECTS:
            try:
                self.call("DELETE", 204, name)
                self.call("HEAD", 404, name, role="RO")
            except ProofError:
                failed = True
        require(self.empty() and not failed, "Cleanup could not verify zero fixtures and multipart uploads")

    def multipart(self):
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        name = OBJECTS[1]
        _, data, _ = self.call("POST", 200, name, query={"uploads": ""},
                               headers={"Content-Type": CONTENT_TYPE, "x-amz-checksum-algorithm": "SHA256"})
        upload_id = ET.fromstring(data).findtext("{*}UploadId")
        require(upload_id, "Multipart initiation did not return an upload ID")
        manifest = ET.Element("CompleteMultipartUpload")
        cipher = AESGCM(AESGCM.generate_key(bit_length=256))
        parts, digests = [], bytearray()
        for number, payload in enumerate((self.audio[:PART_SIZE], self.audio[PART_SIZE:]), 1):
            nonce = os.urandom(12)
            encrypted = nonce + cipher.encrypt(nonce, payload, number.to_bytes(4, "big"))
            parts.append(encrypted)
            digest = hashlib.sha256(encrypted).digest()
            digests.extend(digest)
            checksum = base64.b64encode(digest).decode("ascii")
            headers, _, _ = self.call("PUT", 200, name, query={"partNumber": number, "uploadId": upload_id},
                                      body=encrypted, headers={"x-amz-checksum-sha256": checksum})
            require(headers.get("ETag") and headers.get("x-amz-checksum-sha256", checksum) == checksum,
                    "Multipart part receipt differs")
            part = ET.SubElement(manifest, "Part")
            ET.SubElement(part, "PartNumber").text = str(number)
            ET.SubElement(part, "ETag").text = headers["ETag"]
            ET.SubElement(part, "ChecksumSHA256").text = checksum
        _, data, _ = self.call("POST", 200, name, query={"uploadId": upload_id}, body=ET.tostring(manifest),
                               headers={"Content-Type": "application/xml", "x-amz-checksum-type": "COMPOSITE",
                                        "If-None-Match": "*"})
        result, checksum = ET.fromstring(data), base64.b64encode(hashlib.sha256(digests).digest()).decode()
        require(result.tag.split("}")[-1] == "CompleteMultipartUploadResult"
                and result.findtext("{*}ChecksumSHA256") == f"{checksum}-{len(parts)}",
                "Multipart completion did not confirm the composite SHA-256")
        return cipher, parts

    def get(self, name, expected, presigned=False):
        headers, body, _ = self.call("GET", 200, name, role="RO", presigned=presigned)
        require(headers.get("Content-Length") == str(len(expected)) and body == expected,
                "Full GET differs from the fixture")

    def head(self, name, size):
        headers, body, _ = self.call("HEAD", 200, name, role="RO")
        require(headers.get("Content-Length") == str(size) and headers.get("Content-Type") == CONTENT_TYPE
                and not body, "HEAD metadata differs")

    def ranged(self, name, expected, start, end, value, presigned=False):
        headers, body, elapsed = self.call("GET", 206, name, headers={"Range": value},
                                           role="RO", presigned=presigned)
        require(headers.get("Content-Range") == f"bytes {start}-{end}/{len(expected)}"
                and headers.get("Content-Length") == str(end - start + 1)
                and headers.get("Accept-Ranges") == "bytes" and body == expected[start:end + 1],
                "Ranged GET headers or bytes differ from the fixture")
        return body, elapsed

    def decrypt(self, name, cipher, parts, encrypted):
        offset, plaintext = 0, bytearray()
        for number, part in enumerate(parts, 1):
            end = offset + len(part) - 1
            body, _ = self.ranged(name, encrypted, offset, end, f"bytes={offset}-{end}")
            plaintext.extend(cipher.decrypt(body[:12], body[12:], number.to_bytes(4, "big")))
            offset = end + 1
        require(plaintext == self.audio, "Ranged AES-GCM multipart plaintext differs")

    def exercise(self):
        single, multi, denied = OBJECTS
        conditional = {"Content-Type": CONTENT_TYPE, "If-None-Match": "*"}
        step("RW PUT 200", self.call, "PUT", 200, single, body=self.audio, headers=conditional)
        step("RW PUT 412 PreconditionFailed", self.call, "PUT", 412, single,
             body=b"conflict", headers=conditional, error="PreconditionFailed")
        step("RO PUT 403 AccessDenied", self.call, "PUT", 403, denied,
             body=b"read-only write must fail", headers=conditional, role="RO", error="AccessDenied")
        step("HEAD 404 for the denied write", self.call, "HEAD", 404, denied)
        step("RO DELETE 403 AccessDenied", self.call, "DELETE", 403, single, role="RO", error="AccessDenied")
        step("RO multipart initiation 403 AccessDenied", self.call, "POST", 403, multi, query={"uploads": ""},
             role="RO", error="AccessDenied")
        cipher, parts = step("AES-256-GCM multipart with per-part SHA-256", self.multipart)
        encrypted = b"".join(parts)
        checks, timings = [], {}
        before, after = PART_SIZE - 32768, PART_SIZE + 32767
        for name, expected in ((single, self.audio), (multi, encrypted)):
            step(f"RO HEAD {name}", self.head, name, len(expected))
            step(f"RO full GET {name}", self.get, name, expected)
            for start, end, value in ((0, 1, "bytes=0-1"), (before, after, f"bytes={before}-{after}"),
                                      (len(expected) - 4096, len(expected) - 1, "bytes=-4096")):
                step(f"RO GET 206 {name} {value}", self.ranged, name, expected, start, end, value)
                checks.append((name, expected, (start, end, value)))
                timings[f"{name} {value}"] = []
        step("Authenticated multipart ranged decrypt", self.decrypt, multi, cipher, parts, encrypted)
        step("Presigned full GET", self.get, single, self.audio, presigned=True)
        step("Presigned GET 206", self.ranged, single, self.audio, 0, 1, "bytes=0-1", presigned=True)
        for _ in range(SAMPLES):
            for name, expected, selection in checks:
                _, elapsed = self.ranged(name, expected, *selection)
                timings[f"{name} {selection[2]}"].append(elapsed)
        return timings


def measure(probe):
    step("Bucket versioning unset", probe.unversioned)
    require(probe.empty(), "Probe prefix was not empty before mutation")
    try:
        return probe.exercise()
    finally:
        step("Delete fixtures and verify empty object and upload listings", probe.cleanup)


def print_timings(timings):
    print("\n| Warm range | Requests | p50 ms | p95 ms |\n| --- | ---: | ---: | ---: |")
    for label, samples in timings.items():
        ordered = sorted(samples)
        p50, p95 = (ordered[math.ceil(p * len(ordered)) - 1] for p in (0.50, 0.95))
        print(f"| {label} | {len(ordered)} | {p50:.1f} | {p95:.1f} |")


def main():
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    pairs = credentials(os.environ)
    prefix = f"lanes/nntunesmoke{uuid.uuid4().hex}/outside-cloudflare/"
    print(f"## Production Kofra smoke\n\n`{ORIGIN}/{BUCKET}` · path-style SigV4 · `{REGION}`"
          f"\n\nSynthetic fixture prefix `{prefix}`\n\n| Check | Status | Elapsed ms |"
          "\n| --- | --- | ---: |", flush=True)
    probe = Probe(pairs, prefix, random.Random(912).randbytes(11 * 1024 * 1024))
    with closing(probe.connection):
        timings = measure(probe)
    print("\nWarm time through the first response byte from the GitHub Actions runner.")
    print_timings(timings)


if __name__ == "__main__":
    try:
        main()
    except (Exception, KeyboardInterrupt) as failure:
        # SDK, XML and transport exceptions may contain a signed URL or provider text.
        heading = str(failure) if isinstance(failure, ProofError) else type(failure).__name__
        print(f"\nProduction Kofra smoke failed ({heading}).")
        sys.exit(1)
