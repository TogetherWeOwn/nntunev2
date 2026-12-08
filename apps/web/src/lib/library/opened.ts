import { browserStorage, libraryContextKey } from './cache.js';
import type { SavedKind } from './saved.svelte.js';

const OPENED_KEY = 'nntune.library.opened.v1';
const MAX_OPENED = 500;

export type Opened = Readonly<Record<string, number>>;
export const openedKey = (kind: SavedKind, id: string) => `${kind}:${id}`;

/** When each saved item was last opened on this device: what "Recents" sorts by. */
export function readOpened(): Opened {
	try {
		const key = libraryContextKey(browserStorage('session'), OPENED_KEY);
		const parsed: unknown = JSON.parse((key && browserStorage('local')?.getItem(key)) || '{}');
		return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? (parsed as Opened) : {};
	} catch {
		return {};
	}
}

export function recordOpened(kind: SavedKind, id: string, now = Date.now()): Opened {
	const next = Object.fromEntries(Object.entries({ ...readOpened(), [openedKey(kind, id)]: now })
		.filter(([, at]) => typeof at === 'number').sort((a, b) => b[1] - a[1]).slice(0, MAX_OPENED));
	try {
		const key = libraryContextKey(browserStorage('session'), OPENED_KEY);
		if (key) browserStorage('local')?.setItem(key, JSON.stringify(next));
	} catch {
		// Storage refused: Recents falls back to when each item was saved.
	}
	return next;
}
