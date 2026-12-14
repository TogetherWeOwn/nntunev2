import { expect, test, type Page } from '@playwright/test';
import { albums, tracks } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

// Glass Harbor is not in the catalogue; it sits on the Glass Harbor EP.
const missing = tracks[2]!;
const release = albums[1]!;

/** The catalogue mocks with the member's visibility choice, every request body sent, and a song page lookup that
 * answers a missing song as the API does: its metadata with `available: false`. */
async function open(page: Page, showUnavailable: boolean) {
	await installSearchMocks(page);
	const sent: unknown[] = [];
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: showUnavailable } }));
	await page.route(`**/v1/tracks/${missing.mbid}`, (route) => route.fulfill({ json: { ...missing, available: false } }));
	await page.route('**/v1/track-requests', (route) => {
		const body = route.request().postDataJSON() as { kind: string; mbid: string; release_mbid?: string };
		sent.push(body);
		return route.fulfill({ status: 201, json: { id: 'req1', outcome: 'created', ...body, release_mbid: body.release_mbid ?? null, title: missing.title, artist_name: null } });
	});
	return sent;
}

const surfaces = [
	['search', '/search?q=Glass&type=songs', 'Songs'],
	['lyrics', '/search?q=quiet+water+tonight&type=lyrics', 'Lyrics match'],
	['album', `/album/${release.mbid}`, `${release.title} tracks`],
	['song page', `/track/${missing.mbid}`, null]
] as const;

for (const [surface, path, list] of surfaces) {
	test(`Request on the ${surface} sends the recording and the release it was found on`, async ({ page }) => {
		const sent = await open(page, true);
		await page.goto(path);
		const scope = list ? page.getByRole('main').getByRole('list', { name: list }) : page.getByRole('main');
		await expect(scope.getByRole('button', { name: new RegExp(`Play ${missing.title}$`) })).toHaveCount(0);
		await scope.getByRole('button', { name: `Request ${missing.title}` }).first().click();
		await expect(scope.getByRole('status').filter({ hasText: 'Requested' }).first()).toBeVisible();
		await expect(page.getByText('The request wasn’t sent')).toHaveCount(0);
		expect(sent).toEqual([{ kind: 'recording', mbid: missing.mbid, release_mbid: release.release_mbid }]);
	});
}

test('with songs we don’t have hidden, no surface lists or offers the missing song, even by direct link', async ({ page }) => {
	const sent = await open(page, false);
	for (const [, path, list] of surfaces.slice(0, 3)) {
		await page.goto(path);
		const rows = page.getByRole('main').getByRole('list', { name: list });
		await expect(rows.getByRole('listitem').first()).toBeVisible();
		// The EP's other song links its album, also called Glass Harbor, so look for the missing song's own row.
		await expect(rows.getByRole('button', { name: `More options for ${missing.title}`, exact: true })).toHaveCount(0);
		await expect(rows.getByRole('button', { name: `Request ${missing.title}`, exact: true })).toHaveCount(0);
	}
	await page.goto(`/track/${missing.mbid}`);
	await expect(page.getByRole('heading', { name: 'This song isn’t on NNTune yet' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Change this in Settings' })).toHaveAttribute('href', '/settings');
	await expect(page.getByRole('button', { name: /^Request/ })).toHaveCount(0);
	expect(sent).toEqual([]);
});

/** The share page reads its song on the server, where browser mocks cannot reach, so open it by client navigation
 * and answer only its page data, encoded as SvelteKit's flat devalue array. */
async function openShare(page: Page) {
	const flat: unknown[] = [];
	const encode = (value: unknown): number => {
		const index = flat.push(null) - 1;
		flat[index] = Array.isArray(value) ? value.map(encode)
			: value !== null && typeof value === 'object' ? Object.fromEntries(Object.entries(value).map(([key, item]) => [key, encode(item)]))
			: value;
		return index;
	};
	const path = `/s/track/${missing.mbid}`;
	const card = { label: 'Song', title: missing.title, line: `Song · ${missing.artist}`, description: '', art: null };
	encode({ kind: 'track', id: missing.mbid, mbid: missing.mbid, title: missing.title, card,
		meta: { title: `${missing.title} — NNTune`, canonical: path, named: [], og: [] }, open: `/track/${missing.mbid}` });
	await page.route(`**${path}/__data.json*`, async (route) => {
		const body = await (await route.fetch()).json() as { nodes: unknown[] };
		body.nodes[body.nodes.length - 1] = { type: 'data', data: flat, uses: {} };
		await route.fulfill({ json: body });
	});
	await page.goto('/search');
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.firstElementChild!.append(link); // inside SvelteKit's container, so the router takes the click
		link.click();
	}, path);
	await expect(page.getByRole('heading', { level: 1, name: missing.title })).toBeVisible();
}

test('Request on a shared song sends the recording and the release it was shared from', async ({ page }) => {
	const sent = await open(page, true);
	await openShare(page);
	await page.getByRole('main').getByRole('button', { name: /^Request (this|Glass Harbor)$/ }).click();
	await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Requested' }).first()).toBeVisible();
	expect(sent).toEqual([{ kind: 'recording', mbid: missing.mbid, release_mbid: release.release_mbid }]);
});

test('with songs we don’t have hidden, a shared missing song says so and offers no Request', async ({ page }) => {
	const sent = await open(page, false);
	await openShare(page);
	await expect(page.getByText('You’ve chosen to hide songs we don’t have.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Change this in Settings' })).toHaveAttribute('href', '/settings');
	await expect(page.getByRole('button', { name: /^Request/ })).toHaveCount(0);
	expect(sent).toEqual([]);
});
