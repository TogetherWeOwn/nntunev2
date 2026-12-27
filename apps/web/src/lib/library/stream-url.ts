// A media URL containing only whitespace or C0 controls can resolve to the current page.
export function resolveStreamUrl(track: { streamUrl?: unknown } | null | undefined): string {
	const raw = track?.streamUrl;
	if (typeof raw !== 'string') return '';
	if (/^[\s\x00-\x1f\x85]*$/.test(raw)) return '';
	return raw.trim();
}
