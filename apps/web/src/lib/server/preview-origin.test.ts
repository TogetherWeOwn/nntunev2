import { describe, expect, it } from 'vitest';
import { previewSiteOrigin } from './preview-origin.js';

describe('previewSiteOrigin', () => {
	it('accepts only a bare https workers.dev origin', () => {
		const site = 'https://ts-nntunev2-pr1-web.example.workers.dev';
		expect(previewSiteOrigin(site)).toBe(site);
		for (const value of [undefined, '', 'nonsense', 'http://a.workers.dev', 'https://nntune.com',
			'https://a.workers.dev.evil.example', `${site}/`, `${site}/library`, 'https://user@a.workers.dev']) {
			expect(previewSiteOrigin(value)).toBe('');
		}
	});
});
