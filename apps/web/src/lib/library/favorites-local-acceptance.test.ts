import { afterEach, describe, expect, it, vi } from 'vitest';

import {
	invalidateLibraryCache,
	LIBRARY_AUTH_CONTEXT_KEY,
	type SnapshotStorage
} from './cache.js';

const FAVORITES_KEY_BASE = 'nntune.library.favorites.v1';

function scopedFavoritesKey(context: string): string {
	return `${FAVORITES_KEY_BASE}.${context}`;
}

function memoryStorage(seed: Record<string, string> = {}): SnapshotStorage {
	const map = new Map(Object.entries(seed));
	return {
		getItem: (key) => map.get(key) ?? null,
		setItem: (key, value) => {
			map.set(key, value);
		},
		removeItem: (key) => {
			map.delete(key);
		}
	};
}

function installWindow(): { session: SnapshotStorage; local: SnapshotStorage } {
	const session = memoryStorage();
	const local = memoryStorage();
	vi.stubGlobal('window', { sessionStorage: session, localStorage: local });
	return { session, local };
}

describe('favorites auth-boundary clearing', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	it('[FAV-U01] crossing the auth boundary clears the scoped favorites key', async () => {
		const { session, local } = installWindow();
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
		local.setItem(scopedFavoritesKey('account-a'), JSON.stringify(['track-a', 'track-b']));

		await invalidateLibraryCache();

		expect(
			local.getItem(scopedFavoritesKey('account-a')),
			'scoped favorites must not survive the auth boundary'
		).toBeNull();
		expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
	});

	it('[FAV-U02] crossing the auth boundary clears the legacy unscoped favorites key', async () => {
		const { session, local } = installWindow();
		session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
		local.setItem(FAVORITES_KEY_BASE, JSON.stringify(['track-legacy']));

		await invalidateLibraryCache();

		expect(
			local.getItem(FAVORITES_KEY_BASE),
			'legacy unscoped favorites must not survive the auth boundary'
		).toBeNull();
		expect(session.getItem(LIBRARY_AUTH_CONTEXT_KEY)).toBeNull();
	});
});
