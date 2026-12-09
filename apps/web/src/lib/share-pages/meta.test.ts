import { describe, expect, it } from 'vitest';
import { cleanText, shareCard, shareMeta } from './meta.js';

const MBID = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
const share = (kind: 'track' | 'album' | 'artist', over = {}) => ({
	kind, mbid: MBID, title: 'Title', artist: kind === 'artist' ? null : 'Band', album: kind === 'track' ? 'Record' : null,
	year: kind === 'artist' ? null : 1999, art_url: `/v1/art/release/${MBID}/500`, ...over
});
const tags = (kind: 'track' | 'album' | 'artist' | 'playlist', data: ReturnType<typeof share> | null) => {
	const meta = shareMeta('https://nntune.com', kind, MBID, shareCard(kind, data));
	return { og: Object.fromEntries(meta.og), named: Object.fromEntries(meta.named), meta };
};

describe('share meta', () => {
	it('describes each kind with an absolute cover and the right Open Graph type', () => {
		const types = { track: 'music.song', album: 'music.album', artist: 'profile' } as const;
		for (const kind of ['track', 'album', 'artist'] as const) {
			const { og, named, meta } = tags(kind, share(kind));
			expect(og['og:type'], kind).toBe(types[kind]);
			expect(og['og:url']).toBe(`https://nntune.com/s/${kind}/${MBID}`);
			expect(meta.canonical).toBe(og['og:url']);
			expect(og['og:image']).toBe(`https://nntune.com/v1/art/release/${MBID}/500`);
			expect(named['twitter:image']).toBe(og['og:image']);
			expect(named['twitter:card']).toBe('summary');
			expect(named.robots).toBe('noindex');
		}
		expect(tags('track', share('track')).og['og:description']).toBe('Song · Band · Record · 1999');
		expect(tags('artist', share('artist')).og['og:description']).toBe('Artist');
	});

	it('gives a playlist a generic card with no image', () => {
		const { og, named } = tags('playlist', null);
		expect(og['og:title']).toBe('A playlist on NNTune');
		expect(og['og:type']).toBe('music.playlist');
		expect(og['og:image']).toBeUndefined();
		expect(named['twitter:image']).toBeUndefined();
	});

	it('flattens hostile catalogue text to one bounded line', () => {
		expect(cleanText('a\u0000b\nc‮d  e')).toBe('a b c d e');
		expect(cleanText('x'.repeat(500))).toHaveLength(200);
		expect(tags('track', share('track', { title: '"><script>alert(1)</script>\n' })).og['og:title']).toBe('"><script>alert(1)</script>');
	});
});
