import { heldAccountSession } from './auth-fence.js';

let unsent = false, agreed = false;

function ask(event: Event) {
	if (!agreed) event.preventDefault();
	// Yes was for that one redirect. If it is stopped, the browser asks again the next time.
	agreed = false;
}

/** While only this page has some edits, the browser asks before it is left. It listens only then, because some browsers keep no page that listens ready for Back. */
export function guardPage(on: boolean) {
	if (on === unsent) return;
	unsent = on;
	agreed = false;
	if (typeof window !== 'undefined') window[on ? 'addEventListener' : 'removeEventListener']?.('beforeunload', ask);
}

/**
 * Call right before a redirect that locks the page. The browser never says what the member answered to its own question, so this asks instead.
 * False: they stay, or someone else signed in while the question was open. The redirect is not theirs.
 */
export async function mayLeave(): Promise<boolean> {
	if (!unsent) return true;
	const owner = heldAccountSession();
	agreed = window.confirm('Some playlist changes are still being saved. Leave now and they may be lost. Leave anyway?');
	return agreed && await owner?.run(() => true) === true;
}
