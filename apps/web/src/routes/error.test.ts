import { describe, expect, it } from 'vitest';

const sources = import.meta.glob('./+error.svelte', {
	query: '?raw',
	import: 'default',
	eager: true
}) as Record<string, string>;

function readErrorPage(): string {
	const source = Object.values(sources)[0];
	if (typeof source !== 'string' || source.length === 0) {
		throw new Error(
			'missing branded error page: src/routes/+error.svelte does not exist yet — ' +
				'unknown routes have no NNTune 404. The Builder implements it on this branch.'
		);
	}
	return source;
}

describe('branded error page (unknown routes)', () => {
	it('renders a branded 404 with a safe-navigation CTA, not SvelteKit chrome', () => {
		const source = readErrorPage();

		expect(source).toMatch(/NNTune/);
		expect(source).toMatch(/<h1[^>]*>[\s\S]*?404[\s\S]*?<\/h1>/i);
		expect(source).toMatch(/nt-(wrap|button)|var\(--nt-/);
		expect(source).toMatch(/href="\/(library|login)"/);
	});

	it('never renders a stack trace or default SvelteKit chrome', () => {
		const source = readErrorPage();

		expect(source).not.toMatch(/stack\s*trace/i);
		expect(source).not.toMatch(/\.stack\b/);
		expect(source).not.toMatch(/sveltekit/i);
		expect(source).not.toMatch(/__sveltekit/i);
		expect(source).not.toMatch(/console\.(log|trace|dir)\s*\(/);
	});
});
