import {
	MAX_OPAQUE_ID_CHARS,
	MAX_RESUME_ENTRIES,
	MAX_SERIALIZED_CHARS
} from './localStateBounds.js';

export const RESUME_STORAGE_KEY = 'nntune:resume:v1';

export interface ResumeStoreDeps {
	storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
	storageKey?: string;
}

export interface ResumeStore {
	save(trackId: string, seconds: number): void;
	positionFor(trackId: string): number | null;
	clear(trackId: string): void;
}

function isValidPosition(value: unknown): value is number {
	return typeof value === 'number' && Number.isFinite(value) && value >= 0;
}

export function createResumeStore({
	storage,
	storageKey = RESUME_STORAGE_KEY
}: ResumeStoreDeps): ResumeStore {
	function emptyPositions(): Record<string, number> {
		return Object.create(null);
	}

	function readAll(): Record<string, number> | null {
		let raw: string | null;
		try {
			raw = storage.getItem(storageKey);
		} catch {
			return null;
		}
		if (raw === null) return emptyPositions();
		if (raw.length > MAX_SERIALIZED_CHARS) return emptyPositions();
		try {
			const parsed: unknown = JSON.parse(raw);
			if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) {
				return emptyPositions();
			}
			const entries = Object.entries(parsed);
			if (entries.length > MAX_RESUME_ENTRIES) return emptyPositions();
			const positions: Record<string, number> = emptyPositions();
			for (const [trackId, seconds] of entries) {
				if (trackId.length > MAX_OPAQUE_ID_CHARS) continue;
				if (isValidPosition(seconds)) positions[trackId] = seconds;
			}
			return positions;
		} catch {
			return emptyPositions();
		}
	}

	function writeAll(positions: Record<string, number>): void {
		let serialized: string;
		try {
			serialized = JSON.stringify(positions);
		} catch {
			return;
		}
		if (serialized.length > MAX_SERIALIZED_CHARS) return;
		try {
			storage.setItem(storageKey, serialized);
		} catch {}
	}

	return {
		save(trackId: string, seconds: number) {
			if (trackId === '' || trackId.length > MAX_OPAQUE_ID_CHARS) return;
			if (!isValidPosition(seconds)) return;
			const positions = readAll();
			if (!positions) return;
			const isOwn = Object.prototype.hasOwnProperty.call(positions, trackId);
			if (!isOwn && Object.keys(positions).length >= MAX_RESUME_ENTRIES) return;
			positions[trackId] = seconds;
			writeAll(positions);
		},
		positionFor(trackId: string) {
			const positions = readAll();
			return positions?.[trackId] ?? null;
		},
		clear(trackId: string) {
			const positions = readAll();
			if (!positions || !Object.prototype.hasOwnProperty.call(positions, trackId)) return;
			delete positions[trackId];
			writeAll(positions);
		}
	};
}
