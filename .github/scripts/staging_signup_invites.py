"""Issue short-lived, email-bound browser fixtures on protected staging."""
import errno
import hashlib
import json
import os
import re
import secrets
import subprocess
from urllib.parse import urlsplit

from apply_migration import SESSION_OPTIONS, ApplyError, connection_env
from staging_apply import SECRET_ENV, StagingApplyError, normalize_url

DATABASE = "nntunev2_staging"
# A dedicated, credential-less staging admin issues the fixtures, so the
# journey never depends on a human owner enrolling a staging passkey. It has
# no passkey, and its reserved `.invalid` address cannot receive sign-in
# mail, so nobody can sign in as it. Never re-promoted once demoted.
ISSUER_ID = "staging-signup-issuer"
# Not an address: normalize_email rejects whitespace and a missing "@", so no sign-in
# request (magic link or otherwise) can ever name this account.
ISSUER_EMAIL = "staging signup issuer (no sign-in)"
SEED_MARKER = "staging-signup-issuer-seed"
# Fixed client-side failure classes. Connection errors carry hosts, addresses
# and role names, so only these phrases are ever echoed.
CLIENT_FAILURES = (
    "password authentication failed", "no pg_hba.conf entry", "timeout expired",
    "could not translate host name", "certificate verify failed", "SSL",
    "Connection refused", "too many connections", "does not exist",
)
SQL_ERROR = re.compile(r"ERROR:\s+([0-9A-Z]{5}):\s*([^\n]*)")


class FixtureError(Exception):
    """A fixed, value-free description of the failed check."""


def sql_failure(returncode, stderr):
    """Return the SQLSTATE and primary message, never DETAIL lines or values."""
    match = SQL_ERROR.search(stderr)
    if match:
        message = "".join(ch for ch in match.group(2) if ch.isprintable())[:200]
        return f"SQLSTATE {match.group(1)}: {message}"
    phrase = next((p for p in CLIENT_FAILURES if p in stderr), "unclassified client error")
    return f"psql exit {returncode}, no SQLSTATE ({phrase})"


def run_sql(child, sql):
    try:
        result = subprocess.run(
            ["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only", "--no-align",
             "--set", "ON_ERROR_STOP=1", "--set", "VERBOSITY=verbose", "--set", "SHOW_CONTEXT=never",
             "--single-transaction"],
            input=sql, text=True, capture_output=True, timeout=120,
            env={**child, "PGOPTIONS": SESSION_OPTIONS})
    except subprocess.TimeoutExpired:
        raise FixtureError("psql timed out; the transaction outcome is unknown") from None
    if result.returncode != 0:
        raise FixtureError(sql_failure(result.returncode, result.stderr))
    return result.stdout


def issue_sql(rows):
    return f"""
      WITH seeded AS (
        INSERT INTO public.users (id, email, created_at, role)
        SELECT '{ISSUER_ID}', '{ISSUER_EMAIL}', floor(extract(epoch FROM statement_timestamp()))::bigint, 'admin'
        WHERE current_database() = '{DATABASE}'
          -- Seed at most once ever: a deleted issuer is never recreated.
          AND NOT EXISTS (SELECT 1 FROM public.audit_log
                          WHERE action = 'user.role_changed' AND details @> '{{"seed": "{SEED_MARKER}"}}')
        ON CONFLICT DO NOTHING
        RETURNING id, created_at
      )
      INSERT INTO public.audit_log (user_id, action, ok, source_ip, at, subject_user_id, details)
      SELECT id, 'user.role_changed', TRUE, 'staging-signup-journey', created_at, id,
             jsonb_build_object('new', 'admin', 'via', 'staging-signup-journey', 'seed', '{SEED_MARKER}')
      FROM seeded;
      WITH issuer AS MATERIALIZED (
        SELECT id FROM public.users
        WHERE current_database() = '{DATABASE}' AND id = '{ISSUER_ID}' AND email = '{ISSUER_EMAIL}'
          AND role = 'admin' AND deleting_at IS NULL
          AND NOT EXISTS (SELECT 1 FROM public.webauthn_credentials WHERE user_id = users.id)
        FOR SHARE
      ), issued AS (
        INSERT INTO public.invite_codes (email, code_hash, issued_by, kind, created_at, expires_at)
        SELECT email, hash, id, 'admin', now_secs, now_secs + 2400
        FROM (VALUES {rows}) AS fixture(email, hash) CROSS JOIN issuer
        CROSS JOIN (SELECT floor(extract(epoch FROM statement_timestamp()))::bigint AS now_secs) clock
        RETURNING id, issued_by, created_at
      ), audited AS (
        INSERT INTO public.audit_log (user_id, action, ok, source_ip, at, details)
        SELECT issued_by, 'invite.issued', TRUE, 'staging-signup-journey', created_at,
               jsonb_build_object('invite_id', id, 'via', 'staging-signup-journey')
        FROM issued RETURNING 1
      )
      SELECT (SELECT count(*) FROM issuer) || '|' || (SELECT count(*) FROM audited);
    """


def main():
    if (
        os.environ.get("GITHUB_REPOSITORY") != "TogetherWeOwn/nntunev2"
        or os.environ.get("GITHUB_REF") != "refs/heads/main"
        or os.environ.get("GITHUB_REF_PROTECTED") != "true"
    ):
        raise FixtureError("This fixture belongs to the protected staging journey")
    url = normalize_url(os.environ.get(SECRET_ENV, ""), DATABASE)
    if not urlsplit(url).hostname.endswith(".psdb.cloud"):
        raise FixtureError("Expected the staging PlanetScale host")
    fixtures = [
        {"email": f"e2e-signup-{secrets.token_hex(12)}@example.test", "code": secrets.token_urlsafe(16)}
        # Start and finish fixtures each have an independent Playwright retry.
        for _ in range(4)
    ]
    # Mask before any database output can be echoed.
    for fixture in fixtures:
        for value in fixture.values():
            print(f"::add-mask::{value}", flush=True)
    rows = ", ".join(
        f"('{fixture['email']}', '{hashlib.sha256(fixture['code'].encode()).hexdigest()}')"
        for fixture in fixtures
    )
    counts = run_sql(connection_env(url), issue_sql(rows)).strip().splitlines()
    if counts[-1:] == ["0|0"]:
        raise FixtureError("The dedicated staging issuer is not a live, credential-less admin")
    if counts[-1:] != [f"1|{len(fixtures)}"]:
        raise FixtureError("Expected every fixture invite to be issued and audited")
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
        output.write(f"STAGING_SIGNUP_FIXTURES={json.dumps(fixtures, separators=(',', ':'))}\n")


def describe(exc):
    if isinstance(exc, OSError):
        return errno.errorcode.get(exc.errno, "unknown errno")
    if isinstance(exc, KeyError):
        return f"missing environment variable {exc.args[0]}"
    if isinstance(exc, (ApplyError, FixtureError, StagingApplyError)):
        # Fixed strings or a sanitized SQL failure.
        return str(exc)
    # Other ValueErrors (URL parsing) can quote the secret.
    return "message withheld"


if __name__ == "__main__":
    try:
        main()
    except (ApplyError, FixtureError, KeyError, OSError, StagingApplyError, ValueError) as exc:
        raise SystemExit(
            f"Protected staging signup fixture provisioning failed: {type(exc).__name__}: {describe(exc)}"
        ) from None
