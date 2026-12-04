import { readFileSync } from 'node:fs';

import { describe, expect, it } from 'vitest';

import { CLOUDFLARE_BEACON_SRC } from './web-analytics.js';

const LOADER = readFileSync(new URL('../../../static/rum-init.js', import.meta.url), 'utf8');
// Low-entropy synthetic site token: 32 lowercase hex characters.
const TOKEN = 'ef'.repeat(16);

interface Appended {
	defer: boolean;
	src: string;
	attributes: Record<string, string>;
}

function load(
	href: string,
	options: { token?: string | null; navigationApi?: boolean } = {}
): Appended[] {
	const appended: Appended[] = [];
	const siteToken = options.token === undefined ? TOKEN : options.token;
	const document = {
		currentScript: { getAttribute: (name: string) => (name === 'data-site-token' ? siteToken : null) },
		createElement: () => ({
			defer: false,
			src: '',
			attributes: {} as Record<string, string>,
			setAttribute(name: string, value: string) {
				this.attributes[name] = value;
			},
			addEventListener() {}
		}),
		head: { appendChild: (element: Appended) => appended.push(element) }
	};
	const navigation = Object.assign(new EventTarget(), { navigate() {} });
	const window = options.navigationApi === false ? {} : { navigation };
	const performance = { getEntriesByType: () => [{ name: href }] };
	new Function('window', 'document', 'location', 'performance', LOADER)(window, document, new URL(href), performance);
	return appended;
}

describe('rum-init.js', () => {
	it.each([
		'https://nntune.test/login',
		'https://nntune.test/signup',
		'https://nntune.test/auth/magic?token=synthetic',
		'https://nntune.test/signup#invite=synthetic',
		'https://nntune.test/search?q=jazz#main-content',
		'https://nntune.test/library',
		'https://nntune.test/admin/invites'
	])('starts one SPA beacon on %s', (href) => {
		const [beacon, ...rest] = load(href);
		expect(rest).toEqual([]);
		expect(beacon?.defer).toBe(true);
		expect(beacon.src).toBe(CLOUDFLARE_BEACON_SRC);
		expect(JSON.parse(beacon.attributes['data-cf-beacon'])).toEqual({ token: TOKEN, spa: true });
	});

	it('starts the beacon without the Navigation API', () => {
		expect(load('https://nntune.test/library', { navigationApi: false })).toHaveLength(1);
	});

	it('does nothing without a well-formed site token', () => {
		for (const token of [null, '', 'abc', `${TOKEN}"`]) {
			expect(load('https://nntune.test/', { token })).toEqual([]);
		}
	});
});
