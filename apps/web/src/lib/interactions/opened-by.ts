import { actAs, captureAuthFence, currentListener, generation, heldAccountSession, isSameListener, signInMarks, signInSettled, type Listener } from '../auth-fence.js';
import { pressTurn } from '../latest.js';
import { pushToast } from '../shell/toasts.js';

/** A second time if the browser is slow. */
const marksNow = async () => await signInMarks() ?? await signInMarks();

/** Lets the page find out who is signed in. It takes its turn: while another tab signs in, or puts its session in order, asking once would tell nothing. */
async function findOut() {
	await signInSettled();
	return captureAuthFence();
}

/**
 * Call it when something opens that a listener acts on later. What it returns runs an action for that listener, also in a tab that has missed the switch to them,
 * or not at all once someone else has signed in. Someone who opens it on a page the last listener left has opened it for themselves.
 */
export function openedBy() {
	const opener = currentListener(), before = marksNow();
	/** Who the action is for, or undefined if that is not the opener. */
	async function presser(): Promise<Listener | undefined> {
		const then = await before, now = await marksNow();
		if (then === '' && now === '' && opener.isCurrent() && heldAccountSession()?.isCurrent() !== false) return opener;
		// The page now finds out as well, and loads for whoever is signed in. That can take a while, so who that is counts only by what the opener was known by.
		const previous = heldAccountSession(), session = await findOut();
		// Two lists that the browser could not give say nothing about whether they are the same.
		if (then === undefined || now === undefined) return;
		// A session just settled here has not asked the API anything yet, so `bindPress` treats it as new rather than pre-existing.
		if (session) return isSameListener(session, opener.generation, then)
			? { generation: session.generation, isCurrent: session.isCurrent, settledAtPress: session !== previous } : undefined;
		// Storage still refuses, so there is no session, and what needs one fails and says so.
		const { generation: id } = opener, isCurrent = () => generation() === id;
		return now === then && isCurrent() ? { generation: id, isCurrent } : undefined;
	}
	return async (run: () => void): Promise<boolean> => {
		// What is pressed while this looks who is signed in is newer than this press.
		const pressed = currentListener(), asPressed = pressTurn(), listener = await presser();
		if (listener) actAs(listener, () => asPressed(run));
		else {
			// A page that finds out about a switch takes back what it has said, so it finds out first. Another tab can have been faster than the first try.
			const nobodys = await opener.interrupted;
			if (await pressed.interrupted || nobodys || opener.isCurrent()) await findOut();
			// Who opened it earlier and has gone is told nothing.
			if (nobodys || opener.isCurrent()) pushToast('We couldn’t do that. Try again.');
		}
		return !!listener;
	};
}
