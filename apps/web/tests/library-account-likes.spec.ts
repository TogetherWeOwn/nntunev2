import { expect, test, type Page } from '@playwright/test';
import { installPlaylistMocks } from './fixtures/playlist-mocks.js';
import { pageAction } from './helpers/library-page.js';
import { routeOnce } from './helpers/route-once.js';

const CONTEXT = 'account-likes-fixture';
const KEY = `nntune.library.favorites.v1.${CONTEXT}`;
const TRACK = 'Job_A';
const REJECTED = 'Job_B';
const RELEASE = '00000000-0000-4000-8000-000000000001';
const likedTrack = { kind: 'track', target_id: TRACK, created_at: 1_700_000_000 };
const BINDING = 'A'.repeat(43);
const likes = (items: unknown[] = []) => ({ session_binding: BINDING, items });

async function seedLibrary(page: Page, ids: string[] = [], verified = true): Promise<void> {
	await page.addInitScript(({ context, key, ids, verified, binding }) => {
		if (location.pathname !== '/library/liked') return;
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		if (verified) {
			sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify([context, binding]));
			localStorage.setItem('nntune.auth.generation.v1', 'seeded');
			localStorage.setItem('nntune.library.owner.v1', `seeded ${binding}`);
		}
		localStorage.setItem(key, JSON.stringify(ids));
	}, { context: CONTEXT, key: KEY, ids, verified, binding: BINDING });
	await page.route('**/api/library', (route) => route.fulfill({
		headers: { 'x-nntune-session-binding': BINDING },
		json: [{ id: TRACK, title: 'Coral Horizon' }, { id: REJECTED, title: 'Tidal Echo' }]
	}));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: likes() }));
	await page.route('**/v1/me/taste/session', (route) => route.fulfill({ json: likes() }));
}

for (const exactJob of [false, true]) {
	test(`a row heart keeps its session-bound Like across Refresh (${exactJob ? 'exact job' : 'recording'})`, async ({ page }) => {
		await seedLibrary(page);
		const recording = 'abcd0000-0000-4000-8000-000000000001';
		const id = recording.toUpperCase(), target = exactJob ? id : recording;
		const rows = [{ id, like_target_id: target, title: 'Coral Horizon' },
			{ id: 'opaque-invalid', like_target_id: null, title: 'Legacy Track' }];
		await page.route('**/api/library', (route) => route.fulfill({
			headers: { 'x-nntune-session-binding': BINDING },
			json: rows
		}));
		let saved = false;
		const reply = Promise.withResolvers<void>();
		const methods: string[] = [];
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes(saved ? [{ ...likedTrack, target_id: target }] : []) }));
		await page.route((url) => url.pathname === `/v1/me/likes/track/${target}`, async (route) => {
			const request = route.request();
			methods.push(request.method());
			expect(request.headers()['x-nntune-session-binding']).toBe(BINDING);
			const putting = request.method() === 'PUT';
			if (putting) await reply.promise;
			saved = putting;
			await route.fulfill({ json: { target_id: target, ...(saved ? { liked_at: likedTrack.created_at } : { liked: false }) } });
		});
		await page.goto('/library/tracks');
		const button = { name: 'Like Coral Horizon', exact: true };
		const trackRow = page.getByTestId('library-item').filter({ hasText: 'Coral Horizon' });
		const trackLike = trackRow.getByRole('button', button);
		await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
		const legacy = page.getByTestId('library-item').filter({ hasText: 'Legacy Track' });
		await expect(legacy).toBeVisible();
		await expect(legacy.getByRole('button', { name: 'Like Legacy Track' })).toHaveCount(0);
		await trackLike.click();
		await expect(trackLike).toHaveAttribute('aria-disabled', 'true');
		await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
		reply.resolve();
		await expect(trackLike).toHaveAttribute('aria-pressed', 'true');
		const added = 'abcd0000-0000-4000-8000-000000000002';
		rows.push({ id: added, like_target_id: added, title: 'After the Tide' });
		await pageAction(page, 'Refresh');
		// The old heart stays visible while Refresh works. A new row's heart proves
		// the refreshed preferences have been published before the next press.
		await expect(page.getByRole('button', { name: 'Like After the Tide', exact: true })).toBeVisible();
		await expect(trackLike).toHaveAttribute('aria-pressed', 'true');
		await trackLike.click();
		await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
		expect(methods).toEqual(['PUT', 'DELETE']);
	});
}

for (const cause of ['refused Like', 'failed sign-out']) {
	test(`hearts recover from a ${cause} without replaying a write`, async ({ page }) => {
		await seedLibrary(page);
		const signOut = cause === 'failed sign-out';
		const verified = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
		let recovering = false;
		const writes: string[] = [];
		await page.route('**/v1/releases', (route) => route.fulfill({ json: [] }));
		await page.route('**/v1/me/likes', async (route) => {
			if (recovering) await verified.promise;
			await route.fulfill({ json: likes(signOut ? [likedTrack] : []) });
		});
		await page.route(`**/v1/me/likes/track/${TRACK}`, (route) => {
			writes.push(route.request().method());
			if (!recovering) return route.fulfill({ status: 412, json: {} });
			return route.fulfill({ json: signOut ? { target_id: TRACK, liked: false }
				: { target_id: TRACK, liked_at: likedTrack.created_at } });
		});
		await page.route('**/v1/session/logout', async (route) => {
			await finish.promise;
			await route.fulfill({ status: 503, json: {} });
		});
		await page.goto('/library/tracks');
		const heart = page.getByTestId('library-item').getByRole('button', { name: 'Like Coral Horizon', exact: true });
		await expect(heart).toHaveAttribute('aria-pressed', String(signOut));
		if (signOut) {
			await page.getByRole('button', { name: 'Account menu' }).click();
			await page.getByRole('menuitem', { name: 'Sign out' }).click();
			try { await expect(heart).toHaveCount(0); } finally { finish.resolve(); }
			await expect(page.getByText('Could not sign out. Please try again.')).toBeVisible();
		} else {
			await heart.click();
			await expect(heart).toHaveCount(0);
		}
		await expect(page.getByText('Account likes are unavailable. Refresh the library to try again.')).toBeVisible();
		recovering = true;
		try {
			const reread = page.waitForRequest('**/v1/me/likes');
			await pageAction(page, 'Refresh');
			await reread;
		} finally { verified.resolve(); }
		await expect(heart).toHaveAttribute('aria-pressed', String(signOut));
		expect(writes).toEqual(signOut ? [] : ['PUT']);
		await heart.click();
		await expect(heart).toHaveAttribute('aria-pressed', String(!signOut));
		expect(writes).toEqual(signOut ? ['DELETE'] : ['PUT', 'PUT']);
	});
}

for (const status of [401, 503]) {
	test(`Liked Songs handles a direct ${status}`, async ({ page }) => {
		await seedLibrary(page, [TRACK]);
		await routeOnce(page, '**/v1/me/likes', (route) => route.fulfill({ status, json: {} }));
		await page.goto('/library/liked');
		const main = page.getByRole('main');
		await expect(main.getByRole('alert')).toContainText('Could not load your Liked Songs.');
		await expect(main.getByRole('listitem')).toHaveCount(0);
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([likedTrack,
			{ ...likedTrack, target_id: 'Unlisted' }, { ...likedTrack, kind: 'release', target_id: RELEASE }]) }));
		await main.getByRole('button', { name: 'Try again' }).click();
		await expect(main.getByRole('listitem')).toHaveCount(1);
		await expect(main.getByRole('listitem')).toContainText('Coral Horizon');
	});
}

test('a liked song that is no longer among the newest is looked up in the catalogue', async ({ page }) => {
	await seedLibrary(page);
	const older = 'abcd0000-0000-4000-8000-000000000009';
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([{ ...likedTrack, target_id: older }]) }));
	await page.route(`**/v1/tracks/${older}`, (route) => route.fulfill({ json: { mbid: older, title: 'Older Favourite', available: false } }));
	await page.goto('/library/liked');
	const row = page.getByRole('main').getByRole('listitem');
	await expect(row).toContainText('Older Favourite');
	await expect(row.getByRole('button', { name: 'Like Older Favourite', exact: true })).toHaveAttribute('aria-pressed', 'true');
	await expect(row.getByRole('button', { name: /^\d+\. Play Older Favourite$/ })).toHaveCount(0);
});

test('an open recording request cannot confirm a different disc in Liked Songs', async ({ page }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await seedLibrary(page);
	const mbid = 'abcd0000-0000-4000-8000-000000000008';
	const place = { medium_no: 2, track_no: 1 };
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([
		{ ...likedTrack, target_id: mbid, release_mbid: RELEASE, place }
	]) }));
	await page.route(`**/v1/tracks/${mbid}?release=${RELEASE}&disc=2&track=1`, (route) => route.fulfill({ json: {
		mbid, title: 'Reprise', available: false, release_mbid: RELEASE, ...place
	} }));
	await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
		session_binding: BINDING, eligible: true, quota: { limit: 1, used: 1, remaining: 0, resets_at: 1_800_000_000 },
		requests: [{ id: 'existing', kind: 'recording', mbid, artist_name: null, title: 'Reprise',
			status: 'open', created_at: likedTrack.created_at, resolved_at: null, supporters: 1 }]
	} }));
	const sent: unknown[] = [];
	await page.route('**/v1/track-requests', (route) => {
		sent.push(route.request().postDataJSON());
		return route.fulfill({ status: 409, json: { code: 'conflict', message: 'an earlier shared request is still open', retryable: false } });
	});
	await page.goto('/library/liked');
	const row = page.getByRole('main').getByRole('listitem');
	const request = row.getByRole('button', { name: 'Request Reprise' });
	await expect(request).toBeVisible();
	const initialHeight = await row.evaluate((element) => element.getBoundingClientRect().height);
	await request.click();
	const alert = row.getByRole('alert');
	await expect(alert).toHaveText('An earlier shared request is still open.');
	await expect(alert).toBeVisible();
	const messageLines = await alert.evaluate((element) => {
		const text = document.createRange();
		text.selectNodeContents(element);
		return text.getClientRects().length;
	});
	const refusalHeight = await row.evaluate((element) => element.getBoundingClientRect().height);
	expect.soft(refusalHeight).toBeLessThanOrEqual(initialHeight * 2);
	expect(messageLines).toBeLessThanOrEqual(2);
	await expect(row.getByText('Requested', { exact: true })).toHaveCount(0);
	expect(sent).toEqual([{ kind: 'recording', mbid, release_mbid: RELEASE, place }]);
});

test('a request stays on its row when the list is drawn again, and ends with the account', async ({ page }) => {
	await seedLibrary(page);
	const mbid = 'abcd0000-0000-4000-8000-000000000008';
	const place = { medium_no: 2, track_no: 1 };
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([
		{ ...likedTrack, target_id: mbid, release_mbid: RELEASE, place }
	]) }));
	await page.route(`**/v1/tracks/${mbid}?release=${RELEASE}&disc=2&track=1`, (route) => route.fulfill({ json: {
		mbid, title: 'Reprise', available: false, release_mbid: RELEASE, ...place
	} }));
	await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
		session_binding: BINDING, eligible: true, quota: { limit: 1, used: 0, remaining: 1, resets_at: 1_800_000_000 }, requests: []
	} }));
	await page.route('**/v1/track-requests', (route) => route.fulfill({ status: 201, json: {
		id: '11111111-2222-4333-8444-555555555555', outcome: 'created', kind: 'recording', mbid, release_mbid: RELEASE, place, title: 'Reprise', artist_name: null
	} }));
	await page.goto('/library/liked');
	const row = page.getByRole('main').getByRole('listitem');
	const ask = row.getByRole('button', { name: 'Request Reprise' }), asked = row.getByText('Requested', { exact: true });
	await ask.click();
	await expect(asked).toBeVisible();
	await page.getByRole('button', { name: 'Search in list' }).click();
	const search = page.getByRole('searchbox', { name: 'Search in list' });
	await search.fill('nothing');
	await expect(row).toHaveCount(0);
	await search.fill('');
	await expect(asked).toBeVisible();
	await page.evaluate(() => {
		localStorage.setItem('nntune.auth.generation.v1', 'another-account');
		window.dispatchEvent(new StorageEvent('storage', { key: 'nntune.auth.generation.v1' }));
	});
	await page.getByRole('button', { name: 'Try again' }).click();
	await expect(ask).toBeVisible();
});

test('a refusal still shows when another song leaves Liked Songs before it arrives', async ({ page }) => {
	await seedLibrary(page);
	const [asked, other] = ['abcd0000-0000-4000-8000-000000000021', 'abcd0000-0000-4000-8000-000000000022'];
	const place = { medium_no: 2, track_no: 1 };
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([other, asked].map((target_id) => (
		{ ...likedTrack, target_id, release_mbid: RELEASE, place }
	))) }));
	await page.route(`**/v1/me/likes/track/${other}`, (route) => route.fulfill({ json: { target_id: other, liked: false } }));
	for (const [mbid, title] of [[asked, 'Reprise'], [other, 'First Light']]) {
		await page.route(`**/v1/tracks/${mbid}?*`, (route) => route.fulfill({ json: { mbid, title, available: mbid === other, release_mbid: RELEASE, ...place } }));
	}
	await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
		session_binding: BINDING, eligible: true, quota: { limit: 5, used: 0, remaining: 5, resets_at: 1_800_000_000 }, requests: []
	} }));
	const answer = Promise.withResolvers<void>();
	await page.route('**/v1/track-requests', async (route) => {
		await answer.promise;
		await route.fulfill({ status: 409, json: { code: 'conflict', message: 'an earlier shared request is still open', retryable: false } });
	});
	await page.goto('/library/liked');
	const rows = page.getByRole('main').getByRole('listitem');
	await expect(rows).toHaveCount(2);
	const sent = page.waitForRequest((request) => request.method() === 'POST' && request.url().endsWith('/v1/track-requests'));
	await rows.getByRole('button', { name: 'Request Reprise' }).click();
	await sent;
	await rows.getByRole('button', { name: 'Like First Light', exact: true }).click();
	await expect(rows).toHaveCount(1);
	answer.resolve();
	await expect(rows.getByRole('alert')).toHaveText('An earlier shared request is still open.');
});

test('hiding music we don’t have hides it from Liked Songs and showing it puts it back in place', async ({ page }) => {
	await seedLibrary(page);
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [], session_binding: BINDING } }));
	const songs = [
		{ mbid: 'abcd0000-0000-4000-8000-000000000011', title: 'First Light', available: true, place: { medium_no: 1, track_no: 3 } },
		{ mbid: 'abcd0000-0000-4000-8000-000000000012', title: 'Reprise', available: false, place: { medium_no: 2, track_no: 1 } },
		{ mbid: 'abcd0000-0000-4000-8000-000000000013', title: 'Last Ferry', available: true, place: { medium_no: 2, track_no: 4 } }
	];
	const settings = { show_unavailable: true };
	await page.route('**/v1/me/settings', (route) => {
		if (route.request().method() === 'PUT') Object.assign(settings, route.request().postDataJSON());
		return route.fulfill({ json: settings });
	});
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes(songs.map((song, n) => (
		{ ...likedTrack, target_id: song.mbid, release_mbid: RELEASE, place: song.place, created_at: likedTrack.created_at - n }
	))) }));
	for (const { place, ...song } of songs) {
		await page.route(`**/v1/tracks/${song.mbid}?release=${RELEASE}&disc=${place.medium_no}&track=${place.track_no}`,
			(route) => route.fulfill({ json: { ...song, release_mbid: RELEASE, ...place } }));
	}
	await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
		session_binding: BINDING, eligible: true, quota: { limit: 5, used: 0, remaining: 5, resets_at: 1_800_000_000 }, requests: []
	} }));
	const sent: unknown[] = [];
	await page.route('**/v1/track-requests', (route) => {
		const body = route.request().postDataJSON() as Record<string, unknown>;
		sent.push(body);
		return route.fulfill({ status: 201, json: { id: 'new', outcome: 'created', title: 'Reprise', artist_name: null, ...body } });
	});
	const rows = page.getByRole('main').getByRole('listitem');
	const setting = page.getByRole('switch', { name: 'Show songs we don’t have yet' });
	async function choose(shown: boolean) {
		await page.goto('/settings');
		await expect(setting).toHaveAttribute('aria-checked', String(!shown));
		await setting.click();
		await expect.poll(() => settings.show_unavailable).toBe(shown);
	}

	async function expectRows(titles: string[]) {
		await expect(rows).toHaveCount(titles.length);
		await expect(rows).toContainText(titles);
	}

	await page.goto('/library/liked');
	await expectRows(['First Light', 'Reprise', 'Last Ferry']);

	await choose(false);
	await page.goto('/library/liked');
	await expectRows(['First Light', 'Last Ferry']);
	await page.reload();
	await expectRows(['First Light', 'Last Ferry']);
	await page.getByRole('button', { name: 'Play Liked Songs' }).click();
	await expect(rows.nth(0)).toHaveAttribute('aria-current', 'true');
	await rows.nth(1).dblclick();
	await expect(rows.nth(1)).toHaveAttribute('aria-current', 'true');

	await choose(true);
	await page.goto('/library/liked');
	await expectRows(['First Light', 'Reprise', 'Last Ferry']);
	await rows.nth(1).getByRole('button', { name: 'Request Reprise' }).click();
	await expect(rows.nth(1).getByText('Requested', { exact: true })).toBeVisible();
	expect(sent).toEqual([{ kind: 'recording', mbid: songs[1]!.mbid, release_mbid: RELEASE, place: songs[1]!.place }]);
});

test('a song saved on a compilation names its own performer and keeps the compilation', async ({ page }) => {
	await seedLibrary(page);
	const various = { mbid: '89ad4ac3-39f7-470e-963a-56509c546377', name: 'Various Artists', join_phrase: '' };
	const singer = { mbid: 'abcd0000-0000-4000-8000-000000000021', name: 'Rope Walk', join_phrase: ' feat. ' };
	const guest = { mbid: 'abcd0000-0000-4000-8000-000000000022', name: 'Lantern Choir', join_phrase: '' };
	const songs = [
		{ mbid: 'abcd0000-0000-4000-8000-000000000031', title: 'Rope Song', place: { medium_no: 2, track_no: 5 }, artists: [singer, guest], credit: 'Rope Walk feat. Lantern Choir' },
		{ mbid: 'abcd0000-0000-4000-8000-000000000032', title: 'Nobody’s Song', place: { medium_no: 2, track_no: 6 }, artists: [various], credit: 'Various Artists' }
	];
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes(songs.map(({ mbid, place }) => (
		{ ...likedTrack, target_id: mbid, release_mbid: RELEASE, place }
	))) }));
	for (const { mbid, title, place, artists, credit } of songs) {
		await page.route(`**/v1/tracks/${mbid}?release=${RELEASE}&disc=${place.medium_no}&track=${place.track_no}`, (route) => route.fulfill({ json: {
			mbid, title, available: true, artist: various.name, artist_mbid: various.mbid, artists, artist_credit: credit,
			release_mbid: RELEASE, release: 'Harbor Hits', ...place
		} }));
	}
	await page.goto('/library/liked');
	const rows = page.getByRole('main').getByRole('listitem');
	const links = (n: number) => rows.nth(n).locator('a').evaluateAll((all) => all.map((a) => [a.textContent, a.getAttribute('href')]));
	await expect(rows).toHaveCount(2);
	await expect(rows.nth(0)).toContainText('Rope Walk feat. Lantern Choir');
	expect(await links(0)).toEqual([[singer.name, `/artist/${singer.mbid}`], [guest.name, `/artist/${guest.mbid}`], ['Harbor Hits', `/album/${RELEASE}`]]);
	expect(await links(1)).toEqual([[various.name, `/artist/${various.mbid}`], ['Harbor Hits', `/album/${RELEASE}`]]);
});

test('a saved copy that is gone keeps its name and performer without borrowing another edition', async ({ page }) => {
	await seedLibrary(page);
	const mbid = 'abcd0000-0000-4000-8000-000000000041', unknown = 'abcd0000-0000-4000-8000-000000000099';
	const other = 'abcd0000-0000-4000-8000-000000000042', nameless = 'abcd0000-0000-4000-8000-000000000043';
	const singer = { mbid: 'abcd0000-0000-4000-8000-000000000021', name: 'Lantern Choir', join_phrase: '' };
	const place = { medium_no: 2, track_no: 7 };
	const song = { mbid, title: 'Lantern Lost', available: true, artist: singer.name, artist_mbid: singer.mbid, artists: [singer], artist_credit: singer.name, duration_ms: 180_000 };
	const settings = { show_unavailable: true };
	let published = false;
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: settings }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([mbid, nameless].map((target_id, n) => (
		{ ...likedTrack, target_id, release_mbid: unknown, place, created_at: likedTrack.created_at - n }
	))) }));
	const asked: string[] = [];
	await page.route('**/v1/tracks/*', (route) => {
		const { pathname, search } = new URL(route.request().url());
		asked.push(pathname.split('/').at(-1)! + search);
		if (!pathname.endsWith(mbid) || (search && !published)) return route.fulfill({ status: 404, json: { code: 'not_found', message: 'not found', retryable: false } });
		// The recording alone still plays, from another album that the member did not save.
		return route.fulfill({ json: search ? { ...song, track_id: nameless.replace(/43$/, '44') }
			: { ...song, track_id: other, release_mbid: RELEASE, release: 'Lantern Live', art_url: `/v1/releases/${RELEASE}/art`, medium_no: 1, track_no: 4 } });
	});
	const rows = page.getByRole('main').getByRole('listitem');
	const play = rows.nth(0).getByRole('button', { name: /Play Lantern Lost$/ });
	await page.goto('/library/liked');
	await expect(rows).toHaveCount(2);
	await expect(rows.nth(0)).toContainText('Lantern Lost');
	await expect(rows.nth(0).getByRole('link')).toHaveText(['Lantern Choir']);
	await expect(rows.nth(0).getByRole('link')).toHaveAttribute('href', `/artist/${singer.mbid}`);
	await expect(rows.nth(0)).not.toContainText('Lantern Live');
	await expect(rows.nth(0).locator('img[src*="/v1/"]')).toHaveCount(0);
	await expect(play).toHaveCount(0);
	await expect(rows.nth(0).getByRole('button', { name: /^Request / })).toHaveCount(0);
	await expect(rows.nth(1)).toContainText('Unavailable track');
	expect(asked.sort()).toEqual([mbid, nameless].flatMap((id) => [id, `${id}?release=${unknown}&disc=2&track=7`]));

	settings.show_unavailable = false;
	await page.goto('/library/liked');
	await expect(page.getByRole('heading', { name: 'Nothing to play here yet' })).toBeVisible();

	published = true;
	await page.goto('/library/liked');
	await expect(rows).toHaveCount(1);
	await expect(play).toBeVisible();
	await expect(rows.nth(0).getByRole('link')).toHaveText(['Lantern Choir']);
});

test('Liked Songs with only music we don’t have points to Settings instead of saying nothing is liked', async ({ page }) => {
	await seedLibrary(page);
	const missing = 'abcd0000-0000-4000-8000-000000000012';
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: false } }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([{ ...likedTrack, target_id: missing }]) }));
	await page.route(`**/v1/tracks/${missing}`, (route) => route.fulfill({ json: { mbid: missing, title: 'Reprise', available: false } }));
	await page.goto('/library/liked');
	const main = page.getByRole('main');
	await expect(main.getByRole('heading', { name: 'Nothing to play here yet' })).toBeVisible();
	await expect(main.getByRole('link', { name: 'Change in Settings' })).toHaveAttribute('href', '/settings');
	await expect(main.getByText('Reprise')).toHaveCount(0);
});

test('making a playlist keeps the saved positions of unavailable Liked Songs', async ({ page }) => {
	await seedLibrary(page);
	await installPlaylistMocks(page);
	const repeated = 'abcd0000-0000-4000-8000-000000000008';
	const missing = 'abcd0000-0000-4000-8000-000000000009';
	const place = { medium_no: 2, track_no: 1 };
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([
		{ ...likedTrack, target_id: repeated, release_mbid: RELEASE },
		{ ...likedTrack, target_id: missing, release_mbid: RELEASE, place, created_at: likedTrack.created_at - 1 }
	]) }));
	await page.route(`**/v1/tracks/${repeated}?release=${RELEASE}`, (route) => route.fulfill({ json: {
		mbid: repeated, title: 'Reprise', available: false, release_mbid: RELEASE, medium_no: 1, track_no: 1
	} }));
	await page.route(`**/v1/tracks/${missing}?release=${RELEASE}&disc=2&track=1`, (route) => route.fulfill({ status: 404, json: {} }));
	await page.goto('/library/liked');
	const main = page.getByRole('main');
	await expect(main.getByRole('listitem')).toHaveCount(2);
	await main.getByRole('button', { name: 'More options', exact: true }).click();
	const create = page.waitForRequest((req) => req.method() === 'POST' && new URL(req.url()).pathname === '/v1/me/playlists');
	await page.getByRole('menuitem', { name: 'Make this a playlist' }).click();
	expect((await create).postDataJSON().tracks).toEqual([
		{ track_mbid: repeated, release_mbid: RELEASE },
		{ track_mbid: missing, release_mbid: RELEASE, place }
	]);
});

for (const status of [200, 503]) {
	test(`sign-out ${status} hides liked rows until the outcome is known`, async ({ page }) => {
		await seedLibrary(page, [TRACK]);
		const stored = () => page.evaluate((key) => localStorage.getItem(key), KEY);
		const finish = Promise.withResolvers<void>();
		await page.route('**/v1/session/logout', async (route) => {
			await finish.promise;
			await route.fulfill({ status, json: { ok: status === 200 } });
		});
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([likedTrack]) }));
		await page.goto('/library/liked');
		const rows = page.getByRole('main').getByRole('listitem');
		await expect(rows).toHaveCount(1);
		await page.getByRole('button', { name: 'Account menu' }).click();
		await page.getByRole('menuitem', { name: 'Sign out' }).click();
		await expect(rows).toHaveCount(0);
		expect(await stored()).toBe(JSON.stringify([TRACK]));
		finish.resolve();
		if (status === 200) {
			await expect(page).toHaveURL(/\/login$/);
			expect(await stored()).toBeNull();
		} else {
			await expect(page.getByText('Could not sign out. Please try again.')).toBeVisible();
			await page.getByRole('button', { name: 'Try again', exact: true }).click();
			await expect(rows).toHaveCount(1);
			expect(await stored()).toBe(JSON.stringify([TRACK]));
		}
	});
}
for (const result of ['partial', 'corrupt', 'all rejected'] as const) {
	test(`explicit import reports ${result} and preserves unconfirmed device data`, async ({ page }) => {
		await seedLibrary(page, [TRACK, REJECTED]);
		const before = result === 'partial' ? JSON.stringify([TRACK, REJECTED, 'New_Job']) : '{broken';
		const accepted = result !== 'all rejected';
		let posts = 0;
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes(posts && accepted ? [likedTrack] : []) }));
		await page.route('**/v1/me/likes/import', async (route) => {
			posts++;
			expect(route.request().postDataJSON()).toEqual({ session_binding: BINDING, items: [TRACK, REJECTED]
				.map((target_id) => ({ kind: 'track', target_id })) });
			await page.evaluate(({ key, value }) => localStorage.setItem(key, value), { key: KEY, value: before });
			const rejected = (accepted ? [REJECTED] : [TRACK, REJECTED]).map((target_id) => ({ target_id, reason: 'not_member' }));
			await route.fulfill({ json: { added: Number(accepted), already: 0, rejected } });
		});
		await page.goto('/library/liked');
		const main = page.getByRole('main');
		await expect(main.getByText('Nothing liked yet')).toBeVisible();
		expect(posts).toBe(0);
		await main.getByRole('button', { name: 'Move to Liked Songs' }).click();
		await expect(page.getByTestId('toast')).toContainText({
			partial: 'Some songs could not be moved. Try again.',
			corrupt: 'Saved to Liked Songs, but this device’s old list could not be cleared.',
			'all rejected': 'Could not move your songs. Try again.'
		}[result]);
		await expect(main.getByText(accepted ? 'Coral Horizon' : 'Nothing liked yet')).toBeVisible();
		expect(await page.evaluate((key) => localStorage.getItem(key), KEY)).toBe(result === 'partial' ? JSON.stringify([REJECTED, 'New_Job']) : before);
	});
}

test('an unbound legacy list stays device-only even when the shelf has verified titles', async ({ page }) => {
	await seedLibrary(page, [TRACK], false);
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([likedTrack]) }));
	await page.goto('/library/liked');
	const main = page.getByRole('main');
	await expect(main.getByRole('listitem')).toContainText('Coral Horizon');
	await expect(main.getByRole('button', { name: 'Move to Liked Songs' })).toHaveCount(0);
	expect(await page.evaluate((key) => localStorage.getItem(key), KEY)).toBe(JSON.stringify([TRACK]));
});
for (const cause of ['shelf overlap', 'retirement overlap', 'shelf mismatch', 'retirement mismatch'] as const) {
	test(`an old receipt cannot publish or retire after ${cause}`, async ({ page }) => {
		await seedLibrary(page, [TRACK]);
		const checking = Promise.withResolvers<void>(), finish = Promise.withResolvers<void>();
		const importing = cause.startsWith('retirement'), overlap = cause.endsWith('overlap');
		let verifies = 0;
		// A page that cannot load these asks the route below whose it is, and only the library's own questions are counted there.
		await page.route(/\/v1\/me\/(hidden|settings|taste-exclusions)$/, (route) => route.fulfill({ json: { ...likes(), tracks: [], artists: [], show_unavailable: true } }));
		await page.route('**/v1/me/likes/session', async (route) => {
			const held = ++verifies === (importing ? 3 : 2);
			if (held) { checking.resolve(); await finish.promise; }
			return route.fulfill({ json: { session_binding: held && !overlap ? 'E'.repeat(43) : BINDING } });
		});
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes([likedTrack]) }));
		await page.route('**/v1/me/likes/import', (route) => route.fulfill({ json: { added: 0, already: 1, rejected: [] } }));
		await page.goto('/library/liked');
		if (importing) await page.getByRole('button', { name: 'Move to Liked Songs' }).click();
		await checking.promise;
		// The writing context does not receive a storage event for its own change.
		if (overlap) await page.evaluate(() => navigator.locks.request('nntune.auth.cookie-transition.v1',
			() => localStorage.setItem('nntune.auth.generation.v1', 'new-generation')));
		finish.resolve();
		if (!overlap) await expect(page.getByRole('main').getByRole('alert')).toBeVisible();
		await expect(page.getByText('Coral Horizon')).toHaveCount(0);
		expect(await page.evaluate((key) => localStorage.getItem(key), KEY)).toBe(JSON.stringify([TRACK]));
	});
}


test('track preferences replace a Like in New on NNTune and Liked Songs', async ({ page }) => {
	await seedLibrary(page);
	let signal: string | null = 'love';
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes(signal === 'love' ? [likedTrack] : []) }));
	await page.route('**/v1/me/taste/session', async (route) => {
		const request = route.request();
		const target = { kind: 'track', target_id: TRACK };
		const row = () => ({ ...target, signal, until: null });
		expect(request.headers()['x-nntune-session-binding']).toBe(BINDING);
		if (request.method() === 'GET') return route.fulfill({ json: likes(signal ? [row()] : []) });
		if (request.method() === 'PUT') {
			expect(request.postDataJSON()).toEqual({ ...target, signal: 'hide' });
			signal = 'hide';
			return route.fulfill({ json: { ...row(), session_binding: BINDING } });
		}
		expect(request.method()).toBe('DELETE');
		expect(request.postDataJSON()).toEqual(target);
		signal = null;
		return route.fulfill({ json: { ...target, cleared: true, session_binding: BINDING } });
	});
	await page.goto('/library/tracks');
	const row = page.getByTestId('library-item').filter({ hasText: 'Coral Horizon' });
	const button = { name: 'Like Coral Horizon', exact: true };
	const trackLike = row.getByRole('button', button);
	await expect(trackLike).toHaveAttribute('aria-pressed', 'true');
	const more = row.getByTestId('track-more');
	async function preferences() {
		await more.click();
		await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).press('Enter');
	}
	await preferences();
	await page.getByRole('menuitemcheckbox', { name: 'Hide', exact: true }).press('Enter');
	await expect(page.getByText('Track preference saved to your account.')).toBeVisible();
	await expect(more).toBeFocused();
	await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
	await page.goto('/library/liked');
	await expect(page.getByText('Nothing liked yet')).toBeVisible();
	await page.goto('/library/tracks');
	await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
	await preferences();
	await expect(page.getByRole('menuitemcheckbox', { name: 'Hide', exact: true })).toHaveAttribute('aria-checked', 'true');
	await page.getByRole('menuitem', { name: 'Clear track preference' }).press('Enter');
	await expect(page.getByText('Track preference cleared.')).toBeVisible();
	await expect(trackLike).toHaveAttribute('aria-pressed', 'false');
});

test('an auth fence invalidation dismisses the open preference menu without refreshing Library', async ({ page }) => {
	await seedLibrary(page);
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: likes() }));
	await page.route('**/v1/me/taste/session', (route) => route.fulfill({
		json: likes([{ kind: 'track', target_id: TRACK, signal: 'hide', until: null }])
	}));
	await page.goto('/library/tracks');
	const row = page.getByTestId('library-item').filter({ hasText: 'Coral Horizon' });
	await expect(row.getByRole('button', { name: 'Like Coral Horizon', exact: true })).toBeVisible();
	await row.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).press('Enter');
	await expect(page.getByRole('menuitemcheckbox', { name: 'Hide', exact: true })).toHaveAttribute('aria-checked', 'true');
	const reloads: string[] = [];
	page.on('request', (request) => {
		if (new URL(request.url()).pathname === '/api/library') reloads.push(request.url());
	});
	await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'nntune.auth.generation.v1' })));
	await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
	await expect(row).toBeVisible();
	expect(reloads).toEqual([]);
});
