import { render } from 'svelte/server';
import { describe, expect, it, vi } from 'vitest';

const RAW_ERROR_SENTINEL = 'RAW-ERROR-SENTINEL-7f3a-do-not-render';

const pageState = vi.hoisted(() => ({
	status: 500,
	error: { message: 'RAW-ERROR-SENTINEL-7f3a-do-not-render' } as { message: string } | null
}));

function currentPage() {
	return {
		url: new URL('https://example.test/some/page'),
		params: {},
		route: { id: '/some/page' },
		status: pageState.status,
		error: pageState.error,
		data: {},
		state: {},
		form: null
	};
}

vi.mock('$app/state', () => ({
	get page() {
		return currentPage();
	},
	navigating: { current: null },
	updated: { current: false }
}));

vi.mock('$app/stores', () => ({
	page: {
		subscribe(run: (value: ReturnType<typeof currentPage>) => void) {
			run(currentPage());
			return () => {};
		}
	},
	navigating: {
		subscribe(run: (value: null) => void) {
			run(null);
			return () => {};
		}
	},
	updated: {
		subscribe(run: (value: boolean) => void) {
			run(false);
			return () => {};
		},
		check: async () => false
	},
	getStores: () => ({})
}));

import ErrorPage from './+error.svelte';

const errorSources = import.meta.glob('./+error.svelte', {
	query: '?raw',
	import: 'default',
	eager: true
}) as Record<string, string>;

function renderError(status: number): string {
	pageState.status = status;
	pageState.error = { message: RAW_ERROR_SENTINEL };
	return render(ErrorPage).body;
}

function buttonTexts(body: string): string[] {
	return [...body.matchAll(/<button\b[^>]*>([\s\S]*?)<\/button>/g)].map((match) =>
		(match[1] ?? '')
			.replace(/<[^>]*>/g, ' ')
			.replace(/\s+/g, ' ')
			.trim()
	);
}

function hasReloadButton(body: string): boolean {
	return buttonTexts(body).some((text) => /reload|try again|retry/i.test(text));
}

describe('error page recovery (non-404)', () => {
	it('offers a Reload action matching the Try again copy', () => {
		const body = renderError(500);

		expect(body).toMatch(/Something went wrong/);
		expect(hasReloadButton(body)).toBe(true);
	});

	it('wires the Reload action to actually reload or re-run the route', () => {
		const source = Object.values(errorSources)[0] ?? '';

		expect(source.length).toBeGreaterThan(0);
		expect(source).toMatch(
			/location\s*\.\s*reload\s*\(|invalidateAll\s*\(|location\s*\.\s*(?:href|assign|replace)\b/
		);
	});
});

describe('error page (404) keeps current navigation', () => {
	it('renders the 404 heading with library and sign-in links and no Reload', () => {
		const body = renderError(404);

		expect(body).toMatch(/<h1[^>]*>[\s\S]*?404[\s\S]*?<\/h1>/i);
		expect(body).toMatch(/href="\/library"/);
		expect(body).toMatch(/href="\/login"/);
		expect(hasReloadButton(body)).toBe(false);
	});
});

describe('error page never renders raw error text', () => {
	it.each([404, 500, 503])('does not render page.error at status %i', (status) => {
		const body = renderError(status);

		expect(body).not.toContain(RAW_ERROR_SENTINEL);
	});
});
