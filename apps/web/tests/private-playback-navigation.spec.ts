import { readFileSync } from 'node:fs';
import { expect } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { test } from './helpers/private-music-fixture.js';
import { visitNewSongs } from './helpers/library-page.js';

const { library, player } = PRIVATE_MUSIC;
const tracks = [
	{ id: '00000000-0000-4000-8000-000000000001', title: 'First track', duration_ms: 272_000 },
	{ id: '00000000-0000-4000-8000-000000000002', title: 'Second track', duration_ms: 272_000 }
];

test('invited playback keeps its decoder and grant session across member navigation', async ({
	page,
	origin
}) => {
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => tracks,
		playableTrackId: (id) => tracks.find((track) => track.id === id)?.id,
		durationMsFor: () => tracks[0].duration_ms,
		audio: readFileSync(
			new URL('../../../fixtures/cc0/approved-design-silence/silence.flac', import.meta.url)
		)
	});
	const grants: Array<{ session_id: string; track_id: string; play_id?: string }> = [];
	page.on('request', (request) => {
		if (request.url() === origin + player.plays && request.method() === 'POST')
			grants.push(request.postDataJSON());
	});
	await page.setViewportSize({ width: 1280, height: 800 });
	await fixture.signIn();
	await page.goto(origin + library.path);
	await page.getByRole('button', { name: 'Play New on NNTune', exact: true }).click();

	const bar = page.getByTestId('player-bar');
	const audio = page.getByTestId(player.audio);
	const first = tracks[0];
	await expect(audio).toBeAttached();
	await expect(audio).toHaveAttribute('src', fixture.mediaPath(first.id));
	const decoder = (await audio.elementHandle())!;
	const position = () => decoder.evaluate((node: HTMLAudioElement) => node.currentTime);
	const paused = () => decoder.evaluate((node: HTMLAudioElement) => node.paused);
	await expect.poll(position).toBeGreaterThan(0.1);
	const initialPosition = await position();

	const home = page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true });
	await home.click();
	await expect(page).toHaveURL(origin + '/home');
	await expect.poll(position).toBeGreaterThan(initialPosition + 0.1);
	const expand = bar.getByRole('link', { name: 'Expand to Now Playing', exact: true });
	await expand.click();
	await expect(page).toHaveURL(origin + '/now-playing');
	await expect(page.getByRole('heading', { name: first.title, exact: true })).toBeVisible();
	await expect(bar).toHaveCount(0);
	expect(await audio.evaluate((node, original) => node === original, decoder)).toBe(true);
	await page
		.getByTestId('expanded-controls')
		.getByRole('button', { name: 'Pause', exact: true })
		.click();
	await expect.poll(paused).toBe(true);
	const pausedAt = await position();
	await page.getByRole('button', { name: 'Back', exact: true }).click();
	await expect(page).toHaveURL(origin + '/home');
	await expect(expand).toBeFocused();
	await expect(bar.getByRole('button', { name: 'Play', exact: true })).toBeVisible();
	await page.getByTestId('shell-rail').getByRole('link', { name: 'Your Library overview', exact: true }).click();
	await expect(page).toHaveURL(origin + '/library');
	await visitNewSongs(page);
	await expect(page).toHaveURL(origin + library.path);
	await expect(page.getByTestId(library.item)).toHaveCount(tracks.length);
	await expect(audio).toHaveCount(1);
	expect(await audio.evaluate((node, original) => node === original, decoder)).toBe(true);
	expect(await paused()).toBe(true);
	expect(await position()).toBeCloseTo(pausedAt, 3);
	const session = grants[0].session_id;
	const playId = fixture.mediaPath(first.id).split('/').at(-1);
	expect(grants).toEqual([{ track_id: first.id, session_id: session }]);

	await home.click();
	await expect(page).toHaveURL(origin + '/home');
	await bar.getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(position).toBeGreaterThan(pausedAt + 0.1);
	await bar.getByRole('button', { name: 'Next track', exact: true }).click();
	await expect(bar.getByTestId('library-now-playing')).toContainText(tracks[1].title);
	await expect(audio).toHaveAttribute('src', fixture.mediaPath(tracks[1].id));
	await expect
		.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.1))
		.toBe(true);
	expect(grants).toStrictEqual([
		{ track_id: first.id, session_id: session },
		{ track_id: first.id, session_id: session, play_id: playId },
		{ track_id: tracks[1].id, session_id: session }
	]);

	const successor = (await audio.elementHandle())!;
	await page.evaluate(() => {
		const link = Object.assign(document.createElement('a'), { href: '/pricing' });
		document.body.append(link);
		link.click();
		link.remove();
	});
	await expect(page).toHaveURL(origin + '/pricing');
	await expect(audio).toHaveCount(0);
	expect(
		await successor.evaluate((node: HTMLAudioElement) => !node.isConnected && node.paused)
	).toBe(true);
	await page.goBack();
	await expect(page).toHaveURL(origin + '/home');
	await expect(bar).toHaveCount(0);
});
