export function resolveStreamUrl(track: { streamUrl?: unknown } | null | undefined): string {
	const raw = track?.streamUrl;
	if (typeof raw !== 'string') return '';
	return raw.trim();
}
