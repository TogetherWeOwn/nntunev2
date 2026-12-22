export const ARTWORK_PLACEHOLDER_SRC = '/placeholder-artwork.svg';

export const ARTWORK_FALLBACK_ALT = 'Track artwork (placeholder)';

export interface ResolveArtworkOptions {
	fallbackSrc?: string;
	alt?: string;
}

export function isUsableArtworkSrc(src: unknown): src is string {
	if (typeof src !== 'string') return false;
	const trimmed = src.trim();
	if (trimmed === '') return false;
	return (
		trimmed.startsWith('/') ||
		trimmed.startsWith('data:') ||
		trimmed.startsWith('blob:') ||
		trimmed.startsWith('http://') ||
		trimmed.startsWith('https://')
	);
}

export interface ResolvedArtwork {
	src: string;
	alt: string;
	isFallback: boolean;
}

export function resolveArtwork(
	src: unknown,
	options: ResolveArtworkOptions = {}
): ResolvedArtwork {
	const fallbackSrc = options.fallbackSrc ?? ARTWORK_PLACEHOLDER_SRC;
	const alt =
		typeof options.alt === 'string' && options.alt.trim() !== ''
			? options.alt
			: ARTWORK_FALLBACK_ALT;
	if (isUsableArtworkSrc(src)) {
		return { src: src.trim(), alt, isFallback: false };
	}
	return { src: fallbackSrc, alt, isFallback: true };
}

export function nextArtworkSrcAfterError(
	currentSrc: string,
	fallbackSrc: string = ARTWORK_PLACEHOLDER_SRC
): string | null {
	if (currentSrc === fallbackSrc) return null;
	return fallbackSrc;
}

export function resetFailedArtworkSrcOnChange(
	previousSrc: string,
	currentSrc: string,
	failedSrc: string | null
): string | null {
	return previousSrc === currentSrc ? failedSrc : null;
}
