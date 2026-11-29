"""Exercise the scoped upload and playback paths against the pinned provider."""

from base64 import b64encode
from hashlib import sha256
import json
from urllib.parse import quote, unquote
import xml.etree.ElementTree as ET

from contract import DIGEST, KEY, OTHER, PATH, bulk_body, require, require_denial
from render import BUCKET, render
from storage import expect_status, xml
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


def request(port, identity, method, target, body=b"", *, extra=(), extra_wire=()):
    headers = signed(method, target, "fixtures.invalid", identity, body, extra)
    with connect(port) as stream:
        stream.sendall(request_bytes(method, target, headers + list(extra_wire), body))
        return response(read_to_close(stream), decode_body=method not in ("HEAD", "DELETE"))


def qualify_serving(stack, storage):
    writer = provision(storage, "synthetic-writer", ["s3:PutObject", "s3:GetObject", "s3:GetObjectVersion",
                                                    "s3:ListMultipartUploadParts"])
    reader = provision(storage, "synthetic-reader", ["s3:GetObjectVersion"])
    stack.config.write_text(render(stack.scoped[0], [KEY], writer=writer[0], reader=reader[0]))
    port = stack.start().port
    mounted = stack.run("exec", "-T", "boundary", "cat", "/etc/caddy/Caddyfile")
    require(mounted == stack.config.read_text(), "mounted serving boundary differs from the render")

    data = b"synthetic provider multipart part" * 10000
    digest = sha256(data).digest()
    checksum = b64encode(digest).decode()
    marker = "a" * 64
    start = request(port, writer, "POST", OTHER + "?uploads=", extra=(
        ("x-amz-checksum-algorithm", "SHA256"), ("x-amz-checksum-type", "COMPOSITE"),
        ("x-amz-meta-nntune-completion", marker),
    ))
    upload = xml(ET.fromstring(expect_status(start, 200, "initiate multipart")), "UploadId")
    require(bool(upload), "initiation returned no upload ID")
    upload = quote(upload, safe="")
    part = request(port, writer, "PUT", OTHER + f"?partNumber=1&uploadId={upload}", data,
                   extra=(("x-amz-checksum-sha256", checksum),))
    expect_status(part, 200, "upload part")
    require(part[1].get("x-amz-checksum-sha256") == [checksum], "upload part checksum mismatch")
    etag, = part[1]["etag"]
    listed = request(port, writer, "GET", OTHER + f"?max-parts=12&part-number-marker=0&uploadId={upload}")
    fields = ET.fromstring(expect_status(listed, 200, "list parts"))
    require((xml(fields, "PartNumber"), xml(fields, "Size"), xml(fields, "ETag"), xml(fields, "ChecksumSHA256"))
            == ("1", str(len(data)), etag, checksum), "listed part does not match the upload receipt")

    completion = (f"<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{etag}</ETag>"
                  f"<ChecksumSHA256>{checksum}</ChecksumSHA256></Part></CompleteMultipartUpload>").encode()
    completed = request(port, writer, "POST", OTHER + "?uploadId=" + upload, completion,
                        extra=(("content-type", "application/xml"),))
    expect_status(completed, 200, "complete multipart upload")
    version, = completed[1]["x-amz-version-id"]
    require(version not in ("", "null"), "completion did not return a version")
    media = OTHER + "?versionId=" + quote(version, safe="")
    head = request(port, writer, "HEAD", OTHER, extra=(("x-amz-checksum-mode", "ENABLED"),))
    composite = b64encode(sha256(digest).digest()).decode() + "-1"
    require(head[0] == 200 and head[1].get("x-amz-checksum-sha256") == [composite]
            and head[1].get("x-amz-checksum-type") == ["COMPOSITE"]
            and head[1].get("x-amz-meta-nntune-completion") == [marker], "completed HEAD did not match")
    require(request(port, writer, "HEAD", media)[1].get("x-amz-version-id") == [version], "versioned HEAD did not match")
    full = request(port, writer, "GET", media)
    require(full[0] == 200 and full[1].get("x-amz-version-id") == [version] and full[2] == data, "writer readback did not match")
    part_range = request(port, reader, "GET", media, extra=(("range", "bytes=11-43"),))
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
    for identity in (reader, writer):
        for method, target in (("GET", "/"), ("GET", BUCKET_PATH + "?versions"),
                               ("GET", BUCKET_PATH + "?uploads"), ("DELETE", media), ("GET", OTHER),
                               ("GET", media + "&versionId=extra"), ("GET", media.replace("/media/", "/%6Dedia/"))):
            require_denial(request(port, identity, method, target), "disallowed serving request")
        require_denial(request(port, identity, "POST", BUCKET_PATH + "?delete", bulk_body(version)), "bulk delete")
    require_denial(request(port, reader, "POST", OTHER + "?uploads="), "reader starts upload")
    require_denial(request(port, reader, "PUT", DIGEST_PATH, page), "reader writes digest")
    require_denial(request(port, reader, "GET", media), "reader unbounded media read")
    require_denial(request(port, reader, "GET", media, extra=(("range", "bytes=1-2,4-5"),)), "reader multipart range")
    require_denial(request(port, stack.scoped, "GET", media, extra=(("range", "bytes=11-43"),)), "cleanup reads media")
    require_denial(request(port, writer, "PUT", DIGEST_PATH, page,
                           extra_wire=(("x-amz-copy-source", PATH),)), "writer copies an object")
    closing = storage.audit_barrier()
    require(closing[:-1] == events and storage.inventory() == expected, "denials reached the provider or changed inventory")
    wrong_secret = reader[0], writer[1]
    denied = request(port, wrong_secret, "GET", media, extra=(("range", "bytes=11-43"),))
    require(denied[0] == 403 and not denied[1].get("x-nntune-boundary"), "provider accepted an invalid reader signature")
