#!/usr/bin/env python3
"""Run a crate's PostgreSQL tests by module, and check that CI runs all of them.

  run_postgres_tests.py [--crate ingest] [--test TARGET] [FILTER]
  run_postgres_tests.py --check api|ingest

A run fails when FILTER matches no test. --check reads the shell commands in
CI_WORKFLOW and names every compiled PostgreSQL test that none of them selects.
It also names every test in REQUIRED that is no longer compiled.
It reads CI_SCRIPT too when a workflow command is one of SCRIPT_CALLS.

--check does not interpret shell. A command counts only when nothing around it
is unknown: the workflow, job and step have no key outside WORKFLOW, JOB and
STEP, the step always runs or runs on a matrix leg, and every command before it
is in KNOWN or is one that `known` accepts. It must also stand alone, outside
any branch, loop, function, subshell, pipe, `&&` or `||`. Anything else is
reported as a missed test, so add to these lists only what cannot skip one.
"""

import argparse
from itertools import dropwhile
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[3]
CI_WORKFLOW = ".github/workflows/ci.yml"
CI_SCRIPT = "workers/api/tests/prepare_migrated_stores.sh"
SCRIPT_CALLS = (["env", "-u", "DATABASE_URL", "bash", CI_SCRIPT], ["bash", CI_SCRIPT])
REQUIRED = "workers/api/tests/required_postgres_tests.txt"
FEATURES = {"api": ("--features", "postgres-tests,encrypted-upload-caller"), "ingest": ()}
HEREDOC = re.compile(r"(?<!<)<<-?[ \t]*(['\"]?)(\w+)\1([^\n]*)\n.*?^\t*\2$", re.DOTALL | re.MULTILINE)
WORKFLOW = {"name", "on", "permissions", "concurrency", "env", "jobs"}
JOB = {"name", "runs-on", "strategy", "timeout-minutes", "steps"}
STEP = {"name", "if", "env", "run", "timeout-minutes"}
VARIABLE = re.compile(r"(?:[a-z_]+|IFS|(?:NNTUNE|CARGO|NODE|PNPM)_\w+)=")
KNOWN = {"[", "[[", "bash", "break", "createdb", "dropdb", "echo", "env", "false", "printf", "psql", "python3",
         "read", "rm", "sleep", "true"}
OPENS = {"if", "for", "while", "{"}
INSIDE = {"then", "elif", "else", "do"}
CLOSES = {"fi", "done", "}"}
SUBSTITUTION = re.compile(r"\$\((?:[^()\n]|\\\n)*\)")
WORD = r"""(?:\\. | '[^']*' | "(?:\\.|[^"\\])*" | [^\s;&|()<>'"\\])+"""
SHELL = re.compile(rf"""\\\n | [ \t]+ | \#[^\n]* | (?:\d*|&)[<>]+&?[ \t]*{WORD}
    | (?P<word>\[\[[ ].*?[ ]\]\] | {WORD})
    | (?P<end>&&|\|\||.)""", re.DOTALL | re.VERBOSE)
BEFORE_RUNNER = re.compile(rf"{VARIABLE.pattern}|python3$|-[BEIPsu]+$")  # `python3 -V` would not run it
PLAIN = re.compile(r"cargo test --locked --manifest-path workers/api/Cargo\.toml --all-targets -- "
                   r"--include-ignored --skip '([^']+)'\s*")


def parser(**options):
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter, **options)
    cli.add_argument("--crate", choices=FEATURES, default="api")
    cli.add_argument("--test", metavar="TARGET", help="an integration test target; the library when absent")
    cli.add_argument("--check", choices=FEATURES)
    cli.add_argument("filter", nargs="?", default="")
    return cli


def cargo_test(crate, features, target, *args, stdout=None):
    cargo = ["cargo"]
    if os.environ.get("GITHUB_ACTIONS") != "true":
        cargo = [sys.executable, "scripts/cargo_cache.py", "run", "--"]
    selected = ["--test", target] if target else ["--lib"]
    done = subprocess.run(
        [*cargo, "test", "--locked", "--manifest-path", f"workers/{crate}/Cargo.toml", *features, *selected, *args],
        cwd=ROOT, text=True, stdout=stdout)
    if done.returncode:
        sys.exit(done.returncode)
    return done.stdout


def listed(crate, features, target, *args):
    output = cargo_test(crate, features, target, *args, stdout=subprocess.PIPE)
    return [line.removesuffix(": test") for line in output.splitlines() if line.endswith(": test")]


def run(opts):
    names = listed(opts.crate, FEATURES[opts.crate], opts.test, opts.filter, "--", "--list")
    if not names:
        sys.exit(f"no test in {opts.crate} {opts.test or 'lib'} matches {opts.filter!r}; was the module renamed?")
    cargo_test(opts.crate, FEATURES[opts.crate], opts.test, opts.filter,
               "--", "--include-ignored", "--test-threads=1")


def scripts(workflow):
    """The script of each step that always runs or that one of its job's matrix legs runs."""
    def plain(context, keys):
        return context.keys() <= keys and all(VARIABLE.match(f"{name}=") for name in context.get("env", ()))

    for job in workflow["jobs"].values():
        matrix = job.get("strategy", {}).get("matrix", {})
        legs = matrix["leg"] if set(matrix) == {"leg"} else ()  # `exclude` could drop one
        runs = {None, *(f"matrix.leg == '{leg}'" for leg in legs)}
        if plain(workflow, WORKFLOW) and plain(job, JOB):
            yield from (step["run"] for step in job["steps"]
                        if "run" in step and plain(step, STEP) and step.get("if") in runs)


def known(words, functions, skippable):
    """Whether a command can neither end the shell nor change how it runs the next command."""
    name, *args = [*dropwhile(VARIABLE.match, words)] or ["true"]
    if name == "export":
        return all(map(VARIABLE.match, args))
    if name == "exit":
        return skippable and re.fullmatch("[1-9]", " ".join(args))
    if name == "trap":
        return len(args) == 2 and args[0] in functions and args[1] == "EXIT"
    return name in KNOWN | CLOSES | functions or words == ["set", "-euo", "pipefail"]


def commands(script):
    """The words of each command that a shell script runs, up to the first one that is not known."""
    if "${{" in script:  # GitHub puts text here that this check cannot see
        return
    script = HEREDOC.sub(r"\3", script) + "\n"
    while (shorter := SUBSTITUTION.sub("_", script)) != script:  # it runs in a shell of its own
        script = shorter
    words, depth, chained, last, functions = [], 0, False, "", set()
    for token in SHELL.finditer(script):
        end = token["end"]
        if not end:
            words += shlex.split(token["word"] or "")
            continue
        while words and words[0] in OPENS | INSIDE:
            depth += words[0] in OPENS
            words = [] if words[0] == "for" else words[1:]
        ended = words or last == ")"
        if words and end == "(":
            if len(words) > 1 or words[0] in KNOWN or not re.fullmatch("[a-z_]+", words[0]):
                return
            functions.add(words[0])
        elif words:
            if not known(words, functions, depth or chained):
                return
            if not depth and not chained and end in "\n;":
                yield words
            depth -= words[0] in CLOSES
        words = []
        depth += (end == "(") - (end == ")")
        if ended and not depth:
            chained = end in ("&&", "||", "|") or chained and end not in "\n;&"
        last = end


def selections(calls):
    """Every (crate, target, filter) that the commands in `calls` run."""
    calls = [list(dropwhile(BEFORE_RUNNER.match, words)) for words in calls]
    found = [parser(add_help=False).parse_args(args)  # `--help` would end this check too
             for path, *args in filter(None, calls) if Path(path).name == Path(__file__).name]
    return [(opts.crate, opts.test, opts.filter) for opts in found if not opts.check]


def unselected(crate, tests, chosen):
    """The (target, name) pairs of `tests` that no selection in `chosen` runs."""
    return [(target, name) for target, name in tests
            if not any(crate == c and target == t and f in name for c, t, f in chosen)]


def compiled_tests(crate, ran):
    """Every (target, name) in the crate's PostgreSQL targets, and those its plain `cargo test` job does not run."""
    root = ROOT / "workers" / crate
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    declared = {target["name"] for target in manifest.get("test", ())
                if "postgres-tests" in target.get("required-features", ())}

    def owns(target, marker):
        parts = [target, *target.with_suffix("").rglob("*.rs")]
        return any(marker in part.read_text(encoding="utf-8") for part in parts)

    marker = "#[ignore" if crate == "ingest" else 'feature = "postgres-tests"'
    targets = sorted(declared | {path.stem for path in (root / "tests").glob("*.rs") if owns(path, marker)})
    only = ["--ignored"] if crate == "ingest" else []
    tests = [(target, name) for target in (None, *targets)
             for name in listed(crate, FEATURES[crate], target, "--", "--list", *only)]
    if crate == "ingest":
        return tests, tests
    skips = [step[1] for step in map(PLAIN.fullmatch, ran) if step]  # empty when no step runs the plain tests
    plain = {name for name in listed(crate, (), None, "--", "--list")
             if any(not name.startswith(skip) for skip in skips)}
    return tests, [(target, name) for target, name in tests if target or name not in plain]


def check(crate):
    import yaml

    ci = (ROOT / CI_WORKFLOW).read_text(encoding="utf-8")
    ran = list(scripts(yaml.load(ci, Loader=yaml.BaseLoader)))  # keeps `run: true` as text
    calls = [words for script in ran for words in commands(script)]
    in_script = selections(commands((ROOT / CI_SCRIPT).read_text(encoding="utf-8")))
    called = any(words in SCRIPT_CALLS for words in calls)
    compiled, tests = compiled_tests(crate, ran)
    names = {f"{crate} {target or 'lib'} {name}" for target, name in compiled}
    required = (ROOT / REQUIRED).read_text(encoding="utf-8").splitlines()
    gone = [line for line in required if line.startswith(f"{crate} ") and line not in names]
    missing = unselected(crate, tests, selections(calls) + (in_script if called else []))
    needs_runner = unselected(crate, missing, in_script)
    for target, name in missing:
        command = (f"python3 workers/api/tests/run_postgres_tests.py --crate {crate} "
                   f"{f'--test {target} ' if target else ''}{name.rpartition('::')[0] + '::' if '::' in name else name}")
        if (target, name) not in needs_runner:
            command = " ".join(SCRIPT_CALLS[0])
        print(f"::error::no CI step runs the PostgreSQL test {crate} {target or 'lib'} {name}; "
              f"add `{command}` to the api-migrations job in {CI_WORKFLOW}")
    if missing:
        print(f"A command that is already there does not count when --check does not know what is around it. "
              f"The top of {Path(__file__).name} says what it knows.")
    for line in gone:
        print(f"::error::{line} is gone; if you meant to remove this PostgreSQL test, delete its line from {REQUIRED}")
    print(f"{crate}: {len(tests)} PostgreSQL tests, {len(missing)} not run by CI, {len(gone)} required ones gone")
    return 1 if missing or gone or not tests else 0


if __name__ == "__main__":
    options = parser().parse_args()
    if options.check:
        sys.exit(check(options.check))
    run(options)
