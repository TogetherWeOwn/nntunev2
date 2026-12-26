import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import { describe, expect, it, vi } from 'vitest';

const nav = vi.hoisted(() => ({ pathname: '/account/billing' }));

function currentPage() {
	return {
		url: new URL(`https://example.test${nav.pathname}`),
		params: {},
		route: { id: nav.pathname },
		status: 200,
		error: null,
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

import AccountLayout from './+layout.svelte';

const layoutSources = import.meta.glob('./+layout.svelte', {
	query: '?raw',
	import: 'default',
	eager: true
}) as Record<string, string>;

const children = createRawSnippet(() => ({
	render: () => `<p data-testid="layout-child">Account child content</p>`
}));

function renderLayout(pathname: string): string {
	nav.pathname = pathname;
	return render(AccountLayout, { props: { children } as never }).body;
}

function linkTag(body: string, href: string): string | null {
	for (const tag of body.matchAll(/<a\b[^>]*>/g)) {
		if (tag[0].includes(`href="${href}"`)) return tag[0];
	}
	return null;
}

describe('account layout navigation', () => {
	it('keeps both account links and still renders the page content', () => {
		for (const pathname of ['/account/billing', '/account/security']) {
			const body = renderLayout(pathname);

			expect(body).toMatch(/<nav\b[^>]*aria-label="Account"/);
			expect(body).toContain(`${linkTag(body, '/account/billing')}Billing</a>`);
			expect(body).toContain(`${linkTag(body, '/account/security')}Security</a>`);
			expect(body).toContain('Account child content');
		}
	});
});

describe('account layout shared styling', () => {
	it('renders inside the page template main landmark', () => {
		const body = renderLayout('/account/billing');

		expect(body).toMatch(/<main class="nt-page" id="main-content"/);
	});

	it('carries no hard-coded system font stack', () => {
		const source = Object.values(layoutSources)[0] ?? '';

		expect(source.length).toBeGreaterThan(0);
		expect(source).not.toMatch(/system-ui/);
	});
});
