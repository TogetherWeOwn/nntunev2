"use strict";

// Tests for the production promotion receipt proof (release lane).
// Run with `node --test ci/test-release-promotion-proof.cjs` (node builtins
// only, no install) and wired into the ci-ok-required `release-proof` job,
// so loosening a proof check or dropping the retry/repair wiring goes red.
// No network, no credentials: only the offline pure functions, the receipt
// archive bounds via the Python helper, and the committed YAML text.

const { describe, it } = require("node:test");
const assert = require("node:assert/strict");
const { execSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const { validateReceipt, artifactName, verifyPromotion, verifyFeature } = require("./release-promotion-proof.cjs");
const { buildRequest } = require("./release-request.cjs");

const REPO = "TogetherWeOwn/nntunev2";
const SHA = "ab".repeat(20);
const RUN_ID = "41538141542";
const ATTEMPT = "1";
const VERSION_ID = "123e4567-e89b-12d3-a456-426614174000";
const WORKFLOW = ".github/workflows/deploy-production.yml";

function goodReceipt(overrides = {}) {
  return {
    schema: 1,
    repository: REPO,
    workflow: WORKFLOW,
    job: "deploy-production",
    sha: SHA,
    promoted_version_id: VERSION_ID,
    run_id: RUN_ID,
    run_attempt: ATTEMPT,
    ...overrides,
  };
}

describe("artifactName", () => {
  it("binds the SHA, run and attempt in the upload name", () => {
    assert.equal(
      artifactName(SHA, RUN_ID, ATTEMPT),
      `production-promotion-${SHA}-${RUN_ID}-${ATTEMPT}`,
    );
  });
});

describe("validateReceipt", () => {
  it("accepts a well-formed receipt and returns it", () => {
    const receipt = goodReceipt();
    assert.equal(
      validateReceipt(receipt, { repo: REPO, sha: SHA, runId: RUN_ID, attempt: ATTEMPT }),
      receipt,
    );
  });

  const refusals = {
    "wrong sha": goodReceipt({ sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }),
    "wrong run id": goodReceipt({ run_id: "99999999999" }),
    "wrong run attempt": goodReceipt({ run_attempt: "9" }),
    "numeric run id": goodReceipt({ run_id: 41538141542 }),
    "wrong repository": goodReceipt({ repository: "TogetherWeOwn/other-repo" }),
    "wrong workflow": goodReceipt({ workflow: ".github/workflows/deploy.yml" }),
    "wrong job": goodReceipt({ job: "staging-api" }),
    "wrong schema": goodReceipt({ schema: 2 }),
    "uppercase version id": goodReceipt({ promoted_version_id: VERSION_ID.toUpperCase() }),
    "truncated version id": goodReceipt({ promoted_version_id: "123e4567-e89b" }),
    "non-uuid version id": goodReceipt({ promoted_version_id: "not-a-version-id" }),
    "missing version id": (() => {
      const receipt = goodReceipt();
      delete receipt.promoted_version_id;
      return receipt;
    })(),
    "missing sha": (() => {
      const receipt = goodReceipt();
      delete receipt.sha;
      return receipt;
    })(),
    "null receipt": null,
  };

  for (const [name, receipt] of Object.entries(refusals)) {
    it(`refuses a receipt with ${name}`, () => {
      assert.throws(
        () => validateReceipt(receipt, { repo: REPO, sha: SHA, runId: RUN_ID, attempt: ATTEMPT }),
        /production promotion proof refused/,
      );
    });
  }

  it("refuses a receipt selected for another repository", () => {
    assert.throws(
      () => validateReceipt(goodReceipt(), { repo: "TogetherWeOwn/other-repo", sha: SHA, runId: RUN_ID, attempt: ATTEMPT }),
      /production promotion proof refused/,
    );
  });
});

describe("buildRequest", () => {
  const sections = [{ type: "feat", section: "Features" }];
  const artifact = {
    id: 987654321,
    name: artifactName(SHA, RUN_ID, ATTEMPT),
    digest: `sha256:${"ab".repeat(32)}`,
  };

  it("builds a plan request bound to the selected run and attempt", () => {
    const request = buildRequest({ sha: SHA, receipt: goodReceipt(), artifact, sections });
    assert.equal(request.phase, "plan");
    assert.equal(request.input.channel, "stable");
    assert.equal(request.input.sha, SHA);
    assert.equal(request.input.operation, `production-${RUN_ID}-${ATTEMPT}`);
    assert.equal(request.input.policy, "production-promotion");
    assert.deepEqual(request.input.evidence, {
      runId: Number(RUN_ID),
      attempt: Number(ATTEMPT),
      workflow: WORKFLOW,
      jobs: ["deploy-production"],
      artifactId: artifact.id,
      artifactName: artifact.name,
      artifactDigest: artifact.digest,
    });
    assert.deepEqual(request.input.sections, sections);
  });

  it("gives a repair dispatch of the same attempt the same operation", () => {
    const first = buildRequest({ sha: SHA, receipt: goodReceipt(), artifact, sections });
    const second = buildRequest({ sha: SHA, receipt: goodReceipt(), artifact, sections });
    assert.equal(second.input.operation, first.input.operation);
  });
});

describe("release retry and repair wiring", () => {
  const root = path.join(__dirname, "..");
  const release = fs.readFileSync(path.join(root, ".github/workflows/release.yml"), "utf8");
  const deployProduction = fs.readFileSync(
    path.join(root, ".github/workflows/deploy-production.yml"),
    "utf8",
  );
  const featureArm = fs.readFileSync(path.join(root, ".github/workflows/production-feature-arm.yml"), "utf8");

  it("retries the CalVer plan before refusing to publish", () => {
    assert.match(release, /Plan the CalVer release \(retry\)/);
    assert.match(release, /Refuse when no CalVer plan succeeded/);
  });

  it("retries a failed publish in repair mode for its own plan", () => {
    assert.match(release, /Tag the deployed commit and publish its release \(retry\)/);
    assert.match(release, /repair mode for its own plan/);
    assert.match(release, /REPAIR === "true"/);
  });

  it("keeps every CalVer call on the pinned shared releaser", () => {
    const uses = release.match(/TogetherWeOwn\/\.github\/actions\/calver@[^\r\n]+/g) || [];
    assert.deepEqual(uses, Array(4).fill(
      "TogetherWeOwn/.github/actions/calver@13256cfbe1ce67607c28e5c5bb7b1133f2b16a71 # v0.14.1",
    ));
  });

  it("releases only after the production deploy succeeds, for the promoted SHA", () => {
    assert.match(deployProduction, /needs: \[preflight, deploy-production\]/);
    assert.match(deployProduction, /sha: \$\{\{ needs\.preflight\.outputs\.sha \}\}/);
  });

  it("proves the current run, never an older run by default", () => {
    assert.match(deployProduction, /promotion_run_id: \$\{\{ github\.run_id \}\}/);
  });

  it("refuses to record a receipt whose version id is not a lowercase UUID", () => {
    assert.match(deployProduction, /Invalid production promotion receipt identity/);
  });

  it("isolates feature receipt and publication from production recovery", () => {
    const [production, receipt, publisher, recovery] = featureArm.split(/^  (?:release-receipt|release|recover):\n/m);
    assert.match(receipt, /needs: production/);
    assert.deepEqual(JSON.parse(receipt.match(/fromJSON\('([^']+)'\)/)[1]), [
      "app-migrate", "api-arm", "api-disarm", "stream-arm", "stream-disarm", "mb-deploy", "mb-disarm",
    ]);
    assert.match(receipt, /permissions: \{\}/);
    assert.match(publisher, /needs: release-receipt/);
    assert.match(publisher, /uses: \$\/\.github\/workflows\/release\.yml/);
    assert.match(publisher, /feature_phase: \$\{\{ inputs\.phase \}\}/);
    assert.match(recovery, /needs: production/);
    assert.doesNotMatch(production, /needs: release/);
  });
});

describe("verifyPromotion", () => {
  // Offline harness: a fake `gh` on PATH serves canned GitHub API JSON
  // (and the canned artifact zip) so the run, job and artifact checks run
  // with no network. `git merge-base` stays real: the fake run's head SHA
  // is origin/main itself, always its own ancestor.
  const root = path.join(__dirname, "..");
  const FAKE_REPO_ID = "123456";
  const FAKE_GH_PY = [
    "#!/usr/bin/env python3",
    '"""Fake `gh` for verifyPromotion tests. Serves canned API JSON or the',
    "canned artifact zip from FAKE_* env. Any unexpected route fails.\"\"\"",
    "import hashlib",
    "import io",
    "import json",
    "import os",
    "import sys",
    "import zipfile",
    "def fail(message):",
    "    sys.stderr.write(message + chr(10))",
    "    sys.exit(3)",
    "def respond(obj):",
    "    sys.stdout.write(json.dumps(obj))",
    "    return 0",
    "def build_zip():",
    "    receipt = {",
    '        \"schema\": 1,',
    '        \"repository\": os.environ[\"FAKE_REPO\"],',
    '        \"workflow\": \".github/workflows/deploy-production.yml\",',
    '        \"job\": \"deploy-production\",',
    '        \"sha\": os.environ[\"FAKE_SHA\"],',
    '        \"promoted_version_id\": os.environ[\"FAKE_VERSION_ID\"],',
    '        \"run_id\": os.environ[\"FAKE_RUN_ID\"],',
    '        \"run_attempt\": os.environ[\"FAKE_ATTEMPT\"],',
    "    }",
    '    phase = os.environ.get("FAKE_PHASE")',
    "    if phase:",
    '        receipt.update(workflow=".github/workflows/production-feature-arm.yml",',
    '            job="Apply the protected production phase",',
    '            phase="api-arm" if os.environ["FAKE_SCENARIO"] == "wrong-phase" else phase)',
    '        receipt.pop("promoted_version_id")',
    "    buf = io.BytesIO()",
    "    with zipfile.ZipFile(buf, \"w\") as archive:",
    "        # ZipInfo fixes the timestamp so listing and download use identical bytes.",
    "        archive.writestr(zipfile.ZipInfo(\"promotion.json\"), json.dumps(receipt),",
    "            compress_type=zipfile.ZIP_DEFLATED)",
    "    return buf.getvalue()",
    "def main(argv):",
    "    try:",
    '        route = argv[argv.index(\"GET\") + 1]',
    '        route = route.split("?", 1)[0]',
    "    except (ValueError, IndexError):",
    "        fail(\"unexpected gh argv\")",
    "    repo = os.environ.get(\"FAKE_REPO\", \"\")",
    '    prefix = \"repos/\" + repo + \"/actions/\"',
    "    if not repo or not route.startswith(prefix):",
    "        fail(\"unexpected route \" + route)",
    "    rest = route[len(prefix):]",
    "    scenario = os.environ.get(\"FAKE_SCENARIO\", \"ok\")",
    '    phase = os.environ.get("FAKE_PHASE")',
    '    filename = "production-feature-arm.yml" if phase else "deploy-production.yml"',
    '    workflow = ".github/workflows/" + filename',
    "    head_sha = os.environ.get(\"FAKE_HEAD_SHA\", \"\")",
    "    run_id = os.environ.get(\"FAKE_RUN_ID\", \"\")",
    "    attempt = os.environ.get(\"FAKE_ATTEMPT\", \"\")",
    "    sha = os.environ.get(\"FAKE_SHA\", \"\")",
    "    repo_id = int(os.environ.get(\"FAKE_REPO_ID\", \"0\") or \"0\")",
    '    if rest == "workflows/" + filename:',
    "        return respond({\"id\": 999001,",
    '            "path": workflow,',
    '            \"state\": \"active\"})',
    "    if rest == \"runs/\" + run_id + \"/attempts/\" + attempt:",
    "        event = \"push\" if scenario == \"wrong-event\" else \"workflow_dispatch\"",
    "        return respond({\"id\": int(run_id), \"run_attempt\": int(attempt),",
    "            \"workflow_id\": 999001,",
    '            "path": workflow,',
    "            \"repository\": {\"full_name\": repo, \"id\": repo_id},",
    "            \"head_repository\": {\"full_name\": repo, \"id\": repo_id},",
    '            \"head_branch\": \"main\", \"head_sha\": head_sha,',
    "            \"event\": event, \"status\": \"completed\"})",
    "    if rest == \"runs/\" + run_id + \"/attempts/\" + attempt + \"/jobs\":",
    "        steps = [",
    '            [\"Gradual promotion 5-50-100 with automatic rollback\", 10],',
    '            [\"Verify production serves the promoted build\", 20],',
    '            [\"Record successful production promotion\", 30],',
    '            [\"Upload production promotion proof\", 40],',
    "        ]",
    "        if scenario == \"bad-step-order\":",
    "            steps[1][1], steps[2][1] = steps[2][1], steps[1][1]",
    '        smoke_conclusion = "success"',
    '        if scenario.startswith("final-smoke-"):',
    '            smoke_conclusion = scenario.removeprefix("final-smoke-")',
    "        jobs = []",
    "        if scenario != \"missing-job\":",
    "            jobs = [{",
    '                \"name\": \"deploy-production\", \"id\": 777001,',
    "                \"run_id\": int(run_id), \"run_attempt\": int(attempt),",
    '                \"status\": \"completed\", \"conclusion\": \"success\",',
    "                \"steps\": [{\"name\": name, \"status\": \"completed\",",
    '                    \"conclusion\": smoke_conclusion if name == \"Verify production serves the promoted build\" else \"success\",',
    '                    \"number\": number}',
    "                    for name, number in steps],",
    "            }]",
    "        if phase:",
    '            readback = os.environ["FAKE_FEATURE_READBACK"]',
    '            jobs[0]["name"] = "Apply the protected production phase"',
    '            jobs[0]["steps"] = [',
    '                {"name": "Recheck protected authorization under the mutation lock",',
    '                 "number": 2, "status": "completed", "conclusion": "success"},',
    '                {"name": readback, "number": 12, "status": "completed",',
    '                 "conclusion": "skipped" if scenario == "skipped-readback" else "success"},',
    '            ]',
    '            if scenario != "missing-receipt-job":',
    '                jobs.append(dict(jobs[0], id=777002, name="Record the production feature release",',
    '                    steps=[{"name": name, "number": number, "status": "completed", "conclusion": "success"}',
    '                        for number, name in enumerate(["Record the verified production feature phase",',
    '                            "Upload production feature release proof"], start=2)]))',
    "        return respond({\"total_count\": len(jobs), \"jobs\": jobs})",
    "    if rest == \"runs/\" + run_id + \"/artifacts\":",
    "        if scenario == \"no-artifact\":",
    "            return respond({\"total_count\": 0, \"artifacts\": []})",
    "        data = build_zip()",
    '        producer_sha = sha if scenario == "wrong-artifact-producer-sha" else head_sha',
    '        prefix = "production-feature-" + phase if phase else "production-promotion"',
    "        return respond({\"total_count\": 1, \"artifacts\": [{",
    "            \"id\": 555001,",
    '            "name": prefix + "-" + sha + "-" + run_id + "-" + attempt,',
    "            \"expired\": False, \"size_in_bytes\": len(data),",
    '            \"expires_at\": \"2030-01-01T00:00:00Z\",',
    '            "digest": "sha256:" + ("0" * 64 if scenario == "wrong-digest" else hashlib.sha256(data).hexdigest()),',
    "            \"workflow_run\": {\"id\": int(run_id), \"repository_id\": repo_id,",
    "                \"head_repository_id\": repo_id,",
    '                \"head_branch\": \"main\", \"head_sha\": producer_sha},',
    "        }]})",
    "    if rest == \"artifacts/555001/zip\":",
    "        sys.stdout.buffer.write(build_zip())",
    "        return 0",
    "    fail(\"unexpected route \" + route)",
    "if __name__ == \"__main__\":",
    "    sys.exit(main(sys.argv[1:]))",
    "",
  ].join("\n");

  function withFakeGithub(scenario, fn, phase = "", readback = "") {
    const headSha = execSync("git rev-parse origin/main", { cwd: root, encoding: "utf8" }).trim();
    assert.match(headSha, /^[0-9a-f]{40}$/);
    assert.notEqual(headSha, SHA);
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "fake-gh-"));
    const saved = {};
    for (const name of ["PATH", "GITHUB_REPOSITORY", "GITHUB_REPOSITORY_ID",
      "PROMOTION_RUN_ID", "PROMOTION_RUN_ATTEMPT",
      "FAKE_REPO", "FAKE_REPO_ID", "FAKE_HEAD_SHA", "FAKE_RUN_ID",
      "FAKE_ATTEMPT", "FAKE_SHA", "FAKE_VERSION_ID", "FAKE_SCENARIO", "FAKE_PHASE", "FAKE_FEATURE_READBACK"]) {
      saved[name] = process.env[name];
    }
    try {
      const fake = path.join(dir, "gh");
      fs.writeFileSync(fake, FAKE_GH_PY);
      fs.chmodSync(fake, 0o755);
      Object.assign(process.env, {
        PATH: dir + path.delimiter + saved.PATH,
        GITHUB_REPOSITORY: REPO,
        GITHUB_REPOSITORY_ID: FAKE_REPO_ID,
        PROMOTION_RUN_ID: RUN_ID,
        PROMOTION_RUN_ATTEMPT: ATTEMPT,
        FAKE_REPO: REPO,
        FAKE_REPO_ID,
        FAKE_HEAD_SHA: headSha,
        FAKE_RUN_ID: RUN_ID,
        FAKE_ATTEMPT: ATTEMPT,
        FAKE_SHA: phase && scenario !== "wrong-head" ? headSha : SHA,
        FAKE_VERSION_ID: VERSION_ID,
        FAKE_SCENARIO: scenario,
        FAKE_PHASE: phase,
        FAKE_FEATURE_READBACK: readback,
      });
      const previous = process.cwd();
      process.chdir(root);
      try {
        return fn(process.env.FAKE_SHA);
      } finally {
        process.chdir(previous);
      }
    } finally {
      for (const [name, value] of Object.entries(saved)) {
        if (value === undefined) delete process.env[name];
        else process.env[name] = value;
      }
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  it("proves a receipt with matching artifact producer metadata", () => {
    const proved = withFakeGithub("ok", () => verifyPromotion({ repo: REPO, sha: SHA }));
    assert.equal(proved.receipt.sha, SHA);
    assert.equal(proved.receipt.run_id, RUN_ID);
    assert.equal(proved.receipt.run_attempt, ATTEMPT);
    assert.equal(proved.receipt.promoted_version_id, VERSION_ID);
    assert.equal(proved.artifact.name, artifactName(SHA, RUN_ID, ATTEMPT));
    assert.equal(proved.artifact.id, 555001);
    assert.match(proved.artifact.digest, /^sha256:[0-9a-f]{64}$/);
  });

  it("refuses artifact metadata that substitutes the deployed SHA for the producer head", () => {
    assert.throws(
      () => withFakeGithub("wrong-artifact-producer-sha", () => verifyPromotion({ repo: REPO, sha: SHA })),
      { message: "production promotion proof refused: expired, oversized or mismatched artifact producer metadata" },
    );
  });

  it("refuses when no attempt-bound artifact exists", () => {
    assert.throws(
      () => withFakeGithub("no-artifact", () => verifyPromotion({ repo: REPO, sha: SHA })),
      /production promotion proof refused/,
    );
  });

  it("refuses out-of-order proof steps", () => {
    assert.throws(
      () => withFakeGithub("bad-step-order", () => verifyPromotion({ repo: REPO, sha: SHA })),
      /must succeed in order/,
    );
  });

  for (const conclusion of ["failure", "skipped", "cancelled"]) {
    it(`refuses ${conclusion} final smoke despite a green deploy job and valid receipt`, () => {
      assert.throws(
        () => withFakeGithub(`final-smoke-${conclusion}`, () => verifyPromotion({ repo: REPO, sha: SHA })),
        /actual promotion, identity-aware smoke and receipt steps must succeed in order/,
      );
    });
  }

  it("refuses a run that was not a manual dispatch", () => {
    assert.throws(
      () => withFakeGithub("wrong-event", () => verifyPromotion({ repo: REPO, sha: SHA })),
      /wrong repository, workflow, main producer, run or attempt/,
    );
  });

  it("refuses when the deploy job is missing", () => {
    assert.throws(
      () => withFakeGithub("missing-job", () => verifyPromotion({ repo: REPO, sha: SHA })),
      /missing or ambiguous deploy-production job/,
    );
  });

  const featureReadbacks = [
    ["app-migrate", "Apply the authorized app database change inside the reviewed backup window"],
    ["api-arm", "Deploy the API arm state, read it back and smoke the apex"],
    ["api-disarm", "Deploy the API arm state, read it back and smoke the apex"],
    ["stream-arm", "Deploy the Stream playback state and read it back"],
    ["stream-disarm", "Deploy the Stream playback state and read it back"],
    ["mb-deploy", "Deploy the private MusicBrainz Worker and verify its version"],
    ["mb-disarm", "Deploy the private MusicBrainz Worker and verify its version"],
  ];

  it("uses the production workflow's actual readback and receipt step names", () => {
    const workflow = fs.readFileSync(path.join(root, ".github/workflows/production-feature-arm.yml"), "utf8");
    const production = workflow.split("\n  production:\n")[1].split("\n  release-receipt:\n")[0];
    const receipt = workflow.split("\n  release-receipt:\n")[1].split("\n  release:\n")[0];
    for (const name of new Set([
      "Recheck protected authorization under the mutation lock",
      ...featureReadbacks.map(([, readback]) => readback),
    ])) {
      assert.ok(production.includes("      - name: " + name + "\n"), "Missing production step " + name);
    }
    for (const name of ["Record the verified production feature phase", "Upload production feature release proof"]) {
      assert.ok(receipt.includes("      - name: " + name + "\n"), "Missing receipt step " + name);
    }
  });

  function featureProof(scenario, [phase, readback]) {
    return withFakeGithub(scenario, (sha) => verifyFeature({
      repo: REPO, sha, phase, runId: RUN_ID, attempt: ATTEMPT,
    }), phase, readback);
  }

  for (const [phase, readback] of featureReadbacks) {
    it("plans the exact SHA proven by a successful " + phase, () => {
      const evidence = featureProof("ok", [phase, readback]);
      const { sha } = evidence.receipt;
      const { input } = buildRequest({ ...evidence, sha, sections: [] });
      assert.equal(evidence.receipt.phase, phase);
      assert.equal(input.sha, sha);
      assert.equal(input.operation, "production-" + RUN_ID + "-" + ATTEMPT);
      assert.equal(input.evidence.workflow, ".github/workflows/production-feature-arm.yml");
      assert.deepEqual(input.evidence.jobs, ["Apply the protected production phase", "Record the production feature release"]);
    });
  }

  for (const [scenario, refusal] of [
    ["wrong-head", /SHA differs/],
    ["wrong-event", /wrong repository, workflow, main producer, run or attempt/],
    ["skipped-readback", /must succeed in order/],
    ["missing-receipt-job", /missing or ambiguous Record the production feature release job/],
    ["no-artifact", /missing or ambiguous attempt-bound artifact/],
    ["wrong-phase", /receipt does not bind/],
    ["wrong-digest", /receipt archive digest differs/],
  ]) {
    it("refuses feature publication for " + scenario, () => {
      assert.throws(() => featureProof(scenario, featureReadbacks[2]), refusal);
    });
  }
});
