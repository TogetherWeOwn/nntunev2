import { heldAccountSession } from './auth-fence.js';

// `mayLeave` in billingClient.ts sends this. Were this file shared with a page, the list that every page loads would name it, and /login is at its size limit.
declare global {
	interface WindowEventMap { 'nntune:leave': CustomEvent<{ may?: Promise<boolean> }> }
}

let unsent = false, agreed = false;

function ask(event: Event) {
	// Another tab can have changed the account before this one hears of it. The edits of that member are over then.
	if (!agreed && heldAccountSession()?.isCurrent() !== false) event.preventDefault();
	// Yes was for that one redirect. If it is stopped, the browser asks again the next time.
	agreed = false;
}

/** The browser never says what the member answered to its own question, so this asks instead. No is also the answer if someone else signed in meanwhile. */
async function askFirst(): Promise<boolean> {
	const owner = heldAccountSession();
	const yes = window.confirm('Some playlist changes are still being saved. Leave now and they may be lost. Leave anyway?');
	return (agreed = yes && await owner?.run(() => true) === true);
}
const answer = (event: Event) => { (event as WindowEventMap['nntune:leave']).detail.may = askFirst(); };

/** While only this page has some edits, the browser asks before it is left. */
export function guardPage(on: boolean) {
	if (on === unsent) return;
	unsent = on;
	agreed = false;
	if (typeof window === 'undefined') return;
	const listen = on ? 'addEventListener' : 'removeEventListener';
	window[listen]?.('beforeunload', ask);
	window[listen]?.('nntune:leave', answer);
}
