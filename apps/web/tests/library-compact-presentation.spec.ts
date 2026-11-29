import { expect, test, type Locator, type Page } from '@playwright/test';

const track = {
	id: 'compact-coral', title: 'Coral Night', artist: 'Fixture Artist',
	streamUrl: '/api/demo/audio?track=compact-coral'
};

async function openPlayer(page: Page, width: number, theme: 'dark' | 'light' = 'light', fixture = track) {
	await page.setViewportSize({ width, height: 900 });
	await page.emulateMedia({ colorScheme: theme });
	await page.route('**/api/library', (route) => route.fulfill({ json: [fixture] }));
	await page.goto(`/library?track=${fixture.id}&t=2`);
	const region = page.getByRole('region', { name: 'Player', exact: true });
	const audio = region.locator('audio[controls][data-testid="audio-player"]');
	const identity = region.getByTestId('library-now-playing');
	const favorite = region.getByRole('button', { name: `Favorite ${fixture.title}`, exact: true });
	const play = region.getByRole('button', { name: 'Play', exact: true });
	const restart = region.getByRole('button', { name: 'Restart current track', exact: true });
	const seek = region.getByRole('slider', { name: 'Seek', exact: true });
	const back = region.getByRole('button', { name: 'Back 10 seconds', exact: true });
	const forward = region.getByRole('button', { name: 'Forward 10 seconds', exact: true });
	const feedback = region.getByTestId('player-seek-feedback');
	const volume = region.getByRole('slider', { name: 'Volume 100%', exact: true });
	const mute = region.getByRole('button', { name: 'Mute', exact: true });
	await expect(identity).toHaveText(`${fixture.title} — ${fixture.artist}`);
	await expect(play).toBeEnabled();
	await expect(restart).toBeEnabled();
	await expect(seek).toHaveAttribute('aria-valuetext', '0:02 of 0:16');
	if (width < 800) await region.getByRole('button', { name: 'Volume and mute' }).click();
	await expect(volume).toBeEnabled();
	await expect(favorite).toBeEnabled();
	await expect(audio).toBeVisible();
	await expect(page.locator('audio')).toHaveCount(1);
	await expect(feedback).toHaveAttribute('aria-live', 'polite');
	return { region, audio, identity, favorite, play, restart, seek, back, forward, feedback, volume, mute };
}

async function tabThrough(page: Page, ...stops: Locator[]) {
	for (const stop of stops) {
		await page.keyboard.press('Tab');
		await expect(stop).toBeFocused();
	}
}

async function tabThroughNativeAudio(page: Page, audio: Locator, next: Locator) {
	await tabThrough(page, audio);
	// Chromium exposes several UA shadow controls as focus on the same audio host.
	for (let i = 0; i < 12; i++) {
		await page.keyboard.press('Tab');
		if (await next.evaluate((node) => document.activeElement === node)) return;
		await expect(audio).toBeFocused();
	}
	await expect(next).toBeFocused();
}

async function box(locator: Locator) {
	await expect(locator).toBeVisible();
	return (await locator.boundingBox())!;
}

for (const width of [800, 1024, 1280]) {
	for (const theme of ['light', 'dark'] as const) {
		test(`desktop ${width}px ${theme}: sticky bar and reachable extended controls`, async ({ page }) => {
			const { region, audio, identity, favorite, play, restart, seek, back, forward, volume } = await openPlayer(page, width, theme);
			const bar = await box(region.getByTestId('player-bar'));
			const [label, transport, slider, sound] = await Promise.all([identity, play, seek, volume].map(box));
			expect(bar.y + bar.height).toBe(900);
			expect(label.x + label.width).toBeLessThan(transport.x);
			expect(slider.x + slider.width).toBeLessThan(sound.x);
			expect(slider.y).toBeGreaterThanOrEqual(transport.y + transport.height);
			for (const control of [audio, favorite, restart, back, forward]) await control.click({ trial: true });
		});
	}
}

test('desktop Tab reaches transport, sound, and native controls in order', async ({ page }) => {
	const { audio, favorite, play, restart, seek, back, forward, feedback, volume, mute } = await openPlayer(page, 1024);
	await play.focus();
	await tabThrough(page, seek, volume, mute);
	await tabThrough(page, page.getByRole('button', { name: 'Queue', exact: true }),
		page.getByRole('link', { name: 'Expand to Now Playing' }));
	await tabThroughNativeAudio(page, audio, restart);
	await tabThrough(page, favorite, back);
	await page.keyboard.press('Enter');
	await expect(feedback).toHaveText('Back to the start, 0:00.');
	await tabThrough(page, forward);
	await page.keyboard.press('Space');
	await expect(feedback).toHaveText('Forward 10 seconds, now at 0:10.');
	await expect(page.getByTestId('now-playing')).toContainText('Coral Night');
	await expect(page.getByTestId('player-next')).toBeVisible();
	const queue = page.getByRole('button', { name: 'Queue', exact: true });
	await queue.press('Enter');
	const drawer = page.getByRole('dialog', { name: 'Playback queue' });
	await expect(drawer.getByRole('button', { name: /Coral Night/ })).toHaveAttribute('aria-current', 'true');
	await page.keyboard.press('Escape');
	await expect(queue).toBeFocused();
});

for (const width of [320, 360, 390, 799]) {
	test(`ordinary ${width}px fits above navigation and closes sound with Escape`, async ({ page }) => {
		const { region, audio, play, restart, favorite, seek, volume, mute, back, forward } = await openPlayer(page, width);
		const bar = await box(region.getByTestId('player-bar'));
		const nav = await box(page.getByTestId('shell-tabbar'));
		expect(bar.y + bar.height).toBe(nav.y);
		expect((await box(seek)).y).toBeGreaterThanOrEqual((await box(play)).y + (await box(play)).height);
		await mute.focus();
		await page.keyboard.press('Escape');
		await expect(region.getByRole('button', { name: 'Volume and mute' })).toBeFocused();
		await expect(volume).toBeHidden();
	});
}

test('breakpoint changes preserve the decoder, live regions and focus', async ({ page }) => {
	const fixture = { ...track, title: Array(12).fill(track.title).join(' '), artist: Array(4).fill(track.artist).join(' ') };
	const { region, audio, seek, favorite, restart, feedback, mute } = await openPlayer(page, 800, 'light', fixture);
	const decoder = await audio.elementHandle();
	const slider = await seek.elementHandle();
	await restart.click();
	await favorite.click();
	const passive = [region.locator('.nt-seek-feedback'), region.getByText('Use system volume controls.', { exact: true }),
		region.getByRole('status'), region.getByTestId('library-restart-status')];
	const starStatus = region.getByTestId('player-favorite-status');
	await expect(passive[2]).toHaveText('Paused');
	await expect(passive[3]).toHaveText(/^Restarted Coral Night.+…$/);
	await expect(starStatus).toContainText(`Starred ${fixture.title}`);
	await expect(seek).toHaveAttribute('aria-valuetext', '0:00 of 0:16');
	await audio.evaluate((el) => {
		Object.defineProperty(el, 'seekable', { configurable: true, get: () => ({ length: 1, start: () => 0, end: () => 5 }) });
	});
	await seek.press('End');
	await expect(seek).toBeFocused();
	await expect(seek).toHaveAttribute('aria-valuetext', '0:00 of 0:16');
	await expect(passive[0]).toHaveText('That position is not seekable yet.');
	const live = [...passive, feedback, starStatus];
	const announcements = await Promise.all(live.map((node) => node.elementHandle()));
	const texts = await Promise.all(live.map((node) => node.textContent()));
	await favorite.focus();
	await page.setViewportSize({ width: 799, height: 900 });
	await expect(favorite).toBeFocused();
	await region.getByRole('button', { name: 'Volume and mute' }).click();
	await mute.focus();
	await page.setViewportSize({ width: 800, height: 900 });
	await expect(mute).toBeFocused();
	for (const [i, node] of live.entries()) {
		expect(await node.evaluate((el, original) => el === original, announcements[i])).toBe(true);
		await expect(node).toHaveText(texts[i]!);
	}
	expect(await audio.evaluate((node, original) => node === original, decoder)).toBe(true);
	expect(await seek.evaluate((node, original) => node === original, slider)).toBe(true);
	await expect(audio).toHaveJSProperty('currentTime', 0);
	await expect(audio).toHaveJSProperty('paused', true);
});
