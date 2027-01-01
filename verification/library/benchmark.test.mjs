import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import {
	acquireCheckoutLock,
	acquireEvidenceDirLock,
	buildPlaywrightInvocation,
	buildRunSchedule,
	evaluateComparison,
	expectedBuildShaFor,
	isPlaywrightRunOk,
	median,
	parseArgs,
	parsePlaywrightJson,
	EXPECTED_SUITES,
	summarizeSide,
	verifyExistingBuild,
	waitForServer
} from './benchmark.mjs';
import { buildBaselinePlaywrightConfig, buildPilotPlaywrightConfig } from './playwright-configs.mjs';

const pilotTestCount = EXPECTED_SUITES['pilot-d'].titles.length;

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
			{ file: '', title: 'first', status: 'passed', durationMs: 250 },
			{ file: '', title: 'second', status: 'failed', durationMs: 300, error: 'boom' }
		]
	});
	assert.equal(parsePlaywrightJson('not json'), null);
});

for (const [side, { file, titles }] of Object.entries(EXPECTED_SUITES)) {
	const specs = titles.map((title) => ({ file, title, tests: [{ results: [{ status: 'passed' }] }] }));
	const report = (cases = specs, overrides = {}) => parsePlaywrightJson(JSON.stringify({
		stats: { expected: titles.length, unexpected: 0, flaky: 0, skipped: 0, ...overrides },
		suites: [{ specs: cases }]
	}));
	const lastCase = specs.at(-1);

	test(`${side} qualifies only the expected unique passing cases, regardless of order`, () => {
		const otherCases = specs.slice(0, -1);
		assert.equal(isPlaywrightRunOk(side, 0, report([...specs].reverse()), null), true);
		assert.equal(isPlaywrightRunOk(side, 0, report([...otherCases, { ...lastCase, title: 'unrelated case' }]), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, report([...otherCases, otherCases[0]]), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, report(otherCases), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, report([...otherCases, { ...lastCase, file: 'other.spec.ts' }]), null), false);
	});

	test(`${side} rejects interrupted, skipped, flaky, or retried runs`, () => {
		const withResults = (...statuses) => report([
			...specs.slice(0, -1),
			{ ...lastCase, tests: [{ results: statuses.map((status) => ({ status })) }] }
		]);
		assert.equal(isPlaywrightRunOk(side, 1, report(), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, withResults('interrupted'), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, withResults('skipped'), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, report(specs, { skipped: 1 }), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, report(specs, { flaky: 1 }), null), false);
		assert.equal(isPlaywrightRunOk(side, 0, withResults('failed', 'passed'), null), false);
	});

	test(`${side} checks journey evidence when supplied`, () => {
		const clean = report();
		assert.equal(isPlaywrightRunOk(side, 0, clean, { liveOk: true }), true);
		assert.equal(isPlaywrightRunOk(side, 0, clean, { liveOk: true, crossTabOk: true }), true);
		assert.equal(isPlaywrightRunOk(side, 0, clean, { liveOk: true, crossTabOk: false }), false);
	});
}

test('evaluateComparison rejects setup failure, post-setup errors, incomplete pairs, retries, and budget overruns', () => {
	const okRun = (wallMs) => ({ ok: true, wallMs, retries: 0, flaky: 0, expected: pilotTestCount });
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
		testsExecutedTotal: 5 * pilotTestCount,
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
			[...withinBudget.slice(0, 4), { ok: true, wallMs: 2100, retries: 1, flaky: 1, expected: pilotTestCount }],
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

test('acquireCheckoutLock enforces one benchmark per checkout across separate TMPDIRs and recovers on crash or malformed files', async () => {
	const dir = mkdtempSync(join(tmpdir(), 'nntune-checkout-lock-test-'));
	const checkout = join(dir, 'repo');
	const tmpA = join(dir, 'tmp-a');
	const tmpB = join(dir, 'tmp-b');
	mkdirSync(checkout, { recursive: true });
	mkdirSync(tmpA, { recursive: true });
	mkdirSync(tmpB, { recursive: true });
	assert.equal(spawnSync('git', ['init', '-q'], { cwd: checkout }).status, 0);
	try {
		const first = await acquireCheckoutLock(checkout);
		try {
			assert.equal(first.lockPath, join(realpathSync(checkout), '.git/nntune-library-benchmark-checkout.lock'));
			assert.equal(spawnSync('git', ['status', '--porcelain'], { cwd: checkout, encoding: 'utf8' }).stdout.trim(), '');
			await assert.rejects(
				() => acquireCheckoutLock(checkout),
				/Another library benchmark is already running for this checkout/
			);
		} finally {
			await first.release();
		}

		// Empty or malformed bytes left in the lock file never block a new run.
		writeFileSync(first.lockPath, '{broken json', 'utf8');
		const recoveredMalformed = await acquireCheckoutLock(checkout);
		await recoveredMalformed.release();

		// A separate process with a different TMPDIR still contends on the same checkout lock, and SIGKILL releases it.
		const benchmarkModuleUrl = new URL('./benchmark.mjs', import.meta.url).href;
		const holder = spawn(
			process.execPath,
			[
				'--input-type=module',
				'-e',
				`import { acquireCheckoutLock } from ${JSON.stringify(benchmarkModuleUrl)};
				await acquireCheckoutLock(${JSON.stringify(checkout)});
				process.stdout.write('HELD\\n');
				setInterval(() => {}, 60_000);`
			],
			{ stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, TMPDIR: tmpA } }
		);
		await new Promise((resolveReady, rejectReady) => {
			let out = '';
			holder.stdout.on('data', (chunk) => {
				out += String(chunk);
				if (out.includes('HELD\n')) resolveReady();
			});
			holder.once('exit', (code) => rejectReady(new Error(`holder exited early (${code})`)));
		});

		const challenger = spawnSync(
			process.execPath,
			[
				'--input-type=module',
				'-e',
				`import { acquireCheckoutLock } from ${JSON.stringify(benchmarkModuleUrl)};
				const lock = await acquireCheckoutLock(${JSON.stringify(checkout)});
				await lock.release();`
			],
			{ encoding: 'utf8', env: { ...process.env, TMPDIR: tmpB } }
		);
		assert.notEqual(challenger.status, 0);
		assert.match(challenger.stderr, /Another library benchmark is already running for this checkout/);

		holder.kill('SIGKILL');
		await new Promise((resolveExit) => holder.once('exit', () => resolveExit()));

		let afterKill = null;
		for (let attempt = 0; attempt < 20; attempt++) {
			try {
				afterKill = await acquireCheckoutLock(checkout);
				break;
			} catch {
				await new Promise((delay) => setTimeout(delay, 25));
			}
		}
		assert.ok(afterKill, 'lock should release immediately after holder is SIGKILLed');
		await afterKill.release();
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test('acquireEvidenceDirLock blocks concurrent sibling checkouts sharing an evidence directory across separate TMPDIRs and symlinks', async () => {
	const dir = mkdtempSync(join(tmpdir(), 'nntune-evidence-lock-test-'));
	const checkoutA = join(dir, 'checkout-a');
	const checkoutB = join(dir, 'checkout-b');
	const sharedEvidence = join(dir, 'trial-evidence');
	const symlinkEvidence = join(dir, 'trial-evidence-link');
	const separateEvidence = join(dir, 'trial-evidence-other');
	const tmpA = join(dir, 'tmp-a');
	const tmpB = join(dir, 'tmp-b');
	mkdirSync(checkoutA, { recursive: true });
	mkdirSync(checkoutB, { recursive: true });
	mkdirSync(sharedEvidence, { recursive: true });
	mkdirSync(tmpA, { recursive: true });
	mkdirSync(tmpB, { recursive: true });
	symlinkSync(sharedEvidence, symlinkEvidence);
	const benchmarkModuleUrl = new URL('./benchmark.mjs', import.meta.url).href;
	let holder = null;
	try {
		const lockCheckoutA = await acquireCheckoutLock(checkoutA);
		const lockCheckoutB = await acquireCheckoutLock(checkoutB);
		try {
			holder = spawn(
				process.execPath,
				[
					'--input-type=module',
					'-e',
					`import { acquireEvidenceDirLock } from ${JSON.stringify(benchmarkModuleUrl)};
					const lock = await acquireEvidenceDirLock(${JSON.stringify(sharedEvidence)});
					process.stdout.write('HELD:' + lock.lockPath + '\\n');
					setInterval(() => {}, 60_000);`
				],
				{ stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, TMPDIR: tmpA } }
			);
			const heldLockPath = await new Promise((resolveReady, rejectReady) => {
				let out = '';
				holder.stdout.on('data', (chunk) => {
					out += String(chunk);
					const match = /HELD:([^\n]+)\n/.exec(out);
					if (match) resolveReady(match[1]);
				});
				holder.once('exit', (code) => rejectReady(new Error(`holder exited early (${code})`)));
			});
			assert.equal(heldLockPath, join(realpathSync(sharedEvidence), '.nntune-library-benchmark.lock'));

			for (const candidate of [sharedEvidence, symlinkEvidence]) {
				const challenger = spawnSync(
					process.execPath,
					[
						'--input-type=module',
						'-e',
						`import { acquireEvidenceDirLock } from ${JSON.stringify(benchmarkModuleUrl)};
						const lock = await acquireEvidenceDirLock(${JSON.stringify(candidate)});
						await lock.release();`
					],
					{ encoding: 'utf8', env: { ...process.env, TMPDIR: tmpB } }
				);
				assert.notEqual(challenger.status, 0);
				assert.match(challenger.stderr, /Evidence directory .* is already locked by another benchmark/);
			}

			const separate = spawnSync(
				process.execPath,
				[
					'--input-type=module',
					'-e',
					`import { acquireEvidenceDirLock } from ${JSON.stringify(benchmarkModuleUrl)};
					const lock = await acquireEvidenceDirLock(${JSON.stringify(separateEvidence)});
					await lock.release();`
				],
				{ encoding: 'utf8', env: { ...process.env, TMPDIR: tmpB } }
			);
			assert.equal(separate.status, 0, separate.stderr);
		} finally {
			if (holder && holder.exitCode === null) {
				holder.kill('SIGKILL');
				await new Promise((resolveExit) => holder.once('exit', () => resolveExit()));
			}
			await lockCheckoutB.release();
			await lockCheckoutA.release();
		}

		// Once released, a second checkout with a different TMPDIR can acquire the same evidence directory.
		let afterRelease = null;
		for (let attempt = 0; attempt < 20; attempt++) {
			try {
				afterRelease = await acquireEvidenceDirLock(sharedEvidence);
				break;
			} catch {
				await new Promise((delay) => setTimeout(delay, 25));
			}
		}
		assert.ok(afterRelease, 'evidence lock should release after holder exits');
		await afterRelease.release();
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test('verifyExistingBuild rejects missing, stale, unknown, and dirty-tree artifacts for --skip-build', () => {
	const dir = mkdtempSync(join(tmpdir(), 'nntune-build-verify-test-'));
	const headSha = 'a'.repeat(40);
	const staleSha = 'b'.repeat(40);
	try {
		assert.throws(() => verifyExistingBuild({ headSha, webDir: dir }), /Missing or unreadable/);

		const manifestDir = join(dir, '.svelte-kit/cloudflare-tmp');
		mkdirSync(manifestDir, { recursive: true });
		const manifestPath = join(manifestDir, 'document-shells.json');

		writeFileSync(manifestPath, JSON.stringify({ sha: 'unknown', shells: {} }), 'utf8');
		assert.throws(() => verifyExistingBuild({ headSha, webDir: dir }), /does not match HEAD/);

		writeFileSync(manifestPath, JSON.stringify({ sha: staleSha, shells: {} }), 'utf8');
		assert.throws(() => verifyExistingBuild({ headSha, webDir: dir }), /does not match HEAD/);

		writeFileSync(manifestPath, JSON.stringify({ sha: headSha, shells: {} }), 'utf8');
		assert.throws(
			() => verifyExistingBuild({ headSha, webDir: dir, webDirtyFingerprint: ' M apps/web/src/app.css' }),
			/uncommitted changes/
		);
		assert.equal(verifyExistingBuild({ headSha, webDir: dir, webDirtyFingerprint: '' }), headSha);

		const dirtySha = expectedBuildShaFor(headSha, ' M apps/web/src/routes/library/liked/+page.svelte');
		assert.match(dirtySha, /^[0-9a-f]{40}$/);
		assert.notEqual(dirtySha, headSha);
		writeFileSync(manifestPath, JSON.stringify({ sha: dirtySha, shells: {} }), 'utf8');
		assert.throws(() => verifyExistingBuild({ headSha, webDir: dir, webDirtyFingerprint: '' }), /does not match HEAD/);
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
});

test('waitForServer rejects rogue servers, mismatched build SHAs, and non-200 /login responses', async () => {
	const expectedBuildSha = 'c'.repeat(40);
	const probeId = '0123456789abcdef';
	const alive = () => ({ exitCode: null, signalCode: null });

	// Rogue server responds 200 to /login and /api/build, but owned preview stdout never logged the probe.
	await assert.rejects(
		() =>
			waitForServer('http://localhost:4173', alive(), {
				expectedBuildSha,
				getStdout: () => '',
				timeoutMs: 120,
				pollMs: 20,
				makeProbeId: () => probeId,
				fetchImpl: async (url) =>
					String(url).endsWith('/login')
						? new Response('ok', { status: 200, headers: { 'x-request-id': probeId } })
						: Response.json({ sha: expectedBuildSha }, { status: 200 })
			}),
		/owned preview request log/
	);

	// Owned preview prints the probe, but /api/build reports a stale SHA.
	await assert.rejects(
		() =>
			waitForServer('http://localhost:4173', alive(), {
				expectedBuildSha,
				getStdout: () => `request_id: '${probeId}', build_sha: '${expectedBuildSha}'`,
				timeoutMs: 120,
				pollMs: 20,
				makeProbeId: () => probeId,
				fetchImpl: async (url) =>
					String(url).endsWith('/login')
						? new Response('ok', { status: 200, headers: { 'x-request-id': probeId } })
						: Response.json({ sha: 'd'.repeat(40) }, { status: 200 })
			}),
		/sha=dddd/
	);

	// Non-200 /login is rejected even if below 500.
	await assert.rejects(
		() =>
			waitForServer('http://localhost:4173', alive(), {
				expectedBuildSha,
				getStdout: () => `request_id: '${probeId}', build_sha: '${expectedBuildSha}'`,
				timeoutMs: 120,
				pollMs: 20,
				makeProbeId: () => probeId,
				fetchImpl: async () => new Response('not found', { status: 404, headers: { 'x-request-id': probeId } })
			}),
		/\/login returned HTTP 404/
	);

	// Owned preview emitting the matching probe ID and expected build SHA passes.
	await waitForServer('http://localhost:4173', alive(), {
		expectedBuildSha,
		getStdout: () => `fields: { request_id: '${probeId}', build_sha: '${expectedBuildSha}' }`,
		timeoutMs: 200,
		pollMs: 20,
		makeProbeId: () => probeId,
		fetchImpl: async (url) =>
			String(url).endsWith('/login')
				? new Response('ok', { status: 200, headers: { 'x-request-id': probeId } })
				: Response.json({ sha: expectedBuildSha }, { status: 200 })
	});
});

test('relative evidence paths stay anchored to the caller when pnpm changes directories', () => {
	const { evidenceDir } = parseArgs(['--evidence-dir', '../trial-evidence']);
	const report = join(evidenceDir, 'pilot-d-run-1.json');
	const { env } = buildPlaywrightInvocation('pilot-d', 'http://localhost:4173', report);
	assert.equal(report, resolve('../trial-evidence/pilot-d-run-1.json'));
	assert.equal(resolve('apps/web', env.NNTUNE_VERIFY_EVIDENCE_OUT), report);
});
