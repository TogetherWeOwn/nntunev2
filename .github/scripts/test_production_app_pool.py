from decimal import Decimal
import unittest

from production_app_pool import POOL, cap
from production_web_redaction import OutcomeUnknown
from staging_api_identity import Unavailable

ENV = {"CLOUDFLARE_ACCOUNT_ID": "a" * 32, "PRODUCTION_API_HYPERDRIVE_ID": "b" * 32, "CLOUDFLARE_API_TOKEN": "t"}


class Provider:
    def __init__(self, live, lose_reply=False, deny=()):
        self.live, self.lose_reply, self.deny, self.patches = Decimal(live), lose_reply, deny, []

    def read(self, path, token):
        assert path == f"/client/v4/accounts/{'a' * 32}/hyperdrive/configs/{'b' * 32}" and token == "t"
        if "read" in self.deny:
            raise Unavailable("version-auth-denied")
        return {"origin_connection_limit": int(self.live)}

    def patch(self, path, token, body):
        if "patch" in self.deny:
            raise Unavailable("settings-auth-denied")
        self.patches.append(body)
        self.live = Decimal(body["origin_connection_limit"])
        if self.lose_reply:
            raise OutcomeUnknown("provider-transport")
        return {"origin_connection_limit": self.live}

    def methods(self):
        return self.read, self.patch


class CapTest(unittest.TestCase):
    def test_lowers_the_default_pool_and_reads_it_back(self):
        provider = Provider(60)
        self.assertTrue(cap(ENV, provider.read, provider.patch))
        self.assertEqual(provider.patches, [{"origin_connection_limit": POOL}])

    def test_a_held_pool_is_not_written(self):
        provider = Provider(POOL)
        self.assertTrue(cap(ENV, provider.read, provider.patch))
        self.assertEqual(provider.patches, [])

    def test_a_lost_reply_is_decided_by_the_read_back(self):
        provider = Provider(60, lose_reply=True)
        self.assertTrue(cap(ENV, provider.read, provider.patch))

    def test_a_write_that_did_not_land_fails(self):
        provider = Provider(60)
        self.assertFalse(cap(ENV, provider.read, lambda *_: None))
        self.assertEqual(provider.patches, [])

    def test_a_token_without_hyperdrive_access_only_warns(self):
        self.assertIsNone(cap(ENV, *Provider(60, deny=("read", "patch")).methods()))
        self.assertIsNone(cap(ENV, *Provider(8, deny=("patch",)).methods()))

    def test_a_denied_write_over_the_login_limit_still_fails(self):
        with self.assertRaises(Unavailable):
            cap(ENV, *Provider(60, deny=("patch",)).methods())

    def test_other_provider_failures_still_fail(self):
        def broken(*_):
            raise Unavailable("provider-http-status")
        with self.assertRaises(Unavailable):
            cap(ENV, broken, broken)

    def test_malformed_ids_make_no_call(self):
        provider = Provider(60)
        self.assertFalse(cap({**ENV, "PRODUCTION_API_HYPERDRIVE_ID": "x"}, provider.read, provider.patch))
        self.assertEqual(provider.patches, [])


if __name__ == "__main__":
    unittest.main()
