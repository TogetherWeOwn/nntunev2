import { describe, expect, it } from 'vitest';
import AppPlayer from '#lib/player/AppPlayer.svelte';
import { load } from './+layout.js';

type LoadEvent = Parameters<typeof load>[0];

async function playerFor(id: string | null) {
	const result = await load({ route: { id } } as LoadEvent);
	return (result as { shellPlayer: unknown }).shellPlayer;
}

describe('root layout load (route split)', () => {
	it('loads the player for routes that use its context during rendering', async () => {
		for (const id of ['/library', '/now-playing']) {
			expect(await playerFor(id), id).toBe(AppPlayer);
		}
	});

	it('leaves other member routes to the shell after loading the player', async () => {
		await playerFor('/library');
		for (const id of ['/home', '/search', '/library/liked', '/library/recent', '/account/billing', '/admin/invites']) {
			expect(await playerFor(id), id).toBeNull();
		}
	});

	it('never loads the player for public or not-found pages', async () => {
		for (const id of ['/', '/login', '/signup', '/pricing', '/demo/player', '/auth/magic', null]) {
			expect(await playerFor(id), String(id)).toBeNull();
		}
	});
});
