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
from pathlib import Path
from urllib import error, request

import staging_api_schema_gate as schema
from apply_migration import connection_env, ddl_sql, insert_sql, psql, transaction_body
from nntune_test_site_sweep import (
    FIXTURE_NAMES, MARKER, MissingCredential, NNTuneCloudflare, connect, credential,
    missing_credential_exit, sweep,
)
from staging_apply import load_entries

FIXTURE = Path('fixtures/synthetic-flac/private-staging')
TONES = dict(zip(FIXTURE_NAMES, (177175, 176198), strict=True))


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
                 # Cloudflare's published always-pass Turnstile site key; the switches stay off until an admin turns them on.
                 'TURNSTILE_SITE_KEY': '1x00000000000000000000AA'},
        'r2_buckets': [{'binding': 'TEST_AUDIO', 'bucket_name': f'{name}-audio'}],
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


def seed_database(site):
    db = f'{site}-db'
    runtime = f'{site}-runtime'
    maintenance = connect()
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
        rows = schema.parse_rows(psql(owner, 'SET search_path TO pg_catalog;\n' + schema.ROWS_SQL))
        if not schema.compare(schema.load_expected(), rows):
            raise ValueError('test-site database schema differs from the app manifest')
        print(f'Preview database reused, originally created at {created.isoformat()}')
        return origin, None

    password = secrets.token_urlsafe(32)
    created = dt.datetime.now(dt.timezone.utc)
    marker = MARKER + created.isoformat()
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
    for entry in load_entries(Path('.')):
        if entry['target'] != 'app':
            continue
        data = (Path('migrations') / entry['file']).read_bytes()
        if hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise ValueError('migration checksum mismatch')
        psql(application, transaction_body(data.decode()), single_transaction=True)
        psql(owner, insert_sql(entry['file'], entry['sha256'], 'test-site'), single_transaction=True)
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
        if not isinstance(exc, Exception) or isinstance(exc, MissingCredential):
            return
        status = exc.code if isinstance(exc, error.HTTPError) else self.status
        suffix = f' (HTTP {status})' if type(status) is int and 100 <= status <= 599 else ''
        raise StageError(f'{self.name} failed{suffix}') from None

    def api(self, cloud, method, path, body=None, content_type='application/json'):
        self.status, payload = cloud.http(method, f'{sweep.CF}/accounts/{cloud.a}/{path}', cloud.t, body, content_type)
        if self.status not in (200, 201, 204) or payload.get('success') is False:
            raise RuntimeError('Cloudflare request failed')
        return payload.get('result')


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


def deploy(key, sha, subdomain, artifact):
    config = site_settings(key, sha, subdomain)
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
    cloud = NNTuneCloudflare(credential('CLOUDFLARE_API_TOKEN'), credential('CLOUDFLARE_ACCOUNT_ID'))
    fixtures = list(fixture_objects())
    # A Cloudflare failure after the database exists strands it, so prove access first.
    with Stage('Cloudflare preflight') as stage:
        stage.api(cloud, 'GET', 'hyperdrive/configs')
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
    config['hyperdrive'] = [{'binding': 'HYPERDRIVE', 'id': id_}]
    api_secrets = {}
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
        api_secrets = {name: secrets.token_urlsafe(32) for name in ('SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64')}
    # Cloudflare's published always-pass Turnstile test secret: it checks nothing and protects nothing.
    api_secrets['TURNSTILE_SECRET_KEY'] = '1x0000000000000000000000000000000AA'
    with Stage('App Worker upload'):
        publish(config, api_secrets)
    with Stage('Web Worker upload'):
        publish({'name': f'{site}-web', 'main': str(Path('.github/scripts/test_site_gateway.mjs').resolve()),
                 'compatibility_date': config['compatibility_date'], 'workers_dev': True, 'preview_urls': False, 'routes': [],
                 'services': [{'binding': 'APP', 'service': config['name']}]}, {'TEST_SITE_KEY': key})
    smoke('https://' + config['vars']['RP_ID'], key, sha)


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


def open_keyed_probe(opener, probe):
    # The previous gateway rejects a new build's key with 404 until the update reaches it.
    if probe.selector == '/healthz':
        for delay in (1, 2, 4, 8):
            try:
                return opener.open(probe, timeout=20)
            except error.HTTPError as exc:
                if exc.code != 404:
                    raise
                exc.close()
            print('Health smoke pending (HTTP 404)')
            time.sleep(delay)
    return opener.open(probe, timeout=20)


def smoke(url, key, sha):
    class NoRedirect(request.HTTPRedirectHandler):
        def redirect_request(self, *args, **kwargs):
            return None

    opener = request.build_opener(NoRedirect())
    opener.addheaders = [('User-Agent', 'NNTunePreviewSmoke/1.0')]
    for path, label in (('/healthz', 'Health smoke'), ('/', 'Web smoke'), ('/__testsite/fixtures', 'Fixture smoke')):
        with Stage(label) as stage:
            probe = request.Request(url + path, headers={'X-NNTune-Test-Site-Key': key})
            with open_keyed_probe(opener, probe) as response:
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
