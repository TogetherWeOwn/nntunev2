import { expect, test, type Page } from '@playwright/test';

const SNAPSHOT_KEY = 'nntune.library.snapshot.v1';
const AUTH_CONTEXT_KEY = 'nntune.library.auth-context.v1';

const DUPLICATE_ROWS = [
	{ id: 'track-dup-1', title: 'First Copy Song', artist: 'Dup Artist' },
	{ id: 'track-dup-2', title: 'Second Song' },
	{ id: 'track-dup-1', title: 'Conflicting Duplicate Title', artist: 'Other Artist' },
	{ id: 'track-dup-2', title: 'Second Song Again' }
];

function watchPageErrors(page: Page): Error[] {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	return errors;
}

test('a seeded duplicate snapshot is still not rendered before the session is verified (control)', async ({
	page
}) => {
	// Duplicate normalization must not change auth/storage isolation: a
	// pre-seeded snapshot (duplicates included) stays hidden while the
	// first fetch cannot verify the session. Snapshot-row uniqueness
	// itself is pinned in cache.duplicate-ids.test.ts, because after a
	// verified load this page serves its in-memory snapshot first.
	const pageErrors = watchPageErrors(page);
	await page.addInitScript(
		({ key, contextKey, snapshot }) => {
			const context = 'duplicate-snapshot-account';
			window.sessionStorage.setItem(contextKey, context);
			window.sessionStorage.setItem(`${key}.${context}`, JSON.stringify(snapshot));
		},
		{
			key: SNAPSHOT_KEY,
			contextKey: AUTH_CONTEXT_KEY,
			snapshot: { savedAt: '2026-10-15T11:00:00.000Z', items: DUPLICATE_ROWS }
		}
	);
	await page.route('**/api/library', (route) => route.abort('failed'));

	await page.goto('/library/tracks');

	await expect(page.getByRole('alert')).toContainText(/not reachable/i);
	await expect(page.getByTestId('library-list')).toHaveCount(0);
	await expect(page.getByTestId('library-stale-badge')).toHaveCount(0);
	expect(pageErrors).toEqual([]);
});
