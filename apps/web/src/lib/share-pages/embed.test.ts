import { isHttpError } from '@sveltejs/kit';
import { expect, it, vi } from 'vitest';
import { GET } from '../../routes/embed/[kind]/[id]/+server.js';
import { embedUrl } from '../share/target.js';

const api = vi.hoisted(() => ({ fetch: vi.fn<typeof fetch>() }));
vi.mock('$app/env/private', () => ({ SESSION_API: api }));
vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));

const id = '11111111-2222-4333-8444-555555555555';
const track = {
	kind: 'track', mbid: id, title: 'Night Train', artist: null, album: 'Home', year: 1999,
	art_url: '/v1/art/release/22222222-3333-4444-8555-666666666666/500'
};

async function embedStatus(row: unknown) {
	api.fetch.mockResolvedValueOnce(Response.json(row));
	const url = new URL(embedUrl('https://nntune.test', 'track', id));
	try {
		const response = await GET({
			url, request: new Request(url), params: { kind: 'track', id }, locals: {}
		} as Parameters<typeof GET>[0]);
		return response.status;
	} catch (error) {
		if (isHttpError(error)) return error.status;
		throw error;
	}
}

it('serves a track embed with a null artist and returns 502 for a blank title', async () => {
	expect(await embedStatus(track)).toBe(200);
	expect(await embedStatus({ ...track, title: '   ' })).toBe(502);
});

it('a track embed returns 502 when the artist or album is missing or malformed', async () => {
	for (const field of ['artist', 'album']) {
		for (const value of ['   ', undefined, false]) {
			const status = await embedStatus({ ...track, [field]: value });
			expect.soft(status, `${field} = ${JSON.stringify(value)}`).toBe(502);
		}
	}
});
