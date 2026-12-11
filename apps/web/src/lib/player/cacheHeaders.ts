export const AUDIO_CACHE_CONTROL = 'private, max-age=60, must-revalidate';

export const ARTWORK_CACHE_CONTROL = 'public, max-age=31536000, immutable';

export type MediaKind = 'audio' | 'artwork';

export function cacheControlFor(kind: MediaKind): string {
	if (kind === 'artwork') return ARTWORK_CACHE_CONTROL;
	return kind === 'audio' ? AUDIO_CACHE_CONTROL : 'no-store';
}

export function audioCacheHeaders(): Record<string, string> {
	return { 'cache-control': AUDIO_CACHE_CONTROL };
}

export function artworkCacheHeaders(): Record<string, string> {
	return { 'cache-control': ARTWORK_CACHE_CONTROL };
}
