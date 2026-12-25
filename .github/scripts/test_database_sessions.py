import json
import unittest

import database_sessions as sessions


class DatabaseSessionsTests(unittest.TestCase):
    def test_census_formats_typed_counts(self) -> None:
        payload: dict[str, object] = {
            "max": 100,
            "reserved": 6,
            "limit": 20,
            "admin": 2,
            "other": 5,
            "previews": {"ts-nntunev2-pr9-runtime": 3, "ts-nntunev2-pr2-runtime": 1},
        }
        line = sessions.census(lambda _sql: json.dumps(payload))
        self.assertEqual(
            line,
            "11 of 100 (6 reserved): previews [ts-nntunev2-pr2=1 ts-nntunev2-pr9=3], "
            "preview admin 2 (limit 20), other 5",
        )

    def test_census_allows_null_limit_and_refuses_missing_or_wrong_typed_fields(self) -> None:
        base: dict[str, object] = {
            "max": 50,
            "reserved": 3,
            "limit": None,
            "admin": 0,
            "other": 1,
            "previews": {},
        }
        parsed = sessions.parse_session_counts(json.dumps(base))
        self.assertIsNone(parsed.limit)

        for key in ("max", "reserved", "limit", "admin", "other", "previews"):
            broken = dict(base)
            broken.pop(key)
            with self.subTest(missing=key), self.assertRaisesRegex(
                ValueError, f"missing required field '{key}'"
            ):
                sessions.parse_session_counts(json.dumps(broken))

        with self.assertRaisesRegex(ValueError, "must be an integer"):
            sessions.parse_session_counts(json.dumps({**base, "admin": True}))
        with self.assertRaisesRegex(ValueError, "must be an integer"):
            sessions.parse_session_counts(json.dumps({**base, "previews": {"ts-nntunev2-pr1-runtime": "2"}}))
        with self.assertRaisesRegex(ValueError, "must be a JSON object"):
            sessions.parse_session_counts("[]")


if __name__ == "__main__":
    unittest.main()
