import { describe, expect, it } from 'vitest';
import { embedCode, embedUrl, parseShareKind, shareUrl, socialLinks } from './target.js';

const origin = 'https://nntune.com';
const id = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';

describe('share urls', () => {
	it('builds /s links and only songs carry a floored, valid start time', () => {
		expect(shareUrl(origin, { kind: 'album', id }, 30)).toBe(`${origin}/s/album/${id}`);
		expect(shareUrl(origin, { kind: 'track', id })).toBe(`${origin}/s/track/${id}`);
		expect(shareUrl(origin, { kind: 'track', id }, 95.9)).toBe(`${origin}/s/track/${id}?t=95`);
		expect(shareUrl(origin, { kind: 'track', id }, -1)).toBe(`${origin}/s/track/${id}`);
		expect(shareUrl(origin, { kind: 'track', id }, Number.NaN)).toBe(`${origin}/s/track/${id}`);
		expect(embedUrl(origin, 'playlist', 'a/b')).toBe(`${origin}/embed/playlist/a%2Fb`);
	});

	it('accepts only the four kinds', () => {
		expect(parseShareKind('artist')).toBe('artist');
		expect(parseShareKind('Track')).toBeNull();
		expect(parseShareKind('user')).toBeNull();
	});

	it('carries the link and text intact through every social intent', () => {
		const url = `${origin}/s/track/${id}?t=5`;
		const links = socialLinks(url, 'Fish & Chips');
		for (const { href } of links) {
			expect(href).toMatch(/^(https:\/\/|mailto:)/);
			expect(href).not.toContain(url);
			expect(decodeURIComponent(href)).toContain(url);
		}
		expect(new URL(links[0]!.href).searchParams.get('text')).toBe('Fish & Chips');
	});
});

describe('embed code', () => {
	it('defaults per kind and escapes the title out of the attribute', () => {
		const sources = (html: string) =>
			Array.from(html.matchAll(/\ssrc\s*=\s*(["'])(.*?)\1/gi), (match) => match[2]);

		const song = embedCode(origin, { kind: 'track', id, title: 'Say "hi" <b>' });
		expect(sources(song)).toEqual([`${origin}/embed/track/${id}`]);
		expect(song).toContain('title="Say &quot;hi&quot; &lt;b&gt; on NNTune"');
		expect(song).toContain('width="352" height="152"');
		const album = embedCode(origin, { kind: 'album', id: 'a/b', title: 'A' });
		expect(sources(album)).toEqual([`${origin}/embed/album/a%2Fb`]);
		expect(album).toContain('height="420"');
		expect(embedCode(origin, { kind: 'track', id, title: 'A' }, { width: 352, height: 352 })).toContain('height="352"');
	});
});
