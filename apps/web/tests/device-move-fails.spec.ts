import { expect, type BrowserContext, type Page } from '@playwright/test';
import { test } from './helpers/private-music-fixture.js';
import {
	albumChoice, albumPage, beforeMove, captureSystemControls, type Choice, COMMANDS, deviceBar, expectStarted, follow, heard, HIDDEN, localPlay, moveEnds,
	moveTo, notice, nowPlaying, played, pressRow, rowChoice, serve, settle, signIn, songs, system, TABLET_COMMANDS, topSongs, transport
} from './helpers/two-listeners.js';

test.use({ viewport: { width: 1440, height: 900 } });

/** A song is playing here, not one whose file failed. */
const audible = (page: Page) => page.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused && !audio.error));

/** Holds the next `play()` here as a browser that is still deciding does. The returned call lets it through, or refuses it. */
async function holdPlay(page: Page) {
	await page.evaluate(() => {
		const proto = HTMLMediaElement.prototype, native = proto.play;
		const gate = Promise.withResolvers<boolean>();
		Object.assign(window, { playGate: gate, playAsked: false });
		proto.play = async function () {
			proto.play = native;
			Object.assign(window, { playAsked: true });
			if (!await gate.promise) throw new DOMException('refused', 'NotAllowedError');
			return native.call(this);
		};
	});
	return {
		asked: () => expect.poll(() => page.evaluate(() => (window as unknown as { playAsked: boolean }).playAsked)).toBe(true),
		answer: (plays: boolean) => page.evaluate((value) => (window as unknown as { playGate: PromiseWithResolvers<boolean> }).playGate.resolve(value), plays)
	};
}
type Server = Awaited<ReturnType<typeof serve>>;
/** How a press here can hang, then fail or work. `ready` waits until the press has got that far. */
type Attempt = { ready: () => Promise<unknown>; end: (works: boolean) => unknown };
const songOf = (choice: Choice) => choice === localPlay ? songs('B', 'Chart')[1]!.mbid : songs('B', 'Album')[choice === rowChoice ? 3 : 1]!.mbid;
const stalls = {
	'its /v1/plays': async (page: Page, { hold, fail }: Server): Promise<Attempt> => {
		const answer = hold('/v1/plays', 'B'), asked = page.waitForRequest('**/v1/plays');
		// The request can be seen before the server looks at it, so a failure stays until the test ends.
		return { ready: () => asked, end: (works) => { answer(works ? undefined : 503); if (!works) fail('/v1/plays', 'B'); } };
	},
	'its file': async (page: Page, { holdFile }: Server, choice: Choice): Promise<Attempt> => {
		const answer = holdFile(songOf(choice)), asked = page.waitForRequest((request) => request.url().includes('/v1/plays/media/') && request.url().includes(songOf(choice)));
		return { ready: () => asked, end: (works) => answer(works ? undefined : 404) };
	},
	'the browser’s play()': async (page: Page): Promise<Attempt> => {
		const { asked, answer } = await holdPlay(page);
		return { ready: asked, end: answer };
	}
} as const;
type Stall = keyof typeof stalls;
const commandsTo = { phone: COMMANDS, tablet: TABLET_COMMANDS } as const;

for (const from of ['here', 'phone'] as const) for (const [choice, stall] of [[rowChoice, 'its file'], [albumChoice, 'its file'], [rowChoice, 'the browser’s play()'], [localPlay, 'the browser’s play()']] as [Choice, Stall][]) {
	const to = from === 'here' ? 'phone' : 'tablet';
	for (const first of ['the move', 'the failure'] as const) test(`${choice.name} that fails on ${stall} leaves a move from ${from} playing on the ${to} (${first} first)`, async ({ context, page, origin }) => {
		const server = await beforeMove(context, page, origin, from), target = server[to];
		await moveTo(page, to);
		await expect.poll(() => target.sent).toEqual(['transfer']);
		const attempt = await stalls[stall](page, server, choice);
		await choice.press(page);
		await attempt.ready();
		if (first === 'the move') { target.starts(); await settle(page); }
		await attempt.end(false);
		await settle(page);
		if (first === 'the failure') { target.starts(); await settle(page); }
		expect(target.sent).toEqual(['transfer']);
		expect(target.paused).toBe(false);
		expect(server.phone.sent).not.toContain('play');
		expect(await audible(page)).toBe(false);
	});

	test(`${choice.name} held up by ${stall} pauses only the ${to} a move from ${from} went to, and only once it sounds`, async ({ context, page, origin }) => {
		const server = await beforeMove(context, page, origin, from), target = server[to];
		await moveTo(page, to);
		await expect.poll(() => target.sent).toEqual(['transfer']);
		const attempt = await stalls[stall](page, server, choice);
		await choice.press(page);
		await attempt.ready();
		target.starts();
		await settle(page);
		expect(target.sent).toEqual(['transfer']);
		await attempt.end(true);
		await expect.poll(() => target.sent).toEqual(['transfer', 'pause']);
		await expectStarted(page, choice.title);
		if (from === 'phone') expect(server.phone.sent).toEqual(['pause']);
	});
}

/** Fails a move from `from` and a newer press here, in either order. The move is refused, or never starts there. */
async function bothFail(page: Page, server: Server, from: 'here' | 'phone', choice: Choice, stall: Stall, how: 'refused' | 'unconfirmed', first: 'press' | 'move') {
	const to = from === 'here' ? 'phone' : 'tablet';
	const answer = how === 'refused' ? server.hold(commandsTo[to], 'B') : undefined;
	const asked = page.waitForRequest(`**${commandsTo[to]}`);
	await moveTo(page, to);
	await asked;
	const attempt = await stalls[stall](page, server, choice);
	await choice.press(page);
	await attempt.ready();
	if (first === 'press') { await attempt.end(false); await page.waitForTimeout(500); }
	answer?.(503);
	await moveEnds(page);
	if (first === 'move') {
		await settle(page);
		expect(server.phone.sent).not.toContain('play');
		await attempt.end(false);
	}
}

for (const [choice, stall] of [[rowChoice, 'its /v1/plays'], [albumChoice, 'its /v1/plays'], [rowChoice, 'its file'], [localPlay, 'the browser’s play()']] as [Choice, Stall][]) for (const [how, first] of [['refused', 'press'], ['refused', 'move'], ['unconfirmed', 'press'], ['unconfirmed', 'move']] as const) {
	const what = `${choice.name} that fails on ${stall}, with a ${how} move (${first} failed first)`;
	test(`${what}, gives playback back to the phone it came from`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		const server = await beforeMove(context, page, origin, 'phone');
		await bothFail(page, server, 'phone', choice, stall, how, first);
		await expect.poll(() => server.phone.sent).toEqual(['pause', 'play']);
		await settle(page);
		expect(server.phone.sent).toEqual(['pause', 'play']);
		expect(server.tablet.sent).toEqual(how === 'refused' ? ['pause'] : ['transfer', 'pause']);
		expect(await audible(page)).toBe(false);
	});

	// A song whose file is missing has already replaced the one that played here.
	if (stall !== 'its file') test(`${what}, plays here again`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		const server = await beforeMove(context, page, origin, 'here');
		await bothFail(page, server, 'here', choice, stall, how, first);
		await expect.poll(() => audible(page)).toBe(true);
		await expect(nowPlaying(page)).toContainText('B Chart Song 2');
		await settle(page);
		expect(server.phone.sent).toEqual(how === 'refused' ? ['pause'] : ['transfer', 'pause']);
		expect(await audible(page)).toBe(true);
	});
}

test('album Play that gives up on the hidden list, with a refused move, gives playback back to the phone', async ({ context, page, origin }) => {
	const server = await serve(context, origin, 'populated'), { phone, tablet } = server;
	phone.on = tablet.on = true;
	phone.track = null;
	server.hold(HIDDEN, 'B');
	await signIn(page, origin, 'B');
	await page.goto(origin + topSongs.path('B'));
	await pressRow(2)(page);
	await expectStarted(page, 'B Chart Song 2');
	await follow(page, albumPage.path('B'));
	await transport(page, 'Pause');
	phone.starts(songs('B', 'Track')[0]!.mbid);
	await expect(deviceBar(page)).toBeVisible({ timeout: 10_000 });
	const answer = server.hold(TABLET_COMMANDS, 'B'), asked = page.waitForRequest(`**${TABLET_COMMANDS}`);
	await moveTo(page, 'tablet');
	await asked;
	await albumChoice.press(page);
	answer(503);
	await moveEnds(page);
	await expect(notice(page)).toBeVisible();
	await expect.poll(() => phone.sent).toEqual(['pause', 'play']);
	expect(await audible(page)).toBe(false);
});

for (const [name, act] of [
	['Pause pressed here', async (page: Page) => { await system('pause')(page); }],
	['another move to the tablet', async (page: Page, { tablet }: Server) => { await moveTo(page, 'tablet'); await expect.poll(() => tablet.sent).toContain('transfer'); tablet.starts(); await moveEnds(page); }],
	['a switch to A', async (page: Page, _: Server, context: BrowserContext, origin: string) => { const other = await context.newPage(); await signIn(other, origin, 'A'); await other.close(); }]
] as [string, (page: Page, server: Server, context: BrowserContext, origin: string) => Promise<void>][]) {
	test(`${name} after a refused move, while a picked row still loads, stops the phone from getting playback back when the row fails`, async ({ context, page, origin }) => {
		await captureSystemControls(page);
		const server = await beforeMove(context, page, origin, 'phone'), { phone } = server;
		const answer = server.hold(TABLET_COMMANDS, 'B'), asked = page.waitForRequest(`**${TABLET_COMMANDS}`);
		await moveTo(page, 'tablet');
		await asked;
		const attempt = await stalls['its file'](page, server, rowChoice);
		await rowChoice.press(page);
		await attempt.ready();
		answer(503);
		await moveEnds(page);
		await act(page, server, context, origin);
		attempt.end(false);
		await settle(page);
		expect(phone.sent).not.toContain('play');
		expect(await audible(page)).toBe(false);
	});
}

for (const stall of ['its /v1/plays', 'its file'] as const) {
	for (const then of ['works', 'fails'] as const) test(`a row picked before a move from the phone that ${then}, and held up by ${stall}, ${then === 'works' ? 'never starts over the tablet' : 'plays alone once it is ready'}`, async ({ context, page, origin }) => {
		const server = await beforeMove(context, page, origin, 'phone'), { phone, tablet } = server;
		const attempt = await stalls[stall](page, server, rowChoice);
		await rowChoice.press(page);
		await attempt.ready();
		if (then === 'fails') server.fail(TABLET_COMMANDS, 'B');
		await moveTo(page, 'tablet');
		if (then === 'works') { await expect.poll(() => tablet.sent).toEqual(['transfer']); tablet.starts(); }
		await moveEnds(page);
		await settle(page);
		await attempt.end(true);
		await settle(page);
		expect(await audible(page)).toBe(then === 'fails');
		// A row whose file loads already counts as this player's song, so that is what moves.
		expect(phone.sent).toEqual(stall === 'its file' ? [] : ['pause']);
		expect(tablet.sent).toEqual(then === 'works' ? ['transfer'] : []);
	});
}

for (const stall of ['its /v1/plays', 'its file', 'the browser’s play()'] as const) {
	test(`a picked row held up by ${stall} while a move from the phone is refused plays alone once it is ready`, async ({ context, page, origin }) => {
		const server = await beforeMove(context, page, origin, 'phone'), { phone, tablet } = server;
		const answer = server.hold(TABLET_COMMANDS, 'B'), asked = page.waitForRequest(`**${TABLET_COMMANDS}`);
		await moveTo(page, 'tablet');
		await asked;
		const attempt = await stalls[stall](page, server, rowChoice);
		await rowChoice.press(page);
		await attempt.ready();
		answer(503);
		await moveEnds(page);
		await settle(page);
		await attempt.end(true);
		await expectStarted(page, rowChoice.title);
		await settle(page);
		expect(await audible(page)).toBe(true);
		expect([phone.sent, tablet.sent]).toEqual([['pause'], ['pause']]);
	});
}

test('a picked row whose file is missing stays selected and silent here after a refused move, because it replaced the song that played', async ({ context, page, origin }) => {
	const server = await beforeMove(context, page, origin, 'here');
	await bothFail(page, server, 'here', rowChoice, 'its file', 'refused', 'press');
	await settle(page);
	expect(await audible(page)).toBe(false);
	await expect(nowPlaying(page)).toContainText(rowChoice.title);
	expect(server.phone.sent).toEqual(['pause']);
});

/** Chart song `n` is what plays here, and its own time moves on. */
async function expectAdvances(page: Page, n: number) {
	await expect(nowPlaying(page)).toContainText(`B Chart Song ${n}`);
	const time = () => page.evaluate((song) => [...document.querySelectorAll('audio')].find((audio) => audio.currentSrc.includes(song) && !audio.paused && !audio.error)?.currentTime ?? 0, songs('B', 'Chart')[n - 1]!.mbid);
	await expect.poll(time).toBeGreaterThan(0);
	const before = await time();
	await expect.poll(time).toBeGreaterThan(before + 0.3);
}
/** Lists every song that sounds here from now on, by address. */
const listen = (page: Page) => page.evaluate(() => {
	const heard: string[] = [];
	Object.assign(window, { heard });
	document.addEventListener('playing', ({ target }) => heard.push((target as HTMLAudioElement).currentSrc), true);
});
/** Runs `during` while a move from here is out, then the phone refuses it or never starts. */
async function failMoveFromHere(page: Page, server: Server, how: 'refused' | 'unconfirmed', during: () => Promise<unknown>) {
	const answer = how === 'refused' ? server.hold(COMMANDS, 'B') : undefined, asked = page.waitForRequest(`**${COMMANDS}`);
	await listen(page);
	await moveTo(page, 'phone');
	await asked;
	await expect.poll(() => audible(page)).toBe(false);
	await during();
	answer?.(503);
	await moveEnds(page);
}

for (const [name, from, press, to] of [
	['Next', 2, (page: Page) => transport(page, 'Next track'), 4],
	['Previous', 4, (page: Page) => transport(page, 'Previous track'), 2],
	['system Next', 2, system('nexttrack'), 4],
	['system Previous', 4, system('previoustrack'), 2]
] as [string, number, (page: Page) => Promise<void>, number][]) for (const how of ['refused', 'unconfirmed'] as const) {
	test(`${name} pressed during a move from here plays the song it chose, once, when the move is ${how}`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		await captureSystemControls(page);
		const server = await beforeMove(context, page, origin, 'here', from);
		await failMoveFromHere(page, server, how, async () => {
			await press(page);
			await expect(nowPlaying(page)).toContainText(`B Chart Song ${to}`);
			expect(await audible(page)).toBe(false);
		});
		await expectAdvances(page, to);
		await settle(page);
		expect(server.plays).toEqual(played('B', 'Chart', to));
		expect((await heard(page)).filter((src) => !src.includes(songs('B', 'Chart')[to - 1]!.mbid))).toEqual([]);
		expect(server.phone.sent).toEqual(how === 'refused' ? ['pause'] : ['transfer', 'pause']);
	});
}

for (const how of ['refused', 'unconfirmed'] as const) test(`the song that played, removed from the queue during a move from here, gives way to the next one when the move is ${how}`, async ({ context, page, origin }) => {
	test.setTimeout(60_000);
	const server = await beforeMove(context, page, origin, 'here');
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Queue', exact: true }).click();
	const remove = page.getByRole('button', { name: /^Remove B Chart Song 2\b.* from queue$/ });
	await expect(remove).toBeAttached();
	await failMoveFromHere(page, server, how, async () => {
		await remove.press('Enter'); // shown to a pointer only over its row
		await expect(nowPlaying(page)).not.toContainText('B Chart Song 2');
	});
	const n = Number(/Chart Song (\d)/.exec(await nowPlaying(page).innerText())![1]);
	await expectAdvances(page, n);
	await settle(page);
	expect(server.plays).toEqual(played('B', 'Chart', n));
	expect((await heard(page)).filter((src) => !src.includes(songs('B', 'Chart')[n - 1]!.mbid))).toEqual([]);
});

/** After Next this player has nothing loaded, so its own controls offer no Pause until it plays. Another player can still send one. */
async function pauseFromPhone(_: Page, { phone }: Server) {
	phone.orders.push({ id: 1, kind: 'pause', args: {} });
	await expect.poll(() => phone.orders.length).toBe(0);
}
for (const [name, press, hears] of [
	['Pause', (page: Page) => system('pause')(page), false],
	['Next, then Pause sent from the phone,', async (page: Page, server: Server) => { await transport(page, 'Next track'); await pauseFromPhone(page, server); }, false],
	['Next, Play, then Pause', async (page: Page) => { await transport(page, 'Next track'); await transport(page, 'Play'); await expectAdvances(page, 4); await transport(page, 'Pause'); }, true],
	['Pause then Next', async (page: Page) => { await system('pause')(page); await transport(page, 'Next track'); }, false]
] as [string, (page: Page, server: Server) => Promise<void>, boolean][]) for (const how of ['refused', 'unconfirmed'] as const) {
	test(`${name} pressed during a move from here stays silent when the move is ${how}`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		await captureSystemControls(page);
		const server = await beforeMove(context, page, origin, 'here');
		await failMoveFromHere(page, server, how, () => press(page, server));
		await settle(page);
		expect(await audible(page)).toBe(false);
		expect(await heard(page)).toHaveLength(hears ? 1 : 0);
		expect(server.plays).toEqual(hears ? played('B', 'Chart', 4) : []);
	});
}

for (const first of ['press', 'move'] as const) test(`Next, then a picked row that cannot start, plays the song Next chose after a refused move (${first} failed first)`, async ({ context, page, origin }) => {
	const server = await beforeMove(context, page, origin, 'here');
	const answer = server.hold(COMMANDS, 'B'), asked = page.waitForRequest(`**${COMMANDS}`);
	await listen(page);
	await moveTo(page, 'phone');
	await asked;
	await transport(page, 'Next track');
	await expect(nowPlaying(page)).toContainText('B Chart Song 4');
	const release = server.refuseStart(songOf(rowChoice)), wanted = page.waitForRequest('**/v1/plays');
	await rowChoice.press(page);
	await wanted;
	const fails = async () => { const refused = page.waitForResponse('**/v1/plays'); release(); await refused; };
	if (first === 'press') await fails();
	answer(503);
	await moveEnds(page);
	if (first === 'move') { await settle(page); expect(await heard(page)).toEqual([]); await fails(); }
	await expectAdvances(page, 4);
	expect(server.plays).toEqual(played('B', 'Chart', 4));
});

const songY = songs('B', 'Pick')[0]!.mbid;
/** Moves the phone's song to a tablet that refuses it, after `during` has changed what the phone reports. */
async function refuseMoveFromPhone(page: Page, server: Server, during: () => Promise<unknown>) {
	const answer = server.hold(TABLET_COMMANDS, 'B'), asked = page.waitForRequest(`**${TABLET_COMMANDS}`);
	await moveTo(page, 'tablet');
	await asked;
	await during();
	await settle(page);
	answer(503);
	await moveEnds(page);
	await settle(page);
}

test('a phone that went on to its next song, and has not run the pause yet, plays on after a refused move', async ({ context, page, origin }) => {
	const server = await beforeMove(context, page, origin, 'phone'), { phone, tablet } = server;
	phone.late = true;
	await refuseMoveFromPhone(page, server, async () => { phone.starts(songY); });
	expect([phone.sent, tablet.sent]).toEqual([['pause', 'play'], ['pause']]);
	expect(await audible(page)).toBe(false);
});

test('a phone that had gone on to its next song when the move paused it plays on after a refused move', async ({ context, page, origin }) => {
	const server = await beforeMove(context, page, origin, 'phone'), { phone } = server;
	phone.late = true;
	await refuseMoveFromPhone(page, server, async () => { Object.assign(phone, { track: songY, paused: true, late: false }); });
	expect(phone.sent).toEqual(['pause', 'play']);
	expect(phone.paused).toBe(false);
});
