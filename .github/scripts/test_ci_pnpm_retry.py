"""Shared indentation-aware reader for .github/workflows/ci.yml.

The sibling structural suites import these helpers to locate jobs, steps
and fields without PyYAML (no committed check under .github/scripts
depends on it). This module no longer carries tests of its own.
"""

import re

_JOB_HEADER = re.compile(r"^  ([A-Za-z0-9_-]+):\s*(?:#.*)?$")
_STEPS_HEADER = re.compile(r"^    steps:\s*(?:#.*)?$")
_JOB_KEY = re.compile(r"^    [A-Za-z]")
_STEP_START = re.compile(r"^      -(?:\s|$)")


def split_jobs(text):
    """Map job id -> job chunk for the workflow's jobs block."""
    jobs = {}
    current = None
    in_jobs = False
    for line in text.splitlines():
        if re.match(r"^jobs:\s*(?:#.*)?$", line):
            in_jobs = True
            continue
        if not in_jobs:
            continue
        header = _JOB_HEADER.match(line)
        if header:
            current = header.group(1)
            jobs[current] = []
        elif re.match(r"^[A-Za-z]", line):
            current = None
        if current is not None:
            jobs[current].append(line)
    return {job: "\n".join(lines) for job, lines in jobs.items()}


def split_steps(job_chunk):
    """Split a job chunk's steps block into per-step chunks."""
    steps = []
    current = None
    in_steps = False
    for line in job_chunk.splitlines():
        if not in_steps:
            if _STEPS_HEADER.match(line):
                in_steps = True
            continue
        if _STEP_START.match(line):
            current = [line]
            steps.append(current)
        elif current is None:
            continue
        elif _JOB_KEY.match(line):
            break
        else:
            current.append(line)
    return ["\n".join(step) for step in steps]


def step_field(step_chunk, field):
    """First `field: value` scalar in a step chunk, comment-stripped."""
    pattern = re.compile(rf"^\s*(?:-\s+)?{re.escape(field)}:\s*(.*?)\s*$")
    for line in step_chunk.splitlines():
        match = pattern.match(line)
        if match:
            return re.sub(r"\s+#.*$", "", match.group(1))
    return None


def _key_token(field):
    """`field` as a YAML mapping key in any equivalent spelling.

    The same key can be written plain (``if:``), single- or
    double-quoted (``"if":``), with whitespace before the colon
    (``if :``), or with an explicit-key marker (``? if``, value on
    the following ``: value`` line). Absence checks fail open on any
    spelling they do not recognize, so every spelling counts.
    """
    plain = re.escape(field)
    return rf"(?:{plain}|\"{plain}\"|'{plain}')"


def _field_value(match):
    """Comment-stripped value for a key-token match.

    The bare explicit-key form (``? key`` with no colon) carries its
    value on the next line, so it reads as present-but-unknown: the
    empty string trips absence checks while failing positive reads.
    """
    value = match.group(1)
    if value is None:
        return ""
    return re.sub(r"\s+#.*$", "", value)


def job_level_field(job_chunk, field):
    """First `field: value` scalar at job-key indent (four spaces).

    ``step_field`` matches a field at any depth, so a key nested under
    a job mapping such as ``strategy.matrix`` or ``defaults`` can pose
    as the job's own field. Job keys sit at exactly four spaces (job
    ids at two); anything deeper belongs to a nested mapping. Quoted,
    space-before-colon, and explicit-key spellings of the same key
    count too: GitHub resolves them identically, so treating them as
    absent would let a masking key hide from the wiring checks.
    """
    key = _key_token(field)
    explicit = re.compile(rf"^    \?\s+{key}(?:\s*:\s*(.*?)\s*)?$")
    plain = re.compile(rf"^    {key}\s*:\s*(.*?)\s*$")
    for line in job_chunk.splitlines():
        match = explicit.match(line) or plain.match(line)
        if match:
            return _field_value(match)
    return None


def step_level_field(step_chunk, field):
    """First `field: value` scalar at step-key indent, comment-stripped.

    The guarded layout requires one ASCII space after the step dash,
    so step keys sit on that line or at exactly eight spaces. Other
    layouts are rejected by ``non_plain_key_lines``. Keys nested under
    a step mapping such as
    ``env:`` or ``with:`` sit deeper, so an ``env.run`` value cannot
    pose as the step's executed ``run`` command. Quoted,
    space-before-colon, and explicit-key spellings count too, for the
    same reason as in ``job_level_field``. A deeper non-comment line
    before the next key is scalar continuation content. Retain a newline
    and that content so it cannot equal a required single-line command;
    this reader deliberately rejects multiline commands instead of
    approximating YAML folding.
    """
    key = _key_token(field)
    prefix = r"(?:      - |        )"
    explicit = re.compile(rf"^{prefix}\?\s+{key}(?:\s*:\s*(.*?)\s*)?$")
    plain = re.compile(rf"^{prefix}{key}\s*:\s*(.*?)\s*$")
    lines = step_chunk.splitlines()
    for index, line in enumerate(lines):
        match = explicit.match(line) or plain.match(line)
        if match:
            value = _field_value(match)
            for following in lines[index + 1:]:
                if not following.strip() or following.lstrip().startswith("#"):
                    continue
                if len(following) - len(following.lstrip(" \t")) > 8:
                    return value + "\n" + following.strip()
                break
            return value
    return None


def job_needs(job_chunk):
    """Exact job ids from a job's `needs` (flow list, scalar, or block list).

    Substring membership on the raw scalar is not a gate check: a job id
    such as ``web-e2e-shadow`` contains ``web-e2e`` but does not make the
    dependent job wait for the browser suite.

    Only the job-level field counts (four-space indent): a ``needs``
    nested deeper, for instance a ``strategy.matrix.needs`` axis that
    happens to precede the real field, is matrix data, not a dependency.
    """
    lines = job_chunk.splitlines()
    for index, line in enumerate(lines):
        match = re.match(r"^(    )needs:\s*(.*?)\s*$", line)
        if not match:
            continue
        indent, value = match.groups()
        value = re.sub(r"\s+#.*$", "", value).strip()
        if value.startswith("["):
            flow = value
            while "]" not in flow and index + 1 < len(lines):
                index += 1
                flow += " " + re.sub(r"\s+#.*$", "", lines[index]).strip()
            inner = flow[1:flow.index("]")] if "]" in flow else flow[1:]
            return [item.strip().strip("'\"") for item in inner.split(",") if item.strip()]
        if value:
            return [value.strip("'\"")]
        needs = []
        for following in lines[index + 1:]:
            item = re.match(r"^(\s*)-\s*(.*?)\s*$", following)
            if item and len(item.group(1)) > len(indent):
                needs.append(re.sub(r"\s+#.*$", "", item.group(2)).strip().strip("'\""))
                continue
            if following.strip():
                break
        return needs
    return []


_PLAIN_KEY = r"[A-Za-z_][A-Za-z0-9_-]*:(?:\s|$)"
_JOB_KEY_LINE = re.compile(rf"^    (?!\s)(.*)$")
_STEP_DASH_LINE = re.compile(r"^      -(.*)$")
_STEP_KEY_LINE = re.compile(r"^        (?!\s)(.*)$")


def non_plain_key_lines(job_chunk):
    """Job- and step-key lines not written as a plain `key:` mapping key.

    ``job_level_field``/``step_level_field`` can only recognize the
    spellings they enumerate, and YAML has more than anyone lists:
    escaped double-quoted keys, anchored or tagged keys, block-scalar
    explicit keys, flow-mapping steps, merge keys. A guard that fails
    open on an unknown spelling lets a masking ``if`` or
    ``continue-on-error`` hide. So the required job and its steps may
    use only plain ``key:`` at job- and step-key indent, with exactly
    one ASCII space after a step dash. Consuming arbitrary whitespace
    there would shift subsequent keys beyond the eight-space reader.
    Anything else is reported and fails closed instead of being parsed.
    """
    bad = []
    for line in job_chunk.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        dash = _STEP_DASH_LINE.match(line)
        if dash:
            rest = dash.group(1)
            if rest and (
                not rest.startswith(" ") or not re.match(_PLAIN_KEY, rest[1:])
            ):
                bad.append(line)
            continue
        for pattern in (_JOB_KEY_LINE, _STEP_KEY_LINE):
            match = pattern.match(line)
            if match and not re.match(_PLAIN_KEY, match.group(1)):
                bad.append(line)
                break
    return bad


def check_required_step(job_id, job_chunk, command):
    """Error strings unless `command` runs as a required step of the job.

    Required means: a step whose `run` is exactly `command` (a trailing
    ``|| true`` or a shell wrapper would mask its failure), with no `if`
    gate and no `continue-on-error`, in a job that is itself neither
    gated nor continue-on-error. Anything weaker lets the guarded suite
    be silently dropped or neutralized without CI turning red.
    """
    errors = [
        f"{job_id}: key line must be a plain `key:` with exactly one ASCII "
        f"space after a step dash (other layouts can hide masking keys): {line.strip()!r}"
        for line in non_plain_key_lines(job_chunk)
    ]
    # Job keys are unordered YAML, so `if` and `continue-on-error` count
    # on either side of `steps:`. The four-space pattern cannot match
    # inside the steps list, whose keys sit at six spaces or deeper.
    if job_level_field(job_chunk, "if") is not None:
        errors.append(f"{job_id}: job must be unconditional (no job-level if)")
    if job_level_field(job_chunk, "continue-on-error") is not None:
        errors.append(f"{job_id}: job must fail on a failed step, not continue-on-error")
    script = command.rsplit("/", 1)[-1]
    candidates = [
        step
        for step in split_steps(job_chunk)
        if script in (step_level_field(step, "run") or "")
    ]
    if not candidates:
        errors.append(f"{job_id}: no step runs {command}")
        return errors
    for step in candidates:
        if step_level_field(step, "run") != command:
            errors.append(f"{job_id}: step running {script} must be exactly `{command}`")
        elif step_level_field(step, "if") is not None:
            errors.append(f"{job_id}: step running {script} must be unconditional (no if)")
        elif step_level_field(step, "continue-on-error") is not None:
            errors.append(
                f"{job_id}: step running {script} must fail the job, "
                "not continue-on-error"
            )
        else:
            return errors
    return errors
