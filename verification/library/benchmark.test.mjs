import assert from 'node:assert/strict';
import test from 'node:test';
import { evaluateComparison, median, parsePlaywrightJson, summarizeSide } from './benchmark.mjs';

test('median handles odd, even, and empty lists', () => {
	assert.equal(median([]), null);
	assert.equal(median([30, 10, 20]), 20);
	assert.equal(median([40, 10, 20, 30]), 25);
});

test('parsePlaywrightJson extracts pass, fail, skip, and retry counts', () => {
	const json = JSON.stringify({
		stats: { expected: 4, unexpected: 0, flaky: 1, skipped: 0, duration: 1234.5 },
		suites: [
			{
				specs: [
					{ title: 'first', tests: [{ results: [{ status: 'failed', duration: 100 }, { status: 'passed', duration: 250 }] }] },
					{ title: 'second', tests: [{ results: [{ status: 'passed', duration: 300 }] }] }
				]
			}
		]
	});
	assert.deepEqual(parsePlaywrightJson(`banner\n${json}\ntrailer`), {
		expected: 4,
		unexpected: 0,
		flaky: 1,
		skipped: 0,
		retries: 1,
		durationMs: 1234.5,
		tests: [
			{ title: 'first', status: 'passed', durationMs: 250 },
			{ title: 'second', status: 'passed', durationMs: 300 }
		]
	});
	assert.equal(parsePlaywrightJson('not json'), null);
});

test('evaluateComparison enforces setup success, zero failures, and five-minute median budget', () => {
	const okRun = (wallMs) => ({ ok: true, wallMs, retries: 0, expected: 4 });
	const baseline = [1000, 1100, 1050, 1200, 1150].map(okRun);
	const withinBudget = [2000, 2100, 2050, 2200, 2150].map(okRun);
	const pass = evaluateComparison({ ok: true }, baseline, withinBudget, 300_000);
	assert.equal(pass.verdict, 'pass');
	assert.equal(pass.extraMedianMs, 1000);
	assert.deepEqual(summarizeSide(baseline), {
		count: 5,
		passed: 5,
		failed: 0,
		retries: 0,
		testsExecutedTotal: 20,
		medianMs: 1100,
		minMs: 1000,
		maxMs: 1200,
		rangeMs: 200
	});

	const setupFail = evaluateComparison({ ok: false }, baseline, withinBudget);
	assert.equal(setupFail.verdict, 'setup-failed');

	const withFailure = evaluateComparison(
		{ ok: true },
		baseline,
		[...withinBudget.slice(0, 4), { ok: false, wallMs: 500, retries: 0, expected: 0 }]
	);
	assert.equal(withFailure.verdict, 'failed');

	const overBudget = evaluateComparison({ ok: true }, baseline, [302_000].map(okRun), 300_000);
	assert.equal(overBudget.verdict, 'budget-exceeded');
});
