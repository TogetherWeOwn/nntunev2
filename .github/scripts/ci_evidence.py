"""Find full-suite ci.yml evidence for a main push's tree.

A complete first-attempt ci.yml pass uploads `ci-evidence-<tree>` from ci-ok,
holding a GitHub OIDC token minted in that run. Only GitHub can sign the token,
and its `sha` claim is the commit the run checked out. When that commit's tree
equals this main commit's tree, the run used this commit's own ci.yml, so the
artifact name, the record conditions and the run's result are trustworthy.
Artifact contents, names and run metadata alone are never proof. Any mismatch,
bad signature or lookup error prints no evidence, so the full suite runs.
"""

import base64
import hashlib
import io
import json
import re
import signal
import subprocess
import sys
import urllib.request
import zipfile

WORKFLOW = ".github/workflows/ci.yml"
ISSUER = "https://token.actions.githubusercontent.com"
AUDIENCE = "nntunev2-ci-evidence"
SHA = re.compile(r"[0-9a-f]{40}")
# DER DigestInfo prefix for SHA-256 (RFC 8017 §9.2).
SHA256_INFO = bytes.fromhex("3031300d060960864801650304020105000420")


def api(path, raw=False):
    out = subprocess.run(["gh", "api", "--method", "GET", path],
                         capture_output=True, timeout=20, check=True)
    return out.stdout if raw else json.loads(out.stdout)


def jwks():
    with urllib.request.urlopen(f"{ISSUER}/.well-known/jwks", timeout=20) as response:
        return json.load(response)["keys"]


def unb64(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def verified(token, keys):
    """Claims of an RS256 token signed by one of `keys`, else None."""
    head, body, signature = token.split(".")
    header = json.loads(unb64(head))
    key = [k for k in keys if k.get("kid") == header.get("kid") and k.get("kty") == "RSA"]
    if header.get("alg") != "RS256" or len(key) != 1:
        return None
    n, e = (int.from_bytes(unb64(key[0][part]), "big") for part in ("n", "e"))
    size, value = (n.bit_length() + 7) // 8, int.from_bytes(unb64(signature), "big")
    digest = SHA256_INFO + hashlib.sha256(f"{head}.{body}".encode()).digest()
    if size < len(digest) + 11 or value >= n:
        return None
    # PKCS#1 v1.5: compare the whole encoded block, never parse it.
    block = b"\x00\x01" + b"\xff" * (size - len(digest) - 3) + b"\x00" + digest
    return json.loads(unb64(body)) if pow(value, e, n).to_bytes(size, "big") == block else None


def tree(sha):
    out = subprocess.run(["git", "rev-parse", "--verify", f"{sha}^{{tree}}"],
                         capture_output=True, text=True, timeout=20, check=True).stdout.strip()
    if not SHA.fullmatch(out):
        raise ValueError("invalid tree")
    return out


def reuse(repo, sha):
    """Evidence that this commit's own ci.yml passed the full suite on its tree."""
    digest, keys = tree(sha), jwks()
    name = f"ci-evidence-{digest}"
    for artifact in api(f"repos/{repo}/actions/artifacts?name={name}&per_page=10")["artifacts"][:10]:
        if artifact.get("name") != name or artifact.get("expired"):
            continue
        run_id = int(artifact["workflow_run"]["id"])
        archive = zipfile.ZipFile(io.BytesIO(api(f"repos/{repo}/actions/artifacts/{int(artifact['id'])}/zip", raw=True)))
        claims = verified(archive.read("ci-evidence.jwt").decode().strip(), keys) or {}
        tested = claims.get("sha", "")
        if not (claims.get("iss") == ISSUER and claims.get("aud") == AUDIENCE
                and claims.get("repository") == repo and claims.get("run_id") == str(run_id)
                and claims.get("run_attempt") == "1" and SHA.fullmatch(tested)
                and claims.get("workflow_sha") == tested
                and claims.get("workflow_ref", "").startswith(f"{repo}/{WORKFLOW}@")):
            continue
        # The signed commit, not anything the run wrote, fixes the workflow and tree.
        if api(f"repos/{repo}/git/commits/{tested}")["tree"]["sha"] != digest:
            continue
        run = api(f"repos/{repo}/actions/runs/{run_id}")
        if (run.get("path", "").split("@")[0] == WORKFLOW and run.get("conclusion") == "success"
                and run.get("run_attempt") == 1 and run.get("head_repository", {}).get("full_name") == repo):
            return {"source_run": run_id, "source_event": claims.get("event_name"), "source_ref": claims.get("ref"),
                    "source_tested": tested, "tree": digest}
    return None


def expire(*_):
    raise TimeoutError("evidence lookup deadline")


def main():
    repo, sha = sys.argv[1:]
    # Stay well inside the planner job's deadline; a timeout runs the full suite.
    signal.signal(signal.SIGALRM, expire)
    signal.alarm(90)
    try:
        found = reuse(repo, sha)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, UnicodeError,
            zipfile.BadZipFile, subprocess.SubprocessError) as error:
        print(f"ci-evidence: no evidence ({type(error).__name__})", file=sys.stderr)
        found = None
    print(f"reuse={json.dumps(found, separators=(',', ':')) if found else ''}")


if __name__ == "__main__":
    main()
