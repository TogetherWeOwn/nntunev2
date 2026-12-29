import { expect, test, type Page, type Request } from '@playwright/test';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { albums, artists } from './fixtures/catalogue-mocks.js';
import { installRequestMocks, myRequests, releaseDetail } from './fixtures/request-mocks.js';

const context = 'whats-new-fixture';
const [artist] = artists;
const release = albums.find((album) => album.artist_mbid === artist.mbid)!;
const readyTitle = myRequests.find((row) => 'status' in row && row.status === 'fulfilled')!.title;

const bell = (page: Page) => page.getByTestId('shell-topbar').getByRole('button', { name: /^What’s new/ });
const panel = (page: Page) => page.getByRole('dialog', { name: 'What’s new' });
const ready = (page: Page) => panel(page).getByRole('region', { name: 'Requests ready to play' });
const feed = (page: Page) => panel(page).getByRole('region', { name: 'New from artists you follow' });

/** A member who follows one artist with one release they have not seen, and has one request ready to play. */
async function installMember(page: Page, requests: object[] = myRequests) {
	await installRequestMocks(page, { requests });
	await installAccountLibrary(page, [{ kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: null, savedAt: 1 }]);
	await page.route('**/v1/new-releases?*', (route) => {
		const { image: _, ...row } = release;
		return route.fulfill({ json: { items: [{ ...row, release_date: '2026-12-05', available: true }], next_cursor: null } });
	});
	await page.addInitScript((context) => {
		if (sessionStorage.getItem('nntune.library.auth-context.v1')) return;
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		localStorage.setItem(`nntune.library.whats-new-releases.v1.${context}`, '[]');
	}, context);
}

test('an album that does not play in full keeps its way in and stays out of ready requests', async ({ page }) => {
	const albums = [
		{ title: 'Waiting edition', progress: 'queued', playable: true, chip: 'Queued' },
		{ title: 'Eleven of twelve', progress: 'incomplete', playable: true, chip: 'Some songs missing' },
		{ title: 'Silent edition', progress: 'incomplete', playable: false, chip: 'Not available yet' }
	];
	const full = { ...myRequests[0], id: 'full', title: 'Full edition', status: 'fulfilled', resolved_at: 1, progress: 'ready' };
	await installMember(page, [...myRequests, full, ...albums.map(({ chip: _, ...album }, n) => ({
		...myRequests[0], ...album, id: `held${n}`, status: 'fulfilled', resolved_at: 1
	}))]);
	await page.goto('/requests');
	for (const { title, playable, chip } of albums) {
		const row = page.getByRole('row').filter({ hasText: title });
		await expect(row.locator('.chip')).toHaveText(chip);
		const link = row.getByRole('link', { name: title });
		if (playable) await expect(link).toHaveAttribute('href', `/album/${myRequests[0]!.mbid}`);
		else await expect(link).toHaveCount(0);
	}
	await expect(page.getByRole('link', { name: full.title })).toHaveAttribute('href', `/album/${full.mbid}`);
	await bell(page).click();
	await expect(ready(page).getByRole('listitem')).toContainText([readyTitle, full.title]);
	for (const { title } of albums) await expect(ready(page)).not.toContainText(title);
});

const editionId = (n: number) => `70000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const asked = editionId(1), sibling = editionId(2), group = editionId(3), song = editionId(4);
const copyOn = (release: string) => (release === asked ? editionId(5) : editionId(6));
const edition = (release_mbid: string, plays: boolean) => ({
	release_mbid, title: release_mbid === asked ? 'Asked edition' : 'Other edition', year: 2020, countries: [], track_count: 1, playable_count: Number(plays)
});
/** The service's answer for the album when `shown` is the edition on the page. */
const albumPage = (shown: string, versions: ReturnType<typeof edition>[]) => {
	const { title, playable_count } = versions.find((version) => version.release_mbid === shown)!;
	return {
		album: { mbid: group, title, type: 'Album', year: 2020, artist: 'Band', artist_mbid: null, release_mbid: shown, art_url: null }, versions,
		tracks: [{
			mbid: song, title: 'Opening song', artist: 'Band', artist_mbid: null, release_mbid: shown, duration_ms: 180_000, medium_no: 1, track_no: 1,
			available: playable_count > 0, ...(playable_count > 0 && { track_id: copyOn(shown) })
		}]
	};
};

for (const { name, progress, editions, lands, plays, from = 'list' } of [
	{ name: 'the requested edition', progress: 'ready', editions: [edition(asked, true), edition(sibling, true)], lands: asked, plays: asked },
	{ name: 'the requested edition from What’s new', progress: 'ready', editions: [edition(asked, true)], lands: asked, plays: asked, from: 'bell' },
	{ name: 'another edition when the requested one is silent', progress: 'incomplete', editions: [edition(asked, false), edition(sibling, true)], lands: asked, plays: sibling },
	{ name: 'another edition when the requested one has no track list', progress: 'incomplete', editions: [edition(sibling, true)], lands: sibling, plays: sibling }
]) {
	test(`a request opens its album and plays ${name}`, async ({ page }) => {
		const title = 'Requested album';
		await installMember(page, [{
			...myRequests[0], id: 'album', mbid: asked, title, status: 'fulfilled', resolved_at: 1, progress, ...(progress === 'incomplete' && { playable: true })
		}]);
		await page.route('**/v1/release-groups/*', (route) => {
			const id = new URL(route.request().url()).pathname.split('/').at(-1)!;
			return route.fulfill({ json: albumPage(id === asked ? lands : id, editions) });
		});
		await page.goto('/requests');
		if (from === 'bell') await bell(page).click();
		await (from === 'bell' ? ready(page) : page.getByRole('table', { name: 'Your track requests' })).getByRole('link', { name: title }).click();
		await expect(page).toHaveURL(`/album/${asked}`);
		const main = page.getByRole('main');
		await expect(main.getByRole('heading', { level: 1, name: edition(lands, true).title })).toBeVisible();
		if (plays !== lands) {
			await main.getByRole('region', { name: 'Other versions' }).getByRole('link', { name: 'Other edition', exact: true }).click();
			await expect(page).toHaveURL(`/album/${plays}`);
		}
		const played = page.waitForRequest((request) => request.method() === 'POST' && new URL(request.url()).pathname === '/v1/plays'
			&& request.postDataJSON().track_id === copyOn(plays));
		await main.getByRole('button', { name: `Play ${edition(plays, true).title}`, exact: true }).click();
		await played;
	});
}

test('an album found on Requests that already plays opens by its ID', async ({ page }) => {
	await installMember(page);
	await page.route('**/v1/track-requests/release', (route) => route.fulfill({ json: { ...releaseDetail, release: { ...releaseDetail.release, available: true } } }));
	await page.goto('/requests');
	await page.getByRole('searchbox', { name: 'Search releases by title or artist' }).fill('harbor');
	await page.getByRole('button', { name: 'Search', exact: true }).click();
	const { title, mbid } = releaseDetail.release;
	await page.getByRole('button', { name: title }).click();
	await expect(page.getByRole('link', { name: `Play ${title} from your library` })).toHaveAttribute('href', `/album/${mbid}`);
});

/** Holds every response on `path` until `release()`. `live` has the requests the page is still waiting for. */
async function hold(page: Page, path: string) {
	const live = new Set<Request>();
	let release!: () => void;
	const released = new Promise<void>((resolve) => (release = resolve));
	for (const event of ['requestfinished', 'requestfailed'] as const) page.on(event as 'requestfinished', (request) => live.delete(request));
	await page.route((url) => url.pathname === path, async (route) => {
		live.add(route.request());
		await released;
		await route.fallback();
	});
	return { live, release };
}

for (const first of ['releases', 'requests'] as const) {
	test(`ready requests load when the follow list arrives after the bell opens and ${first} answer first`, async ({ page }) => {
		await installMember(page);
		const library = await hold(page, '/v1/me/library');
		const reads = { releases: await hold(page, '/v1/new-releases'), requests: await hold(page, '/v1/me/track-requests') };
		await page.goto('/install');
		await bell(page).click();
		await expect.poll(() => reads.requests.live.size).toBe(1);
		library.release();
		await expect.poll(() => reads.releases.live.size).toBe(1);

		await expect.poll(() => reads[first].live.size, `${first} still being read`).toBe(1);
		reads[first].release();
		await expect.poll(() => reads[first].live.size).toBe(0);
		reads.releases.release();
		reads.requests.release();
		await expect(feed(page).getByRole('link', { name: release.title })).toBeVisible();
		await expect(ready(page).getByRole('listitem')).toContainText([readyTitle]);

		await page.keyboard.press('Escape');
		await expect(panel(page)).toBeHidden();
		await bell(page).click();
		await expect(ready(page).getByRole('listitem')).toContainText([readyTitle]);
	});
}

/** Makes `navigator.locks` throw while the page is marked, which is the one way an account check can reject. */
async function denyLocksOnDemand(page: Page) {
	await page.addInitScript(() => {
		const { locks } = navigator;
		Object.defineProperty(navigator, 'locks', { get: () => {
			if (document.documentElement.dataset['locks'] === 'denied') throw new DOMException('Locks denied', 'SecurityError');
			return locks;
		} });
	});
}

test('a failed account check says so, and reopening loads requests', async ({ page }) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await installMember(page);
	await denyLocksOnDemand(page);
	await page.goto('/install');
	await expect(bell(page)).toHaveAccessibleName('What’s new, 1 unread');
	await page.evaluate(() => (document.documentElement.dataset['locks'] = 'denied'));
	await bell(page).click();
	await expect(ready(page)).toContainText('Couldn’t load your requests.');

	await page.keyboard.press('Escape');
	await expect(panel(page)).toBeHidden();
	await page.evaluate(() => delete document.documentElement.dataset['locks']);
	await bell(page).click();
	await expect(ready(page).getByRole('listitem')).toContainText([readyTitle]);
	expect(errors).toEqual([]);
});

test('a failed library scope says so when the bell opens', async ({ page }) => {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await installMember(page);
	await denyLocksOnDemand(page);
	await page.goto('/install');
	await expect(bell(page)).toHaveAccessibleName('What’s new, 1 unread');
	await page.evaluate(() => {
		sessionStorage.removeItem('nntune.library.auth-context.v1');
		document.documentElement.dataset['locks'] = 'denied';
	});
	await bell(page).click();
	await expect(ready(page)).toContainText('Couldn’t load your requests.');
	expect(errors).toEqual([]);
});

test('unfollowing the last artist clears their unread releases', async ({ page }) => {
	await installMember(page);
	await page.goto(`/artist/${artist.mbid}`);
	await expect(bell(page)).toHaveAccessibleName('What’s new, 1 unread');
	await page.getByRole('button', { name: 'Following', exact: true }).click();
	await expect(bell(page)).toHaveAccessibleName('What’s new');
	await page.getByRole('button', { name: 'Follow', exact: true }).click();
	await expect(bell(page)).toHaveAccessibleName('What’s new, 1 unread');
});

test('a failed first history read keeps later releases and fulfilled requests new', async ({ page }) => {
	await installMember(page);
	await page.clock.setFixedTime(new Date('2026-12-06T12:00Z'));
	const releases = await hold(page, '/v1/new-releases');
	await page.goto(`/artist/${artist.mbid}`);
	await expect.poll(() => releases.live.size).toBe(1);
	const restore = await page.evaluateHandle((context) => {
		localStorage.removeItem(`nntune.library.whats-new-releases.v1.${context}`);
		const get = Storage.prototype.getItem;
		Storage.prototype.getItem = function (key) {
			if (key.startsWith('nntune.library.whats-new-')) throw new DOMException('Denied', 'SecurityError');
			return get.call(this, key);
		};
		return () => { Storage.prototype.getItem = get; };
	}, context);
	releases.release();
	await expect(page.getByRole('dialog', { includeHidden: true }).filter({ hasText: release.title })).toHaveCount(1);
	await expect(bell(page)).toHaveAccessibleName('What’s new');

	await restore.evaluate((restore) => restore());
	await page.clock.setFixedTime(new Date('2026-12-08T12:00Z'));
	const items = albums.slice(0, 2).map((album) => ({ ...album, available: true, release_date: '2026-12-07' }));
	await page.route('**/v1/new-releases?*', (route) => route.fulfill({ json: { items, next_cursor: null } }));
	await page.getByRole('button', { name: 'Following', exact: true }).click();
	await page.getByRole('button', { name: 'Follow', exact: true }).click();
	await expect.soft(bell(page)).toHaveAccessibleName('What’s new, 1 unread');
	await bell(page).click();
	const marked = panel(page).getByRole('listitem').filter({ hasText: 'New' });
	await expect(marked).toHaveCount(2);
	await expect(marked).toContainText([albums[1]!.title, readyTitle]);
});

test('releases that arrive after the last artist is unfollowed stay out of the bell', async ({ page }) => {
	await installMember(page);
	const releases = await hold(page, '/v1/new-releases');
	await page.goto(`/artist/${artist.mbid}`);
	await expect.poll(() => releases.live.size).toBe(1);
	await page.getByRole('button', { name: 'Following', exact: true }).click();
	await expect(page.getByRole('button', { name: 'Follow', exact: true })).toBeVisible();
	releases.release();
	await expect.poll(() => releases.live.size).toBe(0);
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	await expect(bell(page)).toHaveAccessibleName('What’s new');
});
