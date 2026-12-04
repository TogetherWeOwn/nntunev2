export type Cue = Readonly<{ at_ms: number; text: string }>;
export type Lyrics = Readonly<{ lines: readonly Cue[]; instrumental: boolean; plain: string | null }>;

const MAX_TEXT = 64 * 1024;
const MAX_CUES = 1024;

export const isLyricsTrackId = (id: string) =>
	/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(id);

export function normalizeLyrics(id: string, value: unknown): Lyrics | null {
	if (!value || typeof value !== 'object') return null;
	const { track_id, source, instrumental, synced, plain } = value as Record<string, unknown>;
	if (track_id !== id.toLowerCase() || source !== 'LRCLIB' || typeof instrumental !== 'boolean' ||
		(synced !== null && (!Array.isArray(synced) || synced.length > MAX_CUES)) ||
		(plain !== null && (typeof plain !== 'string' || plain.length > MAX_TEXT))) return null;
	if (instrumental) return { instrumental, lines: [], plain: null };
	if (synced === null) return typeof plain === 'string' && plain.trim() ? { instrumental, lines: [], plain } : null;
	const cues: Cue[] = [];
	let previous = -1;
	let size = 0;
	for (const line of synced) {
		if (!line || typeof line !== 'object') return null;
		const { t_ms, text } = line as Record<string, unknown>;
		if (typeof t_ms !== 'number' || !Number.isSafeInteger(t_ms) || t_ms < 0 || t_ms < previous ||
			typeof text !== 'string' || (size += text.length) > MAX_TEXT) return null;
		cues.push({ at_ms: t_ms, text });
		previous = t_ms;
	}
	return cues.some(({ text }) => text.trim()) ? { lines: cues, plain, instrumental } : null;
}

export function activeLyricIndex(cues: readonly Cue[], positionMs: number): number {
	if (!Number.isFinite(positionMs) || positionMs < 0) return -1;
	let low = 0;
	let high = cues.length;
	while (low < high) {
		const mid = Math.floor((low + high) / 2);
		if (cues[mid].at_ms <= positionMs) low = mid + 1;
		else high = mid;
	}
	return low - 1;
}
