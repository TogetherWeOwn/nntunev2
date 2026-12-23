#!/usr/bin/env python3
"""Run a crate's PostgreSQL tests by module, and check that CI runs all of them.

  run_postgres_tests.py [--crate ingest] [--test TARGET] [FILTER]
  run_postgres_tests.py --check api|ingest

A run fails when FILTER matches no test. --check reads the shell commands in
CI_WORKFLOW and names every compiled PostgreSQL test that none of them selects.
It reads CI_SCRIPT too when a workflow command is one of SCRIPT_CALLS. Only a
command that starts with this runner counts. Variables and `python3` may come
before it, but `if` or `timeout` may not. A command that could be skipped does
not count: one in a branch, loop or function, after `&&`, `||` or `exit`, or in
a step whose `if` is anything but one of its job's matrix legs.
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
FEATURES = {"api": ("--features", "postgres-tests,encrypted-upload-caller"), "ingest": ()}
HEREDOC = re.compile(r"(?<!<)<<-?[ \t]*(['\"]?)(\w+)\1([^\n]*)\n.*?^\t*\2$", re.DOTALL | re.MULTILINE)
SHELL = re.compile(r"""\\\n | [ \t]+ | \#[^\n]*
    | (?P<word>(?:\\. | '[^']*' | "(?:\\.|[^"\\])*" | [^\s;&|()<>'"\\])+)
    | (?P<end>&&|\|\||.)""", re.DOTALL | re.VERBOSE)
OPENS = {"if", "for", "while", "until", "case", "select", "{"}
INSIDE = {"then", "elif", "else", "do"}
CLOSES = {"fi", "done", "esac", "}"}
BEFORE_RUNNER = re.compile(r"\w+=|python3$|-\w+$")
SKIPPED = re.compile(r"workers/api/Cargo\.toml --all-targets .*--skip '([^']+)'")


def parser():
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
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
    for job in workflow["jobs"].values():
        legs = job.get("strategy", {}).get("matrix", {}).get("leg", ())
        runs = {None, *(f"matrix.leg == '{leg}'" for leg in legs)}
        if "if" not in job:
            yield from (step.get("run", "") for step in job.get("steps", ()) if step.get("if") in runs)


def commands(script):
    """The words of each command that a shell script cannot skip."""
    words, depth, chained = [], 0, False
    for token in SHELL.finditer(HEREDOC.sub(r"\3", script) + "\n"):
        if token["word"]:
            words += shlex.split(token["word"])
        while token["end"] and words and words[0] in OPENS | INSIDE:
            depth += words.pop(0) in OPENS
        if token["end"] and words:
            skippable = depth or chained
            if words[0] == "exit" and (words[1:] == ["0"] or not skippable):
                return
            if not skippable:
                yield words
            depth -= words[0] in CLOSES
            chained = token["end"] in ("&&", "||") or chained and token["end"] not in "\n;&"
            words = []


def selections(calls):
    """Every (crate, target, filter) that the commands in `calls` run."""
    calls = [list(dropwhile(BEFORE_RUNNER.match, words)) for words in calls]
    found = [parser().parse_args(args) for path, *args in filter(None, calls) if Path(path).name == Path(__file__).name]
    return [(opts.crate, opts.test, opts.filter) for opts in found if not opts.check]


def unselected(crate, tests, chosen):
    """The (target, name) pairs of `tests` that no selection in `chosen` runs."""
    return [(target, name) for target, name in tests
            if not any(crate == c and target == t and f in name for c, t, f in chosen)]


def gated_tests(crate, ci):
    """Tests that the crate's plain `cargo test` job does not run."""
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
        return tests
    skip = SKIPPED.search(ci)[1]
    plain = {name for name in listed(crate, (), None, "--", "--list") if not name.startswith(skip)}
    return [(target, name) for target, name in tests if target or name not in plain]


def check(crate):
    import yaml

    ci = (ROOT / CI_WORKFLOW).read_text(encoding="utf-8")
    workflow = yaml.load(ci, Loader=yaml.BaseLoader)  # keeps `run: true` as text
    calls = [words for script in scripts(workflow) for words in commands(script)]
    in_script = selections(commands((ROOT / CI_SCRIPT).read_text(encoding="utf-8")))
    called = any(words in SCRIPT_CALLS for words in calls)
    tests = gated_tests(crate, ci)
    missing = unselected(crate, tests, selections(calls) + (in_script if called else []))
    needs_runner = unselected(crate, missing, in_script)
    for target, name in missing:
        command = (f"python3 workers/api/tests/run_postgres_tests.py --crate {crate} "
                   f"{f'--test {target} ' if target else ''}{name.rpartition('::')[0] + '::' if '::' in name else name}")
        if (target, name) not in needs_runner:
            command = " ".join(SCRIPT_CALLS[0])
        print(f"::error::no CI step runs the PostgreSQL test {crate} {target or 'lib'} {name}; "
              f"add `{command}` to the api-migrations job in {CI_WORKFLOW}")
    print(f"{crate}: {len(tests)} PostgreSQL tests, {len(missing)} not run by CI")
    return 1 if missing or not tests else 0


if __name__ == "__main__":
    options = parser().parse_args()
    if options.check:
        sys.exit(check(options.check))
    run(options)
