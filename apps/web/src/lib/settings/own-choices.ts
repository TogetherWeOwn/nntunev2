import { accountClient, ApiError, bindPress, type ApiClient, type Named, type OfSignIn } from '../api/client.js';
import {
	AUTH_GENERATION_KEY, endSessions, heldAccountSession, SESSION_BINDING_HEADER, validSessionBinding, type AccountSession, type observeAccountSession
} from '../auth-fence.js';
import { storageOwner } from '../library/cache.js';

/** What answers said of an account session's sign-in, and before that the last check of whose the data in this browser is. */
const named = new WeakMap<AccountSession, string>(), checked = new WeakMap<AccountSession, string | undefined>();
/** The last one that turned out to be over. Storage that takes no writes still tells of it. */
let over: string | undefined;

/** It is looked up once, when the session is new. A later check can be of someone else, while the page still shows what it got before. */
function checkedAtFirst(session: AccountSession): string | undefined {
	if (!checked.has(session)) {
		const [at, signIn] = storageOwner();
		checked.set(session, at === session.generation && signIn !== over && validSessionBinding(signIn) ? signIn : undefined);
	}
	return checked.get(session);
}
const signInOf = (session: AccountSession) => checkedAtFirst(session) ?? named.get(session);

/** The page missed a sign-in. A new generation ends every session from before it, in every tab, as a sign-in in another tab does. */
const missedSignIn = (session: AccountSession) => session.run(() => {
	over = signInOf(session);
	try { window.localStorage.setItem(AUTH_GENERATION_KEY, crypto.randomUUID()); } catch {}
	endSessions();
});

export const isOtherSignIn = (cause: unknown) => cause instanceof ApiError && cause.status === 412;

/** The hidden list, the account settings or the taste profile, and whose the page got. Every change names that sign-in, and the API stores nothing (412) if the cookie
 *  is of another one by then. That cookie can come without any other sign of it in the browser. `startOver` drops what the page got and asks again. */
export function ownChoices(account: ReturnType<typeof observeAccountSession>, startOver: () => void) {
	type Question = { session: AccountSession; signIn: string | undefined | Promise<string | undefined> };
	let last: Question | undefined;
	return {
		/** An answer for another sign-in than the page's is dropped. */
		async read<T extends OfSignIn>(ask: (api: ApiClient) => Promise<T>) {
			const api = await accountClient(account), session = heldAccountSession(), answer = ask(api);
			if (session) {
				const signIn = checkedAtFirst(session) ??
					answer.then(({ session_binding: its }) => validSessionBinding(its) ? named.get(session) ?? its : undefined, () => undefined);
				last = { session, signIn };
			}
			const { session_binding: its, ...choices } = await answer;
			if (session && validSessionBinding(its)) {
				if ((signInOf(session) ?? its) !== its) {
					await missedSignIn(session);
					throw new Error('Account changed');
				}
				named.set(session, its);
			}
			return choices;
		},
		/**
		 * Call it at the press. The browser adds the cookie when a question goes out, so the press can wait for an answer that is on its way.
		 * One that was asked for later can be someone else's. Without a name only an API from before the names takes the change.
		 */
		press(asker?: AccountSession) {
			const presser = bindPress(account, asker), session = heldAccountSession();
			const question = last?.session === session ? last : session && { session, signIn: checkedAtFirst(session) };
			return {
				...presser,
				async send(change: (api: ApiClient, named?: Named) => Promise<unknown>) {
					const name = await question?.signIn;
					await presser.send(async (api, owner) => {
						const signIn = question?.session === owner ? name : undefined;
						try {
							await change(api, signIn ? { [SESSION_BINDING_HEADER]: signIn } : undefined);
						} catch (cause) {
							if (isOtherSignIn(cause) && owner.isCurrent()) {
								if (signIn) await missedSignIn(owner);
								else if (last?.session !== owner || last === question) startOver();
							}
							throw cause;
						}
					});
				}
			};
		}
	};
}
