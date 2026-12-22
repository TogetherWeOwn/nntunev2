import { expect, test } from '@playwright/test';

const SHA40 = /^[0-9a-f]{40}$/;

// Same env chain as vite.config.ts; this package has no node types.
const testEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } })
	.process?.env;
const expectedSha = testEnv?.BUILD_SHA || testEnv?.GITHUB_SHA || undefined;

test('build endpoint exposes exactly { sha } with a 40-hex sha or explicit unknown', async ({
	request
}) => {
	const response = await request.get('/api/build');

	expect(response.status(), 'GET /api/build must exist (Builder implements it)').toBe(200);
	const body = (await response.json()) as Record<string, unknown>;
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
