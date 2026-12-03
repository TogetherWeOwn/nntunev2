import { describe, expect, it } from 'vitest';

import { CLOUDFLARE_BEACON_SRC, webAnalyticsBeacon, withWebAnalytics } from './web-analytics.js';

// Low-entropy synthetic site token: 32 lowercase hex characters.
const TOKEN = 'ab'.repeat(16);
const PAGE = '<html><head><title>x</title></head><body></body></html>';

describe('webAnalyticsBeacon', () => {
	it('emits nothing without a well-formed site token', () => {
		for (const token of [undefined, '', '   ', 'abc', TOKEN.toUpperCase(), `${TOKEN}0`, `${TOKEN}'><script>`]) {
			expect(webAnalyticsBeacon(token)).toBe('');
		}
	});

	it('emits the deferred beacon with SPA tracking for a site token', () => {
		expect(webAnalyticsBeacon(` ${TOKEN} `)).toBe(
			`<script defer fetchpriority="low" src="${CLOUDFLARE_BEACON_SRC}" data-cf-beacon='{"token":"${TOKEN}","spa":true}'></script>`
		);
	});
});

describe('withWebAnalytics', () => {
	it('leaves pages untouched when the beacon is off', () => {
		expect(withWebAnalytics(PAGE, '')).toBe(PAGE);
	});

	it('inserts the beacon once, before the closing head tag', () => {
		const beacon = webAnalyticsBeacon(TOKEN);
		const html = withWebAnalytics(PAGE, beacon);
		expect(html).toBe(PAGE.replace('</head>', `${beacon}</head>`));
		expect(html.split(CLOUDFLARE_BEACON_SRC)).toHaveLength(2);
	});

	it('ignores chunks without a head', () => {
		expect(withWebAnalytics('<main></main>', webAnalyticsBeacon(TOKEN))).toBe('<main></main>');
	});
});
