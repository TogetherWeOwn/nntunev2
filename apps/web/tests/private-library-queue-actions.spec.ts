import { readFileSync } from 'node:fs';
import { expect } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { playQueuedTrack, test } from './helpers/private-music-fixture.js';

const { library, player } = PRIVATE_MUSIC;
const tracks = ['First track', 'Second track', 'Third track'].map((title, index) => ({
	id: `00000000-0000-4000-8000-00000000000${index + 1}`,
	title,
	duration_ms: 272_000
}));

test('queue edits survive Library navigation', async ({ page, origin }) => {
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => tracks,
		playableTrackId: (id) => tracks.find((track) => track.id === id)?.id,
		durationMsFor: () => tracks[0].duration_ms,
		audio: readFileSync(
			new URL('../../../fixtures/cc0/approved-design-silence/silence.flac', import.meta.url)
		)
	});
	const requests: string[] = [];
	page.on('request', (request) => {
		if (request.url() === origin + player.plays && request.method() === 'POST')
			requests.push(request.postDataJSON().track_id);
	});
	await page.setViewportSize({ width: 390, height: 844 });
	await fixture.signIn();
	await page.goto(origin + library.path);

	const queue = page.locator('#library-playback-queue');
	const rows = queue.getByTestId(player.queueItem);
	const order = () =>
		rows.evaluateAll((items) => items.map((item) => item.getAttribute('data-track-id')));
	const [first, second, third] = tracks;
	const jumpToQueue = async () => {
		await page.getByRole('main').getByRole('button', { name: 'Queue', exact: true }).click();
		await expect(queue.getByRole('heading', { name: 'Queue', exact: true })).toBeFocused();
	};

	await page.getByRole('button', { name: 'Add displayed tracks to queue' }).click();
	await jumpToQueue();
	await playQueuedTrack(page, origin, first.title);
	const audio = page.getByTestId(player.audio);
	await expect(audio).toHaveAttribute('src', fixture.mediaPath(first.id));
	const original = (await audio.elementHandle())!;
	await queue.getByRole('button', { name: 'Play Third track next' }).click();
	await expect.poll(order).toEqual([first.id, third.id, second.id]);

	const nav = page.getByTestId('shell-tabbar');
	await nav.getByRole('link', { name: 'Home', exact: true }).click();
	await expect(page).toHaveURL(origin + '/home');
	await nav.getByRole('link', { name: 'Your Library', exact: true }).click();
	await expect(page).toHaveURL(origin + library.path);
	await jumpToQueue();
	await expect.poll(order).toEqual([first.id, third.id, second.id]);
	expect(await audio.evaluate((node, decoder) => node === decoder, original)).toBe(true);
	expect(requests).toEqual([first.id]);
	await queue.getByRole('button', { name: 'Clear queue', exact: true }).click();
	await queue.getByRole('button', { name: 'Yes, clear queue', exact: true }).click();
	await expect(rows).toHaveCount(0);
	await expect(audio).toHaveCount(0);
	expect(requests).toEqual([first.id]);
});
