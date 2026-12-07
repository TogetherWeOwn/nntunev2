import { describe, expect, it } from 'vitest';

// Single source of truth lives in the e2e harness: if the app drifts
// (renamed hook), this test names the missing contract key — the failure
// IS the signal, not noise. Test-only import; never bundled into the app.
import { TESTIDS } from '../../../../e2e/helpers/contract.js';

describe('retired provider credential routes', () => {
	it('has no provider form, route, navigation link, or vault call in active web source', () => {
		const webSources = import.meta.glob(['../routes/**/*.{svelte,ts}', './api/client.ts'], {
			query: '?raw', import: 'default', eager: true
		}) as Record<string, string>;
		for (const [path, source] of Object.entries(webSources)) {
			if (path.endsWith('.test.ts')) continue;
			expect(path).not.toMatch(/\/onboarding\/(?:byop|provider)\//);
			expect(path).not.toContain('/account/provider/');
			expect(source).not.toMatch(/\/(?:onboarding\/(?:byop|provider)|account\/provider)\b/);
			expect(source).not.toContain('/v1/vault');
			expect(source).not.toMatch(/data-testid=["']byop-/);
		}
	});
});
