import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { albums, artists, publicPlaylists, tracks } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

const box = (page: Page) => page.getByTestId('shell-topbar').getByRole('searchbox', { name: 'Search', exact: true });
const historyLength = (page: Page) => page.evaluate(() => history.length);

test('typing in the top bar updates the URL and the whole results page live, in one history entry', async ({ page }) => {
	await installSearchMocks(page);
	const searches: string[] = [];
	page.on('request', (request) => { if (new URL(request.url()).pathname === '/v1/search') searches.push(new URL(request.url()).search); });
	await page.goto('/search');
	const main = page.getByRole('main');
	await expect(main.getByRole('heading', { name: 'Albums in your library' })).toBeVisible();
	const entries = await historyLength(page);

	await box(page).pressSequentially('Fjord', { delay: 30 });
	await expect(page).toHaveURL('/search?q=Fjord');
	await expect(main.getByRole('status')).toHaveText('7 results for “Fjord”.');
	await expect(page.getByRole('listbox')).toHaveCount(0);
	await expect(box(page)).toBeFocused();
	expect(searches).toEqual(['?q=Fjord&limit=10']);
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await expect(main.getByRole('link', { name: 'Low Tide' })).toHaveAttribute('href', `/album/${albums[5].mbid}`);
	await expect(main.getByRole('list', { name: 'Songs' }).getByRole('listitem')).toHaveCount(4);

	await main.getByRole('navigation', { name: 'Result type' }).getByRole('link', { name: 'Songs' }).click();
	await expect(page).toHaveURL('/search?q=Fjord&type=songs');
	await expect.poll(() => searches.at(-1)).toBe('?q=Fjord&type=track&limit=25');
	await expect(main.getByRole('list', { name: 'Songs' }).getByRole('button', { name: 'Request Static Bloom' })).toBeVisible();
	await box(page).press('End');
	await box(page).press('Backspace');
	await expect(page).toHaveURL('/search?q=Fjor&type=songs');
	await box(page).press('d');
	await expect(page).toHaveURL('/search?q=Fjord&type=songs');
	await expect(main.getByRole('status')).toHaveText(/for “Fjord”/);
	expect(searches.slice(2), 'a query seen before comes from the cache').toEqual(['?q=Fjor&type=track&limit=25']);
	expect(await historyLength(page)).toBe(entries + 1);

	await page.goBack();
	await expect(page).toHaveURL('/search');
	await expect(box(page)).toHaveValue('');
	await page.goForward();
	await expect(page).toHaveURL('/search?q=Fjord&type=songs');
	await expect(box(page)).toHaveValue('Fjord');

	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a single emoji or decomposed letter shows the typing hint without searching', async ({ page }) => {
	await installSearchMocks(page);
	const searches: { path: string; query: string | null }[] = [];
	page.on('request', (request) => {
		const url = new URL(request.url());
		if (url.pathname === '/v1/search' || url.pathname.startsWith('/v1/search/')) {
			searches.push({ path: url.pathname, query: url.searchParams.get('q') });
		}
	});
	await page.goto('/search');
	const main = page.getByRole('main');
	const hint = 'Keep typing: search needs at least 2 characters.';
	for (const q of ['🎵', 'e\u0301', '\u1100\u1161', '\u0958']) {
		await box(page).fill(q);
		await expect(page).toHaveURL(`/search?${new URLSearchParams({ q })}`);
		await expect(main.getByRole('status')).toHaveText(hint);
		await expect(main.getByRole('paragraph').filter({ hasText: hint })).toBeVisible();
	}
	expect(searches).toEqual([]);

	const q = 'e\u0301x';
	await box(page).fill(q);
	await expect(main.getByRole('status')).toHaveText(`0 results for “${q}”.`);
	expect(searches).toEqual(expect.arrayContaining([
		{ path: '/v1/search', query: q },
		{ path: '/v1/search/playlists', query: q }
	]));
	expect(searches).toHaveLength(2);
});

test('a stale search is cancelled and its late answer never replaces the newer results', async ({ page }) => {
	await installSearchMocks(page);
	const cancelled: string[] = [];
	page.on('requestfailed', (request) => { if (new URL(request.url()).pathname === '/v1/search') cancelled.push(new URL(request.url()).searchParams.get('q') ?? ''); });
	let held: () => void = () => {};
	await page.route('**/v1/search?*', async (route) => {
		if (new URL(route.request().url()).searchParams.get('q') !== 'Fjo') return route.fallback();
		await new Promise<void>((resolve) => (held = resolve));
		await route.fallback().catch(() => {});
	});
	await page.goto('/search');
	const status = page.getByRole('main').getByRole('status');
	await box(page).pressSequentially('Fjo');
	await expect(page).toHaveURL('/search?q=Fjo');
	await expect(status).toHaveText('Searching…');
	await box(page).pressSequentially('rd');
	await expect(status).toHaveText('7 results for “Fjord”.');
	held();
	await expect.poll(() => cancelled).toEqual(['Fjo']);
	await page.waitForTimeout(300);
	await expect(status).toHaveText('7 results for “Fjord”.');
});

test('Escape, clear and Enter keep the results, and an empty box shows what was opened before', async ({ page }) => {
	await installSearchMocks(page);
	await page.goto('/search?q=Fjord');
	const main = page.getByRole('main');
	await expect(box(page)).toHaveValue('Fjord');
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	const entries = await historyLength(page);

	await box(page).press('Escape');
	await expect(box(page)).toHaveValue('');
	await expect(box(page)).toBeFocused();
	await expect(page).toHaveURL('/search?q=Fjord');
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await box(page).pressSequentially('Mira');
	await expect(page).toHaveURL('/search?q=Mira');
	await page.getByRole('button', { name: 'Clear search' }).click();
	await expect(box(page)).toHaveValue('');
	await expect(box(page)).toBeFocused();
	await expect(page).toHaveURL('/search?q=Mira');
	await box(page).press('Escape');
	await expect(main).toBeFocused();

	await box(page).fill('Fjord');
	await box(page).press('Enter');
	await expect(page).toHaveURL('/search?q=Fjord');
	await expect(main).toBeFocused();
	expect(await historyLength(page)).toBe(entries);
	await main.getByRole('link', { name: 'Low Tide' }).click();
	await expect(page).toHaveURL(`/album/${albums[5].mbid}`);
	await expect(box(page)).toHaveValue('');
	await page.goBack();
	await expect(box(page)).toHaveValue('Fjord');

	await box(page).fill('');
	await expect(page).toHaveURL('/search');
	const recent = main.getByRole('group', { name: 'Recent searches' });
	await expect(recent.getByRole('link')).toHaveText(['Fjord']);
	await expect(main.getByRole('heading', { name: 'Albums in your library' })).toBeVisible();
});

test('recent searches are device-local, clearable, and a miss says so', async ({ page }) => {
	await installSearchMocks(page, { recent: ['Fjord', 'Mira'] });
	await page.goto('/search');
	const recent = page.getByRole('group', { name: 'Recent searches' });
	await expect(recent.getByRole('link', { name: 'Mira' })).toHaveAttribute('href', '/search?q=Mira');
	await recent.getByRole('button', { name: 'Remove Fjord from recent searches' }).click();
	await expect(recent.getByRole('link')).toHaveText('Mira');
	await recent.getByRole('button', { name: 'Clear all' }).click();
	await expect(recent).toHaveCount(0);

	await page.goto('/search?q=zzzz&type=albums');
	await expect(page.getByText('No albums for “zzzz”')).toBeVisible();
	await expect(page.getByRole('main').getByRole('status')).toHaveText('0 results for “zzzz”.');
});

test('an empty library gets a plain empty state', async ({ page }) => {
	await installSearchMocks(page, { library: false });
	await page.goto('/search');
	await expect(page.getByRole('link', { name: 'Request music' })).toHaveAttribute('href', '/requests');
});

test('Playlists links and requests preserve both spellings of Café', async ({ page }) => {
	await installSearchMocks(page);
	const long = 'a'.repeat(96) + 'Cafe\u0301';
	const titles = ['Café', 'Cafe\u0301', 'Café Noir', long];
	await page.route('**/v1/search/playlists?*', (route) => {
		const q = new URL(route.request().url()).searchParams.get('q')?.normalize('NFC');
		const items = titles.filter(name => q && name.normalize('NFC').includes(q))
			.map((name, i) => ({ ...publicPlaylists[0], id: 'p'.repeat(21) + i, name }));
		return route.fulfill({ json: { items } });
	});
	const main = page.getByRole('main');
	for (const q of ['Café', 'Cafe\u0301', long]) {
		const expected = q === long ? [long] : titles;
		await page.goto('/search?' + new URLSearchParams({ q }));
		const link = main.getByRole('navigation', { name: 'Result type' }).getByRole('link', { name: 'Playlists' });
		await expect(link).toHaveAttribute('href', '/search?' + new URLSearchParams({ q, type: 'playlists' }));
		await expect(main.getByRole('status')).toHaveText(`${expected.length} ${expected.length === 1 ? 'result' : 'results'} for “${q}”.`);
		const request = page.waitForRequest((req) => new URL(req.url()).pathname === '/v1/search/playlists');
		await link.click();
		expect(new URL((await request).url()).searchParams.get('q')).toBe(q);
		for (const title of expected) await expect(main.getByText(title, { exact: true })).toBeVisible();
	}
});

test('search checks the maximum after NFC expansion and composition', async ({ page }) => {
	await installSearchMocks(page);
	const searches: string[] = [];
	page.on('request', (request) => {
		const url = new URL(request.url());
		if (url.pathname === '/v1/search') searches.push(url.searchParams.get('q') ?? '');
	});
	await page.goto('/search');
	const main = page.getByRole('main');
	await box(page).fill('क़' + 'a'.repeat(99));
	await expect(main.getByRole('paragraph').filter({ hasText: /^Shorten your search/ })).toBeVisible();
	await expect(main.getByRole('alert')).toHaveCount(0);
	expect(searches).toHaveLength(0);

	for (const q of ['क़' + 'a'.repeat(98), 'e\u0301'.repeat(100)]) {
		await box(page).fill(q);
		await expect(main.getByRole('status')).toHaveText(`0 results for “${q}”.`);
		expect(searches.at(-1)).toBe(q);
	}
});

test('a failed search shows its error reference and can be retried', async ({ page }) => {
	await installSearchMocks(page);
	let failing = true;
	await page.route('**/v1/search*', (route) => failing
		? route.fulfill({ status: 503, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'unavailable', message: 'down', retryable: true } })
		: route.fallback());
	await page.goto('/search?q=Fjord');
	const alert = page.getByRole('alert').filter({ hasText: 'Search isn’t available right now.' });
	await expect(alert.getByText('0123456789abcdef')).toBeVisible();
	failing = false;
	await alert.getByRole('button', { name: 'Try again' }).click();
	await expect(page.getByRole('main').getByRole('status')).toHaveText('7 results for “Fjord”.');
});

test('a query of three words also lists lyrics matches, and the Lyrics chip shows them all', async ({ page }) => {
	await installSearchMocks(page);
	const lyrics: string[] = [];
	page.on('request', (request) => { if (new URL(request.url()).pathname === '/v1/search/lyrics') lyrics.push(new URL(request.url()).search); });
	await page.goto('/search?q=quiet+water+tonight');
	const main = page.getByRole('main');
	await expect(main.getByRole('heading', { name: 'Lyrics match' })).toBeVisible();
	const section = main.getByRole('group', { name: 'Lyrics match' });
	await expect(section.getByRole('listitem')).toHaveCount(3);
	await expect(section.getByText('“northern drift on the quiet water”')).toBeVisible();
	await expect(section.getByRole('button', { name: '1. Play Northern Drift' })).toBeVisible();
	expect(lyrics).toEqual(['?q=quiet+water+tonight&limit=3']);

	await section.getByRole('link', { name: 'Show all lyrics matches' }).click();
	await expect(page).toHaveURL('/search?q=quiet+water+tonight&type=lyrics');
	await expect(main.getByRole('list', { name: 'Lyrics match' }).getByRole('listitem')).toHaveCount(4);
	await expect(main.getByRole('list', { name: 'Lyrics match' }).getByRole('button', { name: 'Request Glass Harbor' })).toBeVisible();
	expect(lyrics.at(-1)).toBe('?q=quiet+water+tonight&limit=10');

	await page.goto('/search?q=quiet+water&type=lyrics');
	await expect(main.getByText('Lyrics search needs 3 or more words.')).toBeVisible();
	await page.goto('/search?q=quiet+water');
	await expect(main.getByRole('heading', { name: 'Lyrics match' })).toHaveCount(0);
	expect(lyrics).toHaveLength(2);
});

test('public playlists are a shelf on All and a Playlists chip, and a failed lookup hides nothing', async ({ page }) => {
	await installSearchMocks(page);
	const asked: string[] = [];
	page.on('request', (request) => { if (new URL(request.url()).pathname === '/v1/search/playlists') asked.push(new URL(request.url()).search); });
	await page.goto('/search?q=drive');
	const main = page.getByRole('main');
	const shelf = main.getByRole('region', { name: 'Playlists' });
	await expect(shelf.getByRole('link', { name: 'Late night drive' })).toHaveAttribute('href', `/playlist/${publicPlaylists[0].id}`);
	await expect(shelf.getByText('12 songs')).toBeVisible();
	await expect(shelf.getByText('1 song', { exact: true })).toBeVisible();
	await main.getByRole('navigation', { name: 'Result type' }).getByRole('link', { name: 'Playlists' }).click();
	await expect(page).toHaveURL('/search?q=drive&type=playlists');
	await expect(main.getByRole('link', { name: 'Rainy day drive' })).toBeVisible();
	expect(asked).toEqual(['?q=drive&limit=8', '?q=drive&limit=25']);

	await page.goto('/search?q=nomatchhere&type=playlists');
	await expect(main.getByText('No playlists for “nomatchhere”')).toBeVisible();
	await page.route('**/v1/search/playlists*', (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'down', retryable: true } }));
	await page.goto('/search?q=Fjord');
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await expect(page.getByRole('alert')).toHaveCount(0);
});

test('a failed lyrics search never hides the normal results', async ({ page }) => {
	await installSearchMocks(page);
	await page.route('**/v1/search/lyrics*', (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'down', retryable: true } }));
	await page.route('**/v1/search?*', (route) => route.fulfill({ json: { query: 'fjord ensemble live', artists: [{ mbid: artists[2].mbid, name: artists[2].name, type: 'Group', country: 'NO' }], albums: [], tracks: [] } }));
	await page.goto('/search?q=fjord+ensemble+live');
	const main = page.getByRole('main');
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await expect(main.getByRole('heading', { name: 'Lyrics match' })).toHaveCount(0);
	await expect(page.getByRole('alert')).toHaveCount(0);
});

test('a lyrics or playlist lookup that never answers does not hold back the normal results', async ({ page }) => {
	await installSearchMocks(page);
	await page.route('**/v1/search/lyrics*', () => {});
	await page.route('**/v1/search/playlists*', () => {});
	await page.route('**/v1/search?*', (route) => route.fulfill({ json: { query: 'fjord ensemble live', artists: [{ mbid: artists[2].mbid, name: artists[2].name, type: 'Group', country: 'NO' }], albums: [], tracks: [] } }));
	await page.goto('/search?q=fjord+ensemble+live');
	const main = page.getByRole('main');
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await expect(main.getByRole('status')).toHaveText('1 result for “fjord ensemble live”.');
	await expect(page.getByRole('alert')).toHaveCount(0);
});

test('the results page offers search tags, adds one to the box, and hides the ones in use', async ({ page }) => {
	await installSearchMocks(page);
	await page.goto('/search');
	const field = box(page);
	const tags = page.getByRole('group', { name: 'Narrow a search with a tag' });
	await expect(tags.getByRole('button')).toHaveText(['artist:', 'album:', 'track:', 'genre:', 'label:', 'year:', 'tag:new']);
	await field.fill('fjord');
	await tags.getByRole('button', { name: 'year:' }).click();
	await expect(field).toHaveValue('fjord year:');
	await expect(field).toBeFocused();
	await field.pressSequentially('1997');
	await expect(tags.getByRole('button', { name: 'year:' })).toHaveCount(0);
	await tags.getByRole('button', { name: 'tag:new' }).click();
	await expect(field).toHaveValue('fjord year:1997 tag:new ');
});

for (const width of [1280, 390]) test(`Allow explicit content off hides songs marked explicit on Search, All and Songs, at ${width}px, and keeps clean and unmarked ones`, async ({ page }) => {
	await page.setViewportSize({ width, height: 844 });
	await installSearchMocks(page);
	const [marked, clean, unmarked] = [tracks[0]!, tracks[1]!, tracks[3]!].map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index < 2 && { explicit: index === 0 }) }));
	await page.route('**/v1/search?*', (route) => route.fulfill({ json: { query: 'Aurora', artists: [], albums: [], tracks: [marked, clean, unmarked] } }));
	const songs = page.getByRole('main').getByRole('list', { name: 'Songs' });
	const row = (title: string) => songs.getByRole('button', { name: `More options for ${title}`, exact: true });
	for (const path of ['/search?q=Aurora', '/search?q=Aurora&type=songs']) {
		await page.goto(path);
		await expect(row(marked.title)).toBeVisible();
		await page.goto('/settings');
		await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
		const allow = page.getByRole('switch', { name: 'Allow explicit content' });
		if (await allow.isChecked()) await allow.click();
		await expect(allow).not.toBeChecked();
		await page.goto(path);
		await expect(row(clean.title)).toBeVisible();
		await expect(row(unmarked.title)).toBeVisible();
		await expect(row(marked.title)).toHaveCount(0);
		await expect(page.getByRole('main').getByRole('status')).toHaveText('2 results for “Aurora”.');
		await page.goto('/settings');
		await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
		await allow.click();
		await expect(allow).toBeChecked();
	}
});

for (const allow of [true, false]) test(`a lyrics match marked explicit is ${allow ? 'listed' : 'hidden'} when Allow explicit content is ${allow ? 'on' : 'off'}`, async ({ page }) => {
	await installSearchMocks(page);
	await page.addInitScript((explicit) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ explicit })), allow);
	const rows = tracks.slice(0, 2).map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, snippet: 'on the quiet water', ...(index === 1 && { explicit: true }) }));
	await page.route('**/v1/search/lyrics?*', (route) => route.fulfill({ json: { items: rows } }));
	await page.goto('/search?q=quiet+water+tonight&type=lyrics');
	const list = page.getByRole('main').getByRole('list', { name: 'Lyrics match' });
	await expect(list.getByRole('listitem')).toHaveCount(allow ? 2 : 1);
	await expect(list).toContainText(rows[0]!.title);
	if (!allow) await expect(list).not.toContainText(rows[1]!.title);
});

for (const allow of [true, false]) test(`a song marked explicit is ${allow ? 'listed' : 'hidden'} on album, artist and chart pages when Allow explicit content is ${allow ? 'on' : 'off'}`, async ({ page }) => {
	await installSearchMocks(page);
	await page.addInitScript((explicit) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ explicit })), allow);
	const [album, artist, [plain, marked]] = [albums[0]!, artists[0]!, tracks.slice(0, 2).map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index === 1 && { explicit: true }) }))] as const;
	await page.route(`**/v1/release-groups/${album.mbid}`, (route) => route.fulfill({ json: { album: { mbid: album.mbid, title: album.title, type: album.type, year: album.year, art_url: album.art_url }, tracks: [plain, marked] } }));
	await page.route(`**/v1/artists/${artist.mbid}`, (route) => route.fulfill({ json: { artist: { mbid: artist.mbid, name: artist.name, type: artist.type, country: artist.country }, albums: [], top_tracks: [plain, marked] } }));
	await page.route('**/v1/charts/tracks/*', (route) => route.fulfill({ json: { period: 'week', generated_at: 1, items: [plain, marked].map((track, index) => ({ rank: index + 1, plays: 10, track })) } }));
	const main = page.getByRole('main');
	for (const path of [`/album/${album.mbid}`, `/artist/${artist.mbid}`, '/browse/charts/songs', '/browse/charts']) {
		await page.goto(path);
		await expect(main).toContainText(plain.title);
		if (allow) await expect(main).toContainText(marked.title);
		else await expect(main).not.toContainText(marked.title);
	}
});

test('a tab that is already open picks up Allow explicit content from another tab without a reload', async ({ page, context }) => {
	await installSearchMocks(page);
	const album = albums[0]!;
	const [plain, marked] = tracks.slice(0, 2).map(({ medium_no: _m, track_no: _t, ...row }, index) => ({ ...row, track_id: row.mbid, ...(index === 1 && { explicit: true }) }));
	await page.route(`**/v1/release-groups/${album.mbid}`, (route) => route.fulfill({ json: { album: { mbid: album.mbid, title: album.title, type: album.type, year: album.year, art_url: album.art_url }, tracks: [plain, marked] } }));
	await page.goto(`/album/${album.mbid}`);
	const main = page.getByRole('main');
	await expect(main).toContainText(marked.title);

	const other = await context.newPage();
	await installSearchMocks(other);
	await other.goto('/settings');
	await expect(other.locator('html')).toHaveAttribute('data-hydrated', '');
	const allow = other.getByRole('switch', { name: 'Allow explicit content' });
	await allow.click();
	await expect(allow).not.toBeChecked();
	await expect(main).not.toContainText(marked.title);
	await expect(main).toContainText(plain.title);
	await allow.click();
	await expect(main).toContainText(marked.title);
});

/** Search rows as the API sends them: only a row found by an edition's own title says where it sits there. */
const hit = (n: number, title: string, release: (typeof albums)[number] | null, position?: [number, number]) => ({
	mbid: tracks[n]!.mbid, title, artist: albums[0]!.artist, artist_mbid: albums[0]!.artist_mbid, artists: [], artist_credit: null,
	release_mbid: release?.release_mbid ?? null, release: release?.title ?? null, year: 2024, duration_ms: 200_000, art_url: null, available: false, ...(position && { position })
});

test('Request sends the song, edition and position of its search row, once, from All, Songs and Lyrics', async ({ page }) => {
	await installSearchMocks(page);
	const [studio, live] = [albums[0]!, albums[2]!];
	const placed = hit(0, 'Harbour Lights', studio, [2, 3]), whole = hit(1, 'Harbour Wall', studio), loose = hit(2, 'Harbour Song', null), sung = hit(3, 'Harbour Bell', live);
	await page.route('**/v1/search?*', (route) => {
		const query = new URL(route.request().url()).searchParams.get('q');
		return route.fulfill({ json: { query, artists: [], albums: [], tracks: query === 'harbour live' ? [hit(0, 'Harbour Lights (Live)', live, [1, 4])] : [placed, whole, loose] } });
	});
	await page.route('**/v1/search/lyrics?*', (route) => route.fulfill({ json: { items: [{ ...sung, snippet: 'lights across the harbour' }] } }));
	const sent: unknown[] = [];
	page.on('request', (request) => { if (request.method() === 'POST' && new URL(request.url()).pathname === '/v1/track-requests') sent.push(request.postDataJSON()); });
	const main = page.getByRole('main');
	const row = (title: string) => main.getByRole('listitem').filter({ hasText: title });
	const ask = async (title: string) => {
		await main.getByRole('button', { name: `Request ${title}`, exact: true }).click();
		await expect(row(title).getByText('Requested', { exact: true })).toBeVisible();
	};
	const choose = (type: string) => main.getByRole('navigation', { name: 'Result type' }).getByRole('link', { name: type }).click();

	await page.goto('/search?q=lights+across+the+harbour');
	await ask('Harbour Lights');
	await ask('Harbour Bell');
	await choose('Songs');
	await expect(row('Harbour Lights').getByText('Requested', { exact: true })).toBeVisible();
	await ask('Harbour Wall');
	await ask('Harbour Song');
	await choose('Lyrics');
	await expect(row('Harbour Bell').getByText('Requested', { exact: true })).toBeVisible();
	await box(page).fill('harbour live');
	await expect(page).toHaveURL('/search?q=harbour+live&type=lyrics');
	await choose('Songs');
	await ask('Harbour Lights (Live)');
	const recording = (body: { mbid: string; release_mbid: string | null }, place?: [number, number]) => ({
		kind: 'recording', mbid: body.mbid, ...(body.release_mbid && { release_mbid: body.release_mbid }), ...(place && { place: { medium_no: place[0], track_no: place[1] } })
	});
	expect(sent).toEqual([
		recording(placed, [2, 3]), recording(sung), recording(whole), recording(loose),
		{ kind: 'recording', mbid: placed.mbid, release_mbid: live.release_mbid, place: { medium_no: 1, track_no: 4 } }
	]);
});

test('an open request for the same song on another edition never reads as this one', async ({ page }) => {
	await installSearchMocks(page);
	const wanted = hit(0, 'Harbour Lights', albums[0]!, [2, 3]);
	await page.route('**/v1/search?*', (route) => route.fulfill({ json: { query: 'harbour', artists: [], albums: [], tracks: [wanted] } }));
	await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
		session_binding: `${'a'.repeat(42)}A`, eligible: true, quota: { limit: 1, used: 1, remaining: 0, resets_at: 1893456000 },
		requests: [{ id: 'earlier', kind: 'recording', mbid: wanted.mbid, artist_name: null, title: 'Harbour Lights', status: 'open', created_at: 1700000000, resolved_at: null, supporters: 1 }]
	} }));
	const sent: unknown[] = [];
	await page.route('**/v1/track-requests', (route) => {
		sent.push(route.request().postDataJSON());
		return route.fulfill({ status: 409, json: { code: 'conflict', message: 'an earlier shared request is still open' } });
	});
	await page.goto('/search?q=harbour&type=songs');
	const songs = page.getByRole('main').getByRole('list', { name: 'Songs' });
	await songs.getByRole('button', { name: 'Request Harbour Lights' }).click();
	await expect(songs.getByRole('alert')).toBeVisible();
	await expect(songs.getByText('Requested', { exact: true })).toHaveCount(0);
	expect(sent).toEqual([{ kind: 'recording', mbid: wanted.mbid, release_mbid: wanted.release_mbid, place: { medium_no: 2, track_no: 3 } }]);
});
