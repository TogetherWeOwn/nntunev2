import { render } from 'svelte/server';
import { describe, expect, it } from 'vitest';
import Home from './+page.svelte';
import Signup from './signup/+page.svelte';
import { GET } from './manifest.webmanifest/+server';

function expectInviteOnlyCopy(copy: string) {
	expect(copy).toMatch(/invite-only/i);
	expect(copy).toMatch(/invite code/i);
	expect(copy).not.toMatch(/provider|Usenet|BYOP/i);
}

describe('public account-plan copy', () => {
	it('explains invite-only registration and offers sign-in, registration and lyrics contact links', () => {
		const { head, body } = render(Home);
		expectInviteOnlyCopy(head);
		expectInviteOnlyCopy(body);
		expect([...body.matchAll(/<a\b[^>]*\bhref="([^"]+)"/g)].map((match) => match[1])).toEqual([
			'/login',
			'/signup',
			'mailto:support@nntune.com'
		]);
	});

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

	it('describes account creation and plan selection in signup metadata without promising playback', () => {
		const { head } = render(Signup);
		const description = head.match(/<meta name="description" content="([^"]*)"/u)?.[1];
		expect(description).toMatch(/create your NNTune account/i);
		expect(description).toMatch(/choose an account plan/i);
		expect(description).not.toMatch(/listen|stream|provider|Usenet|BYOP/i);
	});

	it('keeps the install manifest aligned with invite-only registration', async () => {
		const response = await GET({} as never);
		expectInviteOnlyCopy((await response.json()).description);
	});
});
