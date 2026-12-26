import { expect, test, type Page, type Route } from '@playwright/test';
import { mockVisualApi, visualBinding, visualRelease } from './fixtures/signed-in-visual.js';

const [LOW, HIGH] = ['AbCdEfGhIjKlMnOpQrStUv', 'BbCdEfGhIjKlMnOpQrStUv'];
const song = (id: string, title: string, over: object = {}) => ({
	id, mbid: '7a1c0e1e-0000-4000-8000-0000000000a1', title, artist_name: null, kind: 'recording', status: 'open',
	created_at: 1_891_000_000, resolved_at: null, supporters: 1, revision: 0, reopened: false,
	wanted: [{ release_mbid: visualRelease.mbid, place: null, published: false, edition: null }], ...over
});

/** Opens the page on a queue that `read` answers; it returns undefined to fail the read. */
async function open(page: Page, read: () => object[] | undefined) {
	await mockVisualApi(page);
	await page.route('**/v1/admin/plan-features', (route) => route.fulfill({ json: { session_binding: visualBinding, plans: [] } }));
	await page.route('**/v1/admin/track-requests', (route) => {
		const requests = read();
		return route.fulfill(requests ? { json: { session_binding: visualBinding, requests } } : { status: 503, json: {} });
	});
	await page.goto('/admin/track-requests');
}

test('the picker keeps its request, files and result while an album is being published', async ({ page }) => {
	let reads = 0;
	await open(page, () => { reads++; return [song(LOW, 'Low Water'), song(HIGH, 'High Water')]; });
	const release = visualRelease.mbid;
	await page.route('**/v1/admin/albums/identify', (route) => route.fulfill({ json: { files: [], releases: [{
		release, title: 'Harbor Echoes', artist: null, year: null,
		tracks: [{ disc: 1, track: 1, title: 'Low Water', recording: song(LOW, '').mbid, length_ms: null, original: true }]
	}] } }));
	await page.route(`**/v1/admin/albums/${release}/**`, (route) => route.fulfill({ json: { release, disc: 1, track: 1, state: 'held' } }));
	const publication = Promise.withResolvers<Route>();
	await page.route(`**/v1/admin/albums/${release}/complete`, (route) => publication.resolve(route));

	await page.getByRole('button', { name: 'Upload album: Low Water' }).click();
	await page.locator('input[type=file]').first().setInputFiles({ name: '1.flac', mimeType: 'audio/flac', buffer: Buffer.from('not audio') });
	await page.getByRole('radio', { name: 'Harbor Echoes' }).check();
	await page.getByLabel('File for Disc 1 track 1').selectOption('1.flac');
	await page.getByLabel('This is the edition I have').check();
	await page.getByRole('button', { name: 'Publish album' }).click();
	const answer = await publication.promise;

	const [other, none] = [page.getByRole('button', { name: 'Upload album: High Water' }), page.getByRole('button', { name: 'Upload without a request' })];
	for (const button of [other, none]) await button.click({ force: true });
	await expect(page.getByText('For the request “Low Water”')).toBeVisible();
	const before = reads;
	await answer.fulfill({ json: { release, tracks: 1, fulfilled: [], open: [], reopened: [] } });
	await expect(page.getByText('The album is playable: 1 track.')).toBeVisible();
	await expect(page.getByLabel('File for Disc 1 track 1')).toHaveValue('0');
	await expect.poll(() => reads).toBe(before + 1);

	await other.click();
	await expect(page.getByText('For the request “High Water”')).toBeVisible();
});

test('a reopened song is not said to have nobody waiting until the queue is read again', async ({ page }) => {
	let queue: object[] | undefined = [song(LOW, 'Low Water', { status: 'fulfilled', resolved_at: 1_891_000_001, wanted: [] })];
	await open(page, () => queue);
	await page.route(`**/v1/admin/track-requests/${LOW}`, (route) => {
		queue = undefined;
		return route.fulfill({ json: { id: LOW, status: 'open', previous_status: 'fulfilled' } });
	});
	await page.getByRole('button', { name: 'Reopen: Low Water' }).click();
	await expect(page.getByText('Couldn’t refresh the queue.')).toBeVisible();
	await expect(page.getByRole('cell', { name: 'Open', exact: true })).toBeVisible();
	await expect(page.getByText('Nobody is waiting for this song.')).toBeHidden();

	queue = [song(LOW, 'Low Water', { wanted: [] })];
	await page.reload();
	await expect(page.getByText('Nobody is waiting for this song.')).toBeVisible();
});
