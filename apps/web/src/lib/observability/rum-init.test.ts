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
	onload?: () => void;
}

type PushState = (state: unknown, title: string, url?: string | null) => void;

interface Loaded {
	appended: Appended[];
	navigation: EventTarget;
	history: { pushState: PushState };
	pushed: string[];
}

function loadWindow(href: string, options: { navigation?: string; token?: string | null } = {}): Loaded {
	const appended: Appended[] = [];
	const pushed: string[] = [];
	const navigation = new EventTarget();
	const history = { pushState: ((_state, _title, url) => void pushed.push(`page:${url}`)) as PushState };
	const siteToken = options.token === undefined ? TOKEN : options.token;
	const document = {
		currentScript: { getAttribute: (name: string) => (name === 'data-site-token' ? siteToken : null) },
		createElement: () => {
			const element: Appended & {
				setAttribute(name: string, value: string): void;
				addEventListener(type: string, listener: () => void): void;
			} = {
				defer: false,
				src: '',
				attributes: {},
				setAttribute(name, value) {
					element.attributes[name] = value;
				},
				addEventListener(type, listener) {
					if (type === 'load') element.onload = listener;
				}
			};
			return element;
		},
		head: { appendChild: (element: Appended) => appended.push(element) }
	};
	const performance = {
		getEntriesByType: (type: string) => (type === 'navigation' ? [{ name: options.navigation ?? href }] : [])
	};
	const window = { navigation, history };
	new Function('window', 'document', 'location', 'performance', LOADER)(window, document, new URL(href), performance);
	return { appended, navigation, history, pushed };
}

function load(href: string, options: { navigation?: string; token?: string | null } = {}): Appended[] {
	return loadWindow(href, options).appended;
}

// Simulates the beacon's Navigation API listener, added after the loader's.
function beaconSeesNavigation(navigation: EventTarget, destination: string): boolean {
	let seen = false;
	const listener = () => {
		seen = true;
	};
	navigation.addEventListener('navigate', listener);
	const event = Object.assign(new Event('navigate'), { destination: { url: destination } });
	navigation.dispatchEvent(event);
	navigation.removeEventListener('navigate', listener);
	return seen;
}

describe('rum-init.js', () => {
	it('starts the beacon with the site token and SPA tracking', () => {
		const [beacon, ...rest] = load('https://nntune.test/search?q=jazz');
		expect(rest).toEqual([]);
		expect(beacon.defer).toBe(true);
		expect(beacon.src).toBe(CLOUDFLARE_BEACON_SRC);
		expect(JSON.parse(beacon.attributes['data-cf-beacon'])).toEqual({ token: TOKEN, spa: true });
	});

	it('starts the beacon on a page opened at an ordinary anchor', () => {
		expect(load('https://nntune.test/search#main-content')).toHaveLength(1);
		const { navigation } = loadWindow('https://nntune.test/search');
		expect(beaconSeesNavigation(navigation, 'https://nntune.test/search#main-content')).toBe(true);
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

	it('keeps same-document credential navigations away from the beacon', () => {
		const { navigation } = loadWindow('https://nntune.test/signup');
		expect(beaconSeesNavigation(navigation, 'https://nntune.test/signup#invite=synthetic')).toBe(false);
		expect(beaconSeesNavigation(navigation, 'https://nntune.test/auth/magic?token=synthetic')).toBe(false);
		expect(beaconSeesNavigation(navigation, 'https://nntune.test/library')).toBe(true);
	});

	it('routes credential pushState calls around the beacon wrapper', () => {
		const { appended, history, pushed } = loadWindow('https://nntune.test/signup');
		const page = history.pushState;
		// Where the Navigation API is missing, the beacon wraps pushState on load.
		history.pushState = (state, title, url) => {
			pushed.push(`beacon:${url}`);
			page(state, title, url);
		};
		appended[0].onload?.();
		history.pushState(null, '', '/signup#invite=synthetic');
		history.pushState(null, '', '/library');
		expect(pushed).toEqual(['page:/signup#invite=synthetic', 'beacon:/library', 'page:/library']);
	});

	it('does nothing without a well-formed site token', () => {
		for (const token of [null, '', 'abc', `${TOKEN}"`]) {
			expect(load('https://nntune.test/', { token })).toEqual([]);
		}
	});
});
