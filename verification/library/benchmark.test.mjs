import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import {
	acquirePortLock,
	buildPlaywrightInvocation,
	buildRunSchedule,
	evaluateComparison,
	isPlaywrightRunOk,
	median,
	parseArgs,
	parsePlaywrightJson,
	PILOT_MIN_EXPECTED_TESTS,
	summarizeSide
} from './benchmark.mjs';
import { buildBaselinePlaywrightConfig, buildPilotPlaywrightConfig } from './playwright-configs.mjs';

test('median handles odd, even, and empty lists', () => {
	assert.equal(median([]), null);
	assert.equal(median([30, 10, 20]), 20);
	assert.equal(median([40, 10, 20, 30]), 25);
});

test('buildRunSchedule alternates which side runs first across pairs', () => {
	const schedule = buildRunSchedule(5);
	assert.equal(schedule.length, 10);
	assert.deepEqual(
		schedule.map(({ pairIndex, pairOrder, side }) => `${pairIndex}:${pairOrder}:${side}`),
		[
			'1:baseline-first:baseline',
			'1:baseline-first:pilot-d',
			'2:pilot-d-first:pilot-d',
			'2:pilot-d-first:baseline',
			'3:baseline-first:baseline',
			'3:baseline-first:pilot-d',
			'4:pilot-d-first:pilot-d',
			'4:pilot-d-first:baseline',
			'5:baseline-first:baseline',
			'5:baseline-first:pilot-d'
		]
	);
});

test('parsePlaywrightJson extracts pass, fail, skip, flaky, retry, and error details', () => {
	const json = JSON.stringify({
		stats: { expected: 5, unexpected: 0, flaky: 1, skipped: 0, duration: 1234.5 },
		suites: [
			{
				specs: [
					{ title: 'first', tests: [{ results: [{ status: 'failed', duration: 100 }, { status: 'passed', duration: 250 }] }] },
					{ title: 'second', tests: [{ results: [{ status: 'failed', duration: 300, error: { message: 'boom' } }] }] }
				]
			}
		]
	});
	assert.deepEqual(parsePlaywrightJson(`banner\n${json}\ntrailer`), {
		expected: 5,
		unexpected: 0,
		flaky: 1,
		skipped: 0,
		retries: 1,
		durationMs: 1234.5,
		tests: [
			{ title: 'first', status: 'passed', durationMs: 250 },
			{ title: 'second', status: 'failed', durationMs: 300, error: 'boom' }
		]
	});
	assert.equal(parsePlaywrightJson('not json'), null);
});

test('isPlaywrightRunOk rejects flaky or retried runs and accepts clean runs', () => {
	const clean = { expected: PILOT_MIN_EXPECTED_TESTS, unexpected: 0, flaky: 0, skipped: 0, retries: 0 };
	assert.equal(isPlaywrightRunOk('pilot-d', 0, clean, { liveOk: true }), true);
	assert.equal(isPlaywrightRunOk('pilot-d', 0, { ...clean, flaky: 1 }, { liveOk: true }), false);
	assert.equal(isPlaywrightRunOk('pilot-d', 0, { ...clean, retries: 1 }, { liveOk: true }), false);
	assert.equal(isPlaywrightRunOk('pilot-d', 0, { ...clean, expected: PILOT_MIN_EXPECTED_TESTS - 1 }, { liveOk: true }), false);
	assert.equal(isPlaywrightRunOk('baseline', 0, { expected: 19, unexpected: 0, flaky: 0, skipped: 0, retries: 0 }, null), true);
	assert.equal(isPlaywrightRunOk('baseline', 0, { expected: 19, unexpected: 0, flaky: 1, skipped: 0, retries: 1 }, null), false);
});

test('evaluateComparison rejects setup failure, post-setup errors, incomplete pairs, retries, and budget overruns', () => {
	const okRun = (wallMs) => ({ ok: true, wallMs, retries: 0, flaky: 0, expected: PILOT_MIN_EXPECTED_TESTS });
	const baseline = [1000, 1100, 1050, 1200, 1150].map(okRun);
	const withinBudget = [2000, 2100, 2050, 2200, 2150].map(okRun);
	const pass = evaluateComparison({ ok: true }, baseline, withinBudget, { expectedRuns: 5, budgetMs: 300_000 });
	assert.equal(pass.verdict, 'pass');
	assert.equal(pass.extraMedianMs, 1000);
	assert.deepEqual(summarizeSide(baseline), {
		count: 5,
		passed: 5,
		failed: 0,
		retries: 0,
		flaky: 0,
		testsExecutedTotal: 5 * PILOT_MIN_EXPECTED_TESTS,
		medianMs: 1100,
		minMs: 1000,
		maxMs: 1200,
		rangeMs: 200
	});

	assert.equal(
		evaluateComparison({ ok: false, error: 'build broke' }, baseline, withinBudget, { expectedRuns: 5 }).verdict,
		'setup-failed'
	);
	assert.equal(
		evaluateComparison({ ok: true }, baseline.slice(0, 2), withinBudget.slice(0, 2), { expectedRuns: 5 }).verdict,
		'failed'
	);
	assert.equal(
		evaluateComparison({ ok: true }, baseline, withinBudget, { expectedRuns: 5, runError: 'pair 3 threw' }).verdict,
		'failed'
	);
	assert.equal(
		evaluateComparison(
			{ ok: true },
			baseline,
			[...withinBudget.slice(0, 4), { ok: true, wallMs: 2100, retries: 1, flaky: 1, expected: PILOT_MIN_EXPECTED_TESTS }],
			{ expectedRuns: 5 }
		).verdict,
		'failed'
	);
	assert.equal(
		evaluateComparison({ ok: true }, [1000].map(okRun), [302_000].map(okRun), { expectedRuns: 1, budgetMs: 300_000 }).verdict,
		'budget-exceeded'
	);
});

test('playwright configs disable stale server reuse and route both benchmark sides to the same custom port', () => {
	const standalonePilot = buildPilotPlaywrightConfig({});
	assert.equal(standalonePilot.webServer?.reuseExistingServer, false);
	assert.equal(standalonePilot.use.baseURL, 'http://localhost:4173');

	const customURL = 'http://localhost:4999';
	const customPilot = buildPilotPlaywrightConfig({ NNTUNE_VERIFY_BASE_URL: customURL });
	assert.equal(customPilot.webServer, undefined);
	assert.equal(customPilot.use.baseURL, customURL);

	assert.throws(() => buildBaselinePlaywrightConfig({}), /NNTUNE_VERIFY_BASE_URL/);
	const customBaseline = buildBaselinePlaywrightConfig({ NNTUNE_VERIFY_BASE_URL: customURL });
	assert.equal(customBaseline.webServer, undefined);
	assert.equal(customBaseline.use.baseURL, customURL);

	const baselineCall = buildPlaywrightInvocation('baseline', customURL, undefined);
	const pilotCall = buildPlaywrightInvocation('pilot-d', customURL, '/tmp/e.json');
	assert.equal(baselineCall.env['NNTUNE_VERIFY_BASE_URL'], customURL);
	assert.equal(pilotCall.env['NNTUNE_VERIFY_BASE_URL'], customURL);
	assert.ok(baselineCall.args.some((arg) => arg.endsWith('baseline.playwright.config.ts')));
	assert.ok(pilotCall.args.some((arg) => arg.endsWith('playwright.config.ts')));
});

test('acquirePortLock blocks concurrent benchmarks on the same port and recovers stale dead-PID locks', () => {
	const dir = mkdtempSync(join(tmpdir(), 'nntune-port-lock-test-'));
	try {
		const first = acquirePortLock(4321, dir, () => true);
		assert.throws(() => acquirePortLock(4321, dir, () => true), /already locked by benchmark pid/);
		first.release();

		const second = acquirePortLock(4321, dir, () => true);
		second.release();

		const stalePath = join(dir, 'nntune-library-benchmark-port-4321.lock');
		writeFileSync(stalePath, JSON.stringify({ pid: 999_999, port: 4321, token: 'stale' }), 'utf8');
		const recovered = acquirePortLock(4321, dir, () => false);
		recovered.release();
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test('relative evidence paths stay anchored to the caller when pnpm changes directories', () => {
	const { evidenceDir } = parseArgs(['--evidence-dir', '../trial-evidence']);
	const report = join(evidenceDir, 'pilot-d-run-1.json');
	const { env } = buildPlaywrightInvocation('pilot-d', 'http://localhost:4173', report);
	assert.equal(report, resolve('../trial-evidence/pilot-d-run-1.json'));
	assert.equal(resolve('apps/web', env.NNTUNE_VERIFY_EVIDENCE_OUT), report);
});
