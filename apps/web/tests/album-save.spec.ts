import { expect, test, type Page } from '@playwright/test';
import { verifyArtistDiscography } from '../../../e2e/helpers/discography.js';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { albums, artists, tracks } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

const artist = artists[0]!;
const original = { ...albums[0]!, original: true };
const deluxe = { ...albums[0]!, title: 'Northern Drift Deluxe', release_mbid: albums[2]!.release_mbid };
const saveOf = (id: string) => ({ kind: 'album', id, title: original.title, subtitle: artist.name, artPath: null, savedAt: 1 });

/** An album whose deluxe has its own card, so the original's card opens a release. Returns the saves and requests sent. */
async function open(page: Page, { show = true, library = [] as object[] } = {}) {
	const sent: string[] = [];
	const names: Record<string, string> = {};
	let hold: Promise<void> | undefined;
	await installSearchMocks(page);
	await installAccountLibrary(page, library);
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: show } }));
	await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, async (route) => {
		await hold;
		return route.fulfill({ json: { artist, albums: [original, deluxe], top_tracks: [] } });
	});
	await page.route('**/v1/release-groups/**', (route) => {
		const { pathname, searchParams } = new URL(route.request().url());
		if (pathname.endsWith('/art')) return route.fallback();
		const album = pathname.endsWith(deluxe.release_mbid) ? deluxe : original;
		const versions = [album === original ? deluxe : original, album].map((version) => ({ ...version, track_count: 2, playable_count: 1 }));
		const rows = [0, 1].map((n) => ({ ...tracks[n]!, release_mbid: album.release_mbid, available: n === 0 }));
		return route.fulfill({ json: { album, versions, tracks: rows.filter((row) => row.available || searchParams.get('playable') !== '1') } });
	});
	page.on('request', (request) => {
		const { pathname } = new URL(request.url());
		if (pathname.startsWith('/v1/me/library/album/')) {
			const id = pathname.split('/')[5]!;
			sent.push(`${request.method()} ${id}`);
			if (request.method() === 'PUT') names[id] = (request.postDataJSON() as { title: string }).title;
		}
		if (pathname.endsWith('/track-requests') && request.method() === 'POST') sent.push(`request ${(request.postDataJSON() as { mbid: string }).mbid}`);
	});
	return { sent, names, holdArtist: () => { let release = () => {}; hold = new Promise((done) => (release = done)); return () => release(); } };
}

const card = (page: Page, title: string) => page.getByRole('region', { name: 'Discography' }).getByRole('button', { name: `Save ${title}`, exact: true });
const heart = (page: Page) => page.getByRole('button', { name: 'Save to Your Library' });
const pressed = (yes: boolean) => ['aria-pressed', String(yes)] as const;
async function follow(page: Page, album: typeof deluxe) {
	await page.getByRole('region', { name: 'Discography' }).getByRole('link', { name: album.title, exact: true }).click();
	await expect(page).toHaveURL(`/album/${album.release_mbid}`);
}

for (const show of [true, false]) {
	const mode = `missing music ${show ? 'shown' : 'hidden'}`;

	test(`an album saved on its card is saved on the page the card opens, ${mode}`, async ({ page }) => {
		const { sent } = await open(page, { show });
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
		await card(page, original.title).click();
		await follow(page, original);
		await expect(heart(page)).toHaveAttribute(...pressed(true));
		await page.reload();
		await expect(heart(page)).toHaveAttribute(...pressed(true));
		await heart(page).click();
		await expect(heart(page)).toHaveAttribute(...pressed(false));
		await page.goBack();
		await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
		await expect.poll(() => sent.at(-1)).toBe(`DELETE ${original.mbid}`);
		expect(sent.filter((write) => !write.endsWith(original.mbid))).toEqual([]);
	});

	test(`an album saved on its page is saved on its card, apart from the deluxe, ${mode}`, async ({ page }) => {
		const { sent, names } = await open(page, { show });
		await page.goto(`/album/${original.release_mbid}`);
		await expect(page.getByRole('heading', { level: 1 })).toHaveText(original.title);
		await heart(page).click();
		await expect(heart(page)).toHaveAttribute(...pressed(true));
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
		await expect(card(page, deluxe.title)).toHaveAttribute(...pressed(false));
		await follow(page, deluxe);
		await expect(page.getByRole('heading', { level: 1 })).toHaveText(deluxe.title);
		await expect(heart(page)).toHaveAttribute(...pressed(false));
		await heart(page).click();
		await page.goBack();
		await expect(card(page, deluxe.title)).toHaveAttribute(...pressed(true));
		await card(page, original.title).click();
		await expect(card(page, deluxe.title)).toHaveAttribute(...pressed(true));
		await expect.poll(() => sent.at(-1)).toBe(`DELETE ${original.mbid}`);
		expect(new Set(sent.map((write) => write.split(' ')[1]))).toEqual(new Set([original.mbid, deluxe.release_mbid]));
		expect(names).toEqual({ [original.mbid]: original.title, [deluxe.release_mbid]: deluxe.title });
	});

	test(`a saved album still shares and requests the release its page shows, ${mode}`, async ({ page }) => {
		const { sent } = await open(page, { show, library: [saveOf(original.mbid)] });
		await page.goto(`/album/${original.release_mbid}`);
		await expect(heart(page)).toHaveAttribute(...pressed(true));
		await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Share', exact: true }).click();
		await expect(page.getByRole('dialog', { name: /^Share / }).getByRole('textbox', { name: 'Link' })).toHaveValue(new RegExp(`/s/album/${original.release_mbid}$`));
		await page.keyboard.press('Escape');
		const request = page.getByRole('main').getByRole('button', { name: /^Request / });
		await expect(request).toHaveCount(show ? 1 : 0);
		if (show) {
			await request.click();
			await expect.poll(() => sent).toEqual([`request ${original.release_mbid}`]);
		}
	});
}

test('a pressing saved before stays one save on both surfaces', async ({ page }) => {
	const { sent } = await open(page, { library: [saveOf(original.release_mbid)] });
	await page.goto(`/artist/${artist.mbid}`);
	await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
	await follow(page, original);
	await expect(heart(page)).toHaveAttribute(...pressed(true));
	await heart(page).click();
	await expect(heart(page)).toHaveAttribute(...pressed(false));
	await page.goBack();
	await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
	await expect.poll(() => sent).toEqual([`DELETE ${original.release_mbid}`]);
});

for (const singleVersion of [false, true]) {
	test(`a pressing saved before stays one save on a lone original${singleVersion ? ' with one version' : ''}`, async ({ page }) => {
		const { sent } = await open(page, { library: [saveOf(original.release_mbid)] });
		await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, (route) =>
			route.fulfill({ json: { artist, albums: [original], top_tracks: [] } })
		);
		if (singleVersion) {
			await page.route('**/v1/release-groups/**', (route) => {
				const { pathname } = new URL(route.request().url());
				if (pathname.endsWith('/art')) return route.fallback();
				const versions = [{ ...original, track_count: 2, playable_count: 1 }];
				const rows = [0, 1].map((n) => ({ ...tracks[n]!, release_mbid: original.release_mbid, available: n === 0 }));
				return route.fulfill({ json: { album: original, versions, tracks: rows } });
			});
		}
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
		await page.getByRole('region', { name: 'Discography' }).getByRole('link', { name: original.title, exact: true }).click();
		await expect(page).toHaveURL(`/album/${original.mbid}`);
		await expect(heart(page)).toHaveAttribute(...pressed(true));
		await heart(page).click();
		await expect(heart(page)).toHaveAttribute(...pressed(false));
		await page.goBack();
		await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
		await expect.poll(() => sent).toEqual([`DELETE ${original.release_mbid}`]);
		const ids = await page.evaluate(async () => (await (await fetch('/v1/me/library')).json()).items.map((x: { id: string }) => x.id));
		expect(ids).toEqual([]);
	});
}

for (const surface of ['card', 'page'] as const) {
	test(`a lone original saved twice before is unsaved at once on its ${surface}`, async ({ page }) => {
		const { sent } = await open(page, { library: [original.mbid, original.release_mbid].map(saveOf) });
		await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, (route) =>
			route.fulfill({ json: { artist, albums: [original], top_tracks: [] } })
		);
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
		if (surface === 'page') {
			await page.getByRole('region', { name: 'Discography' }).getByRole('link', { name: original.title, exact: true }).click();
			await expect(page).toHaveURL(`/album/${original.mbid}`);
		}
		const control = surface === 'card' ? card(page, original.title) : heart(page);
		await expect(control).toHaveAttribute(...pressed(true));
		await control.click();
		await expect(control).toHaveAttribute(...pressed(false));
		await expect.poll(() => [...sent].sort()).toEqual([original.mbid, original.release_mbid].map((id) => `DELETE ${id}`).sort());
	});
}

test('Save before the artist’s releases arrive keeps one save on a lone original with a saved pressing', async ({ page }) => {
	const { sent } = await open(page, { library: [saveOf(original.release_mbid)] });
	let release = () => {};
	const hold = new Promise<void>((done) => (release = done));
	await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, async (route) => {
		await hold;
		return route.fulfill({ json: { artist, albums: [original], top_tracks: [] } });
	});
	await page.goto(`/album/${original.mbid}`);
	await heart(page).click();
	release();
	await expect(heart(page)).toHaveAttribute(...pressed(true));
	expect(sent).toEqual([]);
});

for (const before of ['unsaved', 'saved'] as const) for (const leave of [false, true]) {
	test(`Save before the artist’s releases arrive keeps one save, album ${before}${leave ? ', even after leaving' : ''}`, async ({ page }) => {
		const { sent, holdArtist } = await open(page, { library: before === 'saved' ? [saveOf(original.mbid)] : [] });
		const release = holdArtist();
		await page.goto(`/album/${original.release_mbid}`);
		await heart(page).click();
		if (leave) await page.getByRole('main').getByRole('link', { name: artist.name, exact: true }).first().click();
		release();
		await expect(leave ? card(page, original.title) : heart(page)).toHaveAttribute(...pressed(true));
		// The heart is optimistic. Reloading mid-PUT deliberately retries an interrupted save.
		if (before === 'unsaved') {
			await expect.poll(() => sent).toEqual([`PUT ${original.mbid}`]);
			await page.waitForFunction(() => sessionStorage.getItem('nntune.library.saved-owed.v1') === null);
		}
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
		expect(sent).toEqual(before === 'saved' ? [] : [`PUT ${original.mbid}`]);
	});
}

for (const surface of ['card', 'page'] as const) {
	test(`an album saved twice before is unsaved at once on its ${surface}`, async ({ page }) => {
		const { sent } = await open(page, { library: [original.mbid, original.release_mbid, deluxe.release_mbid].map(saveOf) });
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(true));
		if (surface === 'page') await follow(page, original);
		const control = surface === 'card' ? card(page, original.title) : heart(page);
		await expect(control).toHaveAttribute(...pressed(true));
		await control.click();
		await expect(control).toHaveAttribute(...pressed(false));
		await expect.poll(() => [...sent].sort()).toEqual([original.mbid, original.release_mbid].map((id) => `DELETE ${id}`).sort());
		await page.goto(`/artist/${artist.mbid}`);
		await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
		await expect(card(page, deluxe.title)).toHaveAttribute(...pressed(true));
	});
}

test('a waiting Save is dropped when another account signs in', async ({ page }) => {
	const { sent, holdArtist } = await open(page);
	const release = holdArtist();
	await page.goto(`/album/${original.release_mbid}`);
	await heart(page).click();
	await page.getByRole('main').getByRole('link', { name: artist.name, exact: true }).first().click();
	await page.evaluate(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
	release();
	await expect(card(page, original.title)).toHaveAttribute(...pressed(false));
	await page.waitForTimeout(500);
	expect(sent).toEqual([]);
});

test('an album page still saves when its artist cannot be read', async ({ page }) => {
	const { sent } = await open(page);
	await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Unavailable', retryable: true } }));
	await page.goto(`/album/${deluxe.release_mbid}`);
	await heart(page).click();
	await expect(heart(page)).toHaveAttribute(...pressed(true));
	await expect.poll(() => sent).toEqual([`PUT ${deluxe.release_mbid}`]);
});

for (const dupType of ['EP', 'Single', 'Compilation'] as const) {
	test(`live discography guard catches duplicate ${dupType} link`, async ({ page }) => {
		const ep = { ...albums[1]!, mbid: '11111111-1111-4111-8111-111111111101', release_mbid: '22222222-2222-4222-8222-222222222201', title: 'Glass Harbor', type: 'EP', original: true };
		const single = { ...albums[1]!, mbid: '11111111-1111-4111-8111-111111111102', release_mbid: '22222222-2222-4222-8222-222222222202', title: 'Signal Single', type: 'Single', original: true };
		const compilation = { ...albums[1]!, mbid: '11111111-1111-4111-8111-111111111103', release_mbid: '22222222-2222-4222-8222-222222222203', title: 'Archive Comp', type: 'Compilation', original: true };
		const targetTitle = dupType === 'EP' ? ep.title : dupType === 'Single' ? single.title : compilation.title;
		await open(page);
		await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, (route) =>
			route.fulfill({ json: { artist, albums: [original, ep, single, compilation], top_tracks: [] } })
		);
		const clean = await verifyArtistDiscography(page, `/artist/${artist.mbid}`, expect);
		expect(clean).toHaveLength(4);
		await page.addInitScript((dupTitle: string) => {
			new MutationObserver(() => {
				const albumLink = document.querySelector('main article a.title');
				const other = [...document.querySelectorAll('main article a.title')].find((el) => el.textContent === dupTitle);
				if (albumLink && other) other.setAttribute('href', albumLink.getAttribute('href')!);
			}).observe(document, { childList: true, subtree: true });
		}, targetTitle);
		await expect(verifyArtistDiscography(page, `/artist/${artist.mbid}`, expect)).rejects.toThrow();
	});
}

for (const show of [false, true]) {
	test(`Latest release shows the first same-year release with missing music ${show ? 'shown' : 'hidden'}`, async ({ page }) => {
		const dec = { ...original, mbid: '11111111-1111-4111-8111-111111111201', release_mbid: '22222222-2222-4222-8222-222222222201', title: 'Self Released', year: 2015, type: 'Album' };
		const jan = { ...original, mbid: '11111111-1111-4111-8111-111111111202', release_mbid: '22222222-2222-4222-8222-222222222202', title: 'Worldwide', year: 2015, type: 'Single' };
		await open(page, { show });
		await page.route((url) => url.pathname === `/v1/artists/${artist.mbid}`, (route) =>
			route.fulfill({ json: { artist, albums: [dec, jan], top_tracks: [] } })
		);
		await page.goto(`/artist/${artist.mbid}`);
		await expect(page.getByRole('region', { name: 'Latest release' }).getByRole('link')).toHaveText('Self Released');
	});
}
