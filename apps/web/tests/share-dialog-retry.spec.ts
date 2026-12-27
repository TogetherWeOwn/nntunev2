import { expect, test } from '@playwright/test';

const mbid = '40000000-0000-4000-8000-000000000001';
const song = {
	mbid, title: 'Harbor Song', artist: 'Rope Walk', artist_mbid: null, release_mbid: null, release: null,
	year: 2019, duration_ms: 120_000, art_url: null, available: true
};

test('Share says when it cannot open, and opens on a later press', async ({ page }) => {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
	await page.route(`**/v1/tracks/${mbid}`, (route) => route.fulfill({ json: song }));
	await page.goto(`/track/${mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: song.title })).toBeVisible();
	await page.waitForLoadState('networkidle');
	const share = async () => {
		await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
	};
	const dialog = page.getByRole('dialog', { name: `Share ${song.title}` });
	const failure = page.getByTestId('toast').filter({ hasText: 'We couldn’t open that. Try again, or reload the page.' });

	// The song page loads the dialog's styles with its own, so the code is what can fail. The message needs its own code.
	const assets = '**/_app/immutable/**';
	await page.route(assets, async (route) => {
		const response = await route.fetch();
		return (await response.text()).includes('Could not open sharing') ? route.abort() : route.fulfill({ response });
	});
	for (let attempt = 0; attempt < 2; attempt++) {
		const failed = page.waitForEvent('requestfailed', { timeout: 5_000 });
		await share();
		await failed;
		await expect(failure).toHaveCount(1);
		await expect(dialog).toHaveCount(0);
	}

	await page.unroute(assets);
	await share();
	await expect(dialog).toBeVisible();
	await expect(failure).toHaveCount(0);
	await dialog.getByRole('button', { name: 'Close', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await share();
	await expect(dialog).toBeVisible();
	expect(errors).toEqual([]);
});
