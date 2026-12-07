#!/usr/bin/env python3
"""API Worker fetch-routing smoke against the CI PostgreSQL service.

Runs the prebuilt bundle (workers/api/build/worker/shim.mjs) under the locked
`wrangler dev --local` with a local Hyperdrive binding to a run-scoped database
created in (and dropped from) the service, migrated from migrations/manifest.toml.
Proves Worker -> PostgreSQL via POST /v1/auth/passkey/login/start (reads the
inserted auth_challenges row back), marker-based magic admission and signup
reaping, plus non-/rest and /rest routing controls.
/rest is checked inert and armed with synthetic credentials. The separate
measurement exercise runs the prebuilt --measurement-bundle entry point.
By default a synthetic API-key Subsonic fixture (synthetic_subsonic_fixture.py) is seeded
into the same disposable database and /rest must stay inert against it (--no-fixture skips;
--mirror-fixture also applies the mirror-target migrations and seeds mb_* rows).

Env: NNTUNE_SMOKE_PG_PASSWORD (required), _HOST (loopback, 127.0.0.1), _PORT (5432),
_USER (postgres), _ADMIN_DB (nntune_ci). Needs node and a host psql client.

    python3 -I workers/api/tests/worker_routing_postgres_smoke.py --measurement-bundle PATH
"""
import argparse, base64, hashlib, hmac, importlib.util, json, os, re, runpy, secrets, shutil, socket, string, subprocess
import sys, tempfile, time, tomllib, urllib.error, urllib.parse, urllib.request
from pathlib import Path
from threading import Event

spec = importlib.util.spec_from_file_location("process_group", Path(__file__).resolve().with_name("process_group.py"))
process_group = importlib.util.module_from_spec(spec)
spec.loader.exec_module(process_group)

spec = importlib.util.spec_from_file_location("acceptance", Path(__file__).resolve().with_name("api_acceptance.py"))
acceptance = importlib.util.module_from_spec(spec)
spec.loader.exec_module(acceptance)

spec = importlib.util.spec_from_file_location("fixture", Path(__file__).resolve().with_name("synthetic_subsonic_fixture.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

ROOT = Path(__file__).resolve().parents[3]
BUNDLE = ROOT / "workers/api/build/worker/shim.mjs"
MANIFEST = ROOT / "migrations/manifest.toml"
WRANGLER_VERSION = "4.170.0"
RP_ID = "example.test"
ORIGIN = f"https://{RP_ID}"
IDENT = re.compile(r"[A-Za-z0-9_]+")
NOT_FOUND = "worker-json"
# Extra member recordings on fixture.REL for the headless cursor sweep (tracks 2 and 3).
HEADLESS_RECORDINGS = ("c1000000-0000-4000-8000-000000000002", "c1000000-0000-4000-8000-000000000003")


class Failure(Exception):
    pass


def check(cond, message):
    if not cond:
        raise Failure(message)


def b64(raw):
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def pg_settings(env):
    check("NNTUNE_SMOKE_PG_PASSWORD" in env, "NNTUNE_SMOKE_PG_PASSWORD is required")
    s = {"host": env.get("NNTUNE_SMOKE_PG_HOST", "127.0.0.1"),
         "port": env.get("NNTUNE_SMOKE_PG_PORT", "5432"),
         "user": env.get("NNTUNE_SMOKE_PG_USER", "postgres"),
         "password": env["NNTUNE_SMOKE_PG_PASSWORD"],
         "admin": env.get("NNTUNE_SMOKE_PG_ADMIN_DB", "nntune_ci")}
    check(s["host"] in ("127.0.0.1", "localhost"), "database host must be loopback")
    check(s["port"].isdigit() and 0 < int(s["port"]) < 65536, "bad port")
    check(IDENT.fullmatch(s["user"]) and IDENT.fullmatch(s["admin"]), "unsafe database identifier")
    return s


def conn_string(s, db):
    pw = urllib.parse.quote(s["password"], safe="")
    return f"postgresql://{s['user']}:{pw}@{s['host']}:{s['port']}/{db}?sslmode=disable"


def wrangler_toml(conn, sha, mirror=False, *, vars_block="", binding="HYPERDRIVE", bundle=BUNDLE):
    check(re.fullmatch(r"[0-9a-f]{40}", sha), "build sha must be 40 lowercase hex")
    check('"' not in conn and "\\" not in conn, "unsupported characters")
    return f'''name = "nntune-api-routing-smoke"
main = {json.dumps(str(bundle), ensure_ascii=False)}
compatibility_date = "2026-10-01"

[vars]
RP_ID = "{RP_ID}"
RP_ORIGIN = "{ORIGIN}"
BUILD_SHA = "{sha}"
# Omit INVITES_REQUIRED to verify that the release Worker enforces invites by default.
# Local stand-in only: the real Hyperdrive cache gate is not exercised here.
HYPERDRIVE_CACHING_DISABLED = "1"
{vars_block}
[[hyperdrive]]
binding = "{binding}"
id = "00000000000000000000000000000000"
localConnectionString = "{conn}"
''' + (f'''
# Mirror fixture only: MB_DB targets the same disposable database as HYPERDRIVE.
[[hyperdrive]]
binding = "MB_DB"
id = "11111111111111111111111111111111"
localConnectionString = "{conn}"
''' if mirror else "")


def dev_vars(fx=None):
    extra = f"SUBSONIC_INDEX_PEPPER='{fixture.pepper_secret(fx)}'\n" if fx else ""
    return (f"SESSION_SECRET_BASE64={b64(secrets.token_bytes(32))}\n"
            f"VAULT_KEK_BASE64={b64(secrets.token_bytes(32))}\nVAULT_KEK_VERSION=1\n" + extra)


def app_migrations():
    with open(MANIFEST, "rb") as fh:
        files = [m["file"] for m in tomllib.load(fh)["migration"] if m["target"] == "app"]
    check(files, "no app-target migrations in manifest")
    for f in files:
        check(Path(f).name == f, "invalid migration filename")
    return files


def classify(status, ctype, body):
    if status == 404 and ctype.split(";")[0].strip().lower() == "text/plain" and body.strip() == "Not Found":
        return "subsonic-text-404"
    try:
        doc = json.loads(body)
    except ValueError:
        return "other"
    if isinstance(doc, dict):
        if status == 200 and isinstance(doc.get("subsonic-response"), dict):
            return "subsonic-envelope"
        if status == 404 and doc.get("code") == "not_found":
            return NOT_FOUND
    return "other"


def check_ping(status, ctype, body):
    check(classify(status, ctype, body) == "subsonic-envelope",
          f"/rest ping: expected HTTP 200 envelope: {status} {body[:100]!r}")
    check(json.loads(body)["subsonic-response"].get("status") == "failed",
          "unauthenticated /rest/ping must fail")


def psql(s, db, sql=None, stdin=None, tuples=False, *, timeout=300, **variables):
    args = [shutil.which("psql") or "psql", "-h", s["host"], "-p", s["port"], "-U", s["user"],
            "-X", "-q", "-v", "ON_ERROR_STOP=1", "-d", db]
    args += ["-A", "-t"] if tuples else []
    for k, v in variables.items():
        args += ["-v", f"{k}={v}"]
    args += ["-c", sql] if sql is not None else []
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "PGPASSWORD": s["password"],
           "PGOPTIONS": "-c search_path=public,pg_catalog", "PGCONNECT_TIMEOUT": "10"}
    p = subprocess.run(args, input=stdin, capture_output=True, text=True, env=env, timeout=timeout)
    check(p.returncode == 0, f"psql failed: {p.stderr.strip()[:300]}")
    return p.stdout.strip()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


def http(method, url, body=None, headers=None, *, response_header="content-type"):
    req = urllib.request.Request(url, data=body, method=method, headers=headers or {})
    try:
        with OPENER.open(req, timeout=30) as r:
            return r.status, r.headers.get(response_header, ""), r.read().decode(errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get(response_header, ""), e.read().decode(errors="replace")


def find_wrangler(explicit):
    found = [Path(explicit)] if explicit else sorted(
        (ROOT / "apps/web/node_modules/.pnpm").glob("wrangler@*/node_modules/wrangler/bin/wrangler.js"))
    check(len(found) == 1 and found[0].is_file(), f"expected exactly one wrangler.js, found {len(found)}")
    pkg = found[0].resolve().parent.parent / "package.json"
    check(json.loads(pkg.read_text()).get("version") == WRANGLER_VERSION, f"wrangler must be {WRANGLER_VERSION}")
    return found[0].resolve()


def check_source_phase_bundle(index):
    check(re.search(r"\bimport\s+source\s+\w+\s+from\s*['\"]\./index_bg\.wasm['\"]", index),
          "generated Worker bundle is missing its source-phase Wasm import")


def prerequisites(args):
    check(os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted",
          "run only on a GitHub-hosted Actions runner with its disposable PostgreSQL service")
    for name in ("DATABASE_URL", "NNTUNE_TEST_APP_DATABASE_URL", "NNTUNE_TEST_MIRROR_DATABASE_URL"):
        check(name not in os.environ, f"{name} is set: external database targets are not accepted")
    check(shutil.which("node") and shutil.which("psql"), "node and psql must be on PATH")
    s = pg_settings(os.environ)
    wrangler = find_wrangler(args.wrangler or os.environ.get("NNTUNE_WRANGLER"))
    check(BUNDLE.is_file() and (BUNDLE.parent.parent / "index_bg.wasm").is_file(),
          "missing prebuilt Worker bundle (worker-build --release -- --locked in workers/api)")
    check_source_phase_bundle((BUNDLE.parent.parent / "index.js").read_text())
    sha = os.environ.get("GITHUB_SHA", "")
    return s, wrangler, sha if re.fullmatch(r"[0-9a-f]{40}", sha) else "0123456789abcdef0123456789abcdef01234567"


def fixture_inert(base, q, fx, mirror):
    """Seeded rows exist, and no fixture scenario reaches them while /rest is inert."""
    want = {"users": 6, "subsonic_credentials": 6, "subscriptions": 5, "library": 3}
    for table, n in {**want, **({"mb_track": 1} if mirror else {})}.items():
        got = q(f"SELECT count(*) FROM {table}")
        check(got.isdigit() and int(got) >= n, f"fixture seed: {table} has {got}, want >= {n}")
    before = q(fixture.snapshot_sql())
    for sc in fixture.SCENARIOS:
        st, ct, b = http("POST" if sc.mutates else "GET", base + fixture.request_path(fx, sc),
                         b"" if sc.mutates else None)
        key = fx.keys[sc.who]
        check(st < 500, f"fixture {sc.name} ({sc.kind}): server error {st}")
        check(not ct.lower().startswith(("audio/", "application/octet-stream")), f"fixture {sc.name}: media served")
        check(key not in b, f"fixture {sc.name}: credential echoed")
        if sc.inert in ("no auth, failed", "failed"):
            check_ping(st, ct, b)
        elif sc.inert == "text 404":
            check(classify(st, ct, b) == "subsonic-text-404", f"fixture {sc.name}: expected 404")
        elif sc.inert == "gone":
            check(st == 410 and b.strip() == "Gone", f"fixture {sc.name}: expected 410 Gone")
    check(q(fixture.snapshot_sql()) == before, "inert /rest changed fixture-observed tables")
    print(f"ok: {len(fixture.SCENARIOS)} synthetic fixture scenarios inert, no row changes", flush=True)


def legacy_vault_cutover(base, q):
    """Exercise both production queries via HTTP on the disposable Worker DB."""
    check(q("""
        SELECT to_regclass('public.provider_vaults') IS NULL
           AND to_regclass('public.vault_test_leases') IS NULL
           AND to_regclass('public.providers') IS NULL
           AND to_regclass('public.user_cache_grants') IS NULL;
    """) == "t", "legacy provider relations still exist in the migrated Worker database")
    q("""
        INSERT INTO users (id, email, created_at, legacy_vault_established) VALUES
            ('smoke-marker', 'marker@example.test', 1, true),
            ('smoke-stale', 'stale@example.test', 1, false);
        INSERT INTO auth_challenges (id, user_id, rp_id, origin, expires_at, purpose)
        VALUES ('smoke-expired', 'smoke-stale', :'rp', :'origin', 2, 'register');
    """, rp=RP_ID, origin=ORIGIN)
    headers = {"content-type": "application/json", "origin": ORIGIN}

    def finish(user, expected):
        # Seed only the synthetic inbox proof, leaving the Worker to decide
        # admission and execute the normal token claim and session transaction.
        token = b64(secrets.token_bytes(32))
        digest = hashlib.sha256(token.encode()).hexdigest()
        now = int(time.time())
        q("""
            INSERT INTO magic_link_tokens (token_hash, user_id, email, issued_at, expires_at)
            SELECT :'hash', id, email, :issued, :expires FROM users WHERE id = :'uid';
        """, hash=digest, uid=user, issued=now, expires=now + 600)
        status, cookie, _ = http("POST", base + "/v1/auth/magic/finish",
                                 json.dumps({"token": token}).encode(), headers,
                                 response_header="set-cookie")
        check(status == expected, f"magic finish for {user}: got {status}, want {expected}")
        admitted = expected == 200
        check(cookie.startswith("__Host-nntune-session=") if admitted else not cookie,
              f"unexpected session cookie outcome for {user}")
        actual = q("""
            SELECT used::text || '/' || (SELECT count(*) FROM sessions WHERE user_id = :'uid')
            FROM magic_link_tokens WHERE token_hash = :'hash';
        """, hash=digest, uid=user)
        check(actual == ("true/1" if admitted else "false/0"), f"unexpected claim/session state for {user}")

    finish("smoke-stale", 401)
    q("UPDATE magic_link_tokens SET expires_at = 2 WHERE user_id = 'smoke-stale';")
    signup = base + "/v1/auth/passkey/register/start"
    request = {"email": "cleanup-trigger@example.test"}
    status, cookie, body = http("POST", signup, json.dumps(request).encode(), headers, response_header="set-cookie")
    check(status == 401 and not cookie and json.loads(body).get("code") == "invalid_invite",
          "release Worker must reject signup without an invite")
    invite = secrets.token_urlsafe(16)
    q("""
        INSERT INTO users (id, email, created_at, role) VALUES ('smoke-owner', 'owner@example.test', 1, 'admin');
        INSERT INTO invite_codes (code_hash, issued_by, kind, email, created_at, expires_at)
        VALUES (:'hash', 'smoke-owner', 'admin', :'email', :now, :now + 600);
    """, hash=hashlib.sha256(invite.encode()).hexdigest(), email=request["email"], now=int(time.time()))
    # Run cleanup before issuing the marker account any token or session.
    status, _, _ = http("POST", signup, json.dumps({**request, "invite_code": invite}).encode(), headers)
    check(status == 200, f"register start for cleanup: got {status}, want 200")
    ids = q("SELECT id FROM users WHERE id IN ('smoke-marker', 'smoke-stale') ORDER BY id;")
    check(ids == "smoke-marker", "cleanup must preserve the marker-only user and reap the stale signup")
    check(q("SELECT count(*) FROM auth_challenges WHERE id = 'smoke-expired';") == "0",
          "cleanup must remove the stale signup's expired challenge")
    finish("smoke-marker", 200)

    print("ok: PostgreSQL marker-only admission and reaping, stale cleanup after provider purge", flush=True)


def default_off_probe(base):
    """Run the real probe transport against the already-running, lease-free Worker."""
    check(re.fullmatch(r"http://127\.0\.0\.1:[0-9]+", base), "probe fixture must use loopback")
    runner = runpy.run_path(str(ROOT / "scripts/subsonic-staging-runner.py"))

    def disposable_curl(argv, **options):
        path = "/rest/getArtists"
        check(argv[-2:] == ("--url", "https://staging.nntune.com" + path),
              "unexpected staging probe destination")
        argv = list(argv)
        argv[argv.index("=https")] = "=http"
        argv[-1] = base + path
        return subprocess.Popen(argv, **options)

    runner["StagingPostTransport"](spawn=disposable_curl).probe_off(
        deadline=time.monotonic() + 10, cancel=Event(),
        access_client_id="fixture-edge-id", access_client_secret="fixture-edge-secret",
    )
    print("ok: default-off release Worker passed the bounded Subsonic probe oracle", flush=True)


def smoke(base, s, db, fx=None, mirror=False):
    q = lambda sql, **v: psql(s, db, stdin=sql, tuples=True, **v)
    status, _, body = http("GET", base + "/healthz")
    check(status == 200 and json.loads(body).get("ok") is True, f"healthz: {status} {body[:160]}")
    for path in ("/api/no-such-route-canary", "/restx", "/restx/ping.view", "/rest-v2/ping.view",
                 "/REST/ping.view", "/v1/rest/ping.view"):
        st, ct, b = http("GET", base + path)
        check(classify(st, ct, b) == NOT_FOUND, f"non-rest control {path}: {st} {ct} {b[:100]!r}")
    check(q("SELECT count(*) FROM auth_challenges") == "0", "fresh database must have no challenges")
    st, _, b = http("POST", base + "/v1/auth/passkey/login/start",
                    json.dumps({"email": f"smoke-{secrets.token_hex(6)}@{RP_ID}"}).encode(),
                    {"content-type": "application/json", "origin": ORIGIN})
    check(st == 200, f"login/start: {st} {b[:160]}")
    cid = json.loads(b).get("challenge")
    check(isinstance(cid, str) and re.fullmatch(r"[A-Za-z0-9_-]{8,256}", cid), "no usable challenge id")
    row = q("SELECT purpose || '|' || rp_id || '|' || coalesce(user_id, 'null') "
            "FROM auth_challenges WHERE id = :'cid'", cid=cid)
    check(row == f"login|{RP_ID}|null", f"challenge row not in PostgreSQL: {row!r}")
    check(int(q("SELECT count(*) FROM auth_rate_limit_slots")) >= 1, "no auth_rate_limit_slots row written")
    print("ok: Worker -> PostgreSQL via auth_challenges + auth_rate_limit_slots", flush=True)
    snap = q("SELECT (SELECT count(*) FROM auth_challenges) || '/' || (SELECT count(*) FROM auth_rate_limit_slots)")
    for path, want in (("/rest/bogus-operation", "subsonic-text-404"), ("/rest/", "subsonic-text-404"),
                       ("/rest", "subsonic-text-404"),
                       ("/rest/getOpenSubsonicExtensions?f=json", "subsonic-envelope"),
                       ("/rest/ping.view?f=json&apiKey=synthetic-invalid", "subsonic-envelope")):
        st, ct, b = http("GET", base + path)
        check(classify(st, ct, b) == want, f"/rest control {path}: want {want}: {st} {ct} {b[:100]!r}")
        if path.startswith("/rest/ping.view?"):
            check_ping(st, ct, b)
    default_off_probe(base)
    after = q("SELECT (SELECT count(*) FROM auth_challenges) || '/' || (SELECT count(*) FROM auth_rate_limit_slots)")
    check(after == snap, "current main /rest changed observed table counts")
    print("ok: /rest claimed by the Subsonic adapter; observed table counts unchanged", flush=True)
    legacy_vault_cutover(base, q)
    if fx:
        # Seed after auth cleanup so unrelated historical fixture users cannot
        # become reaper candidates.
        q(fixture.seed_sql(fx, mirror))
        print("seeded synthetic Subsonic fixture", flush=True)
        fixture_inert(base, q, fx, mirror)


def measurement_fetch(tmp, bundle, wrangler, env, s, db, sha, fx, redact, runner, shared):
    now = int(time.time())
    (tmp / ".dev.vars").write_text(dev_vars(fx) + f"QA_AUTH_TOKEN={shared}\n"
                                   f"SUBSONIC_MEASUREMENT_RUNNER=v1:{now}:{now + 600}:{runner}\n")
    for variant, enabled, entry in (("1", 1, bundle), ("0", 0, bundle), ("release", 1, BUNDLE)):
        extra = f'''QA_CODE_SEAM = "1"
SUBSONIC_MEASUREMENT_STAGE = "staging"
SUBSONIC_MEASUREMENT_ENABLE = "{enabled}"
SUBSONIC_MEASUREMENT_LEASE = "v1:{sha}:{now}:{now + 600}:ci-fixture-active;small,empty,charge-below,charge-exact,charge-over"
'''
        (tmp / f"measurement-{variant}.toml").write_text(wrangler_toml(
            conn_string(s, db), sha, vars_block=extra, binding="SUBSONIC_MEASUREMENT_DB",
            bundle=entry))
    script = Path(__file__).with_name("subsonic_measurement_fetch.cjs")
    proc = subprocess.Popen([shutil.which("node"), "--unhandled-rejections=strict", str(script), str(wrangler), ORIGIN],
                            cwd=tmp, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, start_new_session=True)
    try:
        matching, other = (fx.keys[k] for k in ("active", "grace"))
        output, _ = proc.communicate(json.dumps([matching, other, runner, shared]), timeout=150)
        check(proc.returncode == 0, "measurement Fetch failed:\n" + redact(output)[-4000:])
    except subprocess.TimeoutExpired as err:
        partial = (err.output or b"").decode(errors="replace")
        raise Failure("measurement Fetch timed out:\n" + redact(partial)[-4000:]) from None
    finally:
        process_group.shutdown_process_group(proc)
    used = psql(s, db, "SELECT user_id FROM subsonic_credentials WHERE last_used_at IS NOT NULL ORDER BY user_id",
                tuples=True)
    check(used.splitlines() == ["ci-fixture-active", "ci-fixture-grace"],
          "both armed requests must authenticate against the disposable app database")
    print("ok: release Fetch verifies lease cases, auth, inert defaults, "
          "the 4025/4024/4023 charge triplet and stalled startup", flush=True)


def headless_secrets():
    """Synthetic ntk_ key, its pepper and a play-grant secret for the HEADLESS_PLAYBACK leg."""
    return ("ntk_" + "".join(secrets.choice(string.ascii_letters + string.digits) for _ in range(43)),
            secrets.token_bytes(32), secrets.token_hex(32))


def headless_acceptance(base, s, db, headless):
    """HEADLESS_PLAYBACK on: drive api_acceptance.py's tracks and plays legs with a synthetic ntk_ key."""
    token, pepper, _ = headless
    digest = hmac.new(pepper, token.encode(), hashlib.sha256).hexdigest()
    rel, rec, (rec_b, rec_c) = fixture.REL, fixture.REC, HEADLESS_RECORDINGS
    psql(s, db, stdin=f"""BEGIN;
INSERT INTO users (id, email, created_at) VALUES ('ci-headless', 'ci-headless@example.test', 1700000000);
UPDATE plans SET max_concurrent_streams = 2 WHERE id = 'max';
INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, stripe_subscription_item_id,
  stripe_price_id, plan_id, status, paid_through_at) VALUES ('ci-headless', 'sub_ci_headless', 'cus_ci_headless',
  'si_ci_headless', 'price_ci', 'max', 'active', now() + interval '1 day');
INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids) VALUES
  ('ci-headless-lib', 'ci-job-headless', 'ci-headless', '{rel}', ARRAY['{rec}', '{rec_b}', '{rec_c}']);
INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES
  ('{rec_b}', '{rel}', 'CI Track B', 2, 180000), ('{rec_c}', '{rel}', 'CI Track C', 3, 180000);
INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES
  ('{rel}', '{rec_b}', 1, 2), ('{rel}', '{rec_c}', 1, 3);
INSERT INTO native_rest_credentials (id, user_id, key_prefix, key_hmac, pepper_version, scopes, created_at,
  expires_at, created_from_ip) VALUES ('ci-headless-key', 'ci-headless', '{token[:12]}', '{digest}', 1,
  ARRAY['stream:read', 'library:read'], extract(epoch FROM now())::bigint - 60,
  extract(epoch FROM now())::bigint + 86400, '127.0.0.1');
COMMIT;
""")
    try:
        out = acceptance.run(base, token, rec_b, 2, page_limit=1)
    except (acceptance.Failure, OSError, KeyError, TypeError, ValueError) as err:
        raise Failure(f"headless acceptance: {type(err).__name__}: {err}") from None
    check(out == {"tracks": 3, "stream": "unavailable", "max_streams": 2}, f"headless acceptance: {out}")
    print(f"ok: HEADLESS_PLAYBACK on, ntk_ key acceptance (N1/N2/N3/N6; no local stream origin): {out}", flush=True)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--wrangler")
    ap.add_argument("--no-fixture", action="store_true", help="skip the synthetic Subsonic fixture")
    ap.add_argument("--measurement-bundle", type=Path, help="opt-in measurement Worker shim.mjs")
    ap.add_argument("--mirror-fixture", action="store_true", help="also seed mirror-target tables")
    ap.add_argument("--postgres-service", action="store_true", help="accepted; service mode is the only mode")
    try:
        args = ap.parse_args(argv)
        check(not (args.no_fixture and args.mirror_fixture), "--mirror-fixture needs the fixture")
        if not args.no_fixture:
            check(args.measurement_bundle is not None, "the fixture needs --measurement-bundle")
            args.measurement_bundle = args.measurement_bundle.resolve()
            check(args.measurement_bundle.is_file() and args.measurement_bundle != BUNDLE.resolve(),
                  "the fixture needs a separate opt-in measurement Worker bundle")
        s, wrangler, sha = prerequisites(args)
    except Failure as err:
        print(f"FAIL: {err}", file=sys.stderr)
        return 1
    fx = None if args.no_fixture else fixture.build()
    headless = headless_secrets() if fx and args.mirror_fixture else None
    db = f"nntune_smoke_{secrets.token_hex(6)}"
    tmp = Path(tempfile.mkdtemp(prefix="nntune-routing-smoke-"))
    proc = None
    created = False
    failed = False
    secrets_out = [conn_string(s, db), s["password"]]
    if fx:
        secrets_out += [fixture.pepper_secret(fx), fixture.b64(fx.pepper)] + list(fx.keys.values())
    if headless:
        secrets_out += [headless[0], b64(headless[1]), headless[2]]

    def redact(text):
        for v in secrets_out:
            text = text.replace(v, "<redacted>")
        return text
    try:
        psql(s, s["admin"], "SELECT 1")
        psql(s, s["admin"], f"CREATE DATABASE {db}")
        created = True
        for name in app_migrations():
            print(f"migrate app: {name}", flush=True)
            psql(s, db, stdin=(ROOT / "migrations" / name).read_text())
        if fx and args.mirror_fixture:
            for name in fixture.mirror_files():
                psql(s, db, stdin=(ROOT / "migrations" / name).read_text())
        (tmp / "wrangler.toml").write_text(wrangler_toml(conn_string(s, db), sha, bool(fx and args.mirror_fixture),
                                                         vars_block='HEADLESS_PLAYBACK = "1"\n' if headless else ""))
        (tmp / ".dev.vars").write_text(dev_vars(fx) + (f"NATIVE_REST_PEPPER_BASE64={b64(headless[1])}\n"
                                       f"NATIVE_REST_PEPPER_VERSION=1\nPLAY_GRANT_SECRET={headless[2]}\n" if headless else ""))
        (tmp / "home").mkdir()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(tmp / "home"),
               "WRANGLER_SEND_METRICS": "false", "CI": "1", "NO_COLOR": "1"}
        log = open(tmp / "wrangler.log", "wb")
        proc = subprocess.Popen(
            [shutil.which("node"), str(wrangler), "dev", "--config", str(tmp / "wrangler.toml"), "--local",
             "--ip", "127.0.0.1", "--port", str(port), "--persist-to", str(tmp / "state"),
             "--show-interactive-dev-session=false"],
            cwd=str(tmp), env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        base = f"http://127.0.0.1:{port}"
        tail = lambda: redact("\n".join((tmp / "wrangler.log").read_text(errors="replace").splitlines()[-40:]))
        deadline = time.monotonic() + 180
        while True:
            check(proc.poll() is None, "wrangler exited before readiness:\n" + tail())
            check(time.monotonic() < deadline, "worker not ready in time:\n" + tail())
            try:
                st, _, b = http("GET", base + "/healthz")
            except OSError:
                time.sleep(1)
                continue
            check(st == 200, f"/healthz answered {st} {b[:160]!r}\n" + tail())
            break
        smoke(base, s, db, fx, args.mirror_fixture)
        if headless:
            headless_acceptance(base, s, db, headless)
        if fx:
            # Stop ordinary routing before reusing the test Worker name.
            process_group.shutdown_process_group(proc)
            proc = None
            runner, shared = (b64(secrets.token_bytes(32)) for _ in range(2))
            secrets_out.extend((runner, shared))
            measurement = tmp / "measurement"
            measurement.mkdir()
            measurement_fetch(measurement, args.measurement_bundle, wrangler, env, s, db,
                              sha, fx, redact, runner, shared)
    except (Failure, subprocess.TimeoutExpired) as err:
        print(f"FAIL: {redact(str(err))}", file=sys.stderr)
        failed = True
    finally:
        if proc:
            try:
                process_group.shutdown_process_group(proc)
            except (OSError, ValueError) as err:
                print(f"FAIL: process cleanup: {redact(str(err))}", file=sys.stderr)
                failed = True
        if created:
            try:
                psql(s, s["admin"], f"DROP DATABASE IF EXISTS {db} WITH (FORCE)")
            except (Failure, subprocess.TimeoutExpired) as err:
                print(f"FAIL: cleanup could not drop {db}: {redact(str(err))}", file=sys.stderr)
                failed = True
        try:
            shutil.rmtree(tmp)
        except OSError as err:
            print(f"FAIL: temporary directory cleanup: {redact(str(err))}", file=sys.stderr)
            failed = True
    if failed:
        return 1
    print("worker routing postgres smoke: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
