import { describe, expect, it } from 'vitest';
import { embedDocument, embedPolicy } from './embed-html.js';

describe('embed card', () => {
	it('escapes catalogue text, carries no script and lets only its own style run', () => {
		const html = embedDocument(
			{ label: 'Song', title: '"><script>alert(1)</script>', line: 'Song · <b>x</b>', description: '', art: '/v1/art/placeholder' },
			'https://nntune.com/s/track/x',
			'n0nce'
		);
		expect(html).not.toContain('<script');
		expect(html).not.toContain('<b>');
		expect(html).toContain('&lt;script&gt;');
		expect(html).toContain('<style nonce="n0nce">');
		expect(embedPolicy('n0nce')).toBe("default-src 'none'; style-src 'nonce-n0nce'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors *");
	});
});
