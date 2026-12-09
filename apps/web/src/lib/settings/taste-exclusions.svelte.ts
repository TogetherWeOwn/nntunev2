import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, type TasteKind } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';
import { pushToast } from '../shell/toasts.js';

const keyOf = (kind: TasteKind, id: string) => `${kind}:${id}`;

/** The songs and playlists the member keeps out of their taste profile, read once per account. */
function createTasteExclusions() {
	let excluded = $state.raw<ReadonlySet<string>>(new Set());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let epoch = 0;
	// Changes run one after another so the last click is the state the server keeps.
	let saves: Promise<unknown> = Promise.resolve();

	const account = observeAccountSession(() => {
		epoch++;
		pending = undefined;
		loaded = false;
		excluded = new Set();
	});

	async function client() {
		account.prepare();
		const owner = await account.capture();
		if (!owner) throw new Error('No account session');
		return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}

	const write = (key: string, on: boolean) => {
		const next = new Set(excluded);
		if (on) next.add(key);
		else next.delete(key);
		excluded = next;
	};

	// Only a 401 is remembered; any other failure is tried again on the next call.
	function load() {
		account.prepare();
		return (pending ??= (async () => {
			const run = epoch;
			try {
				const items = await (await client()).getTasteExclusions();
				if (run === epoch) {
					excluded = new Set(items.map(({ kind, target_id }) => keyOf(kind, target_id)));
					loaded = true;
				}
			} catch (cause) {
				if (run === epoch && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	return {
		/** True once the exclusions were read, which is only for a signed-in member. */
		get loaded() {
			return loaded;
		},
		load,
		has: (kind: TasteKind, id: string) => excluded.has(keyOf(kind, id)),
		/** Applies the change at once, saves it, and tells the member how it went. */
		async set(kind: TasteKind, id: string, on: boolean) {
			const run = epoch;
			const key = keyOf(kind, id);
			write(key, on);
			const save = saves.then(async () => {
				if (run !== epoch) throw new Error('Account changed');
				await (await client()).setTasteExclusion(kind, id, on);
			});
			saves = save.catch(() => {});
			try {
				await save;
				pushToast(on ? 'Excluded from your taste profile.' : 'Included in your taste profile.');
				return true;
			} catch {
				if (run === epoch && excluded.has(key) === on) write(key, !on);
				pushToast('We couldn’t update your taste profile. Try again.');
				return false;
			}
		}
	};
}

export const tasteExclusions = createTasteExclusions();
