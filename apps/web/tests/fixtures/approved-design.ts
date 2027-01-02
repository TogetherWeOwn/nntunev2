import { fileURLToPath } from 'node:url';
import { readFileSync } from 'node:fs';
import { expect, type Locator, type Page } from '@playwright/test';
import { hideNoSongs } from '../helpers/hidden-list.js';

export const approvedDesignScenarios = [1440, 375].flatMap((width) =>
	(['light', 'dark'] as const).map((colorScheme) => ({
		title: `approved design at ${width}px in ${colorScheme}`,
		suffix: `${width}-${colorScheme}.png`,
		context: {
			viewport: { width, height: width === 375 ? 852 : 900 },
			colorScheme,
			hasTouch: width === 375,
			reducedMotion: 'reduce' as const,
			locale: 'en-US',
			timezoneId: 'UTC'
		}
	}))
);

const fixtures = new URL('./approved-design/', import.meta.url);
const audioDirectory = new URL('../../../../fixtures/cc0/approved-design-silence/', import.meta.url);
const { tracks: [silence] } = JSON.parse(readFileSync(new URL('manifest.json', audioDirectory), 'utf8'));
const audio = readFileSync(new URL(silence.file, audioDirectory));
const currentTrackId = '11111111-2222-4333-8444-555555555555';
const sessionBinding = 'A'.repeat(43);
const lyrics = [
	{ tMs: 92_000, text: 'Silver light bends over the water' },
	{ tMs: 96_000, text: 'The harbor lamps return to blue' },
	{ tMs: 100_000, text: 'Wait for the northern light' },
	{ tMs: 105_000, text: 'Along the shore till morning' }
];

const catalogue = [
	['north', 'Northern Drift', 'Aurora Signals', 272, 2026],
	['glass', 'Glass Harbor', 'Aurora Signals', 218, 2025],
	['velvet', 'Velvet Static', 'Paper Satellites', 236, 2026],
	['night', 'Night Train to Bergen', 'Fjord Ensemble', 338, 2025],
	['bloom', 'Static Bloom', 'Paper Satellites', 193, 2024],
	['low', 'Low Tide', 'Fjord Ensemble', 284, 2026],
	['fern', 'Fern Hours', 'Mira Vale', 211, 2025],
	['blue', 'Blue Meridian', 'Mira Vale', 252, 2024]
] as const;

const rows = catalogue.map(([id, title, artist, duration, year], index) => {
	const release_mbid = `11111111-1111-4111-8111-${String(index + 1).padStart(12, '0')}`;
	return {
		id: index === 0 ? currentTrackId : id, art: id, title, artist, release: title, release_mbid, duration_ms: duration * 1000, year,
		art_url: `https://art.nntune.com/v1/art/release/${release_mbid}/500`,
		streamUrl: `/approved-design/${id}.flac`
	};
});

export async function installApprovedDesignFixture(page: Page): Promise<void> {
	await page.addInitScript(({ trackId, binding }) => {
		if (matchMedia('(prefers-color-scheme: light)').matches) localStorage.setItem('nntune:appearance:v1', 'system');
		const context = 'approved-design-fixture';
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify([context, binding]));
		localStorage.setItem(`nntune.library.favorites.v1.${context}`, JSON.stringify([trackId, 'bloom']));
		localStorage.setItem('nntune:sound-preference:v1', JSON.stringify({ version: 1, volume: .72, muted: false }));
	}, { trackId: currentTrackId, binding: sessionBinding });
	await hideNoSongs(page);
	await page.route('**/api/library', (route) => route.fulfill({
		headers: { 'x-nntune-session-binding': sessionBinding }, json: rows
	}));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: sessionBinding } }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { session_binding: sessionBinding, items: [] } }));
	await page.route('**/v1/me/playlists', (route) => route.fulfill({ json: { folders: [], playlists: [] } }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: [{
		mbid: rows[0].release_mbid, title: 'Catalogue fixture album', release_type: 'Album'
	}] }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: [] }));
	await page.route('**/v1/me/history', (route) => route.fulfill({ json: { items: [] } }));
	await page.route(`**/v1/tracks/${currentTrackId}/lyrics`, (route) => route.fulfill({ json: {
		trackId: currentTrackId, source: 'lrclib', synced: true, instrumental: false, lines: lyrics, plain: null
	} }));
	await page.route('**/v1/art/release/*/*', (route) => {
		const id = new URL(route.request().url()).pathname.split('/')[4];
		const row = rows.find(({ release_mbid }) => release_mbid === id);
		if (!row) return route.fulfill({ status: 404 });
		return route.fulfill({ path: fileURLToPath(new URL(`${row.art}.webp`, fixtures)), contentType: 'image/webp' });
	});
	await page.route('**/approved-design/*.flac', (route) => {
		const range = /^bytes=(\d+)-(\d*)$/.exec(route.request().headers().range ?? '');
		const headers: Record<string, string> = { 'accept-ranges': 'bytes', 'content-type': 'audio/flac' };
		if (!range) return route.fulfill({ body: audio, headers });
		const start = Number(range[1]);
		const end = range[2] ? Math.min(Number(range[2]), audio.length - 1) : audio.length - 1;
		headers['content-range'] = `bytes ${start}-${end}/${audio.length}`;
		return route.fulfill({ status: 206, headers, body: audio.subarray(start, end + 1) });
	});
}

export async function prepareApprovedDesignPlayback(page: Page): Promise<void> {
	const main = page.getByRole('main');
	await main.getByRole('button', { name: 'Play New on NNTune', exact: true }).click();
	await page.waitForFunction(() => {
		const audio = document.querySelector('audio');
		return audio && audio.readyState >= HTMLMediaElement.HAVE_METADATA && audio.duration === 272;
	});
	await page.locator('audio').evaluate((audio) => {
		audio.pause();
		audio.currentTime = 102;
	});
	await page.waitForFunction(() => document.querySelector<HTMLInputElement>('[data-testid="player-seek"]')?.value === '102');
}

export function approvedDesignScreenshot(page: Page, suffix: string) {
	return async (screen: string, target: Page | Locator = page): Promise<void> => {
		await page.evaluate(async () => {
			window.scrollTo(0, 0);
			await document.fonts.ready;
			const images = [...document.images].filter((img) => img.getClientRects().length > 0);
			await Promise.all(images.map((img) => img.decode().catch(() => undefined)));
			if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
		});
		await page.mouse.move(0, 0);
		await expect(target).toHaveScreenshot(`${screen}-${suffix}`, {
			animations: 'disabled', caret: 'hide', scale: 'css', maxDiffPixels: 120
		});
	};
}
