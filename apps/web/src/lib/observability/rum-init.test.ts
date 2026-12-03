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

function load(href: string, options: { navigation?: string; token?: string | null } = {}): Appended[] {
	const appended: Appended[] = [];
	const siteToken = options.token === undefined ? TOKEN : options.token;
	const document = {
		currentScript: { getAttribute: (name: string) => (name === 'data-site-token' ? siteToken : null) },
		createElement: () => {
			const element: Appended & { setAttribute(name: string, value: string): void } = {
				defer: false,
				src: '',
				attributes: {},
				setAttribute(name, value) {
					element.attributes[name] = value;
				}
			};
			return element;
		},
		head: { appendChild: (element: Appended) => appended.push(element) }
	};
	const performance = {
		getEntriesByType: (type: string) => (type === 'navigation' ? [{ name: options.navigation ?? href }] : [])
	};
	new Function('document', 'location', 'performance', LOADER)(document, new URL(href), performance);
	return appended;
}

describe('rum-init.js', () => {
	it('starts the beacon with the site token and SPA tracking', () => {
		const [beacon, ...rest] = load('https://nntune.test/search?q=jazz');
		expect(rest).toEqual([]);
		expect(beacon.defer).toBe(true);
		expect(beacon.src).toBe(CLOUDFLARE_BEACON_SRC);
		expect(JSON.parse(beacon.attributes['data-cf-beacon'])).toEqual({ token: TOKEN, spa: true });
	});

	it('leaves a document opened from a magic link without the beacon', () => {
		expect(load('https://nntune.test/auth/magic?token=synthetic')).toEqual([]);
		// The page scrubs its address bar; the navigation entry keeps the link.
		expect(load('https://nntune.test/auth/magic', { navigation: 'https://nntune.test/auth/magic?token=synthetic' })).toEqual([]);
	});

	it('leaves a document opened from an invite link without the beacon', () => {
		expect(load('https://nntune.test/signup#invite=synthetic')).toEqual([]);
		expect(load('https://nntune.test/signup', { navigation: 'https://nntune.test/signup#invite=synthetic' })).toEqual([]);
	});

	it('does nothing without a well-formed site token', () => {
		for (const token of [null, '', 'abc', `${TOKEN}"`]) {
			expect(load('https://nntune.test/', { token })).toEqual([]);
		}
	});
});
