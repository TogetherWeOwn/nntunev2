#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, loadavg } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';

const LIBRARY_DIR = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(LIBRARY_DIR, '../..');
const WEB_DIR = join(REPO_ROOT, 'apps/web');
const DEFAULT_PORT = 4173;
const EXTRA_MEDIAN_BUDGET_MS = 5 * 60 * 1000;

export function median(values) {
	if (values.length === 0) return null;
	const sorted = [...values].sort((left, right) => left - right);
	const middle = Math.floor(sorted.length / 2);
	return sorted.length % 2 === 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

export function parsePlaywrightJson(stdout) {
	const start = stdout.indexOf('{');
	const end = stdout.lastIndexOf('}');
	if (start === -1 || end <= start) return null;
	try {
		const parsed = JSON.parse(stdout.slice(start, end + 1));
		const stats = parsed?.stats;
		if (!stats || typeof stats !== 'object') return null;
		const expected = Number(stats.expected ?? 0);
		const unexpected = Number(stats.unexpected ?? 0);
		const flaky = Number(stats.flaky ?? 0);
		const skipped = Number(stats.skipped ?? 0);
		const durationMs = Number(stats.duration ?? 0);
		let retries = 0;
		const tests = [];
		const walkSuite = (suite) => {
			for (const spec of suite?.specs ?? []) {
				for (const entry of spec?.tests ?? []) {
					const results = Array.isArray(entry?.results) ? entry.results : [];
					if (results.length > 1) retries += results.length - 1;
					const last = results.at(-1);
					const errorMessage = typeof last?.error?.message === 'string' ? last.error.message.slice(0, 300) : undefined;
					tests.push({
						title: String(spec?.title ?? ''),
						status: String(last?.status ?? 'unknown'),
						durationMs: Math.round(Number(last?.duration ?? 0)),
						...(errorMessage ? { error: errorMessage } : {})
					});
				}
			}
			for (const child of suite?.suites ?? []) walkSuite(child);
		};
		for (const suite of parsed?.suites ?? []) walkSuite(suite);
		return { expected, unexpected, flaky, skipped, retries, durationMs, tests };
	} catch {
		return null;
	}
}

export function summarizeSide(runs) {
	const passedRuns = runs.filter((run) => run.ok);
	const durations = passedRuns.map((run) => run.wallMs);
	const minMs = durations.length ? Math.min(...durations) : null;
	const maxMs = durations.length ? Math.max(...durations) : null;
	return {
		count: runs.length,
		passed: passedRuns.length,
		failed: runs.length - passedRuns.length,
		retries: runs.reduce((total, run) => total + run.retries, 0),
		testsExecutedTotal: runs.reduce((total, run) => total + run.expected, 0),
		medianMs: median(durations),
		minMs,
		maxMs,
		rangeMs: minMs !== null && maxMs !== null ? maxMs - minMs : null
	};
}

export function evaluateComparison(setup, baselineRuns, pilotRuns, budgetMs = EXTRA_MEDIAN_BUDGET_MS) {
	const baseline = summarizeSide(baselineRuns);
	const pilotD = summarizeSide(pilotRuns);
	if (!setup.ok) {
		return { verdict: 'setup-failed', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	if (baseline.failed > 0 || pilotD.failed > 0) {
		return { verdict: 'failed', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	if (baseline.medianMs === null || pilotD.medianMs === null) {
		return { verdict: 'inconclusive', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	const extraMedianMs = pilotD.medianMs - baseline.medianMs;
	const verdict = extraMedianMs <= budgetMs ? 'pass' : 'budget-exceeded';
	return { verdict, baseline, pilotD, extraMedianMs, budgetMs };
}

function parseArgs(argv) {
	const args = {
		runs: 5,
		port: DEFAULT_PORT,
		out: null,
		evidenceDir: null,
		skipBuild: false
	};
	for (let index = 0; index < argv.length; index++) {
		const token = argv[index];
		if (token === '--runs') args.runs = Number(argv[++index]);
		else if (token === '--port') args.port = Number(argv[++index]);
		else if (token === '--out') args.out = argv[++index];
		else if (token === '--evidence-dir') args.evidenceDir = argv[++index];
		else if (token === '--skip-build') args.skipBuild = true;
		else throw new Error(`Unknown argument: ${token}`);
	}
	if (!Number.isSafeInteger(args.runs) || args.runs < 1) {
		throw new Error('--runs must be a positive integer');
	}
	if (!Number.isSafeInteger(args.port) || args.port < 1 || args.port > 65535) {
		throw new Error('--port must be a valid TCP port');
	}
	return args;
}

function gitHead() {
	const result = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: REPO_ROOT, encoding: 'utf8' });
	return result.status === 0 ? result.stdout.trim() : 'unknown';
}

function childEnv(extra = {}) {
	const env = { ...process.env, ...extra };
	delete env.CI;
	return env;
}

async function waitForServer(url, timeoutMs = 30_000) {
	const deadline = Date.now() + timeoutMs;
	let lastError = 'no response';
	while (Date.now() < deadline) {
		try {
			const response = await fetch(`${url}/login`, { redirect: 'manual' });
			if (response.status >= 200 && response.status < 500) return;
			lastError = `HTTP ${response.status}`;
		} catch (error) {
			lastError = error instanceof Error ? error.message : String(error);
		}
		await new Promise((resolveDelay) => setTimeout(resolveDelay, 250));
	}
	throw new Error(`Preview server at ${url} did not become ready: ${lastError}`);
}

async function assertPortFree(url) {
	try {
		await fetch(`${url}/login`, { redirect: 'manual' });
		throw new Error(`Port for ${url} is already occupied before preview startup`);
	} catch (error) {
		if (error instanceof Error && error.message.includes('already occupied')) throw error;
	}
}

function runPlaywrightSide(side, pairIndex, baseURL, evidenceDir) {
	const started = performance.now();
	const evidenceFile =
		side === 'pilot-d' && evidenceDir ? join(evidenceDir, `pilot-d-run-${pairIndex}.json`) : undefined;
	if (evidenceFile) rmSync(evidenceFile, { force: true });
	const args =
		side === 'baseline'
			? ['--dir', WEB_DIR, 'exec', 'playwright', 'test', 'tests/library-account-likes.spec.ts', '--reporter=json']
			: [
				'--dir',
				WEB_DIR,
				'exec',
				'playwright',
				'test',
				'--config',
				join(LIBRARY_DIR, 'playwright.config.ts'),
				'--reporter=json'
			];
	const env = childEnv({
		...(side === 'pilot-d' ? { NNTUNE_VERIFY_BASE_URL: baseURL } : {}),
		...(evidenceFile ? { NNTUNE_VERIFY_EVIDENCE_OUT: evidenceFile } : {})
	});
	const result = spawnSync('pnpm', args, {
		cwd: REPO_ROOT,
		env,
		encoding: 'utf8',
		maxBuffer: 20 * 1024 * 1024
	});
	const wallMs = Math.round(performance.now() - started);
	const stats = parsePlaywrightJson(result.stdout ?? '');
	const minimumExpected = side === 'pilot-d' ? 4 : 1;
	const parsedOk =
		stats !== null &&
		stats.unexpected === 0 &&
		stats.skipped === 0 &&
		stats.expected >= minimumExpected;
	let evidenceSummary = null;
	if (evidenceFile) {
		try {
			const data = JSON.parse(readFileSync(evidenceFile, 'utf8'));
			evidenceSummary = {
				liveOk: Boolean(data?.live?.ok),
				crossTabInvalidated: Boolean(data?.crossTab?.invalidatedOpenTab),
				negativeFaults: (data?.negativeReplays ?? []).map((item) => item.fault),
				...(pairIndex === 1 ? { sample: data } : {})
			};
		} catch {
			evidenceSummary = { readError: true };
		}
	}
	const ok = result.status === 0 && parsedOk && (evidenceSummary === null || evidenceSummary.liveOk === true);
	return {
		side,
		pairIndex,
		ok,
		exitCode: result.status ?? 1,
		wallMs,
		expected: stats?.expected ?? 0,
		unexpected: stats?.unexpected ?? 0,
		flaky: stats?.flaky ?? 0,
		skipped: stats?.skipped ?? 0,
		retries: stats?.retries ?? 0,
		playwrightDurationMs: stats ? Math.round(stats.durationMs) : null,
		tests: stats?.tests ?? [],
		evidenceSummary,
		stderrTail: ok ? '' : (result.stderr ?? '').trim().slice(-600)
	};
}

async function main() {
	const args = parseArgs(process.argv.slice(2));
	const baseURL = `http://localhost:${args.port}`;
	const setup = { ok: false, buildMs: 0, serverStartMs: 0, error: null };
	const baselineRuns = [];
	const pilotRuns = [];
	let previewProcess = null;

	try {
		await assertPortFree(baseURL);
		if (!args.skipBuild) {
			const buildStart = performance.now();
			const build = spawnSync('pnpm', ['--dir', WEB_DIR, 'build', '--mode', 'browser-fixtures'], {
				cwd: REPO_ROOT,
				env: childEnv(),
				encoding: 'utf8',
				maxBuffer: 20 * 1024 * 1024
			});
			setup.buildMs = Math.round(performance.now() - buildStart);
			if (build.status !== 0) {
				throw new Error(`Candidate web build failed (exit ${build.status}): ${(build.stderr ?? '').slice(-400)}`);
			}
		}

		const serverStart = performance.now();
		let previewStderr = '';
		previewProcess = spawn(
			'pnpm',
			['--dir', WEB_DIR, 'preview', '--port', String(args.port), '--strictPort'],
			{
				cwd: REPO_ROOT,
				env: childEnv(),
				stdio: ['ignore', 'pipe', 'pipe'],
				detached: true
			}
		);
		previewProcess.stderr?.on('data', (chunk) => {
			previewStderr = (previewStderr + String(chunk)).slice(-1000);
		});
		try {
			await waitForServer(baseURL);
		} catch (error) {
			const detail = previewStderr.trim();
			throw new Error(`${error instanceof Error ? error.message : String(error)}${detail ? ` (${detail})` : ''}`);
		}
		setup.serverStartMs = Math.round(performance.now() - serverStart);
		setup.ok = true;

		for (let pair = 1; pair <= args.runs; pair++) {
			baselineRuns.push(runPlaywrightSide('baseline', pair, baseURL, args.evidenceDir));
			pilotRuns.push(runPlaywrightSide('pilot-d', pair, baseURL, args.evidenceDir));
		}
	} catch (error) {
		setup.error = error instanceof Error ? error.message : String(error);
	} finally {
		if (previewProcess?.pid) {
			try {
				process.kill(-previewProcess.pid, 'SIGTERM');
			} catch {
				try {
					previewProcess.kill('SIGTERM');
				} catch {}
			}
		}
	}

	const summary = evaluateComparison(setup, baselineRuns, pilotRuns);
	const report = {
		timestamp: new Date().toISOString(),
		head: gitHead(),
		nodeVersion: process.version,
		cpus: cpus().length,
		loadavg: loadavg(),
		runsPerSide: args.runs,
		baseURL,
		setup,
		summary,
		baselineRuns,
		pilotRuns
	};

	const serialized = `${JSON.stringify(report, null, 2)}\n`;
	if (args.out) {
		mkdirSync(dirname(args.out), { recursive: true });
		writeFileSync(args.out, serialized, 'utf8');
	}
	process.stdout.write(serialized);
	process.exitCode = summary.verdict === 'pass' ? 0 : 1;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
	await main();
}
