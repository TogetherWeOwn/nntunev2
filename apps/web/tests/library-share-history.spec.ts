import { readFileSync } from 'node:fs';
import { expect, type Page } from '@playwright/test';
import { installAccountLibrary } from './fixtures/account-library-mock.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { nextButton, openQueue, queueClick, queueSong } from './helpers/library-page.js';
import { routeOnce } from './helpers/route-once.js';
import { fixtureCookie, test as armed } from './helpers/private-music-fixture.js';

const song = (id: string, title: string) => ({ id, title, duration_ms: 272_000 });
const listedCopy = song('00000000-0000-4000-8000-000000000004', 'Fourth Song');
/** The album's own copy of Fourth Song. Library lists the other one. */
const edition = song('00000000-0000-4000-8000-000000000005', 'Fourth Song');
/** Library lists only its play id. Its album also knows its recording and artist. */
const incomplete = song('00000000-0000-4000-8000-000000000008', 'Fifth Song');
const recording = '00000000-0000-4000-8000-000000000009', artist = '00000000-0000-4000-8000-00000000000a';
const listed = [song('first', 'First Song'), song('second', 'Second Song'), song('third', 'Third Song'), listedCopy, incomplete];
const playable = new Map([...listed, edition].map(({ id, title }) => [id, title]));
const album = {
	album: { mbid: '00000000-0000-4000-8000-000000000006', title: 'Evening Edition', release_mbid: '00000000-0000-4000-8000-000000000007' },
	tracks: [{ mbid: listedCopy.id, track_id: edition.id, title: edition.title, duration_ms: edition.duration_ms, medium_no: 1, track_no: 1, available: true }]
};
const quietAlbum = {
	album: { mbid: '00000000-0000-4000-8000-00000000000b', title: 'Quiet Album', release_mbid: '00000000-0000-4000-8000-00000000000c' },
	tracks: [{ mbid: recording, track_id: incomplete.id, title: incomplete.title, artist: 'Quiet Band', artist_mbid: artist, duration_ms: incomplete.duration_ms, medium_no: 1, track_no: 1, available: true }]
};
const silence = readFileSync(new URL('../../../fixtures/cc0/approved-design-silence/silence.flac', import.meta.url));

const share = (id: string) => `/library/tracks?track=${id}&t=0`;
const account = '/account/security';
const otherListener = { account: 'synthetic-second-listener', binding: 'E'.repeat(43) };
const accountHeading = (page: Page) => page.getByRole('heading', { name: 'Account security' });
const listings = (page: Page) => page.getByTestId('library-item');
const row = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);
const editionRow = (page: Page) => page.getByRole('list', { name: 'Evening Edition tracks', exact: true }).locator(`[data-id="${edition.id}"]`);
const audio = (page: Page) => page.getByTestId('audio-player');
const playhead = (page: Page) => audio(page).evaluate((node: HTMLAudioElement) => (node.paused ? -1 : node.currentTime));

/** Signs a listener in to synthetic music. `granted` lists the copies the server was asked to play. */
const test = armed.extend<{ granted: string[] }>({
	baseURL: async ({ origin }, use) => use(origin),
	granted: [async ({ page, origin }, use) => {
		const playback = await mockInvitedLibraryPlayback(page, origin, {
			libraryItems: () => listed,
			playableTrackId: (id) => (playable.has(id) ? id : undefined),
			durationMsFor: () => edition.duration_ms,
			audio: silence,
			otherListener
		});
		await installAccountLibrary(page);
		await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: true, autoplay: false } }));
		await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {} }));
		await page.route(`**/v1/release-groups/${album.album.mbid}`, (route) => route.fulfill({ json: album }));
		const granted: string[] = [];
		page.on('request', (request) => {
			if (request.method() === 'POST' && new URL(request.url()).pathname === '/v1/plays') granted.push(request.postDataJSON().track_id);
		});
		// The router ignores links, Back and Forward until it listens for popstate.
		await page.addInitScript(() => {
			const listen = window.addEventListener;
			window.addEventListener = (...args: Parameters<typeof listen>) => {
				listen.apply(window, args);
				if (args[0] === 'popstate') document.documentElement.dataset['routerListening'] = '';
			};
		});
		await playback.signIn();
		await use(granted);
	}, { auto: true }]
});

const routerListening = (page: Page) => expect(page.locator('html')).toHaveAttribute('data-router-listening', '');

/** Follows a new link in this document, so the router adds a history entry. */
async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		link.dataset['sveltekitPreloadData'] = 'false';
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
}

const pageData = (path: string) => (url: URL) => {
	const wanted = new URL(path, url);
	return url.pathname === `${wanted.pathname}/__data.json` && url.searchParams.get('track') === wanted.searchParams.get('track');
};

/** Holds the next request for `path`'s data until `release`. */
async function hold(page: Page, matches: (url: URL) => boolean) {
	const requested = Promise.withResolvers<void>(), released = Promise.withResolvers<void>();
	await routeOnce(page, matches, async (route) => {
		requested.resolve();
		await released.promise;
		await route.fallback();
	});
	return { requested: requested.promise, release: released.resolve };
}

async function libraryReady(page: Page) {
	await routerListening(page);
	await expect(listings(page)).toHaveCount(listed.length);
	await expect(page.locator('#main-content')).not.toHaveAttribute('aria-busy', 'true');
	await openQueue(page);
	await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
}

const expectSelected = (page: Page, id: string, at: number, of: number) => expect.poll(() => page.evaluate(() => {
	const text = (selector: string) => document.querySelector(selector)?.textContent?.replace(/\s+/g, ' ').trim();
	return {
		title: text('[data-testid="library-now-playing"] strong'),
		id: document.querySelector<HTMLElement>('[data-testid="queue-item"][aria-current="true"]')?.dataset['trackId'],
		position: text('[data-testid="queue-position"]')
	};
})).toEqual({ title: playable.get(id), id, position: `Queue selection: Track ${at} of ${of}, ${of - at} upcoming` });

/** Presses Play for the first time and checks which copy is granted and heard. */
async function expectPlays(page: Page, granted: string[], id: string) {
	expect(granted).toEqual([]);
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => playhead(page)).toBeGreaterThan(0.2);
	expect(granted).toEqual([id]);
	await expect(audio(page)).toHaveAttribute('src', new RegExp(`/${id}/`));
}

/** Uses the open share link, selects Third Song after it and leaves for Account in the same document. */
async function useShareAndLeave(page: Page, shared = 'first') {
	await libraryReady(page);
	await expectSelected(page, shared, 1, 1);
	await queueSong(row(page, 'third'));
	await nextButton(page).click();
	await expectSelected(page, 'third', 2, 2);
	await follow(page, account);
	await expect(accountHeading(page)).toBeVisible();
}

/** Reloads after history moves to `path` and before its page data arrives. */
async function reloadWhileLoading(page: Page, path: string, move: () => Promise<unknown>) {
	const library = await hold(page, pageData(path));
	try {
		await move();
		await expect(page).toHaveURL(path);
		await library.requested;
		await expect(accountHeading(page)).toBeVisible();
		await page.reload();
	} finally {
		library.release();
	}
	await libraryReady(page);
}

for (const navigationApi of [true, false]) {
	test.describe(navigationApi ? 'with the Navigation API' : 'without the Navigation API', () => {
		test.beforeEach(async ({ page }) => {
			if (!navigationApi) await page.addInitScript(() => Object.defineProperty(window, 'navigation', { value: undefined }));
		});

		test('an unused share selects its song after a second Back interrupts the first', async ({ page, granted }) => {
			// Without its song list, Library cannot use the first link.
			const songs = await hold(page, (url) => url.pathname === '/api/library');
			try {
				await page.goto(share('second'));
				await songs.requested;
				await routerListening(page);
				await follow(page, share('first'));
				await expect(page).toHaveURL(share('first'));
			} finally {
				songs.release();
			}
			await useShareAndLeave(page);
			const used = await hold(page, pageData(share('first')));
			try {
				await page.goBack();
				await used.requested;
				await reloadWhileLoading(page, share('second'), () => page.goBack());
			} finally {
				used.release();
			}
			await expectSelected(page, 'second', 3, 3);
			await expectPlays(page, granted, 'second');
		});

		test('a used share keeps the selected song when Back interrupts another link', async ({ page, granted }) => {
			await page.goto(share('first'));
			await useShareAndLeave(page);
			const liked = await hold(page, pageData('/library/liked'));
			try {
				await follow(page, '/library/liked');
				await liked.requested;
				await reloadWhileLoading(page, share('first'), () => page.goBack());
			} finally {
				liked.release();
			}
			await expectSelected(page, 'third', 2, 2);
			await expectPlays(page, granted, 'third');
		});

		test('a used share keeps the selected song when Account reloads before Back', async ({ page, granted }) => {
			await page.goto(share('first'));
			await useShareAndLeave(page);
			await page.reload();
			await routerListening(page);
			await reloadWhileLoading(page, share('first'), () => page.goBack());
			await expectSelected(page, 'third', 2, 2);
			await expectPlays(page, granted, 'third');
		});

		test('a used share keeps the selected song when a reload fails and is tried again', async ({ page, granted }) => {
			await page.goto(share('first'));
			await useShareAndLeave(page);
			await page.goBack();
			await libraryReady(page);
			const data = pageData(share('first'));
			await page.route(data, (route) => route.abort());
			await page.reload();
			await expect(page.getByTestId('error-page')).toBeVisible();
			await page.unroute(data);
			await page.getByTestId('error-page').getByRole('button', { name: 'Reload', exact: true }).click();
			await libraryReady(page);
			await expectSelected(page, 'third', 2, 2);
			await expectPlays(page, granted, 'third');
		});

		test('a new share selects its song from the history slot of a used one', async ({ page, granted }) => {
			await page.goto(account);
			await routerListening(page);
			await follow(page, share('first'));
			await libraryReady(page);
			await expectSelected(page, 'first', 1, 1);
			await page.goBack();
			await expect(accountHeading(page)).toBeVisible();
			await follow(page, share('second'));
			await libraryReady(page);
			await expectSelected(page, 'second', 2, 2);
			await expectPlays(page, granted, 'second');
		});
	});
}

test('a used share stays empty when the same listener reloads without a saved queue', async ({ page, granted }) => {
	await page.goto(share('first'));
	await libraryReady(page);
	await expectSelected(page, 'first', 1, 1);
	await queueClick(page.getByRole('button', { name: 'Remove First Song from queue', exact: true }));
	const selection = page.getByTestId('library-now-playing');
	await expect(selection).toHaveCount(0);
	await page.evaluate(() => {
		for (const key of Object.keys(sessionStorage)) {
			if (key.startsWith('nntune.library.queue.v1.')) sessionStorage.removeItem(key);
		}
	});
	await page.reload();
	await routerListening(page);
	await expect(listings(page)).toHaveCount(listed.length);
	await expect(page.locator('#main-content')).not.toHaveAttribute('aria-busy', 'true');
	await expect(selection).toHaveCount(0);
	await expect(page.getByRole('region', { name: 'Player', exact: true })).toHaveCount(0);
	expect(granted).toEqual([]);
});

test('Back to a share used by another listener opens it after signing in', async ({ page, origin, granted }) => {
	await page.route(`${origin}/v1/auth/magic/finish`, (route) => route.fulfill({
		headers: { 'set-cookie': `${fixtureCookie}=${otherListener.account}; Path=/; HttpOnly; SameSite=Lax` },
		json: { ok: true, email: 'second@example.test', return_path: account }
	}));
	await page.goto(share('first'));
	await libraryReady(page);
	await expectSelected(page, 'first', 1, 1);

	await page.goto('/auth/magic?token=fixture-second-listener');
	await page.getByRole('button', { name: 'Sign in with this link' }).click();
	await expect(page).toHaveURL(account);
	await expect(accountHeading(page)).toBeVisible();
	await routerListening(page);
	await expect(page.getByRole('region', { name: 'Player', exact: true })).toHaveCount(0);

	// Go past the sign-in page to the existing share entry.
	await page.evaluate(() => history.go(-2));
	await expect(page).toHaveURL(share('first'));
	await libraryReady(page);
	await expectSelected(page, 'first', 1, 1);
	const grant = page.waitForRequest((request) => new URL(request.url()).pathname === '/v1/plays' && request.method() === 'POST');
	await expectPlays(page, granted, 'first');
	expect(await (await grant).headerValue('x-nntune-session-binding')).toBe(otherListener.binding);
});

async function openAlbum(page: Page) {
	await follow(page, `/album/${album.album.mbid}`);
	await expect(editionRow(page)).toBeVisible();
}

/** Leaves the used share for Account, reloads there and plays the album's edition in the new player. */
async function playEditionAfterReload(page: Page, granted: string[]) {
	await page.goto(share('first'));
	await useShareAndLeave(page);
	await page.reload();
	await routerListening(page);
	await openAlbum(page);
	await editionRow(page).getByRole('button', { name: `1. Play ${edition.title}`, exact: true }).click();
	await expect.poll(() => playhead(page)).toBeGreaterThan(0.2);
	expect(granted).toEqual([edition.id]);
	await openQueue(page);
	await expectSelected(page, edition.id, 1, 1);
}

test('Back to a used share leaves another playing song alone', async ({ page, granted }) => {
	await playEditionAfterReload(page, granted);
	await page.goBack();
	await expect(accountHeading(page)).toBeVisible();
	const before = await playhead(page);
	await page.goBack();
	await expect(page).toHaveURL(share('first'));
	await libraryReady(page);
	await expectSelected(page, edition.id, 1, 1);
	await expect.poll(() => playhead(page)).toBeGreaterThan(before);
	expect(granted).toEqual([edition.id]);
});

test('a new share takes over from a playing song', async ({ page, granted }) => {
	await playEditionAfterReload(page, granted);
	await follow(page, share('second'));
	await libraryReady(page);
	await expectSelected(page, 'second', 2, 2);
});

test('Back to a used share after a reload on another keeps the selected song', async ({ page, granted }) => {
	await page.goto(share('first'));
	await libraryReady(page);
	await follow(page, share('second'));
	await expectSelected(page, 'second', 2, 2);
	await queueSong(row(page, 'third'));
	await nextButton(page).click();
	await expectSelected(page, 'third', 3, 3);
	await page.reload();
	await libraryReady(page);
	await expectSelected(page, 'third', 3, 3);
	await page.goBack();
	await expect(page).toHaveURL(share('first'));
	await libraryReady(page);
	await expectPlays(page, granted, 'third');
	await expectSelected(page, 'third', 3, 3);
});

for (const [shared, link] of [['first', 'another song'], [listedCopy.id, 'another copy of it']] as const) {
	test(`a reload keeps the selected edition on a used share of ${link}`, async ({ page, granted }) => {
		await page.goto(share(shared));
		await useShareAndLeave(page, shared);
		await page.goBack();
		await libraryReady(page);
		await openAlbum(page);
		await queueSong(editionRow(page));
		await nextButton(page).click();
		await expectSelected(page, edition.id, 3, 3);
		await page.goBack();
		await expect(page).toHaveURL(share(shared));
		await libraryReady(page);
		await page.reload();
		await libraryReady(page);
		await expectSelected(page, edition.id, 3, 3);
		await expectPlays(page, granted, edition.id);
	});
}

for (const [what, blocked] of [
	['song', { tracks: [{ id: recording, title: incomplete.title, artist: 'Quiet Band' }], artists: [] }],
	['artist', { tracks: [], artists: [{ id: artist, name: 'Quiet Band' }] }]
] as const) {
	test(`automatic play still skips a hidden ${what} that Play next moved before a reload`, async ({ page, granted }) => {
		await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: blocked }));
		await page.route(`**/v1/release-groups/${quietAlbum.album.mbid}`, (route) => route.fulfill({ json: quietAlbum }));
		await page.goto(share('first'));
		await libraryReady(page);
		await queueSong(row(page, 'second'));
		await queueSong(row(page, incomplete.id));
		await follow(page, `/album/${quietAlbum.album.mbid}`);
		await page.getByRole('list', { name: 'Quiet Album tracks', exact: true }).getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Play next', exact: true }).click();
		const order = () => page.getByTestId('queue-item').evaluateAll((items) => items.map((item) => (item as HTMLElement).dataset['trackId']));
		await expect.poll(order).toEqual(['first', incomplete.id, 'second']);
		await page.goBack();
		await expect(page).toHaveURL(share('first'));
		await libraryReady(page);
		await page.reload();
		await libraryReady(page);
		expect(await order()).toEqual(['first', incomplete.id, 'second']);
		await expectPlays(page, granted, 'first');
		await audio(page).evaluate((node: HTMLAudioElement) => { node.currentTime = node.duration - 2; });
		await expectSelected(page, 'second', 3, 3);
		expect(granted).toEqual(['first', 'second']);
	});
}
