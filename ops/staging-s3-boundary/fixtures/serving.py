"""Exercise the scoped upload and playback paths against the pinned provider."""

from base64 import b64encode
from hashlib import sha256
import json
from urllib.parse import quote, unquote
import xml.etree.ElementTree as ET

from contract import DIGEST, KEY, OTHER, PATH, bulk_body, require, require_denial
from render import BUCKET, render
from storage import absent, deleted, expect_status, present, version_target, xml
from wire import connect, read_to_close, request_bytes, response, signed


BUCKET_PATH = f"/{BUCKET}"
DIGEST_PATH = f"{BUCKET_PATH}/{DIGEST}"


def provision(storage, name, actions):
    policy = {"Version": "2012-10-17", "Statement": [{
        "Effect": "Allow", "Action": actions[0] if len(actions) == 1 else actions,
        "Resource": [f"arn:aws:s3:::{BUCKET}/media/*", f"arn:aws:s3:::{BUCKET}/media-digests/*"],
    }]}
    storage.iam("CreateUser", UserName=name)
    result = storage.iam("CreatePolicy", PolicyName=name, PolicyDocument=json.dumps(policy))
    arn = xml(result, "Arn")
    storage.iam("AttachUserPolicy", UserName=name, PolicyArn=arn)
    attached = storage.iam("ListAttachedUserPolicies", UserName=name)
    require([item.text for item in attached.findall(".//{*}PolicyArn")] == [arn], "serving attachment mismatch")
    version = xml(storage.iam("GetPolicy", PolicyArn=arn), "DefaultVersionId")
    document = xml(storage.iam("GetPolicyVersion", PolicyArn=arn, VersionId=version), "Document")
    require(document is not None and json.loads(unquote(document)) == policy, "serving policy mismatch")
    result = storage.iam("CreateAccessKey", UserName=name)
    return xml(result, "AccessKeyId"), xml(result, "SecretAccessKey")


def request(port, identity, method, target, body=b"", *, extra=(), extra_wire=(),
            protocol="HTTP/1.1", connection="close"):
    headers = signed(method, target, "fixtures.invalid", identity, body, extra)
    with connect(port) as stream:
        stream.sendall(request_bytes(method, target, headers + list(extra_wire), body, protocol, connection=connection))
        return response(read_to_close(stream), decode_body=method not in ("HEAD", "DELETE"))


def verify_render_identities(cleanup, writer, reader):
    for wrong_writer, wrong_reader in ((None, reader), (writer, None), ("", reader), ("bad/id", reader),
                                      (writer, "bad/id"), (cleanup, reader), (writer, cleanup), (writer, writer)):
        try:
            render(cleanup, [KEY], writer=wrong_writer, reader=wrong_reader)
        except ValueError:
            continue
        raise RuntimeError("renderer accepted invalid serving identities")


def deny_bad_framing(port, identity, media, extra):
    for header, value in (("Trailer", "X-Fixture"), ("Expect", "100-continue"), ("Upgrade", "websocket"),
                          ("X-HTTP-Method", "DELETE"), ("X-HTTP-Method-Override", "DELETE"),
                          ("X-Method-Override", "DELETE"), ("X-Forwarded-Prefix", "/other"),
                          ("X-Forwarded-Port", "443")):
        require_denial(request(port, identity, "GET", media, extra=extra, extra_wire=((header, value),)), header)
    require_denial(request(port, identity, "GET", media, b"0\r\n\r\n", extra=extra,
                           extra_wire=(("Transfer-Encoding", "chunked"),)), "chunked GET")
    require_denial(request(port, identity, "GET", media, b"x", extra=extra), "GET with Content-Length: 1")
    require_denial(request(port, identity, "GET", media, extra=extra, protocol="HTTP/1.0"), "HTTP/1.0")
    require_denial(request(port, identity, "GET", media, extra=extra,
                           connection="Authorization, close"), "hop-by-hop Authorization")


def start_upload(port, writer, marker):
    reply = request(port, writer, "POST", PATH + "?uploads=", extra=(
        ("x-amz-checksum-algorithm", "SHA256"), ("x-amz-checksum-type", "COMPOSITE"),
        ("x-amz-meta-nntune-completion", marker),
    ))
    upload = xml(ET.fromstring(expect_status(reply, 200, "initiate multipart")), "UploadId")
    require(bool(upload), "initiation returned no upload ID")
    return upload


def qualify_serving(stack, storage):
    writer = provision(storage, "synthetic-writer", ["s3:PutObject", "s3:GetObject", "s3:GetObjectVersion",
                                                    "s3:ListMultipartUploadParts"])
    reader = provision(storage, "synthetic-reader", ["s3:GetObjectVersion"])
    verify_render_identities(stack.scoped[0], writer[0], reader[0])
    stack.config.write_text(render(stack.scoped[0], [KEY, DIGEST], writer=writer[0], reader=reader[0]))
    boundary = stack.start()
    port = boundary.port
    mounted = stack.run("exec", "-T", "boundary", "cat", "/etc/caddy/Caddyfile")
    require(mounted == stack.config.read_text(), "mounted serving boundary differs from the render")

    data = b"synthetic provider multipart part" * 10000
    digest = sha256(data).digest()
    checksum = b64encode(digest).decode()
    marker = "a" * 64
    upload = quote(start_upload(port, writer, marker), safe="")
    part = request(port, writer, "PUT", PATH + f"?partNumber=1&uploadId={upload}", data,
                   extra=(("x-amz-checksum-sha256", checksum),))
    expect_status(part, 200, "upload part")
    require(part[1].get("x-amz-checksum-sha256") == [checksum], "upload part checksum mismatch")
    etag, = part[1]["etag"]
    listed = request(port, writer, "GET", PATH + f"?max-parts=12&part-number-marker=0&uploadId={upload}")
    fields = ET.fromstring(expect_status(listed, 200, "list parts"))
    for field, expected in (("PartNumber", "1"), ("Size", str(len(data))), ("ETag", etag), ("ChecksumSHA256", checksum)):
        require(xml(fields, field) == expected, f"listed part {field} missing or mismatched")

    completion = (f"<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{etag}</ETag>"
                  f"<ChecksumSHA256>{checksum}</ChecksumSHA256></Part></CompleteMultipartUpload>").encode()
    completed = request(port, writer, "POST", PATH + "?uploadId=" + upload, completion,
                        extra=(("content-type", "application/xml"),))
    expect_status(completed, 200, "complete multipart upload")
    version, = completed[1]["x-amz-version-id"]
    require(version not in ("", "null"), "completion did not return a version")
    media = version_target(version)
    head = request(port, writer, "HEAD", PATH, extra=(("x-amz-checksum-mode", "ENABLED"),))
    composite = b64encode(sha256(digest).digest()).decode() + "-1"
    require(head[0] == 200 and head[1].get("x-amz-checksum-sha256") == [composite]
            and head[1].get("x-amz-checksum-type") == ["COMPOSITE"]
            and head[1].get("x-amz-meta-nntune-completion") == [marker], "completed HEAD did not match")
    require(request(port, writer, "HEAD", media)[1].get("x-amz-version-id") == [version], "versioned HEAD did not match")
    full = request(port, writer, "GET", media)
    require(full[0] == 200 and full[1].get("x-amz-version-id") == [version] and full[2] == data, "writer readback did not match")
    range_header = (("range", "bytes=11-43"),)
    part_range = request(port, reader, "GET", media, extra=range_header)
    require(part_range[0] == 206 and part_range[1].get("x-amz-version-id") == [version]
            and part_range[1].get("content-range") == [f"bytes 11-43/{len(data)}"]
            and part_range[2] == data[11:44], "reader range did not match")

    page = b"synthetic digest page"
    page_checksum = b64encode(sha256(page).digest()).decode()
    put = request(port, writer, "PUT", DIGEST_PATH, page, extra=(("x-amz-checksum-sha256", page_checksum),))
    expect_status(put, 200, "write digest page")
    page_version, = put[1]["x-amz-version-id"]
    page_target = DIGEST_PATH + "?versionId=" + quote(page_version, safe="")
    for identity in (writer, reader):
        stored = request(port, identity, "GET", page_target)
        require(stored[0] == 200 and stored[1].get("x-amz-version-id") == [page_version]
                and stored[2] == page, "digest page readback did not match")

    expected = storage.inventory()
    events = storage.audit_barrier()
    deny_bad_framing(port, writer, media, ())
    deny_bad_framing(port, reader, media, range_header)
    for name, identity, headers in (("reader", reader, range_header), ("writer", writer, ())):
        for method, target, label in (("GET", "/", "list buckets"), ("GET", BUCKET_PATH + "?versions", "list versions"),
                                      ("GET", BUCKET_PATH + "?uploads", "list uploads"), ("DELETE", media, "delete version"),
                                      ("GET", PATH, "read without version"), ("GET", media + "&versionId=extra", "duplicate version"),
                                      ("GET", media.replace("/media/", "/%6Dedia/"), "escaped path"),
                                      ("GET", PATH + "?versionId=%61", "escaped version")):
            require_denial(request(port, identity, method, target, extra=headers), f"{name} {label}")
        require_denial(request(port, identity, "POST", BUCKET_PATH + "?delete", bulk_body(version)), "bulk delete")
    require_denial(request(port, reader, "POST", PATH + "?uploads="), "reader starts upload")
    require_denial(request(port, reader, "PUT", DIGEST_PATH, page), "reader writes digest")
    require_denial(request(port, reader, "HEAD", media), "reader HEAD")
    require_denial(request(port, reader, "GET", page_target, extra=range_header), "reader digest range")
    require_denial(request(port, writer, "PUT", PATH, data), "writer media PUT without part number")
    require_denial(request(port, writer, "PUT", DIGEST_PATH,
                           extra_wire=(("Content-Length", "10000000"),)), "writer oversized body")
    require_denial(request(port, reader, "GET", media), "reader GET without a range")
    require_denial(request(port, reader, "GET", media, extra=(("range", "bytes=11-"),)), "reader open-ended range")
    require_denial(request(port, reader, "GET", media, extra=(("range", "bytes=1-2,4-5"),)), "reader multipart range")
    require_denial(request(port, stack.scoped, "GET", media, extra=(("range", "bytes=11-43"),)), "cleanup reads media")
    require_denial(request(port, stack.scoped, "HEAD", OTHER + "?versionId=" + quote(version, safe="")), "cleanup other key")
    for header, value in (("x-amz-copy-source", PATH), ("x-amz-acl", "public-read"),
                          ("x-amz-grant-full-control", 'id="synthetic"'), ("x-amz-grant-read", 'id="synthetic"'),
                          ("x-amz-grant-read-acp", 'id="synthetic"'), ("x-amz-grant-write", 'id="synthetic"'),
                          ("x-amz-grant-write-acp", 'id="synthetic"'), ("x-amz-object-lock-mode", "COMPLIANCE"),
                          ("x-amz-object-lock-retain-until-date", "2030-01-01T00:00:00Z"),
                          ("x-amz-object-lock-legal-hold", "ON"), ("x-amz-tagging", "fixture=synthetic")):
        require_denial(request(port, writer, "PUT", DIGEST_PATH, page,
                               extra=(("x-amz-checksum-sha256", page_checksum), (header, value))), header)
    closing = storage.audit_barrier()
    require(closing[:-1] == events and storage.inventory() == expected, "denials reached the provider or changed inventory")
    wrong_secret = reader[0], writer[1]
    denied = request(port, wrong_secret, "GET", media, extra=range_header)
    require(denied[0] == 403 and not denied[1].get("x-nntune-boundary"), "provider accepted an invalid reader signature")

    unfinished = start_upload(port, writer, marker)
    unfinished_query = "uploadId=" + quote(unfinished, safe="")
    expect_status(request(port, writer, "PUT", PATH + "?partNumber=1&" + unfinished_query, data,
                          extra=(("x-amz-checksum-sha256", checksum),)), 200, "incomplete upload part")
    require(storage.inventory()[2] == [unfinished], "provisioner did not find the incomplete upload")
    expect_status(storage.s3("DELETE", PATH + "?" + unfinished_query), 204, "provisioner abort by upload ID")
    require(storage.inventory() == expected, "provisioner abort changed completed versions or left an upload")

    for target, pin in ((media, version), (page_target, page_version)):
        present(boundary.request("HEAD", target), pin, "serving-created version present")
        for _ in range(2):
            deleted(boundary.request("DELETE", target), pin, "serving-created version delete")
            absent(boundary.request("HEAD", target), "serving-created version absent")
        absent(storage.s3("HEAD", target), "independent version absence")
    sibling = version_target(storage.sibling)
    present(boundary.request("HEAD", sibling), storage.sibling, "serving cleanup preserved sibling")
    deleted(boundary.request("DELETE", version_target(storage.selected)), storage.selected, "dispose seeded fixture")
    storage.dispose(boundary)
