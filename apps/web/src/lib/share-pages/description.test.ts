import { render } from 'svelte/server';
import { expect, it, vi } from 'vitest';
import { load } from '../../routes/s/[kind]/[id]/+page.server.js';
import SharePage from '../../routes/s/[kind]/[id]/+page.svelte';
import type { PageData, PageServerLoadEvent } from '../../routes/s/[kind]/[id]/$types';

const api = vi.hoisted(() => ({ fetch: vi.fn<typeof fetch>() }));
vi.mock('$app/env/private', () => ({ SESSION_API: api }));

async function renderTrack(year: number, query = '') {
	const params = { kind: 'track', id: '11111111-2222-4333-8444-555555555555' };
	const url = new URL(`https://nntune.com/s/track/${params.id}${query}`);
	api.fetch.mockResolvedValueOnce(Response.json({
		kind: 'track', mbid: params.id, title: 'Tune', artist: 'Band', album: 'Record', year,
		art_url: '/v1/art/release/aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee/500'
	}));
	const data = await load({ params, url, locals: {} } as PageServerLoadEvent);
	return render(SharePage, { props: { params, data: data as PageData, form: null } });
}

it('keeps only a valid shared timestamp when returning to the song after sign-in', async () => {
	const track = '/track/11111111-2222-4333-8444-555555555555';
	for (const [query, suffix] of [['?t=1:30&extra=omit', '?t=90'], ['?t=1:75', ''], ['?t=0', '?t=0']] as const) {
		const { body } = await renderTrack(1999, query);
		expect(body).toContain(`href="/login?next=${encodeURIComponent(track + suffix)}"`);
	}
});

async function trackDescriptions(year: number) {
	const { head } = await renderTrack(year);
	const tags = head.match(/<meta\b[^>]*>/g) ?? [];
	const content = (attribute: string) =>
		tags.find((tag) => tag.includes(attribute))?.match(/content="([^"]*)"/)?.[1];
	return {
		description: content('name="description"'),
		'og:description': content('property="og:description"'),
		'twitter:description': content('name="twitter:description"')
	};
}

const yearOne = await trackDescriptions(1);
const yearZero = await trackDescriptions(0);

it('includes release year 1 in the shared track descriptions', () => {
	expect(yearOne).toEqual({
		description: 'Song · Band · Record · 1',
		'og:description': 'Song · Band · Record · 1',
		'twitter:description': 'Song · Band · Record · 1'
	});
});

it('includes release year 0 in the shared track descriptions', () => {
	expect(yearZero).toEqual({
		description: 'Song · Band · Record · 0',
		'og:description': 'Song · Band · Record · 0',
		'twitter:description': 'Song · Band · Record · 0'
	});
});
