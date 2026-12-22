import { expect, test, type Page } from '@playwright/test';
import { albums, tracks } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

// Glass Harbor is not in the catalogue. Its EP lists the same recording twice, so only a position tells the two apart.
const missing = tracks[2]!;
const release = albums[1]!;
const place = { medium_no: 2, track_no: 3 };
const song = { kind: 'recording', mbid: missing.mbid, release_mbid: release.release_mbid };
const listed = [missing, tracks[3]!, { ...missing, ...place }];

/** The catalogue mocks with the member's visibility choice, every request body sent, and two answers as the API gives
 * them: a missing song's page has its metadata with `available: false`, and a release alone is refused for a song it lists twice. */
async function open(page: Page, showUnavailable: boolean) {
	await installSearchMocks(page);
	const sent: unknown[] = [];
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: showUnavailable } }));
	await page.route(`**/v1/tracks/${missing.mbid}`, (route) => route.fulfill({ json: { ...missing, ...place, available: false } }));
	await page.route(`**/v1/release-groups/${release.mbid}*`, (route) => route.fulfill({ json: {
		album: release, tracks: listed
	} }));
	await page.route((url) => url.pathname === '/v1/me/mixes', (route) => route.fulfill({ json: {
		generated_for: '2026-12-09', week: '2026-W50', reason: null,
		mixes: [{ id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: '', tracks: [tracks[0], tracks[1]], missing: [{ ...missing, ...place }] }]
	} }));
	await page.route('**/v1/track-requests', (route) => {
		const body = route.request().postDataJSON() as Record<string, unknown>;
		sent.push(body);
		if (body.release_mbid === release.release_mbid && !body.place && listed.filter(({ mbid }) => mbid === body.mbid).length > 1)
			return route.fulfill({ status: 404, json: { code: 'not_found', message: 'Not found', retryable: false } });
		return route.fulfill({ status: 201, json: { id: 'req1', outcome: 'created', ...body, title: missing.title, artist_name: null } });
	});
	await page.route('**/v1/track-requests/release', (route) => route.fulfill({ json: {
		release: { mbid: release.release_mbid, title: release.title, artist_name: release.artist, year: release.year, available: false },
		tracks: listed.map(({ mbid, title, duration_ms, medium_no, track_no, available }) => ({ recording_mbid: mbid, title, duration_ms, medium_no, track_no, available }))
	} }));
	return sent;
}

for (const [surface, path, list, target] of [
	['album', `/album/${release.mbid}`, `${release.title} tracks`, { ...song, place }],
	['song page', `/track/${missing.mbid}`, null, { ...song, place }],
	['mix', '/made-for-you/daily-1', 'Not on NNTune yet', { ...song, place }]
] as const) {
	test(`Request on the ${surface} sends the recording, release and position it is listed on`, async ({ page }) => {
		const sent = await open(page, true);
		await page.goto(path);
		const scope = list ? page.getByRole('main').getByRole('list', { name: list }) : page.getByRole('main');
		await expect(scope.getByRole('button', { name: new RegExp(`Play ${missing.title}$`) })).toHaveCount(0);
		await scope.getByRole('button', { name: `Request ${missing.title}`, exact: true }).last().click();
		await expect(scope.getByRole('status').filter({ hasText: 'Requested' })).toHaveCount(1);
		expect(sent).toEqual([target]);
	});
}

// The artist API names the release of a missing song but not its position.
test('Request on the artist page sends the release alone when it lists the song once', async ({ page }) => {
	const sent = await open(page, true);
	const once = tracks[5]!;
	await page.goto(`/artist/${once.artist_mbid}`);
	const songs = page.getByRole('main').getByRole('list', { name: 'Popular tracks' });
	await songs.getByRole('button', { name: `Request ${once.title}`, exact: true }).click();
	await expect(songs.getByRole('status').filter({ hasText: 'Requested' })).toHaveCount(1);
	expect(sent).toEqual([{ kind: 'recording', mbid: once.mbid, release_mbid: once.release_mbid }]);
});

test('Request on the artist page asks which position when the release lists the song twice, and only the member who asked can answer', async ({ page }) => {
	const sent = await open(page, true);
	const songs = page.getByRole('main').getByRole('list', { name: 'Popular tracks' });
	const ask = songs.getByRole('button', { name: `Request ${missing.title}`, exact: true });
	const positions = page.getByRole('menuitem', { name: /^Request disc/ });
	await page.goto(`/artist/${missing.artist_mbid}`);
	await ask.click();
	await expect(positions).toHaveText([/disc 1, track 1/, /disc 2, track 3/]);
	await page.evaluate(() => {
		localStorage.setItem('nntune.auth.generation.v1', 'another-member');
		window.dispatchEvent(new StorageEvent('storage', { key: 'nntune.auth.generation.v1' }));
	});
	await expect(positions).toHaveCount(0);

	await page.goto(`/artist/${missing.artist_mbid}`);
	await ask.click();
	await positions.filter({ hasText: 'disc 2, track 3' }).click();
	await expect(songs.getByRole('status').filter({ hasText: 'Requested' })).toHaveCount(1);
	expect(sent.at(-1)).toEqual({ ...song, place });
});

test('a song the member already asked for elsewhere says the earlier request is still open, and says it only for that refusal and that member', async ({ page }) => {
	await open(page, true);
	let refusal = 'an earlier shared request is still open';
	await page.route('**/v1/track-requests', (route) => route.fulfill({ status: 409, json: { code: 'conflict', message: refusal, retryable: false } }));
	await page.goto(`/album/${release.mbid}`);
	const songs = page.getByRole('main').getByRole('list', { name: `${release.title} tracks` });
	const ask = songs.getByRole('button', { name: `Request ${missing.title}`, exact: true }).last();
	await ask.click();
	await expect(songs.getByRole('alert')).toHaveText('An earlier shared request is still open.');
	await expect(songs.getByRole('status')).toHaveCount(0);
	const inRow = () => songs.getByRole('alert').evaluate((message) => {
		const [text, row] = [message, message.closest('li')!].map((part) => part.getBoundingClientRect());
		return text!.left >= row!.left && text!.right <= row!.right;
	});
	expect(await inRow()).toBe(true);
	await page.setViewportSize({ width: 390, height: 844 });
	expect(await inRow()).toBe(true);
	await expect(songs.getByText(missing.title, { exact: true }).last()).toBeVisible();

	refusal = 'already available';
	await ask.click();
	await expect(songs.getByRole('alert')).toHaveText('The request wasn’t sent. Try again.');

	refusal = 'an earlier shared request is still open';
	await ask.click();
	await expect(songs.getByRole('alert')).toHaveText('An earlier shared request is still open.');
	await page.evaluate(() => {
		localStorage.setItem('nntune.auth.generation.v1', 'another-member');
		window.dispatchEvent(new StorageEvent('storage', { key: 'nntune.auth.generation.v1' }));
	});
	await expect(page.getByRole('alert').filter({ hasText: 'An earlier shared request' })).toHaveCount(0);
});

test('with songs we don’t have hidden, no surface lists or offers the missing song, even by direct link', async ({ page }) => {
	const sent = await open(page, false);
	for (const [path, list] of [
		['/search?q=Glass&type=songs', 'Songs'],
		['/search?q=quiet+water+tonight&type=lyrics', 'Lyrics match'],
		[`/album/${release.mbid}`, `${release.title} tracks`],
		[`/artist/${missing.artist_mbid}`, 'Popular tracks'],
		['/made-for-you/daily-1', 'Daily Mix 1 tracks']
	] as const) {
		await page.goto(path);
		await expect(page.getByRole('main').getByRole('list', { name: list }).getByRole('listitem').first()).toBeVisible();
		// The EP's other song links its album, also called Glass Harbor, so look for the missing song's own row.
		await expect(page.getByRole('main').getByRole('button', { name: `More options for ${missing.title}`, exact: true })).toHaveCount(0);
		await expect(page.getByRole('main').getByRole('button', { name: `Request ${missing.title}`, exact: true })).toHaveCount(0);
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

test('Request on a shared song sends the recording, release and position it is listed on', async ({ page }) => {
	const sent = await open(page, true);
	await openShare(page);
	await page.getByRole('main').getByRole('button', { name: `Request ${missing.title}` }).click();
	await expect(page.getByRole('main').getByRole('status').filter({ hasText: 'Requested' }).first()).toBeVisible();
	expect(sent).toEqual([{ ...song, place }]);
});

test('with songs we don’t have hidden, a shared missing song says so and offers no Request', async ({ page }) => {
	const sent = await open(page, false);
	await openShare(page);
	await expect(page.getByText('You’ve chosen to hide songs we don’t have.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Change this in Settings' })).toHaveAttribute('href', '/settings');
	await expect(page.getByRole('button', { name: /^Request/ })).toHaveCount(0);
	expect(sent).toEqual([]);
});
