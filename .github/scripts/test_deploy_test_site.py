import unittest
from unittest.mock import patch

import deploy_test_site as site


class SiteConfig(unittest.TestCase):
    def test_isolated_workers_dev_config(self):
        cfg = site.site_settings('pr8', 'a' * 40, 'nntune', 'b' * 32)
        self.assertEqual(cfg['name'], 'ts-nntunev2-pr8-web')
        self.assertTrue(cfg['workers_dev'])
        self.assertFalse(cfg['preview_urls'])
        self.assertEqual(cfg['routes'], [])
        self.assertEqual(cfg['vars']['RP_ID'], 'ts-nntunev2-pr8-web.nntune.workers.dev')
        self.assertEqual(cfg['r2_buckets'][0]['bucket_name'], 'ts-nntunev2-pr8-audio')
        self.assertEqual(cfg['limits']['cpu_ms'], 1000)

    def test_rejects_bad_site_identity(self):
        for key, host in [('staging-main', 'nntune'), ('pr8', 'nntune.com'), ('../pr8', 'nntune')]:
            with self.assertRaises(ValueError):
                site.site_settings(key, 'a' * 40, host, 'b' * 32)

    def test_fixture_budget_is_real_bytes(self):
        self.assertEqual({name: len(blob) for name, blob, _ in site.fixture_objects()},
                         {'tone-a.flac': 177175, 'tone-b.flac': 176198})

    @patch.object(site.urllib.request, 'build_opener')
    def test_bounded_smoke_checks_auth_and_all_four_requests(self, make_opener):
        import urllib.error
        from unittest.mock import MagicMock

        base = 'https://ts-nntunev2-pr8-web.nntune.workers.dev'
        sha = 'a' * 40
        replies = []
        for path, body in [('/healthz', f'{{"ok": true, "build_sha": "{sha}"}}'.encode()),
                           ('/', b'<html>NNTune</html>'),
                           ('/__testsite/fixtures', b'{"tone-a.flac":177175,"tone-b.flac":176198}')]:
            response = MagicMock(url=base + path, status=200)
            response.__enter__.return_value = response
            response.read.return_value = body
            replies.append(response)
        replies.append(urllib.error.HTTPError(base, 404, 'test', {}, None))
        opener = make_opener.return_value
        opener.open.side_effect = replies
        site.smoke(base, 'key', sha)
        self.assertEqual(opener.open.call_count, 4)
