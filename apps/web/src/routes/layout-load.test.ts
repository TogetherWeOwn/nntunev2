import { describe, expect, it } from 'vitest';
import AppPlayer from '#lib/player/AppPlayer.svelte';
import { load } from './+layout.js';

type LoadEvent = Parameters<typeof load>[0];

async function playerFor(id: string | null) {
	const result = await load({ route: { id } } as LoadEvent);
	return (result as { shellPlayer: unknown }).shellPlayer;
}

describe('root layout load (route split)', () => {
	it('loads the app player for every signed-in app route', async () => {
		for (const id of ['/home', '/library', '/now-playing', '/account/billing', '/admin/invites']) {
			expect(await playerFor(id), id).toBe(AppPlayer);
		}
	});

	it('never loads the player for public or not-found pages', async () => {
		for (const id of ['/', '/login', '/signup', '/pricing', '/demo/player', '/auth/magic', null]) {
			expect(await playerFor(id), String(id)).toBeNull();
		}
	});
});
