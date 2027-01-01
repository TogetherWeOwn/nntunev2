#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, loadavg } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';

const LIBRARY_DIR = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(LIBRARY_DIR, '../..');
const WEB_DIR = join(REPO_ROOT, 'apps/web');
const DEFAULT_PORT = 4173;
const EXTRA_MEDIAN_BUDGET_MS = 5 * 60 * 1000;
const SHA40 = /^[0-9a-f]{40}$/;
const ANSI_ESCAPE = new RegExp(`${String.fromCharCode(0x1b)}\\[[0-9;]*m`, 'g');
export const EXPECTED_SUITES = {
	baseline: {
		file: 'library-account-likes.spec.ts',
		titles: [
			...['recording', 'exact job'].map((job) => `a row heart keeps its session-bound Like across Refresh (${job})`),
			...['refused Like', 'failed sign-out'].map((cause) => `hearts recover from a ${cause} without replaying a write`),
			...[401, 503].map((status) => `Liked Songs handles a direct ${status}`),
			'a liked song that is no longer among the newest is looked up in the catalogue',
			...[200, 503].map((status) => `sign-out ${status} hides liked rows until the outcome is known`),
			...['partial', 'corrupt', 'all rejected'].map((result) => `explicit import reports ${result} and preserves unconfirmed device data`),
			'an unbound legacy list stays device-only even when the shelf has verified titles',
			...['shelf overlap', 'retirement overlap', 'shelf mismatch', 'retirement mismatch'].map(
				(cause) => `an old receipt cannot publish or retire after ${cause}`
			),
			'track preferences replace a Like in New on NNTune and Liked Songs',
			'an auth fence invalidation dismisses the open preference menu without refreshing Library'
		]
	},
	'pilot-d': {
		file: 'library-likes.spec.ts',
		titles: [
			'library likes persist for Member A across reload, stay hidden from Member B, and restore cleanly',
			'switching to Member B in another tab immediately invalidates Member A’s Liked Songs view',
			'browser negative replay catches a lost like after reload on the real candidate UI',
			'browser negative replay catches a like leaked to Member B on the real candidate UI',
			'browser negative replay catches a control-only row on Member B’s Liked Songs page',
			'browser negative replay catches unrecognized API reads, unbound taste reads, pre-login probes, and unknown-target like writes',
			'browser negative replay catches cross-tab Member B DELETE writes and Member A like loss',
			'only the exact visible title in the liked track row counts in either tab'
		]
	}
};

export function median(values) {
	if (values.length === 0) return null;
	const sorted = [...values].sort((left, right) => left - right);
	const middle = Math.floor(sorted.length / 2);
	return sorted.length % 2 === 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

export function buildRunSchedule(runs) {
	const schedule = [];
	let sequenceIndex = 0;
	for (let pairIndex = 1; pairIndex <= runs; pairIndex++) {
		const pairOrder = pairIndex % 2 === 1 ? 'baseline-first' : 'pilot-d-first';
		const order = pairOrder === 'baseline-first' ? ['baseline', 'pilot-d'] : ['pilot-d', 'baseline'];
		for (const side of order) {
			sequenceIndex += 1;
			schedule.push({ pairIndex, pairOrder, sequenceIndex, side });
		}
	}
	return schedule;
}

export function buildPlaywrightInvocation(side, baseURL, evidenceFile) {
	const configPath =
		side === 'baseline'
			? join(LIBRARY_DIR, 'baseline.playwright.config.ts')
			: join(LIBRARY_DIR, 'playwright.config.ts');
	const args =
		side === 'baseline'
			? ['--dir', WEB_DIR, 'exec', 'playwright', 'test', '--config', configPath, 'library-account-likes.spec.ts', '--reporter=json']
			: ['--dir', WEB_DIR, 'exec', 'playwright', 'test', '--config', configPath, '--reporter=json'];
	const env = childEnv({
		NNTUNE_VERIFY_BASE_URL: baseURL,
		...(side === 'pilot-d' && evidenceFile ? { NNTUNE_VERIFY_EVIDENCE_OUT: evidenceFile } : {})
	});
	return { args, env };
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
						file: String(spec?.file ?? ''),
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

export function isPlaywrightRunOk(side, exitCode, stats, evidenceSummary) {
	const { file, titles } = EXPECTED_SUITES[side];
	const remaining = new Set(titles);
	const parsedOk =
		stats !== null &&
		stats.unexpected === 0 &&
		stats.flaky === 0 &&
		stats.retries === 0 &&
		stats.skipped === 0 &&
		stats.expected === titles.length &&
		stats.tests.every((test) => test.file === file && test.status === 'passed' && remaining.delete(test.title)) &&
		remaining.size === 0;
	const evidenceOk =
		evidenceSummary === null ||
		(evidenceSummary.liveOk === true && evidenceSummary.crossTabOk !== false);
	return exitCode === 0 && parsedOk && evidenceOk;
}

export function summarizeSide(runs) {
	const passedRuns = runs.filter((run) => run.ok && run.retries === 0 && (run.flaky ?? 0) === 0);
	const durations = passedRuns.map((run) => run.wallMs);
	const minMs = durations.length ? Math.min(...durations) : null;
	const maxMs = durations.length ? Math.max(...durations) : null;
	return {
		count: runs.length,
		passed: passedRuns.length,
		failed: runs.length - passedRuns.length,
		retries: runs.reduce((total, run) => total + run.retries, 0),
		flaky: runs.reduce((total, run) => total + (run.flaky ?? 0), 0),
		testsExecutedTotal: runs.reduce((total, run) => total + run.expected, 0),
		medianMs: median(durations),
		minMs,
		maxMs,
		rangeMs: minMs !== null && maxMs !== null ? maxMs - minMs : null
	};
}

export function evaluateComparison(setup, baselineRuns, pilotRuns, options = {}) {
	const {
		expectedRuns = Math.max(baselineRuns.length, pilotRuns.length, 1),
		runError = null,
		budgetMs = EXTRA_MEDIAN_BUDGET_MS
	} = typeof options === 'number' ? { budgetMs: options } : options;
	const baseline = summarizeSide(baselineRuns);
	const pilotD = summarizeSide(pilotRuns);
	if (!setup.ok) {
		return { verdict: 'setup-failed', reason: setup.error ?? 'setup failed', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	if (runError !== null) {
		return { verdict: 'failed', reason: runError, baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	if (baselineRuns.length !== expectedRuns || pilotRuns.length !== expectedRuns) {
		return {
			verdict: 'failed',
			reason: `incomplete comparison (expected ${expectedRuns} runs per side, got baseline=${baselineRuns.length}, pilotD=${pilotRuns.length})`,
			baseline,
			pilotD,
			extraMedianMs: null,
			budgetMs
		};
	}
	if (
		baseline.failed > 0 ||
		pilotD.failed > 0 ||
		baseline.retries > 0 ||
		pilotD.retries > 0 ||
		baseline.flaky > 0 ||
		pilotD.flaky > 0
	) {
		return { verdict: 'failed', reason: 'one or more runs failed or retried', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	if (baseline.medianMs === null || pilotD.medianMs === null) {
		return { verdict: 'inconclusive', reason: 'missing median timing', baseline, pilotD, extraMedianMs: null, budgetMs };
	}
	const extraMedianMs = pilotD.medianMs - baseline.medianMs;
	const verdict = extraMedianMs <= budgetMs ? 'pass' : 'budget-exceeded';
	return {
		verdict,
		reason: verdict === 'pass' ? null : `extra median ${extraMedianMs} ms exceeded budget ${budgetMs} ms`,
		baseline,
		pilotD,
		extraMedianMs,
		budgetMs
	};
}

export function stripAnsi(text) {
	return text.replace(ANSI_ESCAPE, '');
}

export function expectedBuildShaFor(headSha, webDirtyFingerprint = '') {
	if (!SHA40.test(headSha)) {
		throw new Error(`Expected a 40-character git HEAD SHA, got: ${headSha}`);
	}
	if (!webDirtyFingerprint) return headSha;
	return createHash('sha256').update(`dirty:${headSha}:${webDirtyFingerprint}`).digest('hex').slice(0, 40);
}

export function readWebDirtyFingerprint(repoRoot = REPO_ROOT) {
	const status = spawnSync('git', ['status', '--porcelain', '--untracked-files=all', '--', 'apps/web'], {
		cwd: repoRoot,
		encoding: 'utf8'
	});
	if (status.status !== 0) {
		throw new Error(`Could not inspect apps/web git status: ${(status.stderr ?? '').trim()}`);
	}
	const lines = (status.stdout ?? '').trim();
	if (!lines) return '';
	const diff = spawnSync('git', ['diff', 'HEAD', '--', 'apps/web'], {
		cwd: repoRoot,
		encoding: 'utf8',
		maxBuffer: 20 * 1024 * 1024
	});
	return `${lines}\n${diff.stdout ?? ''}`;
}

export function verifyExistingBuild({ headSha, webDir = WEB_DIR, webDirtyFingerprint = '' }) {
	if (!SHA40.test(headSha)) {
		throw new Error(`Cannot verify existing build without a 40-character git HEAD SHA (got ${headSha})`);
	}
	if (webDirtyFingerprint) {
		throw new Error('Cannot use --skip-build with uncommitted changes under apps/web; rerun without --skip-build');
	}
	const manifestPath = join(webDir, '.svelte-kit/cloudflare-tmp/document-shells.json');
	let manifest;
	try {
		manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));
	} catch {
		throw new Error(`Missing or unreadable apps/web build manifest (${manifestPath}); rerun without --skip-build`);
	}
	const builtSha = typeof manifest?.sha === 'string' ? manifest.sha : 'missing';
	if (builtSha !== headSha) {
		throw new Error(
			`Existing apps/web build revision (${builtSha}) does not match HEAD (${headSha}); rerun without --skip-build`
		);
	}
	return builtSha;
}

function spawnKernelLockHolder(lockPath, busyMessage) {
	const tryFlock = () =>
		spawn('flock', ['-n', lockPath, 'sh', '-c', 'printf "LOCKED\\n"; exec cat'], {
			stdio: ['pipe', 'pipe', 'pipe']
		});
	const tryPython = () =>
		spawn(
			'python3',
			[
				'-c',
				'import fcntl, sys\nf = open(sys.argv[1], "a+")\nfcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)\nprint("LOCKED", flush=True)\nsys.stdin.read()\n',
				lockPath
			],
			{ stdio: ['pipe', 'pipe', 'pipe'] }
		);

	return new Promise((resolveLock, rejectLock) => {
		const attach = (child, allowFallback) => {
			let stdout = '';
			let stderr = '';
			let settled = false;
			child.stdin?.on('error', () => {});
			const fail = (error) => {
				if (settled) return;
				settled = true;
				try {
					child.stdin?.end();
					child.kill('SIGTERM');
				} catch {}
				rejectLock(error);
			};
			child.on('error', (error) => {
				if (allowFallback && error?.code === 'ENOENT') {
					attach(tryPython(), false);
					return;
				}
				fail(error);
			});
			child.stdout.on('data', (chunk) => {
				stdout += String(chunk);
				if (!settled && stdout.includes('LOCKED\n')) {
					settled = true;
					resolveLock(child);
				}
			});
			child.stderr.on('data', (chunk) => {
				stderr = (stderr + String(chunk)).slice(-400);
			});
			child.once('exit', (code, signal) => {
				if (settled) return;
				settled = true;
				const detail = stderr.trim();
				rejectLock(
					new Error(
						`${busyMessage} (${lockPath})${
							detail ? `: ${detail}` : code !== null ? ` (exit ${code})` : ` (signal ${signal})`
						}`
					)
				);
			});
		};
		attach(tryFlock(), true);
	});
}

function resolveCheckoutLockPath(canonicalRoot) {
	const top = spawnSync('git', ['rev-parse', '--show-toplevel'], { cwd: canonicalRoot, encoding: 'utf8' });
	if (top.status === 0 && top.stdout.trim()) {
		let topReal = resolve(canonicalRoot, top.stdout.trim());
		try {
			topReal = realpathSync(topReal);
		} catch {}
		if (topReal === canonicalRoot) {
			const gitDirRes = spawnSync('git', ['rev-parse', '--git-dir'], { cwd: canonicalRoot, encoding: 'utf8' });
			if (gitDirRes.status === 0 && gitDirRes.stdout.trim()) {
				let gitDir = resolve(canonicalRoot, gitDirRes.stdout.trim());
				try {
					gitDir = realpathSync(gitDir);
				} catch {}
				return join(gitDir, 'nntune-library-benchmark-checkout.lock');
			}
		}
	}
	return join(canonicalRoot, '.nntune-library-benchmark-checkout.lock');
}

async function acquireLockFile(lockPath, busyMessage) {
	mkdirSync(dirname(lockPath), { recursive: true });
	const child = await spawnKernelLockHolder(lockPath, busyMessage);
	let released = false;
	return {
		lockPath,
		async release() {
			if (released) return;
			released = true;
			if (child.exitCode !== null || child.signalCode !== null) return;
			const exited = new Promise((resolveExit) => {
				child.once('exit', () => resolveExit());
				child.once('close', () => resolveExit());
			});
			try {
				child.stdin?.end();
			} catch {}
			const sigtermTimer = setTimeout(() => {
				try {
					child.kill('SIGTERM');
				} catch {}
			}, 500);
			const sigkillTimer = setTimeout(() => {
				try {
					child.kill('SIGKILL');
				} catch {}
			}, 2_000);
			try {
				await Promise.race([exited, new Promise((resolveTimeout) => setTimeout(resolveTimeout, 3_000))]);
			} finally {
				clearTimeout(sigtermTimer);
				clearTimeout(sigkillTimer);
			}
		}
	};
}

export async function acquireCheckoutLock(repoRoot = REPO_ROOT) {
	const resolvedRoot = resolve(repoRoot);
	let canonicalRoot = resolvedRoot;
	try {
		canonicalRoot = realpathSync(resolvedRoot);
	} catch {}
	const lockPath = resolveCheckoutLockPath(canonicalRoot);
	return acquireLockFile(lockPath, 'Another library benchmark is already running for this checkout');
}

export async function acquireEvidenceDirLock(evidenceDir) {
	const resolvedDir = resolve(evidenceDir);
	mkdirSync(resolvedDir, { recursive: true });
	let canonicalDir = resolvedDir;
	try {
		canonicalDir = realpathSync(resolvedDir);
	} catch {}
	const lockPath = join(canonicalDir, '.nntune-library-benchmark.lock');
	return acquireLockFile(lockPath, `Evidence directory ${canonicalDir} is already locked by another benchmark`);
}

export function parseArgs(argv) {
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
		else if (token === '--evidence-dir') args.evidenceDir = resolve(argv[++index]);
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

export async function waitForServer(
	url,
	previewProcess,
	{
		expectedBuildSha,
		getStdout,
		timeoutMs = 30_000,
		pollMs = 250,
		fetchImpl = fetch,
		makeProbeId = () => randomBytes(8).toString('hex')
	}
) {
	const deadline = Date.now() + timeoutMs;
	let lastError = 'no response';
	while (Date.now() < deadline) {
		if (previewProcess.exitCode !== null || previewProcess.signalCode !== null) {
			throw new Error(`Owned preview server exited early (code=${previewProcess.exitCode}, signal=${previewProcess.signalCode})`);
		}
		const probeId = makeProbeId();
		try {
			const loginResponse = await fetchImpl(`${url}/login`, {
				redirect: 'manual',
				headers: { 'cf-ray': `${probeId}-nnt` }
			});
			const returnedId = loginResponse.headers?.get?.('x-request-id');
			if (loginResponse.status !== 200) {
				lastError = `/login returned HTTP ${loginResponse.status}`;
			} else if (returnedId !== probeId) {
				lastError = `/login x-request-id (${returnedId ?? 'missing'}) did not match probe ${probeId}`;
			} else {
				const buildResponse = await fetchImpl(`${url}/api/build`, { redirect: 'manual' });
				const buildBody = buildResponse.status === 200 ? await buildResponse.json().catch(() => null) : null;
				const servedSha = typeof buildBody?.sha === 'string' ? buildBody.sha : 'missing';
				if (buildResponse.status !== 200 || servedSha !== expectedBuildSha) {
					lastError = `/api/build returned status=${buildResponse.status} sha=${servedSha} (expected ${expectedBuildSha})`;
				} else {
					const flushDeadline = Math.min(deadline, Date.now() + Math.max(pollMs, 50));
					while (Date.now() <= flushDeadline) {
						if (previewProcess.exitCode !== null || previewProcess.signalCode !== null) {
							throw new Error(`Owned preview server exited early (code=${previewProcess.exitCode}, signal=${previewProcess.signalCode})`);
						}
						const out = stripAnsi(getStdout());
						if (out.includes(probeId) && out.includes(expectedBuildSha)) {
							return;
						}
						await new Promise((resolveDelay) => setTimeout(resolveDelay, Math.min(25, pollMs)));
					}
					lastError = `responding server did not emit owned preview request log for probe ${probeId}`;
				}
			}
		} catch (error) {
			if (error instanceof Error && error.message.includes('Owned preview server exited early')) throw error;
			lastError = error instanceof Error ? error.message : String(error);
		}
		await new Promise((resolveDelay) => setTimeout(resolveDelay, pollMs));
	}
	throw new Error(`Preview server at ${url} did not become ready: ${lastError}`);
}

async function stopOwnedProcess(child) {
	if (!child?.pid || child.exitCode !== null || child.signalCode !== null) return;
	const exited = new Promise((resolveExit) => {
		child.once('exit', () => resolveExit());
		child.once('close', () => resolveExit());
	});
	const send = (signal) => {
		try {
			process.kill(-child.pid, signal);
		} catch {
			try {
				child.kill(signal);
			} catch {}
		}
	};
	send('SIGTERM');
	const timer = setTimeout(() => send('SIGKILL'), 3_000);
	try {
		await Promise.race([exited, new Promise((resolveTimeout) => setTimeout(resolveTimeout, 5_000))]);
	} finally {
		clearTimeout(timer);
	}
}

async function assertPortFree(url) {
	try {
		await fetch(`${url}/login`, { redirect: 'manual' });
		throw new Error(`Port for ${url} is already occupied before preview startup`);
	} catch (error) {
		if (error instanceof Error && error.message.includes('already occupied')) throw error;
	}
}

function runPlaywrightSide(step, baseURL, evidenceDir) {
	const { side, pairIndex, pairOrder, sequenceIndex } = step;
	const started = performance.now();
	const evidenceFile =
		side === 'pilot-d' && evidenceDir ? join(evidenceDir, `pilot-d-run-${pairIndex}.json`) : undefined;
	if (evidenceFile) rmSync(evidenceFile, { force: true });
	const { args, env } = buildPlaywrightInvocation(side, baseURL, evidenceFile);
	const result = spawnSync('pnpm', args, {
		cwd: REPO_ROOT,
		env,
		encoding: 'utf8',
		maxBuffer: 20 * 1024 * 1024
	});
	const wallMs = Math.round(performance.now() - started);
	const stats = parsePlaywrightJson(result.stdout ?? '');
	let evidenceSummary = null;
	if (evidenceFile) {
		try {
			const data = JSON.parse(readFileSync(evidenceFile, 'utf8'));
			evidenceSummary = {
				liveOk: Boolean(data?.live?.ok),
				crossTabOk: Boolean(data?.crossTab?.ok),
				crossTabInvalidated: Boolean(data?.crossTab?.invalidatedOpenTab),
				negativeFaults: (data?.negativeReplays ?? []).map((item) => item.fault),
				...(pairIndex === 1 ? { sample: data } : {})
			};
		} catch {
			evidenceSummary = { readError: true };
		}
	}
	const exitCode = result.status ?? 1;
	const ok = isPlaywrightRunOk(side, exitCode, stats, evidenceSummary);
	return {
		side,
		pairIndex,
		pairOrder,
		sequenceIndex,
		ok,
		exitCode,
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
	const headSha = gitHead();
	const setup = { ok: false, buildMs: 0, serverStartMs: 0, error: null };
	let runError = null;
	const baselineRuns = [];
	const pilotRuns = [];
	const schedule = buildRunSchedule(args.runs);
	let previewProcess = null;
	let checkoutLock = null;
	let evidenceLock = null;

	try {
		checkoutLock = await acquireCheckoutLock(REPO_ROOT);
		if (args.evidenceDir) {
			evidenceLock = await acquireEvidenceDirLock(args.evidenceDir);
		}
		await assertPortFree(baseURL);
		const webDirtyFingerprint = readWebDirtyFingerprint(REPO_ROOT);
		const expectedBuildSha = expectedBuildShaFor(headSha, webDirtyFingerprint);
		if (args.skipBuild) {
			verifyExistingBuild({ headSha, webDir: WEB_DIR, webDirtyFingerprint });
		} else {
			const buildStart = performance.now();
			const build = spawnSync('pnpm', ['--dir', WEB_DIR, 'build', '--mode', 'browser-fixtures'], {
				cwd: REPO_ROOT,
				env: childEnv({ BUILD_SHA: expectedBuildSha }),
				encoding: 'utf8',
				maxBuffer: 20 * 1024 * 1024
			});
			setup.buildMs = Math.round(performance.now() - buildStart);
			if (build.status !== 0) {
				throw new Error(`Candidate web build failed (exit ${build.status}): ${(build.stderr ?? '').slice(-400)}`);
			}
		}

		const serverStart = performance.now();
		let previewStdout = '';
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
		previewProcess.stdout?.on('data', (chunk) => {
			previewStdout = (previewStdout + String(chunk)).slice(-16_000);
		});
		previewProcess.stderr?.on('data', (chunk) => {
			previewStderr = (previewStderr + String(chunk)).slice(-4_000);
		});
		try {
			await waitForServer(baseURL, previewProcess, {
				expectedBuildSha,
				getStdout: () => previewStdout
			});
		} catch (error) {
			const detail = previewStderr.trim();
			throw new Error(`${error instanceof Error ? error.message : String(error)}${detail ? ` (${detail})` : ''}`);
		}
		setup.serverStartMs = Math.round(performance.now() - serverStart);
		setup.ok = true;

		try {
			for (const step of schedule) {
				if (previewProcess.exitCode !== null || previewProcess.signalCode !== null) {
					throw new Error(
						`Owned preview server exited before pair ${step.pairIndex} ${step.side} (code=${previewProcess.exitCode}, signal=${previewProcess.signalCode})`
					);
				}
				const run = runPlaywrightSide(step, baseURL, args.evidenceDir);
				if (step.side === 'baseline') baselineRuns.push(run);
				else pilotRuns.push(run);
			}
		} catch (error) {
			runError = error instanceof Error ? error.message : String(error);
		}
	} catch (error) {
		setup.error = error instanceof Error ? error.message : String(error);
	} finally {
		await stopOwnedProcess(previewProcess);
		await evidenceLock?.release();
		await checkoutLock?.release();
	}

	const summary = evaluateComparison(setup, baselineRuns, pilotRuns, {
		expectedRuns: args.runs,
		runError
	});
	const report = {
		timestamp: new Date().toISOString(),
		head: headSha,
		nodeVersion: process.version,
		cpus: cpus().length,
		loadavg: loadavg(),
		runsPerSide: args.runs,
		schedule: schedule.map(({ pairIndex, pairOrder, sequenceIndex, side }) => ({
			pairIndex,
			pairOrder,
			sequenceIndex,
			side
		})),
		baseURL,
		setup,
		runError,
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
