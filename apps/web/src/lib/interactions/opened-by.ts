import { captureAuthFence, currentListener, PENDING_PREFIX } from '../auth-fence.js';
import { pushToast } from '../shell/toasts.js';

const MARKS_MS = 500;

async function listMarks(): Promise<string | undefined> {
	// A browser without caches can leave no mark there.
	if (!globalThis.caches) return '';
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		return await Promise.race([
			caches.keys().then((keys) => keys.filter((key) => key.startsWith(PENDING_PREFIX)).sort().join()),
			new Promise<undefined>((resolve) => { timer = setTimeout(resolve, MARKS_MS, undefined); })
		]);
	} catch { return undefined; } finally { clearTimeout(timer); }
}
/** Where storage refused a sign-in, only its mark in the caches tells of it. This just looks, a second time if the browser is slow: the page finds out in its own time. */
const signInMarks = async () => await listMarks() ?? await listMarks();

/**
 * Call it when something opens that a listener acts on later. The answer says whether that listener is still the one signed in,
 * also in a tab that has missed the switch. Someone who opens it on a page the last listener left has opened it for themselves.
 */
export function openedBy() {
	const opener = currentListener(), before = signInMarks();
	return async () => {
		const then = await before, now = await signInMarks();
		// Two lists that the browser could not give say nothing about whether they are the same.
		if (now !== undefined && now === then && opener.isCurrent()) {
			// A mark from before the menu opened: the page still holds the last listener's session, and the press is the next one's.
			if (now) await captureAuthFence();
			return true;
		}
		// The page now finds out as well, and loads for whoever is signed in.
		await captureAuthFence();
		if (opener.isCurrent()) pushToast('We couldn’t do that. Try again.');
		return false;
	};
}
