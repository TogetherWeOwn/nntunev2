import { expect, test, type Page } from '@playwright/test';

/**
 * REQ-E2E: the paid song-request journey (`docs/track-requests.md`) in one browser
 * test. A stateful stand-in API and a stubbed fulfilment engine drive the page;
 * nothing reaches a real service. Each step asserts what the member sees.
 */
const OK = { 'content-type': 'application/json' };
const NOW = new Date('2026-12-10T12:00:00Z');
const RESETS_AT = Date.UTC(2027, 0, 1) / 1000;
const BINDING = `${'b'.repeat(42)}A`;
const ARTIST = 'The Harbour';
const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21';
const mbid = (n: number) => `1a2b3c4d-0000-4000-8000-${String(n).padStart(12, '0')}`;
const TRACKS = [
	{ mbid: mbid(1), title: 'Morning Swell', available: true },
	{ mbid: mbid(2), title: 'Slack Water', available: false },
	{ mbid: mbid(3), title: 'Undertow', available: false },
	{ mbid: mbid(4), title: 'Ebb', available: false },
	{ mbid: mbid(5), title: 'Flood', available: false },
	{ mbid: mbid(6), title: 'Neap', available: false }
];
const UNDERTOW = TRACKS[2].mbid;

type Stage = 'queued' | 'matching' | 'fetching' | 'ingesting' | 'playable';
type Row = {
	id: string;
	mbid: string;
	title: string;
	created: number;
	status: 'open' | 'fulfilled' | 'declined';
	stage: Stage | null;
};
type Notice = { request_id: string; mbid: string; title: string; outcome: 'ready' | 'not_found' };

/** The member's side of the API, with an allowance that is spent and refunded in one place. */
function fakeApi(page: Page) {
	const api = {
		limit: 3 as number | null,
		used: 0,
		rows: [] as Row[],
		notices: [] as Notice[],
		posts: 0
	};
	const othersOpen = new Set([UNDERTOW]);
	const json = (body: unknown, status = 200) => ({
		status,
		headers: OK,
		body: JSON.stringify(body)
	});
	const own = (id: string) => api.rows.find((row) => row.mbid === id);
	const state = (id: string, available: boolean) => {
		const row = own(id);
		return {
			available,
			request_id: row?.id ?? null,
			request_status: row?.status ?? null,
			supporting: row?.status === 'open',
			open_request: row?.status === 'open' || othersOpen.has(id)
		};
	};
	const summary = () => ({
		eligible: true,
		session_binding: BINDING,
		quota: {
			limit: api.limit,
			used: api.used,
			remaining: api.limit === null ? null : Math.max(0, api.limit - api.used),
			resets_at: RESETS_AT
		},
		requests: api.rows.map((row) => ({
			id: row.id,
			kind: 'recording',
			mbid: row.mbid,
			title: row.title,
			artist_name: ARTIST,
			status: row.status,
			created_at: row.created,
			resolved_at: row.status === 'open' ? null : row.created + 60,
			supporters: 1,
			...(row.stage && { fulfilment: { state: row.stage, reason: null, retry_version: null } })
		})),
		notices: api.notices.map((item) => ({
			...item,
			kind: 'recording',
			artist_name: ARTIST,
			created_at: Math.floor(NOW.getTime() / 1000)
		}))
	});

	return {
		api,
		/** The stubbed fulfilment engine moves a request along; it is the only caller of these. */
		advance(title: string, stage: Stage) {
			api.rows.find((row) => row.title === title)!.stage = stage;
		},
		ready(title: string) {
			const row = api.rows.find((item) => item.title === title)!;
			Object.assign(row, { status: 'fulfilled', stage: 'playable' });
			api.notices.push({ request_id: row.id, mbid: row.mbid, title, outcome: 'ready' });
		},
		notFound(title: string) {
			const row = api.rows.find((item) => item.title === title)!;
			Object.assign(row, { status: 'declined', stage: null });
			api.used -= 1; // refund as the request closes
			api.notices.push({ request_id: row.id, mbid: row.mbid, title, outcome: 'not_found' });
		},
		async install() {
			await page.route('**/v1/me/likes/session', (route) =>
				route.fulfill(json({ session_binding: BINDING }))
			);
			await page.route('**/v1/me/track-requests', (route) => route.fulfill(json(summary())));
			await page.route('**/v1/track-requests/search', (route) => {
				const { query } = route.request().postDataJSON() as { query: string };
				const hit = { mbid: RELEASE, title: 'Low Tide', artist_name: ARTIST, year: 2026 };
				return route.fulfill(json({ releases: /low tide/i.test(query) ? [hit] : [] }));
			});
			await page.route('**/v1/track-requests/release', (route) =>
				route.fulfill(
					json({
						release: {
							mbid: RELEASE,
							title: 'Low Tide',
							artist_name: ARTIST,
							year: 2026,
							...state(RELEASE, false)
						},
						tracks: TRACKS.map((track, index) => ({
							...state(track.mbid, track.available),
							recording_mbid: track.mbid,
							title: track.title,
							duration_ms: 180_000,
							medium_no: 1,
							track_no: index + 1
						}))
					})
				)
			);
			await page.route('**/v1/track-requests/notices/dismiss', (route) => {
				const { id } = route.request().postDataJSON() as { id: string };
				api.notices = api.notices.filter((item) => item.request_id !== id);
				return route.fulfill(json({ dismissed: true }));
			});
			await page.route('**/v1/track-requests', (route) => {
				api.posts += 1;
				const body = route.request().postDataJSON() as { kind: 'recording'; mbid: string };
				const track = TRACKS.find((item) => item.mbid === body.mbid)!;
				const existing = api.rows.find((row) => row.mbid === body.mbid && row.status === 'open');
				const reply = (outcome: string, id: string, status = 200) =>
					route.fulfill(
						json(
							{
								id,
								outcome,
								kind: 'recording',
								mbid: body.mbid,
								title: track.title,
								artist_name: ARTIST
							},
							status
						)
					);
				if (existing) return reply('already_requested', existing.id);
				if (api.limit !== null && api.used >= api.limit)
					return route.fulfill(
						json(
							{ code: 'plan_limit_exceeded', message: 'plan limit reached', retryable: false },
							402
						)
					);
				api.used += 1; // one unit, taken in the same handler that records the request
				const row: Row = {
					id: `req${api.rows.length + 1}`,
					mbid: body.mbid,
					title: track.title,
					created: Math.floor(NOW.getTime() / 1000),
					status: 'open',
					stage: 'queued'
				};
				api.rows.push(row);
				return reply(
					othersOpen.has(body.mbid) ? 'joined' : 'created',
					row.id,
					othersOpen.has(body.mbid) ? 200 : 201
				);
			});
		}
	};
}

/** No customer-visible text, label or attribute may name the fulfilment engine. */
async function expectNoEngineName(page: Page) {
	const shown = await page.locator('html').evaluate((root) => {
		const parts = [document.title, root.innerText];
		for (const node of root.querySelectorAll('*'))
			for (const attr of node.attributes) parts.push(attr.value);
		return parts.join('\n');
	});
	expect(shown).not.toMatch(/sonari/i);
}

async function openRelease(page: Page) {
	await page
		.getByRole('searchbox', { name: 'Search releases by title or artist' })
		.fill('low tide');
	await page.getByRole('button', { name: 'Search', exact: true }).click();
	await page.getByRole('button', { name: 'Low Tide' }).click();
	await expect(page.getByRole('heading', { name: 'Low Tide' })).toBeVisible();
}

test('a paid member searches, requests, follows, is refunded, runs out; the owner stays unlimited', async ({
	page
}) => {
	test.setTimeout(90_000);
	await page.clock.install({ time: NOW });
	const fake = fakeApi(page);
	await fake.install();
	const { api } = fake;
	const quota = page.getByText(/requests? left this month/);
	const row = (title: string) => page.getByRole('row', { name: new RegExp(title) });

	await test.step('the allowance shows before any request', async () => {
		await page.goto('/requests');
		await expect(quota).toHaveText('3 of 3 requests left this month, resets 1 January 2027.');
		await expectNoEngineName(page);
	});

	await test.step('a search for a missing song matches the release and dedupes its tracks', async () => {
		await openRelease(page);
		await expect(
			page.getByRole('listitem').filter({ hasText: 'Morning Swell' }).getByText('Available')
		).toBeVisible();
		await expect(page.getByRole('button', { name: 'Request: Morning Swell' })).toHaveCount(0);
		await expect(
			page
				.getByRole('listitem')
				.filter({ hasText: 'Undertow' })
				.getByText('Requested by others — add your vote')
		).toBeVisible();
		await expect(page.getByRole('button', { name: 'Request: Slack Water' })).toBeVisible();
		await expectNoEngineName(page);
	});

	await test.step('a request consumes exactly one unit, even on a double click', async () => {
		await page.getByRole('button', { name: 'Request: Slack Water' }).dblclick();
		await expect(page.getByText('Requested “Slack Water”.')).toBeVisible();
		await expect(quota).toHaveText('2 of 3 requests left this month, resets 1 January 2027.');
		await expect(page.getByRole('button', { name: 'Request: Slack Water' })).toHaveCount(0);
		await expect(row('Slack Water')).toContainText('Queued');
		expect(api.posts).toBe(1);
		expect(api.used).toBe(1);
		await expectNoEngineName(page);
	});

	await test.step('status updates follow the request to a play link', async () => {
		for (const [stage, label] of [
			['matching', 'Matching with MusicBrainz'],
			['fetching', 'Fetching'],
			['ingesting', 'Adding to library']
		] as const) {
			fake.advance('Slack Water', stage);
			await page.reload();
			await expect(row('Slack Water')).toContainText(label);
			await expectNoEngineName(page);
		}
		fake.ready('Slack Water');
		await page.reload();
		await expect(page.getByText('Slack Water by The Harbour is ready to play.')).toBeVisible();
		await expect(page.getByRole('link', { name: 'Play' })).toHaveAttribute('href', /^\/library\?/);
		await page.getByRole('button', { name: 'Dismiss: Slack Water' }).click();
		await expect(page.getByText('Slack Water by The Harbour is ready to play.')).toHaveCount(0);
		await expectNoEngineName(page);
	});

	await test.step('a not-found request returns its unit and says so', async () => {
		await openRelease(page);
		await page.getByRole('button', { name: 'Request: Undertow' }).click();
		await expect(page.getByText('Added your vote for “Undertow”.')).toBeVisible();
		await expect(quota).toHaveText('1 of 3 requests left this month, resets 1 January 2027.');
		fake.notFound('Undertow');
		await page.reload();
		await expect(
			page.getByText(
				'We couldn’t find Undertow by The Harbour. Your request was returned to your allowance.'
			)
		).toBeVisible();
		await expect(quota).toHaveText('2 of 3 requests left this month, resets 1 January 2027.');
		await expect(row('Undertow')).toContainText('Declined');
		await expectNoEngineName(page);
	});

	await test.step('a member with nothing left sees the used-up message and cannot request', async () => {
		await openRelease(page);
		for (const title of ['Ebb', 'Flood']) {
			await page.getByRole('button', { name: `Request: ${title}` }).click();
			await expect(page.getByText(`Requested “${title}”.`)).toBeVisible();
		}
		await expect(quota).toHaveText('0 of 3 requests left this month, resets 1 January 2027.');
		const spent = /You've used this month's requests\. They reset on 1 January 2027\./;
		await expect(page.getByRole('status').filter({ hasText: spent })).toBeVisible();
		const neap = page.getByRole('button', { name: 'Request: Neap' });
		await expect(neap).toHaveAttribute('aria-disabled', 'true');
		const posts = api.posts;
		await neap.click({ force: true }); // aria-disabled keeps it focusable, so a click still explains why
		await expect(page.getByRole('alert').filter({ hasText: spent })).toBeVisible();
		expect(api.posts).toBe(posts);
		expect(api.used).toBe(3);
		await expectNoEngineName(page);
	});

	await test.step('the owner has no cap and spends no limit', async () => {
		api.limit = null;
		await page.reload();
		await expect(page.getByText('Unlimited requests (admin).')).toBeVisible();
		await openRelease(page);
		await page.getByRole('button', { name: 'Request: Neap' }).click();
		await expect(page.getByText('Requested “Neap”.')).toBeVisible();
		await expect(page.getByText('Unlimited requests (admin).')).toBeVisible();
		await expect(page.getByText(/used this month's requests/)).toHaveCount(0);
		await expectNoEngineName(page);
	});
});
