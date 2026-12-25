/**
 * For work that waits and can be overtaken: `const claim = latest()` once, `const isLatest = claim()` before the wait,
 * and `if (!isLatest()) return` after it. Claiming again makes every earlier check false.
 */
export function latest(): () => () => boolean {
	let turn = 0;
	return () => {
		const mine = ++turn;
		return () => mine === turn;
	};
}

let turn = 0;
/** The newest turn that took effect. */
let newest = 0;
/** The newest pause here. */
let paused = 0;
/** Presses of Play here that may still make a sound, by the turn they had when they began. */
const trying = new Map<object, number>();
const ended = new Set<() => void>();
/** Controls sent to another device that has not answered yet, by turn. */
const sent = new Map<number, Promise<void>>();

/** True while nothing newer has taken effect. */
export type Claim = (() => boolean) & {
	/** Waits until every newer control sent to another device has worked or failed. False if one still has no answer after `ms`. */
	settled(ms: number): Promise<boolean>;
};

/** Every play takes a turn, and so does every transport control that does something. One that waited can then tell when the member has chosen something else since. */
export function claimPlay(): Claim {
	const mine = newest = ++turn;
	const isLatest = () => mine === newest;
	return Object.assign(isLatest, {
		async settled(ms: number) {
			let timer: ReturnType<typeof setTimeout> | undefined;
			const late = new Promise<true>((resolve) => { timer = setTimeout(resolve, ms, true); });
			try {
				while (isLatest()) {
					const newer = [...sent].filter(([other]) => other > mine).map(([, answer]) => answer);
					if (!newer.length) break;
					if (await Promise.race([late, ...newer])) return false;
				}
				return true;
			} finally { clearTimeout(timer); }
		}
	});
}

/** For a pause here, the one control that asks for silence. */
export function claimPause(): void {
	claimPlay();
	paused = newest;
}

/** Marks `work`, begun by a press of Play, as still trying to make a sound until it settles. */
export async function attempt<T>(work: Promise<T>): Promise<T> {
	const key = {};
	trying.set(key, turn);
	try { return await work; } finally {
		trying.delete(key);
		for (const run of ended) run();
	}
}

/** The turn now, for `endAttempts`. */
export const currentTurn = () => turn;

/** For a song that failed without its `play()` ever settling: ends the attempts begun by `begun`. */
export function endAttempts(begun: number): void {
	for (const [key, at] of trying) if (at <= begun) trying.delete(key);
}

/** Runs `run` each time an attempt ends. Returns how to stop. */
export function onAttemptEnd(run: () => void): () => void {
	ended.add(run);
	return () => void ended.delete(run);
}

/**
 * For a control sent to another device. Its turn is the press, but it only counts once `worked` runs, so a failed one overtakes nothing
 * and a late answer never overtakes a newer choice. Always `finish` it.
 */
export function sendControl() {
	const mine = ++turn;
	const { promise, resolve } = Promise.withResolvers<void>();
	sent.set(mine, promise);
	const finish = () => { sent.delete(mine); resolve(); };
	return {
		worked() { newest = Math.max(newest, mine); finish(); },
		finish,
		/** True while nothing newer than this control has taken effect. */
		isLatest: () => newest <= mine,
		/** True once the member has paused here since this control. */
		pausedSince: () => paused > mine,
		/** True while a press of Play may still make a sound: a newer one, or with `any` an older one too. */
		trying: (any: boolean) => [...trying.values()].some((begun) => any || begun > mine)
	};
}
