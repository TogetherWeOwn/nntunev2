import { describe, expect, it } from 'vitest';
import AppPlayer from '#lib/player/AppPlayer.svelte';
import { registerAppPlayerMount } from '#lib/player/mountedAppPlayer.js';
import { load } from './+layout.js';

type LoadEvent = Parameters<typeof load>[0];

async function playerFor(id: string | null) {
	const result = await load({ route: { id } } as LoadEvent);
	return (result as { shellPlayer: unknown }).shellPlayer;
}

describe('root layout load (route split)', () => {
	it('loads the player on cold entry only for routes that use its context', async () => {
		for (const id of ['/library', '/now-playing']) {
			expect(await playerFor(id), id).toBe(AppPlayer);
		}
		for (const id of ['/home', '/library/liked', '/library/recent', '/account/billing', '/admin/invites']) {
			expect(await playerFor(id), id).toBeNull();
		}
	});

	it('retains the mounted player across member routes until it unmounts', async () => {
		const unregister = registerAppPlayerMount();
		try {
			for (const id of ['/home', '/account/billing', '/search']) {
				expect(await playerFor(id), id).toBe(AppPlayer);
			}
			expect(await playerFor('/login')).toBeNull();
			expect(await playerFor(null)).toBeNull();
		} finally {
			unregister();
		}
		expect(await playerFor('/home')).toBeNull();
	});

	it('never loads the player for public or not-found pages', async () => {
		for (const id of ['/', '/login', '/signup', '/pricing', '/demo/player', '/auth/magic', null]) {
			expect(await playerFor(id), String(id)).toBeNull();
		}
	});
});
