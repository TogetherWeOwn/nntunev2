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
	const source = isUsableArtworkSrc(src) ? src.trim() : fallbackSrc;
	const isFallback = source === fallbackSrc;
	const { alt: label } = options;
	const alt = typeof label === 'string' && (label.trim() !== '' || (label === '' && !isFallback))
		? label : ARTWORK_FALLBACK_ALT;
	return { src: source, alt, isFallback };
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
