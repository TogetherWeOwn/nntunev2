export interface MiniPlayerHint {
	trackId: string;
	title: string;
	artist: string | null;
}

type MiniPlayerListener = (hint: MiniPlayerHint | null) => void;

let current: MiniPlayerHint | null = null;
const listeners = new Set<MiniPlayerListener>();

function emit(): void {
	for (const listener of listeners) {
		try {
			listener(current);
		} catch {}
	}
}

export function onMiniPlayerHint(listener: MiniPlayerListener): () => void {
	listeners.add(listener);
	try {
		listener(current);
	} catch {}
	return () => {
		listeners.delete(listener);
	};
}

export function readMiniPlayerHint(): MiniPlayerHint | null {
	return current;
}

export function setMiniPlayerHint(hint: MiniPlayerHint): void {
	const { trackId, title, artist } = hint ?? {};
	if (typeof trackId !== 'string' || trackId.length > 1024 || !trackId.trim() ||
		typeof title !== 'string' || title.length > 4096 ||
		(artist !== null && (typeof artist !== 'string' || artist.length > 4096))) {
		clearMiniPlayerHint();
		return;
	}
	current = Object.freeze({ trackId, title, artist });
	emit();
}

export function clearMiniPlayerHint(): void {
	if (current === null) return;
	current = null;
	emit();
}
