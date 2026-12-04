"""Record Wrangler's upload-time Worker startup measurement and check its budget."""

import argparse
from decimal import Decimal
import os
from pathlib import Path
import re


LIMIT_MS = 50
# Wrangler 4.162.0 writes this standalone logger.log entry to WRANGLER_LOG_PATH.
STARTUP_ENTRY = re.compile(
    r"^--- [0-9T:.-]+Z log\nWorker Startup Time: ([0-9]{1,9}(?:\.[0-9]{1,9})?) ms\n---$",
    re.MULTILINE,
)


def main(worker: str, log_path: Path, *, report_only: bool) -> int:
    try:
        measurements = STARTUP_ENTRY.findall(log_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError):
        measurements = []

    if len(measurements) == 1:
        ms = measurements[0]
        passed = Decimal(ms) <= LIMIT_MS
        report = f"{ms} ms (budget: {LIMIT_MS} ms)"
        if not passed:
            report += " — over budget"
    else:
        report = "Expected one Wrangler measurement in milliseconds"
        passed = False

    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        print(f"\n### {worker} Worker startup\n\n{report}\n", file=summary)

    annotation = ""
    if not passed:
        annotation = "::warning::" if report_only else "::error::"
    print(f"{annotation}{worker} Worker startup: {report}")
    return 0 if passed or report_only else 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report-only", action="store_true", help="warn when the check fails")
    parser.add_argument("worker")
    parser.add_argument("log_path", type=Path)
    args = parser.parse_args()
    raise SystemExit(main(args.worker, args.log_path, report_only=args.report_only))
