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
