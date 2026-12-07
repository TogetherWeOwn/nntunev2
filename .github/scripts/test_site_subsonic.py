"""Install and qualify one synthetic Subsonic publication on a disposable test site."""

import base64
import hashlib
import hmac
from http.client import HTTPSConnection
from contextlib import closing
from urllib.parse import urlencode
import json
import os
import re
import secrets
import subprocess
import time
import uuid
from pathlib import Path

from apply_migration import psql

TITLE = 'Rank 159 Synthetic Tone'
SCHEMAS = (
    'workers/api/tests/fixtures/storage_s3_locator_schema.sql',
    'workers/ingest/tests/fixtures/catalogue_source_schema.sql',
    'workers/api/src/private_library_schema.sql',
)
def b64(data):
    return base64.urlsafe_b64encode(data).decode().rstrip('=')


COVER = base64.b64decode(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQSZ8NAAHZASfmTK2uAAAAAElFTkSuQmCC',
)


class Trial:
    def __init__(self, artifact, output, plaintext):
        self.artifact = artifact
        self.output = output
        self.plaintext = plaintext
        self.identities = {name: uuid.uuid4() for name in (
            'env', 'lib', 'object', 'generation', 'config', 'map', 'root', 'session', 'track', 'release',
        )}
        self.root = secrets.token_hex(32)
        self.s3_id = secrets.token_hex(16)
        self.s3_secret = secrets.token_hex(32)
        self.shared = {name: secrets.token_urlsafe(32) for name in (
            'PLAY_GRANT_SECRET', 'METER_SINK_SECRET', 'PRIVATE_PLAYBACK_CUSTODY_SECRET',
        )}
        self.shared['PRIVATE_PLAYBACK_ROOT_KEY'] = self.root
        self.session_secret = secrets.token_bytes(32)
        self.pepper = json.dumps({'current_version': 1, 'keys': {'1': secrets.token_urlsafe(32)}})
        self.cover = COVER
        self.media_key = 'media/' + '/'.join(self.identities[name].hex for name in ('object', 'generation'))
        self.page_key = 'media-digests/' + '/'.join(
            [*(self.identities[name].hex for name in ('object', 'generation', 'map')), '00000000'],
        )
        self.receipt = Path(os.environ['RUNNER_TEMP']) / 'subsonic-test-site.jsonl'
        self.now = 0
        self.cookie = None

    def seal(self, source):
        subprocess.run([str(self.artifact / 'seal_subsonic_test_site'), str(source), str(self.output), *(
            self.identities[name].hex for name in ('env', 'lib', 'object', 'generation', 'config', 'map', 'root')
        )], env={'PATH': os.environ['PATH'], 'TEST_SITE_MEDIA_ROOT': self.root}, check=True, timeout=30)
        self.media = (self.output / 'media').read_bytes()
        self.page = (self.output / 'page').read_bytes()
        self.page_hash = (self.output / 'page-hash').read_bytes()
        self.record = (self.output / 'record').read_bytes()
        if (len(self.media) != len(self.plaintext) + 96 or len(self.record) != 230 or
                len(self.page_hash) != 32 or self.record[122:170] != self.media[:48]):
            raise ValueError('Sealed fixture shape differs')

    def seed(self, connection, site):
        if connection['PGDATABASE'] != f'{site}-db' or not re.fullmatch(r'ts-nntunev2-[a-z0-9]{1,32}', site):
            raise ValueError('Refusing to seed a non-disposable database')
        self.now = int(time.time())
        claims = {'session_id': secrets.token_urlsafe(16), 'user_id': 'subsonic-listener', 'created_at': self.now,
                  'issued_at': self.now, 'expires_at': self.now + 1800, 'rotation_counter': 0}
        token = b64(json.dumps(claims).encode())
        self.cookie = token + '.' + b64(hmac.digest(self.session_secret, token.encode(), 'sha256'))
        values = {**{key: str(value) for key, value in self.identities.items()},
                  'issuer': 'subsonic-owner', 'listener': claims['user_id'], 'job': 'subsonic-lane-publication',
                  'invite': '159', 'bucket': f'{site}-audio', 'media_key': self.media_key,
                  'media_version': 'lane-media', 'page_version': 'lane-page', 'title': TITLE,
                  'header': self.media[:48].hex(), 'record': self.record.hex(), 'hash': self.page_hash.hex(),
                  'sid': claims['session_id'], 'start': str(self.now), 'expires': str(claims['expires_at'])}
        for path in SCHEMAS:
            psql(connection, Path(path).read_text(), single_transaction=True)
        fixture = Path('workers/api/tests/fixtures/private_subsonic_test_site.sql').read_text()

        safe = lambda m: "'" + values[m[1]].replace("'", "''") + "'"
        psql(connection, re.sub(r":'([a-z_]+)'", safe, fixture), single_transaction=True)

    def bind(self, site, config, api_secrets, publish):
        host = config['vars']['RP_ID']
        origin_host = host.replace(f'{site}-web.', f'{site}-origin.', 1)
        bucket = f'{site}-audio'
        common = {'compatibility_date': config['compatibility_date'], 'routes': [], 'preview_urls': False}
        publish({**common, 'name': f'{site}-origin', 'workers_dev': True,
                 'main': str(Path('.github/scripts/fixtures/subsonic_origin.mjs').resolve()),
                 'vars': {'ORIGIN_HOST': origin_host, 'BUCKET': bucket, 'MEDIA_KEY': self.media_key,
                          'PAGE_KEY': self.page_key, 'RELEASE': str(self.identities['release'])},
                 'r2_buckets': [{'binding': 'FIXTURES', 'bucket_name': bucket}]},
                {'S3_ID': self.s3_id, 'S3_SECRET': self.s3_secret})
        playback = {'PRIVATE_PLAYBACK_ENABLED': 'true', 'PRIVATE_PLAYBACK_S3_BUCKET': bucket,
                    'PRIVATE_PLAYBACK_S3_CONFIGURATION': str(self.identities['config']),
                    'PRIVATE_PLAYBACK_ROOT_VERSION': str(self.identities['root'])}
        # Bootstrap the private API before attaching the two reciprocal service bindings.
        publish(config, api_secrets)
        publish({**common, 'name': f'{site}-stream', 'workers_dev': False,
                 'main': str(self.artifact / 'stream/worker/shim.mjs'),
                 'compatibility_flags': ['enable_request_signal', 'global_fetch_strictly_public'],
                 'vars': {**playback, 'PRIVATE_PLAYBACK_S3_ENDPOINT': f'https://{origin_host}',
                          'PRIVATE_PLAYBACK_S3_REGION': 'auto'},
                 'services': [{'binding': 'API', 'service': config['name'], 'entrypoint': 'SiteApi'}],
                 'durable_objects': {'bindings': [{'name': 'NNTP_POOL', 'class_name': 'NntpPool'}]},
                 'migrations': [{'tag': 'v1', 'new_sqlite_classes': ['NntpPool']}],
                 'r2_buckets': [{'binding': 'AUDIO_CACHE', 'bucket_name': bucket}]},
                {**self.shared, 'PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID': self.s3_id,
                 'PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY': self.s3_secret}, bundle=True)
        config['compatibility_flags'].append('enable_request_signal')
        config['hyperdrive'].append({'binding': 'MB_DB', 'id': config['hyperdrive'][0]['id']})
        config['services'] = [{'binding': 'STREAM', 'service': f'{site}-stream'},
                              {'binding': 'ART_MB', 'service': f'{site}-origin'}]
        # Native artwork links use the configured origin. The Subsonic image uses the lane's ART_MB service.
        config['vars'].update(playback, SUBSONIC_REST_ENABLED='1', ART_ENABLED='1',
                              ART_PUBLIC_ORIGIN='https://stream-staging.nntune.com',
                              PRIVATE_PLAYBACK_ENVIRONMENT=str(self.identities['env']),
                              PRIVATE_PLAYBACK_LIBRARY=str(self.identities['lib']))
        api_secrets.update(self.shared, SESSION_SECRET_BASE64=b64(self.session_secret),
                           SUBSONIC_INDEX_PEPPER=self.pepper, PRIVATE_LISTENING_COHORT=json.dumps({
                               'owner_user_id': 'subsonic-owner', 'invite_ids': [159], 'expires_at': self.now + 1800,
                               'library_scope': {'environment_id': str(self.identities['env']),
                                                 'library_id': str(self.identities['lib'])},
                           }))

    def log(self, record):
        line = json.dumps(record, sort_keys=True)
        with self.receipt.open('a', encoding='ascii') as handle:
            print(line, file=handle)
        print(line, flush=True)

    def run(self, host, key, sha):
        def call(label, method, path, body=None, headers=None):
            started = time.monotonic()
            with closing(HTTPSConnection(host, timeout=15)) as conn:
                conn.request(method, path, body, {'X-NNTune-Test-Site-Key': key, **(headers or {})})
                reply = conn.getresponse()
                first = reply.read(1)
                ttfb = time.monotonic() - started
                data = first + reply.read(131072)
            self.log({'operation': label, 'http': reply.status, 'ttfb_ms': round(ttfb * 1000, 1),
                      'total_ms': round((time.monotonic() - started) * 1000, 1),
                      'ray': re.fullmatch(r'[0-9a-f]{16}-[A-Z]{3}', reply.getheader('CF-Ray', '') or '') is not None
                          and reply.getheader('CF-Ray') or None})
            if len(data) > 131072:
                raise RuntimeError('Client response exceeds its bound')
            return reply, data

        path = '/v1/subsonic-credentials'
        native = {'Origin': f'https://{host}', 'Sec-Fetch-Site': 'same-origin',
                  'Cookie': '__Host-nntune-session=' + self.cookie, 'Content-Type': 'application/json'}
        self.log({'build': sha, 'host': host})
        minted, receipt = call('mint', 'POST', path, json.dumps({'label': 'isolated smoke', 'auth_mode': 'apikey'}), native)
        if minted.status != 201:
            raise RuntimeError('Fresh credential mint failed')
        issued = json.loads(receipt)
        credential = uuid.UUID(issued['id'])
        track = str(self.identities['track'])

        def rest(operation, **fields):
            form = {'v': '1.16.1', 'c': 'nntune-test-site', 'f': 'json', 'apiKey': issued['api_key'], **fields}
            headers = {'Content-Type': 'application/x-www-form-urlencoded'}
            if operation == 'stream':
                headers['Range'] = 'bytes=0-4095'
            return call(operation, 'POST', f'/rest/{operation}.view', urlencode(form), headers)

        def document(response):
            reply, data = response
            if reply.status != 200 or not reply.getheader('Content-Type', '').startswith('application/json'):
                return {}
            return json.loads(data).get('subsonic-response', {})

        try:
            ping, license_, folders = (document(rest(name)) for name in ('ping', 'getLicense', 'getMusicFolders'))
            search = document(rest('search3', query=TITLE))
            songs = search.get('searchResult3', {}).get('song', [])
            song = next((song for song in songs if song['id'] == track), {})
            cover, image = rest('getCoverArt', id=song.get('coverArt', 'missing'))
            stream, audio = rest('stream', id=track)
            scrobble = document(rest('scrobble', id=track))
            acceptance = {'ping': ping.get('status') == 'ok', 'getLicense': license_.get('license', {}).get('valid') is True,
                          'getMusicFolders': bool(folders.get('musicFolders', {}).get('musicFolder')), 'search3': bool(song),
                          'getCoverArt': cover.status == 200 and cover.getheader('Content-Type') == 'image/png' and image == self.cover,
                          'stream': stream.status == 206 and audio == self.plaintext[:4096] and
                              stream.getheader('Content-Range') == f'bytes 0-4095/{len(self.plaintext)}' and
                              stream.getheader('Content-Type') == 'audio/flac' and
                              'no-store' in stream.getheader('Cache-Control', ''),
                          'scrobble': scrobble.get('status') == 'ok'}
        finally:
            revoked, body = call('revoke', 'DELETE', f'{path}/{credential}', headers=native)
            if revoked.status != 200 or json.loads(body).get('ok') is not True:
                raise RuntimeError('Test credential revocation failed')
        acceptance['revoked'] = document(rest('ping')).get('error', {}).get('code') == 44
        self.log({'acceptance': acceptance})
        if not all(acceptance.values()):
            raise RuntimeError('Hosted Subsonic qualification failed')
