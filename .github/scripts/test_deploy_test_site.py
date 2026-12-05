import json
import subprocess
import tempfile
import unittest
from copy import deepcopy
from io import BytesIO
from pathlib import Path
from urllib.error import HTTPError
from unittest.mock import patch

import deploy_test_site as site
from test_site_subsonic import Trial


class SiteReview(unittest.TestCase):
    candidate = {'pr': 8, 'sha': 'a' * 40, 'lane': 'pr8', 'build_run': '17'}

    def admitted(self, *, candidate=None, decisions=(), policy=()):
        args = ['jq', '-e']
        for field, value in (candidate or self.candidate).items():
            args.extend(('--argjson' if field == 'pr' else '--arg', field, str(value)))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'policy.json'
            path.write_text(json.dumps({'approvals': list(policy)}))
            args.extend(('--slurpfile', 'policy', str(path), '-f',
                         str(Path(__file__).with_name('test_site_review.jq'))))
            result = subprocess.run(args, input=json.dumps([list(decisions)]), text=True, capture_output=True)
        self.assertIn(result.returncode, (0, 1), result.stderr)
        return result.returncode == 0

    def test_policy_admits_only_the_reviewed_build_and_lane(self):
        approval = [self.candidate]
        self.assertTrue(self.admitted(policy=approval))
        for field, value in {'pr': 9, 'sha': 'b' * 40, 'lane': 'another', 'build_run': '18'}.items():
            with self.subTest(field=field):
                self.assertFalse(self.admitted(candidate={**self.candidate, field: value}, policy=approval))

    def test_member_review_and_unresolved_changes(self):
        review = {'id': 1, 'user': {'login': 'reviewer'}, 'author_association': 'MEMBER',
                  'state': 'APPROVED', 'commit_id': self.candidate['sha']}
        self.assertFalse(self.admitted())
        self.assertFalse(self.admitted(decisions=[{**review, 'author_association': 'NONE'}]))
        self.assertTrue(self.admitted(decisions=[review]))
        changes = {**review, 'id': 2, 'state': 'CHANGES_REQUESTED'}
        self.assertFalse(self.admitted(decisions=[review, changes], policy=[self.candidate]))
        self.assertTrue(self.admitted(decisions=[review, changes, {**review, 'id': 3}]))


class SiteConfig(unittest.TestCase):
    def test_subsonic_callbacks_use_private_api_and_signed_workers_dev_origin(self):
        config = site.site_settings('r159test', 'a' * 40, 'nntune')
        config['hyperdrive'] = [{'binding': 'HYPERDRIVE', 'id': 'b' * 32}]
        uploads = {}

        def capture(worker, secrets, **options):
            uploads[worker['name']] = deepcopy(worker)

        with patch.dict('os.environ', {'RUNNER_TEMP': '/tmp'}):
            Trial(Path('/tmp'), Path('/tmp'), b'').bind('ts-nntunev2-r159test', config, {}, capture)

        stream = uploads['ts-nntunev2-r159test-stream']
        self.assertEqual(stream['services'], [
            {'binding': 'API', 'service': 'ts-nntunev2-r159test-app', 'entrypoint': 'SiteApi'},
        ])
        self.assertFalse(stream['workers_dev'])
        self.assertEqual(stream['routes'], [])
        self.assertIn('global_fetch_strictly_public', stream['compatibility_flags'])
        self.assertEqual(stream['vars']['PRIVATE_PLAYBACK_S3_ENDPOINT'],
                         'https://ts-nntunev2-r159test-origin.nntune.workers.dev')
        self.assertEqual(config['services'][1],
                         {'binding': 'ART_MB', 'service': 'ts-nntunev2-r159test-origin'})

    def test_isolated_workers_dev_config(self):
        cfg = site.site_settings('pr8', 'a' * 40, 'nntune')
        self.assertEqual(cfg['name'], 'ts-nntunev2-pr8-app')
        self.assertEqual((cfg['workers_dev'], cfg['preview_urls'], cfg['routes']), (False, False, []))
        self.assertEqual(cfg['vars']['RP_ID'], 'ts-nntunev2-pr8-web.nntune.workers.dev')
        self.assertEqual(cfg['r2_buckets'][0]['bucket_name'], 'ts-nntunev2-pr8-audio')
        for key, host in [('staging-main', 'nntune'), ('pr8', 'nntune.com'), ('../pr8', 'nntune')]:
            with self.assertRaises(ValueError):
                site.site_settings(key, 'a' * 40, host)

    def test_fixture_objects_match_the_verified_flac_files(self):
        self.assertEqual({name: len(blob) for name, blob in site.fixture_objects()},
                         {'tone-a.flac': 177175, 'tone-b.flac': 176198})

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
