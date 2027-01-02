#!/usr/bin/env python3
import argparse, base64, hashlib, hmac, importlib.util, json, os, re, secrets, shutil, socket, string, subprocess
import sys, tempfile, time, tomllib, urllib.error, urllib.parse, urllib.request
from collections.abc import Mapping
from pathlib import Path
from typing import Protocol, cast

spec = importlib.util.spec_from_file_location("process_group", Path(__file__).resolve().with_name("process_group.py"))
process_group = importlib.util.module_from_spec(spec)
spec.loader.exec_module(process_group)


class AcceptanceModule(Protocol):
    Failure: type[Exception]

    def Client(self, base: str, token: str) -> object: ...
    def run(self, base: str, token: str, track: str, max_streams: int, *, page_limit: int) -> dict[str, int | str]: ...
    def started(self, client: object, track: str, session: str) -> dict[str, object]: ...
    def end(self, client: object, session: str, play: dict[str, object]) -> object: ...
    def start(self, client: object, track: str, session: str) -> tuple[int, object, object]: ...


spec = importlib.util.spec_from_file_location("acceptance", Path(__file__).resolve().with_name("api_acceptance.py"))
acceptance = importlib.util.module_from_spec(spec)
spec.loader.exec_module(acceptance)
acceptance_api = cast(AcceptanceModule, acceptance)


ROOT = Path(__file__).resolve().parents[3]
BUNDLE = ROOT / "workers/api/build/worker/shim.mjs"
MANIFEST = ROOT / "migrations/manifest.toml"
WRANGLER_VERSION = "4.170.0"
RP_ID = "example.test"
ORIGIN = f"https://{RP_ID}"
IDENT = re.compile(r"[A-Za-z0-9_]+")
NOT_FOUND = "worker-json"
REL, REC, ART = ("00000000-0000-4000-8000-0000000000%02d" % n for n in (1, 2, 3))
HEADLESS_RECORDINGS = ("c1000000-0000-4000-8000-000000000002", "c1000000-0000-4000-8000-000000000003")


class Failure(Exception):
    pass


def check(cond, message):
    if not cond:
        raise Failure(message)


def b64(raw):
    return base64.urlsafe_b64encode(raw).decode().rstrip("=")


def pg_settings(env: Mapping[str, str]) -> dict[str, str]:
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


def dev_vars():
    return (f"SESSION_SECRET_BASE64={b64(secrets.token_bytes(32))}\n"
            f"VAULT_KEK_BASE64={b64(secrets.token_bytes(32))}\nVAULT_KEK_VERSION=1\n")


def mirror_files():
    with open(MANIFEST, "rb") as fh:
        return [m["file"] for m in tomllib.load(fh)["migration"] if m["target"] == "mirror"]


def seed_mirror(s, db):
    psql(s, db, stdin=(
        f"INSERT INTO mb_artist (mbid, name, sort_name) VALUES ('{ART}', 'CI Synthetic Artist', 'Artist, CI');"
        f"INSERT INTO mb_release (mbid, artist_mbid, title, year) VALUES ('{REL}', '{ART}', 'CI Synthetic Release', 2000);"
        f"INSERT INTO mb_recording (mbid, release_mbid, title, track_no, duration_ms) VALUES ('{REC}', '{REL}', 'CI Synthetic Track', 1, 1000);"
        f"INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{REL}', '{REC}', 1, 1);"))


def app_migrations():
    with open(MANIFEST, "rb") as fh:
        files = [m["file"] for m in tomllib.load(fh)["migration"] if m["target"] == "app"]
    check(files, "no app-target migrations in manifest")
    for f in files:
        check(Path(f).name == f, "invalid migration filename")
    return files


def classify(status, ctype, body):
    try:
        doc = json.loads(body)
    except ValueError:
        return "other"
    if isinstance(doc, dict) and status == 404 and doc.get("code") == "not_found":
        return NOT_FOUND
    return "other"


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


def legacy_vault_cutover(base, q):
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
    status, _, _ = http("POST", signup, json.dumps({**request, "invite_code": invite}).encode(), headers)
    check(status == 200, f"register start for cleanup: got {status}, want 200")
    ids = q("SELECT id FROM users WHERE id IN ('smoke-marker', 'smoke-stale') ORDER BY id;")
    check(ids == "smoke-marker", "cleanup must preserve the marker-only user and reap the stale signup")
    check(q("SELECT count(*) FROM auth_challenges WHERE id = 'smoke-expired';") == "0",
          "cleanup must remove the stale signup's expired challenge")
    finish("smoke-marker", 200)

    print("ok: PostgreSQL marker-only admission and reaping, stale cleanup after provider purge", flush=True)


def smoke(base, s, db):
    q = lambda sql, **v: psql(s, db, stdin=sql, tuples=True, **v)
    status, _, body = http("GET", base + "/healthz")
    check(status == 200 and json.loads(body).get("ok") is True, f"healthz: {status} {body[:160]}")
    for path in ("/api/no-such-route-canary", "/rest/ping.view", "/rest", "/rest/"):
        st, ct, b = http("GET", base + path)
        check(classify(st, ct, b) == NOT_FOUND, f"unknown route {path}: {st} {ct} {b[:100]!r}")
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
    legacy_vault_cutover(base, q)


def headless_secrets():
    return ("ntk_" + "".join(secrets.choice(string.ascii_letters + string.digits) for _ in range(43)),
            secrets.token_bytes(32), secrets.token_hex(32))


def headless_acceptance(base: str, s: Mapping[str, str], db: str, headless: tuple[str, bytes, str]) -> None:
    token, pepper, _ = headless
    digest = hmac.new(pepper, token.encode(), hashlib.sha256).hexdigest()
    rel, rec, (rec_b, rec_c) = REL, REC, HEADLESS_RECORDINGS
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
        out = acceptance_api.run(base, token, rec_b, 2, page_limit=1)
        check(out == {"tracks": 3, "stream": "unavailable", "max_streams": 2}, f"headless acceptance: {out}")
        print(f"ok: HEADLESS_PLAYBACK on, ntk_ key acceptance (N1/N2/N3/N6; no local stream origin): {out}", flush=True)
        normalized_play_membership(base, s, db, token)
    except (acceptance_api.Failure, OSError, KeyError, TypeError, ValueError) as err:
        raise Failure(f"headless acceptance: {type(err).__name__}: {err}") from None


def normalized_play_membership(base: str, s: Mapping[str, str], db: str, token: str) -> None:
    owned = "d2000000-0000-4000-8000-000000000001"
    shared = "d2000000-0000-4000-8000-000000000002"
    inactive = HEADLESS_RECORDINGS[1]  # Still present in the caller's legacy library.
    schema = ROOT / "workers/api/tests/fixtures/private_playlist_tables.sql"
    psql(s, db, stdin="BEGIN;\n" + schema.read_text() + f"""
INSERT INTO tracks (id, release_id, title, medium_no, track_no) VALUES
  ('{owned}', '{REL}', 'Normalized only', 1, 1),
  ('{shared}', '{REL}', 'Shared only', 1, 2),
  ('{inactive}', '{REL}', 'Deleting Library', 1, 3);
INSERT INTO library (idempotency_key, job_id, release_mbid, recording_mbids) VALUES
  ('ci-headless-shared', 'ci-job-shared', '{REL}', ARRAY['{shared}']);
INSERT INTO libraries (user_id, name, deleting_at) VALUES
  ('ci-headless', 'Active', NULL), ('ci-headless', 'Deleting', now());
INSERT INTO library_tracks (library_id, track_id)
SELECT id, CASE name WHEN 'Active' THEN '{owned}'::uuid ELSE '{inactive}'::uuid END
FROM libraries WHERE user_id = 'ci-headless';
COMMIT;
""")
    c = acceptance_api.Client(base, token)
    sid = "normalized-library-smoke"
    play = acceptance_api.started(c, owned, sid)
    check(acceptance_api.end(c, sid, play) == "released", "normalized-only play did not release its lease")
    psql(s, db, stdin="DELETE FROM library_tracks WHERE track_id = :'track'", track=owned)
    for reason, track in (("shared only", shared), ("deleting Library", inactive), ("removed", owned),
                          ("legacy only", HEADLESS_RECORDINGS[0])):
        status, _, doc = acceptance_api.start(c, track, sid)
        check(status == 404 and isinstance(doc, dict) and cast(dict[object, object], doc).get("code") == "not_found",
              f"{reason} playback answered {status}, want 404 not_found")
    print("ok: normalized-only API-key play starts, shared, deleting, removed and legacy-only tracks return 404",
          flush=True)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--wrangler")
    ap.add_argument("--mirror-fixture", action="store_true", help="also seed mirror-target tables and run the headless leg")
    ap.add_argument("--postgres-service", action="store_true", help="accepted; service mode is the only mode")
    try:
        args = ap.parse_args(argv)
        s, wrangler, sha = prerequisites(args)
    except Failure as err:
        print(f"FAIL: {err}", file=sys.stderr)
        return 1
    headless = headless_secrets() if args.mirror_fixture else None
    db = f"nntune_smoke_{secrets.token_hex(6)}"
    tmp = Path(tempfile.mkdtemp(prefix="nntune-routing-smoke-"))
    proc = None
    created = False
    failed = False
    secrets_out = [conn_string(s, db), s["password"]]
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
        if args.mirror_fixture:
            for name in mirror_files():
                psql(s, db, stdin=(ROOT / "migrations" / name).read_text())
            seed_mirror(s, db)
        (tmp / "wrangler.toml").write_text(wrangler_toml(conn_string(s, db), sha, args.mirror_fixture,
                                                         vars_block='HEADLESS_PLAYBACK = "1"\n' if headless else ""))
        (tmp / ".dev.vars").write_text(dev_vars() + (f"NATIVE_REST_PEPPER_BASE64={b64(headless[1])}\n"
                                       f"NATIVE_REST_PEPPER_VERSION=1\nPLAY_GRANT_SECRET={headless[2]}\n" if headless else ""))
        (tmp / "home").mkdir()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": str(tmp / "home"),
               "WRANGLER_SEND_METRICS": "false", "CI": "1", "NO_COLOR": "1"}
        with open(tmp / "wrangler.log", "wb") as log:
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
        smoke(base, s, db)
        if headless:
            headless_acceptance(base, s, db, headless)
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
