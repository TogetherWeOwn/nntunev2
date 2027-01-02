import { expect, type BrowserContext, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const id = (who: Who, kind: number, n: number) => `${who.toLowerCase().repeat(8)}-000${kind}-4000-8000-00000000000${n}`;
const binding = (who: Who) => `${who.repeat(42)}A`;

const SHARED_ALBUM = 'cccccccc-0000-4000-8000-000000000001';
const SHARED_ARTIST = 'dddddddd-0000-4000-8000-000000000001';
const SAVED_ALBUM_A = 'eeeeeeee-0000-4000-8000-000000000001';
const PRIVATE_PLAYLIST_A = {
	id: 'private-a',
	name: 'A Secret Mix',
	description: 'Only for listener A',
	is_public: false,
	folder_id: null,
	cover_url: null,
	track_count: 2,
	updated_at: 1_700_000_000
};

const song = (who: Who, kind: number, label: string, n: number) => {
	const mbid = id(who, kind, n);
	return {
		mbid,
		track_id: mbid,
		title: `${who} ${label} Song ${n}`,
		artist: `${who} Band`,
		artist_mbid: SHARED_ARTIST,
		release_mbid: SHARED_ALBUM,
		release: 'Shared Album',
		year: 2025,
		duration_ms: 14_000,
		art_url: null,
		available: true
	};
};

const albumSongs = (who: Who) => [1, 2].map((n) => song(who, 1, 'Album', n));
const mixSongs = (who: Who) => [1, 2].map((n) => song(who, 2, 'Mix', n));
const playlistSongsA = () => [1, 2].map((n) => song('A', 3, 'Playlist', n));
const librarySongs = (who: Who) => [1, 2].map((n) => song(who, 4, 'Library', n));
const recentSongs = (who: Who) => [1, 2].map((n) => song(who, 5, 'Recent', n));

interface ServeOptions {
	savedBy?: Partial<Record<Who, Array<{ kind: 'album' | 'artist'; id: string; title: string; subtitle: string; art_path: string | null; saved_at: number; pinned_at: null }>>>;
	foldersBy?: Partial<Record<Who, Array<{ id: string; name: string }>>>;
	album404ForB?: boolean;
	mixFirstErrorForA?: boolean;
}

async function serve(context: BrowserContext, origin: string, options: ServeOptions = {}) {
	const [{ body: audio }] = privateStagingAudio();
	const plays: string[] = [];
	const playlistWrites: { who: Who; method: string; path: string; body: unknown }[] = [];
	const folderWrites: { who: Who; method: string; path: string; body: unknown }[] = [];
	const hiddenWrites: { who: Who; method: string; path: string; body: unknown }[] = [];
	const tasteWrites: { who: Who; method: string; path: string; body: unknown }[] = [];
	const savedWrites: { who: Who; method: string; path: string; body: unknown }[] = [];
	const catalogueReads: { who: Who; path: string }[] = [];
	const holds: { path: string; who: Who; gate: Promise<void> }[] = [];
	const savedLibrary: Record<Who, Array<{ kind: 'album' | 'artist'; id: string; title: string; subtitle: string; art_path: string | null; saved_at: number; pinned_at: null }>> = {
		A: [...(options.savedBy?.A ?? [])],
		B: [...(options.savedBy?.B ?? [])]
	};
	const foldersBy: Record<Who, Array<{ id: string; name: string }>> = {
		A: (options.foldersBy?.A ?? []).map((folder) => ({ ...folder })),
		B: (options.foldersBy?.B ?? []).map((folder) => ({ ...folder }))
	};
	const playlistsBy: Record<Who, Array<typeof PRIVATE_PLAYLIST_A>> = {
		A: [{ ...PRIVATE_PLAYLIST_A }],
		B: []
	};

	const waitForHold = async (path: string, who: Who) => {
		for (const hold of holds) {
			if (hold.path === path && hold.who === who) await hold.gate;
		}
	};

	await context.route('**/*', (route) => (new URL(route.request().url()).origin === origin ? route.continue() : route.abort()));
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
		const request = route.request();
		const { pathname } = new URL(request.url());
		const method = request.method();

		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		if (pathname === '/v1/session/logout') {
			return route.fulfill({ headers: { 'set-cookie': 'sid=; Path=/; Max-Age=0' }, json: { ok: true } });
		}

		const who = /(?:^|; )sid=([AB])/.exec((await request.headerValue('cookie')) ?? '')?.[1] as Who | undefined;
		if (!who) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'signed out', retryable: false } });
		await waitForHold(pathname, who);

		const headers = { 'x-nntune-session-binding': binding(who) };
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			plays.push(`${who} plays ${trackId}`);
			return route.fulfill({ headers, json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: `play_${plays.length}`, durationMs: 14_000 } });
		}
		if (pathname === '/v1/me/playlist-folders') {
			const body = request.postData() ? request.postDataJSON() : null;
			folderWrites.push({ who, method, path: pathname, body });
			const created = { id: `folder-${folderWrites.length}`, name: String(body?.name ?? '') };
			foldersBy[who].push(created);
			return route.fulfill({ status: 201, headers, json: created });
		}
		if (pathname.startsWith('/v1/me/playlist-folders/')) {
			const folderId = decodeURIComponent(pathname.slice('/v1/me/playlist-folders/'.length));
			const body = request.postData() ? request.postDataJSON() : null;
			folderWrites.push({ who, method, path: pathname, body });
			const existing = foldersBy[who].find((row) => row.id === folderId);
			if (method === 'PATCH' && existing && typeof body?.name === 'string') existing.name = body.name;
			if (method === 'DELETE') {
				foldersBy[who] = foldersBy[who].filter((row) => row.id !== folderId);
				for (const row of playlistsBy[who]) if (row.folder_id === folderId) row.folder_id = null;
			}
			return route.fulfill({ status: 204, headers });
		}
		if (pathname === '/v1/me/playlists') {
			if (method === 'GET') {
				return route.fulfill({ headers, json: { folders: foldersBy[who], playlists: playlistsBy[who] } });
			}
			const body = request.postData() ? request.postDataJSON() : null;
			playlistWrites.push({ who, method, path: pathname, body });
			const created = {
				...PRIVATE_PLAYLIST_A,
				id: `created-playlist-${playlistWrites.length}`,
				name: typeof body?.name === 'string' && body.name ? body.name : 'Created',
				description: '',
				folder_id: typeof body?.folder_id === 'string' ? body.folder_id : null,
				track_count: Array.isArray(body?.track_mbids) ? body.track_mbids.length : 0
			};
			playlistsBy[who].unshift(created);
			return route.fulfill({ status: 201, headers, json: created });
		}
		if (pathname.startsWith('/v1/me/playlists/')) {
			const playlistId = decodeURIComponent(pathname.slice('/v1/me/playlists/'.length));
			if (!playlistId.includes('/')) {
				const existing = playlistsBy[who].find((row) => row.id === playlistId);
				if (method === 'GET') {
					if (!existing) return route.fulfill({ status: 404, headers, json: { code: 'not_found', message: 'not found', retryable: false } });
					const track_mbids = existing.id === PRIVATE_PLAYLIST_A.id ? playlistSongsA().map(({ mbid }) => mbid) : [];
					return route.fulfill({ headers, json: { ...existing, track_mbids } });
				}
				const body = request.postData() ? request.postDataJSON() : null;
				playlistWrites.push({ who, method, path: pathname, body });
				if (method === 'PATCH' && existing && body && typeof body === 'object') Object.assign(existing, body);
				if (method === 'DELETE') playlistsBy[who] = playlistsBy[who].filter((row) => row.id !== playlistId);
				return route.fulfill({ status: method === 'DELETE' ? 204 : 200, headers, json: method === 'DELETE' ? undefined : (existing ?? PRIVATE_PLAYLIST_A) });
			}
		}
		if (pathname.startsWith('/v1/playlists/')) {
			return route.fulfill({ status: 404, headers, json: { code: 'not_found', message: 'not found', retryable: false } });
		}
		if (pathname.startsWith('/v1/tracks/')) {
			const mbid = pathname.slice('/v1/tracks/'.length);
			const found = [...playlistSongsA(), ...albumSongs('A'), ...albumSongs('B'), ...librarySongs('A'), ...librarySongs('B'), ...recentSongs('A'), ...recentSongs('B')]
				.find((track) => track.mbid === mbid);
			if (found) return route.fulfill({ headers, json: found });
		}
		if (pathname === `/v1/release-groups/${SHARED_ALBUM}`) {
			catalogueReads.push({ who, path: pathname });
			if (who === 'B' && options.album404ForB) {
				return route.fulfill({ status: 404, headers, json: { code: 'not_found', message: 'missing', retryable: false } });
			}
			return route.fulfill({
				headers,
				json: {
					album: { mbid: SHARED_ALBUM, title: 'Shared Album', type: 'Album', year: 2025, artist: 'Shared Band', artist_mbid: SHARED_ARTIST, release_mbid: null, art_url: null },
					tracks: albumSongs(who),
					versions: []
				}
			});
		}
		if (pathname === `/v1/artists/${SHARED_ARTIST}`) {
			catalogueReads.push({ who, path: pathname });
			return route.fulfill({
				headers,
				json: {
					artist: { mbid: SHARED_ARTIST, name: 'Shared Band', type: 'Group', country: 'US' },
					albums: [],
					top_tracks: albumSongs(who)
				}
			});
		}
		if (pathname === '/v1/me/mixes') {
			if (who === 'A' && options.mixFirstErrorForA) {
				return route.fulfill({ status: 500, headers, json: { code: 'internal_error', message: 'boom', retryable: true } });
			}
			return route.fulfill({
				headers,
				json: {
					generated_for: '2026-01-01',
					week: '2026-W01',
					reason: null,
					mixes: [{ id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: `For ${who}`, tracks: mixSongs(who), missing: [] }]
				}
			});
		}
		if (pathname === '/v1/me/library') {
			return route.fulfill({ headers, json: { items: savedLibrary[who] } });
		}
		if (pathname.startsWith('/v1/me/library/')) {
			const [, , , , kind, targetId] = pathname.split('/');
			const body = request.postData() ? request.postDataJSON() : null;
			savedWrites.push({ who, method, path: pathname, body });
			if (method === 'PUT' && (kind === 'album' || kind === 'artist') && targetId) {
				savedLibrary[who] = [
					{ kind, id: targetId, title: body?.title ?? 'Saved', subtitle: body?.subtitle ?? '', art_path: body?.art_path ?? null, saved_at: 10, pinned_at: null },
					...savedLibrary[who].filter((entry) => !(entry.kind === kind && entry.id === targetId))
				];
				return route.fulfill({ headers, json: savedLibrary[who][0] });
			}
			if (method === 'DELETE' && (kind === 'album' || kind === 'artist') && targetId) {
				savedLibrary[who] = savedLibrary[who].filter((entry) => !(entry.kind === kind && entry.id === targetId));
				return route.fulfill({ headers, json: {} });
			}
		}
		if (pathname === '/v1/me/hidden') {
			return route.fulfill({ headers, json: { tracks: [], artists: [] } });
		}
		if (pathname.startsWith('/v1/me/hidden/')) {
			hiddenWrites.push({ who, method, path: pathname, body: request.postData() ? request.postDataJSON() : null });
			return route.fulfill({ headers, json: { hidden: method === 'PUT' } });
		}
		if (pathname === '/v1/me/taste-exclusions') {
			return route.fulfill({ headers, json: { items: [] } });
		}
		if (pathname === '/v1/me/settings') {
			return route.fulfill({ headers, json: { show_unavailable: true, autoplay: false } });
		}
		if (pathname === '/api/library') {
			return route.fulfill({
				headers,
				json: librarySongs(who).map(({ mbid, title, artist, duration_ms }) => ({
					id: mbid,
					like_target_id: mbid,
					recording_mbids: [mbid],
					title,
					artist,
					duration_ms
				}))
			});
		}
		if (pathname === '/v1/me/likes/session') {
			return route.fulfill({ headers, json: { session_binding: binding(who), items: [] } });
		}
		if (pathname === '/v1/me/likes') {
			const liked = librarySongs(who)[0]!;
			return route.fulfill({
				headers,
				json: {
					session_binding: binding(who),
					items: [{ kind: 'track', target_id: liked.mbid, created_at: 1_700_000_000 }]
				}
			});
		}
		if (pathname === '/v1/me/taste/session') {
			if (method === 'GET') return route.fulfill({ headers, json: { session_binding: binding(who), items: [] } });
			tasteWrites.push({ who, method, path: pathname, body: request.postData() ? request.postDataJSON() : null });
			return route.fulfill({ headers, json: { ...(request.postDataJSON() ?? {}), until: null, session_binding: binding(who) } });
		}
		if (pathname === '/v1/me/history') {
			return route.fulfill({
				headers,
				json: {
					items: recentSongs(who).map(({ mbid }, index) => ({
						play_id: `${who}_play_${index}`,
						track_id: mbid,
						played_at: 1_700_000_000 - index
					}))
				}
			});
		}
		if (pathname === '/v1/library') {
			return route.fulfill({
				headers,
				json: recentSongs(who).map(({ mbid, title, artist, duration_ms }) => ({
					id: mbid,
					occurrence_key: `job_${mbid}:1`,
					recording_mbids: [mbid],
					title,
					artist,
					duration_ms
				}))
			});
		}
		return route.fulfill({ status: 404, headers, json: { code: 'not_found', message: pathname, retryable: false } });
	});

	const hold = (path: string, who: Who) => {
		const { promise, resolve } = Promise.withResolvers<void>();
		holds.push({ path, who, gate: promise });
		return resolve;
	};

	return { plays, playlistWrites, folderWrites, hiddenWrites, tasteWrites, savedWrites, catalogueReads, hold };
}

async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

async function switchToB(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await signIn(other, origin, 'B');
	await other.close();
}

async function signOutElsewhere(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await other.goto(`${origin}/account/security`);
	const done = other.waitForResponse('**/v1/session/logout');
	await other.getByRole('main').getByRole('button', { name: 'Sign out', exact: true }).click();
	await done;
	await other.close();
}

const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
const main = (page: Page) => page.getByRole('main');
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();

test.use({ viewport: { width: 1440, height: 900 } });

for (const heard of [true, false]) {
	test(`pre-opened Edit details dialog closes on heard switch and never emits B PATCH for A's private playlist (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { playlistWrites } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/playlist/${PRIVATE_PLAYLIST_A.id}`);
		await expect(main(page).getByRole('heading', { name: PRIVATE_PLAYLIST_A.name })).toBeVisible();

		await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
		await page.getByRole('menuitem', { name: 'Edit details', exact: true }).click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();
		await expect(dialog.getByLabel('Name')).toHaveValue(PRIVATE_PLAYLIST_A.name);

		await switchToB(context, origin);

		if (heard) {
			await expect(dialog).toHaveCount(0);
			await expect(page.locator('body')).not.toContainText(PRIVATE_PLAYLIST_A.name);
		} else {
			await dialog.getByLabel('Name').fill('Renamed by B');
			await dialog.getByRole('button', { name: 'Save', exact: true }).click();
			await expect(dialog).toHaveCount(0);
		}
		await expect(main(page)).toContainText('We couldn’t find that playlist');
		expect(playlistWrites).toEqual([]);
	});

	test(`pre-opened Delete dialog closes on heard switch and never emits B DELETE for A's private playlist (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { playlistWrites } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/playlist/${PRIVATE_PLAYLIST_A.id}`);
		await expect(main(page).getByRole('heading', { name: PRIVATE_PLAYLIST_A.name })).toBeVisible();

		await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
		await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();
		await expect(dialog).toContainText(PRIVATE_PLAYLIST_A.name);

		await switchToB(context, origin);

		if (heard) {
			await expect(dialog).toHaveCount(0);
			await expect(page.locator('body')).not.toContainText(PRIVATE_PLAYLIST_A.name);
		} else {
			await dialog.getByRole('button', { name: 'Delete', exact: true }).click();
			await expect(dialog).toHaveCount(0);
		}
		await expect(main(page)).toContainText('We couldn’t find that playlist');
		expect(playlistWrites).toEqual([]);
	});

	test(`pre-opened Hide this song menu never writes A's song into B's hidden list (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { hiddenWrites } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/album/${SHARED_ALBUM}`);
		const firstRow = main(page).getByRole('listitem').filter({ hasText: 'A Album Song 1' });
		await expect(firstRow).toBeVisible();

		await firstRow.getByTestId('track-more').click();
		const hideItem = page.getByRole('menuitem', { name: 'Hide this song', exact: true });
		await expect(hideItem).toBeVisible();

		await switchToB(context, origin);

		if (heard) {
			await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
		} else {
			await hideItem.click();
			await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
		}
		await expect(main(page)).toContainText('B Album Song 1');
		expect(hiddenWrites).toEqual([]);
	});

	test(`pre-opened Dislike preference menu on New on NNTune never writes A's song as B (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { tasteWrites } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/library/tracks`);
		const firstRow = page.getByTestId('library-item').filter({ hasText: 'A Library Song 1' });
		await expect(firstRow).toBeVisible();
		await expect(firstRow.getByRole('button', { name: 'Like A Library Song 1', exact: true })).toBeVisible();

		await firstRow.getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).press('Enter');
		const dislikeItem = page.getByRole('menuitemcheckbox', { name: 'Dislike', exact: true });
		await expect(dislikeItem).toBeVisible();

		await switchToB(context, origin);

		if (heard) {
			await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
		} else {
			await dislikeItem.click();
			await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
		}
		await expect(page.getByTestId('library-item').filter({ hasText: 'B Library Song 1' })).toBeVisible();
		await expect(main(page).getByRole('link', { name: 'Sign in', exact: true })).toHaveCount(0);
		expect(tasteWrites).toEqual([]);
	});
}

test('cross-tab sign-out clears A’s saved albums on /library before any new listener signs in', async ({ context, page, origin }) => {
	await serve(context, origin, {
		savedBy: {
			A: [{ kind: 'album', id: SAVED_ALBUM_A, title: 'A Saved Album', subtitle: 'A Artist', art_path: null, saved_at: 10, pinned_at: null }]
		}
	});
	await signIn(page, origin, 'A');
	await expect(main(page).getByRole('link', { name: 'A Saved Album' })).toBeVisible();

	await signOutElsewhere(context, origin);

	await expect(main(page).getByText('A Saved Album')).toHaveCount(0);
	await expect(page.getByTestId('library-sidebar').getByText('A Saved Album')).toHaveCount(0);
	await expect(main(page).getByText('Sign in to see your playlists.')).toBeVisible();
});

for (const firstFailed of [false, true]) {
	test(`Made For You recovers from a missed switch mid-load (${firstFailed ? 'delayed 500 error' : 'delayed 200 reply'})`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, { mixFirstErrorForA: firstFailed });
		await missSwitches(page);
		await signIn(page, origin, 'A');

		const releaseA = hold('/v1/me/mixes', 'A');
		const askedA = page.waitForRequest((req) => new URL(req.url()).pathname === '/v1/me/mixes');
		await page.goto(`${origin}/made-for-you/daily-1`);
		await askedA;
		await expect(main(page)).toContainText('Loading mix');

		await switchToB(context, origin);
		releaseA();

		await expect(main(page).getByRole('listitem').filter({ hasText: 'B Mix Song 1' })).toBeVisible();
		await expect(main(page)).not.toContainText('Loading mix');
		await main(page).getByRole('button', { name: 'Play Daily Mix 1', exact: true }).click();
		await expect(nowPlaying(page)).toContainText('B Mix Song 1');
		expect(plays).toEqual([`B plays ${mixSongs('B')[0]!.mbid}`]);
	});
}

for (const kind of ['album', 'artist'] as const) {
	test(`B's first ${kind === 'album' ? 'Save' : 'Follow'} after a missed switch revalidates the public ${kind} and saves on first press`, async ({ context, page, origin }) => {
		const { savedWrites, catalogueReads } = await serve(context, origin);
		await missSwitches(page);
		await signIn(page, origin, 'A');
		const path = kind === 'album' ? `/album/${SHARED_ALBUM}` : `/artist/${SHARED_ARTIST}`;
		const readPath = kind === 'album' ? `/v1/release-groups/${SHARED_ALBUM}` : `/v1/artists/${SHARED_ARTIST}`;
		const buttonName = kind === 'album' ? 'Save to Your Library' : 'Follow';

		await page.goto(origin + path);
		await expect(main(page)).toContainText('A Album Song 1');
		const button = main(page).getByRole('button', { name: buttonName, exact: true });
		await expect(button).toHaveAttribute('aria-pressed', 'false');

		await switchToB(context, origin);
		catalogueReads.length = 0;

		await button.click();

		await expect.poll(() => savedWrites).toHaveLength(1);
		expect(catalogueReads.some((entry) => entry.who === 'B' && entry.path === readPath)).toBe(true);
		expect(savedWrites[0]).toMatchObject({
			who: 'B',
			method: 'PUT',
			path: `/v1/me/library/${kind}/${kind === 'album' ? SHARED_ALBUM : SHARED_ARTIST}`
		});
		await expect(main(page).getByRole('button', { name: kind === 'album' ? 'Save to Your Library' : 'Following', exact: true })).toHaveAttribute('aria-pressed', 'true');
	});
}

test('missed-switch Save never replays A’s stale unsave or private mix save', async ({ context, page, origin }) => {
	const { savedWrites, playlistWrites } = await serve(context, origin, {
		savedBy: {
			A: [{ kind: 'album', id: SHARED_ALBUM, title: 'Shared Album', subtitle: 'Shared Band', art_path: null, saved_at: 10, pinned_at: null }],
			B: [{ kind: 'album', id: SHARED_ALBUM, title: 'Shared Album', subtitle: 'Shared Band', art_path: null, saved_at: 10, pinned_at: null }]
		}
	});
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await expect(main(page).getByRole('link', { name: 'Shared Album' })).toBeVisible();
	await page.goto(`${origin}/album/${SHARED_ALBUM}`);
	const saveBtn = main(page).getByRole('button', { name: 'Save to Your Library', exact: true });
	await expect(saveBtn).toHaveAttribute('aria-pressed', 'true');

	await switchToB(context, origin);
	await saveBtn.click();
	await expect(main(page)).toContainText('B Album Song 1');
	expect(savedWrites).toEqual([]);

	const page2 = await context.newPage();
	await missSwitches(page2);
	await signIn(page2, origin, 'A');
	await page2.goto(`${origin}/made-for-you/daily-1`);
	await expect(main(page2)).toContainText('A Mix Song 1');
	await switchToB(context, origin);
	await main(page2).getByRole('button', { name: 'Save to Your Library', exact: true }).click();
	await expect(main(page2)).toContainText('B Mix Song 1');
	expect(playlistWrites).toEqual([]);
	await page2.close();
});

test('missed-switch Save emits no PUT when public revalidation returns 404 for the new listener', async ({ context, page, origin }) => {
	const { savedWrites } = await serve(context, origin, { album404ForB: true });
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/album/${SHARED_ALBUM}`);
	const saveBtn = main(page).getByRole('button', { name: 'Save to Your Library', exact: true });
	await expect(saveBtn).toHaveAttribute('aria-pressed', 'false');

	await switchToB(context, origin);
	await saveBtn.click();
	await expect(main(page)).toContainText('We couldn’t find that album');
	expect(savedWrites).toEqual([]);
});

for (const heard of [true, false]) {
	for (const surface of [
		{ name: 'New on NNTune', path: '/library/tracks', playLabel: 'Play New on NNTune', aSong: 'A Library Song 1', bSong: 'B Library Song 1', bId: librarySongs('B')[0]!.mbid },
		{ name: 'Liked Songs', path: '/library/liked', playLabel: 'Play Liked Songs', aSong: 'A Library Song 1', bSong: 'B Library Song 1', bId: librarySongs('B')[0]!.mbid },
		{ name: 'Recently played', path: '/library/recent', playLabel: 'Play', aSong: 'A Recent Song 1', bSong: 'B Recent Song 1', bId: recentSongs('B')[0]!.mbid }
	] as const) {
		test(`already-signed-in ${surface.name} loads B's songs without prompting reauth (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
			const { plays } = await serve(context, origin);
			if (!heard) await missSwitches(page);
			await signIn(page, origin, 'A');
			await page.goto(origin + surface.path);
			await expect(main(page)).toContainText(surface.aSong);

			await switchToB(context, origin);

			if (!heard) {
				await main(page).getByRole('button', { name: surface.playLabel, exact: true }).click();
			}
			await expect(main(page)).toContainText(surface.bSong);
			await expect(main(page)).not.toContainText(surface.aSong);
			await expect(main(page).getByRole('link', { name: 'Sign in', exact: true })).toHaveCount(0);
			expect(plays).toEqual([]);

			await main(page).getByRole('button', { name: surface.playLabel, exact: true }).click();
			await expect(nowPlaying(page)).toContainText(surface.bSong);
			await expect.poll(() => plays).toEqual([`B plays ${surface.bId}`]);
		});
	}
}

for (const surface of [
	{ name: 'New on NNTune', path: '/library/tracks', aSong: 'A Library Song 1' },
	{ name: 'Liked Songs', path: '/library/liked', aSong: 'A Library Song 1' },
	{ name: 'Recently played', path: '/library/recent', aSong: 'A Recent Song 1' }
] as const) {
	test(`cross-tab sign-out still clears ${surface.name} and prompts to sign in`, async ({ context, page, origin }) => {
		await serve(context, origin);
		await signIn(page, origin, 'A');
		await page.goto(origin + surface.path);
		await expect(main(page)).toContainText(surface.aSong);

		await signOutElsewhere(context, origin);

		await expect(main(page)).not.toContainText(surface.aSong);
		await expect(main(page).getByRole('link', { name: 'Sign in', exact: true })).toBeVisible();
	});
}

test('Your Library + Create a playlist folder prefills New folder and submits the default name', async ({ context, page, origin }) => {
	const { folderWrites } = await serve(context, origin);
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	await sidebar.getByRole('menuitem', { name: 'Create a playlist folder', exact: true }).click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByLabel('Name')).toHaveValue('New folder');

	await dialog.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await expect.poll(() => folderWrites).toEqual([
		{ who: 'A', method: 'POST', path: '/v1/me/playlist-folders', body: { name: 'New folder' } }
	]);
	await expect(sidebar.getByRole('button', { name: /New folder/ })).toBeVisible();
});

test('right-clicking a playlist to create a new folder submits New folder and moves the playlist', async ({ context, page, origin }) => {
	const { folderWrites, playlistWrites } = await serve(context, origin, {
		foldersBy: { A: [{ id: 'folder-road', name: 'Road trips' }] }
	});
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	const playlistLink = sidebar.getByRole('link', { name: new RegExp(PRIVATE_PLAYLIST_A.name) });
	await expect(playlistLink).toBeVisible();

	await playlistLink.click({ button: 'right' });
	const addToFolder = page.getByRole('menuitem', { name: 'Add to folder', exact: true });
	await expect(addToFolder).toBeVisible();
	await addToFolder.click();
	await page.getByRole('menuitem', { name: 'New folder', exact: true }).click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByLabel('Name')).toHaveValue('New folder');

	await dialog.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await expect.poll(() => folderWrites).toEqual([
		{ who: 'A', method: 'POST', path: '/v1/me/playlist-folders', body: { name: 'New folder' } }
	]);
	await expect.poll(() => playlistWrites).toEqual([
		{ who: 'A', method: 'PATCH', path: `/v1/me/playlists/${PRIVATE_PLAYLIST_A.id}`, body: { folder_id: 'folder-1' } }
	]);
	await expect(sidebar.getByRole('button', { name: /New folder.*1 playlist/ })).toBeVisible();
});

test('right-clicking a folder to rename prefills its current name and submits the rename', async ({ context, page, origin }) => {
	const { folderWrites } = await serve(context, origin, {
		foldersBy: { A: [{ id: 'folder-road', name: 'Road trips' }] }
	});
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	const folderRow = sidebar.getByRole('button', { name: /Road trips/ });
	await expect(folderRow).toBeVisible();

	await folderRow.click({ button: 'right' });
	await page.getByRole('menuitem', { name: 'Rename', exact: true }).click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByLabel('Name')).toHaveValue('Road trips');

	await dialog.getByLabel('Name').fill('Weekend trips');
	await dialog.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await expect.poll(() => folderWrites).toEqual([
		{ who: 'A', method: 'PATCH', path: '/v1/me/playlist-folders/folder-road', body: { name: 'Weekend trips' } }
	]);
	await expect(sidebar.getByRole('button', { name: /Weekend trips/ })).toBeVisible();
	await expect(sidebar.getByRole('button', { name: /Road trips/ })).toHaveCount(0);
});

for (const heard of [true, false]) {
	test(`pre-opened Create folder dialog from + emits zero writes for either listener on valid-name submit (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { folderWrites, playlistWrites } = await serve(context, origin, {
			foldersBy: { A: [{ id: 'folder-road', name: 'Road trips' }] }
		});
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		const sidebar = page.getByTestId('library-sidebar');
		await expect(sidebar.getByRole('button', { name: /Road trips/ })).toBeVisible();

		await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
		await sidebar.getByRole('menuitem', { name: 'Create a playlist folder', exact: true }).click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();
		await expect(dialog.getByLabel('Name')).toHaveValue('New folder');

		await switchToB(context, origin);

		if (heard) {
			await expect(dialog).toHaveCount(0);
		} else {
			await expect(dialog.getByLabel('Name')).toHaveValue('New folder');
			await dialog.getByRole('button', { name: 'Save', exact: true }).click();
			await expect(dialog).toHaveCount(0);
		}
		await expect(sidebar.getByText('Road trips')).toHaveCount(0);
		await expect(sidebar.getByText('New folder')).toHaveCount(0);
		expect(folderWrites).toEqual([]);
		expect(playlistWrites).toEqual([]);
	});

	test(`pre-opened playlist New folder dialog emits zero folder or move writes for either listener on valid-name submit (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { folderWrites, playlistWrites } = await serve(context, origin, {
			foldersBy: { A: [{ id: 'folder-road', name: 'Road trips' }] }
		});
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		const sidebar = page.getByTestId('library-sidebar');
		const playlistLink = sidebar.getByRole('link', { name: new RegExp(PRIVATE_PLAYLIST_A.name) });
		await expect(playlistLink).toBeVisible();

		await playlistLink.click({ button: 'right' });
		await page.getByRole('menuitem', { name: 'Add to folder', exact: true }).click();
		await page.getByRole('menuitem', { name: 'New folder', exact: true }).click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();
		await expect(dialog.getByLabel('Name')).toHaveValue('New folder');

		await switchToB(context, origin);

		if (heard) {
			await expect(dialog).toHaveCount(0);
		} else {
			await expect(dialog.getByLabel('Name')).toHaveValue('New folder');
			await dialog.getByRole('button', { name: 'Save', exact: true }).click();
			await expect(dialog).toHaveCount(0);
		}
		await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
		await expect(sidebar.getByText('New folder')).toHaveCount(0);
		expect(folderWrites).toEqual([]);
		expect(playlistWrites).toEqual([]);
	});

	test(`pre-opened Rename folder dialog emits zero writes for either listener on valid-name submit (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { folderWrites, playlistWrites } = await serve(context, origin, {
			foldersBy: { A: [{ id: 'folder-road', name: 'Road trips' }] }
		});
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		const sidebar = page.getByTestId('library-sidebar');
		const folderRow = sidebar.getByRole('button', { name: /Road trips/ });
		await expect(folderRow).toBeVisible();

		await folderRow.click({ button: 'right' });
		await page.getByRole('menuitem', { name: 'Rename', exact: true }).click();
		const dialog = page.getByRole('dialog');
		await expect(dialog).toBeVisible();
		await expect(dialog.getByLabel('Name')).toHaveValue('Road trips');

		await switchToB(context, origin);

		if (heard) {
			await expect(dialog).toHaveCount(0);
			await expect(page.locator('body')).not.toContainText('Road trips');
		} else {
			await expect(dialog.getByLabel('Name')).toHaveValue('Road trips');
			await dialog.getByLabel('Name').fill('Renamed by B');
			await dialog.getByRole('button', { name: 'Save', exact: true }).click();
			await expect(dialog).toHaveCount(0);
		}
		await expect(sidebar.getByText('Road trips')).toHaveCount(0);
		await expect(sidebar.getByText('Renamed by B')).toHaveCount(0);
		expect(folderWrites).toEqual([]);
		expect(playlistWrites).toEqual([]);
	});
}

test('B creates and opens a new playlist on the first press from sidebar + after a missed switch', async ({ context, page, origin }) => {
	const { playlistWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await switchToB(context, origin);

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await sidebar.getByRole('menuitem', { name: 'Create a new playlist', exact: true }).click();

	await expect.poll(() => playlistWrites).toEqual([
		{ who: 'B', method: 'POST', path: '/v1/me/playlists', body: { name: 'My playlist #1', request_key: expect.any(String) } }
	]);
	await expect(page).toHaveURL(/\/playlist\/created-playlist-1$/);
	await expect(main(page).getByRole('heading', { name: 'My playlist #1' })).toBeVisible();
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
});

test('B creates and opens a new playlist on the first press from /library + Create after a missed switch', async ({ context, page, origin }) => {
	const { playlistWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await expect(main(page).getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await switchToB(context, origin);

	await main(page).getByRole('button', { name: 'Create', exact: true }).click();
	await expect(main(page).getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await page.getByRole('menuitem', { name: 'Create a new playlist', exact: true }).click();

	await expect.poll(() => playlistWrites).toEqual([
		{ who: 'B', method: 'POST', path: '/v1/me/playlists', body: { name: 'My playlist #1', request_key: expect.any(String) } }
	]);
	await expect(page).toHaveURL(/\/playlist\/created-playlist-1$/);
	await expect(main(page).getByRole('heading', { name: 'My playlist #1' })).toBeVisible();
});

test('pre-opened Create menu left open by A before a missed switch does not replay Create a new playlist for B', async ({ context, page, origin }) => {
	const { playlistWrites, folderWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	const createItem = sidebar.getByRole('menuitem', { name: 'Create a new playlist', exact: true });
	await expect(createItem).toBeVisible();

	await switchToB(context, origin);

	await createItem.click();
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await expect(page).toHaveURL(/\/library$/);
	expect(playlistWrites).toEqual([]);
	expect(folderWrites).toEqual([]);

	const page2 = await context.newPage();
	await missSwitches(page2);
	await signIn(page2, origin, 'A');
	await expect(main(page2).getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();
	await main(page2).getByRole('button', { name: 'Create', exact: true }).click();
	const mainCreateItem = page2.getByRole('menuitem', { name: 'Create a new playlist', exact: true });
	await expect(mainCreateItem).toBeVisible();

	await switchToB(context, origin);

	await mainCreateItem.click();
	await expect(main(page2).getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await expect(page2).toHaveURL(/\/library$/);
	expect(playlistWrites).toEqual([]);
	expect(folderWrites).toEqual([]);
	await page2.close();
});

test('signed-out Create a new playlist after a missed sign-out emits zero POST /v1/me/playlists', async ({ context, page, origin }) => {
	const { playlistWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await signOutElsewhere(context, origin);

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	await sidebar.getByRole('menuitem', { name: 'Create a new playlist', exact: true }).click();
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await expect(page).toHaveURL(/\/library$/);
	expect(playlistWrites).toEqual([]);
});

test('B opens and submits Create a playlist folder on the first press from sidebar + after a missed switch', async ({ context, page, origin }) => {
	const { folderWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await switchToB(context, origin);

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	await sidebar.getByRole('menuitem', { name: 'Create a playlist folder', exact: true }).click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await expect(dialog.getByLabel('Name')).toHaveValue('New folder');

	await dialog.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(dialog).toHaveCount(0);
	await expect.poll(() => folderWrites).toEqual([
		{ who: 'B', method: 'POST', path: '/v1/me/playlist-folders', body: { name: 'New folder' } }
	]);
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await expect(sidebar.getByRole('button', { name: /New folder/ })).toBeVisible();
});

test('stale visible text on /home and /library/tracks clears when a missed switch is detected from the sidebar', async ({ context, page, origin }) => {
	await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/home`);
	await expect(main(page)).toContainText('A Library Song 1');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toBeVisible();

	await switchToB(context, origin);

	await sidebar.getByRole('button', { name: 'Create', exact: true }).click();
	await expect(sidebar.getByText(PRIVATE_PLAYLIST_A.name)).toHaveCount(0);
	await expect(main(page)).not.toContainText('A Library Song 1');
	await expect(main(page)).toContainText('B Library Song 1');

	const page2 = await context.newPage();
	await missSwitches(page2);
	await signIn(page2, origin, 'A');
	await page2.goto(`${origin}/library/tracks`);
	await expect(page2.getByTestId('library-item').filter({ hasText: 'A Library Song 1' })).toBeVisible();

	await switchToB(context, origin);

	await page2.getByTestId('library-sidebar').getByRole('button', { name: 'Create', exact: true }).click();
	await expect(page2.getByTestId('library-item').filter({ hasText: 'A Library Song 1' })).toHaveCount(0);
	await expect(page2.getByTestId('library-item').filter({ hasText: 'B Library Song 1' })).toBeVisible();
	await expect(main(page2).getByRole('link', { name: 'Sign in', exact: true })).toHaveCount(0);
	await page2.close();
});

test('Library Dislike after a missed switch drops A’s song and lets B dislike B’s own song in synthetic Chromium', async ({ context, page, origin }) => {
	const { tasteWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/library/tracks`);
	const rowA = page.getByTestId('library-item').filter({ hasText: 'A Library Song 1' });
	await expect(rowA.getByRole('button', { name: 'Like A Library Song 1', exact: true })).toBeVisible();

	await rowA.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).click();
	const staleDislike = page.getByRole('menuitemcheckbox', { name: 'Dislike', exact: true });
	await expect(staleDislike).toBeVisible();

	await switchToB(context, origin);

	await staleDislike.click();
	await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
	const rowB = page.getByTestId('library-item').filter({ hasText: 'B Library Song 1' });
	await expect(rowB.getByRole('button', { name: 'Like B Library Song 1', exact: true })).toBeVisible();
	await expect(page.getByTestId('library-item').filter({ hasText: 'A Library Song 1' })).toHaveCount(0);
	expect(tasteWrites).toEqual([]);

	await rowB.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).click();
	await page.getByRole('menuitemcheckbox', { name: 'Dislike', exact: true }).click();

	await expect.poll(() => tasteWrites).toEqual([
		{
			who: 'B',
			method: 'PUT',
			path: '/v1/me/taste/session',
			body: { kind: 'track', target_id: librarySongs('B')[0]!.mbid, signal: 'dislike' }
		}
	]);
	await expect(main(page)).toContainText('Track preference saved to your account.');

	await rowB.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).click();
	await expect(page.getByRole('menuitemcheckbox', { name: 'Dislike', exact: true })).toHaveAttribute('aria-checked', 'true');
});

test('opening More options on A’s stale /library/tracks row after a missed switch reloads B without timing out and enables B’s Dislike', async ({ context, page, origin }) => {
	const { tasteWrites } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/library/tracks`);
	const rowA = page.getByTestId('library-item').filter({ hasText: 'A Library Song 1' });
	await expect(rowA.getByRole('button', { name: 'Like A Library Song 1', exact: true })).toBeVisible();

	await switchToB(context, origin);

	await rowA.getByTestId('track-more').click();
	await expect(page.getByTestId('track-context-menu')).toHaveCount(0);
	const rowB = page.getByTestId('library-item').filter({ hasText: 'B Library Song 1' });
	await expect(rowB.getByRole('button', { name: 'Like B Library Song 1', exact: true })).toBeVisible();
	await expect(page.getByTestId('library-item').filter({ hasText: 'A Library Song 1' })).toHaveCount(0);
	expect(tasteWrites).toEqual([]);

	await rowB.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Track preferences', exact: true }).click();
	await page.getByRole('menuitemcheckbox', { name: 'Dislike', exact: true }).click();

	await expect.poll(() => tasteWrites).toEqual([
		{
			who: 'B',
			method: 'PUT',
			path: '/v1/me/taste/session',
			body: { kind: 'track', target_id: librarySongs('B')[0]!.mbid, signal: 'dislike' }
		}
	]);
	await expect(main(page)).toContainText('Track preference saved to your account.');
});
