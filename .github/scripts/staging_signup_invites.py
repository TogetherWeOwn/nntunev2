"""Issue short-lived, email-bound browser fixtures on protected staging."""
import hashlib
import json
import os
import secrets
from urllib.parse import urlsplit

from apply_migration import ApplyError, connection_env, psql
from staging_apply import SECRET_ENV, StagingApplyError, normalize_url

DATABASE = "nntunev2_staging"


def main():
    if (
        os.environ.get("GITHUB_REPOSITORY") != "TogetherWeOwn/nntunev2"
        or os.environ.get("GITHUB_REF") != "refs/heads/main"
        or os.environ.get("GITHUB_REF_PROTECTED") != "true"
    ):
        raise ValueError("This fixture belongs to the protected staging journey")
    url = normalize_url(os.environ.get(SECRET_ENV, ""), DATABASE)
    if not urlsplit(url).hostname.endswith(".psdb.cloud"):
        raise ValueError("Expected the staging PlanetScale host")
    fixtures = [
        {"email": f"e2e-signup-{secrets.token_hex(12)}@example.test", "code": secrets.token_urlsafe(16)}
        # Start and finish fixtures each have an independent Playwright retry.
        for _ in range(4)
    ]
    rows = ", ".join(
        f"('{fixture['email']}', '{hashlib.sha256(fixture['code'].encode()).hexdigest()}')"
        for fixture in fixtures
    )
    result = psql(
        connection_env(url),
        f"""
          WITH issuer AS MATERIALIZED (
            SELECT id FROM public.users
            WHERE current_database() = '{DATABASE}' AND role = 'admin' AND deleting_at IS NULL
              AND EXISTS (SELECT 1 FROM public.webauthn_credentials WHERE user_id = users.id)
            ORDER BY id LIMIT 1 FOR SHARE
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
          SELECT count(*) FROM audited;
        """,
        single_transaction=True,
    )
    if result.strip() != str(len(fixtures)):
        raise ValueError("Expected an enrolled staging owner to issue the fixtures")
    for fixture in fixtures:
        for value in fixture.values():
            print(f"::add-mask::{value}", flush=True)
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as output:
        output.write(f"STAGING_SIGNUP_FIXTURES={json.dumps(fixtures, separators=(',', ':'))}\n")


if __name__ == "__main__":
    try:
        main()
    except (ApplyError, KeyError, OSError, StagingApplyError, ValueError):
        raise SystemExit("Protected staging signup fixture provisioning failed") from None
