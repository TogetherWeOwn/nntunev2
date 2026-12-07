import { strict as assert } from "node:assert";
import { test } from "node:test";
import { evaluateObservations } from "./observations.mjs";

function fixture() {
  const response = (status, error) => ({ kind: "response", status, text: JSON.stringify({ error }) });
  return {
    pins: { miniflare: "5", workerd: "1" },
    versions: { miniflare: "5", workerd: "1" },
    controls: { bodyError: response(400, "invalid_request"), get: response(404, "not_found") },
    transition: {
      hasStartActiveSpan: true, hasGetActiveSpan: true,
      ctxA: "a", ctxA2: "a", ctxB: "b", pullCount: 1, readCallsAtBarrier: 1,
      aSettledAtBarrier: false, unhandled: [],
      a: response(400, "invalid_request"), b: response(404, "not_found"),
      log: [
        { seq: 1, event: "A.body-errored" },
        { seq: 2, event: "B.invoke" },
        { seq: 3, event: "microtask.queued", origin: "handler-b", ctx: "b" },
        { seq: 4, event: "microtask.run", queuedSeq: 3, ranCtx: "b" },
        { seq: 5, event: "A.settled" },
      ],
    },
  };
}

function fails(input, name) {
  const result = evaluateObservations(input);
  assert.equal(result.ok, false);
  assert.equal(result.checks.find((check) => check.name === name)?.ok, false);
}

test("fails closed on missing or mismatched runtime pins and controls", () => {
  const value = fixture();
  value.versions.workerd = "other";
  fails(value, "workerd version");
  delete value.pins.miniflare;
  fails(value, "miniflare version");
  value.controls.bodyError.text = '{"unrelated":"invalid_request"}';
  fails(value, "body-error control");
  value.controls.get.text = "not JSON";
  fails(value, "GET control");
});

test("missing transition, rejected handlers and unhandled errors never pass", () => {
  const value = fixture();
  value.transition.a = { kind: "rejection", message: "withActiveSpan missing" };
  fails(value, "transition outcomes");
  value.transition.unhandled.push("failure");
  fails(value, "no unhandled rejections");
  delete value.transition;
  fails(value, "native tracing available");
});
