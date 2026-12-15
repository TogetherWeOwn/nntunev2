import base64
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
import tomllib
import uuid
from pathlib import Path
from urllib import error, request

import staging_api_schema_gate as schema
from apply_migration import (
    ADVISORY_LOCK_KEY, ApplyError, connection_env, database_guard_sql, ddl_sql, entry_identity, insert_sql, sql_statements, transaction_body,
)
from migration_rollback_safe import violations
from nntune_test_site_sweep import (
    FIXTURE_NAMES, MARKER, MissingCredential, NNTuneCloudflare, PREVIEW_BUCKET, connect, credential,
    missing_credential_exit, psql, sweep,
)
from nntune_test_site_sweep import main as remove_test_site
from preview_sessions import make_room
from site_catalogue import artist_mbid, catalogue_sql
from staging_apply import load_entries
from staging_trial_schema import SCHEMAS as OVERLAY_SCHEMAS, TABLES as OVERLAY_TABLES, LOCATOR_CHECK, read_source

FIXTURE = Path('fixtures/synthetic-flac/private-staging')
TONES = dict(zip(FIXTURE_NAMES, (177175, 176198), strict=True))
PREVIEW_BASELINES = {'app': 83, 'mirror': 21}
# These mirror migrations replace some of their own intermediate objects.
# Only install the reviewed set together, into a site with no mirror objects.
MIRROR_BOOTSTRAP = '8cb608415bec4d40b1c1aed22297a86a8f2a29b14d2e9026d3781b5d9333c09a'
FULFILMENT_CRON = '*/5 * * * *'
FULFILMENT_CPU_MS = 300_000
OWNER_ID = 'preview-request-owner'
OWNER_EMAIL = 'preview-request-owner@example.test'
# What the API answers a signed-in member that armed private listening does not admit (handlers.rs).
PRIVATE_LISTENING_REFUSAL = {'code': 'forbidden', 'message': 'private listening access required', 'retryable': False}


def site_settings(key, sha, subdomain, storage=None):
    if not re.fullmatch(r'[a-z0-9]{1,32}', key) or not re.fullmatch(r'[a-f0-9]{40}', sha):
        raise ValueError('invalid site key or source SHA')
    if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,62}', subdomain):
        raise ValueError('invalid Workers subdomain')
    name = f'ts-nntunev2-{key}'
    host = f'{name}-web.{subdomain}.workers.dev'
    config = {
        'name': f'{name}-app', 'compatibility_date': '2026-10-01',
        'compatibility_flags': ['nodejs_als'], 'workers_dev': False, 'preview_urls': False, 'routes': [],
        'assets': {'binding': 'ASSETS', 'run_worker_first': True},
        'vars': {'BUILD_SHA': sha, 'RP_ID': host, 'RP_ORIGIN': f'https://{host}',
                 'HYPERDRIVE_CACHING_DISABLED': '1', 'INVITES_REQUIRED': 'true', 'VAULT_KEK_VERSION': '1',
                 # Arms the mint seam; its bearer is a per-site secret set in deploy().
                 'QA_CODE_SEAM': '1',
                 # The one origin where the web Worker serves member pages; production and staging never set it.
                 'TEST_SITE_ORIGIN': f'https://{host}',
                 # Members can request missing music; the owner still enables it per plan.
                 'TRACK_REQUESTS_ENABLED': '1', 'REQUEST_FULFILMENT_PAID_MEMBERS': '1',
                 # Cloudflare's published always-pass Turnstile site key; the switches stay off until an admin turns them on.
                 'TURNSTILE_SITE_KEY': '1x00000000000000000000AA'},
        'r2_buckets': [{'binding': 'TEST_AUDIO', 'bucket_name': f'{name}-audio'}],
        # Member pages verify the session through the API, as production's binding does.
        'services': [{'binding': 'SESSION_API', 'service': f'{name}-app', 'entrypoint': 'SiteApi'}],
    }
    if storage:
        config['compatibility_flags'].append('enable_request_signal')
        config['vars'].update(storage['app_vars'])
        # The tick pulls each lossless file twice, so a long album needs more than the default CPU limit.
        config['triggers'] = {'crons': [FULFILMENT_CRON]}
        config['limits'] = {'cpu_ms': FULFILMENT_CPU_MS}
    return config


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


def seed_database(site):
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
    origin = {'host': admin['PGHOST'], 'port': int(admin['PGPORT']), 'database': db,
              'scheme': 'postgres', 'user': username}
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
        psql(application, catalogue_sql(), single_transaction=True)
        psql(owner, f'REVOKE CREATE ON DATABASE "{db}" FROM "{runtime}";', single_transaction=True)
    print(f'Preview database created at {created.isoformat()}')
    return origin, password


class StageError(RuntimeError):
    pass


class Stage:
    def __init__(self, name):
        self.name = name
        self.status = None

    def __enter__(self):
        return self

    def __exit__(self, kind, exc, traceback):
        if not isinstance(exc, Exception) or isinstance(exc, (MissingCredential, StageError)):
            return
        status = exc.code if isinstance(exc, error.HTTPError) else self.status
        suffix = f' (HTTP {status})' if type(status) is int and 100 <= status <= 599 else ''
        # Without an HTTP status, name the class instead. It is a label, never provider text, which can hold hosts and values.
        suffix = suffix or f' [{exc.reason if isinstance(exc, ApplyError) and exc.reason else type(exc).__name__}]'
        raise StageError(f'{self.name} failed{suffix}') from None

    def api(self, cloud, method, path, body=None, content_type='application/json'):
        self.status, payload = cloud.http(method, f'{sweep.CF}/accounts/{cloud.a}/{path}', cloud.t, body, content_type)
        if self.status not in (200, 201, 204) or payload.get('success') is False:
            raise RuntimeError('Cloudflare request failed')
        return payload.get('result')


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
                    AND relkind IN ('r', 'm') AND relowner = current_user::regrole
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


def app_worker_missing(cloud, site):
    # Only Cloudflare's own 404 counts. Any other failure stops the run and leaves the preview alone.
    with Stage('Preview bindings') as stage:
        stage.status, _ = cloud.http('GET', f'{sweep.CF}/accounts/{cloud.a}/workers/scripts/{site}-app/settings', cloud.t)
        if stage.status not in (200, 404):
            raise RuntimeError('Cloudflare request failed')
    return stage.status == 404


def existing_drive_id(cloud, site):
    with Stage('Preview bindings') as stage:
        settings = stage.api(cloud, 'GET', f'workers/scripts/{site}-app/settings')
        bindings = {binding['name']: binding for binding in settings['bindings']}
        drive = bindings['HYPERDRIVE']
        id_ = drive['id']
        if (drive['type'] != 'hyperdrive' or bindings['TEST_AUDIO']['type'] != 'r2_bucket'
                or bindings['TEST_AUDIO']['bucket_name'] != f'{site}-audio'
                or bindings['SESSION_SECRET_BASE64']['type'] != 'secret_text'
                or bindings['VAULT_KEK_BASE64']['type'] != 'secret_text'):
            raise RuntimeError('Incomplete preview bindings')
    with Stage('Preview inventory'):
        for path, field, suffix in (('r2/buckets', 'name', 'audio'), ('queues', 'queue_name', 'jobs'),
                                    ('storage/kv/namespaces', 'title', 'state')):
            if sum(row[field] == f'{site}-{suffix}' for row in cloud.get_all(path)) != 1:
                raise RuntimeError('Incomplete preview inventory')
    return id_


PREVIEW_STORAGE_SECRETS = ('PREVIEW_STORAGE_ACCESS_KEY_ID', 'PREVIEW_STORAGE_SECRET_ACCESS_KEY')
BLOCKED = 'blocked: no preview storage credential'
UUID_V4 = r'[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}'
BASE62 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789'
# Names the app and Stream must hold as Worker secrets once storage is armed (readback checks them).
STORAGE_APP_SECRETS = (
    'PROGRAMMATIC_INGEST_POLICY', 'NATIVE_REST_PEPPER_BASE64', 'PROGRAMMATIC_INGEST_MEDIA_ROOT',
    'PROGRAMMATIC_INGEST_DATABASE_OID', 'REQUEST_FULFILMENT_INGEST_BEARER', 'PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID',
    'PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY', 'PRIVATE_PLAYBACK_ROOT_KEY', 'PRIVATE_PLAYBACK_CUSTODY_SECRET',
    'PLAY_GRANT_SECRET', 'METER_SINK_SECRET', 'PRIVATE_LISTENING_COHORT',
)
STORAGE_STREAM_SECRETS = (
    'PLAY_GRANT_SECRET', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'PRIVATE_PLAYBACK_ROOT_KEY', 'METER_SINK_SECRET',
    'PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID', 'PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY',
)


def storage_plan(site, now=None):
    """Everything an armed preview needs, or None without both storage keys. Secrets are made here, per deploy."""
    keys = [os.environ.get(name, '') for name in PREVIEW_STORAGE_SECRETS]
    if not all(keys):
        return None
    number = re.fullmatch(r'ts-nntunev2-pr([1-9][0-9]{0,8})', site)
    account = os.environ.get('CLOUDFLARE_ACCOUNT_ID', '')
    if not number or not re.fullmatch(r'[a-f0-9]{32}', account):
        raise StageError('Preview storage configuration failed [invalid site or account]')
    now = int(time.time() if now is None else now)
    pins = {name: str(uuid.uuid4()) for name in ('environment', 'library', 'configuration', 'root_version')}
    pepper = base64.urlsafe_b64encode(os.urandom(32)).rstrip(b'=').decode()
    bearer = 'ntk_' + ''.join(secrets.choice(BASE62) for _ in range(43))
    credential_id = 'preview-' + secrets.token_hex(8)
    digest = hmac.new(base64.urlsafe_b64decode(pepper + '=' * (-len(pepper) % 4)), bearer.encode(), hashlib.sha256)
    # Same shape and encoding as production's policy; the Worker rejects any other key or a value over 4096 bytes.
    policy = json.dumps({**pins, 'credentials': [{'id': credential_id, 'hmac_sha256': digest.hexdigest()}]},
                        separators=(',', ':'), sort_keys=True)
    media_root = os.urandom(32).hex()
    grant, custody, meter = (secrets.token_urlsafe(32) for _ in range(3))
    # Signup accepts only the cohort's listed invites. An armed deploy always starts a fresh database, whose
    # identity column numbers the owner's first invites 1 to 8, the most a cohort may list.
    cohort = json.dumps({'owner_user_id': OWNER_ID, 'invite_ids': list(range(1, 9)), 'expires_at': now + 7 * 86400},
                        separators=(',', ':'), sort_keys=True)
    origin = f'https://{account}.r2.cloudflarestorage.com'
    prefix = f'pr{number.group(1)}/'
    access_key, secret_key = keys
    return {
        'site': site, 'prefix': prefix, 'bucket': PREVIEW_BUCKET, 'origin': origin, 'pins': pins,
        'credential_id': credential_id, 'bearer': bearer, 'pepper': pepper, 'created_at': now - 60,
        'app_vars': {
            'PROGRAMMATIC_INGEST_S3_BUCKET': PREVIEW_BUCKET, 'PROGRAMMATIC_INGEST_S3_ORIGIN': origin,
            'PROGRAMMATIC_INGEST_S3_REGION': 'auto', 'NATIVE_REST_PEPPER_VERSION': '1',
            'REQUEST_FULFILMENT_ENABLED': '1', 'REQUEST_FULFILMENT_TEST_SOURCE': 'cc0-tones',
            'REQUEST_FULFILMENT_SOURCE_AUDIO': '1', 'PRIVATE_PLAYBACK_ENABLED': 'true',
            'PRIVATE_PLAYBACK_S3_BUCKET': PREVIEW_BUCKET, 'PUBLIC_BROWSER_PLAYBACK': '1',
            'PRIVATE_PLAYBACK_ENVIRONMENT': pins['environment'], 'PRIVATE_PLAYBACK_LIBRARY': pins['library'],
            'PRIVATE_PLAYBACK_S3_CONFIGURATION': pins['configuration'],
            'PRIVATE_PLAYBACK_ROOT_VERSION': pins['root_version'],
        },
        'app_secrets': {
            'PROGRAMMATIC_INGEST_POLICY': policy, 'NATIVE_REST_PEPPER_BASE64': pepper,
            'PROGRAMMATIC_INGEST_MEDIA_ROOT': media_root, 'REQUEST_FULFILMENT_INGEST_BEARER': bearer,
            'PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID': access_key, 'PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY': secret_key,
            'PRIVATE_PLAYBACK_ROOT_KEY': media_root, 'PRIVATE_PLAYBACK_CUSTODY_SECRET': custody,
            'PLAY_GRANT_SECRET': grant, 'METER_SINK_SECRET': meter, 'PRIVATE_LISTENING_COHORT': cohort,
        },
        'stream_secrets': {
            'PLAY_GRANT_SECRET': grant, 'PRIVATE_PLAYBACK_CUSTODY_SECRET': custody,
            'PRIVATE_PLAYBACK_ROOT_KEY': media_root, 'METER_SINK_SECRET': meter,
            'PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID': access_key, 'PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY': secret_key,
        },
    }


def stream_settings(site, sha, subdomain, bundle, plan):
    """Production's Stream config without its routes, environments and production bindings."""
    config = tomllib.loads(Path('workers/stream/wrangler.toml').read_text())
    for key in ('env', 'build', 'routes', 'analytics_engine_datasets'):
        config.pop(key, None)
    host = f'{site}-web.{subdomain}.workers.dev'
    config.update(
        name=f'{site}-stream', main=str(bundle), workers_dev=False, preview_urls=False,
        compatibility_flags=['enable_request_signal'],
        # Only the legacy /play route reads this bucket; the site's own audio bucket stands in for production's.
        r2_buckets=[{'binding': 'AUDIO_CACHE', 'bucket_name': f'{site}-audio'}],
        # Straight into the app's API entrypoint, so /internal/* is never reachable through the gateway.
        services=[{'binding': 'API', 'service': f'{site}-app', 'entrypoint': 'SiteApi'}],
        limits={'subrequests': 132000},
        vars={
            'ENVIRONMENT': 'test-site', 'BUILD_SHA': sha, 'TEST_SITE_ORIGIN': f'https://{host}',
            'PRIVATE_PLAYBACK_ENABLED': 'true', 'PRIVATE_PLAYBACK_S3_BUCKET': plan['bucket'],
            'PRIVATE_PLAYBACK_S3_ENDPOINT': plan['origin'], 'PRIVATE_PLAYBACK_S3_REGION': 'auto',
            'PRIVATE_PLAYBACK_S3_CONFIGURATION': plan['pins']['configuration'],
            'PRIVATE_PLAYBACK_ROOT_VERSION': plan['pins']['root_version'],
        })
    return config


def database_oid(owner, db):
    oid = psql(owner, f"SELECT oid FROM pg_database WHERE datname = '{db}';").strip()
    if not re.fullmatch(r'[1-9][0-9]{0,9}', oid):
        raise ValueError('database identity unavailable')
    return oid


def overlay_sql(db, runtime, root=Path('.')):
    """The staging storage overlay as one transaction, refused unless none of its tables exist yet."""
    body = '\n'.join(transaction_body(read_source(root.resolve(), name).decode()) for name in OVERLAY_SCHEMAS)
    absent = ' AND '.join(f"pg_catalog.to_regclass('{table}') IS NULL" for table in OVERLAY_TABLES.split(', '))
    # The tables are made by the admin login, which holds the runtime role's rights; hand them over explicitly.
    return f"""{database_guard_sql(db)}
SELECT pg_catalog.pg_advisory_xact_lock({ADVISORY_LOCK_KEY});
DO $overlay$ BEGIN
    IF NOT ({absent}) THEN RAISE EXCEPTION 'storage overlay already present'; END IF;
END $overlay$;
{body}
GRANT ALL ON {OVERLAY_TABLES} TO "{runtime}";
GRANT EXECUTE ON FUNCTION {LOCATOR_CHECK} TO "{runtime}";
"""


def seed_sql(plan):
    """The rows a preview needs before it can ingest and play: identities, the owner and its ingest credential."""
    for value in (*plan['pins'].values(), plan['credential_id'], plan['pepper'], plan['bearer']):
        if not re.fullmatch(r'[A-Za-z0-9_-]+', value):
            raise ValueError('unsafe storage seed value')
    environment, library = plan['pins']['environment'], plan['pins']['library']
    digest = hmac.new(base64.urlsafe_b64decode(plan['pepper'] + '=' * (-len(plan['pepper']) % 4)),
                      plan['bearer'].encode(), hashlib.sha256).hexdigest()
    created = plan['created_at']
    return f"""INSERT INTO public.users (id, email, created_at, role)
    VALUES ('{OWNER_ID}', '{OWNER_EMAIL}', {created}, 'admin') ON CONFLICT (id) DO UPDATE SET role = 'admin';
INSERT INTO public.storage_environments (id) VALUES ('{environment}') ON CONFLICT DO NOTHING;
INSERT INTO public.storage_library_namespaces (id, environment_id, owner_id)
    VALUES ('{library}', '{environment}', NULL) ON CONFLICT DO NOTHING;
INSERT INTO public.native_rest_credentials
    (id, user_id, label, key_prefix, key_hmac, pepper_version, scopes, created_at, expires_at, created_from_ip)
    VALUES ('{plan['credential_id']}', '{OWNER_ID}', 'preview ingest', '{plan['bearer'][:8]}', '{digest}', 1,
            ARRAY['ingest:submit'], {created}, {created + 30 * 86400}, 'preview')
    ON CONFLICT (id) DO UPDATE SET key_hmac = EXCLUDED.key_hmac, expires_at = EXCLUDED.expires_at, revoked_at = NULL;
"""


def rollback_sql(db, plan):
    """Undoes overlay_sql and seed_sql. The rows go first because the tables hold nothing that refers to them."""
    return f"""{database_guard_sql(db)}
DELETE FROM public.native_rest_credentials WHERE id = '{plan['credential_id']}';
DELETE FROM public.storage_library_namespaces WHERE id = '{plan['pins']['library']}';
DELETE FROM public.storage_environments WHERE id = '{plan['pins']['environment']}';
DROP TABLE IF EXISTS public.catalogue_s3_sources, public.private_library_admissions, public.storage_s3_locator_intents;
DROP FUNCTION IF EXISTS {LOCATOR_CHECK};
"""


def rollback_storage_database(owner, plan):
    psql(owner, rollback_sql(owner['PGDATABASE'], plan), single_transaction=True)


def prepare_storage_database(site, plan):
    """Applies the overlay and seed, then returns the database's oid, which the Worker checks on each connect."""
    owner = {**connection_env(os.environ['TEST_SITE_DATABASE_ADMIN_URL']), 'PGDATABASE': f'{site}-db'}
    with Stage('Preview storage overlay'):
        psql(owner, overlay_sql(owner['PGDATABASE'], f'{site}-runtime'), single_transaction=True)
    try:
        with Stage('Preview storage seed'):
            psql(owner, seed_sql(plan), single_transaction=True)
        with Stage('Preview storage database identity'):
            return database_oid(owner, owner['PGDATABASE'])
    except StageError:
        # The overlay is ours now, so leave the database as it was before this deploy touched it.
        with Stage('Preview storage rollback'):
            rollback_storage_database(owner, plan)
        raise


def storage_readback(cloud, site, plan):
    """Reads each Worker back from Cloudflare and returns one sanitized evidence line (names and counts only)."""
    with Stage('Preview storage readback') as stage:
        def bindings(worker):
            settings = stage.api(cloud, 'GET', f'workers/scripts/{worker}/settings')
            return {binding['name']: binding for binding in settings['bindings']}

        app, stream = bindings(f'{site}-app'), bindings(f'{site}-stream')
        wanted = {name: app.get(name, {}).get('type') for name in STORAGE_APP_SECRETS}
        held = {name: stream.get(name, {}).get('type') for name in STORAGE_STREAM_SECRETS}
        if (set(wanted.values()) != {'secret_text'} or set(held.values()) != {'secret_text'}
                or app.get('STREAM', {}).get('type') != 'service' or app['STREAM'].get('service') != f'{site}-stream'
                or app['STREAM'].get('entrypoint')
                or stream.get('API', {}).get('service') != f'{site}-app'
                or stream['API'].get('entrypoint') != 'SiteApi'
                or stream.get('NNTP_POOL', {}).get('type') != 'durable_object_namespace'):
            raise ValueError('storage bindings are incomplete')
        crons = [row['cron'] for row in stage.api(cloud, 'GET', f'workers/scripts/{site}-app/schedules')['schedules']]
        if crons != [FULFILMENT_CRON]:
            raise ValueError('fulfilment tick is not scheduled')
    return (f'app secrets {len(wanted)}, Stream secrets {len(held)}, STREAM and API service bindings present, '
            f'cron {FULFILMENT_CRON}, bucket {plan["bucket"]}, prefix {plan["prefix"]}')


def deploy(key, sha, subdomain, artifact, stream_artifact=None):
    config = site_settings(key, sha, subdomain)
    site = config['name'].removesuffix('-app')
    work = Path(artifact).resolve()
    app = work / 'bundle/app.js'
    if not app.is_file() or not (work / 'assets').is_dir() or any(p.is_symlink() for p in work.rglob('*')):
        raise ValueError('incomplete or unsafe test-site artifact')
    seed = os.environ['TEST_SITE_KEY_SEED']
    if not re.fullmatch(r'[A-Za-z0-9_-]{43}', seed):
        raise ValueError('test-site key seed is missing or malformed')
    gateway_key = hmac.new(seed.encode(), f'{site}:{sha}'.encode(), 'sha256').hexdigest()[:43]
    cloud = NNTuneCloudflare(credential('CLOUDFLARE_API_TOKEN'), credential('CLOUDFLARE_ACCOUNT_ID'))
    # Armed only by the preview storage keys; without them everything below is today's deploy.
    storage = storage_plan(site)
    stream_bundle = None
    if storage:
        config = site_settings(key, sha, subdomain, storage)
        stream = Path(stream_artifact or '/nonexistent').resolve()
        stream_bundle = stream / 'bundle/stream.js'
        if not stream_bundle.is_file() or any(p.is_symlink() for p in stream.rglob('*')):
            raise StageError('Preview storage Stream artifact is missing or unsafe')
        print(f'Preview storage: armed (bucket {storage["bucket"]}, prefix {storage["prefix"]})')
    config['main'] = str(app)
    config['assets']['directory'] = str(work / 'assets')
    fixtures = list(fixture_objects())
    # A Cloudflare failure after the database exists strands it, so prove access first.
    with Stage('Cloudflare preflight') as stage:
        stage.api(cloud, 'GET', 'hyperdrive/configs')
    with Stage('PlanetScale seed'):
        origin, password = seed_database(site)
    if password is None and (storage or app_worker_missing(cloud, site)):
        # A first deploy died before its upload: nothing holds the secrets or the database password. Or storage is
        # armed, and a proof must start with nothing an earlier build published. Remove this site as teardown
        # does, prove it is gone, and start again.
        print('Preview exists: removing it so its storage proof starts clean' if storage
              else 'Preview has no app Worker: removing what its first deploy left and starting again')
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
            id_ = stage.api(cloud, 'POST', 'hyperdrive/configs', {
                'name': f'{site}-hyperdrive', 'origin': {**origin, 'password': password},
                'caching': {'disabled': True}, 'origin_connection_limit': 5,
            })['id']
    with Stage('Hyperdrive readback') as stage:
        if not re.fullmatch(r'[a-f0-9]{32}', id_):
            raise RuntimeError('Hyperdrive identity unavailable')
        drive = stage.api(cloud, 'GET', f'hyperdrive/configs/{id_}')
        if not drive['caching']['disabled'] or drive['origin']['database'] != f'{site}-db':
            raise RuntimeError('Hyperdrive isolation readback failed')
        if reuse and (drive['name'] != f'{site}-hyperdrive'
                      or any(drive['origin'][field] != value for field, value in origin.items())):
            raise RuntimeError('Hyperdrive origin mismatch')
    prepare_preview_database(site, reuse, seed_reused=catalogue_sql)
    # The catalogue is synthetic and lives in the site's own database, so both bindings share one config.
    config['hyperdrive'] = [{'binding': 'HYPERDRIVE', 'id': id_}, {'binding': 'MB_DB', 'id': id_}]
    # The mint bearer exists only here and on the Worker: test_site_app.mjs supplies it, so nobody holds it.
    # A minted admin takes this id, so a walk can act as the request owner.
    api_secrets = {'QA_AUTH_TOKEN': secrets.token_urlsafe(32), 'REQUEST_FULFILMENT_OWNER_ID': OWNER_ID}
    # Paid-mode play issue refuses to start without a grant secret, so a walk could never reach its access check.
    api_secrets['PLAY_GRANT_SECRET'] = secrets.token_urlsafe(32)
    if storage:
        api_secrets.update(storage['app_secrets'])
        api_secrets['PROGRAMMATIC_INGEST_DATABASE_OID'] = prepare_storage_database(site, storage)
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
    if storage:
        # Stream binds the app and the app binds Stream, so the app goes up first, then Stream, then the app again.
        with Stage('Stream Worker upload'):
            publish(stream_settings(site, sha, subdomain, stream_bundle, storage), storage['stream_secrets'])
        with Stage('App Worker Stream binding'):
            publish({**config, 'services': [*config['services'], {'binding': 'STREAM', 'service': f'{site}-stream'}]},
                    api_secrets)
    with Stage('Web Worker upload'):
        publish({'name': f'{site}-web', 'main': str(Path('.github/scripts/test_site_gateway.mjs').resolve()),
                 'compatibility_date': config['compatibility_date'], 'workers_dev': True, 'preview_urls': False, 'routes': [],
                 'services': [{'binding': 'APP', 'service': config['name']}]}, {'TEST_SITE_KEY': gateway_key})
    smoke('https://' + config['vars']['RP_ID'], gateway_key, sha, armed=bool(storage))
    outputs = {'storage': BLOCKED}
    if storage:
        evidence = storage_readback(cloud, site, storage)
        print(f'Preview storage readback: {evidence}')
        outputs = {'storage': 'armed', 'storage_evidence': evidence}
    else:
        print(f'Preview storage: {BLOCKED}')
    if output := os.environ.get('GITHUB_OUTPUT'):
        with open(output, 'a') as out:
            out.writelines(f'{name}={value}\n' for name, value in outputs.items())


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


def smoke(url, key, sha, armed=False):
    class NoRedirect(request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    opener = request.build_opener(NoRedirect())
    opener.addheaders = [('User-Agent', 'NNTunePreviewSmoke/1.0')]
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
    signed_in = {'X-NNTune-Test-Site-Key': key, 'Cookie': f'__Host-nntune-session={session}'}
    if armed:
        # Armed private listening admits only the owner and members holding a plan, and this member holds none.
        # The walk proves an invited member with a plan is admitted on the same build.
        for path, label in ((f'/v1/artists/{artist_mbid("quartet")}', 'Catalogue smoke'),
                            ('/v1/search?q=Dawn&type=track', 'Search smoke')):
            with Stage(label) as stage:
                try:
                    with open_keyed_probe(opener, request.Request(url + path, headers=signed_in), label) as response:
                        stage.status = response.status
                except error.HTTPError as exc:
                    stage.status = exc.code
                    # The Worker adds a request_id to every error a member sees, so compare the rest.
                    body = json.loads(exc.read(4096))
                    if exc.code != 403 or {**body, 'request_id': None} != {**PRIVATE_LISTENING_REFUSAL, 'request_id': None}:
                        raise ValueError('member without a plan is not refused') from None
                else:
                    raise ValueError('member without a plan is not refused')
            print(f'{label} passed: a member without a plan is refused (HTTP 403)')
    else:
        with Stage('Catalogue smoke') as stage:
            page = request.Request(f'{url}/v1/artists/{artist_mbid("quartet")}', headers=signed_in)
            with open_keyed_probe(opener, page, 'Catalogue smoke') as response:
                stage.status = response.status
                if response.status != 200 or b'Preview Quartet' not in response.read(256 * 1024 + 1):
                    raise ValueError('synthetic catalogue is missing')
            print('Catalogue smoke passed (HTTP 200)')
        with Stage('Search smoke') as stage:
            found = request.Request(url + '/v1/search?q=Dawn&type=track', headers=signed_in)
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


if __name__ == '__main__':
    try:
        deploy(*sys.argv[1:])
    except MissingCredential as exc:
        sys.exit(missing_credential_exit(exc))
    except StageError as exc:
        sys.exit(str(exc))
    except Exception:
        sys.exit('test-site deploy or smoke failed; provider details redacted')
