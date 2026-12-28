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
/** The newest one that asked for music. */
let played = 0;
/** Controls sent to another device that has not answered yet, by turn. */
const sent = new Map<number, Promise<void>>();

/** The turn of an earlier press that is being carried out right now. */
let acting: number | undefined;
/** For a press that is carried out later: takes its turn now. Until the work it is given first waits, a play in that work has this turn. */
export function pressTurn() {
	const mine = ++turn;
	return (work: () => void) => {
		acting = mine;
		try { work(); } finally { acting = undefined; }
	};
}

/** True while nothing newer has taken effect. */
export type Claim = (() => boolean) & {
	/** Waits until every newer control sent to another device has worked or failed. False if one still has no answer after `ms`. */
	settled(ms: number): Promise<boolean>;
};

/** Every play takes a turn, and so does every transport control that does something. One that waited can then tell when the member has chosen something else since. A pause is no play (`plays` false). */
export function claimPlay(plays = true): Claim {
	const mine = acting ?? ++turn;
	newest = Math.max(newest, mine);
	if (plays) played = Math.max(played, mine);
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

/** True until something else is asked to play here. Takes no turn, and a pause does not count. */
claimPlay.watch = (): (() => boolean) => {
	const seen = played;
	return () => seen === played;
};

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
		finish
	};
}
