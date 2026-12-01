"""Generate a policy proposal from the redacted protected Actions review table."""

import argparse
import json
from pathlib import Path
import re
import sys

import staging_admission as admission

HEADING = "## Private music contract enrollment review evidence"
HEADER = "| Case (class `private-music`) | Observed first-attempt outcome |"
ROW = re.compile(r"\| `([a-z-]+)` \| passed \|")
LIMIT = 16 * 1024


def propose(summary, contract_bytes, *, sha, run_id, attempt, product, qa):
    admission.require(admission.SHA.fullmatch(sha) and admission.decimal(run_id) == run_id
                      and admission.decimal(attempt) == attempt, "invalid reviewed build or attempt")
    admission.require(product != qa and all(ref.strip() and admission.LABEL.fullmatch(ref)
                      for ref in (product, qa)), "distinct Product and QA review references required")
    lines = summary.splitlines()
    admission.require(lines.count(HEADING) == 1, "missing or ambiguous enrollment summary")
    table = lines[lines.index(HEADING) + 1:]
    table = [line for line in table if line]
    metadata = f"Workflow run `{run_id}`, attempt `{attempt}`, build `{sha}`."
    admission.require(table[:3] == [metadata, HEADER, "| --- | --- |"], "wrong enrollment summary identity")
    expected = admission.PRIVATE_CRITERIA | set(admission.IDENTITY_PHASES) | {"invite-acceptance"}
    observed = [ROW.fullmatch(line) for line in table[3:]]
    admission.require(len(observed) == len(expected) and all(observed)
                      and {row[1] for row in observed} == expected, "incomplete first-attempt review table")
    contract = admission.parse_json(contract_bytes)
    admission.require(contract.get("journey") == admission.PRIVATE, "expected private release contract")
    policy = {
        "schema": 1,
        "evaluator": "junit-map-v1",
        "approvals": [{
            "sha256": admission.digest(contract_bytes),
            "spec_revision": contract["spec_revision"],
            "product_approval": product,
            "qa_approval": qa,
            "reviewed_evidence": {"sha": sha, "run_id": run_id, "run_attempt": attempt},
        }],
    }
    admission.approved_contract(policy, contract_bytes)
    return policy


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("sha", "run-id", "attempt", "product", "qa"):
        parser.add_argument("--" + name, required=True)
    raw = sys.stdin.buffer.read(LIMIT + 1)
    args = parser.parse_args()
    try:
        admission.require(len(raw) <= LIMIT, "oversized enrollment summary")
        path = Path(__file__).with_name("product-journey-contract.json")
        print(json.dumps(propose(raw.decode("ascii"), path.read_bytes(), **vars(args)), indent=2))
    except (ValueError, KeyError, OSError, admission.Refused) as exc:
        # Keep the table and review inputs out of error output.
        reason = str(exc) if isinstance(exc, admission.Refused) else "unavailable or malformed review evidence"
        sys.exit(f"Enrollment proposal refused: {reason}")


if __name__ == "__main__":
    main()
