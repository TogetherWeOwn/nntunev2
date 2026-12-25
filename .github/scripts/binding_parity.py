#!/usr/bin/env python3
"""Wrangler binding parity check: workers x environments x ops inventory."""

import argparse
import re
import sys
import tomllib
from pathlib import Path

ENVS = ("staging", "prod")
ENV_ALIASES = {"staging": "staging", "prod": "prod", "production": "prod"}

RESOURCE_KEY = {
    "r2": "bucket_name",
    "kv": "id",
    "queue_producer": "queue",
    "queue_consumer": "queue",
    "hyperdrive": "id",
    "analytics_engine": "dataset",
    "durable_object": "class_name",
    "service": "service",
    "assets": "directory",
    "version_metadata": "binding",
    "d1": "database_name",
}

ID_TYPES = frozenset({"kv", "hyperdrive"})

CONFIG_ROOTS = ("workers", "apps")
WRANGLER_CONFIG_NAMES = frozenset(
    {"wrangler.toml", "wrangler.toml.example", "wrangler.json", "wrangler.jsonc"}
)


class ParityError(Exception):
    pass


def _entry(table, item, type_name, binding_key):
    if not isinstance(item, dict):
        raise ParityError(f"{table}: entry is not a table ({type_name})")
    binding = item.get(binding_key)
    if not isinstance(binding, str) or not binding:
        raise ParityError(
            f"{table}: {binding_key!r} must be a string ({type_name})"
        )
    resource = item.get(RESOURCE_KEY[type_name])
    if not isinstance(resource, str) or not resource:
        raise ParityError(
            f"{table}: {RESOURCE_KEY[type_name]} must be a non-empty string ({type_name})"
        )
    return {
        "type": type_name,
        "binding": binding,
        "resource": resource,
        "declared": False,
    }


_KNOWN_TABLES = frozenset(
    {
        "r2_buckets", "kv_namespaces", "hyperdrive",
        "analytics_engine_datasets", "d1_databases", "services",
        "queues", "durable_objects", "assets", "version_metadata",
    }
)

# Wrangler binding tables whose binding name is spelled ``name`` rather than
# ``binding``. Keep this list explicit: arbitrary config tables also use name.
_NAME_KEYED_BINDING_TABLES = frozenset(
    {"send_email", "unsafe.bindings", "ratelimits", "logfwdr.bindings"}
)


def _binding_array(scope, key, table):
    entries = scope.get(key, [])
    if not isinstance(entries, list):
        raise TypeError(f"{table} must be an array of tables")
    return entries


def extract_bindings(data):
    if not isinstance(data, dict):
        raise ParityError("wrangler table level is not a table")
    out = {}

    def add(item):
        key = (item["type"], item["binding"])
        if key in out:
            raise ParityError(f"duplicate binding {item['binding']!r} ({item['type']})")
        out[key] = item

    for item in _binding_array(data, "r2_buckets", "r2_buckets"):
        add(_entry("r2_buckets", item, "r2", "binding"))
    for item in _binding_array(data, "kv_namespaces", "kv_namespaces"):
        add(_entry("kv_namespaces", item, "kv", "binding"))
    for item in _binding_array(data, "hyperdrive", "hyperdrive"):
        add(_entry("hyperdrive", item, "hyperdrive", "binding"))
    for item in _binding_array(data, "analytics_engine_datasets", "analytics_engine_datasets"):
        add(_entry("analytics_engine_datasets", item, "analytics_engine", "binding"))
    for item in _binding_array(data, "d1_databases", "d1_databases"):
        add(_entry("d1_databases", item, "d1", "binding"))
    for item in _binding_array(data, "services", "services"):
        add(_entry("services", item, "service", "binding"))
    queues = data.get("queues", {})
    if not isinstance(queues, dict):
        raise ParityError("queues: not a table")
    for item in _binding_array(queues, "producers", "queues.producers"):
        add(_entry("queues.producers", item, "queue_producer", "binding"))
    for item in _binding_array(queues, "consumers", "queues.consumers"):
        if not isinstance(item, dict):
            raise ParityError("queues.consumers: entry is not a table")
        queue = item.get("queue")
        if not isinstance(queue, str):
            raise ParityError("queues.consumers: 'queue' must be a string")
        if not queue:
            raise ParityError("queues.consumers: entry without 'queue'")
        add(
            {
                "type": "queue_consumer",
                "binding": f"consumer:{queue}",
                "resource": queue,
                "declared": False,
            }
        )
    durable_objects = data.get("durable_objects", {})
    if not isinstance(durable_objects, dict):
        raise ParityError("durable_objects: not a table")
    for item in _binding_array(durable_objects, "bindings", "durable_objects.bindings"):
        add(_entry("durable_objects.bindings", item, "durable_object", "name"))
    if "version_metadata" in data:
        metadata = data["version_metadata"]
        if not isinstance(metadata, dict) or set(metadata) != {"binding"}:
            raise ParityError("version_metadata must be a table containing only binding")
        add(_entry("version_metadata", metadata, "version_metadata", "binding"))
    assets = data.get("assets", {})
    if not isinstance(assets, dict):
        raise ParityError("assets must be a table")
    if "binding" in assets:
        add(_entry("assets", assets, "assets", "binding"))
    unknown_tables = [
        (key, value)
        for key, value in data.items()
        if key not in _KNOWN_TABLES
    ]
    unsafe = data.get("unsafe")
    if "unsafe" in data and not isinstance(unsafe, dict):
        raise ParityError("unsafe: not a table")
    if isinstance(unsafe, dict) and "bindings" in unsafe:
        unknown_tables.append(("unsafe.bindings", unsafe["bindings"]))
    logfwdr = data.get("logfwdr")
    if "logfwdr" in data and not isinstance(logfwdr, dict):
        raise ParityError("logfwdr: not a table")
    if isinstance(logfwdr, dict) and "bindings" in logfwdr:
        unknown_tables.append(("logfwdr.bindings", logfwdr["bindings"]))
    for key, value in unknown_tables:
        candidates = value if isinstance(value, list) else [value]
        name_keyed = key in _NAME_KEYED_BINDING_TABLES
        for item in candidates:
            if not isinstance(item, dict):
                if name_keyed:
                    raise ParityError(
                        f"{key}: entry is not a table (unknown:{key})"
                    )
                continue
            binding_key = "binding" if "binding" in item else "name" if name_keyed else None
            if binding_key is None:
                continue
            binding = item.get(binding_key)
            if not isinstance(binding, str) or not binding:
                raise ParityError(
                    f"{key}: {binding_key!r} must be a non-empty string (unknown:{key})"
                )
            add(
                {
                    "type": f"unknown:{key}",
                    "binding": binding,
                    "resource": None,
                    "declared": False,
                }
            )
    return out


_COMMENT_TABLES = {
    "r2_buckets": ("r2", "binding"),
    "kv_namespaces": ("kv", "binding"),
    "hyperdrive": ("hyperdrive", "binding"),
    "analytics_engine_datasets": ("analytics_engine", "binding"),
    "d1_databases": ("d1", "binding"),
    "services": ("service", "binding"),
    "queues.producers": ("queue_producer", "binding"),
    "queues.consumers": ("queue_consumer", None),
    "durable_objects.bindings": ("durable_object", "name"),
    "assets": ("assets", "binding"),
}
_COMMENT_HEADER = re.compile(r"^\[\[?([A-Za-z0-9_.]+)\]?\]\s*$")
_COMMENT_KEY = re.compile(
    r"^(binding|name|bucket_name|id|queue|dataset|class_name|service|database_name|directory)"
    r'\s*=\s*"([^"]*)"\s*$'
)


def extract_commented_bindings(text):
    out = {}
    current = None

    def flush():
        nonlocal current
        if current is None:
            return
        type_name, binding_key, fields = current
        current = None
        if type_name == "queue_consumer":
            queue = fields.get("queue")
            if not queue:
                return
            binding, resource = f"consumer:{queue}", queue
        else:
            binding = fields.get(binding_key)
            if not binding:
                return
            resource = fields.get(RESOURCE_KEY[type_name])
        out[(type_name, binding)] = {
            "type": type_name,
            "binding": binding,
            "resource": resource,
            "declared": True,
        }

    for raw_line in text.split("\n"):
        line = raw_line.strip()
        if not line.startswith("#"):
            if line:
                flush()
            continue
        body = line[1:].strip()
        header = _COMMENT_HEADER.match(body)
        if header:
            flush()
            known = _COMMENT_TABLES.get(header.group(1))
            if known:
                current = (known[0], known[1], {})
            continue
        if current is None:
            continue
        key = _COMMENT_KEY.match(body)
        if key:
            current[2][key.group(1)] = key.group(2)
    flush()
    return out


def parse_config(path):
    if path.name not in {"wrangler.toml", "wrangler.toml.example"}:
        raise ParityError(f"{path}: unsupported wrangler config format; TOML is required")
    try:
        text = path.read_text(encoding="utf-8")
        data = tomllib.loads(text)
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise ParityError(f"{path}: cannot parse wrangler config ({exc})") from exc
    try:
        top = extract_bindings(data)
        if path.name.endswith(".example"):
            for key, item in extract_commented_bindings(text).items():
                top.setdefault(key, item)
        per_env = {}
        unknown = []
        for raw_name, env_data in data.get("env", {}).items():
            normalized = ENV_ALIASES.get(raw_name)
            if normalized is None:
                unknown.append(raw_name)
                continue
            if normalized in per_env:
                raise ParityError(f"duplicate environment aliases for {normalized}")
            per_env[normalized] = extract_bindings(env_data)
    except ParityError as exc:
        raise ParityError(f"{path}: {exc}") from exc
    except (AttributeError, TypeError) as exc:
        raise ParityError(f"{path}: malformed wrangler table shape ({exc})") from exc
    template = path.name.endswith(".example")
    top_level_assets = {key: item for key, item in top.items() if item["type"] == "assets"}
    effective = {}
    for env in ENVS:
        # Templates describe the deploy contract, so their top-level declarations
        # remain representative. Real Worker environments do not inherit bindings.
        base = top if template else top_level_assets
        effective[env] = {**base, **per_env.get(env, {})}
    return effective, unknown, top


def parse_ops_inventory(text, source="docs/ops.md"):
    match = re.search(r"^## Environments matrix\s*$", text, re.MULTILINE)
    if not match:
        raise ParityError(f"{source}: no '## Environments matrix' section")
    section = text[match.end() :]
    next_heading = re.search(r"^## ", section, re.MULTILINE)
    if next_heading:
        section = section[: next_heading.start()]
    inventory = {env: set() for env in ENVS}
    env_indexes = None
    header_line = None
    for line in section.splitlines():
        if not line.lstrip().startswith("|"):
            continue
        cells = [cell.strip().lower() for cell in line.split("|")]
        aliases = [
            {alias for alias, env in ENV_ALIASES.items() if env == target}
            for target in ENVS
        ]
        indexes = {
            env: [index for index, cell in enumerate(cells) if cell in aliases[pos]]
            for pos, env in enumerate(ENVS)
        }
        if all(len(indexes[env]) == 1 for env in ENVS):
            env_indexes = {env: indexes[env][0] for env in ENVS}
            header_line = line
            break
    if env_indexes is None:
        raise ParityError(f"{source}: Environments matrix lacks staging/prod columns")
    for line in section.splitlines():
        if not line.lstrip().startswith("|"):
            continue
        cells = line.split("|")
        if all(
            not cell.strip() or re.fullmatch(r":?-{3,}:?", cell.strip())
            for cell in cells
        ):
            continue
        if len(cells) <= max(env_indexes.values()):
            raise ParityError(f"{source}: malformed Environments matrix row")
        if line == header_line:
            continue
        for env, index in env_indexes.items():
            inventory[env].update(re.findall(r"`([^`]+)`", cells[index]))
    if not any(inventory.values()):
        raise ParityError(f"{source}: Environments matrix has no resources")

    ids = {env: {"kv": set(), "hyperdrive": set()} for env in ENVS}
    for heading, kind in (("KV namespaces", "kv"), ("Hyperdrive bindings", "hyperdrive")):
        section_match = re.search(
            rf"^### {re.escape(heading)}(?:\s+\(.*\))?\s*$",
            text,
            re.MULTILINE,
        )
        if not section_match:
            raise ParityError(f"{source}: no '### {heading}' section")
        section = text[section_match.end():]
        next_heading = re.search(r"^#{2,3} ", section, re.MULTILINE)
        if next_heading:
            section = section[:next_heading.start()]

        if kind == "kv":
            env_index = id_index = None
            row_count = 0
            for line in section.splitlines():
                if not line.lstrip().startswith("|"):
                    continue
                cells = [cell.strip() for cell in line.split("|")]
                normalized = [cell.lower() for cell in cells]
                if "env" in normalized and any(
                    name == "id" or name.startswith("id /") for name in normalized
                ):
                    env_index = normalized.index("env")
                    id_index = next(
                        i for i, name in enumerate(normalized)
                        if name == "id" or name.startswith("id /")
                    )
                    continue
                if env_index is None or id_index is None:
                    continue
                if len(cells) <= max(env_index, id_index):
                    raise ParityError(f"{source}: malformed KV inventory row")
                if all(not cell or re.fullmatch(r":?-{3,}:?", cell) for cell in cells):
                    continue
                env_cell = normalized[env_index]
                id_values = [
                    value
                    for value in re.findall(r"`([^`]+)`", cells[id_index])
                    if not re.fullmatch(r"[A-Z][A-Z0-9]*_[A-Z0-9_]*", value)
                ]
                if len(id_values) != 1:
                    raise ParityError(f"{source}: KV inventory row lacks a unique id")
                row_envs = {
                    env
                    for alias, env in ENV_ALIASES.items()
                    if re.search(rf"(?<![a-z0-9]){alias}(?![a-z0-9])", env_cell)
                }
                if len(row_envs) != 1:
                    raise ParityError(f"{source}: unrecognized or ambiguous KV inventory environment")
                row_count += 1
                ids[row_envs.pop()]["kv"].add(id_values[0])
            if env_index is None or id_index is None or row_count == 0:
                raise ParityError(f"{source}: KV namespaces section has no id/env table rows")
            continue

        config_index = id_index = None
        row_count = 0
        for line in section.splitlines():
            if not line.lstrip().startswith("|"):
                continue
            cells = [cell.strip() for cell in line.split("|")]
            normalized = [cell.lower() for cell in cells]
            if "config" in normalized:
                config_index = normalized.index("config")
                id_index = next(
                    (i for i, name in enumerate(normalized) if name == "id" or name.startswith("id /")),
                    None,
                )
                continue
            if config_index is None or id_index is None:
                continue
            if len(cells) <= max(config_index, id_index):
                raise ParityError(f"{source}: malformed Hyperdrive inventory row")
            if all(not cell or re.fullmatch(r":?-{3,}:?", cell) for cell in cells):
                continue
            config_values = re.findall(r"`([^`]+)`", cells[config_index])
            config = config_values[0] if config_values else cells[config_index]
            config = re.sub(r"\s*\([^)]*\)\s*$", "", config).lower()
            id_values = [
                value
                for value in re.findall(r"`([^`]+)`", cells[id_index])
                if not value.startswith("HYPERDRIVE_ID_")
            ]
            if not config or len(id_values) != 1:
                raise ParityError(f"{source}: Hyperdrive inventory row lacks a unique config id")
            row_count += 1
            envs = {
                env
                for alias, env in ENV_ALIASES.items()
                if re.search(rf"(?<![a-z0-9]){alias}(?![a-z0-9])", config)
            }
            if len(envs) > 1:
                raise ParityError(f"{source}: ambiguous Hyperdrive inventory environment")
            if envs:
                ids[envs.pop()]["hyperdrive"].add(id_values[0])
            elif config == "mb" or config.endswith("-mb"):
                ids["staging"]["hyperdrive"].add(id_values[0])
                ids["prod"]["hyperdrive"].add(id_values[0])
            else:
                raise ParityError(f"{source}: unrecognized Hyperdrive inventory config")
        if config_index is None or id_index is None or row_count == 0:
            raise ParityError(f"{source}: Hyperdrive bindings section has no config/id table rows")
    return inventory, ids


def _manifest_str(path, where, table, key, required=True):
    value = table.get(key)
    if value is None and not required:
        return None
    if not isinstance(value, str) or not value:
        raise ParityError(f"{path}: {where}: {key} must be a non-empty string")
    return value


def _manifest_tables(path, container, key, where):
    value = container.get(key, [])
    if not isinstance(value, list) or not all(isinstance(t, dict) for t in value):
        raise ParityError(f"{path}: {where} must be an array of tables")
    return value


def load_manifest(path):
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise ParityError(f"{path}: cannot parse manifest ({exc})") from exc
    extra = set(data) - {"worker", "known_drift"}
    if extra:
        raise ParityError(f"{path}: manifest has unknown top-level keys {sorted(extra)}")
    workers = []
    seen_workers = set()
    for worker in _manifest_tables(path, data, "worker", "[[worker]]"):
        extra = set(worker) - {"name", "config", "binding"}
        if extra:
            raise ParityError(f"{path}: [[worker]] has unknown keys {sorted(extra)}")
        name = _manifest_str(path, "[[worker]]", worker, "name")
        config = _manifest_str(path, f"worker {name}", worker, "config")
        if name in seen_workers:
            raise ParityError(f"{path}: duplicate worker {name!r}")
        seen_workers.add(name)
        bindings = []
        seen_bindings = set()
        for binding in _manifest_tables(
            path, worker, "binding", f"worker {name}: [[worker.binding]]"
        ):
            where = f"worker {name}: binding"
            extra = set(binding) - {"binding", "type", "absent_in", *ENVS}
            if extra:
                raise ParityError(f"{path}: {where} has unknown keys {sorted(extra)}")
            type_name = _manifest_str(path, where, binding, "type")
            binding_name = _manifest_str(path, where, binding, "binding")
            if type_name not in RESOURCE_KEY:
                raise ParityError(f"{path}: {where} has an unknown type")
            key = (type_name, binding_name)
            if key in seen_bindings:
                raise ParityError(f"{path}: worker {name}: duplicate binding {key}")
            seen_bindings.add(key)
            where = f"worker {name}: binding {binding_name}"
            absent_in = binding.get("absent_in", [])
            if absent_in is None:
                absent_in = []
            if not isinstance(absent_in, list) or not all(
                isinstance(env, str) for env in absent_in
            ):
                raise ParityError(f"{path}: {where}: absent_in must be an array of strings")
            if len(set(absent_in)) != len(absent_in):
                raise ParityError(f"{path}: {where}: absent_in lists a duplicate environment")
            for env in absent_in:
                if env not in ENVS:
                    raise ParityError(
                        f"{path}: {where}: absent_in names an unknown environment {env!r}"
                    )
            if len(absent_in) >= len(ENVS):
                raise ParityError(
                    f"{path}: {where}: absent_in must leave at least one environment"
                )
            expected = {
                env: _manifest_str(path, where, binding, env, required=False)
                for env in ENVS
            }
            for env in absent_in:
                if expected[env] is not None:
                    raise ParityError(
                        f"{path}: {where}: absent_in lists {env} but an expected "
                        f"resource is set for it"
                    )
            bindings.append(
                {
                    "type": type_name,
                    "binding": binding_name,
                    "expected": expected,
                    "absent_in": set(absent_in),
                }
            )
        workers.append({"name": name, "config": config, "bindings": bindings})
    if not workers:
        raise ParityError(f"{path}: manifest maps no workers")
    by_worker = {w["name"]: w for w in workers}
    known_drift = []
    for drift in _manifest_tables(path, data, "known_drift", "[[known_drift]]"):
        extra = set(drift) - {"worker", "env", "binding", "actual", "expected", "reason"}
        if extra:
            raise ParityError(f"{path}: [[known_drift]] has unknown keys {sorted(extra)}")
        where = "[[known_drift]]"
        worker_name = _manifest_str(path, where, drift, "worker")
        binding_name = _manifest_str(path, where, drift, "binding")
        env = _manifest_str(path, where, drift, "env")
        _manifest_str(path, where, drift, "actual")
        _manifest_str(path, where, drift, "expected")
        _manifest_str(path, where, drift, "reason")
        worker = by_worker.get(worker_name)
        if worker is None:
            raise ParityError(f"{path}: known_drift names an unmapped worker")
        entries = [b for b in worker["bindings"] if b["binding"] == binding_name]
        if not entries:
            raise ParityError(f"{path}: known_drift names an unmapped binding")
        if entries[0]["type"] in ID_TYPES:
            raise ParityError(f"{path}: known_drift is not allowed for id-typed bindings")
        if env not in ENVS:
            raise ParityError(f"{path}: known_drift env must be one of {list(ENVS)}")
        if drift["expected"] != entries[0]["expected"][env]:
            raise ParityError(
                f"{path}: known_drift expected value disagrees with the binding map"
            )
        known_drift.append(drift)
    return workers, known_drift


def is_placeholder(value):
    return value is None or "<" in value or ">" in value


def _fmt(worker, env, binding, type_name, message):
    return f"worker={worker} env={env} binding={binding} ({type_name}): {message}"


def check(root, manifest_path, ops_path):
    root = Path(root)
    workers, known_drift = load_manifest(manifest_path)
    try:
        ops_text = ops_path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        raise ParityError(f"{ops_path}: cannot read inventory ({exc})") from exc
    inventory, id_inventory = parse_ops_inventory(ops_text, str(ops_path))

    drifts, warnings = [], []
    used_known_drift = set()

    mapped = {w["config"] for w in workers}
    on_disk = set()
    for directory in CONFIG_ROOTS:
        config_root = root / directory
        if config_root.is_dir():
            on_disk.update(
                p.relative_to(root).as_posix()
                for p in config_root.rglob("wrangler.*")
                if p.is_file() and p.name in WRANGLER_CONFIG_NAMES
            )
    for config in sorted(on_disk - mapped):
        drifts.append(
            _fmt(config, "-", "-", "-", "wrangler config is not mapped in the manifest")
        )

    for worker in workers:
        name, config_rel = worker["name"], worker["config"]
        config_path = root / config_rel
        try:
            contained = config_path.resolve().is_relative_to(root.resolve())
        except (OSError, RuntimeError, ValueError) as exc:
            raise ParityError(f"{name}: cannot resolve mapped config path") from exc
        if not contained:
            raise ParityError(f"{name}: mapped config resolves outside the repository")
        if not config_path.is_file():
            drifts.append(_fmt(name, "-", "-", "-", f"mapped config {config_rel} is missing"))
            continue
        is_example = config_rel.endswith(".example")
        effective, unknown_envs, top_level = parse_config(config_path)
        for raw_env in unknown_envs:
            drifts.append(
                _fmt(name, raw_env, "-", "-", "unrecognized environment section")
            )
        required = {(b["type"], b["binding"]): b for b in worker["bindings"]}

        def check_resource(binding, env, item):
            type_name, binding_name = binding["type"], binding["binding"]
            resource = item["resource"]
            expected = binding["expected"][env]
            if is_placeholder(resource):
                if not is_example:
                    drifts.append(
                        _fmt(
                            name, env, binding_name, type_name,
                            "resource is a placeholder in a real wrangler.toml",
                        )
                    )
                return
            if expected is None:
                return
            if resource == expected:
                return
            drift_key = (name, env, binding_name, resource, expected)
            known = next(
                (
                    d
                    for d in known_drift
                    if (d["worker"], d["env"], d["binding"], d.get("actual"), d.get("expected"))
                    == drift_key
                ),
                None,
            )
            if known is not None:
                used_known_drift.add(drift_key)
                warnings.append(
                    "known drift "
                    + _fmt(
                        name, env, binding_name, type_name,
                        f"resource {resource!r} != ops inventory {expected!r} "
                        f"({known['reason']})",
                    )
                )
            elif type_name in ID_TYPES:
                drifts.append(
                    _fmt(
                        name, env, binding_name, type_name,
                        "resource id does not match the ops inventory",
                    )
                )
            else:
                drifts.append(
                    _fmt(
                        name, env, binding_name, type_name,
                        f"resource {resource!r} != ops inventory {expected!r}",
                    )
                )

        if not is_example:
            for key, item in sorted(top_level.items()):
                if key not in required and item["type"] != "assets":
                    drifts.append(
                        _fmt(
                            name, "-", item["binding"], item["type"],
                            "top-level binding is not in the manifest",
                        )
                    )
                elif key in required and item["type"] != "assets":
                    if "prod" in required[key]["absent_in"]:
                        drifts.append(
                            _fmt(
                                name, "prod", item["binding"], item["type"],
                                "top-level binding is declared but the manifest "
                                "requires it to be absent in prod (absent_in)",
                            )
                        )
                    else:
                        # A default wrangler deploy uses the top-level production
                        # bindings, independently of [env.production].
                        check_resource(required[key], "prod", item)

        for binding in worker["bindings"]:
            for env in ENVS:
                expected = binding["expected"][env]
                if expected is None:
                    continue
                if binding["type"] in ID_TYPES:
                    if expected not in id_inventory[env][binding["type"]]:
                        drifts.append(
                            _fmt(
                                name, env, binding["binding"], binding["type"],
                                "manifest inventory id is absent from the ops inventory for "
                                f"{env}",
                            )
                        )
                elif expected not in inventory[env]:
                    drifts.append(
                        _fmt(
                            name, env, binding["binding"], binding["type"],
                            f"expected resource {expected!r} is absent from the "
                            f"ops inventory for {env}",
                        )
                    )

        for env in ENVS:
            present = effective[env]
            for key, binding in sorted(required.items()):
                type_name, binding_name = key
                actual = present.get(key)
                if env in binding["absent_in"]:
                    if actual is not None:
                        drifts.append(
                            _fmt(
                                name, env, binding_name, type_name,
                                "binding is declared but the manifest requires it "
                                "to be absent here (absent_in)",
                            )
                        )
                    continue
                if actual is None:
                    drifts.append(
                        _fmt(name, env, binding_name, type_name, "missing required binding")
                    )
                    continue
                check_resource(binding, env, actual)
            for key, item in sorted(present.items()):
                if key not in required and not item["declared"]:
                    drifts.append(
                        _fmt(
                            name, env, item["binding"], item["type"],
                            "active binding is not in the manifest",
                        )
                    )

        staging_keys = set(effective["staging"])
        prod_keys = set(effective["prod"])
        for type_name, binding_name in sorted(staging_keys - prod_keys):
            key = (type_name, binding_name)
            if key in required and "prod" in required[key]["absent_in"]:
                continue
            drifts.append(
                _fmt(
                    name, "prod", binding_name, type_name,
                    "present in staging but missing in prod (staging/prod skew)",
                )
            )
        for type_name, binding_name in sorted(prod_keys - staging_keys):
            key = (type_name, binding_name)
            if key in required and "staging" in required[key]["absent_in"]:
                continue
            drifts.append(
                _fmt(
                    name, "staging", binding_name, type_name,
                    "present in prod but missing in staging (staging/prod skew)",
                )
            )

    for drift in known_drift:
        drift_key = (
            drift["worker"], drift["env"], drift["binding"],
            drift.get("actual"), drift.get("expected"),
        )
        if drift_key not in used_known_drift:
            drifts.append(
                _fmt(
                    drift["worker"], drift["env"], drift["binding"], "-",
                    "stale known-drift entry (the drift it names is gone); remove it",
                )
            )

    return drifts, warnings, len(workers)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--root", default=".", help="repo root (default: cwd)")
    parser.add_argument(
        "--manifest", default=".github/scripts/binding_manifest.toml",
        help="manifest path, relative to --root unless absolute",
    )
    parser.add_argument(
        "--ops", default="docs/ops.md",
        help="ops inventory path, relative to --root unless absolute",
    )
    args = parser.parse_args(argv)
    root = Path(args.root)
    manifest = Path(args.manifest)
    ops = Path(args.ops)
    if not manifest.is_absolute():
        manifest = root / manifest
    if not ops.is_absolute():
        ops = root / ops
    try:
        drifts, warnings, worker_count = check(root, manifest, ops)
    except ParityError as exc:
        print(f"::error::binding-parity: {exc}")
        return 2
    for warning in warnings:
        print(f"::warning::binding-parity: {warning}")
    for drift in drifts:
        print(f"::error::binding-parity: {drift}")
    print(
        f"binding-parity: checked {worker_count} workers, "
        f"{len(drifts)} drifts, {len(warnings)} known-drift warnings"
    )
    return 1 if drifts else 0


if __name__ == "__main__":
    sys.exit(main())
