import { describe, expect, it } from 'vitest';

import { RUM_LOADER_SRC, webAnalyticsBeacon, withWebAnalytics } from './web-analytics.js';

// Low-entropy synthetic site token: 32 lowercase hex characters.
const TOKEN = 'ab'.repeat(16);
const PAGE = '<html><head><title>x</title></head><body></body></html>';

describe('webAnalyticsBeacon', () => {
	it('emits nothing without a well-formed site token', () => {
		for (const token of [undefined, '', '   ', 'abc', TOKEN.toUpperCase(), `${TOKEN}0`, `${TOKEN}'><script>`]) {
			expect(webAnalyticsBeacon(token)).toBe('');
		}
	});

	it('emits the deferred same-origin loader for a site token', () => {
		expect(webAnalyticsBeacon(` ${TOKEN} `)).toBe(
			`<script defer src="${RUM_LOADER_SRC}" data-site-token="${TOKEN}"></script>`
		);
	});
});

describe('withWebAnalytics', () => {
	it('inserts the beacon once, before the closing head tag', () => {
		const beacon = webAnalyticsBeacon(TOKEN);
		expect(withWebAnalytics(PAGE, beacon)).toBe(PAGE.replace('</head>', `${beacon}</head>`));
		expect(withWebAnalytics('<main></main>', beacon)).toBe('<main></main>');
		expect(withWebAnalytics(PAGE, '')).toBe(PAGE);
	});
});
