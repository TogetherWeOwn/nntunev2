import json
import os
import tempfile
from io import BytesIO
from pathlib import Path
import unittest
from urllib.error import HTTPError
from unittest.mock import Mock, patch
from urllib.response import addinfourl

from apply_migration import ApplyError
import deploy_test_site as site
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
        self.assertEqual(cfg['services'], [{'binding': 'SESSION_API', 'service': cfg['name'], 'entrypoint': 'SiteApi'}])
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
    def test_armed_smoke_requires_the_private_listening_refusal_for_a_member_without_a_plan(self, send, sleep):
        base = 'https://ts-nntunev2-pr8-web.nntune.workers.dev'
        sha = 'a' * 40
        refusal = json.dumps({**site.PRIVATE_LISTENING_REFUSAL, 'request_id': 'ref-1'}).encode()

        def reply(status, body, path=''):
            response = addinfourl(BytesIO(body), {}, base + path, status)
            response.msg = 'OK'
            return response

        def opening():
            return [reply(200, json.dumps({'ok': True, 'build_sha': sha}).encode(), '/healthz'),
                    reply(200, b'<html>NNTune</html>', '/'),
                    reply(200, b'{"tone-a.flac":177175,"tone-b.flac":176198}', '/__testsite/fixtures'),
                    reply(201, b'{"session":"s"}')]

        def refused(body=refusal):
            return HTTPError(base, 403, 'Forbidden', {}, BytesIO(body))

        # Run 49434987448: an armed preview with the unarmed smoke fails on the catalogue.
        send.side_effect = [*opening(), refused()]
        with patch('builtins.print'), self.assertRaises(site.StageError) as caught:
            site.smoke(base, 'key', sha)
        self.assertEqual(str(caught.exception), 'Catalogue smoke failed (HTTP 403)')

        send.side_effect = [*opening(), refused(), refused(), HTTPError(base, 404, 'gate', {}, None)]
        with patch('builtins.print') as report:
            site.smoke(base, 'key', sha, armed=True)
        self.assertEqual([line.args[0] for line in report.call_args_list][4:], [
            'Catalogue smoke passed: a member without a plan is refused (HTTP 403)',
            'Search smoke passed: a member without a plan is refused (HTTP 403)',
            'Key gate smoke passed (HTTP 404)', f'SMOKE PASS {base} {sha}'])
        self.assertEqual(send.call_args_list[4].args[0].get_header('Cookie'), '__Host-nntune-session=s')

        # A gate that admits everyone, or a 403 for another reason, fails closed.
        for label, late in (('Catalogue', reply(200, b'{"name":"Preview Quartet"}')),
                            ('Catalogue', refused(b'{"code":"forbidden","message":"other","retryable":false}')),
                            ('Search', reply(200, b'{"tracks":[{"title":"Dawn"}]}'))):
            with self.subTest(label=label):
                send.side_effect = [*opening(), *([refused()] if label == 'Search' else []), late]
                with patch('builtins.print'), self.assertRaises(site.StageError) as caught:
                    site.smoke(base, 'key', sha, armed=True)
                self.assertEqual(str(caught.exception).split(' failed')[0], f'{label} smoke')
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


ACCOUNT = 'c' * 32
KEYS = {'PREVIEW_STORAGE_ACCESS_KEY_ID': 'key-id-value', 'PREVIEW_STORAGE_SECRET_ACCESS_KEY': 'key-secret-value'}


def armed_plan(site_name='ts-nntunev2-pr7'):
    with patch.dict(os.environ, {**KEYS, 'CLOUDFLARE_ACCOUNT_ID': ACCOUNT}):
        return site.storage_plan(site_name, now=1_800_000_000)


class PreviewStorage(unittest.TestCase):
    def test_without_both_keys_nothing_is_armed(self):
        for env in ({}, {name: '' for name in KEYS}, {'PREVIEW_STORAGE_ACCESS_KEY_ID': 'x'},
                    {'PREVIEW_STORAGE_SECRET_ACCESS_KEY': 'x'}):
            with self.subTest(env=env), patch.dict(os.environ, {**env, 'CLOUDFLARE_ACCOUNT_ID': ACCOUNT}, clear=False):
                for name in KEYS:
                    if name not in env:
                        os.environ.pop(name, None)
                self.assertIsNone(site.storage_plan('ts-nntunev2-pr7'))
        config = site.site_settings('pr7', 'a' * 40, 'example')
        self.assertNotIn('triggers', config)
        self.assertNotIn('limits', config)
        self.assertEqual(config['compatibility_flags'], ['nodejs_als'])
        self.assertFalse({'PROGRAMMATIC_INGEST_S3_BUCKET', 'REQUEST_FULFILMENT_TEST_SOURCE', 'REQUEST_FULFILMENT_ENABLED',
                          'PRIVATE_PLAYBACK_ENABLED', 'PUBLIC_BROWSER_PLAYBACK'} & set(config['vars']))

    def test_keys_with_a_bad_account_or_site_fail_closed(self):
        for account in ('', 'y', 'A' * 32, 'c' * 31):
            with self.subTest(account=account), patch.dict(os.environ, {**KEYS, 'CLOUDFLARE_ACCOUNT_ID': account}):
                with self.assertRaises(site.StageError):
                    site.storage_plan('ts-nntunev2-pr7')
        with patch.dict(os.environ, {**KEYS, 'CLOUDFLARE_ACCOUNT_ID': ACCOUNT}), self.assertRaises(site.StageError):
            site.storage_plan('ts-nntunev2-staging')

    def test_armed_vars_name_the_one_bucket_the_sites_prefix_and_an_origin_from_the_account(self):
        plan = armed_plan()
        config = site.site_settings('pr7', 'a' * 40, 'example', plan)
        variables = config['vars']
        self.assertEqual(plan['prefix'], 'pr7/')
        self.assertLessEqual(site.site_settings('pr7', 'a' * 40, 'example')['vars'].items(), variables.items())
        self.assertEqual(set(plan['app_vars']), {
            'PROGRAMMATIC_INGEST_S3_BUCKET', 'PROGRAMMATIC_INGEST_S3_ORIGIN', 'PROGRAMMATIC_INGEST_S3_REGION',
            'NATIVE_REST_PEPPER_VERSION', 'REQUEST_FULFILMENT_ENABLED', 'REQUEST_FULFILMENT_TEST_SOURCE',
            'REQUEST_FULFILMENT_SOURCE_AUDIO', 'PRIVATE_PLAYBACK_ENABLED', 'PRIVATE_PLAYBACK_S3_BUCKET',
            'PUBLIC_BROWSER_PLAYBACK', 'PRIVATE_PLAYBACK_ENVIRONMENT', 'PRIVATE_PLAYBACK_LIBRARY',
            'PRIVATE_PLAYBACK_S3_CONFIGURATION', 'PRIVATE_PLAYBACK_ROOT_VERSION'})
        self.assertEqual(variables['PROGRAMMATIC_INGEST_S3_BUCKET'], 'nntunev2-preview-private')
        self.assertEqual(variables['PRIVATE_PLAYBACK_S3_BUCKET'], 'nntunev2-preview-private')
        self.assertEqual(variables['PROGRAMMATIC_INGEST_S3_ORIGIN'], f'https://{ACCOUNT}.r2.cloudflarestorage.com')
        self.assertEqual((variables['REQUEST_FULFILMENT_TEST_SOURCE'], variables['REQUEST_FULFILMENT_SOURCE_AUDIO']),
                         ('cc0-tones', '1'))
        # Production's ingest flag must stay absent, or the preview is no longer its own database target.
        self.assertFalse({'PROGRAMMATIC_INGEST_PRODUCTION_ENABLED', 'NNTUNE_STAGE', 'INGEST_STAGING_ENABLED'} & set(variables))
        self.assertEqual(variables['TEST_SITE_ORIGIN'], variables['RP_ORIGIN'])
        for name in ('ENVIRONMENT', 'LIBRARY', 'S3_CONFIGURATION', 'ROOT_VERSION'):
            self.assertRegex(variables[f'PRIVATE_PLAYBACK_{name}'], site.UUID_V4)
        self.assertEqual(config['compatibility_flags'], ['nodejs_als', 'enable_request_signal'])
        self.assertEqual(config['triggers'], {'crons': ['*/5 * * * *']})
        self.assertEqual(config['limits'], {'cpu_ms': 300000})

    def test_armed_secrets_are_made_per_deploy_agree_across_workers_and_match_the_database_rows(self):
        plan, other = armed_plan(), armed_plan()
        app, stream = plan['app_secrets'], plan['stream_secrets']
        self.assertEqual(set(app) | {'PROGRAMMATIC_INGEST_DATABASE_OID'}, set(site.STORAGE_APP_SECRETS))
        self.assertEqual(set(stream), set(site.STORAGE_STREAM_SECRETS))
        for name in ('PLAY_GRANT_SECRET', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'PRIVATE_PLAYBACK_ROOT_KEY', 'METER_SINK_SECRET'):
            self.assertEqual(app[name], stream[name])
        self.assertEqual(app['PROGRAMMATIC_INGEST_MEDIA_ROOT'], app['PRIVATE_PLAYBACK_ROOT_KEY'])
        self.assertEqual(stream['PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID'], KEYS['PREVIEW_STORAGE_ACCESS_KEY_ID'])
        self.assertEqual(app['PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY'], KEYS['PREVIEW_STORAGE_SECRET_ACCESS_KEY'])
        fixed = {'PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID', 'PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY', 'PRIVATE_LISTENING_COHORT'}
        for name in set(app) - fixed:
            self.assertNotEqual(app[name], other['app_secrets'][name], name)
        policy = json.loads(app['PROGRAMMATIC_INGEST_POLICY'])
        self.assertLessEqual(len(app['PROGRAMMATIC_INGEST_POLICY']), 4096)
        self.assertEqual({key: policy[key] for key in ('environment', 'library', 'configuration', 'root_version')}, plan['pins'])
        self.assertEqual(plan['pins']['root_version'], plan['app_vars']['PRIVATE_PLAYBACK_ROOT_VERSION'])
        [credential] = policy['credentials']
        self.assertRegex(plan['bearer'], r'^ntk_[A-Za-z0-9]{43}$')
        pepper = site.base64.urlsafe_b64decode(app['NATIVE_REST_PEPPER_BASE64'] + '=' * (-len(app['NATIVE_REST_PEPPER_BASE64']) % 4))
        self.assertGreaterEqual(len(pepper), 32)
        self.assertEqual(credential['hmac_sha256'], site.hmac.new(pepper, plan['bearer'].encode(), 'sha256').hexdigest())
        self.assertEqual(app['REQUEST_FULFILMENT_INGEST_BEARER'], plan['bearer'])
        self.assertRegex(app['PRIVATE_PLAYBACK_ROOT_KEY'], r'^[0-9a-f]{64}$')
        for name in ('PRIVATE_PLAYBACK_CUSTODY_SECRET', 'PLAY_GRANT_SECRET', 'METER_SINK_SECRET'):
            self.assertGreaterEqual(len(app[name]), 32)
        cohort = json.loads(app['PRIVATE_LISTENING_COHORT'])
        self.assertEqual(cohort, {'owner_user_id': 'preview-request-owner', 'invite_ids': list(range(1, 9)), 'expires_at': 1_800_000_000 + 7 * 86400})

    def test_stream_config_is_productions_without_its_routes_environments_and_dataset(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('launch', 'ci/production-launch-config.py')
        launch = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(launch)
        production = launch.stream_config({'DEPLOY_SHA': 'a' * 40})
        plan = armed_plan()
        config = site.stream_settings('ts-nntunev2-pr7', 'a' * 40, 'example', Path('/work/bundle/stream.js'), plan)
        for key in ('durable_objects', 'migrations', 'observability', 'compatibility_date'):
            self.assertEqual(config[key], production[key], key)
        self.assertFalse({'env', 'routes', 'build', 'analytics_engine_datasets'} & set(config))
        self.assertEqual((config['name'], config['main'], config['workers_dev'], config['preview_urls']),
                         ('ts-nntunev2-pr7-stream', '/work/bundle/stream.js', False, False))
        self.assertEqual(config['compatibility_flags'], ['enable_request_signal'])
        self.assertEqual(config['services'], [{'binding': 'API', 'service': 'ts-nntunev2-pr7-app', 'entrypoint': 'SiteApi'}])
        self.assertEqual(config['r2_buckets'], [{'binding': 'AUDIO_CACHE', 'bucket_name': 'ts-nntunev2-pr7-audio'}])
        variables = config['vars']
        self.assertEqual(variables['TEST_SITE_ORIGIN'], 'https://ts-nntunev2-pr7-web.example.workers.dev')
        self.assertEqual(variables['PRIVATE_PLAYBACK_S3_ENDPOINT'], f'https://{ACCOUNT}.r2.cloudflarestorage.com')
        self.assertEqual(variables['PRIVATE_PLAYBACK_S3_BUCKET'], 'nntunev2-preview-private')
        self.assertNotIn('PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS', variables)
        for name in ('PRIVATE_PLAYBACK_S3_CONFIGURATION', 'PRIVATE_PLAYBACK_ROOT_VERSION'):
            self.assertEqual(variables[name], plan['app_vars'][name])

    def test_the_overlay_is_guarded_granted_to_the_runtime_and_kept_out_of_the_ledger(self):
        sql = site.overlay_sql('ts-nntunev2-pr7-db', 'ts-nntunev2-pr7-runtime')
        for table in ('storage_s3_locator_intents', 'catalogue_s3_sources', 'private_library_admissions'):
            self.assertIn(f'CREATE TABLE IF NOT EXISTS public.{table}' if table == 'storage_s3_locator_intents'
                          else f'CREATE TABLE public.{table}', sql)
            self.assertIn(f"to_regclass('public.{table}') IS NULL", sql)
        self.assertLess(sql.index('storage overlay already present'), sql.index('CREATE TABLE'))
        self.assertIn('GRANT ALL ON public.storage_s3_locator_intents', sql)
        self.assertIn('TO "ts-nntunev2-pr7-runtime"', sql)
        self.assertNotIn('schema_migrations', sql)
        self.assertNotIn('BEGIN;', sql)

    def test_the_seed_rows_match_the_generated_policy_and_the_rollback_removes_them(self):
        plan = armed_plan()
        seed, rollback = site.seed_sql(plan), site.rollback_sql('ts-nntunev2-pr7-db', plan)
        policy = json.loads(plan['app_secrets']['PROGRAMMATIC_INGEST_POLICY'])
        [credential] = policy['credentials']
        self.assertIn(f"'{credential['id']}', 'preview-request-owner'", seed)
        self.assertIn(credential['hmac_sha256'], seed)
        self.assertIn("VALUES ('preview-request-owner', 'preview-request-owner@example.test'", seed)
        self.assertIn(f"INSERT INTO public.storage_environments (id) VALUES ('{plan['pins']['environment']}')", seed)
        self.assertIn(f"VALUES ('{plan['pins']['library']}', '{plan['pins']['environment']}', NULL)", seed)
        self.assertNotIn(plan['bearer'], seed)
        # Rows first, then the tables they never touched, and the checking function last.
        order = [rollback.index(text) for text in (credential['id'], plan['pins']['library'], plan['pins']['environment'],
                                                   'DROP TABLE IF EXISTS', 'DROP FUNCTION IF EXISTS')]
        self.assertEqual(order, sorted(order))
        for table in ('catalogue_s3_sources', 'private_library_admissions', 'storage_s3_locator_intents'):
            self.assertIn(table, rollback)
        self.assertNotIn('CASCADE', rollback)

    @patch.object(site, 'psql')
    @patch.object(site, 'connection_env', return_value={'PGHOST': 'db.invalid'})
    def test_database_steps_return_the_oid_and_roll_back_only_what_they_applied(self, _env, psql):
        plan = armed_plan('ts-nntunev2-pr7')
        with patch.dict(os.environ, {'TEST_SITE_DATABASE_ADMIN_URL': 'mock'}):
            psql.side_effect = ['', '', '4242\n']
            self.assertEqual(site.prepare_storage_database('ts-nntunev2-pr7', plan), '4242')
            overlay, seed, oid = psql.call_args_list
            self.assertTrue(overlay.kwargs['single_transaction'] and seed.kwargs['single_transaction'])
            self.assertIn('pg_database', oid.args[1])
            self.assertEqual({call.args[0]['PGDATABASE'] for call in psql.call_args_list}, {'ts-nntunev2-pr7-db'})
            # A seed that fails undoes the overlay.
            psql.reset_mock()
            psql.side_effect = [''] + [ApplyError('psql failed'), '']
            with self.assertRaises(site.StageError) as caught:
                site.prepare_storage_database('ts-nntunev2-pr7', plan)
            self.assertEqual(str(caught.exception), 'Preview storage seed failed [ApplyError]')
            self.assertIn('DROP TABLE IF EXISTS', psql.call_args.args[1])
            self.assertEqual(psql.call_count, 3)
            # An overlay that fails changes nothing, so nothing is dropped.
            psql.reset_mock()
            psql.side_effect = ApplyError('psql failed')
            with self.assertRaises(site.StageError):
                site.prepare_storage_database('ts-nntunev2-pr7', plan)
            psql.assert_called_once()
            # A database that answers with no identity is refused and rolled back.
            psql.reset_mock()
            psql.side_effect = ['', '', 'oops', '']
            with self.assertRaises(site.StageError):
                site.prepare_storage_database('ts-nntunev2-pr7', plan)
            self.assertIn('DROP TABLE IF EXISTS', psql.call_args.args[1])

    def readback_http(self, **change):
        site_name = 'ts-nntunev2-pr7'
        secret = lambda name: {'name': name, 'type': 'secret_text'}
        bindings = {
            'app': [*map(secret, site.STORAGE_APP_SECRETS),
                    {'name': 'STREAM', 'type': 'service', 'service': f'{site_name}-stream', 'entrypoint': None}],
            'stream': [*map(secret, site.STORAGE_STREAM_SECRETS),
                       {'name': 'API', 'type': 'service', 'service': f'{site_name}-app', 'entrypoint': 'SiteApi'},
                       {'name': 'NNTP_POOL', 'type': 'durable_object_namespace'}],
        }
        crons = [{'cron': '*/5 * * * *'}]
        bindings.update(change.pop('bindings', {}))
        crons = change.pop('crons', crons)

        def http(method, url, *_):
            path = url.split('/acct/')[1]
            if path.endswith('/schedules'):
                return 200, {'success': True, 'result': {'schedules': crons}}
            worker = 'app' if path == f'workers/scripts/{site_name}-app/settings' else 'stream'
            return 200, {'success': True, 'result': {'bindings': bindings[worker]}}
        cloud = Mock(a='acct', t='token')
        cloud.http.side_effect = http
        return cloud

    def test_readback_reports_names_and_counts_only_and_refuses_an_incomplete_site(self):
        plan = armed_plan()
        evidence = site.storage_readback(self.readback_http(), 'ts-nntunev2-pr7', plan)
        self.assertEqual(evidence, 'app secrets 12, Stream secrets 6, STREAM and API service bindings present, '
                                   'cron */5 * * * *, bucket nntunev2-preview-private, prefix pr7/')
        for value in (*plan['app_secrets'].values(), ACCOUNT):
            self.assertNotIn(value, evidence)
        broken = [
            {'crons': []},
            {'crons': [{'cron': '* * * * *'}]},
            {'bindings': {'app': [{'name': 'STREAM', 'type': 'service', 'service': 'x'}]}},
            {'bindings': {'stream': [{'name': 'API', 'type': 'service', 'service': 'ts-nntunev2-pr7-app'}]}},
        ]
        for change in broken:
            with self.subTest(change=change), self.assertRaises(site.StageError):
                site.storage_readback(self.readback_http(**change), 'ts-nntunev2-pr7', plan)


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


class PreviewRerun(unittest.TestCase):
    def setUp(self):
        self.artifact = self.enterContext(tempfile.TemporaryDirectory())
        (Path(self.artifact) / 'bundle').mkdir()
        (Path(self.artifact) / 'bundle/app.js').touch()
        (Path(self.artifact) / 'assets').mkdir()
        self.enterContext(patch.dict(os.environ, {**BlankCredential.ENV, 'TEST_SITE_DATABASE_ADMIN_URL': 'mock'}))
        for name in KEYS:
            os.environ.pop(name, None)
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
        report.assert_any_call('Preview database reused, originally created at 2026-12-10T12:00:00+00:00')
        self.db.query.assert_not_called()
        self.db.locked.assert_called_once()
        self.assertNotIn('CREATE DATABASE', self.db.locked.call_args.args[1])
        self.assertEqual(self.psql.call_count, 2)
        self.assertEqual(self.psql.call_args.args[0]['PGDATABASE'], 'ts-nntunev2-pr8-db')
        self.assertTrue(all(call.args[0] == 'GET' for call in self.cloud.http.call_args_list))
        app, web = self.publish.call_args_list
        self.assertEqual({binding['id'] for binding in app.args[0]['hyperdrive']}, {self.drive['id']})
        self.assertFalse({'SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64'} & app.args[1].keys())
        self.assertIn('TEST_SITE_KEY', web.args[1])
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

    def armed_deploy(self, *, existing):
        stream = Path(self.artifact) / 'stream'
        (stream / 'bundle').mkdir(parents=True, exist_ok=True)
        (stream / 'bundle/stream.js').touch()
        origin = {'host': 'db.invalid', 'port': 5432, 'database': 'ts-nntunev2-pr8-db', 'scheme': 'postgres',
                  'user': 'ts-nntunev2-pr8-runtime.branch'}
        replies = [(origin, None), (origin, 'pw')] if existing else [(origin, 'pw')]
        seed = self.enterContext(patch.object(site, 'seed_database', side_effect=replies))
        remove = self.enterContext(patch.object(site, 'remove_test_site', return_value=0))
        prepare = self.enterContext(patch.object(site, 'prepare_storage_database', return_value='4242'))
        readback = self.enterContext(patch.object(site, 'storage_readback', return_value='evidence line'))
        steps = Mock()
        for name, mock in (('seed', seed), ('remove', remove), ('prepare', prepare), ('publish', self.publish),
                           ('readback', readback), ('smoke', self.smoke)):
            steps.attach_mock(mock, name)
        output = Path(self.artifact) / 'output'
        env = {**KEYS, 'CLOUDFLARE_ACCOUNT_ID': ACCOUNT, 'GITHUB_OUTPUT': str(output)}
        with patch.dict(os.environ, env), patch('builtins.print') as report:
            site.deploy('pr8', 'b' * 40, 'nntune', self.artifact, str(stream))
        return steps, report, output.read_text()

    def test_armed_deploy_uploads_the_app_then_stream_then_the_app_with_its_binding(self):
        steps, report, output = self.armed_deploy(existing=False)
        self.assertEqual([name for name, *_ in steps.mock_calls],
                         ['seed', 'prepare', 'publish', 'publish', 'publish', 'publish', 'smoke', 'readback'])
        app, stream, app_again, web = self.publish.call_args_list
        self.assertEqual([call.args[0]['name'] for call in self.publish.call_args_list],
                         ['ts-nntunev2-pr8-app', 'ts-nntunev2-pr8-stream', 'ts-nntunev2-pr8-app', 'ts-nntunev2-pr8-web'])
        self.assertNotIn('STREAM', [binding['binding'] for binding in app.args[0]['services']])
        self.assertIn({'binding': 'STREAM', 'service': 'ts-nntunev2-pr8-stream'}, app_again.args[0]['services'])
        self.assertEqual({k: v for k, v in app_again.args[0].items() if k != 'services'},
                         {k: v for k, v in app.args[0].items() if k != 'services'})
        self.assertEqual(app.args[1], app_again.args[1])
        self.assertLessEqual(set(site.STORAGE_APP_SECRETS), set(app.args[1]))
        self.assertEqual(app.args[1]['PROGRAMMATIC_INGEST_DATABASE_OID'], '4242')
        self.assertEqual(set(stream.args[1]), set(site.STORAGE_STREAM_SECRETS))
        for name in site.STORAGE_STREAM_SECRETS[:4]:
            self.assertEqual(stream.args[1][name], app.args[1][name])
        self.assertEqual(stream.args[0]['main'], str(Path(self.artifact).resolve() / 'stream/bundle/stream.js'))
        self.assertEqual(set(web.args[1]), {'TEST_SITE_KEY'})
        self.assertEqual(app.args[0]['triggers'], {'crons': ['*/5 * * * *']})
        self.assertIn('enable_request_signal', app.args[0]['compatibility_flags'])
        self.assertIn('storage=armed\nstorage_evidence=evidence line\n', output)

    def test_armed_deploy_prints_sanitized_evidence_and_never_a_secret_value_or_the_account(self):
        _, report, _ = self.armed_deploy(existing=False)
        lines = [call.args[0] for call in report.call_args_list]
        self.assertIn('Preview storage: armed (bucket nntunev2-preview-private, prefix pr8/)', lines)
        self.assertIn('Preview storage readback: evidence line', lines)
        secrets_ = {**self.publish.call_args_list[0].args[1], **self.publish.call_args_list[1].args[1]}
        for line in lines:
            for value in (*secrets_.values(), *KEYS.values(), ACCOUNT):
                self.assertNotIn(value, line)
        self.assertFalse(any('Preview storage: blocked' in line for line in lines))

    def test_armed_deploy_rebuilds_an_existing_preview_so_the_proof_starts_clean(self):
        steps, _, _ = self.armed_deploy(existing=True)
        self.assertEqual([(name, args[0] if args else None) for name, args, _ in steps.mock_calls][:4], [
            ('seed', 'ts-nntunev2-pr8'),
            ('remove', ['--apply', '--only', 'ts-nntunev2-pr8', '--expire-now']),
            ('remove', ['--only', 'ts-nntunev2-pr8', '--verify-absent']),
            ('seed', 'ts-nntunev2-pr8'),
        ])
        # It was rebuilt, so the fresh site's own secrets exist and no App Worker lookup was needed.
        self.assertLessEqual({'SESSION_SECRET_BASE64', 'VAULT_KEK_BASE64'}, self.publish.call_args_list[0].args[1].keys())

    def test_armed_deploy_needs_the_stream_build_before_anything_is_created(self):
        seed = self.enterContext(patch.object(site, 'seed_database'))
        with patch.dict(os.environ, {**KEYS, 'CLOUDFLARE_ACCOUNT_ID': ACCOUNT}), self.assertRaisesRegex(
                site.StageError, 'Stream artifact is missing'):
            site.deploy('pr8', 'b' * 40, 'nntune', self.artifact)
        seed.assert_not_called()
        self.publish.assert_not_called()

    def test_unarmed_deploy_reports_blocked_and_uploads_only_the_app_and_the_gateway(self):
        output = Path(self.artifact) / 'output'
        with patch.dict(os.environ, {'GITHUB_OUTPUT': str(output)}), patch('builtins.print') as report:
            self.deploy()
        self.assertEqual([call.args[0]['name'] for call in self.publish.call_args_list],
                         ['ts-nntunev2-pr8-app', 'ts-nntunev2-pr8-web'])
        report.assert_any_call('Preview storage: blocked: no preview storage credential')
        self.assertEqual(output.read_text(), 'storage=blocked: no preview storage credential\n')
        self.assertNotIn('triggers', self.publish.call_args_list[0].args[0])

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
        self.assertRegex(app.args[1]['PLAY_GRANT_SECRET'], r'[A-Za-z0-9_-]{43}')
        self.assertNotIn('PLAY_GRANT_SECRET', web.args[1])

    def test_new_database_gets_the_seed_after_its_migrations_and_before_create_is_revoked(self):
        self.db.locked.return_value = json.dumps({'database': False, 'runtime': False})
        self.psql.return_value = '0'
        with patch.object(site, 'load_entries', return_value=[]), patch('builtins.print'):
            site.seed_database('ts-nntunev2-pr8')
        calls = [call.args[1] for call in self.psql.call_args_list]
        self.assertEqual(sum('INSERT INTO mb_release_barcode' in sql for sql in calls), 1)
        self.assertTrue(calls[-1].startswith('REVOKE CREATE'))
        self.assertIn('INSERT INTO mb_artist', calls[-2])

    def test_reuse_after_an_additive_upgrade_seeds_once_with_the_fake_barcode(self):
        self.psql.side_effect = [json.dumps(self.app[:-1]), '', json.dumps(self.app + self.mirror), '']
        self.deploy()
        *_, seed = self.psql.call_args_list
        self.assertEqual(self.seeds(), [seed])
        self.assertEqual(seed.args[1].count('INSERT INTO mb_artist'), 2)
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
