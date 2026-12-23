import { browserStorage } from './cache.js';

const KEY = 'nntune.playlist.access.v1.';
export const isAccessKey = (key: string | null) => !!key?.startsWith(KEY);

/** What a playlist's visibility is not certain of: whether the server last said it is public, then each change to that without an answer. */
export type PlaylistAccess = readonly [said: boolean, ...sent: SentAccess[]];
/** A change of visibility: a name of its own, so that another one's answer does not end it, and what it asked for. */
export type SentAccess = readonly [name: string, is_public: boolean];

/**
 * A change without an answer. It can land for as long as the sign-in that sent it lasts, whoever uses this browser by then, so it stays until the server says that this is over.
 * `about` is a hash of the playlist's id and `by` the mark of the sign-in, so only who has the playlist can tell what it is about.
 * Each is stored under its own name, so two tabs that store at the same moment cannot undo each other.
 */
type Change = { key: string; about: string; said: boolean; is_public: boolean; by: string };

/** Playlist ids are random and much longer than this, so nobody can find one from it. */
export const about = (id: string) => ([...id].reduce((hash, letter) => Math.imul(hash ^ letter.charCodeAt(0), 16777619), 2166136261) >>> 0).toString(36);

function changes(): Change[] {
	const local = browserStorage('local');
	return Object.keys(local ?? {}).filter(isAccessKey).flatMap((key) => {
		try {
			const [about, said, is_public, by] = JSON.parse(local!.getItem(key)!);
			return [{ key, about, said: !!said, is_public: !!is_public, by }];
		} catch { return []; }
	});
}

/** What is stored without an answer, by what it is about. */
export function storedAccess(): Map<string, PlaylistAccess> {
	const all = new Map<string, PlaylistAccess>();
	for (const { key, about, said, is_public } of changes()) all.set(about, [said, ...(all.get(about)?.slice(1) as SentAccess[] ?? []), [key.slice(KEY.length), is_public]]);
	return all;
}

/** Stores what a playlist is left with. False if the browser refused, and then the earlier ones stay. `by` is who sends a new change. */
export function storeAccess(about: string, [said, ...sent]: PlaylistAccess, by: string): boolean {
	const local = browserStorage('local'), before = changes().filter((change) => change.about === about);
	try {
		for (const { key } of before) if (!sent.some(([name]) => key === KEY + name)) local?.removeItem(key);
		for (const [name, is_public] of sent) {
			const change = before.find(({ key }) => key === KEY + name);
			if (change?.said !== said) local?.setItem(KEY + name, JSON.stringify([about, +said, +is_public, change?.by ?? by]));
		}
		return true;
	} catch { return false; }
}

/** Forgets the changes to these playlists by each sign-in that `over` says can change them no more. True if there were any: what the server says after this is the last word. */
export async function settleAccess(ids: readonly string[], over: (by: string) => Promise<boolean>): Promise<boolean> {
	const these = new Set(ids.map(about)), open = () => changes().filter((change) => these.has(change.about));
	let settled = false;
	for (const by of new Set(open().map(({ by }) => by))) {
		if (!await over(by).catch(() => false)) continue;
		for (const change of open()) if (change.by === by) browserStorage('local')?.removeItem(change.key);
		settled = true;
	}
	return settled;
}
