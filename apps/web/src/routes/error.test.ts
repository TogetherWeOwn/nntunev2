import { parseHTML } from 'linkedom';
import { render } from 'svelte/server';
import { describe, expect, it, vi } from 'vitest';
import ErrorPage from './+error.svelte';

vi.mock('$app/state', () => ({ page: { status: 404, error: null } }));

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
		const { body } = render(ErrorPage);
		const { document } = parseHTML(body);
		const links = Array.from(document.querySelectorAll('a[href]'), (link) => ({
			label: link.textContent?.replace(/\s+/g, ' ').trim(),
			href: link.getAttribute('href')
		}));

		expect(body).toMatch(/NNTune/);
		expect(body).toMatch(/<h1[^>]*>[\s\S]*?404[\s\S]*?<\/h1>/i);
		expect(body).toMatch(/nt-(wrap|button)|var\(--nt-/);
		expect(links).toContainEqual({ label: 'Back to your library', href: '/library' });
		expect(links).toContainEqual({ label: 'Sign in', href: '/login' });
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
