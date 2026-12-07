import { render } from 'svelte/server';
import { describe, expect, it } from 'vitest';
import Home from './+page.svelte';
import Signup from './signup/+page.svelte';
import { GET } from './manifest.webmanifest/+server';

describe('public account-plan copy', () => {
	it('publishes the lyrics removal procedure in the public terms', () => {
		const { body } = render(Home);
		const terms = body.match(/<section[^>]*id="lyrics-terms"[^>]*>[\s\S]*?<\/section>/)?.[0] ?? '';
		expect(terms).toContain('Lyrics terms');
		expect(terms).toMatch(
			/Lyrics are community-submitted\. Rights holders can ask us to remove lyrics at\s+<a href="mailto:support@nntune\.com">support@nntune\.com<\/a>\./
		);
		expect(terms).toContain('Include the track title and artist');
		expect(terms).not.toMatch(/lrclib/i);
	});
});
