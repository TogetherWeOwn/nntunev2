import { expect } from '@playwright/test';
import { test } from './helpers/private-music-fixture.js';
import {
	albumChoice, albumPage, beforeMove, COMMANDS, deviceBar, expectStarted, follow, HIDDEN, localPlay, moveEnds, moveTo, nowPlaying, played, pressRow, row,
	rowChoice, serve, settle, signIn, songs, sounding, switchToB, TABLET_COMMANDS, topSongs, transport, trending
} from './helpers/two-listeners.js';

test.use({ viewport: { width: 1440, height: 900 } });

for (const choice of [rowChoice, albumChoice, localPlay]) for (const when of ['before', 'after'] as const) {
	test(`${choice.name} pressed here ${when} the phone accepts a move keeps playing when the phone starts late, and the phone is paused`, async ({ context, page, origin }) => {
		const { phone, hold } = await beforeMove(context, page, origin, 'here');
		const accept = when === 'before' ? hold(COMMANDS, 'B') : undefined;
		const asked = page.waitForRequest(`**${COMMANDS}`);
		await moveTo(page, 'phone');
		await asked;
		await expect.poll(() => sounding(page)).toBe(false);
		if (!accept) await expect.poll(() => phone.sent).toEqual(['transfer']);
		await choice.press(page);
		await expectStarted(page, choice.title);
		accept?.();
		await expect.poll(() => phone.sent).toContain('transfer');
		phone.starts();
		await settle(page);
		expect(await sounding(page)).toBe(true);
		await expect(nowPlaying(page)).toContainText(choice.title);
		expect(phone.sent).toEqual(['transfer', 'pause']);
	});
}

for (const choice of [rowChoice, albumChoice, localPlay]) {
	for (const when of ['before', 'after'] as const) test(`${choice.name} pressed here ${when} the tablet accepts a move from the phone wins, and a failed move does not start the phone again`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		const { phone, tablet, hold } = await beforeMove(context, page, origin, 'phone');
		const answer = when === 'before' ? hold(TABLET_COMMANDS, 'B') : undefined;
		const asked = page.waitForRequest(`**${TABLET_COMMANDS}`);
		await moveTo(page, 'tablet');
		await asked;
		await choice.press(page);
		await expectStarted(page, choice.title);
		answer?.(503);
		await moveEnds(page);
		await settle(page);
		expect(phone.sent).toEqual(['pause']);
		expect(tablet.sent).toEqual(answer ? ['pause'] : ['transfer', 'pause']); // a refused transfer never reached it
		expect(await sounding(page)).toBe(true);
	});

	test(`${choice.name} pressed here during a move from the phone keeps playing when the tablet starts late, and only the tablet is paused`, async ({ context, page, origin }) => {
		const { phone, tablet } = await beforeMove(context, page, origin, 'phone');
		await moveTo(page, 'tablet');
		await expect.poll(() => tablet.sent).toEqual(['transfer']);
		await choice.press(page);
		await expectStarted(page, choice.title);
		tablet.starts();
		await settle(page);
		await expectStarted(page, choice.title);
		expect([phone.sent, tablet.sent]).toEqual([['pause'], ['transfer', 'pause']]);
	});
}

test('a row picked before the phone answers its pause keeps the move from going on to the tablet', async ({ context, page, origin }) => {
	const { phone, tablet, hold } = await beforeMove(context, page, origin, 'phone');
	const answer = hold(COMMANDS, 'B');
	const asked = page.waitForRequest(`**${COMMANDS}`);
	await moveTo(page, 'tablet');
	await asked;
	await rowChoice.press(page);
	await expectStarted(page, rowChoice.title);
	answer();
	await settle(page);
	expect([phone.sent, tablet.sent]).toEqual([['pause'], []]);
	await expectStarted(page, rowChoice.title);
	await page.locator('[data-testid^="connect-trigger"]:visible').first().click();
	await expect(page.locator('[data-testid^="connect-device"]:visible').first()).toBeEnabled();
});

test('a picked row that starts only after the phone took over pauses the phone then, not before', async ({ context, page, origin }) => {
	const { phone, hold } = await beforeMove(context, page, origin, 'here');
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['transfer']);
	const grant = hold('/v1/plays', 'B');
	await rowChoice.press(page);
	phone.starts();
	await settle(page);
	expect(phone.sent).toEqual(['transfer']);
	grant();
	await expectStarted(page, rowChoice.title);
	await expect.poll(() => phone.sent).toEqual(['transfer', 'pause']);
});

for (const [name, fails] of [['a picked row that cannot start', '/v1/plays'], ['album Play with no hidden list', HIDDEN]] as const) {
	test(`${name} leaves the phone playing what was moved to it`, async ({ context, page, origin }) => {
		const { phone, fail, hold, plays } = await serve(context, origin, 'populated');
		phone.on = true;
		phone.track = null;
		if (fails === HIDDEN) hold(HIDDEN, 'B');
		await signIn(page, origin, 'B');
		await page.goto(origin + topSongs.path('B'));
		await pressRow(2)(page);
		await expectStarted(page, 'B Chart Song 2');
		await follow(page, albumPage.path('B'));
		await moveTo(page, 'phone');
		await expect.poll(() => phone.sent).toEqual(['transfer']);
		if (fails !== HIDDEN) fail(fails, 'B');
		await (fails === HIDDEN ? albumChoice : rowChoice).press(page);
		phone.starts();
		await page.waitForTimeout(3_000); // past the wait for the hidden list
		expect(plays).toEqual(played('B', 'Chart', 2));
		expect(phone.sent).toEqual(['transfer']);
		expect(phone.paused).toBe(false);
		expect(await sounding(page)).toBe(false);
	});
}

test('a song chosen on the phone after the move is not paused when a slow pick here starts', async ({ context, page, origin }) => {
	const { phone, hold } = await beforeMove(context, page, origin, 'here');
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['transfer']);
	const grant = hold('/v1/plays', 'B');
	await rowChoice.press(page);
	phone.starts();
	await settle(page);
	phone.starts(songs('B', 'Pick')[0]!.mbid);
	await settle(page);
	grant();
	await expectStarted(page, rowChoice.title);
	await settle(page);
	expect(phone.sent).toEqual(['transfer']);
});

test('a move the phone starts stops this player and leaves the phone playing', async ({ context, page, origin }) => {
	const { phone, plays } = await beforeMove(context, page, origin, 'here');
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['transfer']);
	phone.starts();
	await expect(deviceBar(page)).toBeVisible();
	await settle(page);
	expect(phone.sent).toEqual(['transfer']);
	expect(await sounding(page)).toBe(false);
	expect(plays).toEqual([]);
});

test('a move from the phone that the tablet starts leaves only the tablet playing', async ({ context, page, origin }) => {
	const { phone, tablet, plays } = await beforeMove(context, page, origin, 'phone');
	await moveTo(page, 'tablet');
	await expect.poll(() => tablet.sent).toEqual(['transfer']);
	tablet.starts();
	await settle(page);
	expect([phone.sent, tablet.sent]).toEqual([['pause'], ['transfer']]);
	expect(tablet.paused).toBe(false);
	expect(plays).toEqual([]);
});

for (const from of ['here', 'phone'] as const) for (const how of ['is refused', 'never starts'] as const) {
	test(`a move from ${from} that ${how} plays on ${from} again when nothing newer was chosen`, async ({ context, page, origin }) => {
		test.setTimeout(60_000);
		const { phone, tablet, fail } = await beforeMove(context, page, origin, from);
		const [to, path] = from === 'here' ? ['phone', COMMANDS] as const : ['tablet', TABLET_COMMANDS] as const;
		if (how === 'is refused') fail(path, 'B');
		await moveTo(page, to);
		await moveEnds(page);
		if (from === 'here') await expectStarted(page, 'B Chart Song 2');
		else {
			await expect.poll(() => phone.sent).toEqual(['pause', 'play']);
			expect(await sounding(page)).toBe(false);
		}
		const target = from === 'here' ? phone : tablet;
		expect(target.sent).toEqual(how === 'is refused' ? [] : ['transfer', 'pause']);
	});
}

test('an account switch before the phone answers its pause sends nothing to the tablet and leaves B’s pick playing', async ({ context, page, origin }) => {
	const { phone, tablet, hold } = await serve(context, origin, 'populated');
	phone.on = tablet.on = true;
	phone.track = null;
	await signIn(page, origin, 'A');
	await page.goto(origin + trending.path('A'));
	await pressRow(1)(page);
	await expectStarted(page, 'A Trending Song 1');
	await transport(page, 'Pause');
	phone.starts(songs('A', 'Track')[0]!.mbid);
	await expect(deviceBar(page)).toBeVisible({ timeout: 10_000 });
	const answer = hold(COMMANDS, 'A');
	const asked = page.waitForRequest(`**${COMMANDS}`);
	await moveTo(page, 'tablet');
	await asked;
	await switchToB(context, origin);
	await follow(page, albumPage.path('B'));
	await expect(row(page, 1)).toContainText('B Album Song 1');
	await rowChoice.press(page);
	await expectStarted(page, rowChoice.title);
	answer();
	await settle(page);
	expect(tablet.sent).toEqual([]);
	expect(phone.sent).toEqual(['pause']);
	await expectStarted(page, rowChoice.title);
});

test('an account switch after the phone accepts a move leaves B’s pick playing and sends the phone nothing more', async ({ context, page, origin }) => {
	const { phone } = await serve(context, origin, 'populated');
	phone.on = true;
	phone.track = null;
	await signIn(page, origin, 'A');
	await page.goto(origin + trending.path('A'));
	await pressRow(1)(page);
	await expectStarted(page, 'A Trending Song 1');
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['transfer']);
	await switchToB(context, origin);
	await follow(page, albumPage.path('B'));
	await expect(row(page, 1)).toContainText('B Album Song 1');
	await rowChoice.press(page);
	await expectStarted(page, rowChoice.title);
	phone.starts();
	await settle(page);
	expect(phone.sent).toEqual(['transfer']);
	await expectStarted(page, rowChoice.title);
});
