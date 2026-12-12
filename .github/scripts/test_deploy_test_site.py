import os
import tempfile
from io import BytesIO
from pathlib import Path
import unittest
from urllib.error import HTTPError
from urllib.response import addinfourl
from unittest.mock import patch

import deploy_test_site as site


class SiteConfig(unittest.TestCase):
    def test_isolated_workers_dev_config(self):
        cfg = site.site_settings('pr8', 'a' * 40, 'nntune')
        self.assertEqual(cfg['name'], 'ts-nntunev2-pr8-app')
        self.assertEqual((cfg['workers_dev'], cfg['preview_urls'], cfg['routes']), (False, False, []))
        self.assertEqual(cfg['vars']['RP_ID'], 'ts-nntunev2-pr8-web.nntune.workers.dev')
        self.assertEqual(cfg['r2_buckets'][0]['bucket_name'], 'ts-nntunev2-pr8-audio')
        for key, host in [('staging-main', 'nntune'), ('pr8', 'nntune.com'), ('../pr8', 'nntune')]:
            with self.assertRaises(ValueError):
                site.site_settings(key, 'a' * 40, host)

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_bounded_smoke_checks_auth_and_all_four_requests(self, send):
        base = 'https://ts-nntunev2-pr8-web.nntune.workers.dev'
        sha = 'a' * 40
        replies = []
        for path, body in [('/healthz', f'{{"ok": true, "build_sha": "{sha}"}}'.encode()),
                           ('/', b'<html>NNTune</html>'),
                           ('/__testsite/fixtures', b'{"tone-a.flac":177175,"tone-b.flac":176198}')]:
            response = addinfourl(BytesIO(body), {}, base + path, 200)
            response.msg = 'OK'
            replies.append(response)
        send.side_effect = [*replies, HTTPError(base, 404, 'test', {}, None)]
        with patch('builtins.print'):
            site.smoke(base, 'key', sha)
        requests = [call.args[0] for call in send.call_args_list]
        self.assertEqual([r.get_header('X-nntune-test-site-key') for r in requests], ['key'] * 3 + [None])
        self.assertEqual([r.get_header('User-agent') for r in requests], ['NNTunePreviewSmoke/1.0'] * 4)
        self.assertEqual(requests[-1].full_url, base + '/healthz')

    @patch.object(site.request.HTTPSHandler, 'https_open')
    def test_smoke_failure_keeps_only_stage_and_status(self, send):
        base = 'https://example.invalid'
        send.side_effect = HTTPError(base, 403, 'private reason', {}, None)
        with self.assertRaises(RuntimeError) as caught:
            site.smoke(base, 'private key', 'a' * 40)
        self.assertEqual(str(caught.exception), 'Health smoke failed (HTTP 403)')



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
