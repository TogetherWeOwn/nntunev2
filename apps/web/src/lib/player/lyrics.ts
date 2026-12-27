export type LyricLine = Readonly<{ tMs: number; text: string }>;
export type Lyrics = Readonly<{ lines: readonly LyricLine[]; instrumental: boolean; plain: string | null }>;

const MAX_TEXT = 64 * 1024;
const MAX_LINES = 1024;

export const isLyricsTrackId = (id: string) =>
	/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(id);

export function parseTrackLyrics(id: string, value: unknown): Lyrics | null {
	if (!value || typeof value !== 'object') return null;
	const { trackId, source, instrumental, synced, lines, plain } = value as Record<string, unknown>;
	if (trackId !== id.toLowerCase() || source !== 'lrclib' || typeof instrumental !== 'boolean' ||
		typeof synced !== 'boolean' || !Array.isArray(lines) || lines.length > MAX_LINES ||
		synced !== (lines.length > 0) || (plain !== null && (typeof plain !== 'string' || plain.length > MAX_TEXT))) {
		return null;
	}
	if (instrumental) return { instrumental, lines: [], plain: null };
	const cues: LyricLine[] = [];
	let previous = -1;
	let size = 0;
	for (const line of lines) {
		if (!line || typeof line !== 'object') return null;
		const { tMs, text } = line as Record<string, unknown>;
		if (typeof tMs !== 'number' || !Number.isSafeInteger(tMs) || tMs < 0 || tMs < previous ||
			typeof text !== 'string' || (size += text.length) > MAX_TEXT) return null;
		cues.push({ tMs, text });
		previous = tMs;
	}
	if (!cues.some(({ text }) => text.trim())) {
		return plain?.trim() ? { instrumental, lines: [], plain } : null;
	}
	return { instrumental, lines: cues, plain };
}

export function activeLyricIndex(lines: readonly LyricLine[], positionSeconds: number): number {
	if (!Number.isFinite(positionSeconds) || positionSeconds < 0) return -1;
	let start = 0;
	let end = lines.length;
	while (start < end) {
		const mid = Math.floor((start + end) / 2);
		if (lines[mid].tMs / 1000 <= positionSeconds) start = mid + 1;
		else end = mid;
	}
	return start - 1;
}
