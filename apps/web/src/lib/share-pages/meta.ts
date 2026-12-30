import { parseTimestampParam } from '#lib/player/shareTimestamp.js';
import { isPresent } from '../format.js';
import { shareUrl, type ShareKind } from '#lib/share/target.js';
import type { Share } from './read-share.js';

export function realPage(kind: ShareKind, id: string, t?: string | null): string {
	const seconds = kind === 'track' ? parseTimestampParam(t) : null;
	const page = `/${kind}/${id}`;
	return seconds === null ? page : `${page}?t=${Math.floor(seconds)}`;
}

const LABELS = { track: 'Song', album: 'Album', artist: 'Artist', playlist: 'Playlist' } as const;
const OG_TYPES = { track: 'music.song', album: 'music.album', artist: 'profile', playlist: 'music.playlist' } as const;
const MAX_TEXT = 200;

export function cleanText(value: string): string {
	const line = value.replace(/[\p{Cc}\p{Cf}\s]+/gu, ' ').trim();
	return line.length > MAX_TEXT ? `${line.slice(0, MAX_TEXT - 1).trimEnd()}…` : line;
}

export type ShareCard = { label: string; title: string; line: string; description: string; art: string | null };

export function shareCard(kind: ShareKind, share: Share | null): ShareCard {
	const label = LABELS[kind];
	if (!share) return { label, title: 'A playlist on NNTune', line: label, description: 'Listen on NNTune.', art: null };
	const artist = share.artist === null ? null : cleanText(share.artist);
	const album = kind === 'track' && share.album !== null ? cleanText(share.album) : null;
	const line = [label, artist].filter(isPresent).join(' · ');
	const description = [line, album, share.year].filter(isPresent).join(' · ');
	return { label, title: cleanText(share.title), line, description, art: share.art_url };
}

export function shareMeta(origin: string, kind: ShareKind, id: string, card: ShareCard) {
	const url = shareUrl(origin, { kind, id });
	const image = card.art ? origin + card.art : null;
	return {
		title: kind === 'playlist' ? card.title : `${card.title} — NNTune`,
		canonical: url,
		named: [
			['description', card.description],
			['robots', 'noindex'],
			['twitter:card', 'summary'],
			['twitter:title', card.title],
			['twitter:description', card.description],
			...(image ? [['twitter:image', image]] : [])
		] as [string, string][],
		og: [
			['og:title', card.title],
			['og:description', card.description],
			['og:type', OG_TYPES[kind]],
			['og:url', url],
			['og:site_name', 'NNTune'],
			...(image ? [['og:image', image], ['og:image:width', '500'], ['og:image:height', '500']] : [])
		] as [string, string][]
	};
}
