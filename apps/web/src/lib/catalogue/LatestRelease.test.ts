import { render } from 'svelte/server';
import { expect, it } from 'vitest';
import { parseArtist } from './client.js';
import LatestRelease from './LatestRelease.svelte';
import { latestRelease } from './new-releases.js';

const artist = { mbid: '11111111-2222-4333-8444-555555555555', name: 'Band' };
const release = {
	mbid: '22222222-2222-4222-8222-222222222222', title: 'Record', year: 2026,
	release_mbid: '33333333-3333-4333-8333-333333333333'
};

function latestCover(art_url: string | null) {
	const detail = parseArtist({ artist, albums: [{ ...release, art_url }] });
	const album = latestRelease(detail.albums);
	if (!album) throw new Error('Expected a latest release');
	const { body } = render(LatestRelease, { props: { album } });
	const image = body.match(/<img\b[^>]*>/)?.[0];
	if (!image) throw new Error('Expected a latest release cover');
	return {
		src: image.match(/\bsrc="([^"]*)"/)?.[1],
		alt: image.match(/\balt="([^"]*)"/)?.[1]
	};
}

const cover = latestCover(`/v1/releases/${release.release_mbid}/art`);

it('labels the placeholder when the latest release has no cover', () => {
	expect(latestCover(null)).toEqual({
		src: '/placeholder-artwork.svg',
		alt: 'Track artwork (placeholder)'
	});
	expect(cover.src).toBe(`/v1/art/release/${release.release_mbid}/250`);
	expect(cover.alt).toBeDefined();
});

it('the decorative latest release cover keeps its empty alt text', () => {
	expect(cover.alt).toBe('');
});

it('keeps a label when the caller omits alt text', async () => {
	const { default: Artwork } = await import('../player/Artwork.svelte');
	const { body } = render(Artwork, { props: { src: cover.src } });
	expect(body).toContain('alt="Track artwork (placeholder)"');
});
