import argparse
import unittest
from unittest.mock import patch

import service_key as sk


class ServiceKeyBoundaryTests(unittest.TestCase):
    def test_parse_accounts_returns_typed_refs_and_rejects_missing_fields(self) -> None:
        self.assertEqual(
            sk.parse_accounts({"accounts": [{"user_id": "svc-1"}]}),
            (sk.AccountRef(user_id="svc-1"),),
        )
        with self.assertRaisesRegex(ValueError, "must be a JSON object"):
            sk.parse_accounts([])
        with self.assertRaisesRegex(ValueError, "missing required field 'accounts'"):
            sk.parse_accounts({})
        with self.assertRaisesRegex(ValueError, "missing required field 'user_id'"):
            sk.parse_accounts({"accounts": [{}]})

    def test_parse_issued_key_validates_all_fields_before_use(self) -> None:
        issued = sk.parse_issued_key(
            {"id": "k1", "key_prefix": "nnt_abc", "scopes": ["play", "read"], "secret": "s3cr3t"}
        )
        self.assertEqual(
            issued,
            sk.IssuedKey(id="k1", key_prefix="nnt_abc", scopes=("play", "read"), secret="s3cr3t"),
        )
        for missing in ("id", "key_prefix", "scopes", "secret"):
            payload: dict[str, object] = {
                "id": "k1",
                "key_prefix": "nnt_abc",
                "scopes": ["play"],
                "secret": "s3cr3t",
            }
            payload.pop(missing)
            with self.subTest(missing=missing), self.assertRaisesRegex(
                ValueError, f"missing required field '{missing}'"
            ):
                sk.parse_issued_key(payload)
        with self.assertRaisesRegex(ValueError, "scopes"):
            sk.parse_issued_key({"id": "k1", "key_prefix": "p", "scopes": [123], "secret": "s"})

    def test_pick_account_requires_exactly_one_account(self) -> None:
        args = argparse.Namespace(user_id=None, api="https://example.invalid", seed_key="k")
        with patch.object(sk, "call", return_value=(200, {"accounts": [{"user_id": "svc-1"}]})):
            self.assertEqual(sk.pick_account(args), "svc-1")
        with patch.object(sk, "call", return_value=(200, {"accounts": []})):
            with self.assertRaises(SystemExit):
                sk.pick_account(args)


if __name__ == "__main__":
    unittest.main()
