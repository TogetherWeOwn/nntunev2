import type { Page } from '@playwright/test';
import { albums, installCatalogueMocks } from './catalogue-mocks.js';

const binding = `${'a'.repeat(42)}A`;
const none = { request_id: null, request_status: null, supporting: false, open_request: false };
const day = 86_400;
const now = Date.UTC(2026, 11, 7) / 1000;

export const hits = albums.slice(0, 5).map((album) => ({ mbid: album.release_mbid, title: album.title, artist_name: album.artist, year: album.year }));
export const releaseDetail = {
	release: { ...hits[1]!, available: false, ...none },
	tracks: ['Harbor Lights', 'Glass Tide', 'Low Water', 'Salt Line', 'Night Signal'].map((title, n) => ({
		recording_mbid: `60000000-0000-4000-8000-${String(n + 1).padStart(12, '0')}`, title, duration_ms: (172 + n * 19) * 1000,
		medium_no: 1, track_no: n + 1, available: n === 0, ...none,
		...(n === 2 ? { request_id: 'q3', request_status: 'open', supporting: true, open_request: true, requesters: 3 } : {})
	}))
};

const row = (n: number, rest: object) => ({
	id: `req${n}`, kind: 'release', mbid: albums[n]!.release_mbid, title: albums[n]!.title, artist_name: albums[n]!.artist,
	status: 'open', created_at: now - n * day, resolved_at: null, supporters: 1, ...rest
});
export const myRequests = [
	row(0, { progress: 'queued' }),
	row(1, { fulfilment: { state: 'fetching', reason: null, retry_version: null } }),
	row(2, { status: 'fulfilled', resolved_at: now, fulfilment: { state: 'playable', reason: null, retry_version: null } }),
	row(3, { status: 'declined', resolved_at: now }),
	row(4, { fulfilment: { state: 'failed', reason: 'no_source_found', retry_version: 2 } }),
	{ ...row(5, {}), kind: 'recording', mbid: '60000000-0000-4000-8000-000000000003', title: 'Low Water', artist_name: albums[1]!.artist, progress: 'fetching' }
];

type Scenario = { requests?: object[]; quota?: object | null; eligible?: boolean; off?: boolean };

/** Catalogue art plus the member track-request API; the later routes win over the catalogue mock's generic ones. */
export async function installRequestMocks(page: Page, { requests = [], quota = { limit: 5, used: 1, remaining: 4, resets_at: Date.UTC(2026, 11, 31) / 1000 }, eligible = true, off = false }: Scenario = {}) {
	await installCatalogueMocks(page);
	await page.route('**/v1/me/track-requests', (route) => off
		? route.fulfill({ status: 404, json: { code: 'not_found', message: 'Not found', retryable: false } })
		: route.fulfill({ json: { eligible, quota: eligible ? quota : null, requests, session_binding: binding } }));
	await page.route('**/v1/track-requests/search', (route) => route.fulfill({ json: { releases: hits } }));
	await page.route('**/v1/track-requests/release', (route) => route.fulfill({ json: releaseDetail }));
	await page.route('**/v1/track-requests', (route) => route.fulfill({
		status: 201, json: { id: 'req9', outcome: 'created', kind: 'recording', mbid: releaseDetail.tracks[1]!.recording_mbid,
			release_mbid: (route.request().postDataJSON() as { release_mbid?: string }).release_mbid ?? null, title: 'Glass Tide', artist_name: null }
	}));
}
