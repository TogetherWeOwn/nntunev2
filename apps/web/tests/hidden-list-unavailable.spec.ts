import { expect, type BrowserContext, type Page } from '@playwright/test';
import { test } from './helpers/private-music-fixture.js';
import {
	albumId, albumPage, albumStart, artist, captureSystemControls, COMMANDS, deviceBar, expectStarted, follow, HIDDEN, hub, type Kind, library, liked,
	main, mix, notice, nowPlaying, playButton, played, pressRow, row, search, serve, signIn, some, songs, sounding, type Start, starts, type Surface,
	switchToB, system, topSongs, track, transport, trending, whoAsked
} from './helpers/two-listeners.js';

test.use({ viewport: { width: 1440, height: 900 } });

const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
const charts: Surface = { kind: 'Chart', path: () => '/browse/charts' };
const picks: Start[] = [
	...Object.entries({ album: albumPage, mix, artist, 'top songs': topSongs, 'charts overview': charts, search, Library: library, 'Liked Songs': liked })
		.map(([name, at]) => ({ name: `${name} hidden row`, at, press: pressRow(1) })),
	{ name: 'track Play', at: track, press: playButton((who) => `${who} Track Song 1`) },
	{ name: 'track row', at: track, press: pressRow(1) },
	{ name: 'artist pick', at: artist, press: playButton((who) => `${who} Pick Song 1`), plays: 'Pick' }
];
const allAutomatic = some(Object.keys(starts));

type Switch = 'none' | 'heard' | 'missed';
const asksForB = (page: Page) => page.waitForRequest(async (request) =>
	new URL(request.url()).pathname === HIDDEN && whoAsked(await request.headerValue('cookie')) === 'B');
const next = (page: Page) => page.getByRole('button', { name: 'Next track', exact: true }).first().click();

/** Leaves B on a fresh `at` page after `how`, with B's hidden list asked for and still unanswered. */
async function open(context: BrowserContext, page: Page, origin: string, at: Surface, how: Switch) {
	if (how === 'missed') await missSwitches(page);
	if (how === 'none') {
		await signIn(page, origin, 'B');
		const asked = asksForB(page);
		await page.goto(origin + at.path('B'));
		await asked;
	} else {
		await signIn(page, origin, 'A');
		await page.goto(origin + (at === trending ? charts : trending).path('A'));
		await expect(row(page, 1)).toContainText('A ');
		const asked = asksForB(page);
		await switchToB(context, origin);
		await follow(page, at.path('B'));
		await asked;
	}
	await expect(at === hub ? main(page).getByRole('article') : row(page, 1)).toContainText(at === hub ? 'For B' : `B ${at.kind} Song 1`);
}

/** From the visible start on song 2, Next passes hidden song 3, and the queue still holds what the list had. */
async function expectNextSkips(page: Page, plays: string[], kind: Kind, before: string[] = []) {
	await expectStarted(page, `B ${kind} Song 2`);
	expect(plays).toEqual([...before, ...played('B', kind, 2)]);
	await next(page);
	await expectStarted(page, `B ${kind} Song 4`);
	await expect.poll(() => plays).toEqual([...before, ...played('B', kind, 2, 4)]);
}

for (const { name, at, press, plays: kind = at.kind } of allAutomatic) for (const how of ['none', 'heard', 'missed'] as const) {
	// Library pages read the account themselves, so a switch adds nothing to them beyond the two starts kept here.
	if (how !== 'none' && name.endsWith('Shuffle') && at.kind === 'Library') continue;
	test(`${name} starts nothing while the hidden list is late, says so, and skips hidden songs once it arrives (switch: ${how})`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await open(context, page, origin, at, how);
		await press(page, 'B');
		await expect(notice(page)).toBeVisible();
		expect(plays).toEqual([]);
		await expect(nowPlaying(page)).toHaveCount(0);

		const arrived = page.waitForResponse(`**${HIDDEN}`);
		release();
		await (await arrived).finished();
		if (at !== hub && at !== mix) await expect(row(page, 1).getByText('Hidden')).toBeVisible();
		await expect(nowPlaying(page)).toHaveCount(0);
		expect(plays).toEqual([]);

		await press(page, 'B');
		await expectNextSkips(page, plays, kind);
	});
}

for (const { name, at, press, plays: kind = at.kind } of some(['album Play', 'artist Play', 'album radio', 'Library Play', 'Liked Songs Play'])) {
	test(`${name} starts nothing after a 503 for the hidden list, and the next press asks again and plays`, async ({ context, page, origin }) => {
		const { plays, fail } = await serve(context, origin, 'populated');
		const recover = fail(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		await press(page, 'B');
		await expect(notice(page)).toBeVisible();
		expect(plays).toEqual([]);
		recover();
		await press(page, 'B');
		await expectNextSkips(page, plays, kind);
	});

	test(`${name} waits for a hidden list that arrives in time`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		await press(page, 'B');
		release();
		await expectNextSkips(page, plays, kind);
		await expect(notice(page)).toHaveCount(0);
	});
}

for (const { name, at, press, plays: kind = at.kind } of picks) for (const fault of ['late', '503'] as const) {
	test(`${name} plays at once, hidden or not, with the hidden list ${fault}`, async ({ context, page, origin }) => {
		const { plays, hold, fail } = await serve(context, origin, 'populated');
		(fault === 'late' ? hold : fail)(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		const asked = page.waitForRequest('**/v1/plays');
		const pressed = Date.now();
		await press(page, 'B');
		await asked;
		expect(Date.now() - pressed).toBeLessThan(1_500);
		await expectStarted(page, `B ${kind} Song 1`);
		expect(plays).toEqual(played('B', kind, 1));
		await expect(notice(page)).toHaveCount(0);
	});
}

for (const { name, at, press, plays: kind = at.kind } of some(['album Play', 'Library Play'])) for (const [label, hides] of [['nothing', []], ['every song', [1, 2, 3, 4]]] as const) {
	test(`${name} starts on the first song when the listener hides ${label}`, async ({ context, page, origin }) => {
		const { plays, hides: lists } = await serve(context, origin, 'populated');
		lists.B = hides;
		await open(context, page, origin, at, 'none');
		await press(page, 'B');
		await expectStarted(page, `B ${kind} Song 1`);
		expect(plays).toEqual(played('B', kind, 1));
	});
}

for (const { name, at, press } of some(['album Play', 'Library Play'])) {
	test(`a song picked while ${name} waits wins, and the late list starts nothing else`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		await press(page, 'B');
		await pressRow(4)(page);
		await expectStarted(page, `B ${at.kind} Song 4`);
		release();
		await expect(row(page, 1).getByText('Hidden')).toBeVisible();
		await page.waitForTimeout(2_200); // past the wait of the overtaken press
		expect(plays).toEqual(played('B', at.kind, 4));
		await expect(notice(page)).toHaveCount(0);
	});

	for (const leave of ['signs out', 'switches to A'] as const) test(`${name} still waiting when another tab ${leave} starts nothing and says nothing`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		const other = await context.newPage();
		await other.goto(leave === 'signs out' ? `${origin}/library` : `${origin}/auth/magic?token=A`);
		if (leave === 'signs out') await other.getByRole('button', { name: 'Account menu' }).click();
		const go = leave === 'signs out' ? other.getByRole('menuitem', { name: /sign out|log out/i }) : other.getByRole('button', { name: /sign in with this link/i });
		await expect(go).toBeVisible();
		await press(page, 'B');
		const heard = page.evaluate(() => new Promise<void>((done) => addEventListener('storage', () => done(), { once: true })));
		await go.click();
		await heard;
		release();
		await page.waitForTimeout(2_200); // past the wait of the stale press
		expect(plays).toEqual([]);
		await expect(notice(page)).toHaveCount(0);
	});
}

type Control = { name: string; from: number; press: (page: Page) => Promise<unknown>; leaves: RegExp; paused?: boolean };
// Previous goes back a song, or restarts this one once it has played for three seconds. Song 3 is hidden, so it goes on to song 2 if the list arrives while song 3 still loads.
const controls: Control[] = [
	{ name: 'Pause', from: 2, press: (page) => transport(page, 'Pause'), leaves: /Chart Song 2/, paused: true },
	{ name: 'Next', from: 1, press: (page) => transport(page, 'Next track'), leaves: /Chart Song 2/ },
	{ name: 'Previous', from: 4, press: (page) => transport(page, 'Previous track'), leaves: /Chart Song [234]/ },
	{ name: 'the Space key', from: 2, press: (page) => page.keyboard.press('Space'), leaves: /Chart Song 2/, paused: true },
	{ name: 'system Pause', from: 2, press: system('pause'), leaves: /Chart Song 2/, paused: true },
	{ name: 'system Next', from: 1, press: system('nexttrack'), leaves: /Chart Song 2/ },
	{ name: 'system Previous', from: 4, press: system('previoustrack'), leaves: /Chart Song [234]/ }
];

/** B hears chart song `from`, then presses `start` on its own page while the hidden list is still out. */
async function pressOver(page: Page, origin: string, from: number, { at, press }: Start) {
	await signIn(page, origin, 'B');
	const asked = asksForB(page);
	await page.goto(origin + topSongs.path('B'));
	await asked;
	await pressRow(from)(page);
	await expectStarted(page, `B Chart Song ${from}`);
	await follow(page, at.path('B'));
	await expect(row(page, 1)).toContainText(`B ${at.kind} Song 1`);
	await press(page, 'B');
	await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
}

for (const start of some(['album Play', 'Library Play', 'album radio'])) for (const control of controls) {
	test(`${control.name} pressed while ${start.name} waits wins over it`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		await captureSystemControls(page);
		const release = hold(HIDDEN, 'B');
		await pressOver(page, origin, control.from, start);
		await control.press(page);
		const arrived = page.waitForResponse(`**${HIDDEN}`);
		release();
		await (await arrived).finished();
		await expect(row(page, 1).getByText('Hidden')).toBeVisible();
		await page.waitForTimeout(700); // time for the overtaken press to start its song
		await expect(nowPlaying(page)).toContainText(control.leaves);
		expect(plays.filter((play) => !play.includes(songs('B', 'Chart')[0]!.mbid.slice(0, -1)))).toEqual([]);
		expect(await sounding(page)).toBe(!control.paused);
		await expect(notice(page)).toHaveCount(0);
	});
}

for (const start of some(['album Play', 'Library Play', 'album radio'])) {
	test(`${start.name} overtaken by Pause says nothing when the hidden list never comes`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		hold(HIDDEN, 'B');
		await pressOver(page, origin, 2, start);
		await transport(page, 'Pause');
		await page.waitForTimeout(2_500); // past the wait of the overtaken press
		await expect(notice(page)).toHaveCount(0);
		expect(plays).toEqual(played('B', 'Chart', 2));
		expect(await sounding(page)).toBe(false);
	});
}

test('Pause pressed before the radio’s songs arrive wins over the radio', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'populated');
	const release = hold('/v1/radio', 'B');
	const asked = page.waitForRequest('**/v1/radio?*');
	await pressOver(page, origin, 2, some(['album radio'])[0]!);
	await asked;
	await transport(page, 'Pause');
	release();
	await page.waitForTimeout(700);
	expect(plays).toEqual(played('B', 'Chart', 2));
	expect(await sounding(page)).toBe(false);
});

test('Pause pressed while the radio’s code loads wins over the radio', async ({ context, page, origin }) => {
	const { plays } = await serve(context, origin, 'populated');
	await signIn(page, origin, 'B');
	await page.goto(origin + topSongs.path('B'));
	await pressRow(2)(page);
	await expectStarted(page, 'B Chart Song 2');
	await follow(page, albumPage.path('B'));
	await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
	const item = page.getByRole('menuitem', { name: 'Go to album radio', exact: true });
	await expect(item).toBeVisible();
	const gate = Promise.withResolvers<void>();
	let held = 0;
	await context.route('**/_app/immutable/**/*.js', async (route) => { held++; await gate.promise; await route.fallback(); });
	const radios: string[] = [];
	page.on('request', (request) => {
		const { pathname, searchParams } = new URL(request.url());
		if (pathname === '/v1/radio') radios.push(searchParams.get('seed')!.split(':')[0]!);
	});
	await item.click();
	await expect.poll(() => held).toBeGreaterThan(0);
	await transport(page, 'Pause');
	expect(await sounding(page)).toBe(false);
	gate.resolve();
	// Both radios wait for the same code and go on in order. Once the song's radio asks for its songs, the album's has asked too if it ever does.
	await some(['search song radio'])[0]!.press(page, 'B');
	await expect.poll(() => radios).toContain('track');
	expect(radios).toEqual(['track']);
	await expectStarted(page, 'B Radio Song 2');
	expect(plays).toEqual([...played('B', 'Chart', 2), ...played('B', 'Radio', 2)]);
});

for (const start of some(['album Play', 'Library Play'])) {
	test(`a pause the member did not press leaves a waiting ${start.name} to start`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await pressOver(page, origin, 2, start);
		await page.evaluate(() => document.querySelectorAll('audio').forEach((audio) => audio.pause()));
		release();
		await expectStarted(page, `B ${start.at.kind} Song 2`);
		expect(plays).toEqual([...played('B', 'Chart', 2), ...played('B', start.at.kind, 2)]);
	});
}

for (const fault of ['answers', 'fails'] as const) test(`Pause pressed while a new release loads wins over its Play, and says nothing when the album ${fault}`, async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'populated');
	await signIn(page, origin, 'B');
	await page.goto(origin + topSongs.path('B'));
	await pressRow(2)(page);
	await expectStarted(page, 'B Chart Song 2');
	await follow(page, '/new-releases');
	const path = `/v1/release-groups/${albumId('B')}`, release = hold(path, 'B');
	const asked = page.waitForRequest(`**${path}*`);
	const play = playButton((who) => `${who} Album`);
	await main(page).getByRole('article').first().hover();
	await play(page, 'B');
	await asked;
	await transport(page, 'Pause');
	const answered = page.waitForEvent('requestfinished', (request) => new URL(request.url()).pathname === path);
	release(fault === 'fails' ? 503 : undefined);
	await answered;
	await page.waitForTimeout(700);
	expect(plays).toEqual(played('B', 'Chart', 2));
	expect(await sounding(page)).toBe(false);
	await expect(main(page).getByText('Couldn’t play')).toHaveCount(0);
});

const signedOut = (page: Page) => page.getByTestId('toast').filter({ hasText: 'You’re signed out. Sign in to play.' });
for (const { name, at, press, plays: kind = at.kind } of some(['album Play', 'Library Play', 'album radio'])) {
	test(`${name} after a 401 for the hidden list asks once per press, says to sign in, and plays once the session answers`, async ({ context, page, origin }) => {
		const { plays, fail, asks } = await serve(context, origin, 'populated');
		const recover = fail(HIDDEN, 'B', 401);
		await open(context, page, origin, at, 'none');
		await page.waitForTimeout(500);
		const before = asks.length;
		await press(page, 'B');
		await expect(signedOut(page)).toBeVisible();
		await expect(notice(page)).toHaveCount(0);
		await expect.poll(() => asks.length).toBe(before + 1);
		await page.waitForTimeout(2_500); // a background retry would show by now
		expect(asks.length).toBe(before + 1);
		expect(plays).toEqual([]);
		recover();
		await press(page, 'B');
		await expectNextSkips(page, plays, kind);
		expect(asks.length).toBe(before + 2);
	});
}

test('album Play after a 401 plays on the next press once the session answers', async ({ context, page, origin }) => {
	const { plays, fail } = await serve(context, origin, 'populated');
	const recover = fail(HIDDEN, 'B', 401);
	await open(context, page, origin, albumPage, 'none');
	await starts['album Play']!.press(page, 'B');
	await expect(page.getByTestId('toast')).toBeVisible();
	recover();
	await starts['album Play']!.press(page, 'B');
	await expectNextSkips(page, plays, 'Album');
});

for (const { name, at, press, plays: kind = at.kind } of some(['album Play', 'album Shuffle', 'album radio', 'mix Play', 'artist Play', 'top songs Play', 'Library Play', 'Liked Songs Play'])) {
	test(`${name} with one song to play waits for the hidden list like any other`, async ({ context, page, origin }) => {
		const { plays, hold, onlyOne } = await serve(context, origin, 'populated');
		onlyOne();
		const release = hold(HIDDEN, 'B');
		await open(context, page, origin, at, 'none');
		await press(page, 'B');
		await expect(notice(page)).toBeVisible();
		expect(plays).toEqual([]);
		const arrived = page.waitForResponse(`**${HIDDEN}`);
		release();
		await (await arrived).finished();
		expect(plays).toEqual([]);
		// Every song here is hidden, so Play starts the first, as it does for a longer list.
		await press(page, 'B');
		await expectStarted(page, `B ${kind} Song 1`);
		expect(plays).toEqual(played('B', kind, 1));
	});
}

for (const start of some(['album Play', 'Library Play'])) for (const again of ['Next track', 'Previous track'] as const) {
	test(`${again} ignored because an earlier Next is still loading leaves a waiting ${start.name} to start`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'populated');
		const release = hold(HIDDEN, 'B');
		await signIn(page, origin, 'B');
		await page.goto(origin + topSongs.path('B'));
		await pressRow(2)(page);
		await expectStarted(page, 'B Chart Song 2');
		const grant = hold('/v1/plays', 'B');
		const loading = page.waitForRequest('**/v1/plays');
		await transport(page, 'Next track');
		await loading;
		await follow(page, start.at.path('B'));
		await expect(row(page, 1)).toContainText(`B ${start.at.kind} Song 1`);
		await start.press(page, 'B');
		// Previous restarts a song that has played for three seconds, and that is not ignored.
		await page.evaluate(() => document.querySelectorAll('audio').forEach((audio) => { audio.currentTime = 0; }));
		await transport(page, again);
		release();
		grant();
		await expectStarted(page, `B ${start.at.kind} Song 2`);
		await page.waitForTimeout(700); // time for the ignored press to take over
		await expect(nowPlaying(page)).toContainText(`B ${start.at.kind} Song 2`);
		expect(plays.at(-1)).toBe(played('B', start.at.kind, 2)[0]);
	});
}
type Remote = 'Pause' | 'Next' | 'Previous' | 'Play';
const pressRemote = (page: Page, name: Remote) => deviceBar(page).getByRole('button', { name, exact: true }).click();

/** B is on `start`'s page with the phone playing, or paused from here when `paused`, and the hidden list still out. */
async function besidePhone(context: BrowserContext, page: Page, origin: string, start: Start, paused = false) {
	const server = await serve(context, origin, 'populated');
	server.phone.on = 'B';
	const release = server.hold(HIDDEN, 'B');
	await open(context, page, origin, start.at, 'none');
	await expect(deviceBar(page)).toBeVisible({ timeout: 10_000 });
	if (paused) {
		await pressRemote(page, 'Pause');
		await expect(deviceBar(page).getByRole('button', { name: 'Play', exact: true })).toBeVisible();
		server.phone.sent.length = 0;
	}
	return { ...server, release };
}
/** Lets the hidden list arrive, then gives an overtaken press time to start its song. */
async function arrive(page: Page, release: () => void) {
	const arrived = page.waitForResponse(`**${HIDDEN}`);
	release();
	await (await arrived).finished();
	await page.waitForTimeout(700);
}
async function expectSilent(page: Page, plays: string[]) {
	expect(plays).toEqual([]);
	await expect(nowPlaying(page)).toHaveCount(0);
	await expect(page.getByTestId('toast')).toHaveCount(0);
}

for (const start of some(['album Play', 'Library Play', 'album radio'])) for (const control of ['Pause', 'Next', 'Previous', 'Play'] as const) {
	test(`${control} on the phone, pressed here while ${start.name} waits, wins over it`, async ({ context, page, origin }) => {
		const { plays, phone, release } = await besidePhone(context, page, origin, start, control === 'Play');
		await start.press(page, 'B');
		await pressRemote(page, control);
		await expect.poll(() => phone.sent).toEqual([control.toLowerCase()]);
		await arrive(page, release);
		await expectSilent(page, plays);
	});
}
for (const start of some(['album Play', 'Library Play'])) {
	for (const when of ['before', 'after'] as const) test(`Pause that fails to reach the phone ${when} the list arrives leaves a waiting ${start.name} to start`, async ({ context, page, origin }) => {
		const { plays, fail, hold, release } = await besidePhone(context, page, origin, start);
		const answer = when === 'after' ? hold(COMMANDS, 'B') : fail(COMMANDS, 'B');
		const asked = page.waitForRequest(`**${COMMANDS}`), failed = page.waitForResponse(`**${COMMANDS}`);
		await start.press(page, 'B');
		await pressRemote(page, 'Pause');
		await asked;
		if (when === 'before') { await failed; release(); }
		else { await arrive(page, release); expect(plays).toEqual([]); answer(503); }
		await expectStarted(page, `B ${start.at.kind} Song 2`);
		expect(plays).toEqual(played('B', start.at.kind, 2));
	});

	test(`the phone’s volume leaves a waiting ${start.name} to start`, async ({ context, page, origin }) => {
		const { plays, phone, release } = await besidePhone(context, page, origin, start);
		await start.press(page, 'B');
		await page.getByTestId('remote-volume').fill('20');
		await expect.poll(() => phone.sent).toEqual(['volume']);
		release();
		await expectStarted(page, `B ${start.at.kind} Song 2`);
		expect(plays).toEqual(played('B', start.at.kind, 2));
	});
}

test('a list that arrives before the phone confirms Pause starts nothing', async ({ context, page, origin }) => {
	const { plays, hold, release } = await besidePhone(context, page, origin, albumStart);
	const answer = hold(COMMANDS, 'B');
	await albumStart.press(page, 'B');
	await pressRemote(page, 'Pause');
	await arrive(page, release);
	expect(plays).toEqual([]);
	answer();
	await page.waitForTimeout(700);
	await expectSilent(page, plays);
});

test('a phone that never confirms Pause starts nothing here and says so', async ({ context, page, origin }) => {
	const { plays, hold, release } = await besidePhone(context, page, origin, albumStart);
	const answer = hold(COMMANDS, 'B');
	await albumStart.press(page, 'B');
	await pressRemote(page, 'Pause');
	await arrive(page, release);
	await expect(page.getByTestId('toast').filter({ hasText: 'Your other device didn’t answer, so nothing started here. Try again.' })).toBeVisible();
	answer();
	await page.waitForTimeout(700);
	expect(plays).toEqual([]);
});

for (const [name, press, n] of [['a picked row', pressRow(4), 4], ['a newer album Play', (page: Page) => albumStart.press(page, 'B'), 2]] as const) {
	test(`${name} pressed after Pause on the phone starts at once, and the late confirmation leaves it playing`, async ({ context, page, origin }) => {
		const { plays, hold, release } = await besidePhone(context, page, origin, albumStart);
		const answer = hold(COMMANDS, 'B');
		const asked = page.waitForRequest(`**${COMMANDS}`);
		await pressRemote(page, 'Pause');
		await asked;
		await press(page);
		release();
		await expectStarted(page, `B Album Song ${n}`);
		answer();
		await page.waitForTimeout(700);
		await expectStarted(page, `B Album Song ${n}`);
		expect(plays).toEqual(played('B', 'Album', n));
	});
}

test('A’s late confirmation from the phone leaves B’s waiting Play to start', async ({ context, page, origin }) => {
	const { plays, phone, hold } = await serve(context, origin, 'populated');
	phone.on = 'A';
	await signIn(page, origin, 'A');
	await page.goto(origin + trending.path('A'));
	await expect(deviceBar(page)).toBeVisible({ timeout: 10_000 });
	const answer = hold(COMMANDS, 'A'), release = hold(HIDDEN, 'B');
	const asked = page.waitForRequest(`**${COMMANDS}`);
	await pressRemote(page, 'Pause');
	await asked;
	await switchToB(context, origin);
	await follow(page, albumPage.path('B'));
	await expect(row(page, 1)).toContainText('B Album Song 1');
	await albumStart.press(page, 'B');
	answer();
	release();
	await expectStarted(page, 'B Album Song 2');
	expect(plays).toEqual(played('B', 'Album', 2));
});

test('Pause sent from the phone wins over an album Play waiting here', async ({ context, page, origin }) => {
	const { plays, phone, release } = await besidePhone(context, page, origin, albumStart);
	await pressRow(4)(page);
	await expectStarted(page, 'B Album Song 4');
	await follow(page, topSongs.path('B'));
	await expect(row(page, 1)).toContainText('B Chart Song 1');
	await starts['top songs Play']!.press(page, 'B');
	phone.orders('pause'); // after the press, so the Pause is the newer of the two
	await expect.poll(() => sounding(page)).toBe(false);
	await arrive(page, release);
	expect(plays).toEqual(played('B', 'Album', 4));
	expect(await sounding(page)).toBe(false);
});
