"""Strict stdlib-only JSON boundary decoding and typed field extraction."""

from collections.abc import Callable, Mapping
import json
import math
import re
from typing import Any

JsonObject = dict[str, object]

_JSON_TOKEN = re.compile(r'"(?:[^"\\]|\\.)*(?:"|\\?\Z)|[\[\]{}]', re.DOTALL)


def json_depth_exceeds(text: str, limit: int) -> bool:
    depth = 0
    for match in _JSON_TOKEN.finditer(text):
        token = match.group()
        if token in "[{":
            depth += 1
            if depth > limit:
                return True
        elif token in "]}":
            depth -= 1
    return False


def unique_object(
    pairs: list[tuple[str, object]],
    *,
    error: type[Exception] = ValueError,
    message: str | Callable[[str], str] = "duplicate JSON object key",
) -> JsonObject:
    result: JsonObject = {}
    for key, value in pairs:
        if key in result:
            raise error(message(key) if callable(message) else message)
        result[key] = value
    return result


def _reject_constant(_value: str) -> float:
    raise ValueError("non-finite JSON number")


def _finite_float(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise ValueError("non-finite JSON number")
    return value


def decode_json(raw: str | bytes | bytearray, *, max_depth: int | None = 64) -> object:
    if max_depth is None:
        raise ValueError("missing JSON nesting limit")
    text: str | bytes | bytearray = raw
    if isinstance(text, (bytes, bytearray)):
        text = text.decode(json.detect_encoding(text), "surrogatepass")
    if isinstance(text, str) and json_depth_exceeds(text, max_depth):
        raise RecursionError("JSON nesting exceeds the decoder bound")
    options: dict[str, Any] = {
        "object_pairs_hook": unique_object,
        "parse_constant": _reject_constant,
        "parse_float": _finite_float,
    }
    return json.loads(text, **options)


def expect_object(
    value: object,
    *,
    label: str = "JSON payload",
    error: type[Exception] = ValueError,
) -> JsonObject:
    if not isinstance(value, dict) or not all(isinstance(k, str) for k in value):
        raise error(f"{label} must be a JSON object")
    return value


def expect_list(
    value: object,
    *,
    label: str = "JSON payload",
    error: type[Exception] = ValueError,
) -> list[object]:
    if not isinstance(value, list):
        raise error(f"{label} must be a JSON array")
    return value


def require_field(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> object:
    if key not in obj:
        raise error(f"{label} missing required field {key!r}")
    return obj[key]


def require_str(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    non_empty: bool = False,
    error: type[Exception] = ValueError,
) -> str:
    value = require_field(obj, key, label=label, error=error)
    if not isinstance(value, str) or (non_empty and not value):
        kind = "non-empty string" if non_empty else "string"
        raise error(f"{label}.{key} must be a {kind}")
    return value


def require_bool(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> bool:
    value = require_field(obj, key, label=label, error=error)
    if not isinstance(value, bool):
        raise error(f"{label}.{key} must be a boolean")
    return value


def require_int(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    low: int | None = None,
    high: int | None = None,
    error: type[Exception] = ValueError,
) -> int:
    value = require_field(obj, key, label=label, error=error)
    if isinstance(value, bool) or not isinstance(value, int):
        raise error(f"{label}.{key} must be an integer")
    if (low is not None and value < low) or (high is not None and value > high):
        raise error(f"{label}.{key} is out of bounds")
    return value


def require_nullable_int(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    low: int | None = None,
    high: int | None = None,
    error: type[Exception] = ValueError,
) -> int | None:
    value = require_field(obj, key, label=label, error=error)
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int):
        raise error(f"{label}.{key} must be an integer or null")
    if (low is not None and value < low) or (high is not None and value > high):
        raise error(f"{label}.{key} is out of bounds")
    return value


def require_number(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> int | float:
    value = require_field(obj, key, label=label, error=error)
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise error(f"{label}.{key} must be a finite number")
    return value


def require_nullable_number(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> int | float | None:
    value = require_field(obj, key, label=label, error=error)
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise error(f"{label}.{key} must be a finite number or null")
    return value


def require_object(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> JsonObject:
    return expect_object(
        require_field(obj, key, label=label, error=error),
        label=f"{label}.{key}",
        error=error,
    )


def require_list(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> list[object]:
    return expect_list(
        require_field(obj, key, label=label, error=error),
        label=f"{label}.{key}",
        error=error,
    )


def optional_str(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> str | None:
    if key not in obj or obj[key] is None:
        return None
    value = obj[key]
    if not isinstance(value, str):
        raise error(f"{label}.{key} must be a string or null")
    return value


def optional_int(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    low: int | None = None,
    high: int | None = None,
    error: type[Exception] = ValueError,
) -> int | None:
    if key not in obj or obj[key] is None:
        return None
    value = obj[key]
    if isinstance(value, bool) or not isinstance(value, int):
        raise error(f"{label}.{key} must be an integer or null")
    if (low is not None and value < low) or (high is not None and value > high):
        raise error(f"{label}.{key} is out of bounds")
    return value


def optional_list(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> list[object]:
    if key not in obj or obj[key] is None:
        return []
    return expect_list(obj[key], label=f"{label}.{key}", error=error)


def optional_object(
    obj: Mapping[str, object],
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> JsonObject | None:
    if key not in obj or obj[key] is None:
        return None
    return expect_object(obj[key], label=f"{label}.{key}", error=error)
