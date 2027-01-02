from collections.abc import Mapping
import datetime as dt
import hashlib
import hmac
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from urllib import error, request

import site_playback as playback
import staging_api_schema_gate as schema
from apply_migration import (
    ApplyError, connection_env, database_guard_sql, ddl_sql, entry_identity, insert_sql, sql_statements, transaction_body,
)
from json_boundary import (
    JsonObject,
    JsonValue,
    decode_json,
    expect_list,
    expect_object,
    object_keys,
    optional_value,
    require_bool,
    require_field,
    require_int,
    require_list,
    require_object,
    require_str,
)
from migration_rollback_safe import violations
from nntune_test_site_sweep import (
    FIXTURE_NAMES, MARKER, MissingCredential, NNTuneCloudflare, connect, credential,
    missing_credential_exit, psql, sweep,
)
from nntune_test_site_sweep import main as remove_test_site
from preview_sessions import make_room
from site_catalogue import artist_mbid, catalogue_sql, mbid
from staging_apply import load_entries

FIXTURE = Path('fixtures/synthetic-flac/private-staging')
TONES = dict(zip(FIXTURE_NAMES, (177175, 176198), strict=True))
# Older schemas need non-additive changes. Require a fresh site instead of replaying them on reuse.
PREVIEW_BASELINES = {'app': 98, 'mirror': 28}
# These mirror migrations replace some of their own intermediate objects.
# Only install the reviewed set together, into a site with no mirror objects.
MIRROR_BOOTSTRAP = 'c2f7ba839723859febe735339e6e1398530297a98f90d43cc712f84b52224761'


def site_settings(key, sha, subdomain):
    if not re.fullmatch(r'[a-z0-9]{1,32}', key) or not re.fullmatch(r'[a-f0-9]{40}', sha):
        raise ValueError('invalid site key or source SHA')
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,62}', subdomain):
        raise ValueError('invalid Workers subdomain')
    name = f'ts-nntunev2-{key}'
    host = f'{name}-web.{subdomain}.workers.dev'
    return {
        'name': f'{name}-app', 'compatibility_date': '2026-10-01',
        'compatibility_flags': ['nodejs_als'], 'workers_dev': False, 'preview_urls': False, 'routes': [],
        'assets': {'binding': 'ASSETS', 'run_worker_first': True},
        'vars': {'BUILD_SHA': sha, 'RP_ID': host, 'RP_ORIGIN': f'https://{host}',
                 'HYPERDRIVE_CACHING_DISABLED': '1', 'INVITES_REQUIRED': 'true', 'VAULT_KEK_VERSION': '1',
                 # Arms the mint seam; its bearer is a per-site secret set in deploy().
                 'QA_CODE_SEAM': '1',
                 # The one origin where the web Worker serves member pages; production and staging never set it.
                 'TEST_SITE_ORIGIN': f'https://{host}',
                 # Cloudflare's published always-pass Turnstile site key; the switches stay off until an admin turns them on.
                 'TURNSTILE_SITE_KEY': '1x00000000000000000000AA',
                 # The two test tones play here, for the synthetic accounts in site_playback.py only.
                 **playback.app_vars()},
        'r2_buckets': [{'binding': 'TEST_AUDIO', 'bucket_name': f'{name}-audio'}],
        # Member pages verify the session through the API, as production's binding does.
        'services': [{'binding': 'SESSION_API', 'service': f'{name}-app', 'entrypoint': 'SiteApi'},
                     {'binding': 'STREAM', 'service': f'{name}-app', 'entrypoint': 'SiteStream'}],
    }


def fixture_objects():
    manifest = json.loads((FIXTURE / 'manifest.json').read_text())
    if {entry['file']: entry['bytes'] for entry in manifest['tracks']} != TONES:
        raise ValueError('fixture manifest differs from the expected fixture set')
    for entry in manifest['tracks']:
        name = entry['file']
        with (FIXTURE / name).open('rb') as asset:
            data = asset.read(TONES[name] + 1)
        if len(data) != TONES[name] or hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise ValueError('fixture bytes do not match the manifest')
        yield name, data


def existing_database_created_at(maintenance, db, runtime):
    state = json.loads(maintenance.locked(db, f"""
        SELECT json_build_object(
            'database', d.oid IS NOT NULL,
            'runtime', r.oid IS NOT NULL,
            'owned', pg_get_userbyid(d.datdba) = current_user,
            'db_marker', shobj_description(d.oid, 'pg_database'),
            'role_marker', shobj_description(r.oid, 'pg_authid'),
            'isolated', d.datallowconn AND r.rolcanlogin AND NOT r.rolsuper
                AND has_database_privilege(r.oid, d.oid, 'CONNECT')
                AND NOT has_database_privilege(r.oid, d.oid, 'CREATE')
                AND NOT EXISTS (
                    SELECT FROM pg_database WHERE datallowconn
                    AND datname IN ('nntunev2_staging', 'nntunev2_production')
                    AND has_database_privilege(r.oid, oid, 'CONNECT')
                )
        )
        FROM (SELECT 1) AS site
        LEFT JOIN pg_database d ON d.datname = '{db}'
        LEFT JOIN pg_roles r ON r.rolname = '{runtime}';
    """))
    if state['database'] is False and state['runtime'] is False:
        return None
    # Only reuse a pair whose original creation time the expiry sweep can read.
    marker = state['db_marker']
    if (state['database'] is not True or state['runtime'] is not True
            or state['owned'] is not True or state['isolated'] is not True
            or not marker or marker != state['role_marker'] or not marker.startswith(MARKER)):
        raise ValueError('incomplete or unowned test-site database')
    created = sweep.ts(marker[len(MARKER):])
    if created is None:
        raise ValueError('missing test-site creation time')
    return created


def migration_body(entry):
    data = (Path('migrations') / entry['file']).read_bytes()
    if hashlib.sha256(data).hexdigest() != entry['sha256']:
        raise ValueError('migration checksum mismatch')
    return transaction_body(data.decode())


def seed_sql(runtime: str) -> str:
    return catalogue_sql() + playback.playback_sql(runtime)


def seed_database(site: str) -> tuple[dict[str, object], str | None]:
    db = f'{site}-db'
    runtime = f'{site}-runtime'
    with Stage('PlanetScale connect'):
        maintenance = connect()
        make_room(maintenance)
        created = existing_database_created_at(maintenance, db, runtime)

    admin = connection_env(os.environ['TEST_SITE_DATABASE_ADMIN_URL'])
    owner = {**admin, 'PGDATABASE': db}
    branch_suffix = admin['PGUSER'].partition('.')[2]
    if branch_suffix and not re.fullmatch(r'[a-z0-9]+', branch_suffix):
        raise ValueError('invalid database branch suffix')
    username = runtime + (f'.{branch_suffix}' if branch_suffix else '')
    origin: dict[str, object] = {
        'host': str(admin['PGHOST']), 'port': int(admin['PGPORT']), 'database': db,
        'scheme': 'postgres', 'user': username,
    }
    if created is not None:
        print(f'Preview database reused, originally created at {created.isoformat()}')
        return origin, None

    password = secrets.token_urlsafe(32)
    created = dt.datetime.now(dt.timezone.utc)
    marker = MARKER + created.isoformat()
    with Stage('PlanetScale create'):
        maintenance.locked(db, f'''
            CREATE DATABASE "{db}" TEMPLATE template0 ALLOW_CONNECTIONS false;
            COMMENT ON DATABASE "{db}" IS '{marker}';
            REVOKE ALL ON DATABASE "{db}" FROM PUBLIC;
            BEGIN;
            CREATE ROLE "{runtime}" LOGIN PASSWORD '{password}' NOINHERIT CONNECTION LIMIT 6;
            COMMENT ON ROLE "{runtime}" IS '{marker}';
            GRANT "{runtime}" TO CURRENT_USER WITH INHERIT TRUE, SET FALSE;
            COMMIT;
            GRANT CONNECT, CREATE ON DATABASE "{db}" TO "{runtime}";
            ALTER DATABASE "{db}" ALLOW_CONNECTIONS true;
        ''')
        psql(owner, f'''{ddl_sql(db)}
            GRANT CREATE ON SCHEMA public TO "{runtime}";
            GRANT SELECT ON public.schema_migrations TO "{runtime}";
        ''', single_transaction=True)
        application = {**owner, 'PGUSER': username, 'PGPASSWORD': password}
        if psql(application, """SELECT count(*) FROM pg_database WHERE datallowconn
                AND datname IN ('nntunev2_staging', 'nntunev2_production')
                AND has_database_privilege(datname, 'CONNECT');""").strip() != '0':
            raise ValueError('site runtime can connect to a shared database')
    with Stage('PlanetScale migrations'):
        for entry in load_entries(Path('.')):
            psql(application, migration_body(entry), single_transaction=True)
            psql(owner, insert_sql(entry['file'], entry['sha256'], 'test-site'), single_transaction=True)
    with Stage('PlanetScale catalogue'):
        psql(application, seed_sql(runtime), single_transaction=True)
        psql(owner, f'REVOKE CREATE ON DATABASE "{db}" FROM "{runtime}";', single_transaction=True)
    print(f'Preview database created at {created.isoformat()}')
    return origin, password


class StageError(RuntimeError):
    pass


class Stage:
    def __init__(self, name):
        self.name = name
        self.status = None
        self.detail = ''

    def __enter__(self):
        return self

    def __exit__(self, kind, exc, traceback):
        if not isinstance(exc, Exception) or isinstance(exc, (MissingCredential, StageError)):
            return
        status = exc.code if isinstance(exc, error.HTTPError) else self.status
        suffix = f' (HTTP {status})' if type(status) is int and 100 <= status <= 599 else ''
        # Without an HTTP status, name the class instead. It is a label, never provider text, which can hold hosts and values.
        suffix = suffix or f' [{exc.reason if isinstance(exc, ApplyError) and exc.reason else type(exc).__name__}]'
        raise StageError(f'{self.name} failed{self.detail}{suffix}') from None

    def api(
        self,
        cloud: sweep.CloudflareClient,
        method: str,
        path: str,
        body: object = None,
        content_type: str = 'application/json',
    ) -> JsonValue:
        self.status, payload = cloud.http(
            method, f'{sweep.CF}/accounts/{cloud.a}/{path}', cloud.t, body, content_type
        )
        if self.status not in (200, 201, 204):
            raise RuntimeError('Cloudflare request failed')
        label = f'Cloudflare {method} {path} response'
        obj = expect_object(payload, label=label)
        if not object_keys(obj):
            return None
        if not require_bool(obj, 'success', label=label):
            raise RuntimeError('Cloudflare request failed')
        return optional_value(obj, 'result')


def pending_migrations(entries, rows):
    # App-only previews predate the mirror. Each target has its own manifest order.
    present = set(rows)
    applied = {}
    for target, baseline in PREVIEW_BASELINES.items():
        group = [e for e in entries if e['target'] == target]
        count = sum(bool(present.intersection(entry_identity(e))) for e in group)
        if count < baseline and (target == 'app' or count):
            raise ValueError('partial preview ledger')
        for entry in group[:count]:
            applied[entry['file']] = (entry['file'], entry['sha256'], entry_identity(entry)[1:])
    if not schema.compare(list(applied.values()), rows):
        raise ValueError('unknown, changed or noncontiguous preview ledger')
    return [e for e in entries if e['file'] not in applied]


def additive_migration(body):
    if violations(body):
        return False
    for tokens, _ in sql_statements(body):
        words = ' '.join(word for word, _, _ in tokens)
        if not re.match(r'^(SET SEARCH_PATH |CREATE (?:UNIQUE )?INDEX |CREATE TABLE |'
                        r'ALTER TABLE (?:PUBLIC \. )?\w+ ADD COLUMN )', words):
            return False
        if re.search(r'\b(DROP|RENAME|ALTER COLUMN|TRUNCATE|UPDATE|DELETE|INSERT|SELECT|EXECUTE|DISABLE|ENABLE)\b', words):
            return False
    return True


def apply_pending(owner, runtime, rows, pending):
    mirror = [e for e in pending if e['target'] == 'mirror']
    bootstrap = mirror[:PREVIEW_BASELINES['mirror']] if mirror and mirror[0]['file'] == '0001_mb_mirror.sql' else []
    sql = ['SET LOCAL search_path = pg_catalog;', database_guard_sql(owner['PGDATABASE']),
           'LOCK TABLE public.schema_migrations IN SHARE ROW EXCLUSIVE MODE;', f"""
        DO $guard$ BEGIN
            IF NOT EXISTS (SELECT FROM pg_database WHERE datname = current_database()
                           AND datdba = current_user::regrole)
               OR (SELECT jsonb_agg(jsonb_build_array(file, sha256) ORDER BY file COLLATE "C")
                   FROM public.schema_migrations) IS DISTINCT FROM '{json.dumps(sorted(rows))}'::jsonb
            THEN RAISE EXCEPTION 'preview ledger changed'; END IF;
        END $guard$;"""]
    if bootstrap:
        digest = hashlib.sha256(''.join(e['file'] + e['sha256'] for e in bootstrap).encode()).hexdigest()
        if digest != MIRROR_BOOTSTRAP:
            raise ValueError('unrecognized mirror bootstrap')
        sql.append("""
            DO $guard$ BEGIN
                IF EXISTS (SELECT FROM pg_class WHERE relnamespace = 'public'::regnamespace
                           AND left(relname, 3) = 'mb_')
                   OR EXISTS (SELECT FROM pg_proc WHERE pronamespace = 'public'::regnamespace
                              AND left(proname, 3) = 'mb_')
                THEN RAISE EXCEPTION 'untracked mirror objects'; END IF;
            END $guard$;""")
    for entry in pending:
        body = migration_body(entry)
        if entry not in bootstrap and not additive_migration(body):
            raise ValueError('non-additive preview migration')
        sql.extend(['SET LOCAL search_path = public, pg_catalog;', body, 'SET LOCAL search_path = pg_catalog;',
                    insert_sql(entry['file'], entry['sha256'], 'test-site', on_conflict=False)])
    if bootstrap:
        sql.append(f"""
            DO $read$ DECLARE tbl name; BEGIN
                FOR tbl IN SELECT relname FROM pg_class WHERE relnamespace = 'public'::regnamespace
                    AND left(relname, 3) = 'mb_' AND left(relname, 10) <> 'mb_import_'
                    AND (relkind IN ('r', 'm') OR (relkind = 'v' AND relname = 'mb_search_edition'))
                    AND relowner = current_user::regrole
                LOOP EXECUTE format('GRANT SELECT ON public.%I TO %I', tbl, '{runtime}'); END LOOP;
            END $read$;""")
    psql(owner, '\n'.join(sql), single_transaction=True)


def prepare_preview_database(site, reuse, *, seed_reused=None):
    with Stage('Preview migration ledger'):
        owner = {**connection_env(os.environ['TEST_SITE_DATABASE_ADMIN_URL']), 'PGDATABASE': f'{site}-db'}
        entries = load_entries(Path('.'))
        query = 'SET search_path TO pg_catalog; SET row_security = off;\n' + schema.ROWS_SQL
        rows = schema.parse_rows(psql(owner, query))
        pending = pending_migrations(entries, rows)
        if pending and not reuse:
            raise ValueError('incomplete fresh preview')
    if pending:
        with Stage('Preview migrations'):
            apply_pending(owner, f'{site}-runtime', rows, pending)
        with Stage('Preview migration readback'):
            if pending_migrations(entries, schema.parse_rows(psql(owner, query))):
                raise ValueError('incomplete preview ledger')
            print(f'Preview migrations applied {len(pending)}, verified {len(entries)}')
    # A site can have the current schema but still need its idempotent seed.
    if reuse and seed_reused is not None:
        with Stage('Preview reuse seed'):
            psql(owner, transaction_body(seed_reused()), single_transaction=True)


def _origin_matches(drive_origin: JsonObject, expected: Mapping[str, object]) -> bool:
    for field, value in expected.items():
        actual = require_field(drive_origin, field, label='Cloudflare Hyperdrive origin')
        if type(actual) is not type(value) or actual != value:
            return False
    return True


def app_worker_missing(cloud: sweep.CloudflareClient, site: str) -> bool:
    # Only Cloudflare's own 404 counts. Any other failure stops the run and leaves the preview alone.
    with Stage('Preview bindings') as stage:
        stage.status, _ = cloud.http('GET', f'{sweep.CF}/accounts/{cloud.a}/workers/scripts/{site}-app/settings', cloud.t)
        if stage.status not in (200, 404):
            raise RuntimeError('Cloudflare request failed')
    return stage.status == 404


def existing_drive_id(cloud: sweep.CloudflareClient, site: str) -> str:
    with Stage('Preview bindings') as stage:
        settings = expect_object(
            stage.api(cloud, 'GET', f'workers/scripts/{site}-app/settings'),
            label='Cloudflare preview settings',
        )
        raw_bindings = require_list(settings, 'bindings', label='Cloudflare preview settings')
        bindings: dict[str, JsonObject] = {}
        for raw_binding in raw_bindings:
            binding = expect_object(raw_binding, label='Cloudflare preview binding')
            name = require_str(binding, 'name', label='Cloudflare preview binding', non_empty=True)
            bindings[name] = binding
        drive = bindings['HYPERDRIVE']
        audio = bindings['TEST_AUDIO']
        session_secret = bindings['SESSION_SECRET_BASE64']
        vault_kek = bindings['VAULT_KEK_BASE64']
        if (require_str(drive, 'type', label='HYPERDRIVE binding') != 'hyperdrive'
                or require_str(audio, 'type', label='TEST_AUDIO binding') != 'r2_bucket'
                or require_str(audio, 'bucket_name', label='TEST_AUDIO binding') != f'{site}-audio'
                or require_str(session_secret, 'type', label='SESSION_SECRET_BASE64 binding') != 'secret_text'
                or require_str(vault_kek, 'type', label='VAULT_KEK_BASE64 binding') != 'secret_text'):
            raise RuntimeError('Incomplete preview bindings')
        id_ = require_str(drive, 'id', label='HYPERDRIVE binding', non_empty=True)
    with Stage('Preview inventory'):
        for path, field, suffix in (('r2/buckets', 'name', 'audio'), ('queues', 'queue_name', 'jobs'),
                                    ('storage/kv/namespaces', 'title', 'state')):
            matches = 0
            for raw_row in cloud.get_all(path):
                row = expect_object(raw_row, label=f'Cloudflare {path} item')
                if require_str(row, field, label=f'Cloudflare {path} item', non_empty=True) == f'{site}-{suffix}':
                    matches += 1
            if matches != 1:
                raise RuntimeError('Incomplete preview inventory')
    return id_


def deploy(key: str, sha: str, subdomain: str, artifact: str) -> None:
    config = site_settings(key, sha, subdomain)
    # Members can request missing music on plans the owner enables.
    config['vars']['TRACK_REQUESTS_ENABLED'] = '1'
    config['vars']['REQUEST_FULFILMENT_PAID_MEMBERS'] = '1'
    site = config['name'].removesuffix('-app')
    work = Path(artifact).resolve()
    app = work / 'bundle/app.js'
    if not app.is_file() or not (work / 'assets').is_dir() or any(p.is_symlink() for p in work.rglob('*')):
        raise ValueError('incomplete or unsafe test-site artifact')
    config['main'] = str(app)
    config['assets']['directory'] = str(work / 'assets')
    seed = os.environ['TEST_SITE_KEY_SEED']
    if not re.fullmatch(r'[A-Za-z0-9_-]{43}', seed):
        raise ValueError('test-site key seed is missing or malformed')
    key = hmac.new(seed.encode(), f'{site}:{sha}'.encode(), 'sha256').hexdigest()[:43]
    proof_key = hmac.new(seed.encode(), f'proof:{site}:{sha}'.encode(), 'sha256').hexdigest()[:43]
    cloud = NNTuneCloudflare(credential('CLOUDFLARE_API_TOKEN'), credential('CLOUDFLARE_ACCOUNT_ID'))
    fixtures = list(fixture_objects())
    # A Cloudflare failure after the database exists strands it, so prove access first.
    with Stage('Cloudflare preflight') as stage:
        expect_list(stage.api(cloud, 'GET', 'hyperdrive/configs'), label='Cloudflare preflight result')
    with Stage('PlanetScale seed'):
        origin, password = seed_database(site)
    if password is None and app_worker_missing(cloud, site):
        # A first deploy died before its upload. Nothing holds the secrets or the database password, so remove
        # this site as teardown does, prove it is gone, and start again.
        print('Preview has no app Worker: removing what its first deploy left and starting again')
        with Stage('Half-built preview removal'):
            remove_test_site(['--apply', '--only', site, '--expire-now'])
            remove_test_site(['--only', site, '--verify-absent'])
        with Stage('PlanetScale seed'):
            origin, password = seed_database(site)
    reuse = password is None
    if reuse:
        id_ = existing_drive_id(cloud, site)
    else:
        with Stage('Hyperdrive create') as stage:
            created_drive = expect_object(
                stage.api(cloud, 'POST', 'hyperdrive/configs', {
                    'name': f'{site}-hyperdrive', 'origin': {**origin, 'password': password},
                    'caching': {'disabled': True}, 'origin_connection_limit': 5,
                }),
                label='Cloudflare Hyperdrive create result',
            )
            id_ = require_str(created_drive, 'id', label='Cloudflare Hyperdrive create result', non_empty=True)
    with Stage('Hyperdrive readback') as stage:
        if not re.fullmatch(r'[a-f0-9]{32}', id_):
            raise RuntimeError('Hyperdrive identity unavailable')
        drive = expect_object(
            stage.api(cloud, 'GET', f'hyperdrive/configs/{id_}'),
            label='Cloudflare Hyperdrive readback result',
        )
        caching = require_object(drive, 'caching', label='Cloudflare Hyperdrive readback')
        drive_origin = require_object(drive, 'origin', label='Cloudflare Hyperdrive readback')
        if (not require_bool(caching, 'disabled', label='Cloudflare Hyperdrive caching')
                or require_str(drive_origin, 'database', label='Cloudflare Hyperdrive origin') != f'{site}-db'):
            raise RuntimeError('Hyperdrive isolation readback failed')
        if reuse and (require_str(drive, 'name', label='Cloudflare Hyperdrive readback') != f'{site}-hyperdrive'
                      or not _origin_matches(drive_origin, origin)):
            raise RuntimeError('Hyperdrive origin mismatch')
    prepare_preview_database(site, reuse, seed_reused=lambda: seed_sql(f'{site}-runtime'))
    # The catalogue is synthetic and lives in the site's own database, so both bindings share one config.
    config['hyperdrive'] = [{'binding': 'HYPERDRIVE', 'id': id_}, {'binding': 'MB_DB', 'id': id_}]
    # The mint bearer exists only here and on the Worker: test_site_app.mjs supplies it, so nobody holds it.
    # A minted admin takes this id, so a walk can act as the request owner.
    api_secrets = {'QA_AUTH_TOKEN': secrets.token_urlsafe(32), 'REQUEST_FULFILMENT_OWNER_ID': 'preview-request-owner'}
    # Paid-mode play issue refuses to start without a grant secret, so a walk could never reach its access check.
    api_secrets['PLAY_GRANT_SECRET'] = secrets.token_urlsafe(32)
    # A push replaces this too, so what plays stops there and a bot needs a new key.
    api_secrets['TEST_PLAYBACK'] = json.dumps(playback.playback_settings())
    if not reuse:
        with Stage('R2 bucket create') as stage:
            stage.api(cloud, 'POST', 'r2/buckets', {'name': f'{site}-audio'})
        for name, data in fixtures:
            with Stage('R2 fixture upload') as stage:
                kind = 'audio/flac' if name in TONES else 'application/octet-stream'
                stage.api(cloud, 'PUT', f'r2/buckets/{site}-audio/objects/{name}', data, kind)
        with Stage('Queue create') as stage:
            stage.api(cloud, 'POST', 'queues', {'queue_name': f'{site}-jobs'})
        with Stage('KV namespace create') as stage:
            stage.api(cloud, 'POST', 'storage/kv/namespaces', {'title': f'{site}-state'})
        api_secrets.update({name: secrets.token_urlsafe(32) for name in ('SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64')})
    # Cloudflare's published always-pass Turnstile test secret: it checks nothing and protects nothing.
    api_secrets['TURNSTILE_SECRET_KEY'] = '1x0000000000000000000000000000000AA'
    with Stage('App Worker upload'):
        publish(config, api_secrets)
    with Stage('Web Worker upload'):
        publish({'name': f'{site}-web', 'main': str(Path('.github/scripts/test_site_gateway.mjs').resolve()),
                 'compatibility_date': config['compatibility_date'], 'workers_dev': True, 'preview_urls': False, 'routes': [],
                 'services': [{'binding': 'APP', 'service': config['name']}]}, {'TEST_SITE_KEY': key, 'TEST_PROOF_KEY': proof_key})
    smoke('https://' + config['vars']['RP_ID'], key, sha)
    playback_smoke('https://' + config['vars']['RP_ID'], proof_key)


def publish(config, secrets_):
    env = {name: os.environ[name] for name in ('PATH', 'GITHUB_WORKSPACE', 'CLOUDFLARE_API_TOKEN', 'CLOUDFLARE_ACCOUNT_ID')}
    env['WRANGLER_SEND_METRICS'] = 'false'
    with tempfile.TemporaryDirectory(prefix='nntune-test-site-') as tmp:
        config_path, secrets_path = Path(tmp) / 'wrangler.json', Path(tmp) / 'secrets.json'
        config_path.write_text(json.dumps(config))
        with os.fdopen(os.open(secrets_path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), 'w') as stream:
            json.dump(secrets_, stream)
        args = ['ci/locked-wrangler/npx', 'wrangler', 'deploy', '--config', str(config_path),
                '--secrets-file', str(secrets_path), '--no-bundle']
        subprocess.run(args, check=True, env=env,
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def open_keyed_probe(opener, probe, label):
    # The previous gateway rejects a new build's key with 404 until the update reaches it, and any
    # request can still land there after an earlier one did not. It forwards nothing, so a POST is safe.
    for delay in (1, 2, 4, 8):
        try:
            return opener.open(probe, timeout=20)
        except error.HTTPError as exc:
            if exc.code != 404:
                raise
            exc.close()
        print(f'{label} pending (HTTP 404)')
        time.sleep(delay)
    return opener.open(probe, timeout=20)


class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def smoke_opener():
    opener = request.build_opener(NoRedirect())
    opener.addheaders = [('User-Agent', 'NNTunePreviewSmoke/1.0')]
    return opener


def smoke(url, key, sha):
    opener = smoke_opener()
    for path, label in (('/healthz', 'Health smoke'), ('/', 'Web smoke'), ('/__testsite/fixtures', 'Fixture smoke')):
        with Stage(label) as stage:
            probe = request.Request(url + path, headers={'X-NNTune-Test-Site-Key': key})
            with open_keyed_probe(opener, probe, label) as response:
                stage.status = response.status
                if response.url != probe.full_url or response.status != 200:
                    raise ValueError('unexpected smoke response')
                data = response.read(256 * 1024 + 1)
            if path == '/healthz' and json.loads(data) != {'ok': True, 'build_sha': sha}:
                raise ValueError('wrong API build SHA')
            if path == '/' and b'<html' not in data.lower():
                raise ValueError('Web shell is missing')
            if path == '/__testsite/fixtures' and json.loads(data) != TONES:
                raise ValueError('fixture readback differs')
            print(f'{label} passed (HTTP 200)')
    with Stage('Mint smoke') as stage:
        mint = request.Request(url + '/api/test-accounts', method='POST', headers={
            'X-NNTune-Test-Site-Key': key, 'Content-Type': 'application/json'},
            data=json.dumps({'email': f'smoke-{secrets.token_hex(6)}@example.test'}).encode())
        with open_keyed_probe(opener, mint, 'Mint smoke') as response:
            stage.status = response.status
            session = json.loads(response.read(4096)).get('session')
            if response.status != 201 or not isinstance(session, str):
                raise ValueError('mint seam is not armed')
        print('Mint smoke passed (HTTP 201)')
    with Stage('Catalogue smoke') as stage:
        page = request.Request(f'{url}/v1/artists/{artist_mbid("quartet")}', headers={
            'X-NNTune-Test-Site-Key': key, 'Cookie': f'__Host-nntune-session={session}'})
        with open_keyed_probe(opener, page, 'Catalogue smoke') as response:
            stage.status = response.status
            if response.status != 200 or b'Preview Quartet' not in response.read(256 * 1024 + 1):
                raise ValueError('synthetic catalogue is missing')
        print('Catalogue smoke passed (HTTP 200)')
    with Stage('Search smoke') as stage:
        found = request.Request(url + '/v1/search?q=Dawn&type=track', headers={
            'X-NNTune-Test-Site-Key': key, 'Cookie': f'__Host-nntune-session={session}'})
        with open_keyed_probe(opener, found, 'Search smoke') as response:
            stage.status = response.status
            titles = [track['title'] for track in json.loads(response.read(256 * 1024 + 1))['tracks']]
            if response.status != 200 or 'Dawn' not in titles:
                raise ValueError('synthetic song is not searchable')
        print('Search smoke passed: "Dawn" returns the song (HTTP 200)')
    with Stage('Key gate smoke') as stage:
        try:
            with opener.open(url + '/healthz', timeout=20) as response:
                stage.status = response.status
        except error.HTTPError as exc:
            if exc.code != 404:
                raise
            print('Key gate smoke passed (HTTP 404)')
            print(f'SMOKE PASS {url} {sha}')
            return
        raise ValueError('test-site key gate is missing')


def refusal(method, path, data):
    """Which request failed, without ids, and the code of the API's error or of Cloudflare's. Nothing else of the reply."""
    code = re.search(rb'"code"\s*:\s*"([a-z_]{1,40})"|error code: ([0-9]{4})', data)
    named = (code[1] or code[2]).decode() if code else 'no error code'
    return f" at {method} {re.sub(r'/[^/]{20,}', '/...', path)}, {named}"


def playback_smoke(url: str, key: str) -> None:
    """The owner edits a plan, two tabs of a listener play, and so does a bot in two guilds, each its own song."""
    opener = smoke_opener()

    def call(stage, method, path, body=None, status=200, **headers):
        if 'Cookie' in headers and method != 'GET':
            headers['X_NNTune_Page'] = '1'
        probe = request.Request(url + path, method=method, data=None if body is None else json.dumps(body).encode(), headers={
            'X-NNTune-Test-Site-Key': key, 'Content-Type': 'application/json', 'Origin': url,
            **{name.replace('_', '-'): value for name, value in headers.items()}})
        try:
            # A 404 that is expected is no sign of a late gateway.
            with (opener.open(probe, timeout=20) if status == 404 else open_keyed_probe(opener, probe, stage.name)) as response:
                stage.status, reply, data = response.status, response.headers, response.read(1024 * 1024)
        except error.HTTPError as exc:
            stage.status = exc.code
            data = exc.read(1024 * 1024)
            if exc.code != status:
                stage.detail = refusal(method, path, data)
                raise
            stage.status, reply = exc.code, exc.headers
        if stage.status != status:
            raise ValueError('unexpected status')
        return reply, data

    def reads(stage, path, sha256, status, **headers):
        if hashlib.sha256(call(stage, 'GET', path, status=status, **headers)[1]).hexdigest() != sha256:
            raise ValueError('the audio differs from the fixture')

    def sign_in(stage: Stage, user: str) -> str:
        address = {'email': playback.email(user)}
        call(stage, 'POST', '/v1/auth/magic/start', address)
        token = json.loads(call(stage, 'POST', '/api/test-codes', address)[1])['magic_token']
        reply, _ = call(stage, 'POST', '/v1/auth/magic/finish', {'token': token})
        return reply['Set-Cookie'].partition(';')[0]

    songs = [(playback.track_id(name), mbid('recording', name), entry['sha256']) for name, entry in playback.songs()]
    with Stage('Owner smoke') as stage:
        owner = sign_in(stage, playback.OWNER)
        payload = call(stage, 'GET', '/v1/admin/plan-streams', Cookie=owner)[1]
        plans = [expect_object(row) for row in require_list(expect_object(decode_json(payload)), 'plans')]
        [before] = [require_int(plan, 'max_concurrent_streams') for plan in plans
                    if require_str(plan, 'plan_id') == playback.CHECK_PLAN]

    def allow(stage: Stage, streams: int, expected: int) -> None:
        call(stage, 'PUT', f'/v1/admin/plan-streams/{playback.CHECK_PLAN}',
             {'max_concurrent_streams': streams, 'expected': expected}, Cookie=owner)

    update = Stage('Owner smoke')
    smoke_error = None
    try:
        with update:
            allow(update, 2, before)
        print('Owner smoke passed: signed in and set the plan to two devices (HTTP 200)')
        with Stage('Listener smoke') as stage:
            cookie = sign_in(stage, playback.SMOKE)
            call(stage, 'PUT', f'/v1/admin/plan-streams/{playback.CHECK_PLAN}', {'max_concurrent_streams': 9, 'expected': 2},
                 status=404, Cookie=cookie)
            session = call(stage, 'GET', '/v1/me/likes/session', Cookie=cookie)[1]
            binding = require_str(expect_object(decode_json(session)), 'session_binding')
            media: list[tuple[str, str]] = []
            for track, _, sha256 in songs:
                tab = str(uuid.uuid4())
                start = {'track_id': track, 'session_id': tab, 'request_id': str(uuid.uuid4())}
                result = call(stage, 'POST', '/v1/plays', start, Cookie=cookie,
                              X_NNTune_Session_Binding=binding, X_NNTune_Browser_Playback='1')[1]
                play = require_str(expect_object(decode_json(result)), 'playId')
                media.append((f'/v1/plays/media/{track}/{tab}/{play}', sha256))
            for path, sha256 in media:
                reads(stage, path, sha256, 206, Cookie=cookie, Range='bytes=0-', Sec_Fetch_Site='same-origin')
            print('Listener smoke passed: two tabs play different songs, byte for byte (HTTP 206)')
    except StageError as exc:
        smoke_error = exc
        raise
    finally:
        # A lost reply or gateway error can follow a commit. A rejected PUT
        # never owned the change, even if another owner set the limit to two.
        if update.status is None or not 400 <= update.status < 500:
            try:
                with Stage('Owner smoke') as stage:
                    allow(stage, before, 2)
            except StageError as restore_error:
                if smoke_error is not None:
                    raise StageError(f'{smoke_error}. {restore_error}') from None
                raise
    with Stage('Bot smoke') as stage:
        cookie = sign_in(stage, playback.SMOKE_BOT)
        made = json.loads(call(stage, 'POST', '/v1/credentials', {
            'label': 'Preview smoke', 'scopes': ['stream:read'], 'ttl_secs': 600}, status=201, Cookie=cookie)[1])
        bot = {'Authorization': f"Bearer {made['secret']}"}
        grants = []
        for guild, (_, recording, sha256) in enumerate(songs):
            start = {'track_id': recording, 'session_id': f'guild-{guild}'}
            grants.append((recording, json.loads(call(stage, 'POST', '/v1/plays', start, **bot)[1])['grant'], sha256))
        for recording, grant, sha256 in grants:
            reads(stage, f'/play/{recording}', sha256, 200, Authorization=f'Bearer {grant}')
        call(stage, 'DELETE', f"/v1/credentials/{made['id']}", Cookie=cookie)
        print('Bot smoke passed: one key plays different songs in two guilds, byte for byte (HTTP 200)')


if __name__ == '__main__':
    try:
        deploy(*sys.argv[1:])
    except MissingCredential as exc:
        sys.exit(missing_credential_exit(exc))
    except StageError as exc:
        sys.exit(str(exc))
    except Exception:
        sys.exit('test-site deploy or smoke failed; provider details redacted')
