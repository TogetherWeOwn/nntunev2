import { expect } from '@playwright/test';
import { test } from './helpers/private-music-fixture.js';
import {
	albumChoice, albumPage, beforeMove, expectStarted, follow, HIDDEN, moveTo, notice, nowPlaying, played, pressRow, row, rowChoice, serve, settle,
	signIn, songs, sounding, switchToB, topSongs, trending
} from './helpers/two-listeners.js';

test.use({ viewport: { width: 1440, height: 900 } });

for (const from of ['here', 'phone'] as const) for (const choice of [rowChoice, albumChoice]) {
	test(`${choice.name} pressed here during a move from ${from} plays, and nothing else does once the other device is back`, async ({ context, page, origin }) => {
		const { phone, tablet } = await beforeMove(context, page, origin, from), target = from === 'here' ? phone : tablet;
		target.away = true;
		await moveTo(page, from === 'here' ? 'phone' : 'tablet');
		await expect.poll(() => target.sent).toEqual(['handoff']);
		await choice.press(page);
		await expectStarted(page, choice.title);
		target.away = false;
		await settle(page);
		await expectStarted(page, choice.title);
		expect([phone, tablet].filter((device) => device.track !== null && !device.paused)).toEqual([]);
	});
}

test('a move that the phone starts leaves only the phone playing', async ({ context, page, origin }) => {
	const { phone, plays } = await beforeMove(context, page, origin, 'here');
	await moveTo(page, 'phone');
	await expect.poll(() => phone.track).toBe(songs('B', 'Chart')[1]!.mbid);
	await settle(page);
	expect([phone.paused, await sounding(page), plays]).toEqual([false, false, []]);
});

for (const then of ['the list arrives', 'the list never comes'] as const) {
	test(`album Play that waits for the hidden list gives way to a move pressed after it when ${then}`, async ({ context, page, origin }) => {
		const { phone, hold, plays } = await serve(context, origin, 'populated');
		phone.on = 'B';
		phone.track = null;
		const release = hold(HIDDEN, 'B');
		await signIn(page, origin, 'B');
		await page.goto(origin + topSongs.path('B'));
		await pressRow(2)(page);
		await expectStarted(page, 'B Chart Song 2');
		await follow(page, albumPage.path('B'));
		await expect(row(page, 1)).toContainText('B Album Song 1');
		await albumChoice.press(page);
		await moveTo(page, 'phone');
		await expect.poll(() => phone.sent).toEqual(['handoff']);
		if (then === 'the list arrives') release();
		await expect.poll(() => phone.track).toBe(songs('B', 'Chart')[1]!.mbid);
		await page.waitForTimeout(2_500); // past the wait for the hidden list
		expect(plays).toEqual(played('B', 'Chart', 2));
		expect([phone.paused, await sounding(page)]).toEqual([false, false]);
		await expect(notice(page)).toHaveCount(0);
	});
}

test('album Play with no hidden list says so and leaves the phone playing what was moved to it', async ({ context, page, origin }) => {
	const { phone, hold, plays } = await serve(context, origin, 'populated');
	phone.on = 'B';
	phone.track = null;
	hold(HIDDEN, 'B');
	await signIn(page, origin, 'B');
	await page.goto(origin + topSongs.path('B'));
	await pressRow(2)(page);
	await expectStarted(page, 'B Chart Song 2');
	await follow(page, albumPage.path('B'));
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['handoff']);
	await albumChoice.press(page);
	await expect(notice(page)).toBeVisible();
	await expect.poll(() => phone.track).toBe(songs('B', 'Chart')[1]!.mbid);
	await settle(page);
	expect(plays).toEqual(played('B', 'Chart', 2));
	expect([phone.paused, await sounding(page)]).toEqual([false, false]);
});

test('an account switch during a move leaves B’s pick playing, and nothing of B’s reaches the phone of A', async ({ context, page, origin }) => {
	const { phone } = await serve(context, origin, 'populated');
	phone.on = 'A';
	phone.track = null;
	await signIn(page, origin, 'A');
	await page.goto(origin + trending.path('A'));
	await pressRow(1)(page);
	await expectStarted(page, 'A Trending Song 1');
	phone.away = true;
	await moveTo(page, 'phone');
	await expect.poll(() => phone.sent).toEqual(['handoff']);
	await switchToB(context, origin);
	await follow(page, albumPage.path('B'));
	await expect(row(page, 1)).toContainText('B Album Song 1');
	await rowChoice.press(page);
	await expectStarted(page, rowChoice.title);
	phone.away = false;
	await settle(page);
	expect(phone.sent).toEqual(['handoff']);
	await expectStarted(page, rowChoice.title);
	await expect(nowPlaying(page)).toContainText(rowChoice.title);
});
