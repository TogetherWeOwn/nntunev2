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
	listeners: Record<string, () => void>;
}

interface FakeNavigation extends EventTarget {
	navigate(url: string, options: { history: string }): void;
	replayed: { url: string; history: string }[];
}

interface Loaded {
	appended: Appended[];
	navigation: FakeNavigation;
}

function fakeNavigation(): FakeNavigation {
	const target = new EventTarget() as FakeNavigation;
	target.replayed = [];
	target.navigate = (url, options) => void target.replayed.push({ url, history: options.history });
	return target;
}

function loadWindow(
	href: string,
	options: { navigation?: string; token?: string | null; navigationApi?: boolean } = {}
): Loaded {
	const appended: Appended[] = [];
	const navigation = fakeNavigation();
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
				listeners: {},
				setAttribute(name, value) {
					element.attributes[name] = value;
				},
				addEventListener(type, listener) {
					element.listeners[type] = listener;
				}
			};
			return element;
		},
		head: { appendChild: (element: Appended) => appended.push(element) }
	};
	const performance = {
		getEntriesByType: (type: string) => (type === 'navigation' ? [{ name: options.navigation ?? href }] : [])
	};
	const window = options.navigationApi === false ? {} : { navigation };
	new Function('window', 'document', 'location', 'performance', LOADER)(window, document, new URL(href), performance);
	return { appended, navigation };
}

function load(href: string, options: { navigation?: string; token?: string | null; navigationApi?: boolean } = {}): Appended[] {
	return loadWindow(href, options).appended;
}

// Dispatches a navigation and reports whether a listener added after the
// loader's (as the beacon's is) received it, and whether it was cancelled.
function navigate(navigation: EventTarget, destination: string): { beaconSaw: boolean; cancelled: boolean } {
	let beaconSaw = false;
	const listener = () => {
		beaconSaw = true;
	};
	navigation.addEventListener('navigate', listener);
	const event = Object.assign(new Event('navigate', { cancelable: true }), {
		destination: { url: destination },
		navigationType: 'push'
	});
	navigation.dispatchEvent(event);
	navigation.removeEventListener('navigate', listener);
	return { beaconSaw, cancelled: event.defaultPrevented };
}

const INVITE = 'https://nntune.test/signup#invite=synthetic';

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

	it('holds a credential navigation until the beacon has started, then replays it', () => {
		for (const outcome of ['load', 'error']) {
			const { appended, navigation } = loadWindow('https://nntune.test/signup');
			expect(navigate(navigation, INVITE)).toEqual({ beaconSaw: false, cancelled: true });
			expect(navigation.replayed).toEqual([]);
			appended[0].listeners[outcome]();
			expect(navigation.replayed).toEqual([{ url: INVITE, history: 'push' }]);
		}
	});

	it('keeps credential navigations away from a running beacon', () => {
		const { appended, navigation } = loadWindow('https://nntune.test/signup');
		appended[0].listeners.load();
		expect(navigate(navigation, INVITE)).toEqual({ beaconSaw: false, cancelled: false });
		expect(navigate(navigation, 'https://nntune.test/auth/magic?token=synthetic')).toEqual({
			beaconSaw: false,
			cancelled: false
		});
		expect(navigate(navigation, 'https://nntune.test/library')).toEqual({ beaconSaw: true, cancelled: false });
		expect(navigate(navigation, 'https://nntune.test/search#main-content')).toEqual({ beaconSaw: true, cancelled: false });
	});

	it('starts no beacon without the Navigation API', () => {
		expect(load('https://nntune.test/library', { navigationApi: false })).toEqual([]);
	});

	it('does nothing without a well-formed site token', () => {
		for (const token of [null, '', 'abc', `${TOKEN}"`]) {
			expect(load('https://nntune.test/', { token })).toEqual([]);
		}
	});
});
