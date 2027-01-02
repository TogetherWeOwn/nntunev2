import { expect, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { installRequestMocks, myRequests } from './fixtures/request-mocks.js';
import { test } from './helpers/private-music-fixture.js';

const id = (n: number) => `70000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const asked = id(1), sibling = id(2), group = id(3), song = id(4);
const copyOn = (release: string) => (release === asked ? id(5) : id(6));
const titleOf = (release: string) => (release === asked ? 'Asked edition' : 'Other edition');
const edition = (release_mbid: string, plays: boolean) => ({
	release_mbid, title: titleOf(release_mbid), year: 2020, countries: [], track_count: 1, playable_count: Number(plays)
});
type Edition = ReturnType<typeof edition>;

/** The service's answer for the album when `shown` is the edition on the page. */
const albumPage = (shown: string, versions: Edition[]) => {
	const available = versions.some((version) => version.release_mbid === shown && version.playable_count > 0);
	return {
		album: { mbid: group, title: titleOf(shown), type: 'Album', year: 2020, artist: 'Band', artist_mbid: null, release_mbid: shown, art_url: null }, versions,
		tracks: [{
			mbid: song, title: `Song on ${titleOf(shown)}`, artist: 'Band', artist_mbid: null, release_mbid: shown, duration_ms: 14_000, medium_no: 1, track_no: 1,
			available, ...(available && { track_id: copyOn(shown) })
		}]
	};
};

const openFromList = (page: Page, title: string) => page.getByRole('table', { name: 'Your track requests' }).getByRole('link', { name: title }).click();
const openFromBell = async (page: Page, title: string) => {
	await page.getByTestId('shell-topbar').getByRole('button', { name: /^What’s new/ }).click();
	await page.getByRole('region', { name: 'Requests ready to play' }).getByRole('link', { name: title }).click();
};

for (const { name, progress, editions, lands, plays, open = openFromList } of [
	{ name: 'the requested edition', progress: 'ready', editions: [edition(asked, true), edition(sibling, true)], lands: asked, plays: asked },
	{ name: 'the requested edition from What’s new', progress: 'ready', editions: [edition(asked, true)], lands: asked, plays: asked, open: openFromBell },
	{ name: 'another edition when the requested one is silent', progress: 'incomplete', editions: [edition(asked, false), edition(sibling, true)], lands: asked, plays: sibling },
	{ name: 'another edition when the requested one has no track list', progress: 'incomplete', editions: [edition(sibling, true)], lands: sibling, plays: sibling }
]) {
	test(`a request opens its album and plays ${name}`, async ({ page, origin }) => {
		const title = 'Requested album';
		const [{ body: audio }] = privateStagingAudio();
		await installRequestMocks(page);
		const fixture = await mockInvitedLibraryPlayback(page, origin, {
			libraryItems: () => [], playableTrackId: (track) => (track === copyOn(plays) ? track : undefined), audio
		});
		await fixture.signIn();
		await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
			eligible: true, quota: { limit: 5, used: 1, remaining: 4, resets_at: 1_893_456_000 }, session_binding: 'A'.repeat(43),
			requests: [{ ...myRequests[0], mbid: asked, title, status: 'fulfilled', resolved_at: 1, progress, ...(progress === 'incomplete' && { playable: true }) }]
		} }));
		await page.route('**/v1/release-groups/*', (route) => {
			const opened = new URL(route.request().url()).pathname.split('/').at(-1)!;
			return route.fulfill({ json: albumPage(opened === asked ? lands : opened, editions) });
		});
		await page.goto(`${origin}/requests`);
		await open(page, title);
		await expect(page).toHaveURL(`${origin}/album/${asked}`);
		const main = page.getByRole('main');
		await expect(main.getByRole('heading', { level: 1, name: titleOf(lands) })).toBeVisible();
		if (plays !== lands) {
			await main.getByRole('region', { name: 'Other versions' }).getByRole('link', { name: titleOf(plays), exact: true }).click();
			await expect(page).toHaveURL(`${origin}/album/${plays}`);
		}
		await main.getByRole('button', { name: `Play ${titleOf(plays)}`, exact: true }).click();
		await expect(page.getByTestId('library-now-playing').first()).toContainText(`Song on ${titleOf(plays)}`);
		await expect.poll(() => page.evaluate(() => [...document.querySelectorAll('audio')].some((media) => !media.paused && media.currentTime > 0))).toBe(true);
	});
}
