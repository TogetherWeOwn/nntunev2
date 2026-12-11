import re

_JOB_HEADER = re.compile(r"^  ([A-Za-z0-9_-]+):\s*(?:#.*)?$")
_STEPS_HEADER = re.compile(r"^    steps:\s*(?:#.*)?$")
_JOB_KEY = re.compile(r"^    [A-Za-z]")
_STEP_START = re.compile(r"^      -(?:\s|$)")


def split_jobs(text):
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
    pattern = re.compile(rf"^\s*(?:-\s+)?{re.escape(field)}:\s*(.*?)\s*$")
    for line in step_chunk.splitlines():
        match = pattern.match(line)
        if match:
            return re.sub(r"\s+#.*$", "", match.group(1))
    return None


def _key_token(field):
    plain = re.escape(field)
    return rf"(?:{plain}|\"{plain}\"|'{plain}')"


def _field_value(match):
    value = match.group(1)
    if value is None:
        return ""
    return re.sub(r"\s+#.*$", "", value)


def job_level_field(job_chunk, field):
    key = _key_token(field)
    explicit = re.compile(rf"^    \?\s+{key}(?:\s*:\s*(.*?)\s*)?$")
    plain = re.compile(rf"^    {key}\s*:\s*(.*?)\s*$")
    for line in job_chunk.splitlines():
        match = explicit.match(line) or plain.match(line)
        if match:
            return _field_value(match)
    return None


def step_level_field(step_chunk, field):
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
    errors = [
        f"{job_id}: key line must be a plain `key:` with exactly one ASCII "
        f"space after a step dash (other layouts can hide masking keys): {line.strip()!r}"
        for line in non_plain_key_lines(job_chunk)
    ]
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
