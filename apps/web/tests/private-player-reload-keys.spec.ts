import { expect } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { queueSong } from './helpers/library-page.js';
import { test } from './helpers/private-music-fixture.js';

for (const key of ['k', 'Space']) {
	test(`${key} plays the restored song after a reload`, async ({ page, origin }) => {
		const { library, player } = PRIVATE_MUSIC;
		const track = { id: '00000000-0000-4000-8000-000000000001', title: 'Restored Tone', duration_ms: 14_000 };
		const tone = privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!;
		const fixture = await mockInvitedLibraryPlayback(page, origin, {
			libraryItems: () => [track], playableTrackId: () => track.id, audio: tone.body
		});
		const transport = page.getByRole('region', { name: 'Player', exact: true });
		const play = transport.getByRole('button', { name: 'Play', exact: true });
		const pause = transport.getByRole('button', { name: 'Pause', exact: true });

		await fixture.signIn();
		await page.goto(origin + library.path);
		await queueSong(page.getByTestId(library.item));
		await play.click();
		await pause.click();
		await expect(play).toBeVisible();

		await page.reload();
		await expect(transport.getByTestId('library-now-playing')).toHaveText(track.title);
		await expect(play).toBeEnabled();
		await expect(page.getByTestId(player.audio)).toHaveCount(0);
		await page.keyboard.press(key);
		await expect(pause).toBeVisible();
		await expect.poll(() => page.getByTestId(player.audio).evaluate((node: HTMLAudioElement) =>
			!node.paused && node.currentTime > 0)).toBe(true);
	});
}
