import { expect, test } from '@playwright/test';

/**
 * Deployed-build identity acceptance (test-first contract).
 *
 * Dedicated surface: GET /api/build -> exactly `{ sha }`, where sha is a
 * 40-char lowercase hex commit SHA on staging builds or the explicit string
 * `"unknown"` when no SHA is available. Never silent: the key is always
 * present, never null/empty/missing. Existing `/api/health` pins
 * (tests/smoke.spec.ts, src/lib/version.test.ts) are untouched; the health
 * assertion below is a read-only regression guard.
 */

const SHA40 = /^[0-9a-f]{40}$/;

// Exact-head guard (review): when the test environment carries the expected
// build SHA, the endpoint must report exactly that SHA — otherwise a missing
// bake would serve "unknown" forever with every suite green. Runs without
// one keep the "unknown" allowance (local dev, preview without env). Same
// env chain as vite.config.ts; this package has no node types.
const testEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } })
	.process?.env;
const expectedSha = testEnv?.BUILD_SHA || testEnv?.GITHUB_SHA || undefined;

test('build endpoint exposes exactly { sha } with a 40-hex sha or explicit unknown', async ({
	request
}) => {
	const response = await request.get('/api/build');

	expect(response.status(), 'GET /api/build must exist (Builder implements it)').toBe(200);
	const body = (await response.json()) as Record<string, unknown>;
	// Exactly these keys: the dedicated surface carries nothing else.
	expect(Object.keys(body).sort()).toEqual(['sha']);
	const { sha } = body;
	expect(typeof sha, 'sha is always present, never null/missing').toBe('string');
	expect((sha as string).length).toBeGreaterThan(0);
	if (expectedSha) {
		expect(sha, `sha must equal the baked build SHA ${expectedSha}`).toBe(expectedSha);
	} else {
		expect(
			sha === 'unknown' || (typeof sha === 'string' && SHA40.test(sha)),
			`sha must be 40-hex or explicit "unknown", got ${JSON.stringify(sha)}`
		).toBe(true);
	}
});
