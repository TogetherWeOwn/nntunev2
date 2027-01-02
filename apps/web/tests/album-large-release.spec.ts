import { expect, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { test } from './helpers/private-music-fixture.js';

const id = (n: number) => `73000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const release = id(1), group = id(2);
const title = 'Long album';
const artist = 'Fixture artist';
const song = (position: number) => `Song ${position}`;
const length = 1000;

async function open(page: Page, origin: string, {
	show, positions, groupless = false, hidden
}: { show: boolean; positions: number[]; groupless?: boolean; hidden?: number }) {
	const [{ body: audio }] = privateStagingAudio();
	const tracks = Array.from({ length }, (_, index) => {
		const position = index + 1;
		const available = positions.includes(position);
		return {
			mbid: id(position + 1000), title: song(position), artist, release_mbid: release,
			duration_ms: 14_000, medium_no: 1, track_no: position, available,
			...(available && { track_id: id(position + 2000) })
		};
	});
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => [],
		playableTrackId: (track) => tracks.some((row) => row.track_id === track) ? track : undefined,
		audio
	});
	await fixture.signIn();
	await page.route('**/v1/me/settings', (route) => route.fulfill({ json: { show_unavailable: show } }));
	if (hidden !== undefined) {
		await page.route('**/v1/me/hidden', (route) => route.fulfill({
			json: { tracks: [{ id: id(hidden + 1000), title: song(hidden), artist }], artists: [] }
		}));
	}
	const reads: string[] = [];
	await page.route((url) => url.pathname === `/v1/release-groups/${groupless ? release : group}`, (route) => {
		const url = new URL(route.request().url());
		reads.push(url.pathname + url.search);
		if (groupless) return route.fulfill({ status: 404 });
		return route.fulfill({ json: {
			album: { mbid: group, title, type: 'Album', artist, release_mbid: release },
			tracks: url.searchParams.has('playable') ? tracks.filter((row) => row.available) : tracks
		} });
	});
	await page.route((url) => url.pathname === `/v1/releases/${release}`, (route) => {
		reads.push(new URL(route.request().url()).pathname);
		return route.fulfill({ json: {
			release: { mbid: release, release_group_mbid: null, title, artist, release_type: 'Album' }, tracks
		} });
	});
	await page.goto(`${origin}/album/${groupless ? release : group}`);
	return reads;
}

async function expectPlayback(page: Page, position: number) {
	await page.getByRole('main').getByRole('button', { name: `Play ${title}`, exact: true }).click();
	await expect(page.getByTestId('library-now-playing').first()).toContainText(song(position));
	await expect.poll(() => page.evaluate(() => Array.from(document.querySelectorAll('audio'))
		.some((media) => !media.paused && media.currentTime > 0))).toBe(true);
}

for (const show of [true, false]) {
	const setting = show ? 'shown' : 'hidden';
	for (const groupless of [false, true]) {
		const kind = groupless ? 'groupless release' : 'release group';
		for (const position of [500, 501, length]) {
			test(`${kind} plays its only available song at ${position} with unavailable songs ${setting}`, async ({ page, origin }) => {
				const reads = await open(page, origin, { show, positions: [position], groupless });
				const list = page.getByRole('list', { name: `${title} tracks` });
				await expect(list.getByText(song(position), { exact: true })).toBeVisible({ timeout: 10_000 });
				await expect(list.getByText(song(1), { exact: true })).toHaveCount(show ? 1 : 0);
				await expectPlayback(page, position);
				expect(reads).toEqual([
					`/v1/release-groups/${groupless ? release : group}${show ? '' : '?playable=1'}`,
					...(groupless ? [`/v1/releases/${release}`] : [])
				]);
			});
		}
	}

	test(`album Play skips the member’s hidden song with unavailable songs ${setting}`, async ({ page, origin }) => {
		await open(page, origin, { show, positions: [500, 501], hidden: 500 });
		const list = page.getByRole('list', { name: `${title} tracks` });
		await expect(list.getByRole('button', { name: `Unhide ${song(500)}`, exact: true })).toBeVisible();
		await expectPlayback(page, 501);
	});

	test(`an album without a playable song keeps its empty state with unavailable songs ${setting}`, async ({ page, origin }) => {
		await open(page, origin, { show, positions: [] });
		const main = page.getByRole('main');
		await expect(main.getByRole('button', { name: 'Shuffle', exact: true })).toBeDisabled();
		if (show) await expect(main.getByRole('button', { name: `Request ${title}`, exact: true })).toBeVisible();
		else await expect(main.getByText('Nothing to play from this album yet.')).toBeVisible();
	});
}
