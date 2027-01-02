from email.message import Message
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import threading
import tomllib
from typing import TypedDict, cast
import unittest
from urllib.error import HTTPError
from unittest.mock import Mock, patch
from urllib.request import Request
from urllib.response import addinfourl

from apply_migration import ApplyError
import deploy_test_site as site
from json_boundary import decode_json, expect_object, require_int
import site_catalogue
from staging_api_schema_gate import load_expected


class SiteConfig(unittest.TestCase):
    def test_isolated_workers_dev_config(self):
        cfg = site.site_settings('pr8', 'a' * 40, 'nntune')
        self.assertEqual(cfg['name'], 'ts-nntunev2-pr8-app')
        self.assertEqual((cfg['workers_dev'], cfg['preview_urls'], cfg['routes']), (False, False, []))
        self.assertEqual(cfg['vars']['RP_ID'], 'ts-nntunev2-pr8-web.nntune.workers.dev')
        self.assertEqual(cfg['r2_buckets'][0]['bucket_name'], 'ts-nntunev2-pr8-audio')
        # Member pages open on this site's own origin only, and verify the session through its own API.
        self.assertEqual(cfg['vars']['TEST_SITE_ORIGIN'], 'https://ts-nntunev2-pr8-web.nntune.workers.dev')
        # Its audio comes from its own stand-in, never from the Stream Worker.
        self.assertEqual(cfg['services'], [{'binding': 'SESSION_API', 'service': cfg['name'], 'entrypoint': 'SiteApi'},
                                           {'binding': 'STREAM', 'service': cfg['name'], 'entrypoint': 'SiteStream'}])
        # A cohort would turn every minted member away from the catalogue, so the site's own API has none.
        self.assertNotIn('PRIVATE_LISTENING_COHORT', cfg['vars'])
        for key, host in [('staging-main', 'nntune'), ('pr8', 'nntune.com'), ('../pr8', 'nntune')]:
            with self.assertRaises(ValueError):
                site.site_settings(key, 'a' * 40, host)

    @patch('time.sleep')
    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_bounded_smoke_checks_auth_mint_catalogue_and_the_open_gate(self, send, sleep):
        base = 'https://ts-nntunev2-pr8-web.nntune.workers.dev'
        sha = 'a' * 40
        replies = []
        for path, body in [('/healthz', f'{{"ok": true, "build_sha": "{sha}"}}'.encode()),
                           ('/', b'<html>NNTune</html>'),
                           ('/__testsite/fixtures', b'{"tone-a.flac":177175,"tone-b.flac":176198}')]:
            response = addinfourl(BytesIO(body), {}, base + path, 200)
            response.msg = 'OK'
            replies.append(response)
        for status, body in [(201, b'{"email":"a@example.test","session":"s"}'), (200, b'{"name":"Preview Quartet"}'),
                             (200, b'{"tracks":[{"title":"Dawn"}]}')]:
            response = addinfourl(BytesIO(body), {}, base, status)
            response.msg = 'OK'
            replies.append(response)
        send.side_effect = [*replies, HTTPError(base, 404, 'test', {}, None)]
        with patch('builtins.print') as report:
            site.smoke(base, 'key', sha)
        self.assertEqual([line.args[0] for line in report.call_args_list], [
            'Health smoke passed (HTTP 200)', 'Web smoke passed (HTTP 200)',
            'Fixture smoke passed (HTTP 200)', 'Mint smoke passed (HTTP 201)',
            'Catalogue smoke passed (HTTP 200)', 'Search smoke passed: "Dawn" returns the song (HTTP 200)',
            'Key gate smoke passed (HTTP 404)',
            f'SMOKE PASS {base} {sha}',
        ])
        requests = [call.args[0] for call in send.call_args_list]
        self.assertEqual([r.get_header('X-nntune-test-site-key') for r in requests], ['key'] * 6 + [None])
        self.assertEqual([r.get_header('User-agent') for r in requests], ['NNTunePreviewSmoke/1.0'] * 7)
        self.assertEqual(requests[4].get_header('Cookie'), '__Host-nntune-session=s')
        self.assertEqual(requests[-1].full_url, base + '/healthz')
        sleep.assert_not_called()

    @patch('time.sleep')
    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_every_keyed_probe_waits_out_a_gateway_without_the_new_key(self, send, sleep):
        base = 'https://example.invalid'

        def reply(status, body, path=''):
            response = addinfourl(BytesIO(body), {}, base + path, status)
            response.msg = 'OK'
            return response

        for late, label in enumerate(('Health', 'Web', 'Fixture', 'Mint', 'Catalogue', 'Search')):
            with self.subTest(probe=label):
                sleep.reset_mock()
                replies = [reply(200, json.dumps({'ok': True, 'build_sha': 'a' * 40}).encode(), '/healthz'),
                           reply(200, b'<html>NNTune</html>', '/'),
                           reply(200, b'{"tone-a.flac":177175,"tone-b.flac":176198}', '/__testsite/fixtures'),
                           reply(201, b'{"session":"s"}'), reply(200, b'{"name":"Preview Quartet"}'),
                           reply(200, b'{"tracks":[{"title":"Dawn"}]}'),
                           HTTPError(base, 404, 'private', {}, None)]
                replies.insert(late, HTTPError(base, 404, 'private', {}, None))
                send.side_effect = replies
                with patch('builtins.print') as report:
                    site.smoke(base, 'key', 'a' * 40)
                lines = [line.args[0] for line in report.call_args_list]
                self.assertIn(f'{label} smoke pending (HTTP 404)', lines)
                # The unkeyed gate probe expects its 404 and is sent once.
                self.assertEqual(lines[-2:], ['Key gate smoke passed (HTTP 404)', f'SMOKE PASS {base} {"a" * 40}'])
                sleep.assert_called_once_with(1)

    @patch('time.sleep')
    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_keyed_health_still_checks_the_build_after_a_wait(self, send, sleep):
        base = 'https://example.invalid'
        response = addinfourl(BytesIO(json.dumps({'ok': True, 'build_sha': 'b' * 40}).encode()),
                              {}, base + '/healthz', 200)
        response.msg = 'OK'
        send.side_effect = [HTTPError(base, 404, 'private', {}, None), response]
        with patch('builtins.print'), self.assertRaises(site.StageError) as caught:
            site.smoke(base, 'key', 'a' * 40)
        self.assertEqual(str(caught.exception), 'Health smoke failed (HTTP 200)')
        sleep.assert_called_once()

    @patch('time.sleep')
    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_persistent_keyed_404_fails_closed(self, send, sleep):
        base = 'https://example.invalid'
        send.side_effect = [HTTPError(base, 404, 'private', {}, None) for _ in range(6)]
        with patch('builtins.print'), self.assertRaises(site.StageError) as caught:
            site.smoke(base, 'key', 'a' * 40)
        self.assertEqual(str(caught.exception), 'Health smoke failed (HTTP 404)')
        self.assertGreater(send.call_count, 1)
        self.assertLessEqual(sum(call.args[0] for call in sleep.call_args_list), 15)

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_smoke_failure_keeps_only_stage_and_status(self, send):
        base = 'https://example.invalid'
        send.side_effect = HTTPError(base, 403, 'private reason', {}, None)
        with self.assertRaises(RuntimeError) as caught:
            site.smoke(base, 'private key', 'a' * 40)
        self.assertEqual(str(caught.exception), 'Health smoke failed (HTTP 403)')
        send.assert_called_once()


class Catalogue(unittest.TestCase):
    def test_a_song_is_searchable_and_the_earlier_editions_still_win_ties(self):
        # Track search (0081) reads only release groups with five or more releases.
        [editions] = [editions for _, group, _, _, editions in site_catalogue.GROUPS if group == 'first-light']
        self.assertGreaterEqual(len(editions), 5)
        # Pages and requests settle a tie on the lowest release id, which walks expect to stay put.
        first = ('first-light-1', 'first-light-1-eu', 'first-light-deluxe', 'second-tide-1')
        latest = max(site_catalogue.mbid('release', key) for key in first)
        for key, *_ in editions:
            if key not in first:
                self.assertGreater(site_catalogue.mbid('release', key), latest, key)


def plan_change(probe: Request) -> tuple[int, int]:
    assert isinstance(probe.data, bytes)
    body = expect_object(decode_json(probe.data))
    return require_int(body, 'max_concurrent_streams'), require_int(body, 'expected')


class SmokeResponse(addinfourl):
    msg = 'OK'

    def __init__(self, probe: Request, body: bytes, status: int = 200):
        headers = Message()
        headers['Set-Cookie'] = 'session=s; Path=/'
        super().__init__(BytesIO(body), headers, probe.full_url, status)


class Playback(unittest.TestCase):
    def test_one_admin_and_five_members_play_and_only_the_two_tones_do(self):
        sql = site.seed_sql('ts-nntunev2-pr8-runtime')
        self.assertEqual(sql.count("@example.test', 1, 'admin'"), 1)
        self.assertEqual(sql.count("@example.test', 1, 'member'"), 5)
        self.assertEqual(sql.count('INSERT INTO public.service_accounts'), 2)
        self.assertEqual(sql.count('INSERT INTO public.catalogue_s3_sources'), 2)
        for _, entry in site.playback.songs():
            self.assertIn(entry['sha256'], sql)

    def test_only_the_two_check_subscriptions_move_to_pro_on_reuse(self):
        sql = site.seed_sql('ts-nntunev2-pr8-runtime')
        db = sqlite3.connect(':memory:')
        self.addCleanup(db.close)
        db.execute("ATTACH ':memory:' AS public")
        db.execute("CREATE TABLE public.subscriptions (user_id, stripe_subscription_id, stripe_price_id, plan_id)")
        for user in ('preview-listener', 'preview-owner', 'preview-walk', 'preview-smoke'):
            db.execute("INSERT INTO public.subscriptions VALUES (?, ?, 'preview', 'plus')", (user, user))
            row = next(line for line in sql.splitlines() if line.startswith('INSERT INTO public.subscriptions ')
                       and f"VALUES ('{user}'," in line)
            plan = 'pro' if user in ('preview-walk', 'preview-smoke') else 'plus'
            self.assertIn(f"'preview', '{plan}', 'active'", row)
        upgrade = 'UPDATE public.subscriptions ' + sql.split('UPDATE public.subscriptions ')[1].split(';')[0]
        self.assertEqual(db.execute(upgrade).rowcount, 2)
        self.assertEqual(db.execute(upgrade).rowcount, 0)
        self.assertEqual(dict(db.execute('SELECT user_id, plan_id FROM public.subscriptions')), {
            'preview-listener': 'plus', 'preview-owner': 'plus', 'preview-walk': 'pro', 'preview-smoke': 'pro'})

    def test_a_refused_request_is_named_without_ids_or_provider_text(self):
        play = 'private_browser_eHG7ViLLDRE4MW-pXAs-qg'
        for data, code in ((b'{"code":"internal_error","message":"secret"}', 'internal_error'), (b'error code: 1101', '1101'),
                           (b'<html>secret</html>', 'no error code'), (b'{"code":"Not A Code"}', 'no error code')):
            self.assertEqual(site.refusal('GET', f'/v1/plays/{play}/end', data), f' at GET /v1/plays/.../end, {code}')

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_owner_plus_edits_survive_an_interrupted_smoke(self, send):
        writes: list[tuple[str, int, int]]
        def reply(probe: Request):
            if probe.get_method() == 'PUT':
                plan = probe.full_url.rsplit('/', 1)[1]
                value, expected = plan_change(probe)
                writes.append((plan, expected, value))
                if len(writes) == 1 and outcome in ('masked', 'timeout'):
                    limits['plus'] = 2  # Owner saves after the GET.
                if len(writes) == 1 and outcome == 'rejected':
                    limits[plan] = 5
                stale = limits[plan] != expected
                if not stale:
                    limits[plan] = value
                if len(writes) == 1:
                    if outcome == 'aba':
                        limits['plus'] = 2
                        limits['plus'] = 5
                        limits['plus'] = 2
                    if outcome == 'interrupt':
                        raise KeyboardInterrupt
                    if outcome == 'timeout':
                        raise TimeoutError
                    # A gateway can hide either a 409 or a committed 200.
                    raise HTTPError(probe.full_url, 502, 'gateway', Message(), BytesIO())
                if stale:
                    raise HTTPError(probe.full_url, 409, 'conflict', Message(), BytesIO())
            data = {'magic_token': 't', 'plans': [
                {'plan_id': plan, 'max_concurrent_streams': value} for plan, value in limits.items()]}
            return SmokeResponse(probe, json.dumps(data).encode())

        send.side_effect = reply
        for outcome in ('masked', 'timeout', 'aba', 'interrupt', 'rejected'):
            with self.subTest(outcome=outcome):
                limits, writes = {'plus': 4, 'pro': 4}, []
                with self.assertRaises(KeyboardInterrupt if outcome == 'interrupt' else site.StageError) as caught:
                    site.playback_smoke('https://example.invalid', 'private key')
                if outcome == 'rejected':
                    self.assertIn('HTTP 502', str(caught.exception))
                    self.assertIn('HTTP 409', str(caught.exception))
                self.assertEqual(limits['plus'], 4 if outcome in ('interrupt', 'rejected') else 2)
                self.assertEqual(limits['pro'], 5 if outcome == 'rejected' else 4)
                self.assertEqual(writes, [('pro', 4, 2), ('pro', 2, 4)])

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_a_failed_request_of_the_playback_smoke_says_which_one(self, send):
        send.side_effect = HTTPError('https://example.invalid', 500, 'private reason', Message(), BytesIO(b'error code: 1101'))
        with self.assertRaises(site.StageError) as caught:
            site.playback_smoke('https://example.invalid', 'private key')
        self.assertEqual(str(caught.exception), 'Owner smoke failed at POST /v1/auth/magic/start, 1101 (HTTP 500)')

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_owner_update_outcome_controls_restoration(self, send):
        writes: list[tuple[int, int]]
        def reply(probe: Request):
            nonlocal limit
            if probe.get_method() == 'PUT':
                value, expected = plan_change(probe)
                writes.append((value, expected))
                if len(writes) == 1 and outcome == 'rejected':
                    limit = 2  # A different owner won the race.
                if expected != limit:
                    raise HTTPError(probe.full_url, 409, 'private conflict', Message(), BytesIO(b'private reply'))
                limit = value
                if len(writes) == 1:
                    if outcome == 'gateway':
                        raise HTTPError(probe.full_url, 502, 'private gateway', Message(), BytesIO(b'private reply'))
                    if outcome == 'concurrent':
                        limit = 5
                    raise TimeoutError('private timeout')
            body = json.dumps({'magic_token': 't', 'plans': [{'plan_id': 'pro', 'max_concurrent_streams': limit}]})
            return SmokeResponse(probe, body.encode())

        send.side_effect = reply
        for outcome, final in [('lost', 3), ('gateway', 3), ('rejected', 2), ('concurrent', 5)]:
            with self.subTest(outcome=outcome):
                limit, writes = 3, []
                with self.assertRaises(site.StageError) as caught:
                    site.playback_smoke('https://example.invalid', 'private key')
                self.assertEqual(limit, final)
                self.assertEqual(writes, [(2, 3)] if outcome == 'rejected' else [(2, 3), (3, 2)])
                message = str(caught.exception)
                self.assertNotIn('private', message)
                if outcome in ('lost', 'concurrent'):
                    self.assertIn('Owner smoke failed [TimeoutError]', message)
                if outcome in ('concurrent', 'rejected'):
                    self.assertIn('HTTP 409', message)
                if outcome == 'gateway':
                    self.assertIn('HTTP 502', message)

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_the_smoke_refuses_audio_that_is_not_the_fixture(self, send):
        changes: list[tuple[int, int]] = []
        restore_conflict = False
        listener_gateway_error = False

        def reply(probe: Request):
            path = probe.full_url.removeprefix('https://example.invalid')
            if probe.has_header('Cookie') and probe.get_method() != 'GET':
                self.assertEqual(probe.get_header('X-nntune-page'), '1')
            if probe.get_method() == 'PUT':
                self.assertEqual(path, '/v1/admin/plan-streams/pro')
                changes.append(plan_change(probe))
                if restore_conflict and changes[-1][0] == 1:
                    raise HTTPError(probe.full_url, 409, 'private reason', Message(), BytesIO(b'private reply'))
                if changes[-1][0] == 9:
                    raise HTTPError(probe.full_url, 404, 'test', Message(), None)
            if listener_gateway_error and path == '/v1/plays':
                raise HTTPError(probe.full_url, 502, 'private reason', Message(), BytesIO(b'private reply'))
            if path.startswith('/v1/plays/media/'):
                status, body = 206, b'not the tone'
            else:
                status, body = 200, json.dumps({'magic_token': 't', 'session_binding': 'b', 'playId': 'p', 'plans': [
                    {'plan_id': 'pro', 'max_concurrent_streams': 1}]}).encode()
            return SmokeResponse(probe, body, status)
        send.side_effect = reply
        with patch('builtins.print') as report, self.assertRaises(site.StageError) as caught:
            site.playback_smoke('https://example.invalid', 'private key')
        self.assertEqual(str(caught.exception), 'Listener smoke failed (HTTP 206)')
        self.assertEqual(report.call_count, 1)
        self.assertEqual(changes, [(2, 1), (9, 2), (1, 2)])
        restore_conflict = True
        for listener_gateway_error, failure in (
            (False, 'Listener smoke failed (HTTP 206)'),
            (True, 'Listener smoke failed at POST /v1/plays, no error code (HTTP 502)'),
        ):
            with self.subTest(failure=failure), patch('builtins.print'), self.assertRaises(site.StageError) as caught:
                site.playback_smoke('https://example.invalid', 'private key')
            self.assertEqual(str(caught.exception), failure + '. Owner smoke failed at PUT /v1/admin/plan-streams/pro, no error code (HTTP 409)')
        self.assertTrue(all(call.args[0].get_header('X-nntune-test-site-key') for call in send.call_args_list))


class BlankCredential(unittest.TestCase):
    ENV = {'CLOUDFLARE_API_TOKEN': 'x', 'CLOUDFLARE_ACCOUNT_ID': 'y', 'TEST_SITE_KEY_SEED': 'A' * 43}

    def run_deploy(self, **override):
        env = {**self.ENV, **override}
        with tempfile.TemporaryDirectory() as artifact:
            (Path(artifact) / 'bundle').mkdir()
            (Path(artifact) / 'bundle/app.js').write_text('')
            (Path(artifact) / 'assets').mkdir()
            with patch.dict(os.environ, env), patch.object(site, 'seed_database') as seed, \
                    patch.object(site, 'fixture_objects', return_value=[]):
                with self.assertRaises(site.MissingCredential) as caught:
                    site.deploy('pr8', 'a' * 40, 'nntune', artifact)
        seed.assert_not_called()
        return str(caught.exception)

    def test_blank_cloudflare_token_stops_before_any_database_is_created(self):
        self.assertEqual(self.run_deploy(CLOUDFLARE_API_TOKEN=''), 'CLOUDFLARE_API_TOKEN')
        self.assertEqual(self.run_deploy(CLOUDFLARE_API_TOKEN=' \n'), 'CLOUDFLARE_API_TOKEN')
        self.assertEqual(self.run_deploy(CLOUDFLARE_ACCOUNT_ID=''), 'CLOUDFLARE_ACCOUNT_ID')

    @patch.object(site, 'NNTuneCloudflare')
    def test_rejected_cloudflare_token_creates_no_database(self, cloud):
        cloud.return_value.http.return_value = (403, {'success': False})
        with tempfile.TemporaryDirectory() as artifact:
            (Path(artifact) / 'bundle').mkdir()
            (Path(artifact) / 'bundle/app.js').write_text('')
            (Path(artifact) / 'assets').mkdir()
            with patch.dict(os.environ, self.ENV), patch.object(site, 'seed_database') as seed, \
                    patch.object(site, 'fixture_objects', return_value=[]):
                with self.assertRaises(RuntimeError) as caught:
                    site.deploy('pr8', 'a' * 40, 'nntune', artifact)
        self.assertEqual(str(caught.exception), 'Cloudflare preflight failed (HTTP 403)')
        seed.assert_not_called()

    def test_message_names_the_secret_and_nothing_else(self):
        message = site.missing_credential_exit(site.MissingCredential('CLOUDFLARE_API_TOKEN'))
        self.assertIn('CLOUDFLARE_API_TOKEN is empty', message)


class Migration(TypedDict):
    file: str
    sha256: str
    target: str


def migration_fixture() -> list[Migration]:
    # Build the expected receipts independently of the preview loader.
    with Path('migrations/manifest.toml').open('rb') as stream:
        manifest: dict[str, list[Migration]] = tomllib.load(stream)
    return manifest['migration']


def receipts(entries: list[Migration], target: str) -> list[list[str]]:
    return [[entry['file'], entry['sha256']] for entry in entries if entry['target'] == target]


class PreviewRerun(unittest.TestCase):
    def setUp(self):
        self.artifact = self.enterContext(tempfile.TemporaryDirectory())
        (Path(self.artifact) / 'bundle').mkdir()
        (Path(self.artifact) / 'bundle/app.js').touch()
        (Path(self.artifact) / 'assets').mkdir()
        self.enterContext(patch.dict(os.environ, {**BlankCredential.ENV, 'TEST_SITE_DATABASE_ADMIN_URL': 'mock'}))
        self.enterContext(patch.object(site, 'connection_env', return_value={
            'PGHOST': 'db.invalid', 'PGPORT': '5432', 'PGUSER': 'admin.branch',
        }))
        self.db = self.enterContext(patch.object(site, 'connect')).return_value
        self.enterContext(patch.object(site, 'make_room'))
        marker = site.MARKER + '2026-12-10T12:00:00+00:00'
        self.catalog = {'database': True, 'runtime': True, 'owned': True, 'isolated': True,
                        'db_marker': marker, 'role_marker': marker}
        self.db.locked.return_value = json.dumps(self.catalog)
        self.psql = self.enterContext(patch.object(site, 'psql'))
        self.app = [[name, digest] for name, digest, _ in load_expected()]
        self.mirror = [[e['file'], e['sha256']] for e in site.load_entries(Path('.')) if e['target'] == 'mirror']
        self.psql.return_value = json.dumps(self.app + self.mirror)
        self.publish = self.enterContext(patch.object(site, 'publish'))
        self.smoke = self.enterContext(patch.object(site, 'smoke'))
        self.playback = self.enterContext(patch.object(site, 'playback_smoke'))
        self.cloud = self.enterContext(patch.object(site, 'NNTuneCloudflare')).return_value
        self.cloud.a = 'acct'
        self.drive = {'id': 'a' * 32, 'name': 'ts-nntunev2-pr8-hyperdrive', 'caching': {'disabled': True},
                      'origin': {'host': 'db.invalid', 'port': 5432, 'scheme': 'postgres',
                                 'database': 'ts-nntunev2-pr8-db', 'user': 'ts-nntunev2-pr8-runtime.branch'}}
        self.bindings = [
            {'name': 'HYPERDRIVE', 'type': 'hyperdrive', 'id': self.drive['id']},
            {'name': 'TEST_AUDIO', 'type': 'r2_bucket', 'bucket_name': 'ts-nntunev2-pr8-audio'},
            {'name': 'SESSION_SECRET_BASE64', 'type': 'secret_text'},
            {'name': 'VAULT_KEK_BASE64', 'type': 'secret_text'},
        ]
        self.resources = {'r2/buckets': [{'name': 'ts-nntunev2-pr8-audio'}],
                          'queues': [{'queue_name': 'ts-nntunev2-pr8-jobs'}],
                          'storage/kv/namespaces': [{'title': 'ts-nntunev2-pr8-state'}]}
        self.cloud.get_all.side_effect = self.resources.__getitem__
        self.cloud.http.side_effect = self.http

    def http(self, method, url, *_):
        path = url.split('/acct/')[1]
        if method != 'GET':
            return 200, {'success': True, 'result': {'id': self.drive['id']} if path == 'hyperdrive/configs' else {}}
        responses = {'hyperdrive/configs': [self.drive],
                     'workers/scripts/ts-nntunev2-pr8-app/settings': {'bindings': self.bindings},
                     'hyperdrive/configs/' + self.drive['id']: self.drive}
        return 200, {'success': True, 'result': responses[path]}

    def deploy(self):
        site.deploy('pr8', 'b' * 40, 'nntune', self.artifact)

    def test_fresh_site_still_seeds_a_new_database_and_runtime(self):
        self.db.locked.return_value = json.dumps({'database': False, 'runtime': False})
        self.psql.return_value = '0'
        with patch.object(site, 'load_entries', return_value=[]), patch('builtins.print') as report:
            origin, password = site.seed_database('ts-nntunev2-pr8')
        report.assert_called_once()
        created = report.call_args.args[0].removeprefix('Preview database created at ')
        self.assertIn(site.MARKER + created, self.db.locked.call_args.args[1])
        self.assertIn('CREATE DATABASE "ts-nntunev2-pr8-db"', self.db.locked.call_args.args[1])
        self.assertIn('CREATE ROLE "ts-nntunev2-pr8-runtime"', self.db.locked.call_args.args[1])
        self.assertEqual(origin['user'], 'ts-nntunev2-pr8-runtime.branch')
        self.assertTrue(password)

    def test_existing_site_reuses_database_drive_and_worker_secrets(self):
        with patch('builtins.print') as report:
            self.deploy()
        report.assert_called_once_with('Preview database reused, originally created at 2026-12-10T12:00:00+00:00')
        self.db.query.assert_not_called()
        self.db.locked.assert_called_once()
        self.assertNotIn('CREATE DATABASE', self.db.locked.call_args.args[1])
        self.assertEqual(self.psql.call_count, 2)
        self.assertEqual(self.psql.call_args.args[0]['PGDATABASE'], 'ts-nntunev2-pr8-db')
        self.assertTrue(all(call.args[0] == 'GET' for call in self.cloud.http.call_args_list))
        app, web = self.publish.call_args_list
        self.assertEqual({binding['id'] for binding in app.args[0]['hyperdrive']}, {self.drive['id']})
        self.assertFalse({'SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64'} & app.args[1].keys())
        self.assertEqual(web.args[1]['TEST_PROOF_KEY'], '4efacfef15d98840332687e5391f57c7c03191d6314')
        self.assertNotEqual(web.args[1]['TEST_SITE_KEY'], web.args[1]['TEST_PROOF_KEY'])
        self.assertEqual(self.playback.call_args.args[1], web.args[1]['TEST_PROOF_KEY'])
        self.smoke.assert_called_once()

    def settings_answer(self, status):
        def http(method, url, *rest):
            if url.endswith('/ts-nntunev2-pr8-app/settings'):
                return status, {'success': False}
            return self.http(method, url, *rest)
        self.cloud.http.side_effect = http

    def test_a_reused_database_without_an_app_worker_is_rebuilt_from_nothing(self):
        # A first deploy that dies before the App Worker upload leaves a database and nothing to reuse it with.
        self.settings_answer(404)
        origin = {'host': 'db.invalid', 'port': 5432, 'database': 'ts-nntunev2-pr8-db', 'scheme': 'postgres',
                  'user': 'ts-nntunev2-pr8-runtime.branch'}
        seed = self.enterContext(patch.object(site, 'seed_database', side_effect=[(origin, None), (origin, 'pw')]))
        remove = self.enterContext(patch.object(site, 'remove_test_site', return_value=0))
        steps = Mock()
        steps.attach_mock(seed, 'seed')
        steps.attach_mock(remove, 'remove')
        with patch('builtins.print'):
            self.deploy()
        self.assertEqual([(name, args[0]) for name, args, _ in steps.mock_calls], [
            ('seed', 'ts-nntunev2-pr8'),
            ('remove', ['--apply', '--only', 'ts-nntunev2-pr8', '--expire-now']),
            ('remove', ['--only', 'ts-nntunev2-pr8', '--verify-absent']),
            ('seed', 'ts-nntunev2-pr8'),
        ])
        self.assertLessEqual({'SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64'}, self.secrets().keys())
        self.assertEqual([call.args[1].split('/acct/')[1] for call in self.cloud.http.call_args_list
                          if call.args[0] == 'POST'], ['hyperdrive/configs', 'r2/buckets', 'queues', 'storage/kv/namespaces'])

    def test_an_unanswered_app_worker_lookup_removes_nothing(self):
        self.settings_answer(500)
        remove = self.enterContext(patch.object(site, 'remove_test_site'))
        with patch('builtins.print'), self.assertRaisesRegex(site.StageError, r'Preview bindings failed \(HTTP 500\)'):
            self.deploy()
        remove.assert_not_called()
        self.publish.assert_not_called()

    def test_refuses_unowned_or_incomplete_database(self):
        for change in ({'owned': False}, {'database': False}, {'runtime': False}, {'isolated': False},
                       {'db_marker': None}, {'role_marker': None},
                       {'role_marker': site.MARKER + '2026-12-11T12:00:00+00:00'}):
            with self.subTest(change=change):
                self.assert_rejected_before_seed(change)

    def test_refuses_matching_markers_the_sweep_cannot_date(self):
        for marker in ('unrelated', site.MARKER, site.MARKER + 'oops'):
            with self.subTest(marker=marker):
                self.assert_rejected_before_seed({'db_marker': marker, 'role_marker': marker})

    def test_a_refused_connection_names_its_stage_and_class(self):
        failure = ApplyError('psql failed')
        failure.reason = 'connect-too-many-connections'
        self.enterContext(patch.object(site, 'connect', side_effect=failure))
        with self.assertRaises(site.StageError) as caught:
            self.deploy()
        self.assertEqual(str(caught.exception), 'PlanetScale connect failed [connect-too-many-connections]')
        # Only an ApplyError carries a fixed label; another exception's reason can hold provider text.
        leaky = site.error.URLError('proxy said: secret-host.invalid')
        self.enterContext(patch.object(site, 'connect', side_effect=leaky))
        with self.assertRaises(site.StageError) as caught:
            self.deploy()
        self.assertEqual(str(caught.exception), 'PlanetScale connect failed [URLError]')

    def assert_rejected_before_seed(self, change):
        self.db.locked.reset_mock()
        self.db.locked.return_value = json.dumps({**self.catalog, **change})
        with self.assertRaisesRegex(site.StageError, 'PlanetScale'):
            self.deploy()
        self.db.locked.assert_called_once()
        self.psql.assert_not_called()
        self.publish.assert_not_called()
        self.assertTrue(all(call.args[0] == 'GET' for call in self.cloud.http.call_args_list))

    def test_adds_missing_mirror_to_a_complete_app_ledger_before_upload(self):
        self.psql.side_effect = [json.dumps(self.app), '', json.dumps(self.app + self.mirror), '']
        self.deploy()
        read, apply, verify, _seed = self.psql.call_args_list
        self.assertEqual(read, verify)
        self.assertTrue(apply.kwargs['single_transaction'])
        self.assertEqual(apply.args[0]['PGDATABASE'], 'ts-nntunev2-pr8-db')
        sql = apply.args[1]
        self.assertNotIn('CREATE DATABASE', sql)
        self.assertIn('CREATE TABLE IF NOT EXISTS mb_artist', sql)
        self.assertEqual(sql.count('INSERT INTO public.schema_migrations'), len(self.mirror))
        for filename, digest in self.mirror:
            self.assertIn(site.insert_sql(filename, digest, 'test-site', on_conflict=False), sql)
        self.assertEqual(self.publish.call_count, 2)
        self.smoke.assert_called_once()

    def test_refuses_partial_unknown_duplicate_and_ahead_ledgers(self):
        full = self.app + self.mirror
        for rows in ([], self.app[:site.PREVIEW_BASELINES['app'] - 1], self.app[1:], self.app + self.mirror[:1],
                     full + [full[0]], full + [['9999_future.sql', 'a' * 64]],
                     [[full[0][0], 'b' * 64]] + full[1:]):
            with self.subTest(count=len(rows)):
                self.psql.reset_mock()
                self.psql.return_value = json.dumps(rows)
                with self.assertRaisesRegex(site.StageError, 'Preview migration ledger'):
                    self.deploy()
                self.psql.assert_called_once()
                self.publish.assert_not_called()
                self.smoke.assert_not_called()

    def test_mirror_grants_include_the_edition_view_and_exclude_import_tables(self):
        entries = migration_fixture()
        app = receipts(entries, 'app')
        self.psql.side_effect = [json.dumps(app), '', json.dumps(app + receipts(entries, 'mirror')), '']
        self.deploy()
        _read, apply, _verify, _seed = self.psql.call_args_list
        if not isinstance(apply.args[1], str):
            self.fail("expected the preview migration SQL")
        sql = apply.args[1]
        self.assertIn("relkind = 'v' AND relname = 'mb_search_edition'", sql)
        self.assertIn("left(relname, 10) <> 'mb_import_'", sql)

    def test_incompatible_receipts_never_reach_migration_or_reseed(self):
        entries = migration_fixture()
        app = receipts(entries, 'app')
        mirror = receipts(entries, 'mirror')
        self.assertEqual(app[82][0], '0104_recording_explicit.sql')
        canonical = next(row for row in app if row[0] == '0110_track_request_release.sql')
        former = ['0105_track_request_release.sql', canonical[1]]
        replaced = [former if row == canonical else row for row in app]
        for rows in (app[:83], app[:83] + mirror[:22], app + mirror[:22],
                     replaced, replaced + mirror, [former, *app], [*app, former]):
            with self.subTest(count=len(rows), first=rows[0][0]):
                self.psql.reset_mock()
                self.psql.return_value = json.dumps(rows)
                with self.assertRaisesRegex(site.StageError, 'Preview migration ledger'):
                    self.deploy()
                self.psql.assert_called_once()
                self.publish.assert_not_called()
                self.smoke.assert_not_called()

    def test_unrecognized_mirror_bootstrap_stops_before_writes(self):
        entries = migration_fixture()
        last = next(e for e in entries if e['file'] == '0122_mb_search_edition.sql')
        self.psql.return_value = json.dumps(receipts(entries, 'app'))
        with patch.dict(last, sha256='0' * 64), patch.object(site, 'load_entries', return_value=entries):
            with self.assertRaisesRegex(site.StageError, 'Preview migrations'):
                self.deploy()
        self.psql.assert_called_once()
        self.publish.assert_not_called()
        self.smoke.assert_not_called()

    def test_incomplete_migration_readback_stops_publication(self):
        self.psql.side_effect = [json.dumps(self.app), '', json.dumps(self.app + self.mirror[:-1])]
        with self.assertRaisesRegex(site.StageError, 'Preview migration readback'):
            self.deploy()
        self.publish.assert_not_called()
        self.smoke.assert_not_called()

    def test_reuse_seed_runs_only_after_a_verified_ledger(self):
        complete = json.dumps(self.app + self.mirror)
        old = json.dumps(self.app)
        seed = Mock(return_value='SELECT 1;')
        for replies in ([complete], [old, '', complete]):
            with self.subTest(upgrade=len(replies) > 1):
                self.psql.reset_mock()
                self.psql.side_effect = [*replies, '']
                site.prepare_preview_database('ts-nntunev2-pr8', True, seed_reused=seed)
                self.assertEqual(self.psql.call_count, len(replies) + 1)
                call = self.psql.call_args
                self.assertEqual(call.args[0]['PGDATABASE'], 'ts-nntunev2-pr8-db')
                self.assertEqual(call.args[1], 'SELECT 1;')
                self.assertTrue(call.kwargs['single_transaction'])
        seed.reset_mock()
        self.psql.side_effect = [complete, old, '', old]
        site.prepare_preview_database('ts-nntunev2-pr8', False, seed_reused=seed)
        with self.assertRaisesRegex(site.StageError, 'Preview migration readback'):
            site.prepare_preview_database('ts-nntunev2-pr8', True, seed_reused=seed)
        seed.assert_not_called()

    def test_only_additive_changes_can_extend_a_complete_preview(self):
        entries = site.load_entries(Path('.'))
        extra = {'file': '9999_example.sql', 'target': 'app', 'sha256': 'c' * 64}
        before = self.app + self.mirror
        after = before + [[extra['file'], extra['sha256']]]
        with patch.object(site, 'load_entries', return_value=entries + [extra]):
            self.psql.return_value = json.dumps(before)
            for body in ('DROP TABLE public.users;', 'DELETE FROM public.users;',
                         'ALTER TABLE public.users ADD COLUMN note text, DROP COLUMN id;'):
                with patch.object(site, 'migration_body', return_value=body):
                    with self.assertRaisesRegex(site.StageError, 'Preview migrations'):
                        self.deploy()
                self.psql.assert_called_once()
                self.psql.reset_mock()
                self.publish.assert_not_called()
            self.psql.side_effect = [json.dumps(before), '', json.dumps(after), '']
            change = 'ALTER TABLE public.users ADD COLUMN preview_note text;'
            with patch.object(site, 'migration_body', return_value=change):
                self.deploy()
            self.assertIn(change, self.psql.call_args_list[1].args[1])
            self.smoke.assert_called_once()

    def test_refuses_another_runtime_or_missing_site_resources(self):
        with patch.dict(self.drive['origin'], user='ts-nntunev2-pr80-runtime.branch'):
            with self.assertRaisesRegex(site.StageError, 'Hyperdrive readback'):
                self.deploy()
        with patch.dict(self.bindings[-1], type='plain_text'):
            with self.assertRaisesRegex(site.StageError, 'Preview bindings'):
                self.deploy()
        self.resources['queues'] = [{'queue_name': 'ts-nntunev2-pr80-jobs'}]
        with self.assertRaisesRegex(site.StageError, 'Preview inventory'):
            self.deploy()
        self.publish.assert_not_called()
        self.assertTrue(all(call.args[0] == 'GET' for call in self.cloud.http.call_args_list))

    def seeds(self):
        return [call for call in self.psql.call_args_list if 'INSERT INTO mb_artist' in str(call.args[1])]

    def secrets(self):
        return self.publish.call_args_list[0].args[1]

    def test_first_deploy_seeds_the_catalogue_once_and_arms_a_fresh_bearer(self):
        self.enterContext(patch.object(site, 'seed_database', return_value=(
            {'host': 'db.invalid', 'port': 5432, 'database': 'ts-nntunev2-pr8-db', 'scheme': 'postgres',
             'user': 'ts-nntunev2-pr8-runtime.branch'}, 'pw')))
        self.psql.side_effect = [json.dumps(self.app + self.mirror)]
        self.deploy()
        app, web = self.publish.call_args_list
        self.assertEqual(self.seeds(), [])  # seed_database seeds a new site itself; no second pass
        self.assertEqual({binding['binding'] for binding in app.args[0]['hyperdrive']}, {'HYPERDRIVE', 'MB_DB'})
        self.assertEqual(app.args[0]['vars']['QA_CODE_SEAM'], '1')
        self.assertNotIn('QA_AUTH_TOKEN', app.args[0]['vars'])
        self.assertRegex(app.args[1]['QA_AUTH_TOKEN'], r'[A-Za-z0-9_-]{43}')
        self.assertNotIn('QA_AUTH_TOKEN', web.args[1])
        self.assertNotIn('TEST_PLAYBACK', app.args[0]['vars'])
        settings = json.loads(app.args[1]['TEST_PLAYBACK'])
        self.assertNotEqual(settings['PLAY_GRANT_SECRET'], site.playback.playback_settings()['PLAY_GRANT_SECRET'])
        self.assertLessEqual(len(settings['PRIVATE_LISTENING_COHORT']), 1024)  # the API refuses to start on more
        self.assertNotIn('TEST_PLAYBACK', web.args[1])
        self.assertRegex(cast(dict[str, str], app.args[1])['PLAY_GRANT_SECRET'], r'[A-Za-z0-9_-]{43}')
        self.assertNotIn('PLAY_GRANT_SECRET', cast(dict[str, str], web.args[1]))

    def test_new_database_gets_the_seed_after_its_migrations_and_before_create_is_revoked(self):
        self.db.locked.return_value = json.dumps({'database': False, 'runtime': False})
        self.psql.return_value = '0'
        with patch.object(site, 'load_entries', return_value=[]), patch('builtins.print'):
            site.seed_database('ts-nntunev2-pr8')
        calls = [call.args[1] for call in self.psql.call_args_list]
        self.assertEqual(sum('INSERT INTO mb_release_barcode' in sql for sql in calls), 1)
        self.assertTrue(calls[-1].startswith('REVOKE CREATE'))
        self.assertIn('INSERT INTO mb_artist', calls[-2])

    def test_reuse_after_adding_the_mirror_seeds_once_with_the_fake_barcode(self):
        self.assertGreaterEqual(len(self.app), site.PREVIEW_BASELINES['app'])
        self.psql.side_effect = [json.dumps(self.app), '', json.dumps(self.app + self.mirror), '']
        self.deploy()
        *_, seed = self.psql.call_args_list
        self.assertEqual(self.seeds(), [seed])
        self.assertEqual(seed.args[1].count('INSERT INTO mb_artist'), 3)
        self.assertIn(site_catalogue.FAKE_BARCODE, seed.args[1])
        self.assertTrue(seed.kwargs['single_transaction'])
        self.assertEqual(self.psql.call_args_list.index(seed), 3)  # after the verified ledger
        self.assertEqual(self.publish.call_count, 2)

    def test_second_reuse_with_no_changes_replays_the_seed_without_touching_the_ledger(self):
        complete = json.dumps(self.app + self.mirror)
        seen = []
        for _ in range(2):
            self.psql.reset_mock()
            self.publish.reset_mock()
            self.psql.side_effect = [complete, '']
            self.deploy()
            read, seed = self.psql.call_args_list
            self.assertNotIn('INSERT INTO public.schema_migrations', seed.args[1])
            self.assertEqual(self.seeds(), [seed])
            seen.append((seed.args[1], self.secrets()['QA_AUTH_TOKEN']))
        self.assertEqual(seen[0][0], seen[1][0])  # replaying is safe: every insert is ON CONFLICT DO NOTHING
        self.assertNotEqual(seen[0][1], seen[1][1])
        inserts = [line for line in seen[0][0].splitlines() if line.startswith('INSERT')]
        self.assertTrue(inserts and all(line.endswith('ON CONFLICT DO NOTHING;') for line in inserts))


class RealHttpCloudflareTests(unittest.TestCase):
    SITE = 'ts-nntunev2-pr8'
    DRIVE_ID = 'a' * 32

    def _start_fake_cf(
        self,
        responder: site.sweep.Callable[[str, str], tuple[int, bytes]],
    ) -> tuple[str, list[tuple[str, str]]]:
        seen: list[tuple[str, str]] = []

        class _Handler(BaseHTTPRequestHandler):
            def log_message(self, _format: str, *_args: object) -> None:
                return None

            def _handle(self) -> None:
                length = int(self.headers.get('Content-Length') or 0)
                if length:
                    self.rfile.read(length)
                path = self.path.split('?', 1)[0]
                seen.append((self.command, path))
                code, raw = responder(self.command, path)
                self.send_response(code)
                if raw:
                    self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                if raw:
                    self.wfile.write(raw)

            do_GET = _handle
            do_POST = _handle
            do_PUT = _handle

        server = ThreadingHTTPServer(('127.0.0.1', 0), _Handler)
        thread = threading.Thread(target=server.serve_forever, kwargs={'poll_interval': 0.01}, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return f'http://127.0.0.1:{server.server_port}', seen

    def _prepare_deploy_env(
        self,
    ) -> tuple[
        str,
        dict[str, object],
        list[tuple[dict[str, object], dict[str, str]]],
        list[tuple[str, str, str]],
        list[tuple[str, bool]],
    ]:
        artifact = self.enterContext(tempfile.TemporaryDirectory())
        (Path(artifact) / 'bundle').mkdir()
        (Path(artifact) / 'bundle/app.js').touch()
        (Path(artifact) / 'assets').mkdir()
        self.enterContext(patch.dict(os.environ, {**BlankCredential.ENV, 'TEST_SITE_DATABASE_ADMIN_URL': 'mock'}))
        origin: dict[str, object] = {
            'host': 'db.invalid', 'port': 5432, 'scheme': 'postgres',
            'database': f'{self.SITE}-db', 'user': f'{self.SITE}-runtime.branch',
        }
        published: list[tuple[dict[str, object], dict[str, str]]] = []
        smoked: list[tuple[str, str, str]] = []
        prepared: list[tuple[str, bool]] = []

        def fake_publish(config: dict[str, object], secrets_: dict[str, str]) -> None:
            published.append((config, secrets_))

        def fake_smoke(url: str, key: str, sha: str) -> None:
            smoked.append((url, key, sha))

        def fake_prepare(site_name: str, reuse: bool, *, seed_reused: object = None) -> None:
            _ = seed_reused
            prepared.append((site_name, reuse))

        self.enterContext(patch.object(site, 'publish', side_effect=fake_publish))
        self.enterContext(patch.object(site, 'smoke', side_effect=fake_smoke))
        self.enterContext(patch.object(site, 'playback_smoke'))
        self.enterContext(patch.object(site, 'prepare_preview_database', side_effect=fake_prepare))
        return artifact, origin, published, smoked, prepared

    def _hyperdrive_ids(self, config: dict[str, object]) -> set[str]:
        bindings = site.expect_list(config.get('hyperdrive'), label='hyperdrive config')
        return {
            site.require_str(site.expect_object(entry, label='hyperdrive binding'), 'id', label='hyperdrive binding')
            for entry in bindings
        }

    def test_new_preview_deploy_decodes_real_http_json_objects_and_preserves_204_and_empty_200(self) -> None:
        artifact, origin, published, smoked, prepared = self._prepare_deploy_env()
        drive: dict[str, object] = {
            'id': self.DRIVE_ID, 'name': f'{self.SITE}-hyperdrive',
            'caching': {'disabled': True}, 'origin': origin,
        }

        def respond(method: str, path: str) -> tuple[int, bytes]:
            if method == 'GET' and path.endswith('/hyperdrive/configs'):
                return 200, json.dumps({'success': True, 'result': []}).encode()
            if method == 'POST' and path.endswith('/hyperdrive/configs'):
                return 200, json.dumps({'success': True, 'result': {'id': self.DRIVE_ID}}).encode()
            if method == 'GET' and path.endswith(f'/hyperdrive/configs/{self.DRIVE_ID}'):
                return 200, json.dumps({'success': True, 'result': drive}).encode()
            if method == 'POST' and path.endswith('/r2/buckets'):
                return 200, json.dumps({'success': True, 'result': {}}).encode()
            if method == 'PUT' and path.endswith('/objects/tone-a.flac'):
                return 204, b''
            if method == 'PUT' and path.endswith('/objects/tone-b.flac'):
                return 200, b''
            if method == 'POST' and path.endswith('/queues'):
                return 201, json.dumps({'success': True, 'result': {}}).encode()
            if method == 'POST' and path.endswith('/storage/kv/namespaces'):
                return 200, json.dumps({'success': True}).encode()
            return 404, json.dumps({'success': False}).encode()

        base, seen = self._start_fake_cf(respond)
        with patch.object(site.sweep, 'CF', base), \
                patch.object(site, 'seed_database', return_value=(origin, 'pw')), \
                patch.object(site, 'fixture_objects', return_value=[('tone-a.flac', b'a'), ('tone-b.flac', b'b')]):
            site.deploy('pr8', 'b' * 40, 'nntune', artifact)

        self.assertEqual(len(published), 2)
        self.assertEqual(self._hyperdrive_ids(published[0][0]), {self.DRIVE_ID})
        self.assertEqual(prepared, [(self.SITE, False)])
        self.assertEqual(len(smoked), 1)
        self.assertIn(('PUT', f'/accounts/y/r2/buckets/{self.SITE}-audio/objects/tone-a.flac'), seen)
        self.assertIn(('PUT', f'/accounts/y/r2/buckets/{self.SITE}-audio/objects/tone-b.flac'), seen)

    def test_existing_preview_deploy_decodes_real_http_and_get_all_json_objects(self) -> None:
        artifact, origin, published, smoked, prepared = self._prepare_deploy_env()
        drive: dict[str, object] = {
            'id': self.DRIVE_ID, 'name': f'{self.SITE}-hyperdrive',
            'caching': {'disabled': True}, 'origin': origin,
        }
        bindings = [
            {'name': 'HYPERDRIVE', 'type': 'hyperdrive', 'id': self.DRIVE_ID},
            {'name': 'TEST_AUDIO', 'type': 'r2_bucket', 'bucket_name': f'{self.SITE}-audio'},
            {'name': 'SESSION_SECRET_BASE64', 'type': 'secret_text'},
            {'name': 'VAULT_KEK_BASE64', 'type': 'secret_text'},
        ]

        def respond(method: str, path: str) -> tuple[int, bytes]:
            if method != 'GET':
                return 500, json.dumps({'success': False}).encode()
            if path.endswith('/hyperdrive/configs'):
                return 200, json.dumps({'success': True, 'result': [drive]}).encode()
            if path.endswith(f'/workers/scripts/{self.SITE}-app/settings'):
                return 200, json.dumps({'success': True, 'result': {'bindings': bindings}}).encode()
            if path.endswith('/r2/buckets'):
                return 200, json.dumps({'success': True, 'result': {'buckets': [{'name': f'{self.SITE}-audio'}]}}).encode()
            if path.endswith('/queues'):
                return 200, json.dumps({'success': True, 'result': [{'queue_name': f'{self.SITE}-jobs'}]}).encode()
            if path.endswith('/storage/kv/namespaces'):
                return 200, json.dumps({'success': True, 'result': [{'title': f'{self.SITE}-state'}]}).encode()
            if path.endswith(f'/hyperdrive/configs/{self.DRIVE_ID}'):
                return 200, json.dumps({'success': True, 'result': drive}).encode()
            return 404, json.dumps({'success': False}).encode()

        base, seen = self._start_fake_cf(respond)
        with patch.object(site.sweep, 'CF', base), \
                patch.object(site, 'seed_database', return_value=(origin, None)), \
                patch.object(site, 'fixture_objects', return_value=[]):
            site.deploy('pr8', 'b' * 40, 'nntune', artifact)

        self.assertTrue(seen and all(method == 'GET' for method, _ in seen))
        self.assertEqual(len(published), 2)
        self.assertEqual(self._hyperdrive_ids(published[0][0]), {self.DRIVE_ID})
        self.assertEqual(prepared, [(self.SITE, True)])
        self.assertEqual(len(smoked), 1)

    def test_real_http_rejects_malformed_cloudflare_responses_without_leaking_body(self) -> None:
        cases: list[tuple[str, int, bytes]] = [
            ('non-json 200', 200, b'<html>secret-edge-host</html>'),
            ('array 200', 200, b'[]'),
            ('null 200', 200, b'null'),
            ('success false', 200, b'{"success": false, "errors": [{"message": "secret-edge-host"}]}'),
            ('non-bool success', 200, b'{"success": "true", "result": []}'),
            ('missing success', 200, b'{"result": []}'),
            ('non-json 201', 201, b'secret-edge-host'),
        ]
        for label, status, payload in cases:
            with self.subTest(case=label):
                base, _ = self._start_fake_cf(lambda _m, _p, s=status, b=payload: (s, b))
                with patch.object(site.sweep, 'CF', base):
                    cloud = site.NNTuneCloudflare('tok', 'acct')
                    with self.assertRaises(site.StageError) as caught:
                        with site.Stage('Cloudflare preflight') as stage:
                            stage.api(cloud, 'GET', 'hyperdrive/configs')
                self.assertEqual(str(caught.exception), f'Cloudflare preflight failed (HTTP {status})')
                self.assertNotIn('secret-edge-host', str(caught.exception))

        # Preflight rejects empty 204 or non-list result; readback rejects wrong port type.
        base_empty, _ = self._start_fake_cf(lambda _m, _p: (204, b''))
        with patch.object(site.sweep, 'CF', base_empty):
            cloud = site.NNTuneCloudflare('tok', 'acct')
            with site.Stage('R2 fixture upload') as stage:
                self.assertIsNone(stage.api(cloud, 'PUT', f'r2/buckets/{self.SITE}-audio/objects/tone-a.flac', b'a'))
            with self.assertRaises(site.StageError) as caught:
                with site.Stage('Cloudflare preflight') as stage:
                    site.expect_list(stage.api(cloud, 'GET', 'hyperdrive/configs'), label='Cloudflare preflight result')
            self.assertEqual(str(caught.exception), 'Cloudflare preflight failed (HTTP 204)')

        bad_origin: dict[str, object] = {
            'host': 'db.invalid', 'port': True, 'scheme': 'postgres',
            'database': f'{self.SITE}-db', 'user': f'{self.SITE}-runtime.branch',
        }
        self.assertFalse(site._origin_matches(
            site.expect_object(bad_origin),
            {'host': 'db.invalid', 'port': 1, 'scheme': 'postgres',
             'database': f'{self.SITE}-db', 'user': f'{self.SITE}-runtime.branch'},
        ))
