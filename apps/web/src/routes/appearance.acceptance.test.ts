import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('$app/navigation', () => ({ afterNavigate: () => {} }));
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

const children = createRawSnippet(() => ({
	render: () => '<main><h1>Appearance acceptance child</h1></main>'
}));

function renderLayout() {
	return render(Layout, { props: { children } as never });
}

afterEach(() => vi.unstubAllGlobals());

describe('appearance SSR acceptance', () => {

	it('APP-SSR-02: renders without reading browser globals or device storage', () => {
		vi.stubGlobal('window', undefined);
		vi.stubGlobal('document', undefined);
		vi.stubGlobal('localStorage', new Proxy({}, { get() { throw new Error('storage access during SSR'); } }));
		expect(renderLayout().body).toContain('Appearance acceptance child');
	});
});
