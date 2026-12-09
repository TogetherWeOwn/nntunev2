import { describe, expect, it } from 'vitest';
import { readShare, ShareUnavailableError } from './read-share.js';

const MBID = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
const good = { kind: 'track', mbid: MBID, title: 'Song', artist: 'Band', album: 'Record', year: 1999, art_url: `/v1/art/release/${MBID}/500` };

const source = (respond: (url: URL) => Response) => ({ base: 'https://nntune.com', fetch: async (url: URL) => respond(url) });

describe('readShare', () => {
	it('reads the public preview from the share endpoint', async () => {
		let requested = '';
		const share = await readShare('track', MBID.toUpperCase(), source((url) => {
			requested = url.href;
			return Response.json(good);
		}));
		expect(requested).toBe(`https://nntune.com/v1/share/track/${MBID}`);
		expect(share).toEqual(good);
	});

	it('maps an unknown item to null and any other failure to an unavailable error', async () => {
		expect(await readShare('track', MBID, source(() => new Response('{}', { status: 404 })))).toBeNull();
		expect(await readShare('track', 'nope', source(() => Response.json(good)))).toBeNull();
		await expect(readShare('track', MBID, source(() => new Response(null, { status: 500 })))).rejects.toBeInstanceOf(ShareUnavailableError);
	});

	it('accepts a song with no release, whose cover is the placeholder', async () => {
		const loose = { ...good, album: null, year: null, art_url: '/v1/art/placeholder' };
		expect(await readShare('track', MBID, source(() => Response.json(loose)))).toMatchObject({ art_url: '/v1/art/placeholder' });
	});

	it('refuses a response that is not the requested item or points art off the art route', async () => {
		for (const bad of [{ ...good, mbid: '00000000-0000-4000-8000-000000000000' }, { ...good, kind: 'album' },
			{ ...good, title: '' }, { ...good, year: '1999' }, { ...good, art_url: 'https://evil.example/x.png' }, { ...good, art_url: '/v1/art/../secret' }]) {
			await expect(readShare('track', MBID, source(() => Response.json(bad)))).rejects.toBeInstanceOf(ShareUnavailableError);
		}
	});
});
