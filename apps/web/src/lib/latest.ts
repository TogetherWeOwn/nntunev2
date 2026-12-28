/**
 * For work that waits and can be overtaken: `const claim = latest()` once, `const isLatest = claim()` before the wait,
 * and `if (!isLatest()) return` after it. Claiming again makes every earlier check false.
 * `claim.watch()` gives the same check without taking a turn, for work that nobody asked for just now.
 */
export function latest(): (() => () => boolean) & { watch(): () => boolean } {
	let turn = 0;
	const watch = () => {
		const seen = turn;
		return () => seen === turn;
	};
	return Object.assign(() => {
		turn++;
		return watch();
	}, { watch });
}
