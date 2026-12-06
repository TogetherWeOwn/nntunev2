import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('$app/navigation', () => ({ afterNavigate: () => {} }));
// Direct SSR rendering has no Kit request context. Supply page state at that
// boundary while keeping the actual root layout and its children under test.
vi.mock('$app/state', () => ({
	page: {
		data: {},
		error: null,
		form: null,
		params: {},
		route: { id: '/library' },
		state: {},
		status: 200,
		url: new URL('https://nntune.test/library')
	}
}));

import Layout from './+layout.svelte';

/** Protected acceptance: render the real existing layout, not a new stub/module.
 * Client preference validation and lifecycle are exercised by the paired browser
 * suites. No new production export is required. See tests/appearance.acceptance.md.
 */
const children = createRawSnippet(() => ({
	render: () => '<main><h1>Appearance acceptance child</h1></main>'
}));

function renderLayout() {
	return render(Layout, { props: { children } as never });
}

afterEach(() => vi.unstubAllGlobals());

describe('appearance SSR acceptance', () => {

	it('APP-SSR-02: renders without reading browser globals or device storage', () => {
		// Model Node SSR (no window/document); trap an unguarded direct storage
		// access as well. Browser-global presence is not fabricated on the server.
		vi.stubGlobal('window', undefined);
		vi.stubGlobal('document', undefined);
		vi.stubGlobal('localStorage', new Proxy({}, { get() { throw new Error('storage access during SSR'); } }));
		expect(renderLayout().body).toContain('Appearance acceptance child');
	});
});
