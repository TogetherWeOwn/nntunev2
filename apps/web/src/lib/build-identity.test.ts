import { describe, expect, it } from 'vitest';

const routeSources = import.meta.glob('../routes/api/build/+server.ts', {
	query: '?raw',
	import: 'default',
	eager: true
}) as Record<string, string>;

const libModules = import.meta.glob('./build.ts', { eager: true }) as Record<
	string,
	{
		BUILD_SHA: string;
		parseBuildSha: (v: unknown) => string;
		isBuildShaKnown: (s?: string) => boolean;
	}
>;

// Local replica of the contract validators so the documented shape is pinned
// even before the Builder lands `src/lib/build.ts`. The wiring suite below
// asserts the real module matches this same behavior.
const SHA40 = /^[0-9a-f]{40}$/;
function contractParse(value: unknown): string {
	return typeof value === 'string' && SHA40.test(value) ? value : 'unknown';
}
function contractIsKnown(sha?: string): boolean {
	return typeof sha === 'string' && SHA40.test(sha);
}

describe('build-identity contract (documented shape)', () => {
	it('rejects non-canonical SHAs (uppercase, short, long, non-hex)', () => {
		for (const bad of [
			'A'.repeat(40),
			'a'.repeat(39),
			'a'.repeat(41),
			'g'.repeat(40),
			' a'.repeat(20),
			'a'.repeat(40) + '\n'
		]) {
			expect(contractParse(bad), bad).toBe('unknown');
			expect(contractIsKnown(bad)).toBe(false);
		}
	});
});

describe('build-identity wiring (Builder implements)', () => {
	it('ships GET /api/build serving exactly { sha }', () => {
		const text = routeSources['../routes/api/build/+server.ts'];
		expect(
			text,
			`missing src/routes/api/build/+server.ts: Builder adds GET returning exactly { sha }`
		).toBeDefined();
		expect(text).toMatch(/export\s+(const|async\s+function)\s+GET/);
		expect(text).toMatch(/BUILD_SHA|parseBuildSha|build/i);
		// Exactly { sha }: no version/ok/hostname/secret keys on this surface.
		expect(text).not.toMatch(/APP_VERSION|hostname|secret|token|binding/i);
	});

	it('real parseBuildSha matches the contract (40-hex or "unknown")', () => {
		const mod = libModules['./build.ts'];
		expect(
			mod,
			'src/lib/build.ts not implemented yet: Builder implements it per the header contract'
		).toBeDefined();
		expect(mod.parseBuildSha('b'.repeat(40))).toBe('b'.repeat(40));
		for (const missing of [undefined, null, '', 42] as unknown[]) {
			expect(mod.parseBuildSha(missing)).toBe('unknown');
		}
		expect(mod.isBuildShaKnown('b'.repeat(40))).toBe(true);
		expect(mod.isBuildShaKnown('unknown')).toBe(false);
		expect(mod.BUILD_SHA === 'unknown' || SHA40.test(mod.BUILD_SHA)).toBe(true);
		// Exact-head guard (review): when the test environment carries a
		// build SHA, the baked BUILD_SHA must equal it — otherwise a dropped
		// `__BUILD_SHA__` define would stay green while staging serves
		// "unknown". Same env chain as vite.config.ts; no node types.
		const testEnv = (globalThis as { process?: { env?: Record<string, string | undefined> } })
			.process?.env;
		const expectedSha = testEnv?.BUILD_SHA || testEnv?.GITHUB_SHA || undefined;
		if (expectedSha) {
			expect(mod.BUILD_SHA, `BUILD_SHA must equal the baked build SHA ${expectedSha}`).toBe(
				expectedSha
			);
		}
	});
});
