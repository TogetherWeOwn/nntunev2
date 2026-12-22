// A whitespace-only media `src` is not the empty string, so the browser fetches the page URL as
// media; treat it as no URL.
export function resolveStreamUrl(track: { streamUrl?: unknown } | null | undefined): string {
	const raw = track?.streamUrl;
	if (typeof raw !== 'string') return '';
	return raw.trim();
}
