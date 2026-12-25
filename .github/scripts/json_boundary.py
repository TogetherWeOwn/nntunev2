"""Strict stdlib-only JSON boundary decoding and typed field extraction."""

from __future__ import annotations

from collections.abc import Callable, Mapping
import json
import math
import re
from typing import IO, Any, TypeAlias, final


def _wrap_json_value(value: Any) -> JsonValue:
    if isinstance(value, JsonObject):
        return value
    if isinstance(value, dict):
        return JsonObject(value)
    if isinstance(value, list):
        return [_wrap_json_value(item) for item in value]
    return value


@final
class JsonObject:
    """Opaque validated JSON object; fields must be read through typed accessors."""

    __slots__ = ("_data",)

    def __init__(self, data: Mapping[str, Any]) -> None:
        self._data: dict[str, JsonValue] = {
            str(key): _wrap_json_value(value) for key, value in data.items()
        }

    def __repr__(self) -> str:
        return f"JsonObject({self._data!r})"

    def __eq__(self, other: object) -> bool:
        if isinstance(other, JsonObject):
            return self._data == other._data
        return NotImplemented


JsonValue: TypeAlias = None | bool | int | float | str | JsonObject | list["JsonValue"]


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
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise error(message(key) if callable(message) else message)
        result[key] = value
    return JsonObject(result)


def _reject_constant(_value: str) -> float:
    raise ValueError("non-finite JSON number")


def _finite_float(text: str) -> float:
    value = float(text)
    if not math.isfinite(value):
        raise ValueError("non-finite JSON number")
    return value


def decode_json(raw: str | bytes | bytearray, *, max_depth: int | None = 64) -> JsonValue:
    if max_depth is None:
        raise ValueError("missing JSON nesting limit")
    text: str | bytes | bytearray = raw
    if isinstance(text, (bytes, bytearray)):
        text = text.decode(json.detect_encoding(text), "surrogatepass")
    if isinstance(text, str) and json_depth_exceeds(text, max_depth):
        raise RecursionError("JSON nesting exceeds the decoder bound")
    return json.loads(
        text,
        object_pairs_hook=unique_object,
        parse_constant=_reject_constant,
        parse_float=_finite_float,
    )


def load_json_stream(stream: IO[str] | IO[bytes], *, max_depth: int | None = 64) -> JsonValue:
    return decode_json(stream.read(), max_depth=max_depth)


def _json_default(value: object) -> object:
    if isinstance(value, JsonObject):
        return value._data
    raise TypeError(f"Object of type {type(value).__name__} is not JSON serializable")


def dump_json(value: object, *, indent: int | None = None, sort_keys: bool = False) -> str:
    return json.dumps(value, indent=indent, sort_keys=sort_keys, default=_json_default)


def canonical_json(obj: JsonObject) -> str:
    return dump_json(obj._data, sort_keys=True)


def is_object(value: object) -> bool:
    return isinstance(value, (dict, JsonObject))


def expect_object(
    value: object,
    *,
    label: str = "JSON payload",
    error: type[Exception] = ValueError,
) -> JsonObject:
    if isinstance(value, JsonObject):
        return value
    if not isinstance(value, dict) or not all(isinstance(k, str) for k in value):
        raise error(f"{label} must be a JSON object")
    return JsonObject(value)


def expect_list(
    value: object,
    *,
    label: str = "JSON payload",
    error: type[Exception] = ValueError,
) -> list[JsonValue]:
    if not isinstance(value, list):
        raise error(f"{label} must be a JSON array")
    return [_wrap_json_value(item) for item in value]


def has_field(obj: JsonObject, key: str) -> bool:
    return key in obj._data


def object_keys(obj: JsonObject) -> tuple[str, ...]:
    return tuple(obj._data.keys())


def optional_value(obj: JsonObject, key: str) -> JsonValue:
    return obj._data.get(key)


def require_field(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> JsonValue:
    if key not in obj._data:
        raise error(f"{label} missing required field {key!r}")
    return obj._data[key]


def require_str(
    obj: JsonObject,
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
    obj: JsonObject,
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
    obj: JsonObject,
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
    obj: JsonObject,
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
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> int | float:
    value = require_field(obj, key, label=label, error=error)
    if (
        isinstance(value, bool)
        or not isinstance(value, (int, float))
        or (isinstance(value, float) and not math.isfinite(value))
    ):
        raise error(f"{label}.{key} must be a finite number")
    return value


def require_nullable_number(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> int | float | None:
    value = require_field(obj, key, label=label, error=error)
    if value is None:
        return None
    if (
        isinstance(value, bool)
        or not isinstance(value, (int, float))
        or (isinstance(value, float) and not math.isfinite(value))
    ):
        raise error(f"{label}.{key} must be a finite number or null")
    return value


def require_object(
    obj: JsonObject,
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
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> list[JsonValue]:
    return expect_list(
        require_field(obj, key, label=label, error=error),
        label=f"{label}.{key}",
        error=error,
    )


def optional_str(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    non_empty: bool = False,
    error: type[Exception] = ValueError,
) -> str | None:
    if key not in obj._data or obj._data[key] is None:
        return None
    value = obj._data[key]
    if not isinstance(value, str) or (non_empty and not value):
        kind = "non-empty string" if non_empty else "string"
        raise error(f"{label}.{key} must be a {kind} or null")
    return value


def optional_bool(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> bool | None:
    if key not in obj._data or obj._data[key] is None:
        return None
    value = obj._data[key]
    if not isinstance(value, bool):
        raise error(f"{label}.{key} must be a boolean or null")
    return value


def optional_int(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    low: int | None = None,
    high: int | None = None,
    error: type[Exception] = ValueError,
) -> int | None:
    if key not in obj._data or obj._data[key] is None:
        return None
    value = obj._data[key]
    if isinstance(value, bool) or not isinstance(value, int):
        raise error(f"{label}.{key} must be an integer or null")
    if (low is not None and value < low) or (high is not None and value > high):
        raise error(f"{label}.{key} is out of bounds")
    return value


def optional_list(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> list[JsonValue]:
    if key not in obj._data or obj._data[key] is None:
        return []
    return expect_list(obj._data[key], label=f"{label}.{key}", error=error)


def optional_object(
    obj: JsonObject,
    key: str,
    *,
    label: str = "JSON object",
    error: type[Exception] = ValueError,
) -> JsonObject | None:
    if key not in obj._data or obj._data[key] is None:
        return None
    return expect_object(obj._data[key], label=f"{label}.{key}", error=error)
