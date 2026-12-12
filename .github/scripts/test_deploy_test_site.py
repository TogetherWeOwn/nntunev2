from io import BytesIO
from pathlib import Path
import tempfile
import unittest
from urllib.error import HTTPError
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

    @patch.object(site.request, 'build_opener')
    def test_bounded_smoke_checks_auth_and_all_four_requests(self, make_opener):
        base = 'https://ts-nntunev2-pr8-web.nntune.workers.dev'
        sha = 'a' * 40
        replies = []
        for path, body in [('/healthz', f'{{"ok": true, "build_sha": "{sha}"}}'.encode()),
                           ('/', b'<html>NNTune</html>'),
                           ('/__testsite/fixtures', b'{"tone-a.flac":177175,"tone-b.flac":176198}')]:
            response = BytesIO(body)
            response.url, response.status = base + path, 200
            replies.append(response)
        opener = make_opener.return_value
        opener.open.side_effect = [*replies, HTTPError(base, 404, 'test', {}, None)]
        site.smoke(base, 'key', sha)
        *protected, public = opener.open.call_args_list
        self.assertEqual([call.args[0].get_header('X-nntune-test-site-key') for call in protected], ['key'] * 3)
        self.assertEqual(public.args[0], base + '/healthz')


class DeployAdmission(unittest.TestCase):
    @patch.object(site, 'seed_database')
    @patch.object(site, 'NNTuneCloudflare')
    @patch.object(site, 'fixture_objects', return_value=iter(()))
    def test_unusable_cloudflare_token_creates_no_database(self, _fixtures, cloud, seed):
        cloud.return_value.http.return_value = (400, {'success': False})
        with tempfile.TemporaryDirectory() as work:
            (Path(work) / 'bundle').mkdir()
            (Path(work) / 'bundle/app.js').write_text('')
            (Path(work) / 'assets').mkdir()
            env = {'TEST_SITE_KEY_SEED': 'a' * 43, 'CLOUDFLARE_API_TOKEN': '', 'CLOUDFLARE_ACCOUNT_ID': 'x'}
            with patch.dict(site.os.environ, env), self.assertRaises(RuntimeError):
                site.deploy('pr8', 'a' * 40, 'nntune', work)
        seed.assert_not_called()
