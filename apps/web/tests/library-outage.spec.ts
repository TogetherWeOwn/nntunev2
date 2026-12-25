import { expect as playwrightExpect, test, type BrowserContext, type Page, type Route } from '@playwright/test';
import { albums, artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';

// Home reads again after 2, 4 and 8 seconds.
const expect = playwrightExpect.configure({ timeout: 15_000 });
test.setTimeout(60_000);

const [artist, other] = [artists[0]!, artists[1]!];
const [MINE, THEIRS] = ['a', 'b'].map((letter) => letter.repeat(42) + 'A') as [string, string];
const row = ({ mbid, name }: typeof artist) => ({ kind: 'artist', id: mbid, title: name, subtitle: 'Artist', art_path: null, saved_at: 1, pinned_at: null });
type Failure = number | 'lost';

/** An API whose reads fail on demand. Each sign-in has follows of its own, and `asked` holds the follows of every mix request. */
async function api(page: Page) {
	const server = {
		signIn: MINE, follows: { [MINE]: [artist], [THEIRS]: [other] } as Record<string, typeof artists>,
		library: undefined as Failure | undefined, listing: undefined as Failure | undefined, session: undefined as Failure | undefined,
		reads: 0, asked: [] as string[]
	};
	const answer = (route: Route, failure: Failure | undefined, reply: Parameters<Route['fulfill']>[0]) => failure === 'lost'
		? route.abort('connectionfailed')
		: route.fulfill(failure ? { status: failure, json: { code: 'unavailable', message: 'Unavailable', retryable: true } } : reply);
	const mine = () => server.follows[server.signIn]!;
	await installCatalogueMocks(page);
	await page.route('**/v1/artists', (route) => route.fulfill({ json: artists }));
	await page.route('**/api/library', (route) => answer(route, server.listing, { headers: { 'x-nntune-session-binding': server.signIn }, json: [] }));
	await page.route('**/v1/me/likes/session', (route) => answer(route, server.session, { json: { session_binding: server.signIn } }));
	await page.route('**/v1/me/library', (route) => {
		server.reads++;
		return answer(route, server.library, { json: { items: mine().map(row), session_binding: server.signIn } });
	});
	await page.route('**/v1/me/library/artist/*', (route) => {
		const id = route.request().url().split('/').at(-1)!, on = route.request().method() === 'PUT', found = artists.find(({ mbid }) => mbid === id)!;
		server.follows[server.signIn] = [...mine().filter(({ mbid }) => mbid !== id), ...(on ? [found] : [])];
		return route.fulfill({ json: on ? row(found) : {} });
	});
	await page.route('**/v1/me/mixes*', (route) => {
		const follow = new URL(route.request().url()).searchParams.get('follow') ?? '';
		server.asked.push(follow);
		return route.fulfill({ json: { mixes: [{
			id: 'release-radar', kind: 'release_radar', title: 'Release Radar',
			subtitle: ['Everyone', ...artists.filter(({ mbid }) => follow.includes(mbid)).map(({ name }) => name)].join(', '), tracks: [tracks[4]], missing: []
		}] } });
	});
	return server;
}

const main = (page: Page) => page.getByRole('main');
const quick = (page: Page, { name }: typeof artist) => main(page).getByRole('list', { name: 'Quick access' }).getByRole('link', { name });
const radar = (page: Page) => main(page).getByRole('article').filter({ hasText: 'Release Radar' });

/** Follows a link inside the app, so the page keeps its state. */
const visit = (page: Page, path: string) => page.evaluate((href) => {
	const link = Object.assign(document.createElement('a'), { href });
	document.body.append(link);
	link.click();
	link.remove();
}, path);

/** Follows the artist in this tab, as the sign-in the server names. */
async function follow(page: Page, server: Awaited<ReturnType<typeof api>>) {
	server.follows[MINE] = [];
	await page.goto('/library');
	await expect.poll(() => server.reads).toBeGreaterThan(0);
	await visit(page, '/artist/' + artist.mbid);
	await main(page).getByRole('button', { name: 'Follow', exact: true }).click();
	await expect.poll(() => server.follows[MINE]).toEqual([artist]);
	server.asked.length = 0;
}

/** What Home and the mixes show and ask for, with the follows of nobody else in them. */
async function shows(page: Page, server: Awaited<ReturnType<typeof api>>, follows: (typeof artist)[]) {
	await expect(radar(page)).toContainText(['Everyone', ...follows.map(({ name }) => name)].join(', '));
	for (const one of [artist, other]) {
		await expect(quick(page, one)).toHaveCount(Number(follows.includes(one)));
		if (!follows.includes(one)) await expect(radar(page)).not.toContainText(one.name);
	}
	expect(server.asked.at(-1)).toBe(follows.map(({ mbid }) => mbid).join());
}

for (const failure of [503, 'lost'] as const) {
	for (const entry of ['link', 'reload', 'reload without the listing'] as const) {
		test(`Home keeps a followed artist when the library is ${failure} (${entry})`, async ({ page }) => {
			const server = await api(page);
			await follow(page, server);
			server.library = failure;
			if (entry === 'reload without the listing') server.listing = failure;
			await (entry === 'link' ? visit(page, '/home') : page.goto('/home'));
			await shows(page, server, [artist]);
		});
	}
}

test('a mix keeps a followed artist when the library fails', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = 503;
	await page.goto('/made-for-you/release-radar');
	await expect(main(page).getByText('Everyone, ' + artist.name)).toBeVisible();
	expect(server.asked).toEqual([artist.mbid]);
});

for (const [now, follows] of [['has other follows', [other]], ['is empty', []]] as const) {
	test(`Home reads again after an outage and believes the account when it ${now}`, async ({ page }) => {
		const server = await api(page);
		await follow(page, server);
		server.library = 503;
		await visit(page, '/home');
		await shows(page, server, [artist]);
		server.follows[MINE] = [...follows];
		server.library = undefined;
		await shows(page, server, [...follows]);
		const { reads } = server;
		await page.waitForTimeout(3_000);
		expect(server.reads).toBe(reads);
	});
}

test('Home follows and unfollows during an outage', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = 503;
	await visit(page, '/home');
	await shows(page, server, [artist]);
	const button = main(page).getByRole('button', { name: 'Follow ' + artist.name, exact: true });
	await button.click();
	await shows(page, server, []);
	await button.click();
	await shows(page, server, [artist]);
	await button.click();
	await shows(page, server, []);
	server.library = undefined;
	await page.waitForTimeout(5_000);
	await shows(page, server, []);
});

test('Home shows nothing kept until the server says who is signed in', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = server.listing = server.session = 'lost';
	await page.goto('/home');
	await shows(page, server, []);
	server.session = undefined;
	await shows(page, server, [artist]);
});

/** Home has the listing, but neither the session check nor the library answers. */
async function unverified(page: Page, server: Awaited<ReturnType<typeof api>>) {
	await follow(page, server);
	server.library = server.session = 503;
	const listings: string[] = [];
	page.on('request', (request) => void (request.url().endsWith('/api/library') && listings.push(request.url())));
	await visit(page, '/home');
	await expect(main(page).getByRole('alert')).toContainText('Could not verify your library session');
	await forgotten(page, server);
	return listings;
}

test('Home brings the follows back by itself when only the session check answers again', async ({ page }) => {
	const server = await api(page);
	await unverified(page, server);
	await expect(main(page).getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
	server.session = undefined;
	await shows(page, server, [artist]);
	server.follows[MINE] = [];
	server.library = undefined;
	await shows(page, server, []);
});

for (const [end, change] of [
	['the server refuses the session', { session: 401 }], ['the server refuses the listing', { listing: 401 }], ['another sign-in answers', { session: undefined, signIn: THEIRS }]
] as const) {
	test(`Home stops asking when ${end}`, async ({ page }) => {
		const server = await api(page);
		const listings = await unverified(page, server);
		Object.assign(server, change);
		await expect(main(page).getByText('Sign in to see your library.')).toBeVisible();
		listings.length = 0;
		await page.waitForTimeout(10_000);
		await forgotten(page, server);
		expect(listings).toEqual([]);
	});
}

test('Home has no follows in a new tab during an outage, and has them after it', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = 503;
	await page.goto('about:blank');
	await page.addInitScript(() => {
		if (!sessionStorage.getItem('opened')) sessionStorage.clear();
		sessionStorage.setItem('opened', '1');
	});
	await page.goto('/home');
	await shows(page, server, []);
	server.library = undefined;
	await shows(page, server, [artist]);
});

/** Nothing of the first sign-in is on Home, now and after the next few reads, and no mix was asked for with its follows. */
async function forgotten(page: Page, server: Awaited<ReturnType<typeof api>>) {
	const { reads } = server;
	await page.waitForTimeout(3_000);
	await expect(quick(page, artist)).toHaveCount(0);
	await expect(main(page)).not.toContainText('Everyone, ' + artist.name);
	expect(server.asked).not.toContain(artist.mbid);
	return server.reads - reads;
}

for (const [status, during] of [[401, 'at once'], [403, 'after an outage']] as const) {
	test(`Home drops the follows when the library answers ${status} ${during}`, async ({ page }) => {
		const server = await api(page);
		await follow(page, server);
		server.library = during === 'at once' ? status : 503;
		await visit(page, '/home');
		if (during === 'after an outage') {
			await shows(page, server, [artist]);
			server.library = status;
			await expect(quick(page, artist)).toHaveCount(0);
			server.asked.length = 0;
		}
		await expect(main(page).getByRole('heading', { name: 'Discover your library' })).toBeVisible();
		await forgotten(page, server);
		expect(await forgotten(page, server)).toBe(0);
	});
}

// The cookie of another sign-in can come without any other sign of it in this tab. `again` is the same member after a new sign-in.
for (const who of ['another member', 'the same member again'] as const) {
	for (const when of ['while Home opens', 'during an outage'] as const) {
		test(`Home never shows what it kept to ${who}, signed in ${when}`, async ({ page }) => {
			const server = await api(page);
			await follow(page, server);
			server.follows[THEIRS] = who === 'another member' ? [other] : [artist];
			server.library = 503;
			if (when === 'while Home opens') {
				// The listing was still answered for the first sign-in.
				await page.route('**/v1/me/library', (route) => {
					server.signIn = THEIRS;
					return route.fallback();
				});
				await visit(page, '/home');
				await expect.poll(() => server.signIn).toBe(THEIRS);
			} else {
				await visit(page, '/home');
				await shows(page, server, [artist]);
				server.signIn = THEIRS;
				await expect(quick(page, artist)).toHaveCount(0);
				server.asked.length = 0;
			}
			await forgotten(page, server);
			server.library = undefined;
			await shows(page, server, server.follows[THEIRS]!);
		});
	}
}

test('Home moves to the follows of another member whose library answers', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	await page.route('**/v1/me/library', (route) => {
		server.signIn = THEIRS;
		return route.fallback();
	});
	await visit(page, '/home');
	await shows(page, server, [other]);
	expect(server.asked).not.toContain(artist.mbid);
});

test('Home drops the follows when the session is refused during an outage', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = 503;
	await visit(page, '/home');
	await shows(page, server, [artist]);
	server.session = 401;
	await expect(quick(page, artist)).toHaveCount(0);
	server.asked.length = 0;
	await forgotten(page, server);
});

test('Home drops the follows when the library answers for another member and the session check fails', async ({ page }) => {
	const server = await api(page);
	await follow(page, server);
	server.library = 503;
	await visit(page, '/home');
	await shows(page, server, [artist]);
	Object.assign(server, { signIn: THEIRS, session: 503, library: undefined });
	await expect(quick(page, artist)).toHaveCount(0);
	server.asked.length = 0;
	await forgotten(page, server);
	server.session = undefined;
	await shows(page, server, [other]);
});

for (const late of ['library answer', 'library failure', 'session answer'] as const) {
	test(`Home drops a late ${late} after a sign-in in another tab`, async ({ page, context }) => {
		const server = await api(page);
		await follow(page, server);
		const held = Promise.withResolvers<void>();
		let waiting = false;
		server.library = late === 'library answer' ? undefined : 503;
		await visit(page, '/library');
		let libraryAsked = false;
		page.on('request', (request) => void (libraryAsked ||= request.url().endsWith('/v1/me/library')));
		await page.route(late === 'session answer' ? '**/v1/me/likes/session' : '**/v1/me/library', async (route) => {
			// Home's own check of the listing comes before its library read.
			if (late === 'session answer' && !libraryAsked) return route.fallback();
			waiting = true;
			await held.promise;
			await (late === 'library answer' ? route.fulfill({ json: { items: [row(artist)], session_binding: MINE } }) : route.fallback());
		});
		await visit(page, '/home');
		await expect.poll(() => waiting).toBe(true);
		const tab = await context.newPage();
		await tab.route('**/*', (route) => route.fulfill({ contentType: 'text/html', body: '<p>Another tab</p>' }));
		await tab.goto('/login');
		await tab.evaluate(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
		server.signIn = THEIRS;
		held.resolve();
		await forgotten(page, server);
	});
}

/** Home with a shelf of every kind for the first sign-in. The returned check looks for all of them. */
async function filled(page: Page, server: Awaited<ReturnType<typeof api>>) {
	const playlist = { id: 'synthetic', name: 'Synthetic playlist', description: '', is_public: false, folder_id: null, cover_url: null, track_count: 1, updated_at: 1_700_000_000 };
	await page.route('**/v1/me/playlists', (route) => route.fulfill({ json: { playlists: [playlist], folders: [] } }));
	await page.route('**/v1/new-releases*', (route) => route.fulfill({ json: { items: [{ ...albums[0], available: true }], next_cursor: null } }));
	await follow(page, server);
	await visit(page, '/home');
	const shelves = [
		main(page).getByRole('list', { name: 'Quick access' }).getByRole('link', { name: playlist.name }),
		...['New releases', 'Artists in your library'].map((name) => main(page).getByRole('heading', { name, exact: true }))
	];
	const all = async () => {
		await shows(page, server, [artist]);
		for (const shelf of shelves) await expect(shelf).toBeVisible();
	};
	await all();
	return { all, async none() {
		for (const shelf of [quick(page, artist), radar(page), ...shelves]) await expect(shelf).toHaveCount(0);
	} };
}

/** Uses a sign-in link in a second tab, which gets its answer only once `answer` is called. */
async function signInElsewhere(context: BrowserContext, reply: Parameters<Route['fulfill']>[0]) {
	const tab = await context.newPage(), held = Promise.withResolvers<void>();
	await installCatalogueMocks(tab);
	await tab.route('**/v1/auth/magic/finish', async (route) => {
		await held.promise;
		await route.fulfill(reply);
	});
	await tab.goto('/auth/magic?token=synthetic');
	await tab.getByRole('button', { name: /sign in with this link/i }).click();
	return { answer: held.resolve };
}

for (const [status, code] of [[401, 'unauthorized'], [503, 'unavailable']] as const) {
	test(`Home brings its shelves back after a sign-in in another tab fails with ${status}`, async ({ page, context }) => {
		const server = await api(page);
		const home = await filled(page, server);
		const attempt = await signInElsewhere(context, { status, json: { code, message: 'Synthetic', retryable: false } });
		await home.none();
		attempt.answer();
		await home.all();
		await expect(main(page).getByRole('alert')).toHaveCount(0);
	});
}

for (const [answer, reply] of [
	['answered', { json: { ok: true, email: 'listener@example.test' } }],
	['answer lost', { status: 503, json: { code: 'unavailable', message: 'Synthetic', retryable: true } }]
] as const) {
	test(`Home shows nothing of the first listener after another signs in from a second tab (${answer})`, async ({ page, context }) => {
		const server = await api(page);
		const home = await filled(page, server);
		const attempt = await signInElsewhere(context, reply);
		await home.none();
		server.asked.length = 0;
		server.signIn = THEIRS;
		attempt.answer();
		await expect(main(page).getByText('Sign in to see your library.')).toBeVisible();
		await forgotten(page, server);
		await home.none();
	});
}

test('Home brings its shelves back after a sign-out in this tab fails', async ({ page }) => {
	const server = await api(page);
	const home = await filled(page, server);
	const held = Promise.withResolvers<void>();
	await page.route('**/v1/session/logout', async (route) => {
		await held.promise;
		await route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Synthetic', retryable: true } });
	});
	await page.getByRole('button', { name: 'Account menu', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Sign out', exact: true }).click();
	await home.none();
	held.resolve();
	await home.all();
});
