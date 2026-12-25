from dataclasses import dataclass
import io
import unittest

from json_boundary import (
    JsonObject,
    canonical_json,
    decode_json,
    expect_list,
    expect_object,
    has_field,
    is_object,
    load_json_stream,
    object_keys,
    optional_bool,
    optional_int,
    optional_list,
    optional_object,
    optional_str,
    optional_value,
    require_bool,
    require_field,
    require_int,
    require_list,
    require_nullable_int,
    require_nullable_number,
    require_number,
    require_object,
    require_str,
)


@dataclass(frozen=True)
class LiveSequence:
    table: str
    column: str
    sequence: str
    readable: bool
    last_value: int | None


def parse_live_sequence(raw: str) -> LiveSequence:
    row = expect_object(decode_json(raw), label="sequence row")
    return LiveSequence(
        table=require_str(row, "table", label="sequence row", non_empty=True),
        column=require_str(row, "column", label="sequence row", non_empty=True),
        sequence=require_str(row, "sequence", label="sequence row", non_empty=True),
        readable=require_bool(row, "readable", label="sequence row"),
        last_value=require_nullable_int(row, "last_value", label="sequence row"),
    )


class CustomBoundaryError(Exception):
    pass


class JsonBoundaryTests(unittest.TestCase):
    def test_decode_json_rejects_duplicate_keys_non_finite_and_deep_nesting(self) -> None:
        decoded = decode_json(b'{"ok": 1, "nested": {"x": 2}}')
        self.assertIsInstance(decoded, JsonObject)
        self.assertNotIsInstance(decoded, dict)
        self.assertEqual(decoded, JsonObject({"ok": 1, "nested": JsonObject({"x": 2})}))
        self.assertEqual(canonical_json(expect_object(decoded)), '{"nested": {"x": 2}, "ok": 1}')
        self.assertEqual(load_json_stream(io.StringIO('{"ok": 2}')), JsonObject({"ok": 2}))
        with self.assertRaisesRegex(ValueError, "duplicate JSON object key"):
            decode_json('{"a": 1, "a": 2}')
        for bad in ("NaN", "Infinity", "-Infinity", "1e9999"):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "non-finite"):
                decode_json(bad)
        with self.assertRaises(RecursionError):
            decode_json("[" * 65 + "]" * 65)
        with self.assertRaisesRegex(ValueError, "nesting limit"):
            decode_json("{}", max_depth=None)

    def test_json_object_is_opaque_and_re_accepted_by_expect_object(self) -> None:
        obj = expect_object(decode_json('{"b": 2, "a": 1}'))
        self.assertIs(expect_object(obj), obj)
        self.assertTrue(is_object(obj))
        self.assertTrue(is_object({"a": 1}))
        self.assertFalse(is_object([1]))
        self.assertFalse(hasattr(obj, "__getitem__"))
        self.assertFalse(hasattr(obj, "get"))
        self.assertTrue(has_field(obj, "a"))
        self.assertFalse(has_field(obj, "missing"))
        self.assertEqual(object_keys(obj), ("b", "a"))
        self.assertEqual(optional_value(obj, "a"), 1)
        self.assertIsNone(optional_value(obj, "missing"))
        self.assertEqual(canonical_json(obj), '{"a": 1, "b": 2}')

    def test_missing_last_value_key_is_refused_while_null_is_allowed(self) -> None:
        # Matches #3580: an omitted last_value field must fail instead of silently becoming None.
        missing = '{"table": "users", "column": "id", "sequence": "users_id_seq", "readable": true}'
        with self.assertRaisesRegex(ValueError, "missing required field 'last_value'"):
            parse_live_sequence(missing)

        nullable = '{"table": "users", "column": "id", "sequence": "users_id_seq", "readable": true, "last_value": null}'
        self.assertEqual(
            parse_live_sequence(nullable),
            LiveSequence(table="users", column="id", sequence="users_id_seq", readable=True, last_value=None),
        )

        populated = '{"table": "users", "column": "id", "sequence": "users_id_seq", "readable": true, "last_value": 42}'
        self.assertEqual(parse_live_sequence(populated).last_value, 42)

    def test_require_helpers_reject_wrong_types_and_booleans_for_ints(self) -> None:
        obj = expect_object(decode_json('{"s": "ok", "empty": "", "b": true, "n": 5, "f": 2.5, "o": {}, "a": []}'))
        self.assertEqual(require_field(obj, "s"), "ok")
        self.assertEqual(require_str(obj, "s", non_empty=True), "ok")
        self.assertIs(require_bool(obj, "b"), True)
        self.assertEqual(require_int(obj, "n", low=0, high=10), 5)
        self.assertEqual(require_number(obj, "f"), 2.5)
        self.assertEqual(require_nullable_number(obj, "f"), 2.5)
        self.assertEqual(require_object(obj, "o"), JsonObject({}))
        self.assertEqual(canonical_json(require_object(obj, "o")), "{}")
        self.assertEqual(require_list(obj, "a"), [])
        self.assertEqual(expect_list([1, 2]), [1, 2])

        with self.assertRaisesRegex(ValueError, "non-empty string"):
            require_str(obj, "empty", non_empty=True)
        with self.assertRaisesRegex(ValueError, "must be an integer"):
            require_int(obj, "b")
        with self.assertRaisesRegex(ValueError, "must be an integer or null"):
            require_nullable_int(obj, "b")
        with self.assertRaisesRegex(ValueError, "out of bounds"):
            require_int(obj, "n", low=6)
        with self.assertRaisesRegex(ValueError, "must be a finite number"):
            require_number(obj, "b")
        with self.assertRaisesRegex(CustomBoundaryError, "missing required field 'missing'"):
            require_str(obj, "missing", label="payload", error=CustomBoundaryError)

    def test_number_helpers_accept_huge_integers_and_reject_non_finite_floats(self) -> None:
        huge = 10**400
        for read in (require_number, require_nullable_number):
            self.assertEqual(read(JsonObject({"n": huge}), "n"), huge)
            for bad in (float("nan"), float("inf")):
                with self.assertRaisesRegex(ValueError, "must be a finite number"):
                    read(JsonObject({"n": bad}), "n")

    def test_optional_helpers_accept_omitted_or_null_and_reject_wrong_types(self) -> None:
        obj = expect_object(decode_json('{"s": "x", "b": false, "n": 3, "a": [1], "o": {"k": 1}, "null": null}'))
        self.assertEqual(optional_str(obj, "s"), "x")
        self.assertIsNone(optional_str(obj, "absent"))
        self.assertIsNone(optional_str(obj, "null"))
        self.assertIs(optional_bool(obj, "b"), False)
        self.assertIsNone(optional_bool(obj, "absent"))
        self.assertIsNone(optional_bool(obj, "null"))
        self.assertEqual(optional_int(obj, "n", low=0), 3)
        self.assertIsNone(optional_int(obj, "absent"))
        self.assertEqual(optional_list(obj, "a"), [1])
        self.assertEqual(optional_list(obj, "absent"), [])
        self.assertEqual(optional_list(obj, "null"), [])
        opt_obj = optional_object(obj, "o")
        self.assertIsNotNone(opt_obj)
        assert opt_obj is not None
        self.assertEqual(require_int(opt_obj, "k"), 1)
        self.assertIsNone(optional_object(obj, "absent"))
        self.assertIsNone(optional_object(obj, "null"))

        with self.assertRaisesRegex(ValueError, "string or null"):
            optional_str(obj, "n")
        with self.assertRaisesRegex(ValueError, "boolean or null"):
            optional_bool(obj, "n")
        with self.assertRaisesRegex(ValueError, "integer or null"):
            optional_int(obj, "s")
        with self.assertRaisesRegex(ValueError, "JSON array"):
            optional_list(obj, "o")
        with self.assertRaisesRegex(ValueError, "JSON object"):
            optional_object(obj, "a")


if __name__ == "__main__":
    unittest.main()
